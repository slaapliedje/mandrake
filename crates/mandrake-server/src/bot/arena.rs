use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use anyhow::{Context, anyhow, bail};
use mandrake_common::{FourCC, NativeVfs};
use mandrake_m3_in_m2::{M3MapsetCatalog, discover_m3_assets};
use mandrake_m3_sim::M3Sim;
use mandrake_m3_sim::net_game::NetGame as M3NetGame;
use mandrake_m3_sim::statistics::M3_MAX_STAT_TEAMS;
use mandrake_net::endpoint::{Host, HostOptions};
use mandrake_net::game_description::{GameDescription, Plugin, PluginList};
use mandrake_net::game_kind::GameKind;
use mandrake_net::m3::M3_HOST_OBSERVER;
use mandrake_net::ours::BOT_MARK;
use mandrake_net::player_data::{
    JoinRequest, M3_BUILD_NUMBER, M3_PLAYER_VERSION, PlayerData, TFL_BUILD_NUMBER,
    TFL_PLAYER_VERSION,
};
use mandrake_net::tfl::DataChecksums;
use mandrake_rec::writer::{NewGameData, Recorder};
use mandrake_rec::{CommandPacket, WORLD_UNITS_PER_CELL};
use mandrake_sim::engine_move::distance2d;
use mandrake_sim::engine_rng::GameParameters;
use mandrake_sim::net_game::NetRole;
use mandrake_sim::{MapSource, Simulation};
use mandrake_tag::m3::M3MeshTag;
use mandrake_tag::{MeshMapActions, MeshTag, TagArchive, engine_tag_files};
use mandrake_tfl_sim::TflSim;
use mandrake_tfl_sim::net_game::NetGame as TflNetGame;

use crate::bot::BotMatchRoster;
use crate::bot::m3::M3WorldView;
use crate::bot::micro::flight_tracking_key;
use crate::bot::params::{BotDifficulty, BotParams, TUNABLE_I32_PARAMS};
use crate::bot::policy::{
    POLICY_FORMATIONS, POLICY_HIDDEN, POLICY_MACRO_ACTIONS, POLICY_TARGET_FEATURES,
    TacticalPolicyNet,
};
use crate::bot::roles::{
    is_explosive_projectile, is_high_damage_linear_projectile, is_projectile_extinguished_by_media,
};
use crate::bot::terrain::{is_point_wet_for_explosives, sample_ground_z};
use crate::bot::tfl::TflWorldView;
use crate::bot::world::{BotWorldView, ProjectileFlightView};

const ARENA_BOT_NAMES: [&[u8]; 4] = [
    b"[Bot] Alpha",
    b"[Bot] Bravo",
    b"[Bot] Charlie",
    b"[Bot] Delta",
];

const ARENA_BOT_COLORS: [[u16; 8]; 4] = [
    [0xd800, 0x2400, 0x2400, 0, 0xf000, 0xc800, 0x3000, 0],
    [0x2000, 0x5800, 0xd800, 0, 0xd800, 0xd800, 0xe800, 0],
    [0x2400, 0xa800, 0x3400, 0, 0xe000, 0xd000, 0x6000, 0],
    [0xe800, 0xb800, 0x1800, 0, 0x3800, 0x2800, 0x1800, 0],
];

pub fn parse_arena_game_kind(raw: &str) -> anyhow::Result<GameKind> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("myth2") || trimmed.eq_ignore_ascii_case("m2") {
        Ok(GameKind::Myth2)
    } else if trimmed.eq_ignore_ascii_case("tfl")
        || trimmed.eq_ignore_ascii_case("myth1")
        || trimmed.eq_ignore_ascii_case("m1")
    {
        Ok(GameKind::Tfl)
    } else if trimmed.eq_ignore_ascii_case("myth3") || trimmed.eq_ignore_ascii_case("m3") {
        Ok(GameKind::Myth3)
    } else {
        bail!("unknown --game {raw:?} (expected myth2, tfl, or myth3)")
    }
}

pub fn parse_arena_plugins(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn parse_arena_game_types(raw: &str) -> anyhow::Result<Vec<i16>> {
    let mut out = Vec::new();
    for item in raw.split(',') {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        let m: i16 = trimmed
            .parse()
            .with_context(|| format!("invalid game type {trimmed:?}"))?;
        anyhow::ensure!(
            (0..=12).contains(&m),
            "invalid game type {m} (expected 0..=12)"
        );
        out.push(m);
    }
    if out.is_empty() {
        bail!("at least one game type must be provided");
    }
    Ok(out)
}

pub const fn game_slug(game: GameKind) -> &'static str {
    match game {
        GameKind::Myth2 => "myth2",
        GameKind::Tfl => "tfl",
        GameKind::Myth3 => "myth3",
    }
}

pub const fn default_arena_maps(game: GameKind) -> &'static str {
    match game {
        GameKind::Myth2 => "85gi,10ph,50gu",
        GameKind::Tfl => "58cm",
        GameKind::Myth3 => "20ca",
    }
}

pub const fn default_arena_modes(_game: GameKind) -> &'static str {
    "0,2,9"
}

pub const fn film_extension_for_game(game: GameKind) -> &'static str {
    match game {
        GameKind::Myth2 => "m2rec",
        GameKind::Tfl => "tflrec",
        GameKind::Myth3 => "m3rec",
    }
}

pub const fn params_const_name_for_game(game: GameKind) -> &'static str {
    match game {
        GameKind::Myth2 => "HARD",
        GameKind::Tfl => "TFL_HARD",
        GameKind::Myth3 => "M3_HARD",
    }
}

pub const fn policy_const_name_for_game(game: GameKind) -> &'static str {
    match game {
        GameKind::Myth2 => "TRAINED_V3",
        GameKind::Tfl => "TFL_TRAINED_V3",
        GameKind::Myth3 => "M3_TRAINED_V3",
    }
}

struct PreloadedMap {
    mesh_id: FourCC,
    map_name: Vec<u8>,
    mesh_data: Vec<u8>,
    mesh: MeshTag,
    actions: Option<MeshMapActions>,
    mesh_override: bool,
    use_default_maps: bool,
    plugins: PluginList,
}

struct Myth2ArenaEnv {
    foundation_checksum: u32,
    base_archives: Vec<TagArchive>,
    default_maps_archive: Option<TagArchive>,
    maps: BTreeMap<FourCC, PreloadedMap>,
}

struct PreloadedTflMap {
    mesh_id: FourCC,
    map_name: Vec<u8>,
    team_count: usize,
    level_flags: u32,
    has_lmoth_flag: bool,
    has_koth_flag: bool,
}

struct TflArenaEnv {
    data_words: DataChecksums,
    plugin_path: Option<PathBuf>,
    maps: BTreeMap<FourCC, PreloadedTflMap>,
}

struct PreloadedM3Map {
    mesh_id: FourCC,
    map_name: Vec<u8>,
    starting_slots: usize,
    level_flags: u32,
    actions: Option<MeshMapActions>,
    has_lmoth_flag: bool,
    has_koth_flag: bool,
}

struct M3ArenaEnv {
    foundation_checksum: u32,
    archive: TagArchive,
    plugins: PluginList,
    maps: BTreeMap<FourCC, PreloadedM3Map>,
}

enum ArenaBackend {
    Myth2(Myth2ArenaEnv),
    Tfl(TflArenaEnv),
    Myth3(M3ArenaEnv),
}

pub struct ArenaEnvironment {
    game_dir: PathBuf,
    backend: ArenaBackend,
}

impl ArenaEnvironment {
    pub fn load(
        game_dir: &Path,
        myth3_dir: Option<&Path>,
        map_ids: &[FourCC],
    ) -> anyhow::Result<Self> {
        Self::load_for_game(GameKind::Myth2, game_dir, myth3_dir, map_ids)
    }

    pub fn load_for_game(
        game: GameKind,
        game_dir: &Path,
        myth3_dir: Option<&Path>,
        map_ids: &[FourCC],
    ) -> anyhow::Result<Self> {
        Self::load_for_game_with_plugins(game, game_dir, myth3_dir, map_ids, &[])
    }

    pub fn load_for_game_with_plugins(
        game: GameKind,
        game_dir: &Path,
        myth3_dir: Option<&Path>,
        map_ids: &[FourCC],
        plugins: &[String],
    ) -> anyhow::Result<Self> {
        let backend = match game {
            GameKind::Myth2 => {
                ArenaBackend::Myth2(load_myth2_env(game_dir, myth3_dir, map_ids, plugins)?)
            }
            GameKind::Tfl => ArenaBackend::Tfl(load_tfl_env(game_dir, map_ids, plugins)?),
            GameKind::Myth3 => ArenaBackend::Myth3(load_m3_env(game_dir, map_ids, plugins)?),
        };
        Ok(Self {
            game_dir: game_dir.to_path_buf(),
            backend,
        })
    }

    pub fn game_dir(&self) -> &Path {
        &self.game_dir
    }

    pub fn game_kind(&self) -> GameKind {
        match &self.backend {
            ArenaBackend::Myth2(_) => GameKind::Myth2,
            ArenaBackend::Tfl(_) => GameKind::Tfl,
            ArenaBackend::Myth3(_) => GameKind::Myth3,
        }
    }

    pub fn map_supports_mode(&self, map_id: FourCC, game_type: i16, teams_needed: usize) -> bool {
        match &self.backend {
            ArenaBackend::Myth2(env) => env.map_supports_mode(map_id, game_type, teams_needed),
            ArenaBackend::Tfl(env) => env.map_supports_mode(map_id, game_type, teams_needed),
            ArenaBackend::Myth3(env) => env.map_supports_mode(map_id, game_type, teams_needed),
        }
    }
}

