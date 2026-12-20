use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::Arc;

use mandrake_common::FourCC;
use mandrake_m3_sim::{
    DEATH_EXPLODE, DEATH_VAPORIZE, M3AttachedSkmdSnapshot, M3BloodMark, M3DeathVisualEvent,
    M3ExplosionVisualEvent, M3GroundStain, M3Object, M3ProjectileSnapshot, M3Sim, M3SimSnapshot,
};
use mandrake_tag::TagArchive;
#[cfg(test)]
use mandrake_tag::m3::SkmdPart;
use mandrake_tag::m3::{M3MeshTag, SkanTag, SkmdTag};
use mandrake_tag::media::MediaDefinition;
use mandrake_tag::mesh::MeshTag;
use mandrake_view::m3::{
    ActiveRagdollItem, CorpseId, DeathImpulseParams, DetachedProp, PreparedSkmdPart,
    RAGDOLL_FIXED_DT, RAGDOLL_MAX_FRAME_DT, REANIMATION_BLEND_DURATION, RagdollConfig,
    RagdollInstance, RagdollRig, RagdollTerrainQuery, SkanPoseBlend, SleepingCorpseGrid,
    WATER_SPLASH_MIN_SPEED, WaterEntryEvent, blend_bones_zup_into, bone_yup_to_zup,
    build_ragdoll_bone_remap, m3_model_matrix_ypr, remap_bones_zup_into,
    skan_animation_frame_count, step_active_ragdolls_fixed,
};

use crate::clock::Instant;

use super::effects::lpgr_world_to_fixed;
use super::map::tag_data;
use super::skmd::{
    CachedSkmd, interpolate_monster_transform, interpolate_projectile_transform,
    interpolate_skan_pose, m3_fixed_to_world,
};

mod gibs;
mod terrain;

use gibs::*;
pub(super) use terrain::M3TerrainQuery;

pub(super) type RagdollKey = (usize, u32);
type Mat4Cols = [[f32; 4]; 4];

#[derive(Default)]
struct RagdollKeyHasher(u64);

