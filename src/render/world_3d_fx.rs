//! Client-only 3D visual effects builder & physics state for tactical 3D rendering:
//! volumetric beams, jagged Tesla lightning arcs, radiation helixes, tracer
//! ribbons, muzzle flashes, explosion fireballs, shockwave rings, tumbling 3D
//! shrapnel debris, and damaged-structure smoke/ember emitters.

use std::collections::{HashMap, HashSet, VecDeque};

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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SmokeStyle {
    Smoke = 0,
    Fire = 1,
    Flak = 2,
    Toxic = 3,
    WaterSplash = 4,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WeaponVfxKind {
    SmallArms,
    Gattling,
    TankCannon,
    Flak,
    Rocket,
    Prism,
    Tesla,
    Mirage,
    Radiation,
    Chrono,
    Sonic,
    Torpedo,
    Chaos,
}

#[derive(Clone)]
struct FireballBurst {
    pos: Vec3,
    age: f32,
    duration: f32,
    max_radius: f32,
    color: [f32; 3],
    ring_radius: f32,
    spill: Option<f32>,
}

#[derive(Clone)]
struct MuzzleFlashBurst {
    pos: Vec3,
    dir: Vec3,
    age: f32,
    duration: f32,
    radius: f32,
    jet_len: f32,
    color: [f32; 3],
    roll: f32,
    spikes: f32,
    is_optical: bool,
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
    grow_rate: f32,
    drag: f32,
    gravity: f32,
    color: [f32; 3],
    alpha: f32,
    age: f32,
    duration: f32,
    seed: f32,
    style: SmokeStyle,
    is_ember: bool,
    is_spark_streak: bool,
}

fn tracer_window(t: f32, length: f32, kind: WeaponVfxKind) -> (f32, f32, f32) {
    let (span, width) = match kind {
        WeaponVfxKind::TankCannon => (0.92, 0.032),
        WeaponVfxKind::Flak => (0.64, 0.026),
        WeaponVfxKind::Gattling => (0.48, 0.021),
        _ => (0.38, 0.018),
    };
    let head = t / 0.60;
    let tail = head - (span / length.max(0.01)).min(0.60);
    (tail.clamp(0.0, 1.0), head.clamp(0.0, 1.0), width)
}

fn uses_tracer(kind: WeaponVfxKind) -> bool {
    matches!(kind, WeaponVfxKind::SmallArms | WeaponVfxKind::Gattling
        | WeaponVfxKind::Flak | WeaponVfxKind::TankCannon)
}

struct FpsShotEffect {
    /// Keep only the beam source attached to the original first-person
    /// socket during recoil. Flying bullets always retain their launch pose.
    beam_socket: Option<(u64, u32)>,
    launch_only: bool,
    from: Vec3,
    to: Vec3,
    color: [f32; 3],
    kind: WeaponVfxKind,
    age: f32,
    duration: f32,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum MissileTrailId {
    Projectile(u64),
    Fps(u64, [u32; 3], u32),
}

impl MissileTrailId {
    pub(crate) fn fps(shooter: u64, start: [f32; 3], age: u16, frame: u32) -> Self {
        let launch_frame = frame.wrapping_sub(u32::from(age));
        Self::Fps(shooter, start.map(f32::to_bits), launch_frame)
    }
}

// LineTrail 0x556B70 / 0x556C00 uses a 32-position ring. In 3D a simulation
// frame contributes at most one point, and fading runs on the render clock
// so a high refresh rate cannot consume the whole trail between two ticks.
const TRAIL_SAMPLES: usize = 32;
const TRAIL_SECONDS: f64 = 1.1;

struct TrailPoint {
    pos: Vec3,
    frame: u32,
    time: f64,
}

struct MoveOrderMarker {
    pos: Vec3,
    age: f32,
    duration: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SurfaceImpactKind {
    Water,
    Sand,
    Snow,
    Dirt,
    Concrete,
}

struct WaterWaveRipple {
    pos: Vec3,
    max_radius: f32,
    age: f32,
    duration: f32,
    rings: u8,
    seed: f32,
    /// Per-sector (24 directions around 360 deg) max water clearance distance before hitting land/shore!
    water_clearance: [f32; 24],
}

struct PsiPulse {
    pos: Vec3,
    radius: f32,
    age: f32,
}

const PSI_TRAVEL: f32 = 0.72;
const PSI_DELAY: f32 = 0.14;

// Packed as three vec4s in the camera uniform. Point flashes have coincident
// endpoints; the beam falloff is measured from the nearest point on the segment.
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct CombatLights {
    meta: [u32; 4],
    lights: [[[f32; 4]; 3]; 32],
}

impl CombatLights {
    pub(crate) fn add(
        &mut self,
        focus: Vec3,
        from: Vec3,
        to: Vec3,
        color: [f32; 3],
        radius: f32,
        intensity: f32,
    ) {
        if intensity <= 0.012 || radius <= 0.0 || !from.is_finite() || !to.is_finite() {
            return;
        }
        let line = to - from;
        let t = ((focus - from).dot(line) / line.length_squared().max(0.0001)).clamp(0., 1.);
        let d2 = (from + line * t).distance_squared(focus);
        let score = intensity * radius / (1. + 0.025 * d2);
        let count = self.meta[0] as usize;
        let slot = if count < self.lights.len() {
            self.meta[0] += 1;
            count
        } else {
            let (weakest, light) = self
                .lights
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| a[2][3].total_cmp(&b[2][3]))
                .unwrap();
            if light[2][3] >= score {
                return;
            }
            weakest
        };
        self.lights[slot] = [
            from.extend(radius).to_array(),
            to.extend(intensity).to_array(),
            [color[0], color[1], color[2], score],
        ];
    }
}

impl Vfx3dState {
    pub(crate) fn combat_lights(
        &self,
        lights: &mut CombatLights,
        focus: Vec3,
        visible: impl Fn(Vec3) -> bool,
    ) {
        for flash in &self.fireballs {
            let Some(strength) = flash.spill else {
                continue;
            };
            let t = flash.age / flash.duration.min(0.40);
            if t >= 1.0 || !visible(flash.pos) {
                continue;
            }
            let radius = (flash.max_radius * 4.1).clamp(1.3, 5.0);
            let p = flash.pos + Vec3::Y * (radius * 0.15);
            lights.add(
                focus,
                p,
                p,
                flash.color,
                radius,
                strength * (1. - t).powi(2),
            );
        }
        // Punchy directional muzzle-flash illumination on firing tanks, cannons & heavy MGs!
        for mf in &self.muzzle_flashes {
            if mf.is_optical || mf.radius < 0.14 || !visible(mf.pos) {
                continue;
            }
            let t = (mf.age / mf.duration.max(0.02)).clamp(0.0, 1.0);
            let p = mf.pos + mf.dir * (mf.jet_len * 0.35);
            let radius = (1.6 + mf.radius * 7.5).clamp(1.8, 5.2);
            let power = (0.48 + mf.radius * 1.45).clamp(0.48, 1.15) * (1.0 - t).powi(2);
            lights.add(focus, p, p, mf.color, radius, power);
        }
        for shot in &self.fps_shots {
            if !matches!(shot.kind, WeaponVfxKind::Tesla | WeaponVfxKind::Prism)
                || !visible(shot.from)
                || !visible(shot.to)
            {
                continue;
            }
            let power = (1. - shot.age / shot.duration).clamp(0., 1.);
            lights.add(
                focus,
                shot.from,
                shot.to,
                shot.color,
                1.05,
                0.38 * power * power,
            );
        }
        // Flickering warm firelight from active burning buildings, burning trees & fire plumes!
        // Deduplicated within 2.5 cells so overlapping flame puffs merge into one rich bonfire glow.
        let t_now = self.last_time_secs.unwrap_or(0.0) as f32;
        let mut fire_clusters: Vec<Vec3> = Vec::new();
        for puff in &self.smoke {
            if !matches!(puff.style, SmokeStyle::Fire) || !visible(puff.pos) {
                continue;
            }
            if fire_clusters.iter().any(|c| c.distance_squared(puff.pos) < 6.25) {
                continue;
            }
            fire_clusters.push(puff.pos);
            let flicker = 0.78
                + 0.22 * (t_now * 11.5 + puff.seed * 37.0).sin()
                + 0.10 * (t_now * 23.0 + puff.seed * 19.0).cos();
            let life = (1.0 - puff.age / puff.duration.max(0.05)).clamp(0.0, 1.0);
            let p = puff.pos + Vec3::Y * 0.25;
            lights.add(
                focus,
                p,
                p,
                [1.0, 0.44, 0.10],
                4.2,
                0.56 * flicker * (0.45 + 0.55 * life),
            );
            if fire_clusters.len() >= 8 {
                break;
            }
        }
    }
}

// Ground-hugging footprint. The center and corners follow the terrain independently.
// Reject steep discontinuities instead of drawing a dark sheet across a cliff.
pub(crate) fn push_contact_shadow(
    out: &mut Vec<FxVertex3D>,
    terrain: Option<&ResolvedTerrainGrid>,
    center: Vec3,
    half: [f32; 2],
    building: bool,
    opacity: f32,
) {
    if opacity <= 0.005 {
        return;
    }
    let vertex = |uv: [f32; 2]| {
        let x = center.x + uv[0] * half[0];
        let z = center.z + uv[1] * half[1];
        let y = sample_terrain_world_y(terrain, x, z);
        FxVertex3D {
            pos: [x, y + 0.009, z],
            normal: [if building { 1. } else { 0. }, 0., 5.],
            color: [0.012, 0.017, 0.028, opacity],
            uv,
        }
    };
    let origin = vertex([0., 0.]);
    let ring = [
        [-1., -1.],
        [0., -1.],
        [1., -1.],
        [1., 0.],
        [1., 1.],
        [0., 1.],
        [-1., 1.],
        [-1., 0.],
    ];
    let mut last = vertex(ring[7]);
    for uv in ring {
        let next = vertex(uv);
        if (last.pos[1] - origin.pos[1])
            .abs()
            .max((next.pos[1] - origin.pos[1]).abs())
            < 0.33
        {
            out.extend_from_slice(&[origin, last, next]);
        }
        last = next;
    }
}

struct TreadMark {
    pos: Vec3,
    fwd_xz: [f32; 2],
    color: [f32; 3],
    age: f32,
    duration: f32,
}

pub struct Vfx3dState {
    beam_tips: HashMap<[i32;3], (Vec3, f64)>,
    seen_anims: HashSet<u64>,
    prev_proj_pos: HashMap<u64, Vec3>,
    missile_trails: HashMap<MissileTrailId, VecDeque<TrailPoint>>,
    proj_muzzle_shift: HashMap<u64, (Vec3, f32)>,
    entity_muzzle_parity: HashMap<u64, u32>,
    prev_enemy_hp: HashMap<u64, i32>,
    entity_hit_until: HashMap<u64, f64>,
    entity_attacked_until: HashMap<u64, f64>,
    /// Distinct from ambient damage, which includes fights between other players.
    player_target_until: HashMap<u64, f64>,
    live_fps_bullets: Vec<(Vec3, Vec3, [f32; 3])>,
    last_time_secs: Option<f64>,
    last_smoke_emit_secs: f64,
    fireballs: Vec<FireballBurst>,
    muzzle_flashes: Vec<MuzzleFlashBurst>,
    move_markers: Vec<MoveOrderMarker>,
    psi_pulses: Vec<PsiPulse>,
    water_ripples: Vec<WaterWaveRipple>,
    debris: Vec<DebrisChunk>,
    smoke: Vec<SmokePuff>,
    tread_marks: VecDeque<TreadMark>,
    last_tread_pos: HashMap<u64, Vec3>,
    fps_shots: Vec<FpsShotEffect>,
    // Freeze the firing pose on the first visible sample. Never drag a
    // launched projectile around as the pilot turns or the gun recoils.
    fps_launches: HashMap<MissileTrailId, (Vec3, bool)>,
    /// Tracks each Nuclear Missile Silo (`NAMISL`) entity's last timestamp while a live
    /// ascending nuke projectile is clearing the launch shaft, so the twin blast doors
    /// stay wide open during liftoff and only swing shut smoothly AFTER the rocket clears!
    pub nuke_silo_launch_open: HashMap<u64, f64>,
    rng_seed: u64,
}

impl Default for Vfx3dState {
    fn default() -> Self {
        Self {
            seen_anims: HashSet::new(),
            prev_proj_pos: HashMap::new(),
            missile_trails: HashMap::new(),
            proj_muzzle_shift: HashMap::new(),
            entity_muzzle_parity: HashMap::new(),
            beam_tips: HashMap::new(),
            prev_enemy_hp: HashMap::new(),
            entity_hit_until: HashMap::new(),
            entity_attacked_until: HashMap::new(),
            player_target_until: HashMap::new(),
            live_fps_bullets: Vec::new(),
            last_time_secs: None,
            last_smoke_emit_secs: 0.0,
            fireballs: Vec::new(),
            muzzle_flashes: Vec::new(),
            move_markers: Vec::new(),
            psi_pulses: Vec::new(),
            water_ripples: Vec::new(),
            debris: Vec::new(),
            smoke: Vec::new(),
            tread_marks: VecDeque::new(),
            last_tread_pos: HashMap::new(),
            fps_shots: Vec::new(),
            fps_launches: HashMap::new(),
            nuke_silo_launch_open: HashMap::new(),
            rng_seed: 0x5EED_3D7F_A2B1_C903,
        }
    }
}

pub(crate) type MuzzleTips = (Vec3, Option<Vec3>, Option<Vec3>);

pub(crate) fn select_muzzle((first, second, third): MuzzleTips, shot: u32) -> Vec3 {
    match (second, third) {
        (Some(b), Some(c)) => [first, b, c][(shot % 3) as usize],
        (Some(b), _) if shot % 2 == 1 => b,
        _ => first,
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
        self.missile_trails.retain(|_, points| {
            while points.front().is_some_and(|p| now_secs - p.time >= TRAIL_SECONDS) {
                points.pop_front();
            }
            !points.is_empty()
        });
        self.beam_tips.retain(|_,(_,expiry)| now_secs < *expiry);

        let emit_smoke_tick = now_secs - self.last_smoke_emit_secs >= 0.09;
        if emit_smoke_tick {
            self.last_smoke_emit_secs = now_secs;
        }

        // Advance active explosion fireballs & muzzle flashes
        for fb in &mut self.fireballs {
            fb.age += dt;
        }
        self.fireballs.retain(|fb| fb.age < fb.duration);

        for mf in &mut self.muzzle_flashes {
            mf.age += dt;
        }
        self.muzzle_flashes.retain(|mf| mf.age < mf.duration);

        for mk in &mut self.move_markers {
            mk.age += dt;
        }
        self.move_markers.retain(|mk| mk.age < mk.duration);
        self.psi_pulses.retain_mut(|pulse| {
            pulse.age += dt;
            pulse.age < PSI_TRAVEL + 2.0 * PSI_DELAY
        });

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

        // Advance rising volumetric smoke, fire plumes, flak clouds, water sprays & spark streaks
        for s in &mut self.smoke {
            s.age += dt;
            if s.drag > 0.0 {
                let damp = (1.0 - s.drag * dt).clamp(0.1, 1.0);
                s.vel *= damp;
            }
            if s.gravity != 0.0 {
                s.vel.y -= s.gravity * dt;
            }
            s.pos += s.vel * dt;
            s.radius += dt * s.grow_rate;
            if s.style == SmokeStyle::Smoke && s.grow_rate > 0.0 {
                s.radius = s.radius.min(0.95);
            } else if s.style == SmokeStyle::Flak && s.grow_rate > 0.0 {
                s.radius = s.radius.min(0.72);
            }
        }
        self.smoke
            .retain(|s| s.age < s.duration && s.radius > 0.012);

        for tm in &mut self.tread_marks {
            tm.age += dt;
        }
        while self.tread_marks.front().is_some_and(|tm| tm.age >= tm.duration) {
            self.tread_marks.pop_front();
        }

        for wr in &mut self.water_ripples {
            wr.age += dt;
        }
        self.water_ripples.retain(|wr| wr.age < wr.duration);

        // Delay only the cosmetic hit. Crossing the threshold also works on a slow frame.
        let mut hits = Vec::new();
        for shot in &mut self.fps_shots {
            let arrival = shot.duration * 0.60;
            if uses_tracer(shot.kind) && shot.age < arrival && shot.age + dt >= arrival {
                hits.push((shot.to, shot.kind, shot.color));
            }
            shot.age += dt;
        }
        for (pos, kind, color) in hits {
            self.spawn_weapon_impact_vfx(pos, kind, color, false);
        }
        self.fps_shots.retain(|s| s.age < s.duration);
        for (_, age) in self.proj_muzzle_shift.values_mut() {
            *age += dt;
        }
        self.proj_muzzle_shift.retain(|_, (_, age)| *age < 0.22);
        self.entity_hit_until.retain(|_, &mut t| t > now_secs);
        self.entity_attacked_until.retain(|_, &mut t| t > now_secs);
        self.player_target_until.retain(|_, &mut t| t > now_secs);

        (dt, emit_smoke_tick)
    }

    pub fn mark_entity_hit(&mut self, entity_id: u64, until_secs: f64) {
        self.entity_hit_until.insert(entity_id, until_secs);
    }

    pub fn mark_entity_attacked(&mut self, entity_id: u64, until_secs: f64) {
        self.entity_attacked_until.insert(entity_id, until_secs);
    }

    pub(crate) fn mark_player_target(&mut self, id: u64, now: f64) {
        self.player_target_until.insert(id, now + 4.5);
    }

    pub(crate) fn was_player_target(&self, id: u64, now: f64) -> bool {
        self.player_target_until.get(&id).is_some_and(|&until| until > now)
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

    fn push_puff_capped(&mut self, puff: SmokePuff) {
        if self.smoke.len() >= 960 {
            return;
        }
        self.smoke.push(puff);
    }

    /// Priority push for landmark VFX (nuke / mini-nuke / reactor meltdown mushroom clouds)
    /// so intense battle smoke hitting the 960 cap can never silently swallow a mushroom cloud.
    fn push_puff_priority(&mut self, puff: SmokePuff) {
        if self.smoke.len() >= 1600 {
            if let Some(idx) = self
                .smoke
                .iter()
                .position(|p| matches!(p.style, SmokeStyle::Smoke | SmokeStyle::Flak) && p.duration < 2.4)
                .or_else(|| {
                    self.smoke
                        .iter()
                        .position(|p| matches!(p.style, SmokeStyle::Smoke | SmokeStyle::Flak))
                })
            {
                self.smoke.swap_remove(idx);
            } else {
                self.smoke.swap_remove(0);
            }
        }
        self.smoke.push(puff);
    }

    fn spawn_spark_burst(&mut self, pos: Vec3, color: [f32; 3], count: usize, speed: f32, dur: f32) {
        for _ in 0..count {
            let ang = self.next_rand() * std::f32::consts::TAU;
            let horiz = (0.35 + 0.65 * self.next_rand()) * speed;
            let vy = (0.35 + 0.85 * self.next_rand()) * speed * 0.65;
            let seed = self.next_rand();
            let life = dur * (0.65 + 0.65 * self.next_rand());
            let puff = SmokePuff {
                pos: pos + Vec3::Y * 0.05,
                vel: Vec3::new(ang.cos() * horiz, vy, ang.sin() * horiz),
                radius: 0.016 + self.next_rand() * 0.010,
                grow_rate: -0.025,
                drag: 1.8,
                gravity: 11.5,
                color,
                alpha: 0.96,
                age: 0.0,
                duration: life,
                seed,
                style: SmokeStyle::Fire,
                is_ember: true,
                is_spark_streak: true,
            };
            self.push_puff_capped(puff);
        }
    }

    /// Emit unit/weapon-specific muzzle flash starburst, directional blast jet, and propellant smoke.
    pub fn spawn_weapon_muzzle_vfx(
        &mut self,
        pos: Vec3,
        dir: Vec3,
        kind: WeaponVfxKind,
        color: [f32; 3],
        scale: f32,
    ) {
        let dir = dir.normalize_or(Vec3::X);
        let s = scale.clamp(0.45, 2.5);
        let roll = self.next_rand() * std::f32::consts::TAU;
        if self.muzzle_flashes.len() >= 96 {
            self.muzzle_flashes.remove(0);
        }
        match kind {
            WeaponVfxKind::SmallArms => {
                let mf = MuzzleFlashBurst {
                    pos,
                    dir,
                    age: 0.0,
                    duration: 0.070,
                    radius: 0.17 * s,
                    jet_len: 0.38 * s,
                    color: [1.0, 0.88, 0.44],
                    roll,
                    spikes: 6.0,
                    is_optical: false,
                };
                self.muzzle_flashes.push(mf);
                // Crisp subtle dark-grey gunsmoke only (no cheap sparkler fireworks!)
                if self.next_rand() > 0.45 {
                    let seed = self.next_rand();
                    let puff = SmokePuff {
                        pos: pos + dir * 0.10,
                        vel: dir * 0.62 + Vec3::Y * 0.24,
                        radius: 0.065 * s,
                        grow_rate: 0.22 * s,
                        drag: 2.6,
                        gravity: -0.16,
                        color: [0.36, 0.37, 0.39],
                        alpha: 0.24,
                        age: 0.0,
                        duration: 0.36,
                        seed,
                        style: SmokeStyle::Smoke,
                        is_ember: false,
                        is_spark_streak: false,
                    };
                    self.push_puff_capped(puff);
                }
            }
            WeaponVfxKind::Gattling => {
                let mf = MuzzleFlashBurst {
                    pos,
                    dir,
                    age: 0.0,
                    duration: 0.070,
                    radius: 0.23 * s,
                    jet_len: 0.56 * s,
                    color,
                    roll,
                    spikes: 6.0,
                    is_optical: false,
                };
                self.muzzle_flashes.push(mf);
                if self.next_rand() > 0.40 {
                    let seed = self.next_rand();
                    let puff = SmokePuff {
                        pos: pos + dir * 0.12,
                        vel: dir * 0.95 + Vec3::Y * 0.34,
                        radius: 0.085 * s,
                        grow_rate: 0.30 * s,
                        drag: 2.4,
                        gravity: -0.20,
                        color: [0.26, 0.27, 0.29],
                        alpha: 0.32,
                        age: 0.0,
                        duration: 0.44,
                        seed,
                        style: SmokeStyle::Smoke,
                        is_ember: false,
                        is_spark_streak: false,
                    };
                    self.push_puff_capped(puff);
                }
            }
            WeaponVfxKind::TankCannon => {
                // Heavy tank cannon blast: blazing sharp starburst + forward flame tongue + authentic dark propellant smoke!
                let mf = MuzzleFlashBurst {
                    pos,
                    dir,
                    age: 0.0,
                    duration: 0.135,
                    radius: 0.48 * s,
                    jet_len: 1.28 * s,
                    color: [1.0, 0.72, 0.20],
                    roll,
                    spikes: 6.0,
                    is_optical: false,
                };
                self.muzzle_flashes.push(mf);
                // Secondary forward-shifted muzzle gas flare for dramatic heavy-caliber punch
                let mf_jet = MuzzleFlashBurst {
                    pos: pos + dir * (0.42 * s),
                    dir,
                    age: 0.0,
                    duration: 0.095,
                    radius: 0.34 * s,
                    jet_len: 0.85 * s,
                    color: [1.0, 0.90, 0.50],
                    roll: roll + 0.52,
                    spikes: 5.0,
                    is_optical: false,
                };
                self.muzzle_flashes.push(mf_jet);
                let side = dir.cross(Vec3::Y).normalize_or(Vec3::Z);
                // Authentic dark charcoal-black gunpowder/propellant blast smoke (NO yellow dust, NO cheap sparklers!)
                for i in 0..5 {
                    let spread = (i as f32 - 2.0) * 0.38 + (self.next_rand() - 0.5) * 0.28;
                    let fwd_spd = (1.1 + self.next_rand() * 1.65) * s;
                    let seed = self.next_rand();
                    let soot = 0.13 + self.next_rand() * 0.11;
                    let puff = SmokePuff {
                        pos: pos + dir * (0.18 * s) + side * (spread * 0.14),
                        vel: dir * fwd_spd + side * (spread * 1.15) + Vec3::Y * (0.28 + self.next_rand() * 0.28),
                        radius: (0.19 + self.next_rand() * 0.11) * s,
                        grow_rate: 0.50 * s,
                        drag: 2.5,
                        gravity: -0.18,
                        color: [soot, soot, soot + 0.015],
                        alpha: 0.54,
                        age: 0.0,
                        duration: 0.78 + self.next_rand() * 0.34,
                        seed,
                        style: SmokeStyle::Smoke,
                        is_ember: false,
                        is_spark_streak: false,
                    };
                    self.push_puff_capped(puff);
                }
            }
            WeaponVfxKind::Flak => {
                let mf = MuzzleFlashBurst {
                    pos,
                    dir,
                    age: 0.0,
                    duration: 0.075,
                    radius: 0.19 * s,
                    jet_len: 0.40 * s,
                    color: [1.0, 0.68, 0.20],
                    roll,
                    spikes: 5.0,
                    is_optical: false,
                };
                self.muzzle_flashes.push(mf);
                let seed = self.next_rand();
                let puff = SmokePuff {
                    pos: pos + dir * 0.10,
                    vel: dir * 0.9 + Vec3::Y * 0.35,
                    radius: 0.14 * s,
                    grow_rate: 0.42 * s,
                    drag: 2.5,
                    gravity: -0.18,
                    color: [0.24, 0.24, 0.26],
                    alpha: 0.58,
                    age: 0.0,
                    duration: 0.62,
                    seed,
                    style: SmokeStyle::Flak,
                    is_ember: false,
                    is_spark_streak: false,
                };
                self.push_puff_capped(puff);
            }
            WeaponVfxKind::Rocket => {
                let mf = MuzzleFlashBurst {
                    pos,
                    dir,
                    age: 0.0,
                    duration: 0.14,
                    radius: 0.105 * s,
                    jet_len: 0.13 * s,
                    color: [1.0, 0.93, 0.78],
                    roll,
                    spikes: 5.0,
                    is_optical: false,
                };
                self.muzzle_flashes.push(mf);
                // Launch backblast smoke puff
                for _ in 0..3 {
                    let rx = (self.next_rand() - 0.5) * 0.9;
                    let rz = (self.next_rand() - 0.5) * 0.9;
                    let seed = self.next_rand();
                    let puff = SmokePuff {
                        pos: pos - dir * 0.15,
                        vel: -dir * (1.2 + self.next_rand() * 0.8) + Vec3::new(rx, 0.45, rz),
                        radius: 0.08 * s,
                        grow_rate: 0.25 * s,
                        drag: 2.2,
                        gravity: -0.22,
                        color: [0.76, 0.76, 0.78],
                        alpha: 0.30,
                        age: 0.0,
                        duration: 0.48,
                        seed,
                        style: SmokeStyle::Smoke,
                        is_ember: false,
                        is_spark_streak: false,
                    };
                    self.push_puff_capped(puff);
                }
            }
            WeaponVfxKind::Prism | WeaponVfxKind::Chrono => {
                let mf = MuzzleFlashBurst {
                    pos,
                    dir,
                    age: 0.0,
                    duration: 0.13,
                    radius: 0.26 * s,
                    jet_len: 0.0,
                    color,
                    roll: 0.0,
                    spikes: 4.0,
                    is_optical: true,
                };
                self.muzzle_flashes.push(mf);
            }
            WeaponVfxKind::Tesla => {
                let mf = MuzzleFlashBurst {
                    pos,
                    dir,
                    age: 0.0,
                    duration: 0.12,
                    radius: 0.24 * s,
                    jet_len: 0.0,
                    color: [0.46, 0.88, 1.0],
                    roll,
                    spikes: 4.0,
                    is_optical: true,
                };
                self.muzzle_flashes.push(mf);
                self.spawn_spark_burst(pos, [0.58, 0.92, 1.0], 4, 3.0 * s, 0.20);
            }
            WeaponVfxKind::Mirage => {
                let mf = MuzzleFlashBurst {
                    pos,
                    dir,
                    age: 0.0,
                    duration: 0.12,
                    radius: 0.22 * s,
                    jet_len: 0.36 * s,
                    color: [1.0, 0.56, 0.16],
                    roll,
                    spikes: 4.0,
                    is_optical: true,
                };
                self.muzzle_flashes.push(mf);
            }
            WeaponVfxKind::Radiation | WeaponVfxKind::Chaos => {
                let mf = MuzzleFlashBurst {
                    pos,
                    dir,
                    age: 0.0,
                    duration: 0.12,
                    radius: 0.20 * s,
                    jet_len: 0.0,
                    color,
                    roll,
                    spikes: 4.0,
                    is_optical: true,
                };
                self.muzzle_flashes.push(mf);
                let seed = self.next_rand();
                let puff = SmokePuff {
                    pos: pos + dir * 0.15,
                    vel: dir * 0.8 + Vec3::Y * 0.25,
                    radius: 0.18 * s,
                    grow_rate: 0.45 * s,
                    drag: 1.8,
                    gravity: -0.12,
                    color,
                    alpha: 0.54,
                    age: 0.0,
                    duration: 0.85,
                    seed,
                    style: SmokeStyle::Toxic,
                    is_ember: false,
                    is_spark_streak: false,
                };
                self.push_puff_capped(puff);
            }
            WeaponVfxKind::Sonic | WeaponVfxKind::Torpedo => {
                let seed = self.next_rand();
                let puff = SmokePuff {
                    pos: pos + dir * 0.15,
                    vel: dir * 0.7 + Vec3::Y * 0.55,
                    radius: 0.16 * s,
                    grow_rate: 0.40 * s,
                    drag: 2.2,
                    gravity: 1.4,
                    color: [0.76, 0.94, 1.0],
                    alpha: 0.58,
                    age: 0.0,
                    duration: 0.58,
                    seed,
                    style: SmokeStyle::WaterSplash,
                    is_ember: false,
                    is_spark_streak: false,
                };
                self.push_puff_capped(puff);
            }
        }
    }

    /// Spawn a weapon-tailored 3D impact burst (flak airburst, prism refraction, tesla arcs,
    /// toxic cloud, water plume, bullet spark, or multi-stage explosive fireball).
    pub fn spawn_weapon_impact_vfx(
        &mut self,
        pos: Vec3,
        kind: WeaponVfxKind,
        color: [f32; 3],
        killed: bool,
    ) {
        let k_scale = if killed { 1.35 } else { 1.0 };
        match kind {
            WeaponVfxKind::SmallArms | WeaponVfxKind::Gattling => {
                // Tight, clean bullet impact puff + single brief metallic ricochet glint (never firework spray!)
                if killed || self.next_rand() > 0.55 {
                    self.spawn_spark_burst(
                        pos,
                        if kind == WeaponVfxKind::Gattling { color } else { [1.0, 0.92, 0.64] },
                        if killed { 2 } else { 1 },
                        if killed { 2.4 } else { 1.7 },
                        0.11,
                    );
                }
                let seed = self.next_rand();
                let puff = SmokePuff {
                    pos: pos + Vec3::Y * 0.05,
                    vel: Vec3::new((self.next_rand() - 0.5) * 0.35, 0.36, (self.next_rand() - 0.5) * 0.35),
                    radius: 0.09 * k_scale,
                    grow_rate: 0.14,
                    drag: 2.8,
                    gravity: -0.08,
                    color: [0.36, 0.36, 0.38],
                    alpha: 0.34,
                    age: 0.0,
                    duration: 0.34,
                    seed,
                    style: SmokeStyle::Smoke,
                    is_ember: false,
                    is_spark_streak: false,
                };
                self.push_puff_capped(puff);
            }
            WeaponVfxKind::Flak => {
                // Iconic RA2/YR dark billowing flak airburst puff + brief hot core + shrapnel sparks
                for _ in 0..3 {
                    let off = Vec3::new(
                        (self.next_rand() - 0.5) * 0.22,
                        (self.next_rand() - 0.5) * 0.22,
                        (self.next_rand() - 0.5) * 0.22,
                    );
                    let seed = self.next_rand();
                    let puff = SmokePuff {
                        pos: pos + off,
                        vel: off * 1.4 + Vec3::Y * 0.18,
                        radius: (0.20 + self.next_rand() * 0.11) * k_scale,
                        grow_rate: 0.26 * k_scale,
                        drag: 2.6,
                        gravity: -0.10,
                        color: [0.18, 0.18, 0.20],
                        alpha: 0.62,
                        age: 0.0,
                        duration: 0.56 + self.next_rand() * 0.22,
                        seed,
                        style: SmokeStyle::Flak,
                        is_ember: false,
                        is_spark_streak: false,
                    };
                    self.push_puff_capped(puff);
                }
                self.spawn_spark_burst(pos, [1.0, 0.72, 0.24], 6, 4.8, 0.22);
            }
            WeaponVfxKind::Prism | WeaponVfxKind::Chrono => {
                if self.muzzle_flashes.len() >= 96 {
                    self.muzzle_flashes.remove(0);
                }
                let mf = MuzzleFlashBurst {
                    pos: pos + Vec3::Y * 0.08,
                    dir: Vec3::Y,
                    age: 0.0,
                    duration: 0.24,
                    radius: 0.62 * k_scale,
                    jet_len: 0.0,
                    color,
                    roll: 0.0,
                    spikes: 4.0,
                    is_optical: true,
                };
                self.muzzle_flashes.push(mf);
                self.fireballs.push(FireballBurst {
                    pos,
                    spill: Some(0.39),
                    max_radius: 0.30 * k_scale,
                    ring_radius: 0.92 * k_scale,
                    color,
                    age: 0.0,
                    duration: 0.28,
                });
                self.spawn_spark_burst(pos, color, 7, 4.6, 0.24);
            }
            WeaponVfxKind::Tesla => {
                if self.muzzle_flashes.len() >= 96 {
                    self.muzzle_flashes.remove(0);
                }
                let mf = MuzzleFlashBurst {
                    pos: pos + Vec3::Y * 0.10,
                    dir: Vec3::Y,
                    age: 0.0,
                    duration: 0.22,
                    radius: 0.55 * k_scale,
                    jet_len: 0.0,
                    color: [0.55, 0.92, 1.0],
                    roll: self.next_rand() * std::f32::consts::TAU,
                    spikes: 4.0,
                    is_optical: true,
                };
                self.muzzle_flashes.push(mf);
                self.fireballs.push(FireballBurst {
                    pos,
                    spill: Some(0.44),
                    max_radius: 0.28 * k_scale,
                    ring_radius: 0.82 * k_scale,
                    color: [0.42, 0.86, 1.0],
                    age: 0.0,
                    duration: 0.25,
                });
                self.spawn_spark_burst(pos, [0.68, 0.96, 1.0], 8, 5.2, 0.26);
            }
            WeaponVfxKind::Mirage => {
                self.fireballs.push(FireballBurst {
                    pos,
                    spill: None,
                    max_radius: 0.38 * k_scale,
                    ring_radius: 0.72 * k_scale,
                    color: [1.0, 0.52, 0.14],
                    age: 0.0,
                    duration: 0.28,
                });
                for _ in 0..2 {
                    let seed = self.next_rand();
                    let puff = SmokePuff {
                        pos: pos + Vec3::Y * 0.10,
                        vel: Vec3::new((self.next_rand() - 0.5) * 0.6, 0.95, (self.next_rand() - 0.5) * 0.6),
                        radius: 0.22 * k_scale,
                        grow_rate: 0.26,
                        drag: 1.8,
                        gravity: -0.25,
                        color: [1.0, 0.48, 0.10],
                        alpha: 0.90,
                        age: 0.0,
                        duration: 0.40,
                        seed,
                        style: SmokeStyle::Fire,
                        is_ember: false,
                        is_spark_streak: false,
                    };
                    self.push_puff_capped(puff);
                }
                self.spawn_spark_burst(pos, [1.0, 0.62, 0.18], 6, 4.4, 0.24);
            }
            WeaponVfxKind::Radiation => {
                // The beam already marks the hit. No blast, expanding ring or debris.
                let seed = self.next_rand();
                self.push_puff_capped(SmokePuff {
                    pos: pos + Vec3::Y * 0.035,
                    vel: Vec3::Y * 0.16,
                    radius: 0.105,
                    grow_rate: 0.095,
                    drag: 1.0,
                    gravity: 0.0,
                    color: [0.32, 0.84, 0.29],
                    alpha: 0.38,
                    age: 0.0,
                    duration: 0.24,
                    seed,
                    style: SmokeStyle::Toxic,
                    is_ember: false,
                    is_spark_streak: false,
                });
            }
            WeaponVfxKind::Chaos => self.spawn_chaos_cloud(pos),
            WeaponVfxKind::Sonic | WeaponVfxKind::Torpedo => {
                self.fireballs.push(FireballBurst {
                    pos,
                    spill: None,
                    max_radius: 0.26 * k_scale,
                    ring_radius: 1.05 * k_scale,
                    color: [0.64, 0.94, 1.0],
                    age: 0.0,
                    duration: 0.34,
                });
                for _ in 0..5 {
                    let ang = self.next_rand() * std::f32::consts::TAU;
                    let spd = 0.6 + self.next_rand() * 1.1;
                    let seed = self.next_rand();
                    let puff = SmokePuff {
                        pos: pos + Vec3::Y * 0.10,
                        vel: Vec3::new(ang.cos() * spd, 2.2 + self.next_rand() * 2.0, ang.sin() * spd),
                        radius: (0.19 + self.next_rand() * 0.11) * k_scale,
                        grow_rate: 0.24,
                        drag: 1.4,
                        gravity: 5.5,
                        color: [0.80, 0.95, 1.0],
                        alpha: 0.74,
                        age: 0.0,
                        duration: 0.72 + self.next_rand() * 0.24,
                        seed,
                        style: SmokeStyle::WaterSplash,
                        is_ember: false,
                        is_spark_streak: false,
                    };
                    self.push_puff_capped(puff);
                }
            }
            WeaponVfxKind::Rocket if !killed => {
                self.spawn_spark_burst(pos, [1.0, 0.94, 0.76], 5, 2.6, 0.14);
                self.fireballs.push(FireballBurst {
                    pos, spill: None, max_radius: 0.19, ring_radius: 0.0,
                    color: [1.0, 0.92, 0.75], age: 0.0, duration: 0.13,
                });
                self.spawn_projectile_trail(pos, Vec3::NEG_Y, [0.70; 3], false);
            }
            WeaponVfxKind::TankCannon | WeaponVfxKind::Rocket => {
                self.spawn_fps_impact(pos, [1.0, 0.68, 0.22], true, killed);
            }
        }
    }

    /// Spawn a 3D impact burst (explosions/kills produce layered blackbody fireballs + billowing smoke
    /// + velocity-stretched spark streaks; light hits produce crisp sparks + subtle dust).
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
                spill: Some(0.53),
                max_radius: 0.38 * scale,
                ring_radius: 0.0,
                color: if is_explosive { [1.0, 0.72, 0.25] } else { color },
                age: 0.0,
                duration: 0.30,
            });
            // Layered blackbody turbulent fire clouds
            let flame_cnt = if killed { 4 } else { 1 };
            for _ in 0..flame_cnt {
                let ang = self.next_rand() * std::f32::consts::TAU;
                let spd = (0.45 + self.next_rand() * 0.95) * scale;
                let seed = self.next_rand();
                let puff = SmokePuff {
                    pos: pos + Vec3::new(ang.cos() * 0.12, 0.10, ang.sin() * 0.12),
                    vel: Vec3::new(ang.cos() * spd, 0.85 + self.next_rand() * 0.75, ang.sin() * spd),
                    radius: (0.20 + self.next_rand() * 0.11) * scale,
                    grow_rate: 0.26 * scale,
                    drag: 2.2,
                    gravity: -0.35,
                    color: [1.0, 0.52, 0.10],
                    alpha: 0.92,
                    age: 0.0,
                    duration: 0.36 + self.next_rand() * 0.14,
                    seed,
                    style: SmokeStyle::Fire,
                    is_ember: false,
                    is_spark_streak: false,
                };
                self.push_puff_capped(puff);
            }
        }
        // Restrained metallic shrapnel glints only on kills/explosions (never firework spray!)
        if is_explosive || killed {
            self.spawn_spark_burst(
                pos,
                [1.0, 0.82, 0.42],
                if killed { 4 } else { 2 },
                if killed { 3.2 } else { 2.4 },
                0.15,
            );
        }
        if is_explosive || killed {
            let puff_cnt = if killed { 5 } else { 3 };
            for _ in 0..puff_cnt {
                let ang = self.next_rand() * std::f32::consts::TAU;
                let spd = (0.4 + self.next_rand() * 0.8) * scale;
                let ry = 0.85 + self.next_rand() * 0.65;
                let seed = self.next_rand();
                let grey = 0.16 + self.next_rand() * 0.12;
                let puff = SmokePuff {
                    pos: pos + Vec3::new(ang.cos() * 0.16, 0.16, ang.sin() * 0.16),
                    vel: Vec3::new(ang.cos() * spd, ry, ang.sin() * spd),
                    radius: (0.20 + self.next_rand() * 0.10) * scale,
                    grow_rate: 0.20 * scale,
                    drag: 1.5,
                    gravity: -0.18,
                    color: [grey, grey, grey * 1.04],
                    alpha: 0.64,
                    age: 0.0,
                    duration: 0.82 + self.next_rand() * 0.30,
                    seed,
                    style: SmokeStyle::Smoke,
                    is_ember: false,
                    is_spark_streak: false,
                };
                self.push_puff_capped(puff);
            }
        }
        if killed && self.debris.len() < 180 {
            for _ in 0..6 {
                let vx = (self.next_rand() - 0.5) * 5.0;
                let vz = (self.next_rand() - 0.5) * 5.0;
                let vy = 2.8 + self.next_rand() * 3.8;
                let rx = self.next_rand() * 6.0;
                let ry = self.next_rand() * 6.0;
                let hs = 0.024 + self.next_rand() * 0.020;
                self.debris.push(DebrisChunk {
                    pos: pos + Vec3::Y * 0.15,
                    vel: Vec3::new(vx, vy, vz),
                    rot: Vec3::new(rx, ry, 0.0),
                    spin: Vec3::new(7.0, 9.0, 6.0),
                    half_size: Vec3::new(hs * 1.35, hs * 0.45, hs * 0.9),
                    color: [0.22, 0.22, 0.24],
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
        if is_magnet {
            return;
        }
        let kind = if is_electric {
            WeaponVfxKind::Tesla
        } else if is_beam {
            if color[1] > 0.82 && color[0] < 0.5 && color[2] < 0.5 {
                WeaponVfxKind::Radiation
            } else if color[0] > 0.85 && color[1] < 0.55 && color[2] < 0.30 {
                WeaponVfxKind::Mirage
            } else {
                WeaponVfxKind::Prism
            }
        } else {
            WeaponVfxKind::SmallArms
        };
        self.spawn_weapon_shot_vfx(from, to, kind, color);
    }

    /// Spawn a full per-weapon shot tracer / beam + tailored muzzle & impact response.
    pub fn spawn_weapon_shot_vfx(
        &mut self,
        from: Vec3,
        to: Vec3,
        kind: WeaponVfxKind,
        color: [f32; 3],
    ) {
        if kind == WeaponVfxKind::Chaos {
            self.spawn_chaos_cloud(from);
            return;
        }
        let dir = (to - from).normalize_or(Vec3::X);
        let duration = match kind {
            WeaponVfxKind::Tesla => 0.30,
            WeaponVfxKind::Prism | WeaponVfxKind::Chrono | WeaponVfxKind::Mirage => 0.24,
            WeaponVfxKind::Radiation => 0.26,
            WeaponVfxKind::Sonic => 0.52,
            WeaponVfxKind::TankCannon => 0.16,
            WeaponVfxKind::Flak => 0.14,
            WeaponVfxKind::SmallArms | WeaponVfxKind::Gattling => 0.12,
            WeaponVfxKind::Rocket | WeaponVfxKind::Torpedo | WeaponVfxKind::Chaos => 0.18,
        };
        self.fps_shots.push(FpsShotEffect {
            beam_socket: None,
            launch_only: false,
            from,
            to,
            color,
            kind,
            age: 0.0,
            duration,
        });
        if kind == WeaponVfxKind::Sonic { return; }
        self.spawn_weapon_muzzle_vfx(from, dir, kind, color, 0.65);
        if !uses_tracer(kind) {
            self.spawn_weapon_impact_vfx(to, kind, color, false);
        }
    }

    pub(crate) fn attach_pilot_beam(&mut self, actor: u64, shot: u32) {
        if let Some(effect) = self.fps_shots.last_mut() {
            effect.beam_socket = Some((actor, shot));
        }
    }

    pub(crate) fn follow_pilot_beams(
        &mut self, pilot: Option<u64>, tips: Option<MuzzleTips>, rider_tip: impl Fn(u64) -> Option<Vec3>,
    ) {
        for effect in &mut self.fps_shots {
            if let Some((actor, shot)) = effect.beam_socket {
                if let Some(tips) = tips.filter(|_| Some(actor) == pilot) {
                    effect.from = select_muzzle(tips, shot);
                } else if let Some(port) = rider_tip(actor) {
                    effect.from = port;
                } else {
                    effect.beam_socket = None;
                }
            }
        }
    }

    pub(crate) fn prune_fps_launches(&mut self, frame: u32) {
        self.fps_launches.retain(|key, _| {
            matches!(key, MissileTrailId::Fps(_, _, born) if frame.wrapping_sub(*born) <= 8)
        });
    }

    pub(crate) fn fps_launch_sample(&mut self, id: MissileTrailId, tip: Vec3, age: u16) -> (Vec3, bool) {
        let (origin, emitted) = self.fps_launches.entry(id).or_insert((tip, false));
        let first_step = age >= 1 && !*emitted;
        *emitted |= first_step;
        (*origin, first_step)
    }

    /// Bridge the first simulation step, including rounds already resolved
    /// before draw. The viewmodel and hit event already own flash and impact.
    pub(crate) fn fps_launch_streak(&mut self, from: Vec3, to: Vec3, color: [f32; 3]) {
        self.fps_shots.push(FpsShotEffect {
            beam_socket: None,
            launch_only: true, from, to, color, kind: WeaponVfxKind::SmallArms,
            age: 0.0, duration: 0.055,
        });
    }

    pub fn has_seen_anim(&self, anim_id: u64) -> bool {
        self.seen_anims.contains(&anim_id)
    }

    pub fn mark_anim_seen(&mut self, anim_id: u64) -> bool {
        self.seen_anims.insert(anim_id)
    }

    pub fn sync_seen_anims(&mut self, active_anim_ids: &HashSet<u64>) {
        self.seen_anims.retain(|id| active_anim_ids.contains(id));
    }

    /// Emit one lingering soft volumetric smoke/vapor/water puff behind a live missile, bomb, torpedo, or shell.
    pub fn spawn_projectile_trail(
        &mut self,
        pos: Vec3,
        vel: Vec3,
        color: [f32; 3],
        heavy: bool,
    ) {
        self.spawn_projectile_trail_styled(pos, vel, color, heavy, SmokeStyle::Smoke);
    }

    pub fn spawn_projectile_trail_styled(
        &mut self,
        pos: Vec3,
        vel: Vec3,
        color: [f32; 3],
        heavy: bool,
        style: SmokeStyle,
    ) {
        if self.smoke.len() >= 860 {
            return;
        }
        let back = -vel.normalize_or(Vec3::Y);
        let jitter = Vec3::new(
            (self.next_rand() - 0.5) * 0.09,
            (self.next_rand() - 0.35) * 0.06,
            (self.next_rand() - 0.5) * 0.09,
        );
        let spawn = pos + back * if heavy { 0.24 } else { 0.12 } + jitter;
        let tint = match style {
            SmokeStyle::WaterSplash => [0.82, 0.95, 1.0],
            SmokeStyle::Toxic => color,
            _ if heavy => [0.95, 0.96, 0.99],
            _ => [
                (color[0] * 0.30 + 0.62).min(1.0),
                (color[1] * 0.30 + 0.62).min(1.0),
                (color[2] * 0.30 + 0.62).min(1.0),
            ],
        };
        let jitter_y = self.next_rand() * 0.08;
        let seed = self.next_rand();
        // Longer, silkier arching contrails for rockets, V3s, Dreadnoughts & aircraft
        self.smoke.push(SmokePuff {
            pos: spawn,
            vel: back * 0.20 + Vec3::Y * (0.10 + jitter_y),
            radius: if heavy { 0.085 } else { 0.090 },
            grow_rate: if heavy { 0.20 } else { 0.22 },
            drag: 1.25,
            gravity: if style == SmokeStyle::WaterSplash { 0.8 } else { -0.05 },
            color: tint,
            alpha: if heavy { 0.44 } else { 0.50 },
            age: 0.0,
            duration: if heavy { 1.35 } else { 1.15 },
            seed,
            style,
            is_ember: false,
            is_spark_streak: false,
        });
    }

    /// Spawn terrain/water-aware physical impact interaction VFX:
    /// - Water: towering frothy white-cyan water column + radial spray crown + concentric expanding water wave ripples
    /// - Sand / Beach / Desert: sunlit golden-ochre sand fountain + low radial sand-dust skirt + tumbling sand clods
    /// - Dirt / Grass / Soil: earthy brown-ochre dust & dirt plume + arcing soil/turf clods
    /// - Snow: crisp icy-white powdery snow spray burst + flying snow chunks
    /// - Concrete / Road / Rock: pale grey stone dust puff + tumbling concrete/rock chips
    pub fn spawn_surface_impact_vfx(
        &mut self,
        pos: Vec3,
        surface: SurfaceImpactKind,
        power: f32,
        terrain: Option<&ResolvedTerrainGrid>,
    ) {
        let p = power.clamp(0.28, 2.4);
        match surface {
            SurfaceImpactKind::Water => {
                // 1. Tight, shoreline-clipped concentric foam water ripples (NEVER bleeds onto land!)
                if self.water_ripples.len() >= 48 {
                    self.water_ripples.remove(0);
                }
                let max_r = (0.48 + 0.44 * p).clamp(0.42, 1.38);
                let mut clearance = [max_r; 24];
                if let Some(rt) = terrain {
                    let water_land = crate::rules::terrain_rules::LandType::Water as u8;
                    for (si, slot) in clearance.iter_mut().enumerate() {
                        let ang = (si as f32 / 24.0) * std::f32::consts::TAU;
                        let dx = ang.cos();
                        let dz = ang.sin();
                        let mut valid_d = 0.0_f32;
                        let mut d = 0.10_f32;
                        while d <= max_r + 0.05 {
                            let sx = pos.x + dx * d;
                            let sz = pos.z + dz * d;
                            let ok = sx >= 0.0
                                && sz >= 0.0
                                && rt
                                    .cell(sx.floor() as u16, sz.floor() as u16)
                                    .is_some_and(|c| c.land_type == water_land);
                            if ok {
                                valid_d = d;
                            } else {
                                break;
                            }
                            d += 0.10;
                        }
                        *slot = (valid_d - 0.12).max(0.0);
                    }
                }
                let r_seed = self.next_rand();
                self.water_ripples.push(WaterWaveRipple {
                    pos,
                    max_radius: max_r,
                    age: 0.0,
                    duration: (0.68 + 0.36 * p).clamp(0.62, 1.45),
                    rings: if p >= 0.85 { 3 } else { 2 },
                    seed: r_seed,
                    water_clearance: clearance,
                });
                // 2. Towering vertical water geyser plume (continuous dense V-fan from sea surface up!)
                let col_cnt = if p >= 1.2 { 8 } else if p >= 0.65 { 5 } else { 3 };
                for i in 0..col_cnt {
                    let frac = i as f32 / col_cnt.max(1) as f32;
                    let ang = self.next_rand() * std::f32::consts::TAU;
                    let spread = (0.14 + 0.38 * self.next_rand()) * p.sqrt();
                    let up = (1.1 + (1.0 - frac * 0.35) * 1.9 * p + self.next_rand() * 0.65).clamp(1.0, 4.2);
                    let r_rad = self.next_rand();
                    let r_dur = self.next_rand();
                    let seed = self.next_rand();
                    self.push_puff_capped(SmokePuff {
                        pos: pos + Vec3::new(ang.cos() * 0.10 * p, 0.05 + frac * 0.18 * p, ang.sin() * 0.10 * p),
                        vel: Vec3::new(ang.cos() * spread, up, ang.sin() * spread),
                        radius: (0.16 + r_rad * 0.12) * p.sqrt().clamp(0.60, 1.55),
                        grow_rate: 0.24 * p.sqrt(),
                        drag: 1.08,
                        gravity: 5.6,
                        color: [0.84, 0.95, 1.0],
                        alpha: 0.82,
                        age: 0.0,
                        duration: (0.58 + r_dur * 0.28) * p.sqrt().clamp(0.75, 1.40),
                        seed,
                        style: SmokeStyle::WaterSplash,
                        is_ember: false,
                        is_spark_streak: false,
                    });
                }
                // 3. Low radial frothy splash crown skimming outward above the wave ring
                let crown_cnt = if p >= 0.85 { 6 } else { 3 };
                for i in 0..crown_cnt {
                    let ang = (i as f32 / crown_cnt as f32) * std::f32::consts::TAU + self.next_rand() * 0.4;
                    let spd = (0.95 + self.next_rand() * 1.15) * p.sqrt();
                    let r_vy = self.next_rand();
                    let r_rad = self.next_rand();
                    let r_dur = self.next_rand();
                    let seed = self.next_rand();
                    self.push_puff_capped(SmokePuff {
                        pos: pos + Vec3::new(ang.cos() * 0.22 * p, 0.08, ang.sin() * 0.22 * p),
                        vel: Vec3::new(ang.cos() * spd, 0.95 + r_vy * 0.95 * p, ang.sin() * spd),
                        radius: (0.18 + r_rad * 0.10) * p.sqrt().clamp(0.60, 1.45),
                        grow_rate: 0.26 * p.sqrt(),
                        drag: 1.9,
                        gravity: 3.2,
                        color: [0.76, 0.92, 0.98],
                        alpha: 0.68,
                        age: 0.0,
                        duration: 0.54 + r_dur * 0.22,
                        seed,
                        style: SmokeStyle::WaterSplash,
                        is_ember: false,
                        is_spark_streak: false,
                    });
                }
            }
            SurfaceImpactKind::Sand | SurfaceImpactKind::Dirt | SurfaceImpactKind::Snow | SurfaceImpactKind::Concrete => {
                let (plume_col_a, plume_col_b, clod_col, plume_grav) = match surface {
                    SurfaceImpactKind::Sand => (
                        [0.88, 0.74, 0.46],
                        [0.94, 0.82, 0.56],
                        [0.68, 0.52, 0.30],
                        2.1_f32,
                    ),
                    SurfaceImpactKind::Snow => (
                        [0.90, 0.95, 1.0],
                        [0.82, 0.90, 0.98],
                        [0.86, 0.92, 0.98],
                        1.8_f32,
                    ),
                    SurfaceImpactKind::Concrete => (
                        // Crisp neutral/cool concrete dust & dark grey stone chips (NEVER yellowish!)
                        [0.54, 0.56, 0.58],
                        [0.68, 0.70, 0.72],
                        [0.36, 0.37, 0.40],
                        0.9_f32,
                    ),
                    _ => (
                        // Dirt / Grass / Earth
                        [0.54, 0.44, 0.30],
                        [0.68, 0.58, 0.42],
                        [0.28, 0.22, 0.15],
                        1.7_f32,
                    ),
                };
                // 1. Upward fountain of sand/dirt/snow/stone dust kicked directly out of the crater
                let fountain_cnt = if p >= 1.2 { 6 } else if p >= 0.65 { 4 } else { 2 };
                for _ in 0..fountain_cnt {
                    let ang = self.next_rand() * std::f32::consts::TAU;
                    let hspd = (0.35 + self.next_rand() * 0.95) * p.sqrt();
                    let up = (1.15 + self.next_rand() * 2.25 * p).clamp(0.9, 5.4);
                    let mix_t = self.next_rand();
                    let col = [
                        plume_col_a[0] + (plume_col_b[0] - plume_col_a[0]) * mix_t,
                        plume_col_a[1] + (plume_col_b[1] - plume_col_a[1]) * mix_t,
                        plume_col_a[2] + (plume_col_b[2] - plume_col_a[2]) * mix_t,
                    ];
                    let r_rad = self.next_rand();
                    let r_dur = self.next_rand();
                    let seed = self.next_rand();
                    self.push_puff_capped(SmokePuff {
                        pos: pos + Vec3::new(ang.cos() * 0.14 * p, 0.08, ang.sin() * 0.14 * p),
                        vel: Vec3::new(ang.cos() * hspd, up, ang.sin() * hspd),
                        radius: (0.15 + r_rad * 0.10) * p.sqrt().clamp(0.60, 1.50),
                        grow_rate: 0.20 * p.sqrt(),
                        drag: 1.65,
                        gravity: plume_grav,
                        color: col,
                        alpha: if surface == SurfaceImpactKind::Snow { 0.68 } else { 0.62 },
                        age: 0.0,
                        duration: (0.62 + r_dur * 0.33) * p.sqrt().clamp(0.70, 1.35),
                        seed,
                        style: SmokeStyle::Smoke,
                        is_ember: false,
                        is_spark_streak: false,
                    });
                }
                // 2. Ground-hugging radial billowing dust/sand/snow ring (lingers realistically!)
                let ring_cnt = if p >= 0.85 { 5 } else if p >= 0.50 { 3 } else { 1 };
                for i in 0..ring_cnt {
                    let ang = (i as f32 / ring_cnt as f32) * std::f32::consts::TAU + self.next_rand() * 0.5;
                    let spd = (0.85 + self.next_rand() * 1.15) * p.sqrt();
                    let r_vy = self.next_rand();
                    let r_rad = self.next_rand();
                    let r_dur = self.next_rand();
                    let seed = self.next_rand();
                    self.push_puff_capped(SmokePuff {
                        pos: pos + Vec3::new(ang.cos() * 0.24 * p, 0.07, ang.sin() * 0.24 * p),
                        vel: Vec3::new(ang.cos() * spd, 0.22 + r_vy * 0.28, ang.sin() * spd),
                        radius: (0.19 + r_rad * 0.11) * p.sqrt().clamp(0.60, 1.45),
                        grow_rate: 0.24 * p.sqrt(),
                        drag: 2.0,
                        gravity: -0.04,
                        color: plume_col_b,
                        alpha: 0.48,
                        age: 0.0,
                        duration: (0.80 + r_dur * 0.38) * p.sqrt().clamp(0.75, 1.35),
                        seed,
                        style: SmokeStyle::Smoke,
                        is_ember: false,
                        is_spark_streak: false,
                    });
                }
                // 3. Kicked-up soil/sand/snow/concrete clods arcing out of the impact!
                let clod_cnt = if p >= 1.1 { 7 } else if p >= 0.60 { 4 } else { 2 };
                for _ in 0..clod_cnt {
                    if self.debris.len() >= 240 {
                        break;
                    }
                    let ang = self.next_rand() * std::f32::consts::TAU;
                    let spd = (1.2 + self.next_rand() * 2.6) * p.sqrt();
                    let up = (2.1 + self.next_rand() * 3.4) * p.sqrt();
                    let sz = (0.020 + self.next_rand() * 0.016) * p.sqrt().clamp(0.7, 1.3);
                    let r0 = self.next_rand() * 6.0;
                    let r1 = self.next_rand() * 6.0;
                    let s0 = (self.next_rand() - 0.5) * 14.0;
                    let s1 = (self.next_rand() - 0.5) * 14.0;
                    let shade = 0.85 + self.next_rand() * 0.30;
                    let r_dur = self.next_rand();
                    self.debris.push(DebrisChunk {
                        pos: pos + Vec3::new(ang.cos() * 0.12, 0.08, ang.sin() * 0.12),
                        vel: Vec3::new(ang.cos() * spd, up, ang.sin() * spd),
                        rot: Vec3::new(r0, r1, 0.0),
                        spin: Vec3::new(s0, s1, 5.0),
                        half_size: Vec3::new(sz, sz * 0.72, sz * 0.88),
                        color: [
                            (clod_col[0] * shade).min(1.0),
                            (clod_col[1] * shade).min(1.0),
                            (clod_col[2] * shade).min(1.0),
                        ],
                        age: 0.0,
                        duration: 0.55 + r_dur * 0.42,
                    });
                }
            }
        }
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
            if let Some(idx) = self.fireballs.iter().position(|fb| fb.max_radius < 1.2) {
                self.fireballs.remove(idx);
            } else {
                self.fireballs.remove(0);
            }
        }
        let s = scale_hint.clamp(0.25, 4.5);
        if !is_nuke_or_heavy && s < 0.6 {
            self.spawn_weapon_impact_vfx(pos, WeaponVfxKind::SmallArms, [1.0, 0.8, 0.4], false);
            return;
        }
        self.fireballs.push(FireballBurst {
            pos,
            age: 0.0,
            duration: if is_nuke_or_heavy { 1.15 } else { 0.27 },
            spill: Some(if is_nuke_or_heavy { 0.65 } else { 0.24 }),
            max_radius: if is_nuke_or_heavy { 0.58 * s } else { 0.35 * s },
            color: if is_nuke_or_heavy {
                [1.0, 0.56, 0.14]
            } else {
                [1.0, 0.70, 0.22]
            },
            ring_radius: if is_nuke_or_heavy { 0.92 * s } else { 0.0 },
        });

        // Multi-stage volumetric blackbody fire clouds + balanced dark explosion smoke
        let flame_cnt = if is_nuke_or_heavy { 5 } else { 2 };
        for _ in 0..flame_cnt {
            let ang = self.next_rand() * std::f32::consts::TAU;
            let spd = (0.45 + self.next_rand() * 1.1) * s.sqrt();
            let up = (0.85 + self.next_rand() * 1.25) * s.sqrt();
            let seed = self.next_rand();
            let puff = SmokePuff {
                pos: pos + Vec3::new(ang.cos() * 0.15 * s, 0.12 * s, ang.sin() * 0.15 * s),
                vel: Vec3::new(ang.cos() * spd, up, ang.sin() * spd),
                radius: (0.25 + self.next_rand() * 0.15) * s.min(1.8),
                grow_rate: 0.26 * s.min(1.6),
                drag: 2.0,
                gravity: -0.45,
                color: [1.0, 0.50, 0.10],
                alpha: 0.94,
                age: 0.0,
                duration: (0.45 + self.next_rand() * 0.23) * if is_nuke_or_heavy { 1.3 } else { 1.0 },
                seed,
                style: SmokeStyle::Fire,
                is_ember: false,
                is_spark_streak: false,
            };
            self.push_puff_capped(puff);
        }
        let smoke_cnt = if is_nuke_or_heavy { 8 } else { 4 };
        for _ in 0..smoke_cnt {
            let ang = self.next_rand() * std::f32::consts::TAU;
            let spd = (0.45 + self.next_rand() * 1.05) * s.sqrt();
            let up = (0.78 + self.next_rand() * 1.15) * s.sqrt();
            let seed = self.next_rand();
            let grey = 0.13 + self.next_rand() * 0.14;
            let puff = SmokePuff {
                pos: pos + Vec3::new(ang.cos() * 0.20 * s, 0.18 * s, ang.sin() * 0.20 * s),
                vel: Vec3::new(ang.cos() * spd, up, ang.sin() * spd),
                radius: (0.24 + self.next_rand() * 0.15) * s.min(1.7),
                grow_rate: 0.24 * s.min(1.6),
                drag: 1.30,
                gravity: -0.22,
                color: [grey, grey, grey * 1.04],
                alpha: 0.72,
                age: 0.0,
                duration: (1.10 + self.next_rand() * 0.50) * if is_nuke_or_heavy { 1.25 } else { 1.0 },
                seed,
                style: SmokeStyle::Smoke,
                is_ember: false,
                is_spark_streak: false,
            };
            self.push_puff_capped(puff);
        }
        // Sunlit low-altitude ground blast dust ring radiating outward from explosions
        let dust_cnt = if is_nuke_or_heavy { 5 } else { 3 };
        for d_idx in 0..dust_cnt {
            let ang = (d_idx as f32 / dust_cnt as f32) * std::f32::consts::TAU + self.next_rand() * 0.55;
            let spd = (0.95 + self.next_rand() * 1.05) * s.sqrt();
            let seed = self.next_rand();
            let dust = SmokePuff {
                pos: pos + Vec3::new(ang.cos() * 0.24 * s, 0.07 * s, ang.sin() * 0.24 * s),
                vel: Vec3::new(ang.cos() * spd, 0.25 + self.next_rand() * 0.20, ang.sin() * spd),
                radius: (0.22 + self.next_rand() * 0.12) * s.min(1.7),
                grow_rate: 0.24 * s.min(1.5),
                drag: 1.85,
                gravity: -0.05,
                color: [0.78, 0.70, 0.56],
                alpha: 0.50,
                age: 0.0,
                duration: 0.95 + self.next_rand() * 0.35,
                seed,
                style: SmokeStyle::Smoke,
                is_ember: false,
                is_spark_streak: false,
            };
            self.push_puff_capped(dust);
        }
        self.spawn_spark_burst(
            pos + Vec3::Y * 0.12,
            [1.0, 0.76, 0.28],
            if is_nuke_or_heavy { 12 } else { 5 },
            (4.8 + s) * s.sqrt().min(1.6),
            0.38,
        );

        let debris_count = if is_nuke_or_heavy { 18 } else { 3 };
        for _ in 0..debris_count {
            if self.debris.len() > 240 {
                break;
            }
            let ang = self.next_rand() * std::f32::consts::TAU;
            let spd = (1.8 + self.next_rand() * 3.8) * s.sqrt();
            let up = (3.4 + self.next_rand() * 4.8) * s.sqrt();
            let sz = 0.024 + self.next_rand() * 0.022;
            let shade = 0.20 + self.next_rand() * 0.30;
            let r_hot = self.next_rand();
            let r0 = self.next_rand();
            let r1 = self.next_rand();
            let r2 = self.next_rand();
            let r3 = self.next_rand();
            let r4 = self.next_rand();
            let r5 = self.next_rand();
            let r_dur = self.next_rand();
            let tint_hot = if r_hot > 0.65 {
                [0.85, 0.36, 0.10]
            } else {
                [shade, shade * 0.96, shade * 0.92]
            };
            self.debris.push(DebrisChunk {
                pos: pos + Vec3::new(0.0, 0.12, 0.0),
                vel: Vec3::new(ang.cos() * spd, up, ang.sin() * spd),
                rot: Vec3::new(r0 * 6.0, r1 * 6.0, r2 * 6.0),
                spin: Vec3::new((r3 - 0.5) * 14.0, (r4 - 0.5) * 14.0, (r5 - 0.5) * 14.0),
                half_size: Vec3::new(sz * 1.35, sz * 0.42, sz * 0.95),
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

    /// True only on the first sample for this launch, independent of FPS.
    pub(crate) fn track_missile_trail(&mut self, id: MissileTrailId, rear: Vec3, frame: u32) -> bool {
        if !rear.is_finite() {
            return false;
        }
        let points = self.missile_trails.entry(id).or_default();
        let first = points.is_empty();
        if let Some(last) = points.back_mut() {
            if last.frame == frame {
                last.pos = rear;
                return false;
            }
            // Never join a reappearing missile across a long visibility gap.
            // An embarked GGI round travels 3.6 cells per tick. A three-cell
            // cutoff discarded every segment before the next sample arrived.
            let gap = frame.wrapping_sub(last.frame);
            let max_step = if matches!(id, MissileTrailId::Fps(..)) { 4.5 } else { 3.0 };
            if gap > 4 || rear.distance_squared(last.pos) > (max_step * gap as f32).powi(2) {
                points.clear();
            } else if rear.distance_squared(last.pos) < 1e-6 {
                last.frame = frame;
                return false;
            }
        }
        if points.len() == TRAIL_SAMPLES {
            points.pop_front();
        }
        points.push_back(TrailPoint {
            pos: rear,
            frame,
            time: self.last_time_secs.unwrap_or_default(),
        });
        first
    }

    pub(crate) fn append_missile_trails(
        &self,
        out: &mut Vec<FxVertex3D>,
        cam_forward: Vec3,
        visible: impl Fn(Vec3) -> bool,
    ) {
        let now = self.last_time_secs.unwrap_or_default();
        for points in self.missile_trails.values() {
            let mut previous = None;
            for (i, point) in points.iter().enumerate() {
                let p = point.pos;
                if !visible(p) {
                    previous = None;
                    continue;
                }
                // Adjacent strips share both edge vertices through a turn.
                let before = points[i.saturating_sub(1)].pos;
                let after = points.get(i + 1).map_or(p, |next| next.pos);
                let side = (after - before).cross(cam_forward).normalize_or_zero() * 0.026;
                let life = (1.0 - (now - point.time) / TRAIL_SECONDS).clamp(0.0, 1.0) as f32;
                let edge = |sign: f32| FxVertex3D {
                    pos: (p + side * sign).to_array(),
                    normal: Vec3::Y.to_array(),
                    color: [0.91, 0.94, 1.0, life * 0.92],
                    uv: [0.0, sign],
                };
                let (a, b) = (edge(-1.0), edge(1.0));
                if let Some((left, right)) = previous
                    && visible((before + p) * 0.5)
                {
                    out.extend_from_slice(&[left, right, b, left, b, a]);
                }
                previous = Some((a, b));
            }
        }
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
        (dir, is_new)
    }

    pub fn prune_projectiles(&mut self, live_ids: &HashSet<u64>) {
        self.prev_proj_pos.retain(|id, _| live_ids.contains(id));
        self.proj_muzzle_shift.retain(|id, _| live_ids.contains(id));
    }

    pub fn register_projectile_muzzle_shift(&mut self, proj_id: u64, shift: Vec3) {
        if shift.length() <= 3.0 {
            self.proj_muzzle_shift.insert(proj_id, (shift, 0.0));
        }
    }

    // A 2D building port can be more than three cells from the facade.
    // Only a known occupied building may bypass the ordinary offset guard.
    pub(crate) fn register_garrison_launch(&mut self, id: u64, shift: Vec3) {
        if shift.is_finite() {
            self.proj_muzzle_shift.insert(id, (shift, 0.0));
        }
    }

    pub fn projectile_visual_offset(&self, proj_id: u64) -> Vec3 {
        self.proj_muzzle_shift
            .get(&proj_id)
            .map_or(Vec3::ZERO, |&(shift, age)| {
                let t = 1.0 - (age / 0.18).clamp(0.0, 1.0);
                shift * (t * t)
            })
    }

    pub(crate) fn remember_beam_tip(&mut self, coord: crate::sim::projectile::ProjectileCoord, tip: Vec3) {
        self.beam_tips.insert([coord.x,coord.y,coord.z], (tip, self.last_time_secs.unwrap_or(0.0) + 0.8));
    }

    pub(crate) fn beam_tip(&self, coord: crate::sim::projectile::ProjectileCoord) -> Option<Vec3> {
        self.beam_tips.get(&[coord.x,coord.y,coord.z]).map(|(tip,_)| *tip)
    }

    pub(crate) fn next_muzzle(&mut self, id: u64, tips: MuzzleTips) -> Vec3 {
        let count = self.entity_muzzle_parity.entry(id).or_default();
        let tip = select_muzzle(tips, *count);
        *count = count.wrapping_add(1);
        tip
    }

    /// Stamp persistent dual-track tank/vehicle tread marks on snow, sand, or earth.
    /// Displacement-driven (`>= 0.34` cells from last recorded position) so EVERY grounded
    /// moving vehicle — vanilla, FPS-piloted, and user-added custom units — leaves crisp tracks
    /// along its true travel vector without depending on `moving_now` flags.
    /// Returns `true` when a new tread segment was stamped (caller may also emit rear dust).
    pub fn stamp_vehicle_tread(&mut self, entity_id: u64, pos: Vec3, fwd_xz: [f32; 2], color: [f32; 3]) -> bool {
        if !pos.is_finite() {
            return false;
        }
        let Some(&prev) = self.last_tread_pos.get(&entity_id) else {
            // First sight of this vehicle: anchor its position without stamping while parked.
            self.last_tread_pos.insert(entity_id, pos);
            return false;
        };
        let dx = pos.x - prev.x;
        let dz = pos.z - prev.z;
        let dist_sq = dx * dx + dz * dz;
        if dist_sq < 0.34 * 0.34 {
            return false;
        }
        // Ignore large teleports (e.g. Chronoshift / respawn) by simply re-anchoring.
        if dist_sq > 4.5 * 4.5 {
            self.last_tread_pos.insert(entity_id, pos);
            return false;
        }
        let (fx, fz) = if dist_sq > 1e-4 {
            let inv = dist_sq.sqrt().recip();
            (dx * inv, dz * inv)
        } else {
            let len = (fwd_xz[0] * fwd_xz[0] + fwd_xz[1] * fwd_xz[1]).sqrt();
            if len < 0.01 {
                return false;
            }
            (fwd_xz[0] / len, fwd_xz[1] / len)
        };
        self.last_tread_pos.insert(entity_id, pos);
        if self.last_tread_pos.len() > 512 {
            self.last_tread_pos.clear();
            self.last_tread_pos.insert(entity_id, pos);
        }
        if self.tread_marks.len() >= 480 {
            self.tread_marks.pop_front();
        }
        self.tread_marks.push_back(TreadMark {
            pos,
            fwd_xz: [fx, fz],
            color,
            age: 0.0,
            duration: 14.0,
        });
        true
    }

    /// Emit a subtle sunlit terrain dust puff kicked up by moving ground tanks/vehicles.
    pub fn spawn_vehicle_dust(&mut self, pos: Vec3, vel: Vec3, color: [f32; 3]) {
        if !pos.is_finite() || self.smoke.len() > 260 {
            return;
        }
        let seed = self.next_rand();
        let puff = SmokePuff {
            pos: pos + Vec3::new((self.next_rand() - 0.5) * 0.24, 0.08, (self.next_rand() - 0.5) * 0.24),
            vel: vel + Vec3::new((self.next_rand() - 0.5) * 0.35, 0.22 + self.next_rand() * 0.20, (self.next_rand() - 0.5) * 0.35),
            radius: 0.12 + self.next_rand() * 0.06,
            grow_rate: 0.15,
            drag: 2.2,
            gravity: -0.04,
            color,
            alpha: 0.30,
            age: 0.0,
            duration: 0.72 + self.next_rand() * 0.30,
            seed,
            style: SmokeStyle::Smoke,
            is_ember: false,
            is_spark_streak: false,
        };
        self.push_puff_capped(puff);
    }

    /// Emit soft illuminated steam rising from Nuclear/Fusion Reactor cooling towers.
    pub fn spawn_cooling_steam(&mut self, pos: Vec3, tint: [f32; 3]) {
        if !pos.is_finite() || self.smoke.len() > 280 {
            return;
        }
        let seed = self.next_rand();
        let puff = SmokePuff {
            pos: pos + Vec3::new((self.next_rand() - 0.5) * 0.22, 0.0, (self.next_rand() - 0.5) * 0.22),
            vel: Vec3::new((self.next_rand() - 0.5) * 0.24, 0.55 + self.next_rand() * 0.32, (self.next_rand() - 0.5) * 0.24),
            radius: 0.16 + self.next_rand() * 0.08,
            grow_rate: 0.16,
            drag: 0.95,
            gravity: -0.10,
            color: tint,
            alpha: 0.38,
            age: 0.0,
            duration: 1.25 + self.next_rand() * 0.50,
            seed,
            style: SmokeStyle::Smoke,
            is_ember: false,
            is_spark_streak: false,
        };
        self.push_puff_capped(puff);
    }

    pub(crate) fn spawn_psi_pulse(&mut self, pos: Vec3, radius: f32) {
        if pos.is_finite() && radius.is_finite() && radius > 0.0 {
            self.psi_pulses.push(PsiPulse { pos, radius, age: 0.0 });
        }
    }

    pub(crate) fn spawn_chaos_cloud(&mut self, pos: Vec3) {
        for i in 0..36 {
            let a = i as f32 * 2.39996;
            let out = Vec3::new(a.cos(), 0.0, a.sin());
            let seed = self.next_rand();
            let r = (i as f32 / 36.).sqrt();
            self.push_puff_capped(SmokePuff {
                pos: pos + out * (r * 0.8) + Vec3::Y * (0.12 + 0.32 * seed),
                vel: out * (2.0 * r) + Vec3::Y * (0.14 + 0.26 * seed),
                radius: 0.18 + seed * 0.15, grow_rate: 0.22, drag: 1.2, gravity: -0.03,
                color: [0.77 + seed * 0.14, 0.32 + seed * 0.19, 0.76],
                alpha: 0.46, age: 0.0, duration: 1.15 + seed * 0.45, seed,
                style: SmokeStyle::Toxic, is_ember: false, is_spark_streak: false,
            });
        }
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
        let flame_count = if red_hp { 2 } else { 1 };
        let hx = half_extents.x.max(0.40);
        let hz = half_extents.z.max(0.40);
        let h_span = roof_y.max(0.75);

        for i in 0..flame_count {
            let rx = (self.next_rand() - 0.5) * 1.25 * hx;
            let rz = (self.next_rand() - 0.5) * 1.25 * hz;
            // Anchor along upper perimeter/facade facing camera so flames are never buried inside voxel box
            let cam_bias = hx.min(hz) * 0.38 + 0.28;
            let fy = center.y + h_span * (0.28 + self.next_rand() * 0.52);
            let flame_pos = Vec3::new(center.x + rx, fy, center.z + rz) + toward_cam * cam_bias;
            let r_core = if red_hp {
                0.20 + self.next_rand() * 0.10
            } else {
                0.14 + self.next_rand() * 0.07
            };
            let hot_mix = self.next_rand();
            let fvx = (self.next_rand() - 0.5) * 0.18;
            let fvy = 0.72 + self.next_rand() * 0.42;
            let fvz = (self.next_rand() - 0.5) * 0.18;
            let fdur = 0.34 + self.next_rand() * 0.14;
            let svx = (self.next_rand() - 0.42) * 0.20;
            let svy = 0.76 + self.next_rand() * 0.38;
            let svz = (self.next_rand() - 0.5) * 0.18;
            let srad = (0.11 + self.next_rand() * 0.05) * if red_hp { 1.12 } else { 0.88 };
            let sdur = 0.65 + self.next_rand() * 0.25;
            let fseed = self.next_rand();
            let sseed = self.next_rand();
            // Alpha-blended turbulent blackbody flame tongue (reads clearly even over bright snow/concrete)
            let puff = SmokePuff {
                pos: flame_pos,
                vel: Vec3::new(fvx, fvy, fvz),
                radius: r_core,
                grow_rate: 0.14,
                drag: 0.9,
                gravity: -0.28,
                color: [1.0, 0.36 + hot_mix * 0.28, 0.05],
                alpha: if red_hp { 0.86 } else { 0.68 },
                age: 0.0,
                duration: fdur,
                seed: fseed,
                style: SmokeStyle::Fire,
                is_ember: false,
                is_spark_streak: false,
            };
            self.push_puff_capped(puff);
            if red_hp || i == 0 {
                // Rising glowing spark streak escaping from the fire
                let eseed = self.next_rand();
                let evx = (self.next_rand() - 0.5) * 0.78;
                let evy = 1.45 + self.next_rand() * 0.9;
                let evz = (self.next_rand() - 0.5) * 0.78;
                let puff = SmokePuff {
                    pos: flame_pos + Vec3::Y * 0.08,
                    vel: Vec3::new(evx, evy, evz),
                    radius: 0.015,
                    grow_rate: -0.012,
                    drag: 1.3,
                    gravity: 0.4,
                    color: [1.0, 0.78, 0.26],
                    alpha: 0.92,
                    age: 0.0,
                    duration: 0.34,
                    seed: eseed,
                    style: SmokeStyle::Fire,
                    is_ember: true,
                    is_spark_streak: true,
                };
                self.push_puff_capped(puff);
            }
            // Restrained dark smoke plume rising right above each flame tongue (never obscures unit!)
            let puff = SmokePuff {
                pos: flame_pos + Vec3::Y * (r_core * 0.82),
                vel: Vec3::new(svx, svy, svz),
                radius: srad,
                grow_rate: 0.09,
                drag: 0.78,
                gravity: -0.10,
                color: if red_hp { [0.16, 0.16, 0.17] } else { [0.34, 0.34, 0.36] },
                alpha: if red_hp { 0.48 } else { 0.30 },
                age: 0.0,
                duration: sdur,
                seed: sseed,
                style: SmokeStyle::Smoke,
                is_ember: false,
                is_spark_streak: false,
            };
            self.push_puff_capped(puff);
        }
    }

    pub fn spawn_damage_smoke(&mut self, pos: Vec3, red_hp: bool, radius_scale: f32) {
        if self.smoke.len() > 640 {
            return;
        }
        let rs = radius_scale.clamp(0.55, 1.10);
        let jx = (self.next_rand() - 0.5) * 0.22 * rs;
        let jz = (self.next_rand() - 0.5) * 0.22 * rs;
        let grey = if red_hp {
            0.15 + self.next_rand() * 0.10
        } else {
            0.34 + self.next_rand() * 0.14
        };
        let rv0 = self.next_rand();
        let rv1 = self.next_rand();
        let rv2 = self.next_rand();
        let rr = self.next_rand();
        let rdur = self.next_rand();
        let seed = self.next_rand();
        let puff = SmokePuff {
            pos: pos + Vec3::new(jx, 0.06, jz),
            vel: Vec3::new(
                0.14 + (rv0 - 0.4) * 0.20,
                0.76 + rv1 * 0.38,
                (rv2 - 0.5) * 0.18,
            ),
            radius: (0.095 + rr * 0.048) * rs,
            grow_rate: 0.085,
            drag: 0.78,
            gravity: -0.10,
            color: [grey, grey, grey * 1.03],
            alpha: if red_hp { 0.48 } else { 0.28 },
            age: 0.0,
            duration: 0.68 + rdur * 0.26,
            seed,
            style: SmokeStyle::Smoke,
            is_ember: false,
            is_spark_streak: false,
        };
        self.push_puff_capped(puff);
        let do_ember = red_hp && self.next_rand() > 0.45;
        if do_ember {
            let ex = self.next_rand();
            let ey = self.next_rand();
            let ez = self.next_rand();
            let ec = self.next_rand();
            let fseed = self.next_rand();
            let puff = SmokePuff {
                pos: pos + Vec3::new(jx * 0.7, 0.04, jz * 0.7),
                vel: Vec3::new((ex - 0.5) * 0.28, 0.90 + ey * 0.4, (ez - 0.5) * 0.28),
                radius: 0.11 * rs,
                grow_rate: 0.10,
                drag: 1.0,
                gravity: -0.20,
                color: [1.0, 0.48 + ec * 0.3, 0.08],
                alpha: 0.82,
                age: 0.0,
                duration: 0.30,
                seed: fseed,
                style: SmokeStyle::Fire,
                is_ember: false,
                is_spark_streak: false,
            };
            self.push_puff_capped(puff);
        }
    }

    pub fn append_geometry(
        &self,
        cam_right: Vec3,
        cam_up: Vec3,
        solid_out: &mut Vec<FxVertex3D>,
        alpha_out: &mut Vec<FxVertex3D>,
        add_out: &mut Vec<FxVertex3D>,
    ) {
        self.append_geometry_culled(cam_right, cam_up, None, solid_out, alpha_out, add_out);
    }

    pub fn append_geometry_culled(
        &self,
        cam_right: Vec3,
        cam_up: Vec3,
        view_planes: Option<&[glam::Vec4; 6]>,
        solid_out: &mut Vec<FxVertex3D>,
        alpha_out: &mut Vec<FxVertex3D>,
        add_out: &mut Vec<FxVertex3D>,
    ) {
        let cam_fwd = cam_up.cross(cam_right).normalize_or(Vec3::NEG_Z);
        let sphere_visible = |center: Vec3, radius: f32| -> bool {
            let Some(planes) = view_planes else {
                return true;
            };
            planes.iter().all(|p| {
                let n = p.truncate();
                n.dot(center) + p.w >= -radius * n.length()
            })
        };

        // 0. Persistent dual-track tank tread marks (ground-hugging decals rendered before smoke)
        for tm in &self.tread_marks {
            if !sphere_visible(tm.pos, 0.75) {
                continue;
            }
            let fade = (1.0 - tm.age / tm.duration).clamp(0.0, 1.0);
            let alpha = 0.62 * fade * fade;
            if alpha <= 0.01 {
                continue;
            }
            let fx = tm.fwd_xz[0];
            let fz = tm.fwd_xz[1];
            let rx = -fz;
            let rz = fx;
            let half_l = 0.25_f32;
            let half_w = 0.068_f32;
            let y = tm.pos.y + 0.014;
            let col = [tm.color[0], tm.color[1], tm.color[2], alpha];
            // world_normal.x = 1.0 marks tank tread decals so fs_fx_soft_smoke dims them
            // by day/night ambient lighting + out_scene_rgb (never glows at night!).
            let norm = [1.0, 0.0, 5.0];
            for side in [-0.19_f32, 0.19_f32] {
                let cx = tm.pos.x + rx * side;
                let cz = tm.pos.z + rz * side;
                let v0 = FxVertex3D { pos: [cx - fx * half_l - rx * half_w, y, cz - fz * half_l - rz * half_w], normal: norm, color: col, uv: [-0.9, -0.9] };
                let v1 = FxVertex3D { pos: [cx + fx * half_l - rx * half_w, y, cz + fz * half_l - rz * half_w], normal: norm, color: col, uv: [0.9, -0.9] };
                let v2 = FxVertex3D { pos: [cx + fx * half_l + rx * half_w, y, cz + fz * half_l + rz * half_w], normal: norm, color: col, uv: [0.9, 0.9] };
                let v3 = FxVertex3D { pos: [cx - fx * half_l + rx * half_w, y, cz - fz * half_l + rz * half_w], normal: norm, color: col, uv: [-0.9, 0.9] };
                alpha_out.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);
            }
        }

        // 1. Solid 3D tumbling debris chunks
        for d in &self.debris {
            if !sphere_visible(d.pos, d.half_size.max_element() * 2.0 + 0.35) {
                continue;
            }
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

        // 2. Soft volumetric billowing smoke/fire/flak/toxic/water billboards + kinetic spark streaks
        for s in &self.smoke {
            if !sphere_visible(s.pos, s.radius * 1.45 + 0.5) {
                continue;
            }
            let t = (s.age / s.duration).clamp(0.0, 1.0);
            let fade_in = (t * 6.5).min(1.0);
            let fade_out = (1.0 - t).powf(1.35);
            let alpha = s.alpha * fade_in * fade_out;
            if alpha <= 0.01 {
                continue;
            }
            if s.is_spark_streak {
                let spd = s.vel.length();
                if spd > 0.25 {
                    let tail = s.pos - s.vel * (0.042 + 0.025 * (1.0 - t));
                    push_tapered_streak(
                        add_out,
                        tail,
                        s.pos,
                        cam_fwd,
                        s.radius.max(0.016),
                        [s.color[0], s.color[1], s.color[2], alpha],
                    );
                } else {
                    push_glow_disc(
                        add_out,
                        s.pos,
                        s.radius * 1.8,
                        cam_right,
                        cam_up,
                        [s.color[0], s.color[1], s.color[2], alpha],
                    );
                }
            } else if s.is_ember {
                push_glow_disc(
                    add_out,
                    s.pos,
                    s.radius,
                    cam_right,
                    cam_up,
                    [s.color[0], s.color[1], s.color[2], alpha],
                );
            } else {
                push_soft_puff(
                    alpha_out,
                    s.pos,
                    s.radius,
                    cam_right,
                    cam_up,
                    [s.color[0], s.color[1], s.color[2], alpha],
                    s.seed,
                    t,
                    s.style,
                );
            }
        }

        // 2b. Punchy directional weapon muzzle flash starbursts, flame jets & optical star flares
        //     (sharp spiky flame tongues — visceral firing punch with ZERO ugly giant round balls!)
        for mf in &self.muzzle_flashes {
            if !sphere_visible(mf.pos, mf.radius.max(mf.jet_len) + 0.5) {
                continue;
            }
            let t = (mf.age / mf.duration).clamp(0.0, 1.0);
            let alpha = (1.0 - t).powf(1.65) * 0.92;
            let r = mf.radius * (0.90 - 0.36 * t);
            if mf.is_optical {
                push_star_flare(
                    add_out,
                    mf.pos,
                    r,
                    cam_right,
                    cam_up,
                    [mf.color[0], mf.color[1], mf.color[2], alpha * 0.72],
                    mf.roll + t * 0.35,
                );
            } else {
                push_muzzle_star(
                    add_out,
                    mf.pos,
                    r,
                    cam_right,
                    cam_up,
                    [mf.color[0], mf.color[1], mf.color[2], alpha],
                    mf.roll,
                    mf.spikes,
                );
                if mf.jet_len > 0.04 {
                    let jet_tip = mf.pos + mf.dir * (mf.jet_len * (0.68 + 0.42 * (1.0 - t)));
                    push_tapered_streak(
                        add_out,
                        jet_tip,
                        mf.pos,
                        cam_fwd,
                        r * 0.34,
                        [mf.color[0], mf.color[1], mf.color[2], alpha * 0.94],
                    );
                }
            }
        }

        // 3. Additive explosion flash cores & expanding ground shockwave rings
        for fb in &self.fireballs {
            if !sphere_visible(fb.pos, fb.max_radius.max(fb.ring_radius) + 1.0) {
                continue;
            }
            let t = (fb.age / fb.duration).clamp(0.0, 1.0);
            let grow = 1.0 - (1.0 - t).powi(3);
            let alpha = (1.0 - t).powf(3.0);
            let r = fb.max_radius * (0.36 + 0.44 * grow);
            push_glow_disc(
                add_out,
                fb.pos + Vec3::Y * (r * 0.24),
                r,
                cam_right,
                cam_up,
                [fb.color[0], fb.color[1], fb.color[2], alpha * 0.50],
            );
            if fb.ring_radius > 0.05 && t < 0.55 {
                let rr = fb.ring_radius * (0.2 + 0.8 * grow);
                push_shockwave_ring(
                    add_out,
                    fb.pos + Vec3::Y * 0.05,
                    rr,
                    [fb.color[0], fb.color[1] * 0.9, fb.color[2] * 0.8 + 0.2, alpha * 0.22 * (1.0 - t / 0.55)],
                );
            }
        }

        // Shoreline-clipped 24-segment frothy water wave ripples (depth-tested alpha pass, ZERO land bleed!)
        for wr in &self.water_ripples {
            if !sphere_visible(wr.pos, wr.max_radius + 0.75) {
                continue;
            }
            let rings = wr.rings.max(1);
            let y = wr.pos.y + 0.024;
            for i in 0..rings {
                let delay = i as f32 * 0.13;
                let span = (wr.duration - delay).max(0.18);
                let t = (wr.age - delay) / span;
                if !(0.0..1.0).contains(&t) {
                    continue;
                }
                let ease = 1.0 - (1.0 - t).powf(1.85);
                let r_mid = 0.14 + wr.max_radius * ease;
                let half_band = (0.075 + 0.065 * ease).min(r_mid * 0.45);
                let r_in = (r_mid - half_band).max(0.02);
                let r_out = r_mid + half_band;
                let base_a = (1.0 - t).powf(1.35) * (0.68 - i as f32 * 0.13).max(0.22);
                let col_rgb = [0.76 + 0.20 * (1.0 - t), 0.90 + 0.08 * (1.0 - t), 0.98];
                let norm = [wr.seed + i as f32 * 0.37, t, 6.0];
                const SEGS: usize = 24;
                for s in 0..SEGS {
                    let s2 = (s + 1) % SEGS;
                    let c0 = wr.water_clearance[s];
                    let c1 = wr.water_clearance[s2];
                    if r_in >= c0 && r_in >= c1 {
                        continue;
                    }
                    let a0 = base_a * ((c0 - r_mid) / 0.18).clamp(0.0, 1.0);
                    let a1 = base_a * ((c1 - r_mid) / 0.18).clamp(0.0, 1.0);
                    if a0 <= 0.01 && a1 <= 0.01 {
                        continue;
                    }
                    let ang0 = (s as f32 / SEGS as f32) * std::f32::consts::TAU;
                    let ang1 = (s2 as f32 / SEGS as f32) * std::f32::consts::TAU;
                    let (d0x, d0z) = (ang0.cos(), ang0.sin());
                    let (d1x, d1z) = (ang1.cos(), ang1.sin());
                    let r0_in = r_in.min(c0);
                    let r0_out = r_out.min(c0);
                    let r1_in = r_in.min(c1);
                    let r1_out = r_out.min(c1);
                    let u0 = s as f32 / SEGS as f32;
                    let u1 = (s + 1) as f32 / SEGS as f32;
                    let c_in0 = [col_rgb[0], col_rgb[1], col_rgb[2], a0];
                    let c_in1 = [col_rgb[0], col_rgb[1], col_rgb[2], a1];
                    let v0 = FxVertex3D { pos: [wr.pos.x + d0x * r0_in, y, wr.pos.z + d0z * r0_in], normal: norm, color: c_in0, uv: [u0, 0.0] };
                    let v1 = FxVertex3D { pos: [wr.pos.x + d0x * r0_out, y, wr.pos.z + d0z * r0_out], normal: norm, color: c_in0, uv: [u0, 1.0] };
                    let v2 = FxVertex3D { pos: [wr.pos.x + d1x * r1_out, y, wr.pos.z + d1z * r1_out], normal: norm, color: c_in1, uv: [u1, 1.0] };
                    let v3 = FxVertex3D { pos: [wr.pos.x + d1x * r1_in, y, wr.pos.z + d1z * r1_in], normal: norm, color: c_in1, uv: [u1, 0.0] };
                    alpha_out.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);
                }
            }
        }

        // RING1 is flat. The ring shader peaks at 0.78 of the quad radius.
        for pulse in &self.psi_pulses {
            for i in 0..3 {
                let t = (pulse.age - i as f32 * PSI_DELAY) / PSI_TRAVEL;
                if !(0.0..1.0).contains(&t) {
                    continue;
                }
                let radius = pulse.radius * t / 0.78;
                let alpha = (1.0 - t.powi(4)) * (0.58 - i as f32 * 0.10);
                push_shockwave_ring(
                    add_out,
                    pulse.pos + Vec3::Y * 0.065,
                    radius,
                    [0.93 - t * 0.16, 0.8 - t * 0.58, 1.0, alpha],
                );
            }
        }

        // 4. Typed unit weapon tracer streaks, beams, prism rays, tesla bolts & rad helixes
        for shot in &self.fps_shots {
            let t = (shot.age / shot.duration).clamp(0.0, 1.0);
            let alpha = (1.0 - t).powf(1.35);
            if shot.launch_only {
                push_tapered_streak(add_out, shot.from.lerp(shot.to, t), shot.to,
                    cam_fwd, 0.006, [shot.color[0], shot.color[1], shot.color[2], alpha * 0.65]);
                continue;
            }
            match shot.kind {
                WeaponVfxKind::Tesla => {
                    let phase = (shot.age * 38.0) as i32;
                    let decay = ((1.0 - t) * 48000.0) as i32;
                    push_electric_bolt_3d(
                        add_out,
                        shot.from,
                        shot.to,
                        cam_fwd,
                        phase,
                        decay,
                        shot.color,
                        [0.95, 0.99, 1.0],
                    );
                }
                WeaponVfxKind::Prism | WeaponVfxKind::Chrono => {
                    // Outer chromatic cyan-blue plasma sheath + crisp white core (toned down for mass fire)
                    push_beam_segment(
                        add_out,
                        shot.from,
                        shot.to,
                        cam_fwd,
                        0.044 * (1.0 - t * 0.35),
                        [shot.color[0], shot.color[1], shot.color[2], alpha * 0.44],
                    );
                    push_beam_segment(
                        add_out,
                        shot.from,
                        shot.to,
                        cam_fwd,
                        0.015 * (1.0 - t * 0.25),
                        [1.0, 1.0, 1.0, alpha * 0.78],
                    );
                }
                WeaponVfxKind::Mirage => {
                    // Scorching orange-amber thermal lance (reduced glare)
                    push_beam_segment(
                        add_out,
                        shot.from,
                        shot.to,
                        cam_fwd,
                        0.036 * (1.0 - t * 0.3),
                        [1.0, 0.42, 0.10, alpha * 0.48],
                    );
                    push_beam_segment(
                        add_out,
                        shot.from,
                        shot.to,
                        cam_fwd,
                        0.020,
                        [1.0, 0.94, 0.72, alpha * 0.76],
                    );
                }
                WeaponVfxKind::Radiation => {
                    let progress = (shot.age * 30.0) as i32;
                    push_rad_beam_3d(
                        add_out,
                        shot.from,
                        shot.to,
                        cam_fwd,
                        progress,
                        shot.color,
                        alpha * 0.70,
                    );
                }
                WeaponVfxKind::Sonic => {
                    push_sonic_wave(add_out, shot.from, shot.to, t, shot.color);
                }
                WeaponVfxKind::Rocket | WeaponVfxKind::Chaos | WeaponVfxKind::Torpedo => {}
                _ => {
                    let length = shot.from.distance(shot.to);
                    let (tail, head, width) = tracer_window(t, length, shot.kind);
                    let tip = shot.from.lerp(shot.to, head);
                    let intensity = (1.0 - t * t) * 0.62;
                    push_tapered_streak(
                        add_out, shot.from.lerp(shot.to, tail), tip, cam_fwd, width * 0.85,
                        [shot.color[0], shot.color[1], shot.color[2], intensity],
                    );
                    if head < 1.0 && length > 0.05 {
                        push_glow_disc(add_out, tip, width * 0.85, cam_right, cam_up,
                            [1.0, 0.93, 0.72, 0.24 * intensity]);
                    }
                }
            }
        }

        // 5. Live physical 3D FPS projectiles currently flying mid-air
        for &(from, to, col) in &self.live_fps_bullets {
            push_tapered_streak(
                add_out,
                from,
                to,
                cam_fwd,
                0.024,
                [col[0], col[1], col[2], 0.68],
            );
            push_glow_disc(
                add_out,
                to,
                0.028,
                cam_right,
                cam_up,
                [1.0, 0.96, 0.85, 0.34],
            );
        }

        // 6. Lightweight directional 3D move-order destination markers (cyan-green double ring + downward chevron)
        for mk in &self.move_markers {
            let t = (mk.age / mk.duration).clamp(0.0, 1.0);
            let ease_out = 1.0 - (1.0 - t) * (1.0 - t);
            let alpha = ((1.0 - t) * 1.10).clamp(0.0, 0.85);
            let col_ring = [0.18_f32, 0.92, 0.68, alpha * 0.85];
            let col_inner = [0.42_f32, 1.0, 0.78, alpha * 0.55];
            let col_arrow = [0.45_f32, 1.0, 0.82, alpha * 0.95];

            // Contracting outer + subtle inner cyan-green ground ring (clearly non-hostile move cue)
            let r = 0.58 - 0.40 * ease_out;
            let thick = 0.024;
            let segs = 24_usize;
            let y_ring = mk.pos.y + 0.035;
            let norm = [0.0, 1.0, 0.0];
            let uv = [0.0, 0.0];
            for (rad, th, col) in [(r, thick, col_ring), ((r * 0.52).max(0.06), 0.016, col_inner)] {
                for i in 0..segs {
                    let a0 = (i as f32 / segs as f32) * std::f32::consts::TAU;
                    let a1 = ((i + 1) as f32 / segs as f32) * std::f32::consts::TAU;
                    let (c0, s0) = (a0.cos(), a0.sin());
                    let (c1, s1) = (a1.cos(), a1.sin());
                    let r_in = (rad - th).max(0.02);
                    let r_out = rad + th;
                    let p00 = [mk.pos.x + c0 * r_in, y_ring, mk.pos.z + s0 * r_in];
                    let p01 = [mk.pos.x + c0 * r_out, y_ring, mk.pos.z + s0 * r_out];
                    let p11 = [mk.pos.x + c1 * r_out, y_ring, mk.pos.z + s1 * r_out];
                    let p10 = [mk.pos.x + c1 * r_in, y_ring, mk.pos.z + s1 * r_in];
                    add_out.extend_from_slice(&[
                        FxVertex3D { pos: p00, normal: norm, uv, color: col },
                        FxVertex3D { pos: p01, normal: norm, uv, color: col },
                        FxVertex3D { pos: p11, normal: norm, uv, color: col },
                        FxVertex3D { pos: p00, normal: norm, uv, color: col },
                        FxVertex3D { pos: p11, normal: norm, uv, color: col },
                        FxVertex3D { pos: p10, normal: norm, uv, color: col },
                    ]);
                }
            }

            // Clean downward-pointing directional chevron gliding smoothly onto destination
            let tip_y = mk.pos.y + 0.08 + (1.0 - ease_out) * 0.42;
            let tip = Vec3::new(mk.pos.x, tip_y, mk.pos.z);
            let stem_top = tip + Vec3::Y * 0.30;
            let side = Vec3::new(cam_right.x, 0.0, cam_right.z).normalize_or(Vec3::X);
            let wing_l = tip + Vec3::Y * 0.14 - side * 0.14;
            let wing_r = tip + Vec3::Y * 0.14 + side * 0.14;
            push_beam_segment(add_out, stem_top, tip, cam_fwd, 0.020, col_arrow);
            push_beam_segment(add_out, wing_l, tip, cam_fwd, 0.022, col_arrow);
            push_beam_segment(add_out, wing_r, tip, cam_fwd, 0.022, col_arrow);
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
    let jitter_amp = (len * 0.065).clamp(0.045, 0.27);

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
            0.060,
            [color_main[0], color_main[1], color_main[2], alpha * 0.52],
        );
        push_beam_segment(
            out,
            prev,
            pt,
            cam_forward,
            0.019,
            [color_core[0], color_core[1], color_core[2], alpha],
        );
        prev = pt;
    }
}

/// Emit an authentic high-voltage RA2 crackling Tesla electric arc with layered HDR plasma halo,
/// blazing white-hot core, snapping jagged kinks, and forking secondary micro-branches.
#[allow(clippy::too_many_arguments)]
pub fn push_tesla_arc_cluster_3d(
    out: &mut Vec<FxVertex3D>,
    from: Vec3,
    to: Vec3,
    cam_forward: Vec3,
    cam_right: Vec3,
    cam_up: Vec3,
    seed: u64,
    intensity: f32,
    width_scale: f32,
    fork_branches: bool,
) {
    let delta = to - from;
    let len = delta.length();
    if len < 0.04 || intensity <= 0.02 {
        return;
    }
    let dir = delta / len;
    let perp1 = if dir.y.abs() < 0.9 {
        dir.cross(Vec3::Y).normalize()
    } else {
        dir.cross(Vec3::X).normalize()
    };
    let perp2 = dir.cross(perp1).normalize();

    let segments = ((len * 8.5).ceil() as usize).clamp(5, 14);
    let jitter_amp = (len * 0.20).clamp(0.06, 0.28);
    let ws = width_scale.clamp(0.5, 2.2);
    let alpha = intensity.clamp(0.15, 1.0);

    let mut prev = from;
    for i in 1..=segments {
        let t = i as f32 / segments as f32;
        let pt = if i == segments {
            to
        } else {
            let h1 = hash_signed(seed, i as u64, 11);
            let h2 = hash_signed(seed, i as u64, 23);
            let envelope = (t * std::f32::consts::PI).sin().powf(0.75);
            from + delta * t + (perp1 * h1 + perp2 * h2) * jitter_amp * envelope
        };
        // 1. Wide atmospheric electric-blue plasma aura
        push_beam_segment(
            out,
            prev,
            pt,
            cam_forward,
            0.090 * ws,
            [0.14, 0.58, 1.0, alpha * 0.36],
        );
        // 2. Vivid cyan-blue inner discharge ribbon
        push_beam_segment(
            out,
            prev,
            pt,
            cam_forward,
            0.040 * ws,
            [0.44, 0.88, 1.0, alpha * 0.80],
        );
        // 3. Blazing white-hot jagged filament core
        push_beam_segment(
            out,
            prev,
            pt,
            cam_forward,
            0.016 * ws,
            [0.97, 0.99, 1.0, alpha],
        );
        // Forking secondary lightning micro-branches sprouting off mid-arc kinks (classic RA2 look!)
        if fork_branches && i > 1 && i < segments && ((seed.wrapping_add(i as u64 * 7)) % 3 == 0) {
            let b1 = hash_signed(seed ^ 0x51a9, i as u64, 3);
            let b2 = hash_signed(seed ^ 0x9e37, i as u64, 5);
            let branch_dir = (dir * 0.45 + perp1 * b1 + perp2 * b2).normalize_or(perp1);
            let branch_len = len * (0.24 + 0.16 * b1.abs());
            let mid_b = pt + branch_dir * (branch_len * 0.52) + perp2 * (b2 * 0.08);
            let end_b = pt + branch_dir * branch_len + perp1 * (b1 * 0.10);
            push_beam_segment(out, pt, mid_b, cam_forward, 0.032 * ws, [0.30, 0.82, 1.0, alpha * 0.58]);
            push_beam_segment(out, pt, mid_b, cam_forward, 0.011 * ws, [0.94, 0.99, 1.0, alpha * 0.85]);
            push_beam_segment(out, mid_b, end_b, cam_forward, 0.020 * ws, [0.24, 0.74, 1.0, alpha * 0.40]);
            push_beam_segment(out, mid_b, end_b, cam_forward, 0.008 * ws, [0.90, 0.98, 1.0, alpha * 0.62]);
        }
        prev = pt;
    }
    // Crisp high-voltage electrode spark flares at both contact nodes
    let roll = (seed % 37) as f32 * 0.17;
    push_star_flare(
        out,
        from,
        0.13 * ws,
        cam_right,
        cam_up,
        [0.48, 0.90, 1.0, alpha * 0.78],
        roll,
    );
    push_star_flare(
        out,
        to,
        0.16 * ws,
        cam_right,
        cam_up,
        [0.58, 0.94, 1.0, alpha * 0.88],
        roll + 0.78,
    );
}

// WaveClass::Draw_NonMagnetic 0x761640 / 0x762F60 sweeps two edges
// along the path. Raise the crest slightly so the sheet is also visible
// from water level, with the same lateral span as the damage corridor.
fn push_sonic_wave(out: &mut Vec<FxVertex3D>, from: Vec3, to: Vec3, t: f32, color: [f32; 3]) {
    let path = to - from;
    let length = path.length();
    if length < 0.001 {
        return;
    }
    let axis = path / length;
    let side = axis.cross(Vec3::Y).normalize_or(Vec3::Z);
    let width = side * crate::sim::world::FPS_SONIC_HALF_WIDTH_CELLS;
    let crest = side.cross(axis) * 0.24;
    let span = length.min(1.35);
    let head = (length + span) * t;
    let fade = ((length + span - head) / span).clamp(0.0, 1.0);
    // Clip both ends of each band, so the wave grows out of the muzzle
    // and disappears into its range limit without overshooting either.
    let mut band = |a: f32, b: f32, opacity: f32| {
        let back = (head - span * b).max(0.0);
        let front = (head - span * a).min(length);
        if front <= back {
            return;
        }
        let point = |d: f32| from + axis * d + crest * (1.0 - (head - d) / span);
        let (p, q) = (point(back), point(front));
        push_fx_quad(
            out,
            p - width,
            p + width,
            q + width,
            q - width,
            [color[0], color[1], color[2], opacity * fade],
        );
    };
    band(0.0, 1.0, 0.16);
    band(0.0, 0.045, 0.56);
    band(0.28, 0.32, 0.29);
    band(0.59, 0.63, 0.15);
}

/// Emit an undulating 3D radiation beam between `from` and `to`.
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
            let amp = 0.065 * (t * std::f32::consts::PI).sin();
            from + delta * t + (perp1 * angle.cos() + perp2 * angle.sin()) * amp
        };
        push_beam_segment(
            out,
            prev,
            pt,
            cam_forward,
            0.046,
            [color[0], color[1], color[2], alpha],
        );
        prev = pt;
    }
}

/// Emit a tapered high-velocity tracer or flying hot spark streak (`from` tail -> `to` spearhead).
/// `normal.z = 1.0` engages the shader's longitudinal tail-to-head taper.
pub fn push_tapered_streak(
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
    let n = [0.0, 0.0, 1.0];
    let p0 = from - side * 0.22;
    let p1 = from + side * 0.22;
    let p2 = to + side;
    let p3 = to - side;
    let v0 = FxVertex3D { pos: p0.to_array(), normal: n, color, uv: [0.0, -1.0] };
    let v1 = FxVertex3D { pos: p1.to_array(), normal: n, color, uv: [0.0, 1.0] };
    let v2 = FxVertex3D { pos: p2.to_array(), normal: n, color, uv: [1.0, 1.0] };
    let v3 = FxVertex3D { pos: p3.to_array(), normal: n, color, uv: [1.0, -1.0] };
    out.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);
}

/// Keep the first segment in front of the actual firing port in either camera.
pub(crate) fn push_flak_streak(
    out: &mut Vec<FxVertex3D>,
    origin: Vec3,
    pos: Vec3,
    dir: Vec3,
    aa: bool,
    [forward, right, up]: [Vec3; 3],
) {
    let tail = pos - dir * pos.distance(origin).min(if aa { 5.0 } else { 0.58 });
    push_tapered_streak(
        out, tail, pos + dir * 0.10, forward,
        if aa { 0.015 } else { 0.052 },
        if aa { [0.96, 0.98, 1.0, 0.78] } else { [1.0, 0.90, 0.48, 0.96] },
    );
    push_glow_disc(
        out, pos, if aa { 0.045 } else { 0.11 }, right, up,
        if aa { [0.96, 0.98, 1.0, 0.65] } else { [1.0, 0.84, 0.36, 0.88] },
    );
}

/// Emit a camera-facing soft volumetric alpha-blended cloud billboard (smoke, turbulent fire,
/// flak airburst, toxic radiation/virus mist, or frothy water spray).
#[allow(clippy::too_many_arguments)]
pub fn push_soft_puff(
    alpha_out: &mut Vec<FxVertex3D>,
    center: Vec3,
    radius: f32,
    cam_right: Vec3,
    cam_up: Vec3,
    color: [f32; 4],
    seed: f32,
    age_t: f32,
    style: SmokeStyle,
) {
    let r = cam_right * radius;
    let u = cam_up * radius;
    let n = [seed, age_t, style as u8 as f32];
    let v0 = FxVertex3D { pos: (center - r - u).to_array(), normal: n, color, uv: [-1.0, -1.0] };
    let v1 = FxVertex3D { pos: (center + r - u).to_array(), normal: n, color, uv: [1.0, -1.0] };
    let v2 = FxVertex3D { pos: (center + r + u).to_array(), normal: n, color, uv: [1.0, 1.0] };
    let v3 = FxVertex3D { pos: (center - r + u).to_array(), normal: n, color, uv: [-1.0, 1.0] };
    alpha_out.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);
}

