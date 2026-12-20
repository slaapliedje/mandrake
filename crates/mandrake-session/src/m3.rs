use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use mandrake_common::{FourCC, game_options};
use mandrake_net::game_description::{GameDescription, MAX_PLAYERS, Plugin};
use mandrake_net::m3::M3_HOST_OBSERVER;
use mandrake_rec::m3::M3RecordingHeader;
use mandrake_rec::saved_game::Snapshot;
use mandrake_tag::TagArchive;
use mandrake_tag::dialog::parse_stli_lines_raw;
use mandrake_tag::header::SBMonoHeader;
use mandrake_tag::m3::M3MeshHeader;
use tracing::info;

use crate::action::LevelStart;
use crate::catalog::{Campaign, Level, ListEntry, MaxTeams};
use crate::films::{FilmFile, FilmFolder, FilmGame, FilmPlugin, csstrcmp};
use crate::net::{NetMap, NetMapset};
use crate::progress::Progress;
use crate::rules::{self, PostgameChoice};
use crate::saves::{SaveFile, SaveFolder};
use crate::screen::{Briefing, Difficulty, Narration};
use crate::text::Text;
use crate::tfl::LevelCarry;

pub const M3_TRAINING_LEVEL: FourCC = FourCC(*b"00tr");
pub const M3_FIRST_LEVEL: FourCC = FourCC(*b"01yu");
pub const M3_SECRET_LEVEL: FourCC = FourCC(*b"01ys");
pub const M3_CUTSCENE_LEVEL: FourCC = FourCC(*b"07cm");
pub const M3_LAST_LEVEL: FourCC = FourCC(*b"25tr");
pub const M3_DEFAULT_MP_MESH: FourCC = FourCC(*b"20ca");
pub const M3_DEFAULT_MP_MAP_NAME: &[u8] = b"For Carnage Apply Within";
pub const M3_BASE_MAPSET_NAME: &[u8] = b"Myth III: The Wolf Age";
pub const M3_GAME_TYPE_COUNT: usize = 14;
pub const M3_SOLO_GAME_TYPE: i16 = 13;
pub const M3_CAMPAIGN_END_ART: FourCC = FourCC(*b"epil");
pub const M3_CAMPAIGN_END_TEXT: FourCC = FourCC(*b"epil");
pub const M3_CAMPAIGN_END_CUTSCENE: FourCC = FourCC(*b"cx15");
pub const M3_PROGRESS_FILE: &str = "m3-progress.txt";
pub const M3_MAX_VISITED: usize = 300;
pub const M3_LAST_RECORDING_FILE: &[u8] = b"Last Recording";

pub const LEVEL_NET_TYPES: u32 = 0xffff;
pub const LEVEL_SOLO: u32 = 0x1_0000;
pub const LEVEL_TRADING: u32 = 0x2_0000;
pub const LEVEL_VETERANS: u32 = 0x4_0000;
pub const LEVEL_LISTED: u32 = 0x10_0000;
pub const LEVEL_HIDDEN: u32 = 0x80_0000;
pub(crate) const NO_PLUGIN: i32 = -1;

const DEFAULT_GAME_TYPE_NAMES: [&[u8]; M3_GAME_TYPE_COUNT] = [
    b"Body Count",
    b"Steal the Bacon",
    b"Last Man on the Hill",
    b"Scavenger Hunt",
    b"Flag Rally",
    b"Capture the Flag",
    b"Balls on Parade",
    b"Territories",
    b"Captures",
    b"King of the Hill",
    b"Stampede!",
    b"Assassin",
    b"Hunting",
    b"None",
];

const DEFAULT_DIFFICULTY_NAMES: [&[u8]; 5] =
    [b"Timid", b"Simple", b"Normal", b"Heroic", b"Legendary"];

const TICKS_PER_SECOND: i32 = 30;
const TICKS_PER_MINUTE: i32 = 60 * TICKS_PER_SECOND;

const INGO_UNTIMED: usize = 6;
const INGO_UNIT_TRADING: usize = 20;
const INGO_VETERANS: usize = 21;
const INGO_TEAMS: usize = 22;
const INGO_NO_ALLIANCES: usize = 23;
const INGO_HOST_OBSERVER: usize = 24;
const INGO_NO_OVERHEAD_MAP: usize = 25;
const INGO_DEATHMATCH: usize = 26;
const INGO_TIME_LIMIT: usize = 28;
const INGO_PLANNING_MINUTES: usize = 29;
const INGO_PLANNING_SECONDS: usize = 30;
const INGO_DIFFICULTY: usize = 31;
const INGO_STARTING_LOCATIONS: usize = 32;

const PREFS_HEADER: usize = 0x40;
const PREFS_GROUP_AT: usize = 0x24;
const PREFS_DATA_OFFSET_AT: usize = 0x2c;
const PREFS_DEFAULT_DIFFICULTY: i16 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3Prefs {
    pub flags: u32,
    pub difficulty: i16,
    pub visited: Vec<FourCC>,
}

impl Default for M3Prefs {
    fn default() -> Self {
        Self {
            flags: 0,
            difficulty: PREFS_DEFAULT_DIFFICULTY,
            visited: Vec::new(),
        }
    }
}

impl M3Prefs {
    pub fn read(game_dir: &Path) -> Self {
        let path = game_dir.join("preferences").join("game");
        match mandrake_common::game_vfs().read_file(&path.to_string_lossy()) {
            Ok(data) => Self::from_file(&data),
            Err(e) => {
                info!(
                    "Myth III menus: no preferences ({}: {e}); using defaults",
                    path.display()
                );
                Self::default()
            }
        }
    }

    pub fn from_file(file: &[u8]) -> Self {
        if file.get(PREFS_GROUP_AT..PREFS_GROUP_AT + 8) != Some(b"prefgame".as_slice()) {
            return Self::default();
        }
        let data_offset = file
            .get(PREFS_DATA_OFFSET_AT..PREFS_DATA_OFFSET_AT + 4)
            .and_then(|b| <[u8; 4]>::try_from(b).ok())
            .map(|b| u32::from_be_bytes(b) as usize)
            .unwrap_or(PREFS_HEADER)
            .max(PREFS_HEADER);
        let Some(body) = file.get(data_offset..) else {
            return Self::default();
        };
        if body.len() < 8 {
            return Self::default();
        }
        let flags = u32::from_be_bytes([body[0], body[1], body[2], body[3]]);
        let raw_diff = i16::from_be_bytes([body[4], body[5]]);
        let difficulty = if (0..5).contains(&raw_diff) {
            raw_diff
        } else {
            PREFS_DEFAULT_DIFFICULTY
        };
        let count = (u16::from_be_bytes([body[6], body[7]]) as usize).min(M3_MAX_VISITED);
        let mut visited = Vec::with_capacity(count);
        for i in 0..count {
            let off = 8 + i * 4;
            let Some(bytes) = body.get(off..off + 4) else {
                break;
            };
            let id = FourCC([bytes[0], bytes[1], bytes[2], bytes[3]]);
            if bytes != [0; 4] && bytes != [0xff; 4] && !visited.contains(&id) {
                visited.push(id);
            }
        }
        Self {
            flags,
            difficulty,
            visited,
        }
    }

