use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};

use mandrake_common::{FourCC, M2Error};

use crate::TagArchive;
use crate::archive_writer::{MonolithTag, checked_monolith_layout, write_monolith};
pub use crate::crc::{myth_crc32 as m3_crc32, myth_crc32_update as m3_crc32_update};
use crate::header::{SBEntryTag, SBMonoHeader, SBTagHeader};
use crate::m3::defs::{
    M3_MARKER_TYPE_LOCAL_PROJ_GROUP, M3_MARKER_TYPE_PROJECTILE, M3MeshHeader, M3MeshTag,
};
use crate::m3::grsp::GrspTag;
use crate::m3::skan::SkanTag;
use crate::m3::skmd::SkmdTag;
use crate::m3::spri::SpriTag;
use crate::map_action::MeshMapActions;
use crate::mesh::MarkerPaletteEntry;
use crate::parse::{be_u32, optional_fourcc};
use crate::projectile::ProjectileGroupDefinition;
use crate::stli::StringListTag;
use crate::tag_files::TYPE_PLUGIN;

fn encode_mac_roman_fixed<const N: usize>(s: &str) -> [u8; N] {
    let mut arr = [0u8; N];
    let encoded = mandrake_common::mac_roman::encode(s);
    let len = encoded.len().min(N.saturating_sub(1));
    arr[..len].copy_from_slice(&encoded[..len]);
    arr
}

pub fn make_m3_entry_tag(
    tag_id: FourCC,
    team_count: i32,
    internal_name: &str,
    display_name: &str,
) -> SBEntryTag {
    let mut reserved1 = [0u8; 12];
    reserved1[0..4].copy_from_slice(&team_count.to_be_bytes());

    let encoded = mandrake_common::mac_roman::encode(display_name);
    let mut printed = [0u8; 64];
    let copy_len = encoded.len().min(63);
    printed[..copy_len].copy_from_slice(&encoded[..copy_len]);
    let mut disp = [0u8; 32];
    let mut desc = [0u8; 32];
    disp.copy_from_slice(&printed[..32]);
    desc.copy_from_slice(&printed[32..64]);

    SBEntryTag {
        tag_id,
        reserved1,
        internal_name: encode_mac_roman_fixed(internal_name),
        display_name: disp,
        description: desc,
    }
}

pub fn build_m3_entry_tags_from_tags(tags: &[MonolithTag]) -> Vec<SBEntryTag> {
    let mut entries = Vec::new();
    for tag in tags {
        if tag.header.tag_type != FourCC(*b"mesh") {
            continue;
        }
        let Ok(hdr) = M3MeshHeader::from_bytes(&tag.data) else {
            continue;
        };
        let internal_name = tag.header.name_as_str().into_owned();
        let display_name = hdr
            .string_list_tag
            .and_then(|stli_id| {
                tags.iter()
                    .find(|t| t.header.tag_type == FourCC(*b"stli") && t.header.tag_id == stli_id)
            })
            .and_then(|stli_tag| StringListTag::from_bytes(&stli_tag.data).ok())
            .and_then(|stli| stli.get(0).map(ToOwned::to_owned))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| internal_name.clone());

        entries.push(make_m3_entry_tag(
            tag.header.tag_id,
            hdr.starting_locations,
            &internal_name,
            &display_name,
        ));
    }
    entries
}

pub fn write_loose_m3_tag(header: &SBTagHeader, payload: &[u8]) -> Result<Vec<u8>, M2Error> {
    let size = i32::try_from(payload.len()).map_err(|_| {
        M2Error::TagParse(format!(
            "loose tag payload size {} exceeds i32",
            payload.len()
        ))
    })?;
    let total_len = SBTagHeader::SIZE
        .checked_add(payload.len())
        .ok_or_else(|| M2Error::TagParse("loose tag size overflow".into()))?;
    let mut out = Vec::with_capacity(total_len);
    SBTagHeader {
        tag_data_offset: SBTagHeader::SIZE as i32,
        tag_data_size: size,
        signature: SBTagHeader::SIGNATURE,
        ..header.clone()
    }
    .write(&mut out)?;
    out.extend_from_slice(payload);
    Ok(out)
}

