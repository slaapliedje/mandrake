use std::fs;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{Context, anyhow, bail};
use image::{GrayImage, RgbaImage};
use mandrake_common::FourCC;
use mandrake_tag::tfl::menus::TFL_STRING_VERSION;
use mandrake_tag::tfl::{
    GorTagEntry, TFL_MESH_VERSION, TflExtraMarker, TflMesh, TflMeshPatch, pack_tfl_text_tag,
    patch_tfl_mesh_bytes, read_gor_directory, write_gor,
};
use mandrake_tag::{
    TagArchive, TagEntry, TerrainTexture, export_overhead_dot256_rgba, quantize_albedo_to_palette,
    replace_overhead_dot256_rgba,
};

use crate::{find_tag_any, open_archive};

fn be_u32(d: &[u8], o: usize) -> u32 {
    d.get(o..o + 4)
        .map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn opt_fourcc_at(d: &[u8], o: usize) -> Option<FourCC> {
    let b: [u8; 4] = d.get(o..o + 4)?.try_into().ok()?;
    (b != [0xff; 4] && b != [0; 4]).then_some(FourCC(b))
}

fn fmt_opt_tag(t: Option<FourCC>) -> String {
    t.map_or_else(|| "-".to_string(), |f| f.to_string())
}

pub fn parse_fourcc_arg(what: &str, raw: &str) -> anyhow::Result<FourCC> {
    if raw.len() == 4
        && let Ok(f) = FourCC::try_from(raw)
    {
        return Ok(f);
    }
    let mac = mandrake_common::mac_roman::encode(raw);
    let bytes: [u8; 4] = mac
        .as_slice()
        .try_into()
        .map_err(|_| anyhow!("{what} must be 4 characters, got '{raw}'"))?;
    Ok(FourCC(bytes))
}

pub fn inspect_tfl_mesh(entry: &TagEntry, bytes: &[u8]) -> anyhow::Result<()> {
    let mesh = TflMesh::from_bytes(bytes)?;
    let flags = be_u32(bytes, 0x4c);
    let cov_off = be_u32(bytes, 0xc0);
    let cov_size = be_u32(bytes, 0xc4);
    let alt_next = opt_fourcc_at(bytes, 0xa0);
    let movie_pre = opt_fourcc_at(bytes, 0xa4);
    let movie_win = opt_fourcc_at(bytes, 0xa8);
    let movie_loss = opt_fourcc_at(bytes, 0xac);
    let narration = opt_fourcc_at(bytes, 0xb0);
    let caption = opt_fourcc_at(bytes, 0xfc);
    let music = opt_fourcc_at(bytes, 0x100);
    let epilogue_sound = opt_fourcc_at(bytes, 0x108);

    println!("================================================================================");
    println!(
        " TFL Mesh Inspector (v{}): '{}' (id: {})",
        TFL_MESH_VERSION, entry.name, entry.tag_id
    );
    println!("================================================================================");
    println!(" Landscape Tag:        {}", mesh.landscape_tag);
    println!(" Media (Water) Tag:    {}", fmt_opt_tag(mesh.media_tag));
    println!(
        " Ambient Sound Tag:    {}",
        fmt_opt_tag(mesh.ambient_sound_tag)
    );
    println!(
        " String List Tag:      {}",
        fmt_opt_tag(mesh.string_list_tag)
    );
    println!(" Narration Text Tag:   {}", fmt_opt_tag(narration));
    println!(" Caption String List:  {}", fmt_opt_tag(caption));
    println!(" Narration Music Tag:  {}", fmt_opt_tag(music));
    println!(" Epilogue Sound Tag:   {}", fmt_opt_tag(epilogue_sound));
    println!(" Pregame Tag:          {}", fmt_opt_tag(mesh.pregame_tag));
    println!(" Postgame Tag:         {}", fmt_opt_tag(mesh.postgame_tag));
    println!(" Overhead Map Tag:     {}", fmt_opt_tag(mesh.overhead_tag));
    println!(" Next Mesh ID:         {}", fmt_opt_tag(mesh.next_mesh_tag));
    println!(" Alt Next Mesh ID:     {}", fmt_opt_tag(alt_next));
    println!(
        " Movies (pre/win/loss): {} / {} / {}",
        fmt_opt_tag(movie_pre),
        fmt_opt_tag(movie_win),
        fmt_opt_tag(movie_loss)
    );
    println!(" Level Flags (+0x4c):  {flags:#010x}");
    println!(
        " Submesh Layout:       {} x {} submeshes (16x16 cells each)",
        mesh.submesh_w, mesh.submesh_h
    );
    println!(
        " Dimensions (cells):   {} x {}",
        mesh.cell_width, mesh.cell_height
    );
    println!(" Total Cells:          {}", mesh.cells.len());

    let (min_elev, max_elev) = mesh
        .cells
        .iter()
        .fold((i16::MAX, i16::MIN), |(min, max), c| {
            (min.min(c.physical_height), max.max(c.physical_height))
        });
    println!(" Elevation Range:      {min_elev} .. {max_elev}");

    let water_cells = mesh.cells.iter().filter(|c| c.flags & 0x01 != 0).count();
    let wave_cells = mesh.cells.iter().filter(|c| c.flags & 0x04 != 0).count();
    let first_pass = mesh.cells.iter().filter(|c| c.flags & 0x10 != 0).count();
    let reflect_cells = mesh.cells.iter().filter(|c| c.flags & 0x38 != 0).count();
    let not_drawn = mesh.cells.iter().filter(|c| c.flags & 0x40 != 0).count();
    println!(
        " Water Cells:          {water_cells} (waves: {wave_cells}, first-pass: {first_pass}, reflect: {reflect_cells})"
    );
    println!(" Undrawn Cells (0x40): {not_drawn}");

    let mut terrain = [0usize; 16];
    for c in &mesh.cells {
        terrain[((c.byte_5 >> 4) & 0x0f) as usize] += 1;
        terrain[(c.byte_5 & 0x0f) as usize] += 1;
    }
    let types: Vec<String> = terrain
        .iter()
        .enumerate()
        .filter(|(_, n)| **n > 0)
        .map(|(t, n)| format!("{t}:{n}"))
        .collect();
    println!(" Terrain triangles:    {}", types.join(" "));
    println!(" MediaCoverage:        {cov_size} bytes (offset {cov_off})");
    println!(" Marker Palette:       {} entries", mesh.palettes.len());
    println!(" Markers:              {} entries", mesh.markers.len());
    println!(" Map Actions:          {}", mesh.map_action_count);
    Ok(())
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn format_heights_json(cw: u32, ch: u32, heights: &[i16]) -> String {
    let vals: Vec<String> = heights.iter().map(i16::to_string).collect();
    format!(
        "{{\n  \"cell_width\": {cw},\n  \"cell_height\": {ch},\n  \"heights\": [{}]\n}}\n",
        vals.join(", ")
    )
}

#[allow(clippy::too_many_arguments)]
fn format_landscape_info_json(
    landscape_tag: &str,
    submesh_w: u32,
    submesh_h: u32,
    width: u32,
    height: u32,
    color_count: usize,
    palette_rgb8: &[[u8; 3]],
    palette_rgb16: &[[u16; 3]],
    mesh_meta: Option<(&str, u32, u32, i16, i16)>,
) -> String {
    let rgb8_s: Vec<String> = palette_rgb8
        .iter()
        .map(|c| format!("[{}, {}, {}]", c[0], c[1], c[2]))
        .collect();
    let rgb16_s: Vec<String> = palette_rgb16
        .iter()
        .map(|c| format!("[{}, {}, {}]", c[0], c[1], c[2]))
        .collect();
    let mut lines = vec![
        format!("  \"landscape_tag\": {}", json_str(landscape_tag)),
        format!("  \"submesh_w\": {submesh_w}"),
        format!("  \"submesh_h\": {submesh_h}"),
        format!("  \"width\": {width}"),
        format!("  \"height\": {height}"),
        format!("  \"color_count\": {color_count}"),
        format!("  \"palette_rgb8\": [{}]", rgb8_s.join(", ")),
        format!("  \"palette_rgb16\": [{}]", rgb16_s.join(", ")),
    ];
    if let Some((mtag, cw, ch, lo, hi)) = mesh_meta {
        lines.push(format!("  \"mesh_tag\": {}", json_str(mtag)));
        lines.push(format!("  \"cell_width\": {cw}"));
        lines.push(format!("  \"cell_height\": {ch}"));
        lines.push("  \"heights_file\": \"heights.bin\"".to_string());
        lines.push("  \"heights_format\": \"i16_le\"".to_string());
        lines.push(format!("  \"min_height\": {lo}"));
        lines.push(format!("  \"max_height\": {hi}"));
    }
    format!("{{\n{}\n}}\n", lines.join(",\n"))
}

fn save_rgba_as_rgb_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> anyhow::Result<()> {
    let mut rgb = Vec::with_capacity((width as usize) * (height as usize) * 3);
    for px in rgba.as_chunks::<4>().0 {
        rgb.extend_from_slice(&px[..3]);
    }
    let img = image::RgbImage::from_raw(width, height, rgb)
        .ok_or_else(|| anyhow!("failed to build {width}x{height} RGB image"))?;
    img.save(path)
        .with_context(|| format!("failed to write {}", path.display()))
}

#[allow(clippy::too_many_arguments)]
pub fn export_tfl_landscape(
    archive_path: &str,
    tag_or_out: &str,
    out_dir_opt: Option<&str>,
    submesh_w_opt: Option<u32>,
    submesh_h_opt: Option<u32>,
    mesh_id_opt: Option<&str>,
    mesh_archive_opt: Option<&str>,
) -> anyhow::Result<()> {
    let arc = open_archive(archive_path)?;
    let mesh_arc_owned = match mesh_archive_opt {
        Some(p) => Some(open_archive(p)?),
        None => None,
    };
    let mesh_arc: &TagArchive = mesh_arc_owned.as_ref().unwrap_or(&arc);

    let loaded_mesh = if let Some(mid) = mesh_id_opt {
        let m_entry = find_tag_any(mesh_arc, "mesh", mid)
            .ok_or_else(|| anyhow!("TFL mesh '{mid}' not found"))?;
        let m_bytes = mesh_arc.get_tag_data(m_entry)?;
        let m = TflMesh::from_bytes(&m_bytes)
            .with_context(|| format!("failed to parse TFL v7 mesh '{mid}'"))?;
        Some((m_entry.tag_id, m))
    } else {
        None
    };

    let (requested_tag, out_dir_str) = match out_dir_opt {
        Some(out_dir) => (Some(tag_or_out), out_dir),
        None => {
            if loaded_mesh.is_some() {
                (None, tag_or_out)
            } else {
                bail!("missing <OUT_DIR> argument (pass <TAG_ID> <OUT_DIR>, or pass --mesh <ID>)");
            }
        }
    };

    let (submesh_w, submesh_h) = match (submesh_w_opt, submesh_h_opt, &loaded_mesh) {
        (Some(w), Some(h), Some((_, m))) => {
            if w != u32::from(m.submesh_w) || h != u32::from(m.submesh_h) {
                bail!(
                    "--submesh-w/--submesh-h ({w}x{h}) do not match mesh submeshes ({}x{})",
                    m.submesh_w,
                    m.submesh_h
                );
            }
            (w, h)
        }
        (Some(w), Some(h), None) => (w, h),
        (None, None, Some((_, m))) => (u32::from(m.submesh_w), u32::from(m.submesh_h)),
        _ => bail!("specify both --submesh-w and --submesh-h, or pass --mesh <MESH_ID>"),
    };

    let tag_lookup = match requested_tag {
        Some(t) if t != "-" && !t.eq_ignore_ascii_case("auto") => t.to_string(),
        _ => loaded_mesh
            .as_ref()
            .map(|(_, m)| m.landscape_tag.to_string())
            .ok_or_else(|| anyhow!("landscape <TAG_ID> is required unless --mesh is set"))?,
    };

    let entry = find_tag_any(&arc, ".256", &tag_lookup)
        .ok_or_else(|| anyhow!("landscape .256 tag '{tag_lookup}' not found"))?;
    let dot256 = arc.get_tag_data(entry)?;
    let tex = TerrainTexture::from_dot256(&dot256, submesh_w, submesh_h)?;

    let out_dir = Path::new(out_dir_str);
    fs::create_dir_all(out_dir)
        .with_context(|| format!("failed to create output directory {}", out_dir.display()))?;

    let albedo_path = out_dir.join("albedo.png");
    let shadow_path = out_dir.join("shadow.png");
    let shaded_path = out_dir.join("shaded.png");
    save_rgba_as_rgb_png(&albedo_path, tex.width, tex.height, &tex.albedo_rgba())?;
    let shadow_img = GrayImage::from_raw(tex.width, tex.height, tex.shadow_map.clone())
        .ok_or_else(|| anyhow!("failed to build shadow grayscale image"))?;
    shadow_img
        .save(&shadow_path)
        .with_context(|| format!("failed to write {}", shadow_path.display()))?;
    save_rgba_as_rgb_png(&shaded_path, tex.width, tex.height, &tex.shaded_rgba())?;

    let mut mesh_meta: Option<(String, u32, u32, i16, i16)> = None;

    if let Some((mid, m)) = &loaded_mesh {
        let heights: Vec<i16> = m.cells.iter().map(|c| c.physical_height).collect();
        let mut raw_le = Vec::with_capacity(heights.len() * 2);
        let (mut lo, mut hi) = (i16::MAX, i16::MIN);
        for &h in &heights {
            lo = lo.min(h);
            hi = hi.max(h);
            raw_le.extend_from_slice(&h.to_le_bytes());
        }
        fs::write(out_dir.join("heights.bin"), &raw_le)?;
        fs::write(
            out_dir.join("heights.json"),
            format_heights_json(m.cell_width, m.cell_height, &heights),
        )?;
        mesh_meta = Some((mid.to_string(), m.cell_width, m.cell_height, lo, hi));
    }

    let palette_rgb8: Vec<[u8; 3]> = tex.palette16[..tex.color_count]
        .iter()
        .map(|p| [(p[0] >> 8) as u8, (p[1] >> 8) as u8, (p[2] >> 8) as u8])
        .collect();
    let info_json = format_landscape_info_json(
        entry.tag_id.as_str(),
        submesh_w,
        submesh_h,
        tex.width,
        tex.height,
        tex.color_count,
        &palette_rgb8,
        &tex.palette16[..tex.color_count],
        mesh_meta
            .as_ref()
            .map(|(t, cw, ch, lo, hi)| (t.as_str(), *cw, *ch, *lo, *hi)),
    );
    fs::write(out_dir.join("info.json"), info_json)?;

    println!(
        "Exported TFL landscape '{}' ({}x{} px, {}x{} submeshes, {} colors) -> {}",
        entry.tag_id,
        tex.width,
        tex.height,
        submesh_w,
        submesh_h,
        tex.color_count,
        out_dir.display()
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn import_tfl_landscape(
    template_archive_path: &str,
    tag_id: &str,
    albedo_png: &str,
    shadow_png: &str,
    out_raw_tag: &str,
    max_colors: usize,
    submesh_w_opt: Option<u32>,
    submesh_h_opt: Option<u32>,
    donor_archives: &[String],
    donor_tags: &[String],
) -> anyhow::Result<()> {
    if !(1..=256).contains(&max_colors) {
        bail!("--max-colors must be in 1..=256, got {max_colors}");
    }
    let template_arc = open_archive(template_archive_path)?;
    let entry = find_tag_any(&template_arc, ".256", tag_id)
        .ok_or_else(|| anyhow!("template .256 tag '{tag_id}' not found"))?;
    let template_bytes = template_arc.get_tag_data(entry)?;

    let albedo_img = image::open(albedo_png)
        .with_context(|| format!("failed to open albedo PNG '{albedo_png}'"))?
        .to_rgb8();
    let shadow_img = image::open(shadow_png)
        .with_context(|| format!("failed to open shadow PNG '{shadow_png}'"))?
        .to_luma8();
    let (width, height) = albedo_img.dimensions();
    if shadow_img.dimensions() != (width, height) {
        bail!(
            "albedo ({width}x{height}) and shadow ({}x{}) dimensions must match",
            shadow_img.width(),
            shadow_img.height()
        );
    }
    if width == 0 || height == 0 || !width.is_multiple_of(256) || !height.is_multiple_of(256) {
        bail!("landscape PNG dimensions {width}x{height} must be a non-zero multiple of 256");
    }
    let submesh_w = width / 256;
    let submesh_h = height / 256;
    if let Some(w) = submesh_w_opt
        && w != submesh_w
    {
        bail!("--submesh-w {w} does not match PNG width {width} ({submesh_w} submeshes)");
    }
    if let Some(h) = submesh_h_opt
        && h != submesh_h
    {
        bail!("--submesh-h {h} does not match PNG height {height} ({submesh_h} submeshes)");
    }

    let mut seed_palette: Vec<[u8; 3]> = Vec::new();
    if !donor_tags.is_empty() {
        if donor_archives.len() > 1 && donor_archives.len() != donor_tags.len() {
            bail!(
                "pass either a single --donor-archive for all --donor-tag values, or matching pairs (got {} archives, {} tags)",
                donor_archives.len(),
                donor_tags.len()
            );
        }
        let single_donor = if donor_archives.len() == 1 {
            Some(open_archive(&donor_archives[0])?)
        } else {
            None
        };
        for (i, dtag) in donor_tags.iter().enumerate() {
            let owned_arc = if donor_archives.len() > 1 {
                Some(open_archive(&donor_archives[i])?)
            } else {
                None
            };
            let darc = owned_arc
                .as_ref()
                .or(single_donor.as_ref())
                .unwrap_or(&template_arc);
            let dentry = find_tag_any(darc, ".256", dtag)
                .ok_or_else(|| anyhow!("donor .256 tag '{dtag}' not found"))?;
            let dbytes = darc.get_tag_data(dentry)?;
            seed_palette.extend(TerrainTexture::palette_rgb8_from_dot256(&dbytes)?);
        }
    }

    let (pal16, color_index) =
        quantize_albedo_to_palette(albedo_img.as_raw(), max_colors, &seed_palette);
    let mut palette16 = [[0u16; 3]; 256];
    palette16[..pal16.len()].copy_from_slice(&pal16);
    let blood_remap = TerrainTexture::from_dot256(&template_bytes, submesh_w, submesh_h)
        .ok()
        .and_then(|t| t.blood_remap);
    let tex = TerrainTexture {
        width,
        height,
        color_index,
        shadow_map: shadow_img.into_raw(),
        palette16,
        color_count: pal16.len(),
        blood_remap,
    };
    let encoded = tex.encode_into_dot256(&template_bytes, submesh_w, submesh_h)?;
    fs::write(out_raw_tag, &encoded).with_context(|| format!("failed to write '{out_raw_tag}'"))?;
    println!(
        "Imported TFL landscape '{}' ({}x{} px, {} colors, {} bytes) -> {}",
        entry.tag_id,
        width,
        height,
        pal16.len(),
        encoded.len(),
        out_raw_tag
    );
    Ok(())
}

pub fn export_tfl_overhead(archive_path: &str, tag_id: &str, out_png: &str) -> anyhow::Result<()> {
    let arc = open_archive(archive_path)?;
    let entry = find_tag_any(&arc, ".256", tag_id)
        .ok_or_else(|| anyhow!("overhead .256 tag '{tag_id}' not found"))?;
    let dot256 = arc.get_tag_data(entry)?;
    let (w, h, rgba) = export_overhead_dot256_rgba(&dot256)?;
    let img = RgbaImage::from_raw(u32::from(w), u32::from(h), rgba)
        .ok_or_else(|| anyhow!("failed to build {w}x{h} RGBA image"))?;
    img.save(out_png)
        .with_context(|| format!("failed to write '{out_png}'"))?;
    println!(
        "Exported TFL overhead '{}' ({w}x{h} px) -> {}",
        entry.tag_id, out_png
    );
    Ok(())
}

pub fn import_tfl_overhead(
    template_archive_path: &str,
    tag_id: &str,
    in_png: &str,
    out_raw_tag: &str,
) -> anyhow::Result<()> {
    let arc = open_archive(template_archive_path)?;
    let entry = find_tag_any(&arc, ".256", tag_id)
        .ok_or_else(|| anyhow!("template overhead .256 tag '{tag_id}' not found"))?;
    let template_bytes = arc.get_tag_data(entry)?;
    let rgba_img = image::open(in_png)
        .with_context(|| format!("failed to open PNG '{in_png}'"))?
        .to_rgba8();
    let (w32, h32) = rgba_img.dimensions();
    let w = u16::try_from(w32).map_err(|_| anyhow!("overhead PNG width {w32} exceeds u16"))?;
    let h = u16::try_from(h32).map_err(|_| anyhow!("overhead PNG height {h32} exceeds u16"))?;
    let encoded = replace_overhead_dot256_rgba(&template_bytes, w, h, rgba_img.as_raw())?;
    fs::write(out_raw_tag, &encoded).with_context(|| format!("failed to write '{out_raw_tag}'"))?;
    println!(
        "Imported TFL overhead '{}' ({w}x{h} px, {} bytes) -> {}",
        entry.tag_id,
        encoded.len(),
        out_raw_tag
    );
    Ok(())
}

fn load_heights_raw(path: &str, expected: usize, big_endian: bool) -> anyhow::Result<Vec<i16>> {
    let bytes = fs::read(path).with_context(|| format!("failed to read '{path}'"))?;
    if bytes.len() != expected * 2 {
        bail!(
            "raw heights file '{path}' has {} bytes, expected {} ({} i16 cells)",
            bytes.len(),
            expected * 2,
            expected
        );
    }
    Ok(bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&b| {
            if big_endian {
                i16::from_be_bytes(b)
            } else {
                i16::from_le_bytes(b)
            }
        })
        .collect())
}

fn load_heights_json(path: &str, expected: usize) -> anyhow::Result<Vec<i16>> {
    let text = fs::read_to_string(path).with_context(|| format!("failed to read '{path}'"))?;
    let trimmed = text.trim();
    let array_slice = if trimmed.starts_with('[') {
        let end = trimmed
            .rfind(']')
            .ok_or_else(|| anyhow!("unclosed JSON array in '{path}'"))?;
        &trimmed[1..end]
    } else if trimmed.starts_with('{') {
        let key_pos = trimmed
            .find("\"heights\"")
            .ok_or_else(|| anyhow!("JSON heights object in '{path}' missing \"heights\" key"))?;
        let after_key = &trimmed[key_pos + "\"heights\"".len()..];
        let open = after_key
            .find('[')
            .ok_or_else(|| anyhow!("JSON \"heights\" in '{path}' must be an array"))?;
        let after_open = &after_key[open + 1..];
        let close = after_open
            .find(']')
            .ok_or_else(|| anyhow!("unclosed \"heights\" array in '{path}'"))?;
        &after_open[..close]
    } else {
        bail!("invalid JSON heights file '{path}': expected array or object with \"heights\"");
    };

    let mut heights = Vec::with_capacity(expected);
    if !array_slice.trim().is_empty() {
        for tok in array_slice.split(',') {
            let v: i16 = tok
                .trim()
                .parse()
                .with_context(|| format!("invalid i16 height '{}' in '{path}'", tok.trim()))?;
            heights.push(v);
        }
    }
    if heights.len() != expected {
        bail!(
            "JSON heights file '{path}' has {} values, expected {expected}",
            heights.len()
        );
    }
    Ok(heights)
}

fn load_water_mask_png(path: &str, cw: u32, ch: u32) -> anyhow::Result<Vec<bool>> {
    let gray = image::open(path)
        .with_context(|| format!("failed to open water mask PNG '{path}'"))?
        .to_luma8();
    let (mw, mh) = gray.dimensions();
    let target_w = cw * 16;
    let target_h = ch * 16;
    if mw == 0 || mh == 0 || !target_w.is_multiple_of(mw) || !target_h.is_multiple_of(mh) {
        bail!(
            "water mask PNG '{path}' is {mw}x{mh}, expected {target_w}x{target_h} (or exact divisor)"
        );
    }
    let sx = target_w / mw;
    let sy = target_h / mh;
    let mut out = Vec::with_capacity((target_w as usize) * (target_h as usize));
    for py in 0..target_h {
        let src_y = py / sy;
        for px in 0..target_w {
            let src_x = px / sx;
            out.push(gray.get_pixel(src_x, src_y).0[0] >= 128);
        }
    }
    Ok(out)
}

fn parse_ambient_marker_spec(spec: &str) -> anyhow::Result<TflExtraMarker> {
    let parts: Vec<&str> = spec.split(':').collect();
    if parts.len() != 3 && parts.len() != 4 {
        bail!(
            "invalid --add-ambient-marker '{spec}': expected <TAG_ID>:<X_CELL>:<Y_CELL>[:<Z_WORLD>]"
        );
    }
    let tag_id = parse_fourcc_arg("ambient sound tag ID", parts[0])?;
    let x_cell: f32 = parts[1]
        .trim()
        .parse()
        .with_context(|| format!("invalid X_CELL '{}' in '{spec}'", parts[1]))?;
    let y_cell: f32 = parts[2]
        .trim()
        .parse()
        .with_context(|| format!("invalid Y_CELL '{}' in '{spec}'", parts[2]))?;
    let z_opt = match parts.get(3) {
        Some(zs) => Some(
            zs.trim()
                .parse::<i32>()
                .with_context(|| format!("invalid Z_WORLD '{zs}' in '{spec}'"))?,
        ),
        None => None,
    };
    let x_world = (x_cell * 1024.0).round() as i32;
    let y_world = (y_cell * 1024.0).round() as i32;
    Ok(TflExtraMarker::ambient_sound(
        tag_id, x_world, y_world, z_opt,
    ))
}

#[allow(clippy::too_many_arguments)]
pub fn patch_tfl_mesh_cmd(
    archive_path: &str,
    mesh_id: &str,
    out_raw_tag: &str,
    heights_raw: Option<&str>,
    heights_be: bool,
    heights_json: Option<&str>,
    recompute_normals_flag: bool,
    water_mask_png: Option<&str>,
    water_terrain: Option<u8>,
    narration_tag: Option<&str>,
    ambient_markers: &[String],
) -> anyhow::Result<()> {
    if heights_raw.is_some() && heights_json.is_some() {
        bail!("pass at most one of --heights-raw and --heights-json");
    }
    if let Some(t) = water_terrain
        && t > 15
    {
        bail!("--water-terrain must be in 0..=15, got {t}");
    }

    let arc = open_archive(archive_path)?;
    let entry = find_tag_any(&arc, "mesh", mesh_id)
        .ok_or_else(|| anyhow!("TFL mesh '{mesh_id}' not found"))?;
    let mesh_bytes = arc.get_tag_data(entry)?;
    let parsed = TflMesh::from_bytes(&mesh_bytes)
        .with_context(|| format!("'{}' is not a valid TFL v7 mesh", entry.tag_id))?;
    let expected_cells = (parsed.cell_width as usize) * (parsed.cell_height as usize);

    let heights_vec = if let Some(p) = heights_raw {
        Some(load_heights_raw(p, expected_cells, heights_be)?)
    } else if let Some(p) = heights_json {
        Some(load_heights_json(p, expected_cells)?)
    } else {
        None
    };

    let water_vec = match water_mask_png {
        Some(p) => Some(load_water_mask_png(
            p,
            parsed.cell_width,
            parsed.cell_height,
        )?),
        None => None,
    };

    let narration_opt = match narration_tag {
        Some(s)
            if s.trim().is_empty() || s.trim() == "-" || s.trim().eq_ignore_ascii_case("none") =>
        {
            Some(None)
        }
        Some(s) => Some(Some(parse_fourcc_arg("narration tag", s)?)),
        None => None,
    };

    let extra_markers = ambient_markers
        .iter()
        .map(|s| parse_ambient_marker_spec(s))
        .collect::<anyhow::Result<Vec<_>>>()?;

    let recompute_normals = recompute_normals_flag || heights_vec.is_some();
    let patched = patch_tfl_mesh_bytes(
        &mesh_bytes,
        &TflMeshPatch {
            cell_heights: heights_vec.as_deref(),
            recompute_normals,
            water_pixels: water_vec.as_deref(),
            water_terrain_nibble: water_terrain,
            narration_text_tag: narration_opt,
            ambient_sound_overrides: &[],
            extra_markers: &extra_markers,
        },
    )?;

    fs::write(out_raw_tag, &patched).with_context(|| format!("failed to write '{out_raw_tag}'"))?;
    println!(
        "Patched TFL v7 mesh '{}' ({}x{} cells, {} -> {} bytes) -> {}",
        entry.tag_id,
        parsed.cell_width,
        parsed.cell_height,
        mesh_bytes.len(),
        patched.len(),
        out_raw_tag
    );
    Ok(())
}

fn parse_set_spec(spec: &str) -> anyhow::Result<(FourCC, FourCC, String, u16, String)> {
    let (group_s, rest) = spec.split_once(':').ok_or_else(|| {
        anyhow!("invalid --set '{spec}': expected <GROUP>:<ID>:<NAME>:<VER>:<FILE>")
    })?;
    let (id_s, rest) = rest.split_once(':').ok_or_else(|| {
        anyhow!("invalid --set '{spec}': expected <GROUP>:<ID>:<NAME>:<VER>:<FILE>")
    })?;
    let group = parse_fourcc_arg("tag group", group_s)?;
    let id = parse_fourcc_arg("tag ID", id_s)?;

    let mut parsed_tail = None;
    for (i, _) in rest.match_indices(':') {
        let name = &rest[..i];
        let after_name = &rest[i + 1..];
        if let Some((ver_s, file_s)) = after_name.split_once(':')
            && let Ok(ver) = ver_s.parse::<u16>()
            && !file_s.is_empty()
        {
            parsed_tail = Some((name.to_string(), ver, file_s.to_string()));
            break;
        }
    }
    let (name, ver, file) = parsed_tail.ok_or_else(|| {
        anyhow!("invalid --set '{spec}': expected <GROUP>:<ID>:<NAME>:<VER>:<FILE>")
    })?;
    Ok((group, id, name, ver, file))
}

fn parse_set_text_spec(spec: &str) -> anyhow::Result<(FourCC, String, String)> {
    let (id_s, rest) = spec
        .split_once(':')
        .ok_or_else(|| anyhow!("invalid --set-text '{spec}': expected <ID>:<NAME>:<UTF8_FILE>"))?;
    let (name, file) = rest
        .split_once(':')
        .ok_or_else(|| anyhow!("invalid --set-text '{spec}': expected <ID>:<NAME>:<UTF8_FILE>"))?;
    if file.is_empty() {
        bail!("invalid --set-text '{spec}': missing <UTF8_FILE>");
    }
    Ok((
        parse_fourcc_arg("text tag ID", id_s)?,
        name.to_string(),
        file.to_string(),
    ))
}

fn parse_remove_spec(spec: &str) -> anyhow::Result<(FourCC, FourCC)> {
    let (group_s, id_s) = spec
        .split_once(':')
        .ok_or_else(|| anyhow!("invalid --remove '{spec}': expected <GROUP>:<ID>"))?;
    Ok((
        parse_fourcc_arg("tag group", group_s)?,
        parse_fourcc_arg("tag ID", id_s)?,
    ))
}

fn parse_u32_hex_or_dec(raw: &str) -> anyhow::Result<u32> {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        Ok(u32::from_str_radix(hex, 16)?)
    } else {
        Ok(trimmed.parse::<u32>()?)
    }
}

fn upsert_gor_entry(entries: &mut Vec<GorTagEntry>, next: GorTagEntry) {
    if let Some(existing) = entries
        .iter_mut()
        .find(|e| e.group == next.group && e.id == next.id)
    {
        existing.name = next.name;
        existing.name_bytes = None;
        existing.version = next.version;
        existing.data = next.data;
    } else {
        entries.push(next);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn pack_gor_cmd(
    base_gor: Option<&str>,
    header_name: Option<&str>,
    sets: &[String],
    set_texts: &[String],
    removes: &[String],
    flags_opt: Option<u16>,
    checksum_opt: Option<&str>,
    out_gor: &str,
) -> anyhow::Result<()> {
    let mut entries: Vec<GorTagEntry> = Vec::new();
    let mut default_name = "plugin.gor".to_string();
    let mut default_flags = 0u16;

    if let Some(base_path) = base_gor {
        let mut f = fs::File::open(base_path)
            .with_context(|| format!("failed to open base .gor '{base_path}'"))?;
        let (hdr, dir) = read_gor_directory(&mut f)?
            .ok_or_else(|| anyhow!("'{base_path}' is not a valid TFL .gor archive"))?;
        if !hdr.holds_its_data(&dir) {
            bail!("'{base_path}' indexes loose files and holds no inline tag payloads");
        }
        if !hdr.name.trim().is_empty() {
            default_name = hdr.name;
        }
        default_flags = hdr.flags;
        entries.reserve(dir.len());
        for th in &dir {
            f.seek(SeekFrom::Start(u64::from(th.offset)))?;
            let mut buf = vec![0u8; th.size as usize];
            f.read_exact(&mut buf)?;
            entries.push(GorTagEntry::from_header(th, buf));
        }
    }

    for r in removes {
        let (group, id) = parse_remove_spec(r)?;
        entries.retain(|e| !(e.group == group && e.id == id));
    }

    for s in sets {
        let (group, id, name, ver, file) = parse_set_spec(s)?;
        let payload = fs::read(&file)
            .with_context(|| format!("failed to read tag payload '{file}' for {group}:{id}"))?;
        upsert_gor_entry(
            &mut entries,
            GorTagEntry::new(name, group, id, ver, payload),
        );
    }

    for st in set_texts {
        let (id, name, utf8_file) = parse_set_text_spec(st)?;
        let utf8 = fs::read_to_string(&utf8_file)
            .with_context(|| format!("failed to read UTF-8 text file '{utf8_file}'"))?;
        let mac = mandrake_common::mac_roman::encode(&utf8);
        let payload = pack_tfl_text_tag(&mac);
        upsert_gor_entry(
            &mut entries,
            GorTagEntry::new(name, FourCC(*b"text"), id, TFL_STRING_VERSION, payload),
        );
    }

    let final_name = header_name.unwrap_or(&default_name);
    let final_flags = flags_opt.unwrap_or(default_flags);
    let checksum_override = checksum_opt.map(parse_u32_hex_or_dec).transpose()?;
    let bytes = write_gor(final_name, final_flags, checksum_override, &entries)?;
    let (written_hdr, _) = read_gor_directory(&mut Cursor::new(&bytes))?
        .ok_or_else(|| anyhow!("internal error: written .gor failed directory verification"))?;

    fs::write(out_gor, &bytes).with_context(|| format!("failed to write '{out_gor}'"))?;
    println!(
        "Packed TFL .gor '{}' ({} tags, checksum {:#010x}, {} bytes) -> {}",
        written_hdr.name,
        written_hdr.tag_count,
        written_hdr.checksum,
        bytes.len(),
        out_gor
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_tag::CollectionTag;
    use mandrake_tag::mesh::MarkerPaletteEntry;
    use mandrake_tag::tfl::menus::TFL_COLLECTION_VERSION;

    fn make_landscape_tag() -> Vec<u8> {
        let n = 2usize;
        let sec_off = 0x900usize;
        let pixels_rel = sec_off + n * TerrainTexture::SECSZ;
        let sec_len = TerrainTexture::TEXHDR + 256 * 256;
        let mut data = vec![0u8; TerrainTexture::HDR + pixels_rel + n * sec_len];
        data[96..100].copy_from_slice(&(n as i32).to_be_bytes());
        data[100..104].copy_from_slice(&(sec_off as i32).to_be_bytes());
        data[TerrainTexture::HDR..TerrainTexture::HDR + 4].copy_from_slice(&2u32.to_be_bytes());
        data[0x160..0x166].copy_from_slice(&[0x22, 0x22, 0x66, 0x66, 0x33, 0x33]);
        data[0x168..0x16e].copy_from_slice(&[0x88, 0x88, 0x77, 0x77, 0x55, 0x55]);
        for i in 0..n {
            let rel = pixels_rel + i * sec_len;
            let e = TerrainTexture::HDR + sec_off + i * TerrainTexture::SECSZ + 64;
            data[e..e + 4].copy_from_slice(&(rel as u32).to_be_bytes());
            let p = TerrainTexture::HDR + rel + TerrainTexture::TEXHDR;
            data[p..p + 256 * 256].fill(if i == 0 { 1 } else { 220 });
        }
        data
    }

    fn make_overhead_tag() -> Vec<u8> {
        const H: usize = CollectionTag::HEADER_SIZE;
        let (w, h) = (16i16, 16i16);
        let bref = 0usize;
        let bmp = 128usize;
        let bmp_hdr = 48 + (h as usize) * 4;
        let bmp_size = bmp_hdr + (w as usize) * (h as usize);
        let clut = bmp + bmp_size;
        let clut_size = 32 + 256 * 8;
        let mut d = vec![0u8; H + clut + clut_size];
        d[0x40..0x44].copy_from_slice(&1i32.to_be_bytes());
        d[0x44..0x48].copy_from_slice(&(clut as i32).to_be_bytes());
        d[0x60..0x64].copy_from_slice(&1i32.to_be_bytes());
        d[0x64..0x68].copy_from_slice(&(bref as i32).to_be_bytes());
        d[H + clut..H + clut + 4].copy_from_slice(&256i32.to_be_bytes());
        d[H + clut + 32 + 8..H + clut + 32 + 14]
            .copy_from_slice(&[0x30, 0x30, 0x70, 0x70, 0x40, 0x40]);
        d[H + bref + 64..H + bref + 68].copy_from_slice(&(bmp as i32).to_be_bytes());
        d[H + bref + 68..H + bref + 72].copy_from_slice(&(bmp_size as i32).to_be_bytes());
        d[H + bmp..H + bmp + 2].copy_from_slice(&w.to_be_bytes());
        d[H + bmp + 2..H + bmp + 4].copy_from_slice(&h.to_be_bytes());
        d[H + bmp + 4..H + bmp + 6].copy_from_slice(&w.to_be_bytes());
        d[H + bmp + 6..H + bmp + 8].copy_from_slice(&0x0002u16.to_be_bytes());
        d[H + bmp + bmp_hdr..H + bmp + bmp_size].fill(1);
        d
    }

    fn make_tfl_mesh_tag() -> Vec<u8> {
        let cells_bytes = 16 * 16 * 8;
        let mut d = vec![0u8; 1024 + cells_bytes + 32];
        d[0..4].copy_from_slice(b"01la");
        d[4..8].copy_from_slice(b"01wa");
        d[8..12].copy_from_slice(&[0, 1, 0, 1]);
        d[0x10..0x14].copy_from_slice(&(cells_bytes as u32).to_be_bytes());
        d[0x24..0x28].copy_from_slice(&1u32.to_be_bytes());
        d[0x28..0x2c].copy_from_slice(&(cells_bytes as u32).to_be_bytes());
        d[0x2c..0x30].copy_from_slice(&32u32.to_be_bytes());
        d[0x98..0x9c].copy_from_slice(b"01om");
        d[1024 + cells_bytes..1024 + cells_bytes + 2]
            .copy_from_slice(&MarkerPaletteEntry::TYPE_WAYPOINT.to_be_bytes());
        d
    }

    #[test]
    fn cli_subcommands_round_trip_synthetic_tfl_gor_workflow() {
        let dir = std::env::temp_dir().join(format!("m2-tag-dump-tfl-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let base_gor = dir.join("base.gor");
        let base_bytes = write_gor(
            "base.gor",
            0,
            None,
            &[
                GorTagEntry::new(
                    "01 land",
                    FourCC(*b".256"),
                    FourCC(*b"01la"),
                    TFL_COLLECTION_VERSION,
                    make_landscape_tag(),
                ),
                GorTagEntry::new(
                    "01 map",
                    FourCC(*b".256"),
                    FourCC(*b"01om"),
                    TFL_COLLECTION_VERSION,
                    make_overhead_tag(),
                ),
                GorTagEntry::new(
                    "01 mesh",
                    FourCC(*b"mesh"),
                    FourCC(*b"01me"),
                    TFL_MESH_VERSION,
                    make_tfl_mesh_tag(),
                ),
                GorTagEntry::new(
                    "old tag",
                    FourCC(*b"stli"),
                    FourCC(*b"drop"),
                    1,
                    b"remove me\r".to_vec(),
                ),
            ],
        )
        .unwrap();
        fs::write(&base_gor, &base_bytes).unwrap();
        let base_s = base_gor.to_str().unwrap();

        let arc = open_archive(base_s).unwrap();
        let m_entry = find_tag_any(&arc, "mesh", "01me").unwrap();
        inspect_tfl_mesh(m_entry, &arc.get_tag_data(m_entry).unwrap()).unwrap();

        let export_dir = dir.join("exported");
        export_tfl_landscape(
            base_s,
            "01la",
            Some(export_dir.to_str().unwrap()),
            None,
            None,
            Some("01me"),
            None,
        )
        .unwrap();
        assert!(export_dir.join("albedo.png").is_file());
        assert!(export_dir.join("shadow.png").is_file());
        assert!(export_dir.join("shaded.png").is_file());
        assert!(export_dir.join("heights.bin").is_file());
        assert!(export_dir.join("info.json").is_file());

        let out_land = dir.join("patched_land.bin");
        import_tfl_landscape(
            base_s,
            "01la",
            export_dir.join("albedo.png").to_str().unwrap(),
            export_dir.join("shadow.png").to_str().unwrap(),
            out_land.to_str().unwrap(),
            256,
            None,
            None,
            std::slice::from_ref(&base_s.to_string()),
            &["01la".to_string()],
        )
        .unwrap();

        let oh_png = dir.join("overhead.png");
        let out_oh = dir.join("patched_oh.bin");
        export_tfl_overhead(base_s, "01om", oh_png.to_str().unwrap()).unwrap();
        import_tfl_overhead(
            base_s,
            "01om",
            oh_png.to_str().unwrap(),
            out_oh.to_str().unwrap(),
        )
        .unwrap();

        let water_png = dir.join("water_mask.png");
        let mut mask_img = GrayImage::new(256, 256);
        for y in 64..128 {
            for x in 64..128 {
                mask_img.put_pixel(x, y, image::Luma([255]));
            }
        }
        mask_img.save(&water_png).unwrap();

        let out_mesh = dir.join("patched_mesh.bin");
        patch_tfl_mesh_cmd(
            base_s,
            "01me",
            out_mesh.to_str().unwrap(),
            Some(export_dir.join("heights.bin").to_str().unwrap()),
            false,
            None,
            true,
            Some(water_png.to_str().unwrap()),
            Some(0),
            Some("01tx"),
            &["amb1:6.5:6.5".to_string()],
        )
        .unwrap();

        let out_mesh_json = dir.join("patched_mesh_json.bin");
        patch_tfl_mesh_cmd(
            base_s,
            "01me",
            out_mesh_json.to_str().unwrap(),
            None,
            false,
            Some(export_dir.join("heights.json").to_str().unwrap()),
            true,
            None,
            None,
            None,
            &[],
        )
        .unwrap();
        assert!(out_mesh_json.is_file());

        let narration_utf8 = dir.join("narration.txt");
        fs::write(&narration_utf8, "Journal entry\nSecond paragraph").unwrap();

        let out_gor = dir.join("packed.gor");
        pack_gor_cmd(
            Some(base_s),
            Some("packed_plugin.gor"),
            &[
                format!(".256:01la:01 land:4:{}", out_land.display()),
                format!(".256:01om:01 map:4:{}", out_oh.display()),
                format!("mesh:01me:01 mesh:7:{}", out_mesh.display()),
            ],
            &[format!("01tx:01 journal:{}", narration_utf8.display())],
            &["stli:drop".to_string()],
            None,
            None,
            out_gor.to_str().unwrap(),
        )
        .unwrap();

        let packed_arc = open_archive(out_gor.to_str().unwrap()).unwrap();
        assert_eq!(packed_arc.tag_count(), 4);
        assert!(find_tag_any(&packed_arc, "stli", "drop").is_none());
        let mesh_e = find_tag_any(&packed_arc, "mesh", "01me").unwrap();
        let reparsed_mesh = TflMesh::from_bytes(&packed_arc.get_tag_data(mesh_e).unwrap()).unwrap();
        assert_eq!(reparsed_mesh.markers.len(), 1);
        assert_eq!(reparsed_mesh.cell_at(5, 5).unwrap().byte_5, 0x00);

        let _ = fs::remove_dir_all(&dir);
    }
}
