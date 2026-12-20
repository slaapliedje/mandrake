use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use mandrake_common::FourCC;
use mandrake_tag::tag_files::{
    FOUNDATION_FILES, INTERFACE_800X600, INTERNATIONAL_FILES, REQUIRED_PATCHES, engine_tag_files,
};
use mandrake_tag::{MarkerPaletteEntry, MonolithTag, TagArchive, write_monolith};

use crate::catalog::enumerate_mp_maps;
use crate::error::{M3InM2Error, Result};
use crate::importer::import_m3_mp_assets;
use crate::patch::{M3PatchOptions, patch_m3_mesh_for_m2};
use crate::units::{
    DEFAULT_FALLBACK_UNIT, DIRECT_1_TO_1_MP_UNITS, FOURCC_COLLISION_OVERRIDES, LEGACY_UNIT_ALIASES,
    M3_ONLY_MP_OVERRIDES,
};
use crate::virtual_plugin::COMPACT_BASE_ARCHIVE_NAME;

pub const FOUNDATION_ARCHIVE_NAMES: [&str; 5] = [
    "small install",
    "medium install",
    "large install",
    "international small install",
    "international large install",
];

pub const REQUIRED_DEMO_PLUGIN_NAMES: [&str; 6] = [
    "Patch 1.2",
    "Patch 1.3",
    "Patch 1.4",
    "Patch 1.5",
    "Patch 1.8 Interface",
    INTERFACE_800X600,
];

const EXTRA_CURATED_M2_UNITS: &[[u8; 4]] = &[
    *b"alri", *b"brun", *b"dwmo", *b"fetc", *b"joun", *b"mybi", *b"mybt", *b"mysm", *b"ogre",
    *b"peas", *b"pihu", *b"shad", *b"sorc", *b"soum", *b"spid", *b"trow",
];

const NETGAME_SCENERY_TAGS: &[[u8; 4]] = &[
    *b"neko", *b"nelf", *b"nest", *b"nect", *b"nebo", *b"netf", *b"necb", *b"nesf", *b"nef1",
    *b"nef2", *b"nef3", *b"nef4", *b"nef5", *b"nef6", *b"nef7", *b"nef8", *b"nef9", *b"neb1",
    *b"neb2", *b"neb3", *b"neb4", *b"neb5",
];