    pub fn visited(&self, level: FourCC) -> bool {
        self.visited.contains(&level)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3LevelHeader {
    pub flags: u32,
    pub starting_locations: i32,
    pub string_list_tag: Option<FourCC>,
    pub pregame_art: Option<FourCC>,
    pub overhead_map: Option<FourCC>,
    pub next_mesh: Option<FourCC>,
    pub narration_audio: Option<FourCC>,
    pub journal_text: Option<FourCC>,
    pub hints_stli: Option<FourCC>,
    pub level_picture_256: Option<FourCC>,
    pub briefing_map_x: i32,
    pub briefing_map_y: i32,
    pub briefing_zoom_duration_fp: i32,
    pub campaign_flags: u32,
    pub victory_jpeg: Option<FourCC>,
    pub defeat_jpeg: Option<FourCC>,
    pub victory_text: Option<FourCC>,
    pub defeat_text: Option<FourCC>,
    pub victory_audio: Option<FourCC>,
    pub defeat_audio: Option<FourCC>,
    pub victory_scroll_step_ticks: u16,
    pub defeat_scroll_step_ticks: u16,
    pub pre_briefing_cutscenes: [Option<FourCC>; 2],
    pub post_briefing_cutscene: Option<FourCC>,
}

impl M3LevelHeader {
    pub fn from_mesh(data: &[u8]) -> Option<Self> {
        let h = M3MeshHeader::from_bytes(data).ok()?;
        let victory_scroll_step_ticks = data
            .get(0x240..0x242)
            .map_or(0, |b| u16::from_be_bytes([b[0], b[1]]));
        let defeat_scroll_step_ticks = data
            .get(0x242..0x244)
            .map_or(0, |b| u16::from_be_bytes([b[0], b[1]]));
        Some(Self {
            flags: h.flags,
            starting_locations: h.starting_locations,
            string_list_tag: h.string_list_tag,
            pregame_art: h.overhead_map_tag,
            overhead_map: h.map_art_tag,
            next_mesh: h.next_mesh,
            narration_audio: h.narration_audio,
            journal_text: h.journal_text_tag,
            hints_stli: h.hints_stli,
            level_picture_256: h.level_picture_256,
            briefing_map_x: h.briefing_map_x,
            briefing_map_y: h.briefing_map_y,
            briefing_zoom_duration_fp: h.briefing_zoom_duration_fp,
            campaign_flags: h.campaign_flags,
            victory_jpeg: h.victory_jpeg,
            defeat_jpeg: h.defeat_jpeg,
            victory_text: h.victory_text,
            defeat_text: h.defeat_text,
            victory_audio: h.victory_audio,
            defeat_audio: h.defeat_audio,
            victory_scroll_step_ticks,
            defeat_scroll_step_ticks,
            pre_briefing_cutscenes: h.pre_briefing_cutscenes,
            post_briefing_cutscene: h.post_briefing_cutscene,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3CutsceneSlide {
    pub jpeg: FourCC,
    pub hold_ticks: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3Cutscene {
    pub tag: FourCC,
    pub audio: Option<FourCC>,
    pub text: Option<Text>,
    pub scroll_step_ticks: i32,
    pub slides: Vec<M3CutsceneSlide>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum M3AfterCutscene {
    PreBriefing {
        level: FourCC,
        difficulty: i16,
        start: LevelStart,
        remaining: Vec<M3Cutscene>,
        post: Option<M3Cutscene>,
    },
    PostBriefing {
        level: FourCC,
        difficulty: i16,
        start: LevelStart,
    },
    CampaignEnd,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3Level {
    pub id: FourCC,
    pub name: Vec<u8>,
    pub subtitle: Vec<u8>,
    pub preview: Option<FourCC>,
    pub selectable: bool,
    pub listed: bool,
    pub order: i16,
}

pub fn m3_tag(archive: &TagArchive, group: &[u8; 4], id: FourCC) -> Option<Vec<u8>> {
    let entry = archive.find_tag_by_id(FourCC(*group), id)?;
    archive.get_tag_data(entry).ok()
}

pub fn m3_string_lines(archive: &TagArchive, id: FourCC) -> Vec<Vec<u8>> {
    let Some(data) = m3_tag(archive, b"stli", id) else {
        return Vec::new();
    };
    parse_stli_lines_raw(&data)
}

pub fn m3_string(archive: &TagArchive, id: FourCC, index: usize) -> Option<Vec<u8>> {
    m3_string_lines(archive, id).into_iter().nth(index)
}

pub fn m3_text(archive: &TagArchive, id: FourCC) -> Option<Vec<u8>> {
    let mut data = m3_tag(archive, b"text", id)?;
    while data.last() == Some(&0) {
        data.pop();
    }
    Some(data)
}

pub fn level_header(archive: &TagArchive, id: FourCC) -> Option<M3LevelHeader> {
    let entry = archive.find_tag_by_id(FourCC(*b"mesh"), id)?;
    let data = archive
        .read_tag_prefix(entry, M3MeshHeader::HEADER_SIZE)
        .ok()?;
    M3LevelHeader::from_mesh(&data)
}

pub fn level_name(archive: &TagArchive, id: FourCC, header: &M3LevelHeader) -> Vec<u8> {
    header
        .string_list_tag
        .and_then(|stli| m3_string(archive, stli, 0))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            archive
                .find_tag_by_id(FourCC(*b"mesh"), id)
                .map_or_else(|| id.to_string(), |e| e.name.clone())
                .into_bytes()
        })
}

pub fn level_subtitle(archive: &TagArchive, header: &M3LevelHeader) -> Vec<u8> {
    header
        .string_list_tag
        .and_then(|stli| m3_string(archive, stli, 1))
        .unwrap_or_default()
}

pub fn level_hints(archive: &TagArchive, id: FourCC) -> Vec<Text> {
    let Some(header) = level_header(archive, id) else {
        return Vec::new();
    };
    let Some(stli) = header.hints_stli else {
        return Vec::new();
    };
    m3_string_lines(archive, stli)
        .into_iter()
        .filter(|l| !l.is_empty())
        .map(Text)
        .collect()
}

pub fn level_briefing(archive: &TagArchive, level: FourCC) -> Option<Briefing> {
    let header = level_header(archive, level)?;
    let art = header.pregame_art?;
    let text_tag = header.journal_text?;
    archive.find_tag_by_id(FourCC(*b".256"), art)?;
    let text = m3_text(archive, text_tag)?;
    let title = level_name(archive, level, &header);
    Some(Briefing {
        art: Some(art),
        art_plugins: Vec::new(),
        title: Text(title),
        text: Text(text),
        captions: Vec::new(),
        narration: Some(level),
    })
}

fn trim_stli_line(raw: &[u8]) -> &[u8] {
    let mut s = raw;
    while let Some(&b) = s.first() {
        if b == 0 || b.is_ascii_whitespace() {
            s = &s[1..];
        } else {
            break;
        }
    }
    while let Some(&b) = s.last() {
        if b == 0 || b.is_ascii_whitespace() {
            s = &s[..s.len() - 1];
        } else {
            break;
        }
    }
    s
}

fn parse_fourcc_bytes(raw: &[u8]) -> Option<FourCC> {
    let s = trim_stli_line(raw);
    if s.len() == 4 {
        Some(FourCC([s[0], s[1], s[2], s[3]]))
    } else {
        None
    }
}

pub fn parse_m3_cutscene(archive: &TagArchive, tag: FourCC) -> Option<M3Cutscene> {
    let lines = m3_string_lines(archive, tag);
    if lines.len() < 4 {
        return None;
    }
    let audio = parse_fourcc_bytes(&lines[0]);
    let text = parse_fourcc_bytes(&lines[1])
        .and_then(|text_id| m3_text(archive, text_id))
        .filter(|t| !t.is_empty())
        .map(Text);
    let scroll_step_ticks = std::str::from_utf8(trim_stli_line(&lines[2]))
        .ok()
        .and_then(|s| s.parse::<i32>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(5);

    let mut slides = Vec::new();
    for line in &lines[3..] {
        let trimmed = trim_stli_line(line);
        if trimmed.len() < 6 {
            continue;
        }
        let jpeg = FourCC([trimmed[0], trimmed[1], trimmed[2], trimmed[3]]);
        let ticks_str = std::str::from_utf8(trim_stli_line(&trimmed[5..])).ok();
        let Some(hold_ticks) = ticks_str.and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        if hold_ticks == 0 {
            continue;
        }
        slides.push(M3CutsceneSlide { jpeg, hold_ticks });
    }
    if slides.is_empty() {
        return None;
    }
    Some(M3Cutscene {
        tag,
        audio,
        text,
        scroll_step_ticks,
        slides,
    })
}

pub fn postgame_text(archive: &TagArchive, level: FourCC, won: bool) -> Option<Vec<u8>> {
    let header = level_header(archive, level)?;
    let tag = if won {
        header.victory_text
    } else {
        header.defeat_text
    }?;
    m3_text(archive, tag)
}

pub fn campaign_chain(archive: &TagArchive) -> Vec<FourCC> {
    let mut chain = Vec::new();
    let mut cur = Some(M3_TRAINING_LEVEL);
    while let Some(id) = cur {
        if chain.contains(&id) {
            break;
        }
        let Some(header) = level_header(archive, id) else {
            break;
        };
        chain.push(id);
        cur = header.next_mesh;
    }
    chain
}

fn level_sort_key(id: FourCC, tag_name: &str) -> (u8, String, [u8; 4]) {
    let prefix = if id.0[0].is_ascii_digit() && id.0[1].is_ascii_digit() {
        (id.0[0] - b'0') * 10 + (id.0[1] - b'0')
    } else {
        u8::MAX
    };
    (prefix, tag_name.to_ascii_lowercase(), id.0)
}

pub fn solo_levels(
    archive: &TagArchive,
    prefs: &M3Prefs,
    all_levels: bool,
    include_secret: bool,
) -> Vec<M3Level> {
    let mesh_group = FourCC(*b"mesh");
    let mut meshes: Vec<_> = archive
        .list_tags()
        .iter()
        .filter(|e| e.tag_type == mesh_group)
        .collect();
    meshes.sort_by_key(|a| level_sort_key(a.tag_id, &a.name));

    let mut seen = Vec::new();
    let mut out = Vec::new();
    for entry in meshes {
        if seen.contains(&entry.tag_id) {
            continue;
        }
        seen.push(entry.tag_id);
        if entry.tag_id == M3_CUTSCENE_LEVEL {
            continue;
        }
        let Some(header) = archive
            .read_tag_prefix(entry, M3MeshHeader::HEADER_SIZE)
            .ok()
            .and_then(|d| M3LevelHeader::from_mesh(&d))
        else {
            continue;
        };
        // Secret campaign meshes omit the solo flag so the original Shift/Space unlock leaves them hidden.
        let secret_campaign = all_levels
            && include_secret
            && header.campaign_flags != 0
            && header.flags & LEVEL_NET_TYPES == 0;
        if header.flags & LEVEL_SOLO == 0 && !secret_campaign {
            continue;
        }
        let hidden = header.flags & LEVEL_HIDDEN != 0;
        let listed = header.flags & LEVEL_LISTED != 0;
        let visited = prefs.visited(entry.tag_id);
        let always_open = entry.tag_id == M3_FIRST_LEVEL || entry.tag_id == M3_TRAINING_LEVEL;
        if !all_levels && (hidden || (!listed && !always_open && !visited)) {
            continue;
        }
        let selectable = all_levels || always_open || visited;
        let order = out.len() as i16;
        out.push(M3Level {
            id: entry.tag_id,
            name: level_name(archive, entry.tag_id, &header),
            subtitle: level_subtitle(archive, &header),
            preview: header.level_picture_256,
            selectable,
            listed: listed || always_open,
            order,
        });
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3MpLevel {
    pub id: FourCC,
    pub name: Vec<u8>,
    pub subtitle: Vec<u8>,
    pub flags: u32,
    pub game_types_mask: u16,
    pub starting_locations: i32,
    pub max_players: i16,
    pub preview: Option<FourCC>,
    pub order: i16,
}

impl M3MpLevel {
    pub fn supports_game_type(&self, game_type: i16) -> bool {
        if !(0..M3_GAME_TYPE_COUNT as i16).contains(&game_type) {
            return false;
        }
        if game_type == M3_SOLO_GAME_TYPE {
            return self.flags & LEVEL_SOLO != 0;
        }
        (u32::from(self.game_types_mask) & (1u32 << (game_type as u32))) != 0
    }
}

pub fn m3_mp_levels(archive: &TagArchive) -> Vec<M3MpLevel> {
    let mesh_group = FourCC(*b"mesh");
    let mut meshes: Vec<_> = archive
        .list_tags()
        .iter()
        .filter(|e| e.tag_type == mesh_group)
        .collect();
    meshes.sort_by_key(|a| level_sort_key(a.tag_id, &a.name));

    let mut seen = Vec::new();
    let mut out = Vec::new();
    for entry in meshes {
        if seen.contains(&entry.tag_id) {
            continue;
        }
        seen.push(entry.tag_id);
        if entry.tag_id == M3_CUTSCENE_LEVEL {
            continue;
        }
        let Some(header) = archive
            .read_tag_prefix(entry, M3MeshHeader::HEADER_SIZE)
            .ok()
            .and_then(|d| M3LevelHeader::from_mesh(&d))
        else {
            continue;
        };
        if header.flags & LEVEL_NET_TYPES == 0 || header.flags & LEVEL_HIDDEN != 0 {
            continue;
        }
        let order = out.len() as i16;
        out.push(M3MpLevel {
            id: entry.tag_id,
            name: level_name(archive, entry.tag_id, &header),
            subtitle: level_subtitle(archive, &header),
            flags: header.flags,
            game_types_mask: (header.flags & LEVEL_NET_TYPES) as u16,
            starting_locations: header.starting_locations,
            max_players: MAX_PLAYERS as i16,
            preview: header.level_picture_256.or(header.pregame_art),
            order,
        });
    }
    out
}

pub fn m3_foundation_checksum(archive_checksums: impl IntoIterator<Item = u32>) -> u32 {
    archive_checksums.into_iter().fold(0u32, |acc, c| acc ^ c)
}

pub fn m3_dir_foundation_checksum(game_dir: &Path) -> u32 {
    let vfs = mandrake_common::game_vfs();
    let paths = mandrake_tag::m3::m3_tag_files(game_dir);
    let checksums = paths.iter().filter_map(|path| {
        let mut reader = vfs.open_reader(&path.to_string_lossy()).ok()?;
        let header = SBMonoHeader::read(&mut reader).ok()?;
        Some(u32::from_be_bytes(header.checksum))
    });
    m3_foundation_checksum(checksums)
}

pub fn m3_installed_net_plugins(game_dir: &Path) -> Vec<Plugin> {
    mandrake_tag::m3::m3_installed_plugins(game_dir)
        .into_iter()
        .map(|p| Plugin {
            checksum: u32::from_be_bytes(p.header.checksum),
            name: p.file_name.into_bytes(),
            url: Vec::new(),
        })
        .collect()
}

pub fn m3_net_mapset_with_teams(
    archive: &TagArchive,
    name: &[u8],
    checksum: i32,
    plugins: Vec<String>,
) -> (Campaign, Vec<MaxTeams>) {
    let levels = m3_mp_levels(archive);
    let mut entries = Vec::with_capacity(levels.len());
    let mut max_teams = Vec::with_capacity(levels.len());
    for level in levels {
        entries.push(ListEntry {
            mesh: level.id,
            name: Text(level.name),
            flags: (level.flags & (LEVEL_NET_TYPES | LEVEL_TRADING | LEVEL_VETERANS))
                | rules::ENTRY_LISTED,
            order: level.order,
            extra_flags: 0,
            plugin_checksum: checksum,
        });
        if let Ok(most) = i16::try_from(level.starting_locations) {
            max_teams.push(((checksum, level.id), most));
        }
    }
    (
        Campaign {
            name: Text(name.to_vec()),
            checksum,
            plugins,
            entries,
        },
        max_teams,
    )
}

pub fn m3_net_mapset(archive: &TagArchive, name: &[u8]) -> Campaign {
    m3_net_mapset_with_teams(archive, name, NO_PLUGIN, Vec::new()).0
}

pub fn m3_plugin_net_mapsets(game_dir: &Path) -> (Vec<Campaign>, Vec<MaxTeams>) {
    let vfs = mandrake_common::game_vfs();
    let mut campaigns = Vec::new();
    let mut max_teams = Vec::new();
    for plugin in mandrake_tag::m3::m3_installed_plugins(game_dir) {
        let Ok(archive) = TagArchive::open(vfs, &plugin.path.to_string_lossy()) else {
            continue;
        };
        let display = {
            let hdr_name = plugin.header.name_as_str();
            if hdr_name.is_empty() {
                plugin.stem.clone()
            } else {
                hdr_name.into_owned()
            }
        };
        let checksum = i32::from_be_bytes(plugin.header.checksum);
        let (campaign, teams) = m3_net_mapset_with_teams(
            &archive,
            display.as_bytes(),
            checksum,
            vec![plugin.file_name],
        );
        if !campaign.entries.is_empty() {
            campaigns.push(campaign);
            max_teams.extend(teams);
        }
    }
    (campaigns, max_teams)
}

pub fn coop_mapset(archive: &TagArchive, prefs: &M3Prefs) -> NetMapset {
    let maps = solo_levels(archive, prefs, true, false)
        .into_iter()
        .enumerate()
        .map(|(i, level)| {
            let max_teams = level_header(archive, level.id)
                .and_then(|h| i16::try_from(h.starting_locations).ok())
                .unwrap_or(0);
            NetMap {
                mesh: level.id,
                name: Text(level.name),
                flags: LEVEL_SOLO | rules::ENTRY_LISTED,
                order: i as i16,
                max_teams,
                plugins: Vec::new(),
            }
        })
        .collect();
    NetMapset {
        name: Text(M3_BASE_MAPSET_NAME.to_vec()),
        plugin_names: Vec::new(),
        plugins: Vec::new(),
        maps,
    }
}

pub fn describe_net_game(archive: &TagArchive, game: &mut FilmGame) {
    game.plugins_missing = false;
    game.plugins_present = true;
    game.map_name = None;
    game.map_subtitle = None;
    game.version_of_id = i16::MAX;
    let Some(header) = level_header(archive, game.mesh) else {
        return;
    };
    game.map_name = Some(Text(level_name(archive, game.mesh, &header)));
    let subtitle = level_subtitle(archive, &header);
    game.map_subtitle = (!subtitle.is_empty()).then_some(Text(subtitle));
    game.art = header.level_picture_256.or(header.pregame_art);
    game.art_plugins = Vec::new();
    game.starting_locations = header.starting_locations;
}

pub fn m3_game_type_names(archive: &TagArchive) -> Vec<Text> {
    let lines = m3_string_lines(archive, FourCC(*b"innn"));
    (0..M3_GAME_TYPE_COUNT)
        .map(|i| {
            let bytes = lines
                .get(i)
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| DEFAULT_GAME_TYPE_NAMES[i].to_vec());
            Text(bytes)
        })
        .collect()
}

pub fn m3_game_type_name(archive: &TagArchive, game_type: i16) -> Text {
    let idx = usize::try_from(game_type).unwrap_or(M3_GAME_TYPE_COUNT - 1);
    let fallback = DEFAULT_GAME_TYPE_NAMES
        .get(idx)
        .copied()
        .unwrap_or(DEFAULT_GAME_TYPE_NAMES[M3_GAME_TYPE_COUNT - 1]);
    let bytes = m3_string(archive, FourCC(*b"innn"), idx)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback.to_vec());
    Text(bytes)
}

pub fn m3_option_strings(archive: &TagArchive) -> Vec<Text> {
    m3_string_lines(archive, FourCC(*b"ingo"))
        .into_iter()
        .map(Text)
        .collect()
}

fn replace_format_token(template: &[u8], token: &[u8], value: &[u8]) -> Vec<u8> {
    if let Some(pos) = template.windows(token.len()).position(|w| w == token) {
        let mut out = Vec::with_capacity(template.len() + value.len());
        out.extend_from_slice(&template[..pos]);
        out.extend_from_slice(value);
        out.extend_from_slice(&template[pos + token.len()..]);
        out
    } else {
        template.to_vec()
    }
}

fn ingo_line(ingo: &[Vec<u8>], index: usize, fallback: &[u8]) -> Vec<u8> {
    ingo.get(index)
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| fallback.to_vec())
}

pub fn m3_format_game_options(
    archive: &TagArchive,
    description: &GameDescription,
    starting_locations: i32,
) -> Vec<Text> {
    let ingo = m3_string_lines(archive, FourCC(*b"ingo"));
    let p = &description.parameters;
    let opts = p.options;
    let mut lines = Vec::new();

    if opts & game_options::UNIT_TRADING != 0 {
        lines.push(Text(ingo_line(
            &ingo,
            INGO_UNIT_TRADING,
            b"Unit Trading Enabled",
        )));
    }
    if opts & game_options::VETERANS != 0 {
        lines.push(Text(ingo_line(&ingo, INGO_VETERANS, b"Veterans Allowed")));
    }
    if opts & game_options::TEAMS != 0 {
        lines.push(Text(ingo_line(&ingo, INGO_TEAMS, b"Teams Allowed")));
    }
    if opts & game_options::COOPERATIVE == 0 && opts & game_options::ALLIANCES == 0 {
        lines.push(Text(ingo_line(&ingo, INGO_NO_ALLIANCES, b"No Alliances")));
    }
    if opts & M3_HOST_OBSERVER != 0 {
        lines.push(Text(ingo_line(
            &ingo,
            INGO_HOST_OBSERVER,
            b"Server is Neutral Observer",
        )));
    }
    if opts & game_options::SHOW_ENEMY == 0 {
        lines.push(Text(ingo_line(
            &ingo,
            INGO_NO_OVERHEAD_MAP,
            b"No Overhead Map",
        )));
    }
    if opts & game_options::DEATHMATCH != 0 {
        lines.push(Text(ingo_line(&ingo, INGO_DEATHMATCH, b"Deathmatch")));
    }

    if p.time_limit > 0 {
        let minutes = (p.time_limit / TICKS_PER_MINUTE).max(1);
        let tpl = ingo_line(&ingo, INGO_TIME_LIMIT, b"%d Minute Time Limit");
        lines.push(Text(replace_format_token(
            &tpl,
            b"%d",
            minutes.to_string().as_bytes(),
        )));
    } else {
        lines.push(Text(ingo_line(&ingo, INGO_UNTIMED, b"Untimed")));
    }

    if p.planning_time > 0 {
        if p.planning_time >= TICKS_PER_MINUTE && p.planning_time % TICKS_PER_MINUTE == 0 {
            let minutes = p.planning_time / TICKS_PER_MINUTE;
            let tpl = ingo_line(&ingo, INGO_PLANNING_MINUTES, b"%d Minute Planning Time");
            lines.push(Text(replace_format_token(
                &tpl,
                b"%d",
                minutes.to_string().as_bytes(),
            )));
        } else {
            let seconds = (p.planning_time / TICKS_PER_SECOND).max(1);
            let tpl = ingo_line(&ingo, INGO_PLANNING_SECONDS, b"%d Second Planning Time");
            lines.push(Text(replace_format_token(
                &tpl,
                b"%d",
                seconds.to_string().as_bytes(),
            )));
        }
    }

    if let Ok(diff_idx) = usize::try_from(p.difficulty) {
        let diff_names = m3_string_lines(archive, FourCC(*b"indl"));
        let diff_name = diff_names
            .get(diff_idx)
            .filter(|s| !s.is_empty())
            .cloned()
            .or_else(|| DEFAULT_DIFFICULTY_NAMES.get(diff_idx).map(|s| s.to_vec()));
        if let Some(diff_name) = diff_name {
            let tpl = ingo_line(&ingo, INGO_DIFFICULTY, b"%s Difficulty Level");
            lines.push(Text(replace_format_token(&tpl, b"%s", &diff_name)));
        }
    }

    if starting_locations > 0 {
        let tpl = ingo_line(
            &ingo,
            INGO_STARTING_LOCATIONS,
            b"There are %d starting locations on this map.  If more than this number of players join the game, some will randomly be combined to form teams.",
        );
        lines.push(Text(replace_format_token(
            &tpl,
            b"%d",
            starting_locations.to_string().as_bytes(),
        )));
    }

    lines
}

pub fn epilogue_level(archive: &TagArchive, level: FourCC, end_code: i16) -> Option<Level> {
    let h = level_header(archive, level)?;
    let won = end_code == 1;
    // Myth III sets campaign_flags = 3 on every solo level rather than only the finale,
    // so only a level with no next_mesh triggers the campaign epilogue.
    let flags = if h.next_mesh.is_none() && level != M3_TRAINING_LEVEL {
        rules::MESH_CAMPAIGN_END
    } else {
        0
    };
    Some(Level {
        post_art: if won { h.victory_jpeg } else { h.defeat_jpeg },
        next: h.next_mesh,
        alternate: None,
        ambient_win: h.victory_audio,
        ambient_loss: h.defeat_audio,
        flags,
        ..Level::new(level)
    })
}

pub fn films_dir(game_dir: &Path) -> PathBuf {
    game_dir.join("recordings")
}

pub fn saves_dir(game_dir: &Path) -> PathBuf {
    game_dir.join("saved games")
}

pub fn look_up_film(archive: &TagArchive, game: &mut FilmGame) {
    game.plugins_missing = false;
    game.plugins_present = true;
    game.map_name = None;
    game.map_subtitle = None;
    game.version_of_id = i16::MAX;
    let Some(header) = level_header(archive, game.mesh) else {
        return;
    };
    game.map_name = Some(Text(level_name(archive, game.mesh, &header)));
    let subtitle = level_subtitle(archive, &header);
    game.map_subtitle = (!subtitle.is_empty()).then_some(Text(subtitle));
    game.art = header.level_picture_256;
    game.starting_locations = header.starting_locations;
}

fn game_from_m3_header(archive: &TagArchive, header: &M3RecordingHeader) -> FilmGame {
    let mut game = FilmGame {
        mode: header.mode,
        game_type: header.game_type,
        options: header.game_options_flags,
        time_limit: header.time_limit as i32,
        mesh: header.mesh_tag_id,
        difficulty: header.difficulty,
        planning_time: header.planning_time as i32,
        plugins: header
            .active_plugins
            .iter()
            .map(|p| FilmPlugin {
                name: p.name.clone(),
                url: p.url.clone(),
                checksum: p.checksum as i32,
            })
            .collect(),
        players: header
            .players
            .iter()
            .filter(|p| !p.name.is_empty())
            .map(|p| Text(p.name.as_bytes().to_vec()))
            .collect(),
        date: Text(header.timestamp.as_bytes().to_vec()),
        ..FilmGame::default()
    };
    look_up_film(archive, &mut game);
    game
}

fn validate_m3_header_prefix(data_offset: u64, prefix: &[u8; 0x1c], file_len: u64) -> Option<()> {
    let version = u16::from_be_bytes([prefix[0], prefix[1]]);
    if version != 3 {
        return None;
    }
    let commands_offset =
        u32::from_be_bytes([prefix[0x04], prefix[0x05], prefix[0x06], prefix[0x07]]);
    if (commands_offset as usize) < M3RecordingHeader::FIXED_HEADER_SIZE {
        return None;
    }
    if data_offset
        .checked_add(u64::from(commands_offset))
        .is_none_or(|end| end > file_len)
    {
        return None;
    }
    let thumb_offset = u32::from_be_bytes([prefix[0x0c], prefix[0x0d], prefix[0x0e], prefix[0x0f]]);
    let thumb_size = u32::from_be_bytes([prefix[0x10], prefix[0x11], prefix[0x12], prefix[0x13]]);
    if thumb_size > 0
        && (thumb_size < 4
            || data_offset
                .checked_add(u64::from(thumb_offset))
                .and_then(|s| s.checked_add(u64::from(thumb_size)))
                .is_none_or(|end| end > file_len))
    {
        return None;
    }
    let init_offset = u32::from_be_bytes([prefix[0x14], prefix[0x15], prefix[0x16], prefix[0x17]]);
    let init_size = u32::from_be_bytes([prefix[0x18], prefix[0x19], prefix[0x1a], prefix[0x1b]]);
    if init_size > 0
        && data_offset
            .checked_add(u64::from(init_offset))
            .and_then(|s| s.checked_add(u64::from(init_size)))
            .is_none_or(|end| end > file_len)
    {
        return None;
    }
    Some(())
}

fn has_m3_header_of_type(path: &Path, expected_type: FourCC) -> bool {
    let Ok(raw) = mandrake_common::game_vfs().open_reader(&path.to_string_lossy()) else {
        return false;
    };
    let mut reader = BufReader::new(raw);
    let mut tag = [0u8; M3RecordingHeader::TAG_HEADER_SIZE];
    if reader.read_exact(&mut tag).is_err() {
        return false;
    }
    if tag[36..40] != expected_type.0 || tag[60..64] != M3RecordingHeader::SIGNATURE.0 {
        return false;
    }
    let data_offset = u64::from(u32::from_be_bytes([tag[44], tag[45], tag[46], tag[47]]))
        .max(M3RecordingHeader::TAG_HEADER_SIZE as u64);
    let Ok(file_len) = reader.seek(SeekFrom::End(0)) else {
        return false;
    };
    if data_offset
        .checked_add(M3RecordingHeader::FIXED_HEADER_SIZE as u64)
        .is_none_or(|end| end > file_len)
    {
        return false;
    }
    if reader.seek(SeekFrom::Start(data_offset)).is_err() {
        return false;
    }
    let mut prefix = [0u8; 0x1c];
    if reader.read_exact(&mut prefix).is_err() {
        return false;
    }
    validate_m3_header_prefix(data_offset, &prefix, file_len).is_some()
}

fn read_m3_header_from_path(path: &Path, include_thumbnail: bool) -> Option<M3RecordingHeader> {
    let raw = mandrake_common::game_vfs()
        .open_reader(&path.to_string_lossy())
        .ok()?;
    let mut reader = BufReader::new(raw);
    if include_thumbnail {
        let (header, _) = M3RecordingHeader::read(&mut reader).ok()?;
        return Some(header);
    }

    let mut tag = [0u8; M3RecordingHeader::TAG_HEADER_SIZE];
    reader.read_exact(&mut tag).ok()?;
    if (tag[36..40] != M3RecordingHeader::TAG_TYPE.0
        && tag[36..40] != M3RecordingHeader::SAVE_TAG_TYPE.0)
        || tag[60..64] != M3RecordingHeader::SIGNATURE.0
    {
        return None;
    }
    let data_offset = u64::from(u32::from_be_bytes([tag[44], tag[45], tag[46], tag[47]]))
        .max(M3RecordingHeader::TAG_HEADER_SIZE as u64);
    let file_len = reader.seek(SeekFrom::End(0)).ok()?;
    if data_offset
        .checked_add(M3RecordingHeader::FIXED_HEADER_SIZE as u64)
        .is_none_or(|end| end > file_len)
    {
        return None;
    }
    reader.seek(SeekFrom::Start(data_offset)).ok()?;

    let mut buf =
        vec![0u8; M3RecordingHeader::TAG_HEADER_SIZE + M3RecordingHeader::FIXED_HEADER_SIZE];
    buf[..M3RecordingHeader::TAG_HEADER_SIZE].copy_from_slice(&tag);
    buf[44..48].copy_from_slice(&(M3RecordingHeader::TAG_HEADER_SIZE as u32).to_be_bytes());
    let hdr = &mut buf[M3RecordingHeader::TAG_HEADER_SIZE..];
    reader.read_exact(hdr).ok()?;
    let prefix: [u8; 0x1c] = hdr[..0x1c].try_into().ok()?;
    validate_m3_header_prefix(data_offset, &prefix, file_len)?;

    hdr[0x04..0x08].copy_from_slice(&(M3RecordingHeader::FIXED_HEADER_SIZE as u32).to_be_bytes());
    hdr[0x10..0x14].fill(0);
    hdr[0x18..0x1c].fill(0);
    let (header, _) = M3RecordingHeader::read(&mut Cursor::new(buf.as_slice())).ok()?;
    Some(header)
}

fn iter_dir_files(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let vfs = mandrake_common::game_vfs();
    let mut files = Vec::new();
    for entry in vfs.list_dir(&dir.to_string_lossy()) {
        if !vfs.is_file(&entry) {
            continue;
        }
        let path = PathBuf::from(&entry);
        let Some(name) = path.file_name() else {
            continue;
        };
        let bytes = name.to_string_lossy().as_bytes().to_vec();
        if bytes.starts_with(b".")
            || bytes
                .windows(4)
                .last()
                .is_some_and(|w| w.eq_ignore_ascii_case(b".tmp"))
        {
            continue;
        }
        files.push((path, bytes));
    }
    files
}

fn has_m3_recording_of_type(ours: Option<&Path>, install: &Path, expected_type: FourCC) -> bool {
    let has_in = |dir: &Path| {
        iter_dir_files(dir)
            .into_iter()
            .any(|(path, _)| has_m3_header_of_type(&path, expected_type))
    };
    ours.is_some_and(has_in) || has_in(install)
}

pub fn scan_m3_films(
    our_films: Option<&Path>,
    install_films: &Path,
    archive: &TagArchive,
) -> FilmFolder {
    let mut seen_names: Vec<Vec<u8>> = Vec::new();
    let mut films: Vec<FilmFile> = Vec::new();
    let mut last: Option<FilmFile> = None;
    let mut last_exists = false;
    let mut local_zone: Option<crate::saves::LocalZone> = None;

    let mut add_dir = |dir: &Path| {
        for (path, file_name) in iter_dir_files(dir) {
            if seen_names
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&file_name))
            {
                continue;
            }
            let Some(header) = read_m3_header_from_path(&path, false) else {
                continue;
            };
            if header.tag_type != M3RecordingHeader::TAG_TYPE {
                continue;
            }
            seen_names.push(file_name.clone());
            let display = if header.name.is_empty() {
                file_name.clone()
            } else {
                header.name.as_bytes().to_vec()
            };
            let mut game = game_from_m3_header(archive, &header);
            if game.date.0.is_empty() {
                let modified = file_mtime_secs(&path);
                if modified > 0 {
                    let zone = local_zone.get_or_insert_with(crate::saves::LocalZone::system);
                    game.date = Text(crate::saves::date_string(modified, zone).into_bytes());
                }
            }
            let film = FilmFile {
                path,
                file_name: file_name.clone(),
                name: Text(display),
                game,
            };
            if file_name.eq_ignore_ascii_case(M3_LAST_RECORDING_FILE) {
                last_exists = true;
                if film.game.map_name.is_some() && last.is_none() {
                    last = Some(film.clone());
                }
            }
            films.push(film);
        }
    };

    if let Some(ours) = our_films {
        add_dir(ours);
    }
    add_dir(install_films);

    films.sort_by(|a, b| csstrcmp(&a.file_name, &b.file_name));

    let names = films.iter().map(|f| f.name.clone()).collect();
    let file_names = films.iter().map(|f| f.file_name.clone()).collect();
    let any = !films.is_empty();
    let untitled = m3_string(archive, FourCC(*b"inrf"), 2)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| b"Untitled Replay".to_vec());

    FilmFolder {
        films,
        last,
        any,
        last_exists,
        names,
        file_names,
        last_name: Text(M3_LAST_RECORDING_FILE.to_vec()),
        untitled: Text(untitled),
    }
}

fn file_mtime_secs(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

pub fn scan_m3_saves(
    our_saves: Option<&Path>,
    install_saves: &Path,
    archive: &TagArchive,
) -> SaveFolder {
    let mut seen_names: Vec<Vec<u8>> = Vec::new();
    let mut saves: Vec<SaveFile> = Vec::new();

    let mut add_dir = |dir: &Path| {
        for (path, file_name) in iter_dir_files(dir) {
            if seen_names
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&file_name))
            {
                continue;
            }
            let Some(header) = read_m3_header_from_path(&path, true) else {
                continue;
            };
            if header.tag_type != M3RecordingHeader::SAVE_TAG_TYPE {
                continue;
            }
            seen_names.push(file_name.clone());
            let display = if header.name.is_empty() {
                file_name.clone()
            } else {
                header.name.as_bytes().to_vec()
            };
            let modified = file_mtime_secs(&path);
            let date = if !header.timestamp.is_empty() {
                Text(header.timestamp.as_bytes().to_vec())
            } else {
                Text::default()
            };
            let snapshot = header.thumbnail.as_ref().map(|t| Snapshot {
                width: u32::from(t.width),
                height: u32::from(t.height),
                rgba: t.to_rgba(),
            });
            let game = game_from_m3_header(archive, &header);
            saves.push(SaveFile {
                path,
                name: Text(display),
                modified,
                date,
                game,
                end_tick: header.end_tick,
                veterans: header
                    .monster_initializers
                    .iter()
                    .cloned()
                    .map(Into::into)
                    .collect(),
                snapshot,
                subgroup: header.tag_id,
            });
        }
    };

    if let Some(ours) = our_saves {
        add_dir(ours);
    }
    add_dir(install_saves);

    saves.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| csstrcmp(&a.name.0, &b.name.0))
    });

