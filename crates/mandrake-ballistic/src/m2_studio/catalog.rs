use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use mandrake_common::FourCC;
use mandrake_common::desktop::write_replacing;
use mandrake_tag::archive_writer::{MonolithTag, write_monolith};
use mandrake_tag::header::{SBEntryTag, SBMonoHeader, SBTagHeader, decode_c_string};
use mandrake_tag::plugin_catalog::{Myth2PluginInfo, Myth2PluginKind, scan_myth2_plugins};
use mandrake_tag::tag_files::{TYPE_PATCH, TYPE_PLUGIN, engine_tag_files, plugin_name};
use mandrake_tag::{MeshTag, TagArchive, myth_crc32};

use crate::catalog::TagKey;

pub const CORE_M2_GROUPS: &[(&[u8; 4], &str)] = &[
    (b"mesh", "Meshes (Maps)"),
    (b"unit", "Units"),
    (b"mons", "Monsters"),
    (b"proj", "Projectiles"),
    (b"obje", "Objects"),
    (b"scen", "Scenery"),
    (b"ligh", "Lightning"),
    (b"mode", "Models"),
    (b"geom", "Geometries"),
    (b"coll", "Collections Ref"),
    (b"core", "Collections Ref (core)"),
    (b"soun", "Sounds"),
    (b".256", "Collections (.256)"),
    (b"medi", "Media (Water)"),
    (b"stli", "String Lists"),
    (b"prgr", "Projectile Groups"),
    (b"amso", "Ambient Sounds"),
    (b"dmap", "Detail Maps"),
    (b"dtex", "Detail Textures"),
    (b"arti", "Artifacts"),
    (b"form", "Formations"),
    (b"text", "Text"),
];

pub fn group_label(group: FourCC) -> &'static str {
    CORE_M2_GROUPS
        .iter()
        .find(|(code, _)| FourCC(**code) == group)
        .map_or("Other Tags", |(_, label)| *label)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum M2TagOrigin {
    Foundation(String),
    Patch(String),
    Plugin(String),
    Project,
}

impl M2TagOrigin {
    pub fn short_label(&self) -> &str {
        match self {
            Self::Foundation(_) => "Base",
            Self::Patch(_) => "Patch",
            Self::Plugin(_) => "Plugin",
            Self::Project => "Active Plugin",
        }
    }

    pub fn display_label(&self) -> String {
        match self {
            Self::Foundation(n) => format!("Base ({n})"),
            Self::Patch(n) => format!("Patch ({n})"),
            Self::Plugin(n) => format!("Plugin ({n})"),
            Self::Project => "Active Plugin".to_owned(),
        }
    }

    pub fn is_read_only(&self) -> bool {
        !matches!(self, Self::Project)
    }
}

