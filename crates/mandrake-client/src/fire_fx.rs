//! Myth II `--fire enhanced` classification, world firelight clustering, embers, and distortions.

use crate::fog_config::Game;
use crate::lighting::projectiles::{
    BlastLightResolution, DEFAULT_BLAST_AMBIENT_COLOR, DEFAULT_BLAST_AMBIENT_LIFETIME,
    DEFAULT_BLAST_COLOR, DEFAULT_PROJECTILE_LIGHTING_CONFIG, DEFAULT_SHOCKWAVE_RADIUS_SCALE,
    DEFAULT_SHOCKWAVE_STRENGTH, GlowMode, ProjectileLightingConfig, ResolvedBlastLight, SparkStyle,
};
use crate::object_sprites::DrawnObject;
use crate::projectile_local::LocalSurface;
use mandrake_common::FourCC;
use mandrake_render::PointLight;
use mandrake_render::fire::{FireDistortion, FireEmber, MAX_FIRE_DISTORTIONS, MAX_FIRE_EMBERS};
use mandrake_sim::{CombatEvent, Simulation};
use mandrake_tag::LandscapeShading;
use mandrake_tag::projectile::{DAMAGE_FLAG_AREA, DAMAGE_FLAG_DELAYED_EXPLOSION};
use mandrake_view::billboard::{
    BILLBOARD_FLAG_FIRE_EXPLOSION, BILLBOARD_FLAG_LIGHTNING_GLOW, BILLBOARD_FLAG_MAGIC_GLOW,
};
use mandrake_view::model_surfaces::WorldFrame;
use std::sync::Arc;

pub(crate) use mandrake_sprites::fire_kind::{
    FireKind, classify_local_surface, is_continuous_fire_source, is_fiery_explosion,
};

const MAX_FIRE_LIGHTS: usize = mandrake_render::MAX_LIGHTS;
const LEGACY_LIGHT_DEDUP_RADIUS_SQ: f32 = 3.5 * 3.5;
const BLAST_LIGHT_LIFETIME: f32 = 0.58;
const BLAST_SPARK_LIFETIME_MIN: f32 = 0.55;
const BLAST_SPARK_LIFETIME_MAX: f32 = 0.75;
const BLAST_SPARK_DRAG: f32 = 1.1;
const BLAST_MAX_LIFETIME: f32 = 0.76;
pub(crate) const BLAST_AMBIENT_ATTACK_SECONDS: f32 = 0.12;
const SHOCKWAVE_LIFETIME: f32 = 0.44;
const ELECTRIC_SPARK_LIFETIME_MIN: f32 = 0.12;
const ELECTRIC_SPARK_LIFETIME_MAX: f32 = 0.28;
const ELECTRIC_SPARK_DRAG: f32 = 2.2;
const ELECTRIC_SPARK_GRAVITY: f32 = 3.8;
const ARCANE_MOTE_LIFETIME_MIN: f32 = 0.45;
const ARCANE_MOTE_LIFETIME_MAX: f32 = 0.90;
const ARCANE_MOTE_DRAG: f32 = 2.5;
const ARCANE_MOTE_BUOYANCY: f32 = 0.55;
const MAX_ELECTRIC_SPARKS: usize = 128;
const SEEN_BLAST_RETENTION_TICKS: u32 = 180;
const SEEN_LIGHTNING_RETENTION_TICKS: u32 = 90;
const DEFAULT_FIRE_EMBER_COLOR: [f32; 3] = [1.0, 0.52, 0.14];
const MAX_STEP_DT: f32 = 0.05;
const MAX_SUBSTEP_SPAN: f32 = 1.0;
const DEFAULT_RNG_STATE: u64 = 0x9E37_79B9_7F4A_7C15;

pub(crate) fn lightning_glow_flag(definition: FourCC, config: &ProjectileLightingConfig) -> u32 {
    match config.resolve_lightning_glow(Game::Myth2, definition) {
        GlowMode::None => 0,
        GlowMode::Fire => BILLBOARD_FLAG_FIRE_EXPLOSION,
        GlowMode::Magic => BILLBOARD_FLAG_MAGIC_GLOW,
        GlowMode::Lightning => BILLBOARD_FLAG_LIGHTNING_GLOW,
    }
}

impl mandrake_sprites::fire_kind::ProjectileGlow for ProjectileLightingConfig {
    fn projectile_glow(&self, definition: FourCC) -> Option<mandrake_sprites::fire_kind::GlowKind> {
        use mandrake_sprites::fire_kind::GlowKind;
        self.resolve_projectile_glow(Game::Myth2, definition)
            .map(|g| match g {
                GlowMode::None => GlowKind::None,
                GlowMode::Fire => GlowKind::Fire,
                GlowMode::Magic => GlowKind::Magic,
                GlowMode::Lightning => GlowKind::Lightning,
            })
    }
}

#[cfg(test)]
pub(crate) fn classify_drawn_object_with_config(
    collection: FourCC,
    sequence: u8,
    scale: i32,
    is_monster: bool,
    is_lighten: bool,
    proj_def: Option<FourCC>,
    config: &ProjectileLightingConfig,
) -> FireKind {
    mandrake_sprites::fire_kind::classify_drawn_object_with_glow(
        collection,
        sequence,
        scale,
        is_monster,
        is_lighten,
        proj_def,
        Some(config),
    )
}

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

#[derive(Clone, Copy, Debug)]
struct BlastParams {
    color: [f32; 3],
    radius_override: Option<f32>,
    intensity_override: Option<f32>,
    lifetime: f32,
    spark_style: SparkStyle,
    shockwave: bool,
    shockwave_radius: Option<f32>,
    shockwave_strength: f32,
    ambient_darkness: f32,
    ambient_color: [f32; 3],
    ambient_lifetime: f32,
}

