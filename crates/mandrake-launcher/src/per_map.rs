use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use mandrake_common::{FourCC, mac_roman};
use mandrake_session::tfl::TflLevelHeader;
use mandrake_tag::archive::TagArchive;
use mandrake_tag::header::SBEntryTag;
use mandrake_tag::mesh_links::{MESH_HEADER_SIZE, MeshLinks, string_list_lines};
use mandrake_tag::tag_files::{engine_tag_files, open_tfl_tags, tfl_tag_files};
use mandrake_tag::tfl::loose::loose_archive;
use mandrake_tag::tfl::menus::TflStringList;

pub use mandrake_conf::{
    ALLOWED_PER_MAP_TABLES, AppendBlockResult, MapEntry, PerMapBlockKind, PerMapError, PerMapGame,
    SHIPPED_DEFAULT_CONF_TOML, append_map_block, extract_per_map_toml, fallback_maps,
    generate_map_block, has_map_block, merge_per_map_toml, shipped_per_map_defaults,
    validate_per_map_toml,
};

const MESH_TAG: FourCC = FourCC(*b"mesh");
const STLI_TAG: FourCC = FourCC(*b"stli");

struct PendingMapScan {
    generation: u64,
    game_dir: Option<PathBuf>,
    rx: Receiver<Vec<MapEntry>>,
}

struct MapCatalogSlot {
    game: PerMapGame,
    generation: u64,
    cached: Option<(Option<PathBuf>, Vec<MapEntry>)>,
    pending: Option<PendingMapScan>,
    fallback: Vec<MapEntry>,
}

impl MapCatalogSlot {
    fn new(game: PerMapGame) -> Self {
        Self {
            game,
            generation: 0,
            cached: None,
            pending: None,
            fallback: fallback_maps(game),
        }
    }

    fn poll(&mut self, ctx: Option<&egui::Context>) -> bool {
        let Some(pending) = &self.pending else {
            return false;
        };
        match pending.rx.try_recv() {
            Ok(entries) => {
                let pending = self.pending.take().expect("pending map scan present");
                if pending.generation == self.generation {
                    self.cached = Some((pending.game_dir, entries));
                }
                false
            }
            Err(TryRecvError::Empty) => {
                if let Some(c) = ctx {
                    c.request_repaint();
                }
                true
            }
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                false
            }
        }
    }

    fn ensure(
        &mut self,
        game_dir: Option<&Path>,
        ctx: Option<&egui::Context>,
    ) -> (&[MapEntry], bool) {
        let requested = game_dir.map(Path::to_path_buf);
        if requested.is_none() {
            if self
                .cached
                .as_ref()
                .is_none_or(|(cached_dir, _)| cached_dir.is_some())
            {
                self.generation = self.generation.wrapping_add(1);
                self.pending = None;
                self.cached = Some((None, fallback_maps(self.game)));
            }
            return (&self.cached.as_ref().expect("fallback cached").1, false);
        }

        if let Some((cached_dir, entries)) = &self.cached
            && cached_dir == &requested
        {
            return (entries, false);
        }

        let already_scanning = self
            .pending
            .as_ref()
            .is_some_and(|p| p.game_dir == requested && p.generation == self.generation);
        if !already_scanning {
            self.generation = self.generation.wrapping_add(1);
            let generation = self.generation;
            let game = self.game;
            let scan_dir = requested.clone();
            let repaint_ctx = ctx.cloned();
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let entries = enumerate_maps(game, scan_dir.as_deref());
                let _ = tx.send(entries);
                if let Some(c) = repaint_ctx {
                    c.request_repaint();
                }
            });
            self.pending = Some(PendingMapScan {
                generation,
                game_dir: requested,
                rx,
            });
        }
        (&self.fallback, true)
    }

    fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.cached = None;
        self.pending = None;
    }
}

pub struct MapCatalogCache {
    myth2: MapCatalogSlot,
    tfl: MapCatalogSlot,
}

impl Default for MapCatalogCache {
    fn default() -> Self {
        Self {
            myth2: MapCatalogSlot::new(PerMapGame::Myth2),
            tfl: MapCatalogSlot::new(PerMapGame::Tfl),
        }
    }
}

