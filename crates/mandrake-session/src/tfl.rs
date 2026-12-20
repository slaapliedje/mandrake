use crate::catalog::Level;
use crate::rules::{self, PostgameChoice};
use crate::{Action, Progress};
use mandrake_common::FourCC;
use mandrake_tag::TagArchive;
use mandrake_tag::tfl::menus::{TFL_FIRST_LEVEL, TflStringList};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::info;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TflPrefs {
    pub menu_background2: bool,
    pub difficulty: i16,
    pub visited: Vec<FourCC>,
}

impl Default for TflPrefs {
    fn default() -> Self {
        Self {
            menu_background2: false,
            difficulty: 2,
            visited: Vec::new(),
        }
    }
}

const PREFS_HEADER: usize = 0x40;

impl TflPrefs {
    pub fn read(game_dir: &Path) -> Self {
        let path = game_dir
            .join("tags")
            .join("Local")
            .join("PREF")
            .join("GAME");
        match mandrake_common::game_vfs().read_file(&path.to_string_lossy()) {
            Ok(d) => Self::from_file(&d),
            Err(e) => {
                info!(
                    "TFL menus: no preferences ({}: {e}); a fresh install's",
                    path.display()
                );
                Self::default()
            }
        }
    }

    pub fn from_file(file: &[u8]) -> Self {
        let d = file.get(PREFS_HEADER..).unwrap_or_default();
        let i16_at = |o: usize| d.get(o..o + 2).map(|b| i16::from_be_bytes([b[0], b[1]]));
        let i32_at = |o: usize| {
            d.get(o..o + 4)
                .map(|b| i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        };
        let count = i16_at(0x16).unwrap_or(0).max(0) as usize;
        let visited = (0..count)
            .filter_map(|i| d.get(0x18 + 4 * i..0x1c + 4 * i))
            .map(|b| FourCC([b[0], b[1], b[2], b[3]]))
            .collect();
        Self {
            menu_background2: i32_at(0x04).unwrap_or(0) != 0,
            difficulty: i16_at(0x14).unwrap_or(2),
            visited,
        }
    }

    pub fn visited(&self, level: FourCC) -> bool {
        self.visited.contains(&level)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TflLevelHeader {
    pub flags: u32,
    pub names: Option<FourCC>,
    pub pictures: Option<FourCC>,
    pub narration: Option<FourCC>,
    pub caption: Option<FourCC>,
    pub music: Option<FourCC>,
    pub post_art: Option<FourCC>,
    pub next: Option<FourCC>,
    pub alternative: Option<FourCC>,
    pub epilogue_sound: Option<FourCC>,
    pub movies: [Option<FourCC>; 3],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TflMovie {
    pub id: FourCC,
    pub skippable: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AfterMovie {
    MainMenu,
    Level {
        level: FourCC,
        difficulty: i16,
    },
    Epilogue {
        level: FourCC,
        difficulty: i16,
        choice: PostgameChoice,
        action: Action,
    },
}

pub const LEVEL_SOLO: u32 = 0x1_0000;
pub const LEVEL_HIDDEN: u32 = 0x80_0000;
const UNLISTED_MESHES: [FourCC; 3] = [FourCC(*b"20m2"), FourCC(*b"62ri"), FourCC(*b"2 ml")];

impl TflLevelHeader {
    pub const HEADER_SIZE: usize = 0x10c;

    pub fn from_mesh(d: &[u8]) -> Option<Self> {
        let tag = |o: usize| {
            let b: [u8; 4] = d.get(o..o + 4)?.try_into().ok()?;
            (b != [0xff; 4] && b != [0; 4]).then_some(FourCC(b))
        };
        let flags = u32::from_be_bytes(d.get(0x4c..0x50)?.try_into().ok()?);
        Some(Self {
            flags,
            names: tag(0x8c),
            pictures: tag(0x94),
            narration: tag(0xb0),
            caption: tag(0xfc),
            music: tag(0x100),
            post_art: tag(0x90),
            next: tag(0x9c),
            alternative: tag(0xa0),
            epilogue_sound: tag(0x108),
            movies: [tag(0xa4), tag(0xa8), tag(0xac)],
        })
    }

    pub fn movie(&self, index: usize) -> Option<TflMovie> {
        let id = (*self.movies.get(index)?)?;
        let skippable = match index {
            rules::WIN_FILM => self.next.is_some(),
            rules::LOSS_FILM => self.alternative.is_some(),
            _ => true,
        };
        Some(TflMovie { id, skippable })
    }
}

pub fn tfl_tag(archive: &TagArchive, group: &[u8; 4], id: FourCC) -> Option<(u16, Vec<u8>)> {
    let e = archive.find_tag_by_id(FourCC(*group), id)?;
    Some((e.header.version as u16, archive.get_tag_data(e).ok()?))
}

fn tfl_mesh_prefix(archive: &TagArchive, id: FourCC) -> Option<Vec<u8>> {
    let e = archive.find_tag_by_id(FourCC(*b"mesh"), id)?;
    archive.read_tag_prefix(e, TflLevelHeader::HEADER_SIZE).ok()
}

pub fn tfl_string(archive: &TagArchive, id: FourCC, index: usize) -> Option<Vec<u8>> {
    let (version, d) = tfl_tag(archive, b"stli", id)?;
    let list = TflStringList::from_tag(id, version, &d).ok()?;
    (index < list.len()).then(|| list.get(index).to_vec())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TflLevel {
    pub id: FourCC,
    pub name: Vec<u8>,
}

pub fn level_name(archive: &TagArchive, id: FourCC, header: &TflLevelHeader) -> Vec<u8> {
    header
        .names
        .and_then(|n| tfl_string(archive, n, 0))
        .map(|s| style_codes(&s))
        .unwrap_or_else(|| {
            archive
                .find_tag_by_id(FourCC(*b"mesh"), id)
                .map_or_else(|| id.to_string(), |e| e.name.clone())
                .into_bytes()
        })
}

fn parse_level_order(name: &str) -> i16 {
    let bytes = name.as_bytes();
    let mut i = 0;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
        i += 1;
    }
    let negative = match bytes.get(i) {
        Some(b'-') => {
            i += 1;
            true
        }
        Some(b'+') => {
            i += 1;
            false
        }
        _ => false,
    };
    let mut value: i32 = 0;
    while let Some(&b) = bytes.get(i) {
        if !b.is_ascii_digit() {
            break;
        }
        value = value.wrapping_mul(10).wrapping_add(i32::from(b - b'0'));
        i += 1;
    }
    if negative {
        value = value.wrapping_neg();
    }
    value as i16
}

fn ordered_mesh_tags(archive: &TagArchive) -> Vec<&mandrake_tag::TagEntry> {
    let mesh = FourCC(*b"mesh");
    let mut seen = Vec::new();
    let mut ordered = Vec::new();
    for (index, entry) in archive
        .list_tags()
        .iter()
        .filter(|e| e.tag_type == mesh)
        .enumerate()
    {
        if seen.contains(&entry.tag_id) || UNLISTED_MESHES.contains(&entry.tag_id) {
            continue;
        }
        seen.push(entry.tag_id);
        ordered.push((
            parse_level_order(&entry.name),
            std::cmp::Reverse(index),
            entry,
        ));
    }
    ordered.sort_by_key(|&(order, rev_index, _)| (order, rev_index));
    ordered.into_iter().map(|(_, _, entry)| entry).collect()
}

pub fn solo_levels(
    archive: &TagArchive,
    prefs: &TflPrefs,
    all_levels: bool,
    include_secret: bool,
) -> Vec<TflLevel> {
    solo_levels_with_first(archive, prefs, None, all_levels, include_secret)
}

pub(crate) fn solo_levels_with_first(
    archive: &TagArchive,
    prefs: &TflPrefs,
    extra_first: Option<FourCC>,
    all_levels: bool,
    include_secret: bool,
) -> Vec<TflLevel> {
    let mut out = Vec::new();
    for e in ordered_mesh_tags(archive) {
        let Some(header) = archive
            .read_tag_prefix(e, TflLevelHeader::HEADER_SIZE)
            .ok()
            .and_then(|d| TflLevelHeader::from_mesh(&d))
        else {
            continue;
        };
        let open = all_levels
            || e.tag_id == TFL_FIRST_LEVEL
            || extra_first == Some(e.tag_id)
            || prefs.visited(e.tag_id);
        let secret_solo = all_levels
            && include_secret
            && header.flags != 0
            && header.flags & LEVEL_NET_TYPES == 0;
        let solo_ok = header.flags & LEVEL_SOLO != 0 || secret_solo;
        let hidden_ok = (all_levels && include_secret) || header.flags & LEVEL_HIDDEN == 0;
        if solo_ok && hidden_ok && open {
            out.push(TflLevel {
                id: e.tag_id,
                name: level_name(archive, e.tag_id, &header),
            });
        }
    }
    out
}

fn plugin_mesh_ids(path: &Path) -> Option<Vec<FourCC>> {
    let mut reader = mandrake_common::game_vfs()
        .open_reader(&path.to_string_lossy())
        .ok()?;
    let (_, tags) = mandrake_tag::tfl::gor::read_gor_directory(&mut reader).ok()??;
    let mesh = FourCC(*b"mesh");
    Some(
        tags.into_iter()
            .filter(|t| t.group == mesh)
            .map(|t| t.id)
            .collect(),
    )
}

fn first_plugin_solo_level(
    archive: &TagArchive,
    base_archive: Option<&TagArchive>,
    plugin_path: &Path,
) -> Option<FourCC> {
    let plugin_meshes = plugin_mesh_ids(plugin_path);
    let mesh = FourCC(*b"mesh");
    for e in ordered_mesh_tags(archive) {
        let Some(header) = archive
            .read_tag_prefix(e, TflLevelHeader::HEADER_SIZE)
            .ok()
            .and_then(|d| TflLevelHeader::from_mesh(&d))
        else {
            continue;
        };
        if header.flags & LEVEL_SOLO == 0 || header.flags & LEVEL_HIDDEN != 0 {
            continue;
        }
        let from_plugin = match plugin_meshes.as_deref() {
            Some(ids) => ids.contains(&e.tag_id),
            None => base_archive.is_some_and(|base| base.find_tag_by_id(mesh, e.tag_id).is_none()),
        };
        if from_plugin {
            return Some(e.tag_id);
        }
    }
    None
}

pub const LEVEL_NET_TYPES: u32 = 0xffff;

pub fn net_mapset_with_teams(
    archive: &TagArchive,
    name: &[u8],
) -> (crate::catalog::Campaign, Vec<crate::catalog::MaxTeams>) {
    let mut entries: Vec<crate::catalog::ListEntry> = Vec::new();
    let mut max_teams: Vec<crate::catalog::MaxTeams> = Vec::new();
    for e in ordered_mesh_tags(archive) {
        let Ok(data) = archive.read_tag_prefix(e, TflLevelHeader::HEADER_SIZE) else {
            continue;
        };
        let Some(header) = TflLevelHeader::from_mesh(&data) else {
            continue;
        };
        if header.flags & LEVEL_NET_TYPES == 0 || header.flags & LEVEL_HIDDEN != 0 {
            continue;
        }
        entries.push(crate::catalog::ListEntry {
            mesh: e.tag_id,
            name: crate::Text(level_name(archive, e.tag_id, &header)),
            flags: (header.flags & (LEVEL_NET_TYPES | LEVEL_TRADING | LEVEL_VETERANS))
                | rules::ENTRY_LISTED,
            order: entries.len() as i16,
            extra_flags: 0,
            plugin_checksum: NO_PLUGIN,
        });
        if let Some(b) = data
            .get(0x54..0x58)
            .and_then(|s| <[u8; 4]>::try_from(s).ok())
            && let Ok(most) = i16::try_from(i32::from_be_bytes(b))
        {
            max_teams.push(((NO_PLUGIN, e.tag_id), most));
        }
    }
    (
        crate::catalog::Campaign {
            name: crate::Text(name.to_vec()),
            checksum: NO_PLUGIN,
            plugins: Vec::new(),
            entries,
        },
        max_teams,
    )
}

pub fn net_mapset(archive: &TagArchive, name: &[u8]) -> crate::catalog::Campaign {
    net_mapset_with_teams(archive, name).0
}

pub const LEVEL_TRADING: u32 = 0x2_0000;
pub const LEVEL_VETERANS: u32 = 0x4_0000;

pub fn net_max_teams(archive: &TagArchive) -> Vec<crate::catalog::MaxTeams> {
    net_mapset_with_teams(archive, b"").1
}

pub fn coop_mapset(
    archive: &TagArchive,
    prefs: &TflPrefs,
    all_levels: bool,
) -> crate::net::NetMapset {
    crate::net::NetMapset {
        name: crate::Text(b"Myth: The Fallen Lords".to_vec()),
        plugin_names: Vec::new(),
        plugins: Vec::new(),
        maps: solo_levels(archive, prefs, all_levels, false)
            .into_iter()
            .enumerate()
            .map(|(i, level)| crate::net::NetMap {
                mesh: level.id,
                name: crate::Text(level.name),
                flags: LEVEL_SOLO | rules::ENTRY_LISTED,
                order: i as i16,
                max_teams: 0,
                plugins: Vec::new(),
            })
            .collect(),
    }
}

pub fn describe_net_game(archive: &TagArchive, game: &mut crate::films::FilmGame) {
    game.plugins_missing = false;
    game.plugins_present = true;
    let Some(mesh) = tfl_mesh_prefix(archive, game.mesh) else {
        game.map_name = None;
        return;
    };
    if let Some(header) = TflLevelHeader::from_mesh(&mesh) {
        game.map_name = Some(crate::Text(level_name(archive, game.mesh, &header)));
        game.art = header.pictures;
        game.art_plugins = Vec::new();
    }
    if let Some(b) = mesh.get(0x54..0x58) {
        game.starting_locations = i32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    }
}

pub fn films_dir(game_dir: &Path) -> PathBuf {
    game_dir.join("tags").join("Local").join("RECO")
}

pub fn look_up_film(archive: &TagArchive, game: &mut crate::films::FilmGame) {
    game.plugins_missing = false;
    game.plugins_present = true;
    game.map_name = None;
    game.version_of_id = i16::MAX;
    let Some(mesh) = tfl_mesh_prefix(archive, game.mesh) else {
        return;
    };
    let Some(header) = TflLevelHeader::from_mesh(&mesh) else {
        return;
    };
    game.map_name = Some(crate::Text(level_name(archive, game.mesh, &header)));
    game.art = header.pictures;
    if let Some(b) = mesh.get(0x54..0x58) {
        game.starting_locations = i32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TflPrologue {
    pub title: Vec<u8>,
    pub pictures: FourCC,
    pub text: Vec<u8>,
    pub caption: Option<Vec<u8>>,
    pub music: Option<FourCC>,
}

impl TflPrologue {
    pub fn of_level(archive: &TagArchive, level: FourCC) -> Option<Self> {
        let mesh = tfl_mesh_prefix(archive, level)?;
        let h = TflLevelHeader::from_mesh(&mesh)?;
        let pictures = h.pictures?;
        let narration = h.narration?;
        archive.find_tag_by_id(FourCC(*b".256"), pictures)?;
        let (version, text) = tfl_tag(archive, b"text", narration)?;
        let text =
            style_codes(&mandrake_tag::tfl::menus::tfl_text(narration, version, &text).ok()?);
        Some(Self {
            title: h
                .names
                .and_then(|n| tfl_string(archive, n, 0))
                .map(|s| style_codes(&s))
                .unwrap_or_default(),
            pictures,
            text,
            caption: h
                .caption
                .and_then(|c| tfl_string(archive, c, 0))
                .map(|s| style_codes(&s)),
            music: h.music,
        })
    }
}

pub fn style_codes(text: &[u8]) -> Vec<u8> {
    let mut out = text.to_vec();
    for i in 0..out.len().saturating_sub(1) {
        if out[i] == b'\\' && out[i + 1].is_ascii_alphabetic() {
            out[i] = b'|';
        }
    }
    out
}

pub const TFL_MAX_VISITED: usize = 300;

pub(crate) const NO_PLUGIN: i32 = -1;

pub trait LevelCarry: std::any::Any + std::fmt::Debug + Send {
    fn counts(&self) -> (usize, usize);
    fn as_any(&self) -> &dyn std::any::Any;
}

pub const TFL_PROGRESS_FILE: &str = "tfl-progress.txt";

pub fn epilogue_level(archive: &TagArchive, level: FourCC) -> Option<Level> {
    let mesh = tfl_mesh_prefix(archive, level)?;
    let h = TflLevelHeader::from_mesh(&mesh)?;
    Some(Level {
        post_art: h.post_art,
        next: h.next,
        alternate: h.alternative,
        ambient_win: h.epilogue_sound,
        ambient_loss: h.epilogue_sound,
        ..Level::new(level)
    })
}

pub struct TflGame {
    pub game_dir: PathBuf,
    pub archive: Arc<TagArchive>,
    base_archive: Option<Arc<TagArchive>>,
    pub external_plugins: Vec<mandrake_tag::tag_files::TflExternalPlugin>,
    pub active_plugin: Option<mandrake_tag::tag_files::TflExternalPlugin>,
    active_plugin_first_solo: Option<FourCC>,
    pub(crate) default_plugin_checksum: Option<u32>,
    pub prefs: TflPrefs,
    pub our_films: Option<PathBuf>,
    pub(crate) carry: Option<Box<dyn LevelCarry>>,
    pub(crate) carry_serial: u32,
    pub(crate) level: Option<(FourCC, i16)>,
    pub(crate) epilogue: Option<PostgameChoice>,
}

impl std::fmt::Debug for TflGame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TflGame")
            .field("game_dir", &self.game_dir)
            .field("prefs", &self.prefs)
            .field("our_films", &self.our_films)
            .field("carry", &self.carry)
            .field("level", &self.level)
            .finish_non_exhaustive()
    }
}

impl TflGame {
    pub fn new(game_dir: &Path, our_films: Option<PathBuf>) -> Result<Self, String> {
        let archive = mandrake_tag::tag_files::open_tfl_tags(game_dir)
            .map_err(|e| format!("TFL tags in {}: {e}", game_dir.display()))?;
        Ok(Self::with_shared_archive(
            game_dir,
            Arc::new(archive),
            TflPrefs::read(game_dir),
            our_films,
        ))
    }

    pub fn with(
        game_dir: &Path,
        archive: TagArchive,
        prefs: TflPrefs,
        our_films: Option<PathBuf>,
    ) -> Self {
        Self::with_shared_archive(game_dir, Arc::new(archive), prefs, our_films)
    }

    pub fn with_shared_archive(
        game_dir: &Path,
        archive: Arc<TagArchive>,
        prefs: TflPrefs,
        our_films: Option<PathBuf>,
    ) -> Self {
        let external_plugins = mandrake_tag::tag_files::tfl_external_plugins(game_dir);
        Self {
            game_dir: game_dir.to_path_buf(),
            archive,
            base_archive: None,
            external_plugins,
            active_plugin: None,
            active_plugin_first_solo: None,
            default_plugin_checksum: None,
            prefs,
            our_films,
            carry: None,
            carry_serial: 0,
            level: None,
            epilogue: None,
        }
    }

    pub fn active_plugin_path(&self) -> Option<&Path> {
        self.active_plugin.as_ref().map(|p| p.path.as_path())
    }

    pub fn active_plugin_first_solo(&self) -> Option<FourCC> {
        self.active_plugin_first_solo
    }

    pub fn switch_plugin(&mut self, checksum: u32, private_checksum: u32) -> Result<bool, String> {
        if checksum == private_checksum || checksum == mandrake_net::tfl::NO_PLUGIN {
            if self.active_plugin.take().is_some() {
                if let Some(base) = self.base_archive.take() {
                    self.archive = base;
                }
                self.active_plugin_first_solo = None;
                return Ok(true);
            }
            return Ok(false);
        }
        let Some(plugin) = self
            .external_plugins
            .iter()
            .find(|p| p.checksum == checksum)
            .cloned()
        else {
            return Err(format!(
                "unknown TFL external plugin checksum {checksum:08x}"
            ));
        };
        if self
            .active_plugin
            .as_ref()
            .is_some_and(|p| p.checksum == checksum)
        {
            return Ok(false);
        }
        let archive =
            mandrake_tag::tag_files::open_tfl_tags_with_plugin(&self.game_dir, Some(&plugin.path))
                .map_err(|e| format!("TFL plugin {}: {e}", plugin.name))?;
        if self.base_archive.is_none() {
            self.base_archive = Some(Arc::clone(&self.archive));
        }
        self.active_plugin_first_solo =
            first_plugin_solo_level(&archive, self.base_archive.as_deref(), &plugin.path);
        self.archive = Arc::new(archive);
        self.active_plugin = Some(plugin);
        Ok(true)
    }

    pub(crate) fn set_carry(&mut self, carry: Option<Box<dyn LevelCarry>>) {
        self.carry = carry;
        self.carry_serial = self.carry_serial.wrapping_add(1);
    }

    pub fn imported_progress(&self) -> Progress {
        let mut progress = Progress {
            visited: Vec::new(),
            difficulty: self.prefs.difficulty,
            ..Progress::default()
        };
        for &level in &self.prefs.visited {
            progress.mark_visited_up_to(level, NO_PLUGIN, TFL_MAX_VISITED);
        }
        progress
    }

    pub fn level_movie(&self, level: FourCC, index: usize) -> Option<TflMovie> {
        let mesh = tfl_mesh_prefix(&self.archive, level)?;
        let movie = TflLevelHeader::from_mesh(&mesh)?.movie(index)?;
        self.has_movie(movie.id).then_some(movie)
    }

    fn has_movie(&self, id: FourCC) -> bool {
        self.archive.find_tag_by_id(FourCC(*b"moov"), id).is_some()
    }

    pub fn movie_data(&self, id: FourCC) -> Option<Vec<u8>> {
        tfl_tag(&self.archive, b"moov", id).map(|(_, d)| d)
    }

    pub fn has_films(&self) -> bool {
        crate::films::tfl::has_films_of(self.our_films.as_deref(), &films_dir(&self.game_dir))
    }

    pub fn has_intro(&self) -> bool {
        self.has_movie(mandrake_tag::tfl::menus::TFL_INTRO_MOVIE)
    }

    pub fn difficulties(&self) -> Vec<Vec<u8>> {
        tfl_tag(&self.archive, b"stli", FourCC(*b"indl"))
            .and_then(|(v, d)| TflStringList::from_tag(FourCC(*b"indl"), v, &d).ok())
            .map(|l| l.strings)
            .unwrap_or_default()
    }

    pub fn film_folder(&self) -> crate::films::FilmFolder {
        let untitled = tfl_string(&self.archive, FourCC(*b"inrf"), 2)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| b"Untitled Replay".to_vec());
        crate::films::tfl::list_folders(
            self.our_films.as_deref(),
            &films_dir(&self.game_dir),
            untitled,
            |game| look_up_film(&self.archive, game),
        )
    }

    pub fn is_our_film(&self, path: &Path) -> bool {
        self.our_films
            .as_deref()
            .is_some_and(|ours| crate::films::is_direct_child(ours, path))
    }

    fn ours(&self) -> std::io::Result<&Path> {
        self.our_films.as_deref().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "no folder for our TFL films")
        })
    }

    pub fn save_last_film(&self, name: &[u8]) -> std::io::Result<Vec<u8>> {
        let ours = self.ours()?;
        let films = crate::films::tfl::films_of(Some(ours), &films_dir(&self.game_dir));
        let last = films
            .iter()
            .find(|f| {
                f.file_name
                    .eq_ignore_ascii_case(crate::films::tfl::LAST_RECORDING_FILE)
            })
            .ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::NotFound, "no last recording")
            })?;
        let taken: Vec<FourCC> = films.iter().map(|f| f.header.tag_id).collect();
        crate::films::tfl::save_last_film(ours, &last.path, name, &taken)
    }

    pub fn delete_film(&self, file_name: &[u8]) -> std::io::Result<()> {
        crate::films::tfl::delete_film(self.ours()?, file_name)
    }

    pub fn rename_film(&self, file_name: &[u8], name: &[u8]) -> std::io::Result<Vec<u8>> {
        let ours = self.ours()?;
        let names: Vec<Vec<u8>> =
            crate::films::tfl::films_of(Some(ours), &films_dir(&self.game_dir))
                .into_iter()
                .map(|f| f.file_name)
                .collect();
        crate::films::tfl::rename_film(ours, file_name, name, &names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferences_read_as_the_exe_keeps_them() {
        let mut f = vec![0u8; PREFS_HEADER + 0x4cc];
        let d = &mut f[PREFS_HEADER..];
        d[0x04..0x08].copy_from_slice(&1i32.to_be_bytes());
        d[0x14..0x16].copy_from_slice(&3i16.to_be_bytes());
        d[0x16..0x18].copy_from_slice(&2i16.to_be_bytes());
        d[0x18..0x20].copy_from_slice(b"ambu00tm");
        let p = TflPrefs::from_file(&f);
        assert!(p.menu_background2);
        assert_eq!(p.difficulty, 3);
        assert_eq!(p.visited, [FourCC(*b"ambu"), FourCC(*b"00tm")]);
        assert!(p.visited(FourCC(*b"00tm")) && !p.visited(FourCC(*b"rend")));
        assert_eq!(TflPrefs::from_file(&[]), TflPrefs::default());
    }

    #[test]
    fn narration_styles_become_the_fonts_codes() {
        assert_eq!(
            style_codes(b"\\iWednesday\\p a\\ b\\"),
            b"|iWednesday|p a\\ b\\"
        );
    }

    #[test]
    fn a_levels_movies_and_what_skips_them() {
        let mut d = vec![0xffu8; 0x110];
        d[0x4c..0x50].copy_from_slice(&0u32.to_be_bytes());
        d[0xa4..0xa8].copy_from_slice(b"01cr");
        d[0xa8..0xac].copy_from_slice(b"99ep");
        d[0xac..0xb0].copy_from_slice(b"lose");
        let h = TflLevelHeader::from_mesh(&d).unwrap();
        let movie = |h: &TflLevelHeader, i| h.movie(i).map(|m| (m.id, m.skippable));
        assert_eq!(
            movie(&h, rules::PREGAME_FILM),
            Some((FourCC(*b"01cr"), true))
        );
        assert_eq!(movie(&h, rules::WIN_FILM), Some((FourCC(*b"99ep"), false)));
        assert_eq!(movie(&h, rules::LOSS_FILM), Some((FourCC(*b"lose"), false)));
        assert_eq!(h.movie(3), None);
        d[0x9c..0xa0].copy_from_slice(b"next");
        d[0xa0..0xa4].copy_from_slice(b"altn");
        let h = TflLevelHeader::from_mesh(&d).unwrap();
        assert_eq!(movie(&h, rules::WIN_FILM), Some((FourCC(*b"99ep"), true)));
        assert_eq!(movie(&h, rules::LOSS_FILM), Some((FourCC(*b"lose"), true)));
        d[0xa4..0xb0].fill(0xff);
        let h = TflLevelHeader::from_mesh(&d).unwrap();
        assert!((0..3).all(|i| h.movie(i).is_none()));
    }

    #[test]
    fn a_level_header_reads_its_tags() {
        let mut d = vec![0u8; 0x104];
        d[0x4c..0x50].copy_from_slice(&LEVEL_SOLO.to_be_bytes());
        d[0x8c..0x90].copy_from_slice(b"01lv");
        d[0x94..0x98].copy_from_slice(b"01pr");
        d[0xb0..0xb4].copy_from_slice(b"01tx");
        d[0xfc..0x100].copy_from_slice(&[0xff; 4]);
        d[0x100..0x104].copy_from_slice(b"01mu");
        let h = TflLevelHeader::from_mesh(&d).unwrap();
        assert_eq!(h.flags, LEVEL_SOLO);
        assert_eq!(h.names, Some(FourCC(*b"01lv")));
        assert_eq!(h.caption, None);
        assert_eq!(h.music, Some(FourCC(*b"01mu")));
        assert!(TflLevelHeader::from_mesh(&d[..0x40]).is_none());
    }

    #[test]
    fn solo_levels_shift_and_secret_unlock() {
        use mandrake_tag::header::encode_c_string;
        use mandrake_tag::tfl::gor::GorTagHeader;

        let mesh_tag = |name: &str, id: [u8; 4], flags: u32| {
            let mut data = vec![0u8; 0x110];
            data[0x4c..0x50].copy_from_slice(&flags.to_be_bytes());
            let hdr = GorTagHeader {
                name: name.to_owned(),
                name_bytes: encode_c_string(name),
                group: FourCC(*b"mesh"),
                id: FourCC(id),
                reserved: 0,
                version: 7,
                unknown_2c: 0,
                flags: 0,
                offset: 0,
                size: data.len() as u32,
                user_data: 0,
            };
            (hdr, data)
        };
        let archive = TagArchive::from_tfl_tags(
            "synthetic",
            vec![
                mesh_tag("00 training map", *b"00tm", LEVEL_SOLO | LEVEL_HIDDEN),
                mesh_tag("01 crows bridge", *b"ambu", LEVEL_SOLO),
                mesh_tag("02 traitor", *b"rend", LEVEL_SOLO),
                mesh_tag("18 a long awaited party", *b"18al", 0x001c_0000),
                mesh_tag("51 desert", *b"de#1", 0x01a1),
                mesh_tag("63 unlisted", *b"2 ml", LEVEL_SOLO | LEVEL_HIDDEN),
            ],
        );
        let prefs = TflPrefs::default();
        let ids = |all, secret| -> Vec<FourCC> {
            solo_levels(&archive, &prefs, all, secret)
                .into_iter()
                .map(|l| l.id)
                .collect()
        };
        assert_eq!(ids(false, false), [FourCC(*b"ambu")]);
        assert_eq!(ids(false, true), [FourCC(*b"ambu")]);
        assert_eq!(ids(true, false), [FourCC(*b"ambu"), FourCC(*b"rend")]);
        assert_eq!(
            ids(true, true),
            [
                FourCC(*b"00tm"),
                FourCC(*b"ambu"),
                FourCC(*b"rend"),
                FourCC(*b"18al"),
            ]
        );
    }

    #[test]
    fn tfl_level_ordering_uses_atoi_prefix_with_lifo_ties_and_style_codes() {
        use mandrake_tag::header::encode_c_string;
        use mandrake_tag::tfl::gor::GorTagHeader;

        assert_eq!(parse_level_order("01 crows bridge"), 1);
        assert_eq!(parse_level_order(" \t+51 desert"), 51);
        assert_eq!(parse_level_order("-3 intro"), -3);
        assert_eq!(parse_level_order("zm26 prologue"), 0);
        assert_eq!(parse_level_order(""), 0);

        let make_tag = |group: [u8; 4], id: [u8; 4], name: &str, version: u16, data: Vec<u8>| {
            let hdr = GorTagHeader {
                name: name.to_owned(),
                name_bytes: encode_c_string(name),
                group: FourCC(group),
                id: FourCC(id),
                reserved: 0,
                version,
                unknown_2c: 0,
                flags: 0,
                offset: 0,
                size: data.len() as u32,
                user_data: 0,
            };
            (hdr, data)
        };
        let make_mesh = |name: &str,
                         id: [u8; 4],
                         flags: u32,
                         names_id: Option<[u8; 4]>,
                         pictures: Option<[u8; 4]>,
                         narration: Option<[u8; 4]>,
                         caption: Option<[u8; 4]>| {
            let mut data = vec![0xffu8; 0x110];
            data[0x4c..0x50].copy_from_slice(&flags.to_be_bytes());
            data[0x54..0x58].copy_from_slice(&4i32.to_be_bytes());
            if let Some(n) = names_id {
                data[0x8c..0x90].copy_from_slice(&n);
            }
            if let Some(p) = pictures {
                data[0x94..0x98].copy_from_slice(&p);
            }
            if let Some(t) = narration {
                data[0xb0..0xb4].copy_from_slice(&t);
            }
            if let Some(c) = caption {
                data[0xfc..0x100].copy_from_slice(&c);
            }
            make_tag(*b"mesh", id, name, 7, data)
        };

        let base = TagArchive::from_tfl_tags(
            "base",
            vec![
                make_mesh(
                    "01 crows bridge",
                    *b"ambu",
                    LEVEL_SOLO,
                    Some(*b"01st"),
                    None,
                    None,
                    None,
                ),
                make_mesh(
                    "02 willow creek",
                    *b"02wc",
                    LEVEL_SOLO,
                    Some(*b"02st"),
                    None,
                    None,
                    None,
                ),
                make_mesh("51 desert", *b"51de", 0x0001, None, None, None, None),
                make_mesh("61 gimble", *b"61gi", 0x0001, None, None, None, None),
                make_tag(*b"stli", *b"01st", "01", 1, b"Crow's Bridge\0".to_vec()),
                make_tag(*b"stli", *b"02st", "02", 1, b"Willow Creek\0".to_vec()),
            ],
        );
        let plugin = TagArchive::from_tfl_tags(
            "plugin",
            vec![
                make_mesh(
                    "zm00 credits",
                    *b"zm00",
                    LEVEL_SOLO,
                    Some(*b"zs00"),
                    None,
                    None,
                    None,
                ),
                make_mesh(
                    "zm01 epilogue",
                    *b"zm01",
                    LEVEL_SOLO,
                    Some(*b"zs01"),
                    None,
                    None,
                    None,
                ),
                make_mesh(
                    "zm25 strand",
                    *b"zm25",
                    LEVEL_SOLO,
                    Some(*b"zs25"),
                    None,
                    None,
                    None,
                ),
                make_mesh(
                    "zm26 prologue",
                    *b"zm26",
                    LEVEL_SOLO,
                    Some(*b"zs26"),
                    Some(*b"zp26"),
                    Some(*b"zt26"),
                    Some(*b"zc26"),
                ),
                make_mesh("arena_a", *b"mpa0", 0x0003, None, None, None, None),
                make_mesh("arena_b", *b"mpb0", 0x0003, None, None, None, None),
                make_tag(
                    *b"stli",
                    *b"zs00",
                    "zs00",
                    0,
                    b"\\i~ Credits ~\\p\0".to_vec(),
                ),
                make_tag(*b"stli", *b"zs01", "zs01", 0, b"\\i~ Epilogue ~\0".to_vec()),
                make_tag(
                    *b"stli",
                    *b"zs25",
                    "zs25",
                    0,
                    b"On the road to Strand\0".to_vec(),
                ),
                make_tag(*b"stli", *b"zs26", "zs26", 1, b"\\i~ Prologue ~\0".to_vec()),
                make_tag(*b"stli", *b"zc26", "zc26", 0, b"\\iCaption\\p\0".to_vec()),
                make_tag(*b"text", *b"zt26", "zt26", 0, b"\\iNarration\\p\0".to_vec()),
                make_tag(*b".256", *b"zp26", "zp26", 4, vec![0; 16]),
            ],
        );
        let archive = base.with_overrides(vec![plugin]);

        let solo = solo_levels(&archive, &TflPrefs::default(), true, false);
        let solo_summary: Vec<(FourCC, Vec<u8>)> =
            solo.into_iter().map(|l| (l.id, l.name)).collect();
        assert_eq!(
            solo_summary,
            [
                (FourCC(*b"zm26"), b"|i~ Prologue ~".to_vec()),
                (FourCC(*b"zm25"), b"On the road to Strand".to_vec()),
                (FourCC(*b"zm01"), b"|i~ Epilogue ~".to_vec()),
                (FourCC(*b"zm00"), b"|i~ Credits ~|p".to_vec()),
                (FourCC(*b"ambu"), b"Crow's Bridge".to_vec()),
                (FourCC(*b"02wc"), b"Willow Creek".to_vec()),
            ]
        );

        let (net, _) = net_mapset_with_teams(&archive, b"TFL");
        let net_ids: Vec<FourCC> = net.entries.iter().map(|e| e.mesh).collect();
        assert_eq!(
            net_ids,
            [
                FourCC(*b"mpb0"),
                FourCC(*b"mpa0"),
                FourCC(*b"51de"),
                FourCC(*b"61gi"),
            ]
        );
        let net_maps = crate::net::net_maps(&net.entries, LEVEL_NET_TYPES);
        let net_map_ids: Vec<FourCC> = net_maps.iter().map(|m| m.mesh).collect();
        assert_eq!(net_map_ids, net_ids);

        let prologue = TflPrologue::of_level(&archive, FourCC(*b"zm26")).unwrap();
        assert_eq!(prologue.title, b"|i~ Prologue ~");
        assert_eq!(prologue.text, b"|iNarration|p");
        assert_eq!(prologue.caption.as_deref(), Some(&b"|iCaption|p"[..]));
    }

    #[test]
    fn tfl_is_our_film_rejects_parent_and_traversal_paths() {
        let ours = PathBuf::from("/virtual/tfl-films");
        let archive = TagArchive::from_tfl_tags("empty", Vec::new());
        let game = TflGame::with(
            Path::new("/virtual/tfl"),
            archive,
            TflPrefs::default(),
            Some(ours.clone()),
        );
        assert!(game.is_our_film(&ours.join("demo")));
        assert!(!game.is_our_film(&ours.join("..")));
        assert!(!game.is_our_film(&ours.join(".")));
        assert!(!game.is_our_film(&ours));
        assert!(!game.is_our_film(&ours.join("sub/demo")));
        assert!(!game.is_our_film(&ours.join("../install/demo")));
    }

    struct RangeTrackingReader {
        cursor: std::io::Cursor<Vec<u8>>,
        ranges: std::sync::Arc<std::sync::Mutex<Vec<(u64, u64)>>>,
    }

    impl std::io::Read for RangeTrackingReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let start = self.cursor.position();
            let n = self.cursor.read(buf)?;
            if n > 0 {
                self.ranges.lock().unwrap().push((start, start + n as u64));
            }
            Ok(n)
        }
    }

    impl std::io::Seek for RangeTrackingReader {
        fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
            self.cursor.seek(pos)
        }
    }

    #[test]
    fn tfl_mesh_queries_use_read_tag_prefix() {
        use mandrake_tag::archive_writer::{MonolithTag, write_monolith};
        use mandrake_tag::header::{SBMonoHeader, SBTagHeader, encode_c_string};

        let mono_header = SBMonoHeader {
            r#type: 1,
            version: 2,
            name: encode_c_string("synthetic"),
            description: [0; 64],
            entry_tag_count: 0,
            tag_list_count: 0,
            checksum: [0; 4],
            flags: 0,
            size: 0,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: SBMonoHeader::SIG_DNG2,
        };
        let tag_header = |name: &str, group: [u8; 4], id: [u8; 4], version: i16| SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: encode_c_string(name),
            tag_type: FourCC(group),
            tag_id: FourCC(id),
            tag_data_offset: 0,
            tag_data_size: 0,
            user_data: 0,
            version,
            destination: 0,
            owner_index: 0,
            signature: SBTagHeader::SIGNATURE,
        };

        let make_mesh = |name: &str, id: [u8; 4], flags: u32, start_locs: i32| {
            let mut data = vec![0xabu8; 64 * 1024];
            data[0x4c..0x50].copy_from_slice(&flags.to_be_bytes());
            data[0x54..0x58].copy_from_slice(&start_locs.to_be_bytes());
            data[0x8c..0x90].fill(0xff);
            data[0x90..0x94].copy_from_slice(b"01ep");
            data[0x94..0x98].copy_from_slice(b"01pr");
            data[0x9c..0xa0].copy_from_slice(b"rend");
            data[0xa0..0xa4].fill(0xff);
            data[0xa4..0xa8].copy_from_slice(b"01cr");
            data[0xa8..0xb0].fill(0xff);
            data[0xb0..0xb4].fill(0xff);
            data[0xfc..0x104].fill(0xff);
            data[0x108..0x10c].copy_from_slice(b"01es");
            MonolithTag {
                header: tag_header(name, *b"mesh", id, 7),
                data,
            }
        };

        let bytes = write_monolith(
            &mono_header,
            &[],
            &[
                make_mesh("01 crows bridge", *b"ambu", LEVEL_SOLO, 2),
                make_mesh("51 desert", *b"de#1", 0x01a1, 4),
                MonolithTag {
                    header: tag_header("01 movie", *b"moov", *b"01cr", 1),
                    data: vec![1, 2, 3, 4],
                },
            ],
        )
        .unwrap();

        let ranges = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let archive = TagArchive::from_reader(Box::new(RangeTrackingReader {
            cursor: std::io::Cursor::new(bytes),
            ranges: std::sync::Arc::clone(&ranges),
        }))
        .unwrap();
        let mesh_spans: Vec<(u64, u64)> = archive
            .list_tags()
            .iter()
            .filter(|e| e.tag_type == FourCC(*b"mesh"))
            .map(|e| (u64::from(e.offset), u64::from(e.offset) + u64::from(e.size)))
            .collect();
        ranges.lock().unwrap().clear();

        let solo = solo_levels(&archive, &TflPrefs::default(), true, false);
        assert_eq!(solo.len(), 1);
        assert_eq!(solo[0].id, FourCC(*b"ambu"));

        let (net, max_teams) = net_mapset_with_teams(&archive, b"TFL");
        assert_eq!(net.entries.len(), 1);
        assert_eq!(max_teams, [((NO_PLUGIN, FourCC(*b"de#1")), 4)]);

        let mut film = crate::films::FilmGame {
            mesh: FourCC(*b"ambu"),
            ..crate::films::FilmGame::default()
        };
        describe_net_game(&archive, &mut film);
        assert_eq!(film.starting_locations, 2);
        assert_eq!(film.art, Some(FourCC(*b"01pr")));

        look_up_film(&archive, &mut film);
        assert_eq!(film.starting_locations, 2);
        assert!(epilogue_level(&archive, FourCC(*b"ambu")).is_some());

        let game = TflGame::with(
            Path::new("/virtual/tfl"),
            archive,
            TflPrefs::default(),
            None,
        );
        assert_eq!(
            game.level_movie(FourCC(*b"ambu"), rules::PREGAME_FILM),
            Some(TflMovie {
                id: FourCC(*b"01cr"),
                skippable: true,
            })
        );

        let recorded = ranges.lock().unwrap();
        assert!(!recorded.is_empty());
        for &(start, end) in recorded.iter() {
            for &(mesh_start, mesh_end) in &mesh_spans {
                if start < mesh_end && end > mesh_start {
                    assert!(
                        end <= mesh_start + TflLevelHeader::HEADER_SIZE as u64,
                        "read [{start}..{end}) crossed TFL mesh header boundary {}",
                        mesh_start + TflLevelHeader::HEADER_SIZE as u64
                    );
                }
            }
        }
    }
}
