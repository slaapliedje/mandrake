use mandrake_common::FourCC;
use mandrake_tag::TagArchive;
use mandrake_tag::m3::{M3EditableMonsterTag, M3UnitTag};

const MONS_CLASS_MISSILE: u16 = 1;
const MONS_CLASS_AMBIENT: u16 = 5;
const MONS_FLAG_UNDEAD: u32 = 0x0000_0400;
const MONS_FLAG_GIANT: u32 = 0x0000_1000;
const ATTACK_FLAG_MISSILE: u16 = 0x0200;

pub const DEFAULT_FALLBACK_UNIT: FourCC = FourCC(*b"wam1");

// Checked before M2 unit existence so Myth III FourCC collisions resolve to the intended role.
pub const FOURCC_COLLISION_OVERRIDES: &[([u8; 4], [u8; 4])] = &[
    (*b"dwmo", *b"dwar"),
    (*b"wada", *b"maud"),
    (*b"brun", *b"warr"),
    (*b"jom1", *b"fetc"),
    (*b"dwpa", *b"dwpa"),
    (*b"soum", *b"alri"),
    (*b"ogre", *b"ogre"),
];

pub const M3_ONLY_MP_OVERRIDES: &[([u8; 4], [u8; 4])] = &[
    (*b"jour", *b"jom1"),
    (*b"nesk", *b"stkn"),
    (*b"nehg", *b"joun"),
    (*b"nebe", *b"bers"),
    (*b"neat", *b"arch"),
    (*b"hegu", *b"wam1"),
    (*b"fetd", *b"fetc"),
    (*b"mybb", *b"mysm"),
    (*b"myhu", *b"mysm"),
    (*b"triw", *b"trow"),
    (*b"ghpr", *b"wane"),
    (*b"ghbr", *b"ogre"),
    (*b"unzo", *b"thmy"),
    (*b"lymu", *b"shad"),
    (*b"ramu", *b"sorc"),
    (*b"sysg", *b"trow"),
    (*b"comp", *b"alri"),
    (*b"colu", *b"alri"),
    (*b"gopf", *b"peas"),
    (*b"llpf", *b"peas"),
    (*b"llpm", *b"peas"),
];

pub const DIRECT_1_TO_1_MP_UNITS: &[[u8; 4]] = &[
    *b"wam1", *b"arch", *b"dwar", *b"bers", *b"joun", *b"trow", *b"dwhe", *b"maud", *b"thmy",
    *b"soul", *b"wigh", *b"wifl", *b"ghol", *b"spid", *b"mysm", *b"mybt", *b"chic", *b"chst",
];

pub const LEGACY_UNIT_ALIASES: &[([u8; 4], [u8; 4])] = &[
    (*b"herg", *b"joun"),
    (*b"warl", *b"maud"),
    (*b"myrk", *b"mysm"),
    (*b"myrg", *b"mybi"),
    (*b"brig", *b"warr"),
    (*b"skni", *b"stkn"),
    (*b"pigh", *b"pihu"),
    (*b"trwl", *b"trow"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitMappingSource {
    NativeM2,
    CuratedOverride,
    DirectMatch,
    ClassifiedFallback,
    DefaultFallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitMapping {
    pub m2_tag: FourCC,
    pub source: UnitMappingSource,
}

fn has_m2_unit(m2_archive: &TagArchive, id: FourCC) -> bool {
    m2_archive.find_tag_by_id(FourCC(*b"unit"), id).is_some()
}

pub fn lookup_curated_override(tag: FourCC) -> Option<FourCC> {
    for &(src, dst) in FOURCC_COLLISION_OVERRIDES {
        if tag.0 == src {
            return Some(FourCC(dst));
        }
    }
    for &(src, dst) in M3_ONLY_MP_OVERRIDES {
        if tag.0 == src {
            return Some(FourCC(dst));
        }
    }
    for &(src, dst) in LEGACY_UNIT_ALIASES {
        if tag.0 == src {
            return Some(FourCC(dst));
        }
    }
    None
}

fn classify_custom_m3_unit(tag: FourCC, m3_archive: &TagArchive) -> Option<FourCC> {
    let unit_entry = m3_archive.find_tag_by_id(FourCC(*b"unit"), tag)?;
    let unit_raw = m3_archive.get_tag_data(unit_entry).ok()?;
    let unit = M3UnitTag::from_bytes(&unit_raw).ok()?;
    let mons_entry = m3_archive.find_tag_by_id(FourCC(*b"mons"), unit.monster_tag)?;
    let mons_raw = m3_archive.get_tag_data(mons_entry).ok()?;
    let mons = M3EditableMonsterTag::from_bytes(&mons_raw).ok()?;
    Some(classify_m3_monster(&mons))
}

pub fn classify_m3_monster(mons: &M3EditableMonsterTag) -> FourCC {
    if mons.monster_class == MONS_CLASS_AMBIENT {
        return FourCC(*b"peas");
    }
    if (mons.flags & MONS_FLAG_GIANT) != 0 {
        return FourCC(*b"ogre");
    }
    let has_missile_attack = mons
        .attacks
        .iter()
        .take(mons.clamped_attack_count())
        .any(|atk| (atk.flags & ATTACK_FLAG_MISSILE) != 0);
    if mons.monster_class == MONS_CLASS_MISSILE || has_missile_attack {
        return FourCC(*b"arch");
    }
    if (mons.flags & MONS_FLAG_UNDEAD) != 0 {
        return FourCC(*b"thmy");
    }
    DEFAULT_FALLBACK_UNIT
}

pub fn map_m3_unit_to_m2(
    tag: FourCC,
    m2_archive: &TagArchive,
    m3_archive: &TagArchive,
    native_m2_units: bool,
) -> UnitMapping {
    map_m3_unit_to_m2_optional(tag, m2_archive, Some(m3_archive), native_m2_units)
}

pub fn map_m3_unit_to_m2_optional(
    tag: FourCC,
    m2_archive: &TagArchive,
    m3_archive: Option<&TagArchive>,
    native_m2_units: bool,
) -> UnitMapping {
    if native_m2_units {
        if has_m2_unit(m2_archive, tag) {
            return UnitMapping {
                m2_tag: tag,
                source: UnitMappingSource::NativeM2,
            };
        }
        tracing::warn!(
            "M3->M2 native unit '{tag}' not found in Myth II archive; falling back to 'wam1'"
        );
        return UnitMapping {
            m2_tag: DEFAULT_FALLBACK_UNIT,
            source: UnitMappingSource::DefaultFallback,
        };
    }

    if let Some(mapped) = lookup_curated_override(tag)
        && has_m2_unit(m2_archive, mapped)
    {
        return UnitMapping {
            m2_tag: mapped,
            source: UnitMappingSource::CuratedOverride,
        };
    }

    if has_m2_unit(m2_archive, tag) {
        return UnitMapping {
            m2_tag: tag,
            source: UnitMappingSource::DirectMatch,
        };
    }

    if let Some(m3_arch) = m3_archive
        && let Some(classified) = classify_custom_m3_unit(tag, m3_arch)
        && has_m2_unit(m2_archive, classified)
    {
        return UnitMapping {
            m2_tag: classified,
            source: UnitMappingSource::ClassifiedFallback,
        };
    }

    tracing::warn!("M3->M2 unit '{tag}' not found in Myth II archive; falling back to 'wam1'");
    UnitMapping {
        m2_tag: DEFAULT_FALLBACK_UNIT,
        source: UnitMappingSource::DefaultFallback,
    }
}