/// Emit a multi-spiked firearm / cannon starburst muzzle flash into `add_out`.
#[allow(clippy::too_many_arguments)]
pub fn push_muzzle_star(
    add_out: &mut Vec<FxVertex3D>,
    center: Vec3,
    radius: f32,
    cam_right: Vec3,
    cam_up: Vec3,
    color: [f32; 4],
    roll_rad: f32,
    spikes: f32,
) {
    let r = cam_right * radius;
    let u = cam_up * radius;
    let n = [roll_rad, spikes, 0.0];
    let v0 = FxVertex3D { pos: (center - r - u).to_array(), normal: n, color, uv: [-1.0, -8.5] };
    let v1 = FxVertex3D { pos: (center + r - u).to_array(), normal: n, color, uv: [1.0, -8.5] };
    let v2 = FxVertex3D { pos: (center + r + u).to_array(), normal: n, color, uv: [1.0, -6.5] };
    let v3 = FxVertex3D { pos: (center - r + u).to_array(), normal: n, color, uv: [-1.0, -6.5] };
    add_out.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);
}

/// Emit a 4-point optical diffraction star flare (Prism / Chrono / Tesla / Laser) into `add_out`.
pub fn push_star_flare(
    add_out: &mut Vec<FxVertex3D>,
    center: Vec3,
    radius: f32,
    cam_right: Vec3,
    cam_up: Vec3,
    color: [f32; 4],
    roll_rad: f32,
) {
    let r = cam_right * radius;
    let u = cam_up * radius;
    let n = [roll_rad, 4.0, 1.0];
    let v0 = FxVertex3D { pos: (center - r - u).to_array(), normal: n, color, uv: [-1.0, -8.5] };
    let v1 = FxVertex3D { pos: (center + r - u).to_array(), normal: n, color, uv: [1.0, -8.5] };
    let v2 = FxVertex3D { pos: (center + r + u).to_array(), normal: n, color, uv: [1.0, -6.5] };
    let v3 = FxVertex3D { pos: (center - r + u).to_array(), normal: n, color, uv: [-1.0, -6.5] };
    add_out.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);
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