#[derive(Clone, Debug)]
pub struct M2CatalogEntry {
    pub key: TagKey,
    pub name: String,
    pub size: u32,
    pub origin: M2TagOrigin,
    pub header: SBTagHeader,
    layer_index: usize,
    entry_index: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct M2MapEntry {
    pub id: FourCC,
    pub display_name: String,
    pub internal_name: String,
    pub origin_label: String,
    pub is_project_override: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct M2GroupSummary {
    pub group: FourCC,
    pub label: &'static str,
    pub count: usize,
}

struct M2Layer {
    origin: M2TagOrigin,
    archive: TagArchive,
}

pub struct M2Catalog {
    game_dir: PathBuf,
    layers: Vec<M2Layer>,
    installed_plugins: Vec<Myth2PluginInfo>,
    active_plugins: Vec<String>,
    missing_patches: Vec<String>,
    missing_plugins: Vec<String>,
    entries: Vec<M2CatalogEntry>,
    index_by_key: HashMap<TagKey, usize>,
    maps: Vec<M2MapEntry>,
}

impl M2Catalog {
    pub fn open(game_dir: &Path, active_plugins: &[String]) -> Result<Self> {
        let installed_plugins = scan_myth2_plugins(game_dir, None);
        let mut expanded_plugins = expand_plugin_dependencies(active_plugins, &installed_plugins);
        let plugin_refs: Vec<&str> = expanded_plugins.iter().map(String::as_str).collect();
        let files = engine_tag_files(game_dir, &plugin_refs).with_international(game_dir);
        if files.paths.is_empty() {
            anyhow::bail!(
                "No Myth II archives found in {} (expected tags/small install or plugins)",
                game_dir.display()
            );
        }

        let vfs = mandrake_common::game_vfs();
        let mut layers = Vec::with_capacity(files.paths.len());
        for path in &files.paths {
            let arch = TagArchive::open_lazy(vfs, &path.to_string_lossy())
                .with_context(|| format!("Failed to open Myth II archive {}", path.display()))?;
            let origin = classify_layer_origin(path, arch.header());
            layers.push(M2Layer {
                origin,
                archive: arch,
            });
        }

        expanded_plugins.retain(|name| {
            !files
                .missing_plugins
                .iter()
                .any(|m| m.eq_ignore_ascii_case(name))
        });

        let mut catalog = Self {
            game_dir: game_dir.to_path_buf(),
            layers,
            installed_plugins,
            active_plugins: expanded_plugins,
            missing_patches: files.missing_patches,
            missing_plugins: files.missing_plugins,
            entries: Vec::new(),
            index_by_key: HashMap::new(),
            maps: Vec::new(),
        };
        catalog.rebuild_index();
        Ok(catalog)
    }

    pub fn from_archives(game_dir: PathBuf, layers: Vec<(M2TagOrigin, TagArchive)>) -> Self {
        let layers = layers
            .into_iter()
            .map(|(origin, archive)| M2Layer { origin, archive })
            .collect();
        let mut catalog = Self {
            game_dir,
            layers,
            installed_plugins: Vec::new(),
            active_plugins: Vec::new(),
            missing_patches: Vec::new(),
            missing_plugins: Vec::new(),
            entries: Vec::new(),
            index_by_key: HashMap::new(),
            maps: Vec::new(),
        };
        catalog.rebuild_index();
        catalog
    }

    fn rebuild_index(&mut self) {
        self.entries.clear();
        self.index_by_key.clear();

        let mut seen = HashSet::new();
        let mut map_names: HashMap<FourCC, (String, String)> = HashMap::new();

        for (layer_index, layer) in self.layers.iter().enumerate().rev() {
            for sb_entry in layer.archive.entry_tags() {
                map_names.entry(sb_entry.tag_id).or_insert_with(|| {
                    let disp = decode_entry_display_name(sb_entry);
                    let internal = decode_c_string(&sb_entry.internal_name);
                    (disp, internal)
                });
            }
            for (entry_index, tag) in layer.archive.list_tags().iter().enumerate() {
                let key = TagKey::new(tag.tag_type, tag.tag_id);
                if !seen.insert(key) {
                    continue;
                }
                let idx = self.entries.len();
                self.index_by_key.insert(key, idx);
                self.entries.push(M2CatalogEntry {
                    key,
                    name: tag.name.clone(),
                    size: tag.size,
                    origin: layer.origin.clone(),
                    header: tag.header.clone(),
                    layer_index,
                    entry_index,
                });
            }
        }

        self.entries.sort_by(|a, b| {
            a.key
                .group
                .0
                .cmp(&b.key.group.0)
                .then_with(|| {
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase())
                })
                .then_with(|| a.key.id.0.cmp(&b.key.id.0))
        });
        for (idx, entry) in self.entries.iter().enumerate() {
            self.index_by_key.insert(entry.key, idx);
        }

        let mesh_group = FourCC(*b"mesh");
        let mut maps = Vec::new();
        for entry in &self.entries {
            if entry.key.group != mesh_group {
                continue;
            }
            let (display_name, internal_name) = map_names
                .get(&entry.key.id)
                .cloned()
                .filter(|(d, _)| !d.is_empty())
                .unwrap_or_else(|| (entry.name.clone(), entry.name.clone()));
            maps.push(M2MapEntry {
                id: entry.key.id,
                display_name,
                internal_name,
                origin_label: entry.origin.short_label().to_owned(),
                is_project_override: false,
            });
        }
        maps.sort_by(|a, b| {
            a.display_name
                .to_ascii_lowercase()
                .cmp(&b.display_name.to_ascii_lowercase())
                .then_with(|| a.id.0.cmp(&b.id.0))
        });
        self.maps = maps;
    }

    pub fn game_dir(&self) -> &Path {
        &self.game_dir
    }

    pub fn installed_plugins(&self) -> &[Myth2PluginInfo] {
        &self.installed_plugins
    }

    pub fn active_plugins(&self) -> &[String] {
        &self.active_plugins
    }

    pub fn missing_patches(&self) -> &[String] {
        &self.missing_patches
    }

    pub fn missing_plugins(&self) -> &[String] {
        &self.missing_plugins
    }

    pub fn entries(&self) -> &[M2CatalogEntry] {
        &self.entries
    }

    pub fn maps(&self) -> &[M2MapEntry] {
        &self.maps
    }

    pub fn active_plugin_checksums(&self) -> Vec<(String, u32)> {
        let mut out = Vec::new();
        for name in &self.active_plugins {
            if let Some(info) = self.installed_plugins.iter().find(|p| {
                p.file_name.eq_ignore_ascii_case(name) || p.plugin_name.eq_ignore_ascii_case(name)
            }) {
                out.push((info.file_name.clone(), info.checksum));
            }
        }
        out
    }

    pub fn contains(&self, key: TagKey) -> bool {
        self.index_by_key.contains_key(&key)
    }

    pub fn get(&self, key: TagKey) -> Option<&M2CatalogEntry> {
        self.index_by_key
            .get(&key)
            .and_then(|&i| self.entries.get(i))
    }

    pub fn read_tag_data(&self, key: TagKey) -> Result<(SBTagHeader, M2TagOrigin, Vec<u8>)> {
        let entry = self
            .get(key)
            .ok_or_else(|| anyhow!("Myth II tag {key} not found in loaded archives"))?;
        let layer = self
            .layers
            .get(entry.layer_index)
            .ok_or_else(|| anyhow!("Myth II catalog layer {} out of range", entry.layer_index))?;
        let tag_entry = layer
            .archive
            .list_tags()
            .get(entry.entry_index)
            .ok_or_else(|| anyhow!("Myth II tag entry {} out of range", entry.entry_index))?;
        let data = layer
            .archive
            .get_tag_data(tag_entry)
            .with_context(|| format!("Failed reading Myth II tag {key}"))?;
        Ok((entry.header.clone(), entry.origin.clone(), data))
    }

    pub fn read_tag_data_opt(&self, group: &[u8; 4], id: FourCC) -> Option<Vec<u8>> {
        self.read_tag_data(TagKey::new(FourCC(*group), id))
            .ok()
            .map(|(_, _, data)| data)
    }

    pub fn map_name_for(&self, id: FourCC) -> Option<&str> {
        self.maps
            .iter()
            .find(|m| m.id == id)
            .map(|m| m.display_name.as_str())
    }

    pub fn group_summaries(&self) -> Vec<M2GroupSummary> {
        let mut counts: BTreeMap<[u8; 4], usize> = BTreeMap::new();
        for e in &self.entries {
            *counts.entry(e.key.group.0).or_default() += 1;
        }
        let mut out = Vec::new();
        let mut emitted = HashSet::new();
        for &(code, label) in CORE_M2_GROUPS {
            if let Some(count) = counts.get(code).copied() {
                emitted.insert(*code);
                out.push(M2GroupSummary {
                    group: FourCC(*code),
                    label,
                    count,
                });
            }
        }
        for (code, count) in counts {
            if !emitted.contains(&code) {
                out.push(M2GroupSummary {
                    group: FourCC(code),
                    label: "Other",
                    count,
                });
            }
        }
        out
    }

    pub fn merged_entries<'a>(
        &'a self,
        project: &'a M2PluginProject,
    ) -> Vec<(TagKey, String, M2TagOrigin, u32)> {
        let mut merged: BTreeMap<(FourCC, FourCC), (String, M2TagOrigin, u32)> = BTreeMap::new();
        for e in &self.entries {
            merged.insert(
                (e.key.group, e.key.id),
                (e.name.clone(), e.origin.clone(), e.size),
            );
        }
        for tag in &project.tags {
            let key = TagKey::new(tag.header.tag_type, tag.header.tag_id);
            merged.insert(
                (key.group, key.id),
                (
                    tag.header.name_as_str().into_owned(),
                    M2TagOrigin::Project,
                    tag.data.len() as u32,
                ),
            );
        }
        let mut out: Vec<_> = merged
            .into_iter()
            .map(|((group, id), (name, origin, size))| (TagKey::new(group, id), name, origin, size))
            .collect();
        out.sort_by(|a, b| {
            a.0.group
                .0
                .cmp(&b.0.group.0)
                .then_with(|| a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase()))
                .then_with(|| a.0.id.0.cmp(&b.0.id.0))
        });
        out
    }

    pub fn merged_maps(&self, project: &M2PluginProject) -> Vec<M2MapEntry> {
        let mut by_id: HashMap<FourCC, M2MapEntry> =
            self.maps.iter().map(|m| (m.id, m.clone())).collect();
        let entry_names: HashMap<FourCC, (String, String)> = project
            .entry_tags
            .iter()
            .map(|e| {
                (
                    e.tag_id,
                    (
                        decode_entry_display_name(e),
                        decode_c_string(&e.internal_name),
                    ),
                )
            })
            .collect();
        for tag in &project.tags {
            if tag.header.tag_type != FourCC(*b"mesh") {
                continue;
            }
            let id = tag.header.tag_id;
            let header_name = tag.header.name_as_str().into_owned();
            let (disp, internal) = entry_names
                .get(&id)
                .cloned()
                .unwrap_or_else(|| (header_name.clone(), header_name.clone()));
            let display_name = if !disp.is_empty() {
                disp
            } else if !header_name.is_empty() {
                header_name
            } else {
                mandrake_common::mac_roman::decode(&id.0)
            };
            by_id.insert(
                id,
                M2MapEntry {
                    id,
                    display_name,
                    internal_name: internal,
                    origin_label: M2TagOrigin::Project.short_label().to_owned(),
                    is_project_override: true,
                },
            );
        }
        let mut out: Vec<_> = by_id.into_values().collect();
        out.sort_by(|a, b| {
            b.is_project_override
                .cmp(&a.is_project_override)
                .then_with(|| {
                    a.display_name
                        .to_ascii_lowercase()
                        .cmp(&b.display_name.to_ascii_lowercase())
                })
                .then_with(|| a.id.0.cmp(&b.id.0))
        });
        out
    }

    pub fn resolve_tag_data(
        &self,
        project: &M2PluginProject,
        key: TagKey,
    ) -> Result<(SBTagHeader, M2TagOrigin, Vec<u8>)> {
        if let Some(tag) = project.get_tag(key) {
            return Ok((tag.header.clone(), M2TagOrigin::Project, tag.data.clone()));
        }
        self.read_tag_data(key)
    }

    pub fn resolve_tag_bytes_opt(
        &self,
        project: &M2PluginProject,
        group: &[u8; 4],
        id: FourCC,
    ) -> Option<Vec<u8>> {
        self.resolve_tag_data(project, TagKey::new(FourCC(*group), id))
            .ok()
            .map(|(_, _, data)| data)
    }

    pub fn tag_exists(&self, project: &M2PluginProject, group: &[u8; 4], id: FourCC) -> bool {
        let key = TagKey::new(FourCC(*group), id);
        project.contains(key) || self.contains(key)
    }

    pub fn build_effective_archive(&self, project: &M2PluginProject) -> Result<TagArchive> {
        let mut by_key: BTreeMap<(FourCC, FourCC), MonolithTag> = BTreeMap::new();
        for layer in &self.layers {
            for tag_entry in layer.archive.list_tags() {
                if let Ok(data) = layer.archive.get_tag_data(tag_entry) {
                    by_key.insert(
                        (tag_entry.tag_type, tag_entry.tag_id),
                        MonolithTag {
                            header: tag_entry.header.clone(),
                            data,
                        },
                    );
                }
            }
        }
        for tag in &project.tags {
            by_key.insert((tag.header.tag_type, tag.header.tag_id), tag.clone());
        }
        let tags: Vec<MonolithTag> = by_key.into_values().collect();
        TagArchive::from_monolith_tags(&project.name, tags)
            .map_err(|e| anyhow!("Failed to assemble Myth II archive: {e}"))
    }
}