impl MapCatalogCache {
    pub fn ensure_maps(
        &mut self,
        game: PerMapGame,
        game_dir: Option<&Path>,
        ctx: Option<&egui::Context>,
    ) -> (&[MapEntry], bool) {
        match game {
            PerMapGame::Myth2 => self.myth2.ensure(game_dir, ctx),
            PerMapGame::Tfl => self.tfl.ensure(game_dir, ctx),
        }
    }

    pub fn poll(&mut self, ctx: Option<&egui::Context>) -> bool {
        let m2_busy = self.myth2.poll(ctx);
        let tfl_busy = self.tfl.poll(ctx);
        m2_busy || tfl_busy
    }

    pub fn is_scanning(&self, game: PerMapGame) -> bool {
        match game {
            PerMapGame::Myth2 => self.myth2.pending.is_some(),
            PerMapGame::Tfl => self.tfl.pending.is_some(),
        }
    }

    pub fn clear(&mut self) {
        self.myth2.clear();
        self.tfl.clear();
    }
}

pub fn enumerate_maps(game: PerMapGame, game_dir: Option<&Path>) -> Vec<MapEntry> {
    let Some(dir) = game_dir.filter(|p| p.is_dir()) else {
        return fallback_maps(game);
    };
    let entries = match game {
        PerMapGame::Myth2 => enumerate_myth2_maps(dir),
        PerMapGame::Tfl => enumerate_tfl_maps(dir),
    };
    if entries.is_empty() {
        fallback_maps(game)
    } else {
        entries
    }
}

fn sort_map_entries(entries: &mut [MapEntry]) {
    entries.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| {
                a.mesh_id
                    .to_ascii_lowercase()
                    .cmp(&b.mesh_id.to_ascii_lowercase())
            })
    });
}

fn valid_mesh_id(id: FourCC) -> Option<String> {
    let bytes = id.0;
    if !bytes.iter().all(|&b| (0x20..=0x7e).contains(&b)) {
        return None;
    }
    let s = std::str::from_utf8(&bytes).ok()?;
    if s.trim().is_empty() {
        return None;
    }
    Some(s.to_owned())
}

fn clean_map_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = false;
    for ch in raw.chars() {
        if ch == '\r' || ch == '\n' || ch == '\t' {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else if !ch.is_control() {
            let is_space = ch == ' ';
            if !(is_space && prev_space) {
                out.push(ch);
            }
            prev_space = is_space;
        }
    }
    out.trim().to_owned()
}

fn record_map_candidate(
    found: &mut BTreeMap<String, (String, u8)>,
    mesh_id: String,
    raw_name: &str,
    quality: u8,
) {
    let cleaned = clean_map_name(raw_name);
    let effective_quality = if cleaned.is_empty() { 0 } else { quality };
    match found.get_mut(&mesh_id) {
        Some((existing_name, existing_quality)) => {
            if effective_quality > *existing_quality
                || (effective_quality == *existing_quality
                    && existing_name.is_empty()
                    && !cleaned.is_empty())
            {
                *existing_name = cleaned;
                *existing_quality = effective_quality;
            }
        }
        None => {
            found.insert(mesh_id, (cleaned, effective_quality));
        }
    }
}

fn entry_tag_display_name(entry: &SBEntryTag) -> String {
    let mut buf = Vec::with_capacity(64);
    buf.extend_from_slice(&entry.display_name);
    buf.extend_from_slice(&entry.description);
    buf.truncate(63);
    mac_roman::decode_c(&buf)
}

fn myth2_mesh_stli_name(
    archive: &TagArchive,
    entry: &mandrake_tag::archive::TagEntry,
) -> Option<String> {
    let header = archive.read_tag_prefix(entry, MESH_HEADER_SIZE).ok()?;
    let links = MeshLinks::from_header(&header)?;
    let stli_id = links.strings?;
    let stli_entry = archive.find_tag_by_id(STLI_TAG, stli_id)?;
    let data = archive.get_tag_data(stli_entry).ok()?;
    let first = string_list_lines(&data).into_iter().next()?;
    let decoded = clean_map_name(&mac_roman::decode(&first));
    (!decoded.is_empty()).then_some(decoded)
}

fn collect_dir_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = read_dir
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    paths.sort();
    paths
}

