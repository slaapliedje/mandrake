use std::sync::OnceLock;

use mandrake_common::{FourCC, M2Error};

use crate::mesh::{MarkerEntry, MarkerPaletteEntry, MeshTag, read_marker_palettes, read_markers};

pub const TFL_MESH_VERSION: u16 = 7;
pub const TFL_SUBMESH_CELLS: u32 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct TflCell {
    pub physical_height: i16,
    pub word_2: u16,
    pub flags: u8,
    pub byte_5: u8,
    pub first_object_index: i16,
}

impl TflCell {
    pub const SIZE: usize = 8;

    fn parse(b: &[u8]) -> Self {
        Self {
            physical_height: i16::from_be_bytes([b[0], b[1]]),
            word_2: u16::from_be_bytes([b[2], b[3]]),
            flags: b[4],
            byte_5: b[5],
            first_object_index: i16::from_be_bytes([b[6], b[7]]),
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TflMesh {
    pub landscape_tag: FourCC,
    pub media_tag: Option<FourCC>,
    pub submesh_w: u16,
    pub submesh_h: u16,
    pub cell_width: u32,
    pub cell_height: u32,
    pub cells: Vec<TflCell>,
    pub palettes: Vec<MarkerPaletteEntry>,
    pub markers: Vec<MarkerEntry>,
    pub ambient_sound_tag: Option<FourCC>,
    pub map_action_count: u32,
    pub string_list_tag: Option<FourCC>,
    pub postgame_tag: Option<FourCC>,
    pub pregame_tag: Option<FourCC>,
    pub overhead_tag: Option<FourCC>,
    pub next_mesh_tag: Option<FourCC>,
}

use crate::parse::optional_fourcc as tag_at;

fn u32_at(d: &[u8], o: usize) -> u32 {
    u32::from_be_bytes(d[o..o + 4].try_into().expect("in the header"))
}

impl TflMesh {
    pub fn from_bytes(data: &[u8]) -> Result<Self, M2Error> {
        let err = |m: String| Err(M2Error::TagParse(format!("TFL mesh: {m}")));
        if data.len() < MeshTag::HEADER_SIZE {
            return err(format!("{} bytes, shorter than the header", data.len()));
        }
        let submesh_w = u16::from_be_bytes([data[8], data[9]]);
        let submesh_h = u16::from_be_bytes([data[10], data[11]]);
        let cell_width = submesh_w as u32 * TFL_SUBMESH_CELLS;
        let cell_height = submesh_h as u32 * TFL_SUBMESH_CELLS;
        let cells_offset = u32_at(data, 0x0c) as usize;
        let cells_size = u32_at(data, 0x10) as usize;
        let count = (cell_width as usize)
            .checked_mul(cell_height as usize)
            .ok_or_else(|| {
                M2Error::TagParse(format!(
                    "TFL mesh: cell count overflow for {cell_width}x{cell_height}"
                ))
            })?;
        let expected_bytes = count.checked_mul(TflCell::SIZE);
        let range = crate::parse::checked_table_range(
            MeshTag::HEADER_SIZE,
            cells_offset,
            count,
            TflCell::SIZE,
            data.len(),
        );
        if expected_bytes != Some(cells_size) || range.is_none() {
            return err(format!(
                "cells: {cells_size} bytes at {}+{cells_offset} in a {}-byte tag for {cell_width}x{cell_height} 8-byte cells",
                MeshTag::HEADER_SIZE,
                data.len()
            ));
        }
        let range = range.unwrap();
        let cells = data[range]
            .as_chunks::<{ TflCell::SIZE }>()
            .0
            .iter()
            .map(|c| TflCell::parse(c))
            .collect();
        let block = |at: usize, entry: usize, what: &str| -> Result<(u32, u32), M2Error> {
            let (n, off, size) = (u32_at(data, at), u32_at(data, at + 4), u32_at(data, at + 8));
            let expected = (n as usize).checked_mul(entry);
            let fits = crate::parse::checked_table_range(
                MeshTag::HEADER_SIZE,
                off as usize,
                n as usize,
                entry,
                data.len(),
            )
            .is_some();
            if expected != Some(size as usize) || !fits {
                return Err(M2Error::TagParse(format!(
                    "TFL mesh: {what}: {n} entries, {size} bytes at {off} in a {}-byte tag",
                    data.len()
                )));
            }
            Ok((n, off))
        };
        let (palette_count, palette_offset) =
            block(0x24, MarkerPaletteEntry::SIZE, "marker palette")?;
        let (marker_count, marker_offset) = block(0x34, MarkerEntry::SIZE, "markers")?;
        let palettes = read_marker_palettes(data, palette_count, palette_offset)?;
        let markers = read_markers(data, marker_count, marker_offset)?;
        Ok(Self {
            landscape_tag: FourCC(data[0..4].try_into().expect("4 bytes")),
            media_tag: tag_at(data, 0x04),
            submesh_w,
            submesh_h,
            cell_width,
            cell_height,
            cells,
            palettes,
            markers,
            ambient_sound_tag: tag_at(data, 0x7c),
            map_action_count: u32_at(data, 0x80),
            string_list_tag: tag_at(data, 0x8c),
            postgame_tag: tag_at(data, 0x90),
            pregame_tag: tag_at(data, 0x94),
            overhead_tag: tag_at(data, 0x98),
            next_mesh_tag: tag_at(data, 0x9c),
        })
    }

    pub fn cell_at(&self, x: u32, y: u32) -> Option<&TflCell> {
        (x < self.cell_width && y < self.cell_height)
            .then(|| &self.cells[(y * self.cell_width + x) as usize])
    }
}

fn build_tfl_sine_cosine() -> ([i16; 1024], [i16; 1024]) {
    let mut sine = [0i16; 1024];
    let mut cosine = [0i16; 1024];
    let turn = 1.0f64.atan() * 8.0 * 0.000_976_562_5;
    for i in 0..1024usize {
        let (s, c) = match i {
            0x000 => (0, 0x4000),
            0x100 => (0x4000, 0),
            0x200 => (0, -0x4000),
            0x300 => (-0x4000, 0),
            _ => {
                let (sn, cs) = (i as f64 * turn).sin_cos();
                ((sn * 16384.0 + 0.5) as i32, (cs * 16384.0 + 0.5) as i32)
            }
        };
        sine[i] = s as i16;
        cosine[i] = c as i16;
    }
    (sine, cosine)
}

pub fn tfl_mesh_normal_table() -> &'static [[i16; 3]; 256] {
    static TABLE: OnceLock<[[i16; 3]; 256]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let (sine, cosine) = build_tfl_sine_cosine();
        let mut out = [[0i16; 3]; 256];
        let mut k = 0usize;
        let mut e: i32 = 0x4020;
        loop {
            let ei = (e >> 6 & 0x3ff) as usize;
            let c = i32::from(cosine[ei]);
            let mut n = (c << 16 >> 14) / 0x444 + 1;
            let step = 0x10000 / i64::from(n.max(1));
            let mut a: i32 = 0x20;
            while n > 0 && k < 256 {
                let ai = (a >> 6 & 0x3ff) as usize;
                out[k] = [
                    ((i32::from(cosine[ai]) * c) >> 14) as i16,
                    ((i32::from(sine[ai]) * c) >> 14) as i16,
                    sine[ei],
                ];
                k += 1;
                a += step as i32;
                n -= 1;
            }
            e -= 0x444;
            if k > 0xff {
                break;
            }
        }
        out
    })
}