#[derive(Clone, Debug)]
pub struct M2PluginProject {
    pub name: String,
    pub description: String,
    pub header_type: i16,
    pub header_version: u16,
    pub header_flags: u32,
    pub header_padding: [u8; 4],
    pub header_signature: FourCC,
    pub path: Option<PathBuf>,
    pub dirty: bool,
    pub tags: Vec<MonolithTag>,
    pub entry_tags: Vec<SBEntryTag>,
    pub base_checksum: u32,
}

impl Default for M2PluginProject {
    fn default() -> Self {
        Self::new_empty()
    }
}

impl M2PluginProject {
    pub fn new_empty() -> Self {
        Self {
            name: "Untitled Myth II Plugin".to_owned(),
            description: "Created with Mandrake Ballistic".to_owned(),
            header_type: TYPE_PLUGIN,
            header_version: 0,
            header_flags: 1,
            header_padding: [0; 4],
            header_signature: SBMonoHeader::SIG_MTH2,
            path: None,
            dirty: false,
            tags: Vec::new(),
            entry_tags: Vec::new(),
            base_checksum: 0,
        }
    }

    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self> {
        let archive =
            TagArchive::from_bytes(bytes).map_err(|e| anyhow!("Invalid .tag plugin: {e}"))?;
        let header = archive.header().clone();
        let entry_tags = archive.entry_tags().to_vec();
        let mut tags = Vec::with_capacity(archive.list_tags().len());
        for entry in archive.list_tags() {
            let data = archive.get_tag_data(entry).with_context(|| {
                format!("Failed reading tag {}:{}", entry.tag_type, entry.tag_id)
            })?;
            tags.push(MonolithTag {
                header: entry.header.clone(),
                data,
            });
        }
        let header_signature = if header.signature == SBMonoHeader::SIG_MTH2
            || header.signature == SBMonoHeader::SIG_DNG2
        {
            header.signature
        } else {
            SBMonoHeader::SIG_MTH2
        };
        Ok(Self {
            name: header.name_as_str().into_owned(),
            description: header.description_as_str().into_owned(),
            header_type: header.r#type,
            header_version: header.version,
            header_flags: header.flags,
            header_padding: header.padding,
            header_signature,
            path: None,
            dirty: false,
            tags,
            entry_tags,
            base_checksum: u32::from_be_bytes(header.checksum),
        })
    }