/// A low house-colour skirt and a double-sided pennant remain visible when
/// the authored facade has no boards or its windows face away from the camera.
pub(crate) fn push_occupied_marker(
    out: &mut Vec<FxVertex3D>,
    min: Vec3,
    max: Vec3,
    ground: f32,
    house: [f32; 3],
    time: f32,
) {
    let start = out.len();
    let middle = (min + max) * 0.5;
    let center = Vec3::new(middle.x, ground, middle.z);
    let hw = ((max.x - min.x) * 0.5).max(0.34) + 0.075;
    let hz = ((max.z - min.z) * 0.5).max(0.34) + 0.075;
    let shade = |gain: f32| [house[0] * gain, house[1] * gain, house[2] * gain, 1.0];
    let y = Vec3::Y;
    let lift = 0.024;
    let span = (hw + hz).clamp(1.4, 4.8);
    let h = 0.057 + span * 0.006;
    for (side, depth, along, width) in [
        (Vec3::Z, hz, Vec3::X, hw),
        (-Vec3::Z, hz, -Vec3::X, hw),
        (Vec3::X, hw, -Vec3::Z, hz),
        (-Vec3::X, hw, Vec3::Z, hz),
    ] {
        let a = center + side * depth - along * width + y * lift;
        let b = a + along * (2. * width);
        let top = y * h;
        let inset = side * 0.09;
        push_fx_quad(out, a, b, b + top, a + top, shade(0.88));
        push_fx_quad(
            out,
            a + top,
            b + top,
            b + top - inset,
            a + top - inset,
            shade(1.06),
        );
    }
    let foot = Vec3::new(center.x, max.y.max(ground + 0.45), center.z);
    let mut mast = |lo: Vec3, hi: Vec3, r: f32, c: [f32; 4]| {
        for i in 0..6 {
            let edge = |n: i32| {
                let a = std::f32::consts::TAU * n as f32 / 6.;
                Vec3::new(a.cos() * r, 0., a.sin() * r)
            };
            let a = edge(i);
            let b = edge(i + 1);
            push_fx_quad(out, lo + a, hi + a, hi + b, lo + b, c);
        }
    };
    let tip = foot + y * (0.63 + span * 0.058);
    mast(foot - y * 0.28, tip, 0.019, [0.66, 0.68, 0.69, 1.]);
    mast(tip, tip + y * 0.052, 0.032, [0.88, 0.75, 0.39, 1.]);
    let length = 0.46 + 0.079 * span;
    let wind = time * 4.5 + center.x * 0.72 + center.z * 0.38;
    let cloth = |u: f32, v: f32| {
        let w = wind - u * 8.0 + v * 0.46;
        tip + Vec3::new(
            length * u,
            -0.035 - v * length * 0.58 - 0.055 * u * u + 0.035 * w.sin() * u,
            length * u * (0.32 + 0.18 * w.sin() + 0.06 * (w * 1.8).cos()),
        )
    };
    for i in 0..10 {
        let u = i as f32 / 10.;
        for j in 0..3 {
            let v = j as f32 / 3.;
            let c = shade(0.93 + 0.12 * (wind - 8. * u).cos());
            push_fx_quad(
                out,
                cloth(u, v),
                cloth(u + 0.1, v),
                cloth(u + 0.1, v + 1. / 3.),
                cloth(u, v + 1. / 3.),
                c,
            );
        }
    }
    for vert in &mut out[start..] {
        vert.uv[1] = -11.;
    }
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

/// Small DRAGON-style dart. Its long white trail is drawn from the actual
/// flight history, independently of the mesh and its current heading.
pub fn push_missile_dart_3d(
    out: &mut Vec<FxVertex3D>,
    cam_right: Vec3,
    cam_up: Vec3,
    pos: Vec3,
    dir: Vec3,
    _time_secs: f32,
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
    let len = 0.13 * scale;
    let r = 0.010 * scale;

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
        push_fx_tri(out, nose, a, b, nose_col);
        let a1 = tail_ring[i];
        let b1 = tail_ring[(i + 1) & 3];
        push_fx_quad(out, a, b, b1, a1, body_col);
    }
    // Tail cap so the body stays solid when seen from behind.
    push_fx_quad(
        out,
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
        push_fx_tri(out, a, b, tip, dark_col);
    }
}