    let any = !saves.is_empty();
    let new_name = m3_string(archive, FourCC(*b"inrf"), 1)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| b"New Saved Game".to_vec());

    SaveFolder {
        saves,
        any,
        new_name: Text(new_name),
    }
}

pub struct M3Game {
    pub game_dir: PathBuf,
    pub archive: Arc<TagArchive>,
    pub prefs: M3Prefs,
    pub our_films: Option<PathBuf>,
    pub our_saves: Option<PathBuf>,
    pub(crate) carry: Option<Box<dyn LevelCarry>>,
    pub(crate) level: Option<(FourCC, i16)>,
    pub(crate) pending_start: Option<(FourCC, i16, LevelStart)>,
    pub(crate) pending_post_cutscene: Option<M3Cutscene>,
    pub(crate) pending_after_campaign_end: Option<Box<crate::session::AfterMap>>,
    pub(crate) epilogue: Option<PostgameChoice>,
}

impl std::fmt::Debug for M3Game {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("M3Game")
            .field("game_dir", &self.game_dir)
            .field("prefs", &self.prefs)
            .field("our_films", &self.our_films)
            .field("our_saves", &self.our_saves)
            .field("carry", &self.carry)
            .field("level", &self.level)
            .finish_non_exhaustive()
    }
}

impl M3Game {
    pub fn new(
        game_dir: &Path,
        our_films: Option<PathBuf>,
        our_saves: Option<PathBuf>,
    ) -> Result<Self, String> {
        let archive = mandrake_tag::m3::open_m3_tags(game_dir)
            .map_err(|e| format!("Myth III tags in {}: {e}", game_dir.display()))?;
        Ok(Self::with(
            game_dir,
            archive,
            M3Prefs::read(game_dir),
            our_films,
            our_saves,
        ))
    }

