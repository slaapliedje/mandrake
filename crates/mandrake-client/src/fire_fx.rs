//! Myth II `--fire enhanced` classification, world firelight clustering, embers, and distortions.

use crate::object_sprites::DrawnObject;
use crate::projectile_local::LocalSurface;
use mandrake_render::PointLight;
use mandrake_render::fire::{FireDistortion, FireEmber, MAX_FIRE_DISTORTIONS, MAX_FIRE_EMBERS};
use mandrake_sim::{CombatEvent, Simulation};
use mandrake_tag::LandscapeShading;
use mandrake_tag::projectile::{DAMAGE_FLAG_AREA, DAMAGE_FLAG_DELAYED_EXPLOSION};
use mandrake_view::model_surfaces::WorldFrame;

pub(crate) use mandrake_sprites::fire_kind::{is_continuous_fire_source, is_fiery_explosion};

const MAX_FIRE_LIGHTS: usize = mandrake_render::MAX_LIGHTS;
const LEGACY_LIGHT_DEDUP_RADIUS_SQ: f32 = 3.5 * 3.5;
const BLAST_LIGHT_LIFETIME: f32 = 0.58;
const BLAST_SPARK_LIFETIME_MIN: f32 = 0.55;
const BLAST_SPARK_LIFETIME_MAX: f32 = 0.75;
const BLAST_SPARK_DRAG: f32 = 1.1;
const BLAST_MAX_LIFETIME: f32 = 0.76;
const SEEN_BLAST_RETENTION_TICKS: u32 = 180;
const MAX_STEP_DT: f32 = 0.05;
const MAX_SUBSTEP_SPAN: f32 = 1.0;
const DEFAULT_RNG_STATE: u64 = 0x9E37_79B9_7F4A_7C15;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExplosionKey {
    Record {
        created: u32,
        slot: i16,
        point: [i32; 3],
    },
    Detonation {
        tick: u32,
        projectile_id: u32,
    },
}

#[derive(Clone, Debug)]
struct TrackedBlast {
    id: u64,
    pos: [f32; 3],
    birth_tick: f32,
    radius_cells: f32,
    sparks_spawned: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EmberKind {
    GroundFlame,
    Torch,
    BlastSpark,
}

#[derive(Clone, Debug)]
struct ActiveEmber {
    #[cfg(test)]
    id: u64,
    pos: [f32; 3],
    vel: [f32; 3],
    age: f32,
    lifetime: f32,
    base_radius: f32,
    streak_scale: f32,
    seed: f32,
    kind: EmberKind,
    gravity: f32,
    swirl_amp: f32,
    swirl_freq: f32,
    ground_y: f32,
    opacity_scale: f32,
}

#[derive(Clone, Debug)]
pub(crate) struct FireFxState {
    blasts: Vec<TrackedBlast>,
    seen_blasts: Vec<(ExplosionKey, u32)>,
    embers: Vec<ActiveEmber>,
    next_blast_id: u64,
    #[cfg(test)]
    next_ember_id: u64,
    rng_state: u64,
    last_tick: u32,
    last_time_seconds: Option<f32>,
    last_sim_tick_f: Option<f32>,
    ground_spawn_accum: f32,
    torch_spawn_accum: f32,
    torch_rr: usize,
}

impl Default for FireFxState {
    fn default() -> Self {
        Self {
            blasts: Vec::new(),
            seen_blasts: Vec::new(),
            embers: Vec::new(),
            next_blast_id: 1,
            #[cfg(test)]
            next_ember_id: 1,
            rng_state: DEFAULT_RNG_STATE,
            last_tick: 0,
            last_time_seconds: None,
            last_sim_tick_f: None,
            ground_spawn_accum: 0.0,
            torch_spawn_accum: 0.0,
            torch_rr: 0,
        }
    }
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn rand_unit(state: &mut u64) -> f32 {
    ((splitmix64(state) >> 40) as f32) * (1.0 / 16_777_216.0)
}

pub(crate) struct FireFrameEffects {
    pub(crate) lights: Vec<PointLight>,
    pub(crate) embers: Vec<FireEmber>,
    pub(crate) distortions: Vec<FireDistortion>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FireLightEnvironment {
    pub(crate) darkness: f32,
    pub(crate) intensity_scale: f32,
}

impl Default for FireLightEnvironment {
    fn default() -> Self {
        Self {
            darkness: 0.0,
            intensity_scale: 1.0,
        }
    }
}

pub(crate) fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub(crate) fn smoothstep_f32(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub(crate) fn hash_f32(seed: u32) -> f32 {
    let mut x = seed.wrapping_mul(0x9e37_79b9) ^ 0x85eb_ca6b;
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    (x & 0x00ff_ffff) as f32 / 16_777_216.0
}

pub(crate) fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(crate) fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(crate) fn add3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub(crate) fn scale3(v: [f32; 3], s: f32) -> [f32; 3] {
    [v[0] * s, v[1] * s, v[2] * s]
}

pub(crate) fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        lerp_f32(a[0], b[0], t),
        lerp_f32(a[1], b[1], t),
        lerp_f32(a[2], b[2], t),
    ]
}

pub(crate) fn len3(v: [f32; 3]) -> f32 {
    dot3(v, v).sqrt()
}

pub(crate) fn normalize3(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let len_sq = dot3(v, v);
    if len_sq > 1e-6 {
        let inv = len_sq.sqrt().recip();
        scale3(v, inv)
    } else {
        fallback
    }
}

pub(crate) fn baked_map_darkness(shading: &LandscapeShading) -> f32 {
    if shading.transition == 0 {
        return 0.0;
    }
    let transition = (shading.transition as f32 / 65536.0) * 255.0;
    let dark_weight = (f32::from(shading.dark_weight) / 256.0).clamp(0.0, 1.0);
    let light_weight = (f32::from(shading.light_weight) / 256.0).clamp(0.0, 1.0);
    let dark_luma = (f32::from(shading.dark_color[0]) * 0.299
        + f32::from(shading.dark_color[1]) * 0.587
        + f32::from(shading.dark_color[2]) * 0.114)
        / 65535.0;
    let light_luma = (f32::from(shading.light_color[0]) * 0.299
        + f32::from(shading.light_color[1]) * 0.587
        + f32::from(shading.light_color[2]) * 0.114)
        / 65535.0;

    let sample_ratio = |level: f32| -> f32 {
        if level <= transition {
            let t = if transition <= 0.0 {
                0.0
            } else {
                (dark_weight * (transition - level) / transition).clamp(0.0, 1.0)
            };
            (1.0 - t) + 2.0 * t * dark_luma
        } else {
            let denom = (255.0 - transition).max(1.0);
            let t = (light_weight * (level - transition) / denom).clamp(0.0, 1.0);
            (1.0 - t) + 2.0 * t * light_luma
        }
    };

    let avg_ratio = 0.5 * (sample_ratio(240.0) + sample_ratio(255.0));
    ((0.94 - avg_ratio) / 0.54).clamp(0.0, 1.0)
}

impl FireLightEnvironment {
    pub(crate) fn from_scene(
        lighting: Option<([f32; 3], bool, f32)>,
        landscape_shading: &LandscapeShading,
    ) -> Self {
        let (lighting_darkness, intensity_scale) = match lighting {
            Some((ambient_tint, true, light_intensity)) => {
                let amb_luma =
                    (ambient_tint[0] * 0.299 + ambient_tint[1] * 0.587 + ambient_tint[2] * 0.114)
                        .clamp(0.0, 1.0);
                let l_dark = ((0.96 - amb_luma) / 0.60).clamp(0.0, 1.0);
                let i_scale = if light_intensity <= 0.0 {
                    0.0
                } else {
                    let norm = (light_intensity / 0.70).clamp(0.0, 2.0);
                    (0.45 + 0.55 * norm).clamp(0.70, 1.60)
                };
                (l_dark, i_scale)
            }
            _ => (0.0, 1.0),
        };
        let baked_darkness = baked_map_darkness(landscape_shading);
        let darkness = (1.0 - (1.0 - lighting_darkness) * (1.0 - baked_darkness)).clamp(0.0, 1.0);
        Self {
            darkness,
            intensity_scale,
        }
    }
}

struct FlameCluster {
    pos: [f32; 3],
    weight: f32,
    opacity_sum: f32,
}

impl FlameCluster {
    fn add_or_push(clusters: &mut Vec<Self>, pos: [f32; 3], opacity: f32, merge_radius: f32) {
        let r2 = merge_radius * merge_radius;
        for c in clusters.iter_mut() {
            let d = sub3(c.pos, pos);
            if dot3(d, d) <= r2 {
                let new_w = c.weight + 1.0;
                c.pos[0] = (c.pos[0] * c.weight + pos[0]) / new_w;
                c.pos[1] = (c.pos[1] * c.weight + pos[1]) / new_w;
                c.pos[2] = (c.pos[2] * c.weight + pos[2]) / new_w;
                c.weight = new_w;
                c.opacity_sum += opacity;
                return;
            }
        }
        clusters.push(Self {
            pos,
            weight: 1.0,
            opacity_sum: opacity,
        });
    }
}

fn spatial_hash(x: f32, z: f32, salt: f32) -> f32 {
    let v = (x * 12.9898 + z * 78.233 + salt * 37.719).sin() * 43_758.547;
    v - v.floor()
}

pub(crate) fn flicker_factor(time: f32, phase: f32, amplitude: f32) -> f32 {
    let wave = 0.52 * (time * 7.8 + phase).sin()
        + 0.31 * (time * 17.3 + phase * 2.3).sin()
        + 0.17 * (time * 31.1 + phase * 4.1).sin();
    1.0 + amplitude * wave
}

impl FireFxState {
    #[cfg(test)]
    fn alloc_ember_id(&mut self) -> u64 {
        let id = self.next_ember_id;
        self.next_ember_id = self.next_ember_id.wrapping_add(1);
        id
    }

