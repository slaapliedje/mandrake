use std::path::PathBuf;

use mandrake_common::FourCC;
use mandrake_tag::m3::M3MeshHeader;
use mandrake_tag::{StringListTag, TagArchive};

use crate::balance::M3BalanceOverlay;
use crate::discovery::{M3AssetSources, M3PluginFile, open_lazy_layered};
use crate::error::{M3InM2Error, Result};
use crate::manifest::M3M2Manifest;
use crate::preview::{DecodedRgbaImage, decode_map_preview_rgba};
use crate::virtual_plugin::{
    STOCK_MAPSET_NAME, VirtualPluginDescriptor, VirtualPluginKind, compute_mp_content_crc,
    parse_m3_virtual_url,
};

pub const LEVEL_NET_TYPES: u32 = 0xffff;
pub const LEVEL_SOLO: u32 = 0x1_0000;
pub const LEVEL_TRADING: u32 = 0x2_0000;
pub const LEVEL_VETERANS: u32 = 0x4_0000;
pub const LEVEL_LISTED: u32 = 0x10_0000;
pub const LEVEL_HIDDEN: u32 = 0x80_0000;

pub(crate) const M3_CUTSCENE_LEVEL: FourCC = FourCC(*b"07cm");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3MpMapEntry {
    pub id: FourCC,
    pub name: String,
    pub subtitle: String,
    pub flags: u32,
    pub game_types_mask: u16,
    pub starting_locations: i32,
    pub allow_trading: bool,
    pub allow_veterans: bool,
    pub pregame_art: Option<FourCC>,
    pub overhead_map_tag: Option<FourCC>,
    pub level_picture_256: Option<FourCC>,
    pub order: i16,
}

impl M3MpMapEntry {
    pub fn supports_game_type(&self, game_type: i16) -> bool {
        if !(0..14).contains(&game_type) {
            return false;
        }
        if game_type == 13 {
            return (self.flags & LEVEL_SOLO) != 0;
        }
        (u32::from(self.game_types_mask) & (1u32 << (game_type as u32))) != 0
    }