fn load_myth2_env(
    game_dir: &Path,
    myth3_dir: Option<&Path>,
    map_ids: &[FourCC],
    plugins: &[String],
) -> anyhow::Result<Myth2ArenaEnv> {
    let base_only = engine_tag_files(game_dir, &[]);
    let plugin_refs: Vec<&str> = plugins.iter().map(String::as_str).collect();
    let base_files = engine_tag_files(game_dir, &plugin_refs);
    if !base_files.missing_plugins.is_empty() {
        bail!(
            "requested Myth II plugin(s) not found in {}: {:?}",
            game_dir.display(),
            base_files.missing_plugins
        );
    }
    if base_files.paths.is_empty() {
        bail!("no Myth II tag archives found in {}", game_dir.display());
    }
    let vfs = NativeVfs::new(".");
    let mut base_archives = Vec::with_capacity(base_files.paths.len());
    for p in &base_files.paths {
        let arch = TagArchive::open(&vfs, &p.to_string_lossy())
            .map_err(|e| anyhow!("opening {}: {e}", p.display()))?;
        base_archives.push(arch);
    }

    let mut requested_plugins = Vec::new();
    for (path, arch) in base_files
        .paths
        .iter()
        .zip(&base_archives)
        .skip(base_only.paths.len())
    {
        let header = arch.header();
        let plugin_name = mandrake_tag::tag_files::plugin_name(path)
            .map(|n| mandrake_rec::mac_roman::encode(&n))
            .unwrap_or_else(|| {
                path.file_name()
                    .map(|n| mandrake_rec::mac_roman::encode(&n.to_string_lossy()))
                    .unwrap_or_default()
            });
        requested_plugins.push(Plugin {
            checksum: u32::from_be_bytes(header.checksum),
            name: plugin_name,
            url: mandrake_net::player_data::until_nul(&header.description).to_vec(),
        });
    }

    let mut default_maps_archive: Option<TagArchive> = None;
    let mut default_maps_plugin: Option<Plugin> = None;
    let dm_files = engine_tag_files(game_dir, &[mandrake_session::catalog::DEFAULT_MAPS]);
    if dm_files.missing_plugins.is_empty()
        && dm_files.paths.len() > base_only.paths.len()
        && let Some(dm_path) = dm_files.paths.last()
        && let Ok(dm_arch) = TagArchive::open(&vfs, &dm_path.to_string_lossy())
    {
        let header = dm_arch.header();
        let plugin_name = mandrake_tag::tag_files::plugin_name(dm_path)
            .map(|n| mandrake_rec::mac_roman::encode(&n))
            .unwrap_or_else(|| mandrake_session::catalog::DEFAULT_MAPS.as_bytes().to_vec());
        default_maps_plugin = Some(Plugin {
            checksum: u32::from_be_bytes(header.checksum),
            name: plugin_name,
            url: mandrake_net::player_data::until_nul(&header.description).to_vec(),
        });
        default_maps_archive = Some(dm_arch);
    }

    let m3_sources = discover_m3_assets(game_dir, myth3_dir);
    let m3_catalog = if m3_sources.has_base() || !m3_sources.plugins.is_empty() {
        M3MapsetCatalog::build(m3_sources).ok()
    } else {
        None
    };

    let foundation_checksum =
        mandrake_tag::tagset::foundation_checksum_with_metaserver(game_dir, None)
            .ok()
            .flatten()
            .unwrap_or(0);

    let gameplay = Some(mandrake_common::game_options::GAMEPLAY_1_8_5 as i16);
    let stock_plugins = PluginList::for_entry_point(gameplay, &requested_plugins);

    let mut maps = BTreeMap::new();
    for &mesh_id in map_ids {
        if maps.contains_key(&mesh_id) {
            continue;
        }
        if let Some(data) = base_archives.iter().rev().find_map(|a| {
            a.find_tag_by_id(FourCC::new(*b"mesh"), mesh_id)
                .and_then(|e| a.get_tag_data(e).ok())
        }) {
            let mesh = MeshTag::from_bytes(&data).map_err(|e| anyhow!("mesh {mesh_id}: {e}"))?;
            let actions = MeshMapActions::from_mesh_bytes(&data).ok();
            maps.insert(
                mesh_id,
                PreloadedMap {
                    mesh_id,
                    map_name: mesh_id.0.to_vec(),
                    mesh_data: data,
                    mesh,
                    actions,
                    mesh_override: false,
                    use_default_maps: false,
                    plugins: stock_plugins.clone(),
                },
            );
            continue;
        }

        if let (Some(dm_arch), Some(dm_plug)) = (&default_maps_archive, &default_maps_plugin)
            && let Some(data) = dm_arch
                .find_tag_by_id(FourCC::new(*b"mesh"), mesh_id)
                .and_then(|e| dm_arch.get_tag_data(e).ok())
        {
            let mesh = MeshTag::from_bytes(&data).map_err(|e| anyhow!("mesh {mesh_id}: {e}"))?;
            let actions = MeshMapActions::from_mesh_bytes(&data).ok();
            let mut combined = requested_plugins.clone();
            if !combined.iter().any(|p| p.checksum == dm_plug.checksum) {
                combined.push(dm_plug.clone());
            }
            let plugins = PluginList::for_entry_point(gameplay, &combined);
            maps.insert(
                mesh_id,
                PreloadedMap {
                    mesh_id,
                    map_name: mesh_id.0.to_vec(),
                    mesh_data: data,
                    mesh,
                    actions,
                    mesh_override: false,
                    use_default_maps: true,
                    plugins,
                },
            );
            continue;
        }

        if let Some(catalog) = &m3_catalog
            && let Some((mapset, map_entry)) = catalog
                .mapsets
                .iter()
                .find_map(|ms| ms.maps.iter().find(|m| m.id == mesh_id).map(|m| (ms, m)))
        {
            let base_path = base_files
                .paths
                .first()
                .ok_or_else(|| anyhow!("missing Myth II foundation archive"))?;
            let overrides: Vec<TagArchive> = base_files.paths[1..]
                .iter()
                .filter_map(|p| TagArchive::open(&vfs, &p.to_string_lossy()).ok())
                .collect();
            let m2_layered = TagArchive::open(&vfs, &base_path.to_string_lossy())
                .map_err(|e| anyhow!("opening {}: {e}", base_path.display()))?
                .with_overrides(overrides);
            let m3_map = mandrake_m3_in_m2::load_m3_in_m2_map_from_catalog(
                catalog,
                mapset,
                mesh_id,
                &m2_layered,
            )
            .map_err(|e| anyhow!("loading Myth III map {mesh_id}: {e}"))?;
            let actions = MeshMapActions::from_mesh_bytes(&m3_map.patched_m2_bytes).ok();
            let virtual_plugin = mandrake_session::m3_in_m2::virtual_plugin_for_mapset(mapset);
            let plugins = PluginList::for_entry_point(gameplay, &[virtual_plugin]);
            maps.insert(
                mesh_id,
                PreloadedMap {
                    mesh_id,
                    map_name: mandrake_rec::mac_roman::encode(&map_entry.name),
                    mesh_data: m3_map.patched_m2_bytes,
                    mesh: m3_map.patched_m2_mesh,
                    actions,
                    mesh_override: true,
                    use_default_maps: false,
                    plugins,
                },
            );
            continue;
        }

        bail!(
            "map {mesh_id} not found in {} (checked stock archives, Patch 1.8.5 Maps, and Myth III mapsets)",
            game_dir.display()
        );
    }

    Ok(Myth2ArenaEnv {
        foundation_checksum,
        base_archives,
        default_maps_archive,
        maps,
    })
}

fn load_tfl_env(
    game_dir: &Path,
    map_ids: &[FourCC],
    plugins: &[String],
) -> anyhow::Result<TflArenaEnv> {
    anyhow::ensure!(
        plugins.len() <= 1,
        "TFL supports at most 1 external plugin at a time, got {}: {:?}",
        plugins.len(),
        plugins
    );
    let resolved_plugin = match plugins.first() {
        Some(spec) => {
            let found = crate::config::find_tfl_plugin(game_dir, spec).ok_or_else(|| {
                anyhow!(
                    "requested TFL plugin {spec:?} not found in {}/tags/plugins",
                    game_dir.display()
                )
            })?;
            Some(found)
        }
        None => None,
    };
    let plugin_path = resolved_plugin.as_ref().map(|p| p.path.clone());
    let plugin_checksum = resolved_plugin.as_ref().map(|p| p.checksum);
    let tags = mandrake_tag::tag_files::open_tfl_tags_with_plugin(game_dir, plugin_path.as_deref())
        .map_err(|e| anyhow!("opening TFL tags in {}: {e}", game_dir.display()))?;
    let data_words = mandrake_tag::tag_files::tfl_data_checksums(game_dir, plugin_checksum)
        .unwrap_or(crate::config::DEFAULT_TFL_DATA_WORDS);

    let mut maps = BTreeMap::new();
    for &mesh_id in map_ids {
        if maps.contains_key(&mesh_id) {
            continue;
        }
        let entry = tags
            .find_tag_by_id(FourCC::new(*b"mesh"), mesh_id)
            .ok_or_else(|| anyhow!("TFL map {mesh_id} not found in {}", game_dir.display()))?;
        let data = tags
            .get_tag_data(entry)
            .map_err(|e| anyhow!("reading TFL mesh {mesh_id}: {e}"))?;
        let mesh = mandrake_tag::tfl::TflMesh::from_bytes(&data)
            .map_err(|e| anyhow!("parsing TFL mesh {mesh_id}: {e}"))?;
        let level_header = mandrake_session::tfl::TflLevelHeader::from_mesh(&data);
        let map_name = level_header
            .as_ref()
            .map(|h| mandrake_session::tfl::level_name(&tags, mesh_id, h))
            .unwrap_or_else(|| mesh_id.0.to_vec());
        let level_flags = level_header.as_ref().map_or(0, |h| h.flags);
        let team_count = mesh
            .palettes
            .iter()
            .filter(|p| p.marker_type == 3)
            .fold(0i32, |n, p| n.max(i32::from(p.team_index()) + 1))
            .max(0) as usize;
        let has_flag = |flag_type: i16| {
            mesh.palettes
                .iter()
                .filter(|p| p.marker_type == 1)
                .any(|p| {
                    tags.find_tag_by_id(FourCC::new(*b"scen"), p.tag_id)
                        .and_then(|e| tags.get_tag_data(e).ok())
                        .is_some_and(|scen| {
                            scen.len() >= 0x12
                                && i16::from_be_bytes([scen[0x10], scen[0x11]]) == flag_type
                        })
                })
        };
        maps.insert(
            mesh_id,
            PreloadedTflMap {
                mesh_id,
                map_name,
                team_count,
                level_flags,
                has_lmoth_flag: has_flag(2),
                has_koth_flag: has_flag(9),
            },
        );
    }

    Ok(TflArenaEnv {
        data_words,
        plugin_path,
        maps,
    })
}

fn load_m3_env(
    game_dir: &Path,
    map_ids: &[FourCC],
    plugins: &[String],
) -> anyhow::Result<M3ArenaEnv> {
    let plugin_refs: Vec<&str> = plugins.iter().map(String::as_str).collect();
    let m3_files = mandrake_tag::m3::m3_tag_files_with_plugins(game_dir, &plugin_refs);
    if !m3_files.missing_plugins.is_empty() {
        bail!(
            "requested Myth III plugin(s) not found in {}: {:?}",
            game_dir.display(),
            m3_files.missing_plugins
        );
    }
    let base_len = mandrake_tag::m3::m3_tag_files(game_dir).len();
    let archive = mandrake_tag::m3::open_m3_tag_files(game_dir, &m3_files, false)
        .map_err(|e| anyhow!("opening Myth III tags in {}: {e}", game_dir.display()))?;
    let vfs = NativeVfs::new(".");
    let mut active_plugins = Vec::new();
    for path in m3_files.paths.iter().skip(base_len) {
        let checksum = TagArchive::open(&vfs, &path.to_string_lossy())
            .map(|a| u32::from_be_bytes(a.header().checksum))
            .unwrap_or(0);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned().into_bytes())
            .unwrap_or_default();
        active_plugins.push(Plugin {
            checksum,
            name,
            url: Vec::new(),
        });
    }
    let foundation_checksum = mandrake_session::m3::m3_dir_foundation_checksum(game_dir);

    let mut maps = BTreeMap::new();
    for &mesh_id in map_ids {
        if maps.contains_key(&mesh_id) {
            continue;
        }
        let entry = archive
            .find_tag_by_id(FourCC::new(*b"mesh"), mesh_id)
            .ok_or_else(|| anyhow!("Myth III map {mesh_id} not found in {}", game_dir.display()))?;
        let data = archive
            .get_tag_data(entry)
            .map_err(|e| anyhow!("reading Myth III mesh {mesh_id}: {e}"))?;
        let mesh = M3MeshTag::from_bytes(&data)
            .map_err(|e| anyhow!("parsing Myth III mesh {mesh_id}: {e}"))?;
        let map_name = mandrake_session::m3::level_header(&archive, mesh_id)
            .map(|h| mandrake_session::m3::level_name(&archive, mesh_id, &h))
            .unwrap_or_else(|| mesh_id.0.to_vec());
        let palette_team_count = mesh
            .mesh
            .palettes
            .iter()
            .filter(|p| p.marker_type == 3 && (p.flags & 0x10) == 0)
            .filter_map(|p| usize::try_from(p.team_index()).ok())
            .map(|t| t + 1)
            .max()
            .unwrap_or(0)
            .min(16);
        let raw_starts = mesh.header.starting_locations.clamp(0, 16) as usize;
        let starting_slots = if raw_starts > 0 {
            raw_starts
        } else {
            palette_team_count
        };
        let actions = MeshMapActions::from_mesh_bytes(&data).ok();
        let has_flag = |flag_type: i16| {
            mesh.mesh
                .palettes
                .iter()
                .filter(|p| p.marker_type == 1)
                .any(|p| {
                    archive
                        .find_tag_by_id(FourCC::new(*b"scen"), p.tag_id)
                        .and_then(|e| archive.get_tag_data(e).ok())
                        .is_some_and(|scen| {
                            scen.len() >= 0x12
                                && i16::from_be_bytes([scen[0x10], scen[0x11]]) == flag_type
                        })
                })
        };
        maps.insert(
            mesh_id,
            PreloadedM3Map {
                mesh_id,
                map_name,
                starting_slots,
                level_flags: mesh.header.flags,
                actions,
                has_lmoth_flag: has_flag(2),
                has_koth_flag: has_flag(9),
            },
        );
    }

    Ok(M3ArenaEnv {
        foundation_checksum,
        archive,
        plugins: PluginList(active_plugins),
        maps,
    })
}

fn m3_reserved_teams_mask(actions: &MeshMapActions, game_type: i16) -> u32 {
    let mut mask = 0u32;
    let prta = u32::from_be_bytes(*b"prta");
    for a in actions
        .actions
        .iter()
        .filter(|a| a.identifier != 0 && a.tag == prta)
    {
        for p in &a.parameters {
            if p.kind != 5
                || p.count <= 1
                || p.values.first().copied() != Some(i32::from(game_type))
            {
                continue;
            }
            for &t in p.values.iter().take(p.count as usize).skip(1) {
                if (0..16).contains(&t) {
                    mask |= 1u32 << (t as u32);
                }
            }
        }
    }
    mask
}

impl TflArenaEnv {
    fn map_supports_mode(&self, map_id: FourCC, game_type: i16, teams_needed: usize) -> bool {
        let Some(pre) = self.maps.get(&map_id) else {
            return false;
        };
        if pre.team_count < teams_needed {
            return false;
        }
        match game_type {
            2 => pre.has_lmoth_flag || (pre.level_flags & (1u32 << 2)) != 0,
            9 => pre.has_koth_flag || (pre.level_flags & (1u32 << 9)) != 0,
            _ => true,
        }
    }
}

impl M3ArenaEnv {
    fn map_supports_mode(&self, map_id: FourCC, game_type: i16, teams_needed: usize) -> bool {
        let Some(pre) = self.maps.get(&map_id) else {
            return false;
        };
        let reserved_mask = pre
            .actions
            .as_ref()
            .map_or(0, |a| m3_reserved_teams_mask(a, game_type));
        let open = (0..pre.starting_slots)
            .filter(|&t| (reserved_mask & (1u32 << (t as u32))) == 0)
            .count();
        if open < teams_needed {
            return false;
        }
        match game_type {
            2 => pre.has_lmoth_flag || (pre.level_flags & (1u32 << 2)) != 0,
            9 => pre.has_koth_flag || (pre.level_flags & (1u32 << 9)) != 0,
            _ => true,
        }
    }
}