fn tfl_mesh_normal_unit_table() -> &'static [[f32; 3]; 256] {
    static UNIT_TABLE: OnceLock<[[f32; 3]; 256]> = OnceLock::new();
    UNIT_TABLE.get_or_init(|| {
        let raw = tfl_mesh_normal_table();
        std::array::from_fn(|k| {
            let [x, y, z] = raw[k].map(f32::from);
            let len = (x * x + y * y + z * z).sqrt();
            if len > 0.0 {
                [x / len, y / len, z / len]
            } else {
                [0.0, 0.0, 1.0]
            }
        })
    })
}

pub fn quantize_tfl_mesh_normal(nx: f32, ny: f32, nz: f32) -> u8 {
    let len2 = nx * nx + ny * ny + nz * nz;
    if !len2.is_finite() || len2 <= 0.0 {
        return 0;
    }
    let inv = 1.0 / len2.sqrt();
    let (ux, uy, uz) = (nx * inv, ny * inv, nz * inv);
    let table = tfl_mesh_normal_unit_table();
    let mut best_k = 0u8;
    let mut best_dot = f32::NEG_INFINITY;
    for (k, &[tx, ty, tz]) in table.iter().enumerate() {
        let dot = ux * tx + uy * ty + uz * tz;
        if dot > best_dot {
            best_dot = dot;
            best_k = k as u8;
        }
    }
    best_k
}

pub fn compute_tfl_cell_normal_word(heights: &[i16], cw: u32, ch: u32, cx: u32, cy: u32) -> u16 {
    if cw == 0 || ch == 0 || heights.len() < (cw as usize) * (ch as usize) {
        return 0;
    }
    let h_at = |x: u32, y: u32| -> i32 {
        i32::from(heights[(y.min(ch - 1) * cw + x.min(cw - 1)) as usize])
    };
    let h00 = h_at(cx, cy);
    let h10 = h_at(cx + 1, cy);
    let h01 = h_at(cx, cy + 1);
    let h11 = h_at(cx + 1, cy + 1);
    let (lower, upper) = if ((cx ^ cy) & 1) == 0 {
        let low = quantize_tfl_mesh_normal((h01 - h11) as f32, (h10 - h11) as f32, 1024.0);
        let up = quantize_tfl_mesh_normal((h00 - h10) as f32, (h00 - h01) as f32, 1024.0);
        (low, up)
    } else {
        let low = quantize_tfl_mesh_normal((h00 - h10) as f32, (h10 - h11) as f32, 1024.0);
        let up = quantize_tfl_mesh_normal((h01 - h11) as f32, (h00 - h01) as f32, 1024.0);
        (low, up)
    };
    (u16::from(upper) << 8) | u16::from(lower)
}

