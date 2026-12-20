use std::collections::{HashMap, HashSet};

use mandrake_common::FourCC;
use mandrake_tag::m3::{
    M3_DAMAGE_TYPE_FIRE, M3EditableProjectileGroupTag, M3EditableProjectileTag, M3MediTag,
    M3SceneryTag,
};
use mandrake_tag::mesh::{MediaCoverage, MeshLod};
use mandrake_tag::{
    MESH_HEIGHT_VOID, MarkerEntry, MarkerPaletteEntry, MeshHeightCorner, MeshHeightMode, MeshTag,
    TagArchive, get_mesh_height,
};

use crate::balance::M3BalanceOverlay;
use crate::catalog::{LEVEL_NET_TYPES, LEVEL_TRADING, LEVEL_VETERANS};
use crate::error::{M3InM2Error, Result};
use crate::units::{UnitMappingSource, map_m3_unit_to_m2};
use crate::virtual_plugin::is_solid_m3_scenery_flags;

const MARKER_TYPE_OBSERVER: i16 = MarkerPaletteEntry::TYPE_OBSERVER;
const MARKER_TYPE_SCENERY: i16 = MarkerPaletteEntry::TYPE_SCENERY;
const MARKER_TYPE_UNIT: i16 = MarkerPaletteEntry::TYPE_UNIT;
const MARKER_TYPE_AMBIENT_SOUND: i16 = MarkerPaletteEntry::TYPE_SOUND;
const MARKER_FLAG_INVISIBLE: u32 = 0x0001;
const UNIT_PALETTE_FLAG_ADJUSTABLE: u16 = 0x0002;
const UNIT_PALETTE_FLAG_NO_TRADING: u16 = 0x0008;
const TERRAIN_M3_SLOPED: u16 = 4;
const TERRAIN_M2_ROCKY: u16 = 8;
const CELL_MEDIA_FLAGS_MASK: u16 = 0x1d00;

// Preserve intentional flying/elevated unit placements above half a world cell; snap grounded or
// stale/underground markers cleanly onto the terrain surface.
const ELEVATED_UNIT_Z_THRESHOLD: i32 = 256;

const STOCK_WATER_MEDIA_TAGS: &[[u8; 4]] = &[
    *b"pehw", *b"rhbw", *b"20me", *b"20mm", *b"40fw", *b"45me", *b"50me", *b"60ri",
];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct M3PatchOptions<'a> {
    pub native_m2_units: bool,
    pub balance: Option<&'a M3BalanceOverlay>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3PatchSummary {
    pub mesh_id: FourCC,
    pub mapped_units: usize,
    pub fallback_units: usize,
    pub balance_overridden_units: usize,
    pub balance_disabled_palettes: usize,
    pub balance_stripped_unit_markers: usize,
    pub balance_trade_only_palettes: usize,
    pub kept_scenery_palettes: usize,
    pub stripped_scenery_palettes: usize,
    pub stripped_ambient_palettes: usize,
    pub stripped_other_palettes: usize,
    pub stripped_other_markers: usize,
    pub normalized_marker_z: usize,
    pub remapped_sloped_cells: usize,
    pub blocked_obstacle_cells: usize,
    pub mapped_media: Option<FourCC>,
    pub kept_scenery_tags: HashSet<FourCC>,
}

