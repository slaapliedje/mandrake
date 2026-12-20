use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use mandrake_common::FourCC;
use mandrake_tag::m3::{
    M3AmsoTag, M3EditableProjectileGroupTag, M3MediTag, M3MeshTag, M3SceneryTag, M3TextTag,
    SkmdTag, build_m3_entry_tags_from_tags, m3_crc32, m3_crc32_update,
};
use mandrake_tag::{
    MarkerPaletteEntry, MonolithTag, SBMonoHeader, SBTagHeader, TagArchive, encode_c_string,
    write_monolith,
};

use crate::catalog::enumerate_mp_maps;
use crate::discovery::{collect_m3_base_files, open_lazy_layered};
use crate::error::{M3InM2Error, Result};
use crate::manifest::{M3M2_MANIFEST_TAG_GROUP, M3M2_MANIFEST_TAG_ID, M3M2Manifest};
use crate::virtual_plugin::{
    PATCH_SCHEMA_V, STOCK_MAPSET_NAME, compute_mp_content_crc, derive_virtual_checksum,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReport {
    pub out_path: PathBuf,
    pub mesh_count: usize,
    pub tag_count: usize,
    pub output_bytes: u64,
    pub stock_mp_content_crc: u32,
    pub virtual_checksum: u32,
}

fn push_opt(set: &mut BTreeSet<(FourCC, FourCC)>, group: &[u8; 4], id: Option<FourCC>) {
    if let Some(id) = id
        && id.0 != [0; 4]
        && id.0 != [0xff; 4]
    {
        set.insert((FourCC(*group), id));
    }
}

fn tag_data(archive: &TagArchive, group: &[u8; 4], id: FourCC) -> Option<Vec<u8>> {
    let entry = archive.find_tag_by_id(FourCC(*group), id)?;
    archive.get_tag_data(entry).ok()
}

fn collect_amso(archive: &TagArchive, amso_id: FourCC, set: &mut BTreeSet<(FourCC, FourCC)>) {
    set.insert((FourCC(*b"amso"), amso_id));
    if let Some(raw) = tag_data(archive, b"amso", amso_id)
        && let Ok(amso) = M3AmsoTag::from_bytes(&raw)
    {
        for soun in amso.sound_tags.into_iter().flatten() {
            push_opt(set, b"soun", Some(soun));
        }
    }
}

fn collect_skmd(archive: &TagArchive, skmd_id: FourCC, set: &mut BTreeSet<(FourCC, FourCC)>) {
    if !set.insert((FourCC(*b"skmd"), skmd_id)) {
        return;
    }
    let Some(raw) = tag_data(archive, b"skmd", skmd_id) else {
        return;
    };
    let Ok(skmd) = SkmdTag::from_bytes(&raw) else {
        return;
    };
    push_opt(set, b"skan", skmd.skan_tag);
    for part in &skmd.parts {
        push_opt(set, b"txst", part.texture_stack);
        for bone in &part.bones {
            push_opt(set, b"loli", bone.loli_tag);
            if let Some(attached) = bone.skmd_tag {
                collect_skmd(archive, attached, set);
            }
        }
    }
}

fn collect_scenery(archive: &TagArchive, scen_id: FourCC, set: &mut BTreeSet<(FourCC, FourCC)>) {
    if !set.insert((FourCC(*b"scen"), scen_id)) {
        return;
    }
    let Some(raw) = tag_data(archive, b"scen", scen_id) else {
        return;
    };
    let Ok(scen) = M3SceneryTag::from_bytes(&raw) else {
        return;
    };
    push_opt(set, b"obje", scen.object_tag);
    if let Some(skmd_id) = scen.intact_skmd {
        collect_skmd(archive, skmd_id, set);
    }
    if let Some(skmd_id) = scen.destroyed_skmd {
        collect_skmd(archive, skmd_id, set);
    }
}

fn collect_mp_tags(archive: &TagArchive, mesh_ids: &[FourCC]) -> BTreeSet<(FourCC, FourCC)> {
    let mut needed: BTreeSet<(FourCC, FourCC)> = BTreeSet::new();

    for &mesh_id in mesh_ids {
        let Some(raw) = tag_data(archive, b"mesh", mesh_id) else {
            continue;
        };
        needed.insert((FourCC(*b"mesh"), mesh_id));
        let Ok(m3_mesh) = M3MeshTag::from_bytes(&raw) else {
            continue;
        };
        let h = &m3_mesh.header;
        push_opt(&mut needed, b"txst", h.terrain_txst);
        push_opt(&mut needed, b"txst", h.detail_txst);
        push_opt(&mut needed, b"glli", h.global_lighting_tag);
        push_opt(&mut needed, b"stli", h.string_list_tag);
        push_opt(&mut needed, b".256", h.overhead_map_tag);
        push_opt(&mut needed, b".256", h.map_art_tag);
        push_opt(&mut needed, b".256", h.level_picture_256);
        push_opt(&mut needed, b"wind", h.wind_tag);

        if let Some(medi_id) = h.media_tag {
            needed.insert((FourCC(*b"medi"), medi_id));
            if let Some(medi_raw) = tag_data(archive, b"medi", medi_id)
                && let Ok(medi) = M3MediTag::from_bytes(&medi_raw)
            {
                push_opt(&mut needed, b"txst", medi.texture_stack);
                for prgr_id in medi.projectile_groups.into_iter().flatten() {
                    if prgr_id.0 == [0; 4] || prgr_id.0 == [0xff; 4] {
                        continue;
                    }
                    if !needed.insert((FourCC(*b"prgr"), prgr_id)) {
                        continue;
                    }
                    if let Some(prgr_raw) = tag_data(archive, b"prgr", prgr_id)
                        && let Ok(prgr) = M3EditableProjectileGroupTag::from_bytes(&prgr_raw)
                    {
                        for part in prgr.parts.iter().take(prgr.part_count()) {
                            push_opt(&mut needed, b"proj", part.projectile_tag);
                        }
                    }
                }
            }
        }

        if let Some(amso_id) = h.ambient_sound_tag {
            collect_amso(archive, amso_id, &mut needed);
        }

        for pal in &m3_mesh.mesh.palettes {
            if pal.tag_id.0 == [0; 4] || pal.tag_id.0 == [0xff; 4] {
                continue;
            }
            match pal.marker_type {
                MarkerPaletteEntry::TYPE_SCENERY => {
                    collect_scenery(archive, pal.tag_id, &mut needed);
                }
                MarkerPaletteEntry::TYPE_SOUND => {
                    collect_amso(archive, pal.tag_id, &mut needed);
                }
                _ => {}
            }
        }
    }

    needed
}

pub fn import_m3_mp_assets(source_dir: &Path, out_path: &Path) -> Result<ImportReport> {
    let base_files = collect_m3_base_files(source_dir);
    if base_files.is_empty() {
        return Err(M3InM2Error::AssetNotFound(format!(
            "no Myth III base archives found in {}",
            source_dir.display()
        )));
    }
    let archive = open_lazy_layered(&base_files)?;
    let mp_maps = enumerate_mp_maps(&archive);
    if mp_maps.is_empty() {
        return Err(M3InM2Error::ImportError(format!(
            "no Myth III multiplayer maps found in {}",
            source_dir.display()
        )));
    }

    let mesh_ids: Vec<FourCC> = mp_maps.iter().map(|m| m.id).collect();
    let stock_mp_content_crc = compute_mp_content_crc(&archive, &mesh_ids);
    let virtual_checksum = derive_virtual_checksum(PATCH_SCHEMA_V, stock_mp_content_crc);

    let needed = collect_mp_tags(&archive, &mesh_ids);
    let mut tags: Vec<MonolithTag> = Vec::with_capacity(needed.len() + 1);
    for (group, id) in needed {
        let Some(entry) = archive.find_tag_by_id(group, id) else {
            continue;
        };
        let data = archive.get_tag_data(entry)?;
        tags.push(MonolithTag {
            header: entry.header.clone(),
            data,
        });
    }

    let manifest = M3M2Manifest {
        schema: PATCH_SCHEMA_V,
        native_m2_units: false,
        native_m2_unit_meshes: Vec::new(),
        requires_m3_base: false,
        redistributable: false,
        name: Some(STOCK_MAPSET_NAME.to_owned()),
    };
    let manifest_bytes = M3TextTag {
        text: manifest.to_toml(),
    }
    .to_bytes();
    tags.push(MonolithTag {
        header: SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: encode_c_string("m3m2 manifest"),
            tag_type: M3M2_MANIFEST_TAG_GROUP,
            tag_id: M3M2_MANIFEST_TAG_ID,
            tag_data_offset: 0,
            tag_data_size: manifest_bytes.len() as i32,
            user_data: 0,
            version: 1,
            destination: 0,
            owner_index: 0,
            signature: SBTagHeader::SIGNATURE,
        },
        data: manifest_bytes,
    });

    let entry_tags = build_m3_entry_tags_from_tags(&tags);
    let mut data_crc = 0xffff_ffffu32;
    for tag in &tags {
        data_crc = m3_crc32_update(data_crc, &tag.data);
    }

    let total_size = SBMonoHeader::SIZE
        + entry_tags.len() * mandrake_tag::SBEntryTag::SIZE
        + tags.len() * SBTagHeader::SIZE
        + tags.iter().map(|t| t.data.len()).sum::<usize>();
    let total_size_u32 = u32::try_from(total_size)
        .map_err(|_| M3InM2Error::ImportError(format!("archive too large: {total_size} bytes")))?;

    let mut mono_header = SBMonoHeader {
        r#type: 0,
        version: PATCH_SCHEMA_V as u16,
        name: encode_c_string(STOCK_MAPSET_NAME),
        description: encode_c_string("local Myth III MP base (non-redistributable)"),
        entry_tag_count: entry_tags.len() as u16,
        tag_list_count: tags.len() as u16,
        checksum: data_crc.to_be_bytes(),
        flags: 0,
        size: total_size_u32,
        header_checksum: [0; 4],
        padding: [0; 4],
        signature: SBMonoHeader::SIG_DNG2,
    };
    let mut hdr_buf = Vec::with_capacity(SBMonoHeader::SIZE);
    mono_header.write(&mut hdr_buf)?;
    mono_header.header_checksum = m3_crc32(&hdr_buf).to_be_bytes();
    let final_bytes = write_monolith(&mono_header, &entry_tags, &tags)?;

    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(out_path, &final_bytes)?;

    tracing::info!(
        "Imported {} Myth III MP maps ({} tags, {} bytes) into {}",
        mesh_ids.len(),
        tags.len(),
        final_bytes.len(),
        out_path.display()
    );

    Ok(ImportReport {
        out_path: out_path.to_path_buf(),
        mesh_count: mesh_ids.len(),
        tag_count: tags.len(),
        output_bytes: final_bytes.len() as u64,
        stock_mp_content_crc,
        virtual_checksum,
    })
}