pub fn encode_tfl_media_coverage(
    width_cells: u32,
    height_cells: u32,
    water_pixels: &[bool],
) -> Result<Vec<u8>, M2Error> {
    let pw = width_cells
        .checked_mul(16)
        .ok_or_else(|| M2Error::TagParse("TFL media coverage width overflow".into()))?;
    let ph = height_cells
        .checked_mul(16)
        .ok_or_else(|| M2Error::TagParse("TFL media coverage height overflow".into()))?;
    let pw_i16 = i16::try_from(pw).map_err(|_| {
        M2Error::TagParse(format!(
            "TFL media coverage pixel width {pw} exceeds i16::MAX"
        ))
    })?;
    let expected = (pw as usize)
        .checked_mul(ph as usize)
        .ok_or_else(|| M2Error::TagParse("TFL media coverage pixel count overflow".into()))?;
    if water_pixels.len() != expected {
        return Err(M2Error::TagParse(format!(
            "TFL media coverage needs {expected} sub-pixels ({pw}x{ph}), got {}",
            water_pixels.len()
        )));
    }
    let pw_usize = pw as usize;
    let mut out = Vec::with_capacity((ph as usize) * 4);
    for py in 0..ph as usize {
        let row = &water_pixels[py * pw_usize..(py + 1) * pw_usize];
        let mut inside = false;
        for (px, &is_water) in row.iter().enumerate() {
            if is_water != inside {
                out.extend_from_slice(&(px as i16).to_be_bytes());
                inside = !inside;
            }
        }
        out.extend_from_slice(&pw_i16.to_be_bytes());
    }
    Ok(out)
}

pub fn decode_tfl_media_coverage_rows(
    mesh_bytes: &[u8],
    width_cells: u32,
    height_cells: u32,
) -> Result<(Vec<i16>, Vec<usize>), M2Error> {
    if mesh_bytes.len() < MeshTag::HEADER_SIZE {
        return Err(M2Error::TagParse("TFL mesh shorter than header".into()));
    }
    let offset = u32_at(mesh_bytes, 0xc0) as usize;
    let size = u32_at(mesh_bytes, 0xc4) as usize;
    let pw = width_cells
        .checked_mul(16)
        .and_then(|v| i16::try_from(v).ok())
        .ok_or_else(|| M2Error::TagParse("TFL media coverage width overflow".into()))?;
    let ph = height_cells
        .checked_mul(16)
        .ok_or_else(|| M2Error::TagParse("TFL media coverage height overflow".into()))?
        as usize;
    let data: Vec<i16> = if size == 0 {
        vec![pw; ph]
    } else {
        let start = MeshTag::HEADER_SIZE
            .checked_add(offset)
            .ok_or_else(|| M2Error::TagParse("TFL media coverage offset overflow".into()))?;
        let end = start
            .checked_add(size)
            .ok_or_else(|| M2Error::TagParse("TFL media coverage size overflow".into()))?;
        let slice = mesh_bytes
            .get(start..end)
            .ok_or_else(|| M2Error::TagParse("TFL media coverage out of bounds".into()))?;
        slice
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_be_bytes(*b))
            .collect()
    };
    let mut rows = Vec::with_capacity(ph);
    let mut k = 0usize;
    for _ in 0..ph {
        rows.push(k);
        loop {
            let v = *data.get(k).ok_or_else(|| {
                M2Error::TagParse("TFL media coverage row missing terminator".into())
            })?;
            k += 1;
            if v >= pw {
                break;
            }
        }
    }
    Ok((data, rows))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TflExtraMarker {
    pub marker_type: i16,
    pub palette_flags: i16,
    pub tag_id: FourCC,
    pub palette_user_data: [u8; 24],
    pub marker_flags: u32,
    pub marker_id: Option<i16>,
    pub difficulty_flags: i16,
    pub x: i32,
    pub y: i32,
    pub z: Option<i32>,
    pub yaw: i16,
    pub pitch: i16,
    pub roll: i16,
    pub type_data: [u8; 32],
}