impl Hasher for RagdollKeyHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(5) ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.0 = (self.0.rotate_left(5) ^ (i as u64)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.0 = (self.0.rotate_left(5) ^ u64::from(i)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

type FastKeyMap<K, V> = HashMap<K, V, BuildHasherDefault<RagdollKeyHasher>>;
type FastKeySet<K> = HashSet<K, BuildHasherDefault<RagdollKeyHasher>>;

const MAX_PENDING_DEATH_AGE_TICKS: u32 = 4;
const MAX_SIM_DT_PER_FRAME: f32 = RAGDOLL_MAX_FRAME_DT * 4.0;
const MAX_FIXED_STEPS_PER_FRAME: usize = 12;
pub(super) const MAX_VISUAL_PROPS: usize = 256;
pub(super) const EXPLOSION_GIB_GUARANTEED_RADIUS_FRACTION: f32 = 0.35;
pub(super) const EXPLOSION_GIB_CHANCE_RADIUS_FRACTION: f32 = 0.55;
pub(super) const EXPLOSION_GIB_MID_RING_CHANCE: f32 = 0.35;
const EXPLOSION_SAME_DEATH_GRACE_TICKS: u32 = 4;
pub(super) const EXPLOSION_GIB_MIN_STRENGTH: i32 = 256;
const MAX_GIBS_PER_CORPSE: usize = 10;
const SPLASH_DEDUPE_FRAMES: u64 = 4;
const SPLASH_DEDUPE_RADIUS_SQ: f32 = 0.36;
const SIM_GIB_REST_VEL_SUM: i32 = 6;
const SIM_GIB_REST_HEIGHT_MARGIN: f32 = 0.35;
const SIM_GIB_ANGULAR_DAMP_RATE: f32 = 10.0;
const SIM_TICK_SECONDS: f32 = 1.0 / 30.0;
const MESH_HEIGHT_VOID_WORLD: f32 =
    mandrake_m3_sim::physics::MESH_HEIGHT_VOID as f32 * (1.0 / 512.0);

struct CachedRagdollPart {
    prepared: Arc<PreparedSkmdPart>,
    skan_bone_map: Arc<[Option<usize>]>,
    rig: Option<Arc<RagdollRig>>,
    weight: u32,
}

struct CachedRagdollSkmd {
    skan: Option<Arc<SkanTag>>,
    parts: Vec<CachedRagdollPart>,
}

impl CachedRagdollSkmd {
    fn pick_part_index(&self, sequence_index: i16, seed: usize) -> usize {
        if self.parts.len() <= 1 {
            return 0;
        }
        if sequence_index >= 0 && (sequence_index as usize) < self.parts.len() {
            return sequence_index as usize;
        }
        let total: u32 = self.parts.iter().map(|p| p.weight).sum();
        if total == 0 {
            return seed % self.parts.len();
        }
        let mut target = (seed.wrapping_mul(2_654_435_761) as u32) % total;
        for (i, part) in self.parts.iter().enumerate() {
            if target < part.weight {
                return i;
            }
            target -= part.weight;
        }
        0
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum RagdollResolve {
    Unmanaged,
    Hidden,
    Pose {
        matrix_override: Option<Mat4Cols>,
        suppress_attachments: bool,
    },
}

#[derive(Clone, Copy, Debug)]
pub(super) struct VisualPropRenderItem {
    pub(super) id: u64,
    pub(super) skmd_id: FourCC,
    pub(super) req_part: i16,
    pub(super) unit_tag: Option<FourCC>,
    pub(super) team_colors: Option<([u8; 3], [u8; 3])>,
    pub(super) world_matrix: Mat4Cols,
    pub(super) world_pos: [f32; 3],
    pub(super) contrail_lpgr: Option<FourCC>,
    pub(super) is_active: bool,
    pub(super) seed: usize,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct PendingVisualLpgr {
    pub(super) world_pos: [f32; 3],
    pub(super) facing: u16,
    pub(super) lpgr_tag: FourCC,
    pub(super) unit_tag: Option<FourCC>,
    pub(super) team_colors: Option<([u8; 3], [u8; 3])>,
    pub(super) seed: u32,
}

#[derive(Clone, Debug)]
struct CachedGibPart {
    skmd_tag: FourCC,
    count_min: u8,
    count_delta: u8,
    speed_min: f32,
    speed_delta: f32,
    contrail_lpgr: Option<FourCC>,
    blood_mark: Option<[u8; 4]>,
    stain_txst: Option<FourCC>,
}

#[derive(Clone, Debug)]
struct CachedGibProfile {
    proj_tags: Vec<FourCC>,
    burst_lpgrs: Vec<FourCC>,
    blood_marks: Vec<[u8; 4]>,
    stain_txsts: Vec<FourCC>,
    parts: Vec<CachedGibPart>,
}

#[derive(Clone, Copy, Debug)]
struct RecentGibDeath {
    tick: u32,
    object_index: usize,
    monster_index: usize,
    monster_tag: FourCC,
    impact_origin: [i32; 3],
    impact_speed: i32,
    from_behind: bool,
    is_explode: bool,
    unit_pos_world: Option<[f32; 3]>,
    unit_facing_dir_world: [f32; 3],
}

struct VisualPropSpawn {
    skmd_id: FourCC,
    req_part: i16,
    unit_tag: Option<FourCC>,
    team_colors: Option<([u8; 3], [u8; 3])>,
    prop: DetachedProp,
    contrail_lpgr: Option<FourCC>,
    blood_mark: Option<[u8; 4]>,
    stain_txst: Option<FourCC>,
}

struct VisualPropEntry {
    id: u64,
    spawn_order: u64,
    skmd_id: FourCC,
    req_part: i16,
    unit_tag: Option<FourCC>,
    team_colors: Option<([u8; 3], [u8; 3])>,
    prop: DetachedProp,
    contrail_lpgr: Option<FourCC>,
    blood_mark: Option<[u8; 4]>,
    stain_txst: Option<FourCC>,
    impact_stained: bool,
}

#[derive(Clone, Copy)]
struct SettledSimGib {
    x: i32,
    y: i32,
    z: i32,
    facing: u16,
    scale_bits: u32,
    pos: [f32; 3],
    matrix: Mat4Cols,
}

impl SettledSimGib {
    #[inline]
    fn matches(&self, cur_p: &M3ProjectileSnapshot, scale_bits: u32) -> bool {
        self.x == cur_p.x
            && self.y == cur_p.y
            && self.z == cur_p.z
            && self.facing == cur_p.facing
            && self.scale_bits == scale_bits
    }
}

struct SimGibTrack {
    prev_world_y: f32,
    was_submerged: bool,
    smoothed_yaw: f32,
    smoothed_pitch: f32,
    smoothed_roll: f32,
    resting_time: f32,
    tumbler: Option<DetachedProp>,
    settled: Option<SettledSimGib>,
    last_seen_frame: u64,
}

enum RagdollPhase {
    Simulating {
        instance: Box<RagdollInstance>,
    },
    Reanimating {
        start_bones_zup: Vec<Mat4Cols>,
        elapsed: f32,
    },
    VisuallyGibbed,
}

struct RagdollEntry {
    corpse_id: CorpseId,
    object_index: usize,
    skelmodel_id: u64,
    monster_index: Option<usize>,
    monster_tag: FourCC,
    unit_tag: Option<FourCC>,
    team_colors: Option<([u8; 3], [u8; 3])>,
    skmd_id: FourCC,
    primary_part_idx: usize,
    death_tick: u32,
    spawn_model_matrix: Mat4Cols,
    phase: RagdollPhase,
    last_seen_frame: u64,
    remaps: HashMap<(FourCC, usize), Vec<Option<usize>>>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct RagdollStepStats {
    pub(super) step_ms: f64,
    pub(super) active_count: usize,
    pub(super) sleeping_count: usize,
    #[cfg(test)]
    pub(super) reanimating_count: usize,
    #[cfg(test)]
    pub(super) visually_gibbed_count: usize,
}

pub(super) struct M3RagdollManager {
    config: RagdollConfig,
    corpse_grid: SleepingCorpseGrid,
    entries: FastKeyMap<RagdollKey, RagdollEntry>,
    skelmodel_to_key: HashMap<u64, RagdollKey>,
    monster_to_key: HashMap<usize, RagdollKey>,
    pending_deaths: Vec<M3DeathVisualEvent>,
    recent_gib_deaths: Vec<RecentGibDeath>,
    seen_sim_projectiles: FastKeySet<RagdollKey>,
    pending_explosions: Vec<M3ExplosionVisualEvent>,
    visual_props: Vec<VisualPropEntry>,
    next_visual_prop_id: u64,
    next_visual_seed: u32,
    rig_cache: HashMap<FourCC, Option<CachedRagdollSkmd>>,
    synced_scene_skmds: usize,
    gib_profile_cache: HashMap<FourCC, Option<CachedGibProfile>>,
    water_splash_lpgrs: Option<Vec<FourCC>>,
    pending_lpgrs: Vec<PendingVisualLpgr>,
    pending_blood_marks: Vec<M3BloodMark>,
    pending_ground_stains: Vec<M3GroundStain>,
    sim_gib_tracks: FastKeyMap<RagdollKey, SimGibTrack>,
    recent_splashes: Vec<([f32; 2], u64)>,
    next_corpse_id: CorpseId,
    accumulator: f32,
    last_frame_dt: f32,
    frame_counter: u64,
    last_sim_tick: Option<u32>,
    last_synced_tick: Option<u32>,
    #[cfg(test)]
    reconcile_count: u64,
    last_stats: RagdollStepStats,
    scratch_skan_world: Vec<Mat4Cols>,
    scratch_bones: Vec<Mat4Cols>,
    scratch_live_bones: Vec<Mat4Cols>,
    scratch_proj_keys: FastKeySet<RagdollKey>,
    scratch_stale_keys: Vec<RagdollKey>,
    scratch_finished_reanims: Vec<RagdollKey>,
    scratch_active_keys: Vec<RagdollKey>,
    scratch_extracted: Vec<(RagdollKey, RagdollEntry)>,
    scratch_water_entries: Vec<WaterEntryEvent>,
    scratch_landing_blood: Vec<M3BloodMark>,
    scratch_landing_stains: Vec<M3GroundStain>,
    scratch_anim_need_keys: Vec<(RagdollKey, FourCC, usize)>,
    scratch_anim_targets: FastKeyMap<RagdollKey, Vec<Mat4Cols>>,
    scratch_attached_skmds: Vec<M3AttachedSkmdSnapshot>,
    scratch_gib_monster_tags: Vec<FourCC>,
    scratch_wake_seen: HashSet<CorpseId>,
}

#[derive(Clone, Copy)]
enum RagdollSimSource<'a> {
    Snapshot {
        snapshot: &'a M3SimSnapshot,
        prev_snapshot: Option<&'a M3SimSnapshot>,
        alpha: f32,
    },
    LiveSim(&'a M3Sim),
}

impl<'a> RagdollSimSource<'a> {
    #[inline]
    fn tick(self) -> u32 {
        match self {
            Self::Snapshot { snapshot, .. } => snapshot.tick,
            Self::LiveSim(sim) => sim.tick,
        }
    }
}

fn live_sim_proj_anim(obj: &M3Object) -> (Option<u16>, i16, f32, Option<u16>, i16, f32, bool) {
    if let Some(anim) = obj.current_anim {
        (
            Some(anim),
            obj.current_frame,
            (obj.anim_accum as f32 / 65536.0).clamp(0.0, 1.0),
            obj.prev_anim,
            obj.prev_frame,
            obj.blend_weight.clamp(0.0, 1.0),
            obj.current_state < 0,
        )
    } else if let Some(prev) = obj.prev_anim {
        (Some(prev), obj.prev_frame, 0.0, None, 0, 0.0, true)
    } else {
        (None, 0, 0.0, None, 0, 0.0, false)
    }
}

fn live_sim_proj_unit_tag(
    sim: &M3Sim,
    obj: &M3Object,
    owner_monster: Option<usize>,
    visual_owner: Option<(i16, FourCC)>,
) -> Option<FourCC> {
    if let Some((_, u)) = visual_owner {
        Some(u)
    } else {
        owner_monster
            .or_else(|| {
                obj.owner_object
                    .and_then(|oo| sim.objects.get(oo))
                    .filter(|owner| owner.owner_type == 2)
                    .and_then(|owner| owner.owner_index)
            })
            .and_then(|mi| sim.monsters.get(mi))
            .map(|m| m.unit_tag)
    }
}

fn for_each_live_sim_projectile(
    sim: &M3Sim,
    mut f: impl FnMut(usize, usize, FourCC, Option<usize>, Option<(i16, FourCC)>, i16, i16, i16),
) {
    let mut proj_idx = 0usize;
    for p in &sim.projectiles {
        if !p.alive {
            continue;
        }
        f(
            proj_idx,
            p.object_index,
            p.def_tag,
            p.owner_monster,
            p.visual_owner,
            p.vx,
            p.vy,
            p.vz,
        );
        proj_idx += 1;
    }
    for d in &sim.visual_events.dormant_projectiles {
        if !sim
            .objects
            .get(d.object_index)
            .is_some_and(|o| o.owner_type == 4 && o.dormant_proj_tag == Some(d.def_tag))
        {
            continue;
        }
        f(
            proj_idx,
            d.object_index,
            d.def_tag,
            d.owner_monster,
            d.visual_owner,
            0,
            0,
            0,
        );
        proj_idx += 1;
    }
}

impl Default for M3RagdollManager {
    fn default() -> Self {
        Self::new()
    }
}

impl M3RagdollManager {
    pub(super) fn new() -> Self {
        Self::with_config(RagdollConfig::default())
    }

    pub(super) fn with_config(config: RagdollConfig) -> Self {
        Self {
            config,
            corpse_grid: SleepingCorpseGrid::default(),
            entries: FastKeyMap::default(),
            skelmodel_to_key: HashMap::new(),
            monster_to_key: HashMap::new(),
            pending_deaths: Vec::new(),
            recent_gib_deaths: Vec::new(),
            seen_sim_projectiles: FastKeySet::default(),
            pending_explosions: Vec::new(),
            visual_props: Vec::new(),
            next_visual_prop_id: 1,
            next_visual_seed: 1,
            rig_cache: HashMap::new(),
            synced_scene_skmds: 0,
            gib_profile_cache: HashMap::new(),
            water_splash_lpgrs: None,
            pending_lpgrs: Vec::new(),
            pending_blood_marks: Vec::new(),
            pending_ground_stains: Vec::new(),
            sim_gib_tracks: FastKeyMap::default(),
            recent_splashes: Vec::new(),
            next_corpse_id: 1,
            accumulator: 0.0,
            last_frame_dt: RAGDOLL_FIXED_DT,
            frame_counter: 0,
            last_sim_tick: None,
            last_synced_tick: None,
            #[cfg(test)]
            reconcile_count: 0,
            last_stats: RagdollStepStats {
                step_ms: 0.0,
                active_count: 0,
                sleeping_count: 0,
                #[cfg(test)]
                reanimating_count: 0,
                #[cfg(test)]
                visually_gibbed_count: 0,
            },
            scratch_skan_world: Vec::new(),
            scratch_bones: Vec::new(),
            scratch_live_bones: Vec::new(),
            scratch_proj_keys: FastKeySet::default(),
            scratch_stale_keys: Vec::new(),
            scratch_finished_reanims: Vec::new(),
            scratch_active_keys: Vec::new(),
            scratch_extracted: Vec::new(),
            scratch_water_entries: Vec::new(),
            scratch_landing_blood: Vec::new(),
            scratch_landing_stains: Vec::new(),
            scratch_anim_need_keys: Vec::new(),
            scratch_anim_targets: FastKeyMap::default(),
            scratch_attached_skmds: Vec::new(),
            scratch_gib_monster_tags: Vec::new(),
            scratch_wake_seen: HashSet::new(),
        }
    }

    pub(super) fn clear(&mut self) {
        self.corpse_grid.clear();
        self.entries.clear();
        self.skelmodel_to_key.clear();
        self.monster_to_key.clear();
        self.pending_deaths.clear();
        self.recent_gib_deaths.clear();
        self.seen_sim_projectiles.clear();
        self.pending_explosions.clear();
        self.visual_props.clear();
        self.water_splash_lpgrs = None;
        self.pending_lpgrs.clear();
        self.pending_blood_marks.clear();
        self.pending_ground_stains.clear();
        self.sim_gib_tracks.clear();
        self.recent_splashes.clear();
        self.accumulator = 0.0;
        self.last_sim_tick = None;
        self.last_synced_tick = None;
        self.last_stats = RagdollStepStats {
            step_ms: 0.0,
            active_count: 0,
            sleeping_count: 0,
            #[cfg(test)]
            reanimating_count: 0,
            #[cfg(test)]
            visually_gibbed_count: 0,
        };
    }

    pub(super) fn synced_scene_skmds(&self) -> usize {
        self.synced_scene_skmds
    }

    pub(super) fn set_synced_scene_skmds(&mut self, count: usize) {
        self.synced_scene_skmds = count;
    }

    pub(super) fn register_shared_skmd(&mut self, skmd_id: FourCC, cached: &CachedSkmd) {
        if self.rig_cache.contains_key(&skmd_id) {
            return;
        }
        let parts: Vec<CachedRagdollPart> = cached
            .parts
            .iter()
            .map(|part| CachedRagdollPart {
                prepared: Arc::clone(&part.prepared),
                skan_bone_map: Arc::clone(&part.skan_bone_map),
                rig: part.ragdoll_rig.as_ref().map(Arc::clone),
                weight: part.weight,
            })
            .collect();
        self.rig_cache.insert(
            skmd_id,
            (!parts.is_empty()).then_some(CachedRagdollSkmd {
                skan: cached.skan.as_ref().map(Arc::clone),
                parts,
            }),
        );
    }

    #[cfg(test)]
    pub(super) fn reconcile_count(&self) -> u64 {
        self.reconcile_count
    }

    pub(super) fn last_stats(&self) -> RagdollStepStats {
        self.last_stats
    }

    pub(super) fn has_pending_or_active(&self) -> bool {
        !self.pending_deaths.is_empty()
            || !self.recent_gib_deaths.is_empty()
            || !self.pending_explosions.is_empty()
            || self.visual_props.iter().any(|vp| !vp.prop.is_sleeping())
            || self
                .sim_gib_tracks
                .values()
                .any(|t| t.tumbler.as_ref().is_some_and(|p| !p.is_sleeping()))
            || self.entries.values().any(|e| match &e.phase {
                RagdollPhase::Simulating { instance } => !instance.is_sleeping(),
                RagdollPhase::Reanimating { .. } => true,
                RagdollPhase::VisuallyGibbed => false,
            })
    }

    pub(super) fn visual_props(&self) -> impl Iterator<Item = VisualPropRenderItem> + '_ {
        self.visual_props.iter().map(|vp| VisualPropRenderItem {
            id: vp.id,
            skmd_id: vp.skmd_id,
            req_part: vp.req_part,
            unit_tag: vp.unit_tag,
            team_colors: vp.team_colors,
            world_matrix: vp.prop.world_matrix(),
            world_pos: vp.prop.pos,
            contrail_lpgr: vp.contrail_lpgr,
            is_active: !vp.prop.is_sleeping(),
            seed: vp.id as usize,
        })
    }

    pub(super) fn drain_pending_lpgrs(&mut self) -> Vec<PendingVisualLpgr> {
        std::mem::take(&mut self.pending_lpgrs)
    }

    pub(super) fn drain_pending_blood_marks(&mut self) -> Vec<M3BloodMark> {
        std::mem::take(&mut self.pending_blood_marks)
    }

    pub(super) fn drain_pending_ground_stains(&mut self) -> Vec<M3GroundStain> {
        std::mem::take(&mut self.pending_ground_stains)
    }

    #[cfg(test)]
    pub(super) fn entry_count(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(super) fn sleeping_grid_len(&self) -> usize {
        self.corpse_grid.len()
    }

    #[cfg(test)]
    pub(super) fn visual_prop_count(&self) -> usize {
        self.visual_props.len()
    }

    pub(super) fn push_death_events(&mut self, events: &[M3DeathVisualEvent]) {
        for &ev in events {
            if ev.death_kind == DEATH_VAPORIZE {
                continue;
            }
            if ev.is_gibbed {
                let already = self
                    .recent_gib_deaths
                    .iter()
                    .any(|g| g.tick == ev.tick && g.object_index == ev.object_index);
                if !already {
                    self.recent_gib_deaths.push(RecentGibDeath {
                        tick: ev.tick,
                        object_index: ev.object_index,
                        monster_index: ev.monster_index,
                        monster_tag: ev.monster_tag,
                        impact_origin: ev.impact_origin,
                        impact_speed: ev.impact_speed,
                        from_behind: ev.from_behind,
                        is_explode: ev.death_kind == DEATH_EXPLODE,
                        unit_pos_world: None,
                        unit_facing_dir_world: [1.0, 0.0, 0.0],
                    });
                }
                continue;
            }
            let already_pending = self.pending_deaths.iter().any(|p| {
                p.tick == ev.tick
                    && p.object_index == ev.object_index
                    && p.object_generation == ev.object_generation
            });
            if !already_pending {
                self.pending_deaths.push(ev);
            }
        }
    }

    pub(super) fn push_explosion_events(&mut self, events: &[M3ExplosionVisualEvent]) {
        for &ev in events {
            if ev.max_radius <= 0 || ev.strength <= 0 {
                continue;
            }
            if matches!(ev.damage_type, 2 | 3 | 6 | 10 | 11 | 12) {
                continue;
            }
            self.pending_explosions.push(ev);
        }
    }

    fn alloc_corpse_id(&mut self) -> CorpseId {
        let id = self.next_corpse_id;
        self.next_corpse_id = self.next_corpse_id.wrapping_add(1).max(1);
        id
    }

    fn alloc_visual_prop_id(&mut self) -> u64 {
        let id = self.next_visual_prop_id;
        self.next_visual_prop_id = self.next_visual_prop_id.wrapping_add(1).max(1);
        id
    }

    fn push_visual_prop(&mut self, spec: VisualPropSpawn) {
        while self.visual_props.len() >= MAX_VISUAL_PROPS {
            let evict_idx = self
                .visual_props
                .iter()
                .enumerate()
                .filter(|(_, vp)| vp.prop.is_sleeping())
                .min_by_key(|(_, vp)| vp.spawn_order)
                .map(|(idx, _)| idx)
                .or_else(|| {
                    self.visual_props
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, vp)| vp.spawn_order)
                        .map(|(idx, _)| idx)
                });
            if let Some(idx) = evict_idx {
                self.visual_props.swap_remove(idx);
            } else {
                break;
            }
        }
        let id = self.alloc_visual_prop_id();
        self.visual_props.push(VisualPropEntry {
            id,
            spawn_order: id,
            skmd_id: spec.skmd_id,
            req_part: spec.req_part,
            unit_tag: spec.unit_tag,
            team_colors: spec.team_colors,
            prop: spec.prop,
            contrail_lpgr: spec.contrail_lpgr,
            blood_mark: spec.blood_mark,
            stain_txst: spec.stain_txst,
            impact_stained: false,
        });
    }

    #[cfg(test)]
    pub(super) fn insert_test_gib_profile(
        &mut self,
        monster_tag: FourCC,
        gib_skmd: FourCC,
        burst_lpgr: Option<FourCC>,
        blood_mark: Option<[u8; 4]>,
        stain_txst: Option<FourCC>,
    ) {
        self.gib_profile_cache.insert(
            monster_tag,
            Some(CachedGibProfile {
                proj_tags: vec![gib_skmd],
                burst_lpgrs: burst_lpgr.into_iter().collect(),
                blood_marks: blood_mark.into_iter().collect(),
                stain_txsts: stain_txst.into_iter().collect(),
                parts: vec![CachedGibPart {
                    skmd_tag: gib_skmd,
                    count_min: 3,
                    count_delta: 0,
                    speed_min: 4.5,
                    speed_delta: 2.0,
                    contrail_lpgr: None,
                    blood_mark,
                    stain_txst,
                }],
            }),
        );
    }

    #[cfg(test)]
    pub(super) fn set_test_water_splash_lpgr(&mut self, lpgr_tag: FourCC) {
        self.water_splash_lpgrs = Some(vec![lpgr_tag]);
    }

    fn ensure_gib_profile(&mut self, archive: &TagArchive, monster_tag: FourCC) {
        if self.gib_profile_cache.contains_key(&monster_tag) {
            return;
        }
        let profile = parse_monster_gib_profile(archive, monster_tag);
        self.gib_profile_cache.insert(monster_tag, profile);
    }

    fn ensure_water_splash_lpgrs(&mut self, archive: &TagArchive, m3_mesh: &M3MeshTag) {
        if self.water_splash_lpgrs.is_some() {
            return;
        }
        let mut lpgrs = Vec::new();
        if let Some(media_id) = m3_mesh.media_tag
            && let Some(raw) = tag_data(archive, b"medi", media_id)
            && let Ok(medi) = MediaDefinition::from_bytes(media_id, &raw)
        {
            for pg_id in medi.projectile_groups.iter().take(6).flatten().copied() {
                if let Some(lpgr_id) = resolve_prgr_splash_lpgr(archive, pg_id)
                    && !lpgrs.contains(&lpgr_id)
                {
                    lpgrs.push(lpgr_id);
                }
            }
        }
        if lpgrs.is_empty()
            && let Some(weather_id) = m3_mesh.weather_tag
            && let Some(part_raw) = tag_data(archive, b"part", weather_id)
            && let Some(def) = crate::particles::ParticleDefinition::parse_m3(&part_raw)
            && let Some(splash_id) = def.splash_group
        {
            lpgrs.push(splash_id);
        }
        self.water_splash_lpgrs = Some(lpgrs);
    }

    fn emit_water_splash(
        &mut self,
        archive: &TagArchive,
        m3_mesh: &M3MeshTag,
        ev: WaterEntryEvent,
    ) {
        self.ensure_water_splash_lpgrs(archive, m3_mesh);
        let lpgr_tag = {
            let Some(tags) = self.water_splash_lpgrs.as_ref() else {
                return;
            };
            if tags.is_empty() {
                return;
            }
            let idx = if ev.downward_speed > 5.0 && tags.len() > 2 {
                2
            } else if ev.downward_speed > 2.5 && tags.len() > 1 {
                1
            } else {
                0
            };
            tags[idx]
        };

        let frame = self.frame_counter;
        self.recent_splashes
            .retain(|&(_, f)| frame.saturating_sub(f) <= SPLASH_DEDUPE_FRAMES);
        let duplicate = self.recent_splashes.iter().any(|&(p, _)| {
            let dx = p[0] - ev.pos_world[0];
            let dz = p[1] - ev.pos_world[2];
            dx * dx + dz * dz <= SPLASH_DEDUPE_RADIUS_SQ
        });
        if duplicate {
            return;
        }
        self.recent_splashes
            .push(([ev.pos_world[0], ev.pos_world[2]], frame));
        let seed = self.next_visual_seed;
        self.next_visual_seed = self.next_visual_seed.wrapping_add(1);
        self.pending_lpgrs.push(PendingVisualLpgr {
            world_pos: ev.pos_world,
            facing: (seed as u16).wrapping_mul(257),
            lpgr_tag,
            unit_tag: None,
            team_colors: None,
            seed,
        });
    }

    #[cfg(test)]
    pub(super) fn insert_test_skmd(
        &mut self,
        skmd_id: FourCC,
        parts: &[SkmdPart],
        skan: Option<SkanTag>,
    ) {
        let skan = skan.map(Arc::new);
        let cached_parts = parts
            .iter()
            .filter_map(|part| {
                let prepared = PreparedSkmdPart::from_part(part)?;
                let skan_bone_map: Arc<[Option<usize>]> = skan
                    .as_deref()
                    .map(|s| prepared.build_skan_bone_map(s))
                    .unwrap_or_default()
                    .into();
                let rig = RagdollRig::from_part(part).map(Arc::new);
                Some(CachedRagdollPart {
                    prepared: Arc::new(prepared),
                    skan_bone_map,
                    rig,
                    weight: part.permutation_weight(),
                })
            })
            .collect::<Vec<_>>();
        self.rig_cache.insert(
            skmd_id,
            (!cached_parts.is_empty()).then_some(CachedRagdollSkmd {
                skan,
                parts: cached_parts,
            }),
        );
    }

    fn ensure_cached_skmd(&mut self, archive: &TagArchive, skmd_id: FourCC) {
        if self.rig_cache.contains_key(&skmd_id) {
            return;
        }
        let loaded = tag_data(archive, b"skmd", skmd_id)
            .and_then(|raw| SkmdTag::from_bytes(&raw).ok())
            .and_then(|skmd| {
                let skan = skmd
                    .skan_tag
                    .and_then(|id| tag_data(archive, b"skan", id))
                    .and_then(|d| SkanTag::from_bytes(&d).ok())
                    .map(Arc::new);
                let mut parts = Vec::with_capacity(skmd.parts.len());
                for part in &skmd.parts {
                    let Some(prepared) = PreparedSkmdPart::from_part(part) else {
                        continue;
                    };
                    let skan_bone_map: Arc<[Option<usize>]> = skan
                        .as_deref()
                        .map(|s| prepared.build_skan_bone_map(s))
                        .unwrap_or_default()
                        .into();
                    let rig = RagdollRig::from_part(part).map(Arc::new);
                    parts.push(CachedRagdollPart {
                        prepared: Arc::new(prepared),
                        skan_bone_map,
                        rig,
                        weight: part.permutation_weight(),
                    });
                }
                (!parts.is_empty()).then_some(CachedRagdollSkmd { skan, parts })
            });
        self.rig_cache.insert(skmd_id, loaded);
    }

    fn evaluate_part_pose_into(
        cached: &CachedRagdollSkmd,
        part_idx: usize,
        pose: Option<SkanPoseBlend>,
        scratch_skan_world: &mut Vec<Mat4Cols>,
        out_bones: &mut Vec<Mat4Cols>,
    ) {
        let Some(part) = cached.parts.get(part_idx) else {
            out_bones.clear();
            return;
        };
        let pose_blend = pose.unwrap_or_else(|| SkanPoseBlend::integer(0, 0, true));
        part.prepared.evaluate_bones_zup_blended_into(
            cached.skan.as_deref(),
            Some(part.skan_bone_map.as_ref()),
            pose_blend,
            scratch_skan_world,
            out_bones,
        );
    }

    fn remove_entry_and_wake(&mut self, key: RagdollKey) {
        let Some(entry) = self.entries.remove(&key) else {
            return;
        };
        if entry.skelmodel_id != 0 && self.skelmodel_to_key.get(&entry.skelmodel_id) == Some(&key) {
            self.skelmodel_to_key.remove(&entry.skelmodel_id);
        }
        if let Some(mi) = entry.monster_index
            && self.monster_to_key.get(&mi) == Some(&key)
        {
            self.monster_to_key.remove(&mi);
        }
        let woken = self.corpse_grid.remove(entry.corpse_id);
        self.wake_corpse_ids(woken);
    }

    fn wake_corpse_ids(&mut self, mut queue: Vec<CorpseId>) {
        self.scratch_wake_seen.clear();
        while let Some(cid) = queue.pop() {
            if !self.scratch_wake_seen.insert(cid) {
                continue;
            }
            for entry in self.entries.values_mut() {
                if entry.corpse_id == cid {
                    if let RagdollPhase::Simulating { instance } = &mut entry.phase
                        && instance.is_sleeping()
                    {
                        let more = instance.wake(&mut self.corpse_grid, cid);
                        queue.extend(more);
                    }
                    break;
                }
            }
        }
    }

    fn take_pending_by_skelmodel(&mut self, skelmodel_id: u64) -> Option<M3DeathVisualEvent> {
        if skelmodel_id == 0 {
            return None;
        }
        let pos = self
            .pending_deaths
            .iter()
            .position(|ev| ev.skelmodel_id == skelmodel_id)?;
        Some(self.pending_deaths.swap_remove(pos))
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_entry(
        &mut self,
        archive: &TagArchive,
        mesh: &MeshTag,
        key: RagdollKey,
        skmd_id: FourCC,
        req_part: i16,
        part_seed: usize,
        pose: Option<SkanPoseBlend>,
        world_pos: [f32; 3],
        yaw: f32,
        pitch: f32,
        roll: f32,
        scale: f32,
        unit_tag: Option<FourCC>,
        team_colors: Option<([u8; 3], [u8; 3])>,
        attached_skmds: &[M3AttachedSkmdSnapshot],
        ev: M3DeathVisualEvent,
    ) {
        self.ensure_cached_skmd(archive, skmd_id);
        let Some(cached) = self.rig_cache.get(&skmd_id).and_then(Option::as_ref) else {
            return;
        };
        let part_idx = cached.pick_part_index(req_part, part_seed);
        let Some(rig) = cached.parts.get(part_idx).and_then(|p| p.rig.as_deref()) else {
            return;
        };
        let parent_part_scale = rig.part_scale;

        Self::evaluate_part_pose_into(
            cached,
            part_idx,
            pose,
            &mut self.scratch_skan_world,
            &mut self.scratch_bones,
        );
        let model_matrix = m3_model_matrix_ypr(world_pos, yaw, pitch, roll, scale);
        let impact_origin_world = Some(m3_fixed_to_world(
            mesh,
            ev.impact_origin[0],
            ev.impact_origin[1],
            ev.impact_origin[2],
        ));
        let impulse = DeathImpulseParams {
            unit_pos_world: world_pos,
            unit_facing_dir_world: [-yaw.cos(), 0.0, yaw.sin()],
            impact_origin_world,
            impact_speed: ev.impact_speed as f32,
            from_behind: ev.from_behind,
            is_explode: ev.death_kind == DEATH_EXPLODE,
            object_index: ev.object_index as u32,
            death_tick: ev.tick,
        };
        let instance = RagdollInstance::spawn(rig, &self.scratch_bones, model_matrix, &impulse);

        struct DetachedAttachmentSpec {
            skmd_id: FourCC,
            req_part: i16,
            pos: [f32; 3],
            vel: [f32; 3],
            rot: [f32; 4],
        }
        let mut detached_specs: Vec<DetachedAttachmentSpec> = Vec::new();
        if !attached_skmds.is_empty() {
            for att in attached_skmds {
                let bone_idx = usize::from(att.bone_slot);
                if let Some((pos, rot)) = instance.bone_world_transform(rig, bone_idx) {
                    let vel = instance.bone_velocity_world(rig, bone_idx);
                    detached_specs.push(DetachedAttachmentSpec {
                        skmd_id: att.skmd_tag,
                        req_part: att.skmd_part as i16,
                        pos,
                        vel,
                        rot,
                    });
                }
            }
        } else {
            for att in &rig.attachments {
                if let Some(child_skmd) = att.skmd_tag
                    && let Some((pos, rot)) = instance.bone_world_transform(rig, att.bone_index)
                {
                    let vel = instance.bone_velocity_world(rig, att.bone_index);
                    detached_specs.push(DetachedAttachmentSpec {
                        skmd_id: child_skmd,
                        req_part: -1,
                        pos,
                        vel,
                        rot,
                    });
                }
            }
        }

        for (att_idx, spec) in detached_specs.into_iter().enumerate() {
            let child_skmd = spec.skmd_id;
            let child_req_part = spec.req_part;
            let b_pos = spec.pos;
            let b_vel = spec.vel;
            let b_rot = spec.rot;
            self.ensure_cached_skmd(archive, child_skmd);
            let child_part_scale = self
                .rig_cache
                .get(&child_skmd)
                .and_then(Option::as_ref)
                .and_then(|c| {
                    let pi = c.pick_part_index(child_req_part, part_seed.wrapping_add(att_idx));
                    c.parts.get(pi).map(|p| p.prepared.part_scale())
                })
                .unwrap_or(parent_part_scale);
            let rel_scale = if child_part_scale > 1e-6 {
                parent_part_scale / child_part_scale
            } else {
                parent_part_scale
            };
            let prop_scale = scale * rel_scale;
            let prop = DetachedProp::spawn_from_attachment(
                b_pos,
                b_vel,
                b_rot,
                prop_scale,
                ev.object_index as u32,
                ev.tick,
                att_idx as u32,
            );
            self.push_visual_prop(VisualPropSpawn {
                skmd_id: child_skmd,
                req_part: child_req_part,
                unit_tag,
                team_colors,
                prop,
                contrail_lpgr: None,
                blood_mark: None,
                stain_txst: None,
            });
        }

        if self.entries.contains_key(&key) {
            self.remove_entry_and_wake(key);
        }
        let corpse_id = self.alloc_corpse_id();
        self.entries.insert(
            key,
            RagdollEntry {
                corpse_id,
                object_index: ev.object_index,
                skelmodel_id: ev.skelmodel_id,
                monster_index: None,
                monster_tag: ev.monster_tag,
                unit_tag,
                team_colors,
                skmd_id,
                primary_part_idx: part_idx,
                death_tick: ev.tick,
                spawn_model_matrix: model_matrix,
                phase: RagdollPhase::Simulating {
                    instance: Box::new(instance),
                },
                last_seen_frame: self.frame_counter,
                remaps: HashMap::new(),
            },
        );
        if ev.skelmodel_id != 0 {
            self.skelmodel_to_key.insert(ev.skelmodel_id, key);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn sync_and_step(
        &mut self,
        archive: &TagArchive,
        m3_mesh: &M3MeshTag,
        snapshot: &M3SimSnapshot,
        prev_snapshot: Option<&M3SimSnapshot>,
        alpha: f32,
        sim_dt: f32,
    ) {
        self.sync_and_step_source(
            archive,
            m3_mesh,
            RagdollSimSource::Snapshot {
                snapshot,
                prev_snapshot,
                alpha,
            },
            sim_dt,
        );
    }

    pub(super) fn sync_and_step_from_sim(
        &mut self,
        archive: &TagArchive,
        m3_mesh: &M3MeshTag,
        sim: &M3Sim,
        sim_dt: f32,
    ) {
        self.sync_and_step_source(archive, m3_mesh, RagdollSimSource::LiveSim(sim), sim_dt);
    }

    fn sync_and_step_source(
        &mut self,
        archive: &TagArchive,
        m3_mesh: &M3MeshTag,
        source: RagdollSimSource<'_>,
        sim_dt: f32,
    ) {
        let mesh = &m3_mesh.mesh;
        let tick = source.tick();
        if self.last_sim_tick.is_some_and(|prev| tick < prev) {
            self.clear();
        }
        self.last_sim_tick = Some(tick);
        self.frame_counter = self.frame_counter.wrapping_add(1);
        let frame = self.frame_counter;

        let needs_reconcile = self.last_synced_tick != Some(tick)
            || !self.pending_deaths.is_empty()
            || !self.recent_gib_deaths.is_empty()
            || !self.pending_explosions.is_empty();

        if needs_reconcile {
            #[cfg(test)]
            {
                self.reconcile_count = self.reconcile_count.wrapping_add(1);
            }
            self.reconcile_tables(archive, mesh, source, frame);
            self.last_synced_tick = Some(tick);
        }

        if !sim_dt.is_finite() || sim_dt <= 0.0 {
            self.last_frame_dt = 0.0;
            self.update_stats(0.0);
            return;
        }

        let dt = sim_dt.clamp(0.0, MAX_SIM_DT_PER_FRAME);
        self.last_frame_dt = dt;
        let step_start = Instant::now();

        let mut finished_reanims = std::mem::take(&mut self.scratch_finished_reanims);
        finished_reanims.clear();
        for (&key, entry) in self.entries.iter_mut() {
            if let RagdollPhase::Reanimating { elapsed, .. } = &mut entry.phase {
                *elapsed += dt;
                if *elapsed >= REANIMATION_BLEND_DURATION {
                    finished_reanims.push(key);
                }
            }
        }
        for &key in &finished_reanims {
            self.remove_entry_and_wake(key);
        }
        finished_reanims.clear();
        self.scratch_finished_reanims = finished_reanims;

        let any_active_ragdoll = self.entries.values().any(|e| {
            matches!(&e.phase, RagdollPhase::Simulating { instance } if !instance.is_sleeping())
        });
        let any_active_prop = self.visual_props.iter().any(|vp| !vp.prop.is_sleeping());
        let any_active_sim_gib = self
            .sim_gib_tracks
            .values()
            .any(|t| t.tumbler.as_ref().is_some_and(|p| !p.is_sleeping()));
        if !any_active_ragdoll && !any_active_prop && !any_active_sim_gib {
            self.accumulator = 0.0;
            self.update_stats(0.0);
            return;
        }

        self.accumulator += dt;
        let mut steps = 0usize;
        let mut water_entries = std::mem::take(&mut self.scratch_water_entries);
        water_entries.clear();
        let mut landing_blood = std::mem::take(&mut self.scratch_landing_blood);
        landing_blood.clear();
        let mut landing_stains = std::mem::take(&mut self.scratch_landing_stains);
        landing_stains.clear();

        if self.accumulator >= RAGDOLL_FIXED_DT {
            if any_active_ragdoll {
                self.collect_active_anim_targets(archive, source);
            } else {
                self.scratch_anim_targets.clear();
            }
            let terrain = M3TerrainQuery::new(mesh);

            let mut active_keys = std::mem::take(&mut self.scratch_active_keys);
            active_keys.clear();
            for (&k, e) in &self.entries {
                if matches!(&e.phase, RagdollPhase::Simulating { instance } if !instance.is_sleeping())
                {
                    active_keys.push(k);
                }
            }
            active_keys.sort_unstable();

            let mut extracted = std::mem::take(&mut self.scratch_extracted);
            extracted.clear();
            for &k in &active_keys {
                if let Some(entry) = self.entries.remove(&k) {
                    extracted.push((k, entry));
                }
            }
            active_keys.clear();
            self.scratch_active_keys = active_keys;

            let rig_cache = &self.rig_cache;
            let anim_targets = &self.scratch_anim_targets;
            let config = &self.config;
            let corpse_grid = &mut self.corpse_grid;
            let visual_props = &mut self.visual_props;
            let sim_gib_tracks = &mut self.sim_gib_tracks;

            let mut items: Vec<ActiveRagdollItem<'_>> = Vec::with_capacity(extracted.len());
            for (k, entry) in extracted.iter_mut() {
                let RagdollPhase::Simulating { instance } = &mut entry.phase else {
                    continue;
                };
                if instance.is_sleeping() {
                    continue;
                }
                let Some(rig) = rig_cache
                    .get(&entry.skmd_id)
                    .and_then(Option::as_ref)
                    .and_then(|c| c.parts.get(entry.primary_part_idx))
                    .and_then(|p| p.rig.as_deref())
                else {
                    continue;
                };
                let anim_target = anim_targets.get(k).map(Vec::as_slice);
                items.push(ActiveRagdollItem {
                    corpse_id: entry.corpse_id,
                    rig,
                    instance,
                    anim_target_bones_zup: anim_target,
                });
            }

            while self.accumulator >= RAGDOLL_FIXED_DT && steps < MAX_FIXED_STEPS_PER_FRAME {
                self.accumulator -= RAGDOLL_FIXED_DT;
                steps += 1;

                if !items.is_empty() {
                    step_active_ragdolls_fixed(&mut items, &terrain, corpse_grid, config);
                    for item in &mut items {
                        water_entries.extend(item.instance.drain_water_entries());
                    }
                    items.retain(|item| !item.instance.is_sleeping());
                }
                for vp in visual_props.iter_mut() {
                    if vp.prop.is_sleeping() {
                        continue;
                    }
                    if let Some(w_ev) = vp.prop.step_fixed(&terrain, config) {
                        water_entries.push(w_ev);
                    }
                    if !vp.impact_stained && vp.prop.touched_ground() {
                        vp.impact_stained = true;
                        let fixed = lpgr_world_to_fixed(mesh, vp.prop.pos);
                        if let Some(mark) = vp.blood_mark {
                            landing_blood.push(M3BloodMark {
                                tick,
                                x: fixed[0],
                                y: fixed[1],
                                r: mark[0],
                                g: mark[1],
                                b: mark[2],
                                intensity: mark[3],
                            });
                        }
                        if let Some(txst_tag) = vp.stain_txst {
                            landing_stains.push(M3GroundStain {
                                tick,
                                x: fixed[0],
                                y: fixed[1],
                                txst_tag,
                            });
                        }
                    }
                }
                for track in sim_gib_tracks.values_mut() {
                    if let Some(tumbler) = track.tumbler.as_mut()
                        && !tumbler.is_sleeping()
                        && let Some(w_ev) = tumbler.step_fixed(&terrain, config)
                    {
                        water_entries.push(w_ev);
                    }
                }
            }
            drop(items);
            for (k, entry) in extracted.drain(..) {
                self.entries.insert(k, entry);
            }
            self.scratch_extracted = extracted;
            if steps >= MAX_FIXED_STEPS_PER_FRAME {
                self.accumulator = self.accumulator.min(RAGDOLL_FIXED_DT);
            }
        }

        self.pending_blood_marks.append(&mut landing_blood);
        self.scratch_landing_blood = landing_blood;
        self.pending_ground_stains.append(&mut landing_stains);
        self.scratch_landing_stains = landing_stains;
        for w_ev in water_entries.drain(..) {
            self.emit_water_splash(archive, m3_mesh, w_ev);
        }
        self.scratch_water_entries = water_entries;

        let elapsed_ms = if steps > 0 {
            step_start.elapsed().as_secs_f64() * 1000.0
        } else {
            0.0
        };
        self.update_stats(elapsed_ms);
    }

    fn reconcile_tables(
        &mut self,
        archive: &TagArchive,
        mesh: &MeshTag,
        source: RagdollSimSource<'_>,
        frame: u64,
    ) {
        let tick = source.tick();
        let mut proj_keys = std::mem::take(&mut self.scratch_proj_keys);
        proj_keys.clear();

        match source {
            RagdollSimSource::Snapshot {
                snapshot,
                prev_snapshot,
                alpha,
            } => {
                let interp_prev = if alpha < 0.9999 { prev_snapshot } else { None };
                for p in &snapshot.projectiles {
                    proj_keys.insert((p.object_index, p.object_generation));
                }

                for (proj_idx, p) in snapshot.projectiles.iter().enumerate() {
                    let key: RagdollKey = (p.object_index, p.object_generation);
                    if let Some(entry) = self.entries.get_mut(&key) {
                        entry.last_seen_frame = frame;
                        continue;
                    }
                    if p.skelmodel_id != 0
                        && let Some(&old_key) = self.skelmodel_to_key.get(&p.skelmodel_id)
                        && old_key != key
                        && !proj_keys.contains(&old_key)
                        && let Some(mut entry) = self.entries.remove(&old_key)
                    {
                        // Myth III corpse projectiles rotate object slots across dud-respawn cycles
                        // while keeping the inherited skelmodel_id constant.
                        entry.last_seen_frame = frame;
                        self.skelmodel_to_key.insert(p.skelmodel_id, key);
                        if let Some(mi) = entry.monster_index {
                            self.monster_to_key.insert(mi, key);
                        }
                        self.entries.insert(key, entry);
                        continue;
                    }
                    if p.skelmodel_id != 0
                        && let Some(skmd_id) = p.skmd_tag
                        && let Some(ev) = self.take_pending_by_skelmodel(p.skelmodel_id)
                    {
                        let prev_p = interp_prev.and_then(|ps| {
                            ps.projectiles.iter().find(|pp| {
                                pp.object_index == p.object_index
                                    && pp.object_generation == p.object_generation
                                    && pp.proj_tag == p.proj_tag
                            })
                        });
                        let xform = interpolate_projectile_transform(mesh, prev_p, p, alpha);
                        let scale = if p.scale > 0 {
                            f32::from(p.scale) / 256.0
                        } else {
                            1.0
                        };
                        let seed = if p.skelmodel_id != 0 {
                            p.skelmodel_id as usize
                        } else {
                            proj_idx
                        };
                        let pose = self.build_proj_pose(archive, skmd_id, prev_p, p, alpha);
                        self.spawn_entry(
                            archive,
                            mesh,
                            key,
                            skmd_id,
                            p.skmd_part as i16,
                            seed,
                            pose,
                            xform.pos,
                            xform.yaw,
                            xform.pitch,
                            xform.roll,
                            scale,
                            p.unit_tag,
                            p.team_colors,
                            &p.attached_skmds,
                            ev,
                        );
                    }
                }

                if !self.entries.is_empty() {
                    for m in &snapshot.monsters {
                        if !m.alive {
                            continue;
                        }
                        let existing_key = self
                            .monster_to_key
                            .get(&m.monster_index)
                            .copied()
                            .or_else(|| {
                                (m.skelmodel_id != 0)
                                    .then(|| self.skelmodel_to_key.get(&m.skelmodel_id).copied())
                                    .flatten()
                            });

                        if let Some(key) = existing_key {
                            let is_gibbed = matches!(
                                self.entries.get(&key).map(|e| &e.phase),
                                Some(RagdollPhase::VisuallyGibbed)
                            );
                            if is_gibbed {
                                self.remove_entry_and_wake(key);
                                continue;
                            }
                            let prev_m = interp_prev.and_then(|ps| {
                                ps.monsters.get(m.monster_index).filter(|pm| {
                                    pm.monster_id == m.monster_id
                                        && pm.object_index == m.object_index
                                })
                            });
                            let (world_pos, yaw) =
                                interpolate_monster_transform(mesh, prev_m, m, alpha);
                            let scale = if m.scale > 0 {
                                f32::from(m.scale) / 256.0
                            } else {
                                1.0
                            };
                            self.reanimate_entry_for_live_monster(
                                key,
                                m.monster_index,
                                world_pos,
                                yaw,
                                scale,
                                frame,
                            );
                        }
                    }
                }
            }
            RagdollSimSource::LiveSim(sim) => {
                for_each_live_sim_projectile(sim, |_, object_index, _, _, _, _, _, _| {
                    let obj = &sim.objects[object_index];
                    proj_keys.insert((object_index, obj.generation));
                });

                for_each_live_sim_projectile(
                    sim,
                    |proj_idx, object_index, _, owner_monster, visual_owner, _, _, _| {
                        let obj = &sim.objects[object_index];
                        let key: RagdollKey = (object_index, obj.generation);
                        if let Some(entry) = self.entries.get_mut(&key) {
                            entry.last_seen_frame = frame;
                            return;
                        }
                        if obj.skelmodel_id != 0
                            && let Some(&old_key) = self.skelmodel_to_key.get(&obj.skelmodel_id)
                            && old_key != key
                            && !proj_keys.contains(&old_key)
                            && let Some(mut entry) = self.entries.remove(&old_key)
                        {
                            entry.last_seen_frame = frame;
                            self.skelmodel_to_key.insert(obj.skelmodel_id, key);
                            if let Some(mi) = entry.monster_index {
                                self.monster_to_key.insert(mi, key);
                            }
                            self.entries.insert(key, entry);
                            return;
                        }
                        if obj.skelmodel_id != 0
                            && let Some(skmd_id) = obj.skmd_tag
                            && let Some(ev) = self.take_pending_by_skelmodel(obj.skelmodel_id)
                        {
                            let pos = m3_fixed_to_world(mesh, obj.x, obj.y, obj.z);
                            let yaw = (f32::from(obj.facing) / 65536.0) * std::f32::consts::TAU;
                            let pitch = (f32::from(obj.pitch) / 65536.0) * std::f32::consts::TAU;
                            let roll = (f32::from(obj.roll) / 65536.0) * std::f32::consts::TAU;
                            let scale = if obj.scale > 0 {
                                f32::from(obj.scale) / 256.0
                            } else {
                                1.0
                            };
                            let seed = if obj.skelmodel_id != 0 {
                                obj.skelmodel_id as usize
                            } else {
                                proj_idx
                            };
                            let pose = self.build_live_obj_pose(archive, skmd_id, obj);
                            let unit_tag =
                                live_sim_proj_unit_tag(sim, obj, owner_monster, visual_owner);
                            let team_colors = sim.projectile_team_color_override(
                                obj,
                                owner_monster,
                                visual_owner,
                            );
                            let mut attached = std::mem::take(&mut self.scratch_attached_skmds);
                            attached.clear();
                            attached.extend(obj.attached_skmds.iter().map(|a| {
                                M3AttachedSkmdSnapshot {
                                    bone_slot: a.bone_slot,
                                    skmd_tag: a.skmd_tag,
                                    skmd_part: a.skmd_part,
                                }
                            }));
                            self.spawn_entry(
                                archive,
                                mesh,
                                key,
                                skmd_id,
                                obj.skmd_part as i16,
                                seed,
                                pose,
                                pos,
                                yaw,
                                pitch,
                                roll,
                                scale,
                                unit_tag,
                                team_colors,
                                &attached,
                                ev,
                            );
                            attached.clear();
                            self.scratch_attached_skmds = attached;
                        }
                    },
                );

                if !self.entries.is_empty() {
                    for (monster_index, m) in sim.monsters.iter().enumerate() {
                        if !m.alive {
                            continue;
                        }
                        let obj = &sim.objects[m.object_index];
                        let existing_key = self
                            .monster_to_key
                            .get(&monster_index)
                            .copied()
                            .or_else(|| {
                                (obj.skelmodel_id != 0)
                                    .then(|| self.skelmodel_to_key.get(&obj.skelmodel_id).copied())
                                    .flatten()
                            });

                        if let Some(key) = existing_key {
                            let is_gibbed = matches!(
                                self.entries.get(&key).map(|e| &e.phase),
                                Some(RagdollPhase::VisuallyGibbed)
                            );
                            if is_gibbed {
                                self.remove_entry_and_wake(key);
                                continue;
                            }
                            let world_pos = m3_fixed_to_world(mesh, obj.x, obj.y, obj.z);
                            let yaw = (f32::from(obj.facing) / 65536.0) * std::f32::consts::TAU;
                            let scale = if obj.scale > 0 {
                                f32::from(obj.scale) / 256.0
                            } else {
                                1.0
                            };
                            self.reanimate_entry_for_live_monster(
                                key,
                                monster_index,
                                world_pos,
                                yaw,
                                scale,
                                frame,
                            );
                        }
                    }
                }
            }
        }

        self.pending_deaths
            .retain(|ev| tick.saturating_sub(ev.tick) <= MAX_PENDING_DEATH_AGE_TICKS);

        self.launch_sim_gib_tumblers(archive, mesh, source, frame);
        self.recent_gib_deaths
            .retain(|ev| tick.saturating_sub(ev.tick) <= 2);

        std::mem::swap(&mut self.seen_sim_projectiles, &mut proj_keys);
        proj_keys.clear();
        self.scratch_proj_keys = proj_keys;

        let mut stale_keys = std::mem::take(&mut self.scratch_stale_keys);
        stale_keys.clear();
        for (&k, e) in &self.entries {
            if e.last_seen_frame != frame {
                stale_keys.push(k);
            }
        }
        for &key in &stale_keys {
            self.remove_entry_and_wake(key);
        }
        stale_keys.clear();
        self.scratch_stale_keys = stale_keys;

        let seen = &self.seen_sim_projectiles;
        self.sim_gib_tracks.retain(|k, _| seen.contains(k));

        self.process_pending_explosions(archive, mesh, tick);
    }

    fn reanimate_entry_for_live_monster(
        &mut self,
        key: RagdollKey,
        monster_index: usize,
        world_pos: [f32; 3],
        yaw: f32,
        scale: f32,
        frame: u64,
    ) {
        let live_matrix = m3_model_matrix_ypr(world_pos, yaw, 0.0, 0.0, scale);
        let mut woken_neighbors = Vec::new();
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.last_seen_frame = frame;
            entry.monster_index = Some(monster_index);
            self.monster_to_key.insert(monster_index, key);
            if let RagdollPhase::Simulating { instance } = &entry.phase {
                let start_bones = self
                    .rig_cache
                    .get(&entry.skmd_id)
                    .and_then(Option::as_ref)
                    .and_then(|c| c.parts.get(entry.primary_part_idx))
                    .and_then(|p| p.rig.as_deref())
                    .map(|rig| rebase_ragdoll_bones_to_matrix(instance, rig, live_matrix))
                    .unwrap_or_else(|| instance.cached_bones_zup().to_vec());
                woken_neighbors = self.corpse_grid.remove(entry.corpse_id);
                entry.spawn_model_matrix = live_matrix;
                entry.phase = RagdollPhase::Reanimating {
                    start_bones_zup: start_bones,
                    elapsed: 0.0,
                };
            }
        }
        if !woken_neighbors.is_empty() {
            self.wake_corpse_ids(woken_neighbors);
        }
    }

    fn update_stats(&mut self, step_ms: f64) {
        let mut active_count = 0usize;
        let mut sleeping_count = 0usize;
        #[cfg(test)]
        let mut reanimating_count = 0usize;
        #[cfg(test)]
        let mut visually_gibbed_count = 0usize;
        for entry in self.entries.values() {
            match &entry.phase {
                RagdollPhase::Simulating { instance } => {
                    if instance.is_sleeping() {
                        sleeping_count += 1;
                    } else {
                        active_count += 1;
                    }
                }
                RagdollPhase::Reanimating { .. } => {
                    #[cfg(test)]
                    {
                        reanimating_count += 1;
                    }
                }
                RagdollPhase::VisuallyGibbed => {
                    #[cfg(test)]
                    {
                        visually_gibbed_count += 1;
                    }
                }
            }
        }
        self.last_stats = RagdollStepStats {
            step_ms,
            active_count,
            sleeping_count,
            #[cfg(test)]
            reanimating_count,
            #[cfg(test)]
            visually_gibbed_count,
        };
    }

    fn collect_active_anim_targets(&mut self, archive: &TagArchive, source: RagdollSimSource<'_>) {
        self.scratch_anim_targets.clear();
        let mut need_keys = std::mem::take(&mut self.scratch_anim_need_keys);
        need_keys.clear();
        for (&k, e) in &self.entries {
            if let RagdollPhase::Simulating { instance } = &e.phase
                && !instance.is_sleeping()
                && instance.elapsed() < self.config.active_blend_duration
            {
                need_keys.push((k, e.skmd_id, e.primary_part_idx));
            }
        }

        for &(key, skmd_id, part_idx) in &need_keys {
            let pose = match source {
                RagdollSimSource::Snapshot {
                    snapshot,
                    prev_snapshot,
                    alpha,
                } => {
                    let interp_prev = if alpha < 0.9999 { prev_snapshot } else { None };
                    snapshot
                        .projectiles
                        .iter()
                        .find(|p| (p.object_index, p.object_generation) == key)
                        .and_then(|p| {
                            let prev_p = interp_prev.and_then(|ps| {
                                ps.projectiles.iter().find(|pp| {
                                    pp.object_index == p.object_index
                                        && pp.object_generation == p.object_generation
                                        && pp.proj_tag == p.proj_tag
                                })
                            });
                            self.build_proj_pose(archive, skmd_id, prev_p, p, alpha)
                        })
                }
                RagdollSimSource::LiveSim(sim) => sim
                    .objects
                    .get(key.0)
                    .filter(|obj| obj.generation == key.1)
                    .and_then(|obj| self.build_live_obj_pose(archive, skmd_id, obj)),
            };
            let Some(pose) = pose else {
                continue;
            };
            if let Some(cached) = self.rig_cache.get(&skmd_id).and_then(Option::as_ref) {
                let mut bones = Vec::new();
                Self::evaluate_part_pose_into(
                    cached,
                    part_idx,
                    Some(pose),
                    &mut self.scratch_skan_world,
                    &mut bones,
                );
                if !bones.is_empty() {
                    self.scratch_anim_targets.insert(key, bones);
                }
            }
        }
        need_keys.clear();
        self.scratch_anim_need_keys = need_keys;
    }

    fn build_live_obj_pose(
        &mut self,
        archive: &TagArchive,
        skmd_id: FourCC,
        obj: &M3Object,
    ) -> Option<SkanPoseBlend> {
        let (
            anim_index,
            frame_index,
            frame_frac,
            prev_anim,
            prev_frame,
            blend_weight,
            anim_clamped,
        ) = live_sim_proj_anim(obj);
        let cur_anim = anim_index?;
        self.ensure_cached_skmd(archive, skmd_id);
        let frame_count = self
            .rig_cache
            .get(&skmd_id)
            .and_then(Option::as_ref)
            .and_then(|c| c.skan.as_deref())
            .map_or(1, |s| skan_animation_frame_count(s, usize::from(cur_anim)));
        Some(interpolate_skan_pose(
            None,
            frame_index,
            frame_frac,
            None,
            blend_weight,
            cur_anim,
            frame_index,
            frame_frac,
            prev_anim,
            prev_frame,
            blend_weight,
            anim_clamped,
            frame_count,
            1.0,
        ))
    }

    fn build_proj_pose(
        &mut self,
        archive: &TagArchive,
        skmd_id: FourCC,
        prev_p: Option<&M3ProjectileSnapshot>,
        p: &M3ProjectileSnapshot,
        alpha: f32,
    ) -> Option<SkanPoseBlend> {
        let cur_anim = p.anim_index?;
        self.ensure_cached_skmd(archive, skmd_id);
        let frame_count = self
            .rig_cache
            .get(&skmd_id)
            .and_then(Option::as_ref)
            .and_then(|c| c.skan.as_deref())
            .map_or(1, |s| skan_animation_frame_count(s, usize::from(cur_anim)));
        Some(interpolate_skan_pose(
            prev_p.and_then(|pp| pp.anim_index),
            prev_p.map_or(p.frame_index, |pp| pp.frame_index),
            prev_p.map_or(p.frame_frac, |pp| pp.frame_frac),
            prev_p.and_then(|pp| pp.prev_anim),
            prev_p.map_or(p.blend_weight, |pp| pp.blend_weight),
            cur_anim,
            p.frame_index,
            p.frame_frac,
            p.prev_anim,
            p.prev_frame,
            p.blend_weight,
            p.anim_clamped,
            frame_count,
            alpha,
        ))
    }

    pub(super) fn resolve_projectile_bones(
        &mut self,
        key: RagdollKey,
        part_skmd_id: FourCC,
        part_idx: usize,
        part_prepared: &PreparedSkmdPart,
        out_bones: &mut Vec<Mat4Cols>,
    ) -> RagdollResolve {
        self.resolve_entry_bones(key, part_skmd_id, part_idx, part_prepared, None, out_bones)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn resolve_monster_bones<F>(
        &mut self,
        monster_index: usize,
        skelmodel_id: u64,
        part_skmd_id: FourCC,
        part_idx: usize,
        part_prepared: &PreparedSkmdPart,
        eval_live_bones: F,
        out_bones: &mut Vec<Mat4Cols>,
    ) -> RagdollResolve
    where
        F: FnOnce(&mut Vec<Mat4Cols>),
    {
        let Some(key) = self
            .monster_to_key
            .get(&monster_index)
            .copied()
            .or_else(|| {
                (skelmodel_id != 0)
                    .then(|| self.skelmodel_to_key.get(&skelmodel_id).copied())
                    .flatten()
            })
        else {
            return RagdollResolve::Unmanaged;
        };
        let needs_live = matches!(
            self.entries.get(&key).map(|e| &e.phase),
            Some(RagdollPhase::Reanimating { .. })
        );
        if needs_live {
            self.scratch_live_bones.clear();
            eval_live_bones(&mut self.scratch_live_bones);
            let live = std::mem::take(&mut self.scratch_live_bones);
            let res = self.resolve_entry_bones(
                key,
                part_skmd_id,
                part_idx,
                part_prepared,
                Some(&live),
                out_bones,
            );
            self.scratch_live_bones = live;
            res
        } else {
            self.resolve_entry_bones(key, part_skmd_id, part_idx, part_prepared, None, out_bones)
        }
    }

    pub(super) fn resolve_entry_bones(
        &mut self,
        key: RagdollKey,
        part_skmd_id: FourCC,
        part_idx: usize,
        part_prepared: &PreparedSkmdPart,
        live_bones_zup: Option<&[Mat4Cols]>,
        out_bones: &mut Vec<Mat4Cols>,
    ) -> RagdollResolve {
        if self.entries.is_empty() {
            return RagdollResolve::Unmanaged;
        }
        let Some(entry) = self.entries.get_mut(&key) else {
            return RagdollResolve::Unmanaged;
        };
        let is_primary = entry.skmd_id == part_skmd_id && entry.primary_part_idx == part_idx;
        let primary_bone_names = self
            .rig_cache
            .get(&entry.skmd_id)
            .and_then(Option::as_ref)
            .and_then(|c| c.parts.get(entry.primary_part_idx))
            .and_then(|p| p.rig.as_deref())
            .map(|rig| rig.bone_names.as_slice());

        match &entry.phase {
            RagdollPhase::VisuallyGibbed => RagdollResolve::Hidden,
            RagdollPhase::Simulating { instance } => {
                let primary_bones = instance.cached_bones_zup();
                if is_primary {
                    out_bones.clear();
                    out_bones.extend_from_slice(primary_bones);
                } else {
                    let Some(names) = primary_bone_names else {
                        return RagdollResolve::Unmanaged;
                    };
                    let remap = entry
                        .remaps
                        .entry((part_skmd_id, part_idx))
                        .or_insert_with(|| build_ragdoll_bone_remap(names, part_prepared));
                    remap_bones_zup_into(primary_bones, part_prepared, remap, out_bones);
                }
                RagdollResolve::Pose {
                    matrix_override: Some(entry.spawn_model_matrix),
                    suppress_attachments: true,
                }
            }
            RagdollPhase::Reanimating {
                start_bones_zup,
                elapsed,
            } => {
                let Some(live_bones) = live_bones_zup else {
                    return RagdollResolve::Unmanaged;
                };
                let t = (*elapsed / REANIMATION_BLEND_DURATION).clamp(0.0, 1.0);
                if is_primary {
                    blend_bones_zup_into(start_bones_zup, live_bones, t, out_bones);
                } else {
                    let Some(names) = primary_bone_names else {
                        return RagdollResolve::Unmanaged;
                    };
                    let remap = entry
                        .remaps
                        .entry((part_skmd_id, part_idx))
                        .or_insert_with(|| build_ragdoll_bone_remap(names, part_prepared));
                    remap_bones_zup_into(
                        start_bones_zup,
                        part_prepared,
                        remap,
                        &mut self.scratch_bones,
                    );
                    blend_bones_zup_into(&self.scratch_bones, live_bones, t, out_bones);
                }
                RagdollResolve::Pose {
                    matrix_override: None,
                    suppress_attachments: false,
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "ragdoll_tests.rs"]
mod tests;