    fn clear_all(&mut self) {
        self.blasts.clear();
        self.seen_blasts.clear();
        self.embers.clear();
        self.last_time_seconds = None;
        self.last_sim_tick_f = None;
        self.ground_spawn_accum = 0.0;
        self.torch_spawn_accum = 0.0;
    }

    fn reset_if_rewound(&mut self, current_tick: u32) {
        if current_tick < self.last_tick {
            self.clear_all();
        }
        self.last_tick = current_tick;
    }

    fn prune(&mut self, sim_tick_f: f32, current_tick: u32) {
        self.blasts.retain(|b| {
            let age = (sim_tick_f - b.birth_tick) / 30.0;
            (0.0..BLAST_MAX_LIFETIME).contains(&age)
        });
        self.seen_blasts
            .retain(|&(_, tick)| current_tick.saturating_sub(tick) <= SEEN_BLAST_RETENTION_TICKS);
    }

    fn record_blast(
        &mut self,
        key: ExplosionKey,
        pos: [f32; 3],
        birth_tick: u32,
        radius_world: i16,
    ) {
        if self.seen_blasts.iter().any(|(k, _)| *k == key) {
            return;
        }
        let radius_cells = (f32::from(radius_world.max(256)) / 512.0).clamp(1.2, 6.0);
        let id = self.next_blast_id;
        self.next_blast_id = self.next_blast_id.wrapping_add(1);
        self.seen_blasts.push((key, birth_tick));
        self.blasts.push(TrackedBlast {
            id,
            pos,
            birth_tick: birth_tick as f32,
            radius_cells,
            sparks_spawned: false,
        });
    }

    fn evict_for_blast_spark(&mut self) {
        if self.embers.len() < MAX_FIRE_EMBERS {
            return;
        }
        let victim = self
            .embers
            .iter()
            .enumerate()
            .filter(|(_, e)| e.kind != EmberKind::BlastSpark)
            .max_by(|(_, a), (_, b)| {
                let pa = a.age / a.lifetime.max(1.0e-4);
                let pb = b.age / b.lifetime.max(1.0e-4);
                pa.partial_cmp(&pb).unwrap_or(std::cmp::Ordering::Equal)
            })
            .or_else(|| {
                self.embers.iter().enumerate().max_by(|(_, a), (_, b)| {
                    let pa = a.age / a.lifetime.max(1.0e-4);
                    let pb = b.age / b.lifetime.max(1.0e-4);
                    pa.partial_cmp(&pb).unwrap_or(std::cmp::Ordering::Equal)
                })
            })
            .map(|(idx, _)| idx);
        if let Some(idx) = victim {
            self.embers.swap_remove(idx);
        }
    }

    fn integrate_embers(&mut self, dt: f32, wind: [f32; 2]) {
        let drag = (-BLAST_SPARK_DRAG * dt).exp();
        self.embers.retain_mut(|e| {
            e.age += dt;
            if e.age >= e.lifetime {
                return false;
            }
            match e.kind {
                EmberKind::BlastSpark => {
                    e.vel[0] *= drag;
                    e.vel[2] *= drag;
                    e.vel[1] = (e.vel[1] - e.gravity * dt) * drag;
                    e.pos[0] += e.vel[0] * dt;
                    e.pos[1] += e.vel[1] * dt;
                    e.pos[2] += e.vel[2] * dt;
                    if e.pos[1] < e.ground_y {
                        e.pos[1] = e.ground_y;
                        if e.vel[1] < 0.0 {
                            e.vel[1] = -e.vel[1] * 0.32;
                            e.vel[0] *= 0.65;
                            e.vel[2] *= 0.65;
                        }
                    }
                }
                EmberKind::GroundFlame | EmberKind::Torch => {
                    let wind_scale = if e.kind == EmberKind::GroundFlame {
                        0.85
                    } else {
                        0.70
                    };
                    let curl_x = (e.age * e.swirl_freq + e.seed).cos() * e.swirl_amp;
                    let curl_z =
                        (e.age * e.swirl_freq * 0.87 + e.seed + 1.57).sin() * e.swirl_amp * 0.78;
                    e.vel[0] = wind[0] * wind_scale + curl_x;
                    e.vel[2] = wind[1] * wind_scale + curl_z;
                    e.pos[0] += e.vel[0] * dt;
                    e.pos[1] += e.vel[1] * dt;
                    e.pos[2] += e.vel[2] * dt;
                }
            }
            true
        });
    }

    fn spawn_blast_sparks(&mut self, sim_tick_f: f32, wind: [f32; 2]) {
        let pending: Vec<(u64, [f32; 3], f32, f32)> = self
            .blasts
            .iter_mut()
            .filter(|b| !b.sparks_spawned)
            .map(|b| {
                b.sparks_spawned = true;
                (b.id, b.pos, b.birth_tick, b.radius_cells)
            })
            .collect();

        for (blast_id, pos, birth_tick, radius_cells) in pending {
            let initial_age = ((sim_tick_f - birth_tick) / 30.0).max(0.0);
            if initial_age >= BLAST_SPARK_LIFETIME_MAX {
                continue;
            }
            let burst_count = (18 + (radius_cells * 4.5) as usize).clamp(18, 32);
            let mut rng =
                blast_id.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ u64::from(birth_tick.to_bits());
            let ground_y = pos[1] + 0.06;
            let gravity = 9.8f32;
            let term = gravity / BLAST_SPARK_DRAG;

            for _ in 0..burst_count {
                let r_spd = rand_unit(&mut rng);
                let r_life = rand_unit(&mut rng);
                let r_az = rand_unit(&mut rng);
                let r_vy = rand_unit(&mut rng);
                let r_off = rand_unit(&mut rng);

                let lifetime = BLAST_SPARK_LIFETIME_MIN
                    + r_life * (BLAST_SPARK_LIFETIME_MAX - BLAST_SPARK_LIFETIME_MIN);
                if initial_age >= lifetime {
                    continue;
                }

                let az = r_az * core::f32::consts::TAU;
                let horiz_speed = 2.6 + r_spd * 4.4;
                let vx0 = az.cos() * horiz_speed + wind[0] * 0.5;
                let vz0 = az.sin() * horiz_speed + wind[1] * 0.5;
                let vy0 = 2.3 + r_vy * 3.5;

                let r0 = 0.10 + r_off * 0.18;
                let start_x = pos[0] + az.cos() * r0;
                let start_y = pos[1] + 0.28 + r_off * 0.12;
                let start_z = pos[2] + az.sin() * r0;

                let drag = (-BLAST_SPARK_DRAG * initial_age).exp();
                let decay_int = (1.0 - drag) / BLAST_SPARK_DRAG;
                let px = start_x + vx0 * decay_int;
                let mut py = start_y + (vy0 + term) * decay_int - term * initial_age;
                let pz = start_z + vz0 * decay_int;
                let mut vx = vx0 * drag;
                let mut vy = (vy0 + term) * drag - term;
                let mut vz = vz0 * drag;

                if py < ground_y {
                    py = ground_y;
                    if vy < 0.0 {
                        vy = -vy * 0.32;
                        vx *= 0.65;
                        vz *= 0.65;
                    }
                }

                self.evict_for_blast_spark();
                #[cfg(test)]
                let ember_id = self.alloc_ember_id();
                self.embers.push(ActiveEmber {
                    #[cfg(test)]
                    id: ember_id,
                    pos: [px, py, pz],
                    vel: [vx, vy, vz],
                    age: initial_age,
                    lifetime,
                    base_radius: 0.015 + r_vy * 0.011,
                    streak_scale: 0.62,
                    seed: r_az * core::f32::consts::TAU,
                    kind: EmberKind::BlastSpark,
                    gravity,
                    swirl_amp: 0.0,
                    swirl_freq: 0.0,
                    ground_y,
                    opacity_scale: 1.0,
                });
            }
        }
    }

