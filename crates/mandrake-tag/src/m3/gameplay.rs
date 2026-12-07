use mandrake_common::{FourCC, M2Error};

use crate::parse::{be_i16, be_i32, be_u16, be_u32, optional_fourcc};

const UNSET_FOURCC: [u8; 4] = 0xffff_ffffu32.to_be_bytes();

pub const M3_DAMAGE_TYPE_NONE: i16 = -1;
pub const M3_DAMAGE_TYPE_EXPLOSION: i16 = 0;
pub const M3_DAMAGE_TYPE_MAGIC: i16 = 1;
pub const M3_DAMAGE_TYPE_HOLDING: i16 = 2;
pub const M3_DAMAGE_TYPE_HEALING_M3: i16 = 3;
pub const M3_DAMAGE_TYPE_STONING: i16 = 6;
pub const M3_DAMAGE_TYPE_LIGHTNING: i16 = 8;
pub const M3_DAMAGE_TYPE_FIRE: i16 = 9;
pub const M3_DAMAGE_TYPE_HEALING: i16 = 10;
pub const M3_DAMAGE_TYPE_DREAM: i16 = 11;
pub const M3_DAMAGE_TYPE_TAIN: i16 = 12;

pub const M3_DAMAGE_TYPES: &[(i16, &str)] = &[
    (M3_DAMAGE_TYPE_NONE, "None (-1)"),
    (M3_DAMAGE_TYPE_EXPLOSION, "Explosion (0)"),
    (M3_DAMAGE_TYPE_MAGIC, "Magic (1)"),
    (M3_DAMAGE_TYPE_HOLDING, "Holding (2)"),
    (M3_DAMAGE_TYPE_HEALING_M3, "Healing (M3) (3)"),
    (M3_DAMAGE_TYPE_STONING, "Stoning (6)"),
    (M3_DAMAGE_TYPE_LIGHTNING, "Lightning (8)"),
    (M3_DAMAGE_TYPE_FIRE, "Fire (9)"),
    (M3_DAMAGE_TYPE_HEALING, "Healing (10)"),
    (M3_DAMAGE_TYPE_DREAM, "Dream (11)"),
    (M3_DAMAGE_TYPE_TAIN, "Tain (12)"),
];

fn patch_optional_fourcc(buf: &mut [u8], offset: usize, value: Option<FourCC>) {
    match value {
        Some(fcc) => buf[offset..offset + 4].copy_from_slice(&fcc.0),
        None => {
            if optional_fourcc(buf, offset).is_some() {
                buf[offset..offset + 4].copy_from_slice(&UNSET_FOURCC);
            }
        }
    }
}