    pub fn open_file(path: &Path) -> Result<Self> {
        let bytes =
            std::fs::read(path).with_context(|| format!("Failed to read {}", path.display()))?;
        let mut proj = Self::from_bytes(bytes)?;
        proj.path = Some(path.to_path_buf());
        Ok(proj)
    }

    pub fn map_title_for(&self, mesh_id: FourCC) -> Option<String> {
        if let Some(entry) = self.entry_tags.iter().find(|e| e.tag_id == mesh_id) {
            let disp = decode_entry_display_name(entry);
            if !disp.is_empty() {
                return Some(disp);
            }
        }
        self.tags
            .iter()
            .find(|t| t.header.tag_type == FourCC(*b"mesh") && t.header.tag_id == mesh_id)
            .map(|t| {
                let name = t.header.name_as_str().into_owned();
                if name.is_empty() {
                    mandrake_common::mac_roman::decode(&mesh_id.0)
                } else {
                    name
                }
            })
    }

    pub fn contains(&self, key: TagKey) -> bool {
        self.tags
            .iter()
            .any(|t| t.header.tag_type == key.group && t.header.tag_id == key.id)
    }

    pub fn get_tag(&self, key: TagKey) -> Option<&MonolithTag> {
        self.tags
            .iter()
            .find(|t| t.header.tag_type == key.group && t.header.tag_id == key.id)
    }