/// Kirov bombs retain the heading of the airship while their centre falls.
pub fn push_falling_bomb_3d(
    out: &mut Vec<FxVertex3D>, pos: Vec3, heading: Vec3, scale: f32,
) {
    let axis = heading.normalize_or(Vec3::X);
    let side = axis.cross(Vec3::Y).normalize_or(Vec3::Z);
    let up = side.cross(axis);
    let profile = [(-0.29,0.035),(-0.16,0.105),(0.10,0.124),(0.18,0.122),
        (0.20,0.116),(0.27,0.084),(0.31,0.0)];
    let pt = |x:f32, radius:f32, i:usize| {
        let a = i as f32 * std::f32::consts::TAU / 10.;
        pos + (axis*x + (side*a.cos()+up*a.sin()) * radius) * scale
    };
    for (j,pair) in profile.windows(2).enumerate() {
        let [(x,r),(y,s)] = [pair[0],pair[1]];
        for i in 0..10 {
            let shade = 0.70 + 0.25 * ((i as f32 + 0.5)*0.628).sin();
            let color = if j == 3 { [0.68,0.54,0.17,1.0] }
                else { [0.22*shade,0.25*shade,0.18*shade,1.0] };
            push_fx_quad(out, pt(x,r,i),pt(x,r,i+1),pt(y,s,i+1),pt(y,s,i),color);
        }
    }
    for d in [side,up,-side,-up] {
        let base = pos-axis*0.28*scale;
        push_fx_quad(out,base,base+d*0.14*scale,base+(d*0.14+axis*0.05)*scale,
            base+axis*0.16*scale,[0.15,0.18,0.14,1.0]);
    }
}