    pub fn with(
        game_dir: &Path,
        archive: TagArchive,
        prefs: M3Prefs,
        our_films: Option<PathBuf>,
        our_saves: Option<PathBuf>,
    ) -> Self {
        Self::with_shared_archive(game_dir, Arc::new(archive), prefs, our_films, our_saves)
    }

    pub fn with_shared_archive(
        game_dir: &Path,
        archive: Arc<TagArchive>,
        prefs: M3Prefs,
        our_films: Option<PathBuf>,
        our_saves: Option<PathBuf>,
    ) -> Self {
        Self {
            game_dir: game_dir.to_path_buf(),
            archive,
            prefs,
            our_films,
            our_saves,
            carry: None,
            level: None,
            pending_start: None,
            pending_post_cutscene: None,
            pending_after_campaign_end: None,
            epilogue: None,
        }
    }

    pub fn imported_progress(&self) -> Progress {
        let mut progress = Progress {
            visited: Vec::new(),
            difficulty: self.prefs.difficulty,
            ..Progress::default()
        };
        for &level in &self.prefs.visited {
            progress.mark_visited_up_to(level, NO_PLUGIN, M3_MAX_VISITED);
        }
        progress
    }

    pub fn difficulties(&self) -> Vec<Difficulty> {
        let names = m3_string_lines(&self.archive, FourCC(*b"indl"));
        let descs = m3_string_lines(&self.archive, FourCC(*b"in04"));
        names
            .into_iter()
            .enumerate()
            .filter(|(_, name)| !name.is_empty())
            .map(|(i, name)| Difficulty {
                name: Text(name),
                description: Text(descs.get(i).cloned().unwrap_or_default()),
            })
            .collect()
    }

