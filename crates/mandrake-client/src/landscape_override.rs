use mandrake_common::FourCC;
use mandrake_tag::collection::TerrainTexture;
use mandrake_tag::header::SBTagHeader;
use mandrake_tag::{LandscapeShading, TagArchive};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use tracing::warn;

pub(crate) const MAX_LANDSCAPE_SIDECAR_BYTES: u64 = 32 * 1024 * 1024;
pub(crate) const EMBEDDED_PRESET_TAG_NAME: &str = "mandrake.preset.toml";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LandscapeSource {
    Tag(FourCC),
    File {
        base_dir: Option<PathBuf>,
        rel_path: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PresetOrigin<'a> {
    Filesystem(Option<&'a Path>),
    EmbeddedTag,
}

pub(crate) fn parse_landscape_tag_fourcc(s: &str) -> Result<FourCC, String> {
    let enc = mandrake_common::mac_roman::encode(s);
    if s.chars().count() == 4
        && enc.len() == 4
        && mandrake_common::mac_roman::decode(&enc) == s
        && !s.trim().is_empty()
        && !enc.iter().any(u8::is_ascii_control)
    {
        Ok(FourCC([enc[0], enc[1], enc[2], enc[3]]))
    } else {
        Err("`landscape_tag` must be a 4-character non-whitespace Mac Roman tag ID".to_owned())
    }
}

fn is_windows_reserved_device(stem: &str) -> bool {
    if stem.eq_ignore_ascii_case("CON")
        || stem.eq_ignore_ascii_case("PRN")
        || stem.eq_ignore_ascii_case("AUX")
        || stem.eq_ignore_ascii_case("NUL")
    {
        return true;
    }
    let bytes = stem.as_bytes();
    if bytes.len() == 4 && matches!(bytes[3], b'1'..=b'9') {
        let prefix = &stem[..3];
        if prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT") {
            return true;
        }
    }
    false
}

pub(crate) fn validate_landscape_rel_path(s: &str) -> Result<(), String> {
    if s.is_empty() {
        return Err("`landscape_file` must be a non-empty relative path".to_owned());
    }
    if s.trim() != s || s.starts_with(char::is_whitespace) || s.ends_with(char::is_whitespace) {
        return Err("`landscape_file` must not have leading or trailing whitespace".to_owned());
    }
    if s.bytes().any(|b| b <= 0x1f || b == 0x7f) {
        return Err("`landscape_file` must not contain control characters".to_owned());
    }
    if s.contains('\\') || s.contains(':') || s.starts_with('/') {
        return Err(
            "`landscape_file` must be a relative `/` path without `\\`, `:`, or leading `/`"
                .to_owned(),
        );
    }
    for seg in s.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(
                "`landscape_file` must not contain empty, `.`, or `..` path segments".to_owned(),
            );
        }
        let stem = seg.split('.').next().unwrap_or(seg).trim();
        if is_windows_reserved_device(stem) {
            return Err(format!(
                "`landscape_file` segment `{seg}` uses a reserved Windows device name"
            ));
        }
    }
    Ok(())
}

pub(crate) fn neutral_rgb16([r, g, b]: [u16; 3]) -> [u16; 3] {
    let l = ((30 * u32::from(r) + 59 * u32::from(g) + 11 * u32::from(b) + 50) / 100)
        .min(u32::from(u16::MAX)) as u16;
    [l, l, l]
}

pub(crate) fn neutralize_landscape_shading(shading: &mut LandscapeShading) {
    shading.dark_color = neutral_rgb16(shading.dark_color);
    shading.light_color = neutral_rgb16(shading.light_color);
}