fn clean_local_component(s: &str) -> Option<String> {
    let cleaned: String = s
        .chars()
        .filter(|&c| !c.is_control() && c != '/' && c != '\\' && c != ':')
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed.chars().all(|c| c == '.') {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn sanitize_local_component(s: &str, fallback: &str, raw_id: [u8; 4]) -> String {
    clean_local_component(s)
        .or_else(|| clean_local_component(fallback))
        .unwrap_or_else(|| {
            format!(
                "{:02x}{:02x}{:02x}{:02x}",
                raw_id[0], raw_id[1], raw_id[2], raw_id[3]
            )
        })
}

pub fn save_loose_m3_tag(
    game_dir: &Path,
    header: &SBTagHeader,
    payload: &[u8],
) -> Result<PathBuf, M2Error> {
    let group_str = String::from_utf8_lossy(&header.tag_type.0);
    let group_dir_name = sanitize_local_component(&group_str, "unkn", header.tag_type.0);
    let tag_id_fallback = String::from_utf8_lossy(&header.tag_id.0);
    let file_name =
        sanitize_local_component(&header.name_as_str(), &tag_id_fallback, header.tag_id.0);

    let dir = game_dir.join("local").join(group_dir_name);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(file_name);
    let bytes = write_loose_m3_tag(header, payload)?;
    std::fs::write(&path, bytes)?;
    Ok(path)
}

pub fn build_m3_plugin(
    name: &str,
    url: &str,
    tags: &[MonolithTag],
    entry_tags: &[SBEntryTag],
) -> Result<Vec<u8>, M2Error> {
    let entry_tag_count = u16::try_from(entry_tags.len())
        .map_err(|_| M2Error::TagParse(format!("too many entry tags: {}", entry_tags.len())))?;
    let tag_list_count = u16::try_from(tags.len())
        .map_err(|_| M2Error::TagParse(format!("too many tags: {}", tags.len())))?;

    let (_, total_size) = checked_monolith_layout(
        entry_tags.len(),
        tags.len(),
        tags.iter().map(|t| t.data.len()),
    )?;

    let mut data_crc = 0xffff_ffffu32;
    for tag in tags {
        data_crc = m3_crc32_update(data_crc, &tag.data);
    }

    let mut mono_header = SBMonoHeader {
        r#type: TYPE_PLUGIN,
        version: 0,
        name: encode_mac_roman_fixed(name),
        description: encode_mac_roman_fixed(url),
        entry_tag_count,
        tag_list_count,
        checksum: data_crc.to_be_bytes(),
        flags: 0,
        size: total_size,
        header_checksum: [0; 4],
        padding: [0; 4],
        signature: SBMonoHeader::SIG_DNG2,
    };

    let mut header_buf = Vec::with_capacity(SBMonoHeader::SIZE);
    mono_header.write(&mut header_buf)?;
    mono_header.header_checksum = m3_crc32(&header_buf).to_be_bytes();

    write_monolith(&mono_header, entry_tags, tags)
}

fn push_opt(out: &mut Vec<(FourCC, FourCC)>, group: &[u8; 4], id: Option<FourCC>) {
    if let Some(id) = id {
        out.push((FourCC(*group), id));
    }
}

fn push_fourcc_at(out: &mut Vec<(FourCC, FourCC)>, data: &[u8], offset: usize, group: &[u8; 4]) {
    push_opt(out, group, optional_fourcc(data, offset));
}

fn push_first_present(
    archive: &TagArchive,
    out: &mut Vec<(FourCC, FourCC)>,
    id: Option<FourCC>,
    candidates: &[&[u8; 4]],
) {
    let Some(id) = id else {
        return;
    };
    for &group in candidates {
        let g = FourCC(*group);
        if archive.find_tag_by_id(g, id).is_some() {
            out.push((g, id));
            return;
        }
    }
}

fn direct_m3_dependencies(
    archive: &TagArchive,
    group: FourCC,
    id: FourCC,
    data: &[u8],
) -> Vec<(FourCC, FourCC)> {
    let mut deps = Vec::new();
    match &group.0 {
        b"mesh" => {
            if let Ok(mesh) = M3MeshTag::from_bytes(data) {
                let h = &mesh.header;
                push_opt(&mut deps, b"txst", h.terrain_txst);
                push_opt(&mut deps, b"medi", h.media_tag);
                push_opt(&mut deps, b"glli", h.global_lighting_tag);
                push_fourcc_at(&mut deps, data, 0x48, b"conn");
                push_opt(&mut deps, b"part", h.weather_tag);
                push_opt(&mut deps, b"amso", h.ambient_sound_tag);
                push_opt(&mut deps, b"stli", h.string_list_tag);
                push_fourcc_at(&mut deps, data, 0x90, b".256");
                push_opt(&mut deps, b".256", h.overhead_map_tag);
                push_opt(&mut deps, b".256", h.map_art_tag);
                push_opt(&mut deps, b"text", h.journal_text_tag);
                push_opt(&mut deps, b"wind", h.wind_tag);
                push_fourcc_at(&mut deps, data, 0xfc, b"stli");
                push_fourcc_at(&mut deps, data, 0x100, b"soun");
                push_fourcc_at(&mut deps, data, 0x104, b"amso");
                push_fourcc_at(&mut deps, data, 0x108, b"amso");
                push_opt(&mut deps, b"stli", h.hints_stli);
                push_opt(&mut deps, b"txst", h.detail_txst);
                push_fourcc_at(&mut deps, data, 0x208, b"txst");
                push_opt(&mut deps, b"grsp", h.ground_sprites_tag);
                push_opt(&mut deps, b".256", h.level_picture_256);
                push_fourcc_at(&mut deps, data, 0x214, b"txst");
                push_opt(&mut deps, b"jpeg", h.victory_jpeg);
                push_opt(&mut deps, b"jpeg", h.defeat_jpeg);
                push_opt(&mut deps, b"text", h.victory_text);
                push_opt(&mut deps, b"text", h.defeat_text);

                for palette in &mesh.mesh.palettes {
                    let target_group = match palette.marker_type {
                        MarkerPaletteEntry::TYPE_SCENERY => Some(b"scen"),
                        MarkerPaletteEntry::TYPE_UNIT => Some(b"unit"),
                        MarkerPaletteEntry::TYPE_SOUND => Some(b"amso"),
                        M3_MARKER_TYPE_PROJECTILE => Some(b"proj"),
                        M3_MARKER_TYPE_LOCAL_PROJ_GROUP => Some(b"lpgr"),
                        _ => None,
                    };
                    if let Some(g) = target_group {
                        let raw = u32::from_be_bytes(palette.tag_id.0);
                        if raw != 0 && raw != u32::MAX {
                            deps.push((FourCC(*g), palette.tag_id));
                        }
                    }
                }
            }
            if let Ok(actions) = MeshMapActions::from_mesh_bytes(data) {
                for action in &actions.actions {
                    for param in &action.parameters {
                        let target_group = match param.kind {
                            9 => Some(b"prgr"),
                            10 => Some(b"stli"),
                            11 => Some(b"soun"),
                            12 => Some(b"proj"),
                            22 => Some(b"scen"),
                            _ => None,
                        };
                        if let Some(g) = target_group {
                            for &v in &param.values {
                                let raw = v as u32;
                                if raw != 0 && raw != u32::MAX {
                                    deps.push((FourCC(*g), FourCC(raw.to_be_bytes())));
                                }
                            }
                        }
                    }
                }
            }
        }
        b"medi" => {
            if data.len() >= 0x68 {
                push_fourcc_at(&mut deps, data, 0x04, b"txst");
                for i in 0..16 {
                    push_fourcc_at(&mut deps, data, 0x18 + i * 4, b"prgr");
                }
                push_fourcc_at(&mut deps, data, 0x64, b"lpgr");
            }
        }
        b"grsp" => {
            if let Ok(grsp) = GrspTag::from_bytes(data) {
                for slot in &grsp.slots {
                    push_first_present(
                        archive,
                        &mut deps,
                        slot.sprite_or_model_tag,
                        &[b"spri", b"skmd"],
                    );
                }
            }
        }
        b"amso" => {
            if data.len() >= 0x24 {
                for i in 0..6 {
                    push_fourcc_at(&mut deps, data, 0x0c + i * 4, b"soun");
                }
            }
        }
        b"part" => {
            if data.len() >= 0x5c {
                push_fourcc_at(&mut deps, data, 0x04, b"spri");
                push_fourcc_at(&mut deps, data, 0x54, b"amso");
                push_fourcc_at(&mut deps, data, 0x58, b"lpgr");
            }
        }
        b"spri" => {
            if let Ok(spri) = SpriTag::from_bytes(data) {
                for layer in &spri.layers {
                    push_opt(&mut deps, b"txst", layer.texture_stack);
                }
            }
        }
        b"unit" => {
            if data.len() >= 128 {
                push_fourcc_at(&mut deps, data, 0x00, b"mons");
                for i in 0..4 {
                    push_fourcc_at(&mut deps, data, 0x08 + i * 24, b"txst");
                }
            }
        }
        b"mons" => {
            if data.len() >= 0x220 {
                push_first_present(
                    archive,
                    &mut deps,
                    optional_fourcc(data, 0x04),
                    &[b"skmd", b".256"],
                );
                push_fourcc_at(&mut deps, data, 0x84, b"obje");
                for i in 0..4 {
                    push_fourcc_at(&mut deps, data, 0x90 + i * 0x40, b"proj");
                }
                for offset in [0x194, 0x1a0, 0x1a4, 0x1e4, 0x1e8, 0x204, 0x210] {
                    push_fourcc_at(&mut deps, data, offset, b"prgr");
                }
                for offset in [0x1a8, 0x1ac, 0x1b0, 0x20c] {
                    push_fourcc_at(&mut deps, data, offset, b"stli");
                }
                for i in 0..10 {
                    push_fourcc_at(&mut deps, data, 0x1bc + i * 4, b"soun");
                }
                push_fourcc_at(&mut deps, data, 0x1ec, b"proj");
                push_fourcc_at(&mut deps, data, 0x208, b"lpgr");
                push_fourcc_at(&mut deps, data, 0x21c, b".256");
                if data.len() >= 0x22c {
                    push_first_present(
                        archive,
                        &mut deps,
                        optional_fourcc(data, 0x228),
                        &[b"txst", b"spri", b".256"],
                    );
                }
            }
        }
        b"scen" => {
            if data.len() >= 128 {
                push_first_present(
                    archive,
                    &mut deps,
                    optional_fourcc(data, 0x04),
                    &[b"skmd", b"core"],
                );
                push_fourcc_at(&mut deps, data, 0x08, b"obje");
                push_fourcc_at(&mut deps, data, 0x0c, b"proj");
                for i in 0..4 {
                    push_fourcc_at(&mut deps, data, 0x18 + i * 4, b"prgr");
                }
                for i in 0..3 {
                    push_fourcc_at(&mut deps, data, 0x38 + i * 4, b"skmd");
                }
            }
        }
        b"proj" => {
            if data.len() >= 256 {
                let flags = be_u32(data, 0).unwrap_or(0);
                push_first_present(
                    archive,
                    &mut deps,
                    optional_fourcc(data, 0x04),
                    &[b"skmd", b"spri", b"core"],
                );
                push_fourcc_at(&mut deps, data, 0x10, b"prgr");
                let contrail_group = if (flags & 0x0010_0000) != 0 {
                    b"spri"
                } else {
                    b"proj"
                };
                push_fourcc_at(&mut deps, data, 0x14, contrail_group);
                push_fourcc_at(&mut deps, data, 0x1c, b"obje");
                push_fourcc_at(&mut deps, data, 0x34, b"ligh");
                for i in 0..3 {
                    push_fourcc_at(&mut deps, data, 0x3c + i * 4, b"soun");
                }
                push_fourcc_at(&mut deps, data, 0x5c, b"proj");
                push_fourcc_at(&mut deps, data, 0x60, b"prgr");
                push_fourcc_at(&mut deps, data, 0x64, b"txst");
                push_fourcc_at(&mut deps, data, 0x78, b"arti");
                push_fourcc_at(&mut deps, data, 0x7c, b"prgr");
                push_fourcc_at(&mut deps, data, 0x80, b"txst");
                push_fourcc_at(&mut deps, data, 0x88, b"lpgr");
            }
        }
        b"prgr" => {
            if data.len() >= 0x14 {
                push_fourcc_at(&mut deps, data, 0x08, b"meef");
                push_fourcc_at(&mut deps, data, 0x0c, b"soun");
                push_fourcc_at(&mut deps, data, 0x10, b"lpgr");
            }
            if let Ok(prgr) = ProjectileGroupDefinition::from_bytes(id, data) {
                for part in &prgr.parts {
                    push_opt(&mut deps, b"proj", part.projectile);
                    push_opt(&mut deps, b"proj", part.projectile_18);
                }
            }
        }
        b"lpgr" => {
            if data.len() >= 0x58 {
                push_first_present(
                    archive,
                    &mut deps,
                    optional_fourcc(data, 0x04),
                    &[b"skmd", b"spri", b"core"],
                );
                push_fourcc_at(&mut deps, data, 0x08, b"phys");
                push_fourcc_at(&mut deps, data, 0x50, b"lpgr");
                push_fourcc_at(&mut deps, data, 0x54, b"loli");
            }
        }
        b"skmd" => {
            if let Ok(skmd) = SkmdTag::from_bytes(data) {
                push_opt(&mut deps, b"skan", skmd.skan_tag);
                for part in &skmd.parts {
                    push_opt(&mut deps, b"txst", part.texture_stack);
                    for bone in &part.bones {
                        push_opt(&mut deps, b"skmd", bone.skmd_tag);
                        push_opt(&mut deps, b"loli", bone.loli_tag);
                        push_opt(&mut deps, b"lpgr", bone.lpgr_tag);
                    }
                }
            }
        }
        b"skan" => {
            if let Ok(skan) = SkanTag::from_bytes(data) {
                for anim in &skan.animations {
                    for frame in &anim.frames {
                        let action = frame.header_words[2];
                        if action == u16::MAX {
                            continue;
                        }
                        let kind = (action >> 12) & 0x0f;
                        let target_group = match kind {
                            1 => Some(b"soun"),
                            2 => Some(b"skmd"),
                            3 => Some(b"loli"),
                            4 => Some(b"lpgr"),
                            6 => Some(b"proj"),
                            _ => None,
                        };
                        if let Some(g) = target_group {
                            let hi = frame.header_words[4].to_be_bytes();
                            let lo = frame.header_words[5].to_be_bytes();
                            let fcc = [hi[0], hi[1], lo[0], lo[1]];
                            let raw = u32::from_be_bytes(fcc);
                            if raw != 0 && raw != u32::MAX {
                                deps.push((FourCC(*g), FourCC(fcc)));
                            }
                        }
                    }
                }
            }
        }
        b"soun" if data.len() >= 0x20 => {
            push_fourcc_at(&mut deps, data, 0x1c, b"stli");
        }
        _ => {}
    }
    deps
}

pub fn collect_m3_dependencies(
    archive: &TagArchive,
    roots: &[(FourCC, FourCC)],
) -> Vec<(FourCC, FourCC)> {
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    let mut result = Vec::new();

    for &(group, id) in roots {
        if archive.find_tag_by_id(group, id).is_some() && visited.insert((group, id)) {
            queue.push_back((group, id));
        }
    }

    while let Some((group, id)) = queue.pop_front() {
        result.push((group, id));
        let Some(entry) = archive.find_tag_by_id(group, id) else {
            continue;
        };
        let Ok(data) = archive.get_tag_data(entry) else {
            continue;
        };
        for (dep_group, dep_id) in direct_m3_dependencies(archive, group, id, &data) {
            if archive.find_tag_by_id(dep_group, dep_id).is_some()
                && visited.insert((dep_group, dep_id))
            {
                queue.push_back((dep_group, dep_id));
            }
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::header::encode_c_string;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "mandrake_m3_writer_{label}_{}_{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn header_with(group: [u8; 4], id: [u8; 4], name: &str) -> SBTagHeader {
        SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: encode_c_string(name),
            tag_type: FourCC::new(group),
            tag_id: FourCC::new(id),
            tag_data_offset: 0,
            tag_data_size: 0,
            user_data: 0,
            version: 1,
            destination: 0,
            owner_index: 0,
            signature: SBTagHeader::SIGNATURE,
        }
    }

    #[test]
    fn save_loose_m3_tag_sanitizes_traversal_colons_controls_and_fallback() {
        let tmp = TempDir::new("sanitize");
        let local_root = tmp.0.join("local");

        let cases = [
            (*b"text", *b"../a", ""),
            (*b"text", *b"../.", ".."),
            (*b"text", *b"C:ab", "../"),
            (*b"text", *b"\0/\\:", ":/\\\x07\x1f"),
            (*b"../x", *b"t001", "C:evil\r\n\x07/sub\\name"),
            (*b"C:\\a", *b"t002", "normal"),
            (*b"../\0", *b"t003", "..."),
            (*b".256", *b"c001", "valid_256"),
        ];

        for (group, id, name) in cases {
            let hdr = header_with(group, id, name);
            let saved = save_loose_m3_tag(&tmp.0, &hdr, b"abc").expect("save loose tag");
            assert!(
                saved.is_file(),
                "saved path must exist: {}",
                saved.display()
            );
            let rel = saved
                .strip_prefix(&local_root)
                .expect("saved path must remain strictly inside <game_dir>/local");
            let comps: Vec<_> = rel.components().collect();
            assert_eq!(comps.len(), 2, "must be local/<group>/<file>, got {rel:?}");
            for comp in &comps {
                let s = comp.as_os_str().to_string_lossy();
                assert!(!s.is_empty());
                assert!(!s.chars().all(|c| c == '.'));
                assert!(!s.contains('/'));
                assert!(!s.contains('\\'));
                assert!(!s.contains(':'));
                assert!(!s.chars().any(char::is_control));
            }
        }

        let dot256 = local_root.join(".256").join("valid_256");
        assert!(dot256.is_file(), ".256 group folder must be preserved");
        assert!(
            local_root.join("text").join("2e2e2f2e").is_file(),
            "dots-only fallback must use hex tag id"
        );
    }

    #[test]
    fn direct_m3_dependencies_includes_prgr_primary_projectile_and_mons_ammo_icon() {
        let mut prgr = crate::m3::M3EditableProjectileGroupTag::default();
        let part = crate::m3::M3EditableProjectileGroupPart {
            projectile_tag: Some(FourCC(*b"p001")),
            alt_projectile_tag: Some(FourCC(*b"p018")),
            ..Default::default()
        };
        prgr.parts.push(part);
        let prgr_bytes = prgr.to_bytes();

        let mons = crate::m3::M3EditableMonsterTag {
            ammo_icon_tag: Some(FourCC(*b"ico1")),
            ..Default::default()
        };
        let mons_bytes = mons.to_bytes();

        let tags = vec![
            MonolithTag {
                header: header_with(*b"prgr", *b"pg01", "pg"),
                data: prgr_bytes,
            },
            MonolithTag {
                header: header_with(*b"proj", *b"p001", "p001"),
                data: vec![0u8; 256],
            },
            MonolithTag {
                header: header_with(*b"proj", *b"p018", "p018"),
                data: vec![0u8; 256],
            },
            MonolithTag {
                header: header_with(*b"mons", *b"mn01", "mn"),
                data: mons_bytes,
            },
            MonolithTag {
                header: header_with(*b"txst", *b"ico1", "ico1"),
                data: vec![0u8; 8],
            },
        ];
        let plugin = build_m3_plugin("dep_test", "", &tags, &[]).expect("build plugin");

        let archive = TagArchive::from_bytes(plugin).expect("parse archive");

        let prgr_deps = collect_m3_dependencies(&archive, &[(FourCC(*b"prgr"), FourCC(*b"pg01"))]);
        assert!(
            prgr_deps.contains(&(FourCC(*b"proj"), FourCC(*b"p001"))),
            "missing primary prgr part projectile at 0x00: {prgr_deps:?}"
        );
        assert!(
            prgr_deps.contains(&(FourCC(*b"proj"), FourCC(*b"p018"))),
            "missing alt prgr part projectile at 0x18: {prgr_deps:?}"
        );

        let mons_deps = collect_m3_dependencies(&archive, &[(FourCC(*b"mons"), FourCC(*b"mn01"))]);
        assert!(
            mons_deps.contains(&(FourCC(*b"txst"), FourCC(*b"ico1"))),
            "missing mons ammo icon at 0x228: {mons_deps:?}"
        );
    }
}