    pub fn upsert_tag(&mut self, header: SBTagHeader, data: Vec<u8>) {
        let key = TagKey::new(header.tag_type, header.tag_id);
        let new_tag = MonolithTag {
            header: SBTagHeader {
                tag_data_size: data.len() as i32,
                signature: SBTagHeader::SIGNATURE,
                ..header
            },
            data,
        };
        if let Some(slot) = self
            .tags
            .iter_mut()
            .find(|t| t.header.tag_type == key.group && t.header.tag_id == key.id)
        {
            *slot = new_tag;
        } else {
            self.tags.push(new_tag);
        }
        self.sync_entry_tags();
        self.dirty = true;
    }

    pub fn copy_from_catalog(&mut self, catalog: &M2Catalog, key: TagKey) -> Result<()> {
        let (header, _, data) = catalog.read_tag_data(key)?;
        self.upsert_tag(header, data);
        Ok(())
    }

    pub fn remove_tag(&mut self, key: TagKey) -> bool {
        let before = self.tags.len();
        self.tags
            .retain(|t| !(t.header.tag_type == key.group && t.header.tag_id == key.id));
        let removed = self.tags.len() != before;
        if removed {
            if key.group == FourCC(*b"mesh") {
                self.entry_tags.retain(|e| e.tag_id != key.id);
            }
            self.dirty = true;
        }
        removed
    }