pub(crate) fn extract_dot256_payload(bytes: &[u8]) -> &[u8] {
    if bytes.len() >= SBTagHeader::SIZE {
        let mut cursor = Cursor::new(&bytes[..SBTagHeader::SIZE]);
        if let Ok(header) = SBTagHeader::read(&mut cursor)
            && header.signature == SBTagHeader::SIGNATURE
            && header.tag_type == FourCC(*b".256")
        {
            let start = usize::try_from(header.tag_data_offset)
                .ok()
                .filter(|&off| off >= SBTagHeader::SIZE && off <= bytes.len())
                .unwrap_or(SBTagHeader::SIZE);
            let slice = &bytes[start..];
            if let Ok(sz) = usize::try_from(header.tag_data_size)
                && sz > 0
                && sz <= slice.len()
            {
                return &slice[..sz];
            }
            return slice;
        }
    }
    bytes
}

pub(crate) fn decode_landscape_dot256(
    bytes: &[u8],
    submesh_w: u16,
    submesh_h: u16,
) -> Result<(TerrainTexture, &[u8]), String> {
    let payload = extract_dot256_payload(bytes);
    let expected_sections = 2usize
        .checked_mul(usize::from(submesh_w))
        .and_then(|v| v.checked_mul(usize::from(submesh_h)))
        .filter(|&n| n > 0)
        .ok_or_else(|| format!("invalid mesh submesh dimensions {submesh_w}x{submesh_h}"))?;
    if payload.len() < TerrainTexture::HDR + 1024 {
        return Err(format!(
            ".256 payload too small ({} bytes, expected >= {})",
            payload.len(),
            TerrainTexture::HDR + 1024
        ));
    }
    let sections = i32::from_be_bytes([payload[96], payload[97], payload[98], payload[99]]);
    if sections < 0 || sections as usize != expected_sections {
        return Err(format!(
            "landscape .256 has {sections} section(s), expected {expected_sections} for {submesh_w}x{submesh_h} submeshes"
        ));
    }
    let sec_off = usize::try_from(i32::from_be_bytes([
        payload[100],
        payload[101],
        payload[102],
        payload[103],
    ]))
    .map_err(|_| "invalid section offset in .256".to_owned())?;
    let st_pos = TerrainTexture::HDR
        .checked_add(sec_off)
        .ok_or_else(|| "section table offset overflow in .256".to_owned())?;
    let st_end = expected_sections
        .checked_mul(TerrainTexture::SECSZ)
        .and_then(|sz| st_pos.checked_add(sz))
        .ok_or_else(|| "section table size overflow in .256".to_owned())?;
    if st_end > payload.len() {
        return Err("landscape .256 section table is truncated".to_owned());
    }
    for i in 0..expected_sections {
        let e_pos = st_pos + i * TerrainTexture::SECSZ;
        let rel_off = u32::from_be_bytes([
            payload[e_pos + 64],
            payload[e_pos + 65],
            payload[e_pos + 66],
            payload[e_pos + 67],
        ]) as usize;
        let end = TerrainTexture::HDR
            .checked_add(rel_off)
            .and_then(|p| p.checked_add(TerrainTexture::TEXHDR))
            .and_then(|p| p.checked_add(256 * 256))
            .ok_or_else(|| format!(".256 section {i} pixel offset overflow"))?;
        if end > payload.len() {
            return Err(format!(
                "landscape .256 section {i} pixel data is truncated"
            ));
        }
    }
    let tex = TerrainTexture::from_dot256(payload, u32::from(submesh_w), u32::from(submesh_h))
        .map_err(|e| e.to_string())?;
    Ok((tex, payload))
}