    pub fn campaign_end(&self) -> Narration {
        let art = self
            .archive
            .find_tag_by_id(FourCC(*b"jpeg"), M3_CAMPAIGN_END_ART)
            .map(|_| M3_CAMPAIGN_END_ART);
        let text = m3_text(&self.archive, M3_CAMPAIGN_END_TEXT)
            .map(Text)
            .unwrap_or_default();
        Narration {
            art,
            text,
            narration: None,
        }
    }

    pub fn has_films(&self) -> bool {
        has_m3_recording_of_type(
            self.our_films.as_deref(),
            &films_dir(&self.game_dir),
            M3RecordingHeader::TAG_TYPE,
        )
    }

    pub fn has_saves(&self) -> bool {
        has_m3_recording_of_type(
            self.our_saves.as_deref(),
            &saves_dir(&self.game_dir),
            M3RecordingHeader::SAVE_TAG_TYPE,
        )
    }

    pub fn film_folder(&self) -> FilmFolder {
        scan_m3_films(
            self.our_films.as_deref(),
            &films_dir(&self.game_dir),
            &self.archive,
        )
    }

    pub fn save_folder(&self) -> SaveFolder {
        scan_m3_saves(
            self.our_saves.as_deref(),
            &saves_dir(&self.game_dir),
            &self.archive,
        )
    }