#[derive(Clone, Debug)]
struct TrackedBlast {
    id: u64,
    pos: [f32; 3],
    birth_tick: f32,
    radius_cells: f32,
    color: [f32; 3],
    radius_override: Option<f32>,
    intensity_override: Option<f32>,
    lifetime: f32,
    spark_style: SparkStyle,
    shockwave: bool,
    shockwave_radius: Option<f32>,
    shockwave_strength: f32,
    ambient_darkness: f32,
    ambient_color: [f32; 3],
    ambient_lifetime: f32,
    sparks_spawned: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AmbientPulse {
    pub(crate) darkness: f32,
    pub(crate) color: [f32; 3],
}

pub(crate) fn blast_ambient_envelope(age_seconds: f32, lifetime_seconds: f32) -> f32 {
    if !age_seconds.is_finite()
        || !lifetime_seconds.is_finite()
        || age_seconds <= 0.0
        || lifetime_seconds <= 0.0
        || age_seconds >= lifetime_seconds
    {
        return 0.0;
    }
    let attack_end = BLAST_AMBIENT_ATTACK_SECONDS.min(lifetime_seconds * 0.35);
    if age_seconds < attack_end {
        smoothstep_f32(0.0, attack_end, age_seconds)
    } else {
        let decay_t = ((age_seconds - attack_end) / (lifetime_seconds - attack_end).max(1.0e-4))
            .clamp(0.0, 1.0);
        1.0 - smoothstep_f32(0.0, 1.0, decay_t)
    }
}

pub(crate) fn combine_ambient_pulses(
    pulses: impl IntoIterator<Item = (f32, [f32; 3])>,
) -> Option<AmbientPulse> {
    let mut max_darkness = 0.0f32;
    let mut color_sum = [0.0f32; 3];
    let mut weight_sum = 0.0f32;
    for (darkness, color) in pulses {
        if !darkness.is_finite() || darkness <= 0.0 {
            continue;
        }
        let d = darkness.clamp(0.0, 1.0);
        if d > max_darkness {
            max_darkness = d;
        }
        let w = d * d;
        color_sum[0] += color[0] * w;
        color_sum[1] += color[1] * w;
        color_sum[2] += color[2] * w;
        weight_sum += w;
    }
    if max_darkness <= 1.0e-4 || weight_sum <= 0.0 {
        return None;
    }
    Some(AmbientPulse {
        darkness: max_darkness,
        color: [
            (color_sum[0] / weight_sum).clamp(0.0, 1.0),
            (color_sum[1] / weight_sum).clamp(0.0, 1.0),
            (color_sum[2] / weight_sum).clamp(0.0, 1.0),
        ],
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EmberKind {
    GroundFlame,
    Torch,
    BlastSpark,
    ElectricSpark,
    ArcaneMote,
}

#[derive(Clone, Debug)]
struct ActiveEmber {
    #[cfg(test)]
    id: u64,
    pos: [f32; 3],
    vel: [f32; 3],
    color: [f32; 3],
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
    seen_lightning_impacts: Vec<(i16, i16, u32)>,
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
    lightning_spawn_accum: f32,
    proj_trail_spawn_accum: f32,
    torch_rr: usize,
    projectile_lighting: Arc<ProjectileLightingConfig>,
}

impl Default for FireFxState {
    fn default() -> Self {
        Self {
            blasts: Vec::new(),
            seen_blasts: Vec::new(),
            seen_lightning_impacts: Vec::new(),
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
            lightning_spawn_accum: 0.0,
            proj_trail_spawn_accum: 0.0,
            torch_rr: 0,
            projectile_lighting: Arc::clone(&DEFAULT_PROJECTILE_LIGHTING_CONFIG),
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
    #[cfg(test)]
    pub(crate) lights: Vec<PointLight>,
    pub(crate) blast_lights: Vec<PointLight>,
    pub(crate) ambient_lights: Vec<PointLight>,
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
    #[cfg(test)]
    pub(crate) fn from_scene(
        lighting: Option<([f32; 3], bool, f32)>,
        landscape_shading: &LandscapeShading,
    ) -> Self {
        Self::from_scene_blended(
            lighting.map(|(tint, enabled, intensity)| {
                (tint, if enabled { 1.0 } else { 0.0 }, intensity)
            }),
            landscape_shading,
        )
    }

    pub(crate) fn from_scene_blended(
        lighting: Option<([f32; 3], f32, f32)>,
        landscape_shading: &LandscapeShading,
    ) -> Self {
        let (lighting_darkness, intensity_scale) = match lighting {
            Some((ambient_tint, blend, light_intensity)) if blend > 0.0 => {
                let blend = blend.clamp(0.0, 1.0);
                let eff_ambient = lerp3([1.0, 1.0, 1.0], ambient_tint, blend);
                let amb_luma =
                    (eff_ambient[0] * 0.299 + eff_ambient[1] * 0.587 + eff_ambient[2] * 0.114)
                        .clamp(0.0, 1.0);
                let l_dark = ((0.96 - amb_luma) / 0.60).clamp(0.0, 1.0);
                let night_i_scale = if light_intensity <= 0.0 {
                    0.0
                } else {
                    let norm = (light_intensity / 0.70).clamp(0.0, 2.0);
                    (0.45 + 0.55 * norm).clamp(0.70, 1.60)
                };
                let i_scale = lerp_f32(1.0, night_i_scale, blend);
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

fn ember_hdr_color(tint: [f32; 3], gain: f32) -> [f32; 3] {
    let peak = tint[0].max(tint[1]).max(tint[2]).max(1.0e-4);
    [
        (tint[0] / peak).powf(1.7) * gain,
        (tint[1] / peak).powf(1.7) * gain,
        (tint[2] / peak).powf(1.7) * gain,
    ]
}

fn blast_params_from_spec(
    definition: FourCC,
    damage_type: i16,
    spec: ResolvedBlastLight,
) -> BlastParams {
    let spark_style = spec.spark_style.unwrap_or_else(|| {
        if is_fiery_explosion(definition, damage_type) {
            SparkStyle::Fire
        } else {
            SparkStyle::None
        }
    });
    BlastParams {
        color: spec.color,
        radius_override: spec.radius,
        intensity_override: spec.intensity,
        lifetime: spec.lifetime,
        spark_style,
        shockwave: spec.shockwave,
        shockwave_radius: spec.shockwave_radius,
        shockwave_strength: spec.shockwave_strength,
        ambient_darkness: spec.ambient_darkness,
        ambient_color: spec.ambient_color,
        ambient_lifetime: spec.ambient_lifetime,
    }
}

struct ActiveLightningSource {
    index: i16,
    identifier: i16,
    tip: [f32; 3],
    mid: [f32; 3],
    impact_just_arrived: bool,
    style: SparkStyle,
    color: [f32; 3],
}

struct ActiveProjectileTrailSource {
    id: u32,
    pos: [f32; 3],
    vel: [f32; 3],
    style: SparkStyle,
    color: [f32; 3],
}

impl FireFxState {
    #[cfg(test)]
    fn alloc_ember_id(&mut self) -> u64 {
        let id = self.next_ember_id;
        self.next_ember_id = self.next_ember_id.wrapping_add(1);
        id
    }

    pub(crate) fn set_projectile_lighting(&mut self, config: Arc<ProjectileLightingConfig>) {
        self.projectile_lighting = config;
    }

    pub(crate) fn projectile_lighting(&self) -> &Arc<ProjectileLightingConfig> {
        &self.projectile_lighting
    }

    pub(crate) fn projectile_lighting_mut(&mut self) -> &mut Arc<ProjectileLightingConfig> {
        &mut self.projectile_lighting
    }

    pub(crate) fn reset_for_rewind(&mut self) {
        self.clear_all();
    }

    fn clear_all(&mut self) {
        self.blasts.clear();
        self.seen_blasts.clear();
        self.seen_lightning_impacts.clear();
        self.embers.clear();
        self.last_time_seconds = None;
        self.last_sim_tick_f = None;
        self.ground_spawn_accum = 0.0;
        self.torch_spawn_accum = 0.0;
        self.lightning_spawn_accum = 0.0;
        self.proj_trail_spawn_accum = 0.0;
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
            let mut max_life = b.lifetime;
            match b.spark_style {
                SparkStyle::None => {}
                SparkStyle::Fire => max_life = max_life.max(BLAST_MAX_LIFETIME),
                SparkStyle::Electric => max_life = max_life.max(ELECTRIC_SPARK_LIFETIME_MAX),
                SparkStyle::Arcane => max_life = max_life.max(ARCANE_MOTE_LIFETIME_MAX),
            }
            if b.shockwave {
                max_life = max_life.max(SHOCKWAVE_LIFETIME);
            }
            if b.ambient_darkness > 0.0 {
                max_life = max_life.max(b.ambient_lifetime);
            }
            (-0.04..max_life).contains(&age)
        });
        self.seen_blasts
            .retain(|&(_, tick)| current_tick.saturating_sub(tick) <= SEEN_BLAST_RETENTION_TICKS);
        self.seen_lightning_impacts.retain(|&(_, _, tick)| {
            current_tick.saturating_sub(tick) <= SEEN_LIGHTNING_RETENTION_TICKS
        });
    }

    fn classify_blast(&self, definition: FourCC, damage_type: i16) -> Option<BlastParams> {
        match self
            .projectile_lighting
            .resolve_blast(Game::Myth2, definition)
        {
            BlastLightResolution::Disabled => None,
            BlastLightResolution::Configured(spec) => {
                Some(blast_params_from_spec(definition, damage_type, spec))
            }
            BlastLightResolution::Heuristic => is_fiery_explosion(definition, damage_type)
                .then_some(BlastParams {
                    color: DEFAULT_BLAST_COLOR,
                    radius_override: None,
                    intensity_override: None,
                    lifetime: BLAST_LIGHT_LIFETIME,
                    spark_style: SparkStyle::Fire,
                    shockwave: false,
                    shockwave_radius: None,
                    shockwave_strength: DEFAULT_SHOCKWAVE_STRENGTH,
                    ambient_darkness: 0.0,
                    ambient_color: DEFAULT_BLAST_AMBIENT_COLOR,
                    ambient_lifetime: DEFAULT_BLAST_AMBIENT_LIFETIME,
                }),
        }
    }

    fn record_blast(
        &mut self,
        key: ExplosionKey,
        pos: [f32; 3],
        birth_tick: u32,
        radius_world: i16,
        params: BlastParams,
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
            color: params.color,
            radius_override: params.radius_override,
            intensity_override: params.intensity_override,
            lifetime: params.lifetime,
            spark_style: params.spark_style,
            shockwave: params.shockwave,
            shockwave_radius: params.shockwave_radius,
            shockwave_strength: params.shockwave_strength,
            ambient_darkness: params.ambient_darkness,
            ambient_color: params.ambient_color,
            ambient_lifetime: params.ambient_lifetime,
            sparks_spawned: false,
        });
    }

    fn evict_for_event_spark(&mut self) {
        if self.embers.len() < MAX_FIRE_EMBERS {
            return;
        }
        let victim = self
            .embers
            .iter()
            .enumerate()
            .filter(|(_, e)| matches!(e.kind, EmberKind::GroundFlame | EmberKind::Torch))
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

    fn electric_spark_count(&self) -> usize {
        self.embers
            .iter()
            .filter(|e| e.kind == EmberKind::ElectricSpark)
            .count()
    }

    fn integrate_embers(&mut self, dt: f32, wind: [f32; 2]) {
        let drag = (-BLAST_SPARK_DRAG * dt).exp();
        let elec_drag = (-ELECTRIC_SPARK_DRAG * dt).exp();
        let arcane_drag = (-ARCANE_MOTE_DRAG * dt).exp();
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
                EmberKind::ElectricSpark => {
                    e.vel[0] *= elec_drag;
                    e.vel[2] *= elec_drag;
                    e.vel[1] = (e.vel[1] - e.gravity * dt) * elec_drag;
                    e.pos[0] += e.vel[0] * dt;
                    e.pos[1] += e.vel[1] * dt;
                    e.pos[2] += e.vel[2] * dt;
                    if e.pos[1] < e.ground_y {
                        e.pos[1] = e.ground_y;
                        if e.vel[1] < 0.0 {
                            e.vel[1] = -e.vel[1] * 0.42;
                            e.vel[0] *= 0.72;
                            e.vel[2] *= 0.72;
                        }
                    }
                }
                EmberKind::ArcaneMote => {
                    e.vel[0] *= arcane_drag;
                    e.vel[2] *= arcane_drag;
                    e.vel[1] =
                        ARCANE_MOTE_BUOYANCY + (e.vel[1] - ARCANE_MOTE_BUOYANCY) * arcane_drag;
                    let curl_x = (e.age * e.swirl_freq + e.seed).cos() * e.swirl_amp;
                    let curl_z =
                        (e.age * e.swirl_freq * 0.87 + e.seed + 1.57).sin() * e.swirl_amp * 0.78;
                    e.pos[0] += (e.vel[0] + wind[0] * 0.35 + curl_x) * dt;
                    e.pos[1] += e.vel[1] * dt;
                    e.pos[2] += (e.vel[2] + wind[1] * 0.35 + curl_z) * dt;
                    if e.pos[1] < e.ground_y {
                        e.pos[1] = e.ground_y;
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

    #[allow(clippy::too_many_arguments)]
    fn spawn_electric_spark_with_rng(
        &mut self,
        rng: &mut u64,
        origin: [f32; 3],
        color: [f32; 3],
        ground_y: f32,
        speed_range: (f32, f32),
        initial_age_opt: Option<f32>,
    ) {
        if self.electric_spark_count() >= MAX_ELECTRIC_SPARKS {
            return;
        }
        let r_spd = rand_unit(rng);
        let r_life = rand_unit(rng);
        let r_az = rand_unit(rng);
        let r_el = rand_unit(rng);
        let r_off = rand_unit(rng);

        let lifetime = ELECTRIC_SPARK_LIFETIME_MIN
            + r_life * (ELECTRIC_SPARK_LIFETIME_MAX - ELECTRIC_SPARK_LIFETIME_MIN);
        let age = match initial_age_opt {
            Some(a) => {
                if a >= lifetime {
                    return;
                }
                a
            }
            None => 0.0,
        };

        let az = r_az * core::f32::consts::TAU;
        let speed = speed_range.0 + r_spd * (speed_range.1 - speed_range.0);
        let elev = -0.25 + r_el * 1.15;
        let horiz = speed * elev.cos();
        let vx0 = az.cos() * horiz;
        let vz0 = az.sin() * horiz;
        let vy0 = speed * elev.sin() + 1.2;

        let r0 = 0.05 + r_off * 0.14;
        let start_x = origin[0] + az.cos() * r0;
        let start_y = origin[1] + 0.08 + r_off * 0.12;
        let start_z = origin[2] + az.sin() * r0;

        let term = ELECTRIC_SPARK_GRAVITY / ELECTRIC_SPARK_DRAG;
        let drag = (-ELECTRIC_SPARK_DRAG * age).exp();
        let decay_int = (1.0 - drag) / ELECTRIC_SPARK_DRAG;
        let px = start_x + vx0 * decay_int;
        let mut py = start_y + (vy0 + term) * decay_int - term * age;
        let pz = start_z + vz0 * decay_int;
        let mut vx = vx0 * drag;
        let mut vy = (vy0 + term) * drag - term;
        let mut vz = vz0 * drag;

        if py < ground_y {
            py = ground_y;
            if vy < 0.0 {
                vy = -vy * 0.42;
                vx *= 0.72;
                vz *= 0.72;
            }
        }

        self.evict_for_event_spark();
        #[cfg(test)]
        let ember_id = self.alloc_ember_id();
        self.embers.push(ActiveEmber {
            #[cfg(test)]
            id: ember_id,
            pos: [px, py, pz],
            vel: [vx, vy, vz],
            color,
            age,
            lifetime,
            base_radius: 0.013 + r_el * 0.009,
            streak_scale: 1.15,
            seed: r_az * core::f32::consts::TAU,
            kind: EmberKind::ElectricSpark,
            gravity: ELECTRIC_SPARK_GRAVITY,
            swirl_amp: 0.0,
            swirl_freq: 0.0,
            ground_y,
            opacity_scale: 1.0,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_arcane_mote_with_rng(
        &mut self,
        rng: &mut u64,
        origin: [f32; 3],
        color: [f32; 3],
        wind: [f32; 2],
        ground_y: f32,
        horiz_speed_range: (f32, f32),
        vert_speed_range: (f32, f32),
        initial_age_opt: Option<f32>,
    ) {
        let r_spd = rand_unit(rng);
        let r_life = rand_unit(rng);
        let r_az = rand_unit(rng);
        let r_vy = rand_unit(rng);
        let r_sw = rand_unit(rng);
        let r_fr = rand_unit(rng);
        let r_off = rand_unit(rng);

        let lifetime = ARCANE_MOTE_LIFETIME_MIN
            + r_life * (ARCANE_MOTE_LIFETIME_MAX - ARCANE_MOTE_LIFETIME_MIN);
        let age = match initial_age_opt {
            Some(a) => {
                if a >= lifetime {
                    return;
                }
                a
            }
            None => 0.0,
        };

        let az = r_az * core::f32::consts::TAU;
        let seed = r_off * core::f32::consts::TAU;
        let horiz_speed = horiz_speed_range.0 + r_spd * (horiz_speed_range.1 - horiz_speed_range.0);
        let vx0 = az.cos() * horiz_speed;
        let vz0 = az.sin() * horiz_speed;
        let vy0 = vert_speed_range.0 + r_vy * (vert_speed_range.1 - vert_speed_range.0);
        let swirl_amp = 0.35 + r_sw * 0.40;
        let swirl_freq = 3.0 + r_fr * 2.2;

        let r0 = 0.08 + r_off * 0.22;
        let start_x = origin[0] + az.cos() * r0;
        let start_y = origin[1] + 0.22 + r_off * 0.16;
        let start_z = origin[2] + az.sin() * r0;

        let drag = (-ARCANE_MOTE_DRAG * age).exp();
        let decay_int = (1.0 - drag) / ARCANE_MOTE_DRAG;
        let freq_z = swirl_freq * 0.87;
        let swirl_dx = if age > 0.0 {
            ((age * swirl_freq + seed).sin() - seed.sin()) * (swirl_amp / swirl_freq)
        } else {
            0.0
        };
        let swirl_dz = if age > 0.0 {
            (-(age * freq_z + seed + 1.57).cos() + (seed + 1.57).cos())
                * (swirl_amp * 0.78 / freq_z)
        } else {
            0.0
        };
        let px = start_x + vx0 * decay_int + wind[0] * 0.35 * age + swirl_dx;
        let py = (start_y + (vy0 - ARCANE_MOTE_BUOYANCY) * decay_int + ARCANE_MOTE_BUOYANCY * age)
            .max(ground_y);
        let pz = start_z + vz0 * decay_int + wind[1] * 0.35 * age + swirl_dz;
        let vx = vx0 * drag;
        let vy = ARCANE_MOTE_BUOYANCY + (vy0 - ARCANE_MOTE_BUOYANCY) * drag;
        let vz = vz0 * drag;

        self.evict_for_event_spark();
        #[cfg(test)]
        let ember_id = self.alloc_ember_id();
        self.embers.push(ActiveEmber {
            #[cfg(test)]
            id: ember_id,
            pos: [px, py, pz],
            vel: [vx, vy, vz],
            color,
            age,
            lifetime,
            base_radius: 0.018 + r_vy * 0.012,
            streak_scale: 0.34,
            seed,
            kind: EmberKind::ArcaneMote,
            gravity: 0.0,
            swirl_amp,
            swirl_freq,
            ground_y,
            opacity_scale: 1.0,
        });
    }

    fn spawn_blast_sparks(&mut self, sim_tick_f: f32, wind: [f32; 2]) {
        struct PendingBlastSparks {
            id: u64,
            pos: [f32; 3],
            birth_tick: f32,
            radius_cells: f32,
            color: [f32; 3],
            style: SparkStyle,
        }

        let pending: Vec<PendingBlastSparks> = self
            .blasts
            .iter_mut()
            .filter(|b| !b.sparks_spawned && b.spark_style != SparkStyle::None)
            .map(|b| {
                b.sparks_spawned = true;
                PendingBlastSparks {
                    id: b.id,
                    pos: b.pos,
                    birth_tick: b.birth_tick,
                    radius_cells: b.radius_cells,
                    color: b.color,
                    style: b.spark_style,
                }
            })
            .collect();

        for PendingBlastSparks {
            id: blast_id,
            pos,
            birth_tick,
            radius_cells,
            color,
            style,
        } in pending
        {
            let initial_age = ((sim_tick_f - birth_tick) / 30.0).max(0.0);
            let burst_count = (18 + (radius_cells * 4.5) as usize).clamp(18, 32);
            let mut rng =
                blast_id.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ u64::from(birth_tick.to_bits());
            let ground_y = pos[1] + 0.06;

            match style {
                SparkStyle::None => {}
                SparkStyle::Fire => {
                    if initial_age >= BLAST_SPARK_LIFETIME_MAX {
                        continue;
                    }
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

                        self.evict_for_event_spark();
                        #[cfg(test)]
                        let ember_id = self.alloc_ember_id();
                        self.embers.push(ActiveEmber {
                            #[cfg(test)]
                            id: ember_id,
                            pos: [px, py, pz],
                            vel: [vx, vy, vz],
                            color,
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
                SparkStyle::Electric => {
                    if initial_age >= ELECTRIC_SPARK_LIFETIME_MAX {
                        continue;
                    }
                    for _ in 0..burst_count {
                        self.spawn_electric_spark_with_rng(
                            &mut rng,
                            pos,
                            color,
                            ground_y,
                            (4.5, 9.5),
                            Some(initial_age),
                        );
                    }
                }
                SparkStyle::Arcane => {
                    if initial_age >= ARCANE_MOTE_LIFETIME_MAX {
                        continue;
                    }
                    for _ in 0..burst_count {
                        self.spawn_arcane_mote_with_rng(
                            &mut rng,
                            pos,
                            color,
                            wind,
                            ground_y,
                            (2.2, 5.2),
                            (0.9, 2.8),
                            Some(initial_age),
                        );
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_rising_ember(
        &mut self,
        kind: EmberKind,
        origin: [f32; 3],
        color: [f32; 3],
        spread_radius: f32,
        wind: [f32; 2],
        opacity_scale: f32,
        lifetime_scale: f32,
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
                (1.45 + r0 * 1.25) * lifetime_scale,
                1.05 + r1 * 0.95,
                0.019 + r2 * 0.012,
                0.38,
                0.26 + r3 * 0.30,
                2.6 + r4 * 2.0,
                0.85,
                0.14,
            ),
            EmberKind::Torch => (
                (1.35 + r0 * 1.05) * lifetime_scale,
                0.80 + r1 * 0.65,
                0.024 + r2 * 0.015,
                0.42,
                0.18 + r3 * 0.20,
                2.4 + r4 * 1.8,
                0.70,
                0.10,
            ),
            EmberKind::BlastSpark | EmberKind::ElectricSpark | EmberKind::ArcaneMote => return,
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
            color,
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

    fn spawn_projectile_trail_ember(
        &mut self,
        rng: &mut u64,
        src: &ActiveProjectileTrailSource,
        wind: [f32; 2],
        prewarm_phase_01: Option<f32>,
    ) {
        let phase = prewarm_phase_01.unwrap_or(0.0);
        match src.style {
            SparkStyle::None => {}
            SparkStyle::Fire => {
                if self.embers.len() >= MAX_FIRE_EMBERS {
                    return;
                }
                let lifetime = 0.34 + rand_unit(rng) * 0.30;
                let age = phase * lifetime;
                let backtrack = age.min(0.28);
                let origin = [
                    src.pos[0] - src.vel[0] * backtrack,
                    src.pos[1] - src.vel[1] * backtrack,
                    src.pos[2] - src.vel[2] * backtrack,
                ];
                let angle = rand_unit(rng) * core::f32::consts::TAU;
                let seed = rand_unit(rng) * core::f32::consts::TAU;
                let spread = 0.06 + rand_unit(rng) * 0.16;
                let rise_speed = 0.55 + rand_unit(rng) * 0.65;
                let swirl_amp = 0.22 + rand_unit(rng) * 0.24;
                let swirl_freq = 3.0 + rand_unit(rng) * 2.0;
                let freq_z = swirl_freq * 0.87;
                let dx = if age > 0.0 {
                    wind[0] * 0.85 * age
                        + ((age * swirl_freq + seed).sin() - seed.sin()) * (swirl_amp / swirl_freq)
                } else {
                    0.0
                };
                let dz = if age > 0.0 {
                    wind[1] * 0.85 * age
                        + (-(age * freq_z + seed + 1.57).cos() + (seed + 1.57).cos())
                            * (swirl_amp * 0.78 / freq_z)
                } else {
                    0.0
                };
                let vx = wind[0] * 0.85 + (age * swirl_freq + seed).cos() * swirl_amp;
                let vz = wind[1] * 0.85 + (age * freq_z + seed + 1.57).sin() * swirl_amp * 0.78;
                #[cfg(test)]
                let ember_id = self.alloc_ember_id();
                self.embers.push(ActiveEmber {
                    #[cfg(test)]
                    id: ember_id,
                    pos: [
                        origin[0] + angle.cos() * spread + dx,
                        origin[1] + rise_speed * age,
                        origin[2] + angle.sin() * spread + dz,
                    ],
                    vel: [vx, rise_speed, vz],
                    color: src.color,
                    age,
                    lifetime,
                    base_radius: 0.017 + rand_unit(rng) * 0.010,
                    streak_scale: 0.46,
                    seed,
                    kind: EmberKind::GroundFlame,
                    gravity: 0.0,
                    swirl_amp,
                    swirl_freq,
                    ground_y: origin[1] - 0.5,
                    opacity_scale: 0.92,
                });
            }
            SparkStyle::Arcane => {
                let initial_age = prewarm_phase_01.map(|p| p * 0.65);
                let backtrack = initial_age.unwrap_or(0.0).min(0.28);
                let origin = [
                    src.pos[0] - src.vel[0] * backtrack,
                    src.pos[1] - src.vel[1] * backtrack,
                    src.pos[2] - src.vel[2] * backtrack,
                ];
                self.spawn_arcane_mote_with_rng(
                    rng,
                    origin,
                    src.color,
                    wind,
                    origin[1] - 0.6,
                    (0.5, 1.6),
                    (0.2, 0.9),
                    initial_age,
                );
            }
            SparkStyle::Electric => {
                let initial_age = prewarm_phase_01.map(|p| p * ELECTRIC_SPARK_LIFETIME_MAX);
                let backtrack = initial_age.unwrap_or(0.0).min(0.18);
                let origin = [
                    src.pos[0] - src.vel[0] * backtrack,
                    src.pos[1] - src.vel[1] * backtrack,
                    src.pos[2] - src.vel[2] * backtrack,
                ];
                self.spawn_electric_spark_with_rng(
                    rng,
                    origin,
                    src.color,
                    origin[1] - 0.6,
                    (2.8, 5.8),
                    initial_age,
                );
            }
        }
    }

    pub(crate) fn sync_active_explosions(&mut self, sim: &Simulation, mesh_cells: (u16, u16)) {
        self.reset_if_rewound(sim.current_tick);
        let frame = WorldFrame::new(mesh_cells.0, mesh_cells.1);
        for e in &sim.combat.explosions {
            let Some(params) = self.classify_blast(e.definition, e.damage.damage_type) else {
                continue;
            };
            let key = ExplosionKey::Record {
                created: e.created,
                slot: e.slot,
                point: e.point,
            };
            let pos = frame.from_engine(e.point.map(|c| c as f32));
            self.record_blast(key, pos, e.created, e.radius, params);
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
            let proj = sim
                .combat
                .definitions
                .projectiles
                .get(definition)
                .or_else(|| sim.engine.catalog.projectiles.get(definition));
            let resolved = self
                .projectile_lighting
                .resolve_blast(Game::Myth2, *definition);
            let (params, radius_world) = match resolved {
                BlastLightResolution::Disabled => continue,
                BlastLightResolution::Configured(spec) => {
                    let dmg_type = proj.map_or(-1, |p| p.damage.damage_type);
                    let radius = proj.map_or(1024, |p| p.damage.radius_lower_bound);
                    (blast_params_from_spec(*definition, dmg_type, spec), radius)
                }
                BlastLightResolution::Heuristic => {
                    let Some(proj) = proj else {
                        continue;
                    };
                    let is_area =
                        proj.damage.flags & (DAMAGE_FLAG_AREA | DAMAGE_FLAG_DELAYED_EXPLOSION) != 0;
                    if !is_area || !is_fiery_explosion(*definition, proj.damage.damage_type) {
                        continue;
                    }
                    (
                        BlastParams {
                            color: DEFAULT_BLAST_COLOR,
                            radius_override: None,
                            intensity_override: None,
                            lifetime: BLAST_LIGHT_LIFETIME,
                            spark_style: SparkStyle::Fire,
                            shockwave: false,
                            shockwave_radius: None,
                            shockwave_strength: DEFAULT_SHOCKWAVE_STRENGTH,
                            ambient_darkness: 0.0,
                            ambient_color: DEFAULT_BLAST_AMBIENT_COLOR,
                            ambient_lifetime: DEFAULT_BLAST_AMBIENT_LIFETIME,
                        },
                        proj.damage.radius_lower_bound,
                    )
                }
            };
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
            self.record_blast(key, pos, *tick, radius_world, params);
        }
        self.prune(sim.current_tick as f32, sim.current_tick);
    }

    pub(crate) fn sync_and_sample_ambient_pulse(
        &mut self,
        sim: &Simulation,
        mesh_cells: (u16, u16),
        tick_fraction: i32,
    ) -> Option<AmbientPulse> {
        let frac = (tick_fraction as f32 / 65536.0).clamp(0.0, 1.0);
        let sim_tick_f = if sim.current_tick == 0 {
            0.0
        } else {
            (sim.current_tick - 1) as f32 + frac
        };
        if self
            .last_sim_tick_f
            .is_some_and(|prev_tick| sim_tick_f + 1.0 < prev_tick)
        {
            self.clear_all();
        }
        self.sync_active_explosions(sim, mesh_cells);
        self.prune(sim_tick_f, sim.current_tick);
        self.last_sim_tick_f = Some(sim_tick_f);
        self.sample_ambient_pulse_at(sim_tick_f)
    }

    pub(crate) fn sample_ambient_pulse_at(&self, sim_tick_f: f32) -> Option<AmbientPulse> {
        combine_ambient_pulses(self.blasts.iter().filter_map(|b| {
            if b.ambient_darkness <= 0.0 {
                return None;
            }
            let age = (sim_tick_f - b.birth_tick) / 30.0;
            let env = blast_ambient_envelope(age, b.ambient_lifetime);
            (env > 0.0).then_some((b.ambient_darkness * env, b.ambient_color))
        }))
    }
}

fn append_blast_lights(
    blasts: &[TrackedBlast],
    sim_tick_f: f32,
    camera_focus: [f32; 3],
    time_seconds: f32,
    darkness: f32,
    intensity_scale: f32,
    scored_lights: &mut Vec<(f32, PointLight)>,
) {
    for blast in blasts {
        if blast.radius_override == Some(0.0) || blast.intensity_override == Some(0.0) {
            continue;
        }
        let age = (sim_tick_f - blast.birth_tick) / 30.0;
        if !(0.0..blast.lifetime).contains(&age) {
            continue;
        }
        let t = age / blast.lifetime;
        let flash_decay = (1.0 - t).powf(1.20);
        let radius = match blast.radius_override {
            Some(r) => lerp_f32((r * 0.55).clamp(4.0, r), r, darkness),
            None => {
                let day_radius = (blast.radius_cells * 2.2).clamp(5.0, 7.5);
                let night_radius = (blast.radius_cells * 3.8).clamp(8.5, 14.5);
                lerp_f32(day_radius, night_radius, darkness)
            }
        };
        let base_intensity = match blast.intensity_override {
            Some(i) => lerp_f32(i * 0.22, i, darkness) * intensity_scale * flash_decay,
            None => {
                let day_intensity =
                    (0.65 + (blast.radius_cells - 2.0).max(0.0) * 0.14).clamp(0.65, 1.05);
                let night_intensity =
                    (4.50 + (blast.radius_cells - 2.0).max(0.0) * 0.80).clamp(4.50, 6.80);
                lerp_f32(day_intensity, night_intensity, darkness) * intensity_scale * flash_decay
            }
        };
        let phase =
            spatial_hash(blast.pos[0], blast.pos[2], blast.birth_tick) * core::f32::consts::TAU;
        let flick = flicker_factor(time_seconds, phase, 0.10);
        let light = PointLight {
            pos: [blast.pos[0], blast.pos[1] + 0.95, blast.pos[2], radius],
            color: [
                blast.color[0],
                blast.color[1],
                blast.color[2],
                base_intensity * flick,
            ],
        };
        let dx = light.pos[0] - camera_focus[0];
        let dz = light.pos[2] - camera_focus[2];
        let dist = (dx * dx + dz * dz).sqrt();
        let score = (2.8 * light.color[3].abs() * radius) / (1.0 + dist * 0.07);
        scored_lights.push((score, light));
    }
}

pub(crate) fn collect_blast_lights(
    state: &mut FireFxState,
    sim: &Simulation,
    mesh_cells: (u16, u16),
    camera_focus: [f32; 3],
    time_seconds: f32,
    tick_fraction: i32,
    light_env: FireLightEnvironment,
) -> Vec<PointLight> {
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
    state.last_sim_tick_f = Some(sim_tick_f);

    let darkness = light_env.darkness.clamp(0.0, 1.0);
    let intensity_scale = light_env.intensity_scale.max(0.0);
    let mut scored_lights = Vec::with_capacity(state.blasts.len());
    append_blast_lights(
        &state.blasts,
        sim_tick_f,
        camera_focus,
        time_seconds,
        darkness,
        intensity_scale,
        &mut scored_lights,
    );
    scored_lights.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    scored_lights.into_iter().map(|(_, l)| l).collect()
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

    let mut blast_scored: Vec<(f32, PointLight)> = Vec::with_capacity(state.blasts.len());
    append_blast_lights(
        &state.blasts,
        sim_tick_f,
        camera_focus,
        time_seconds,
        darkness,
        intensity_scale,
        &mut blast_scored,
    );

    let mut ambient_scored: Vec<(f32, PointLight)> =
        Vec::with_capacity(flame_clusters.len() + static_lights.len());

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
        let score = (light.color[3].abs() * radius) / (1.0 + dist * 0.07);
        ambient_scored.push((score, light));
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
        let score = (0.95 * light.color[3].abs() * torch_radius) / (1.0 + dist * 0.07);
        ambient_scored.push((score, light));
    }

    #[cfg(test)]
    let lights: Vec<PointLight> = {
        let mut scored_lights: Vec<(f32, PointLight)> =
            Vec::with_capacity(blast_scored.len() + ambient_scored.len());
        scored_lights.extend_from_slice(&blast_scored);
        scored_lights.extend_from_slice(&ambient_scored);
        scored_lights.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        scored_lights
            .into_iter()
            .take(MAX_FIRE_LIGHTS)
            .map(|(_, l)| l)
            .collect()
    };

    blast_scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let blast_lights: Vec<PointLight> = blast_scored.into_iter().map(|(_, l)| l).collect();

    ambient_scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let ambient_lights: Vec<PointLight> = ambient_scored.into_iter().map(|(_, l)| l).collect();

    let mut distortions: Vec<FireDistortion> = Vec::new();
    for blast in &state.blasts {
        if !blast.shockwave || blast.shockwave_strength <= 0.0 {
            continue;
        }
        if distortions.len() >= MAX_FIRE_DISTORTIONS {
            break;
        }
        let age = (sim_tick_f - blast.birth_tick) / 30.0;
        if !(0.0..SHOCKWAVE_LIFETIME).contains(&age) {
            continue;
        }
        let progress = (age / SHOCKWAVE_LIFETIME).clamp(0.02, 1.0);
        let default_blast_radius = (blast.radius_cells * 3.0).clamp(5.5, 13.0);
        let radius = blast.shockwave_radius.unwrap_or_else(|| {
            blast.radius_override.unwrap_or(default_blast_radius) * DEFAULT_SHOCKWAVE_RADIUS_SCALE
        });
        if radius <= 0.0 {
            continue;
        }
        let seed = spatial_hash(blast.pos[0], blast.pos[2], blast.birth_tick) * 23.0;
        distortions.push(FireDistortion {
            pos_radius: [blast.pos[0], blast.pos[1] + 0.45, blast.pos[2], radius],
            params: [radius, blast.shockwave_strength, seed, progress],
        });
    }

    let wind = sim.engine.wind.as_ref().map_or([0.16f32, 0.06f32], |w| {
        [
            (w.velocity[0] as f32 / 65536.0).clamp(-0.7, 0.7),
            (w.velocity[1] as f32 / 65536.0).clamp(-0.7, 0.7),
        ]
    });

    let mut lightning_sources: Vec<ActiveLightningSource> = Vec::new();
    for r in &sim.engine.lightning.records {
        if r.segments <= 0 {
            continue;
        }
        if r.state == 2 && r.state_ticks > 4 {
            continue;
        }
        let Some((style, color)) = state
            .projectile_lighting
            .resolve_lightning_spark(Game::Myth2, r.system)
        else {
            continue;
        };
        let tip_engine = if r.state == 0 { r.head } else { r.end };
        let mid_engine = if r.state == 0 {
            r.last
        } else if (r.index + r.ticks as i16) & 1 == 0 {
            r.mid2
        } else {
            r.mid1
        };
        let tip = frame.from_engine(tip_engine.map(|c| c as f32));
        let mid = frame.from_engine(mid_engine.map(|c| c as f32));
        let impact_just_arrived = r.state == 1
            && !state
                .seen_lightning_impacts
                .iter()
                .any(|&(idx, id, _)| idx == r.index && id == r.identifier);
        lightning_sources.push(ActiveLightningSource {
            index: r.index,
            identifier: r.identifier,
            tip,
            mid,
            impact_just_arrived,
            style,
            color,
        });
    }

    let mut proj_trail_sources: Vec<ActiveProjectileTrailSource> = Vec::new();
    let in_flight_projectiles = sim.projectiles_in_flight();
    let mut proj_object_positions: std::collections::HashMap<i32, (bool, [f32; 3])> =
        std::collections::HashMap::new();
    if !in_flight_projectiles.is_empty() {
        for o in objects {
            if o.kind == crate::object_sprites::ObjectKind::Projectile {
                proj_object_positions
                    .entry(o.object)
                    .or_insert((o.hidden, o.position));
            }
        }
    }
    for p in in_flight_projectiles {
        if p.hidden {
            continue;
        }
        let Some((style, color)) = state
            .projectile_lighting
            .resolve_projectile_spark(Game::Myth2, p.definition)
        else {
            continue;
        };
        let pos = match proj_object_positions.get(&p.object) {
            Some(&(true, _)) => continue,
            Some(&(false, pos)) => pos,
            None => frame.from_engine(p.world.map(|c| c as f32)),
        };
        let vel = [
            -(p.velocity[0] as f32) * (30.0 / 512.0),
            (p.velocity[2] as f32) * (30.0 / 512.0),
            (p.velocity[1] as f32) * (30.0 / 512.0),
        ];
        proj_trail_sources.push(ActiveProjectileTrailSource {
            id: p.id,
            pos,
            vel,
            style,
            color,
        });
    }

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
                    state.lightning_spawn_accum = 0.0;
                    state.proj_trail_spawn_accum = 0.0;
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
                    DEFAULT_FIRE_EMBER_COLOR,
                    spread,
                    wind,
                    mean_opacity,
                    1.0,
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
                state.spawn_rising_ember(
                    EmberKind::Torch,
                    pos,
                    DEFAULT_FIRE_EMBER_COLOR,
                    0.18,
                    wind,
                    1.0,
                    1.0,
                    Some(phase),
                );
            }
        }
        if !lightning_sources.is_empty() {
            let per_bolt = (MAX_ELECTRIC_SPARKS / lightning_sources.len()).clamp(3, 12);
            for src in &lightning_sources {
                if src.impact_just_arrived {
                    state.seen_lightning_impacts.push((
                        src.index,
                        src.identifier,
                        sim.current_tick,
                    ));
                }
                let mut rng = ((src.index as u64) << 32)
                    ^ ((src.identifier as u64) << 16)
                    ^ u64::from(sim.current_tick)
                    ^ DEFAULT_RNG_STATE;
                let tip_count = (per_bolt * 3) / 4;
                let mid_count = per_bolt.saturating_sub(tip_count);
                for _ in 0..tip_count {
                    let phase = 0.06 + rand_unit(&mut rng) * 0.72;
                    match src.style {
                        SparkStyle::Electric => state.spawn_electric_spark_with_rng(
                            &mut rng,
                            src.tip,
                            src.color,
                            src.tip[1] - 0.8,
                            (4.2, 9.2),
                            Some(phase * ELECTRIC_SPARK_LIFETIME_MAX),
                        ),
                        SparkStyle::Arcane => state.spawn_arcane_mote_with_rng(
                            &mut rng,
                            src.tip,
                            src.color,
                            wind,
                            src.tip[1] - 0.8,
                            (1.6, 3.8),
                            (0.6, 2.0),
                            Some(phase * ARCANE_MOTE_LIFETIME_MAX),
                        ),
                        SparkStyle::Fire => state.spawn_electric_spark_with_rng(
                            &mut rng,
                            src.tip,
                            src.color,
                            src.tip[1] - 0.8,
                            (3.0, 6.5),
                            Some(phase * ELECTRIC_SPARK_LIFETIME_MAX),
                        ),
                        SparkStyle::None => {}
                    }
                }
                for _ in 0..mid_count {
                    let phase = 0.08 + rand_unit(&mut rng) * 0.70;
                    if src.style == SparkStyle::Arcane {
                        state.spawn_arcane_mote_with_rng(
                            &mut rng,
                            src.mid,
                            src.color,
                            wind,
                            src.mid[1] - 0.8,
                            (1.0, 2.6),
                            (0.4, 1.4),
                            Some(phase * ARCANE_MOTE_LIFETIME_MAX),
                        );
                    } else if src.style != SparkStyle::None {
                        state.spawn_electric_spark_with_rng(
                            &mut rng,
                            src.mid,
                            src.color,
                            src.mid[1] - 0.8,
                            (3.0, 6.5),
                            Some(phase * ELECTRIC_SPARK_LIFETIME_MAX),
                        );
                    }
                }
            }
        }
        for src in proj_trail_sources.iter().take(16) {
            let mut rng =
                (u64::from(src.id) << 32) ^ u64::from(sim.current_tick) ^ 0xD1B5_4A32_D192_ED03;
            for _ in 0..6 {
                let phase = 0.05 + rand_unit(&mut rng) * 0.75;
                state.spawn_projectile_trail_ember(&mut rng, src, wind, Some(phase));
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
                    DEFAULT_FIRE_EMBER_COLOR,
                    spread,
                    wind,
                    mean_opacity,
                    1.0,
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
                state.spawn_rising_ember(
                    EmberKind::Torch,
                    pos,
                    DEFAULT_FIRE_EMBER_COLOR,
                    0.18,
                    wind,
                    1.0,
                    1.0,
                    None,
                );
            }
        }
        if !lightning_sources.is_empty() {
            let newly_impacted = lightning_sources
                .iter()
                .filter(|s| s.impact_just_arrived)
                .count();
            if let Some(raw_burst) = 24usize.checked_div(newly_impacted) {
                let burst_each = raw_burst.clamp(3, 10);
                for src in &lightning_sources {
                    if !src.impact_just_arrived {
                        continue;
                    }
                    state.seen_lightning_impacts.push((
                        src.index,
                        src.identifier,
                        sim.current_tick,
                    ));
                    let mut rng = state.rng_state;
                    for _ in 0..burst_each {
                        if src.style == SparkStyle::Arcane {
                            state.spawn_arcane_mote_with_rng(
                                &mut rng,
                                src.tip,
                                src.color,
                                wind,
                                src.tip[1] - 0.8,
                                (1.8, 4.0),
                                (0.7, 2.2),
                                None,
                            );
                        } else {
                            state.spawn_electric_spark_with_rng(
                                &mut rng,
                                src.tip,
                                src.color,
                                src.tip[1] - 0.8,
                                (4.5, 9.5),
                                None,
                            );
                        }
                    }
                    state.rng_state = rng;
                }
            }

            let bolt_rate = (lightning_sources.len() as f32 * 34.0).min(150.0);
            state.lightning_spawn_accum =
                (state.lightning_spawn_accum + bolt_rate * total_dt).min(24.0);
            let mut rng = state.rng_state;
            while state.lightning_spawn_accum >= 1.0 {
                state.lightning_spawn_accum -= 1.0;
                let pick = (rand_unit(&mut rng) * lightning_sources.len() as f32) as usize;
                let src = &lightning_sources[pick.min(lightning_sources.len() - 1)];
                let at_mid = rand_unit(&mut rng) < 0.28;
                let origin = if at_mid { src.mid } else { src.tip };
                let speeds = if at_mid { (2.8, 6.2) } else { (4.2, 9.2) };
                if src.style == SparkStyle::Arcane {
                    state.spawn_arcane_mote_with_rng(
                        &mut rng,
                        origin,
                        src.color,
                        wind,
                        origin[1] - 0.8,
                        (1.2, 3.2),
                        (0.4, 1.6),
                        None,
                    );
                } else {
                    state.spawn_electric_spark_with_rng(
                        &mut rng,
                        origin,
                        src.color,
                        origin[1] - 0.8,
                        speeds,
                        None,
                    );
                }
            }
            state.rng_state = rng;
        }
        if !proj_trail_sources.is_empty() {
            let trail_rate = (proj_trail_sources.len() as f32 * 24.0).min(110.0);
            state.proj_trail_spawn_accum =
                (state.proj_trail_spawn_accum + trail_rate * total_dt).min(24.0);
            let mut rng = state.rng_state;
            while state.proj_trail_spawn_accum >= 1.0 {
                state.proj_trail_spawn_accum -= 1.0;
                let pick = (rand_unit(&mut rng) * proj_trail_sources.len() as f32) as usize;
                let src = &proj_trail_sources[pick.min(proj_trail_sources.len() - 1)];
                state.spawn_projectile_trail_ember(&mut rng, src, wind, None);
            }
            state.rng_state = rng;
        }
    }

    let mut embers: Vec<FireEmber> = Vec::with_capacity(state.embers.len());
    for e in &state.embers {
        let phase = (e.age / e.lifetime.max(1.0e-4)).clamp(0.0, 1.0);
        let mut emit_vel = e.vel;
        let (alpha, radius, hdr_color) = match e.kind {
            EmberKind::BlastSpark => {
                let life = 1.0 - phase;
                let alpha = life * life * 0.92;
                let radius = e.base_radius * (0.55 + 0.45 * life);
                let heat = 0.30 + 0.70 * life;
                let hdr = if e.color == DEFAULT_BLAST_COLOR {
                    [3.6 * heat + 0.52, 1.12 * heat + 0.09, 0.12 * heat]
                } else {
                    ember_hdr_color(e.color, 3.6 * heat + 0.52)
                };
                (alpha, radius, hdr)
            }
            EmberKind::ElectricSpark => {
                let life = 1.0 - phase;
                let alpha = life * 0.96;
                let radius = e.base_radius * (0.45 + 0.55 * life);
                let gain = 1.65 + 3.05 * life;
                (alpha, radius, ember_hdr_color(e.color, gain))
            }
            EmberKind::ArcaneMote => {
                let fade_in = (phase / 0.10).clamp(0.0, 1.0);
                let fade_out = ((1.0 - phase) / 0.45).clamp(0.0, 1.0);
                let alpha = fade_in * fade_out * fade_out * 0.90;
                let radius = e.base_radius * (0.65 + 0.35 * (1.0 - phase));
                let gain = 1.35 + 2.45 * (1.0 - phase * 0.55);
                let curl_x = (e.age * e.swirl_freq + e.seed).cos() * e.swirl_amp;
                let curl_z =
                    (e.age * e.swirl_freq * 0.87 + e.seed + 1.57).sin() * e.swirl_amp * 0.78;
                emit_vel = [
                    e.vel[0] + wind[0] * 0.35 + curl_x,
                    e.vel[1],
                    e.vel[2] + wind[1] * 0.35 + curl_z,
                ];
                (alpha, radius, ember_hdr_color(e.color, gain))
            }
            EmberKind::GroundFlame => {
                let fade_in = (phase / 0.12).clamp(0.0, 1.0);
                let fade_out = ((1.0 - phase) / 0.38).clamp(0.0, 1.0);
                let alpha = fade_in * fade_out * fade_out * e.opacity_scale * 0.88;
                let radius = e.base_radius * (1.0 - phase * 0.34);
                let heat = 1.0 - phase * 0.54;
                let hdr = if e.color == DEFAULT_FIRE_EMBER_COLOR {
                    [2.95 * heat + 0.45, 0.90 * heat + 0.08, 0.09 * heat]
                } else {
                    ember_hdr_color(e.color, 2.95 * heat + 0.45)
                };
                (alpha, radius, hdr)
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
            velocity: [emit_vel[0], emit_vel[1], emit_vel[2], e.streak_scale],
        });
    }

    FireFrameEffects {
        #[cfg(test)]
        lights,
        blast_lights,
        ambient_lights,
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
                let dy = legacy.pos[1] - fire.pos[1];
                let dz = legacy.pos[2] - fire.pos[2];
                dx * dx + dy * dy + dz * dz <= LEGACY_LIGHT_DEDUP_RADIUS_SQ
                    && legacy.color[3] * fire.color[3] > 0.0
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
    use mandrake_view::billboard::BILLBOARD_FLAG_FIRE_CONTRAIL;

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
            colour_row: None,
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
            classify_local_surface(FourCC(*b"wate"), 3, true),
            FireKind::Contrail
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
            FireKind::Contrail
        );
        assert_eq!(
            FireKind::Contrail.billboard_flag(),
            BILLBOARD_FLAG_FIRE_CONTRAIL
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
            FireKind::Contrail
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

        assert_eq!(
            classify_drawn_object(FourCC(*b"albo"), 2, 256, false, false),
            FireKind::MagicGlow
        );
        assert_eq!(
            classify_drawn_object(FourCC(*b"shad"), 12, 256, false, false),
            FireKind::MagicGlow
        );
        assert_eq!(
            classify_drawn_object(FourCC(*b"Shad"), 13, 256, false, false),
            FireKind::MagicGlow
        );
        assert_eq!(
            classify_drawn_object(FourCC(*b"Shad"), 8, 256, false, false),
            FireKind::None
        );
        assert_eq!(
            classify_drawn_object(FourCC(*b"sorc"), 10, 256, false, false),
            FireKind::MagicGlow
        );
        assert_eq!(
            classify_drawn_object(FourCC(*b"sorc"), 6, 256, false, false),
            FireKind::None
        );
        assert_eq!(
            classify_drawn_object(FourCC(*b"ma02"), 11, 256, false, false),
            FireKind::Explosion
        );
        assert_eq!(
            classify_drawn_object(FourCC(*b"ligh"), 3, 256, false, false),
            FireKind::LightningGlow
        );
        assert_eq!(
            classify_drawn_object(FourCC(*b"ligh"), 4, 256, false, false),
            FireKind::Smoke
        );
        assert_eq!(
            classify_local_surface(FourCC(*b"ligh"), 3, false),
            FireKind::LightningGlow
        );
        assert_eq!(
            classify_local_surface(FourCC(*b"shad"), 12, false),
            FireKind::MagicGlow
        );
        assert_eq!(
            classify_local_surface(FourCC(*b"sorc"), 10, false),
            FireKind::MagicGlow
        );
        assert_eq!(
            classify_local_surface(FourCC(*b"maud"), 10, false),
            FireKind::Explosion
        );

        let defaults = ProjectileLightingConfig::defaults();
        assert_eq!(
            classify_drawn_object_with_config(
                FourCC(*b"ma02"),
                10,
                256,
                false,
                true,
                Some(FourCC(*b"maeb")),
                &defaults,
            ),
            FireKind::Explosion
        );
        assert_eq!(
            classify_drawn_object_with_config(
                FourCC(*b"albo"),
                2,
                256,
                false,
                false,
                Some(FourCC(*b"alma")),
                &defaults,
            ),
            FireKind::MagicGlow
        );
        assert_eq!(
            classify_drawn_object_with_config(
                FourCC(*b"dwar"),
                7,
                256,
                false,
                false,
                Some(FourCC(*b"dwbl")),
                &defaults,
            ),
            FireKind::None
        );
        assert_eq!(
            classify_drawn_object_with_config(
                FourCC(*b"arch"),
                22,
                256,
                false,
                true,
                Some(FourCC(*b"araf")),
                &defaults,
            ),
            FireKind::Contrail
        );

        let (disabled_cfg, diags) = ProjectileLightingConfig::with_override(
            "[proj.alma]\nenabled = false\n[proj.plmg]\ncolor = [0.2, 0.9, 0.7]\n[ligh.feli]\nenabled = false\n",
            "override.toml",
        );
        assert!(diags.is_empty());
        assert_eq!(
            classify_drawn_object_with_config(
                FourCC(*b"albo"),
                2,
                256,
                false,
                true,
                Some(FourCC(*b"alma")),
                &disabled_cfg,
            ),
            FireKind::None
        );
        assert_eq!(
            classify_drawn_object_with_config(
                FourCC(*b"cust"),
                0,
                256,
                false,
                false,
                Some(FourCC(*b"plmg")),
                &disabled_cfg,
            ),
            FireKind::MagicGlow
        );
        assert_eq!(
            classify_drawn_object_with_config(
                FourCC(*b"cust"),
                0,
                256,
                true,
                false,
                Some(FourCC(*b"plmg")),
                &disabled_cfg,
            ),
            FireKind::None
        );
        assert_eq!(lightning_glow_flag(FourCC(*b"feli"), &disabled_cfg), 0);
        assert_eq!(
            lightning_glow_flag(FourCC(*b"fe2l"), &disabled_cfg),
            BILLBOARD_FLAG_LIGHTNING_GLOW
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
    fn daytime_blast_intensities_are_toned_down_while_night_is_unchanged() {
        let mut sim = Simulation::new(0);
        sim.current_tick = 200;
        let mesh_cells = (128, 128);
        sim.combat.explosions.push(dummy_explosion(
            FourCC(*b"dwbl"),
            0,
            199,
            0,
            [5120, 5120, 0],
            1152,
        ));
        sim.combat.explosions.push(dummy_explosion(
            FourCC(*b"alma"),
            0,
            199,
            1,
            [15360, 5120, 0],
            1536,
        ));

        let day_env = FireLightEnvironment {
            darkness: 0.0,
            intensity_scale: 1.0,
        };
        let night_env = FireLightEnvironment {
            darkness: 1.0,
            intensity_scale: 1.0,
        };

        let mut day_state = FireFxState::default();
        let day_blasts = collect_blast_lights(
            &mut day_state,
            &sim,
            mesh_cells,
            [0.0, 0.0, 0.0],
            0.0,
            0,
            day_env,
        );
        let mut night_state = FireFxState::default();
        let night_blasts = collect_blast_lights(
            &mut night_state,
            &sim,
            mesh_cells,
            [0.0, 0.0, 0.0],
            0.0,
            0,
            night_env,
        );

        let dwbl_x = 64.0 - (5120.0 / 512.0);
        let alma_x = 64.0 - (15360.0 / 512.0);
        let near = |lights: &[PointLight], x: f32| -> PointLight {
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

        let dwbl_day = near(&day_blasts, dwbl_x);
        let dwbl_night = near(&night_blasts, dwbl_x);
        assert!(
            (0.55..=0.90).contains(&dwbl_day.color[3]),
            "daytime heuristic dwbl blast intensity {}",
            dwbl_day.color[3]
        );
        assert!(
            dwbl_night.color[3] >= 4.0,
            "night heuristic dwbl blast intensity {}",
            dwbl_night.color[3]
        );

        let alma_day = near(&day_blasts, alma_x);
        let alma_night = near(&night_blasts, alma_x);
        assert!(
            (0.85..=1.20).contains(&alma_day.color[3]),
            "daytime configured alma blast intensity {}",
            alma_day.color[3]
        );
        assert!(
            alma_night.color[3] >= 4.0,
            "night configured alma blast intensity {}",
            alma_night.color[3]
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

    #[test]
    fn deduplicate_legacy_scene_lights_preserves_airborne_light_above_ground_fire() {
        let ground_fire = PointLight {
            pos: [10.0, 0.7, 10.0, 8.5],
            color: [1.0, 0.48, 0.10, 1.8],
        };
        let nearby_ground = PointLight {
            pos: [11.0, 1.0, 11.0, 12.5],
            color: [1.0, 0.55, 0.15, 0.65],
        };
        let airborne_overhead = PointLight {
            pos: [10.0, 4.8, 10.0, 12.5],
            color: [1.0, 0.55, 0.15, 1.4],
        };
        let kept =
            deduplicate_legacy_scene_lights(vec![nearby_ground, airborne_overhead], &[ground_fire]);
        assert_eq!(kept, vec![airborne_overhead]);
    }

    #[test]
    fn dispersal_dream_emits_blue_white_blast_arcane_motes_and_shockwave() {
        let mut sim = Simulation::new(0);
        sim.current_tick = 102;
        sim.combat.explosions.push(dummy_explosion(
            FourCC(*b"alma"),
            0,
            100,
            1,
            [5120, 5120, 0],
            1152,
        ));

        let night_env = FireLightEnvironment {
            darkness: 1.0,
            intensity_scale: 1.0,
        };
        let mut state = FireFxState::default();
        let fx = collect_fire_effects(
            &mut state,
            &[],
            &[],
            &sim,
            (64, 64),
            &[],
            [0.0, 0.0, 0.0],
            1.0,
            65536,
            false,
            night_env,
        );
        assert_eq!(fx.lights.len(), 1);
        assert!(
            fx.lights[0].color[2] > fx.lights[0].color[0],
            "dispersal dream blast should be cool blue-white, got {:?}",
            fx.lights[0].color
        );
        assert!(
            !fx.embers.is_empty(),
            "dispersal dream should emit cool arcane motes"
        );
        assert!(
            state.embers.iter().all(|e| e.kind == EmberKind::ArcaneMote),
            "dispersal dream must spawn ArcaneMote particles rather than orange fire sparks"
        );
        assert!(
            fx.embers
                .iter()
                .all(|e| e.color_alpha[2] > e.color_alpha[0]),
            "dispersal dream arcane motes must stay cool blue-white"
        );
        assert_eq!(fx.distortions.len(), 1);
        assert!(
            fx.distortions[0].params[3] > 0.0 && fx.distortions[0].params[3] < 1.0,
            "dispersal dream must emit a radial shockwave distortion, got {:?}",
            fx.distortions[0].params
        );

        let mut fire_off_state = FireFxState::default();
        let blast_only = collect_blast_lights(
            &mut fire_off_state,
            &sim,
            (64, 64),
            [0.0, 0.0, 0.0],
            1.0,
            65536,
            night_env,
        );
        assert_eq!(blast_only.len(), 1);
        assert!(blast_only[0].color[2] > blast_only[0].color[0]);
        assert!((blast_only[0].pos[3] - 15.0).abs() < 1e-4);

        let (disabled_cfg, _) =
            ProjectileLightingConfig::with_override("[proj.alma]\nenabled = false\n", "t.toml");
        let mut disabled_state = FireFxState::default();
        disabled_state.set_projectile_lighting(Arc::new(disabled_cfg));
        let suppressed = collect_blast_lights(
            &mut disabled_state,
            &sim,
            (64, 64),
            [0.0, 0.0, 0.0],
            1.0,
            65536,
            night_env,
        );
        assert!(suppressed.is_empty());
    }

    #[test]
    fn lightning_electric_sparks_cap_under_heavy_volleys_and_respect_pause_and_rewind() {
        let mut sim = Simulation::new(0);
        sim.current_tick = 400;
        for i in 0..24i16 {
            sim.engine
                .lightning
                .records
                .push(mandrake_sim::lightning::LightningRecord {
                    index: i,
                    identifier: 100 + i,
                    system: FourCC(*b"feli"),
                    source: (0, 0),
                    target: (1, 1),
                    origin: [2048 + i32::from(i) * 256, 2048, 512],
                    end: [8192 + i32::from(i) * 256, 4096, 512],
                    mid1: [4096 + i32::from(i) * 256, 2800, 900],
                    mid2: [6144 + i32::from(i) * 256, 3500, 900],
                    last: [7168 + i32::from(i) * 256, 3800, 640],
                    ticks: 4,
                    state_ticks: 1,
                    travel_ticks: 5,
                    segments: 8,
                    state: 1,
                    head: [8192 + i32::from(i) * 256, 4096, 512],
                });
        }

        let mut state = FireFxState::default();
        let first = collect_fire_effects(
            &mut state,
            &[],
            &[],
            &sim,
            (64, 64),
            &[],
            [0.0, 0.0, 0.0],
            10.0,
            65536,
            false,
            FireLightEnvironment::default(),
        );
        assert!(
            !first.embers.is_empty(),
            "headless first-frame pre-warm must emit lightning electric sparks"
        );
        assert!(
            first
                .embers
                .iter()
                .all(|e| e.color_alpha[2] > e.color_alpha[0]),
            "Fetch lightning sparks must stay electric blue-white"
        );
        assert!(
            state.electric_spark_count() <= MAX_ELECTRIC_SPARKS,
            "electric sparks exceeded cap: {}",
            state.electric_spark_count()
        );
        assert!(state.embers.len() <= MAX_FIRE_EMBERS);

        for step in 1..=30 {
            sim.current_tick = 400 + step;
            let fx = collect_fire_effects(
                &mut state,
                &[],
                &[],
                &sim,
                (64, 64),
                &[],
                [0.0, 0.0, 0.0],
                10.0 + step as f32 / 30.0,
                65536,
                false,
                FireLightEnvironment::default(),
            );
            assert!(
                state.electric_spark_count() <= MAX_ELECTRIC_SPARKS,
                "electric sparks exceeded cap at step {step}: {}",
                state.electric_spark_count()
            );
            assert!(state.embers.len() <= MAX_FIRE_EMBERS);
            assert!(!fx.embers.is_empty());
        }

        let before_pause: Vec<[f32; 4]> = collect_fire_effects(
            &mut state,
            &[],
            &[],
            &sim,
            (64, 64),
            &[],
            [0.0, 0.0, 0.0],
            11.5,
            65536,
            true,
            FireLightEnvironment::default(),
        )
        .embers
        .iter()
        .map(|e| e.pos_size)
        .collect();
        let still_paused: Vec<[f32; 4]> = collect_fire_effects(
            &mut state,
            &[],
            &[],
            &sim,
            (64, 64),
            &[],
            [0.0, 0.0, 0.0],
            12.25,
            65536,
            true,
            FireLightEnvironment::default(),
        )
        .embers
        .iter()
        .map(|e| e.pos_size)
        .collect();
        assert_eq!(before_pause, still_paused);

        sim.engine.lightning.records.clear();
        sim.current_tick = 10;
        let rewound = collect_fire_effects(
            &mut state,
            &[],
            &[],
            &sim,
            (64, 64),
            &[],
            [0.0, 0.0, 0.0],
            0.5,
            65536,
            false,
            FireLightEnvironment::default(),
        );
        assert!(rewound.embers.is_empty());
        assert!(state.seen_lightning_impacts.is_empty());
    }

    #[test]
    fn shockwave_distortion_expands_and_expires_for_configured_blasts() {
        let mut sim = Simulation::new(0);
        sim.current_tick = 202;
        sim.combat.explosions.push(dummy_explosion(
            FourCC(*b"maeb"),
            0,
            200,
            0,
            [5120, 5120, 0],
            1536,
        ));

        let mut state = FireFxState::default();
        let early = collect_fire_effects(
            &mut state,
            &[],
            &[],
            &sim,
            (64, 64),
            &[],
            [0.0, 0.0, 0.0],
            202.0 / 30.0,
            65536,
            false,
            FireLightEnvironment::default(),
        );
        assert_eq!(early.distortions.len(), 1);
        let p_early = early.distortions[0].params[3];
        assert!(p_early > 0.0 && p_early < 0.5, "got p_early={p_early}");
        assert!(
            state.embers.iter().any(|e| e.kind == EmberKind::BlastSpark),
            "Warlock fireball blast must emit fiery BlastSpark particles"
        );

        sim.current_tick = 208;
        let mid = collect_fire_effects(
            &mut state,
            &[],
            &[],
            &sim,
            (64, 64),
            &[],
            [0.0, 0.0, 0.0],
            208.0 / 30.0,
            65536,
            false,
            FireLightEnvironment::default(),
        );
        assert_eq!(mid.distortions.len(), 1);
        let p_mid = mid.distortions[0].params[3];
        assert!(
            p_mid > p_early && p_mid < 1.0,
            "shockwave progress must expand ({p_early} -> {p_mid})"
        );

        sim.current_tick = 220;
        let late = collect_fire_effects(
            &mut state,
            &[],
            &[],
            &sim,
            (64, 64),
            &[],
            [0.0, 0.0, 0.0],
            220.0 / 30.0,
            65536,
            false,
            FireLightEnvironment::default(),
        );
        assert!(
            late.distortions.is_empty(),
            "shockwave must expire after SHOCKWAVE_LIFETIME"
        );
    }

    #[test]
    fn projectile_trail_sparks_match_configured_fire_and_arcane_styles() {
        let mut state = FireFxState::default();
        let mut rng = 0x1234_5678_9ABC_DEF0u64;
        let fire_src = ActiveProjectileTrailSource {
            id: 1,
            pos: [5.0, 2.0, 5.0],
            vel: [10.0, 0.0, 0.0],
            style: SparkStyle::Fire,
            color: [1.0, 0.48, 0.12],
        };
        state.spawn_projectile_trail_ember(&mut rng, &fire_src, [0.1, 0.0], Some(0.3));
        assert_eq!(state.embers.len(), 1);
        assert_eq!(state.embers[0].kind, EmberKind::GroundFlame);
        assert!(state.embers[0].color[0] > state.embers[0].color[2]);

        let arcane_src = ActiveProjectileTrailSource {
            id: 2,
            pos: [8.0, 2.5, 5.0],
            vel: [8.0, 0.0, 0.0],
            style: SparkStyle::Arcane,
            color: [0.45, 0.78, 1.0],
        };
        state.spawn_projectile_trail_ember(&mut rng, &arcane_src, [0.1, 0.0], Some(0.3));
        assert_eq!(state.embers.len(), 2);
        assert_eq!(state.embers[1].kind, EmberKind::ArcaneMote);
        assert!(state.embers[1].color[2] > state.embers[1].color[0]);
    }

    #[test]
    fn negative_blast_lights_rank_by_abs_magnitude_and_preserve_polarity_on_dedup() {
        let toml = r#"
[proj.void]
color = [1.0, 1.0, 1.0]
blast_color = [1.0, 1.0, 0.25]
blast_radius = 15.0
blast_intensity = -6.0
blast_lifetime = 0.60
"#;
        let (cfg, diags) = ProjectileLightingConfig::with_override(toml, "void_blast.toml");
        assert_eq!(diags, []);

        let mut sim = Simulation::new(0);
        sim.current_tick = 102;
        sim.combat.explosions.push(dummy_explosion(
            FourCC(*b"void"),
            0,
            100,
            0,
            [5120, 5120, 0],
            1536,
        ));

        let mut state = FireFxState::default();
        state.set_projectile_lighting(Arc::new(cfg));

        let dim_torches: Vec<PointLight> = (0..20)
            .map(|i| PointLight {
                pos: [i as f32 * 3.0, 1.0, 0.0, 8.0],
                color: [1.0, 0.54, 0.14, 0.35],
            })
            .collect();

        let day_fx = collect_fire_effects(
            &mut state,
            &[],
            &[],
            &sim,
            (64, 64),
            &dim_torches,
            [0.0, 0.0, 0.0],
            102.0 / 30.0,
            65536,
            false,
            FireLightEnvironment {
                darkness: 0.0,
                intensity_scale: 1.0,
            },
        );
        assert_eq!(day_fx.lights.len(), MAX_FIRE_LIGHTS);
        assert!(
            day_fx.lights[0].color[3] < -0.5,
            "strong negative blast must outrank dim torches and keep slot 0: {:?}",
            day_fx.lights[0]
        );
        assert_eq!(day_fx.blast_lights.len(), 1);
        assert!(day_fx.blast_lights[0].color[3] < -0.5);

        let night_blasts = collect_blast_lights(
            &mut state,
            &sim,
            (64, 64),
            [0.0, 0.0, 0.0],
            102.0 / 30.0,
            65536,
            FireLightEnvironment {
                darkness: 1.0,
                intensity_scale: 1.0,
            },
        );
        assert_eq!(night_blasts.len(), 1);
        assert!(
            night_blasts[0].color[3] < -4.0,
            "night void blast intensity should scale cleanly: {:?}",
            night_blasts[0]
        );

        let neg_blast = PointLight {
            pos: [10.0, 1.0, 10.0, 14.0],
            color: [1.0, 1.0, 1.0, -5.0],
        };
        let pos_overlap = PointLight {
            pos: [10.5, 1.0, 10.2, 10.0],
            color: [1.0, 0.55, 0.15, 1.2],
        };
        let neg_overlap = PointLight {
            pos: [10.5, 1.0, 10.2, 10.0],
            color: [1.0, 1.0, 1.0, -1.2],
        };
        let kept = deduplicate_legacy_scene_lights(vec![pos_overlap, neg_overlap], &[neg_blast]);
        assert_eq!(
            kept,
            vec![pos_overlap],
            "opposite-polarity legacy light must not be deduplicated into negative blast"
        );
    }

    #[test]
    fn blast_ambient_pulse_envelope_overlap_retention_pause_and_rewind() {
        assert_eq!(blast_ambient_envelope(0.0, 1.6), 0.0);
        assert_eq!(blast_ambient_envelope(-0.1, 1.6), 0.0);
        assert_eq!(blast_ambient_envelope(1.6, 1.6), 0.0);
        assert_eq!(blast_ambient_envelope(2.0, 1.6), 0.0);

        let ramp_mid = blast_ambient_envelope(0.06, 1.6);
        let peak = blast_ambient_envelope(BLAST_AMBIENT_ATTACK_SECONDS, 1.6);
        let decay_mid = blast_ambient_envelope(0.86, 1.6);
        let decay_late = blast_ambient_envelope(1.40, 1.6);
        assert!(ramp_mid > 0.3 && ramp_mid < 0.7, "ramp_mid={ramp_mid}");
        assert!((peak - 1.0).abs() < 1e-5, "peak={peak}");
        assert!(decay_mid > decay_late && decay_late > 0.0);

        let toml = r#"
[proj.amb1]
blast_radius = 15.0
blast_intensity = 4.6
blast_lifetime = 0.40
blast_sparks = false
blast_ambient_darkness = 0.60
blast_ambient_color = [0.40, 0.48, 0.78]
blast_ambient_lifetime = 1.60

[proj.amb2]
blast_radius = 0.0
blast_ambient_darkness = 0.50
blast_ambient_color = [0.75, 0.25, 0.30]
blast_ambient_lifetime = 1.20
"#;
        let (cfg, diags) = ProjectileLightingConfig::with_override(toml, "pulse.toml");
        assert_eq!(diags, []);

        let mut sim = mandrake_sim::Simulation::new(0);
        sim.current_tick = 100;
        sim.combat.explosions.push(dummy_explosion(
            FourCC(*b"amb1"),
            0,
            100,
            0,
            [5120, 5120, 0],
            1536,
        ));
        let mut state = FireFxState::default();
        state.set_projectile_lighting(Arc::new(cfg));

        let p0 = state.sync_and_sample_ambient_pulse(&sim, (64, 64), 65536);
        assert!(p0.is_none(), "at age 0 pulse starts cleanly at 0");

        sim.current_tick = 104;
        sim.combat.explosions.clear();
        let p_peak = state
            .sync_and_sample_ambient_pulse(&sim, (64, 64), 65536)
            .expect("peak pulse at 0.133s");
        assert!(p_peak.darkness > 0.55 && p_peak.darkness <= 0.60);
        assert!((p_peak.color[2] - 0.78).abs() < 1e-4);

        let paused_again = state
            .sync_and_sample_ambient_pulse(&sim, (64, 64), 65536)
            .expect("paused pulse stays frozen");
        assert_eq!(p_peak, paused_again);

        sim.current_tick = 118;
        let p_mid = state
            .sync_and_sample_ambient_pulse(&sim, (64, 64), 65536)
            .expect("blast stays alive past blast_lifetime=0.40s for ambient_lifetime=1.60s");
        assert!(p_mid.darkness > 0.35);
        let mid_lights = collect_blast_lights(
            &mut state,
            &sim,
            (64, 64),
            [0.0, 0.0, 0.0],
            118.0 / 30.0,
            65536,
            FireLightEnvironment {
                darkness: 0.8,
                intensity_scale: 1.0,
            },
        );
        assert!(
            mid_lights.is_empty(),
            "point flash must expire after blast_lifetime while ambient pulse continues"
        );

        sim.combat.explosions.push(dummy_explosion(
            FourCC(*b"amb1"),
            0,
            118,
            1,
            [5600, 5120, 0],
            1536,
        ));
        sim.current_tick = 122;
        let p_chain = state
            .sync_and_sample_ambient_pulse(&sim, (64, 64), 65536)
            .expect("chain detonation sustains twilight");
        sim.combat.explosions.clear();
        assert!(
            p_chain.darkness > p_mid.darkness && p_chain.darkness <= 0.60,
            "overlapping chain blast must sustain without exceeding max darkness: {p_chain:?}"
        );

        sim.combat.explosions.push(dummy_explosion(
            FourCC(*b"amb2"),
            0,
            122,
            2,
            [6000, 5120, 0],
            1536,
        ));
        sim.current_tick = 126;
        let p_blend = state
            .sync_and_sample_ambient_pulse(&sim, (64, 64), 65536)
            .expect("mixed-color overlap blends smoothly");
        sim.combat.explosions.clear();
        assert!(
            p_blend.color[0] > 0.40 && p_blend.color[2] < 0.78,
            "overlapping pulse colors should blend smoothly: {p_blend:?}"
        );
        let amb2_only_lights = collect_blast_lights(
            &mut state,
            &sim,
            (64, 64),
            [0.0, 0.0, 0.0],
            126.0 / 30.0,
            65536,
            FireLightEnvironment {
                darkness: 0.8,
                intensity_scale: 1.0,
            },
        );
        assert!(
            amb2_only_lights.len() == 1,
            "amb2 with blast_radius=0 must not emit a point light (only amb1 at tick 118 does)"
        );

        sim.current_tick = 180;
        assert!(
            state
                .sync_and_sample_ambient_pulse(&sim, (64, 64), 65536)
                .is_none(),
            "pulse must expire cleanly past ambient_lifetime"
        );

        sim.current_tick = 122;
        assert!(
            state
                .sync_and_sample_ambient_pulse(&sim, (64, 64), 65536)
                .is_none(),
            "rewind must clear tracked blasts and reset pulse"
        );
    }

    #[test]
    fn non_fiery_area_tags_excluded_from_fiery_explosion_heuristic_and_sparks() {
        let excluded = [
            b"25st", b"23st", b"shrv", b"shdu", b"shdr", b"mylf", b"mysv", b"wiex", b"wipp",
            b"deex", b"10dd", b"10wd", b"10ww",
        ];
        for tag in excluded {
            assert!(
                !is_fiery_explosion(FourCC(*tag), 0),
                "non-fiery tag {} must be excluded from is_fiery_explosion",
                FourCC(*tag)
            );
        }

        let fiery = [
            b"dwbl", b"dw02", b"dwsc", b"dwmr", b"maeb", b"wafn", b"24sd", b"25sf", b"25sg",
            b"25be", b"25aa", b"21he", b"21sp", b"myls", b"myss",
        ];
        for tag in fiery {
            assert!(
                is_fiery_explosion(FourCC(*tag), 0),
                "fiery tag {} must match is_fiery_explosion",
                FourCC(*tag)
            );
        }
        assert!(is_fiery_explosion(FourCC(*b"waro"), 9));

        let mut sim = Simulation::new(0);
        sim.current_tick = 150;
        let mut events = Vec::new();
        for (i, tag) in [
            b"25st", b"23st", b"shrv", b"shdu", b"shdr", b"mylf", b"mysv",
        ]
        .into_iter()
        .enumerate()
        {
            let fourcc = FourCC(*tag);
            sim.combat.explosions.push(dummy_explosion(
                fourcc,
                0,
                149,
                i as i16,
                [5120 + i as i32 * 512, 5120, 0],
                2560,
            ));
            sim.combat.definitions.projectiles.insert(
                fourcc,
                mandrake_tag::projectile::ProjectileDefinition {
                    tag_id: fourcc,
                    flags: 0,
                    collection: None,
                    sequences: [-1; 3],
                    detonation_group: None,
                    projectile_14: None,
                    object: None,
                    impact_frequency: 0,
                    flight_sound: None,
                    rebound_sound: None,
                    projectile_5c: None,
                    groups: [None; 3],
                    damage: mandrake_tag::projectile::DamageDefinition {
                        damage_type: 0,
                        flags: DAMAGE_FLAG_AREA | DAMAGE_FLAG_DELAYED_EXPLOSION,
                        damage_lower_bound: 102,
                        damage_delta: 0,
                        radius_lower_bound: 2560,
                        radius_delta: 0,
                        word_0c: 0,
                        word_0e: 0,
                    },
                    speed: 0,
                    speed_delta: 0,
                    velocity_error: 0,
                    collision_chance: 0,
                    lifetime: 0,
                    lifetime_delta: 0,
                    countdown: 0,
                    countdown_delta: 0,
                    byte_df: 0,
                    raw: Vec::new(),
                },
            );
            events.push(CombatEvent::ProjectileDetonated {
                tick: 150,
                projectile_id: 100 + i as u32,
                definition: fourcc,
                owner: 0,
                hit_unit: None,
                position: mandrake_math::Vec3Fixed::new(
                    mandrake_math::Fixed16::from_i32(10 + i as i32),
                    mandrake_math::Fixed16::from_i32(10),
                    mandrake_math::Fixed16::from_i32(0),
                ),
                group: None,
            });
        }

        let mut state = FireFxState::default();
        state.observe_tick(&sim, &events, (128, 128));
        let fx = collect_fire_effects(
            &mut state,
            &[],
            &[],
            &sim,
            (128, 128),
            &[],
            [10.0, 0.0, 10.0],
            150.0 / 30.0,
            65536,
            false,
            FireLightEnvironment::default(),
        );
        assert!(
            fx.lights.is_empty(),
            "non-fiery area tags must not emit blast lights: {:?}",
            fx.lights
        );
        assert!(
            fx.blast_lights.is_empty(),
            "non-fiery area tags must not emit blast flash lights: {:?}",
            fx.blast_lights
        );
        assert!(
            fx.embers.is_empty(),
            "non-fiery area tags must not emit blast sparks: {:?}",
            fx.embers
        );
        assert!(
            !state.embers.iter().any(|e| e.kind == EmberKind::BlastSpark),
            "non-fiery area tags must not spawn BlastSpark particles"
        );

        sim.combat.explosions.clear();
        sim.current_tick = 152;
        sim.combat.explosions.push(dummy_explosion(
            FourCC(*b"25sf"),
            0,
            151,
            0,
            [5120, 5120, 0],
            3584,
        ));
        let fiery_fx = collect_fire_effects(
            &mut state,
            &[],
            &[],
            &sim,
            (128, 128),
            &[],
            [10.0, 0.0, 10.0],
            152.0 / 30.0,
            65536,
            false,
            FireLightEnvironment::default(),
        );
        assert_eq!(fiery_fx.lights.len(), 1);
        assert!(
            state.embers.iter().any(|e| e.kind == EmberKind::BlastSpark),
            "genuine fiery explosion 25sf must still spawn BlastSpark particles"
        );
    }
}