impl Myth2ArenaEnv {
    fn map_supports_mode(&self, map_id: FourCC, game_type: i16, teams_needed: usize) -> bool {
        let Some(pre) = self.maps.get(&map_id) else {
            return false;
        };
        let team_count = pre
            .mesh
            .palettes
            .iter()
            .filter(|p| p.marker_type == 3)
            .fold(0i32, |n, p| n.max(i32::from(p.team_index()) + 1));
        let (_, reserved) = mandrake_sim::players::reserved_teams(pre.actions.as_ref(), game_type);
        let playable_slots = (team_count - reserved).max(0) as usize;
        if playable_slots < teams_needed {
            return false;
        }
        match game_type {
            2 | 9 => {
                let mut refs: Vec<&TagArchive> = self.base_archives.iter().collect();
                if pre.use_default_maps
                    && let Some(dm) = &self.default_maps_archive
                {
                    refs.push(dm);
                }
                let has_hill_flag =
                    pre.mesh
                        .palettes
                        .iter()
                        .filter(|p| p.marker_type == 1)
                        .any(|p| {
                            refs.iter()
                                .rev()
                                .find_map(|a| {
                                    a.find_tag_by_id(FourCC::new(*b"scen"), p.tag_id)
                                        .and_then(|e| a.get_tag_data(e).ok())
                                })
                                .is_some_and(|scen| {
                                    scen.len() >= 0x12
                                        && i16::from_be_bytes([scen[0x10], scen[0x11]]) == game_type
                                })
                        });
                has_hill_flag || pre.mesh_override
            }
            _ => true,
        }
    }

    fn build_match_sim(
        &self,
        spec: &ArenaMatchSpec,
    ) -> anyhow::Result<(NewGameData, Vec<u8>, Simulation)> {
        let pre = self
            .maps
            .get(&spec.map)
            .ok_or_else(|| anyhow!("map {} was not preloaded", spec.map))?;
        anyhow::ensure!(
            spec.sides.len() >= 2 && spec.sides.len() <= ARENA_BOT_NAMES.len(),
            "arena match requires 2..=4 bot sides, got {}",
            spec.sides.len()
        );

        let mut desc = mandrake_session::net::host_description(
            &mandrake_session::Text(b"Bot Arena".to_vec()),
            &mandrake_session::Text::default(),
            self.foundation_checksum,
        );
        desc.parameters.mesh = pre.mesh_id.0;
        desc.parameters.game_type = spec.game_type;
        desc.parameters.time_limit = spec.max_ticks.clamp(120, 108_000) as i32;
        desc.parameters.max_players = 16;
        desc.parameters.options |= mandrake_common::game_options::HOST_OBSERVER;
        desc.parameters.planning_time = 0;
        desc.plugins = pre.plugins.clone();
        desc.parameters.plugin_count = desc.plugins.0.len() as u16;
        desc.map_name = pre.map_name.clone();

        let game = build_headless_new_game_data(&desc, spec.sides.len(), spec.seed)?;
        let film_header = mandrake_net::client::film(game.clone(), &[], 0, b"Bot Arena");

        let mut refs: Vec<&TagArchive> = self.base_archives.iter().collect();
        if pre.use_default_maps
            && let Some(dm) = &self.default_maps_archive
        {
            refs.push(dm);
        }
        let mesh_id = pre.mesh_id;
        let mesh_override = pre.mesh_override;
        let mesh_bytes_ref = &pre.mesh_data;
        let tags = |g: [u8; 4], id: FourCC| {
            if mesh_override && g == *b"mesh" && id == mesh_id {
                return Some(mesh_bytes_ref.clone());
            }
            refs.iter().rev().find_map(|a| {
                a.find_tag_by_id(FourCC::new(g), id)
                    .and_then(|e| a.get_tag_data(e).ok())
            })
        };
        let params =
            GameParameters::from_film(&film_header).unwrap_or(GameParameters::COMMAND_LINE);
        let map_source = MapSource {
            mesh_data: &pre.mesh_data,
            mesh: &pre.mesh,
            tags: &tags,
            params,
        };
        let (sim, _) =
            Simulation::start_network_game(&film_header, NetRole::Host, &[], &map_source, &refs)
                .map_err(|e| anyhow!("starting sim on {}: {e}", spec.map))?;
        Ok((game, film_header, sim))
    }
}

fn build_headless_new_game_data(
    description: &GameDescription,
    bot_count: usize,
    seed: u32,
) -> anyhow::Result<NewGameData> {
    let mut server_player = PlayerData::new(b"Bot Arena", b"Bot Arena", [0; 8]);
    server_player.field_22 = mandrake_net::ours::SERVER_MARK;
    let mut host = Host::new(
        HostOptions {
            player: JoinRequest {
                name: b"Bot Arena".to_vec(),
                password: Vec::new(),
                player: server_player,
            },
            password: Vec::new(),
            description: description.clone(),
        },
        0xa635,
        0,
    );
    let _ = host.poll(0);
    host.set_bot_evict_cap(Some(1 + bot_count));
    for idx in 0..bot_count {
        host.add_bot(
            ARENA_BOT_NAMES[idx],
            ARENA_BOT_COLORS[idx],
            (idx as u64 + 1) * 10,
        )
        .ok_or_else(|| anyhow!("failed adding virtual bot seat {idx}"))?;
    }
    let _ = host.poll(50);
    host.start_preview(seed)
        .ok_or_else(|| anyhow!("Host::start_preview returned None"))?
        .map_err(|e| anyhow!("Host::start_preview failed: {e:?}"))
}