    pub fn sync_entry_tags(&mut self) {
        let mesh_group = FourCC(*b"mesh");
        let existing: HashMap<FourCC, SBEntryTag> =
            self.entry_tags.drain(..).map(|e| (e.tag_id, e)).collect();
        for tag in &self.tags {
            if tag.header.tag_type != mesh_group {
                continue;
            }
            if let Some(prev) = existing.get(&tag.header.tag_id) {
                self.entry_tags.push(prev.clone());
            } else {
                let raw_name = tag.header.name_as_str();
                let name = raw_name.as_ref();
                let is_solo = MeshTag::from_bytes(&tag.data)
                    .map(|m| m.observer_markers().count() <= 1)
                    .unwrap_or(false);
                let reserved = if is_solo { 1 } else { 0 };
                self.entry_tags
                    .push(make_m2_entry_tag(tag.header.tag_id, name, name, reserved));
            }
        }
    }

    pub fn serialize_bytes(&mut self) -> Result<(Vec<u8>, u32)> {
        self.sync_entry_tags();
        let entry_tag_count = u16::try_from(self.entry_tags.len())
            .map_err(|_| anyhow!("Too many entry tags in plugin: {}", self.entry_tags.len()))?;
        let tag_list_count = u16::try_from(self.tags.len())
            .map_err(|_| anyhow!("Too many tags in plugin: {}", self.tags.len()))?;
        let total_size = checked_monolith_total_size(
            self.entry_tags.len(),
            self.tags.len(),
            self.tags.iter().map(|t| t.data.len()),
        )?;
        let payload_crc = if self.tags.is_empty() {
            0
        } else {
            let mut crc = 0xffff_ffffu32;
            for tag in &self.tags {
                crc = mandrake_tag::myth_crc32_update(crc, &tag.data);
            }
            if crc == u32::MAX { 0 } else { crc }
        };
        let header_seed = SBMonoHeader {
            r#type: self.header_type,
            version: self.header_version,
            name: encode_mac_roman_c_string(&self.name),
            description: encode_mac_roman_c_string(&self.description),
            entry_tag_count,
            tag_list_count,
            checksum: payload_crc.to_be_bytes(),
            flags: self.header_flags,
            size: total_size,
            header_checksum: [0; 4],
            padding: self.header_padding,
            signature: self.header_signature,
        };
        let mut hdr_bytes = Vec::with_capacity(SBMonoHeader::SIZE);
        header_seed
            .write(&mut hdr_bytes)
            .map_err(|e| anyhow!("Failed writing plugin header: {e}"))?;
        let header_crc = myth_crc32(&hdr_bytes);
        let header = SBMonoHeader {
            header_checksum: header_crc.to_be_bytes(),
            ..header_seed
        };
        let bytes = write_monolith(&header, &self.entry_tags, &self.tags)
            .map_err(|e| anyhow!("Failed writing Myth II .tag plugin: {e}"))?;
        self.base_checksum = payload_crc;
        Ok((bytes, payload_crc))
    }

