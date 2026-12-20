//! Which objects and surfaces burn, and how: the classification the fire effects and the
//! local projectiles share.

use mandrake_common::FourCC;
use mandrake_view::billboard::{
    BILLBOARD_FLAG_FIRE_CONTRAIL, BILLBOARD_FLAG_FIRE_EXPLOSION, BILLBOARD_FLAG_FIRE_FLAME,
    BILLBOARD_FLAG_FIRE_SMOKE, BILLBOARD_FLAG_LIGHTNING_GLOW, BILLBOARD_FLAG_MAGIC_GLOW,
};

const DWARF_EXPLOSION_MIN_SCALE: i32 = 180;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FireKind {
    None,
    Flame,
    Contrail,
    Explosion,
    Smoke,
    MagicGlow,
    LightningGlow,
}

impl FireKind {
    pub fn billboard_flag(self) -> u32 {
        match self {
            Self::None => 0,
            Self::Flame => BILLBOARD_FLAG_FIRE_FLAME,
            Self::Contrail => BILLBOARD_FLAG_FIRE_CONTRAIL,
            Self::Explosion => BILLBOARD_FLAG_FIRE_EXPLOSION,
            Self::Smoke => BILLBOARD_FLAG_FIRE_SMOKE,
            Self::MagicGlow => BILLBOARD_FLAG_MAGIC_GLOW,
            Self::LightningGlow => BILLBOARD_FLAG_LIGHTNING_GLOW,
        }
    }
}

pub fn is_fiery_explosion(definition: FourCC, damage_type: i16) -> bool {
    match damage_type {
        9 => true,
        0 => !matches!(
            &definition.0,
            b"wiex"
                | b"wipp"
                | b"deex"
                | b"10dd"
                | b"10wd"
                | b"10ww"
                | b"25st"
                | b"23st"
                | b"shrv"
                | b"shdu"
                | b"shdr"
                | b"mylf"
                | b"mysv"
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
        b"ligh" if sequence == 4 => FireKind::Smoke,
        b"fire" | b"11cf" if sequence == 0 => FireKind::Flame,
        b"mafi" | b"labu" => FireKind::Flame,
        b"dwnt" | b"dwar" if matches!(sequence, 24 | 29) => FireKind::Explosion,
        b"dwmo" if sequence == 23 => FireKind::Explosion,
        b"maud" if sequence == 10 => FireKind::Explosion,
        b"maud" if matches!(sequence, 24 | 26) => FireKind::Flame,
        b"albo" if matches!(sequence, 0..=2) => FireKind::MagicGlow,
        b"shad" | b"Shad" if matches!(sequence, 12 | 13) => FireKind::MagicGlow,
        b"sorc" if matches!(sequence, 10 | 12) => FireKind::MagicGlow,
        b"ligh" | b"13mw" if sequence == 3 => FireKind::LightningGlow,
        _ if is_lighten => FireKind::Contrail,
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
        b"ligh" if sequence == 4 => FireKind::Smoke,
        b"fire" | b"11cf" if sequence == 0 => FireKind::Flame,
        b"mafi" | b"labu" => FireKind::Flame,
        b"dwm2" if sequence == 24 && scale >= DWARF_EXPLOSION_MIN_SCALE => FireKind::Explosion,
        b"dwm2" if sequence == 24 => FireKind::Contrail,
        b"dwm2" if sequence == 29 => FireKind::Explosion,
        b"dwmo" if sequence == 23 => FireKind::Explosion,
        b"ma02" if matches!(sequence, 10 | 11) => FireKind::Explosion,
        b"ma02" if matches!(sequence, 23 | 26) => FireKind::Flame,
        b"albo" if matches!(sequence, 0..=2) => FireKind::MagicGlow,
        b"shad" | b"Shad" if matches!(sequence, 12 | 13) => FireKind::MagicGlow,
        b"sorc" if matches!(sequence, 10 | 12) => FireKind::MagicGlow,
        b"ligh" | b"13mw" if sequence == 3 => FireKind::LightningGlow,
        _ if is_lighten => FireKind::Contrail,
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

/// A per-projectile glow chosen by the PC client's projectile lighting presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlowKind {
    None,
    Fire,
    Magic,
    Lightning,
}

/// The client's projectile lighting presets, as far as the sprite set needs them. The V4 has
/// none and uses the collection heuristic alone.
pub trait ProjectileGlow {
    /// The glow chosen for a projectile definition; None leaves it to the heuristic.
    fn projectile_glow(&self, definition: FourCC) -> Option<GlowKind>;
}

pub fn classify_drawn_object_with_glow(
    collection: FourCC,
    sequence: u8,
    scale: i32,
    is_monster: bool,
    is_lighten: bool,
    proj_def: Option<FourCC>,
    glow: Option<&dyn ProjectileGlow>,
) -> FireKind {
    if is_monster {
        return FireKind::None;
    }
    let heuristic = classify_drawn_object(collection, sequence, scale, false, is_lighten);
    let (Some(tag), Some(glow)) = (proj_def, glow) else {
        return heuristic;
    };
    match glow.projectile_glow(tag) {
        None => heuristic,
        Some(GlowKind::None) => FireKind::None,
        Some(GlowKind::Magic) => FireKind::MagicGlow,
        Some(GlowKind::Lightning) => FireKind::LightningGlow,
        Some(GlowKind::Fire) => match heuristic {
            FireKind::Flame | FireKind::Explosion | FireKind::Contrail | FireKind::Smoke => {
                heuristic
            }
            FireKind::None | FireKind::MagicGlow | FireKind::LightningGlow => FireKind::Explosion,
        },
    }
}