    pub fn preview_art_tag(&self) -> Option<FourCC> {
        self.level_picture_256
            .or(self.pregame_art)
            .or(self.overhead_map_tag)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3MapsetEntry {
    pub display_name: String,
    pub plugin: VirtualPluginDescriptor,
    pub plugin_path: Option<PathBuf>,
    pub manifest: Option<M3M2Manifest>,
    pub balance_path: Option<PathBuf>,
    pub balance: Option<M3BalanceOverlay>,
    pub maps: Vec<M3MpMapEntry>,
}

impl M3MapsetEntry {
    pub fn uses_native_m2_units(&self, mesh_id: FourCC) -> bool {
        self.manifest
            .as_ref()
            .is_some_and(|m| m.uses_native_m2_units(mesh_id))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct M3MapsetCatalog {
    pub sources: M3AssetSources,
    pub stock_mp_content_crc: Option<u32>,
    pub mapsets: Vec<M3MapsetEntry>,
}

impl M3MapsetCatalog {
    pub fn build(sources: M3AssetSources) -> Result<Self> {
        let mut mapsets = Vec::new();
        let mut stock_mp_content_crc = None;

        if let Some(base) = &sources.base {
            let base_archive = base.open_archive()?;
            let maps = enumerate_mp_maps(&base_archive);
            if !maps.is_empty() {
                let mesh_ids: Vec<FourCC> = maps.iter().map(|m| m.id).collect();
                let content_crc = compute_mp_content_crc(&base_archive, &mesh_ids);
                stock_mp_content_crc = Some(content_crc);
                let plugin = VirtualPluginDescriptor::new(
                    VirtualPluginKind::Base,
                    STOCK_MAPSET_NAME,
                    content_crc,
                    true,
                );
                mapsets.push(M3MapsetEntry {
                    display_name: STOCK_MAPSET_NAME.to_owned(),
                    plugin,
                    plugin_path: None,
                    manifest: None,
                    balance_path: None,
                    balance: None,
                    maps,
                });
            }
        }

        for plugin_file in &sources.plugins {
            if plugin_file.requires_m3_base && sources.base.is_none() {
                continue;
            }
            let Ok(standalone) = plugin_file.open_standalone() else {
                continue;
            };
            let own_maps = enumerate_mp_maps(&standalone);
            if own_maps.is_empty() {
                continue;
            }
            let mesh_ids: Vec<FourCC> = own_maps.iter().map(|m| m.id).collect();
            let (kind, content_crc, resolved_maps) = if plugin_file.requires_m3_base {
                let Ok(merged) = plugin_file.open_with_base(sources.base.as_ref()) else {
                    continue;
                };
                let plugin_crc = compute_mp_content_crc(&merged, &mesh_ids);
                let combined_crc = plugin_crc ^ stock_mp_content_crc.unwrap_or(0);
                // Re-resolve names against merged archive so plugins referencing base stli tags work.
                let maps = enumerate_mp_maps_subset(&merged, &mesh_ids);
                (VirtualPluginKind::Plugin, combined_crc, maps)
            } else {
                let pack_crc = compute_mp_content_crc(&standalone, &mesh_ids);
                (VirtualPluginKind::Pack, pack_crc, own_maps)
            };

            let display_name = format!("Myth III: {}", plugin_file.display_name);
            let descriptor = VirtualPluginDescriptor::new(
                kind,
                &plugin_file.display_name,
                content_crc,
                plugin_file.requires_m3_base,
            );
            mapsets.push(M3MapsetEntry {
                display_name,
                plugin: descriptor,
                plugin_path: Some(plugin_file.path.clone()),
                manifest: plugin_file.manifest.clone(),
                balance_path: None,
                balance: None,
                maps: resolved_maps,
            });
        }

        let mut balance_mapsets = Vec::new();
        for balance_file in &sources.balances {
            let Some(target) =
                resolve_balance_target_in(&mapsets, &sources.plugins, &balance_file.overlay.target)
            else {
                tracing::debug!(
                    "skipping balance overlay '{}': target '{}' not available",
                    balance_file.overlay.name,
                    balance_file.overlay.target
                );
                continue;
            };
            let entry = build_balance_mapset_for_target(
                target,
                balance_file.overlay.clone(),
                Some(balance_file.path.clone()),
            );
            if !balance_mapsets
                .iter()
                .any(|existing: &M3MapsetEntry| existing.plugin.checksum == entry.plugin.checksum)
            {
                balance_mapsets.push(entry);
            }
        }
        mapsets.extend(balance_mapsets);

        Ok(Self {
            sources,
            stock_mp_content_crc,
            mapsets,
        })
    }

    pub fn resolve_balance_target(&self, target: &str) -> Option<&M3MapsetEntry> {
        resolve_balance_target_in(&self.mapsets, &self.sources.plugins, target)
    }

    pub fn build_balance_mapset(
        &self,
        overlay: M3BalanceOverlay,
        balance_path: Option<PathBuf>,
    ) -> Option<M3MapsetEntry> {
        let target = self.resolve_balance_target(&overlay.target)?;
        Some(build_balance_mapset_for_target(
            target,
            overlay,
            balance_path,
        ))
    }

    pub fn register_balance_overlay(
        &mut self,
        overlay: M3BalanceOverlay,
        balance_path: Option<PathBuf>,
    ) -> Option<&M3MapsetEntry> {
        let entry = self.build_balance_mapset(overlay, balance_path)?;
        let checksum = entry.plugin.checksum;
        if let Some(pos) = self.mapsets.iter().position(|m| {
            m.plugin.kind == VirtualPluginKind::Balance && m.plugin.checksum == checksum
        }) {
            return self.mapsets.get(pos);
        }
        self.mapsets.push(entry);
        self.mapsets.last()
    }

    pub fn find_balance_mapset(&self, query: &str) -> Option<&M3MapsetEntry> {
        let trimmed = query.trim();
        let needle = trimmed.to_ascii_lowercase();
        let needle_no_ext = needle
            .strip_suffix(crate::balance::M3_BALANCE_EXT)
            .unwrap_or(&needle);
        self.mapsets.iter().find(|entry| {
            if entry.plugin.kind != VirtualPluginKind::Balance {
                return false;
            }
            if entry.display_name.to_ascii_lowercase() == needle
                || entry.plugin.name.to_ascii_lowercase() == needle
            {
                return true;
            }
            if let Some(ov) = entry.balance.as_ref()
                && ov.name.to_ascii_lowercase() == needle
            {
                return true;
            }
            if let Some(path) = entry.balance_path.as_deref()
                && let Some(fname) = path.file_name().and_then(|n| n.to_str())
            {
                let fl = fname.to_ascii_lowercase();
                if fl == needle {
                    return true;
                }
                let fstem = fl
                    .strip_suffix(crate::balance::M3_BALANCE_EXT)
                    .unwrap_or(&fl);
                if fstem == needle_no_ext {
                    return true;
                }
            }
            false
        })
    }

    pub fn stock_mapset(&self) -> Option<&M3MapsetEntry> {
        self.mapsets
            .iter()
            .find(|m| m.plugin.kind == VirtualPluginKind::Base)
    }

    pub fn find_by_virtual_plugin(&self, url: &str, checksum: u32) -> Option<&M3MapsetEntry> {
        let parsed = parse_m3_virtual_url(url)?;
        self.mapsets.iter().find(|m| {
            m.plugin.kind == parsed.kind
                && m.plugin.schema_v == parsed.schema_v
                && m.plugin.checksum == checksum
        })
    }

    pub fn find_redistributable_plugin_by_checksum(
        &self,
        checksum: u32,
    ) -> Option<(&M3MapsetEntry, &std::path::Path)> {
        self.mapsets.iter().find_map(|entry| {
            if entry.plugin.checksum != checksum {
                return None;
            }
            if entry.plugin.kind == VirtualPluginKind::Balance {
                let path = entry.balance_path.as_deref()?;
                return Some((entry, path));
            }
            if !matches!(
                entry.plugin.kind,
                VirtualPluginKind::Plugin | VirtualPluginKind::Pack
            ) {
                return None;
            }
            if entry.manifest.as_ref().is_some_and(|m| !m.redistributable) {
                return None;
            }
            let path = entry.plugin_path.as_deref()?;
            if crate::discovery::is_non_redistributable_m3_archive(path) {
                return None;
            }
            Some((entry, path))
        })
    }

    pub fn open_mapset_archive(&self, mapset: &M3MapsetEntry) -> Result<TagArchive> {
        match &mapset.plugin_path {
            None => self
                .sources
                .base
                .as_ref()
                .ok_or_else(|| {
                    M3InM2Error::AssetNotFound("Myth III base assets not available".into())
                })?
                .open_archive(),
            Some(plugin_path) => {
                if mapset.plugin.requires_m3_base {
                    let base = self.sources.base.as_ref().ok_or_else(|| {
                        M3InM2Error::AssetNotFound(format!(
                            "plugin '{}' requires Myth III base assets",
                            mapset.display_name
                        ))
                    })?;
                    let mut paths = base.archive_paths();
                    paths.push(plugin_path.clone());
                    open_lazy_layered(&paths)
                } else {
                    open_lazy_layered(std::slice::from_ref(plugin_path))
                }
            }
        }
    }

    pub fn decode_map_preview_rgba(
        &self,
        mapset: &M3MapsetEntry,
        mesh_id: FourCC,
    ) -> Option<DecodedRgbaImage> {
        let map = mapset.maps.iter().find(|m| m.id == mesh_id)?;
        let archive = self.open_mapset_archive(mapset).ok()?;
        decode_map_preview_rgba(
            &archive,
            map.level_picture_256,
            map.pregame_art,
            map.overhead_map_tag,
        )
    }

    pub fn find_map(&self, query: &str) -> Option<(&M3MapsetEntry, &M3MpMapEntry)> {
        if query.len() == 4
            && let Ok(bytes) = <[u8; 4]>::try_from(query.as_bytes())
        {
            let target = FourCC::new(bytes);
            for mapset in &self.mapsets {
                if let Some(map) = mapset.maps.iter().find(|m| m.id == target) {
                    return Some((mapset, map));
                }
            }
        }
        let q = query.to_ascii_lowercase();
        for mapset in &self.mapsets {
            if let Some(map) = mapset
                .maps
                .iter()
                .find(|m| m.name.to_ascii_lowercase() == q)
            {
                return Some((mapset, map));
            }
        }
        for mapset in &self.mapsets {
            if let Some(map) = mapset
                .maps
                .iter()
                .find(|m| m.name.to_ascii_lowercase().contains(&q))
            {
                return Some((mapset, map));
            }
        }
        None
    }
}

pub(crate) fn level_sort_key(id: FourCC, tag_name: &str) -> (u8, String, [u8; 4]) {
    let prefix = if id.0[0].is_ascii_digit() && id.0[1].is_ascii_digit() {
        (id.0[0] - b'0') * 10 + (id.0[1] - b'0')
    } else {
        u8::MAX
    };
    (prefix, tag_name.to_ascii_lowercase(), id.0)
}

pub fn enumerate_mp_maps(archive: &TagArchive) -> Vec<M3MpMapEntry> {
    let mesh_group = FourCC(*b"mesh");
    let mut meshes: Vec<_> = archive
        .list_tags()
        .iter()
        .filter(|e| e.tag_type == mesh_group)
        .collect();
    meshes.sort_by_key(|e| level_sort_key(e.tag_id, &e.name));

    let mut seen = Vec::new();
    let mut out = Vec::new();
    for entry in meshes {
        if seen.contains(&entry.tag_id) || entry.tag_id == M3_CUTSCENE_LEVEL {
            continue;
        }
        seen.push(entry.tag_id);
        let Some(header) = archive
            .read_tag_prefix(entry, M3MeshHeader::HEADER_SIZE)
            .ok()
            .and_then(|d| M3MeshHeader::from_bytes(&d).ok())
        else {
            continue;
        };
        if (header.flags & LEVEL_NET_TYPES) == 0 || (header.flags & LEVEL_HIDDEN) != 0 {
            continue;
        }
        let (name, subtitle) = resolve_level_strings(archive, entry.name.as_str(), &header);
        let order = out.len() as i16;
        out.push(M3MpMapEntry {
            id: entry.tag_id,
            name,
            subtitle,
            flags: header.flags,
            game_types_mask: (header.flags & LEVEL_NET_TYPES) as u16,
            starting_locations: header.starting_locations,
            allow_trading: (header.flags & LEVEL_TRADING) != 0,
            allow_veterans: (header.flags & LEVEL_VETERANS) != 0,
            // Myth III stores pregame art at +0x94 (M3MeshHeader::overhead_map_tag) and the
            // overhead minimap at +0x98 (M3MeshHeader::map_art_tag).
            pregame_art: header.overhead_map_tag,
            overhead_map_tag: header.map_art_tag,
            level_picture_256: header.level_picture_256,
            order,
        });
    }
    out
}

fn enumerate_mp_maps_subset(archive: &TagArchive, subset: &[FourCC]) -> Vec<M3MpMapEntry> {
    let mut maps = enumerate_mp_maps(archive);
    maps.retain(|m| subset.contains(&m.id));
    for (i, map) in maps.iter_mut().enumerate() {
        map.order = i as i16;
    }
    maps
}

pub(crate) fn resolve_level_strings(
    archive: &TagArchive,
    fallback_tag_name: &str,
    header: &M3MeshHeader,
) -> (String, String) {
    let stli = header
        .string_list_tag
        .and_then(|id| archive.find_tag_by_id(FourCC(*b"stli"), id))
        .and_then(|e| archive.get_tag_data(e).ok())
        .and_then(|d| StringListTag::from_bytes(&d).ok());

    let name = stli
        .as_ref()
        .and_then(|s| s.get(0))
        .filter(|s| !s.trim().is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            let trimmed =
                fallback_tag_name.trim_start_matches(|c: char| c.is_ascii_digit() || c == ' ');
            if trimmed.is_empty() {
                fallback_tag_name.to_owned()
            } else {
                trimmed.to_owned()
            }
        });
    let subtitle = stli
        .as_ref()
        .and_then(|s| s.get(1))
        .map(ToOwned::to_owned)
        .unwrap_or_default();
    (name, subtitle)
}

fn parse_target_checksum(target: &str) -> Option<u32> {
    let trimmed = target.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if hex.len() == 8 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        None
    }
}

fn resolve_balance_target_in<'a>(
    mapsets: &'a [M3MapsetEntry],
    plugins: &[M3PluginFile],
    target: &str,
) -> Option<&'a M3MapsetEntry> {
    let trimmed = target.trim();
    if trimmed.eq_ignore_ascii_case("base") {
        return mapsets
            .iter()
            .find(|m| m.plugin.kind == VirtualPluginKind::Base);
    }
    let target_crc = parse_target_checksum(trimmed);
    for mapset in mapsets {
        if !matches!(
            mapset.plugin.kind,
            VirtualPluginKind::Plugin | VirtualPluginKind::Pack
        ) {
            continue;
        }
        if let Some(crc) = target_crc
            && mapset.plugin.checksum == crc
        {
            return Some(mapset);
        }
        if mapset.display_name.eq_ignore_ascii_case(trimmed)
            || mapset.plugin.name.eq_ignore_ascii_case(trimmed)
        {
            return Some(mapset);
        }
        if let Some(path) = mapset.plugin_path.as_deref()
            && let Some(pf) = plugins.iter().find(|p| p.path == path)
        {
            if pf.file_name.eq_ignore_ascii_case(trimmed)
                || pf.stem.eq_ignore_ascii_case(trimmed)
                || pf.display_name.eq_ignore_ascii_case(trimmed)
            {
                return Some(mapset);
            }
            if let Some(crc) = target_crc
                && pf.header_checksum == crc
            {
                return Some(mapset);
            }
        }
    }
    None
}

