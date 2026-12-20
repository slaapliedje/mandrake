use anyhow::{Result, anyhow};
use mandrake_common::FourCC;
use mandrake_tag::mesh::{MarkerEntry, MeshTag};
use mandrake_tag::object::{ObjectDefinition, ObjectPhysics};
use mandrake_tag::projectile::{PROJECTILE_DAMAGE_OFFSET, ProjectileDefinition};
use mandrake_tag::scenery::SceneryTag;
use mandrake_tag::unit::{
    MONSTER_ATTACK_COUNT_OFFSET, MONSTER_ATTACKS_OFFSET, MONSTER_IMPACT_GROUP_OFFSET,
    MONSTER_SOUND_SLOTS, MONSTER_SOUNDS_OFFSET, UnitTag,
};

use super::{
    read_be_i16, read_be_u16, read_be_u32, read_opt_fourcc, write_be_i16, write_be_i32,
    write_be_u16, write_be_u32, write_opt_fourcc,
};

const MESH_FOG_COLOR_OFFSET: usize = 0x1f0;
const MESH_FOG_DENSITY_OFFSET: usize = 0x1f8;
const MESH_MARKER_COUNT_OFFSET: usize = 52;
const MESH_MARKER_TABLE_OFFSET_OFFSET: usize = 56;

#[derive(Clone, Debug, PartialEq)]
pub struct M2EditableMesh {
    pub tag_id: FourCC,
    pub landscape_tag: FourCC,
    pub media_tag: FourCC,
    pub string_list_tag: Option<FourCC>,
    pub overhead_tag: Option<FourCC>,
    pub postgame_tag: Option<FourCC>,
    pub pregame_story_tag: Option<FourCC>,
    pub next_mesh_id: Option<FourCC>,
    pub ambient_sound_tag: Option<FourCC>,
    pub flags: u32,
    pub reverb: i32,
    pub fog_color: [u16; 3],
    pub fog_density: f32,
    pub dark_weight: i16,
    pub light_weight: i16,
    pub dark_color: [u16; 3],
    pub light_color: [u16; 3],
    pub transition: u32,
    pub markers: Vec<MarkerEntry>,
    pub raw: Vec<u8>,
}