pub fn push_storm_cloud_3d(
    alpha_out: &mut Vec<FxVertex3D>,
    add_out: &mut Vec<FxVertex3D>,
    cam_forward: Vec3,
    cam_right: Vec3,
    cam_up: Vec3,
    center: Vec3,
    seed: u64,
    time_secs: f32,
) {
    // Cluster of 14 overlapping volumetric dark thunderhead clouds gently churning in wind.
    for i in 0..14u64 {
        let ang = (i as f32 / 14.0) * std::f32::consts::TAU
            + time_secs * (0.35 + 0.06 * (i % 3) as f32)
            + hash_signed(seed, i, 1) * std::f32::consts::PI;
        let radial = if i < 2 {
            0.25 * (i as f32)
        } else {
            0.70 + 0.85 * (0.5 + 0.5 * hash_signed(seed, i, 2))
        };
        let dy = if i < 2 {
            0.35
        } else {
            0.30 * hash_signed(seed, i, 3) + 0.12 * (time_secs * 1.2 + i as f32).sin()
        };
        let puff_pos = center + Vec3::new(ang.cos() * radial, dy, ang.sin() * radial);
        let puff_r = if i < 2 {
            1.65
        } else {
            1.05 + 0.45 * (0.5 + 0.5 * hash_signed(seed, i, 4))
        };
        let shade = 0.12 + 0.09 * (0.5 + 0.5 * hash_signed(seed, i, 5));
        let pseed = 0.5 + 0.5 * hash_signed(seed, i, 6);
        let swirl_t = (time_secs * 0.12 + pseed).fract();
        push_soft_puff(
            alpha_out,
            puff_pos,
            puff_r,
            cam_right,
            cam_up,
            [shade * 0.92, shade * 0.95, shade * 1.42, 0.78],
            pseed,
            swirl_t,
            SmokeStyle::Smoke,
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

/// Emit the Iron Curtain (`NAIRON`) 1-minute charging & ready 3D VFX:
/// dense cascading white energy filaments pouring downward from the crimson-red sphere
/// onto the central containment ring, plus subtle crimson-white plasma shimmer.
#[allow(clippy::too_many_arguments)]
pub fn push_iron_curtain_ready_fx(
    out: &mut Vec<FxVertex3D>,
    orb_center: Vec3,
    base_center: Vec3,
    orb_radius: f32,
    cam_forward: Vec3,
    cam_right: Vec3,
    cam_up: Vec3,
    t_anim: f32,
    intensity: f32,
    seed: u64,
) {
    let charge = intensity.clamp(0.0, 1.0);
    if charge <= 0.02 {
        return;
    }
    let top_y = orb_center.y - orb_radius * 0.14;
    let bot_y = base_center.y;
    let span_y = (top_y - bot_y).max(0.15);
    let r_top = orb_radius * 0.88;
    let r_bot = orb_radius * 0.72;

    // 36 dense white cascading filaments pouring rapidly downward from the glowing red orb
    const STREAMS: usize = 36;
    for i in 0..STREAMS {
        let fi = i as f32;
        let h0 = hash_signed(seed, i as u64, 11) * 0.5 + 0.5;
        let h1 = hash_signed(seed, i as u64, 23) * 0.5 + 0.5;
        let base_ang = (fi / STREAMS as f32) * std::f32::consts::TAU + h0 * 0.14;
        let sway = (t_anim * (2.6 + h1 * 1.4) + fi * 0.9).sin() * 0.030;
        let ang = base_ang + sway;
        let radial_jitter = 0.76 + 0.28 * h1;

        let dir_xz = Vec3::new(ang.cos(), 0.0, ang.sin());
        let p_top = Vec3::new(orb_center.x, top_y, orb_center.z)
            + dir_xz * (r_top * radial_jitter);
        let p_bot = Vec3::new(base_center.x, bot_y, base_center.z)
            + dir_xz * (r_bot * radial_jitter);

        // Two staggered white energy pulses cascading downward along each filament
        for pulse_idx in 0..2 {
            let spd = 1.75 + 0.75 * h0;
            let phase = (t_anim * spd + h1 + pulse_idx as f32 * 0.5).fract();
            let seg_len = 0.38 + 0.18 * charge;
            let t0 = (phase - seg_len).clamp(0.0, 1.0);
            let t1 = phase.clamp(0.0, 1.0);
            if t1 - t0 < 0.03 {
                continue;
            }
            let a = p_top.lerp(p_bot, t0);
            let b = p_top.lerp(p_bot, t1);
            let edge_fade = (t1 * std::f32::consts::PI).sin().clamp(0.28, 1.0);
            let alpha = charge * edge_fade * (0.72 + 0.28 * h0);
            // Soft crimson-white outer halo
            push_beam_segment(
                out,
                a,
                b,
                cam_forward,
                0.028 * (0.75 + 0.25 * charge),
                [1.0, 0.38, 0.30, alpha * 0.38],
            );
            // Crisp dense pure-white energy line pouring straight down from the red orb
            push_beam_segment(
                out,
                a,
                b,
                cam_forward,
                0.015 * (0.78 + 0.22 * charge),
                [1.0, 0.99, 0.99, alpha * 0.98],
            );
        }
        // Continuous white filament curtain backbone for unmistakable density
        if i % 2 == 0 {
            let backbone_a = charge * (0.30 + 0.14 * (t_anim * 6.0 + fi).sin().abs());
            push_beam_segment(
                out,
                p_top,
                p_bot,
                cam_forward,
                0.010,
                [1.0, 0.96, 0.96, backbone_a],
            );
        }
    }

    // Glowing white-crimson impact ring where the dense cascade strikes the containment base
    const RING_SEGS: usize = 20;
    let ring_r = r_bot * 0.92;
    let ring_y = bot_y + span_y * 0.04;
    let ring_pulse = 0.78 + 0.22 * (t_anim * 6.4).sin();
    for i in 0..RING_SEGS {
        let a0 = (i as f32 / RING_SEGS as f32) * std::f32::consts::TAU + t_anim * 1.4;
        let a1 = ((i + 1) as f32 / RING_SEGS as f32) * std::f32::consts::TAU + t_anim * 1.4;
        let p0 = Vec3::new(base_center.x + a0.cos() * ring_r, ring_y, base_center.z + a0.sin() * ring_r);
        let p1 = Vec3::new(base_center.x + a1.cos() * ring_r, ring_y, base_center.z + a1.sin() * ring_r);
        push_beam_segment(
            out,
            p0,
            p1,
            cam_forward,
            0.036,
            [1.0, 0.22, 0.14, 0.45 * charge * ring_pulse],
        );
        push_beam_segment(
            out,
            p0,
            p1,
            cam_forward,
            0.014,
            [1.0, 0.92, 0.90, 0.72 * charge * ring_pulse],
        );
    }
    // Subtle crimson aura flare beneath the glowing red sphere
    push_glow_disc(
        out,
        orb_center - Vec3::Y * (orb_radius * 0.18),
        orb_radius * 1.32,
        cam_right,
        cam_up,
        [1.0, 0.14, 0.08, 0.34 * charge * ring_pulse],
    );
}

/// Emit the Weather Control Device (`GAWEAT`) 1-minute charging & ready 3D VFX:
/// authentic RA2 fine forked electric cyan-white / ice-blue lightning clusters crawling
/// across the 5 ionized cyan-green spheres and snapping in sharp atmospheric discharges.
#[allow(clippy::too_many_arguments)]
pub fn push_weather_control_ready_fx(
    out: &mut Vec<FxVertex3D>,
    top_orb: Vec3,
    outer_orbs: [Vec3; 4],
    orb_radius: f32,
    cam_forward: Vec3,
    cam_right: Vec3,
    cam_up: Vec3,
    t_anim: f32,
    intensity: f32,
    seed: u64,
) {
    let charge = intensity.clamp(0.0, 1.0);
    if charge <= 0.02 {
        return;
    }
    let snap = (t_anim * 15.0) as u64;

    // 1. Razor-thin forked high-voltage electric arcs leaping from the 4 outer cyan-green orbs to the top orb
    for (idx, &outer) in outer_orbs.iter().enumerate() {
        let s = snap.wrapping_mul(37).wrapping_add(seed).wrapping_add((idx as u64) * 97);
        let active = (s % 5) < if charge > 0.8 { 4 } else { 3 };
        if !active {
            continue;
        }
        let to_top = (top_orb - outer).normalize_or_zero();
        let p_from = outer + to_top * (orb_radius * 0.44) + Vec3::Y * 0.05;
        let p_to = top_orb - to_top * (orb_radius * 0.78)
            + Vec3::new(
                hash_signed(s, 1, 3) * orb_radius * 0.36,
                hash_signed(s, 2, 5) * orb_radius * 0.32,
                hash_signed(s, 3, 7) * orb_radius * 0.36,
            );
        push_tesla_arc_cluster_3d(
            out,
            p_from,
            p_to,
            cam_forward,
            cam_right,
            cam_up,
            s,
            0.78 * charge,
            0.68,
            true,
        );
    }

    // 2. Crisp branching lightning crawling around the giant top sphere & jumping between adjacent outer spheres
    for k in 0..3u64 {
        let s = snap.wrapping_mul(53).wrapping_add(seed ^ 0x4A29).wrapping_add(k * 131);
        let a0 = ((s % 360) as f32).to_radians();
        let a1 = a0 + 1.15 + (hash_signed(s, 4, 9) * 0.5 + 0.5) * 1.1;
        let p0 = top_orb + Vec3::new(a0.cos() * orb_radius * 0.92, hash_signed(s, 5, 11) * orb_radius * 0.45, a0.sin() * orb_radius * 0.92);
        let p1 = if k == 0 {
            // Sharp upward/outward atmospheric corona discharge
            p0 + Vec3::new(a0.cos(), 0.55 + (hash_signed(s, 6, 13) * 0.5 + 0.5) * 0.65, a0.sin()).normalize() * (orb_radius * (1.25 + 0.75 * charge))
        } else {
            // Surface-hugging high-voltage arc wrapping around the top orb
            top_orb + Vec3::new(a1.cos() * orb_radius * 0.95, hash_signed(s, 7, 17) * orb_radius * 0.50, a1.sin() * orb_radius * 0.95)
        };
        push_tesla_arc_cluster_3d(
            out,
            p0,
            p1,
            cam_forward,
            cam_right,
            cam_up,
            s ^ 0x9F11,
            0.72 * charge,
            0.62,
            true,
        );
    }

    // Subtle cool cyan-green ionized aura enveloping the top orb
    let pulse = 0.80 + 0.20 * (t_anim * 7.2).sin();
    push_glow_disc(
        out,
        top_orb,
        orb_radius * 1.44,
        cam_right,
        cam_up,
        [0.14, 0.96, 0.56, 0.26 * charge * pulse],
    );
}

/// Emit the Chronosphere (`GACSPH`) 1-minute charging & ready 3D VFX inside the half-open dome
/// (authentic RA2 `GACSPH_G`): glowing inner hemispherical teleport orb crackling with electric
/// white-blue webs, spinning cutaway energy coils along the open arch, and bright cyan floor glow.
#[allow(clippy::too_many_arguments)]
pub fn push_chronosphere_ready_fx(
    out: &mut Vec<FxVertex3D>,
    core_center: Vec3,
    chamber_radius: f32,
    cam_forward: Vec3,
    cam_right: Vec3,
    cam_up: Vec3,
    t_anim: f32,
    open_frac: f32,
    intensity: f32,
    seed: u64,
) {
    let vis = (open_frac * intensity).clamp(0.0, 1.0);
    if vis <= 0.04 {
        return;
    }
    let pulse = 0.85 + 0.15 * (t_anim * 5.8).sin();
    let r_base = chamber_radius * (0.76 + 0.24 * open_frac);

    // 1. Glowing Chronosphere inner teleport sphere & bright floor energy spill (`GACSPH_G`)
    push_glow_disc(
        out,
        core_center,
        r_base * 0.78 * pulse,
        cam_right,
        cam_up,
        [0.14, 0.82, 1.0, 0.58 * vis],
    );
    push_glow_disc(
        out,
        core_center,
        r_base * 0.38 * pulse,
        cam_right,
        cam_up,
        [0.88, 0.98, 1.0, 0.92 * vis],
    );
    push_star_flare(
        out,
        core_center,
        r_base * 0.72 * pulse,
        cam_right,
        cam_up,
        [0.48, 0.95, 1.0, 0.90 * vis],
        t_anim * 2.1,
    );
    // Cyan ground reflection pool beneath the open front shutter
    push_shockwave_ring(
        out,
        Vec3::new(core_center.x, core_center.y - r_base * 0.42, core_center.z),
        r_base * 0.96,
        [0.16, 0.88, 1.0, 0.46 * vis * pulse],
    );

    // 2. Rotating electric Chronosphere coils framing the exposed teleport core
    const COIL_SPECS: [(f32, f32, f32, f32); 3] = [
        (0.94, 0.14, 0.0, 2.8),
        (0.84, 0.62, 0.25, -3.4),
        (0.76, -0.58, -0.30, 4.0),
    ];
    const RING_SEGS: usize = 24;
    for (ci, &(rmul, tx, tz, spd)) in COIL_SPECS.iter().enumerate() {
        let r = r_base * rmul;
        let spin_yaw = t_anim * spd + ci as f32 * 1.1;
        let rot = glam::Mat3::from_rotation_y(spin_yaw)
            * glam::Mat3::from_rotation_x(tx)
            * glam::Mat3::from_rotation_z(tz);
        for s in 0..RING_SEGS {
            let a0 = (s as f32 / RING_SEGS as f32) * std::f32::consts::TAU;
            let a1 = ((s + 1) as f32 / RING_SEGS as f32) * std::f32::consts::TAU;
            let p0 = core_center + rot * Vec3::new(a0.cos() * r, 0.0, a0.sin() * r);
            let p1 = core_center + rot * Vec3::new(a1.cos() * r, 0.0, a1.sin() * r);
            push_beam_segment(out, p0, p1, cam_forward, 0.030, [0.16, 0.84, 1.0, 0.56 * vis]);
            push_beam_segment(out, p0, p1, cam_forward, 0.012, [0.88, 0.99, 1.0, 0.92 * vis]);
        }
        if ci == 0 {
            for n_idx in 0..6 {
                let na = (n_idx as f32 / 6.0) * std::f32::consts::TAU;
                let np = core_center + rot * Vec3::new(na.cos() * r, 0.0, na.sin() * r);
                push_star_flare(out, np, 0.12 * vis, cam_right, cam_up, [0.78, 0.98, 1.0, 0.92 * vis], t_anim * 3.0 + n_idx as f32);
            }
        }
    }

    // 3. Intense white-blue chrono-lightning web crackling across the exposed inner orb (`GACSPH_G`)
    let snap = (t_anim * 14.0) as u64;
    for k in 0..4u64 {
        let s = snap.wrapping_mul(41).wrapping_add(seed).wrapping_add(k * 79);
        let a0 = t_anim * 2.4 + (k as f32) * (std::f32::consts::TAU * 0.25) + hash_signed(s, 1, 2) * 0.4;
        let a1 = a0 + 1.45;
        let p0 = core_center + Vec3::new(a0.cos() * r_base * 0.82, hash_signed(s, 2, 3) * r_base * 0.38, a0.sin() * r_base * 0.82);
        let p1 = core_center + Vec3::new(a1.cos() * r_base * 0.65, hash_signed(s, 3, 5) * r_base * 0.35, a1.sin() * r_base * 0.65);
        push_tesla_arc_cluster_3d(
            out,
            p0,
            p1,
            cam_forward,
            cam_right,
            cam_up,
            s,
            0.74 * vis,
            0.60,
            true,
        );
    }
}

/// Emit the Nuclear Missile Silo (`NAMISL`) armed/open launch shaft warm radioactive glow.
#[allow(clippy::too_many_arguments)]
pub fn push_nuke_silo_ready_fx(
    out: &mut Vec<FxVertex3D>,
    pit_center: Vec3,
    pit_radius: f32,
    cam_forward: Vec3,
    cam_right: Vec3,
    cam_up: Vec3,
    t_anim: f32,
    open_frac: f32,
    intensity: f32,
) {
    let vis = (open_frac * intensity).clamp(0.0, 1.0);
    if vis <= 0.04 {
        return;
    }
    let pulse = 0.78 + 0.22 * (t_anim * 4.4).sin();
    const SEGS: usize = 16;
    for i in 0..SEGS {
        let a0 = (i as f32 / SEGS as f32) * std::f32::consts::TAU;
        let a1 = ((i + 1) as f32 / SEGS as f32) * std::f32::consts::TAU;
        let p0 = pit_center + Vec3::new(a0.cos() * pit_radius, 0.05, a0.sin() * pit_radius);
        let p1 = pit_center + Vec3::new(a1.cos() * pit_radius, 0.05, a1.sin() * pit_radius);
        push_beam_segment(
            out,
            p0,
            p1,
            cam_forward,
            0.055,
            [1.0, 0.36, 0.06, 0.42 * vis * pulse],
        );
    }
    push_glow_disc(
        out,
        pit_center + Vec3::Y * 0.18,
        pit_radius * 1.45,
        cam_right,
        cam_up,
        [1.0, 0.42, 0.10, 0.34 * vis * pulse],
    );
}

/// Emit Genetic Mutator (`YAGNTC`) / Psychic Dominator (`YAPPET`/`YAPPPT`) 1-minute & ready VFX:
/// - Genetic Mutator (`YAGNTC_F` authentic YR): vivid **purple-white double-helix spiral** coiling
///   tightly all the way up the extended spire into a blazing purple-white top plasma orb!
/// - Psychic Dominator (`YAPPET_G` authentic YR): blazing magenta-purple psychic brain/orb core
///   pulsing inside the crown cage with violet psychic arcs.
#[allow(clippy::too_many_arguments)]
pub fn push_yuri_superweapon_ready_fx(
    out: &mut Vec<FxVertex3D>,
    spire_top: Vec3,
    spire_base: Vec3,
    radius: f32,
    cam_forward: Vec3,
    cam_right: Vec3,
    cam_up: Vec3,
    t_anim: f32,
    intensity: f32,
    is_genetic: bool,
    seed: u64,
) {
    let vis = intensity.clamp(0.0, 1.0);
    if vis <= 0.04 {
        return;
    }
    let pulse = 0.84 + 0.16 * (t_anim * 5.6).sin();
    let main_col = [0.88, 0.18, 1.0];
    let core_col = [1.0, 0.93, 1.0];

    if is_genetic {
        // Authentic YR `YAGNTC_F`: TWO continuous glowing purple-white double-helix spirals
        // coiling smoothly upward from the base of the extended spire to the blazing top orb!
        const HELIX_SEGS: usize = 44;
        const TURNS: f32 = 2.4;
        for strand in 0..2 {
            let strand_off = strand as f32 * std::f32::consts::PI;
            let mut prev = Vec3::ZERO;
            for i in 0..=HELIX_SEGS {
                let u = i as f32 / HELIX_SEGS as f32;
                let r = radius * (1.05 - 0.58 * u) * (0.92 + 0.08 * (u * 12.0 - t_anim * 5.0).sin());
                let ang = u * TURNS * std::f32::consts::TAU - t_anim * 4.2 + strand_off;
                let base_p = spire_base.lerp(spire_top, u);
                let pt = base_p + Vec3::new(ang.cos() * r, 0.0, ang.sin() * r);
                if i > 0 {
                    let taper = (u * std::f32::consts::PI).sin().clamp(0.35, 1.0);
                    let a = vis * taper;
                    // Rich vivid magenta-purple outer glow
                    push_beam_segment(
                        out,
                        prev,
                        pt,
                        cam_forward,
                        0.046 * (0.75 + 0.25 * pulse),
                        [main_col[0], main_col[1], main_col[2], 0.62 * a],
                    );
                    // Blazing crisp purple-white helix core
                    push_beam_segment(
                        out,
                        prev,
                        pt,
                        cam_forward,
                        0.018,
                        [core_col[0], core_col[1], core_col[2], 0.98 * a],
                    );
                }
                prev = pt;
            }
        }
        // Blazing purple-white plasma orb at the top node of the extended Genetic Mutator spire!
        push_glow_disc(
            out,
            spire_top,
            radius * 0.78 * pulse,
            cam_right,
            cam_up,
            [0.86, 0.20, 1.0, 0.72 * vis],
        );
        push_glow_disc(
            out,
            spire_top,
            radius * 0.42 * pulse,
            cam_right,
            cam_up,
            [1.0, 0.94, 1.0, 0.98 * vis],
        );
        push_star_flare(
            out,
            spire_top,
            radius * 0.85 * pulse,
            cam_right,
            cam_up,
            [0.95, 0.58, 1.0, 0.92 * vis],
            t_anim * 2.2,
        );
    } else {
        // Authentic YR `YAPPET_G` Psychic Dominator: blazing magenta-purple psychic core orb
        // pulsing inside the crown cage + crackling violet psychic tendrils
        let orb_ctr = spire_base.lerp(spire_top, 0.52);
        push_glow_disc(
            out,
            orb_ctr,
            radius * 0.92 * pulse,
            cam_right,
            cam_up,
            [0.88, 0.16, 1.0, 0.68 * vis],
        );
        push_glow_disc(
            out,
            orb_ctr,
            radius * 0.48 * pulse,
            cam_right,
            cam_up,
            [1.0, 0.90, 1.0, 0.96 * vis],
        );
        push_star_flare(
            out,
            orb_ctr,
            radius * 0.96 * pulse,
            cam_right,
            cam_up,
            [0.94, 0.42, 1.0, 0.92 * vis],
            t_anim * 2.6,
        );
        let snap = (t_anim * 12.0) as u64;
        let decay = ((0.60 + 0.40 * vis) * 65536.0) as i32;
        for k in 0..3u64 {
            let s = snap.wrapping_mul(43).wrapping_add(seed).wrapping_add(k * 97);
            let a = ((s % 360) as f32).to_radians();
            let p0 = orb_ctr + Vec3::new(a.cos() * radius * 0.88, hash_signed(s, 1, 3) * 0.25, a.sin() * radius * 0.88);
            push_electric_bolt_3d(out, p0, orb_ctr, cam_forward, (s & 0xFFFF) as i32, decay, main_col, core_col);
        }
    }
}

/// Warhead-power-driven 3D volumetric explosion & combat impact VFX set.
/// Built directly on the engine's soft-particle blackbody fire, sunlit smoke,
/// combat-light scattering, tumbling shrapnel & shoreline-clipped water ripple systems.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WarheadVfxKind {
    /// Light attack / small-arms / MG impact (`PIFF` / `PIFFPIFF`).
    SmallArmsHit,
    /// Tank cannon / AP shell hitting armored hull (`S_CLSN16` / `S_CLSN22`).
    TankHit,
    /// Ground detonation scaled by warhead damage & spread (`EXPLOMED` / `TWLT070`).
    GroundExplosion,
    /// Water impact geyser & concentric foam rings (`H2O_EXP1/2/3`).
    WaterSplash,
    /// Elite Dreadnought / Elite V3 tactical mini mushroom cloud (`MININUKE`).
    MiniMushroom,
    /// Nuclear power plant meltdown mushroom cloud (`NANRCT` -> `NukePayload` -> `NUKEANIM`).
    ReactorMeltdown,
    /// Pre-detonation nuclear buildup flash (`NUKEBALL`, `Report=NukeIntro` — NO mushroom cloud!).
    NukeIntroFlash,
    /// Full nuclear missile mushroom cloud (`NUKEANIM`).
    NukeMushroom,
    /// Demolition Truck radioactive emerald-white burst + green droplets (`DEMTEXP`).
    DemoTruckBlast,
    /// Apocalypse tank AP impact: fiery orange-red burst + horizontal golden sparks (`APOCEXP`).
    ApocHit,
    /// Elite tank cannon blast: flat glowing orange-yellow ring + vertical flame jet (`VTEXPLOD`).
    EliteCannonBlast,
    /// Anti-air Flak cannon / Flak Track dark jagged airburst (`SMKPUFF` / `HTRKPUFF`).
    FlakBurst,
    /// Tesla / electric impact: sharp white-ice-blue jagged arcs (`TSTIMPCT`).
    TeslaImpact,
    /// Iron Curtain activation / impact: vivid crimson spoked web ring (`IRONFX`).
    IronCurtainPulse,
    /// Chaos Drone hallucinogenic gas: 6 radiating coral-red tendrils (`CDGAS`).
    ChaosGas,
    /// Mind Control wave: expanding sky-blue/periwinkle ring (`YURICNTL`).
    MindControlRing,
    /// Virus Sniper toxic gas cloud (`TXGASG` / `VirusCloud1`).
    VirusGasCloud,
}

/// Physical scaling parameters derived from RA2 warhead `damage` and `cell_spread`.
#[derive(Clone, Copy, Debug)]
pub struct WarheadBlastProfile {
    /// Blast radius in world cells (typically derived from `cell_spread`).
    pub radius: f32,
    /// Relative detonation power (`0.35` light .. `1.0` tank .. `2.2` heavy .. `4.5+` nuke).
    pub power: f32,
}

impl WarheadBlastProfile {
    pub fn from_warhead(damage: i32, cell_spread: f32) -> Self {
        let p = (damage.max(10) as f32 / 100.0).clamp(0.35, 5.5);
        let r = (cell_spread.max(0.35) * 0.72).clamp(0.35, 6.5);
        Self { radius: r, power: p }
    }
}

impl Vfx3dState {
    /// Spawn a modern-warfare, warhead-power-scaled 3D volumetric explosion/impact effect.
    /// Designed for user review before switching stock SHP billboards over in `view_3d.rs`.
    pub fn spawn_warhead_vfx(
        &mut self,
        kind: WarheadVfxKind,
        pos: Vec3,
        impact_normal: Vec3,
        profile: WarheadBlastProfile,
        terrain: Option<&ResolvedTerrainGrid>,
    ) {
        let p = profile.power.clamp(0.30, 5.5);
        let r = profile.radius.clamp(0.30, 6.5);
        let n_dir = impact_normal.normalize_or(Vec3::Y);

        let add_puff = |s: &mut Vfx3dState, puff: SmokePuff| s.push_puff_capped(puff);
        match kind {
            WarheadVfxKind::SmallArmsHit => {
                // Faithful to retail PIFFPIFF.SHP: crisp punchy cluster of bright golden-yellow sparks + subtle puff
                self.fireballs.push(FireballBurst {
                    pos: pos + n_dir * 0.08,
                    age: 0.0,
                    duration: 0.18,
                    max_radius: 0.32 * p.sqrt().clamp(0.75, 1.3),
                    color: [1.0, 0.90, 0.38],
                    ring_radius: 0.0,
                    spill: Some(0.55),
                });
                for i in 0..18 {
                    let ang = (i as f32 / 18.0) * std::f32::consts::TAU + self.next_rand() * 0.35;
                    let cone = 0.52 + 0.85 * self.next_rand();
                    let ry = 0.18 + self.next_rand() * 0.58;
                    let spd = 2.8 + self.next_rand() * 5.2;
                    let hot = self.next_rand();
                    let col = if hot > 0.45 {
                        [1.0, 0.86, 0.22]
                    } else if hot > 0.15 {
                        [1.0, 0.54, 0.08]
                    } else {
                        [0.85, 0.26, 0.04]
                    };
                    let spark_r = 0.011 + self.next_rand() * 0.008;
                    let dur = 0.18 + self.next_rand() * 0.16;
                    let seed = self.next_rand();
                    let dir = (n_dir * 0.88 + Vec3::new(ang.cos(), ry, ang.sin()).normalize_or(Vec3::X) * cone).normalize_or(Vec3::Y);
                    add_puff(self, SmokePuff {
                        pos: pos + n_dir * 0.06,
                        vel: dir * spd,
                        radius: spark_r,
                        grow_rate: -0.02,
                        drag: 2.0,
                        gravity: 9.5,
                        color: col,
                        alpha: 1.0,
                        age: 0.0,
                        duration: dur,
                        seed,
                        style: SmokeStyle::Fire,
                        is_ember: true,
                        is_spark_streak: true,
                    });
                }
                // Tight golden spark-pop core puffs matching PIFFPIFF cluster silhouette
                for i in 0..5 {
                    let ang = (i as f32 / 5.0) * std::f32::consts::TAU + self.next_rand() * 0.5;
                    let off = 0.05 + self.next_rand() * 0.10;
                    let vy = 0.8 + self.next_rand() * 0.9;
                    let rad = 0.14 + self.next_rand() * 0.08;
                    let dur = 0.24 + self.next_rand() * 0.14;
                    let seed = self.next_rand();
                    let py = 0.09 + self.next_rand() * 0.08;
                    add_puff(self, SmokePuff {
                        pos: pos + Vec3::new(ang.cos() * off, py, ang.sin() * off),
                        vel: n_dir * vy + Vec3::new(ang.cos() * 0.5, 0.0, ang.sin() * 0.5),
                        radius: rad,
                        grow_rate: 0.26,
                        drag: 2.2,
                        gravity: 0.2,
                        color: if i < 3 { [1.0, 0.88, 0.34] } else { [0.58, 0.52, 0.44] },
                        alpha: if i < 3 { 0.98 } else { 0.65 },
                        age: 0.0,
                        duration: dur,
                        seed,
                        style: if i < 3 { SmokeStyle::Fire } else { SmokeStyle::Smoke },
                        is_ember: false,
                        is_spark_streak: false,
                    });
                }
            }
            WarheadVfxKind::TankHit => {
                // Faithful to retail S_CLSN22.SHP / S_CLSN16.SHP:
                // compact intense white-yellow flash + sharp ricochet spark fan + crisp charcoal smoke cap
                // rising right above a glowing amber impact core (NO giant flying black Lego cubes!)
                let s = p.sqrt().clamp(0.85, 1.45);
                self.fireballs.push(FireballBurst {
                    pos: pos + n_dir * 0.10,
                    age: 0.0,
                    duration: 0.28,
                    max_radius: 0.52 * s,
                    color: [1.0, 0.88, 0.36],
                    ring_radius: 0.72 * s,
                    spill: Some(1.15),
                });
                // Razor-sharp incandescent molten tungsten ricochet jet
                for _ in 0..32 {
                    let ang = self.next_rand() * std::f32::consts::TAU;
                    let spread = 0.45 + 1.10 * self.next_rand();
                    let ry = 0.14 + self.next_rand() * 0.68;
                    let spd = (4.2 + self.next_rand() * 8.2) * s;
                    let hot_pick = self.next_rand();
                    let col = if hot_pick > 0.50 {
                        [1.0, 0.88, 0.30]
                    } else if hot_pick > 0.18 {
                        [1.0, 0.58, 0.10]
                    } else {
                        [0.95, 0.28, 0.04]
                    };
                    let spark_r = (0.010 + self.next_rand() * 0.007) * s;
                    let dur = 0.22 + self.next_rand() * 0.24;
                    let seed = self.next_rand();
                    let tang = Vec3::new(ang.cos(), ry, ang.sin()).normalize_or(Vec3::X);
                    let dir = (n_dir * 0.72 + tang * spread).normalize_or(Vec3::Y);
                    add_puff(self, SmokePuff {
                        pos: pos + n_dir * 0.07,
                        vel: dir * spd,
                        radius: spark_r,
                        grow_rate: -0.02,
                        drag: 1.55,
                        gravity: 10.2,
                        color: col,
                        alpha: 1.0,
                        age: 0.0,
                        duration: dur,
                        seed,
                        style: SmokeStyle::Fire,
                        is_ember: true,
                        is_spark_streak: true,
                    });
                }
                // Stubborn glowing amber-orange core at base (exact S_CLSN22 signature!)
                for i in 0..5 {
                    let ang = (i as f32 / 5.0) * std::f32::consts::TAU + self.next_rand() * 0.4;
                    let off = (0.04 + self.next_rand() * 0.07) * s;
                    let rad = (0.20 + self.next_rand() * 0.06) * s;
                    let dur = 0.42 + self.next_rand() * 0.13;
                    let seed = self.next_rand();
                    let vy_core = (0.26 + self.next_rand() * 0.36) * s;
                    add_puff(self, SmokePuff {
                        pos: pos + Vec3::new(ang.cos() * off, 0.11 * s, ang.sin() * off),
                        vel: n_dir * vy_core + Vec3::new(ang.cos() * 0.13, 0.0, ang.sin() * 0.13),
                        radius: rad,
                        grow_rate: 0.11 * s,
                        drag: 2.0,
                        gravity: -0.10,
                        color: if i < 2 { [1.0, 0.90, 0.40] } else { [0.96, 0.48, 0.08] },
                        alpha: 0.96,
                        age: 0.0,
                        duration: dur,
                        seed,
                        style: SmokeStyle::Fire,
                        is_ember: false,
                        is_spark_streak: false,
                    });
                }
                // Crisp rising charcoal-grey smoke cap directly above the glowing amber core (S_CLSN22!)
                for i in 0..7 {
                    let frac = i as f32 / 6.0;
                    let ang = (i as f32) * 2.399963 + self.next_rand() * 0.4;
                    let lat = (0.12 + frac * 0.28) * s;
                    let up = (0.76 + frac * 0.88) * s;
                    let rad = (0.20 + frac * 0.08) * s;
                    let dur = 0.95 + self.next_rand() * 0.35;
                    let seed = self.next_rand();
                    add_puff(self, SmokePuff {
                        pos: pos + Vec3::new(ang.cos() * 0.07 * s, (0.19 + frac * 0.18) * s, ang.sin() * 0.07 * s),
                        vel: n_dir * up + Vec3::new(ang.cos() * lat, 0.15, ang.sin() * lat),
                        radius: rad,
                        grow_rate: 0.18 * s,
                        drag: 1.55,
                        gravity: -0.22,
                        color: [0.19, 0.19, 0.20],
                        alpha: 0.78,
                        age: 0.0,
                        duration: dur,
                        seed,
                        style: SmokeStyle::Smoke,
                        is_ember: false,
                        is_spark_streak: false,
                    });
                }
                // Crisp small dark soot/armor shards visible in 3D space
                self.spawn_debris_chunks(pos + n_dir * 0.08, [0.22, 0.20, 0.19], 8, 5.2 * s);
            }
            WarheadVfxKind::GroundExplosion => {
                // Balanced midpoint between retail RA2 readability and modern volumetric punch
                // (~1.4-2.6 cells wide for medium/heavy explosions, capped so smoke never blankets the screen!)
                let s = (0.58 + p * 0.34).clamp(0.58, 1.85);
                let ring_r = (r * 1.15).clamp(0.85, 2.2);
                self.fireballs.push(FireballBurst {
                    pos: pos + Vec3::Y * (0.18 * s),
                    age: 0.0,
                    duration: (0.46 + 0.22 * s).clamp(0.45, 0.92),
                    max_radius: 0.50 * s,
                    color: [1.0, 0.80, 0.24],
                    ring_radius: ring_r,
                    spill: Some((0.70 + 0.22 * s).clamp(0.68, 1.15)),
                });
                let fire_n = (6.0 + 3.0 * s).round().clamp(6.0, 12.0) as usize;
                for i in 0..fire_n {
                    let ang = (i as f32 / fire_n as f32) * std::f32::consts::TAU + self.next_rand() * 0.45;
                    let off = (0.08 + self.next_rand() * 0.22) * s;
                    let oy = (0.10 + self.next_rand() * 0.22) * s;
                    let vy = (0.70 + self.next_rand() * 0.95) * s;
                    let rad = (0.26 + self.next_rand() * 0.15) * s;
                    let core = i < (fire_n / 3).max(2);
                    let col = if core { [1.0, 0.90, 0.36] } else { [0.96, 0.48, 0.08] };
                    let dur = (0.56 + self.next_rand() * 0.26) * s.sqrt();
                    let seed = self.next_rand();
                    add_puff(self, SmokePuff {
                        pos: pos + Vec3::new(ang.cos() * off, oy, ang.sin() * off),
                        vel: Vec3::new(ang.cos() * 0.32 * s, vy, ang.sin() * 0.32 * s),
                        radius: rad,
                        grow_rate: 0.24 * s,
                        drag: 1.50,
                        gravity: -0.48,
                        color: col,
                        alpha: 0.96,
                        age: 0.0,
                        duration: dur,
                        seed,
                        style: SmokeStyle::Fire,
                        is_ember: false,
                        is_spark_streak: false,
                    });
                }
                let smoke_n = (7.0 + 4.0 * s).round().clamp(7.0, 13.0) as usize;
                for i in 0..smoke_n {
                    let frac = i as f32 / smoke_n as f32;
                    let ang = (i as f32) * 2.399963 + self.next_rand() * 0.35;
                    let rad_off = (0.16 + frac * 0.34) * s;
                    let seed = self.next_rand();
                    add_puff(self, SmokePuff {
                        pos: pos + Vec3::new(ang.cos() * rad_off, (0.28 + frac * 0.40) * s, ang.sin() * rad_off),
                        vel: Vec3::new(ang.cos() * (0.36 + 0.22 * frac) * s, (0.62 + frac * 0.85) * s, ang.sin() * (0.36 + 0.22 * frac) * s),
                        radius: (0.22 + frac * 0.14) * s,
                        grow_rate: (0.16 + 0.10 * frac) * s,
                        drag: 1.12,
                        gravity: -0.22,
                        color: if frac < 0.45 { [0.20, 0.20, 0.21] } else { [0.34, 0.34, 0.35] },
                        alpha: 0.74,
                        age: 0.0,
                        duration: (1.05 + frac * 0.65) * s.sqrt(),
                        seed,
                        style: SmokeStyle::Smoke,
                        is_ember: false,
                        is_spark_streak: false,
                    });
                }
                // Crisp flying soot/shrapnel flecks + solid tumbling 3D debris chunks
                let fleck_n = (10.0 + 5.0 * s).round().clamp(10.0, 18.0) as usize;
                for _ in 0..fleck_n {
                    let ang = self.next_rand() * std::f32::consts::TAU;
                    let horiz = (1.2 + self.next_rand() * 2.2) * s;
                    let vy = (2.2 + self.next_rand() * 3.0) * s;
                    let dur = 0.55 + self.next_rand() * 0.35;
                    let seed = self.next_rand();
                    let fleck_r = (0.032 + self.next_rand() * 0.022) * s;
                    add_puff(self, SmokePuff {
                        pos: pos + Vec3::new(ang.cos() * 0.12 * s, 0.16 * s, ang.sin() * 0.12 * s),
                        vel: Vec3::new(ang.cos() * horiz, vy, ang.sin() * horiz),
                        radius: fleck_r,
                        grow_rate: 0.0,
                        drag: 1.05,
                        gravity: 6.2,
                        color: [0.16, 0.14, 0.14],
                        alpha: 0.84,
                        age: 0.0,
                        duration: dur,
                        seed,
                        style: SmokeStyle::Smoke,
                        is_ember: false,
                        is_spark_streak: false,
                    });
                }
                self.spawn_spark_burst(pos + Vec3::Y * 0.14, [1.0, 0.76, 0.22], 12, 5.2 * s, 0.38);
                self.spawn_debris_chunks(pos + Vec3::Y * 0.12, [0.24, 0.21, 0.18], 10, 4.6 * s.max(0.8));
            }
            WarheadVfxKind::WaterSplash => {
                // Faithful to retail H2O_EXP1.SHP: continuous bright white-blue vertical V-fan spray + concentric ripples
                self.spawn_surface_impact_vfx(pos, SurfaceImpactKind::Water, (p * 1.15).clamp(0.55, 2.4), terrain);
                let s = p.sqrt().clamp(0.8, 2.0);
                for i in 0..24 {
                    let frac = i as f32 / 23.0;
                    let ang = (i as f32) * 2.399963 + self.next_rand() * 0.3;
                    let is_core = i < 14;
                    let fan = if is_core { 0.06 + self.next_rand() * 0.20 } else { 0.42 + self.next_rand() * 0.52 };
                    let vy = (if is_core { 0.95 + frac * 2.45 } else { 1.15 + self.next_rand() * 1.85 }) * s;
                    let dur = (0.85 + (1.0 - frac * 0.18) * 0.42) * s;
                    let seed = self.next_rand();
                    let drop_r = (if is_core { 0.26 + (1.0 - frac * 0.35) * 0.22 } else { 0.18 + self.next_rand() * 0.10 }) * s;
                    add_puff(self, SmokePuff {
                        pos: pos + Vec3::new(ang.cos() * 0.09 * s, 0.04 + frac * 0.22 * s, ang.sin() * 0.09 * s),
                        vel: Vec3::new(ang.cos() * fan * s, vy, ang.sin() * fan * s),
                        radius: drop_r,
                        grow_rate: 0.34 * s,
                        drag: 1.05,
                        gravity: 5.4,
                        color: [0.90, 0.96, 1.0],
                        alpha: 0.92,
                        age: 0.0,
                        duration: dur,
                        seed,
                        style: SmokeStyle::WaterSplash,
                        is_ember: false,
                        is_spark_streak: false,
                    });
                }
            }
            WarheadVfxKind::MiniMushroom => {
                // Faithful to retail MININUKE.SHP (V3EWH / DMISLEWH / CMISLEWH / TerrorBombWH / CRNUKEWH / NukeB):
                // compact mini mushroom cloud (~2.4 cells wide, ~1/3 the size of full NUKEANIM)!
                self.spawn_mushroom_cloud(
                    pos,
                    (0.68 * p.sqrt().clamp(0.85, 1.25)).clamp(0.62, 0.85),
                    [1.0, 0.96, 0.56],
                    [0.92, 0.34, 0.04],
                    None,
                    true,
                );
            }
            WarheadVfxKind::ReactorMeltdown => {
                // Faithful to retail rulesmd.ini [NANRCT]: DeathWeapon=NukePayload -> Warhead=NUKE -> AnimList=NUKEANIM!
                // EXACT SAME single-tier orange-yellow-white NUKEANIM mushroom cloud (NO invented green ring!)
                self.spawn_mushroom_cloud(
                    pos,
                    (1.85 * p.sqrt()).clamp(1.70, 2.35),
                    [1.0, 0.97, 0.60],
                    [0.90, 0.32, 0.04],
                    None,
                    true,
                );
            }
            WarheadVfxKind::NukeIntroFlash => {
                // Faithful to retail NUKEBALL (Report=NukeIntro): intense white-orange buildup flash
                // right before detonation — NO mushroom cloud yet!
                self.fireballs.push(FireballBurst {
                    pos: pos + Vec3::Y * 0.35,
                    age: 0.0,
                    duration: 0.72,
                    max_radius: 1.35,
                    color: [1.0, 0.94, 0.72],
                    ring_radius: 2.6,
                    spill: Some(1.65),
                });
                self.spawn_spark_burst(pos + Vec3::Y * 0.25, [1.0, 0.92, 0.56], 16, 4.8, 0.45);
            }
            WarheadVfxKind::NukeMushroom => {
                // Faithful to retail NUKEANIM.SHP: towering full-scale nuclear mushroom cloud
                // (~3.5x larger than MININUKE, matching CellSpread=10)!
                self.spawn_mushroom_cloud(
                    pos,
                    (2.55 * (p * 0.45).sqrt().max(0.95)).clamp(2.35, 3.10),
                    [1.0, 0.98, 0.62],
                    [0.90, 0.32, 0.04],
                    None,
                    true,
                );
            }
            WarheadVfxKind::DemoTruckBlast => {
                // Faithful to retail DEMTEXP.SHP (ONLY green explosion in stock RA2/YR — NOT NANRCT!):
                // flat radioactive emerald-white ground burst + flying bright green plasma droplets
                let s = (0.85 + p * 0.45).clamp(1.0, 2.5);
                self.fireballs.push(FireballBurst {
                    pos: pos + Vec3::Y * 0.14,
                    age: 0.0,
                    duration: 0.72,
                    max_radius: 0.78 * s,
                    color: [0.58, 1.0, 0.46],
                    ring_radius: 1.95 * s,
                    spill: Some(1.15),
                });
                for i in 0..18 {
                    let ang = (i as f32) * 2.399963 + self.next_rand() * 0.25;
                    let r_off = (0.14 + (i as f32 / 18.0) * 0.68) * s;
                    let spd = (0.55 + self.next_rand() * 0.65) * s;
                    let vy = (0.28 + self.next_rand() * 0.48) * s;
                    let rad = (0.28 + self.next_rand() * 0.18) * s;
                    let dur = 1.4 + self.next_rand() * 0.5;
                    let seed = self.next_rand();
                    let is_inner = i < 6;
                    add_puff(self, SmokePuff {
                        pos: pos + Vec3::new(ang.cos() * r_off, 0.12 + if is_inner { 0.10 } else { 0.0 }, ang.sin() * r_off),
                        vel: Vec3::new(ang.cos() * spd, vy, ang.sin() * spd),
                        radius: rad * 0.86,
                        grow_rate: 0.22 * s,
                        drag: 1.35,
                        gravity: -0.05,
                        color: if is_inner { [0.82, 1.0, 0.72] } else { [0.22, 0.96, 0.28] },
                        alpha: 0.88,
                        age: 0.0,
                        duration: dur * 0.90,
                        seed,
                        style: SmokeStyle::Toxic,
                        is_ember: false,
                        is_spark_streak: false,
                    });
                }
                for _ in 0..28 {
                    let ang = self.next_rand() * std::f32::consts::TAU;
                    let horiz = (1.1 + self.next_rand() * 2.8) * s;
                    let vy = (2.2 + self.next_rand() * 3.6) * s;
                    let rad = (0.065 + self.next_rand() * 0.045) * s;
                    let dur = 0.85 + self.next_rand() * 0.55;
                    let seed = self.next_rand();
                    add_puff(self, SmokePuff {
                        pos: pos + Vec3::new(ang.cos() * 0.18 * s, 0.16, ang.sin() * 0.18 * s),
                        vel: Vec3::new(ang.cos() * horiz, vy, ang.sin() * horiz),
                        radius: rad,
                        grow_rate: 0.02,
                        drag: 0.95,
                        gravity: 5.8,
                        color: [0.16, 1.0, 0.24],
                        alpha: 0.98,
                        age: 0.0,
                        duration: dur,
                        seed,
                        style: SmokeStyle::Toxic,
                        is_ember: true,
                        is_spark_streak: false,
                    });
                }
            }
            WarheadVfxKind::ApocHit => {
                // Faithful to retail APOCEXP.SHP: vibrant orange-red blast + radial horizontal golden spark rays + dark soot cap
                let s = (0.85 + p * 0.28).clamp(0.95, 1.75);
                self.fireballs.push(FireballBurst {
                    pos: pos + Vec3::Y * 0.18 * s,
                    age: 0.0,
                    duration: 0.34,
                    max_radius: 0.62 * s,
                    color: [1.0, 0.58, 0.14],
                    ring_radius: 1.05 * s,
                    spill: Some(1.15),
                });
                for i in 0..28 {
                    let ang = (i as f32 / 28.0) * std::f32::consts::TAU + self.next_rand() * 0.2;
                    let ry = (self.next_rand() - 0.18) * 0.45;
                    let spd = (4.8 + self.next_rand() * 6.5) * s;
                    let spark_r = (0.012 + self.next_rand() * 0.008) * s;
                    let dur = 0.24 + self.next_rand() * 0.20;
                    let seed = self.next_rand();
                    let dir = Vec3::new(ang.cos(), ry, ang.sin()).normalize_or(Vec3::X);
                    add_puff(self, SmokePuff {
                        pos: pos + Vec3::Y * (0.22 * s),
                        vel: dir * spd,
                        radius: spark_r,
                        grow_rate: -0.02,
                        drag: 1.8,
                        gravity: 5.5,
                        color: [1.0, 0.80, 0.20],
                        alpha: 1.0,
                        age: 0.0,
                        duration: dur,
                        seed,
                        style: SmokeStyle::Fire,
                        is_ember: true,
                        is_spark_streak: true,
                    });
                }
                for i in 0..8 {
                    let ang = (i as f32) * 2.399963;
                    let rad = (0.28 + self.next_rand() * 0.14) * s;
                    let vy = (0.65 + self.next_rand() * 0.65) * s;
                    let dur = 0.68 + self.next_rand() * 0.25;
                    let seed = self.next_rand();
                    add_puff(self, SmokePuff {
                        pos: pos + Vec3::new(ang.cos() * 0.14 * s, 0.22 * s, ang.sin() * 0.14 * s),
                        vel: Vec3::new(ang.cos() * 0.25 * s, vy, ang.sin() * 0.25 * s),
                        radius: rad * 0.82,
                        grow_rate: 0.18 * s,
                        drag: 1.5,
                        gravity: -0.25,
                        color: if i < 4 { [0.96, 0.38, 0.06] } else { [0.18, 0.17, 0.18] },
                        alpha: if i < 4 { 0.94 } else { 0.76 },
                        age: 0.0,
                        duration: dur * 0.88,
                        seed,
                        style: if i < 4 { SmokeStyle::Fire } else { SmokeStyle::Smoke },
                        is_ember: false,
                        is_spark_streak: false,
                    });
                }
            }
            WarheadVfxKind::EliteCannonBlast => {
                // Faithful to retail VTEXPLOD.SHP (GRIZAPE / RHINAPE / ApocAPE):
                // glowing flat horizontal orange-yellow base ring + tall tapered vertical flame jet!
                let s = (0.9 + p * 0.25).clamp(0.9, 1.8);
                self.fireballs.push(FireballBurst {
                    pos: pos + Vec3::Y * 0.10,
                    age: 0.0,
                    duration: 0.48,
                    max_radius: 0.68 * s,
                    color: [1.0, 0.72, 0.18],
                    ring_radius: 1.35 * s,
                    spill: Some(1.1),
                });
                for i in 0..16 {
                    let ang = (i as f32 / 16.0) * std::f32::consts::TAU;
                    let spd = (0.95 + self.next_rand() * 0.35) * s;
                    let dur = 0.72 + self.next_rand() * 0.25;
                    let seed = self.next_rand();
                    add_puff(self, SmokePuff {
                        pos: pos + Vec3::new(ang.cos() * 0.24 * s, 0.08 * s, ang.sin() * 0.24 * s),
                        vel: Vec3::new(ang.cos() * spd, 0.04, ang.sin() * spd),
                        radius: 0.23 * s,
                        grow_rate: 0.16 * s,
                        drag: 1.4,
                        gravity: 0.0,
                        color: [0.96, 0.46, 0.06],
                        alpha: 0.92,
                        age: 0.0,
                        duration: dur * 0.90,
                        seed,
                        style: SmokeStyle::Fire,
                        is_ember: false,
                        is_spark_streak: false,
                    });
                }
                for i in 0..12 {
                    let f = i as f32 / 11.0;
                    let dur = 0.65 + (1.0 - f * 0.3) * 0.30;
                    let seed = self.next_rand();
                    add_puff(self, SmokePuff {
                        pos: pos + Vec3::Y * ((0.14 + f * 0.95) * s),
                        vel: Vec3::Y * ((0.55 + f * 1.45) * s),
                        radius: (0.30 * (1.0 - f * 0.58)) * s,
                        grow_rate: 0.10 * s,
                        drag: 1.05,
                        gravity: -0.15,
                        color: if f < 0.45 { [1.0, 0.94, 0.46] } else { [0.98, 0.54, 0.10] },
                        alpha: 0.96,
                        age: 0.0,
                        duration: dur * 0.90,
                        seed,
                        style: SmokeStyle::Fire,
                        is_ember: false,
                        is_spark_streak: false,
                    });
                }
            }
            WarheadVfxKind::FlakBurst => {
                // Faithful to retail SMKPUFF.SHP / HTRKPUFF.SHP: dense jagged black-charcoal AA airburst
                let s = (0.85 + p * 0.35).clamp(0.8, 1.8);
                for i in 0..10 {
                    let ang = (i as f32) * 2.399963 + self.next_rand() * 0.3;
                    let off = (0.06 + (i as f32 / 10.0) * 0.32) * s;
                    let dy = (self.next_rand() - 0.5) * 0.28 * s;
                    let rad = (0.22 + self.next_rand() * 0.11) * s;
                    let dur = 0.90 + self.next_rand() * 0.35;
                    let seed = self.next_rand();
                    add_puff(self, SmokePuff {
                        pos: pos + Vec3::new(ang.cos() * off, dy, ang.sin() * off),
                        vel: Vec3::new(ang.cos() * 0.25 * s, 0.18 * s, ang.sin() * 0.25 * s),
                        radius: rad,
                        grow_rate: 0.20 * s,
                        drag: 1.45,
                        gravity: -0.05,
                        color: if i < 4 { [0.10, 0.10, 0.11] } else { [0.24, 0.24, 0.25] },
                        alpha: 0.80,
                        age: 0.0,
                        duration: dur,
                        seed,
                        style: SmokeStyle::Flak,
                        is_ember: false,
                        is_spark_streak: false,
                    });
                }
            }
            WarheadVfxKind::TeslaImpact => {
                // Faithful to retail TSTIMPCT.SHP: crisp white-ice-blue jagged electric arc burst
                let s = (0.85 + p * 0.25).clamp(0.8, 1.6);
                self.fireballs.push(FireballBurst {
                    pos: pos + Vec3::Y * 0.16 * s,
                    age: 0.0,
                    duration: 0.26,
                    max_radius: 0.48 * s,
                    color: [0.76, 0.92, 1.0],
                    ring_radius: 0.82 * s,
                    spill: Some(1.15),
                });
                for _ in 0..32 {
                    let ang = self.next_rand() * std::f32::consts::TAU;
                    let ry = (self.next_rand() - 0.15) * 1.1;
                    let spd = (4.0 + self.next_rand() * 7.5) * s;
                    let spark_r = (0.016 + self.next_rand() * 0.012) * s;
                    let dur = 0.22 + self.next_rand() * 0.18;
                    let seed = self.next_rand();
                    let dir = Vec3::new(ang.cos(), ry, ang.sin()).normalize_or(Vec3::Y);
                    add_puff(self, SmokePuff {
                        pos: pos + Vec3::Y * (0.18 * s),
                        vel: dir * spd,
                        radius: spark_r,
                        grow_rate: -0.02,
                        drag: 2.2,
                        gravity: 0.8,
                        color: if seed > 0.45 { [0.95, 0.99, 1.0] } else { [0.46, 0.78, 1.0] },
                        alpha: 1.0,
                        age: 0.0,
                        duration: dur,
                        seed,
                        style: SmokeStyle::Fire,
                        is_ember: true,
                        is_spark_streak: true,
                    });
                }
            }
            WarheadVfxKind::IronCurtainPulse => {
                // Faithful to retail IRONFX.SHP: vivid crimson-red expanding spoked shockwave ring
                let s = (1.0 + p * 0.25).clamp(1.0, 2.2);
                self.fireballs.push(FireballBurst {
                    pos: pos + Vec3::Y * 0.12,
                    age: 0.0,
                    duration: 0.75,
                    max_radius: 0.46 * s,
                    color: [1.0, 0.10, 0.12],
                    ring_radius: 1.85 * s,
                    spill: Some(1.1),
                });
                for k in 0..6 {
                    let ang = (k as f32 / 6.0) * std::f32::consts::TAU;
                    for d in 1..=3 {
                        let spd = (0.75 + d as f32 * 0.55) * s;
                        let dur = 0.72 + self.next_rand() * 0.16;
                        let seed = self.next_rand();
                        add_puff(self, SmokePuff {
                            pos: pos + Vec3::new(ang.cos() * 0.18 * d as f32 * s, 0.10, ang.sin() * 0.18 * d as f32 * s),
                            vel: Vec3::new(ang.cos() * spd, 0.02, ang.sin() * spd),
                            radius: 0.085 * s,
                            grow_rate: 0.04 * s,
                            drag: 1.15,
                            gravity: 0.0,
                            color: [1.0, 0.12, 0.10],
                            alpha: 0.96,
                            age: 0.0,
                            duration: dur,
                            seed,
                            style: SmokeStyle::Toxic,
                            is_ember: true,
                            is_spark_streak: false,
                        });
                    }
                }
                for i in 0..28 {
                    let ang = (i as f32 / 28.0) * std::f32::consts::TAU;
                    let spd = 1.85 * s;
                    let dur = 0.78;
                    let seed = self.next_rand();
                    add_puff(self, SmokePuff {
                        pos: pos + Vec3::new(ang.cos() * 0.45 * s, 0.10, ang.sin() * 0.45 * s),
                        vel: Vec3::new(ang.cos() * spd, 0.01, ang.sin() * spd),
                        radius: 0.08 * s,
                        grow_rate: 0.04 * s,
                        drag: 1.10,
                        gravity: 0.0,
                        color: [0.96, 0.10, 0.08],
                        alpha: 0.95,
                        age: 0.0,
                        duration: dur,
                        seed,
                        style: SmokeStyle::Toxic,
                        is_ember: true,
                        is_spark_streak: false,
                    });
                }
            }
            WarheadVfxKind::ChaosGas => {
                // Faithful to retail CDGAS.SHP: 6 dense continuous coral-red/salmon toxic tendrils (NOT green!)
                let s = (0.95 + p * 0.35).clamp(0.95, 2.0);
                let angles = [0.22_f32, 0.56, 2.55, 2.95, 3.45, 5.90];
                for &ang in &angles {
                    let cos_a = ang.cos();
                    let sin_a = ang.sin();
                    for seg in 0..11 {
                        let f = seg as f32 / 10.0;
                        let spd = (0.65 + f * 2.1) * s;
                        let rad = (0.14 + f * 0.12) * s;
                        let dur = 1.55 + self.next_rand() * 0.35;
                        let seed = self.next_rand();
                        add_puff(self, SmokePuff {
                            pos: pos + Vec3::new(cos_a * (0.10 + f * 0.42) * s, 0.16 + f * 0.08, sin_a * (0.10 + f * 0.42) * s),
                            vel: Vec3::new(cos_a * spd, 0.04, sin_a * spd),
                            radius: rad,
                            grow_rate: 0.16 * s,
                            drag: 1.25,
                            gravity: 0.0,
                            color: if f < 0.35 { [0.95, 0.22, 0.18] } else { [0.96, 0.36, 0.30] },
                            alpha: 0.94,
                            age: 0.0,
                            duration: dur,
                            seed,
                            style: SmokeStyle::Toxic,
                            is_ember: false,
                            is_spark_streak: false,
                        });
                    }
                }
            }
            WarheadVfxKind::MindControlRing => {
                // Faithful to retail YURICNTL.SHP: crisp continuous expanding sky-blue / periwinkle ring
                let s = (0.95 + p * 0.30).clamp(0.95, 1.9);
                self.fireballs.push(FireballBurst {
                    pos: pos + Vec3::Y * 0.35,
                    age: 0.0,
                    duration: 0.85,
                    max_radius: 0.36 * s,
                    color: [0.36, 0.66, 1.0],
                    ring_radius: 1.70 * s,
                    spill: Some(0.85),
                });
                for i in 0..40 {
                    let ang = (i as f32 / 40.0) * std::f32::consts::TAU;
                    let spd = 1.65 * s;
                    let dur = 0.88;
                    let seed = self.next_rand();
                    add_puff(self, SmokePuff {
                        pos: pos + Vec3::new(ang.cos() * 0.36 * s, 0.38, ang.sin() * 0.36 * s),
                        vel: Vec3::new(ang.cos() * spd, 0.06, ang.sin() * spd),
                        radius: 0.12 * s,
                        grow_rate: 0.04 * s,
                        drag: 1.05,
                        gravity: 0.0,
                        color: [0.34, 0.64, 1.0],
                        alpha: 0.96,
                        age: 0.0,
                        duration: dur,
                        seed,
                        style: SmokeStyle::Smoke,
                        is_ember: false,
                        is_spark_streak: false,
                    });
                }
            }
            WarheadVfxKind::VirusGasCloud => {
                // Faithful to retail TXGASG.SHP (Virus Sniper kill cloud / VirusCloud1):
                // dark forest-green outer toxic plume + vivid glowing emerald-lime inner core!
                let s = (0.90 + p * 0.30).clamp(0.85, 1.85);
                for i in 0..16 {
                    let f = i as f32 / 15.0;
                    let ang = (i as f32) * 2.399963 + self.next_rand() * 0.35;
                    let is_core = i < 6;
                    let r_off = (if is_core { 0.08 + f * 0.20 } else { 0.24 + f * 0.36 }) * s;
                    let vy = (0.55 + f * 0.65) * s;
                    let rad = (if is_core { 0.23 + self.next_rand() * 0.08 } else { 0.26 + self.next_rand() * 0.10 }) * s;
                    let dur = 1.50 + self.next_rand() * 0.50;
                    let seed = self.next_rand();
                    add_puff(self, SmokePuff {
                        pos: pos + Vec3::new(ang.cos() * r_off, (0.14 + f * 0.55) * s, ang.sin() * r_off),
                        vel: Vec3::new(ang.cos() * 0.22 * s, vy, ang.sin() * 0.22 * s),
                        radius: rad,
                        grow_rate: 0.18 * s,
                        drag: 1.15,
                        gravity: -0.08,
                        color: if is_core { [0.46, 1.0, 0.28] } else { [0.06, 0.52, 0.08] },
                        alpha: if is_core { 0.92 } else { 0.88 },
                        age: 0.0,
                        duration: dur,
                        seed,
                        style: SmokeStyle::Toxic,
                        is_ember: false,
                        is_spark_streak: false,
                    });
                }
            }
        }
    }

    fn spawn_debris_chunks(&mut self, pos: Vec3, color: [f32; 3], count: usize, speed: f32) {
        for _ in 0..count {
            let ang = self.next_rand() * std::f32::consts::TAU;
            let spd = (0.35 + 0.65 * self.next_rand()) * speed;
            let vy = (0.65 + 0.75 * self.next_rand()) * speed;
            let sz = 0.022 + self.next_rand() * 0.020;
            let rx = self.next_rand() * 6.0;
            let ry = self.next_rand() * 6.0;
            let rz = self.next_rand() * 6.0;
            let sx = (self.next_rand() - 0.5) * 16.0;
            let sy = (self.next_rand() - 0.5) * 16.0;
            let szr = (self.next_rand() - 0.5) * 16.0;
            let dur = 0.95 + self.next_rand() * 0.75;
            if self.debris.len() >= 192 {
                self.debris.remove(0);
            }
            self.debris.push(DebrisChunk {
                pos,
                vel: Vec3::new(ang.cos() * spd, vy, ang.sin() * spd),
                rot: Vec3::new(rx, ry, rz),
                spin: Vec3::new(sx, sy, szr),
                half_size: Vec3::new(sz, sz * 0.55, sz * 0.85),
                color,
                age: 0.0,
                duration: dur,
            });
        }
    }

    fn spawn_mushroom_cloud(
        &mut self,
        pos: Vec3,
        scale: f32,
        stem_col: [f32; 3],
        cap_col: [f32; 3],
        toxic_glow: Option<[f32; 3]>,
        with_ground_shock_ring: bool,
    ) {
        let s = scale.clamp(0.55, 3.6);
        // Compact mini mushroom clouds (`MININUKE`, s < 1.1) rise & dissipate snappier than a full Nuke!
        let dur_mul = if s < 1.1 { 0.62 } else { 1.0 };
        log::info!(
            "spawn_mushroom_cloud: scale={s:.2} pos=({:.1},{:.1},{:.1}) smoke_before={}",
            pos.x,
            pos.y,
            pos.z,
            self.smoke.len()
        );
        self.fireballs.push(FireballBurst {
            pos: pos + Vec3::Y * (0.28 * s),
            age: 0.0,
            duration: ((1.05 + 0.45 * s) * dur_mul).clamp(0.70, 2.5),
            max_radius: 0.68 * s,
            color: stem_col,
            ring_radius: 2.05 * s,
            spill: Some((0.95 + 0.25 * s).clamp(0.75, 1.9)),
        });

        // 1. Solid incandescent golden-yellow-white glowing stem (exact retail NUKEANIM / MININUKE pillar!)
        //    Spawn stem & cap FIRST via `push_puff_priority` so normal battle smoke never swallows them.
        let stem_layers = if s < 1.1 { 14usize } else { 22usize };
        for i in 0..stem_layers {
            let f = i as f32 / (stem_layers - 1) as f32;
            let ang = self.next_rand() * std::f32::consts::TAU;
            let rad = (0.09 + 0.14 * (1.0 - f).powi(2)) * s;
            let dur = (3.2 + self.next_rand() * 0.9) * dur_mul;
            let seed = self.next_rand();
            // Brightest incandescent white-yellow in lower-middle collar, fiery golden-orange toward cap throat
            let col = if let Some(tg) = toxic_glow {
                tg
            } else if f < 0.55 {
                stem_col
            } else {
                [0.98, 0.62, 0.12]
            };
            self.push_puff_priority(SmokePuff {
                pos: pos + Vec3::new(ang.cos() * rad, (0.05 + f * 0.46) * s, ang.sin() * rad),
                vel: Vec3::new(ang.cos() * 0.05 * s, (0.48 + f * 1.12) * s, ang.sin() * 0.05 * s),
                radius: (0.36 + 0.12 * (1.0 - (f - 0.30).abs() * 1.8).max(0.0)) * s,
                grow_rate: 0.13 * s,
                drag: 0.72,
                gravity: -0.06,
                color: col,
                alpha: 0.95,
                age: 0.0,
                duration: dur,
                seed,
                style: if toxic_glow.is_some() { SmokeStyle::Toxic } else { SmokeStyle::Fire },
                is_ember: false,
                is_spark_streak: false,
            });
        }

        // 2. Single broad unified mushroom cap starting lower so it rises smoothly out of the detonation!
        let cap_y = 0.64 * s;
        let rim_n = if s < 1.1 { 18usize } else { 28usize };
        for i in 0..rim_n {
            let ang = (i as f32 / rim_n as f32) * std::f32::consts::TAU;
            let cos_a = ang.cos();
            let sin_a = ang.sin();
            let y_jit = (self.next_rand() - 0.5) * 0.08 * s;
            let vy_o = (0.92 + self.next_rand() * 0.12) * s;
            let dur_o = (3.8 + self.next_rand() * 0.8) * dur_mul;
            let seed_o = self.next_rand();
            // Outer billowing burnt-orange cap skirt forming a single smooth curved umbrella rim
            self.push_puff_priority(SmokePuff {
                pos: pos + Vec3::new(cos_a * 0.62 * s, cap_y + y_jit, sin_a * 0.62 * s),
                vel: Vec3::new(cos_a * 0.36 * s, vy_o, sin_a * 0.36 * s),
                radius: 0.46 * s,
                grow_rate: 0.16 * s,
                drag: 0.72,
                gravity: 0.02,
                color: toxic_glow.unwrap_or(cap_col),
                alpha: 0.96,
                age: 0.0,
                duration: dur_o,
                seed: seed_o,
                style: if toxic_glow.is_some() { SmokeStyle::Toxic } else { SmokeStyle::Fire },
                is_ember: false,
                is_spark_streak: false,
            });
            // Heated golden-amber underside collar tucked directly beneath the single umbrella rim
            if i % 2 == 0 {
                let dur_i = (3.1 + self.next_rand() * 0.6) * dur_mul;
                let seed_i = self.next_rand();
                self.push_puff_priority(SmokePuff {
                    pos: pos + Vec3::new(cos_a * 0.38 * s, cap_y - 0.16 * s, sin_a * 0.38 * s),
                    vel: Vec3::new(cos_a * 0.22 * s, 0.90 * s, sin_a * 0.22 * s),
                    radius: 0.35 * s,
                    grow_rate: 0.13 * s,
                    drag: 0.72,
                    gravity: -0.04,
                    color: toxic_glow.unwrap_or([1.0, 0.66, 0.14]),
                    alpha: 0.96,
                    age: 0.0,
                    duration: dur_i,
                    seed: seed_i,
                    style: if toxic_glow.is_some() { SmokeStyle::Toxic } else { SmokeStyle::Fire },
                    is_ember: false,
                    is_spark_streak: false,
                });
            }
        }
        // Smooth inner fill strictly inside the same umbrella plane (NO stacked upper lobe!)
        let inner_n = if s < 1.1 { 6usize } else { 10usize };
        for i in 0..inner_n {
            let ang = (i as f32) * 2.399963;
            let rad = (0.16 + ((i % 4) as f32 / 3.0) * 0.38) * s;
            let vy_c = (0.94 + self.next_rand() * 0.10) * s;
            let dur_c = (3.7 + self.next_rand() * 0.7) * dur_mul;
            let seed = self.next_rand();
            self.push_puff_priority(SmokePuff {
                pos: pos + Vec3::new(ang.cos() * rad, cap_y + 0.06 * s, ang.sin() * rad),
                vel: Vec3::new(ang.cos() * 0.16 * s, vy_c, ang.sin() * 0.16 * s),
                radius: 0.50 * s,
                grow_rate: 0.16 * s,
                drag: 0.72,
                gravity: 0.01,
                color: toxic_glow.unwrap_or(if i % 3 == 0 { [0.96, 0.40, 0.06] } else { cap_col }),
                alpha: 0.96,
                age: 0.0,
                duration: dur_c,
                seed,
                style: if toxic_glow.is_some() { SmokeStyle::Toxic } else { SmokeStyle::Fire },
                is_ember: false,
                is_spark_streak: false,
            });
        }

        // 3. Iconic flat broken silver-tan dusty ground shockwave ring (matches retail NUKEANIM / MININUKE!)
        if with_ground_shock_ring {
            let ring_segs = if s < 1.1 { 18usize } else { 30usize };
            for i in 0..ring_segs {
                let ang = (i as f32 / ring_segs as f32) * std::f32::consts::TAU + self.next_rand() * 0.14;
                let spd = (1.65 + self.next_rand() * 0.35) * s;
                let dur = (2.8 + self.next_rand() * 0.5) * dur_mul;
                let seed = self.next_rand();
                self.push_puff_priority(SmokePuff {
                    pos: pos + Vec3::new(ang.cos() * 0.56 * s, 0.06 * s, ang.sin() * 0.56 * s),
                    vel: Vec3::new(ang.cos() * spd, 0.02 * s, ang.sin() * spd),
                    radius: 0.20 * s,
                    grow_rate: 0.14 * s,
                    drag: 1.05,
                    gravity: 0.0,
                    color: [0.68, 0.64, 0.58],
                    alpha: 0.66,
                    age: 0.0,
                    duration: dur,
                    seed,
                    style: SmokeStyle::Smoke,
                    is_ember: false,
                    is_spark_streak: false,
                });
            }
            // Inner radial dust streaks fanning outward from stem base
            let inner_dust_n = if s < 1.1 { 10usize } else { 16usize };
            for i in 0..inner_dust_n {
                let ang = (i as f32 / inner_dust_n as f32) * std::f32::consts::TAU + self.next_rand() * 0.2;
                let spd = (0.72 + self.next_rand() * 0.42) * s;
                let dur = (2.5 + self.next_rand() * 0.6) * dur_mul;
                let seed = self.next_rand();
                self.push_puff_priority(SmokePuff {
                    pos: pos + Vec3::new(ang.cos() * 0.32 * s, 0.08 * s, ang.sin() * 0.32 * s),
                    vel: Vec3::new(ang.cos() * spd, 0.04 * s, ang.sin() * spd),
                    radius: 0.18 * s,
                    grow_rate: 0.12 * s,
                    drag: 1.15,
                    gravity: 0.0,
                    color: [0.62, 0.56, 0.46],
                    alpha: 0.58,
                    age: 0.0,
                    duration: dur,
                    seed,
                    style: SmokeStyle::Smoke,
                    is_ember: false,
                    is_spark_streak: false,
                });
            }
        }
        self.spawn_spark_burst(pos + Vec3::Y * (0.2 * s), stem_col, 22, 5.2 * s.sqrt(), 0.65);
        self.spawn_debris_chunks(pos + Vec3::Y * (0.15 * s), [0.22, 0.18, 0.16], 10, 4.4 * s.sqrt());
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
    fn muzzle_cycle_starts_with_primary_and_keeps_three_distinct_ports() {
        let mut fx = Vfx3dState::default();
        let tips = (Vec3::X, Some(Vec3::Y), Some(Vec3::Z));
        for expected in [Vec3::X,Vec3::Y,Vec3::Z,Vec3::X] {
            assert_eq!(fx.next_muzzle(7,tips),expected);
        }
        assert_eq!(fx.next_muzzle(8,tips),Vec3::X);
        assert_eq!(select_muzzle((Vec3::X,Some(Vec3::Y),None),3), Vec3::Y);
    }

    #[test]
    fn small_missile_body_fits_inside_a_fifth_of_a_cell() {
        let mut out = Vec::new();
        push_missile_dart_3d(
            &mut out, Vec3::X, Vec3::Y, Vec3::ZERO, Vec3::X, 0.0, 1.0, [1.0; 3],
        );
        assert!(!out.is_empty());
        assert!(out.iter().all(|v| Vec3::from_array(v.pos).length() < 0.1));
    }

    #[test]
    fn flak_trail_starts_at_the_port_and_stays_short_for_ground_fire() {
        for (aa, x, tail) in [(true, 0.2, 0.0), (true, 6.0, 1.0), (false, 6.0, 5.42)] {
            let mut out = Vec::new();
            push_flak_streak(&mut out, Vec3::ZERO, Vec3::X * x, Vec3::X, aa, [Vec3::Z, Vec3::X, Vec3::Y]);
            assert!((out[0].pos[0] - tail).abs() < 1e-5);
            assert_eq!(out[0].color[2] == 1.0, aa);
        }
    }

    #[test]
    fn elite_ifv_flashes_once_for_each_port_in_both_pairs() {
        let mut fx = Vfx3dState::default();
        for frame in [5, 7] {
            for side in [-0.14, 0.14] {
                let p = Vec3::X * side;
                let id = MissileTrailId::fps(4, p.to_array(), 0, frame);
                assert!(fx.track_missile_trail(id, p, frame));
                assert!(!fx.track_missile_trail(id, p, frame));
                assert!(!fx.track_missile_trail(id, p + Vec3::Z, frame + 1));
            }
        }
    }

    #[test]
    fn fast_passenger_trail_survives_one_tick_but_breaks_at_a_discontinuity() {
        let mut fx = Vfx3dState::default();
        let id = MissileTrailId::fps(20, [0.0; 3], 0, 10);
        fx.track_missile_trail(id, Vec3::ZERO, 10);
        fx.track_missile_trail(id, Vec3::new(3.6, 0.60, 0.0), 11);
        assert_eq!(fx.missile_trails[&id].len(), 2);
        fx.track_missile_trail(id, Vec3::X * 15.0, 12);
        assert_eq!(fx.missile_trails[&id].len(), 1);
    }

    #[test]
    fn missile_ribbon_turns_once_per_tick_then_fades_without_its_owner() {
        let mut fx = Vfx3dState::default();
        let id = MissileTrailId::fps(7, [0.0; 3], 1, 10);
        assert_eq!(id, MissileTrailId::fps(7, [0.0; 3], 3, 12));
        assert_ne!(id, MissileTrailId::fps(7, [0.0; 3], 1, 12));
        for (frame, p) in [(10, Vec3::ZERO), (11, Vec3::X), (12, Vec3::X + Vec3::Y)] {
            fx.begin_frame(frame as f64 * 0.06, None);
            fx.track_missile_trail(id, p, frame);
            fx.track_missile_trail(id, p, frame);
        }
        let mut out = Vec::new();
        fx.append_missile_trails(&mut out, Vec3::Z, |_| true);
        assert_eq!(out.len(), 12);
        assert_eq!(out[5].pos, out[6].pos);
        assert!(out[0].color[3] < out[8].color[3]);
        out.clear();
        fx.append_missile_trails(&mut out, Vec3::Z, |p| p != Vec3::X);
        assert!(out.is_empty());
        fx.begin_frame(2.0, None);
        assert!(fx.missile_trails.is_empty());
    }

    #[test]
    fn sonic_sheet_advances_with_constant_damage_width() {
        let mut out = Vec::new();
        let width = crate::sim::world::FPS_SONIC_HALF_WIDTH_CELLS;
        let mut previous = 0.0;
        for t in [0.25, 0.5, 0.75] {
            out.clear();
            push_sonic_wave(&mut out, Vec3::ZERO, Vec3::X * 6.0, t, [1.0; 3]);
            assert!(out.iter().all(|v| v.pos[2].abs() == width));
            assert!(out[2].pos[0] > previous && out[2].pos[0] <= 6.0);
            assert!(out[0].pos[0] < out[2].pos[0]);
            previous = out[2].pos[0];
        }
    }

    #[test]
    fn psi_pulse_emits_only_staggered_ground_rings() {
        let mut fx = Vfx3dState::default();
        fx.spawn_psi_pulse(Vec3::ZERO, 3.0);
        for i in 0..=4 {
            fx.begin_frame(i as f64 * 0.08, None);
        }
        let (mut solid, mut alpha, mut add) = (Vec::new(), Vec::new(), Vec::new());
        fx.append_geometry(Vec3::X, Vec3::Y, &mut solid, &mut alpha, &mut add);
        assert!(solid.is_empty() && alpha.is_empty());
        assert_eq!(add.len(), 18);
        assert!(add.iter().all(|v| v.pos[1] == add[0].pos[1]));
        assert!(add[0].pos[0] < add[6].pos[0] && add[6].pos[0] < add[12].pos[0]);
    }

    #[test]
    fn sonic_front_and_gas_have_no_bullet_tracer() {
        let mut fx = Vfx3dState::default();
        fx.spawn_weapon_shot_vfx(Vec3::ZERO,Vec3::X,WeaponVfxKind::Chaos,[1.0;3]);
        assert!(fx.fps_shots.is_empty() && fx.smoke.len() >= 12);
        fx.spawn_weapon_shot_vfx(Vec3::ZERO,Vec3::X,WeaponVfxKind::Sonic,[1.0;3]);
        assert!(fx.muzzle_flashes.is_empty() && fx.fireballs.is_empty());
    }

    #[test]
    fn combat_light_budget_and_decay() {
        let mut state = Vfx3dState::default();
        let mut lights = CombatLights::default();
        state.spawn_weapon_impact_vfx(Vec3::ZERO, WeaponVfxKind::Radiation, [0.,1.,0.], false);
        state.combat_lights(&mut lights, Vec3::ZERO, |_| true);
        assert_eq!(lights.meta[0], 0);
        state.register_explosion_if_new(2, Vec3::ZERO, 1., false);
        state.combat_lights(&mut lights, Vec3::ZERO, |_| false);
        assert_eq!(lights.meta[0], 0);
        state.combat_lights(&mut lights, Vec3::ZERO, |_| true);
        assert_eq!(lights.meta[0], 1);
        for i in 1..=20 {
            state.begin_frame(i as f64 * 0.05, None);
        }
        lights = CombatLights::default();
        state.combat_lights(&mut lights, Vec3::ZERO, |_| true);
        assert_eq!(lights.meta[0], 0);
        for i in 1..=20 {
            lights.add(Vec3::ZERO, Vec3::X * i as f32, Vec3::ZERO, [1.;3], 1., 0.1);
        }
        assert_eq!(lights.meta[0], 12);
    }

    #[test]
    fn radiation_hit_is_a_short_residue_even_on_a_kill() {
        let mut state = Vfx3dState::default();
        state.spawn_weapon_impact_vfx(Vec3::ZERO, WeaponVfxKind::Radiation, [0.3, 1.0, 0.3], true);
        assert!(state.fireballs.is_empty() && state.debris.is_empty());
        assert_eq!(state.smoke.len(), 1);
        assert_eq!(state.smoke[0].style, SmokeStyle::Toxic);
        assert!(state.smoke[0].duration <= 0.25 && state.smoke[0].radius < 0.15);
    }

    #[test]
    fn tracers_clear_the_target_and_light_hits_do_not_spawn_debris() {
        let (a, b, _) = tracer_window(0.3, 12.0, WeaponVfxKind::SmallArms);
        assert!((b - a) * 12.0 < 0.40);
        assert_eq!(tracer_window(0.95, 12.0, WeaponVfxKind::SmallArms).0, 1.0);
        let mut state = Vfx3dState::default();
        state.track_projectile_direction(1, Vec3::ZERO);
        state.register_explosion_if_new(2, Vec3::ZERO, 0.48, false);
        assert!(state.fireballs.is_empty() && state.debris.is_empty());
        assert!(!state.smoke.is_empty());
    }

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
        let mut alpha = Vec::new();
        let mut add = Vec::new();
        state.append_geometry(Vec3::X, Vec3::Y, &mut solid, &mut alpha, &mut add);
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
        assert!(!alpha.is_empty());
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