fn write_i16(buf: &mut [u8], offset: usize, value: i16) {
    buf[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
}

fn write_u16(buf: &mut [u8], offset: usize, value: u16) {
    buf[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
}

fn write_i32(buf: &mut [u8], offset: usize, value: i32) {
    buf[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
}

fn write_u32(buf: &mut [u8], offset: usize, value: u32) {
    buf[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3EditableUnitTag {
    pub raw: [u8; Self::SIZE],
    pub monster_tag: Option<FourCC>,
    pub flags: u32,
    pub txst_slots: [Option<FourCC>; Self::TXST_SLOT_COUNT],
    pub primary_color: [u16; 3],
    pub secondary_color: [u16; 3],
}

impl Default for M3EditableUnitTag {
    fn default() -> Self {
        let mut raw = [0u8; Self::SIZE];
        raw[0x00..0x04].copy_from_slice(&UNSET_FOURCC);
        for offset in Self::TXST_SLOT_OFFSETS {
            raw[offset..offset + 4].copy_from_slice(&UNSET_FOURCC);
        }
        Self::from_bytes(&raw).expect("default unit is 128 bytes")
    }
}

impl M3EditableUnitTag {
    pub const SIZE: usize = 128;
    pub const VERSION: i16 = 2;
    pub const TXST_SLOT_COUNT: usize = 4;
    pub const TXST_SLOT_OFFSETS: [usize; Self::TXST_SLOT_COUNT] = [0x08, 0x20, 0x38, 0x50];

    pub fn from_bytes(data: &[u8]) -> Result<Self, M2Error> {
        if data.len() != Self::SIZE {
            return Err(M2Error::TagParse(format!(
                "M3 unit unexpected size: {} bytes (expected {})",
                data.len(),
                Self::SIZE
            )));
        }
        let mut raw = [0u8; Self::SIZE];
        raw.copy_from_slice(data);
        Ok(Self {
            raw,
            monster_tag: optional_fourcc(data, 0x00),
            flags: be_u32(data, 0x04).unwrap(),
            txst_slots: std::array::from_fn(|i| optional_fourcc(data, Self::TXST_SLOT_OFFSETS[i])),
            primary_color: [
                be_u16(data, 0x10).unwrap(),
                be_u16(data, 0x12).unwrap(),
                be_u16(data, 0x14).unwrap(),
            ],
            secondary_color: [
                be_u16(data, 0x18).unwrap(),
                be_u16(data, 0x1a).unwrap(),
                be_u16(data, 0x1c).unwrap(),
            ],
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = self.raw;
        patch_optional_fourcc(&mut out, 0x00, self.monster_tag);
        write_u32(&mut out, 0x04, self.flags);
        for (i, &slot) in self.txst_slots.iter().enumerate() {
            patch_optional_fourcc(&mut out, Self::TXST_SLOT_OFFSETS[i], slot);
        }
        for i in 0..3 {
            write_u16(&mut out, 0x10 + i * 2, self.primary_color[i]);
            write_u16(&mut out, 0x18 + i * 2, self.secondary_color[i]);
        }
        out.to_vec()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3EditableMonsterAttack {
    pub raw: [u8; Self::SIZE],
    pub flags: u16,
    pub miss_fraction: u16,
    pub projectile_tag: Option<FourCC>,
    pub min_range: i16,
    pub max_range: i16,
    pub repetitions: i16,
    pub velocity_min: i16,
    pub velocity_delta: i16,
    pub error: i16,
    pub recovery_time: i16,
    pub recovery_exp: i16,
    pub mana_cost: i16,
    pub flags_3c: u16,
}

impl Default for M3EditableMonsterAttack {
    fn default() -> Self {
        let mut raw = [0u8; Self::SIZE];
        raw[0x04..0x08].copy_from_slice(&UNSET_FOURCC);
        Self::from_bytes(&raw).expect("default monster attack is 64 bytes")
    }
}

impl M3EditableMonsterAttack {
    pub const SIZE: usize = 64;

    pub fn from_bytes(data: &[u8]) -> Result<Self, M2Error> {
        if data.len() != Self::SIZE {
            return Err(M2Error::TagParse(format!(
                "M3 monster attack unexpected size: {} bytes (expected {})",
                data.len(),
                Self::SIZE
            )));
        }
        let mut raw = [0u8; Self::SIZE];
        raw.copy_from_slice(data);
        Ok(Self {
            raw,
            flags: be_u16(data, 0x00).unwrap(),
            miss_fraction: be_u16(data, 0x02).unwrap(),
            projectile_tag: optional_fourcc(data, 0x04),
            min_range: be_i16(data, 0x08).unwrap(),
            max_range: be_i16(data, 0x0a).unwrap(),
            repetitions: be_i16(data, 0x2c).unwrap(),
            velocity_min: be_i16(data, 0x2e).unwrap(),
            velocity_delta: be_i16(data, 0x30).unwrap(),
            error: be_i16(data, 0x32).unwrap(),
            recovery_time: be_i16(data, 0x34).unwrap(),
            recovery_exp: be_i16(data, 0x36).unwrap(),
            mana_cost: be_i16(data, 0x3a).unwrap(),
            flags_3c: be_u16(data, 0x3c).unwrap(),
        })
    }

    pub fn to_fixed_bytes(&self) -> [u8; Self::SIZE] {
        let mut out = self.raw;
        write_u16(&mut out, 0x00, self.flags);
        write_u16(&mut out, 0x02, self.miss_fraction);
        patch_optional_fourcc(&mut out, 0x04, self.projectile_tag);
        write_i16(&mut out, 0x08, self.min_range);
        write_i16(&mut out, 0x0a, self.max_range);
        write_i16(&mut out, 0x2c, self.repetitions);
        write_i16(&mut out, 0x2e, self.velocity_min);
        write_i16(&mut out, 0x30, self.velocity_delta);
        write_i16(&mut out, 0x32, self.error);
        write_i16(&mut out, 0x34, self.recovery_time);
        write_i16(&mut out, 0x36, self.recovery_exp);
        write_i16(&mut out, 0x3a, self.mana_cost);
        write_u16(&mut out, 0x3c, self.flags_3c);
        out
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        self.to_fixed_bytes().to_vec()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3EditableMonsterTag {
    pub raw: [u8; Self::SIZE],
    pub flags: u32,
    pub skmd_tag: Option<FourCC>,
    pub anim_states: [i16; Self::ANIM_STATE_COUNT],
    pub terrain_costs: [i8; Self::TERRAIN_TYPE_COUNT],
    pub radius: i16,
    pub terrain_speed_factors: [u8; Self::TERRAIN_TYPE_COUNT],
    pub ammo_min: i16,
    pub ammo_delta: i16,
    pub sight_range: i16,
    pub turn_rate: u16,
    pub movement_speed: i16,
    pub left_handed_fraction: u16,
    pub height: i16,
    pub object_tag: Option<FourCC>,
    pub attack_count: i16,
    pub carry_class: i16,
    pub attacks: [M3EditableMonsterAttack; Self::MAX_ATTACKS],
    pub prgr_exploding: Option<FourCC>,
    pub max_ammo: i16,
    pub explode_threshold: u16,
    pub flinch_threshold: u16,
    pub prgr_dying: Option<FourCC>,
    pub prgr_melee_death: Option<FourCC>,
    pub stli_refs: [Option<FourCC>; Self::STLI_REF_COUNT],
    pub monster_class: u16,
    pub sound_tags: [Option<FourCC>; Self::SOUND_COUNT],
    pub extra_prgr_refs: [Option<FourCC>; Self::EXTRA_PRGR_COUNT],
    pub proj_ammo: Option<FourCC>,
    pub lpgr_tag: Option<FourCC>,
    pub max_mana: i16,
    pub mana_regen: i16,
    pub ammo_icon_tag: Option<FourCC>,
}

impl Default for M3EditableMonsterTag {
    fn default() -> Self {
        let mut raw = [0u8; Self::SIZE];
        raw[0x04..0x08].copy_from_slice(&UNSET_FOURCC);
        for i in 0..Self::ANIM_STATE_COUNT {
            write_i16(&mut raw, 0x08 + i * 2, -1);
        }
        raw[0x84..0x88].copy_from_slice(&UNSET_FOURCC);
        write_i16(&mut raw, 0x8a, -1);
        for i in 0..Self::MAX_ATTACKS {
            let base = 0x8c + i * M3EditableMonsterAttack::SIZE;
            raw[base + 0x04..base + 0x08].copy_from_slice(&UNSET_FOURCC);
        }
        for offset in [0x194, 0x1a0, 0x1a4, 0x1ec, 0x208, 0x228] {
            raw[offset..offset + 4].copy_from_slice(&UNSET_FOURCC);
        }
        for offset in Self::STLI_REF_OFFSETS {
            raw[offset..offset + 4].copy_from_slice(&UNSET_FOURCC);
        }
        for i in 0..Self::SOUND_COUNT {
            let off = 0x1bc + i * 4;
            raw[off..off + 4].copy_from_slice(&UNSET_FOURCC);
        }
        for offset in Self::EXTRA_PRGR_OFFSETS {
            raw[offset..offset + 4].copy_from_slice(&UNSET_FOURCC);
        }
        Self::from_bytes(&raw).expect("default mons is 1024 bytes")
    }
}

impl M3EditableMonsterTag {
    pub const SIZE: usize = 1024;
    pub const VERSION: i16 = 1;
    pub const ANIM_STATE_COUNT: usize = 32;
    pub const TERRAIN_TYPE_COUNT: usize = 16;
    pub const MAX_ATTACKS: usize = 4;
    pub const STLI_REF_COUNT: usize = 4;
    pub const STLI_REF_OFFSETS: [usize; Self::STLI_REF_COUNT] = [0x1a8, 0x1ac, 0x1b0, 0x20c];
    pub const SOUND_COUNT: usize = 10;
    pub const EXTRA_PRGR_COUNT: usize = 4;
    pub const EXTRA_PRGR_OFFSETS: [usize; Self::EXTRA_PRGR_COUNT] = [0x1e4, 0x1e8, 0x204, 0x210];

    pub fn from_bytes(data: &[u8]) -> Result<Self, M2Error> {
        if data.len() != Self::SIZE {
            return Err(M2Error::TagParse(format!(
                "M3 mons unexpected size: {} bytes (expected {})",
                data.len(),
                Self::SIZE
            )));
        }
        let mut raw = [0u8; Self::SIZE];
        raw.copy_from_slice(data);

        let attacks = std::array::from_fn(|i| {
            let base = 0x8c + i * M3EditableMonsterAttack::SIZE;
            M3EditableMonsterAttack::from_bytes(&data[base..base + M3EditableMonsterAttack::SIZE])
                .expect("64-byte attack slice")
        });

        Ok(Self {
            raw,
            flags: be_u32(data, 0x00).unwrap(),
            skmd_tag: optional_fourcc(data, 0x04),
            anim_states: std::array::from_fn(|i| be_i16(data, 0x08 + i * 2).unwrap()),
            terrain_costs: std::array::from_fn(|i| data[0x48 + i] as i8),
            radius: be_i16(data, 0x5a).unwrap(),
            terrain_speed_factors: std::array::from_fn(|i| data[0x5c + i]),
            ammo_min: be_i16(data, 0x74).unwrap(),
            ammo_delta: be_i16(data, 0x76).unwrap(),
            sight_range: be_i16(data, 0x78).unwrap(),
            turn_rate: be_u16(data, 0x7c).unwrap(),
            movement_speed: be_i16(data, 0x7e).unwrap(),
            left_handed_fraction: be_u16(data, 0x80).unwrap(),
            height: be_i16(data, 0x82).unwrap(),
            object_tag: optional_fourcc(data, 0x84),
            attack_count: be_i16(data, 0x88).unwrap(),
            carry_class: be_i16(data, 0x8a).unwrap(),
            attacks,
            prgr_exploding: optional_fourcc(data, 0x194),
            max_ammo: be_i16(data, 0x19a).unwrap(),
            explode_threshold: be_u16(data, 0x19c).unwrap(),
            flinch_threshold: be_u16(data, 0x19e).unwrap(),
            prgr_dying: optional_fourcc(data, 0x1a0),
            prgr_melee_death: optional_fourcc(data, 0x1a4),
            stli_refs: std::array::from_fn(|i| optional_fourcc(data, Self::STLI_REF_OFFSETS[i])),
            monster_class: be_u16(data, 0x1b6).unwrap(),
            sound_tags: std::array::from_fn(|i| optional_fourcc(data, 0x1bc + i * 4)),
            extra_prgr_refs: std::array::from_fn(|i| {
                optional_fourcc(data, Self::EXTRA_PRGR_OFFSETS[i])
            }),
            proj_ammo: optional_fourcc(data, 0x1ec),
            lpgr_tag: optional_fourcc(data, 0x208),
            max_mana: be_i16(data, 0x214).unwrap(),
            mana_regen: be_i16(data, 0x216).unwrap(),
            ammo_icon_tag: optional_fourcc(data, 0x228),
        })
    }

    pub fn clamped_attack_count(&self) -> usize {
        self.attack_count.clamp(0, Self::MAX_ATTACKS as i16) as usize
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = self.raw;
        write_u32(&mut out, 0x00, self.flags);
        patch_optional_fourcc(&mut out, 0x04, self.skmd_tag);
        for (i, &state) in self.anim_states.iter().enumerate() {
            write_i16(&mut out, 0x08 + i * 2, state);
        }
        for (i, &cost) in self.terrain_costs.iter().enumerate() {
            out[0x48 + i] = cost as u8;
        }
        write_i16(&mut out, 0x5a, self.radius);
        out[0x5c..0x6c].copy_from_slice(&self.terrain_speed_factors);
        write_i16(&mut out, 0x74, self.ammo_min);
        write_i16(&mut out, 0x76, self.ammo_delta);
        write_i16(&mut out, 0x78, self.sight_range);
        write_u16(&mut out, 0x7c, self.turn_rate);
        write_i16(&mut out, 0x7e, self.movement_speed);
        write_u16(&mut out, 0x80, self.left_handed_fraction);
        write_i16(&mut out, 0x82, self.height);
        patch_optional_fourcc(&mut out, 0x84, self.object_tag);
        write_i16(&mut out, 0x88, self.attack_count);
        write_i16(&mut out, 0x8a, self.carry_class);
        for (i, attack) in self.attacks.iter().enumerate() {
            let base = 0x8c + i * M3EditableMonsterAttack::SIZE;
            out[base..base + M3EditableMonsterAttack::SIZE]
                .copy_from_slice(&attack.to_fixed_bytes());
        }
        patch_optional_fourcc(&mut out, 0x194, self.prgr_exploding);
        write_i16(&mut out, 0x19a, self.max_ammo);
        write_u16(&mut out, 0x19c, self.explode_threshold);
        write_u16(&mut out, 0x19e, self.flinch_threshold);
        patch_optional_fourcc(&mut out, 0x1a0, self.prgr_dying);
        patch_optional_fourcc(&mut out, 0x1a4, self.prgr_melee_death);
        for (i, &stli) in self.stli_refs.iter().enumerate() {
            patch_optional_fourcc(&mut out, Self::STLI_REF_OFFSETS[i], stli);
        }
        write_u16(&mut out, 0x1b6, self.monster_class);
        for (i, &sound) in self.sound_tags.iter().enumerate() {
            patch_optional_fourcc(&mut out, 0x1bc + i * 4, sound);
        }
        for (i, &prgr) in self.extra_prgr_refs.iter().enumerate() {
            patch_optional_fourcc(&mut out, Self::EXTRA_PRGR_OFFSETS[i], prgr);
        }
        patch_optional_fourcc(&mut out, 0x1ec, self.proj_ammo);
        patch_optional_fourcc(&mut out, 0x208, self.lpgr_tag);
        write_i16(&mut out, 0x214, self.max_mana);
        write_i16(&mut out, 0x216, self.mana_regen);
        patch_optional_fourcc(&mut out, 0x228, self.ammo_icon_tag);
        out.to_vec()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct M3EditableDamage {
    pub damage_type: i16,
    pub flags: u16,
    pub damage_min: i16,
    pub damage_delta: i16,
    pub radius_min: i16,
    pub radius_delta: i16,
    pub rate_of_expansion: i16,
    pub velocity_scale: i16,
}

impl Default for M3EditableDamage {
    fn default() -> Self {
        Self {
            damage_type: -1,
            flags: 0,
            damage_min: 0,
            damage_delta: 0,
            radius_min: 0,
            radius_delta: 0,
            rate_of_expansion: 0,
            velocity_scale: 0,
        }
    }
}

impl M3EditableDamage {
    pub const SIZE: usize = 16;

    pub fn from_bytes(data: &[u8]) -> Result<Self, M2Error> {
        if data.len() != Self::SIZE {
            return Err(M2Error::TagParse(format!(
                "M3 damage unexpected size: {} bytes (expected {})",
                data.len(),
                Self::SIZE
            )));
        }
        Ok(Self {
            damage_type: be_i16(data, 0x00).unwrap(),
            flags: be_u16(data, 0x02).unwrap(),
            damage_min: be_i16(data, 0x04).unwrap(),
            damage_delta: be_i16(data, 0x06).unwrap(),
            radius_min: be_i16(data, 0x08).unwrap(),
            radius_delta: be_i16(data, 0x0a).unwrap(),
            rate_of_expansion: be_i16(data, 0x0c).unwrap(),
            velocity_scale: be_i16(data, 0x0e).unwrap(),
        })
    }

    pub fn write_into(&self, dst: &mut [u8]) {
        write_i16(dst, 0x00, self.damage_type);
        write_u16(dst, 0x02, self.flags);
        write_i16(dst, 0x04, self.damage_min);
        write_i16(dst, 0x06, self.damage_delta);
        write_i16(dst, 0x08, self.radius_min);
        write_i16(dst, 0x0a, self.radius_delta);
        write_i16(dst, 0x0c, self.rate_of_expansion);
        write_i16(dst, 0x0e, self.velocity_scale);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3EditableProjectileTag {
    pub raw: [u8; Self::SIZE],
    pub flags: u32,
    pub visual_tag: Option<FourCC>,
    pub sequences: [i16; 3],
    pub media_group_type: i16,
    pub detonation_group: Option<FourCC>,
    pub contrail_tag: Option<FourCC>,
    pub contrail_ticks: i16,
    pub contrail_count: i16,
    pub object_tag: Option<FourCC>,
    pub speed: i16,
    pub speed_delta: i16,
    pub velocity_error: u16,
    pub carry_class: i16,
    pub impact_chance: u16,
    pub collision_chance: u16,
    pub media_chance: u16,
    pub group_scale: i16,
    pub class: i16,
    pub lightning_tag: Option<FourCC>,
    pub sounds: [Option<FourCC>; Self::SOUND_COUNT],
    pub anim_speed: i16,
    pub anim_speed_delta: i16,
    pub lifespan: i16,
    pub lifespan_delta: i16,
    pub contrail_fraction: u16,
    pub contrail_fraction_target: u16,
    pub contrail_fraction_step: u16,
    pub turn_rate: u16,
    pub secondary_projectile: Option<FourCC>,
    pub secondary_group: Option<FourCC>,
    pub txst_64: Option<FourCC>,
    pub damage: M3EditableDamage,
    pub artifact_tag: Option<FourCC>,
    pub prgr_7c: Option<FourCC>,
    pub texture_stack: Option<FourCC>,
    pub delay: i16,
    pub delay_delta: i16,
    pub lpgr_tag: Option<FourCC>,
    pub extra_scale: i16,
}

impl Default for M3EditableProjectileTag {
    fn default() -> Self {
        let mut raw = [0u8; Self::SIZE];
        for offset in [
            0x04, 0x10, 0x14, 0x1c, 0x34, 0x3c, 0x40, 0x44, 0x5c, 0x60, 0x64, 0x78, 0x7c, 0x80,
            0x88,
        ] {
            raw[offset..offset + 4].copy_from_slice(&UNSET_FOURCC);
        }
        for i in 0..3 {
            write_i16(&mut raw, 0x08 + i * 2, -1);
        }
        write_i16(&mut raw, 0x26, -1);
        M3EditableDamage::default().write_into(&mut raw[0x68..0x78]);
        Self::from_bytes(&raw).expect("default proj is 256 bytes")
    }
}

impl M3EditableProjectileTag {
    pub const SIZE: usize = 256;
    pub const VERSION: i16 = 2;
    pub const SOUND_COUNT: usize = 3;

    pub fn from_bytes(data: &[u8]) -> Result<Self, M2Error> {
        if data.len() != Self::SIZE {
            return Err(M2Error::TagParse(format!(
                "M3 proj unexpected size: {} bytes (expected {})",
                data.len(),
                Self::SIZE
            )));
        }
        let mut raw = [0u8; Self::SIZE];
        raw.copy_from_slice(data);
        Ok(Self {
            raw,
            flags: be_u32(data, 0x00).unwrap(),
            visual_tag: optional_fourcc(data, 0x04),
            sequences: [
                be_i16(data, 0x08).unwrap(),
                be_i16(data, 0x0a).unwrap(),
                be_i16(data, 0x0c).unwrap(),
            ],
            media_group_type: be_i16(data, 0x0e).unwrap(),
            detonation_group: optional_fourcc(data, 0x10),
            contrail_tag: optional_fourcc(data, 0x14),
            contrail_ticks: be_i16(data, 0x18).unwrap(),
            contrail_count: be_i16(data, 0x1a).unwrap(),
            object_tag: optional_fourcc(data, 0x1c),
            speed: be_i16(data, 0x20).unwrap(),
            speed_delta: be_i16(data, 0x22).unwrap(),
            velocity_error: be_u16(data, 0x24).unwrap(),
            carry_class: be_i16(data, 0x26).unwrap(),
            impact_chance: be_u16(data, 0x2a).unwrap(),
            collision_chance: be_u16(data, 0x2c).unwrap(),
            media_chance: be_u16(data, 0x2e).unwrap(),
            group_scale: be_i16(data, 0x30).unwrap(),
            class: be_i16(data, 0x32).unwrap(),
            lightning_tag: optional_fourcc(data, 0x34),
            sounds: [
                optional_fourcc(data, 0x3c),
                optional_fourcc(data, 0x40),
                optional_fourcc(data, 0x44),
            ],
            anim_speed: be_i16(data, 0x4c).unwrap(),
            anim_speed_delta: be_i16(data, 0x4e).unwrap(),
            lifespan: be_i16(data, 0x50).unwrap(),
            lifespan_delta: be_i16(data, 0x52).unwrap(),
            contrail_fraction: be_u16(data, 0x54).unwrap(),
            contrail_fraction_target: be_u16(data, 0x56).unwrap(),
            contrail_fraction_step: be_u16(data, 0x58).unwrap(),
            turn_rate: be_u16(data, 0x5a).unwrap(),
            secondary_projectile: optional_fourcc(data, 0x5c),
            secondary_group: optional_fourcc(data, 0x60),
            txst_64: optional_fourcc(data, 0x64),
            damage: M3EditableDamage::from_bytes(&data[0x68..0x78])?,
            artifact_tag: optional_fourcc(data, 0x78),
            prgr_7c: optional_fourcc(data, 0x7c),
            texture_stack: optional_fourcc(data, 0x80),
            delay: be_i16(data, 0x84).unwrap(),
            delay_delta: be_i16(data, 0x86).unwrap(),
            lpgr_tag: optional_fourcc(data, 0x88),
            extra_scale: be_i16(data, 0x8c).unwrap(),
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = self.raw;
        write_u32(&mut out, 0x00, self.flags);
        patch_optional_fourcc(&mut out, 0x04, self.visual_tag);
        for (i, &seq) in self.sequences.iter().enumerate() {
            write_i16(&mut out, 0x08 + i * 2, seq);
        }
        write_i16(&mut out, 0x0e, self.media_group_type);
        patch_optional_fourcc(&mut out, 0x10, self.detonation_group);
        patch_optional_fourcc(&mut out, 0x14, self.contrail_tag);
        write_i16(&mut out, 0x18, self.contrail_ticks);
        write_i16(&mut out, 0x1a, self.contrail_count);
        patch_optional_fourcc(&mut out, 0x1c, self.object_tag);
        write_i16(&mut out, 0x20, self.speed);
        write_i16(&mut out, 0x22, self.speed_delta);
        write_u16(&mut out, 0x24, self.velocity_error);
        write_i16(&mut out, 0x26, self.carry_class);
        write_u16(&mut out, 0x2a, self.impact_chance);
        write_u16(&mut out, 0x2c, self.collision_chance);
        write_u16(&mut out, 0x2e, self.media_chance);
        write_i16(&mut out, 0x30, self.group_scale);
        write_i16(&mut out, 0x32, self.class);
        patch_optional_fourcc(&mut out, 0x34, self.lightning_tag);
        for (i, &sound) in self.sounds.iter().enumerate() {
            patch_optional_fourcc(&mut out, 0x3c + i * 4, sound);
        }
        write_i16(&mut out, 0x4c, self.anim_speed);
        write_i16(&mut out, 0x4e, self.anim_speed_delta);
        write_i16(&mut out, 0x50, self.lifespan);
        write_i16(&mut out, 0x52, self.lifespan_delta);
        write_u16(&mut out, 0x54, self.contrail_fraction);
        write_u16(&mut out, 0x56, self.contrail_fraction_target);
        write_u16(&mut out, 0x58, self.contrail_fraction_step);
        write_u16(&mut out, 0x5a, self.turn_rate);
        patch_optional_fourcc(&mut out, 0x5c, self.secondary_projectile);
        patch_optional_fourcc(&mut out, 0x60, self.secondary_group);
        patch_optional_fourcc(&mut out, 0x64, self.txst_64);
        self.damage.write_into(&mut out[0x68..0x78]);
        patch_optional_fourcc(&mut out, 0x78, self.artifact_tag);
        patch_optional_fourcc(&mut out, 0x7c, self.prgr_7c);
        patch_optional_fourcc(&mut out, 0x80, self.texture_stack);
        write_i16(&mut out, 0x84, self.delay);
        write_i16(&mut out, 0x86, self.delay_delta);
        patch_optional_fourcc(&mut out, 0x88, self.lpgr_tag);
        write_i16(&mut out, 0x8c, self.extra_scale);
        out.to_vec()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3EditableProjectileGroupPart {
    pub raw: [u8; Self::SIZE],
    pub projectile_tag: Option<FourCC>,
    pub flags: u32,
    pub count_min: i16,
    pub count_delta: i16,
    pub height_min: i16,
    pub height_delta: i16,
    pub threshold: u16,
    pub alt_projectile_tag: Option<FourCC>,
}

impl Default for M3EditableProjectileGroupPart {
    fn default() -> Self {
        let mut raw = [0u8; Self::SIZE];
        raw[0x00..0x04].copy_from_slice(&UNSET_FOURCC);
        raw[0x18..0x1c].copy_from_slice(&UNSET_FOURCC);
        Self::from_bytes(&raw).expect("default prgr part is 32 bytes")
    }
}

impl M3EditableProjectileGroupPart {
    pub const SIZE: usize = 32;

    pub fn from_bytes(data: &[u8]) -> Result<Self, M2Error> {
        if data.len() != Self::SIZE {
            return Err(M2Error::TagParse(format!(
                "M3 prgr part unexpected size: {} bytes (expected {})",
                data.len(),
                Self::SIZE
            )));
        }
        let mut raw = [0u8; Self::SIZE];
        raw.copy_from_slice(data);
        Ok(Self {
            raw,
            projectile_tag: optional_fourcc(data, 0x00),
            flags: be_u32(data, 0x04).unwrap(),
            count_min: be_i16(data, 0x08).unwrap(),
            count_delta: be_i16(data, 0x0a).unwrap(),
            height_min: be_i16(data, 0x0c).unwrap(),
            height_delta: be_i16(data, 0x0e).unwrap(),
            threshold: be_u16(data, 0x14).unwrap(),
            alt_projectile_tag: optional_fourcc(data, 0x18),
        })
    }

    pub fn to_fixed_bytes(&self) -> [u8; Self::SIZE] {
        let mut out = self.raw;
        patch_optional_fourcc(&mut out, 0x00, self.projectile_tag);
        write_u32(&mut out, 0x04, self.flags);
        write_i16(&mut out, 0x08, self.count_min);
        write_i16(&mut out, 0x0a, self.count_delta);
        write_i16(&mut out, 0x0c, self.height_min);
        write_i16(&mut out, 0x0e, self.height_delta);
        write_u16(&mut out, 0x14, self.threshold);
        patch_optional_fourcc(&mut out, 0x18, self.alt_projectile_tag);
        out
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        self.to_fixed_bytes().to_vec()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3EditableProjectileGroupTag {
    pub raw: [u8; Self::SIZE],
    pub flags: u32,
    pub mesh_effect: Option<FourCC>,
    pub sound: Option<FourCC>,
    pub local_group: Option<FourCC>,
    pub parts: Vec<M3EditableProjectileGroupPart>,
}

impl Default for M3EditableProjectileGroupTag {
    fn default() -> Self {
        let mut raw = [0u8; Self::SIZE];
        for offset in [0x08, 0x0c, 0x10] {
            raw[offset..offset + 4].copy_from_slice(&UNSET_FOURCC);
        }
        Self::from_bytes(&raw).expect("default prgr is 512 bytes")
    }
}

impl M3EditableProjectileGroupTag {
    pub const SIZE: usize = 512;
    pub const VERSION: i16 = 1;
    pub const MAX_PARTS: usize = 15;
    pub const PARTS_OFFSET: usize = 0x20;

    pub fn from_bytes(data: &[u8]) -> Result<Self, M2Error> {
        if data.len() != Self::SIZE {
            return Err(M2Error::TagParse(format!(
                "M3 prgr unexpected size: {} bytes (expected {})",
                data.len(),
                Self::SIZE
            )));
        }
        let mut raw = [0u8; Self::SIZE];
        raw.copy_from_slice(data);
        let raw_count = be_i16(data, 0x04).unwrap();
        let count = usize::try_from(raw_count).unwrap_or(0).min(Self::MAX_PARTS);
        let mut parts = Vec::with_capacity(count);
        for i in 0..count {
            let base = Self::PARTS_OFFSET + i * M3EditableProjectileGroupPart::SIZE;
            parts.push(
                M3EditableProjectileGroupPart::from_bytes(
                    &data[base..base + M3EditableProjectileGroupPart::SIZE],
                )
                .expect("32-byte prgr part slice"),
            );
        }
        Ok(Self {
            raw,
            flags: be_u32(data, 0x00).unwrap(),
            mesh_effect: optional_fourcc(data, 0x08),
            sound: optional_fourcc(data, 0x0c),
            local_group: optional_fourcc(data, 0x10),
            parts,
        })
    }

    pub fn part_count(&self) -> usize {
        self.parts.len().min(Self::MAX_PARTS)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = self.raw;
        let count = self.part_count();
        write_u32(&mut out, 0x00, self.flags);
        write_i16(&mut out, 0x04, count as i16);
        patch_optional_fourcc(&mut out, 0x08, self.mesh_effect);
        patch_optional_fourcc(&mut out, 0x0c, self.sound);
        patch_optional_fourcc(&mut out, 0x10, self.local_group);
        for (i, part) in self.parts.iter().take(Self::MAX_PARTS).enumerate() {
            let base = Self::PARTS_OFFSET + i * M3EditableProjectileGroupPart::SIZE;
            out[base..base + M3EditableProjectileGroupPart::SIZE]
                .copy_from_slice(&part.to_fixed_bytes());
        }
        let orig_count = usize::try_from(be_i16(&self.raw, 0x04).unwrap_or(0))
            .unwrap_or(0)
            .min(Self::MAX_PARTS);
        for i in count..orig_count {
            let base = Self::PARTS_OFFSET + i * M3EditableProjectileGroupPart::SIZE;
            out[base..base + M3EditableProjectileGroupPart::SIZE].fill(0);
        }
        out.to_vec()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3EditableLpgrTag {
    pub raw: [u8; Self::SIZE],
    pub flags: u32,
    pub sprite_tag: Option<FourCC>,
    pub physics_tag: Option<FourCC>,
    pub scale_base: i16,
    pub scale_delta: i16,
    pub target_count_base: i16,
    pub target_count_delta: i16,
    pub initial_radius_base: i32,
    pub initial_radius_delta: i32,
    pub lifespan_base: i32,
    pub lifespan_delta: i32,
    pub z_offset: i16,
    pub fade_in_base: i16,
    pub fade_in_delta: i16,
    pub fade_out_base: i16,
    pub fade_out_delta: i16,
    pub duration_base: i32,
    pub duration_delta: i32,
    pub z_vel: i16,
    pub z_accel: i16,
    pub delay_base: i16,
    pub delay_delta: i16,
    pub next_lpgr_tag: Option<FourCC>,
    pub local_light_tag: Option<FourCC>,
}

impl Default for M3EditableLpgrTag {
    fn default() -> Self {
        let mut raw = [0u8; Self::SIZE];
        for offset in [0x04, 0x08, 0x50, 0x54] {
            raw[offset..offset + 4].copy_from_slice(&UNSET_FOURCC);
        }
        Self::from_bytes(&raw).expect("default lpgr is 128 bytes")
    }
}

impl M3EditableLpgrTag {
    pub const SIZE: usize = 128;
    pub const VERSION: i16 = 1;

    pub fn from_bytes(data: &[u8]) -> Result<Self, M2Error> {
        if data.len() != Self::SIZE {
            return Err(M2Error::TagParse(format!(
                "M3 lpgr unexpected size: {} bytes (expected {})",
                data.len(),
                Self::SIZE
            )));
        }
        let mut raw = [0u8; Self::SIZE];
        raw.copy_from_slice(data);
        Ok(Self {
            raw,
            flags: be_u32(data, 0x00).unwrap(),
            sprite_tag: optional_fourcc(data, 0x04),
            physics_tag: optional_fourcc(data, 0x08),
            scale_base: be_i16(data, 0x10).unwrap(),
            scale_delta: be_i16(data, 0x12).unwrap(),
            target_count_base: be_i16(data, 0x18).unwrap(),
            target_count_delta: be_i16(data, 0x1a).unwrap(),
            initial_radius_base: be_i32(data, 0x1c).unwrap(),
            initial_radius_delta: be_i32(data, 0x20).unwrap(),
            lifespan_base: be_i32(data, 0x24).unwrap(),
            lifespan_delta: be_i32(data, 0x28).unwrap(),
            z_offset: be_i16(data, 0x2e).unwrap(),
            fade_in_base: be_i16(data, 0x30).unwrap(),
            fade_in_delta: be_i16(data, 0x32).unwrap(),
            fade_out_base: be_i16(data, 0x34).unwrap(),
            fade_out_delta: be_i16(data, 0x36).unwrap(),
            duration_base: be_i32(data, 0x38).unwrap(),
            duration_delta: be_i32(data, 0x3c).unwrap(),
            z_vel: be_i16(data, 0x40).unwrap(),
            z_accel: be_i16(data, 0x42).unwrap(),
            delay_base: be_i16(data, 0x44).unwrap(),
            delay_delta: be_i16(data, 0x46).unwrap(),
            next_lpgr_tag: optional_fourcc(data, 0x50),
            local_light_tag: optional_fourcc(data, 0x54),
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = self.raw;
        write_u32(&mut out, 0x00, self.flags);
        patch_optional_fourcc(&mut out, 0x04, self.sprite_tag);
        patch_optional_fourcc(&mut out, 0x08, self.physics_tag);
        write_i16(&mut out, 0x10, self.scale_base);
        write_i16(&mut out, 0x12, self.scale_delta);
        write_i16(&mut out, 0x18, self.target_count_base);
        write_i16(&mut out, 0x1a, self.target_count_delta);
        write_i32(&mut out, 0x1c, self.initial_radius_base);
        write_i32(&mut out, 0x20, self.initial_radius_delta);
        write_i32(&mut out, 0x24, self.lifespan_base);
        write_i32(&mut out, 0x28, self.lifespan_delta);
        write_i16(&mut out, 0x2e, self.z_offset);
        write_i16(&mut out, 0x30, self.fade_in_base);
        write_i16(&mut out, 0x32, self.fade_in_delta);
        write_i16(&mut out, 0x34, self.fade_out_base);
        write_i16(&mut out, 0x36, self.fade_out_delta);
        write_i32(&mut out, 0x38, self.duration_base);
        write_i32(&mut out, 0x3c, self.duration_delta);
        write_i16(&mut out, 0x40, self.z_vel);
        write_i16(&mut out, 0x42, self.z_accel);
        write_i16(&mut out, 0x44, self.delay_base);
        write_i16(&mut out, 0x46, self.delay_delta);
        patch_optional_fourcc(&mut out, 0x50, self.next_lpgr_tag);
        patch_optional_fourcc(&mut out, 0x54, self.local_light_tag);
        out.to_vec()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3EditableSceneryTag {
    pub raw: [u8; Self::SIZE],
    pub flags: u32,
    pub sound_or_core_tag: Option<FourCC>,
    pub object_tag: Option<FourCC>,
    pub projectile_tag: Option<FourCC>,
    pub prgr_tags: [Option<FourCC>; Self::PRGR_COUNT],
    pub sequence_index: i16,
    pub destroyed_sequence_index: i16,
    pub skmd_tags: [Option<FourCC>; Self::SKMD_COUNT],
}

impl Default for M3EditableSceneryTag {
    fn default() -> Self {
        let mut raw = [0u8; Self::SIZE];
        for offset in [0x04, 0x08, 0x0c, 0x18, 0x1c, 0x20, 0x24, 0x38, 0x3c, 0x40] {
            raw[offset..offset + 4].copy_from_slice(&UNSET_FOURCC);
        }
        write_i16(&mut raw, 0x28, -1);
        write_i16(&mut raw, 0x2a, -1);
        Self::from_bytes(&raw).expect("default scen is 128 bytes")
    }
}

impl M3EditableSceneryTag {
    pub const SIZE: usize = 128;
    pub const VERSION: i16 = 2;
    pub const PRGR_COUNT: usize = 4;
    pub const SKMD_COUNT: usize = 3;

    pub fn from_bytes(data: &[u8]) -> Result<Self, M2Error> {
        if data.len() != Self::SIZE {
            return Err(M2Error::TagParse(format!(
                "M3 scen unexpected size: {} bytes (expected {})",
                data.len(),
                Self::SIZE
            )));
        }
        let mut raw = [0u8; Self::SIZE];
        raw.copy_from_slice(data);
        Ok(Self {
            raw,
            flags: be_u32(data, 0x00).unwrap(),
            sound_or_core_tag: optional_fourcc(data, 0x04),
            object_tag: optional_fourcc(data, 0x08),
            projectile_tag: optional_fourcc(data, 0x0c),
            prgr_tags: std::array::from_fn(|i| optional_fourcc(data, 0x18 + i * 4)),
            sequence_index: be_i16(data, 0x28).unwrap(),
            destroyed_sequence_index: be_i16(data, 0x2a).unwrap(),
            skmd_tags: std::array::from_fn(|i| optional_fourcc(data, 0x38 + i * 4)),
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = self.raw;
        write_u32(&mut out, 0x00, self.flags);
        patch_optional_fourcc(&mut out, 0x04, self.sound_or_core_tag);
        patch_optional_fourcc(&mut out, 0x08, self.object_tag);
        patch_optional_fourcc(&mut out, 0x0c, self.projectile_tag);
        for (i, &prgr) in self.prgr_tags.iter().enumerate() {
            patch_optional_fourcc(&mut out, 0x18 + i * 4, prgr);
        }
        write_i16(&mut out, 0x28, self.sequence_index);
        write_i16(&mut out, 0x2a, self.destroyed_sequence_index);
        for (i, &skmd) in self.skmd_tags.iter().enumerate() {
            patch_optional_fourcc(&mut out, 0x38 + i * 4, skmd);
        }
        out.to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fc(bytes: &[u8; 4]) -> FourCC {
        FourCC(*bytes)
    }

    #[test]
    fn rejects_wrong_sizes_for_all_gameplay_tags() {
        assert!(M3EditableUnitTag::from_bytes(&[0u8; 127]).is_err());
        assert!(M3EditableUnitTag::from_bytes(&[0u8; 129]).is_err());
        assert!(M3EditableMonsterAttack::from_bytes(&[0u8; 63]).is_err());
        assert!(M3EditableMonsterTag::from_bytes(&[0u8; 1023]).is_err());
        assert!(M3EditableMonsterTag::from_bytes(&[0u8; 1025]).is_err());
        assert!(M3EditableDamage::from_bytes(&[0u8; 15]).is_err());
        assert!(M3EditableProjectileTag::from_bytes(&[0u8; 255]).is_err());
        assert!(M3EditableProjectileGroupPart::from_bytes(&[0u8; 31]).is_err());
        assert!(M3EditableProjectileGroupTag::from_bytes(&[0u8; 511]).is_err());
        assert!(M3EditableLpgrTag::from_bytes(&[0u8; 127]).is_err());
        assert!(M3EditableSceneryTag::from_bytes(&[0u8; 127]).is_err());
    }

    #[test]
    fn default_tags_round_trip_and_preserve_unknown_bytes() {
        let mut unit_raw = M3EditableUnitTag::default().to_bytes();
        unit_raw[0x7f] = 0xab;
        let unit = M3EditableUnitTag::from_bytes(&unit_raw).expect("parse unit");
        assert_eq!(unit.to_bytes(), unit_raw);

        let mut mons_raw = M3EditableMonsterTag::default().to_bytes();
        mons_raw[0x3ff] = 0xcd;
        let mons = M3EditableMonsterTag::from_bytes(&mons_raw).expect("parse mons");
        assert_eq!(mons.to_bytes(), mons_raw);

        let mut proj_raw = M3EditableProjectileTag::default().to_bytes();
        proj_raw[0xff] = 0xef;
        let proj = M3EditableProjectileTag::from_bytes(&proj_raw).expect("parse proj");
        assert_eq!(proj.to_bytes(), proj_raw);

        let mut prgr_raw = M3EditableProjectileGroupTag::default().to_bytes();
        prgr_raw[0x1f] = 0x5a;
        let prgr = M3EditableProjectileGroupTag::from_bytes(&prgr_raw).expect("parse prgr");
        assert_eq!(prgr.to_bytes(), prgr_raw);

        let mut lpgr_raw = M3EditableLpgrTag::default().to_bytes();
        lpgr_raw[0x7f] = 0x77;
        let lpgr = M3EditableLpgrTag::from_bytes(&lpgr_raw).expect("parse lpgr");
        assert_eq!(lpgr.to_bytes(), lpgr_raw);

        let mut scen_raw = M3EditableSceneryTag::default().to_bytes();
        scen_raw[0x7f] = 0x99;
        let scen = M3EditableSceneryTag::from_bytes(&scen_raw).expect("parse scen");
        assert_eq!(scen.to_bytes(), scen_raw);
    }

    #[test]
    fn zero_unset_fourcc_survives_untouched_and_cleared_fourcc_writes_sentinel() {
        let raw = [0u8; M3EditableSceneryTag::SIZE];
        let mut scen = M3EditableSceneryTag::from_bytes(&raw).expect("parse zero scen");
        assert_eq!(scen.object_tag, None);
        assert_eq!(scen.to_bytes(), raw);

        scen.object_tag = Some(fc(b"obj1"));
        let with_ref = scen.to_bytes();
        assert_eq!(&with_ref[0x08..0x0c], b"obj1");

        let mut reparsed = M3EditableSceneryTag::from_bytes(&with_ref).expect("reparse");
        reparsed.object_tag = None;
        let cleared = reparsed.to_bytes();
        assert_eq!(&cleared[0x08..0x0c], &UNSET_FOURCC);
    }

    #[test]
    fn prgr_to_bytes_zeroes_deleted_tail_part_slots() {
        let mut prgr = M3EditableProjectileGroupTag::default();
        let p0 = M3EditableProjectileGroupPart {
            projectile_tag: Some(fc(b"prj0")),
            count_min: 2,
            ..Default::default()
        };
        let p1 = M3EditableProjectileGroupPart {
            projectile_tag: Some(fc(b"prj1")),
            alt_projectile_tag: Some(fc(b"alt1")),
            count_min: 5,
            ..Default::default()
        };
        prgr.parts = vec![p0, p1];

        let with_two = prgr.to_bytes();
        let mut reloaded =
            M3EditableProjectileGroupTag::from_bytes(&with_two).expect("reparse two parts");
        assert_eq!(reloaded.parts.len(), 2);

        reloaded.parts.pop();
        let after_delete = reloaded.to_bytes();
        assert_eq!(be_i16(&after_delete, 0x04), Some(1));
        let slot0 = M3EditableProjectileGroupTag::PARTS_OFFSET;
        assert_eq!(&after_delete[slot0..slot0 + 4], b"prj0");
        let slot1 = slot0 + M3EditableProjectileGroupPart::SIZE;
        assert!(
            after_delete[slot1..].iter().all(|&b| b == 0),
            "deleted tail part slots must be zeroed"
        );
    }

    #[test]
    fn m3_damage_types_match_sim_ids() {
        let lookup = |id: i16| {
            M3_DAMAGE_TYPES
                .iter()
                .find(|&&(k, _)| k == id)
                .map(|&(_, label)| label)
        };
        assert_eq!(lookup(-1), Some("None (-1)"));
        assert_eq!(lookup(0), Some("Explosion (0)"));
        assert_eq!(lookup(1), Some("Magic (1)"));
        assert_eq!(lookup(2), Some("Holding (2)"));
        assert_eq!(lookup(3), Some("Healing (M3) (3)"));
        assert_eq!(lookup(6), Some("Stoning (6)"));
        assert_eq!(lookup(8), Some("Lightning (8)"));
        assert_eq!(lookup(9), Some("Fire (9)"));
        assert_eq!(lookup(10), Some("Healing (10)"));
        assert_eq!(lookup(11), Some("Dream (11)"));
        assert_eq!(lookup(12), Some("Tain (12)"));
    }
}