impl M3PatchSummary {
    fn new(mesh_id: FourCC) -> Self {
        Self {
            mesh_id,
            mapped_units: 0,
            fallback_units: 0,
            balance_overridden_units: 0,
            balance_disabled_palettes: 0,
            balance_stripped_unit_markers: 0,
            balance_trade_only_palettes: 0,
            kept_scenery_palettes: 0,
            stripped_scenery_palettes: 0,
            stripped_ambient_palettes: 0,
            stripped_other_palettes: 0,
            stripped_other_markers: 0,
            normalized_marker_z: 0,
            remapped_sloped_cells: 0,
            blocked_obstacle_cells: 0,
            mapped_media: None,
            kept_scenery_tags: HashSet::new(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct UnitPalettePlan {
    new_palette_index: Option<i16>,
    max_count: Option<usize>,
    disabled: bool,
    trade_only: bool,
}

#[derive(Debug, Clone, Copy)]
enum SceneryPalettePlan {
    Kept(i16),
    Stripped { is_solid: bool },
}

fn has_tag(archive: &TagArchive, group: &[u8; 4], id: FourCC) -> bool {
    archive.find_tag_by_id(FourCC(*group), id).is_some()
}

fn tag_data(archive: &TagArchive, group: &[u8; 4], id: FourCC) -> Option<Vec<u8>> {
    let entry = archive.find_tag_by_id(FourCC(*group), id)?;
    archive.get_tag_data(entry).ok()
}

fn clear_header_fourcc_if_missing(
    data: &mut [u8],
    offset: usize,
    group: &[u8; 4],
    m2_archive: &TagArchive,
) {
    if !offset.checked_add(4).is_some_and(|end| end <= data.len()) {
        return;
    }
    let raw = [
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ];
    if raw == [0xff; 4] || raw == [0x00; 4] {
        return;
    }
    if !has_tag(m2_archive, group, FourCC::new(raw)) {
        data[offset..offset + 4].copy_from_slice(&[0xff, 0xff, 0xff, 0xff]);
    }
}

fn is_harmful_lava_media(media_id: FourCC, m3_archive: &TagArchive) -> bool {
    if STOCK_WATER_MEDIA_TAGS.contains(&media_id.0) {
        return false;
    }
    let Some(entry) = m3_archive.find_tag_by_id(FourCC(*b"medi"), media_id) else {
        return false;
    };
    let lower = entry.name.to_ascii_lowercase();
    if lower.contains("lava") || lower.contains("magma") || lower.contains("molten") {
        return true;
    }
    let Ok(raw) = m3_archive.get_tag_data(entry) else {
        return false;
    };
    let Ok(medi) = M3MediTag::from_bytes(&raw) else {
        return false;
    };
    for prgr_id in medi.projectile_groups.into_iter().flatten() {
        let Some(prgr_raw) = tag_data(m3_archive, b"prgr", prgr_id) else {
            continue;
        };
        let Ok(prgr) = M3EditableProjectileGroupTag::from_bytes(&prgr_raw) else {
            continue;
        };
        for part in prgr.parts.iter().take(prgr.part_count()) {
            let Some(proj_id) = part.projectile_tag else {
                continue;
            };
            let Some(proj_raw) = tag_data(m3_archive, b"proj", proj_id) else {
                continue;
            };
            if let Ok(proj) = M3EditableProjectileTag::from_bytes(&proj_raw)
                && proj.damage.damage_type == M3_DAMAGE_TYPE_FIRE
            {
                return true;
            }
        }
    }
    false
}

fn map_media_tag(
    media_id: FourCC,
    m2_archive: &TagArchive,
    m3_archive: &TagArchive,
) -> Option<FourCC> {
    if media_id.0 == [0xff; 4] || media_id.0 == [0x00; 4] {
        return None;
    }
    if has_tag(m2_archive, b"medi", media_id) {
        return Some(media_id);
    }
    if is_harmful_lava_media(media_id, m3_archive) && has_tag(m2_archive, b"medi", FourCC(*b"icte"))
    {
        return Some(FourCC(*b"icte"));
    }
    if has_tag(m2_archive, b"medi", FourCC(*b"wate")) {
        return Some(FourCC(*b"wate"));
    }
    None
}

fn read_cell_corner(
    data: &[u8],
    cells_base: Option<usize>,
    cell_w: usize,
    cx: usize,
    cy: usize,
) -> MeshHeightCorner {
    let Some(off) = cells_base.and_then(|base| {
        cy.checked_mul(cell_w)
            .and_then(|row| row.checked_add(cx))
            .and_then(|idx| idx.checked_mul(MeshTag::CELL_SIZE))
            .and_then(|rel| base.checked_add(rel))
    }) else {
        return (0, 0, 0);
    };
    if !off.checked_add(10).is_some_and(|end| end <= data.len()) {
        return (0, 0, 0);
    }
    let physical = i16::from_be_bytes([data[off], data[off + 1]]);
    let flags = u16::from_be_bytes([data[off + 4], data[off + 5]]);
    let media = i16::from_be_bytes([data[off + 8], data[off + 9]]);
    (physical, media, flags)
}

fn sample_physical_height(
    data: &[u8],
    cells_base: Option<usize>,
    cell_w: usize,
    cell_h: usize,
    x: i32,
    y: i32,
) -> i32 {
    get_mesh_height(cell_w, cell_h, x, y, MeshHeightMode::Physical, |cx, cy| {
        read_cell_corner(data, cells_base, cell_w, cx, cy)
    })
}

fn normalize_marker_z(
    data: &mut [u8],
    marker_off: usize,
    cells_base: Option<usize>,
    cell_w: usize,
    cell_h: usize,
    allow_elevated: bool,
) -> bool {
    if cell_w == 0
        || cell_h == 0
        || !marker_off
            .checked_add(24)
            .is_some_and(|end| end <= data.len())
    {
        return false;
    }
    let mx = i32::from_be_bytes([
        data[marker_off + 12],
        data[marker_off + 13],
        data[marker_off + 14],
        data[marker_off + 15],
    ]);
    let my = i32::from_be_bytes([
        data[marker_off + 16],
        data[marker_off + 17],
        data[marker_off + 18],
        data[marker_off + 19],
    ]);
    let mz = i32::from_be_bytes([
        data[marker_off + 20],
        data[marker_off + 21],
        data[marker_off + 22],
        data[marker_off + 23],
    ]);
    let ground = sample_physical_height(data, cells_base, cell_w, cell_h, mx, my);
    if ground == MESH_HEIGHT_VOID {
        return false;
    }
    let target_z = if allow_elevated && mz.saturating_sub(ground) > ELEVATED_UNIT_Z_THRESHOLD {
        mz
    } else {
        ground
    };
    if target_z != mz {
        data[marker_off + 20..marker_off + 24].copy_from_slice(&target_z.to_be_bytes());
        true
    } else {
        false
    }
}

// Myth III terrain type 4 (Sloped) is passable for all combat units and used on stairs, ladders,
// and walkable slopes, whereas Myth II terrain type 4 (Steep) is impassable to most walking units.
fn remap_sloped_terrain_cells(
    data: &mut [u8],
    cells_base: Option<usize>,
    cell_w: usize,
    cell_h: usize,
) -> usize {
    let Some(base) = cells_base else {
        return 0;
    };
    let Some(cell_count) = cell_w.checked_mul(cell_h) else {
        return 0;
    };
    let mut remapped = 0usize;
    for idx in 0..cell_count {
        let Some(off) = idx
            .checked_mul(MeshTag::CELL_SIZE)
            .and_then(|rel| base.checked_add(rel))
        else {
            break;
        };
        if !off.checked_add(6).is_some_and(|end| end <= data.len()) {
            break;
        }
        let old_flags = u16::from_be_bytes([data[off + 4], data[off + 5]]);
        let t_hi = (old_flags >> 4) & 0x000f;
        let t_lo = old_flags & 0x000f;
        let new_hi = if t_hi == TERRAIN_M3_SLOPED {
            TERRAIN_M2_ROCKY
        } else {
            t_hi
        };
        let new_lo = if t_lo == TERRAIN_M3_SLOPED {
            TERRAIN_M2_ROCKY
        } else {
            t_lo
        };
        let new_flags = (old_flags & 0xff00) | (new_hi << 4) | new_lo;
        if new_flags != old_flags {
            data[off + 4..off + 6].copy_from_slice(&new_flags.to_be_bytes());
            remapped += 1;
        }
    }
    remapped
}

fn normalize_m3_cells(
    data: &mut [u8],
    cells_base: Option<usize>,
    cell_w: usize,
    cell_h: usize,
    has_mapped_media: bool,
) {
    let Some(base) = cells_base else {
        return;
    };
    let Some(cell_count) = cell_w.checked_mul(cell_h) else {
        return;
    };
    for idx in 0..cell_count {
        let Some(off) = idx
            .checked_mul(MeshTag::CELL_SIZE)
            .and_then(|rel| base.checked_add(rel))
        else {
            break;
        };
        if !off
            .checked_add(MeshTag::CELL_SIZE)
            .is_some_and(|end| end <= data.len())
        {
            break;
        }
        let physical_height = i16::from_be_bytes([data[off], data[off + 1]]);
        let old_flags = u16::from_be_bytes([data[off + 4], data[off + 5]]);
        let media_height = i16::from_be_bytes([data[off + 8], data[off + 9]]);
        if !has_mapped_media || physical_height > media_height {
            let new_flags = old_flags & !CELL_MEDIA_FLAGS_MASK;
            if new_flags != old_flags {
                data[off + 4..off + 6].copy_from_slice(&new_flags.to_be_bytes());
            }
        }
        data[off + 10..off + 12].copy_from_slice(&(-1i16).to_be_bytes());
    }
}

fn normalize_media_coverage(
    data: &mut Vec<u8>,
    mesh_id: FourCC,
    cells_base: Option<usize>,
    cell_w: usize,
    cell_h: usize,
    has_mapped_media: bool,
) -> Result<()> {
    let cov_off = MediaCoverage::SECTION_OFFSET;
    if !has_mapped_media || cell_w == 0 || cell_h == 0 {
        data[cov_off..cov_off + 8].fill(0);
        return Ok(());
    }
    let old_off = u32::from_be_bytes([
        data[cov_off],
        data[cov_off + 1],
        data[cov_off + 2],
        data[cov_off + 3],
    ]) as usize;
    let old_size = u32::from_be_bytes([
        data[cov_off + 4],
        data[cov_off + 5],
        data[cov_off + 6],
        data[cov_off + 7],
    ]) as usize;
    if old_size == 0 {
        data[cov_off..cov_off + 8].fill(0);
        return Ok(());
    }
    let Some(old_start) = MeshTag::HEADER_SIZE.checked_add(old_off) else {
        data[cov_off..cov_off + 8].fill(0);
        return Ok(());
    };
    let Some(old_end) = old_start.checked_add(old_size) else {
        data[cov_off..cov_off + 8].fill(0);
        return Ok(());
    };
    if old_end > data.len() {
        data[cov_off..cov_off + 8].fill(0);
        return Ok(());
    }
    let (Ok(cw_u16), Ok(ch_u16)) = (u16::try_from(cell_w), u16::try_from(cell_h)) else {
        return Ok(());
    };
    let width = i32::from(cw_u16) * 8;
    let height = i32::from(ch_u16) * 8;
    let Ok(width_i16) = i16::try_from(width) else {
        data[cov_off..cov_off + 8].fill(0);
        return Ok(());
    };

    let orig_cov = MediaCoverage::from_mesh_bytes(data, cw_u16, ch_u16);
    let term_bytes = width_i16.to_be_bytes();
    let mut new_bytes = Vec::with_capacity(old_size);
    for py in 0..height {
        let row_all_dry = orig_cov
            .rows
            .get(py as usize)
            .is_none_or(|r| r.len() == 1 && i32::from(r[0]) >= width);
        if row_all_dry {
            new_bytes.extend_from_slice(&term_bytes);
            continue;
        }
        let cy = (py / 8) as usize;
        let cy1 = (cy + 1).min(cell_h - 1);
        let wy = (py << 6) + 0x20;
        let mut cur = false;
        for cx in 0..cell_w {
            let cx1 = (cx + 1).min(cell_w - 1);
            let (p00, m00, _) = read_cell_corner(data, cells_base, cell_w, cx, cy);
            let (p10, m10, _) = read_cell_corner(data, cells_base, cell_w, cx1, cy);
            let (p01, m01, _) = read_cell_corner(data, cells_base, cell_w, cx, cy1);
            let (p11, m11, _) = read_cell_corner(data, cells_base, cell_w, cx1, cy1);
            let px0 = cx as i32 * 8;
            if p00 >= m00 && p10 >= m10 && p01 >= m01 && p11 >= m11 {
                if cur {
                    new_bytes.extend_from_slice(&((px0 - 1) as i16).to_be_bytes());
                    cur = false;
                }
            } else if p00 < m00 && p10 < m10 && p01 < m01 && p11 < m11 {
                for px in px0..px0 + 8 {
                    let wet = orig_cov.pixel_is_media(px, py);
                    if wet != cur {
                        new_bytes.extend_from_slice(&((px - 1) as i16).to_be_bytes());
                        cur = wet;
                    }
                }
            } else {
                for px in px0..px0 + 8 {
                    let wet = if orig_cov.pixel_is_media(px, py) {
                        let wx = (px << 6) + 0x20;
                        let phys_h = get_mesh_height(
                            cell_w,
                            cell_h,
                            wx,
                            wy,
                            MeshHeightMode::Physical,
                            |x, y| read_cell_corner(data, cells_base, cell_w, x, y),
                        );
                        let media_h = get_mesh_height(
                            cell_w,
                            cell_h,
                            wx,
                            wy,
                            MeshHeightMode::Media,
                            |x, y| read_cell_corner(data, cells_base, cell_w, x, y),
                        );
                        media_h > phys_h
                    } else {
                        false
                    };
                    if wet != cur {
                        new_bytes.extend_from_slice(&((px - 1) as i16).to_be_bytes());
                        cur = wet;
                    }
                }
            }
        }
        new_bytes.extend_from_slice(&term_bytes);
    }

    let new_size = u32::try_from(new_bytes.len()).map_err(|_| {
        M3InM2Error::InvalidMesh(format!("M3 mesh '{mesh_id}' media coverage size overflow"))
    })?;
    if new_bytes.len() <= old_size {
        data[old_start..old_start + new_bytes.len()].copy_from_slice(&new_bytes);
        if new_bytes.len() < old_size {
            data[old_start + new_bytes.len()..old_end].fill(0);
        }
        data[cov_off + 4..cov_off + 8].copy_from_slice(&new_size.to_be_bytes());
    } else {
        let new_off = u32::try_from(data.len() - MeshTag::HEADER_SIZE).map_err(|_| {
            M3InM2Error::InvalidMesh(format!(
                "M3 mesh '{mesh_id}' media coverage offset overflow"
            ))
        })?;
        data.extend_from_slice(&new_bytes);
        data[cov_off..cov_off + 4].copy_from_slice(&new_off.to_be_bytes());
        data[cov_off + 4..cov_off + 8].copy_from_slice(&new_size.to_be_bytes());
    }
    Ok(())
}

fn stamp_obstacle_cell(
    data: &mut [u8],
    cells_base: Option<usize>,
    cell_w: usize,
    cell_h: usize,
    mx: i32,
    my: i32,
) -> bool {
    if cell_w == 0 || cell_h == 0 {
        return false;
    }
    let Some(max_cx) = i32::try_from(cell_w).ok().and_then(|w| w.checked_sub(1)) else {
        return false;
    };
    let Some(max_cy) = i32::try_from(cell_h).ok().and_then(|h| h.checked_sub(1)) else {
        return false;
    };
    let cx = (mx >> 9).clamp(0, max_cx) as usize;
    let cy = (my >> 9).clamp(0, max_cy) as usize;
    let Some(cell_off) = cells_base.and_then(|base| {
        cy.checked_mul(cell_w)
            .and_then(|row| row.checked_add(cx))
            .and_then(|idx| idx.checked_mul(MeshTag::CELL_SIZE))
            .and_then(|rel| base.checked_add(rel))
    }) else {
        return false;
    };
    if !cell_off.checked_add(6).is_some_and(|end| end <= data.len()) {
        return false;
    }
    let old_flags = u16::from_be_bytes([data[cell_off + 4], data[cell_off + 5]]);
    let t_hi = (old_flags >> 4) & 0x000f;
    let t_lo = old_flags & 0x000f;
    if t_hi >= 13 && t_lo >= 13 {
        return false;
    }
    let new_hi = if t_hi >= 13 { t_hi } else { 14 };
    let new_lo = if t_lo >= 13 { t_lo } else { 14 };
    let new_flags = (old_flags & 0xff00) | (new_hi << 4) | new_lo;
    if new_flags == old_flags {
        return false;
    }
    data[cell_off + 4..cell_off + 6].copy_from_slice(&new_flags.to_be_bytes());
    true
}

pub fn patch_m3_mesh_for_m2(
    raw_mesh: &[u8],
    mesh_id: FourCC,
    m2_archive: &TagArchive,
    m3_archive: &TagArchive,
    options: M3PatchOptions<'_>,
) -> Result<(Vec<u8>, MeshTag, M3PatchSummary)> {
    if raw_mesh.len() < MeshTag::HEADER_SIZE {
        return Err(M3InM2Error::InvalidMesh(format!(
            "M3 mesh '{mesh_id}' too short: {} bytes",
            raw_mesh.len()
        )));
    }

    let mut data = raw_mesh.to_vec();
    let mut summary = M3PatchSummary::new(mesh_id);

    let media_id = FourCC::new([data[4], data[5], data[6], data[7]]);
    if media_id.0 != [0xff; 4] && media_id.0 != [0x00; 4] {
        match map_media_tag(media_id, m2_archive, m3_archive) {
            Some(mapped) => {
                data[4..8].copy_from_slice(&mapped.0);
                summary.mapped_media = Some(mapped);
            }
            None => {
                data[4..8].copy_from_slice(&[0xff, 0xff, 0xff, 0xff]);
            }
        }
    }

    clear_header_fourcc_if_missing(&mut data, 0x00, b"coll", m2_archive);
    clear_header_fourcc_if_missing(&mut data, 0x44, b"ligh", m2_archive);
    clear_header_fourcc_if_missing(&mut data, 0x48, b"conn", m2_archive);
    clear_header_fourcc_if_missing(&mut data, 0x50, b"lpgr", m2_archive);
    clear_header_fourcc_if_missing(&mut data, 0x7c, b"amso", m2_archive);
    clear_header_fourcc_if_missing(&mut data, 0x8c, b"stli", m2_archive);
    clear_header_fourcc_if_missing(&mut data, 0x94, b".256", m2_archive);
    clear_header_fourcc_if_missing(&mut data, 0x98, b".256", m2_archive);
    clear_header_fourcc_if_missing(&mut data, 0xe4, b"wind", m2_archive);

    data[0x80..0x8c].fill(0);
    data[MeshLod::SECTION_OFFSET..MeshLod::SECTION_OFFSET + 8].fill(0);

    let map_balance = options.balance.and_then(|b| b.maps.get(&mesh_id));
    if let Some(ov) = map_balance {
        let mut flags = u32::from_be_bytes([data[0x4c], data[0x4d], data[0x4e], data[0x4f]]);
        if let Some(allow_trading) = ov.allow_trading {
            if allow_trading {
                flags |= LEVEL_TRADING;
            } else {
                flags &= !LEVEL_TRADING;
            }
        }
        if let Some(allow_veterans) = ov.allow_veterans {
            if allow_veterans {
                flags |= LEVEL_VETERANS;
            } else {
                flags &= !LEVEL_VETERANS;
            }
        }
        if let Some(mask) = ov.game_types_mask {
            flags = (flags & !LEVEL_NET_TYPES) | u32::from(mask);
        }
        data[0x4c..0x50].copy_from_slice(&flags.to_be_bytes());
    }

    let pal_count = u32::from_be_bytes([data[36], data[37], data[38], data[39]]) as usize;
    let pal_off = u32::from_be_bytes([data[40], data[41], data[42], data[43]]) as usize;
    let mkr_count = u32::from_be_bytes([data[52], data[53], data[54], data[55]]) as usize;
    let mkr_off = u32::from_be_bytes([data[56], data[57], data[58], data[59]]) as usize;

    let pal_base = MeshTag::HEADER_SIZE.checked_add(pal_off);
    let mkr_base = MeshTag::HEADER_SIZE.checked_add(mkr_off);

    let cell_w = usize::from(u16::from_be_bytes([data[8], data[9]]))
        .checked_mul(32)
        .ok_or_else(|| M3InM2Error::InvalidMesh(format!("M3 mesh '{mesh_id}' width overflow")))?;
    let cell_h = usize::from(u16::from_be_bytes([data[10], data[11]]))
        .checked_mul(32)
        .ok_or_else(|| M3InM2Error::InvalidMesh(format!("M3 mesh '{mesh_id}' height overflow")))?;
    let cells_off = u32::from_be_bytes([data[12], data[13], data[14], data[15]]) as usize;
    let cells_base = MeshTag::HEADER_SIZE.checked_add(cells_off);
    summary.remapped_sloped_cells =
        remap_sloped_terrain_cells(&mut data, cells_base, cell_w, cell_h);
    let has_mapped_media = summary.mapped_media.is_some();
    normalize_m3_cells(&mut data, cells_base, cell_w, cell_h, has_mapped_media);
    normalize_media_coverage(
        &mut data,
        mesh_id,
        cells_base,
        cell_w,
        cell_h,
        has_mapped_media,
    )?;

    let mut unit_plans: Vec<UnitPalettePlan> = Vec::new();
    let mut next_unit_pal_idx: i16 = 0;
    let mut scenery_plans: Vec<SceneryPalettePlan> = Vec::new();
    let mut next_scenery_pal_idx: i16 = 0;
    let mut ambient_palettes: Vec<Option<i16>> = Vec::new();
    let mut next_ambient_pal_idx: i16 = 0;

    if let Some(pal_base) = pal_base {
        for i in 0..pal_count {
            let Some(off) = i
                .checked_mul(MarkerPaletteEntry::SIZE)
                .and_then(|rel| pal_base.checked_add(rel))
            else {
                break;
            };
            if !off
                .checked_add(MarkerPaletteEntry::SIZE)
                .is_some_and(|end| end <= data.len())
            {
                break;
            }
            let mtype = i16::from_be_bytes([data[off], data[off + 1]]);
            let tag = FourCC::new([data[off + 4], data[off + 5], data[off + 6], data[off + 7]]);
            match mtype {
                MARKER_TYPE_OBSERVER => {}
                MARKER_TYPE_UNIT => {
                    let unit_pal_idx = unit_plans.len();
                    let team = i16::from_be_bytes([data[off + 8], data[off + 9]]);
                    let mut rule_unit: Option<FourCC> = None;
                    let mut max_count: Option<usize> = None;
                    let mut disabled = false;
                    let mut trade_only = false;

                    if let Some(ov) = map_balance {
                        for rule in &ov.palettes {
                            if !rule.matches(team, unit_pal_idx, tag) {
                                continue;
                            }
                            if let Some(u) = rule.unit {
                                rule_unit = Some(u);
                            }
                            if let Some(mc) = rule.max_count {
                                max_count = Some(mc);
                            }
                            if rule.disable {
                                disabled = true;
                                trade_only = false;
                            }
                            if rule.trade_only && !disabled {
                                trade_only = true;
                            }
                        }
                    }

                    if disabled {
                        data[off..off + 2].copy_from_slice(&(-1i16).to_be_bytes());
                        summary.balance_disabled_palettes += 1;
                        unit_plans.push(UnitPalettePlan {
                            new_palette_index: None,
                            max_count: None,
                            disabled: true,
                            trade_only: false,
                        });
                        continue;
                    }

                    let explicit_override = rule_unit
                        .or_else(|| map_balance.and_then(|ov| ov.unit_map.get(&tag).copied()))
                        .or_else(|| {
                            options
                                .balance
                                .and_then(|b| b.global_unit_map.get(&tag).copied())
                        });

                    if let Some(target_unit) = explicit_override {
                        if !has_tag(m2_archive, b"unit", target_unit) {
                            return Err(M3InM2Error::BalanceParse(format!(
                                "balance overlay target unit '{target_unit}' for mesh '{mesh_id}' not found in Myth II archive"
                            )));
                        }
                        data[off + 4..off + 8].copy_from_slice(&target_unit.0);
                        summary.mapped_units += 1;
                        summary.balance_overridden_units += 1;
                    } else {
                        let mapping =
                            map_m3_unit_to_m2(tag, m2_archive, m3_archive, options.native_m2_units);
                        data[off + 4..off + 8].copy_from_slice(&mapping.m2_tag.0);
                        summary.mapped_units += 1;
                        if matches!(
                            mapping.source,
                            UnitMappingSource::ClassifiedFallback
                                | UnitMappingSource::DefaultFallback
                        ) {
                            summary.fallback_units += 1;
                        }
                    }

                    if trade_only {
                        let pflags = u16::from_be_bytes([data[off + 2], data[off + 3]]);
                        let updated =
                            (pflags | UNIT_PALETTE_FLAG_ADJUSTABLE) & !UNIT_PALETTE_FLAG_NO_TRADING;
                        data[off + 2..off + 4].copy_from_slice(&updated.to_be_bytes());
                        summary.balance_trade_only_palettes += 1;
                    }

                    let assigned = next_unit_pal_idx;
                    next_unit_pal_idx = next_unit_pal_idx.checked_add(1).ok_or_else(|| {
                        M3InM2Error::InvalidMesh(format!(
                            "M3 mesh '{mesh_id}' unit palette count overflow"
                        ))
                    })?;
                    unit_plans.push(UnitPalettePlan {
                        new_palette_index: Some(assigned),
                        max_count,
                        disabled: false,
                        trade_only,
                    });
                }
                MARKER_TYPE_SCENERY => {
                    if has_tag(m2_archive, b"scen", tag) {
                        let assigned = next_scenery_pal_idx;
                        next_scenery_pal_idx =
                            next_scenery_pal_idx.checked_add(1).ok_or_else(|| {
                                M3InM2Error::InvalidMesh(format!(
                                    "M3 mesh '{mesh_id}' scenery palette count overflow"
                                ))
                            })?;
                        scenery_plans.push(SceneryPalettePlan::Kept(assigned));
                        summary.kept_scenery_tags.insert(tag);
                        summary.kept_scenery_palettes += 1;
                    } else {
                        let is_solid = tag_data(m3_archive, b"scen", tag)
                            .and_then(|raw| M3SceneryTag::from_bytes(&raw).ok())
                            .is_some_and(|s| is_solid_m3_scenery_flags(s.flags));
                        scenery_plans.push(SceneryPalettePlan::Stripped { is_solid });
                        summary.stripped_scenery_palettes += 1;
                        data[off..off + 2].copy_from_slice(&(-1i16).to_be_bytes());
                    }
                }
                MARKER_TYPE_AMBIENT_SOUND => {
                    if has_tag(m2_archive, b"amso", tag) {
                        let assigned = next_ambient_pal_idx;
                        next_ambient_pal_idx =
                            next_ambient_pal_idx.checked_add(1).ok_or_else(|| {
                                M3InM2Error::InvalidMesh(format!(
                                    "M3 mesh '{mesh_id}' ambient palette count overflow"
                                ))
                            })?;
                        ambient_palettes.push(Some(assigned));
                    } else {
                        ambient_palettes.push(None);
                        summary.stripped_ambient_palettes += 1;
                        data[off..off + 2].copy_from_slice(&(-1i16).to_be_bytes());
                    }
                }
                -1 => {}
                _ => {
                    summary.stripped_other_palettes += 1;
                    data[off..off + 2].copy_from_slice(&(-1i16).to_be_bytes());
                }
            }
        }
    }

    let mut trimmed_unit_markers: HashSet<usize> = HashSet::new();
    if let Some(mkr_base) = mkr_base
        && unit_plans
            .iter()
            .any(|p| !p.disabled && p.max_count.is_some())
    {
        let mut by_palette: HashMap<usize, Vec<(i16, usize)>> = HashMap::new();
        for i in 0..mkr_count {
            let Some(off) = i
                .checked_mul(MarkerEntry::SIZE)
                .and_then(|rel| mkr_base.checked_add(rel))
            else {
                break;
            };
            if !off
                .checked_add(MarkerEntry::SIZE)
                .is_some_and(|end| end <= data.len())
            {
                break;
            }
            let mtype = i16::from_be_bytes([data[off + 4], data[off + 5]]);
            if mtype != MARKER_TYPE_UNIT {
                continue;
            }
            let pidx_raw = i16::from_be_bytes([data[off + 6], data[off + 7]]);
            let Ok(pidx) = usize::try_from(pidx_raw) else {
                continue;
            };
            if unit_plans
                .get(pidx)
                .is_some_and(|p| !p.disabled && p.max_count.is_some())
            {
                let marker_id = i16::from_be_bytes([data[off + 8], data[off + 9]]);
                by_palette.entry(pidx).or_default().push((marker_id, i));
            }
        }
        for (pidx, mut entries) in by_palette {
            let Some(limit) = unit_plans[pidx].max_count else {
                continue;
            };
            entries.sort_unstable();
            for &(_, slot) in entries.iter().skip(limit) {
                trimmed_unit_markers.insert(slot);
            }
        }
    }

    if let Some(mkr_base) = mkr_base {
        for i in 0..mkr_count {
            let Some(off) = i
                .checked_mul(MarkerEntry::SIZE)
                .and_then(|rel| mkr_base.checked_add(rel))
            else {
                break;
            };
            if !off
                .checked_add(MarkerEntry::SIZE)
                .is_some_and(|end| end <= data.len())
            {
                break;
            }
            let mflags =
                u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]);
            let mtype = i16::from_be_bytes([data[off + 4], data[off + 5]]);
            let pidx_raw = i16::from_be_bytes([data[off + 6], data[off + 7]]);
            let pidx = usize::try_from(pidx_raw).ok();
            match mtype {
                MARKER_TYPE_OBSERVER => {
                    if normalize_marker_z(&mut data, off, cells_base, cell_w, cell_h, false) {
                        summary.normalized_marker_z += 1;
                    }
                }
                MARKER_TYPE_UNIT => {
                    let plan = pidx.and_then(|idx| unit_plans.get(idx).copied());
                    match plan {
                        Some(plan) if !plan.disabled && !trimmed_unit_markers.contains(&i) => {
                            if let Some(new_idx) = plan.new_palette_index
                                && new_idx != pidx_raw
                            {
                                data[off + 6..off + 8].copy_from_slice(&new_idx.to_be_bytes());
                            }
                            if plan.trade_only {
                                let updated = mflags | MARKER_FLAG_INVISIBLE;
                                data[off..off + 4].copy_from_slice(&updated.to_be_bytes());
                            }
                            if normalize_marker_z(&mut data, off, cells_base, cell_w, cell_h, true)
                            {
                                summary.normalized_marker_z += 1;
                            }
                        }
                        _ => {
                            data[off + 4..off + 6].copy_from_slice(&(-1i16).to_be_bytes());
                            summary.balance_stripped_unit_markers += 1;
                        }
                    }
                }
                MARKER_TYPE_SCENERY => match pidx.and_then(|idx| scenery_plans.get(idx).copied()) {
                    Some(SceneryPalettePlan::Stripped { is_solid }) => {
                        if is_solid && (mflags & MARKER_FLAG_INVISIBLE) == 0 {
                            let mx = i32::from_be_bytes([
                                data[off + 12],
                                data[off + 13],
                                data[off + 14],
                                data[off + 15],
                            ]);
                            let my = i32::from_be_bytes([
                                data[off + 16],
                                data[off + 17],
                                data[off + 18],
                                data[off + 19],
                            ]);
                            if stamp_obstacle_cell(&mut data, cells_base, cell_w, cell_h, mx, my) {
                                summary.blocked_obstacle_cells += 1;
                            }
                        }
                        data[off + 4..off + 6].copy_from_slice(&(-1i16).to_be_bytes());
                    }
                    Some(SceneryPalettePlan::Kept(new_idx)) => {
                        if new_idx != pidx_raw {
                            data[off + 6..off + 8].copy_from_slice(&new_idx.to_be_bytes());
                        }
                        if normalize_marker_z(&mut data, off, cells_base, cell_w, cell_h, false) {
                            summary.normalized_marker_z += 1;
                        }
                    }
                    None => {
                        data[off + 4..off + 6].copy_from_slice(&(-1i16).to_be_bytes());
                    }
                },
                MARKER_TYPE_AMBIENT_SOUND => {
                    match pidx.and_then(|idx| ambient_palettes.get(idx).copied().flatten()) {
                        Some(new_idx) => {
                            if new_idx != pidx_raw {
                                data[off + 6..off + 8].copy_from_slice(&new_idx.to_be_bytes());
                            }
                        }
                        None => {
                            data[off + 4..off + 6].copy_from_slice(&(-1i16).to_be_bytes());
                        }
                    }
                }
                -1 => {}
                _ => {
                    summary.stripped_other_markers += 1;
                    data[off + 4..off + 6].copy_from_slice(&(-1i16).to_be_bytes());
                }
            }
        }
    }

    let mut patched_mesh = MeshTag::from_bytes(&data)?;
    patched_mesh.mesh_id = mesh_id;

    tracing::info!(
        "M3->M2 mesh '{mesh_id}': mapped {} units ({} fallback), kept {} M2 scenery palettes, stripped {} M3 scenery palettes ({} obstacle cells), remapped {} sloped cells, stripped {} other palettes/{} markers, normalized {} marker Zs",
        summary.mapped_units,
        summary.fallback_units,
        summary.kept_scenery_palettes,
        summary.stripped_scenery_palettes,
        summary.blocked_obstacle_cells,
        summary.remapped_sloped_cells,
        summary.stripped_other_palettes,
        summary.stripped_other_markers,
        summary.normalized_marker_z,
    );

    Ok((data, patched_mesh, summary))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_cell_and_marker_helpers_reject_overflowing_offsets() {
        let mut data = vec![0u8; 64];

        assert_eq!(read_cell_corner(&data, None, 32, 0, 0), (0, 0, 0));
        assert_eq!(
            read_cell_corner(&data, Some(usize::MAX), 32, 0, 0),
            (0, 0, 0)
        );
        assert_eq!(
            read_cell_corner(&data, Some(usize::MAX - 4), 32, 0, 0),
            (0, 0, 0)
        );
        assert_eq!(
            read_cell_corner(&data, Some(0), usize::MAX, 1, 2),
            (0, 0, 0)
        );
        assert_eq!(
            read_cell_corner(&data, Some(0), 32, usize::MAX, 0),
            (0, 0, 0)
        );

        assert!(!normalize_marker_z(
            &mut data,
            usize::MAX,
            Some(0),
            32,
            32,
            true
        ));
        assert!(!normalize_marker_z(
            &mut data,
            usize::MAX - 10,
            Some(0),
            32,
            32,
            false
        ));
        assert!(!normalize_marker_z(&mut data, 0, None, 32, 32, false));

        assert!(!stamp_obstacle_cell(&mut data, None, 32, 32, 512, 512));
        assert!(!stamp_obstacle_cell(
            &mut data,
            Some(usize::MAX),
            32,
            32,
            512,
            512
        ));
        assert!(!stamp_obstacle_cell(
            &mut data,
            Some(usize::MAX - 2),
            32,
            32,
            0,
            0
        ));
        assert!(!stamp_obstacle_cell(
            &mut data,
            Some(0),
            usize::MAX,
            32,
            512,
            512
        ));

        assert_eq!(remap_sloped_terrain_cells(&mut data, None, 32, 32), 0);
        assert_eq!(
            remap_sloped_terrain_cells(&mut data, Some(usize::MAX), 32, 32),
            0
        );
        assert_eq!(
            remap_sloped_terrain_cells(&mut data, Some(usize::MAX - 2), 32, 32),
            0
        );
        assert_eq!(
            remap_sloped_terrain_cells(&mut data, Some(0), usize::MAX, 2),
            0
        );
    }

    #[test]
    fn remap_sloped_terrain_cells_remaps_only_nibble_four_and_preserves_upper_flags() {
        let mut inputs: Vec<u16> = vec![0x0044, 0x0046, 0x0064, 0x1846, 0xff44];
        for t in 0u16..=15 {
            if t != TERRAIN_M3_SLOPED {
                inputs.push(0xab00 | (t << 4) | t);
            }
        }
        let mut data = vec![0x5au8; inputs.len() * MeshTag::CELL_SIZE];
        for (i, &flags) in inputs.iter().enumerate() {
            let off = i * MeshTag::CELL_SIZE;
            data[off + 4..off + 6].copy_from_slice(&flags.to_be_bytes());
        }

        let count = remap_sloped_terrain_cells(&mut data, Some(0), inputs.len(), 1);
        assert_eq!(count, 5);

        let read_flags = |i: usize| {
            let off = i * MeshTag::CELL_SIZE;
            u16::from_be_bytes([data[off + 4], data[off + 5]])
        };
        assert_eq!(read_flags(0), 0x0088);
        assert_eq!(read_flags(1), 0x0086);
        assert_eq!(read_flags(2), 0x0068);
        assert_eq!(read_flags(3), 0x1886);
        assert_eq!(read_flags(4), 0xff88);
        for (i, &orig) in inputs.iter().enumerate().skip(5) {
            assert_eq!(read_flags(i), orig);
        }
        for i in 0..inputs.len() {
            let off = i * MeshTag::CELL_SIZE;
            assert_eq!(&data[off..off + 4], &[0x5a; 4]);
            assert_eq!(
                &data[off + 6..off + MeshTag::CELL_SIZE],
                &[0x5a; MeshTag::CELL_SIZE - 6]
            );
        }
    }
}