impl M2EditableMesh {
    pub fn from_bytes(tag_id: FourCC, data: &[u8]) -> Result<Self> {
        let parsed = MeshTag::from_bytes(data).map_err(|e| anyhow!("mesh parse error: {e}"))?;
        let reverb = parsed.reverb.unwrap_or(0);
        let flags = MeshTag::flags_from_bytes(data);
        let mut markers = parsed.markers;
        for marker in &mut markers {
            marker.yaw = i16::from_be_bytes([marker.type_data[0], marker.type_data[1]]);
            marker.pitch = i16::from_be_bytes([marker.type_data[2], marker.type_data[3]]);
        }
        Ok(Self {
            tag_id,
            landscape_tag: parsed.landscape_tag,
            media_tag: parsed.media_tag,
            string_list_tag: read_opt_fourcc(data, 140),
            postgame_tag: read_opt_fourcc(data, 144),
            pregame_story_tag: read_opt_fourcc(data, 148),
            overhead_tag: read_opt_fourcc(data, 152),
            next_mesh_id: read_opt_fourcc(data, 156),
            ambient_sound_tag: read_opt_fourcc(data, MeshTag::AMBIENT_SOUND_TAG_OFFSET),
            flags,
            reverb,
            fog_color: parsed.landscape_shading.fog.color,
            fog_density: parsed.landscape_shading.fog.density(),
            dark_weight: parsed.landscape_shading.dark_weight,
            light_weight: parsed.landscape_shading.light_weight,
            dark_color: parsed.landscape_shading.dark_color,
            light_color: parsed.landscape_shading.light_color,
            transition: parsed.landscape_shading.transition,
            markers,
            raw: data.to_vec(),
        })
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        if self.raw.len() < MeshTag::HEADER_SIZE {
            anyhow::bail!("mesh buffer too short");
        }
        let mut out = self.raw.clone();
        out[0..4].copy_from_slice(&self.landscape_tag.0);
        out[4..8].copy_from_slice(&self.media_tag.0);
        write_be_u32(&mut out, MeshTag::FLAGS_OFFSET, self.flags);
        write_be_i16(&mut out, 0x58, self.dark_weight);
        write_be_i16(&mut out, 0x5a, self.light_weight);
        for (i, c) in self.dark_color.iter().enumerate() {
            write_be_u16(&mut out, 0x5c + 2 * i, *c);
        }
        for (i, c) in self.light_color.iter().enumerate() {
            write_be_u16(&mut out, 0x64 + 2 * i, *c);
        }
        write_be_u32(&mut out, 0x6c, self.transition);
        write_opt_fourcc(
            &mut out,
            MeshTag::AMBIENT_SOUND_TAG_OFFSET,
            self.ambient_sound_tag,
        );
        write_opt_fourcc(&mut out, 140, self.string_list_tag);
        write_opt_fourcc(&mut out, 144, self.postgame_tag);
        write_opt_fourcc(&mut out, 148, self.pregame_story_tag);
        write_opt_fourcc(&mut out, 152, self.overhead_tag);
        write_opt_fourcc(&mut out, 156, self.next_mesh_id);
        write_be_i32(&mut out, MeshTag::REVERB_OFFSET, self.reverb);
        for (i, c) in self.fog_color.iter().enumerate() {
            write_be_u16(&mut out, MESH_FOG_COLOR_OFFSET + 2 * i, *c);
        }
        let density = if self.fog_density.is_finite() {
            self.fog_density.max(0.0)
        } else {
            0.0
        };
        write_be_u32(&mut out, MESH_FOG_DENSITY_OFFSET, density.to_bits());

        let m_count = read_be_u32(&out, MESH_MARKER_COUNT_OFFSET) as usize;
        let m_off = read_be_u32(&out, MESH_MARKER_TABLE_OFFSET_OFFSET) as usize;
        if m_count == self.markers.len() && m_count > 0 {
            let start = MeshTag::HEADER_SIZE.saturating_add(m_off);
            let end = start.saturating_add(m_count.saturating_mul(MarkerEntry::SIZE));
            if let Some(table) = out.get_mut(start..end) {
                for (i, marker) in self.markers.iter().enumerate() {
                    let rec = &mut table[i * MarkerEntry::SIZE..(i + 1) * MarkerEntry::SIZE];
                    write_be_u32(rec, 0, marker.flags);
                    write_be_i16(rec, 4, marker.marker_type);
                    write_be_i16(rec, 6, marker.palette_index);
                    write_be_i16(rec, 8, marker.marker_id);
                    write_be_i16(rec, 10, marker.difficulty_flags);
                    write_be_i32(rec, 12, marker.x);
                    write_be_i32(rec, 16, marker.y);
                    write_be_i32(rec, 20, marker.z);
                    let mut td = marker.type_data;
                    td[0..2].copy_from_slice(&marker.yaw.to_be_bytes());
                    td[2..4].copy_from_slice(&marker.pitch.to_be_bytes());
                    rec[32..64].copy_from_slice(&td);
                }
            }
        }
        Ok(out)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct M2EditableMonster {
    pub tag_id: FourCC,
    pub flags: u32,
    pub animation_collection: FourCC,
    pub standing_sequence: i16,
    pub moving_sequence: i16,
    pub pathfinding_radius: i16,
    pub alert_radius: i16,
    pub engage_distance: i16,
    pub vision: i16,
    pub turn_rate: u16,
    pub speed: i16,
    pub object_tag: Option<FourCC>,
    pub primary_projectile: Option<FourCC>,
    pub impact_group: Option<FourCC>,
    pub attack_count: i16,
    pub sounds: [Option<FourCC>; MONSTER_SOUND_SLOTS],
    pub raw: Vec<u8>,
}

impl M2EditableMonster {
    pub fn from_bytes(tag_id: FourCC, data: &[u8]) -> Result<Self> {
        let parsed =
            UnitTag::from_mons_bytes(data).map_err(|e| anyhow!("mons parse error: {e}"))?;
        let flags = read_be_u32(data, 0x00);
        let attack_count = read_be_i16(data, MONSTER_ATTACK_COUNT_OFFSET);
        let primary_projectile = if attack_count > 0 {
            read_opt_fourcc(data, MONSTER_ATTACKS_OFFSET + 4)
        } else {
            None
        };
        let sounds = std::array::from_fn(|i| read_opt_fourcc(data, MONSTER_SOUNDS_OFFSET + 4 * i));
        Ok(Self {
            tag_id,
            flags,
            animation_collection: parsed.animation_collection,
            standing_sequence: parsed.standing_sequence,
            moving_sequence: parsed.moving_sequence,
            pathfinding_radius: read_be_i16(data, 0x5a),
            alert_radius: read_be_i16(data, 0x6e),
            engage_distance: read_be_i16(data, 0x70),
            vision: read_be_i16(data, 0x78),
            turn_rate: read_be_u16(data, 0x7c),
            speed: read_be_i16(data, 0x7e),
            object_tag: read_opt_fourcc(data, 0x84),
            primary_projectile,
            impact_group: read_opt_fourcc(data, MONSTER_IMPACT_GROUP_OFFSET),
            attack_count,
            sounds,
            raw: data.to_vec(),
        })
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        if self.raw.len() < 1024 {
            anyhow::bail!("mons buffer shorter than 1024 bytes");
        }
        let mut out = self.raw.clone();
        write_be_u32(&mut out, 0x00, self.flags);
        out[0x04..0x08].copy_from_slice(&self.animation_collection.0);
        write_be_i16(&mut out, 0x08, self.standing_sequence);
        write_be_i16(&mut out, 0x0a, self.moving_sequence);
        write_be_i16(&mut out, 0x5a, self.pathfinding_radius);
        write_be_i16(&mut out, 0x6e, self.alert_radius);
        write_be_i16(&mut out, 0x70, self.engage_distance);
        write_be_i16(&mut out, 0x78, self.vision);
        write_be_u16(&mut out, 0x7c, self.turn_rate);
        write_be_i16(&mut out, 0x7e, self.speed);
        write_opt_fourcc(&mut out, 0x84, self.object_tag);
        if self.attack_count > 0 {
            write_opt_fourcc(
                &mut out,
                MONSTER_ATTACKS_OFFSET + 4,
                self.primary_projectile,
            );
        }
        write_opt_fourcc(&mut out, MONSTER_IMPACT_GROUP_OFFSET, self.impact_group);
        for (i, slot) in self.sounds.iter().enumerate() {
            write_opt_fourcc(&mut out, MONSTER_SOUNDS_OFFSET + 4 * i, *slot);
        }
        Ok(out)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct M2EditableUnit {
    pub tag_id: FourCC,
    pub monster_tag_id: FourCC,
    pub collection_ref_tag: FourCC,
    pub raw: Vec<u8>,
}

impl M2EditableUnit {
    pub fn from_bytes(tag_id: FourCC, data: &[u8]) -> Result<Self> {
        let parsed =
            UnitTag::from_unit_bytes(data).map_err(|e| anyhow!("unit parse error: {e}"))?;
        Ok(Self {
            tag_id,
            monster_tag_id: parsed.monster_tag_id,
            collection_ref_tag: parsed.collection_ref_tag,
            raw: data.to_vec(),
        })
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        if self.raw.len() < 8 {
            anyhow::bail!("unit buffer shorter than 8 bytes");
        }
        let mut out = self.raw.clone();
        out[0..4].copy_from_slice(&self.monster_tag_id.0);
        out[4..8].copy_from_slice(&self.collection_ref_tag.0);
        Ok(out)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct M2EditableProjectile {
    pub tag_id: FourCC,
    pub flags: u32,
    pub collection: Option<FourCC>,
    pub sequences: [i16; 3],
    pub detonation_group: Option<FourCC>,
    pub object: Option<FourCC>,
    pub speed: i16,
    pub speed_delta: i16,
    pub velocity_error: i16,
    pub impact_frequency: u16,
    pub collision_chance: u16,
    pub flight_sound: Option<FourCC>,
    pub rebound_sound: Option<FourCC>,
    pub lifetime: i16,
    pub lifetime_delta: i16,
    pub damage_type: i16,
    pub damage_flags: u16,
    pub damage_lower_bound: i16,
    pub damage_delta: i16,
    pub radius_lower_bound: i16,
    pub radius_delta: i16,
    pub raw: Vec<u8>,
}

impl M2EditableProjectile {
    pub fn from_bytes(tag_id: FourCC, data: &[u8]) -> Result<Self> {
        let parsed = ProjectileDefinition::from_bytes(tag_id, data)
            .map_err(|e| anyhow!("proj parse error: {e}"))?;
        let collection = read_opt_fourcc(data, 0x04);
        let sequences = if collection.is_some() {
            [
                read_be_i16(data, 0x08),
                read_be_i16(data, 0x0a),
                read_be_i16(data, 0x0c),
            ]
        } else {
            parsed.sequences
        };
        Ok(Self {
            tag_id,
            flags: parsed.flags,
            collection,
            sequences,
            detonation_group: read_opt_fourcc(data, 0x10),
            object: read_opt_fourcc(data, 0x1c),
            speed: parsed.speed,
            speed_delta: parsed.speed_delta,
            velocity_error: parsed.velocity_error,
            impact_frequency: parsed.impact_frequency,
            collision_chance: parsed.collision_chance,
            flight_sound: read_opt_fourcc(data, 0x3c),
            rebound_sound: read_opt_fourcc(data, 0x40),
            lifetime: parsed.lifetime,
            lifetime_delta: parsed.lifetime_delta,
            damage_type: parsed.damage.damage_type,
            damage_flags: parsed.damage.flags,
            damage_lower_bound: parsed.damage.damage_lower_bound,
            damage_delta: parsed.damage.damage_delta,
            radius_lower_bound: parsed.damage.radius_lower_bound,
            radius_delta: parsed.damage.radius_delta,
            raw: data.to_vec(),
        })
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        if self.raw.len() < mandrake_tag::projectile::PROJECTILE_DEFINITION_SIZE {
            anyhow::bail!("proj buffer shorter than 256 bytes");
        }
        let mut out = self.raw.clone();
        write_be_u32(&mut out, 0x00, self.flags);
        write_opt_fourcc(&mut out, 0x04, self.collection);
        if self.collection.is_some() {
            write_be_i16(&mut out, 0x08, self.sequences[0]);
            write_be_i16(&mut out, 0x0a, self.sequences[1]);
            write_be_i16(&mut out, 0x0c, self.sequences[2]);
        }
        write_opt_fourcc(&mut out, 0x10, self.detonation_group);
        write_opt_fourcc(&mut out, 0x1c, self.object);
        write_be_i16(&mut out, 0x20, self.speed);
        write_be_i16(&mut out, 0x22, self.speed_delta);
        write_be_i16(&mut out, 0x24, self.velocity_error);
        write_be_u16(&mut out, 0x2a, self.impact_frequency);
        write_be_u16(&mut out, 0x2c, self.collision_chance);
        write_opt_fourcc(&mut out, 0x3c, self.flight_sound);
        write_opt_fourcc(&mut out, 0x40, self.rebound_sound);
        write_be_i16(&mut out, 0x50, self.lifetime);
        write_be_i16(&mut out, 0x52, self.lifetime_delta);
        write_be_i16(&mut out, PROJECTILE_DAMAGE_OFFSET, self.damage_type);
        write_be_u16(&mut out, PROJECTILE_DAMAGE_OFFSET + 2, self.damage_flags);
        write_be_i16(
            &mut out,
            PROJECTILE_DAMAGE_OFFSET + 4,
            self.damage_lower_bound,
        );
        write_be_i16(&mut out, PROJECTILE_DAMAGE_OFFSET + 6, self.damage_delta);
        write_be_i16(
            &mut out,
            PROJECTILE_DAMAGE_OFFSET + 8,
            self.radius_lower_bound,
        );
        write_be_i16(&mut out, PROJECTILE_DAMAGE_OFFSET + 10, self.radius_delta);
        Ok(out)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct M2EditableObject {
    pub tag_id: FourCC,
    pub flags: u16,
    pub gravity: i16,
    pub elasticity: i16,
    pub terminal_velocity: i16,
    pub vitality: u16,
    pub vitality_delta: i16,
    pub scale: u16,
    pub scale_delta: i16,
    pub damage_threshold: i16,
    pub raw: Vec<u8>,
}

impl M2EditableObject {
    pub fn from_bytes(tag_id: FourCC, data: &[u8]) -> Result<Self> {
        let def = ObjectDefinition::from_bytes(tag_id, data)
            .map_err(|e| anyhow!("obje parse error: {e}"))?;
        let phys = ObjectPhysics::from_bytes(data)
            .map_err(|e| anyhow!("obje physics parse error: {e}"))?;
        Ok(Self {
            tag_id,
            flags: def.flags,
            gravity: phys.gravity,
            elasticity: phys.elasticity,
            terminal_velocity: phys.terminal_velocity,
            vitality: def.vitality,
            vitality_delta: def.vitality_delta,
            scale: def.scale,
            scale_delta: def.scale_delta,
            damage_threshold: phys.damage_threshold,
            raw: data.to_vec(),
        })
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        if self.raw.len() < mandrake_tag::object::OBJECT_DEFINITION_SIZE {
            anyhow::bail!("obje buffer shorter than 64 bytes");
        }
        let mut out = self.raw.clone();
        write_be_u16(&mut out, 0x00, self.flags);
        write_be_i16(&mut out, 0x02, self.gravity);
        write_be_i16(&mut out, 0x04, self.elasticity);
        write_be_i16(&mut out, 0x06, self.terminal_velocity);
        write_be_u16(&mut out, 0x08, self.vitality);
        write_be_i16(&mut out, 0x0a, self.vitality_delta);
        write_be_u16(&mut out, 0x0c, self.scale);
        write_be_i16(&mut out, 0x0e, self.scale_delta);
        write_be_i16(&mut out, 0x30, self.damage_threshold);
        Ok(out)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct M2EditableScenery {
    pub tag_id: FourCC,
    pub flags: u32,
    pub collection_tag: FourCC,
    pub object_tag: Option<FourCC>,
    pub projectile_tag: Option<FourCC>,
    pub sequence_index: i16,
    pub destroyed_sequence_index: i16,
    pub raw: Vec<u8>,
}

impl M2EditableScenery {
    pub fn from_bytes(tag_id: FourCC, data: &[u8]) -> Result<Self> {
        let parsed = SceneryTag::from_bytes(data).map_err(|e| anyhow!("scen parse error: {e}"))?;
        Ok(Self {
            tag_id,
            flags: parsed.flags,
            collection_tag: parsed.collection_tag,
            object_tag: read_opt_fourcc(data, 0x08),
            projectile_tag: if data.len() >= 32 {
                read_opt_fourcc(data, 28)
            } else {
                None
            },
            sequence_index: parsed.sequence_index,
            destroyed_sequence_index: parsed.destroyed_sequence_index,
            raw: data.to_vec(),
        })
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        if self.raw.len() < SceneryTag::SIZE {
            anyhow::bail!("scen buffer shorter than 128 bytes");
        }
        let mut out = self.raw.clone();
        write_be_u32(&mut out, 0x00, self.flags);
        out[0x04..0x08].copy_from_slice(&self.collection_tag.0);
        write_opt_fourcc(&mut out, 0x08, self.object_tag);
        write_opt_fourcc(&mut out, 28, self.projectile_tag);
        write_be_i16(&mut out, 40, self.sequence_index);
        write_be_i16(&mut out, 42, self.destroyed_sequence_index);
        Ok(out)
    }
}
