use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use mandrake_common::{FourCC, Stop};
use mandrake_rec::m3::{M3MonsterInitializer, M3PlayerInfo, M3Recording, M3RecordingHeader};
use mandrake_tag::m3::{
    M3MeshTag, M3MonsterVisuals, M3ProjectileTag, M3SceneryTag, M3UnitTag, SkanTag, SkmdTag,
    TxstTag, open_m3_tags,
};
use mandrake_tag::media::MediaDefinition;
use mandrake_tag::{
    MeshMapActions, ProjectileGroupDefinition, SoundTag, StringListTag, TagArchive,
};

pub fn m3_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("M3_DATA_DIR") {
        return PathBuf::from(dir);
    }
    if let Some(home) = std::env::var_os("HOME") {
        let compat = PathBuf::from(home).join(".local/share/Steam/steamapps/compatdata");
        if let Ok(entries) = std::fs::read_dir(&compat) {
            let mut prefixes: Vec<PathBuf> =
                entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
            prefixes.sort();
            for p in prefixes {
                let candidate =
                    p.join("pfx/drive_c/Program Files (x86)/MumboJumbo/Myth III - The Wolf Age");
                if candidate.join("tags/small.tag").is_file() {
                    return candidate;
                }
            }
        }
    }
    PathBuf::from("Myth III")
}

pub fn m3_films_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("M3_FILMS_DIR") {
        return PathBuf::from(dir);
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join("myth/m3-films");
    }
    PathBuf::from("m3-films")
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ObjectDef {
    pub flags: u16,
    pub gravity: i16,
    pub elasticity: i16,
    pub terminal_velocity: i16,
    pub radius: i16,
    pub radius_range: i16,
    pub scale: i16,
    pub scale_range: i16,
    pub height: i16,
    pub effect_modifiers: [i16; 9],
    pub damage_threshold: i16,
}

pub const ATTACK_FLAG_INDIRECT: u16 = 0x0001;
pub const ATTACK_FLAG_USES_AMMO: u16 = 0x0010;
pub const ATTACK_FLAG_ALWAYS_IN_RANGE: u16 = 0x0040;
pub const ATTACK_FLAG_SPECIAL: u16 = 0x0080;
pub const ATTACK_FLAG_MISSILE: u16 = 0x0200;
pub const ATTACK_FLAG_DONT_HIT_ALLIES: u16 = 0x0400;
pub const ATTACK_FLAG_ONLY_VS_GIANT: u16 = 0x0800;
pub const ATTACK_FLAG_NOT_VS_GIANT: u16 = 0x1000;
pub const ATTACK_FLAG_FIXED_PITCH: u16 = 0x2000;
pub const ATTACK_FLAG_LOBBED: u16 = 0x8000;

pub const ATTACK_FLAG3C_FRIENDLY: u16 = 0x0001;
pub const ATTACK_FLAG3C_ONLY_VS_GROUND: u16 = 0x0002;
pub const ATTACK_FLAG3C_NOT_VS_GROUND: u16 = 0x0004;

pub const MONS_DEF_FLAG_FLOATS: u32 = 0x0000_0004;
pub const MONS_DEF_FLAG_FLYING: u32 = 0x0000_0008;
pub const MONS_DEF_FLAG_PASSES_OVER: u32 = 0x0000_0010;
pub const MONS_DEF_FLAG_UNDEAD: u32 = 0x0000_0400;
pub const MONS_DEF_FLAG_CANNOT_BE_AUTOTARGETED: u32 = 0x0000_0800;
pub const MONS_DEF_FLAG_GIANT: u32 = 0x0000_1000;
pub const MONS_DEF_FLAG_INVISIBLE_ON_OVERHEAD_MAP: u32 = 0x0001_0000;

#[derive(Debug, Clone, Copy, Default)]
pub struct MonsterAttackDef {
    pub flags: u16,
    pub miss_fraction: u16,
    pub projectile: Option<FourCC>,
    pub min_range: i16,
    pub max_range: i16,
    pub skan_state: u8,
    pub sequences: [(u16, i16); 4],
    pub repetitions: i16,
    pub velocity: i16,
    pub velocity_delta: i16,
    pub error: i16,
    pub recovery: i16,
    pub recovery_experience: i16,
    pub error_experience: i16,
    pub mana_cost: i16,
    pub flags_3c: u16,
}

impl MonsterAttackDef {
    pub fn from_bytes(raw: &[u8], base: usize) -> Self {
        if raw.len() < base + 0x40 {
            return Self::default();
        }
        let w = |off: usize| be_i16(raw, base + off).unwrap_or(0);
        let projectile = be_fourcc_opt(raw, base + 4);
        let mut sequences = [(0u16, -1i16); 4];
        for (j, slot) in sequences.iter_mut().enumerate() {
            *slot = (w(0x0c + j * 8) as u16, w(0x0e + j * 8));
        }
        Self {
            flags: w(0x00) as u16,
            miss_fraction: w(0x02) as u16,
            projectile,
            min_range: w(0x08),
            max_range: w(0x0a),
            skan_state: raw[base + 0x0c],
            sequences,
            repetitions: w(0x2c),
            velocity: w(0x2e),
            velocity_delta: w(0x30),
            error: w(0x32),
            recovery: w(0x34),
            recovery_experience: w(0x36),
            error_experience: w(0x38),
            mana_cost: w(0x3a),
            flags_3c: w(0x3c) as u16,
        }
    }

    pub fn from_mons(raw: &[u8], index: usize) -> Self {
        Self::from_bytes(raw, 0x8c + index * 0x40)
    }

    pub fn is_valid(&self) -> bool {
        self.projectile.is_some() || (self.flags & 0x20) != 0
    }

    pub fn is_special(&self) -> bool {
        (self.flags & ATTACK_FLAG_SPECIAL) != 0
    }

    pub fn is_lobbed(&self) -> bool {
        (self.flags & ATTACK_FLAG_LOBBED) != 0
    }

    pub fn first_sequence(&self) -> Option<i16> {
        self.sequences
            .iter()
            .find_map(|&(_, seq)| (seq >= 0).then_some(seq))
    }
}

pub const DAMAGE_FLAG_DELAYED_EXPLOSION: u16 = 0x0002;
pub const DAMAGE_FLAG_PROJECTILE: u16 = 0x0008;
pub const DAMAGE_FLAG_PARALYSIS: u16 = 0x0010;
pub const DAMAGE_FLAG_NO_FLINCH: u16 = 0x4000;
pub const DAMAGE_FLAG_PERMANENT: u16 = 0x0080;
pub const DAMAGE_FLAG_AREA: u16 = 0x1000;

pub const DAMAGE_TYPE_EXPLOSION: i16 = 0;
pub const DAMAGE_TYPE_MAGIC: i16 = 1;
pub const DAMAGE_TYPE_HOLDING: i16 = 2;
pub const DAMAGE_TYPE_HEALING_M3: i16 = 3;
pub const DAMAGE_TYPE_STONING: i16 = 6;
pub const DAMAGE_TYPE_LIGHTNING: i16 = 8;
pub const DAMAGE_TYPE_HEALING: i16 = 10;
pub const DAMAGE_TYPE_DREAM: i16 = 11;
pub const DAMAGE_TYPE_TAIN: i16 = 12;

pub const PROJ_FLAG_GUIDED: u32 = 0x0000_0002;
pub const PROJ_FLAG_ALIGN_VELOCITY: u32 = 0x0000_0200;
pub const PROJ_FLAG_DETONATES_AT_CREATION: u32 = 0x2000;
pub const PROJ_FLAG_NO_GROUND_ALIGN: u32 = 0x0008_0000;
pub const PROJ_FLAG_SPRITE_CONTRAIL: u32 = 0x0040_0000;
pub const PROJ_FLAG_LIGHTNING: u32 = 0x0100_0000;
pub const PROJ_FLAG_AUTO_TARGET: u32 = 0x0200_0000;
pub const PROJ_FLAG_SNAP_TO_TARGET: u32 = 0x2000_0000;
pub const PROJ_FLAG_MARK_TARGET: u32 = 0x4000_0000;
pub const PROJ_FLAG_DETONATES_WITHOUT_TARGET: u32 = 0x8000_0000;