    fn spawn_rising_ember(
        &mut self,
        kind: EmberKind,
        origin: [f32; 3],
        spread_radius: f32,
        wind: [f32; 2],
        opacity_scale: f32,
        initial_phase_01: Option<f32>,
    ) {
        if self.embers.len() >= MAX_FIRE_EMBERS {
            return;
        }
        let r0 = rand_unit(&mut self.rng_state);
        let r1 = rand_unit(&mut self.rng_state);
        let r2 = rand_unit(&mut self.rng_state);
        let r3 = rand_unit(&mut self.rng_state);
        let r4 = rand_unit(&mut self.rng_state);
        let r5 = rand_unit(&mut self.rng_state);
        let r6 = rand_unit(&mut self.rng_state);

        let (
            lifetime,
            rise_speed,
            base_radius,
            streak_scale,
            swirl_amp,
            swirl_freq,
            wind_scale,
            y_off,
        ) = match kind {
            EmberKind::GroundFlame => (
                1.45 + r0 * 1.25,
                1.05 + r1 * 0.95,
                0.019 + r2 * 0.012,
                0.38,
                0.26 + r3 * 0.30,
                2.6 + r4 * 2.0,
                0.85,
                0.14,
            ),
            EmberKind::Torch => (
                1.35 + r0 * 1.05,
                0.80 + r1 * 0.65,
                0.024 + r2 * 0.015,
                0.42,
                0.18 + r3 * 0.20,
                2.4 + r4 * 1.8,
                0.70,
                0.10,
            ),
            EmberKind::BlastSpark => return,
        };

        let angle = r5 * core::f32::consts::TAU;
        let seed = r6 * core::f32::consts::TAU;
        let age = initial_phase_01.map_or(0.0, |p| p * lifetime);

        let start_x = origin[0] + angle.cos() * spread_radius;
        let start_y = origin[1] + y_off;
        let start_z = origin[2] + angle.sin() * spread_radius;

        let freq_z = swirl_freq * 0.87;
        let dx = if age > 0.0 {
            wind[0] * wind_scale * age
                + ((age * swirl_freq + seed).sin() - seed.sin()) * (swirl_amp / swirl_freq)
        } else {
            0.0
        };
        let dz = if age > 0.0 {
            wind[1] * wind_scale * age
                + (-(age * freq_z + seed + 1.57).cos() + (seed + 1.57).cos())
                    * (swirl_amp * 0.78 / freq_z)
        } else {
            0.0
        };
        let vx = wind[0] * wind_scale + (age * swirl_freq + seed).cos() * swirl_amp;
        let vz = wind[1] * wind_scale + (age * freq_z + seed + 1.57).sin() * swirl_amp * 0.78;

        #[cfg(test)]
        let ember_id = self.alloc_ember_id();
        self.embers.push(ActiveEmber {
            #[cfg(test)]
            id: ember_id,
            pos: [start_x + dx, start_y + rise_speed * age, start_z + dz],
            vel: [vx, rise_speed, vz],
            age,
            lifetime,
            base_radius,
            streak_scale,
            seed,
            kind,
            gravity: 0.0,
            swirl_amp,
            swirl_freq,
            ground_y: origin[1],
            opacity_scale,
        });
    }

    pub(crate) fn sync_active_explosions(&mut self, sim: &Simulation, mesh_cells: (u16, u16)) {
        self.reset_if_rewound(sim.current_tick);
        let frame = WorldFrame::new(mesh_cells.0, mesh_cells.1);
        for e in &sim.combat.explosions {
            if !is_fiery_explosion(e.definition, e.damage.damage_type) {
                continue;
            }
            let key = ExplosionKey::Record {
                created: e.created,
                slot: e.slot,
                point: e.point,
            };
            let pos = frame.from_engine(e.point.map(|c| c as f32));
            self.record_blast(key, pos, e.created, e.radius);
        }
    }