pub(crate) fn load_landscape_sidecar_bytes(
    base_dir: Option<&Path>,
    rel_path: &str,
) -> Result<Vec<u8>, String> {
    validate_landscape_rel_path(rel_path)?;
    let Some(base_dir) = base_dir else {
        return Err("no preset base directory available for `landscape_file`".to_owned());
    };

    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::io::Read;
        let canonical_base = std::fs::canonicalize(base_dir).map_err(|e| {
            format!(
                "cannot canonicalize preset directory {}: {e}",
                base_dir.display()
            )
        })?;
        let candidate = base_dir.join(rel_path);
        let canonical_target = std::fs::canonicalize(&candidate).map_err(|e| {
            format!(
                "cannot resolve landscape sidecar {}: {e}",
                candidate.display()
            )
        })?;
        if !canonical_target.starts_with(&canonical_base) {
            return Err(format!(
                "landscape_file `{rel_path}` escapes preset directory {}",
                canonical_base.display()
            ));
        }
        let file = std::fs::File::open(&canonical_target).map_err(|e| {
            format!(
                "cannot open landscape sidecar {}: {e}",
                canonical_target.display()
            )
        })?;
        let meta = file.metadata().map_err(|e| {
            format!(
                "cannot stat landscape sidecar {}: {e}",
                canonical_target.display()
            )
        })?;
        if !meta.is_file() {
            return Err(format!(
                "landscape sidecar {} is not a regular file",
                canonical_target.display()
            ));
        }
        if meta.len() > MAX_LANDSCAPE_SIDECAR_BYTES {
            return Err(format!(
                "landscape sidecar `{rel_path}` exceeds maximum size of {MAX_LANDSCAPE_SIDECAR_BYTES} bytes ({} bytes)",
                meta.len()
            ));
        }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        file.take(MAX_LANDSCAPE_SIDECAR_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| {
                format!(
                    "cannot read landscape sidecar {}: {e}",
                    canonical_target.display()
                )
            })?;
        if bytes.len() as u64 > MAX_LANDSCAPE_SIDECAR_BYTES {
            return Err(format!(
                "landscape sidecar `{rel_path}` exceeds maximum size of {MAX_LANDSCAPE_SIDECAR_BYTES} bytes"
            ));
        }
        Ok(bytes)
    }

    #[cfg(target_arch = "wasm32")]
    {
        use std::io::Read;
        let candidate = base_dir.join(rel_path);
        let key = candidate.to_string_lossy();
        let vfs = mandrake_common::game_vfs();
        if !vfs.is_file(&key) {
            return Err(format!(
                "landscape_file `{rel_path}` is not available in browser VFS"
            ));
        }
        let reader = vfs
            .open_reader(&key)
            .map_err(|e| format!("cannot open `{rel_path}` in VFS: {e}"))?;
        let mut bytes = Vec::new();
        reader
            .take(MAX_LANDSCAPE_SIDECAR_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("cannot read `{rel_path}` in VFS: {e}"))?;
        if bytes.len() as u64 > MAX_LANDSCAPE_SIDECAR_BYTES {
            return Err(format!(
                "landscape sidecar `{rel_path}` exceeds maximum size of {MAX_LANDSCAPE_SIDECAR_BYTES} bytes"
            ));
        }
        Ok(bytes)
    }
}

pub(crate) fn load_landscape_source_bytes(
    source: &LandscapeSource,
    archives: &[&TagArchive],
) -> Result<Vec<u8>, String> {
    match source {
        LandscapeSource::Tag(tag_id) => {
            let dot256 = FourCC(*b".256");
            for archive in archives {
                if let Some(entry) = archive.find_tag_by_id(dot256, *tag_id) {
                    return archive
                        .get_tag_data(entry)
                        .map_err(|e| format!("cannot read .256 tag `{tag_id}`: {e}"));
                }
            }
            Err(format!(
                ".256 tag `{tag_id}` not found in enhancement packs or active archives"
            ))
        }
        LandscapeSource::File { base_dir, rel_path } => {
            load_landscape_sidecar_bytes(base_dir.as_deref(), rel_path)
        }
    }
}

pub(crate) struct ResolvedLandscape {
    pub(crate) texture: Option<TerrainTexture>,
    pub(crate) water_color_texture: Option<TerrainTexture>,
    pub(crate) water_swapped: bool,
    pub(crate) swapped_payload: Option<Vec<u8>>,
}