fn build_balance_mapset_for_target(
    target: &M3MapsetEntry,
    overlay: M3BalanceOverlay,
    balance_path: Option<PathBuf>,
) -> M3MapsetEntry {
    let content_crc = target.plugin.content_crc ^ overlay.canonical_crc32();
    let descriptor = VirtualPluginDescriptor::new(
        VirtualPluginKind::Balance,
        &overlay.name,
        content_crc,
        target.plugin.requires_m3_base,
    );
    let display_name = format!("Myth III: {}", overlay.name);
    let mut maps = target.maps.clone();
    for map in &mut maps {
        let Some(ov) = overlay.maps.get(&map.id) else {
            continue;
        };
        if let Some(allow_trading) = ov.allow_trading {
            map.allow_trading = allow_trading;
            if allow_trading {
                map.flags |= LEVEL_TRADING;
            } else {
                map.flags &= !LEVEL_TRADING;
            }
        }
        if let Some(allow_veterans) = ov.allow_veterans {
            map.allow_veterans = allow_veterans;
            if allow_veterans {
                map.flags |= LEVEL_VETERANS;
            } else {
                map.flags &= !LEVEL_VETERANS;
            }
        }
        if let Some(mask) = ov.game_types_mask {
            map.game_types_mask = mask;
            map.flags = (map.flags & !LEVEL_NET_TYPES) | u32::from(mask);
        }
    }
    M3MapsetEntry {
        display_name,
        plugin: descriptor,
        plugin_path: target.plugin_path.clone(),
        manifest: target.manifest.clone(),
        balance_path,
        balance: Some(overlay),
        maps,
    }
}