    pub(crate) fn observe_tick(
        &mut self,
        sim: &Simulation,
        events: &[CombatEvent],
        mesh_cells: (u16, u16),
    ) {
        self.sync_active_explosions(sim, mesh_cells);
        for event in events {
            let CombatEvent::ProjectileDetonated {
                tick,
                projectile_id,
                definition,
                position,
                ..
            } = event
            else {
                continue;
            };
            let Some(proj) = sim
                .combat
                .definitions
                .projectiles
                .get(definition)
                .or_else(|| sim.engine.catalog.projectiles.get(definition))
            else {
                continue;
            };
            let is_area =
                proj.damage.flags & (DAMAGE_FLAG_AREA | DAMAGE_FLAG_DELAYED_EXPLOSION) != 0;
            if !is_area || !is_fiery_explosion(*definition, proj.damage.damage_type) {
                continue;
            }
            let pos = [
                position.x.to_f32(),
                position.y.to_f32(),
                position.z.to_f32(),
            ];
            let covered_by_record = self.blasts.iter().any(|b| {
                let dt = (b.birth_tick - *tick as f32).abs();
                let dx = b.pos[0] - pos[0];
                let dz = b.pos[2] - pos[2];
                dt <= 1.5 && dx * dx + dz * dz <= 1.5 * 1.5
            });
            if covered_by_record {
                continue;
            }
            let key = ExplosionKey::Detonation {
                tick: *tick,
                projectile_id: *projectile_id,
            };
            self.record_blast(key, pos, *tick, proj.damage.radius_lower_bound);
        }
        self.prune(sim.current_tick as f32, sim.current_tick);
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn collect_fire_effects(
    state: &mut FireFxState,
    local_sprites: &[LocalSurface],
    objects: &[DrawnObject],
    sim: &Simulation,
    mesh_cells: (u16, u16),
    static_lights: &[PointLight],
    camera_focus: [f32; 3],
    time_seconds: f32,
    tick_fraction: i32,
    paused: bool,
    light_env: FireLightEnvironment,
) -> FireFrameEffects {
    let frame = WorldFrame::new(mesh_cells.0, mesh_cells.1);
    let frac = (tick_fraction as f32 / 65536.0).clamp(0.0, 1.0);
    let sim_tick_f = if sim.current_tick == 0 {
        0.0
    } else {
        (sim.current_tick - 1) as f32 + frac
    };

    if state
        .last_sim_tick_f
        .is_some_and(|prev_tick| sim_tick_f + 1.0 < prev_tick)
    {
        state.clear_all();
    }
    state.sync_active_explosions(sim, mesh_cells);
    state.prune(sim_tick_f, sim.current_tick);

    let mut flame_clusters: Vec<FlameCluster> = Vec::new();

    for cell in sim.engine.fire.cells.iter().flatten() {
        let wx = i32::from(cell.x) * 512 + 256;
        let wy = i32::from(cell.y) * 512 + 256;
        let wz = sim.mesh_height_at(wx, wy);
        let pos = frame.from_engine([wx as f32, wy as f32, wz as f32]);
        FlameCluster::add_or_push(&mut flame_clusters, pos, 1.0, 2.5);
    }

    for s in local_sprites {
        if s.reflection.is_some() || s.media_surface {
            continue;
        }
        if !is_continuous_fire_source(s.collection_reference, s.sequence) {
            continue;
        }
        let pos = frame.from_engine(s.world.map(|c| c as f32));
        let opacity = if s.transparency == 0 {
            1.0
        } else {
            mandrake_view::media::surface_opacity(s.transparency)
        };
        FlameCluster::add_or_push(&mut flame_clusters, pos, opacity, 2.5);
    }

    for o in objects {
        if o.hidden || o.monster.is_some() {
            continue;
        }
        if is_continuous_fire_source(o.collection, o.sequence) {
            FlameCluster::add_or_push(&mut flame_clusters, o.position, 1.0, 2.4);
        }
    }

    let darkness = light_env.darkness.clamp(0.0, 1.0);
    let intensity_scale = light_env.intensity_scale.max(0.0);
    let flame_int_scale = lerp_f32(0.27, 1.75, darkness) * intensity_scale;
    let torch_radius = lerp_f32(3.2, 10.5, darkness);
    let torch_intensity = lerp_f32(0.34, 2.20, darkness) * intensity_scale;

    let mut scored_lights: Vec<(f32, PointLight)> =
        Vec::with_capacity(state.blasts.len() + flame_clusters.len() + static_lights.len());

    for blast in &state.blasts {
        let age = (sim_tick_f - blast.birth_tick) / 30.0;
        if !(0.0..BLAST_LIGHT_LIFETIME).contains(&age) {
            continue;
        }
        let t = age / BLAST_LIGHT_LIFETIME;
        let flash_decay = (1.0 - t).powf(1.20);
        let day_radius = (blast.radius_cells * 2.2).clamp(5.0, 7.5);
        let night_radius = (blast.radius_cells * 3.8).clamp(8.5, 14.5);
        let radius = lerp_f32(day_radius, night_radius, darkness);
        let day_intensity = (1.19 + (blast.radius_cells - 2.0).max(0.0) * 0.24).clamp(1.19, 1.85);
        let night_intensity = (4.50 + (blast.radius_cells - 2.0).max(0.0) * 0.80).clamp(4.50, 6.80);
        let base_intensity =
            lerp_f32(day_intensity, night_intensity, darkness) * intensity_scale * flash_decay;
        let phase =
            spatial_hash(blast.pos[0], blast.pos[2], blast.birth_tick) * core::f32::consts::TAU;
        let flick = flicker_factor(time_seconds, phase, 0.10);
        let light = PointLight {
            pos: [blast.pos[0], blast.pos[1] + 0.95, blast.pos[2], radius],
            color: [1.0, 0.56, 0.16, base_intensity * flick],
        };
        let dx = light.pos[0] - camera_focus[0];
        let dz = light.pos[2] - camera_focus[2];
        let dist = (dx * dx + dz * dz).sqrt();
        let score = (2.8 * light.color[3] * radius) / (1.0 + dist * 0.07);
        scored_lights.push((score, light));
    }

    for c in &flame_clusters {
        let qx = c.pos[0].floor();
        let qz = c.pos[2].floor();
        let phase = spatial_hash(qx, qz, 1.0) * core::f32::consts::TAU;
        let mean_opacity = (c.opacity_sum / c.weight.max(1.0)).clamp(0.20, 1.0);
        let weight_excess = (c.weight.sqrt() - 1.0).max(0.0);
        let day_radius = (2.8 + weight_excess * 0.65).min(4.4);
        let night_radius = (5.2 + weight_excess * 1.40).min(8.5);
        let radius = lerp_f32(day_radius, night_radius, darkness);
        let base_intensity =
            (1.18 + weight_excess * 0.36).min(2.25) * mean_opacity * flame_int_scale;
        let flick = flicker_factor(time_seconds, phase, 0.20);
        let jitter_x = (time_seconds * 6.1 + phase).sin() * 0.11;
        let jitter_z = (time_seconds * 6.9 + phase * 1.7).cos() * 0.11;
        let light = PointLight {
            pos: [
                c.pos[0] + jitter_x,
                c.pos[1] + 0.70,
                c.pos[2] + jitter_z,
                radius,
            ],
            color: [1.0, 0.48, 0.10, base_intensity * flick],
        };
        let dx = light.pos[0] - camera_focus[0];
        let dz = light.pos[2] - camera_focus[2];
        let dist = (dx * dx + dz * dz).sqrt();
        let score = (light.color[3] * radius) / (1.0 + dist * 0.07);
        scored_lights.push((score, light));
    }

    for &tl in static_lights {
        let phase = spatial_hash(tl.pos[0], tl.pos[2], 3.0) * core::f32::consts::TAU;
        let flick = flicker_factor(time_seconds, phase, 0.16);
        let light = PointLight {
            pos: [tl.pos[0], tl.pos[1], tl.pos[2], torch_radius],
            color: [1.0, 0.54, 0.14, torch_intensity * flick],
        };
        let dx = light.pos[0] - camera_focus[0];
        let dz = light.pos[2] - camera_focus[2];
        let dist = (dx * dx + dz * dz).sqrt();
        let score = (0.95 * light.color[3] * torch_radius) / (1.0 + dist * 0.07);
        scored_lights.push((score, light));
    }

    scored_lights.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let lights: Vec<PointLight> = scored_lights
        .into_iter()
        .take(MAX_FIRE_LIGHTS)
        .map(|(_, l)| l)
        .collect();

    let mut distortions: Vec<FireDistortion> = Vec::new();
    let wind = sim.engine.wind.as_ref().map_or([0.16f32, 0.06f32], |w| {
        [
            (w.velocity[0] as f32 / 65536.0).clamp(-0.7, 0.7),
            (w.velocity[1] as f32 / 65536.0).clamp(-0.7, 0.7),
        ]
    });

    flame_clusters.sort_by(|a, b| {
        let da = (a.pos[0] - camera_focus[0]).powi(2) + (a.pos[2] - camera_focus[2]).powi(2);
        let db = (b.pos[0] - camera_focus[0]).powi(2) + (b.pos[2] - camera_focus[2]).powi(2);
        da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut active_clusters: Vec<(&FlameCluster, f32, f32)> = Vec::new();
    for c in flame_clusters.iter().take(36) {
        let mean_opacity = (c.opacity_sum / c.weight.max(1.0)).clamp(0.0, 1.0);
        if mean_opacity < 0.28 {
            continue;
        }
        if distortions.len() < MAX_FIRE_DISTORTIONS {
            let half_w = (1.05 + c.weight.sqrt() * 0.52).min(2.8);
            let height = (2.35 + c.weight.sqrt() * 0.50).min(3.8);
            let strength_px = (4.2 + c.weight.sqrt() * 0.55).min(6.0) * mean_opacity;
            let qx = c.pos[0].floor();
            let qz = c.pos[2].floor();
            let seed = spatial_hash(qx, qz, 11.0) * 23.0;
            distortions.push(FireDistortion {
                pos_radius: [c.pos[0], c.pos[1] + 0.25, c.pos[2], half_w],
                params: [height, strength_px, seed, 0.0],
            });
        }
        let target_count = (10.0 + c.weight.sqrt() * 4.5).min(24.0);
        let rate = (target_count / 2.05) * mean_opacity;
        active_clusters.push((c, mean_opacity, rate));
    }

    let mut nearby_torches_scored: Vec<(f32, [f32; 3])> = static_lights
        .iter()
        .filter_map(|tl| {
            let dx = tl.pos[0] - camera_focus[0];
            let dz = tl.pos[2] - camera_focus[2];
            let dist_sq = dx * dx + dz * dz;
            (dist_sq <= 45.0 * 45.0).then_some((dist_sq, [tl.pos[0], tl.pos[1], tl.pos[2]]))
        })
        .collect();
    nearby_torches_scored
        .sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut nearby_torches: Vec<[f32; 3]> = Vec::with_capacity(nearby_torches_scored.len().min(16));
    for (_, pos) in nearby_torches_scored.into_iter().take(16) {
        if distortions.len() < MAX_FIRE_DISTORTIONS {
            let seed = spatial_hash(pos[0], pos[2], 29.0) * 19.0;
            distortions.push(FireDistortion {
                pos_radius: [pos[0], pos[1], pos[2], 0.85],
                params: [1.85, 3.2, seed, 0.0],
            });
        }
        nearby_torches.push(pos);
    }

    let (is_first_frame, step_dt, step_count) = match state.last_time_seconds {
        None => (true, 0.0, 0u32),
        Some(prev) => {
            if paused {
                (false, 0.0, 0)
            } else {
                let raw_dt = (time_seconds - prev).max(0.0);
                if raw_dt > MAX_SUBSTEP_SPAN {
                    state.embers.clear();
                    state.ground_spawn_accum = 0.0;
                    state.torch_spawn_accum = 0.0;
                    (true, 0.0, 0)
                } else if raw_dt <= MAX_STEP_DT {
                    (false, raw_dt, u32::from(raw_dt > 0.0))
                } else {
                    let steps = (raw_dt / MAX_STEP_DT).ceil() as u32;
                    (false, raw_dt / steps as f32, steps)
                }
            }
        }
    };
    state.last_time_seconds = Some(time_seconds);
    state.last_sim_tick_f = Some(sim_tick_f);

    for _ in 0..step_count {
        state.integrate_embers(step_dt, wind);
    }

    state.spawn_blast_sparks(sim_tick_f, wind);

    if is_first_frame {
        for &(c, mean_opacity, _) in &active_clusters {
            let count = (10 + (c.weight.sqrt() * 4.5) as usize).min(24);
            let weight_factor = c.weight.sqrt().min(2.4) * 0.52;
            for _ in 0..count {
                if state.embers.len() >= MAX_FIRE_EMBERS {
                    break;
                }
                let r_spr = rand_unit(&mut state.rng_state);
                let r_age = rand_unit(&mut state.rng_state);
                let spread = 0.12 + (0.28 + r_spr * 0.48) * weight_factor;
                let phase = 0.08 + r_age * 0.80;
                state.spawn_rising_ember(
                    EmberKind::GroundFlame,
                    c.pos,
                    spread,
                    wind,
                    mean_opacity,
                    Some(phase),
                );
            }
        }
        for &pos in &nearby_torches {
            for _ in 0..4 {
                if state.embers.len() >= MAX_FIRE_EMBERS {
                    break;
                }
                let r_age = rand_unit(&mut state.rng_state);
                let phase = 0.08 + r_age * 0.80;
                state.spawn_rising_ember(EmberKind::Torch, pos, 0.18, wind, 1.0, Some(phase));
            }
        }
    } else if !paused && step_count > 0 {
        let total_dt = step_dt * step_count as f32;
        let total_ground_rate: f32 = active_clusters.iter().map(|(_, _, r)| *r).sum();
        if total_ground_rate > 0.0 {
            state.ground_spawn_accum =
                (state.ground_spawn_accum + total_ground_rate * total_dt).min(64.0);
            while state.ground_spawn_accum >= 1.0 {
                state.ground_spawn_accum -= 1.0;
                if state.embers.len() >= MAX_FIRE_EMBERS {
                    continue;
                }
                let pick = rand_unit(&mut state.rng_state) * total_ground_rate;
                let mut acc = 0.0;
                let mut chosen = active_clusters[active_clusters.len() - 1];
                for &entry in &active_clusters {
                    acc += entry.2;
                    if pick <= acc {
                        chosen = entry;
                        break;
                    }
                }
                let (c, mean_opacity, _) = chosen;
                let r_spr = rand_unit(&mut state.rng_state);
                let spread = 0.12 + (0.28 + r_spr * 0.48) * c.weight.sqrt().min(2.4) * 0.52;
                state.spawn_rising_ember(
                    EmberKind::GroundFlame,
                    c.pos,
                    spread,
                    wind,
                    mean_opacity,
                    None,
                );
            }
        }
        if !nearby_torches.is_empty() {
            let total_torch_rate = nearby_torches.len() as f32 * (4.0 / 1.85);
            state.torch_spawn_accum =
                (state.torch_spawn_accum + total_torch_rate * total_dt).min(32.0);
            while state.torch_spawn_accum >= 1.0 {
                state.torch_spawn_accum -= 1.0;
                if state.embers.len() >= MAX_FIRE_EMBERS {
                    continue;
                }
                let idx = state.torch_rr % nearby_torches.len();
                state.torch_rr = state.torch_rr.wrapping_add(1);
                let pos = nearby_torches[idx];
                state.spawn_rising_ember(EmberKind::Torch, pos, 0.18, wind, 1.0, None);
            }
        }
    }

    let mut embers: Vec<FireEmber> = Vec::with_capacity(state.embers.len());
    for e in &state.embers {
        let phase = (e.age / e.lifetime.max(1.0e-4)).clamp(0.0, 1.0);
        let (alpha, radius, hdr_color) = match e.kind {
            EmberKind::BlastSpark => {
                let life = 1.0 - phase;
                let alpha = life * life * 0.92;
                let radius = e.base_radius * (0.55 + 0.45 * life);
                let heat = 0.30 + 0.70 * life;
                (
                    alpha,
                    radius,
                    [3.6 * heat + 0.52, 1.12 * heat + 0.09, 0.12 * heat],
                )
            }
            EmberKind::GroundFlame => {
                let fade_in = (phase / 0.12).clamp(0.0, 1.0);
                let fade_out = ((1.0 - phase) / 0.38).clamp(0.0, 1.0);
                let alpha = fade_in * fade_out * fade_out * e.opacity_scale * 0.88;
                let radius = e.base_radius * (1.0 - phase * 0.34);
                let heat = 1.0 - phase * 0.54;
                (
                    alpha,
                    radius,
                    [2.95 * heat + 0.45, 0.90 * heat + 0.08, 0.09 * heat],
                )
            }
            EmberKind::Torch => {
                let fade_in = (phase / 0.14).clamp(0.0, 1.0);
                let fade_out = ((1.0 - phase) / 0.40).clamp(0.0, 1.0);
                let alpha = fade_in * fade_out * fade_out * 0.84;
                let radius = e.base_radius * (1.0 - phase * 0.35);
                let heat = 1.0 - phase * 0.55;
                (
                    alpha,
                    radius,
                    [2.85 * heat + 0.45, 1.02 * heat + 0.08, 0.13 * heat],
                )
            }
        };
        if alpha < 0.01 {
            continue;
        }
        embers.push(FireEmber {
            pos_size: [e.pos[0], e.pos[1], e.pos[2], radius],
            color_alpha: [hdr_color[0], hdr_color[1], hdr_color[2], alpha],
            velocity: [e.vel[0], e.vel[1], e.vel[2], e.streak_scale],
        });
    }

    FireFrameEffects {
        lights,
        embers,
        distortions,
    }
}

pub(crate) fn deduplicate_legacy_scene_lights(
    legacy_lights: Vec<PointLight>,
    fire_lights: &[PointLight],
) -> Vec<PointLight> {
    if fire_lights.is_empty() {
        return legacy_lights;
    }
    let remaining_slots = MAX_FIRE_LIGHTS.saturating_sub(fire_lights.len());
    if remaining_slots == 0 {
        return Vec::new();
    }
    legacy_lights
        .into_iter()
        .filter(|legacy| {
            !fire_lights.iter().any(|fire| {
                let dx = legacy.pos[0] - fire.pos[0];
                let dz = legacy.pos[2] - fire.pos[2];
                dx * dx + dz * dz <= LEGACY_LIGHT_DEDUP_RADIUS_SQ
            })
        })
        .take(remaining_slots)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object_sprites::ObjectKind;
    use mandrake_common::FourCC;
    use mandrake_sim::explosions::Explosion;
    use mandrake_sprites::fire_kind::classify_scenery;
    use mandrake_sprites::fire_kind::{FireKind, classify_drawn_object, classify_local_surface};
    use mandrake_tag::DamageDefinition;

    fn dummy_object(collection: FourCC, sequence: u8, scale: i32, pos: [f32; 3]) -> DrawnObject {
        DrawnObject {
            kind: ObjectKind::Dormant,
            object: 1,
            world: [0, 0, 0],
            position: pos,
            velocity: [0, 0, 0],
            facing: 0,
            collection,
            sequence,
            frame: 0,
            view: 0,
            scale,
            flags: 0,
            hidden: false,
            mirror_x: false,
            mirror_y: false,
            permutation: 0,
            player: -1,
            shading_slot: 0,
            core: None,
            transfer: (0, 0, 0),
            monster: None,
        }
    }

    fn dummy_explosion(
        definition: FourCC,
        damage_type: i16,
        created: u32,
        slot: i16,
        point: [i32; 3],
        radius: i16,
    ) -> Explosion {
        Explosion {
            definition,
            damage: DamageDefinition {
                damage_type,
                flags: DAMAGE_FLAG_DELAYED_EXPLOSION,
                damage_lower_bound: 1280,
                damage_delta: 0,
                radius_lower_bound: radius,
                radius_delta: 0,
                word_0c: 195,
                word_0e: 0,
            },
            reach: 195,
            radius,
            victims: Vec::new(),
            owner: 0,
            point,
            created,
            info: None,
            slot,
            updating: false,
        }
    }

    #[test]
    fn classifies_myth2_fire_explosion_and_smoke_tags() {
        assert_eq!(
            classify_local_surface(FourCC(*b"fire"), 0, false),
            FireKind::Flame
        );
        assert_eq!(
            classify_local_surface(FourCC(*b"fire"), 1, false),
            FireKind::None
        );
        assert_eq!(
            classify_local_surface(FourCC(*b"11cf"), 0, false),
            FireKind::Flame
        );
        assert_eq!(
            classify_local_surface(FourCC(*b"dwnt"), 24, false),
            FireKind::Explosion
        );
        assert_eq!(
            classify_local_surface(FourCC(*b"dwmo"), 23, false),
            FireKind::Explosion
        );
        assert_eq!(
            classify_local_surface(FourCC(*b"maud"), 26, false),
            FireKind::Flame
        );
        assert_eq!(
            classify_local_surface(FourCC(*b"inme"), 12, false),
            FireKind::Smoke
        );
        assert_eq!(
            classify_local_surface(FourCC(*b"dwnt"), 26, false),
            FireKind::Smoke
        );
        assert_eq!(
            classify_local_surface(FourCC(*b"wate"), 3, false),
            FireKind::None
        );

        assert_eq!(
            classify_drawn_object(FourCC(*b"dwm2"), 24, 256, false, true),
            FireKind::Explosion
        );
        assert_eq!(
            classify_drawn_object(FourCC(*b"dwm2"), 24, 112, false, true),
            FireKind::Flame
        );
        assert_eq!(
            classify_drawn_object(FourCC(*b"dwm2"), 27, 256, false, false),
            FireKind::None
        );
        assert_eq!(
            classify_drawn_object(FourCC(*b"dwm2"), 22, 256, false, false),
            FireKind::None
        );
        assert_eq!(
            classify_drawn_object(FourCC(*b"dwm2"), 26, 256, false, false),
            FireKind::Smoke
        );
        assert_eq!(
            classify_drawn_object(FourCC(*b"dwm2"), 0, 256, true, true),
            FireKind::None
        );
        assert_eq!(
            classify_drawn_object(FourCC(*b"ma02"), 10, 256, false, true),
            FireKind::Explosion
        );
        assert_eq!(
            classify_drawn_object(FourCC(*b"ma02"), 23, 256, false, true),
            FireKind::Flame
        );
        assert_eq!(
            classify_drawn_object(FourCC(*b"ma02"), 26, 256, false, true),
            FireKind::Flame
        );
        assert_eq!(
            classify_drawn_object(FourCC(*b"casm"), 4, 256, false, false),
            FireKind::None
        );
        assert_eq!(
            classify_drawn_object(FourCC(*b"arch"), 22, 256, false, true),
            FireKind::Flame
        );
        assert_eq!(
            classify_drawn_object(FourCC(*b"arch"), 22, 256, false, false),
            FireKind::None
        );
        assert_eq!(
            classify_scenery(Some(FourCC(*b"tito")), false),
            FireKind::Flame
        );
        assert_eq!(classify_scenery(None, true), FireKind::Flame);
        assert_eq!(
            classify_scenery(Some(FourCC(*b"01tr")), false),
            FireKind::None
        );
    }

    #[test]
    fn flying_sparks_produce_zero_shockwaves_blast_lights_or_radial_bursts() {
        let mut sim = Simulation::new(0);
        sim.current_tick = 748;
        let mesh_cells = (128, 128);
        let mut state = FireFxState::default();

        let sparks = vec![
            dummy_object(FourCC(*b"dwm2"), 27, 256, [4.0, 1.0, 2.0]),
            dummy_object(FourCC(*b"dwm2"), 24, 110, [8.0, 1.5, 5.0]),
            dummy_object(FourCC(*b"dwm2"), 24, 120, [-6.0, 1.2, 3.0]),
            dummy_object(FourCC(*b"dwm2"), 24, 256, [0.5, 0.8, 0.2]),
            dummy_object(FourCC(*b"ma02"), 23, 256, [12.0, 2.0, -4.0]),
            dummy_object(FourCC(*b"ma02"), 26, 256, [14.0, 2.0, -4.0]),
            dummy_object(FourCC(*b"arch"), 22, 256, [20.0, 1.0, 0.0]),
        ];
        let fx = collect_fire_effects(
            &mut state,
            &[],
            &sparks,
            &sim,
            mesh_cells,
            &[],
            [0.0, 0.0, 0.0],
            748.0 / 30.0,
            65536,
            false,
            FireLightEnvironment::default(),
        );
        assert!(fx.distortions.is_empty());
        assert!(fx.lights.is_empty());
        assert!(fx.embers.is_empty());
    }

    #[test]
    fn authoritative_fiery_explosion_produces_no_shockwave_and_one_decaying_blast() {
        let mut sim = Simulation::new(0);
        let mesh_cells = (128, 128);
        let mut state = FireFxState::default();

        sim.current_tick = 101;
        sim.combat.explosions.push(dummy_explosion(
            FourCC(*b"wiex"),
            0,
            100,
            0,
            [5120, 5120, 0],
            3072,
        ));
        sim.combat.explosions.push(dummy_explosion(
            FourCC(*b"fels"),
            8,
            100,
            1,
            [5120, 5120, 0],
            1024,
        ));
        let non_fire = collect_fire_effects(
            &mut state,
            &[],
            &[],
            &sim,
            mesh_cells,
            &[],
            [0.0, 0.0, 0.0],
            101.0 / 30.0,
            65536,
            false,
            FireLightEnvironment::default(),
        );
        assert!(non_fire.distortions.is_empty());
        assert!(non_fire.lights.is_empty());
        assert!(non_fire.embers.is_empty());

        sim.combat.explosions.clear();
        sim.current_tick = 738;
        let bottle_expl = dummy_explosion(FourCC(*b"dwbl"), 0, 737, 0, [5120, 5120, 0], 1152);
        sim.combat.explosions.push(bottle_expl);

        let at_detonation = collect_fire_effects(
            &mut state,
            &[],
            &[],
            &sim,
            mesh_cells,
            &[],
            [0.0, 0.0, 0.0],
            738.0 / 30.0,
            65536,
            false,
            FireLightEnvironment::default(),
        );
        assert!(at_detonation.distortions.is_empty());
        assert_eq!(at_detonation.lights.len(), 1);
        assert!(!at_detonation.embers.is_empty());
        let initial_intensity = at_detonation.lights[0].color[3];

        sim.current_tick = 742;
        let mid_blast = collect_fire_effects(
            &mut state,
            &[],
            &[],
            &sim,
            mesh_cells,
            &[],
            [0.0, 0.0, 0.0],
            742.0 / 30.0,
            65536,
            false,
            FireLightEnvironment::default(),
        );
        assert!(mid_blast.distortions.is_empty());
        assert_eq!(mid_blast.lights.len(), 1);
        assert!(mid_blast.lights[0].color[3] < initial_intensity);
        assert!(!mid_blast.embers.is_empty());

        sim.current_tick = 762;
        let expired = collect_fire_effects(
            &mut state,
            &[],
            &[],
            &sim,
            mesh_cells,
            &[],
            [0.0, 0.0, 0.0],
            762.0 / 30.0,
            65536,
            false,
            FireLightEnvironment::default(),
        );
        assert!(expired.distortions.is_empty());
        assert!(expired.lights.is_empty());
        assert!(expired.embers.is_empty());
    }

    #[test]
    fn sparks_advance_smoothly_at_240fps_across_nudges_panning_and_blast_pruning() {
        let mut sim = Simulation::new(0);
        let mesh_cells = (128, 128);
        let mut state = FireFxState::default();

        sim.current_tick = 520;
        sim.combat.explosions.push(dummy_explosion(
            FourCC(*b"dwbl"),
            0,
            500,
            0,
            [4096, 4096, 0],
            1024,
        ));
        sim.combat.explosions.push(dummy_explosion(
            FourCC(*b"dwbl"),
            0,
            519,
            1,
            [6144, 6144, 0],
            1280,
        ));

        let torches = [PointLight {
            pos: [12.0, 1.0, 12.0, 5.5],
            color: [1.0, 0.44, 0.08, 1.3],
        }];

        let dt = 1.0f32 / 240.0;
        let max_expected_step = 0.08f32;
        let mut prev_positions: std::collections::HashMap<u64, [f32; 3]> =
            std::collections::HashMap::new();
        let mut saw_blast_prune = false;
        let mut verified_pairs = 0usize;

        for frame in 0..80 {
            let t = 10.0 + frame as f32 * dt;
            let ticks_elapsed = (frame / 8) as u32;
            sim.current_tick = 520 + ticks_elapsed;
            let frac = (frame % 8) * 8192;

            let nudge = (frame as f32 * 0.37).sin() * 0.04;
            let fire_objs = vec![
                dummy_object(FourCC(*b"fire"), 0, 256, [2.0 + nudge, 0.0, 3.0 - nudge]),
                dummy_object(FourCC(*b"fire"), 0, 256, [20.0 - nudge, 0.0, 20.0 + nudge]),
            ];
            let cam_x = if frame % 2 == 0 { 0.0 } else { 25.0 };
            let prev_blast_count = state.blasts.len();

            let fx = collect_fire_effects(
                &mut state,
                &[],
                &fire_objs,
                &sim,
                mesh_cells,
                &torches,
                [cam_x, 0.0, cam_x],
                t,
                frac,
                false,
                FireLightEnvironment::default(),
            );
            assert!(
                fx.distortions.iter().all(|d| d.params[3] == 0.0),
                "only heat-haze distortions should be emitted"
            );
            if prev_blast_count == 2 && state.blasts.len() == 1 {
                saw_blast_prune = true;
            }

            let mut next_positions = std::collections::HashMap::with_capacity(state.embers.len());
            for e in &state.embers {
                if let Some(&prev) = prev_positions.get(&e.id) {
                    let dx = e.pos[0] - prev[0];
                    let dy = e.pos[1] - prev[1];
                    let dz = e.pos[2] - prev[2];
                    let step = (dx * dx + dy * dy + dz * dz).sqrt();
                    assert!(
                        step <= max_expected_step,
                        "ember {} ({:?}) jumped {step} cells in one 1/240s frame at frame {frame}",
                        e.id,
                        e.kind,
                    );
                    verified_pairs += 1;
                }
                next_positions.insert(e.id, e.pos);
            }
            prev_positions = next_positions;
        }

        assert!(saw_blast_prune, "older blast must have expired and pruned");
        assert!(verified_pairs > 500, "expected many continuous ember steps");
    }

    #[test]
    fn paused_freezes_embers_in_place() {
        let mut sim = Simulation::new(0);
        sim.current_tick = 100;
        let mesh_cells = (128, 128);
        let mut state = FireFxState::default();

        let fire_objs = vec![dummy_object(FourCC(*b"fire"), 0, 256, [5.0, 0.0, 5.0])];
        sim.combat.explosions.push(dummy_explosion(
            FourCC(*b"dwbl"),
            0,
            99,
            0,
            [5120, 5120, 0],
            1152,
        ));

        let initial = collect_fire_effects(
            &mut state,
            &[],
            &fire_objs,
            &sim,
            mesh_cells,
            &[],
            [0.0, 0.0, 0.0],
            1.0,
            65536,
            false,
            FireLightEnvironment::default(),
        );
        assert!(!initial.embers.is_empty());
        let snapshot: Vec<[f32; 4]> = initial.embers.iter().map(|e| e.pos_size).collect();

        for step in 1..=20 {
            let frozen = collect_fire_effects(
                &mut state,
                &[],
                &fire_objs,
                &sim,
                mesh_cells,
                &[],
                [0.0, 0.0, 0.0],
                1.0 + step as f32 * 0.25,
                65536,
                true,
                FireLightEnvironment::default(),
            );
            let now: Vec<[f32; 4]> = frozen.embers.iter().map(|e| e.pos_size).collect();
            assert_eq!(now, snapshot, "embers drifted while paused at step {step}");
        }

        let before_resume: Vec<(u64, [f32; 3])> =
            state.embers.iter().map(|e| (e.id, e.pos)).collect();
        let _ = collect_fire_effects(
            &mut state,
            &[],
            &fire_objs,
            &sim,
            mesh_cells,
            &[],
            [0.0, 0.0, 0.0],
            6.0 + 1.0 / 240.0,
            65536,
            false,
            FireLightEnvironment::default(),
        );
        for (id, prev) in before_resume {
            if let Some(after) = state.embers.iter().find(|e| e.id == id) {
                let dx = after.pos[0] - prev[0];
                let dy = after.pos[1] - prev[1];
                let dz = after.pos[2] - prev[2];
                let dist = (dx * dx + dy * dy + dz * dz).sqrt();
                assert!(
                    dist > 0.0 && dist <= 0.08,
                    "ember {id} moved {dist} right after unpausing"
                );
            }
        }
    }

    #[test]
    fn flame_clusters_merge_nearby_ground_fires() {
        let mut clusters = Vec::new();
        FlameCluster::add_or_push(&mut clusters, [10.0, 0.0, 10.0], 1.0, 2.6);
        FlameCluster::add_or_push(&mut clusters, [11.0, 0.0, 10.5], 0.8, 2.6);
        FlameCluster::add_or_push(&mut clusters, [25.0, 0.0, 25.0], 1.0, 2.6);
        assert_eq!(clusters.len(), 2);
        assert_eq!(clusters[0].weight, 2.0);
        assert_eq!(clusters[1].weight, 1.0);
    }

    #[test]
    fn static_lights_distance_filtered_before_taking_sixteen() {
        let sim = Simulation::new(0);
        let mesh_cells = (128, 128);
        let camera_focus = [100.0f32, 0.0, 100.0];

        let mut torches: Vec<PointLight> = (0..20)
            .map(|i| PointLight {
                pos: [i as f32, 1.0, 0.0, 5.5],
                color: [1.0, 0.44, 0.08, 1.3],
            })
            .collect();
        let nearby_positions = [
            [102.0, 1.0, 100.0],
            [96.0, 1.0, 104.0],
            [110.0, 1.0, 95.0],
            [120.0, 1.0, 115.0],
        ];
        for pos in nearby_positions {
            torches.push(PointLight {
                pos: [pos[0], pos[1], pos[2], 5.5],
                color: [1.0, 0.44, 0.08, 1.3],
            });
        }

        let mut state = FireFxState::default();
        let fx = collect_fire_effects(
            &mut state,
            &[],
            &[],
            &sim,
            mesh_cells,
            &torches,
            camera_focus,
            1.0,
            65536,
            false,
            FireLightEnvironment::default(),
        );
        assert_eq!(fx.distortions.len(), nearby_positions.len());
        assert_eq!(state.embers.len(), nearby_positions.len() * 4);
        for d in &fx.distortions {
            let dx = d.pos_radius[0] - camera_focus[0];
            let dz = d.pos_radius[2] - camera_focus[2];
            assert!(dx * dx + dz * dz <= 45.0 * 45.0);
        }

        let dense_torches: Vec<PointLight> = (0..24)
            .rev()
            .map(|i| PointLight {
                pos: [
                    camera_focus[0] + (i as f32) * 1.5,
                    1.0,
                    camera_focus[2],
                    5.5,
                ],
                color: [1.0, 0.44, 0.08, 1.3],
            })
            .collect();
        let mut dense_state = FireFxState::default();
        let dense_fx = collect_fire_effects(
            &mut dense_state,
            &[],
            &[],
            &sim,
            mesh_cells,
            &dense_torches,
            camera_focus,
            1.0,
            65536,
            false,
            FireLightEnvironment::default(),
        );
        assert_eq!(dense_fx.distortions.len(), 16);
        for (idx, d) in dense_fx.distortions.iter().enumerate() {
            let expected_x = camera_focus[0] + (idx as f32) * 1.5;
            assert!(
                (d.pos_radius[0] - expected_x).abs() < 1e-4,
                "slot {idx}: got {}, expected {expected_x}",
                d.pos_radius[0]
            );
        }
    }

    fn sunlit_landscape_shading() -> LandscapeShading {
        LandscapeShading {
            dark_weight: 229,
            light_weight: 25,
            dark_color: [0, 0, 3932],
            light_color: [65535, 41287, 0],
            transition: (0.95 * 65536.0) as u32,
            fog: Default::default(),
        }
    }

    #[test]
    fn daytime_fire_and_torches_are_restrained_while_night_is_full_strength() {
        let mut sim = Simulation::new(0);
        sim.current_tick = 200;
        let mesh_cells = (128, 128);
        let fire_objs = vec![dummy_object(FourCC(*b"fire"), 0, 256, [4.0, 0.0, 4.0])];
        let torches = [PointLight {
            pos: [14.0, 1.0, 4.0, 5.5],
            color: [1.0, 0.44, 0.08, 1.3],
        }];
        sim.combat.explosions.push(dummy_explosion(
            FourCC(*b"dwbl"),
            0,
            199,
            0,
            [5120, 5120, 0],
            1152,
        ));

        let day_env = FireLightEnvironment::from_scene(None, &sunlit_landscape_shading());
        let dusk_env = FireLightEnvironment::from_scene(
            Some(([0.85, 0.663, 0.527], true, 0.40)),
            &sunlit_landscape_shading(),
        );
        let night_env = FireLightEnvironment::from_scene(
            Some(([0.325, 0.377, 0.481], true, 0.65)),
            &sunlit_landscape_shading(),
        );

        assert_eq!(day_env.darkness, 0.0);
        assert!(
            (0.35..=0.55).contains(&dusk_env.darkness),
            "dusk darkness {}",
            dusk_env.darkness
        );
        assert!(
            night_env.darkness >= 0.90,
            "night darkness {}",
            night_env.darkness
        );

        let mut day_state = FireFxState::default();
        let day_fx = collect_fire_effects(
            &mut day_state,
            &[],
            &fire_objs,
            &sim,
            mesh_cells,
            &torches,
            [0.0, 0.0, 0.0],
            1.0,
            65536,
            false,
            day_env,
        );
        let mut dusk_state = FireFxState::default();
        let dusk_fx = collect_fire_effects(
            &mut dusk_state,
            &[],
            &fire_objs,
            &sim,
            mesh_cells,
            &torches,
            [0.0, 0.0, 0.0],
            1.0,
            65536,
            false,
            dusk_env,
        );
        let mut night_state = FireFxState::default();
        let night_fx = collect_fire_effects(
            &mut night_state,
            &[],
            &fire_objs,
            &sim,
            mesh_cells,
            &torches,
            [0.0, 0.0, 0.0],
            1.0,
            65536,
            false,
            night_env,
        );

        let find_near = |lights: &[PointLight], x: f32| -> PointLight {
            *lights
                .iter()
                .min_by(|a, b| {
                    (a.pos[0] - x)
                        .abs()
                        .partial_cmp(&(b.pos[0] - x).abs())
                        .unwrap()
                })
                .unwrap()
        };

        let day_flame = find_near(&day_fx.lights, 4.0);
        let dusk_flame = find_near(&dusk_fx.lights, 4.0);
        let night_flame = find_near(&night_fx.lights, 4.0);

        let day_torch = find_near(&day_fx.lights, 14.0);
        let dusk_torch = find_near(&dusk_fx.lights, 14.0);
        let night_torch = find_near(&night_fx.lights, 14.0);

        let blast_x = 64.0 - (5120.0 / 512.0);
        let day_blast = find_near(&day_fx.lights, blast_x);
        let dusk_blast = find_near(&dusk_fx.lights, blast_x);
        let night_blast = find_near(&night_fx.lights, blast_x);

        assert!(day_flame.color[3] < dusk_flame.color[3]);
        assert!(dusk_flame.color[3] < night_flame.color[3]);
        assert!(day_flame.color[3] / night_flame.color[3] <= 0.35);
        assert!(day_flame.pos[3] < dusk_flame.pos[3] && dusk_flame.pos[3] < night_flame.pos[3]);

        assert!(day_torch.color[3] < dusk_torch.color[3]);
        assert!(dusk_torch.color[3] < night_torch.color[3]);
        assert!(day_torch.color[3] / night_torch.color[3] <= 0.35);
        assert!(day_torch.pos[3] < dusk_torch.pos[3] && dusk_torch.pos[3] < night_torch.pos[3]);

        assert!(day_blast.color[3] < dusk_blast.color[3]);
        assert!(dusk_blast.color[3] < night_blast.color[3]);
        assert!(day_blast.pos[3] < night_blast.pos[3]);
        assert!(
            day_blast.color[3] > day_flame.color[3] * 2.0,
            "daytime blast {} should stay visibly stronger than ground fire {}",
            day_blast.color[3],
            day_flame.color[3]
        );
    }

    #[test]
    fn baked_dark_landscape_shading_boosts_darkness_without_lighting_table() {
        let willow = LandscapeShading {
            dark_weight: 229,
            light_weight: 0,
            dark_color: [0, 0, 3932],
            light_color: [0, 0, 0],
            transition: 65536,
            fog: Default::default(),
        };
        let fen = LandscapeShading {
            dark_weight: 229,
            light_weight: 25,
            dark_color: [0, 0, 3932],
            light_color: [65535, 41287, 0],
            transition: (1.40 * 65536.0) as u32,
            fog: Default::default(),
        };
        let cavern = LandscapeShading {
            dark_weight: 240,
            light_weight: 0,
            dark_color: [0, 0, 0],
            light_color: [0, 0, 0],
            transition: (2.0 * 65536.0) as u32,
            fog: Default::default(),
        };

        assert_eq!(baked_map_darkness(&LandscapeShading::default()), 0.0);
        assert_eq!(baked_map_darkness(&sunlit_landscape_shading()), 0.0);
        assert_eq!(baked_map_darkness(&willow), 0.0);

        let fen_env = FireLightEnvironment::from_scene(None, &fen);
        let cavern_env = FireLightEnvironment::from_scene(None, &cavern);
        assert!(
            (0.30..=0.50).contains(&fen_env.darkness),
            "fen darkness {}",
            fen_env.darkness
        );
        assert!(
            cavern_env.darkness > fen_env.darkness && cavern_env.darkness >= 0.70,
            "cavern darkness {}",
            cavern_env.darkness
        );
    }

    #[test]
    fn night_lighting_and_fire_enhanced_do_not_double_count_torches() {
        let sim = Simulation::new(0);
        let mesh_cells = (128, 128);
        let torches = [
            PointLight {
                pos: [10.0, 1.0, 10.0, 6.0],
                color: [1.0, 0.65, 0.2, 1.2],
            },
            PointLight {
                pos: [22.0, 1.0, 10.0, 6.0],
                color: [1.0, 0.65, 0.2, 1.2],
            },
        ];
        let night_env = FireLightEnvironment::from_scene(
            Some(([0.325, 0.377, 0.481], true, 0.65)),
            &sunlit_landscape_shading(),
        );
        let mut state = FireFxState::default();
        let fx = collect_fire_effects(
            &mut state,
            &[],
            &[],
            &sim,
            mesh_cells,
            &torches,
            [15.0, 0.0, 10.0],
            1.0,
            65536,
            false,
            night_env,
        );
        assert_eq!(fx.lights.len(), torches.len());

        let uniforms = mandrake_render::SceneUniforms::default()
            .with_lighting([0.325, 0.377, 0.481], true, &[])
            .with_fire_bounce_lights(&fx.lights);
        assert_eq!(uniforms.ambient_tint[3], 1.0);
        assert_eq!(uniforms.light_params[0], torches.len() as u32);
        assert_eq!(uniforms.light_params[1], 0);

        let overlapping_blast_sprite = PointLight {
            pos: [10.8, 1.2, 10.5, 8.0],
            color: [1.0, 0.55, 0.15, 0.65],
        };
        let distant_flying_bottle = PointLight {
            pos: [40.0, 2.0, 40.0, 8.0],
            color: [1.0, 0.55, 0.15, 0.65],
        };
        let kept = deduplicate_legacy_scene_lights(
            vec![overlapping_blast_sprite, distant_flying_bottle],
            &fx.lights,
        );
        assert_eq!(kept, vec![distant_flying_bottle]);
    }

    #[test]
    fn night_torch_radius_reaches_wider_than_daytime() {
        let sim = Simulation::new(0);
        let mesh_cells = (128, 128);
        let torches = [PointLight {
            pos: [10.0, 1.0, 10.0, 10.5],
            color: [1.0, 0.65, 0.2, 1.35],
        }];

        let mut day_state = FireFxState::default();
        let day_fx = collect_fire_effects(
            &mut day_state,
            &[],
            &[],
            &sim,
            mesh_cells,
            &torches,
            [10.0, 0.0, 10.0],
            1.0,
            65536,
            false,
            FireLightEnvironment {
                darkness: 0.0,
                intensity_scale: 1.0,
            },
        );
        let mut night_state = FireFxState::default();
        let night_fx = collect_fire_effects(
            &mut night_state,
            &[],
            &[],
            &sim,
            mesh_cells,
            &torches,
            [10.0, 0.0, 10.0],
            1.0,
            65536,
            false,
            FireLightEnvironment {
                darkness: 1.0,
                intensity_scale: 1.0,
            },
        );

        assert_eq!(day_fx.lights.len(), 1);
        assert_eq!(night_fx.lights.len(), 1);
        assert!((day_fx.lights[0].pos[3] - 3.2).abs() < 1e-5);
        assert!((night_fx.lights[0].pos[3] - 10.5).abs() < 1e-5);
        assert!(night_fx.lights[0].pos[3] > day_fx.lights[0].pos[3]);
    }
}