pub(crate) fn resolve_effective_landscape(
    mesh_label: &str,
    submesh_w: u16,
    submesh_h: u16,
    stock_texture: Option<TerrainTexture>,
    water_override: Option<&LandscapeSource>,
    lighting_override: Option<&LandscapeSource>,
    archives: &[&TagArchive],
) -> ResolvedLandscape {
    if let Some(source) = water_override {
        match load_landscape_source_bytes(source, archives) {
            Ok(raw) => match decode_landscape_dot256(&raw, submesh_w, submesh_h) {
                Ok((tex, payload_slice)) => {
                    let payload = payload_slice.to_vec();
                    let water_color_texture =
                        stock_texture.filter(|s| (s.width, s.height) == (tex.width, tex.height));
                    return ResolvedLandscape {
                        texture: Some(tex),
                        water_color_texture,
                        water_swapped: true,
                        swapped_payload: Some(payload),
                    };
                }
                Err(err) => {
                    warn!(
                        "Water landscape override for mesh '{}' failed ({err}); falling back",
                        mesh_label
                    );
                }
            },
            Err(err) => {
                warn!(
                    "Water landscape override for mesh '{}' failed ({err}); falling back",
                    mesh_label
                );
            }
        }
    }

    if let Some(source) = lighting_override {
        match load_landscape_source_bytes(source, archives) {
            Ok(raw) => match decode_landscape_dot256(&raw, submesh_w, submesh_h) {
                Ok((tex, payload_slice)) => {
                    let payload = payload_slice.to_vec();
                    return ResolvedLandscape {
                        texture: Some(tex),
                        water_color_texture: None,
                        water_swapped: false,
                        swapped_payload: Some(payload),
                    };
                }
                Err(err) => {
                    warn!(
                        "Lighting landscape override for mesh '{}' failed ({err}); falling back to stock landscape",
                        mesh_label
                    );
                }
            },
            Err(err) => {
                warn!(
                    "Lighting landscape override for mesh '{}' failed ({err}); falling back to stock landscape",
                    mesh_label
                );
            }
        }
    }

    ResolvedLandscape {
        texture: stock_texture,
        water_color_texture: None,
        water_swapped: false,
        swapped_payload: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_tag::archive_writer::{MonolithTag, write_monolith};
    use mandrake_tag::header::{SBMonoHeader, encode_c_string};
    use mandrake_tag::mesh::MeshFog;
    use mandrake_view::landscape::LandscapeTexels;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn unique_tmp(label: &str) -> PathBuf {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "mandrake_landscape_override_{label}_{}_{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn make_synthetic_landscape_dot256(submesh_w: u16, submesh_h: u16, rgb: [u8; 3]) -> Vec<u8> {
        let hdr = 320usize;
        let clut_pos = 0x160usize;
        let clut_size = 256 * 8;
        let bref_rel = 32 + clut_size;
        let bref_pos = hdr + bref_rel;
        let bref_count = 2 * usize::from(submesh_w) * usize::from(submesh_h);
        let bref_size = bref_count * 128;
        let sec_hdr = 52usize;
        let sec_pixels = 256 * 256;
        let sec_stride = sec_hdr + sec_pixels;
        let first_sec_rel = bref_rel + bref_size;
        let total = hdr + first_sec_rel + bref_count * sec_stride;

        let mut data = vec![0u8; total];
        data[0x06..0x08].copy_from_slice(&1i16.to_be_bytes());
        data[0x40..0x44].copy_from_slice(&1u32.to_be_bytes());
        data[0x44..0x48].copy_from_slice(&0u32.to_be_bytes());
        data[hdr..hdr + 4].copy_from_slice(&256u32.to_be_bytes());
        data[0x60..0x64].copy_from_slice(&(bref_count as i32).to_be_bytes());
        data[0x64..0x68].copy_from_slice(&(bref_rel as i32).to_be_bytes());

        let c16 = |v: u8| (u16::from(v) << 8) | u16::from(v);
        for i in 1..256 {
            let o = clut_pos + i * 8;
            data[o..o + 2].copy_from_slice(&c16(rgb[0]).to_be_bytes());
            data[o + 2..o + 4].copy_from_slice(&c16(rgb[1]).to_be_bytes());
            data[o + 4..o + 6].copy_from_slice(&c16(rgb[2]).to_be_bytes());
        }

        for idx in 0..bref_count {
            let sec_rel = first_sec_rel + idx * sec_stride;
            let bref = bref_pos + idx * 128;
            data[bref + 64..bref + 68].copy_from_slice(&(sec_rel as u32).to_be_bytes());
            data[bref + 68..bref + 72].copy_from_slice(&(sec_stride as u32).to_be_bytes());
            let bmp = hdr + sec_rel;
            data[bmp..bmp + 2].copy_from_slice(&256i16.to_be_bytes());
            data[bmp + 2..bmp + 4].copy_from_slice(&256i16.to_be_bytes());
            data[bmp + 4..bmp + 6].copy_from_slice(&256i16.to_be_bytes());
            let fill = if idx < bref_count / 2 { 1u8 } else { 220u8 };
            data[bmp + sec_hdr..bmp + sec_stride].fill(fill);
        }
        data
    }

    fn wrap_loose_dot256_tag(id: [u8; 4], payload: &[u8]) -> Vec<u8> {
        let header = SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: encode_c_string("swapped landscape"),
            tag_type: FourCC(*b".256"),
            tag_id: FourCC(id),
            tag_data_offset: SBTagHeader::SIZE as i32,
            tag_data_size: payload.len() as i32,
            user_data: 0,
            version: 1,
            destination: 0,
            owner_index: 0,
            signature: SBTagHeader::SIGNATURE,
        };
        let mut out = Vec::with_capacity(SBTagHeader::SIZE + payload.len());
        header.write(&mut out).unwrap();
        out.extend_from_slice(payload);
        out
    }

    fn build_dot256_archive(tags: &[([u8; 4], Vec<u8>)]) -> TagArchive {
        let mono = SBMonoHeader {
            r#type: 6,
            version: 1,
            name: encode_c_string("Test Pack"),
            description: [0; 64],
            entry_tag_count: 0,
            tag_list_count: 0,
            checksum: [1, 2, 3, 4],
            flags: 0,
            size: 0,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: SBMonoHeader::SIG_MTH2,
        };
        let mono_tags: Vec<MonolithTag> = tags
            .iter()
            .map(|(id, data)| MonolithTag {
                header: SBTagHeader {
                    identifier: 0,
                    flags: 0,
                    tag_type_idx: 0,
                    name: encode_c_string("landscape"),
                    tag_type: FourCC(*b".256"),
                    tag_id: FourCC(*id),
                    tag_data_offset: 0,
                    tag_data_size: data.len() as i32,
                    user_data: 0,
                    version: 1,
                    destination: 0,
                    owner_index: 0,
                    signature: SBTagHeader::SIGNATURE,
                },
                data: data.clone(),
            })
            .collect();
        let bytes = write_monolith(&mono, &[], &mono_tags).unwrap();
        TagArchive::from_bytes(bytes).unwrap()
    }

    #[test]
    fn landscape_tag_fourcc_accepts_ascii_and_mac_roman_and_rejects_invalid() {
        assert_eq!(parse_landscape_tag_fourcc("01tf"), Ok(FourCC(*b"01tf")));
        let mac = FourCC([b'g', b'h', 0xbf, b'l']);
        let mac_str = mandrake_common::mac_roman::decode(&mac.0);
        assert_eq!(parse_landscape_tag_fourcc(&mac_str), Ok(mac));

        for bad in ["", "abc", "abcde", "    ", "\t   ", "ab\x07c", "a🦀bc"] {
            assert!(
                parse_landscape_tag_fourcc(bad).is_err(),
                "expected `{bad:?}` to fail FourCC validation"
            );
        }
    }

    #[test]
    fn landscape_rel_path_validates_segments_separators_and_windows_devices() {
        for good in [
            "riverbed.256",
            "colormaps/01tf_unpainted.256",
            "a/b/c/land.raw.256",
            "cone.256",
            "com10.256",
        ] {
            assert_eq!(validate_landscape_rel_path(good), Ok(()), "{good}");
        }

        for bad in [
            "",
            " riverbed.256",
            "riverbed.256 ",
            "/abs/riverbed.256",
            "sub\\riverbed.256",
            "C:/riverbed.256",
            "sub:stream.256",
            "../escape.256",
            "sub/../escape.256",
            "./here.256",
            "sub/./here.256",
            "sub//empty.256",
            "sub/\x00bad.256",
            "sub/\x7fbad.256",
            "CON",
            "con.256",
            "sub/PRN.raw",
            "aux.256",
            "NUL.txt",
            "sub/com1.256",
            "sub/LPT9.256",
        ] {
            assert!(
                validate_landscape_rel_path(bad).is_err(),
                "expected `{bad:?}` to be rejected"
            );
        }
    }

    #[test]
    fn neutral_landscape_shading_desaturates_colors_and_preserves_weights_and_fog() {
        assert_eq!(neutral_rgb16([0, 0, 0]), [0, 0, 0]);
        assert_eq!(neutral_rgb16([65535, 65535, 65535]), [65535, 65535, 65535]);
        assert_eq!(neutral_rgb16([12000, 18000, 42000]), [18840, 18840, 18840]);

        let fog = MeshFog {
            color: [1000, 2000, 3000],
            density_bits: 0.025f32.to_bits(),
        };
        let mut shading = LandscapeShading {
            dark_weight: 96,
            light_weight: 300,
            dark_color: [8000, 12000, 38000],
            light_color: [44000, 50000, 62000],
            transition: 0x0000_c000,
            fog,
        };
        let darkness_before = crate::fire_fx::baked_map_darkness(&shading);
        neutralize_landscape_shading(&mut shading);

        assert_eq!(shading.dark_color[0], shading.dark_color[1]);
        assert_eq!(shading.dark_color[1], shading.dark_color[2]);
        assert_eq!(shading.light_color[0], shading.light_color[1]);
        assert_eq!(shading.light_color[1], shading.light_color[2]);
        assert!(shading.dark_color[0] < shading.light_color[0]);
        assert_eq!(shading.dark_weight, 96);
        assert_eq!(shading.light_weight, 300);
        assert_eq!(shading.transition, 0x0000_c000);
        assert_eq!(shading.fog, fog);
        let darkness_after = crate::fire_fx::baked_map_darkness(&shading);
        assert!(
            (darkness_before - darkness_after).abs() < 0.05,
            "baked darkness contrast should stay consistent: before={darkness_before}, after={darkness_after}"
        );
    }

    #[test]
    fn sidecar_loader_accepts_raw_and_loose_dot256_and_blocks_escapes_and_dimension_mismatch() {
        let root = unique_tmp("sidecar-load");
        let preset_dir = root.join("presets");
        let sub_dir = preset_dir.join("colormaps");
        let outside_dir = root.join("outside");
        std::fs::create_dir_all(&sub_dir).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();

        let raw_payload = make_synthetic_landscape_dot256(1, 1, [120, 140, 90]);
        let loose_bytes = wrap_loose_dot256_tag(*b"swp1", &raw_payload);
        std::fs::write(sub_dir.join("raw.256"), &raw_payload).unwrap();
        std::fs::write(sub_dir.join("loose.256"), &loose_bytes).unwrap();
        std::fs::write(outside_dir.join("secret.256"), &raw_payload).unwrap();

        let loaded_raw =
            load_landscape_sidecar_bytes(Some(&preset_dir), "colormaps/raw.256").unwrap();
        let loaded_loose =
            load_landscape_sidecar_bytes(Some(&preset_dir), "colormaps/loose.256").unwrap();
        let (tex_raw, _) = decode_landscape_dot256(&loaded_raw, 1, 1).unwrap();
        let (tex_loose, extracted) = decode_landscape_dot256(&loaded_loose, 1, 1).unwrap();
        assert_eq!(extracted, raw_payload.as_slice());
        assert_eq!((tex_raw.width, tex_raw.height), (256, 256));
        assert_eq!(tex_raw.palette16, tex_loose.palette16);
        assert_eq!(tex_raw.color_index, tex_loose.color_index);
        assert_eq!(tex_raw.shadow_map, tex_loose.shadow_map);

        assert!(
            decode_landscape_dot256(&loaded_raw, 2, 1).is_err(),
            "1x1 submesh .256 must fail decoding for 2x1 mesh"
        );
        assert!(
            load_landscape_sidecar_bytes(Some(&preset_dir), "colormaps").is_err(),
            "directory must be rejected as non-regular file"
        );
        assert!(
            load_landscape_sidecar_bytes(None, "colormaps/raw.256").is_err(),
            "missing base_dir must be rejected"
        );

        #[cfg(unix)]
        {
            let link_path = sub_dir.join("escape_link.256");
            std::os::unix::fs::symlink(outside_dir.join("secret.256"), &link_path).unwrap();
            let err = load_landscape_sidecar_bytes(Some(&preset_dir), "colormaps/escape_link.256")
                .expect_err("symlink outside preset_dir must be rejected");
            assert!(err.contains("escapes preset directory"), "got: {err}");
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_effective_landscape_orders_water_then_lighting_then_stock_and_preserves_water_rgba()
    {
        let stock_bytes = make_synthetic_landscape_dot256(1, 1, [20, 70, 210]);
        let water_bytes = make_synthetic_landscape_dot256(1, 1, [160, 140, 100]);
        let light_bytes = make_synthetic_landscape_dot256(1, 1, [80, 190, 90]);
        let wrong_dim_bytes = make_synthetic_landscape_dot256(2, 1, [250, 10, 10]);

        let stock_tex = TerrainTexture::from_dot256(&stock_bytes, 1, 1).unwrap();
        let pack = build_dot256_archive(&[
            (*b"wat1", water_bytes),
            (*b"lit1", light_bytes),
            (*b"bad2", wrong_dim_bytes),
        ]);
        let archives = [&pack];

        let water_src = LandscapeSource::Tag(FourCC(*b"wat1"));
        let light_src = LandscapeSource::Tag(FourCC(*b"lit1"));
        let missing_src = LandscapeSource::Tag(FourCC(*b"miss"));
        let mismatch_src = LandscapeSource::Tag(FourCC(*b"bad2"));

        let res_water = resolve_effective_landscape(
            "01tf",
            1,
            1,
            Some(stock_tex.clone()),
            Some(&water_src),
            Some(&light_src),
            &archives,
        );
        assert!(res_water.water_swapped);
        let active_tex = res_water.texture.as_ref().unwrap();
        let preserved_stock = res_water.water_color_texture.as_ref().unwrap();
        assert_eq!(active_tex.palette16[1][0] >> 8, 160);
        assert_eq!(preserved_stock.palette16[1][2] >> 8, 210);

        let shading = LandscapeShading::default();
        let swapped_texels = LandscapeTexels::new(active_tex, &shading);
        let swapped_rgba = swapped_texels.rgba(&[]);
        let water_rgba = crate::myth2_rig::resolve_water_map_rgba(
            Some(preserved_stock),
            None,
            active_tex,
            &swapped_texels,
            &swapped_rgba,
            &shading,
            &[],
        );
        let stock_rgba = LandscapeTexels::new(preserved_stock, &shading).rgba(&[]);
        assert_eq!(water_rgba.as_ref(), stock_rgba.as_slice());
        assert_ne!(water_rgba.as_ref(), swapped_rgba.as_slice());

        let res_fallback_to_light = resolve_effective_landscape(
            "01tf",
            1,
            1,
            Some(stock_tex.clone()),
            Some(&mismatch_src),
            Some(&light_src),
            &archives,
        );
        assert!(!res_fallback_to_light.water_swapped);
        assert!(res_fallback_to_light.water_color_texture.is_none());
        assert_eq!(
            res_fallback_to_light.texture.unwrap().palette16[1][1] >> 8,
            190
        );

        let res_fallback_to_stock = resolve_effective_landscape(
            "01tf",
            1,
            1,
            Some(stock_tex),
            Some(&missing_src),
            Some(&mismatch_src),
            &archives,
        );
        assert!(!res_fallback_to_stock.water_swapped);
        assert!(res_fallback_to_stock.water_color_texture.is_none());
        assert_eq!(
            res_fallback_to_stock.texture.unwrap().palette16[1][2] >> 8,
            210
        );
    }
}