const MESH_HEADER_TAG_OFFSETS: &[(usize, [u8; 4])] = &[
    (0x00, *b"coll"),
    (0x00, *b".256"),
    (0x44, *b"ligh"),
    (0x48, *b"conn"),
    (0x50, *b"lpgr"),
    (0x7c, *b"amso"),
    (0x8c, *b"stli"),
    (0x94, *b".256"),
    (0x98, *b".256"),
    (0xe4, *b"wind"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveSupplementStats {
    pub name: String,
    pub demo_tags: usize,
    pub added_tags: usize,
    pub output_bytes: u64,
    pub checksum: [u8; 4],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3DemoPackageReport {
    pub out_dir: PathBuf,
    pub mesh_count: usize,
    pub root_tags_collected: usize,
    pub transitive_tags_collected: usize,
    pub added_tags_total: usize,
    pub archives: Vec<ArchiveSupplementStats>,
    pub copied_plugins: Vec<String>,
    pub m3_base_bytes: u64,
    pub total_tags_bytes: u64,
    pub total_plugins_bytes: u64,
    pub total_bytes: u64,
}

fn opt_fourcc(data: &[u8], offset: usize) -> Option<FourCC> {
    let bytes: [u8; 4] = data.get(offset..offset + 4)?.try_into().ok()?;
    let raw = u32::from_be_bytes(bytes);
    if raw == 0 || raw == u32::MAX {
        return None;
    }
    Some(FourCC::new(bytes))
}

fn be_i16(data: &[u8], offset: usize) -> Option<i16> {
    let bytes: [u8; 2] = data.get(offset..offset + 2)?.try_into().ok()?;
    Some(i16::from_be_bytes(bytes))
}

fn be_i32(data: &[u8], offset: usize) -> Option<i32> {
    let bytes: [u8; 4] = data.get(offset..offset + 4)?.try_into().ok()?;
    Some(i32::from_be_bytes(bytes))
}

fn open_archive(path: &Path) -> Result<TagArchive> {
    let vfs = mandrake_common::game_vfs();
    TagArchive::open_lazy(vfs, &path.to_string_lossy()).map_err(M3InM2Error::from)
}

fn open_merged_m2(dir: &Path) -> Result<TagArchive> {
    let files = engine_tag_files(dir, &[]);
    let vfs = mandrake_common::game_vfs();
    let mut paths = files.paths.iter();
    let first = paths.next().ok_or_else(|| {
        M3InM2Error::AssetNotFound(format!("no Myth II tag files found in {}", dir.display()))
    })?;
    let base = TagArchive::open_lazy(vfs, &first.to_string_lossy())?;
    let mut overrides = Vec::new();
    for path in paths {
        overrides.push(TagArchive::open_lazy(vfs, &path.to_string_lossy())?);
    }
    Ok(base.with_overrides(overrides))
}

fn open_foundation_map(dir: &Path) -> Result<BTreeMap<&'static str, TagArchive>> {
    let tags_dir = dir.join("tags");
    let mut map = BTreeMap::new();
    for name in INTERNATIONAL_FILES.iter().chain(FOUNDATION_FILES.iter()) {
        let path = tags_dir.join(name);
        if !path.is_file() {
            return Err(M3InM2Error::AssetNotFound(format!(
                "missing Myth II foundation archive {}",
                path.display()
            )));
        }
        map.insert(*name, open_archive(&path)?);
    }
    Ok(map)
}

fn enqueue_if_present(
    archive: &TagArchive,
    group: [u8; 4],
    id: Option<FourCC>,
    visited: &mut BTreeSet<(FourCC, FourCC)>,
    queue: &mut VecDeque<(FourCC, FourCC)>,
) {
    let Some(id) = id else {
        return;
    };
    let key = (FourCC(group), id);
    if archive.find_tag_by_id(key.0, key.1).is_some() && visited.insert(key) {
        queue.push_back(key);
    }
}

fn collect_dot256_sequence_sounds(
    collection: &[u8],
    archive: &TagArchive,
    visited: &mut BTreeSet<(FourCC, FourCC)>,
    queue: &mut VecDeque<(FourCC, FourCC)>,
) {
    const COLLECTION_HEADER_SIZE: usize = 320;
    let Some(count_raw) = be_i32(collection, 0x80) else {
        return;
    };
    let Some(refs_raw) = be_i32(collection, 0x84) else {
        return;
    };
    if count_raw <= 0 || refs_raw < 0 {
        return;
    }
    let count = count_raw as usize;
    let refs = refs_raw as usize;
    for i in 0..count {
        let Some(sref) = COLLECTION_HEADER_SIZE
            .checked_add(refs)
            .and_then(|base| base.checked_add(i.checked_mul(128)?))
        else {
            break;
        };
        let Some(rel) = be_i32(collection, sref + 64) else {
            continue;
        };
        if rel < 0 {
            continue;
        }
        let Some(at) = COLLECTION_HEADER_SIZE.checked_add(rel as usize) else {
            continue;
        };
        for off in [0x18usize, 0x1c, 0x20] {
            enqueue_if_present(
                archive,
                *b"soun",
                opt_fourcc(collection, at + off),
                visited,
                queue,
            );
        }
    }
}

fn walk_m2_transitive_deps(
    archive: &TagArchive,
    roots: &BTreeSet<(FourCC, FourCC)>,
) -> BTreeSet<(FourCC, FourCC)> {
    let mut visited: BTreeSet<(FourCC, FourCC)> = BTreeSet::new();
    let mut queue: VecDeque<(FourCC, FourCC)> = VecDeque::new();

    for &(group, id) in roots {
        enqueue_if_present(archive, group.0, Some(id), &mut visited, &mut queue);
    }

    while let Some((group, id)) = queue.pop_front() {
        let Some(entry) = archive.find_tag_by_id(group, id) else {
            continue;
        };
        let Ok(data) = archive.get_tag_data(entry) else {
            continue;
        };
        match &group.0 {
            b"unit" => {
                enqueue_if_present(
                    archive,
                    *b"mons",
                    opt_fourcc(&data, 0x00),
                    &mut visited,
                    &mut queue,
                );
                enqueue_if_present(
                    archive,
                    *b"core",
                    opt_fourcc(&data, 0x04),
                    &mut visited,
                    &mut queue,
                );
            }
            b"mons" => {
                enqueue_if_present(
                    archive,
                    *b".256",
                    opt_fourcc(&data, 0x04),
                    &mut visited,
                    &mut queue,
                );
                enqueue_if_present(
                    archive,
                    *b"obje",
                    opt_fourcc(&data, 0x84),
                    &mut visited,
                    &mut queue,
                );
                let attack_count = be_i16(&data, 0x88).unwrap_or(0).clamp(0, 4) as usize;
                for k in 0..attack_count {
                    enqueue_if_present(
                        archive,
                        *b"proj",
                        opt_fourcc(&data, 0x8c + 0x40 * k + 4),
                        &mut visited,
                        &mut queue,
                    );
                }
                for off in [
                    0x3cusize, 0x194, 0x1a0, 0x1a4, 0x1e4, 0x1e8, 0x204, 0x210, 0x220,
                ] {
                    enqueue_if_present(
                        archive,
                        *b"prgr",
                        opt_fourcc(&data, off),
                        &mut visited,
                        &mut queue,
                    );
                }
                for off in [0x1a8usize, 0x1ac] {
                    enqueue_if_present(
                        archive,
                        *b"stli",
                        opt_fourcc(&data, off),
                        &mut visited,
                        &mut queue,
                    );
                }
                for k in 0..10usize {
                    enqueue_if_present(
                        archive,
                        *b"soun",
                        opt_fourcc(&data, 0x1bc + 4 * k),
                        &mut visited,
                        &mut queue,
                    );
                }
                enqueue_if_present(
                    archive,
                    *b"proj",
                    opt_fourcc(&data, 0x1ec),
                    &mut visited,
                    &mut queue,
                );
                enqueue_if_present(
                    archive,
                    *b"lpgr",
                    opt_fourcc(&data, 0x208),
                    &mut visited,
                    &mut queue,
                );
            }
            b"core" => {
                enqueue_if_present(
                    archive,
                    *b".256",
                    opt_fourcc(&data, 0x00),
                    &mut visited,
                    &mut queue,
                );
            }
            b".256" => {
                collect_dot256_sequence_sounds(&data, archive, &mut visited, &mut queue);
            }
            b"proj" => {
                let coll = opt_fourcc(&data, 0x04);
                enqueue_if_present(archive, *b".256", coll, &mut visited, &mut queue);
                enqueue_if_present(archive, *b"core", coll, &mut visited, &mut queue);
                for off in [0x10usize, 0x60, 0x7c, 0x80] {
                    enqueue_if_present(
                        archive,
                        *b"prgr",
                        opt_fourcc(&data, off),
                        &mut visited,
                        &mut queue,
                    );
                }
                for off in [0x14usize, 0x5c] {
                    enqueue_if_present(
                        archive,
                        *b"proj",
                        opt_fourcc(&data, off),
                        &mut visited,
                        &mut queue,
                    );
                }
                enqueue_if_present(
                    archive,
                    *b"obje",
                    opt_fourcc(&data, 0x1c),
                    &mut visited,
                    &mut queue,
                );
                enqueue_if_present(
                    archive,
                    *b"ligh",
                    opt_fourcc(&data, 0x34),
                    &mut visited,
                    &mut queue,
                );
                for off in [0x3cusize, 0x40] {
                    enqueue_if_present(
                        archive,
                        *b"soun",
                        opt_fourcc(&data, off),
                        &mut visited,
                        &mut queue,
                    );
                }
                enqueue_if_present(
                    archive,
                    *b"arti",
                    opt_fourcc(&data, 0x78),
                    &mut visited,
                    &mut queue,
                );
                enqueue_if_present(
                    archive,
                    *b"lpgr",
                    opt_fourcc(&data, 0x88),
                    &mut visited,
                    &mut queue,
                );
                enqueue_if_present(
                    archive,
                    *b"unit",
                    opt_fourcc(&data, 0x90),
                    &mut visited,
                    &mut queue,
                );
            }
            b"prgr" => {
                enqueue_if_present(
                    archive,
                    *b"meef",
                    opt_fourcc(&data, 0x08),
                    &mut visited,
                    &mut queue,
                );
                enqueue_if_present(
                    archive,
                    *b"soun",
                    opt_fourcc(&data, 0x0c),
                    &mut visited,
                    &mut queue,
                );
                enqueue_if_present(
                    archive,
                    *b"lpgr",
                    opt_fourcc(&data, 0x10),
                    &mut visited,
                    &mut queue,
                );
                let count = be_i16(&data, 0x04).unwrap_or(0).clamp(0, 15) as usize;
                for k in 0..count {
                    let base = 0x20 + 0x20 * k;
                    enqueue_if_present(
                        archive,
                        *b"proj",
                        opt_fourcc(&data, base),
                        &mut visited,
                        &mut queue,
                    );
                    enqueue_if_present(
                        archive,
                        *b"proj",
                        opt_fourcc(&data, base + 0x18),
                        &mut visited,
                        &mut queue,
                    );
                }
            }
            b"arti" => {
                enqueue_if_present(
                    archive,
                    *b"mons",
                    opt_fourcc(&data, 0x04),
                    &mut visited,
                    &mut queue,
                );
                let icon = opt_fourcc(&data, 0x10);
                enqueue_if_present(archive, *b"core", icon, &mut visited, &mut queue);
                enqueue_if_present(archive, *b".256", icon, &mut visited, &mut queue);
                for off in [0x1cusize, 0x20, 0x24, 0x28, 0x58] {
                    enqueue_if_present(
                        archive,
                        *b"proj",
                        opt_fourcc(&data, off),
                        &mut visited,
                        &mut queue,
                    );
                }
                let morph = opt_fourcc(&data, 0x98);
                enqueue_if_present(archive, *b"unit", morph, &mut visited, &mut queue);
                enqueue_if_present(archive, *b"mons", morph, &mut visited, &mut queue);
            }
            b"scen" => {
                let coll = opt_fourcc(&data, 0x04);
                enqueue_if_present(archive, *b"core", coll, &mut visited, &mut queue);
                enqueue_if_present(archive, *b".256", coll, &mut visited, &mut queue);
                enqueue_if_present(
                    archive,
                    *b"obje",
                    opt_fourcc(&data, 0x08),
                    &mut visited,
                    &mut queue,
                );
                enqueue_if_present(
                    archive,
                    *b"proj",
                    opt_fourcc(&data, 0x0c),
                    &mut visited,
                    &mut queue,
                );
                for off in [0x18usize, 0x1c] {
                    enqueue_if_present(
                        archive,
                        *b"prgr",
                        opt_fourcc(&data, off),
                        &mut visited,
                        &mut queue,
                    );
                }
            }
            b"medi" => {
                let coll = opt_fourcc(&data, 0x04);
                enqueue_if_present(archive, *b"core", coll, &mut visited, &mut queue);
                enqueue_if_present(archive, *b".256", coll, &mut visited, &mut queue);
                for k in 0..16usize {
                    enqueue_if_present(
                        archive,
                        *b"prgr",
                        opt_fourcc(&data, 0x18 + 4 * k),
                        &mut visited,
                        &mut queue,
                    );
                }
                enqueue_if_present(
                    archive,
                    *b"lpgr",
                    opt_fourcc(&data, 0x64),
                    &mut visited,
                    &mut queue,
                );
            }
            b"lpgr" => {
                let coll = opt_fourcc(&data, 0x04);
                enqueue_if_present(archive, *b"core", coll, &mut visited, &mut queue);
                enqueue_if_present(archive, *b".256", coll, &mut visited, &mut queue);
                enqueue_if_present(
                    archive,
                    *b"phys",
                    opt_fourcc(&data, 0x08),
                    &mut visited,
                    &mut queue,
                );
            }
            b"ligh" => {
                let coll = opt_fourcc(&data, 0x04);
                enqueue_if_present(archive, *b".256", coll, &mut visited, &mut queue);
                enqueue_if_present(archive, *b"core", coll, &mut visited, &mut queue);
            }
            b"meef" => {
                let coll = opt_fourcc(&data, 0x10);
                enqueue_if_present(archive, *b".256", coll, &mut visited, &mut queue);
                enqueue_if_present(archive, *b"core", coll, &mut visited, &mut queue);
            }
            b"amso" => {
                for k in 0..6usize {
                    enqueue_if_present(
                        archive,
                        *b"soun",
                        opt_fourcc(&data, 0x0c + 4 * k),
                        &mut visited,
                        &mut queue,
                    );
                }
            }
            b"soun" => {
                enqueue_if_present(
                    archive,
                    *b"stli",
                    opt_fourcc(&data, 0x1c),
                    &mut visited,
                    &mut queue,
                );
            }
            b"conn" => {
                let coll = opt_fourcc(&data, 0x04);
                enqueue_if_present(archive, *b"core", coll, &mut visited, &mut queue);
                enqueue_if_present(archive, *b".256", coll, &mut visited, &mut queue);
            }
            b"part" => {
                let coll = opt_fourcc(&data, 0x04);
                enqueue_if_present(archive, *b"core", coll, &mut visited, &mut queue);
                enqueue_if_present(archive, *b".256", coll, &mut visited, &mut queue);
            }
            b"mode" => {
                enqueue_if_present(
                    archive,
                    *b"geom",
                    opt_fourcc(&data, 0x04),
                    &mut visited,
                    &mut queue,
                );
            }
            b"geom" => {
                let tex = opt_fourcc(&data, 0x04);
                enqueue_if_present(archive, *b"core", tex, &mut visited, &mut queue);
                enqueue_if_present(archive, *b".256", tex, &mut visited, &mut queue);
            }
            _ => {}
        }
    }

    visited
}

fn prepare_m3_base_tag(m3_source: &Path, out_m3_tag: &Path) -> Result<u64> {
    if m3_source.is_file() {
        if let Some(parent) = out_m3_tag.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(m3_source, out_m3_tag)?;
        return Ok(fs::metadata(out_m3_tag)?.len());
    }
    if m3_source.is_dir() {
        let existing = m3_source.join(COMPACT_BASE_ARCHIVE_NAME);
        if existing.is_file() && !mandrake_tag::m3::is_m3_data_dir(m3_source) {
            if let Some(parent) = out_m3_tag.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&existing, out_m3_tag)?;
            return Ok(fs::metadata(out_m3_tag)?.len());
        }
        let report = import_m3_mp_assets(m3_source, out_m3_tag)?;
        return Ok(report.output_bytes);
    }
    Err(M3InM2Error::AssetNotFound(format!(
        "Myth III source not found: {}",
        m3_source.display()
    )))
}

fn collect_root_m2_tags(
    full_m2_archive: &TagArchive,
    m3_archive: &TagArchive,
) -> Result<(usize, BTreeSet<(FourCC, FourCC)>)> {
    let mut roots: BTreeSet<(FourCC, FourCC)> = BTreeSet::new();

    roots.insert((FourCC(*b"unit"), DEFAULT_FALLBACK_UNIT));
    for &(_, dst) in FOURCC_COLLISION_OVERRIDES {
        roots.insert((FourCC(*b"unit"), FourCC(dst)));
    }
    for &(_, dst) in M3_ONLY_MP_OVERRIDES {
        roots.insert((FourCC(*b"unit"), FourCC(dst)));
    }
    for &tag in DIRECT_1_TO_1_MP_UNITS {
        roots.insert((FourCC(*b"unit"), FourCC(tag)));
    }
    for &(_, dst) in LEGACY_UNIT_ALIASES {
        roots.insert((FourCC(*b"unit"), FourCC(dst)));
    }
    for &tag in EXTRA_CURATED_M2_UNITS {
        roots.insert((FourCC(*b"unit"), FourCC(tag)));
    }
    for &tag in NETGAME_SCENERY_TAGS {
        roots.insert((FourCC(*b"scen"), FourCC(tag)));
    }
    roots.insert((FourCC(*b"medi"), FourCC(*b"icte")));
    roots.insert((FourCC(*b"medi"), FourCC(*b"wate")));

    let mp_maps = enumerate_mp_maps(m3_archive);
    if mp_maps.is_empty() {
        return Err(M3InM2Error::ImportError(
            "no Myth III multiplayer maps found in M3 base archive".into(),
        ));
    }

    for map_entry in &mp_maps {
        let Some(entry) = m3_archive.find_tag_by_id(FourCC(*b"mesh"), map_entry.id) else {
            continue;
        };
        let raw_mesh = m3_archive.get_tag_data(entry)?;
        let (patched_bytes, patched_mesh, summary) = patch_m3_mesh_for_m2(
            &raw_mesh,
            map_entry.id,
            full_m2_archive,
            m3_archive,
            M3PatchOptions::default(),
        )?;

        if let Some(medi) = summary.mapped_media {
            roots.insert((FourCC(*b"medi"), medi));
        }
        for &(offset, group) in MESH_HEADER_TAG_OFFSETS {
            if let Some(id) = opt_fourcc(&patched_bytes, offset) {
                roots.insert((FourCC(group), id));
            }
        }
        for pal in &patched_mesh.palettes {
            if pal.tag_id.0 == [0; 4] || pal.tag_id.0 == [0xff; 4] {
                continue;
            }
            match pal.marker_type {
                MarkerPaletteEntry::TYPE_UNIT => {
                    roots.insert((FourCC(*b"unit"), pal.tag_id));
                }
                MarkerPaletteEntry::TYPE_SCENERY => {
                    roots.insert((FourCC(*b"scen"), pal.tag_id));
                }
                MarkerPaletteEntry::TYPE_SOUND => {
                    roots.insert((FourCC(*b"amso"), pal.tag_id));
                }
                _ => {}
            }
        }
    }

    roots.retain(|&(g, id)| full_m2_archive.find_tag_by_id(g, id).is_some());
    Ok((mp_maps.len(), roots))
}

fn copy_required_demo_plugins(
    demo_dir: &Path,
    out_plugins_dir: &Path,
) -> Result<(Vec<String>, u64)> {
    fs::create_dir_all(out_plugins_dir)?;
    let src_plugins_dir = demo_dir.join("plugins");
    let mut copied = Vec::new();
    let mut total_bytes = 0u64;

    for name in REQUIRED_PATCHES {
        let src = src_plugins_dir.join(name);
        if !src.is_file() {
            return Err(M3InM2Error::AssetNotFound(format!(
                "missing required Myth II Demo patch {}",
                src.display()
            )));
        }
        let dst = out_plugins_dir.join(name);
        fs::copy(&src, &dst)?;
        total_bytes += fs::metadata(&dst)?.len();
        copied.push(name.to_owned());
    }

    let iface_src = src_plugins_dir.join(INTERFACE_800X600);
    if iface_src.is_file() {
        let dst = out_plugins_dir.join(INTERFACE_800X600);
        fs::copy(&iface_src, &dst)?;
        total_bytes += fs::metadata(&dst)?.len();
        copied.push(INTERFACE_800X600.to_owned());
    }

    Ok((copied, total_bytes))
}

pub fn build_m3_web_demo_data(
    demo_dir: &Path,
    full_m2_dir: &Path,
    m3_source: &Path,
    out_dir: &Path,
) -> Result<M3DemoPackageReport> {
    let out_tags_dir = out_dir.join("myth2").join("tags");
    let out_plugins_dir = out_dir.join("plugins");
    let out_m3_maps_dir = out_dir.join("m3_maps");
    let out_films_dir = out_dir.join("films");
    let out_logs_dir = out_dir.join("logs");

    for dir in [
        &out_tags_dir,
        &out_plugins_dir,
        &out_m3_maps_dir,
        &out_films_dir,
        &out_logs_dir,
    ] {
        fs::create_dir_all(dir)?;
    }

    let out_m3_tag = out_m3_maps_dir.join(COMPACT_BASE_ARCHIVE_NAME);
    let m3_base_bytes = prepare_m3_base_tag(m3_source, &out_m3_tag)?;
    let m3_archive = open_archive(&out_m3_tag)?;

    let demo_foundations = open_foundation_map(demo_dir)?;
    let full_foundations = open_foundation_map(full_m2_dir)?;
    let full_m2_merged = open_merged_m2(full_m2_dir)?;

    let (copied_plugins, total_plugins_bytes) =
        copy_required_demo_plugins(demo_dir, &out_plugins_dir)?;

    let mut demo_existing: HashSet<(FourCC, FourCC)> = HashSet::new();
    for arch in demo_foundations.values() {
        for entry in arch.list_tags() {
            demo_existing.insert((entry.tag_type, entry.tag_id));
        }
    }
    for name in &copied_plugins {
        let patch_arch = open_archive(&out_plugins_dir.join(name))?;
        for entry in patch_arch.list_tags() {
            demo_existing.insert((entry.tag_type, entry.tag_id));
        }
    }

    let (mesh_count, roots) = collect_root_m2_tags(&full_m2_merged, &m3_archive)?;
    let transitive = walk_m2_transitive_deps(&full_m2_merged, &roots);

    let mut missing: Vec<(FourCC, FourCC)> = transitive
        .iter()
        .copied()
        .filter(|key| !demo_existing.contains(key))
        .collect();
    missing.sort_unstable();

    let mut archives_stats = Vec::with_capacity(FOUNDATION_ARCHIVE_NAMES.len());
    let mut added_tags_total = 0usize;
    let mut total_tags_bytes = 0u64;

    for name in FOUNDATION_ARCHIVE_NAMES {
        let demo_arch = &demo_foundations[name];
        let full_arch = &full_foundations[name];
        let demo_path = demo_dir.join("tags").join(name);
        let out_path = out_tags_dir.join(name);

        let to_add: Vec<(FourCC, FourCC)> = missing
            .iter()
            .copied()
            .filter(|&(group, id)| {
                demo_arch.find_tag_by_id(group, id).is_none()
                    && full_arch.find_tag_by_id(group, id).is_some()
            })
            .collect();

        let output_bytes = if to_add.is_empty() {
            fs::copy(&demo_path, &out_path)?;
            fs::metadata(&out_path)?.len()
        } else {
            let mut tags: Vec<MonolithTag> =
                Vec::with_capacity(demo_arch.tag_count() + to_add.len());
            for entry in demo_arch.list_tags() {
                tags.push(MonolithTag {
                    header: entry.header.clone(),
                    data: demo_arch.get_tag_data(entry)?,
                });
            }
            for &(group, id) in &to_add {
                let entry = full_arch
                    .find_tag_by_id(group, id)
                    .expect("filtered to existing tags in full foundation archive");
                tags.push(MonolithTag {
                    header: entry.header.clone(),
                    data: full_arch.get_tag_data(entry)?,
                });
            }
            let bytes = write_monolith(demo_arch.header(), demo_arch.entry_tags(), &tags)?;
            fs::write(&out_path, &bytes)?;
            bytes.len() as u64
        };

        added_tags_total += to_add.len();
        total_tags_bytes += output_bytes;
        archives_stats.push(ArchiveSupplementStats {
            name: name.to_owned(),
            demo_tags: demo_arch.tag_count(),
            added_tags: to_add.len(),
            output_bytes,
            checksum: demo_arch.header().checksum,
        });
    }

    let total_bytes = total_tags_bytes + total_plugins_bytes + m3_base_bytes;
    Ok(M3DemoPackageReport {
        out_dir: out_dir.to_path_buf(),
        mesh_count,
        root_tags_collected: roots.len(),
        transitive_tags_collected: transitive.len(),
        added_tags_total,
        archives: archives_stats,
        copied_plugins,
        m3_base_bytes,
        total_tags_bytes,
        total_plugins_bytes,
        total_bytes,
    })
}