#[derive(Debug, Clone, Copy, Default)]
pub struct LightningDef {
    pub flags: u32,
    pub dwell_time: i32,
    pub fade_time: i32,
    pub bolt_length: i32,
    pub velocity: i16,
    pub damage: DamageDef,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct DamageDef {
    pub damage_type: i16,
    pub flags: u16,
    pub damage_min: i16,
    pub damage_delta: i16,
    pub radius_min: i16,
    pub radius_delta: i16,
    pub rate_of_expansion: i16,
    pub velocity_scale: i16,
}

impl DamageDef {
    pub fn deals_damage(&self) -> bool {
        self.damage_type != -1
    }

    pub fn is_healing(&self) -> bool {
        self.damage_type == DAMAGE_TYPE_HEALING_M3
    }
}

pub const MONSTER_SOUND_SLOTS: usize = 10;

#[derive(Debug, Clone)]
pub struct MonsterDef {
    pub flags: u32,
    pub skmd_tag: Option<FourCC>,
    pub object_tag: Option<FourCC>,
    pub left_handed_fraction: u16,
    pub ambient_life_tag: Option<FourCC>,
    pub has_name_list: bool,
    pub prgr_exploding: Option<FourCC>,
    pub prgr_dying: Option<FourCC>,
    pub prgr_melee_death: Option<FourCC>,
    pub prgr_blocked: Option<FourCC>,
    pub prgr_entrance: Option<FourCC>,
    pub prgr_exit: Option<FourCC>,
    pub proj_ammo: Option<FourCC>,
    pub ammo_icon_tag: Option<FourCC>,
    pub sound_tags: [Option<FourCC>; MONSTER_SOUND_SLOTS],
    pub sound_types: [i8; MONSTER_SOUND_SLOTS],
    pub anim_states: Vec<i16>,
    pub attacks: [MonsterAttackDef; 4],
    pub impassable_mask: u16,
    pub raw: Vec<u8>,
}

impl MonsterDef {
    pub fn i16_at(&self, off: usize) -> i16 {
        be_i16(&self.raw, off).unwrap_or(0)
    }

    pub fn u16_at(&self, off: usize) -> u16 {
        be_u16(&self.raw, off).unwrap_or(0)
    }

    pub fn u8_at(&self, off: usize) -> u8 {
        self.raw.get(off).copied().unwrap_or(0)
    }

    pub fn sight_range(&self) -> i32 {
        i32::from(self.i16_at(0x78))
    }

    pub fn monster_class(&self) -> u16 {
        self.u16_at(0x1b6)
    }

    pub fn is_ambient(&self) -> bool {
        self.ambient_life_tag.is_some() || self.monster_class() == 5
    }

    pub fn is_invisible_on_overhead_map(&self) -> bool {
        (self.flags & MONS_DEF_FLAG_INVISIBLE_ON_OVERHEAD_MAP) != 0
    }

    pub fn explode_threshold(&self) -> u16 {
        self.u16_at(0x19c)
    }

    pub fn flinch_threshold(&self) -> u16 {
        self.u16_at(0x19e)
    }

    pub fn impassable_mask(&self) -> u16 {
        self.impassable_mask
    }

    pub fn sound_for(&self, sound_type: i8) -> Option<FourCC> {
        let slot = self.sound_types.iter().position(|&t| t == sound_type)?;
        self.sound_tags[slot]
    }
}

pub fn resolve_monster_group_sound(
    data: &M3Data,
    monsters: &[(FourCC, [i32; 3])],
    sound_type: i8,
) -> Option<(FourCC, [i32; 3])> {
    if monsters.is_empty() {
        return None;
    }
    let mut counts: Vec<(FourCC, usize, [i32; 3])> = Vec::new();
    for &(mons_tag, pos) in monsters {
        if let Some(entry) = counts.iter_mut().find(|e| e.0 == mons_tag) {
            entry.1 += 1;
        } else {
            counts.push((mons_tag, 1, pos));
        }
    }
    let (dom_tag, dom_count, dom_pos) = counts.into_iter().max_by_key(|e| e.1)?;
    let def = data.monster_defs.get(&dom_tag)?;
    let upgraded = if dom_count >= 3 {
        match sound_type {
            0 => 1,
            3 => 4,
            5 => 6,
            other => other,
        }
    } else {
        sound_type
    };
    let sound = def.sound_for(upgraded).or_else(|| {
        (upgraded != sound_type)
            .then(|| def.sound_for(sound_type))
            .flatten()
    })?;
    Some((sound, dom_pos))
}

#[derive(Debug, Clone)]
pub struct ProjectileDef {
    pub tag: M3ProjectileTag,
    pub raw: Vec<u8>,
}

impl ProjectileDef {
    pub fn i16_at(&self, off: usize) -> i16 {
        be_i16(&self.raw, off).unwrap_or(0)
    }

    pub fn u16_at(&self, off: usize) -> u16 {
        be_u16(&self.raw, off).unwrap_or(0)
    }

    pub fn u32_at(&self, off: usize) -> u32 {
        be_u32(&self.raw, off).unwrap_or(0)
    }

    pub fn damage(&self) -> DamageDef {
        let mut flags = self.u16_at(0x6a);
        if (self.tag.flags & PROJ_FLAG_DETONATES_AT_CREATION) == 0 {
            flags |= DAMAGE_FLAG_PROJECTILE;
        }
        DamageDef {
            damage_type: self.i16_at(0x68),
            flags,
            damage_min: self.i16_at(0x6c),
            damage_delta: self.i16_at(0x6e),
            radius_min: self.i16_at(0x70),
            radius_delta: self.i16_at(0x72),
            rate_of_expansion: self.i16_at(0x74),
            velocity_scale: self.i16_at(0x76),
        }
    }

