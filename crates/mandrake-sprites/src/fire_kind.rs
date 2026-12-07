//! Which objects and surfaces burn, and how: the classification the fire effects and the
//! local projectiles share.

use mandrake_common::FourCC;
use mandrake_view::billboard::{
    BILLBOARD_FLAG_FIRE_EXPLOSION, BILLBOARD_FLAG_FIRE_FLAME, BILLBOARD_FLAG_FIRE_SMOKE,
};

const DWARF_EXPLOSION_MIN_SCALE: i32 = 180;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FireKind {
    None,
    Flame,
    Explosion,
    Smoke,
}

impl FireKind {
    pub fn billboard_flag(self) -> u32 {
        match self {
            Self::None => 0,
            Self::Flame => BILLBOARD_FLAG_FIRE_FLAME,
            Self::Explosion => BILLBOARD_FLAG_FIRE_EXPLOSION,
            Self::Smoke => BILLBOARD_FLAG_FIRE_SMOKE,
        }
    }
}

pub fn is_fiery_explosion(definition: FourCC, damage_type: i16) -> bool {
    match damage_type {
        9 => true,
        0 => !matches!(
            &definition.0,
            b"wiex" | b"wipp" | b"deex" | b"10dd" | b"10wd" | b"10ww"
        ),
        _ => false,
    }
}

pub fn is_continuous_fire_source(tag: FourCC, sequence: u8) -> bool {
    match &tag.0 {
        b"fire" | b"11cf" => sequence == 0,
        b"mafi" | b"labu" => true,
        _ => false,
    }
}

pub fn classify_local_surface(
    collection_reference: FourCC,
    sequence: u8,
    is_lighten: bool,
) -> FireKind {
    match &collection_reference.0 {
        b"inme" | b"effe" | b"07wm" | b"16gs" if matches!(sequence, 11 | 12) => FireKind::Smoke,
        b"dwnt" if sequence == 26 => FireKind::Smoke,
        b"dwar" if sequence == 28 => FireKind::Smoke,
        b"dwmo" if sequence == 24 => FireKind::Smoke,
        b"fire" | b"11cf" if sequence == 0 => FireKind::Flame,
        b"mafi" | b"labu" => FireKind::Flame,
        b"dwnt" | b"dwar" if matches!(sequence, 24 | 29) => FireKind::Explosion,
        b"dwmo" if sequence == 23 => FireKind::Explosion,
        b"maud" if sequence == 26 => FireKind::Flame,
        _ if is_lighten => FireKind::Flame,
        _ => FireKind::None,
    }
}

pub fn classify_drawn_object(
    collection: FourCC,
    sequence: u8,
    scale: i32,
    is_monster: bool,
    is_lighten: bool,
) -> FireKind {
    if is_monster {
        return FireKind::None;
    }
    match &collection.0 {
        b"inme" | b"effe" | b"07wm" | b"16gs" if matches!(sequence, 11 | 12) => FireKind::Smoke,
        b"dwm2" if matches!(sequence, 26 | 28) => FireKind::Smoke,
        b"dwmo" if sequence == 24 => FireKind::Smoke,
        b"fire" | b"11cf" if sequence == 0 => FireKind::Flame,
        b"mafi" | b"labu" => FireKind::Flame,
        // Full-size dwarf fireballs (scale 256) are explosion cores; tiny bottle-shard trail
        // sparks share sequence 24 at ~0.4x scale and only receive soft flame glow.
        b"dwm2" if sequence == 24 && scale >= DWARF_EXPLOSION_MIN_SCALE => FireKind::Explosion,
        b"dwm2" if sequence == 24 => FireKind::Flame,
        b"dwm2" if sequence == 29 => FireKind::Explosion,
        b"dwmo" if sequence == 23 => FireKind::Explosion,
        b"ma02" if sequence == 10 => FireKind::Explosion,
        b"ma02" if matches!(sequence, 23 | 26) => FireKind::Flame,
        _ if is_lighten => FireKind::Flame,
        _ => FireKind::None,
    }
}

pub fn classify_scenery(scen_tag: Option<FourCC>, is_lighten: bool) -> FireKind {
    if is_lighten {
        return FireKind::Flame;
    }
    if let Some(tag) = scen_tag
        && matches!(&tag.0, b"17ca" | b"20ca" | b"tito" | b"tofn" | b"cast")
    {
        return FireKind::Flame;
    }
    FireKind::None
}