fn enumerate_myth2_maps(game_dir: &Path) -> Vec<MapEntry> {
    let vfs = mandrake_common::game_vfs();
    let mut archive_paths = Vec::new();
    let mut seen_paths = HashSet::new();

    for path in engine_tag_files(game_dir, &[]).paths {
        if seen_paths.insert(path.clone()) {
            archive_paths.push(path);
        }
    }
    for sub in ["tags", "plugins"] {
        for path in collect_dir_files(&game_dir.join(sub)) {
            if seen_paths.insert(path.clone()) {
                archive_paths.push(path);
            }
        }
    }

    let mut found: BTreeMap<String, (String, u8)> = BTreeMap::new();
    for path in archive_paths {
        let Ok(archive) = TagArchive::open_lazy(vfs, &path.to_string_lossy()) else {
            continue;
        };
        for entry in archive.entry_tags() {
            if archive.find_tag_by_id(MESH_TAG, entry.tag_id).is_none() {
                continue;
            }
            let Some(mesh_id) = valid_mesh_id(entry.tag_id) else {
                continue;
            };
            let display = entry_tag_display_name(entry);
            record_map_candidate(&mut found, mesh_id, &display, 3);
        }
        for tag in archive.list_tags() {
            if tag.tag_type != MESH_TAG {
                continue;
            }
            let Some(mesh_id) = valid_mesh_id(tag.tag_id) else {
                continue;
            };
            let current_quality = found.get(&mesh_id).map_or(0, |(_, q)| *q);
            if current_quality < 2
                && let Some(stli_name) = myth2_mesh_stli_name(&archive, tag)
            {
                record_map_candidate(&mut found, mesh_id.clone(), &stli_name, 2);
            }
            record_map_candidate(&mut found, mesh_id, &tag.name, 1);
        }
    }

    finalize_map_entries(found)
}

fn tfl_mesh_stli_name(
    archive: &TagArchive,
    entry: &mandrake_tag::archive::TagEntry,
) -> Option<String> {
    let prefix = archive.read_tag_prefix(entry, 0x110).ok()?;
    let header = TflLevelHeader::from_mesh(&prefix)?;
    let stli_id = header.names?;
    let stli_entry = archive.find_tag_by_id(STLI_TAG, stli_id)?;
    let data = archive.get_tag_data(stli_entry).ok()?;
    let version = stli_entry.header.version as u16;
    let first_bytes = if let Ok(list) = TflStringList::from_tag(stli_id, version, &data) {
        (!list.is_empty()).then(|| list.get(0).to_vec())
    } else {
        string_list_lines(&data).into_iter().next()
    }?;
    let decoded = clean_map_name(&mac_roman::decode(&first_bytes));
    (!decoded.is_empty()).then_some(decoded)
}

fn collect_tfl_archive_maps(archive: &TagArchive, found: &mut BTreeMap<String, (String, u8)>) {
    for tag in archive.list_tags() {
        if tag.tag_type != MESH_TAG {
            continue;
        }
        let Some(mesh_id) = valid_mesh_id(tag.tag_id) else {
            continue;
        };
        let current_quality = found.get(&mesh_id).map_or(0, |(_, q)| *q);
        if current_quality < 2
            && let Some(stli_name) = tfl_mesh_stli_name(archive, tag)
        {
            record_map_candidate(found, mesh_id.clone(), &stli_name, 2);
        }
        record_map_candidate(found, mesh_id, &tag.name, 1);
    }
}

fn enumerate_tfl_maps(game_dir: &Path) -> Vec<MapEntry> {
    let mut found: BTreeMap<String, (String, u8)> = BTreeMap::new();
    if let Ok(archive) = open_tfl_tags(game_dir) {
        collect_tfl_archive_maps(&archive, &mut found);
    } else {
        let vfs = mandrake_common::game_vfs();
        for gor_path in tfl_tag_files(game_dir) {
            if let Ok(archive) = TagArchive::open_lazy(vfs, &gor_path.to_string_lossy()) {
                collect_tfl_archive_maps(&archive, &mut found);
            }
        }
        if let Ok(local) = loose_archive(&game_dir.join("tags").join("Local")) {
            collect_tfl_archive_maps(&local, &mut found);
        }
    }
    finalize_map_entries(found)
}

fn finalize_map_entries(found: BTreeMap<String, (String, u8)>) -> Vec<MapEntry> {
    let mut entries: Vec<MapEntry> = found
        .into_iter()
        .map(|(mesh_id, (name, _))| {
            let final_name = if name.is_empty() {
                mesh_id.clone()
            } else {
                name
            };
            MapEntry {
                mesh_id,
                name: final_name,
            }
        })
        .collect();
    sort_map_entries(&mut entries);
    entries
}