    pub fn save_as(&mut self, path: &Path) -> Result<u32> {
        let (bytes, checksum) = self.serialize_bytes()?;
        write_replacing(path, &bytes)
            .with_context(|| format!("Failed saving Myth II plugin {}", path.display()))?;
        self.path = Some(path.to_path_buf());
        self.dirty = false;
        Ok(checksum)
    }

    pub fn save(&mut self) -> Result<u32> {
        let path = self
            .path
            .clone()
            .ok_or_else(|| anyhow!("Plugin has no destination path yet"))?;
        self.save_as(&path)
    }
}

pub fn make_m2_entry_tag(
    mesh_id: FourCC,
    internal_name: &str,
    display_name: &str,
    reserved_word: u16,
) -> SBEntryTag {
    let mut reserved1 = [0u8; 12];
    reserved1[0..2].copy_from_slice(&reserved_word.to_be_bytes());
    SBEntryTag {
        tag_id: mesh_id,
        reserved1,
        internal_name: encode_mac_roman_c_string(internal_name),
        display_name: encode_mac_roman_c_string(display_name),
        description: [0; 32],
    }
}

fn encode_mac_roman_c_string<const N: usize>(s: &str) -> [u8; N] {
    let mut arr = [0u8; N];
    let encoded = mandrake_common::mac_roman::encode(s);
    let copy_len = encoded.len().min(N.saturating_sub(1));
    arr[..copy_len].copy_from_slice(&encoded[..copy_len]);
    arr
}

fn checked_monolith_total_size(
    entry_count: usize,
    tag_count: usize,
    payload_lens: impl IntoIterator<Item = usize>,
) -> Result<u32> {
    let overflow = || anyhow!("Myth II archive size overflow");
    let entries_bytes = entry_count
        .checked_mul(SBEntryTag::SIZE)
        .ok_or_else(overflow)?;
    let directory = SBMonoHeader::SIZE
        .checked_add(entries_bytes)
        .ok_or_else(overflow)?;
    let tags_bytes = tag_count
        .checked_mul(SBTagHeader::SIZE)
        .ok_or_else(overflow)?;
    let data_start = directory.checked_add(tags_bytes).ok_or_else(overflow)?;
    let total = payload_lens
        .into_iter()
        .try_fold(data_start, |acc, len| acc.checked_add(len))
        .ok_or_else(overflow)?;
    u32::try_from(total)
        .ok()
        .filter(|&t| t <= i32::MAX as u32)
        .ok_or_else(|| anyhow!("Myth II archive too large: {total} bytes"))
}

fn decode_entry_display_name(entry: &SBEntryTag) -> String {
    let mut combined = entry.display_name.to_vec();
    combined.extend_from_slice(&entry.description);
    combined.truncate(63);
    decode_c_string(&combined)
}

fn classify_layer_origin(path: &Path, header: &SBMonoHeader) -> M2TagOrigin {
    let label = plugin_name(path)
        .or_else(|| {
            path.file_name()
                .and_then(|n| n.to_str())
                .map(ToOwned::to_owned)
        })
        .unwrap_or_else(|| "archive".to_owned());
    match header.r#type {
        TYPE_PATCH => M2TagOrigin::Patch(label),
        TYPE_PLUGIN => M2TagOrigin::Plugin(label),
        _ => M2TagOrigin::Foundation(label),
    }
}

fn expand_plugin_dependencies(selected: &[String], installed: &[Myth2PluginInfo]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push_unique = |name: &str| {
        if !name.trim().is_empty()
            && !out
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(name))
        {
            out.push(name.to_owned());
        }
    };
    for name in selected {
        if let Some(info) = installed.iter().find(|p| {
            p.file_name.eq_ignore_ascii_case(name) || p.plugin_name.eq_ignore_ascii_case(name)
        }) {
            for req in &info.required_plugins {
                if let Some(dep) = installed.iter().find(|p| {
                    p.file_name.eq_ignore_ascii_case(req) || p.plugin_name.eq_ignore_ascii_case(req)
                }) {
                    if dep.kind != Myth2PluginKind::RequiredPatch {
                        push_unique(&dep.file_name);
                    }
                } else {
                    push_unique(req);
                }
            }
            push_unique(&info.file_name);
        } else {
            push_unique(name);
        }
    }
    out
}