    pub fn is_our_film(&self, path: &Path) -> bool {
        self.our_films
            .as_deref()
            .is_some_and(|ours| crate::films::is_direct_child(ours, path))
    }

    pub fn is_our_save(&self, path: &Path) -> bool {
        self.our_saves
            .as_deref()
            .is_some_and(|ours| crate::films::is_direct_child(ours, path))
    }

    pub fn mp_levels(&self) -> Vec<M3MpLevel> {
        m3_mp_levels(&self.archive)
    }

    pub fn default_mp_level(&self) -> Option<M3MpLevel> {
        let levels = self.mp_levels();
        levels
            .iter()
            .find(|l| l.id == M3_DEFAULT_MP_MESH)
            .cloned()
            .or_else(|| levels.into_iter().next())
    }

    pub fn mp_level(&self, mesh: FourCC) -> Option<M3MpLevel> {
        self.mp_levels().into_iter().find(|l| l.id == mesh)
    }

    pub fn foundation_checksum(&self) -> u32 {
        m3_dir_foundation_checksum(&self.game_dir)
    }

    pub fn installed_net_plugins(&self) -> Vec<Plugin> {
        m3_installed_net_plugins(&self.game_dir)
    }

    pub fn net_mapsets(&self) -> (Vec<Campaign>, Vec<MaxTeams>) {
        let (base, mut max_teams) =
            m3_net_mapset_with_teams(&self.archive, M3_BASE_MAPSET_NAME, NO_PLUGIN, Vec::new());
        let (plugins, plugin_teams) = m3_plugin_net_mapsets(&self.game_dir);
        let mut campaigns = Vec::with_capacity(1 + plugins.len());
        campaigns.push(base);
        campaigns.extend(plugins);
        max_teams.extend(plugin_teams);
        (campaigns, max_teams)
    }

    pub fn coop_mapset(&self) -> NetMapset {
        coop_mapset(&self.archive, &self.prefs)
    }

    pub fn game_type_names(&self) -> Vec<Text> {
        m3_game_type_names(&self.archive)
    }

    pub fn game_type_name(&self, game_type: i16) -> Text {
        m3_game_type_name(&self.archive, game_type)
    }

    pub fn option_strings(&self) -> Vec<Text> {
        m3_option_strings(&self.archive)
    }

    pub fn format_game_options(&self, description: &GameDescription) -> Vec<Text> {
        let starts = level_header(&self.archive, FourCC(description.parameters.mesh))
            .map_or(0, |h| h.starting_locations);
        m3_format_game_options(&self.archive, description, starts)
    }

