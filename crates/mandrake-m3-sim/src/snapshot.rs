use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use mandrake_common::FourCC;

use crate::M3Sim;
use crate::monsters::MONS_FLAG_INACTIVE;
use crate::physics::{OBJ_FLAG_FLOATS, OBJ_FLAG_INACTIVE, OBJ_FLAG_SUBMERGED, distance_3d};
use crate::projectiles::{
    M3BloodMark, M3GroundStain, M3LightningState, M3LpgrSpawnEvent, M3SpriteContrailEvent,
};
use crate::setup::{AttachedSkmd, AttachedSkmdParts, M3Object};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum M3GameOutcomeKind {
    Victory,
    Defeat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3GameOutcome {
    pub kind: M3GameOutcomeKind,
    pub end_tick: u32,
    pub failed_objective: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3SoundEvent {
    pub tick: u32,
    pub sound_tag: FourCC,
    pub position: Option<[i32; 3]>,
}

pub struct M3SoundSink<'a> {
    pub tick: u32,
    pub events: &'a mut Vec<M3SoundEvent>,
}

impl M3SoundSink<'_> {
    pub fn emit(&mut self, sound_tag: FourCC, position: Option<[i32; 3]>) {
        self.events.push(M3SoundEvent {
            tick: self.tick,
            sound_tag,
            position,
        });
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3NarrationEvent {
    pub tick: u32,
    pub sound_tag: FourCC,
    pub subtitle: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct M3FadeState {
    pub color: [f32; 3],
    pub alpha: f32,
    pub fade_in_ticks: i32,
    pub fade_out_ticks: i32,
    pub start_tick: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3CameraHint {
    pub tick: u32,
    pub dest: [i32; 2],
    pub facing: u16,
    pub zoom: Option<i32>,
    pub duration_fixed: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum M3CameraTarget {
    Point {
        dest: Option<[i32; 2]>,
        facing: Option<u16>,
        zoom: Option<i32>,
    },
    RestoreSaved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3CameraMove {
    pub target: M3CameraTarget,
    pub save_current: bool,
    pub linear_speed: Option<i32>,
    pub angular_speed: Option<i32>,
    pub zoom_speed: Option<i32>,
    pub max_time_fixed: Option<i32>,
    pub move_time_fixed: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3CameraShake {
    pub intensity: i32,
    pub duration_ticks: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3CameraAction {
    pub seq: u32,
    pub tick: u32,
    pub control_flags: u16,
    pub keep_control: Option<bool>,
    pub movement: Option<M3CameraMove>,
    pub shake: Option<M3CameraShake>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3AttachedSkmdSnapshot {
    pub bone_slot: u16,
    pub skmd_tag: FourCC,
    pub skmd_part: u16,
}

const EMPTY_ATTACHED_SKMD: M3AttachedSkmdSnapshot = M3AttachedSkmdSnapshot {
    bone_slot: 0,
    skmd_tag: FourCC([0; 4]),
    skmd_part: 0,
};

const INLINE_ATTACHED_SKMDS: usize = 4;

#[derive(Debug, Clone)]
pub enum M3AttachedSkmds {
    Inline {
        len: u8,
        items: [M3AttachedSkmdSnapshot; INLINE_ATTACHED_SKMDS],
    },
    Heap(Box<[M3AttachedSkmdSnapshot]>),
}

impl Default for M3AttachedSkmds {
    fn default() -> Self {
        Self::Inline {
            len: 0,
            items: [EMPTY_ATTACHED_SKMD; INLINE_ATTACHED_SKMDS],
        }
    }
}

impl M3AttachedSkmds {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn as_slice(&self) -> &[M3AttachedSkmdSnapshot] {
        match self {
            Self::Inline { len, items } => &items[..usize::from(*len)],
            Self::Heap(boxed) => boxed,
        }
    }

    pub fn push(&mut self, item: M3AttachedSkmdSnapshot) {
        match self {
            Self::Inline { len, items } => {
                let n = usize::from(*len);
                if n < INLINE_ATTACHED_SKMDS {
                    items[n] = item;
                    *len += 1;
                } else {
                    let mut v = Vec::with_capacity(INLINE_ATTACHED_SKMDS + 1);
                    v.extend_from_slice(items);
                    v.push(item);
                    *self = Self::Heap(v.into_boxed_slice());
                }
            }
            Self::Heap(boxed) => {
                let mut v = Vec::with_capacity(boxed.len() + 1);
                v.extend_from_slice(boxed);
                v.push(item);
                *boxed = v.into_boxed_slice();
            }
        }
    }

    fn from_object_attachments(src: &[AttachedSkmd]) -> Self {
        if src.len() <= INLINE_ATTACHED_SKMDS {
            let mut items = [EMPTY_ATTACHED_SKMD; INLINE_ATTACHED_SKMDS];
            for (dst, a) in items.iter_mut().zip(src.iter()) {
                *dst = M3AttachedSkmdSnapshot {
                    bone_slot: a.bone_slot,
                    skmd_tag: a.skmd_tag,
                    skmd_part: a.skmd_part,
                };
            }
            Self::Inline {
                len: src.len() as u8,
                items,
            }
        } else {
            let mut v = Vec::with_capacity(src.len());
            for a in src {
                v.push(M3AttachedSkmdSnapshot {
                    bone_slot: a.bone_slot,
                    skmd_tag: a.skmd_tag,
                    skmd_part: a.skmd_part,
                });
            }
            Self::Heap(v.into_boxed_slice())
        }
    }
}

impl std::ops::Deref for M3AttachedSkmds {
    type Target = [M3AttachedSkmdSnapshot];

    fn deref(&self) -> &[M3AttachedSkmdSnapshot] {
        self.as_slice()
    }
}

impl AsRef<[M3AttachedSkmdSnapshot]> for M3AttachedSkmds {
    fn as_ref(&self) -> &[M3AttachedSkmdSnapshot] {
        self.as_slice()
    }
}

impl PartialEq for M3AttachedSkmds {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl Eq for M3AttachedSkmds {}

impl PartialEq<[M3AttachedSkmdSnapshot]> for M3AttachedSkmds {
    fn eq(&self, other: &[M3AttachedSkmdSnapshot]) -> bool {
        self.as_slice() == other
    }
}

impl PartialEq<Vec<M3AttachedSkmdSnapshot>> for M3AttachedSkmds {
    fn eq(&self, other: &Vec<M3AttachedSkmdSnapshot>) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl From<Vec<M3AttachedSkmdSnapshot>> for M3AttachedSkmds {
    fn from(v: Vec<M3AttachedSkmdSnapshot>) -> Self {
        if v.len() <= INLINE_ATTACHED_SKMDS {
            let mut items = [EMPTY_ATTACHED_SKMD; INLINE_ATTACHED_SKMDS];
            items[..v.len()].copy_from_slice(&v);
            Self::Inline {
                len: v.len() as u8,
                items,
            }
        } else {
            Self::Heap(v.into_boxed_slice())
        }
    }
}

impl From<&[M3AttachedSkmdSnapshot]> for M3AttachedSkmds {
    fn from(s: &[M3AttachedSkmdSnapshot]) -> Self {
        if s.len() <= INLINE_ATTACHED_SKMDS {
            let mut items = [EMPTY_ATTACHED_SKMD; INLINE_ATTACHED_SKMDS];
            items[..s.len()].copy_from_slice(s);
            Self::Inline {
                len: s.len() as u8,
                items,
            }
        } else {
            Self::Heap(s.into())
        }
    }
}

impl FromIterator<M3AttachedSkmdSnapshot> for M3AttachedSkmds {
    fn from_iter<T: IntoIterator<Item = M3AttachedSkmdSnapshot>>(iter: T) -> Self {
        let mut out = Self::new();
        for item in iter {
            out.push(item);
        }
        out
    }
}

impl<'a> IntoIterator for &'a M3AttachedSkmds {
    type Item = &'a M3AttachedSkmdSnapshot;
    type IntoIter = std::slice::Iter<'a, M3AttachedSkmdSnapshot>;

    fn into_iter(self) -> Self::IntoIter {
        self.as_slice().iter()
    }
}

pub(crate) struct ScenerySnapshotCache {
    epoch: u64,
    objects_len: usize,
    anim_entries: Vec<(usize, usize)>,
    scenery: Arc<[M3ScenerySnapshot]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3MeshEffectSnapshot {
    pub def_tag: FourCC,
    pub center_cell_x: i16,
    pub center_cell_y: i16,
    pub time: i32,
    pub flags: u32,
    pub amplitude: i16,
    pub radius: i16,
    pub wavelength: i16,
    pub speed: i16,
    pub initial_distance: i16,
    pub camera_shake: i16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3MeshCellHeight {
    pub cell_index: usize,
    pub physical_height: i16,
    pub render_height: i32,
    pub media_height: i16,
}

#[derive(Debug, Clone, PartialEq)]
pub struct M3MonsterSnapshot {
    pub monster_index: usize,
    pub monster_id: i16,
    pub object_index: usize,
    pub skelmodel_id: u64,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub facing: u16,
    pub team_index: i16,
    pub controllable: bool,
    pub is_ambient: bool,
    pub alive: bool,
    pub active: bool,
    pub submerged: bool,
    pub floats: bool,
    pub vitality: i16,
    pub max_vitality: i16,
    pub mana_fraction: Option<f32>,
    pub unit_tag: FourCC,
    pub team_colors: Option<([u8; 3], [u8; 3])>,
    pub mons_tag: FourCC,
    pub skmd_tag: Option<FourCC>,
    pub skmd_part: u16,
    pub attached_skmd_parts: AttachedSkmdParts,
    pub attached_skmds: M3AttachedSkmds,
    pub skan_tag: Option<FourCC>,
    pub anim_index: Option<u16>,
    pub frame_index: i16,
    pub frame_frac: f32,
    pub prev_anim: Option<u16>,
    pub prev_frame: i16,
    pub blend_weight: f32,
    pub scale: i16,
    pub action: u8,
    pub ammo_remaining: i8,
    pub kills: u32,
    pub experience: i16,
    pub levels_survived: u8,
    pub damage_dealt: u32,
    pub damage_taken: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct M3ProjectileSnapshot {
    pub object_index: usize,
    pub object_generation: u32,
    pub skelmodel_id: u64,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub vx: i16,
    pub vy: i16,
    pub vz: i16,
    pub facing: u16,
    pub pitch: i16,
    pub roll: i16,
    pub proj_tag: FourCC,
    pub skmd_tag: Option<FourCC>,
    pub skan_tag: Option<FourCC>,
    pub anim_index: Option<u16>,
    pub frame_index: i16,
    pub frame_frac: f32,
    pub prev_anim: Option<u16>,
    pub prev_frame: i16,
    pub blend_weight: f32,
    pub anim_clamped: bool,
    pub skmd_part: u16,
    pub attached_skmd_parts: AttachedSkmdParts,
    pub attached_skmds: M3AttachedSkmds,
    pub team_index: Option<i16>,
    pub unit_tag: Option<FourCC>,
    pub team_colors: Option<([u8; 3], [u8; 3])>,
    pub spri_tag: Option<FourCC>,
    pub scale: i16,
    pub fade_counter: i8,
}

#[derive(Debug, Clone, PartialEq)]
pub struct M3ScenerySnapshot {
    pub object_index: usize,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub facing: u16,
    pub pitch: i16,
    pub roll: i16,
    pub scale: i16,
    pub col_radius: i16,
    pub min_z: i16,
    pub max_z: i16,
    pub sway: bool,
    pub animating: bool,
    pub skmd_tag: Option<FourCC>,
    pub skmd_part: u16,
    pub attached_skmd_parts: AttachedSkmdParts,
    pub attached_skmds: M3AttachedSkmds,
    pub anim_index: Option<u16>,
    pub frame_index: i16,
    pub frame_frac: f32,
    pub prev_anim: Option<u16>,
    pub prev_frame: i16,
    pub blend_weight: f32,
    pub anim_clamped: bool,
    pub alive: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3ExplosionSnapshot {
    pub slot_index: usize,
    pub alive: bool,
    pub origin: [i32; 3],
    pub current_radius: i16,
    pub max_radius: i32,
    pub rate_of_expansion: i16,
    pub damage_min: i16,
    pub damage_delta: i16,
    pub velocity_scale: i16,
    pub flags: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3LocalLightSnapshot {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub tag: FourCC,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3LightningSnapshot {
    pub ligh_tag: FourCC,
    pub origin: [i32; 3],
    pub dest: [i32; 3],
    pub cp1: [i32; 3],
    pub cp2: [i32; 3],
    pub age: i32,
    pub state_ticks: i32,
    pub travel_ticks: i32,
    pub state: i16,
    pub segments: i16,
}

impl M3LightningSnapshot {
    fn from_state(bolt: &M3LightningState) -> Self {
        let dist = distance_3d(bolt.origin, bolt.dest);
        Self {
            ligh_tag: bolt.ligh_tag,
            origin: bolt.origin,
            dest: bolt.dest,
            cp1: bolt.cp1,
            cp2: bolt.cp2,
            age: bolt.age,
            state_ticks: bolt.state_ticks,
            travel_ticks: bolt.travel_ticks,
            state: bolt.state,
            segments: (dist / 128) as i16,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3FireCellSnapshot {
    pub cx: i16,
    pub cy: i16,
    pub timer: i16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3MultiplayerSnapshot {
    pub enabled: bool,
    pub game_type: crate::scoring::M3GameType,
    pub local_player: i16,
    pub local_team: i16,
    pub planning_ticks_remaining: u32,
    pub time_remaining: Option<u32>,
    pub overtime: bool,
    pub winning_team: Option<i16>,
    pub team_scores: Vec<crate::scoring::M3TeamScoreSnapshot>,
    pub unit_trading_state: Option<crate::scoring::M3UnitTradingState>,
    pub alliances: [u16; 16],
}

#[derive(Debug, Clone, PartialEq)]
pub struct M3SimSnapshot {
    pub tick: u32,
    pub game_over: Option<M3GameOutcome>,
    pub monsters: Vec<M3MonsterSnapshot>,
    pub minimap_hidden_mons_tags: Vec<FourCC>,
    pub projectiles: Vec<M3ProjectileSnapshot>,
    pub scenery: Arc<[M3ScenerySnapshot]>,
    pub explosions: Vec<M3ExplosionSnapshot>,
    pub lightning: Vec<M3LightningSnapshot>,
    pub mesh_effects: Vec<M3MeshEffectSnapshot>,
    pub mesh_height_epoch: u64,
    pub mesh_cell_heights: Vec<M3MeshCellHeight>,
    pub tain_pos: Option<[i32; 3]>,
    pub wind_velocity: [i32; 3],
    pub particle_clock_density: Option<u16>,
    pub particle_density_mult: i16,
    pub local_lights: Vec<M3LocalLightSnapshot>,
    pub blood_marks: Vec<M3BloodMark>,
    pub ground_stains: Vec<M3GroundStain>,
    pub sprite_contrails: Vec<M3SpriteContrailEvent>,
    pub lpgr_spawns: Vec<M3LpgrSpawnEvent>,
    pub fire_cells: Vec<M3FireCellSnapshot>,
    pub subtitle: Option<String>,
    pub fade: Option<M3FadeState>,
    pub camera_hint: Option<M3CameraHint>,
    pub camera_actions: Vec<M3CameraAction>,
    pub narration_events: Vec<M3NarrationEvent>,
    pub sound_events: Vec<M3SoundEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3UnitCarnageRow {
    pub monster_index: usize,
    pub monster_id: i16,
    pub team_index: i16,
    pub unit_tag: FourCC,
    pub monster_tag: FourCC,
    pub monster_class: u16,
    pub hidden_in_report: bool,
    pub player_owned: bool,
    pub alive: bool,
    pub kills: u32,
    pub damage_dealt: u32,
    pub damage_taken: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3TeamCarnageRow {
    pub team_index: i16,
    pub units_total: u32,
    pub units_alive: u32,
    pub kills: u32,
    pub casualties: u32,
    pub damage_dealt: u32,
    pub damage_taken: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3CarnageReport {
    pub mesh_id: FourCC,
    pub tick: u32,
    pub outcome: Option<M3GameOutcome>,
    pub teams: Vec<M3TeamCarnageRow>,
    pub units: Vec<M3UnitCarnageRow>,
}

impl fmt::Display for M3CarnageReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let outcome_str = match self.outcome {
            Some(o) if o.kind == M3GameOutcomeKind::Victory => "VICTORY",
            Some(_) => "DEFEAT",
            None => "IN PROGRESS",
        };
        writeln!(
            f,
            "=== Myth III Carnage Report ({}, tick {}, {}) ===",
            self.mesh_id, self.tick, outcome_str
        )?;
        writeln!(
            f,
            "{:<6} {:>7} {:>7} {:>7} {:>10} {:>10} {:>10}",
            "Team", "Total", "Alive", "Kills", "Casualties", "DmgDealt", "DmgTaken"
        )?;
        for t in &self.teams {
            writeln!(
                f,
                "{:<6} {:>7} {:>7} {:>7} {:>10} {:>10} {:>10}",
                t.team_index,
                t.units_total,
                t.units_alive,
                t.kills,
                t.casualties,
                t.damage_dealt,
                t.damage_taken
            )?;
        }
        Ok(())
    }
}

#[inline]
fn is_snapshot_scenery(o: &M3Object) -> bool {
    o.scenery_tag.is_some() && (o.owner_type == 1 || o.owner_type == 0)
}

#[inline]
fn object_scenery_anim_pose(o: &M3Object) -> (Option<u16>, i16, f32, Option<u16>, i16, f32, bool) {
    if let Some(anim) = o.current_anim {
        (
            Some(anim),
            o.current_frame,
            (o.anim_accum as f32 / 65536.0).clamp(0.0, 1.0),
            o.prev_anim,
            o.prev_frame,
            o.blend_weight.clamp(0.0, 1.0),
            o.current_state < 0,
        )
    } else if let Some(prev) = o.prev_anim {
        (Some(prev), o.prev_frame, 0.0, None, 0, 0.0, true)
    } else {
        (None, 0, 0.0, None, 0, 0.0, false)
    }
}

fn build_scenery_snapshot(oi: usize, o: &M3Object) -> M3ScenerySnapshot {
    let (anim_index, frame_index, frame_frac, prev_anim, prev_frame, blend_weight, anim_clamped) =
        object_scenery_anim_pose(o);
    M3ScenerySnapshot {
        object_index: oi,
        x: o.x,
        y: o.y,
        z: o.z,
        facing: o.facing,
        pitch: o.pitch,
        roll: o.roll,
        scale: o.scale,
        col_radius: o.col_radius,
        min_z: o.min_z,
        max_z: o.max_z,
        sway: o.sway,
        animating: o.animating_scenery,
        skmd_tag: o.skmd_tag,
        skmd_part: o.skmd_part,
        attached_skmd_parts: o.attached_skmd_parts.clone(),
        attached_skmds: M3AttachedSkmds::from_object_attachments(&o.attached_skmds),
        anim_index,
        frame_index,
        frame_frac,
        prev_anim,
        prev_frame,
        blend_weight,
        anim_clamped,
        alive: (o.flags & OBJ_FLAG_INACTIVE) == 0,
    }
}

fn scenery_snapshot_matches_object(s: &M3ScenerySnapshot, o: &M3Object) -> bool {
    let (anim_index, frame_index, frame_frac, prev_anim, prev_frame, blend_weight, anim_clamped) =
        object_scenery_anim_pose(o);
    s.x == o.x
        && s.y == o.y
        && s.z == o.z
        && s.facing == o.facing
        && s.pitch == o.pitch
        && s.roll == o.roll
        && s.scale == o.scale
        && s.col_radius == o.col_radius
        && s.min_z == o.min_z
        && s.max_z == o.max_z
        && s.sway == o.sway
        && s.animating == o.animating_scenery
        && s.skmd_tag == o.skmd_tag
        && s.skmd_part == o.skmd_part
        && s.anim_index == anim_index
        && s.frame_index == frame_index
        && s.frame_frac.to_bits() == frame_frac.to_bits()
        && s.prev_anim == prev_anim
        && s.prev_frame == prev_frame
        && s.blend_weight.to_bits() == blend_weight.to_bits()
        && s.anim_clamped == anim_clamped
        && s.alive == ((o.flags & OBJ_FLAG_INACTIVE) == 0)
        && s.attached_skmd_parts.as_slice() == o.attached_skmd_parts.as_slice()
        && s.attached_skmds.len() == o.attached_skmds.len()
        && s.attached_skmds
            .iter()
            .zip(o.attached_skmds.iter())
            .all(|(a, b)| {
                a.bone_slot == b.bone_slot && a.skmd_tag == b.skmd_tag && a.skmd_part == b.skmd_part
            })
}

impl M3Sim {
    fn scenery_snapshot(&self) -> Arc<[M3ScenerySnapshot]> {
        let mut guard = self
            .scenery_snapshot_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dirty = self.map_actions.datum_ids.scenery_dirty;
        let epoch = self.scenery_snapshot_epoch;
        let anim_indices = &self.map_actions.datum_ids.animating_scenery_indices;
        if !dirty
            && let Some(cache) = guard.as_ref()
            && cache.epoch == epoch
            && cache.objects_len == self.objects.len()
        {
            if cache.anim_entries.is_empty() && anim_indices.is_empty() {
                return Arc::clone(&cache.scenery);
            }
            let mut any_changed = false;
            let mut set_changed = false;
            for &(slot_idx, oi) in &cache.anim_entries {
                match self.objects.get(oi) {
                    Some(o) if is_snapshot_scenery(o) => {
                        if !scenery_snapshot_matches_object(&cache.scenery[slot_idx], o) {
                            any_changed = true;
                        }
                    }
                    _ => {
                        set_changed = true;
                        break;
                    }
                }
            }
            if !set_changed {
                if !any_changed {
                    return Arc::clone(&cache.scenery);
                }
                let mut updated = cache.scenery.to_vec();
                for &(slot_idx, oi) in &cache.anim_entries {
                    let o = &self.objects[oi];
                    if !scenery_snapshot_matches_object(&updated[slot_idx], o) {
                        updated[slot_idx] = build_scenery_snapshot(oi, o);
                    }
                }
                let updated: Arc<[M3ScenerySnapshot]> = updated.into();
                let anim_entries = cache.anim_entries.clone();
                *guard = Some(ScenerySnapshotCache {
                    epoch,
                    objects_len: self.objects.len(),
                    anim_entries,
                    scenery: Arc::clone(&updated),
                });
                return updated;
            }
        }
        let built: Arc<[M3ScenerySnapshot]> = self
            .objects
            .iter()
            .enumerate()
            .filter(|(_, o)| is_snapshot_scenery(o))
            .map(|(oi, o)| build_scenery_snapshot(oi, o))
            .collect::<Vec<_>>()
            .into();
        if !dirty {
            let mut anim_entries = Vec::new();
            if !anim_indices.is_empty() {
                let mut ai = 0usize;
                for (slot_idx, s) in built.iter().enumerate() {
                    while ai < anim_indices.len() && anim_indices[ai] < s.object_index {
                        ai += 1;
                    }
                    if ai < anim_indices.len() && anim_indices[ai] == s.object_index {
                        anim_entries.push((slot_idx, s.object_index));
                        ai += 1;
                    }
                }
            }
            *guard = Some(ScenerySnapshotCache {
                epoch,
                objects_len: self.objects.len(),
                anim_entries,
                scenery: Arc::clone(&built),
            });
        } else {
            *guard = None;
        }
        built
    }

    pub fn snapshot(&self) -> M3SimSnapshot {
        let monsters = self
            .monsters
            .iter()
            .enumerate()
            .map(|(mi, m)| {
                let obj = &self.objects[m.object_index];
                let skmd_tag = obj.skmd_tag;
                let skan_tag = skmd_tag
                    .and_then(|id| self.data.skmd_defs.get(&id))
                    .and_then(|s| s.skan_tag);
                let active = m.alive && (m.flags & MONS_FLAG_INACTIVE) == 0;
                let mons_def = self.data.monster_defs.get(&m.monster_tag);
                let is_ambient = mons_def.is_some_and(|d| d.is_ambient() || d.monster_class() == 6);
                let mana_fraction = mons_def.and_then(|d| {
                    let max_mana = d.i16_at(0x214);
                    if max_mana > 0 {
                        Some((f32::from(m.mana) / f32::from(max_mana)).clamp(0.0, 1.0))
                    } else {
                        None
                    }
                });
                let controllable = self.monster_is_locally_controllable(m, active, is_ambient);
                let (anim_index, frame_index, frame_frac, prev_anim, prev_frame, blend_weight) =
                    if let Some(anim) = obj.current_anim {
                        (
                            Some(anim),
                            obj.current_frame,
                            (obj.anim_accum as f32 / 65536.0).clamp(0.0, 1.0),
                            obj.prev_anim,
                            obj.prev_frame,
                            obj.blend_weight.clamp(0.0, 1.0),
                        )
                    } else if let Some(prev) = obj.prev_anim {
                        (Some(prev), obj.prev_frame, 0.0, None, 0, 0.0)
                    } else {
                        (None, 0, 0.0, None, 0, 0.0)
                    };
                M3MonsterSnapshot {
                    monster_index: mi,
                    monster_id: m.identifier,
                    object_index: m.object_index,
                    skelmodel_id: obj.skelmodel_id,
                    x: obj.x,
                    y: obj.y,
                    z: obj.z,
                    facing: obj.facing,
                    team_index: m.team,
                    controllable,
                    is_ambient,
                    alive: m.alive,
                    active,
                    submerged: (obj.flags & OBJ_FLAG_SUBMERGED) != 0,
                    floats: (obj.flags & OBJ_FLAG_FLOATS) != 0,
                    vitality: obj.vitality,
                    max_vitality: obj.max_vitality,
                    mana_fraction,
                    unit_tag: m.unit_tag,
                    team_colors: self.monster_team_color_override(m),
                    mons_tag: m.monster_tag,
                    skmd_tag,
                    skmd_part: obj.skmd_part,
                    attached_skmd_parts: obj.attached_skmd_parts.clone(),
                    attached_skmds: M3AttachedSkmds::from_object_attachments(&obj.attached_skmds),
                    skan_tag,
                    anim_index,
                    frame_index,
                    frame_frac,
                    prev_anim,
                    prev_frame,
                    blend_weight,
                    scale: obj.scale,
                    action: m.action,
                    ammo_remaining: m.ammo_remaining,
                    kills: m.kills,
                    experience: m.experience,
                    levels_survived: m.levels_survived,
                    damage_dealt: m.damage_dealt,
                    damage_taken: m.damage_taken,
                }
            })
            .collect();

        let build_proj_snap = |def_tag: FourCC,
                               object_index: usize,
                               owner_monster: Option<usize>,
                               visual_owner: Option<(i16, FourCC)>,
                               vx: i16,
                               vy: i16,
                               vz: i16| {
            let obj = &self.objects[object_index];
            let skan_tag = obj
                .skmd_tag
                .and_then(|id| self.data.skmd_defs.get(&id))
                .and_then(|s| s.skan_tag);
            let (
                anim_index,
                frame_index,
                frame_frac,
                prev_anim,
                prev_frame,
                blend_weight,
                anim_clamped,
            ) = if let Some(anim) = obj.current_anim {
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
            };
            let (team_index, unit_tag) = if let Some((t, u)) = visual_owner {
                (Some(t), Some(u))
            } else {
                owner_monster
                    .or_else(|| {
                        obj.owner_object
                            .and_then(|oo| self.objects.get(oo))
                            .filter(|owner| owner.owner_type == 2)
                            .and_then(|owner| owner.owner_index)
                    })
                    .and_then(|mi| self.monsters.get(mi))
                    .map_or((None, None), |m| (Some(m.team), Some(m.unit_tag)))
            };
            let team_colors = self.projectile_team_color_override(obj, owner_monster, visual_owner);
            let spri_tag = self.data.proj_defs.get(&def_tag).and_then(|def| {
                if (def.tag.flags & crate::data::PROJ_FLAG_SPRITE_CONTRAIL) != 0 {
                    def.tag.contrail_or_sprite_tag
                } else {
                    None
                }
            });
            M3ProjectileSnapshot {
                object_index,
                object_generation: obj.generation,
                skelmodel_id: obj.skelmodel_id,
                x: obj.x,
                y: obj.y,
                z: obj.z,
                vx,
                vy,
                vz,
                facing: obj.facing,
                pitch: obj.pitch,
                roll: obj.roll,
                proj_tag: def_tag,
                skmd_tag: obj.skmd_tag,
                skan_tag,
                anim_index,
                frame_index,
                frame_frac,
                prev_anim,
                prev_frame,
                blend_weight,
                anim_clamped,
                skmd_part: obj.skmd_part,
                attached_skmd_parts: obj.attached_skmd_parts.clone(),
                attached_skmds: M3AttachedSkmds::from_object_attachments(&obj.attached_skmds),
                team_index,
                unit_tag,
                team_colors,
                spri_tag,
                scale: obj.scale,
                fade_counter: obj.fade_counter,
            }
        };

        let mut projectiles: Vec<M3ProjectileSnapshot> = self
            .projectiles
            .iter()
            .filter(|p| p.alive)
            .map(|p| {
                build_proj_snap(
                    p.def_tag,
                    p.object_index,
                    p.owner_monster,
                    p.visual_owner,
                    p.vx,
                    p.vy,
                    p.vz,
                )
            })
            .collect();
        projectiles.extend(
            self.visual_events
                .dormant_projectiles
                .iter()
                .filter(|d| {
                    self.objects
                        .get(d.object_index)
                        .is_some_and(|o| o.owner_type == 4 && o.dormant_proj_tag == Some(d.def_tag))
                })
                .map(|d| {
                    build_proj_snap(
                        d.def_tag,
                        d.object_index,
                        d.owner_monster,
                        d.visual_owner,
                        0,
                        0,
                        0,
                    )
                }),
        );

        let scenery = self.scenery_snapshot();

        let explosions = self
            .explosions
            .iter()
            .enumerate()
            .map(|(slot_index, e)| M3ExplosionSnapshot {
                slot_index,
                alive: e.alive,
                origin: e.origin,
                current_radius: e.current_radius,
                max_radius: e.max_radius,
                rate_of_expansion: e.dmg.rate_of_expansion,
                damage_min: e.dmg.damage_min,
                damage_delta: e.dmg.damage_delta,
                velocity_scale: e.dmg.velocity_scale,
                flags: e.dmg.flags,
            })
            .collect();

        let mut lightning = Vec::new();
        for proj in &self.projectiles {
            for bolt in &proj.orphaned_lightning {
                lightning.push(M3LightningSnapshot::from_state(bolt));
            }
            if let Some(bolt) = proj.lightning.as_ref() {
                lightning.push(M3LightningSnapshot::from_state(bolt));
            }
        }

        let mesh_effects: Vec<M3MeshEffectSnapshot> = self
            .mesh_effects
            .iter()
            .flatten()
            .filter_map(|e| {
                let def = self.data.meef_defs.get(&e.def_tag)?;
                Some(M3MeshEffectSnapshot {
                    def_tag: e.def_tag,
                    center_cell_x: e.center_cell_x,
                    center_cell_y: e.center_cell_y,
                    time: e.time,
                    flags: def.flags,
                    amplitude: def.amplitude,
                    radius: def.radius,
                    wavelength: def.wavelength,
                    speed: def.speed,
                    initial_distance: def.initial_distance,
                    camera_shake: def.camera_shake,
                })
            })
            .collect();

        let mesh_height_epoch = self.visual_events.mesh_height_epoch;
        let mesh_cell_heights: Vec<M3MeshCellHeight> = self
            .visual_events
            .touched_mesh_cells
            .iter()
            .filter_map(|&cell_index| {
                let cell = self.data.mesh.mesh.cells.get(cell_index)?;
                Some(M3MeshCellHeight {
                    cell_index,
                    physical_height: cell.physical_height,
                    render_height: i32::from(cell.physical_height)
                        + i32::from(cell.model_index)
                        + 1,
                    media_height: cell.media_height,
                })
            })
            .collect();

        let tain_pos = self.visual_events.tain_holder.and_then(|mi| {
            let m = self.monsters.get(mi)?;
            let obj = self.objects.get(m.object_index)?;
            let angle = f64::from(obj.facing) * std::f64::consts::TAU / 65536.0;
            let r = f64::from(obj.col_radius);
            let x = obj.x.wrapping_add((angle.cos() * r).round() as i32);
            let y = obj.y.wrapping_add((angle.sin() * r).round() as i32);
            let z = obj
                .z
                .wrapping_add(i32::from(obj.min_z))
                .wrapping_add((i32::from(obj.max_z) - i32::from(obj.min_z)) / 2);
            Some([x, y, z])
        });

        let wind_velocity = self
            .model_animations
            .as_ref()
            .map_or([0, 0, 0], |w| w.current);

        let local_lights = self.cached_local_lights.clone();

        let minimap_hidden_mons_tags = self.cached_minimap_hidden_mons_tags.clone();

        M3SimSnapshot {
            tick: self.tick,
            game_over: self.local_game_outcome(),
            monsters,
            minimap_hidden_mons_tags,
            projectiles,
            scenery,
            explosions,
            lightning,
            mesh_effects,
            mesh_height_epoch,
            mesh_cell_heights,
            tain_pos,
            wind_velocity,
            particle_clock_density: self
                .particle_clock
                .as_ref()
                .map(crate::setup::ParticleClockState::current_density),
            particle_density_mult: self.map_actions.particle_density_mult,
            local_lights,
            blood_marks: self.visual_events.blood_marks.clone(),
            ground_stains: self.visual_events.ground_stains.clone(),
            sprite_contrails: self.visual_events.sprite_contrails.clone(),
            lpgr_spawns: self
                .visual_events
                .lpgr_spawns
                .iter()
                .map(|ev| {
                    let mut out = *ev;
                    if out.team_colors.is_none()
                        && let Some(team) = out.team_index
                    {
                        out.team_colors = self.team_color_override_for_unit(team, out.unit_tag);
                    }
                    out
                })
                .collect(),
            fire_cells: self
                .fire
                .cells
                .iter()
                .flatten()
                .map(|c| M3FireCellSnapshot {
                    cx: c.cx,
                    cy: c.cy,
                    timer: c.timer,
                })
                .collect(),
            subtitle: self.map_actions.active_subtitle.clone(),
            fade: self.map_actions.active_fade,
            camera_hint: self.map_actions.last_camera_hint,
            camera_actions: self.map_actions.camera_actions.clone(),
            narration_events: self.map_actions.narration_events.clone(),
            sound_events: self.sound_events.clone(),
        }
    }

    fn monster_is_locally_controllable(
        &self,
        m: &crate::setup::M3Monster,
        active: bool,
        is_ambient: bool,
    ) -> bool {
        if !m.controllable
            || !active
            || is_ambient
            || (m.flags & crate::monsters::MONS_FLAG_UNCONTROLLABLE) != 0
        {
            return false;
        }
        if !self.is_network_game() {
            return m.team == 0;
        }
        let local = self.data.film.header.local_player;
        let local_team = self.local_player_team();
        if local < 0 || local_team < 0 || m.team != local_team {
            return false;
        }
        let is_captain = self.mp_state.is_team_captain(local, local_team);
        m.owner_player == local || (m.owner_player < 0 && is_captain)
    }

    pub fn player_team_colors(&self, player_slot: i16) -> Option<([u8; 3], [u8; 3])> {
        if !self.mp_state.enabled || player_slot < 0 {
            return None;
        }
        let player = self.mp_state.players.get(player_slot as usize)?;
        if (player.flags & 0x1) == 0 {
            return None;
        }
        let to_rgb8 = |c: [u16; 3]| [(c[0] >> 8) as u8, (c[1] >> 8) as u8, (c[2] >> 8) as u8];
        Some((
            to_rgb8(player.primary_color),
            to_rgb8(player.secondary_color),
        ))
    }

    pub fn team_color_override_for_unit(
        &self,
        team: i16,
        unit_tag: Option<FourCC>,
    ) -> Option<([u8; 3], [u8; 3])> {
        if !self.mp_state.enabled || team < 0 {
            return None;
        }
        if unit_tag.is_some_and(|ut| self.data.flag_10_units.contains(&ut)) {
            return None;
        }
        let captain = self.mp_state.team_captain(team);
        self.player_team_colors(captain)
    }

    pub fn monster_team_color_override(
        &self,
        m: &crate::setup::M3Monster,
    ) -> Option<([u8; 3], [u8; 3])> {
        if !self.mp_state.enabled || m.team < 0 {
            return None;
        }
        if (m.flags2 & 0x1000) != 0 {
            return None;
        }
        if (m.flags2 & 0x2) != 0 && self.mp_state.game_type == crate::scoring::M3GameType::None {
            return None;
        }
        let owner_slot = if m.owner_player >= 0
            && self
                .mp_state
                .players
                .get(m.owner_player as usize)
                .is_some_and(|p| p.team == m.team)
        {
            m.owner_player
        } else {
            self.mp_state.team_captain(m.team)
        };
        self.player_team_colors(owner_slot)
    }

    pub fn projectile_team_color_override(
        &self,
        obj: &M3Object,
        owner_monster: Option<usize>,
        visual_owner: Option<(i16, FourCC)>,
    ) -> Option<([u8; 3], [u8; 3])> {
        if !self.mp_state.enabled {
            return None;
        }
        let monster = owner_monster
            .or_else(|| {
                obj.owner_object
                    .and_then(|oo| self.objects.get(oo))
                    .filter(|owner| owner.owner_type == 2)
                    .and_then(|owner| owner.owner_index)
            })
            .and_then(|mi| self.monsters.get(mi));
        if let Some(m) = monster {
            return self.monster_team_color_override(m);
        }
        let (team, unit_tag) = visual_owner?;
        self.team_color_override_for_unit(team, Some(unit_tag))
    }

    pub fn unit_allows_team_color_override(&self, unit_tag: FourCC) -> bool {
        !self.data.flag_10_units.contains(&unit_tag)
    }

    pub fn distinct_multiplayer_team_colors(&self) -> Vec<([u8; 3], [u8; 3])> {
        if !self.mp_state.enabled {
            return Vec::new();
        }
        let mut out = Vec::new();
        for i in 0..self.mp_state.players.len() {
            if let Some(pair) = self.player_team_colors(i as i16)
                && !out.contains(&pair)
            {
                out.push(pair);
            }
        }
        out
    }

    pub fn planning_ticks_remaining(&self) -> u32 {
        self.mp_state.planning_ticks_remaining
    }

    pub fn time_remaining(&self) -> Option<u32> {
        self.mp_state.time_remaining
    }

    pub fn team_scores(&self) -> &[crate::scoring::M3TeamScoreSnapshot] {
        &self.mp_state.team_rankings
    }

    pub fn unit_trading_state(&self, team: i16) -> Option<crate::scoring::M3UnitTradingState> {
        self.mp_state
            .unit_trading_state(team, self.data.film.header.game_options_flags)
    }

    pub fn local_unit_trading_state(&self) -> Option<crate::scoring::M3UnitTradingState> {
        let local_team = self.local_player_team();
        if local_team < 0 {
            return None;
        }
        self.unit_trading_state(local_team)
    }

    pub fn multiplayer_snapshot(&self) -> M3MultiplayerSnapshot {
        M3MultiplayerSnapshot {
            enabled: self.mp_state.enabled,
            game_type: self.mp_state.game_type,
            local_player: self.data.film.header.local_player,
            local_team: self.local_player_team(),
            planning_ticks_remaining: self.mp_state.planning_ticks_remaining,
            time_remaining: self.mp_state.time_remaining,
            overtime: self.mp_state.overtime,
            winning_team: self.mp_state.winning_team,
            team_scores: self.mp_state.team_rankings.clone(),
            unit_trading_state: self.local_unit_trading_state(),
            alliances: self.data.alliances,
        }
    }

    pub(crate) fn is_solo_game(&self) -> bool {
        if self.is_network_game() {
            return (self.data.film.header.game_options_flags
                & mandrake_common::game_options::COOPERATIVE)
                != 0;
        }
        self.data.film.header.game_type == 13
            || (self.data.film.header.mode == 0 && self.data.film.header.players.is_empty())
    }

    pub(crate) fn monster_player_owned(&self, m: &crate::setup::M3Monster, is_solo: bool) -> bool {
        if m.team < 0 {
            return false;
        }
        if (m.flags2 & 0x1000) != 0 {
            return true;
        }
        if is_solo {
            let palette_uncontrollable = (m.flags2 & 0x2) != 0
                || self
                    .data
                    .mesh
                    .mesh
                    .palettes
                    .iter()
                    .filter(|p| {
                        p.marker_type == 3
                            && (p.flags & 0x10) == 0
                            && p.team_index() == m.team
                            && p.tag_id == m.unit_tag
                    })
                    .fold((false, true), |(_, all_unco), p| {
                        (true, all_unco && (p.flags & 0x1) != 0)
                    })
                    == (true, true);
            if palette_uncontrollable && !self.data.flag_10_units.contains(&m.unit_tag) {
                return false;
            }
        }
        true
    }

    pub fn carnage_report(&self) -> M3CarnageReport {
        let mut by_team: BTreeMap<i16, M3TeamCarnageRow> = BTreeMap::new();
        let mut units = Vec::with_capacity(self.monsters.len());
        let is_solo = self.is_solo_game();

        for (mi, m) in self.monsters.iter().enumerate() {
            if m.identifier == 0 {
                continue;
            }
            let mons_def = self.data.monster_defs.get(&m.monster_tag);
            let monster_class = mons_def.map_or(0, crate::data::MonsterDef::monster_class);
            let hidden_in_report = mons_def.is_some_and(|d| {
                (d.flags & crate::data::MONS_DEF_FLAG_CANNOT_BE_AUTOTARGETED) != 0
            });
            let player_owned = self.monster_player_owned(m, is_solo);
            let counted_as_survivor_pool = player_owned && !matches!(monster_class, 5 | 6);

            let entry = by_team.entry(m.team).or_insert_with(|| M3TeamCarnageRow {
                team_index: m.team,
                units_total: 0,
                units_alive: 0,
                kills: 0,
                casualties: 0,
                damage_dealt: 0,
                damage_taken: 0,
            });
            if counted_as_survivor_pool {
                entry.units_total += 1;
                if m.alive {
                    entry.units_alive += 1;
                }
            }
            units.push(M3UnitCarnageRow {
                monster_index: mi,
                monster_id: m.identifier,
                team_index: m.team,
                unit_tag: m.unit_tag,
                monster_tag: m.monster_tag,
                monster_class,
                hidden_in_report,
                player_owned,
                alive: m.alive,
                kills: m.kills,
                damage_dealt: m.damage_dealt,
                damage_taken: m.damage_taken,
            });
        }

        for (&team, st) in &self.team_stats {
            let entry = by_team.entry(team).or_insert_with(|| M3TeamCarnageRow {
                team_index: team,
                units_total: 0,
                units_alive: 0,
                kills: 0,
                casualties: 0,
                damage_dealt: 0,
                damage_taken: 0,
            });
            entry.kills = st.kills;
            entry.casualties = st.casualties;
            entry.damage_dealt = st.damage_dealt;
            entry.damage_taken = st.damage_taken;
        }

        M3CarnageReport {
            mesh_id: self.data.film.header.mesh_tag_id,
            tick: self.tick,
            outcome: self.local_game_outcome(),
            teams: by_team.into_values().collect(),
            units,
        }
    }

    pub fn non_ambient_survivors(&self, team: i16) -> u32 {
        let is_solo = self.is_solo_game();
        self.monsters
            .iter()
            .filter(|m| {
                m.identifier != 0
                    && m.alive
                    && m.team == team
                    && self.monster_player_owned(m, is_solo)
                    && !self
                        .data
                        .monster_defs
                        .get(&m.monster_tag)
                        .is_some_and(|d| matches!(d.monster_class(), 5 | 6))
            })
            .count() as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attached_skmds_inline_and_heap_spill() {
        let make = |slot: u16| M3AttachedSkmdSnapshot {
            bone_slot: slot,
            skmd_tag: FourCC(*b"besw"),
            skmd_part: slot % 3,
        };
        let mut list = M3AttachedSkmds::new();
        assert!(list.is_empty());
        assert!(matches!(list, M3AttachedSkmds::Inline { len: 0, .. }));

        for slot in 0..4u16 {
            list.push(make(slot));
        }
        assert_eq!(list.len(), 4);
        assert!(matches!(list, M3AttachedSkmds::Inline { len: 4, .. }));

        let from_vec_inline = M3AttachedSkmds::from((0..4u16).map(make).collect::<Vec<_>>());
        assert!(matches!(
            from_vec_inline,
            M3AttachedSkmds::Inline { len: 4, .. }
        ));
        assert_eq!(list, from_vec_inline);

        list.push(make(4));
        assert_eq!(list.len(), 5);
        assert!(matches!(list, M3AttachedSkmds::Heap(_)));
        list.push(make(5));
        assert_eq!(list.len(), 6);

        let expected: Vec<_> = (0..6u16).map(make).collect();
        assert_eq!(list, expected);
        let collected: M3AttachedSkmds = expected.iter().copied().collect();
        assert_eq!(collected, list);
        assert_eq!(collected.clone(), list);

        let manual_heap = M3AttachedSkmds::Heap(vec![make(0), make(1)].into_boxed_slice());
        let manual_inline = M3AttachedSkmds::from(vec![make(0), make(1)]);
        assert_eq!(manual_heap, manual_inline);
    }

    fn make_synthetic_sim(
        mode: i16,
        game_type: i16,
        players: Vec<mandrake_rec::m3::M3PlayerInfo>,
    ) -> M3Sim {
        let mut raw_mesh = vec![0u8; mandrake_tag::m3::M3MeshTag::HEADER_SIZE + 32 * 32 * 32];
        raw_mesh[0x08..0x0a].copy_from_slice(&1u16.to_be_bytes());
        raw_mesh[0x0a..0x0c].copy_from_slice(&1u16.to_be_bytes());
        raw_mesh[0x18..0x1c]
            .copy_from_slice(&(mandrake_tag::m3::M3MeshTag::HEADER_SIZE as u32).to_be_bytes());
        raw_mesh[0x1c..0x20].copy_from_slice(&((32 * 32 * 32) as u32).to_be_bytes());
        raw_mesh[0x54..0x58].copy_from_slice(&2i32.to_be_bytes());
        let mesh_id = FourCC::new(*b"test");
        let archive = mandrake_tag::TagArchive::from_monolith_tags(
            "synthetic",
            vec![mandrake_tag::archive_writer::MonolithTag {
                header: mandrake_tag::header::SBTagHeader {
                    identifier: 0,
                    flags: 0,
                    tag_type_idx: 0,
                    name: mandrake_tag::header::encode_c_string("test mesh"),
                    tag_type: FourCC::new(*b"mesh"),
                    tag_id: mesh_id,
                    tag_data_offset: 0,
                    tag_data_size: 0,
                    user_data: 0,
                    version: 1,
                    destination: 0,
                    owner_index: 0,
                    signature: mandrake_tag::header::SBTagHeader::SIGNATURE,
                },
                data: raw_mesh,
            }],
        )
        .expect("synthetic archive");
        let film = mandrake_rec::m3::M3Recording {
            header: mandrake_rec::m3::M3RecordingHeader {
                name: String::new(),
                tag_type: mandrake_rec::m3::M3RecordingHeader::TAG_TYPE,
                tag_id: mesh_id,
                version: 3,
                sub_version: 0,
                commands_offset: mandrake_rec::m3::M3RecordingHeader::FIXED_HEADER_SIZE as u32,
                end_tick: 100,
                mode,
                game_type,
                game_options_flags: mandrake_common::game_options::TEAMS,
                time_limit: 0,
                mesh_tag_id: mesh_id,
                difficulty: 2,
                max_players: 16,
                team_size: -1,
                initial_seed: 1,
                planning_time: 0,
                local_player: 0,
                timestamp: String::new(),
                active_plugins: Vec::new(),
                players,
                thumbnail: None,
                monster_initializers: Vec::new(),
            },
            tick_commands: Vec::new(),
        };
        let data = crate::M3Data::load_from_archive(&archive, film).expect("load synthetic data");
        M3Sim::from_data(data, false)
    }

    fn push_synthetic_monster(
        sim: &mut M3Sim,
        team: i16,
        owner_player: i16,
        unit_tag: FourCC,
        flags2: u32,
    ) -> usize {
        let obj = M3Object {
            object_tag: None,
            skmd_tag: None,
            is_skeletal: false,
            x: 0,
            y: 0,
            z: 0,
            vx: 0,
            vy: 0,
            vz: 0,
            height_above_mesh: 0,
            facing: 0,
            pitch: 0,
            roll: 0,
            scale: 256,
            radius: 64,
            vitality: 100,
            max_vitality: 100,
            col_radius: 64,
            min_z: 0,
            max_z: 256,
            hover_height: 0,
            fade_counter: -1,
            owner_object: None,
            attached_object: None,
            identifier: 100 + sim.objects.len() as i16,
            owner_type: 2,
            owner_index: Some(sim.monsters.len()),
            dormant_proj_tag: None,
            dormant_visual_owner: None,
            active_proj_tag: None,
            scenery_tag: None,
            scenery_impassable: false,
            animating_scenery: false,
            sway: false,
            skmd_part: 0,
            attached_skmd_parts: Default::default(),
            attached_skmds: Vec::new(),
            txst_perm: 0,
            flags: 0,
            activation_flags: 0,
            current_state: -1,
            current_anim: None,
            current_frame: 0,
            prev_anim: None,
            prev_frame: 0,
            anim_speed: 0,
            anim_accum: 0,
            blend_weight: 0.0,
            blend_duration: 0.0,
            anim_just_changed: false,
            anim_finished: false,
            anim_origin: [0; 3],
            anim_prev_facing: 0,
            cell_order: 0,
            generation: 0,
            skelmodel_id: 0,
            artifact_charges: 0,
        };
        let object_index = sim.objects.len();
        sim.objects.push(obj);
        let monster_index = sim.monsters.len();
        sim.monsters.push(crate::setup::M3Monster {
            identifier: 200 + monster_index as i16,
            unit_tag,
            monster_tag: unit_tag,
            object_index,
            team,
            owner_player,
            marker_index: None,
            flags: 0,
            flags2,
            desired_facing: 0,
            goal_facing: 0,
            action: 0,
            sub_action: 0,
            field_0f: 0,
            blocked_ticks: 0,
            dist_to_dest: 0,
            waypoint_count: 0,
            waypoint_index: 0,
            waypoints: Vec::new(),
            has_path: false,
            dest_x: 0,
            dest_y: 0,
            path_dest_x: 0,
            path_dest_y: 0,
            timer_b2: 0,
            mana: 0,
            ammo_remaining: 5,
            movement_speed: 0x20,
            field_df: 0,
            confusion_timer: 0,
            idle_timer: 0,
            alive: true,
            target: None,
            formation_id: 0,
            formation_type: 0,
            formation_slot: 0,
            formation_facing: 0,
            attack_index: -1,
            attack_cooldown: 0,
            attack_vel: 0,
            attack_flight_time: 0,
            attack_pitch: 0,
            attack_target_pos: None,
            guard_pos: None,
            special_requested: false,
            kills: 0,
            damage_dealt: 0,
            damage_taken: 0,
            experience: 0,
            levels_survived: 0,
            unit_perm: 0x1f,
            name_index: 0,
            custom_name: String::new(),
            last_attacker: None,
            controllable: true,
            is_winning_team: false,
            map_action_waypoint_reached: false,
            map_action_index: None,
            pickup_object: None,
            pickup_object_gen: 0,
            carried_object: None,
            carried_artifact: None,
            cell_impassability_flags: 0,
        });
        monster_index
    }

    #[test]
    fn multiplayer_team_colors_override_unit_colors_and_respect_flags() {
        let p0 = mandrake_rec::m3::M3PlayerInfo {
            slot: 0,
            team: 0,
            field_02: 0,
            flags: 0x11,
            captain: -1,
            net_id: 1,
            name: "Captain".to_owned(),
            team_name: "Green".to_owned(),
            primary_color: [0x0000, 0xffff, 0x0000],
            secondary_color: [0x0000, 0x0000, 0xffff],
        };
        let p1 = mandrake_rec::m3::M3PlayerInfo {
            slot: 1,
            team: 0,
            field_02: 0,
            flags: 0x11,
            captain: 1,
            net_id: 2,
            name: "Teammate".to_owned(),
            team_name: "Green".to_owned(),
            primary_color: [0x0000, 0x0000, 0x0000],
            secondary_color: [0xffff, 0x0000, 0x0000],
        };
        let p2 = mandrake_rec::m3::M3PlayerInfo {
            slot: 2,
            team: 1,
            field_02: 1,
            flags: 0,
            captain: -1,
            net_id: -1,
            name: "AI".to_owned(),
            team_name: String::new(),
            primary_color: [0x4000, 0x4000, 0x4000],
            secondary_color: [0x4000, 0x4000, 0x4000],
        };
        let mut sim = make_synthetic_sim(1, 0, vec![p0, p1, p2]);
        let bers = FourCC(*b"bers");
        let hero = FourCC(*b"hero");
        sim.data.flag_10_units.insert(hero);

        let team0 = sim.mp_state.players[0].team;
        assert!(team0 >= 0);
        assert_eq!(sim.mp_state.players[1].team, team0);

        // Normal unit owned by captain gets captain's green/blue.
        let m_cap = push_synthetic_monster(&mut sim, team0, 0, bers, 0);
        // Unit detached to teammate gets teammate's pure black/pure red (not dropped as sentinel).
        let m_mate = push_synthetic_monster(&mut sim, team0, 1, bers, 0);
        // Unit with owner_player == -1 falls back to team captain's colors.
        let m_unowned = push_synthetic_monster(&mut sim, team0, -1, bers, 0);
        // Non-customizable unit (palette flag 0x10 -> flags2 0x1000) keeps unit tag colors.
        let m_fixed = push_synthetic_monster(&mut sim, team0, 0, hero, 0x1000);
        // Uncontrollable unit (palette flag 0x1 -> flags2 0x2) still gets colors in Body Count.
        let m_unco = push_synthetic_monster(&mut sim, team0, 0, bers, 0x2);
        // Neutral/negative team keeps unit tag colors.
        let m_neutral = push_synthetic_monster(&mut sim, -1, -1, bers, 0);
        // AI player with flags == 0 keeps unit tag colors.
        let m_ai = push_synthetic_monster(&mut sim, 1, 2, bers, 0);

        let snap = sim.snapshot();
        assert_eq!(
            snap.monsters[m_cap].team_colors,
            Some(([0, 255, 0], [0, 0, 255]))
        );
        assert_eq!(
            snap.monsters[m_mate].team_colors,
            Some(([0, 0, 0], [255, 0, 0]))
        );
        assert_eq!(
            snap.monsters[m_unowned].team_colors,
            Some(([0, 255, 0], [0, 0, 255]))
        );
        assert_eq!(snap.monsters[m_fixed].team_colors, None);
        assert_eq!(
            snap.monsters[m_unco].team_colors,
            Some(([0, 255, 0], [0, 0, 255]))
        );
        assert_eq!(snap.monsters[m_neutral].team_colors, None);
        assert_eq!(snap.monsters[m_ai].team_colors, None);

        // Distinct multiplayer colors include both human players and exclude AI (flags == 0).
        let distinct = sim.distinct_multiplayer_team_colors();
        assert_eq!(
            distinct,
            vec![([0, 255, 0], [0, 0, 255]), ([0, 0, 0], [255, 0, 0])]
        );

        // In M3GameType::None (coop), uncontrollable units (flags2 & 0x2) skip customization.
        sim.mp_state.game_type = crate::scoring::M3GameType::None;
        let snap_none = sim.snapshot();
        assert_eq!(snap_none.monsters[m_unco].team_colors, None);
        assert_eq!(
            snap_none.monsters[m_cap].team_colors,
            Some(([0, 255, 0], [0, 0, 255]))
        );

        // LPGR spawn events resolve team captain colors unless unit is flag_10_units.
        sim.visual_events.emit_lpgr_spawn(
            1,
            [0, 0, 0],
            0,
            FourCC(*b"lpg1"),
            Some(team0),
            Some(bers),
            None,
        );
        sim.visual_events.emit_lpgr_spawn(
            1,
            [0, 0, 0],
            0,
            FourCC(*b"lpg2"),
            Some(team0),
            Some(hero),
            None,
        );
        let snap_lpgr = sim.snapshot();
        assert_eq!(
            snap_lpgr.lpgr_spawns[0].team_colors,
            Some(([0, 255, 0], [0, 0, 255]))
        );
        assert_eq!(snap_lpgr.lpgr_spawns[1].team_colors, None);
    }

    #[test]
    fn solo_mode_never_overrides_unit_tag_colors() {
        let solo_p0 = mandrake_rec::m3::M3PlayerInfo {
            slot: 0,
            team: 0,
            field_02: 0,
            flags: 0x11,
            captain: -1,
            net_id: 0,
            name: "Light".to_owned(),
            team_name: String::new(),
            primary_color: [0x0000, 0xffff, 0x0000],
            secondary_color: [0x0000, 0x0000, 0xffff],
        };
        let mut sim = make_synthetic_sim(2, 13, vec![solo_p0]);
        let m = push_synthetic_monster(&mut sim, 0, 0, FourCC(*b"bers"), 0);
        let snap = sim.snapshot();
        assert_eq!(snap.monsters[m].team_colors, None);
        assert!(sim.distinct_multiplayer_team_colors().is_empty());
    }
}