impl TflExtraMarker {
    pub fn ambient_sound(tag_id: FourCC, x: i32, y: i32, z: Option<i32>) -> Self {
        Self {
            marker_type: MarkerPaletteEntry::TYPE_SOUND,
            palette_flags: 0,
            tag_id,
            palette_user_data: [0u8; 24],
            marker_flags: 0,
            marker_id: None,
            difficulty_flags: 0,
            x,
            y,
            z,
            yaw: 0,
            pitch: 0,
            roll: 0,
            type_data: [0u8; 32],
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct TflMeshPatch<'a> {
    pub cell_heights: Option<&'a [i16]>,
    pub recompute_normals: bool,
    pub water_pixels: Option<&'a [bool]>,
    pub water_terrain_nibble: Option<u8>,
    pub narration_text_tag: Option<Option<FourCC>>,
    pub ambient_sound_overrides: &'a [(usize, FourCC)],
    pub extra_markers: &'a [TflExtraMarker],
}

fn write_palette_entry(dst: &mut [u8], entry: &MarkerPaletteEntry) {
    dst[0..2].copy_from_slice(&entry.marker_type.to_be_bytes());
    dst[2..4].copy_from_slice(&entry.flags.to_be_bytes());
    dst[4..8].copy_from_slice(&entry.tag_id.0);
    dst[8..32].copy_from_slice(&entry.user_data);
}

fn type_relative_index(palettes: &[MarkerPaletteEntry], global_idx: usize) -> i16 {
    let ty = palettes[global_idx].marker_type;
    palettes[..global_idx]
        .iter()
        .filter(|p| p.marker_type == ty)
        .count() as i16
}

fn resolve_or_insert_palette(
    palettes: &mut Vec<MarkerPaletteEntry>,
    raw_markers: &mut [[u8; MarkerEntry::SIZE]],
    max_in_place_palettes: usize,
    can_append_at_eof: bool,
    wanted: MarkerPaletteEntry,
) -> Result<i16, M2Error> {
    if let Some(global_idx) = palettes.iter().position(|p| {
        p.marker_type == wanted.marker_type
            && p.tag_id == wanted.tag_id
            && p.flags == wanted.flags
            && p.user_data == wanted.user_data
    }) {
        return Ok(type_relative_index(palettes, global_idx));
    }

    let mut used_global = vec![false; palettes.len()];
    for m in raw_markers.iter() {
        let m_type = i16::from_be_bytes([m[4], m[5]]);
        let rel = i16::from_be_bytes([m[6], m[7]]);
        if rel >= 0
            && let Some((g_idx, _)) = palettes
                .iter()
                .enumerate()
                .filter(|(_, p)| p.marker_type == m_type)
                .nth(rel as usize)
        {
            used_global[g_idx] = true;
        }
    }

    if let Some(g_idx) = palettes
        .iter()
        .enumerate()
        .position(|(i, p)| !used_global[i] && p.marker_type == wanted.marker_type)
    {
        palettes[g_idx] = wanted;
        return Ok(type_relative_index(palettes, g_idx));
    }

    if let Some(g_idx) = palettes
        .iter()
        .enumerate()
        .rev()
        .find(|&(i, p)| !used_global[i] && p.marker_type != MarkerPaletteEntry::TYPE_UNIT)
        .map(|(i, _)| i)
    {
        let old_type = palettes[g_idx].marker_type;
        let old_rel = type_relative_index(palettes, g_idx);
        let new_type = wanted.marker_type;
        let new_rel = palettes[..g_idx]
            .iter()
            .filter(|p| p.marker_type == new_type)
            .count() as i16;
        for m in raw_markers.iter_mut() {
            let m_type = i16::from_be_bytes([m[4], m[5]]);
            let rel = i16::from_be_bytes([m[6], m[7]]);
            if m_type == old_type && rel > old_rel {
                m[6..8].copy_from_slice(&(rel - 1).to_be_bytes());
            } else if m_type == new_type && rel >= new_rel {
                m[6..8].copy_from_slice(&(rel + 1).to_be_bytes());
            }
        }
        palettes[g_idx] = wanted;
        return Ok(new_rel);
    }

    if palettes.len() < max_in_place_palettes || can_append_at_eof {
        let g_idx = palettes.len();
        palettes.push(wanted);
        return Ok(type_relative_index(palettes, g_idx));
    }

    Err(M2Error::TagParse(
        "TFL mesh has no free marker palette slot and cannot grow palettes at cells_end".into(),
    ))
}

pub fn patch_tfl_mesh_bytes(
    mesh_bytes: &[u8],
    patch: &TflMeshPatch<'_>,
) -> Result<Vec<u8>, M2Error> {
    let parsed = TflMesh::from_bytes(mesh_bytes)?;
    let cw = parsed.cell_width;
    let ch = parsed.cell_height;
    let cell_count = (cw as usize) * (ch as usize);
    let cells_offset = u32_at(mesh_bytes, 0x0c) as usize;
    let cells_size = u32_at(mesh_bytes, 0x10) as usize;
    let cells_start = MeshTag::HEADER_SIZE + cells_offset;
    let cells_end = cells_offset + cells_size;

    let mut out = mesh_bytes.to_vec();
    let mut cells = parsed.cells;
    let mut cells_dirty = false;

    if let Some(heights) = patch.cell_heights {
        if heights.len() != cell_count {
            return Err(M2Error::TagParse(format!(
                "TFL mesh heights: expected {cell_count} ({cw}x{ch}), got {}",
                heights.len()
            )));
        }
        for (c, &h) in cells.iter_mut().zip(heights) {
            c.physical_height = h;
        }
        cells_dirty = true;
    }

    if patch.recompute_normals {
        let heights: Vec<i16> = cells.iter().map(|c| c.physical_height).collect();
        for cy in 0..ch {
            for cx in 0..cw {
                cells[(cy * cw + cx) as usize].word_2 =
                    compute_tfl_cell_normal_word(&heights, cw, ch, cx, cy);
            }
        }
        cells_dirty = true;
    }

    let encoded_cov = if let Some(water) = patch.water_pixels {
        let cov = encode_tfl_media_coverage(cw, ch, water)?;
        let pw = (cw * 16) as usize;
        let mut cell_any = vec![false; cell_count];
        let mut cell_all = vec![false; cell_count];
        let mut cell_low = vec![false; cell_count];
        let mut cell_high = vec![false; cell_count];
        for cy in 0..ch {
            for cx in 0..cw {
                let mut any = false;
                let mut all = true;
                let mut low_any = false;
                let mut high_any = false;
                let even = ((cx ^ cy) & 1) == 0;
                for sy in 0..16usize {
                    let row_off = (cy as usize * 16 + sy) * pw + (cx as usize * 16);
                    for sx in 0..16usize {
                        if water[row_off + sx] {
                            any = true;
                            let is_low = if even { sx + sy >= 15 } else { sy <= sx };
                            if is_low {
                                low_any = true;
                            } else {
                                high_any = true;
                            }
                        } else {
                            all = false;
                        }
                    }
                }
                let idx = (cy * cw + cx) as usize;
                cell_any[idx] = any;
                cell_all[idx] = all;
                cell_low[idx] = low_any;
                cell_high[idx] = high_any;
            }
        }

        for cy in 0..ch {
            for cx in 0..cw {
                let idx = (cy * cw + cx) as usize;
                if cells[idx].flags & 0x40 != 0 || cx + 1 >= cw || cy + 1 >= ch {
                    continue;
                }
                let mut margin_any = false;
                for ny in cy.saturating_sub(1)..=(cy + 1).min(ch - 1) {
                    for nx in cx.saturating_sub(1)..=(cx + 1).min(cw - 1) {
                        if cell_any[(ny * cw + nx) as usize] {
                            margin_any = true;
                        }
                    }
                }
                cells[idx].flags &= !0x1d;
                if cell_any[idx] || margin_any {
                    cells[idx].flags |= 0x01 | 0x10;
                    if cell_all[idx] && cells[idx].physical_height < 0 {
                        cells[idx].flags |= 0x04 | 0x08;
                    }
                }
                if let Some(t) = patch.water_terrain_nibble {
                    let nib = t & 0x0f;
                    if cell_low[idx] {
                        cells[idx].byte_5 = (cells[idx].byte_5 & 0xf0) | nib;
                    }
                    if cell_high[idx] {
                        cells[idx].byte_5 = (cells[idx].byte_5 & 0x0f) | (nib << 4);
                    }
                }
            }
        }
        cells_dirty = true;
        Some(cov)
    } else {
        None
    };

    if cells_dirty {
        for (i, c) in cells.iter().enumerate() {
            let off = cells_start + i * TflCell::SIZE;
            out[off..off + 2].copy_from_slice(&c.physical_height.to_be_bytes());
            out[off + 2..off + 4].copy_from_slice(&c.word_2.to_be_bytes());
            out[off + 4] = c.flags;
            out[off + 5] = c.byte_5;
            out[off + 6..off + 8].copy_from_slice(&c.first_object_index.to_be_bytes());
        }
    }

    if let Some(narration) = patch.narration_text_tag {
        let bytes = narration.map_or([0xff; 4], |f| f.0);
        out[0xb0..0xb4].copy_from_slice(&bytes);
    }

    let mut palettes = parsed.palettes;
    let mut palette_offset = u32_at(&out, 0x28) as usize;
    if !patch.ambient_sound_overrides.is_empty() {
        let pal_start = MeshTag::HEADER_SIZE + palette_offset;
        for &(sound_slot, new_tag) in patch.ambient_sound_overrides {
            let g_idx = palettes
                .iter()
                .enumerate()
                .filter(|(_, p)| p.marker_type == MarkerPaletteEntry::TYPE_SOUND)
                .nth(sound_slot)
                .map(|(i, _)| i)
                .ok_or_else(|| {
                    M2Error::TagParse(format!("TFL mesh has no sound palette slot {sound_slot}"))
                })?;
            palettes[g_idx].tag_id = new_tag;
            let off = pal_start + g_idx * MarkerPaletteEntry::SIZE + 4;
            out[off..off + 4].copy_from_slice(&new_tag.0);
        }
    }

    if !patch.extra_markers.is_empty() {
        let old_marker_count = u32_at(&out, 0x34) as usize;
        let old_marker_offset = u32_at(&out, 0x38) as usize;
        let old_markers_start = MeshTag::HEADER_SIZE + old_marker_offset;
        let mut raw_markers: Vec<[u8; MarkerEntry::SIZE]> =
            Vec::with_capacity(old_marker_count + patch.extra_markers.len());
        for k in 0..old_marker_count {
            let s = old_markers_start + k * MarkerEntry::SIZE;
            let mut rec = [0u8; MarkerEntry::SIZE];
            rec.copy_from_slice(&out[s..s + MarkerEntry::SIZE]);
            raw_markers.push(rec);
        }

        if palettes.is_empty() {
            palette_offset = cells_end;
        }
        let pal_base = palette_offset;
        let fixed_sections = [
            (cells_offset, cells_size),
            (u32_at(&out, 0x84) as usize, u32_at(&out, 0x88) as usize),
            if encoded_cov.is_some() {
                (0, 0)
            } else {
                (u32_at(&out, 0xc0) as usize, u32_at(&out, 0xc4) as usize)
            },
            (u32_at(&out, 0xcc) as usize, u32_at(&out, 0xd0) as usize),
        ];
        let next_fixed_offset = fixed_sections
            .into_iter()
            .filter(|&(_, sz)| sz > 0)
            .map(|(off, _)| off)
            .filter(|&off| off >= pal_base + palettes.len() * MarkerPaletteEntry::SIZE)
            .min();

        let can_append_at_eof = next_fixed_offset.is_none();
        let max_in_place_palettes = match next_fixed_offset {
            Some(limit) => (limit - pal_base) / MarkerPaletteEntry::SIZE,
            None => usize::MAX,
        };

        let mut next_marker_id = parsed
            .markers
            .iter()
            .map(|m| m.marker_id)
            .max()
            .unwrap_or(0)
            .saturating_add(1);

        for extra in patch.extra_markers {
            let rel_pal = resolve_or_insert_palette(
                &mut palettes,
                &mut raw_markers,
                max_in_place_palettes,
                can_append_at_eof,
                MarkerPaletteEntry {
                    marker_type: extra.marker_type,
                    flags: extra.palette_flags,
                    tag_id: extra.tag_id,
                    user_data: extra.palette_user_data,
                },
            )?;
            let z = extra.z.unwrap_or_else(|| {
                let cx = (extra.x >> 10).clamp(0, cw as i32 - 1) as u32;
                let cy = (extra.y >> 10).clamp(0, ch as i32 - 1) as u32;
                let c = cells[(cy * cw + cx) as usize];
                if c.flags & 0x01 != 0 && c.physical_height < 0 {
                    0
                } else {
                    i32::from(c.physical_height)
                }
            });
            let marker_id = extra.marker_id.unwrap_or_else(|| {
                let id = next_marker_id;
                next_marker_id = next_marker_id.saturating_add(1);
                id
            });
            let mut rec = [0u8; MarkerEntry::SIZE];
            rec[0..4].copy_from_slice(&extra.marker_flags.to_be_bytes());
            rec[4..6].copy_from_slice(&extra.marker_type.to_be_bytes());
            rec[6..8].copy_from_slice(&rel_pal.to_be_bytes());
            rec[8..10].copy_from_slice(&marker_id.to_be_bytes());
            rec[10..12].copy_from_slice(&extra.difficulty_flags.to_be_bytes());
            rec[12..16].copy_from_slice(&extra.x.to_be_bytes());
            rec[16..20].copy_from_slice(&extra.y.to_be_bytes());
            rec[20..24].copy_from_slice(&z.to_be_bytes());
            rec[24..26].copy_from_slice(&extra.yaw.to_be_bytes());
            rec[26..28].copy_from_slice(&extra.pitch.to_be_bytes());
            rec[28..30].copy_from_slice(&extra.roll.to_be_bytes());
            let mut td = extra.type_data;
            if td[0..4] == [0; 4] && (extra.yaw != 0 || extra.pitch != 0) {
                td[0..2].copy_from_slice(&extra.yaw.to_be_bytes());
                td[2..4].copy_from_slice(&extra.pitch.to_be_bytes());
            }
            rec[32..64].copy_from_slice(&td);
            raw_markers.push(rec);
        }

        let pal_bytes = palettes.len() * MarkerPaletteEntry::SIZE;
        let pal_abs_end = MeshTag::HEADER_SIZE + pal_base + pal_bytes;
        if out.len() < pal_abs_end {
            out.resize(pal_abs_end, 0);
        }
        for (i, p) in palettes.iter().enumerate() {
            let dst_off = MeshTag::HEADER_SIZE + pal_base + i * MarkerPaletteEntry::SIZE;
            write_palette_entry(&mut out[dst_off..dst_off + MarkerPaletteEntry::SIZE], p);
        }
        out[0x24..0x28].copy_from_slice(&(palettes.len() as u32).to_be_bytes());
        out[0x28..0x2c].copy_from_slice(&(pal_base as u32).to_be_bytes());
        out[0x2c..0x30].copy_from_slice(&(pal_bytes as u32).to_be_bytes());

        let new_markers_rel = u32::try_from(out.len() - MeshTag::HEADER_SIZE)
            .map_err(|_| M2Error::TagParse("TFL mesh marker offset overflow".into()))?;
        let new_markers_size = u32::try_from(raw_markers.len() * MarkerEntry::SIZE)
            .map_err(|_| M2Error::TagParse("TFL mesh marker size overflow".into()))?;
        for rec in &raw_markers {
            out.extend_from_slice(rec);
        }
        out[0x34..0x38].copy_from_slice(&(raw_markers.len() as u32).to_be_bytes());
        out[0x38..0x3c].copy_from_slice(&new_markers_rel.to_be_bytes());
        out[0x3c..0x40].copy_from_slice(&new_markers_size.to_be_bytes());
    }

    if let Some(cov) = encoded_cov {
        let cov_rel = u32::try_from(out.len() - MeshTag::HEADER_SIZE)
            .map_err(|_| M2Error::TagParse("TFL mesh media coverage offset overflow".into()))?;
        let cov_size = u32::try_from(cov.len())
            .map_err(|_| M2Error::TagParse("TFL mesh media coverage size overflow".into()))?;
        out.extend_from_slice(&cov);
        out[0xc0..0xc4].copy_from_slice(&cov_rel.to_be_bytes());
        out[0xc4..0xc8].copy_from_slice(&cov_size.to_be_bytes());
    }

    let payload_size = u32::try_from(out.len() - MeshTag::HEADER_SIZE)
        .map_err(|_| M2Error::TagParse("TFL mesh payload size overflow".into()))?;
    out[0x1c..0x20].copy_from_slice(&payload_size.to_be_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny() -> Vec<u8> {
        let cells = 16 * 16 * 8;
        let mut d = vec![0u8; 1024 + cells + 32];
        d[0..4].copy_from_slice(b"00tm");
        d[8..12].copy_from_slice(&[0, 1, 0, 1]);
        d[0x10..0x14].copy_from_slice(&(cells as u32).to_be_bytes());
        d[0x24..0x28].copy_from_slice(&1u32.to_be_bytes());
        d[0x28..0x2c].copy_from_slice(&(cells as u32).to_be_bytes());
        d[0x2c..0x30].copy_from_slice(&32u32.to_be_bytes());
        d[0x98..0x9c].copy_from_slice(b"00om");
        d[1024..1032].copy_from_slice(&[0x08, 0, 0, 0x88, 0, 0xff, 0xff, 0xff]);
        d
    }

    #[test]
    fn a_version_7_mesh_reads() {
        let m = TflMesh::from_bytes(&tiny()).unwrap();
        assert_eq!((m.cell_width, m.cell_height, m.cells.len()), (16, 16, 256));
        let c = m.cell_at(0, 0).unwrap();
        assert_eq!((c.physical_height, c.word_2, c.byte_5), (0x800, 0x88, 0xff));
        assert_eq!(c.first_object_index, -1);
        assert_eq!(m.palettes.len(), 1);
        assert_eq!(m.overhead_tag, Some(FourCC(*b"00om")));
        assert_eq!(m.string_list_tag, None);
    }

    #[test]
    fn a_short_cell_block_is_an_error() {
        let mut d = tiny();
        d.truncate(1024 + 100);
        assert!(TflMesh::from_bytes(&d).is_err());
        assert!(MeshTag::from_bytes(&tiny()).is_err());
    }

    #[test]
    fn quantize_tfl_mesh_normal_matches_all_256_entries() {
        let table = tfl_mesh_normal_table();
        assert_eq!(table[0], [0, 0, 0x4000]);
        for (k, &[vx, vy, vz]) in table.iter().enumerate() {
            assert!(vz > 0, "entry {k} should be in +Z hemisphere: {vz}");
            let got = quantize_tfl_mesh_normal(f32::from(vx), f32::from(vy), f32::from(vz));
            assert_eq!(got, k as u8, "table entry {k} ({vx}, {vy}, {vz})");
        }
    }

    #[test]
    fn media_coverage_encodes_and_matches_tfl_decoder() {
        let (cw, ch) = (2u32, 2u32);
        let (pw, ph) = ((cw * 16) as usize, (ch * 16) as usize);
        let mut mask = vec![false; pw * ph];
        for py in 4..20 {
            for px in 6..25 {
                mask[py * pw + px] = true;
            }
        }
        let encoded = encode_tfl_media_coverage(cw, ch, &mask).unwrap();
        let mut mesh_bytes = vec![0u8; 1024];
        mesh_bytes[0xc0..0xc4].copy_from_slice(&0u32.to_be_bytes());
        mesh_bytes[0xc4..0xc8].copy_from_slice(&(encoded.len() as u32).to_be_bytes());
        mesh_bytes.extend_from_slice(&encoded);

        let (data, rows) = decode_tfl_media_coverage_rows(&mesh_bytes, cw, ch).unwrap();
        assert_eq!(rows.len(), ph);
        let query_tfl = |px: i32, py: i32| -> bool {
            let mut inside = false;
            for &b in &data[rows[py as usize]..] {
                if i32::from(b) >= px {
                    break;
                }
                inside = !inside;
            }
            inside
        };
        for py in 0..ph {
            if (4..20).contains(&py) {
                assert!(!query_tfl(6, py as i32));
                for px in 7..=25 {
                    assert!(query_tfl(px, py as i32), "row {py} px {px}");
                }
                for px in 26..pw as i32 {
                    assert!(!query_tfl(px, py as i32), "row {py} px {px}");
                }
            } else {
                for px in 0..pw as i32 {
                    assert!(!query_tfl(px, py as i32));
                }
            }
        }
    }

    #[test]
    fn patch_tfl_mesh_preserves_table_offsets_updates_water_normals_narration_and_markers() {
        let mut base = tiny();
        let cells_bytes = 16 * 16 * 8;
        let pal_off = cells_bytes;
        base[1024 + pal_off..1024 + pal_off + 2]
            .copy_from_slice(&MarkerPaletteEntry::TYPE_SCENERY.to_be_bytes());
        base[1024 + pal_off + 4..1024 + pal_off + 8].copy_from_slice(b"tree");

        let mkr_off = pal_off + 32;
        base.resize(1024 + mkr_off + 64, 0);
        base[0x34..0x38].copy_from_slice(&1u32.to_be_bytes());
        base[0x38..0x3c].copy_from_slice(&(mkr_off as u32).to_be_bytes());
        base[0x3c..0x40].copy_from_slice(&64u32.to_be_bytes());
        base[1024 + mkr_off + 4..1024 + mkr_off + 6]
            .copy_from_slice(&MarkerPaletteEntry::TYPE_SCENERY.to_be_bytes());
        base[1024 + mkr_off + 8..1024 + mkr_off + 10].copy_from_slice(&100i16.to_be_bytes());

        let act_off = mkr_off + 64;
        base.extend_from_slice(&[0x55u8; 64]);
        base[0x80..0x84].copy_from_slice(&1u32.to_be_bytes());
        base[0x84..0x88].copy_from_slice(&(act_off as u32).to_be_bytes());
        base[0x88..0x8c].copy_from_slice(&64u32.to_be_bytes());

        let mut heights = vec![64i16; 16 * 16];
        for cy in 5..9 {
            for cx in 5..9 {
                heights[cy * 16 + cx] = -256;
            }
        }
        let pw = 16 * 16;
        let mut water = vec![false; pw * pw];
        for py in (5 * 16)..(9 * 16) {
            for px in (5 * 16)..(9 * 16) {
                water[py * pw + px] = true;
            }
        }
        let extra = [TflExtraMarker::ambient_sound(
            FourCC(*b"ambo"),
            6 * 1024 + 512,
            6 * 1024 + 512,
            None,
        )];
        let patched = patch_tfl_mesh_bytes(
            &base,
            &TflMeshPatch {
                cell_heights: Some(&heights),
                recompute_normals: true,
                water_pixels: Some(&water),
                water_terrain_nibble: Some(0),
                narration_text_tag: Some(Some(FourCC(*b"01tx"))),
                ambient_sound_overrides: &[],
                extra_markers: &extra,
            },
        )
        .unwrap();

        assert_eq!(u32_at(&patched, 0x0c), 0, "cells offset unchanged");
        assert_eq!(
            u32_at(&patched, 0x28),
            cells_bytes as u32,
            "palettes stay at cells_end"
        );
        assert_eq!(
            u32_at(&patched, 0x84),
            act_off as u32,
            "map_actions offset unchanged"
        );
        assert_eq!(&patched[1024 + act_off..1024 + act_off + 64], &[0x55u8; 64]);
        assert_eq!(&patched[0xb0..0xb4], b"01tx");
        assert_eq!(
            u32_at(&patched, 0x1c) as usize,
            patched.len() - MeshTag::HEADER_SIZE
        );

        let m = TflMesh::from_bytes(&patched).unwrap();
        assert_eq!(m.palettes.len(), 2);
        assert_eq!(m.markers.len(), 2);
        assert_eq!(m.markers[1].marker_type, MarkerPaletteEntry::TYPE_SOUND);
        assert_eq!(m.markers[1].palette_index, 0);
        assert_eq!(
            m.markers[1].z, 0,
            "water cell ambient marker snaps to surface 0"
        );

        let interior = m.cell_at(6, 6).unwrap();
        assert_eq!(interior.physical_height, -256);
        assert_eq!(interior.flags & 0x1d, 0x1d);
        assert_eq!(interior.byte_5, 0x00);
        assert_eq!(
            interior.word_2, 0x0000,
            "flat interior basin has +Z normal 0"
        );

        let slope = m.cell_at(4, 6).unwrap();
        assert_ne!(slope.word_2, 0x0000, "shoreline slope has non-zero normal");
        assert_eq!(slope.flags & (0x01 | 0x10), 0x01 | 0x10);
    }
}