    pub fn artifact_tag(&self) -> Option<FourCC> {
        be_fourcc_opt(&self.raw, 0x78)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ArtifactDef {
    pub flags: u32,
    pub monster_tag: Option<FourCC>,
    pub initial_charges: i16,
    pub random_charges: i16,
    pub effect_modifiers: [i16; 9],
    pub attack: MonsterAttackDef,
}

impl ArtifactDef {
    pub fn from_bytes(raw: &[u8]) -> Option<Self> {
        if raw.len() < 0x94 {
            return None;
        }
        let monster_tag = be_fourcc_opt(raw, 0x04);
        let mut effect_modifiers = [0x100i16; 9];
        for (i, slot) in effect_modifiers.iter_mut().enumerate() {
            *slot = be_i16(raw, 0x34 + i * 2).unwrap_or(0x100);
        }
        Some(Self {
            flags: be_u32(raw, 0x00).unwrap_or(0),
            monster_tag,
            initial_charges: be_i16(raw, 0x0a).unwrap_or(0),
            random_charges: be_i16(raw, 0x0c).unwrap_or(0),
            effect_modifiers,
            attack: MonsterAttackDef::from_bytes(raw, 0x54),
        })
    }
}

#[derive(Debug, Clone)]
pub struct SkmdCollisionBox {
    pub min: [i16; 3],
    pub max: [i16; 3],
    pub first_child: i16,
    pub child_count: i16,
    pub first_tri: i16,
    pub tri_count: i16,
}

#[derive(Debug, Clone)]
pub struct SkmdCollisionTri {
    pub normal: [i16; 3],
    pub edges: [[i16; 3]; 3],
    pub d_plane: i32,
    pub d_edges: [i32; 3],
}

#[derive(Debug, Clone)]
pub struct SkmdCollision {
    pub boxes: Vec<SkmdCollisionBox>,
    pub tris: Vec<SkmdCollisionTri>,
}

#[derive(Debug, Clone)]
pub struct SkmdSummary {
    pub skan_tag: Option<FourCC>,
    pub part_weights: Vec<u16>,
    pub part_txst_tags: Vec<Option<FourCC>>,
    pub part_attached_skmds: Vec<Vec<FourCC>>,
    pub part_attached_skmd_bones: Vec<Vec<u16>>,
    pub part_bone_skan_indices: Vec<Vec<i16>>,
    pub part_bounds: Vec<(i32, i32, i32)>,
    pub part_motion_scale: Vec<(u16, u16)>,
    pub part_scales: Vec<f32>,
    pub part_collision: Vec<Option<SkmdCollision>>,
}

#[derive(Debug, Clone, Default)]
pub struct SkanSimMeta {
    pub anim_fps: Vec<i16>,
    pub anim_blend: Vec<[f32; 3]>,
    pub state_flags: Vec<u16>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct WindDef {
    pub timer_base: i32,
    pub timer_range: i32,
    pub step: i32,
    pub base: [i32; 3],
    pub range: [i32; 3],
}

#[derive(Debug, Clone, Copy)]
pub struct ParticlePhaseDef {
    pub duration_base: i16,
    pub duration_range: i16,
    pub density_base: u16,
    pub density_range: u16,
    pub transition_base: i16,
    pub transition_range: i16,
}

#[derive(Debug, Clone, Copy)]
pub struct ParticleClockDef {
    pub flags: u32,
    pub x0_density: i16,
    pub x1_density: i16,
    pub y0_density: i16,
    pub y1_density: i16,
    pub phases: [ParticlePhaseDef; 2],
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MeshEffectDef {
    pub flags: u32,
    pub amplitude: i16,
    pub radius: i16,
    pub wavelength: i16,
    pub speed: i16,
    pub initial_distance: i16,
    pub camera_shake: i16,
}

pub struct M3Data {
    pub film: M3Recording,
    pub mesh: M3MeshTag,
    pub mesh_flags: u32,
    pub mesh_ceiling: i16,
    pub map_actions: MeshMapActions,
    pub wind_def: Option<WindDef>,
    pub wind_velocity: [i16; 3],
    pub formation_def: crate::formations::FormationDefinition,
    pub particle_clock_def: Option<ParticleClockDef>,
    pub particle_density_current: u16,
    pub media_projectile_groups: [Option<FourCC>; 16],
    pub scenery_defs: HashMap<FourCC, M3SceneryTag>,
    pub scenery_impact_prgr: HashMap<FourCC, FourCC>,
    pub scenery_projectile: HashMap<FourCC, FourCC>,
    pub scenery_netgame_flag: HashMap<FourCC, (i16, i16)>,
    pub alliances: [u16; 16],
    pub unit_defs: HashMap<FourCC, M3UnitTag>,
    pub monster_defs: HashMap<FourCC, MonsterDef>,
    pub object_defs: HashMap<FourCC, ObjectDef>,
    pub prgr_defs: HashMap<FourCC, ProjectileGroupDefinition>,
    pub meef_defs: HashMap<FourCC, MeshEffectDef>,
    pub proj_defs: HashMap<FourCC, ProjectileDef>,
    pub artifact_defs: HashMap<FourCC, ArtifactDef>,
    pub ligh_defs: HashMap<FourCC, LightningDef>,
    pub skmd_defs: HashMap<FourCC, SkmdSummary>,
    pub skan_defs: HashMap<FourCC, SkanTag>,
    pub skan_meta: HashMap<FourCC, SkanSimMeta>,
    pub txst_stack_counts: HashMap<FourCC, usize>,
    pub sound_subtitles: HashMap<FourCC, String>,
    pub sound_durations: HashMap<FourCC, i32>,
    pub(crate) flag_10_units: HashSet<FourCC>,
    mesh_cells_snapshot: std::sync::Mutex<Option<std::sync::Arc<Vec<mandrake_tag::Myth2Cell>>>>,
}

fn be_i16(b: &[u8], o: usize) -> Option<i16> {
    b.get(o..o.checked_add(2)?)
        .map(|s| i16::from_be_bytes([s[0], s[1]]))
}

fn be_u16(b: &[u8], o: usize) -> Option<u16> {
    b.get(o..o.checked_add(2)?)
        .map(|s| u16::from_be_bytes([s[0], s[1]]))
}

fn be_i32(b: &[u8], o: usize) -> Option<i32> {
    b.get(o..o.checked_add(4)?)
        .map(|s| i32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn be_u32(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o.checked_add(4)?)
        .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn be_fourcc_opt(b: &[u8], o: usize) -> Option<FourCC> {
    let s = b.get(o..o.checked_add(4)?)?;
    let arr = [s[0], s[1], s[2], s[3]];
    (arr != [0; 4] && arr != [0xff; 4]).then_some(FourCC(arr))
}

fn parse_skmd_collision(raw: &[u8]) -> Option<SkmdCollision> {
    let box_count = usize::from(be_u16(raw, 0x5e)?);
    if box_count == 0 {
        return None;
    }
    let uv_count = usize::from(be_u16(raw, 0x28)?);
    let bone_count = usize::from(be_u16(raw, 0x2c)?);
    let tri_count = usize::from(be_u16(raw, 0x5c)?);
    let uv_off = (0x17fusize.checked_add(bone_count.checked_mul(0xb0)?))? & !0xf;
    let boxes_off = uv_off.checked_add(uv_count.checked_mul(8)?)?;
    let tris_off = boxes_off.checked_add(box_count.checked_mul(0x14)?)?;
    let end = tris_off.checked_add(tri_count.checked_mul(0x28)?)?;
    if end > raw.len() {
        return None;
    }
    let mut boxes = Vec::with_capacity(box_count);
    for i in 0..box_count {
        let o = boxes_off + i * 0x14;
        boxes.push(SkmdCollisionBox {
            min: [be_i16(raw, o)?, be_i16(raw, o + 2)?, be_i16(raw, o + 4)?],
            max: [
                be_i16(raw, o + 6)?,
                be_i16(raw, o + 8)?,
                be_i16(raw, o + 10)?,
            ],
            first_child: be_i16(raw, o + 12)?,
            child_count: be_i16(raw, o + 14)?,
            first_tri: be_i16(raw, o + 16)?,
            tri_count: be_i16(raw, o + 18)?,
        });
    }
    let mut tris = Vec::with_capacity(tri_count);
    for i in 0..tri_count {
        let o = tris_off + i * 0x28;
        tris.push(SkmdCollisionTri {
            normal: [be_i16(raw, o)?, be_i16(raw, o + 2)?, be_i16(raw, o + 4)?],
            edges: [
                [
                    be_i16(raw, o + 6)?,
                    be_i16(raw, o + 8)?,
                    be_i16(raw, o + 10)?,
                ],
                [
                    be_i16(raw, o + 12)?,
                    be_i16(raw, o + 14)?,
                    be_i16(raw, o + 16)?,
                ],
                [
                    be_i16(raw, o + 18)?,
                    be_i16(raw, o + 20)?,
                    be_i16(raw, o + 22)?,
                ],
            ],
            d_plane: be_i32(raw, o + 24)?,
            d_edges: [
                be_i32(raw, o + 28)?,
                be_i32(raw, o + 32)?,
                be_i32(raw, o + 36)?,
            ],
        });
    }
    Some(SkmdCollision { boxes, tris })
}

fn load_tag(archive: &TagArchive, group: FourCC, id: FourCC) -> Option<Vec<u8>> {
    let entry = archive.find_tag_by_id(group, id)?;
    archive.get_tag_data(entry).ok()
}

fn parse_skan_sim_meta(b: &[u8], skan: &SkanTag) -> SkanSimMeta {
    use mandrake_tag::m3::{SkanAnimation, SkanBone, SkanFrame, SkanState};
    let bone_count = skan.bones.len();
    let anim_count = skan.animations.len();
    let state_count = skan.states.len();
    let mut pos = SkanTag::HEADER_SIZE
        .saturating_add(bone_count.saturating_mul(SkanBone::SIZE))
        .saturating_add(anim_count.saturating_add(state_count).saturating_mul(4));
    let frame_stride = SkanFrame::stride(bone_count).unwrap_or(SkanFrame::HEADER_SIZE);

    let mut anim_fps = Vec::with_capacity(anim_count);
    let mut anim_blend = Vec::with_capacity(anim_count);
    for anim in &skan.animations {
        let fps = pos
            .checked_add(0x44)
            .and_then(|o| be_i16(b, o))
            .unwrap_or(0);
        let blend_in = pos
            .checked_add(0x48)
            .and_then(|o| be_u32(b, o))
            .map(f32::from_bits)
            .unwrap_or(0.0);
        let blend_out_mid = pos
            .checked_add(0x4c)
            .and_then(|o| be_u32(b, o))
            .map(f32::from_bits)
            .unwrap_or(0.0);
        let blend_out_end = pos
            .checked_add(0x50)
            .and_then(|o| be_u32(b, o))
            .map(f32::from_bits)
            .unwrap_or(0.0);
        anim_fps.push(fps);
        anim_blend.push([blend_in, blend_out_mid, blend_out_end]);
        pos = pos
            .saturating_add(SkanAnimation::HEADER_SIZE)
            .saturating_add(usize::from(anim.frame_count).saturating_mul(frame_stride));
    }

    let mut state_flags = Vec::with_capacity(state_count);
    for state in &skan.states {
        let flags = pos
            .checked_add(0x42)
            .and_then(|o| be_u16(b, o))
            .unwrap_or(0);
        state_flags.push(flags);
        pos = pos
            .saturating_add(SkanState::HEADER_SIZE)
            .saturating_add(state.anims.len().saturating_mul(SkanState::ENTRY_SIZE));
    }

    SkanSimMeta {
        anim_fps,
        anim_blend,
        state_flags,
    }
}

pub const M3_SOLO_OPTIONS_BASE: u32 = 0x60bc;
pub const M3_SOLO_OPTIONS_CARRY_VETERANS: u32 = 0x60fc;

pub fn default_solo_players() -> Vec<M3PlayerInfo> {
    vec![
        M3PlayerInfo {
            slot: 0,
            team: 0,
            field_02: 0,
            flags: 0,
            captain: -1,
            net_id: 0,
            name: "Light".to_owned(),
            team_name: String::new(),
            primary_color: [0xffff, 0xffff, 0xffff],
            secondary_color: [0xffff, 0xffff, 0xffff],
        },
        M3PlayerInfo {
            slot: 1,
            team: 1,
            field_02: 1,
            flags: 0,
            captain: -1,
            net_id: 0,
            name: "Dark".to_owned(),
            team_name: String::new(),
            primary_color: [0x4000, 0x4000, 0x4000],
            secondary_color: [0x4000, 0x4000, 0x4000],
        },
        M3PlayerInfo {
            slot: 2,
            team: 2,
            field_02: 1,
            flags: 0,
            captain: -1,
            net_id: 0,
            name: "Neutral".to_owned(),
            team_name: String::new(),
            primary_color: [0x4000, 0x0000, 0x0000],
            secondary_color: [0x4000, 0x0000, 0x0000],
        },
    ]
}

impl M3Data {
    pub(crate) fn snapshot_mesh_cells(&self) -> std::sync::Arc<Vec<mandrake_tag::Myth2Cell>> {
        let mut guard = self
            .mesh_cells_snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(ref arc) = *guard {
            return std::sync::Arc::clone(arc);
        }
        let arc = std::sync::Arc::new(self.mesh.mesh.cells.clone());
        *guard = Some(std::sync::Arc::clone(&arc));
        arc
    }

    pub(crate) fn mesh_cells_mut(&mut self) -> &mut [mandrake_tag::Myth2Cell] {
        *self
            .mesh_cells_snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        &mut self.mesh.mesh.cells
    }

    pub(crate) fn restore_mesh_cells(
        &mut self,
        cells: &std::sync::Arc<Vec<mandrake_tag::Myth2Cell>>,
    ) {
        let mut guard = self
            .mesh_cells_snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard
            .as_ref()
            .is_some_and(|cur| std::sync::Arc::ptr_eq(cur, cells))
        {
            return;
        }
        self.mesh.mesh.cells = (**cells).clone();
        *guard = Some(std::sync::Arc::clone(cells));
    }

    pub fn load(game_dir: &Path, film_bytes: &[u8]) -> Result<Self, Stop> {
        let film = M3Recording::from_bytes(film_bytes)
            .map_err(|e| Stop::new(0, format!("data: recording parse: {e}")))?;
        let archive = open_m3_tags(game_dir)
            .map_err(|e| Stop::new(0, format!("data: open archives: {e}")))?;
        Self::load_from_archive(&archive, film)
    }

    pub fn load_bytes_from_archive(archive: &TagArchive, film_bytes: &[u8]) -> Result<Self, Stop> {
        let film = M3Recording::from_bytes(film_bytes)
            .map_err(|e| Stop::new(0, format!("data: recording parse: {e}")))?;
        Self::load_from_archive(archive, film)
    }

    pub fn load_network(archive: &TagArchive, mut header: M3RecordingHeader) -> Result<Self, Stop> {
        header.mode = 1;
        let film = M3Recording {
            header,
            tick_commands: Vec::new(),
        };
        Self::load_from_archive(archive, film)
    }

    pub fn teams_are_allied(&self, a: i16, b: i16) -> bool {
        if a == b {
            return true;
        }
        if let (Ok(ai), Ok(bi)) = (usize::try_from(a), usize::try_from(b))
            && ai < 16
            && bi < 16
        {
            return (self.alliances[ai] & (1u16 << bi)) != 0;
        }
        false
    }

    pub fn break_all_alliances(&mut self) -> bool {
        let any = self
            .alliances
            .iter()
            .enumerate()
            .any(|(i, &mask)| (mask & !(1u16 << i)) != 0);
        if any {
            self.alliances = [0; 16];
        }
        any
    }

    pub fn load_solo(
        archive: &TagArchive,
        mesh_id: FourCC,
        difficulty: u8,
        random_seed: u32,
    ) -> Result<Self, String> {
        Self::load_solo_with_veterans(archive, mesh_id, difficulty, random_seed, &[])
    }

    pub fn load_solo_with_veterans(
        archive: &TagArchive,
        mesh_id: FourCC,
        difficulty: u8,
        random_seed: u32,
        veterans: &[M3MonsterInitializer],
    ) -> Result<Self, String> {
        let game_options_flags = if veterans.is_empty() {
            M3_SOLO_OPTIONS_BASE
        } else {
            M3_SOLO_OPTIONS_CARRY_VETERANS
        };
        let film = M3Recording {
            header: M3RecordingHeader {
                name: String::new(),
                tag_type: M3RecordingHeader::TAG_TYPE,
                tag_id: mesh_id,
                version: 3,
                sub_version: 0,
                commands_offset: M3RecordingHeader::FIXED_HEADER_SIZE as u32,
                end_tick: u32::MAX,
                mode: 2,
                game_type: 13,
                game_options_flags,
                time_limit: 0,
                mesh_tag_id: mesh_id,
                difficulty: i16::from(difficulty),
                max_players: 16,
                team_size: -1,
                initial_seed: random_seed,
                planning_time: 0,
                local_player: 0,
                timestamp: String::new(),
                active_plugins: Vec::new(),
                players: default_solo_players(),
                thumbnail: None,
                monster_initializers: veterans.to_vec(),
            },
            tick_commands: Vec::new(),
        };
        Self::load_from_archive(archive, film).map_err(|s| s.reason)
    }

    pub fn load_from_archive(archive: &TagArchive, film: M3Recording) -> Result<Self, Stop> {
        let mesh_bytes =
            load_tag(archive, FourCC(*b"mesh"), film.header.mesh_tag_id).ok_or_else(|| {
                Stop::new(0, format!("data: missing mesh {}", film.header.mesh_tag_id))
            })?;
        let mesh_flags = be_u32(&mesh_bytes, 0x4c).unwrap_or(0);
        let mesh_ceiling = be_i16(&mesh_bytes, 0x70).unwrap_or(0);
        let mesh = M3MeshTag::from_bytes(&mesh_bytes)
            .map_err(|e| Stop::new(0, format!("data: mesh parse: {e}")))?;
        let w = usize::from(mesh.mesh.cell_width);
        let h = usize::from(mesh.mesh.cell_height);
        if w == 0 || h == 0 || w.checked_mul(h) != Some(mesh.mesh.cells.len()) {
            return Err(Stop::new(
                0,
                format!(
                    "data: invalid mesh dimensions {}x{} ({} cells)",
                    mesh.mesh.cell_width,
                    mesh.mesh.cell_height,
                    mesh.mesh.cells.len()
                ),
            ));
        }
        let map_actions = MeshMapActions::from_mesh_bytes(&mesh_bytes)
            .map_err(|e| Stop::new(0, format!("data: map_actions parse: {e}")))?;

        let wind_tag = be_fourcc_opt(&mesh_bytes, 0xe4);
        let wind_def = wind_tag
            .and_then(|id| load_tag(archive, FourCC(*b"wind"), id))
            .filter(|b| b.len() >= 0x28)
            .map(|b| WindDef {
                timer_base: be_i32(&b, 0x04).unwrap_or(0),
                timer_range: be_i32(&b, 0x08).unwrap_or(0),
                step: be_i32(&b, 0x0c).unwrap_or(0),
                base: [
                    be_i32(&b, 0x10).unwrap_or(0),
                    be_i32(&b, 0x14).unwrap_or(0),
                    be_i32(&b, 0x18).unwrap_or(0),
                ],
                range: [
                    be_i32(&b, 0x1c).unwrap_or(0),
                    be_i32(&b, 0x20).unwrap_or(0),
                    be_i32(&b, 0x24).unwrap_or(0),
                ],
            });

        let formation_def = load_tag(archive, FourCC(*b"form"), FourCC(*b"info"))
            .filter(|b| b.len() >= 40)
            .map(|b| {
                let mut fields = [0i16; 20];
                for (i, slot) in fields.iter_mut().enumerate() {
                    *slot = be_i16(&b, i * 2).unwrap_or(0);
                }
                crate::formations::FormationDefinition { fields }
            })
            .unwrap_or(crate::formations::FormationDefinition::STATIC_DEFAULT);

        let particle_clock_def = mesh
            .weather_tag
            .and_then(|id| load_tag(archive, FourCC(*b"part"), id))
            .filter(|b| b.len() >= 0x54)
            .map(|b| {
                let read_phase = |off: usize| ParticlePhaseDef {
                    duration_base: be_i16(&b, off).unwrap_or(0),
                    duration_range: be_i16(&b, off + 2).unwrap_or(0),
                    density_base: be_i16(&b, off + 4).unwrap_or(0) as u16,
                    density_range: be_i16(&b, off + 6).unwrap_or(0) as u16,
                    transition_base: be_i16(&b, off + 8).unwrap_or(0),
                    transition_range: be_i16(&b, off + 10).unwrap_or(0),
                };
                ParticleClockDef {
                    flags: be_u32(&b, 0x00).unwrap_or(0),
                    x0_density: be_i16(&b, 0x34).unwrap_or(0),
                    x1_density: be_i16(&b, 0x36).unwrap_or(0),
                    y0_density: be_i16(&b, 0x38).unwrap_or(0),
                    y1_density: be_i16(&b, 0x3a).unwrap_or(0),
                    phases: [read_phase(0x3c), read_phase(0x48)],
                }
            });

        let media_projectile_groups = mesh
            .media_tag
            .and_then(|id| {
                load_tag(archive, FourCC(*b"medi"), id)
                    .and_then(|b| MediaDefinition::from_bytes(id, &b).ok())
            })
            .map_or([None; 16], |m| m.projectile_groups);

        let flag_10_units: HashSet<FourCC> = mesh
            .mesh
            .palettes
            .iter()
            .filter(|p| p.marker_type == 3 && (p.flags & 0x10) != 0)
            .map(|p| p.tag_id)
            .collect();

        let mut data = Self {
            film,
            mesh,
            mesh_flags,
            mesh_ceiling,
            map_actions,
            wind_def,
            wind_velocity: [0, 0, 0],
            formation_def,
            particle_clock_def,
            particle_density_current: 0,
            media_projectile_groups,
            scenery_defs: HashMap::new(),
            scenery_impact_prgr: HashMap::new(),
            scenery_projectile: HashMap::new(),
            scenery_netgame_flag: HashMap::new(),
            alliances: [0; 16],
            unit_defs: HashMap::new(),
            monster_defs: HashMap::new(),
            object_defs: HashMap::new(),
            prgr_defs: HashMap::new(),
            meef_defs: HashMap::new(),
            proj_defs: HashMap::new(),
            artifact_defs: HashMap::new(),
            ligh_defs: HashMap::new(),
            skmd_defs: HashMap::new(),
            skan_defs: HashMap::new(),
            skan_meta: HashMap::new(),
            txst_stack_counts: HashMap::new(),
            sound_subtitles: HashMap::new(),
            sound_durations: HashMap::new(),
            flag_10_units,
            mesh_cells_snapshot: std::sync::Mutex::new(None),
        };

        let mut visiting = HashSet::new();

        for pg in media_projectile_groups.into_iter().flatten() {
            data.load_prgr(archive, pg, &mut visiting);
        }
        for internal_pg in [b"inhs", b"inhe", b"inps", b"inpe"] {
            data.load_prgr(archive, FourCC(*internal_pg), &mut visiting);
        }
        for internal_proj in [b"indc", b"inst"] {
            data.load_proj(archive, FourCC(*internal_proj), &mut visiting);
        }

        let palettes: Vec<(i16, FourCC)> = data
            .mesh
            .mesh
            .palettes
            .iter()
            .map(|p| (p.marker_type, p.tag_id))
            .collect();

        for (marker_type, tag_id) in palettes {
            match marker_type {
                1 => data.load_scenery(archive, tag_id, &mut visiting),
                3 => data.load_unit(archive, tag_id, &mut visiting),
                9 => data.load_proj(archive, tag_id, &mut visiting),
                _ => {}
            }
        }

        let init_units: Vec<FourCC> = data
            .film
            .header
            .monster_initializers
            .iter()
            .map(|i| i.unit_tag)
            .collect();
        for unit_id in init_units {
            data.load_unit(archive, unit_id, &mut visiting);
        }

        let scen_tags: Vec<FourCC> = data
            .map_actions
            .actions
            .iter()
            .flat_map(|a| a.parameters.iter())
            .filter(|p| &p.name.0 == b"scen")
            .flat_map(|p| p.values.iter().copied())
            .map(|raw| FourCC(raw.to_be_bytes()))
            .collect();
        for scen_id in scen_tags {
            data.load_scenery(archive, scen_id, &mut visiting);
        }

        let sound_tags: Vec<FourCC> = data
            .map_actions
            .actions
            .iter()
            .flat_map(|a| a.parameters.iter())
            .filter(|p| &p.name.0 == b"soun")
            .flat_map(|p| p.values.iter().copied())
            .map(|raw| FourCC(raw.to_be_bytes()))
            .collect();
        for sound_id in sound_tags {
            if !data.sound_subtitles.contains_key(&sound_id)
                && let Some(text) = resolve_sound_subtitle(archive, sound_id)
            {
                data.sound_subtitles.insert(sound_id, text);
            }
            if !data.sound_durations.contains_key(&sound_id)
                && let Some(ticks) = resolve_sound_duration_ticks(archive, sound_id)
            {
                data.sound_durations.insert(sound_id, ticks);
            }
        }

        Ok(data)
    }

    fn load_object(&mut self, archive: &TagArchive, id: FourCC) {
        if self.object_defs.contains_key(&id) {
            return;
        }
        if let Some(b) = load_tag(archive, FourCC(*b"obje"), id)
            && b.len() >= 0x16
        {
            let mut effect_modifiers = [0x100i16; 9];
            for (i, slot) in effect_modifiers.iter_mut().enumerate() {
                if let Some(v) = be_i16(&b, 0x10 + i * 2) {
                    *slot = v;
                }
            }
            self.object_defs.insert(
                id,
                ObjectDef {
                    flags: be_u16(&b, 0x00).unwrap_or(0),
                    gravity: be_i16(&b, 0x02).unwrap_or(0),
                    elasticity: be_i16(&b, 0x04).unwrap_or(0),
                    terminal_velocity: be_i16(&b, 0x06).unwrap_or(0),
                    radius: be_i16(&b, 0x08).unwrap_or(0),
                    radius_range: be_i16(&b, 0x0a).unwrap_or(0),
                    scale: be_i16(&b, 0x0c).unwrap_or(0),
                    scale_range: be_i16(&b, 0x0e).unwrap_or(0),
                    height: be_i16(&b, 0x10).unwrap_or(0),
                    effect_modifiers,
                    damage_threshold: be_i16(&b, 0x30).unwrap_or(0),
                },
            );
        }
    }

    fn load_skan(
        &mut self,
        archive: &TagArchive,
        id: FourCC,
        visiting: &mut HashSet<(FourCC, FourCC)>,
    ) {
        let key = (FourCC(*b"skan"), id);
        if self.skan_defs.contains_key(&id) || !visiting.insert(key) {
            return;
        }
        if let Some(b) = load_tag(archive, FourCC(*b"skan"), id)
            && let Ok(skan) = SkanTag::from_bytes(&b)
        {
            let mut event_projs = Vec::new();
            let mut event_skmds = Vec::new();
            for anim in &skan.animations {
                for frame in &anim.frames {
                    let event_type = frame.header_words[2] >> 12;
                    if event_type == 6 || event_type == 2 {
                        let w4 = frame.header_words[4];
                        let w5 = frame.header_words[5];
                        let tag = FourCC([(w4 >> 8) as u8, w4 as u8, (w5 >> 8) as u8, w5 as u8]);
                        if tag.0 != [0, 0, 0, 0] && tag.0 != [0xff, 0xff, 0xff, 0xff] {
                            if event_type == 6 {
                                event_projs.push(tag);
                            } else {
                                event_skmds.push(tag);
                            }
                        }
                    }
                }
            }
            let meta = parse_skan_sim_meta(&b, &skan);
            self.skan_meta.insert(id, meta);
            self.skan_defs.insert(id, skan);
            for proj_id in event_projs {
                self.load_proj(archive, proj_id, visiting);
            }
            for skmd_id in event_skmds {
                self.load_skmd(archive, skmd_id, visiting);
            }
        }
        visiting.remove(&key);
    }

    fn load_proj(
        &mut self,
        archive: &TagArchive,
        id: FourCC,
        visiting: &mut HashSet<(FourCC, FourCC)>,
    ) {
        let key = (FourCC(*b"proj"), id);
        if self.proj_defs.contains_key(&id) || !visiting.insert(key) {
            return;
        }
        if let Some(pb) = load_tag(archive, FourCC(*b"proj"), id)
            && let Ok(tag) = M3ProjectileTag::from_bytes(id, &pb)
        {
            if let Some(skmd_id) = tag.skmd_tag {
                self.load_skmd(archive, skmd_id, visiting);
            }
            if let Some(obj_id) = tag.object_tag {
                self.load_object(archive, obj_id);
            }
            let det_group = tag.detonation_group;
            let contrail_proj = if (tag.flags & PROJ_FLAG_SPRITE_CONTRAIL) == 0 {
                tag.contrail_or_sprite_tag
            } else {
                None
            };
            let ligh_tag = tag.lightning_tag;
            let sec_proj = tag.secondary_projectile;
            let sec_group = tag.secondary_group;
            let pdef = ProjectileDef { tag, raw: pb };
            let arti_tag = pdef.artifact_tag();
            self.proj_defs.insert(id, pdef);
            if let Some(lg) = ligh_tag {
                self.load_ligh(archive, lg);
            }
            if let Some(pg) = det_group {
                self.load_prgr(archive, pg, visiting);
            }
            if let Some(cp) = contrail_proj {
                self.load_proj(archive, cp, visiting);
            }
            if let Some(sp) = sec_proj {
                self.load_proj(archive, sp, visiting);
            }
            if let Some(sg) = sec_group {
                self.load_prgr(archive, sg, visiting);
            }
            if let Some(at) = arti_tag {
                self.load_arti(archive, at, visiting);
            }
        }
        visiting.remove(&key);
    }

    fn load_arti(
        &mut self,
        archive: &TagArchive,
        id: FourCC,
        visiting: &mut HashSet<(FourCC, FourCC)>,
    ) {
        let key = (FourCC(*b"arti"), id);
        if self.artifact_defs.contains_key(&id) || !visiting.insert(key) {
            return;
        }
        if let Some(b) = load_tag(archive, FourCC(*b"arti"), id)
            && let Some(def) = ArtifactDef::from_bytes(&b)
        {
            let atk_proj = def.attack.projectile;
            self.artifact_defs.insert(id, def);
            if let Some(pid) = atk_proj {
                self.load_proj(archive, pid, visiting);
            }
        }
        visiting.remove(&key);
    }

    fn load_ligh(&mut self, archive: &TagArchive, id: FourCC) {
        if self.ligh_defs.contains_key(&id) {
            return;
        }
        if let Some(b) = load_tag(archive, FourCC(*b"ligh"), id)
            && b.len() >= 0x1c
        {
            let damage = if b.len() >= 0x38 {
                DamageDef {
                    damage_type: be_i16(&b, 0x28).unwrap_or(-1),
                    flags: be_u16(&b, 0x2a).unwrap_or(0),
                    damage_min: be_i16(&b, 0x2c).unwrap_or(0),
                    damage_delta: be_i16(&b, 0x2e).unwrap_or(0),
                    radius_min: be_i16(&b, 0x30).unwrap_or(0),
                    radius_delta: be_i16(&b, 0x32).unwrap_or(0),
                    rate_of_expansion: be_i16(&b, 0x34).unwrap_or(0),
                    velocity_scale: be_i16(&b, 0x36).unwrap_or(0),
                }
            } else {
                DamageDef {
                    damage_type: -1,
                    ..DamageDef::default()
                }
            };
            self.ligh_defs.insert(
                id,
                LightningDef {
                    flags: be_u32(&b, 0x00).unwrap_or(0),
                    dwell_time: be_i32(&b, 0x08).unwrap_or(0),
                    fade_time: be_i32(&b, 0x0c).unwrap_or(0),
                    bolt_length: be_i32(&b, 0x10).unwrap_or(0),
                    velocity: be_i16(&b, 0x1a).unwrap_or(0),
                    damage,
                },
            );
        }
    }

    fn load_prgr(
        &mut self,
        archive: &TagArchive,
        id: FourCC,
        visiting: &mut HashSet<(FourCC, FourCC)>,
    ) {
        let key = (FourCC(*b"prgr"), id);
        if self.prgr_defs.contains_key(&id) || !visiting.insert(key) {
            return;
        }
        if let Some(b) = load_tag(archive, FourCC(*b"prgr"), id)
            && let Ok(prgr) = ProjectileGroupDefinition::from_bytes(id, &b)
        {
            if let Some(meef_id) = prgr.mesh_effect {
                self.load_meef(archive, meef_id);
            }
            let proj_ids: Vec<FourCC> = prgr
                .parts
                .iter()
                .flat_map(|p| [p.projectile, p.projectile_18])
                .flatten()
                .collect();
            self.prgr_defs.insert(id, prgr);
            for pid in proj_ids {
                self.load_proj(archive, pid, visiting);
            }
        }
        visiting.remove(&key);
    }

    fn load_meef(&mut self, archive: &TagArchive, id: FourCC) {
        if self.meef_defs.contains_key(&id) {
            return;
        }
        if let Some(b) = load_tag(archive, FourCC(*b"meef"), id)
            && b.len() >= 0x10
        {
            self.meef_defs.insert(
                id,
                MeshEffectDef {
                    flags: be_u32(&b, 0x00).unwrap_or(0),
                    amplitude: be_i16(&b, 0x04).unwrap_or(0),
                    radius: be_i16(&b, 0x06).unwrap_or(0),
                    wavelength: be_i16(&b, 0x08).unwrap_or(0),
                    speed: be_i16(&b, 0x0a).unwrap_or(0),
                    initial_distance: be_i16(&b, 0x0c).unwrap_or(0),
                    camera_shake: be_i16(&b, 0x0e).unwrap_or(-1),
                },
            );
        }
    }

    fn load_txst(&mut self, archive: &TagArchive, id: FourCC) {
        if self.txst_stack_counts.contains_key(&id) {
            return;
        }
        if let Some(tb) = load_tag(archive, FourCC(*b"txst"), id)
            && let Ok(txst) = TxstTag::from_bytes(&tb)
        {
            self.txst_stack_counts.insert(id, txst.stacks.len());
        }
    }

    fn load_skmd(
        &mut self,
        archive: &TagArchive,
        id: FourCC,
        visiting: &mut HashSet<(FourCC, FourCC)>,
    ) {
        let key = (FourCC(*b"skmd"), id);
        if self.skmd_defs.contains_key(&id) || !visiting.insert(key) {
            return;
        }
        if let Some(b) = load_tag(archive, FourCC(*b"skmd"), id)
            && let Ok(skmd) = SkmdTag::from_bytes(&b)
        {
            if let Some(skan_id) = skmd.skan_tag {
                self.load_skan(archive, skan_id, visiting);
            }
            let skan_tag = skmd.skan_tag;
            let mut part_weights = Vec::with_capacity(skmd.parts.len());
            let mut part_txst_tags = Vec::with_capacity(skmd.parts.len());
            let mut part_attached_skmds = Vec::with_capacity(skmd.parts.len());
            let mut part_attached_skmd_bones = Vec::with_capacity(skmd.parts.len());
            let mut part_bone_skan_indices = Vec::with_capacity(skmd.parts.len());
            let mut part_bounds = Vec::with_capacity(skmd.parts.len());
            let mut part_motion_scale = Vec::with_capacity(skmd.parts.len());
            let mut part_scales = Vec::with_capacity(skmd.parts.len());
            let mut part_collision = Vec::with_capacity(skmd.parts.len());
            for (i, part) in skmd.parts.iter().enumerate() {
                let desc_off = 0x0c + i * 16;
                let w = be_u16(&b, desc_off + 10).unwrap_or(1);
                part_weights.push(w);
                if let Some(txst_id) = part.texture_stack {
                    self.load_txst(archive, txst_id);
                }
                part_txst_tags.push(part.texture_stack);
                let bound_r = be_i32(&part.raw_data, 0x38).unwrap_or(0);
                let bound_min_z = be_i32(&part.raw_data, 0x3c).unwrap_or(0);
                let bound_max_z = be_i32(&part.raw_data, 0x40).unwrap_or(0);
                part_bounds.push((bound_r, bound_min_z, bound_max_z));
                let scale_mul = be_u16(&part.raw_data, 0x30).unwrap_or(0);
                let scale_shift = be_u16(&part.raw_data, 0x32).unwrap_or(0);
                part_motion_scale.push((scale_mul, scale_shift));
                part_scales.push(part.scale);
                part_collision.push(parse_skmd_collision(&part.raw_data));
                let mut bone_skan = Vec::with_capacity(part.bones.len());
                let mut any_name_match = false;
                let skan_bones = skan_tag
                    .and_then(|sid| self.skan_defs.get(&sid))
                    .map(|s| s.bones.as_slice());
                for bone in &part.bones {
                    let found = skan_bones.and_then(|sb| {
                        sb.iter()
                            .position(|b| b.name.eq_ignore_ascii_case(&bone.name))
                    });
                    if found.is_some() {
                        any_name_match = true;
                    }
                    bone_skan.push(found.map_or(-1i16, |idx| idx as i16));
                }
                if !any_name_match && skan_bones.is_some_and(|sb| sb.len() == part.bones.len()) {
                    for (bi, slot) in bone_skan.iter_mut().enumerate() {
                        *slot = bi as i16;
                    }
                }
                part_bone_skan_indices.push(bone_skan);
                let mut attached = Vec::new();
                let mut attached_bones = Vec::new();
                for (bi, bone) in part.bones.iter().enumerate() {
                    if (bone.flags & 0x3) != 0 {
                        continue;
                    }
                    let base = 0x170 + bi * 0xb0;
                    if let Some(child_id) = be_fourcc_opt(&part.raw_data, base + 0x74) {
                        attached.push(child_id);
                        attached_bones.push(bi as u16);
                    }
                }
                for &child_id in &attached {
                    self.load_skmd(archive, child_id, visiting);
                }
                part_attached_skmds.push(attached);
                part_attached_skmd_bones.push(attached_bones);
            }
            self.skmd_defs.insert(
                id,
                SkmdSummary {
                    skan_tag,
                    part_weights,
                    part_txst_tags,
                    part_attached_skmds,
                    part_attached_skmd_bones,
                    part_bone_skan_indices,
                    part_bounds,
                    part_motion_scale,
                    part_scales,
                    part_collision,
                },
            );
        }
        visiting.remove(&key);
    }

    fn load_scenery(
        &mut self,
        archive: &TagArchive,
        id: FourCC,
        visiting: &mut HashSet<(FourCC, FourCC)>,
    ) {
        let key = (FourCC(*b"scen"), id);
        if self.scenery_defs.contains_key(&id) || !visiting.insert(key) {
            return;
        }
        if let Some(sb) = load_tag(archive, FourCC(*b"scen"), id)
            && let Ok(scen) = M3SceneryTag::from_bytes(&sb)
        {
            if let Some(obj_id) = scen.object_tag {
                self.load_object(archive, obj_id);
            }
            if let Some(skmd_id) = scen.intact_skmd {
                self.load_skmd(archive, skmd_id, visiting);
            }
            if let Some(skmd_id) = scen.destroyed_skmd {
                self.load_skmd(archive, skmd_id, visiting);
            }
            if let Some(proj_id) = be_fourcc_opt(&sb, 0x0c) {
                self.load_proj(archive, proj_id, visiting);
                if self.proj_defs.contains_key(&proj_id) {
                    self.scenery_projectile.insert(id, proj_id);
                }
            }
            if let Some(pg_id) = be_fourcc_opt(&sb, 0x18) {
                self.load_prgr(archive, pg_id, visiting);
                self.scenery_impact_prgr.insert(id, pg_id);
            }
            if let Some(pg_id) = scen.destroyed_projectile_group {
                self.load_prgr(archive, pg_id, visiting);
            }
            if (scen.flags & 0x8) != 0 {
                let flag_type = be_i16(&sb, 0x10).unwrap_or(-1);
                let flag_number = be_i16(&sb, 0x12).unwrap_or(-1);
                self.scenery_netgame_flag
                    .insert(id, (flag_type, flag_number));
            }
            self.scenery_defs.insert(id, scen);
        }
        visiting.remove(&key);
    }

    fn load_unit(
        &mut self,
        archive: &TagArchive,
        unit_id: FourCC,
        visiting: &mut HashSet<(FourCC, FourCC)>,
    ) {
        let key = (FourCC(*b"unit"), unit_id);
        if self.unit_defs.contains_key(&unit_id) || !visiting.insert(key) {
            return;
        }
        if let Some(ub) = load_tag(archive, FourCC(*b"unit"), unit_id)
            && let Ok(unit) = M3UnitTag::from_bytes(&ub)
        {
            let mons_id = unit.monster_tag;
            if let Some(txst_id) = unit.portrait_txst {
                self.load_txst(archive, txst_id);
            }
            if !self.monster_defs.contains_key(&mons_id)
                && let Some(mb) = load_tag(archive, FourCC(*b"mons"), mons_id)
                && let Ok(vis) = M3MonsterVisuals::from_bytes(&mb)
            {
                let optional_fourcc = |off: usize| be_fourcc_opt(&mb, off);
                let left_handed_fraction = be_u16(&mb, 0x80).unwrap_or(0);
                let ambient_life_tag = optional_fourcc(0x18c);
                let prgr_exploding = optional_fourcc(0x194);
                let prgr_dying = optional_fourcc(0x1a0);
                let prgr_melee_death = optional_fourcc(0x1a4);
                let prgr_blocked = optional_fourcc(0x1e8);
                let proj_ammo = optional_fourcc(0x1ec);
                let ammo_icon_tag = optional_fourcc(0x228);
                let prgr_entrance = optional_fourcc(0x204);
                let prgr_exit = optional_fourcc(0x208);
                let has_name_list = be_fourcc_opt(&mb, 0x3e0).is_some();
                if let Some(obj_id) = vis.object_tag {
                    self.load_object(archive, obj_id);
                }
                if let Some(skmd_id) = vis.skmd_tag {
                    self.load_skmd(archive, skmd_id, visiting);
                }
                for pg in [
                    prgr_exploding,
                    prgr_dying,
                    prgr_melee_death,
                    prgr_blocked,
                    prgr_entrance,
                    prgr_exit,
                ]
                .into_iter()
                .flatten()
                {
                    self.load_prgr(archive, pg, visiting);
                }
                if let Some(proj_id) = proj_ammo {
                    self.load_proj(archive, proj_id, visiting);
                }
                for atk_off in [0x90usize, 0xd0, 0x110, 0x150] {
                    if let Some(proj_id) = optional_fourcc(atk_off) {
                        self.load_proj(archive, proj_id, visiting);
                    }
                }
                let mut anim_states = Vec::with_capacity(32);
                for i in 0..32 {
                    anim_states.push(be_i16(&mb, 0x08 + i * 2).unwrap_or(-1));
                }
                let num_attacks = be_i16(&mb, 0x88).unwrap_or(0).clamp(0, 4) as usize;
                let attacks = std::array::from_fn(|i| {
                    if i < num_attacks {
                        MonsterAttackDef::from_mons(&mb, i)
                    } else {
                        MonsterAttackDef::default()
                    }
                });
                let sound_tags = std::array::from_fn(|slot| optional_fourcc(0x1bc + slot * 4));
                let sound_types =
                    std::array::from_fn(|slot| mb.get(0x1f8 + slot).copied().unwrap_or(0xff) as i8);
                let mut impassable_mask = 0u16;
                for t in 0..16usize {
                    if mb.get(0x5c + t).copied().unwrap_or(0) == 0 {
                        impassable_mask |= 1u16 << t;
                    }
                }
                self.monster_defs.insert(
                    mons_id,
                    MonsterDef {
                        flags: vis.flags,
                        skmd_tag: vis.skmd_tag,
                        object_tag: vis.object_tag,
                        left_handed_fraction,
                        ambient_life_tag,
                        has_name_list,
                        prgr_exploding,
                        prgr_dying,
                        prgr_melee_death,
                        prgr_blocked,
                        prgr_entrance,
                        prgr_exit,
                        proj_ammo,
                        ammo_icon_tag,
                        sound_tags,
                        sound_types,
                        anim_states,
                        attacks,
                        impassable_mask,
                        raw: mb,
                    },
                );
            }
            self.unit_defs.insert(unit_id, unit);
        }
        visiting.remove(&key);
    }

    pub fn weather_dud_fraction(&self, x: i32, y: i32) -> u16 {
        let Some(def) = self.particle_clock_def else {
            return 0;
        };
        if (def.flags & 0x2) != 0 {
            return 0;
        }
        let width = i32::from(self.mesh.mesh.cell_width);
        let height = i32::from(self.mesh.mesh.cell_height);
        if width <= 0 || height <= 0 {
            return 0;
        }
        let x_frac = (((x >> 9) as i16 as i32) << 8) / width;
        let x_dens = i32::from(def.x0_density.wrapping_add(
            ((((i32::from(def.x1_density) - i32::from(def.x0_density)) * i32::from(x_frac as i16))
                as u32)
                >> 8) as i16,
        ));
        let y_frac = (((y >> 9) as i16 as i32) << 8) / height;
        let y_dens = i32::from(def.y0_density.wrapping_add(
            ((((i32::from(def.y1_density) - i32::from(def.y0_density)) * i32::from(y_frac as i16))
                as u32)
                >> 8) as i16,
        ));
        let prod = x_dens
            .wrapping_mul(y_dens)
            .wrapping_mul(i32::from(self.particle_density_current));
        let scaled = (0x100i32 * ((prod >> 16) & 0xffff)) >> 8;
        scaled.clamp(0, 0xffff) as u16
    }
}

pub fn resolve_sound_subtitle(archive: &TagArchive, sound_tag: FourCC) -> Option<String> {
    let raw = load_tag(archive, FourCC(*b"soun"), sound_tag)?;
    if raw.len() < 0x20 {
        return None;
    }
    let first_index = be_i16(&raw, 0x12)?;
    if first_index < 0 {
        return None;
    }
    let stli_tag = be_fourcc_opt(&raw, 0x1c)?;
    let stli_raw = load_tag(archive, FourCC(*b"stli"), stli_tag)?;
    let list = StringListTag::from_bytes(&stli_raw).ok()?;
    let text = list.get(first_index as usize)?;
    (!text.is_empty()).then(|| text.to_owned())
}

pub fn resolve_sound_duration_ticks(archive: &TagArchive, sound_tag: FourCC) -> Option<i32> {
    let raw = load_tag(archive, FourCC(*b"soun"), sound_tag)?;
    let sound = SoundTag::from_bytes(&raw).ok()?;
    let perm = sound.permutations.first()?;
    let hdr = &perm.header;
    let channels = i32::from(hdr.channels);
    let sample_rate = hdr.sample_rate() as i32;
    if channels <= 0 || sample_rate <= 0 {
        return Some(0);
    }
    let bytes_per_sample = i32::from(hdr.bits_per_sample) >> 3;
    let frames = (hdr.packet_count as i32)
        .wrapping_mul(32)
        .wrapping_mul(bytes_per_sample)
        / channels;
    let ticks = ((f64::from(frames) / f64::from(sample_rate)) * 30.0).ceil() as i32;
    Some(ticks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_tag::m3::{SkanAnimation, SkanBone, SkanState};

    #[test]
    fn be_readers_and_skan_meta_guard_overflows() {
        let buf = [0u8; 8];
        assert_eq!(be_i16(&buf, usize::MAX), None);
        assert_eq!(be_u16(&buf, usize::MAX), None);
        assert_eq!(be_i32(&buf, usize::MAX - 2), None);
        assert_eq!(be_u32(&buf, usize::MAX - 2), None);

        let skan = SkanTag {
            bones: vec![SkanBone {
                name: String::new(),
                parent_index: -1,
                bind_position: [0.0; 3],
                bind_rotation: [0.0, 0.0, 0.0, 1.0],
            }],
            animations: vec![SkanAnimation {
                name: String::new(),
                flags: 0,
                frame_count: u16::MAX,
                pos_shift: 0,
                scale: [1.0; 3],
                frames: Vec::new(),
            }],
            states: vec![SkanState {
                name: String::new(),
                total_weight: 0,
                anims: Vec::new(),
            }],
        };
        let meta = parse_skan_sim_meta(&buf, &skan);
        assert_eq!(meta.anim_fps, vec![0]);
        assert_eq!(meta.state_flags, vec![0]);
    }
}