#[derive(Debug, Clone)]
pub struct ArenaMatchSpec {
    pub map: FourCC,
    pub game_type: i16,
    pub seed: u32,
    pub max_ticks: u32,
    pub sides: Vec<BotParams>,
    pub record_film: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SideTelemetry {
    pub net_id: u8,
    pub player_index: i16,
    pub sim_team: i16,
    pub commands_sent: u32,
    pub enemy_damage_dealt: i32,
    pub own_friendly_fire_damage: i32,
    pub kills: i32,
    pub remaining_vitality: i32,
    pub flag_score: i32,
    pub media_sensitive_throws: u32,
    pub wet_dud_throws: u32,
    pub incoming_projectile_threats: u32,
    pub dodged_projectiles: u32,
}

#[derive(Debug, Clone)]
pub struct ArenaMatchOutcome {
    pub map: FourCC,
    pub game_type: i16,
    pub seed: u32,
    pub end_tick: u32,
    pub game_over: bool,
    pub winner_side: Option<usize>,
    pub out_of_sync: usize,
    pub stopped: Option<String>,
    pub sides: Vec<SideTelemetry>,
    pub film_bytes: Option<Vec<u8>>,
}

struct ActiveMediaThrow {
    side: usize,
    last_pos: (i32, i32),
    last_z: i32,
    touched_wet: bool,
}

struct ThreatenedUnitState {
    monster_idx: usize,
    start_pos: (i32, i32),
    prev_tick_hp: i32,
}

struct ActiveProjectileThreat {
    defender_side: usize,
    last_pos: (i32, i32),
    threat_radius: i32,
    units: Vec<ThreatenedUnitState>,
}

pub fn run_bot_match(game_dir: &Path, spec: &ArenaMatchSpec) -> anyhow::Result<ArenaMatchOutcome> {
    let env = ArenaEnvironment::load(game_dir, None, &[spec.map])?;
    run_bot_match_with_env(&env, spec)
}

pub fn run_bot_match_with_env(
    env: &ArenaEnvironment,
    spec: &ArenaMatchSpec,
) -> anyhow::Result<ArenaMatchOutcome> {
    run_bot_match_with_policies(env, spec, None)
}

pub fn run_bot_match_with_policies(
    env: &ArenaEnvironment,
    spec: &ArenaMatchSpec,
    side_policies: Option<&[TacticalPolicyNet]>,
) -> anyhow::Result<ArenaMatchOutcome> {
    match &env.backend {
        ArenaBackend::Myth2(m2) => run_myth2_bot_match(m2, spec, side_policies),
        ArenaBackend::Tfl(tfl) => run_tfl_bot_match(&env.game_dir, tfl, spec, side_policies),
        ArenaBackend::Myth3(m3) => run_m3_bot_match(m3, spec, side_policies),
    }
}

fn run_myth2_bot_match(
    env: &Myth2ArenaEnv,
    spec: &ArenaMatchSpec,
    side_policies: Option<&[TacticalPolicyNet]>,
) -> anyhow::Result<ArenaMatchOutcome> {
    let (game_data, _film_hdr, mut sim) = env.build_match_sim(spec)?;
    if spec.record_film {
        sim.recorded_commands = Some(Vec::new());
    }

    let bot_configs: Vec<(u8, BotParams, TacticalPolicyNet)> = spec
        .sides
        .iter()
        .enumerate()
        .map(|(idx, &params)| {
            let pol = side_policies
                .and_then(|p| p.get(idx).copied())
                .unwrap_or(TacticalPolicyNet::default_for(GameKind::Myth2));
            ((idx + 1) as u8, params, pol)
        })
        .collect();
    let mut roster =
        BotMatchRoster::from_sim_with_bot_policies(&sim, game_data.seed(), &bot_configs);

    let mut side_info: Vec<SideTelemetry> = roster
        .bots()
        .iter()
        .map(|bot| {
            let ident = bot
                .resolve_identity(&sim)
                .expect("arena bot net_id present in sim players");
            SideTelemetry {
                net_id: ident.net_id,
                player_index: ident.player_index,
                sim_team: ident.team,
                ..SideTelemetry::default()
            }
        })
        .collect();

    let mut active_media_throws: BTreeMap<i32, ActiveMediaThrow> = BTreeMap::new();
    let mut active_threats: BTreeMap<i32, ActiveProjectileThreat> = BTreeMap::new();

    let hard_tick_cap = spec.max_ticks.saturating_add(360);
    while !sim.engine.game.game_over
        && sim.engine_stop.is_none()
        && sim.current_tick < hard_tick_cap
    {
        let tick = sim.current_tick;
        for (bot_net_id, kind, payload) in roster.tick_wire(&sim) {
            if let Some(st) = side_info.iter_mut().find(|s| s.net_id == bot_net_id) {
                st.commands_sent += 1;
            }
            sim.queue_incoming_command(CommandPacket::parse(tick + 1, bot_net_id, kind, &payload));
        }
        sim.queue_incoming_command(CommandPacket::parse(tick + 1, 0, 0, &[]));

        observe_flights_before_step(
            &sim,
            &mut side_info,
            &mut active_media_throws,
            &mut active_threats,
        );

        sim.net_head(false);
        sim.step();
        sim.net_end_of_batch(1);
        for mut out_pkt in sim.take_outgoing_commands() {
            out_pkt.tick = sim.current_tick + 1;
            out_pkt.player_index = 0;
            sim.queue_incoming_command(out_pkt);
        }

        resolve_finished_flights_after_step(
            &sim,
            &mut side_info,
            &mut active_media_throws,
            &mut active_threats,
        );
    }

    populate_final_statistics(&sim, &mut side_info);
    let winner_side = determine_winner_side(&sim, spec.game_type, &side_info);

    let film_bytes = if spec.record_film {
        let commands = sim.recorded_commands.clone().unwrap_or_default();
        let mut recorder = Recorder::new(game_data, &[]);
        for pkt in &commands {
            recorder.record_packet(pkt);
        }
        let body = recorder.finish(sim.current_tick);
        let name = b"Bot Arena Match";
        Some(mandrake_rec::writer::film_file(
            name,
            mandrake_rec::writer::subgroup_for_name(name, &[]),
            &body,
        ))
    } else {
        None
    };

    Ok(ArenaMatchOutcome {
        map: spec.map,
        game_type: spec.game_type,
        seed: spec.seed,
        end_tick: sim.current_tick,
        game_over: sim.engine.game.game_over,
        winner_side,
        out_of_sync: sim.out_of_sync.len(),
        stopped: sim.engine_stop.as_ref().map(ToString::to_string),
        sides: side_info,
        film_bytes,
    })
}

fn run_tfl_bot_match(
    game_dir: &Path,
    env: &TflArenaEnv,
    spec: &ArenaMatchSpec,
    side_policies: Option<&[TacticalPolicyNet]>,
) -> anyhow::Result<ArenaMatchOutcome> {
    let pre = env
        .maps
        .get(&spec.map)
        .ok_or_else(|| anyhow!("TFL map {} was not preloaded", spec.map))?;
    anyhow::ensure!(
        spec.sides.len() >= 2 && spec.sides.len() <= ARENA_BOT_NAMES.len(),
        "arena match requires 2..=4 bot sides, got {}",
        spec.sides.len()
    );

    let mut desc = mandrake_session::net::tfl_host_description(
        &mandrake_session::Text(b"Bot Arena".to_vec()),
        &mandrake_session::Text::default(),
        env.data_words,
    );
    desc.parameters.mesh = pre.mesh_id.0;
    desc.parameters.game_type = spec.game_type;
    desc.parameters.time_limit = spec.max_ticks.clamp(120, 108_000) as i32;
    desc.parameters.max_players = 16;
    desc.parameters.options |= mandrake_common::game_options::HOST_OBSERVER;
    desc.parameters.planning_time = 0;
    desc.map_name = pre.map_name.clone();

    let mut players = Vec::with_capacity(spec.sides.len());
    for idx in 0..spec.sides.len() {
        let mut pl = PlayerData::new(
            ARENA_BOT_NAMES[idx],
            ARENA_BOT_NAMES[idx],
            ARENA_BOT_COLORS[idx],
        );
        pl.net_id = (idx + 1) as i32;
        pl.field_22 = BOT_MARK;
        pl.version = TFL_PLAYER_VERSION;
        pl.build = TFL_BUILD_NUMBER;
        players.push(pl);
    }

    let mut game = mandrake_net::tfl::new_game(&desc, &players, 0)
        .map_err(|e| anyhow!("building TFL new game on {}: {e:?}", spec.map))?;
    game.parameters.seed = spec.seed;
    let init_film = crate::tfl_game::film(&game, env.data_words, b"", 0, &[], &[]);
    let mut sim =
        TflSim::network_game_with_plugin(game_dir, env.plugin_path.as_deref(), &init_film)
            .map_err(|e| anyhow!("starting TFL sim on {}: {e}", spec.map))?;

    let bot_configs: Vec<(u8, BotParams, TacticalPolicyNet)> = spec
        .sides
        .iter()
        .enumerate()
        .map(|(idx, &params)| {
            let pol = side_policies
                .and_then(|p| p.get(idx).copied())
                .unwrap_or(TacticalPolicyNet::default_for(GameKind::Tfl));
            ((idx + 1) as u8, params, pol)
        })
        .collect();
    let init_view = TflWorldView::new(&sim);
    let mut roster = BotMatchRoster::from_world_view_with_bot_policies(
        &init_view,
        game.parameters.seed,
        &bot_configs,
    );

    let mut side_info: Vec<SideTelemetry> = roster
        .bots()
        .iter()
        .map(|bot| {
            let ident = bot
                .resolve_identity_view(&init_view)
                .expect("arena bot net_id present in TFL sim players");
            SideTelemetry {
                net_id: ident.net_id,
                player_index: ident.player_index,
                sim_team: ident.team,
                ..SideTelemetry::default()
            }
        })
        .collect();

    let mut net = TflNetGame::new(0, 0);
    let mut active_media_throws: BTreeMap<i32, ActiveMediaThrow> = BTreeMap::new();
    let mut active_threats: BTreeMap<i32, ActiveProjectileThreat> = BTreeMap::new();
    let mut stopped: Option<String> = None;

    let hard_tick_cap = spec.max_ticks.saturating_add(360);
    while !sim.game_over() && stopped.is_none() && sim.tick < hard_tick_cap {
        let tick = sim.tick;
        {
            let view = TflWorldView::new(&sim);
            for (bot_net_id, kind, payload) in roster.tick_view_wire(&view, &view) {
                if let Some(st) = side_info.iter_mut().find(|s| s.net_id == bot_net_id) {
                    st.commands_sent += 1;
                    net.queue_incoming_command(CommandPacket::parse(
                        tick + 1,
                        st.player_index as u8,
                        kind,
                        &payload,
                    ));
                }
            }
            observe_flights_before_step_view(
                &view,
                &mut side_info,
                &mut active_media_throws,
                &mut active_threats,
            );
        }
        net.queue_incoming_command(CommandPacket::parse(tick + 1, 0, 0, &[]));

        if let Err(stop) = net.body(&mut sim) {
            stopped = Some(stop.to_string());
            break;
        }

        let view_after = TflWorldView::new(&sim);
        resolve_finished_flights_after_step_view(
            &view_after,
            &mut side_info,
            &mut active_media_throws,
            &mut active_threats,
        );
    }

    populate_final_statistics_tfl(&sim, &mut side_info);
    let held_flag_team = TflWorldView::new(&sim)
        .objective_flag(0)
        .map(|f| f.holder_team);
    let winner_side = determine_winner_side_common(
        sim.game_over(),
        (sim.winning_team >= 0).then_some(sim.winning_team),
        held_flag_team,
        spec.game_type,
        &side_info,
    );

    let film_bytes = if spec.record_film {
        let ran: Vec<CommandPacket> = net
            .recorded
            .iter()
            .filter(|c| c.tick < sim.tick)
            .cloned()
            .collect();
        Some(crate::tfl_game::film(
            &game,
            env.data_words,
            b"Bot Arena Match",
            sim.tick,
            &[],
            &ran,
        ))
    } else {
        None
    };

    Ok(ArenaMatchOutcome {
        map: spec.map,
        game_type: spec.game_type,
        seed: spec.seed,
        end_tick: sim.tick,
        game_over: sim.game_over(),
        winner_side,
        out_of_sync: net.out_of_sync.len(),
        stopped,
        sides: side_info,
        film_bytes,
    })
}

fn run_m3_bot_match(
    env: &M3ArenaEnv,
    spec: &ArenaMatchSpec,
    side_policies: Option<&[TacticalPolicyNet]>,
) -> anyhow::Result<ArenaMatchOutcome> {
    let pre = env
        .maps
        .get(&spec.map)
        .ok_or_else(|| anyhow!("Myth III map {} was not preloaded", spec.map))?;
    anyhow::ensure!(
        spec.sides.len() >= 2 && spec.sides.len() <= ARENA_BOT_NAMES.len(),
        "arena match requires 2..=4 bot sides, got {}",
        spec.sides.len()
    );

    let mut desc = mandrake_session::net::m3_host_description(
        &mandrake_session::Text(b"Bot Arena".to_vec()),
        &mandrake_session::Text::default(),
        env.foundation_checksum,
        Some((pre.mesh_id, &pre.map_name)),
        env.plugins.clone(),
    );
    desc.parameters.game_type = spec.game_type;
    desc.parameters.time_limit = spec.max_ticks.clamp(120, 108_000) as i32;
    desc.parameters.max_players = 16;
    desc.parameters.options |= M3_HOST_OBSERVER;
    desc.parameters.planning_time = 0;

    let mut players = Vec::with_capacity(spec.sides.len() + 1);
    let mut server_player = PlayerData::new(b"Bot Arena", b"Bot Arena", [0; 8]);
    server_player.net_id = 0;
    server_player.field_22 = mandrake_net::ours::SERVER_MARK;
    players.push(server_player);
    for idx in 0..spec.sides.len() {
        let mut pl = PlayerData::new(
            ARENA_BOT_NAMES[idx],
            ARENA_BOT_NAMES[idx],
            ARENA_BOT_COLORS[idx],
        );
        pl.net_id = (idx + 1) as i32;
        pl.field_22 = BOT_MARK;
        pl.version = M3_PLAYER_VERSION;
        pl.build = M3_BUILD_NUMBER;
        players.push(pl);
    }

    let mut header = mandrake_net::m3::new_game(&desc, &players, 0)
        .map_err(|e| anyhow!("building Myth III new game on {}: {e:?}", spec.map))?;
    header.initial_seed = spec.seed;
    let mut sim = M3Sim::new_network(&env.archive, header.clone())
        .map_err(|e| anyhow!("starting Myth III sim on {}: {e}", spec.map))?;

    let bot_configs: Vec<(u8, BotParams, TacticalPolicyNet)> = spec
        .sides
        .iter()
        .enumerate()
        .map(|(idx, &params)| {
            let pol = side_policies
                .and_then(|p| p.get(idx).copied())
                .unwrap_or(TacticalPolicyNet::default_for(GameKind::Myth3));
            ((idx + 1) as u8, params, pol)
        })
        .collect();
    let init_view = M3WorldView::new(&sim);
    let mut roster = BotMatchRoster::from_world_view_with_bot_policies(
        &init_view,
        header.initial_seed,
        &bot_configs,
    );

    let mut side_info: Vec<SideTelemetry> = roster
        .bots()
        .iter()
        .map(|bot| {
            let ident = bot
                .resolve_identity_view(&init_view)
                .expect("arena bot net_id present in Myth III sim players");
            SideTelemetry {
                net_id: ident.net_id,
                player_index: ident.player_index,
                sim_team: ident.team,
                ..SideTelemetry::default()
            }
        })
        .collect();

    let mut net = M3NetGame::new(0, 0);
    let mut active_media_throws: BTreeMap<i32, ActiveMediaThrow> = BTreeMap::new();
    let mut active_threats: BTreeMap<i32, ActiveProjectileThreat> = BTreeMap::new();
    let mut stopped: Option<String> = None;

    let hard_tick_cap = spec.max_ticks.saturating_add(360);
    while !sim.game_over() && stopped.is_none() && sim.tick < hard_tick_cap {
        let tick = sim.tick;
        {
            let view = M3WorldView::new(&sim);
            for (bot_net_id, kind, payload) in roster.tick_view_wire(&view, &view) {
                if let Some(st) = side_info.iter_mut().find(|s| s.net_id == bot_net_id) {
                    st.commands_sent += 1;
                    net.queue_incoming_command(CommandPacket::parse(
                        tick + 1,
                        st.player_index as u8,
                        kind,
                        &payload,
                    ));
                }
            }
            observe_flights_before_step_view(
                &view,
                &mut side_info,
                &mut active_media_throws,
                &mut active_threats,
            );
        }
        net.queue_incoming_command(CommandPacket::parse(tick + 1, 0, 0, &[]));

        if let Err(stop) = net.body(&mut sim) {
            stopped = Some(stop.to_string());
            break;
        }

        let view_after = M3WorldView::new(&sim);
        resolve_finished_flights_after_step_view(
            &view_after,
            &mut side_info,
            &mut active_media_throws,
            &mut active_threats,
        );
    }

    populate_final_statistics_m3(&sim, &mut side_info);
    let held_flag_team = M3WorldView::new(&sim)
        .objective_flag(0)
        .map(|f| f.holder_team);
    let winner_side = determine_winner_side_common(
        sim.game_over(),
        sim.mp_state.winning_team,
        held_flag_team,
        spec.game_type,
        &side_info,
    );

    let film_bytes = if spec.record_film {
        let ran: Vec<CommandPacket> = net
            .recorded
            .iter()
            .filter(|c| c.tick < sim.tick)
            .cloned()
            .collect();
        crate::m3_game::film(&header, "Bot Arena Match", sim.tick, &ran).ok()
    } else {
        None
    };

    Ok(ArenaMatchOutcome {
        map: spec.map,
        game_type: spec.game_type,
        seed: spec.seed,
        end_tick: sim.tick,
        game_over: sim.game_over(),
        winner_side,
        out_of_sync: net.out_of_sync.len(),
        stopped,
        sides: side_info,
        film_bytes,
    })
}

fn observe_flights_before_step(
    sim: &Simulation,
    sides: &mut [SideTelemetry],
    active_media: &mut BTreeMap<i32, ActiveMediaThrow>,
    active_threats: &mut BTreeMap<i32, ActiveProjectileThreat>,
) {
    let world = &sim.engine;
    for threat in active_threats.values_mut() {
        for u in &mut threat.units {
            if let Some(m) = world.monsters.get(u.monster_idx) {
                u.prev_tick_hp = m.object.vitality.max(0);
            }
        }
    }

    for (slot, proj) in sim
        .combat
        .flight
        .flights
        .iter()
        .chain(world.projectile_records.iter())
        .enumerate()
    {
        let key = flight_tracking_key(proj.as_ref(), slot);
        let pos = (proj.object.x, proj.object.y);
        let z = proj.object.z;
        let wet_now = proj.object.shape_flags & 0x40 != 0;

        if let Some(mt) = active_media.get_mut(&key) {
            mt.last_pos = pos;
            mt.last_z = z;
            mt.touched_wet |= wet_now;
        } else if proj.owner_monster >= 0
            && let Some(owner_m) = world.monsters.get(proj.owner_monster as usize)
            && let Some(side_idx) = sides.iter().position(|s| s.sim_team == owner_m.team)
            && is_explosive_projectile(&world.catalog, proj.definition).is_some()
            && is_projectile_extinguished_by_media(&world.catalog, proj.definition)
        {
            sides[side_idx].media_sensitive_throws += 1;
            active_media.insert(
                key,
                ActiveMediaThrow {
                    side: side_idx,
                    last_pos: pos,
                    last_z: z,
                    touched_wet: wet_now,
                },
            );
        }

        if let Some(th) = active_threats.get_mut(&key) {
            th.last_pos = pos;
            continue;
        }

        if proj.object.vx == 0 && proj.object.vy == 0 {
            continue;
        }
        let blast = if let Some(b) = is_explosive_projectile(&world.catalog, proj.definition) {
            b.max(2 * WORLD_UNITS_PER_CELL)
        } else if is_high_damage_linear_projectile(&world.catalog, proj.definition) {
            WORLD_UNITS_PER_CELL + 256
        } else {
            continue;
        };

        let attacker_team = if proj.owner_monster >= 0 {
            world
                .monsters
                .get(proj.owner_monster as usize)
                .map_or(-1, |m| m.team)
        } else {
            -1
        };
        let gravity = world
            .catalog
            .flights
            .get(&proj.definition)
            .map_or(-2, |fd| i32::from(fd.physics.gravity));
        let aimed = estimate_ballistic_landing(world, proj.as_ref(), gravity);

        for (def_side, def_info) in sides.iter_mut().enumerate() {
            if def_info.sim_team == attacker_team || def_info.sim_team < 0 {
                continue;
            }
            let mut threatened_units = Vec::new();
            for (m_idx, m) in world.monsters.iter().enumerate() {
                if m.identifier == 0
                    || m.team != def_info.sim_team
                    || matches!(m.mode, 13 | 14)
                    || m.object.vitality <= 0
                {
                    continue;
                }
                if distance2d(m.position.0 - aimed.0, m.position.1 - aimed.1) <= blast {
                    threatened_units.push(ThreatenedUnitState {
                        monster_idx: m_idx,
                        start_pos: m.position,
                        prev_tick_hp: m.object.vitality.max(0),
                    });
                }
            }
            if !threatened_units.is_empty() {
                def_info.incoming_projectile_threats += 1;
                active_threats.insert(
                    key,
                    ActiveProjectileThreat {
                        defender_side: def_side,
                        last_pos: pos,
                        threat_radius: blast,
                        units: threatened_units,
                    },
                );
                break;
            }
        }
    }
}

fn resolve_finished_flights_after_step(
    sim: &Simulation,
    sides: &mut [SideTelemetry],
    active_media: &mut BTreeMap<i32, ActiveMediaThrow>,
    active_threats: &mut BTreeMap<i32, ActiveProjectileThreat>,
) {
    let world = &sim.engine;
    let mut still_alive = std::collections::BTreeSet::new();
    for (slot, proj) in sim
        .combat
        .flight
        .flights
        .iter()
        .chain(world.projectile_records.iter())
        .enumerate()
    {
        still_alive.insert(flight_tracking_key(proj.as_ref(), slot));
    }

    let finished_media: Vec<i32> = active_media
        .keys()
        .copied()
        .filter(|k| !still_alive.contains(k))
        .collect();
    for key in finished_media {
        if let Some(mt) = active_media.remove(&key) {
            let landed_in_media = is_point_wet_for_explosives(world, mt.last_pos)
                && mt.last_z <= sample_ground_z(world, mt.last_pos) + 128;
            if mt.touched_wet || landed_in_media {
                sides[mt.side].wet_dud_throws += 1;
            }
        }
    }

    let finished_threats: Vec<i32> = active_threats
        .keys()
        .copied()
        .filter(|k| !still_alive.contains(k))
        .collect();
    for key in finished_threats {
        let Some(th) = active_threats.remove(&key) else {
            continue;
        };
        let clear_dist = (th.threat_radius * 3) / 4;
        let mut any_displaced = false;
        let mut all_unscathed = true;
        for u in &th.units {
            let Some(m) = world.monsters.get(u.monster_idx) else {
                all_unscathed = false;
                break;
            };
            let hp_now = if matches!(m.mode, 13 | 14) {
                0
            } else {
                m.object.vitality.max(0)
            };
            if u.prev_tick_hp - hp_now >= 64 || hp_now <= 0 {
                all_unscathed = false;
                break;
            }
            let moved = distance2d(m.position.0 - u.start_pos.0, m.position.1 - u.start_pos.1);
            let from_impact =
                distance2d(m.position.0 - th.last_pos.0, m.position.1 - th.last_pos.1);
            if moved >= 256 && from_impact >= clear_dist {
                any_displaced = true;
            }
        }
        if all_unscathed && any_displaced {
            sides[th.defender_side].dodged_projectiles += 1;
        }
    }
}

fn estimate_ballistic_landing(
    world: &mandrake_sim::engine_rng::EngineWorld,
    proj: &mandrake_sim::projectiles::FlightProjectile,
    gravity: i32,
) -> (i32, i32) {
    let mut x = proj.object.x;
    let mut y = proj.object.y;
    let mut z = proj.object.z;
    let vx = i32::from(proj.object.vx);
    let vy = i32::from(proj.object.vy);
    let mut vz = i32::from(proj.object.vz);
    let g = if gravity == 0 { -2 } else { gravity };
    for _ in 0..60 {
        x = x.saturating_add(vx);
        y = y.saturating_add(vy);
        vz = vz.saturating_add(g);
        z = z.saturating_add(vz);
        if z <= sample_ground_z(world, (x, y)) {
            break;
        }
    }
    (x, y)
}

fn observe_flights_before_step_view<W: BotWorldView + ?Sized>(
    world: &W,
    sides: &mut [SideTelemetry],
    active_media: &mut BTreeMap<i32, ActiveMediaThrow>,
    active_threats: &mut BTreeMap<i32, ActiveProjectileThreat>,
) {
    for threat in active_threats.values_mut() {
        for u in &mut threat.units {
            if let Some(unit) = world.unit(u.monster_idx) {
                u.prev_tick_hp = unit.health.max(0);
            }
        }
    }

    for idx in 0..world.flight_count() {
        let Some(flight) = world.flight(idx) else {
            continue;
        };
        let key = flight.tracking_key;
        let pos = flight.position;
        let z = flight.z;
        let wet_now =
            world.is_point_wet_for_explosives(pos) && z <= world.sample_ground_z(pos) + 128;

        if let Some(mt) = active_media.get_mut(&key) {
            mt.last_pos = pos;
            mt.last_z = z;
            mt.touched_wet |= wet_now;
        } else if let Some(owner_team) = flight.owner_team
            && let Some(side_idx) = sides.iter().position(|s| s.sim_team == owner_team)
            && flight.explosive_blast_radius.is_some()
            && flight.media_extinguished
        {
            sides[side_idx].media_sensitive_throws += 1;
            active_media.insert(
                key,
                ActiveMediaThrow {
                    side: side_idx,
                    last_pos: pos,
                    last_z: z,
                    touched_wet: wet_now,
                },
            );
        }

        if let Some(th) = active_threats.get_mut(&key) {
            th.last_pos = pos;
            continue;
        }

        if flight.velocity.0 == 0 && flight.velocity.1 == 0 {
            continue;
        }
        let blast = if let Some(b) = flight.explosive_blast_radius {
            b.max(2 * WORLD_UNITS_PER_CELL)
        } else if flight.is_high_damage_linear {
            WORLD_UNITS_PER_CELL + 256
        } else {
            continue;
        };

        let attacker_team = flight.owner_team.unwrap_or(-1);
        let aimed = estimate_ballistic_landing_view(world, &flight);

        for (def_side, def_info) in sides.iter_mut().enumerate() {
            if def_info.sim_team == attacker_team || def_info.sim_team < 0 {
                continue;
            }
            let mut threatened_units = Vec::new();
            for m_idx in 0..world.unit_count() {
                let Some(u) = world.unit(m_idx) else {
                    continue;
                };
                if !u.alive || u.team != def_info.sim_team || u.health <= 0 {
                    continue;
                }
                if distance2d(u.position.0 - aimed.0, u.position.1 - aimed.1) <= blast {
                    threatened_units.push(ThreatenedUnitState {
                        monster_idx: m_idx,
                        start_pos: u.position,
                        prev_tick_hp: u.health.max(0),
                    });
                }
            }
            if !threatened_units.is_empty() {
                def_info.incoming_projectile_threats += 1;
                active_threats.insert(
                    key,
                    ActiveProjectileThreat {
                        defender_side: def_side,
                        last_pos: pos,
                        threat_radius: blast,
                        units: threatened_units,
                    },
                );
                break;
            }
        }
    }
}

fn resolve_finished_flights_after_step_view<W: BotWorldView + ?Sized>(
    world: &W,
    sides: &mut [SideTelemetry],
    active_media: &mut BTreeMap<i32, ActiveMediaThrow>,
    active_threats: &mut BTreeMap<i32, ActiveProjectileThreat>,
) {
    let mut still_alive = std::collections::BTreeSet::new();
    for idx in 0..world.flight_count() {
        if let Some(flight) = world.flight(idx) {
            still_alive.insert(flight.tracking_key);
        }
    }

    let finished_media: Vec<i32> = active_media
        .keys()
        .copied()
        .filter(|k| !still_alive.contains(k))
        .collect();
    for key in finished_media {
        if let Some(mt) = active_media.remove(&key) {
            let landed_in_media = world.is_point_wet_for_explosives(mt.last_pos)
                && mt.last_z <= world.sample_ground_z(mt.last_pos) + 128;
            if mt.touched_wet || landed_in_media {
                sides[mt.side].wet_dud_throws += 1;
            }
        }
    }

    let finished_threats: Vec<i32> = active_threats
        .keys()
        .copied()
        .filter(|k| !still_alive.contains(k))
        .collect();
    for key in finished_threats {
        let Some(th) = active_threats.remove(&key) else {
            continue;
        };
        let clear_dist = (th.threat_radius * 3) / 4;
        let mut any_displaced = false;
        let mut all_unscathed = true;
        for u in &th.units {
            let Some(unit) = world.unit(u.monster_idx) else {
                all_unscathed = false;
                break;
            };
            let hp_now = if unit.alive { unit.health.max(0) } else { 0 };
            if u.prev_tick_hp - hp_now >= 64 || hp_now <= 0 {
                all_unscathed = false;
                break;
            }
            let moved = distance2d(
                unit.position.0 - u.start_pos.0,
                unit.position.1 - u.start_pos.1,
            );
            let from_impact = distance2d(
                unit.position.0 - th.last_pos.0,
                unit.position.1 - th.last_pos.1,
            );
            if moved >= 256 && from_impact >= clear_dist {
                any_displaced = true;
            }
        }
        if all_unscathed && any_displaced {
            sides[th.defender_side].dodged_projectiles += 1;
        }
    }
}

fn estimate_ballistic_landing_view<W: BotWorldView + ?Sized>(
    world: &W,
    flight: &ProjectileFlightView,
) -> (i32, i32) {
    let mut x = flight.position.0;
    let mut y = flight.position.1;
    let mut z = flight.z;
    let vx = flight.velocity.0;
    let vy = flight.velocity.1;
    let mut vz = flight.velocity.2;
    let g = if flight.gravity == 0 {
        -2
    } else {
        flight.gravity
    };
    for _ in 0..60 {
        x = x.saturating_add(vx);
        y = y.saturating_add(vy);
        vz = vz.saturating_add(g);
        z = z.saturating_add(vz);
        if z <= world.sample_ground_z((x, y)) {
            break;
        }
    }
    (x, y)
}

fn populate_final_statistics_tfl(sim: &TflSim, sides: &mut [SideTelemetry]) {
    let player_teams: Vec<(i16, i16)> =
        sides.iter().map(|s| (s.player_index, s.sim_team)).collect();
    let view = TflWorldView::new(sim);
    for st in sides.iter_mut() {
        let mut dmg = 0i32;
        let mut kills = 0i32;
        let mut ff = 0i32;
        if let Ok(p_idx) = usize::try_from(st.player_index)
            && let Some(row) = sim.statistics.totals.rows.get(p_idx)
        {
            for vic_p in 0..16usize {
                let d = row[vic_p];
                let k = row[16 + vic_p];
                let same_team = vic_p == p_idx
                    || player_teams
                        .iter()
                        .any(|&(pi, tm)| pi == vic_p as i16 && tm == st.sim_team);
                if same_team {
                    ff = ff.saturating_add(d);
                } else {
                    dmg = dmg.saturating_add(d);
                    kills = kills.saturating_add(k);
                }
            }
        }
        if let Some(tr) = sim.statistics.teams.iter().find(|r| r.team == st.sim_team) {
            dmg = dmg.max(tr.damage);
            kills = kills.max(tr.kills);
        }
        st.enemy_damage_dealt = dmg;
        st.kills = kills;
        st.own_friendly_fire_damage = ff;
        if let Ok(t_idx) = usize::try_from(st.sim_team)
            && let Some(td) = sim.statistics.team_data.get(t_idx)
        {
            st.flag_score = td.flag_time.max(i32::from(td.score));
        }
        st.remaining_vitality = (0..view.unit_count())
            .filter_map(|i| view.unit(i))
            .filter(|u| u.alive && u.team == st.sim_team && u.health > 0)
            .map(|u| u.health)
            .sum();
    }
}

fn populate_final_statistics_m3(sim: &M3Sim, sides: &mut [SideTelemetry]) {
    let view = M3WorldView::new(sim);
    for st in sides.iter_mut() {
        let mut dmg = 0i32;
        let mut kills = 0i32;
        let mut ff = 0i32;
        if let Ok(att) = usize::try_from(st.sim_team)
            && att < M3_MAX_STAT_TEAMS
        {
            for vic in 0..M3_MAX_STAT_TEAMS {
                if vic == att {
                    ff = ff.saturating_add(sim.statistics.totals.damage[att][att]);
                } else {
                    dmg = dmg.saturating_add(sim.statistics.totals.damage[att][vic]);
                    kills = kills.saturating_add(sim.statistics.totals.kills[att][vic]);
                }
            }
        }
        if let Some(tr) = sim
            .mp_state
            .team_rankings
            .iter()
            .find(|r| r.team == st.sim_team)
        {
            dmg = dmg.max(tr.damage_dealt as i32);
            kills = kills.max(tr.kills as i32);
        }
        st.enemy_damage_dealt = dmg;
        st.kills = kills;
        st.own_friendly_fire_damage = ff;
        if let Some(tm) = sim.mp_state.teams.iter().find(|t| t.team == st.sim_team) {
            st.flag_score = tm.flag_time.max(tm.score);
        }
        st.remaining_vitality = (0..view.unit_count())
            .filter_map(|i| view.unit(i))
            .filter(|u| u.alive && u.team == st.sim_team && u.health > 0)
            .map(|u| u.health)
            .sum();
    }
}

fn populate_final_statistics(sim: &Simulation, sides: &mut [SideTelemetry]) {
    let world = &sim.engine;
    let stats = &world.statistics;
    let active_sample = usize::try_from(stats.sample)
        .ok()
        .and_then(|idx| stats.samples.get(idx));

    for st in sides.iter_mut() {
        if let Ok(t_idx) = usize::try_from(st.sim_team) {
            let mut dmg = stats.totals.teams.get(t_idx).map_or(0, |t| t.damage);
            let mut kills = stats.totals.teams.get(t_idx).map_or(0, |t| t.kills);
            if let Some(cur) = active_sample.and_then(|s| s.teams.get(t_idx)) {
                dmg = dmg.saturating_add(cur.damage);
                kills = kills.saturating_add(cur.kills);
            }
            if let Some(tr) = stats.team_rankings.iter().find(|r| r.team == st.sim_team) {
                dmg = dmg.max(tr.damage_dealt);
                kills = kills.max(tr.kills);
            }
            st.enemy_damage_dealt = dmg;
            st.kills = kills;
            if let Some(ts) = stats.team_scores.get(t_idx) {
                st.flag_score = ts.flag_time.max(i32::from(ts.score));
            }
        }
        if let Ok(p_idx) = usize::try_from(st.player_index) {
            let mut ff = stats.totals.players.get(p_idx).map_or(0, |p| p.own_damage);
            if let Some(cur) = active_sample.and_then(|s| s.players.get(p_idx)) {
                ff = ff.saturating_add(cur.own_damage);
            }
            st.own_friendly_fire_damage = ff;
        }
        st.remaining_vitality = world
            .monsters
            .iter()
            .filter(|m| {
                m.identifier != 0
                    && m.team == st.sim_team
                    && !matches!(m.mode, 13 | 14)
                    && m.object.vitality > 0
            })
            .map(|m| m.object.vitality)
            .sum();
    }
}

fn determine_winner_side(
    sim: &Simulation,
    game_type: i16,
    sides: &[SideTelemetry],
) -> Option<usize> {
    let held_flag_team = sim
        .engine
        .flag_data
        .records
        .iter()
        .flatten()
        .next()
        .map(|f| f.team);
    determine_winner_side_common(
        sim.engine.game.game_over,
        (sim.engine.game.winner >= 0).then_some(sim.engine.game.winner),
        held_flag_team,
        game_type,
        sides,
    )
}

pub(crate) fn determine_winner_side_common(
    game_over: bool,
    winning_team: Option<i16>,
    held_flag_team: Option<i16>,
    game_type: i16,
    sides: &[SideTelemetry],
) -> Option<usize> {
    if game_over
        && let Some(wt) = winning_team
        && wt >= 0
    {
        return sides.iter().position(|s| s.sim_team == wt);
    }
    if sides.len() != 2 {
        return None;
    }
    let a = &sides[0];
    let b = &sides[1];
    if a.remaining_vitality > 0 && b.remaining_vitality == 0 {
        return Some(0);
    }
    if b.remaining_vitality > 0 && a.remaining_vitality == 0 {
        return Some(1);
    }
    match game_type {
        9 => {
            if a.flag_score > b.flag_score + 30 {
                Some(0)
            } else if b.flag_score > a.flag_score + 30 {
                Some(1)
            } else {
                None
            }
        }
        2 => {
            let held_team = held_flag_team.unwrap_or(-1);
            sides.iter().position(|s| s.sim_team == held_team)
        }
        _ => {
            let score_a = i64::from(a.enemy_damage_dealt) - i64::from(a.own_friendly_fire_damage)
                + i64::from(a.remaining_vitality) / 2;
            let score_b = i64::from(b.enemy_damage_dealt) - i64::from(b.own_friendly_fire_damage)
                + i64::from(b.remaining_vitality) / 2;
            if score_a > score_b + 150 {
                Some(0)
            } else if score_b > score_a + 150 {
                Some(1)
            } else {
                None
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct BenchConfig {
    pub maps: Vec<FourCC>,
    pub modes: Vec<i16>,
    pub pairs: usize,
    pub seed_base: u32,
    pub max_ticks: u32,
    pub threads: usize,
    pub candidate: BotParams,
    pub baseline: BotParams,
}

#[derive(Debug, Clone)]
pub struct BenchSummary {
    pub total_games: usize,
    pub wins: usize,
    pub losses: usize,
    pub draws: usize,
    pub stops: usize,
    pub out_of_sync: usize,
    pub win_score_pct: f64,
    pub elo_delta: f64,
    pub elo_ci95_low: f64,
    pub elo_ci95_high: f64,
    pub damage_trade_ratio: f64,
    pub candidate_ff_ratio_pct: f64,
    pub baseline_ff_ratio_pct: f64,
    pub candidate_wet_dud_pct: f64,
    pub baseline_wet_dud_pct: f64,
    pub candidate_dodge_pct: f64,
    pub baseline_dodge_pct: f64,
    pub total_ticks: u64,
    pub elapsed_secs: f64,
    pub ticks_per_sec: f64,
}

pub fn run_mirrored_benchmark(
    env: &ArenaEnvironment,
    cfg: &BenchConfig,
) -> anyhow::Result<BenchSummary> {
    let default_policy = TacticalPolicyNet::default_for(env.game_kind());
    run_mirrored_policy_benchmark_with_films(env, cfg, default_policy, default_policy, None)
}

pub fn run_mirrored_policy_benchmark(
    env: &ArenaEnvironment,
    cfg: &BenchConfig,
    candidate_policy: TacticalPolicyNet,
    baseline_policy: TacticalPolicyNet,
) -> anyhow::Result<BenchSummary> {
    run_mirrored_policy_benchmark_with_films(env, cfg, candidate_policy, baseline_policy, None)
}

pub fn run_mirrored_policy_benchmark_with_films(
    env: &ArenaEnvironment,
    cfg: &BenchConfig,
    candidate_policy: TacticalPolicyNet,
    baseline_policy: TacticalPolicyNet,
    films_dir: Option<&Path>,
) -> anyhow::Result<BenchSummary> {
    let mut active_combos: Vec<(FourCC, i16)> = Vec::new();
    for &map in &cfg.maps {
        for &mode in &cfg.modes {
            if env.map_supports_mode(map, mode, 2) {
                active_combos.push((map, mode));
            }
        }
    }
    if active_combos.is_empty() {
        bail!(
            "none of the requested (map, mode) combinations {:?} x {:?} support >= 2 teams",
            cfg.maps,
            cfg.modes
        );
    }

    if let Some(dir) = films_dir {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("creating films directory {}", dir.display()))?;
    }
    let record_film = films_dir.is_some();

    let pairs = cfg.pairs.max(1);
    let mut jobs: Vec<(usize, bool, ArenaMatchSpec, [TacticalPolicyNet; 2])> =
        Vec::with_capacity(pairs * 2);
    for pair_idx in 0..pairs {
        let (map, game_type) = active_combos[pair_idx % active_combos.len()];
        let seed = mix_pair_seed(cfg.seed_base, pair_idx as u32);
        jobs.push((
            pair_idx,
            false,
            ArenaMatchSpec {
                map,
                game_type,
                seed,
                max_ticks: cfg.max_ticks,
                sides: vec![cfg.candidate, cfg.baseline],
                record_film,
            },
            [candidate_policy, baseline_policy],
        ));
        jobs.push((
            pair_idx,
            true,
            ArenaMatchSpec {
                map,
                game_type,
                seed,
                max_ticks: cfg.max_ticks,
                sides: vec![cfg.baseline, cfg.candidate],
                record_film,
            },
            [baseline_policy, candidate_policy],
        ));
    }

    let started = Instant::now();
    let results = execute_policy_jobs_parallel(env, &jobs, cfg.threads)?;
    let elapsed_secs = started.elapsed().as_secs_f64().max(1e-6);

    if let Some(dir) = films_dir {
        let slug = game_slug(env.game_kind());
        let ext = film_extension_for_game(env.game_kind());
        for ((pair_idx, swapped, spec, _), outcome) in jobs.iter().zip(results.iter()) {
            if let Some(bytes) = &outcome.film_bytes {
                let map_tag: String = spec
                    .map
                    .0
                    .iter()
                    .map(|&b| {
                        let ch = b as char;
                        if ch.is_ascii_alphanumeric() { ch } else { '_' }
                    })
                    .collect();
                let filename = format!(
                    "{slug}-{map_tag}-m{}-p{pair_idx:03}-s{}.{ext}",
                    spec.game_type,
                    usize::from(*swapped)
                );
                let out_path = dir.join(filename);
                std::fs::write(&out_path, bytes)
                    .with_context(|| format!("writing film {}", out_path.display()))?;
            }
        }
    }

    let mut wins = 0usize;
    let mut losses = 0usize;
    let mut draws = 0usize;
    let mut stops = 0usize;
    let mut out_of_sync = 0usize;
    let mut total_ticks = 0u64;

    let mut cand_dmg = 0i64;
    let mut base_dmg = 0i64;
    let mut cand_ff = 0i64;
    let mut base_ff = 0i64;
    let mut cand_media_throws = 0u64;
    let mut cand_wet_duds = 0u64;
    let mut base_media_throws = 0u64;
    let mut base_wet_duds = 0u64;
    let mut cand_threats = 0u64;
    let mut cand_dodges = 0u64;
    let mut base_threats = 0u64;
    let mut base_dodges = 0u64;

    let mut pair_scores = vec![0.0f64; pairs];

    for ((pair_idx, swapped, _, _), outcome) in jobs.iter().zip(results.iter()) {
        total_ticks += u64::from(outcome.end_tick);
        out_of_sync += outcome.out_of_sync;
        if outcome.stopped.is_some() {
            stops += 1;
        }
        let (cand_side, base_side) = if *swapped { (1usize, 0usize) } else { (0, 1) };
        match outcome.winner_side {
            Some(w) if w == cand_side => {
                wins += 1;
                pair_scores[*pair_idx] += 0.5;
            }
            Some(w) if w == base_side => {
                losses += 1;
            }
            _ => {
                draws += 1;
                pair_scores[*pair_idx] += 0.25;
            }
        }

        let cs = &outcome.sides[cand_side];
        let bs = &outcome.sides[base_side];
        cand_dmg += i64::from(cs.enemy_damage_dealt.max(0));
        base_dmg += i64::from(bs.enemy_damage_dealt.max(0));
        cand_ff += i64::from(cs.own_friendly_fire_damage.max(0));
        base_ff += i64::from(bs.own_friendly_fire_damage.max(0));
        cand_media_throws += u64::from(cs.media_sensitive_throws);
        cand_wet_duds += u64::from(cs.wet_dud_throws);
        base_media_throws += u64::from(bs.media_sensitive_throws);
        base_wet_duds += u64::from(bs.wet_dud_throws);
        cand_threats += u64::from(cs.incoming_projectile_threats);
        cand_dodges += u64::from(cs.dodged_projectiles);
        base_threats += u64::from(bs.incoming_projectile_threats);
        base_dodges += u64::from(bs.dodged_projectiles);
    }

    let total_games = jobs.len();
    let mean_p = (wins as f64 + 0.5 * draws as f64) / (total_games.max(1) as f64);
    let se_p = if pairs > 1 {
        let var: f64 = pair_scores
            .iter()
            .map(|&s| (s - mean_p) * (s - mean_p))
            .sum::<f64>()
            / ((pairs - 1) as f64);
        (var / (pairs as f64)).sqrt()
    } else {
        0.25
    };
    let elo_delta = score_to_elo(mean_p, total_games);
    let elo_ci95_low = score_to_elo(mean_p - 1.96 * se_p, total_games);
    let elo_ci95_high = score_to_elo(mean_p + 1.96 * se_p, total_games);

    let damage_trade_ratio = if base_dmg > 0 {
        (cand_dmg as f64) / (base_dmg as f64)
    } else if cand_dmg > 0 {
        2.0
    } else {
        1.0
    };
    let pct = |num: u64, den: u64| -> f64 {
        if den > 0 {
            100.0 * (num as f64) / (den as f64)
        } else {
            0.0
        }
    };

    Ok(BenchSummary {
        total_games,
        wins,
        losses,
        draws,
        stops,
        out_of_sync,
        win_score_pct: 100.0 * mean_p,
        elo_delta,
        elo_ci95_low,
        elo_ci95_high,
        damage_trade_ratio,
        candidate_ff_ratio_pct: pct(cand_ff as u64, (cand_dmg + cand_ff).max(0) as u64),
        baseline_ff_ratio_pct: pct(base_ff as u64, (base_dmg + base_ff).max(0) as u64),
        candidate_wet_dud_pct: pct(cand_wet_duds, cand_media_throws),
        baseline_wet_dud_pct: pct(base_wet_duds, base_media_throws),
        candidate_dodge_pct: pct(cand_dodges, cand_threats),
        baseline_dodge_pct: pct(base_dodges, base_threats),
        total_ticks,
        elapsed_secs,
        ticks_per_sec: (total_ticks as f64) / elapsed_secs,
    })
}

fn score_to_elo(raw_p: f64, games: usize) -> f64 {
    let eps = 0.5 / ((games.max(2) as f64) + 1.0);
    let p = raw_p.clamp(eps, 1.0 - eps);
    400.0 * (p / (1.0 - p)).log10()
}

fn execute_jobs_parallel(
    env: &ArenaEnvironment,
    jobs: &[(usize, bool, ArenaMatchSpec)],
    requested_threads: usize,
) -> anyhow::Result<Vec<ArenaMatchOutcome>> {
    let default_policy = TacticalPolicyNet::default_for(env.game_kind());
    let default_policies = [default_policy, default_policy];
    let policy_jobs: Vec<(usize, bool, ArenaMatchSpec, [TacticalPolicyNet; 2])> = jobs
        .iter()
        .map(|(a, b, spec)| (*a, *b, spec.clone(), default_policies))
        .collect();
    execute_policy_jobs_parallel(env, &policy_jobs, requested_threads)
}

fn execute_policy_jobs_parallel(
    env: &ArenaEnvironment,
    jobs: &[(usize, bool, ArenaMatchSpec, [TacticalPolicyNet; 2])],
    requested_threads: usize,
) -> anyhow::Result<Vec<ArenaMatchOutcome>> {
    let default_threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let worker_count = if requested_threads == 0 {
        default_threads
    } else {
        requested_threads
    }
    .clamp(1, jobs.len().max(1));

    if worker_count <= 1 || jobs.len() <= 1 {
        return jobs
            .iter()
            .map(|(_, _, spec, pols)| run_bot_match_with_policies(env, spec, Some(pols)))
            .collect();
    }

    let next_idx = AtomicUsize::new(0);
    let mut slots: Vec<Option<anyhow::Result<ArenaMatchOutcome>>> =
        (0..jobs.len()).map(|_| None).collect();
    let slots_mutex = std::sync::Mutex::new(&mut slots);

    std::thread::scope(|s| {
        for _ in 0..worker_count {
            s.spawn(|| {
                loop {
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    if idx >= jobs.len() {
                        break;
                    }
                    let res = run_bot_match_with_policies(env, &jobs[idx].2, Some(&jobs[idx].3));
                    let mut guard = slots_mutex.lock().unwrap_or_else(|e| e.into_inner());
                    guard[idx] = Some(res);
                }
            });
        }
    });

    slots
        .into_iter()
        .enumerate()
        .map(|(idx, opt)| opt.with_context(|| format!("missing arena job {idx}"))?)
        .collect()
}

fn mix_pair_seed(base: u32, index: u32) -> u32 {
    let mut z = (u64::from(base) << 32) | u64::from(index);
    z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    let out = ((z ^ (z >> 31)) >> 16) as u32;
    if out == 0 { 1 } else { out }
}

#[derive(Debug, Clone)]
pub struct TrainConfig {
    pub maps: Vec<FourCC>,
    pub modes: Vec<i16>,
    pub generations: usize,
    pub population: usize,
    pub eval_pairs_per_candidate: usize,
    pub validation_pairs: usize,
    pub max_ticks: u32,
    pub seed: u64,
    pub threads: usize,
    pub initial: BotParams,
    pub checkpoint_path: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct TrainGenerationReport {
    pub generation: usize,
    pub best_gen_fitness: f64,
    pub mean_gen_fitness: f64,
    pub promoted: bool,
    pub validation_elo_vs_initial: Option<f64>,
    pub elapsed_secs: f64,
}

#[derive(Debug, Clone)]
pub struct TrainOutcome {
    pub best_params: BotParams,
    pub history: Vec<TrainGenerationReport>,
    pub final_vs_initial: BenchSummary,
}

struct TrainerRng(u64);

impl TrainerRng {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x853c_49e6_748f_ea9b
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn next_f64_open(&mut self) -> f64 {
        let bits = (self.next_u64() >> 11) | 1;
        (bits as f64) * (1.0 / ((1u64 << 53) as f64))
    }

    fn next_standard_normal(&mut self) -> f64 {
        let u1 = self.next_f64_open();
        let u2 = self.next_f64_open();
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }
}

pub fn run_nes_training(env: &ArenaEnvironment, cfg: &TrainConfig) -> anyhow::Result<TrainOutcome> {
    let dim = TUNABLE_I32_PARAMS.len();
    let initial = cfg.initial.clamped_for_hard_training();
    let mut incumbent = initial;
    let mut mu = incumbent.to_unit_vector();
    let mut sigma = vec![0.16f64; dim];
    let mut rng = TrainerRng::new(cfg.seed);

    let half_pop = (cfg.population.max(4) / 2).max(2);
    let lambda = half_pop * 2;
    let weights = build_nes_rank_weights(lambda);
    let eta_mu = 0.60f64;
    let eta_sigma = 0.18f64;

    let mut active_combos: Vec<(FourCC, i16)> = Vec::new();
    for &map in &cfg.maps {
        for &mode in &cfg.modes {
            if env.map_supports_mode(map, mode, 2) {
                active_combos.push((map, mode));
            }
        }
    }
    if active_combos.is_empty() {
        bail!("no valid (map, mode) combinations available for training");
    }

    let mut history = Vec::with_capacity(cfg.generations);

    for gen_idx in 0..cfg.generations {
        let gen_start = Instant::now();
        let mut perturbations: Vec<Vec<f64>> = Vec::with_capacity(lambda);
        let mut candidates: Vec<BotParams> = Vec::with_capacity(lambda);

        for _ in 0..half_pop {
            let eps: Vec<f64> = (0..dim).map(|_| rng.next_standard_normal()).collect();
            let pos_vec: Vec<f64> = (0..dim)
                .map(|d| (mu[d] + sigma[d] * eps[d]).clamp(0.0, 1.0))
                .collect();
            let neg_vec: Vec<f64> = (0..dim)
                .map(|d| (mu[d] - sigma[d] * eps[d]).clamp(0.0, 1.0))
                .collect();
            let neg_eps: Vec<f64> = eps.iter().map(|e| -*e).collect();

            candidates.push(BotParams::from_unit_vector(incumbent, &pos_vec));
            perturbations.push(eps);
            candidates.push(BotParams::from_unit_vector(incumbent, &neg_vec));
            perturbations.push(neg_eps);
        }

        let eval_pairs = cfg.eval_pairs_per_candidate.max(1);
        let gen_seed_base = ((rng.next_u64() >> 16) as u32).max(1);
        let mut jobs: Vec<(usize, bool, ArenaMatchSpec)> =
            Vec::with_capacity(lambda * eval_pairs * 2);

        for (cand_idx, &cand_params) in candidates.iter().enumerate() {
            for p in 0..eval_pairs {
                let (map, game_type) = active_combos[(gen_idx + p) % active_combos.len()];
                let opponent = if p % 3 == 2 {
                    BotDifficulty::Normal.params_for(env.game_kind())
                } else {
                    incumbent
                };
                let seed = mix_pair_seed(gen_seed_base, p as u32);
                jobs.push((
                    cand_idx,
                    false,
                    ArenaMatchSpec {
                        map,
                        game_type,
                        seed,
                        max_ticks: cfg.max_ticks,
                        sides: vec![cand_params, opponent],
                        record_film: false,
                    },
                ));
                jobs.push((
                    cand_idx,
                    true,
                    ArenaMatchSpec {
                        map,
                        game_type,
                        seed,
                        max_ticks: cfg.max_ticks,
                        sides: vec![opponent, cand_params],
                        record_film: false,
                    },
                ));
            }
        }

        let outcomes = execute_jobs_parallel(env, &jobs, cfg.threads)?;
        let mut fitness = vec![0.0f64; lambda];
        let games_per_cand = (eval_pairs * 2) as f64;

        for ((cand_idx, swapped, _), out) in jobs.iter().zip(outcomes.iter()) {
            let (cs, bs) = if *swapped { (1usize, 0usize) } else { (0, 1) };
            if out.stopped.is_some() || out.out_of_sync > 0 {
                fitness[*cand_idx] -= 5_000.0;
                continue;
            }
            let win_pts = match out.winner_side {
                Some(w) if w == cs => 1_000.0,
                Some(w) if w == bs => 0.0,
                _ => 500.0,
            };
            let c_stat = &out.sides[cs];
            let b_stat = &out.sides[bs];
            let dmg_diff = f64::from(c_stat.enemy_damage_dealt - b_stat.enemy_damage_dealt);
            let trade_bonus = 220.0 * (dmg_diff / (dmg_diff.abs() + 2_000.0));
            let ff_pen = if c_stat.enemy_damage_dealt + c_stat.own_friendly_fire_damage > 0 {
                350.0 * f64::from(c_stat.own_friendly_fire_damage)
                    / f64::from(c_stat.enemy_damage_dealt + c_stat.own_friendly_fire_damage)
            } else {
                0.0
            };
            let wet_pen = if c_stat.media_sensitive_throws > 0 {
                250.0 * f64::from(c_stat.wet_dud_throws) / f64::from(c_stat.media_sensitive_throws)
            } else {
                0.0
            };
            fitness[*cand_idx] += (win_pts + trade_bonus - ff_pen - wet_pen) / games_per_cand;
        }

        let mut order: Vec<usize> = (0..lambda).collect();
        order.sort_by(|&a, &b| fitness[b].total_cmp(&fitness[a]));
        let best_idx = order[0];
        let best_gen_fitness = fitness[best_idx];
        let mean_gen_fitness = fitness.iter().sum::<f64>() / (lambda as f64);

        for d in 0..dim {
            let mut grad_mu = 0.0f64;
            let mut grad_sigma = 0.0f64;
            for (rank, &idx) in order.iter().enumerate() {
                let w = weights[rank];
                let e = perturbations[idx][d];
                grad_mu += w * e;
                grad_sigma += w * (e * e - 1.0);
            }
            mu[d] = (mu[d] + eta_mu * sigma[d] * grad_mu).clamp(0.0, 1.0);
            sigma[d] = (sigma[d] * (0.5 * eta_sigma * grad_sigma).exp()).clamp(0.04, 0.35);
        }

        let challenger = candidates[best_idx];
        let mut promoted = false;
        let mut val_elo = None;

        if challenger != incumbent {
            let val_summary = run_mirrored_benchmark(
                env,
                &BenchConfig {
                    maps: cfg.maps.clone(),
                    modes: cfg.modes.clone(),
                    pairs: cfg.validation_pairs.max(2),
                    seed_base: gen_seed_base.wrapping_add(0x5151),
                    max_ticks: cfg.max_ticks,
                    threads: cfg.threads,
                    candidate: challenger,
                    baseline: incumbent,
                },
            )?;
            val_elo = Some(val_summary.elo_delta);
            if val_summary.stops == 0
                && val_summary.out_of_sync == 0
                && (val_summary.wins > val_summary.losses
                    || (val_summary.wins == val_summary.losses
                        && val_summary.damage_trade_ratio > 1.03))
            {
                incumbent = challenger;
                promoted = true;
                if let Some(path) = &cfg.checkpoint_path {
                    let _ = incumbent.save_toml(path);
                }
            }
        }

        history.push(TrainGenerationReport {
            generation: gen_idx + 1,
            best_gen_fitness,
            mean_gen_fitness,
            promoted,
            validation_elo_vs_initial: val_elo,
            elapsed_secs: gen_start.elapsed().as_secs_f64(),
        });
    }

    let final_vs_initial = run_mirrored_benchmark(
        env,
        &BenchConfig {
            maps: cfg.maps.clone(),
            modes: cfg.modes.clone(),
            pairs: cfg.validation_pairs.max(4),
            seed_base: 0x4242_7777,
            max_ticks: cfg.max_ticks,
            threads: cfg.threads,
            candidate: incumbent,
            baseline: initial,
        },
    )?;

    if let Some(path) = &cfg.checkpoint_path {
        let _ = incumbent.save_toml(path);
    }

    Ok(TrainOutcome {
        best_params: incumbent,
        history,
        final_vs_initial,
    })
}

fn build_nes_rank_weights(lambda: usize) -> Vec<f64> {
    let half = (lambda as f64) / 2.0;
    let raw: Vec<f64> = (0..lambda)
        .map(|i| ((half + 1.0).ln() - ((i + 1) as f64).ln()).max(0.0))
        .collect();
    let sum: f64 = raw.iter().sum::<f64>().max(1e-9);
    let mean = 1.0 / (lambda as f64);
    raw.into_iter().map(|w| (w / sum) - mean).collect()
}

const POLICY_HEAD_DIM: usize = POLICY_MACRO_ACTIONS * POLICY_HIDDEN
    + POLICY_MACRO_ACTIONS
    + POLICY_FORMATIONS * POLICY_HIDDEN
    + POLICY_FORMATIONS
    + POLICY_TARGET_FEATURES;

#[derive(Debug, Clone)]
pub struct RefinePolicyConfig {
    pub maps: Vec<FourCC>,
    pub modes: Vec<i16>,
    pub generations: usize,
    pub population: usize,
    pub eval_pairs_per_candidate: usize,
    pub validation_pairs: usize,
    pub max_ticks: u32,
    pub anchor_l2: f64,
    pub seed: u64,
    pub threads: usize,
    pub initial: TacticalPolicyNet,
    pub checkpoint_path: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct RefineGenerationReport {
    pub generation: usize,
    pub best_gen_fitness: f64,
    pub mean_gen_fitness: f64,
    pub anchor_rms_drift: f64,
    pub promoted: bool,
    pub validation_elo_vs_incumbent: Option<f64>,
    pub elapsed_secs: f64,
}

#[derive(Debug, Clone)]
pub struct RefinePolicyOutcome {
    pub best_policy: TacticalPolicyNet,
    pub anchor_rms_drift: f64,
    pub history: Vec<RefineGenerationReport>,
    pub final_vs_initial: BenchSummary,
}

pub fn run_policy_refinement(
    env: &ArenaEnvironment,
    cfg: &RefinePolicyConfig,
) -> anyhow::Result<RefinePolicyOutcome> {
    let mut active_combos: Vec<(FourCC, i16)> = Vec::new();
    for &map in &cfg.maps {
        for &mode in &cfg.modes {
            if env.map_supports_mode(map, mode, 2) {
                active_combos.push((map, mode));
            }
        }
    }
    if active_combos.is_empty() {
        bail!("no valid (map, mode) combinations available for policy refinement");
    }

    let anchor = cfg.initial;
    let theta_0 = extract_policy_head_vector(&anchor);
    let mut incumbent = anchor;
    let mut mu = theta_0.clone();
    let mut sigma = vec![0.06f64; POLICY_HEAD_DIM];
    let mut rng = TrainerRng::new(cfg.seed);

    let half_pop = (cfg.population.max(4) / 2).max(2);
    let lambda = half_pop * 2;
    let weights = build_nes_rank_weights(lambda);
    let eta_mu = 0.22f64;
    let eta_sigma = 0.08f64;
    let anchor_l2 = cfg.anchor_l2.max(0.0);
    let hard_params = BotDifficulty::Hard.params_for(env.game_kind());
    let normal_params = BotDifficulty::Normal.params_for(env.game_kind());
    let hard_v2 = BotParams {
        use_learned_policy: false,
        policy_weight_pct: 0,
        ..hard_params
    };

    let mut history = Vec::with_capacity(cfg.generations);

    for gen_idx in 0..cfg.generations {
        let gen_start = Instant::now();
        let mut perturbations: Vec<Vec<f64>> = Vec::with_capacity(lambda);
        let mut candidate_thetas: Vec<Vec<f64>> = Vec::with_capacity(lambda);
        let mut candidates: Vec<TacticalPolicyNet> = Vec::with_capacity(lambda);

        for _ in 0..half_pop {
            let eps: Vec<f64> = (0..POLICY_HEAD_DIM)
                .map(|_| rng.next_standard_normal())
                .collect();
            let pos_vec: Vec<f64> = (0..POLICY_HEAD_DIM)
                .map(|d| (mu[d] + sigma[d] * eps[d]).clamp(-8.0, 8.0))
                .collect();
            let neg_vec: Vec<f64> = (0..POLICY_HEAD_DIM)
                .map(|d| (mu[d] - sigma[d] * eps[d]).clamp(-8.0, 8.0))
                .collect();
            let neg_eps: Vec<f64> = eps.iter().map(|e| -*e).collect();

            candidates.push(apply_policy_head_vector(anchor, &pos_vec));
            candidate_thetas.push(pos_vec);
            perturbations.push(eps);

            candidates.push(apply_policy_head_vector(anchor, &neg_vec));
            candidate_thetas.push(neg_vec);
            perturbations.push(neg_eps);
        }

        let eval_pairs = cfg.eval_pairs_per_candidate.max(1);
        let gen_seed_base = ((rng.next_u64() >> 16) as u32).max(1);
        let mut jobs: Vec<(usize, bool, ArenaMatchSpec, [TacticalPolicyNet; 2])> =
            Vec::with_capacity(lambda * eval_pairs * 2);

        for (cand_idx, &cand_pol) in candidates.iter().enumerate() {
            for p in 0..eval_pairs {
                let (map, game_type) = active_combos[(gen_idx + p) % active_combos.len()];
                let (opp_params, opp_pol) = match p % 3 {
                    0 => (hard_params, incumbent),
                    1 => (hard_v2, TacticalPolicyNet::ZERO),
                    _ => (normal_params, anchor),
                };
                let seed = mix_pair_seed(gen_seed_base, p as u32);
                jobs.push((
                    cand_idx,
                    false,
                    ArenaMatchSpec {
                        map,
                        game_type,
                        seed,
                        max_ticks: cfg.max_ticks,
                        sides: vec![hard_params, opp_params],
                        record_film: false,
                    },
                    [cand_pol, opp_pol],
                ));
                jobs.push((
                    cand_idx,
                    true,
                    ArenaMatchSpec {
                        map,
                        game_type,
                        seed,
                        max_ticks: cfg.max_ticks,
                        sides: vec![opp_params, hard_params],
                        record_film: false,
                    },
                    [opp_pol, cand_pol],
                ));
            }
        }

        let outcomes = execute_policy_jobs_parallel(env, &jobs, cfg.threads)?;
        let mut fitness = vec![0.0f64; lambda];
        let games_per_cand = (eval_pairs * 2) as f64;

        for ((cand_idx, swapped, _, _), out) in jobs.iter().zip(outcomes.iter()) {
            let (cs, bs) = if *swapped { (1usize, 0usize) } else { (0, 1) };
            if out.stopped.is_some() || out.out_of_sync > 0 {
                fitness[*cand_idx] -= 5_000.0;
                continue;
            }
            let win_pts = match out.winner_side {
                Some(w) if w == cs => 1_000.0,
                Some(w) if w == bs => 0.0,
                _ => 500.0,
            };
            let c_stat = &out.sides[cs];
            let b_stat = &out.sides[bs];
            let dmg_diff = f64::from(c_stat.enemy_damage_dealt - b_stat.enemy_damage_dealt);
            let trade_bonus = 220.0 * (dmg_diff / (dmg_diff.abs() + 2_000.0));
            let ff_pen = if c_stat.enemy_damage_dealt + c_stat.own_friendly_fire_damage > 0 {
                350.0 * f64::from(c_stat.own_friendly_fire_damage)
                    / f64::from(c_stat.enemy_damage_dealt + c_stat.own_friendly_fire_damage)
            } else {
                0.0
            };
            let wet_pen = if c_stat.media_sensitive_throws > 0 {
                250.0 * f64::from(c_stat.wet_dud_throws) / f64::from(c_stat.media_sensitive_throws)
            } else {
                0.0
            };
            fitness[*cand_idx] += (win_pts + trade_bonus - ff_pen - wet_pen) / games_per_cand;
        }

        for cand_idx in 0..lambda {
            let msq = head_mean_sq_diff(&candidate_thetas[cand_idx], &theta_0);
            fitness[cand_idx] -= anchor_l2 * 1_600.0 * msq;
        }

        let mut order: Vec<usize> = (0..lambda).collect();
        order.sort_by(|&a, &b| fitness[b].total_cmp(&fitness[a]));
        let best_idx = order[0];
        let best_gen_fitness = fitness[best_idx];
        let mean_gen_fitness = fitness.iter().sum::<f64>() / (lambda as f64);

        let mut next_mu = mu.clone();
        for d in 0..POLICY_HEAD_DIM {
            let mut grad_mu = 0.0f64;
            let mut grad_sigma = 0.0f64;
            for (rank, &idx) in order.iter().enumerate() {
                let w = weights[rank];
                let e = perturbations[idx][d];
                grad_mu += w * e;
                grad_sigma += w * (e * e - 1.0);
            }
            let anchor_pull = anchor_l2 * (mu[d] - theta_0[d]);
            next_mu[d] = (mu[d] + eta_mu * (sigma[d] * grad_mu - anchor_pull)).clamp(-8.0, 8.0);
            sigma[d] = (sigma[d] * (0.5 * eta_sigma * grad_sigma).exp()).clamp(0.025, 0.14);
        }

        let challenger = candidates[best_idx];
        let mut promoted = false;
        let mut val_elo = None;

        if challenger != incumbent {
            let val_summary = run_mirrored_policy_benchmark(
                env,
                &BenchConfig {
                    maps: cfg.maps.clone(),
                    modes: cfg.modes.clone(),
                    pairs: cfg.validation_pairs.max(2),
                    seed_base: gen_seed_base.wrapping_add(0x6161),
                    max_ticks: cfg.max_ticks,
                    threads: cfg.threads,
                    candidate: hard_params,
                    baseline: hard_params,
                },
                challenger,
                incumbent,
            )?;
            val_elo = Some(val_summary.elo_delta);
            let min_edge = if cfg.validation_pairs >= 8 { 2 } else { 1 };
            if val_summary.stops == 0
                && val_summary.out_of_sync == 0
                && val_summary.wins >= val_summary.losses + min_edge
                && val_summary.damage_trade_ratio >= 1.01
            {
                incumbent = challenger;
                mu = extract_policy_head_vector(&incumbent);
                promoted = true;
                if let Some(path) = &cfg.checkpoint_path {
                    let _ = incumbent.save_toml(path);
                }
            } else {
                for d in 0..POLICY_HEAD_DIM {
                    mu[d] = 0.75 * mu[d] + 0.25 * next_mu[d];
                }
            }
        }

        let incumbent_theta = extract_policy_head_vector(&incumbent);
        let anchor_rms_drift = head_mean_sq_diff(&incumbent_theta, &theta_0).sqrt();

        history.push(RefineGenerationReport {
            generation: gen_idx + 1,
            best_gen_fitness,
            mean_gen_fitness,
            anchor_rms_drift,
            promoted,
            validation_elo_vs_incumbent: val_elo,
            elapsed_secs: gen_start.elapsed().as_secs_f64(),
        });
    }

    let mut final_vs_initial = run_mirrored_policy_benchmark(
        env,
        &BenchConfig {
            maps: cfg.maps.clone(),
            modes: cfg.modes.clone(),
            pairs: cfg.validation_pairs.max(4),
            seed_base: 0x5353_8888,
            max_ticks: cfg.max_ticks,
            threads: cfg.threads,
            candidate: hard_params,
            baseline: hard_params,
        },
        incumbent,
        anchor,
    )?;

    if incumbent != anchor
        && (final_vs_initial.stops > 0
            || final_vs_initial.out_of_sync > 0
            || (final_vs_initial.elo_delta < -20.0 && final_vs_initial.damage_trade_ratio < 0.99))
    {
        incumbent = anchor;
        final_vs_initial = run_mirrored_policy_benchmark(
            env,
            &BenchConfig {
                maps: cfg.maps.clone(),
                modes: cfg.modes.clone(),
                pairs: cfg.validation_pairs.max(4),
                seed_base: 0x5353_8888,
                max_ticks: cfg.max_ticks,
                threads: cfg.threads,
                candidate: hard_params,
                baseline: hard_params,
            },
            incumbent,
            anchor,
        )?;
    }

    if let Some(path) = &cfg.checkpoint_path {
        let _ = incumbent.save_toml(path);
    }

    let final_theta = extract_policy_head_vector(&incumbent);
    let anchor_rms_drift = head_mean_sq_diff(&final_theta, &theta_0).sqrt();

    Ok(RefinePolicyOutcome {
        best_policy: incumbent,
        anchor_rms_drift,
        history,
        final_vs_initial,
    })
}

fn extract_policy_head_vector(net: &TacticalPolicyNet) -> Vec<f64> {
    let mut out = Vec::with_capacity(POLICY_HEAD_DIM);
    for row in &net.macro_w {
        for &w in row {
            out.push(f64::from(w) / 256.0);
        }
    }
    for &b in &net.macro_b {
        out.push(f64::from(b) / 65_536.0);
    }
    for row in &net.form_w {
        for &w in row {
            out.push(f64::from(w) / 256.0);
        }
    }
    for &b in &net.form_b {
        out.push(f64::from(b) / 65_536.0);
    }
    for &w in &net.target_w {
        out.push(f64::from(w) / 256.0);
    }
    out
}

fn apply_policy_head_vector(base: TacticalPolicyNet, vec: &[f64]) -> TacticalPolicyNet {
    let q_i16 = |x: f64| -> i16 { (x * 256.0).round().clamp(-32_000.0, 32_000.0) as i16 };
    let q_b32 = |x: f64| -> i32 { (x * 65_536.0).round().clamp(-1.0e9, 1.0e9) as i32 };

    let mut out = base;
    let mut off = 0usize;
    for row in &mut out.macro_w {
        for w in row.iter_mut() {
            *w = q_i16(vec[off]);
            off += 1;
        }
    }
    for b in &mut out.macro_b {
        *b = q_b32(vec[off]);
        off += 1;
    }
    for row in &mut out.form_w {
        for w in row.iter_mut() {
            *w = q_i16(vec[off]);
            off += 1;
        }
    }
    for b in &mut out.form_b {
        *b = q_b32(vec[off]);
        off += 1;
    }
    for w in &mut out.target_w {
        *w = q_i16(vec[off]);
        off += 1;
    }
    out
}

fn head_mean_sq_diff(a: &[f64], b: &[f64]) -> f64 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let sum: f64 = a
        .iter()
        .zip(b.iter())
        .map(|(&x, &y)| {
            let d = x - y;
            d * d
        })
        .sum();
    sum / (a.len() as f64)
}