    pub fn describe_net_game(&self, game: &mut FilmGame) {
        describe_net_game(&self.archive, game);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferences_parse_valid_and_malformed_inputs() {
        let mut f = vec![0u8; PREFS_HEADER + 0x40];
        f[PREFS_GROUP_AT..PREFS_GROUP_AT + 8].copy_from_slice(b"prefgame");
        f[PREFS_DATA_OFFSET_AT..PREFS_DATA_OFFSET_AT + 4]
            .copy_from_slice(&(PREFS_HEADER as u32).to_be_bytes());
        f[0x3c..0x40].copy_from_slice(b"mth2");
        let body = &mut f[PREFS_HEADER..];
        body[0..4].copy_from_slice(&0x013eu32.to_be_bytes());
        body[4..6].copy_from_slice(&3i16.to_be_bytes());
        body[6..8].copy_from_slice(&2u16.to_be_bytes());
        body[8..12].copy_from_slice(b"01yu");
        body[12..16].copy_from_slice(b"02ci");

        let prefs = M3Prefs::from_file(&f);
        assert_eq!(prefs.flags, 0x013e);
        assert_eq!(prefs.difficulty, 3);
        assert_eq!(prefs.visited, [FourCC(*b"01yu"), FourCC(*b"02ci")]);
        assert!(prefs.visited(FourCC(*b"01yu")));
        assert!(!prefs.visited(FourCC(*b"03co")));

        assert_eq!(M3Prefs::from_file(&[]), M3Prefs::default());
        assert_eq!(M3Prefs::from_file(&[0u8; 80]), M3Prefs::default());
    }

    #[test]
    fn preferences_clamp_invalid_difficulty_and_skip_sentinel_entries() {
        let mut f = vec![0u8; PREFS_HEADER + 32];
        f[PREFS_GROUP_AT..PREFS_GROUP_AT + 8].copy_from_slice(b"prefgame");
        let body = &mut f[PREFS_HEADER..];
        body[4..6].copy_from_slice(&99i16.to_be_bytes());
        body[6..8].copy_from_slice(&4u16.to_be_bytes());
        body[8..12].copy_from_slice(b"01yu");
        body[12..16].copy_from_slice(&[0xff; 4]);
        body[16..20].copy_from_slice(&[0x00; 4]);
        body[20..24].copy_from_slice(b"01yu");

        let prefs = M3Prefs::from_file(&f);
        assert_eq!(prefs.difficulty, PREFS_DEFAULT_DIFFICULTY);
        assert_eq!(prefs.visited, [FourCC(*b"01yu")]);
    }

    #[test]
    fn level_header_reads_campaign_fields() {
        let mut d = vec![0xffu8; M3MeshHeader::HEADER_SIZE];
        d[0x4c..0x50].copy_from_slice(&(LEVEL_SOLO | LEVEL_LISTED).to_be_bytes());
        d[0x54..0x58].copy_from_slice(&4i32.to_be_bytes());
        d[0x8c..0x90].copy_from_slice(b"01do");
        d[0x9c..0xa0].copy_from_slice(b"02ci");
        d[0x1ec..0x1f0].copy_from_slice(b"01hj");
        d[0x210..0x214].copy_from_slice(b"LP01");
        d[0x224..0x228].copy_from_slice(&3u32.to_be_bytes());
        d[0x228..0x22c].copy_from_slice(b"l0sj");
        d[0x22c..0x230].copy_from_slice(b"l0fj");
        d[0x230..0x234].copy_from_slice(b"01sv");
        d[0x234..0x238].copy_from_slice(b"01fa");
        d[0x238..0x23c].copy_from_slice(b"01ss");
        d[0x23c..0x240].copy_from_slice(b"01ff");

        let h = M3LevelHeader::from_mesh(&d).unwrap();
        assert_eq!(h.flags, LEVEL_SOLO | LEVEL_LISTED);
        assert_eq!(h.starting_locations, 4);
        assert_eq!(h.string_list_tag, Some(FourCC(*b"01do")));
        assert_eq!(h.next_mesh, Some(FourCC(*b"02ci")));
        assert_eq!(h.hints_stli, Some(FourCC(*b"01hj")));
        assert_eq!(h.level_picture_256, Some(FourCC(*b"LP01")));
        assert_eq!(h.campaign_flags, 3);
        assert_eq!(h.victory_jpeg, Some(FourCC(*b"l0sj")));
        assert_eq!(h.defeat_jpeg, Some(FourCC(*b"l0fj")));
        assert_eq!(h.victory_text, Some(FourCC(*b"01sv")));
        assert_eq!(h.defeat_text, Some(FourCC(*b"01fa")));
        assert_eq!(h.victory_audio, Some(FourCC(*b"01ss")));
        assert_eq!(h.defeat_audio, Some(FourCC(*b"01ff")));

        assert!(M3LevelHeader::from_mesh(&d[..0x100]).is_none());
    }

    fn minimal_m3_header_bytes(tag_type: FourCC, name: &str, mesh: FourCC) -> Vec<u8> {
        let thumb_size = 320 * 240 * 4 + 4;
        let commands_offset = M3RecordingHeader::FIXED_HEADER_SIZE + thumb_size;
        let mut file = vec![0u8; M3RecordingHeader::TAG_HEADER_SIZE + commands_offset];
        let name_bytes = name.as_bytes();
        let copy_len = name_bytes.len().min(31);
        file[4..4 + copy_len].copy_from_slice(&name_bytes[..copy_len]);
        file[36..40].copy_from_slice(&tag_type.0);
        file[40..44].copy_from_slice(b"test");
        file[44..48].copy_from_slice(&(M3RecordingHeader::TAG_HEADER_SIZE as u32).to_be_bytes());
        file[60..64].copy_from_slice(&M3RecordingHeader::SIGNATURE.0);

        let hdr = &mut file[M3RecordingHeader::TAG_HEADER_SIZE..];
        hdr[0..2].copy_from_slice(&3u16.to_be_bytes());
        hdr[0x04..0x08].copy_from_slice(&(commands_offset as u32).to_be_bytes());
        hdr[0x0c..0x10]
            .copy_from_slice(&(M3RecordingHeader::FIXED_HEADER_SIZE as u32).to_be_bytes());
        hdr[0x10..0x14].copy_from_slice(&(thumb_size as u32).to_be_bytes());
        hdr[0x30..0x34].copy_from_slice(&mesh.0);
        file
    }

    #[test]
    fn has_films_and_has_saves_use_header_only_scan_and_csstrcmp_order() {
        let root =
            std::env::temp_dir().join(format!("mandrake_m3_header_scan_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let films = root.join("our_films");
        let saves = root.join("our_saves");
        let install = root.join("install");
        std::fs::create_dir_all(&films).unwrap();
        std::fs::create_dir_all(&saves).unwrap();
        std::fs::create_dir_all(&install).unwrap();

        let archive = TagArchive::from_tfl_tags("empty", Vec::new());
        let game = M3Game::with(
            &install,
            archive,
            M3Prefs::default(),
            Some(films.clone()),
            Some(saves.clone()),
        );

        std::fs::write(films.join("garbage"), b"not a film").unwrap();
        std::fs::write(
            films.join("ignored.tmp"),
            minimal_m3_header_bytes(M3RecordingHeader::TAG_TYPE, "Temp", FourCC(*b"01yu")),
        )
        .unwrap();
        assert!(!game.has_films());
        assert!(!game.has_saves());

        // Zeroed thumbnail dimensions (0x0) would fail full thumbnail decode,
        // confirming has_films() and scan_m3_films() skip thumbnail reads.
        std::fs::write(
            films.join("film10"),
            minimal_m3_header_bytes(M3RecordingHeader::TAG_TYPE, "Ten", FourCC(*b"01yu")),
        )
        .unwrap();
        std::fs::write(
            films.join("film2"),
            minimal_m3_header_bytes(M3RecordingHeader::TAG_TYPE, "Two", FourCC(*b"02ci")),
        )
        .unwrap();
        assert!(game.has_films());
        assert!(!game.has_saves());

        let folder = game.film_folder();
        assert_eq!(
            folder.file_names,
            vec![b"film2".to_vec(), b"film10".to_vec()]
        );

        std::fs::write(
            saves.join("save1"),
            minimal_m3_header_bytes(M3RecordingHeader::SAVE_TAG_TYPE, "Save 1", FourCC(*b"01yu")),
        )
        .unwrap();
        assert!(game.has_saves());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn is_our_film_and_is_our_save_reject_traversal_and_nested_paths() {
        let ours_films = PathBuf::from("/tmp/m3_ours/films");
        let ours_saves = PathBuf::from("/tmp/m3_ours/saves");
        let archive = TagArchive::from_tfl_tags("empty", Vec::new());
        let game = M3Game::with(
            Path::new("/tmp/m3_install"),
            archive,
            M3Prefs::default(),
            Some(ours_films.clone()),
            Some(ours_saves.clone()),
        );

        assert!(game.is_our_film(&ours_films.join("replay1")));
        assert!(!game.is_our_film(&ours_films));
        assert!(!game.is_our_film(&ours_films.join(".")));
        assert!(!game.is_our_film(&ours_films.join("..")));
        assert!(!game.is_our_film(&ours_films.join("sub").join("replay1")));
        assert!(!game.is_our_film(Path::new("/tmp/m3_install/recordings/replay1")));

        assert!(game.is_our_save(&ours_saves.join("save1")));
        assert!(!game.is_our_save(&ours_saves));
        assert!(!game.is_our_save(&ours_saves.join(".")));
        assert!(!game.is_our_save(&ours_saves.join("..")));
        assert!(!game.is_our_save(&ours_saves.join("nested").join("save1")));
        assert!(!game.is_our_save(Path::new("/tmp/m3_install/saved games/save1")));
    }

    #[test]
    fn migrated_legacy_m3_saves_and_films_are_discovered_after_upgrade() {
        let root =
            std::env::temp_dir().join(format!("mandrake_m3_legacy_upgrade_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let config_base = root.join("config");
        let legacy = config_base.join(mandrake_common::legacy_config::LEGACY_APP_DIR);
        let current = config_base.join(mandrake_common::legacy_config::APP_DIR);
        let install = root.join("install");
        std::fs::create_dir_all(legacy.join("m3-recordings")).unwrap();
        std::fs::create_dir_all(legacy.join("m3-saves")).unwrap();
        std::fs::create_dir_all(current.join("m3-recordings")).unwrap();
        std::fs::create_dir_all(&install).unwrap();

        std::fs::write(
            legacy.join("m3-recordings").join("OldReplay"),
            minimal_m3_header_bytes(M3RecordingHeader::TAG_TYPE, "Old Replay", FourCC(*b"01yu")),
        )
        .unwrap();
        let mut save_bytes = minimal_m3_header_bytes(
            M3RecordingHeader::SAVE_TAG_TYPE,
            "Old Save",
            FourCC(*b"01yu"),
        );
        let save_hdr = &mut save_bytes[M3RecordingHeader::TAG_HEADER_SIZE..];
        save_hdr[0x04..0x08]
            .copy_from_slice(&(M3RecordingHeader::FIXED_HEADER_SIZE as u32).to_be_bytes());
        save_hdr[0x0c..0x14].fill(0);
        save_bytes
            .truncate(M3RecordingHeader::TAG_HEADER_SIZE + M3RecordingHeader::FIXED_HEADER_SIZE);
        std::fs::write(legacy.join("m3-saves").join("OldSave"), save_bytes).unwrap();
        std::fs::write(
            current.join("m3-recordings").join("NewReplay"),
            minimal_m3_header_bytes(M3RecordingHeader::TAG_TYPE, "New Replay", FourCC(*b"02ci")),
        )
        .unwrap();

        let report = mandrake_common::legacy_config::migrate_legacy_config_in(&config_base);
        assert_eq!(report.errors, 0);
        assert_eq!(report.files_copied, 2);

        let archive = TagArchive::from_tfl_tags("empty", Vec::new());
        let our_films = current.join("m3-recordings");
        let our_saves = current.join("m3-saves");
        let game = M3Game::with(
            &install,
            archive,
            M3Prefs::default(),
            Some(our_films.clone()),
            Some(our_saves.clone()),
        );

        assert!(game.has_films());
        assert!(game.has_saves());
        let films = game.film_folder();
        assert_eq!(
            films.file_names,
            vec![b"NewReplay".to_vec(), b"OldReplay".to_vec()]
        );
        assert!(game.is_our_film(&our_films.join("OldReplay")));

        let saves = game.save_folder();
        assert_eq!(saves.saves.len(), 1);
        assert_eq!(saves.saves[0].name.0, b"Old Save");
        assert!(game.is_our_save(&our_saves.join("OldSave")));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn solo_levels_shift_and_secret_unlock() {
        use mandrake_tag::header::encode_c_string;
        use mandrake_tag::tfl::gor::GorTagHeader;

        let mesh_tag = |name: &str, id: [u8; 4], flags: u32, campaign_flags: u32| {
            let mut data = vec![0u8; 0x400];
            data[0x4c..0x50].copy_from_slice(&flags.to_be_bytes());
            data[0x224..0x228].copy_from_slice(&campaign_flags.to_be_bytes());
            let hdr = GorTagHeader {
                name: name.to_owned(),
                name_bytes: encode_c_string(name),
                group: FourCC(*b"mesh"),
                id: FourCC(id),
                reserved: 0,
                version: 11,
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
                mesh_tag("00 training", *b"00tr", LEVEL_SOLO | LEVEL_LISTED, 0),
                mesh_tag("01 Yursgard", *b"01yu", LEVEL_SOLO | LEVEL_LISTED, 3),
                mesh_tag("01 Yursgrad sekret!", *b"01ys", LEVEL_LISTED | 0x4_0000, 3),
                mesh_tag("02 Cave", *b"02ci", LEVEL_SOLO | LEVEL_LISTED, 3),
                mesh_tag("07 cutscene map", *b"07cm", LEVEL_LISTED | 0x4_0000, 3),
                mesh_tag("100 Pepper Heights", *b"10ph", LEVEL_LISTED | 0x0ef7, 0),
            ],
        );
        let prefs = M3Prefs::default();
        let rows = |all, secret| -> Vec<(FourCC, bool)> {
            solo_levels(&archive, &prefs, all, secret)
                .into_iter()
                .map(|l| (l.id, l.selectable))
                .collect()
        };
        assert_eq!(
            rows(false, false),
            [
                (M3_TRAINING_LEVEL, true),
                (M3_FIRST_LEVEL, true),
                (FourCC(*b"02ci"), false),
            ]
        );
        assert_eq!(rows(false, true), rows(false, false));
        assert_eq!(
            rows(true, false),
            [
                (M3_TRAINING_LEVEL, true),
                (M3_FIRST_LEVEL, true),
                (FourCC(*b"02ci"), true),
            ]
        );
        assert_eq!(
            rows(true, true),
            [
                (M3_TRAINING_LEVEL, true),
                (M3_FIRST_LEVEL, true),
                (M3_SECRET_LEVEL, true),
                (FourCC(*b"02ci"), true),
            ]
        );
    }

    #[test]
    fn m3_is_our_film_and_save_reject_parent_and_nested_paths() {
        let ours_films = PathBuf::from("/virtual/m3-films");
        let ours_saves = PathBuf::from("/virtual/m3-saves");
        let archive = TagArchive::from_tfl_tags("empty", Vec::new());
        let game = M3Game::with(
            Path::new("/virtual/m3"),
            archive,
            M3Prefs::default(),
            Some(ours_films.clone()),
            Some(ours_saves.clone()),
        );
        assert!(game.is_our_film(&ours_films.join("demo")));
        assert!(!game.is_our_film(&ours_films.join("..")));
        assert!(!game.is_our_film(&ours_films.join("sub/demo")));
        assert!(game.is_our_save(&ours_saves.join("slot1")));
        assert!(!game.is_our_save(&ours_saves.join("..")));
        assert!(!game.is_our_save(&ours_saves.join("../other/slot1")));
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
    fn m3_mesh_queries_use_read_tag_prefix() {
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
        let make_mesh = |name: &str, id: [u8; 4], flags: u32, preview: [u8; 4]| {
            let mut data = vec![0xcd; 64 * 1024];
            data[0x00..0x400].fill(0xff);
            data[0x4c..0x50].copy_from_slice(&flags.to_be_bytes());
            data[0x54..0x58].copy_from_slice(&2i32.to_be_bytes());
            data[0x74..0x7c].fill(0);
            data[0x210..0x214].copy_from_slice(&preview);
            data[0x218..0x228].fill(0);
            data[0x240..0x244].copy_from_slice(&[0, 5, 0, 6]);
            MonolithTag {
                header: SBTagHeader {
                    identifier: 0,
                    flags: 0,
                    tag_type_idx: 0,
                    name: encode_c_string(name),
                    tag_type: FourCC(*b"mesh"),
                    tag_id: FourCC(id),
                    tag_data_offset: 0,
                    tag_data_size: 0,
                    user_data: 0,
                    version: 1,
                    destination: 0,
                    owner_index: 0,
                    signature: SBTagHeader::SIGNATURE,
                },
                data,
            }
        };

        let bytes = write_monolith(
            &mono_header,
            &[],
            &[
                make_mesh(
                    "01 first",
                    M3_FIRST_LEVEL.0,
                    LEVEL_SOLO | LEVEL_LISTED,
                    *b"LP01",
                ),
                make_mesh("02 second", *b"02ci", LEVEL_SOLO | LEVEL_LISTED, *b"LP02"),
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

        let levels = solo_levels(&archive, &M3Prefs::default(), true, false);
        assert_eq!(levels.len(), 2);
        assert_eq!(levels[0].id, M3_FIRST_LEVEL);
        assert_eq!(levels[0].preview, Some(FourCC(*b"LP01")));

        let hdr = level_header(&archive, FourCC(*b"02ci")).expect("header");
        assert_eq!(hdr.level_picture_256, Some(FourCC(*b"LP02")));
        assert_eq!(hdr.victory_scroll_step_ticks, 5);
        assert_eq!(hdr.defeat_scroll_step_ticks, 6);

        let recorded = ranges.lock().unwrap();
        assert!(!recorded.is_empty());
        for &(start, end) in recorded.iter() {
            for &(mesh_start, mesh_end) in &mesh_spans {
                if start < mesh_end && end > mesh_start {
                    assert!(
                        end <= mesh_start + M3MeshHeader::HEADER_SIZE as u64,
                        "read [{start}..{end}) crossed M3 mesh header boundary {}",
                        mesh_start + M3MeshHeader::HEADER_SIZE as u64
                    );
                }
            }
        }
    }

    #[test]
    fn m3_mp_levels_and_foundation_checksum_and_option_formatting() {
        use mandrake_tag::archive_writer::{MonolithTag, write_monolith};
        use mandrake_tag::header::{SBMonoHeader, SBTagHeader, encode_c_string};
        use mandrake_tag::tag_files::TYPE_PLUGIN;

        const TYPE_BASE: i16 = 3;

        let make_tag =
            |tag_type: [u8; 4], tag_id: [u8; 4], name: &str, data: Vec<u8>| MonolithTag {
                header: SBTagHeader {
                    identifier: 0,
                    flags: 0,
                    tag_type_idx: 0,
                    name: encode_c_string(name),
                    tag_type: FourCC(tag_type),
                    tag_id: FourCC(tag_id),
                    tag_data_offset: 0,
                    tag_data_size: 0,
                    user_data: 0,
                    version: 1,
                    destination: 0,
                    owner_index: 0,
                    signature: SBTagHeader::SIGNATURE,
                },
                data,
            };
        let make_mesh = |id: [u8; 4], name: &str, flags: u32, starts: i32, stli: [u8; 4]| {
            let mut data = vec![0xffu8; M3MeshHeader::HEADER_SIZE];
            data[0x4c..0x50].copy_from_slice(&flags.to_be_bytes());
            data[0x54..0x58].copy_from_slice(&starts.to_be_bytes());
            data[0x8c..0x90].copy_from_slice(&stli);
            data[0x210..0x214].copy_from_slice(b"LM03");
            data[0x224..0x228].fill(0);
            make_tag(*b"mesh", id, name, data)
        };

        let make_mono = |r#type: i16, name: &str, checksum: u32, tags: Vec<MonolithTag>| {
            let hdr = SBMonoHeader {
                r#type,
                version: 1,
                name: encode_c_string(name),
                description: [0; 64],
                entry_tag_count: 0,
                tag_list_count: 0,
                checksum: checksum.to_be_bytes(),
                flags: 0,
                size: 0,
                header_checksum: [0; 4],
                padding: [0; 4],
                signature: SBMonoHeader::SIG_DNG2,
            };
            write_monolith(&hdr, &[], &tags).unwrap()
        };

        let root = std::env::temp_dir().join(format!("mandrake_m3_mp_cat_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("tags")).unwrap();
        std::fs::create_dir_all(root.join("plugins")).unwrap();

        let base_bytes = make_mono(
            TYPE_BASE,
            "small",
            0x1122_3344,
            vec![
                make_tag(*b"stli", *b"ca_s", "ca_s", b"Carnage Map\rSubtitle\0".to_vec()),
                make_tag(*b"stli", *b"ju_s", "ju_s", b"Jungle Map\0".to_vec()),
                make_tag(
                    *b"stli",
                    *b"innn",
                    "innn",
                    b"Body Count\rSteal the Bacon\rLast Man on the Hill\rScavenger Hunt\rFlag Rally\rCapture the Flag\rBalls on Parade\rTerritories\rCaptures\rKing of the Hill\rStampede!\rAssassin\rHunting\rNone\r\0"
                        .to_vec(),
                ),
                make_tag(*b"stli", *b"indl", "indl", b"Timid\rSimple\rNormal\rHeroic\rLegendary\r\0".to_vec()),
                make_mesh(*b"01yu", "01 Solo", LEVEL_SOLO | LEVEL_LISTED, 1, *b"____"),
                make_mesh(*b"20ca", "200 carnage", 0x0016_0897, 5, *b"ca_s"),
                make_mesh(*b"45ju", "45 jungle", 0x0016_09ff, 4, *b"ju_s"),
                make_mesh(*b"99hd", "99 hidden", LEVEL_HIDDEN | 0x0001, 2, *b"____"),
            ],
        );
        let large_bytes = make_mono(TYPE_BASE, "large", 0x5566_7788, vec![]);
        let plugin_bytes = make_mono(
            TYPE_PLUGIN,
            "Custom Pack",
            0xabcd_ef01,
            vec![make_mesh(
                *b"pl01",
                "80 Plugin Arena",
                0x0012_0003,
                4,
                *b"____",
            )],
        );
        std::fs::write(root.join("tags/small.tag"), &base_bytes).unwrap();
        std::fs::write(root.join("tags/large.tag"), &large_bytes).unwrap();
        std::fs::write(root.join("plugins/custom_pack.tag"), &plugin_bytes).unwrap();

        assert_eq!(
            m3_foundation_checksum([0x1122_3344, 0x5566_7788]),
            0x1122_3344 ^ 0x5566_7788
        );
        assert_eq!(m3_dir_foundation_checksum(&root), 0x1122_3344 ^ 0x5566_7788);

        let game = M3Game::new(&root, None, None).expect("open synthetic M3");
        let mp = game.mp_levels();
        assert_eq!(mp.len(), 2);
        assert_eq!(mp[0].id, FourCC(*b"20ca"));
        assert_eq!(mp[0].name, b"Carnage Map");
        assert_eq!(mp[0].starting_locations, 5);
        assert_eq!(mp[0].game_types_mask, 0x0897);
        assert!(mp[0].supports_game_type(0));
        assert!(!mp[0].supports_game_type(3));
        assert_eq!(mp[1].id, FourCC(*b"45ju"));
        assert_eq!(mp[1].starting_locations, 4);

        let (mapsets, max_teams) = game.net_mapsets();
        assert_eq!(mapsets.len(), 2);
        assert_eq!(mapsets[0].entries.len(), 2);
        assert_eq!(mapsets[1].name, Text(b"Custom Pack".to_vec()));
        assert_eq!(mapsets[1].plugins, vec!["custom_pack.tag".to_owned()]);
        assert_eq!(mapsets[1].entries.len(), 1);
        assert_eq!(mapsets[1].entries[0].mesh, FourCC(*b"pl01"));
        assert!(max_teams.contains(&((NO_PLUGIN, FourCC(*b"20ca")), 5)));
        assert!(max_teams.contains(&((0xabcd_ef01u32 as i32, FourCC(*b"pl01")), 4)));

        let installed = game.installed_net_plugins();
        assert_eq!(installed.len(), 1);
        assert_eq!(installed[0].name, b"custom_pack.tag");
        assert_eq!(installed[0].checksum, 0xabcd_ef01);

        let types = game.game_type_names();
        assert_eq!(types.len(), M3_GAME_TYPE_COUNT);
        assert_eq!(types[0], Text(b"Body Count".to_vec()));
        assert_eq!(types[13], Text(b"None".to_vec()));
        assert_eq!(game.game_type_name(5), Text(b"Capture the Flag".to_vec()));

        let mut desc = crate::net::m3_host_description(
            &Text(b"Match".to_vec()),
            &Text::default(),
            game.foundation_checksum(),
            Some((FourCC(*b"20ca"), b"Carnage Map")),
            mandrake_net::game_description::PluginList::default(),
        );
        desc.parameters.options |=
            M3_HOST_OBSERVER | game_options::TEAMS | game_options::DEATHMATCH;
        desc.parameters.planning_time = 900;
        let formatted: Vec<String> = game
            .format_game_options(&desc)
            .into_iter()
            .map(|t| String::from_utf8_lossy(&t.0).into_owned())
            .collect();
        assert!(formatted.iter().any(|l| l.contains("Unit Trading")));
        assert!(formatted.iter().any(|l| l.contains("Veterans Allowed")));
        assert!(formatted.iter().any(|l| l.contains("Teams Allowed")));
        assert!(
            formatted
                .iter()
                .any(|l| l.contains("Server is Neutral Observer"))
        );
        assert!(formatted.iter().any(|l| l.contains("Deathmatch")));
        assert!(formatted.iter().any(|l| l.contains("10 Minute Time Limit")));
        assert!(
            formatted
                .iter()
                .any(|l| l.contains("30 Second Planning Time"))
        );
        assert!(
            formatted
                .iter()
                .any(|l| l.contains("Normal Difficulty Level"))
        );
        assert!(formatted.iter().any(|l| l.contains("5 starting locations")));

        let _ = std::fs::remove_dir_all(&root);
    }
}
