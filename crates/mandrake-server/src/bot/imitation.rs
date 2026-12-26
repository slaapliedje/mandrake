use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{anyhow, bail};
use mandrake_common::{FourCC, NativeVfs, game_options};
use mandrake_rec::command::{CommandPayload, MovementCommand, TargetCommand};
use mandrake_rec::{Recording, WORLD_UNITS_PER_CELL};
use mandrake_sim::engine_move::distance2d;
use mandrake_sim::engine_rng::GameParameters;
use mandrake_sim::players::{GameSetup, Player, PlayerName};
use mandrake_sim::{MapSource, Simulation};
use mandrake_tag::tag_files::{
    FOUNDATION_FILES, INTERNATIONAL_FILES, TYPE_PLUGIN, TagFileHead, order_engine_tag_files,
    plugin_name,
};
use mandrake_tag::tagset::chosen_metaserver;
use mandrake_tag::{MeshTag, SBMonoHeader, TagArchive, decode_c_string};

use crate::bot::commands::TARGET_FLAG_SPECIAL;
use crate::bot::policy::{
    FormationChoice, MacroAction, POLICY_FEATURES, POLICY_FORMATIONS, POLICY_HIDDEN,
    POLICY_MACRO_ACTIONS, POLICY_TARGET_FEATURES, TacticalPolicyNet, effective_game_type,
    extract_policy_features, extract_target_features, select_primary_objective_flag,
};
use crate::bot::roles::{
    RoleCache, UnitRole, is_enemy_perceivable, is_monster_alive_and_present, monster_combat_value,
};
use crate::bot::strategy::{
    GAME_TYPE_LAST_MAN_ON_THE_HILL, KOTH_CAPTURE_RADIUS, LMOTH_CAPTURE_RADIUS, build_world_snapshot,
};
use crate::bot::terrain::{InfluenceGrid, TerrainGrid, sample_ground_z};
use crate::bot::trace::{detect_bot_net_ids, extract_player_infos};

const MAX_REPLAY_TICKS: u32 = 60_000;
const SNAPSHOT_EVERY: u32 = 512;
const MOVE_DEDUP_TICKS: u32 = 15;
const TARGET_DEDUP_TICKS: u32 = 10;
const MOVEMENT_FLAG_FORMATION: u16 = 0x0008;
const MAX_RIVAL_TARGETS: usize = 4;

const IGNORED_PLUGIN_EXTENSIONS: &[&str] = &[
    "txt", "rtf", "pdf", "doc", "docx", "html", "htm", "jpg", "jpeg", "png", "gif", "bmp", "url",
    "webloc", "ini", "md", "zip", "7z", "rar", "exe", "dll", "app", "part", "etag",
];

#[derive(Debug, Clone)]
pub struct MovementSample {
    pub features: [i16; POLICY_FEATURES],
    pub has_objective_flag: bool,
    pub macro_label: MacroAction,
    pub formation_label: Option<FormationChoice>,
    pub weight: f32,
}

#[derive(Debug, Clone)]
pub struct TargetPairSample {
    pub chosen: [i16; POLICY_TARGET_FEATURES],
    pub rival: [i16; POLICY_TARGET_FEATURES],
    pub weight: f32,
}

#[derive(Debug, Clone)]
pub struct FilmDemonstrations {
    pub film_key: String,
    pub game_type: i16,
    pub movements: Vec<MovementSample>,
    pub target_pairs: Vec<TargetPairSample>,
}

#[derive(Debug, Clone, Default)]
pub struct DatasetExtractStats {
    pub total_films_found: usize,
    pub films_replayed: usize,
    pub films_skipped_missing_plugin: usize,
    pub films_skipped_stop: usize,
    pub films_skipped_other: usize,
    pub total_movement_samples: usize,
    pub total_formation_samples: usize,
    pub total_target_pairs: usize,
    pub macro_counts: [usize; POLICY_MACRO_ACTIONS],
    pub formation_counts: [usize; POLICY_FORMATIONS],
}

#[derive(Debug, Clone)]
pub struct ImitationDataset {
    pub films: Vec<FilmDemonstrations>,
    pub stats: DatasetExtractStats,
}

#[derive(Debug, Clone, Copy)]
pub struct ImitationTrainConfig {
    pub epochs: usize,
    pub batch_size: usize,
    pub learning_rate: f32,
    pub weight_decay: f32,
    pub val_fraction_pct: usize,
    pub seed: u64,
}

impl Default for ImitationTrainConfig {
    fn default() -> Self {
        Self {
            epochs: 60,
            batch_size: 64,
            learning_rate: 0.006,
            weight_decay: 0.001,
            val_fraction_pct: 15,
            seed: 20_261_221,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PolicyEvalMetrics {
    pub macro_loss: f64,
    pub uniform_macro_loss: f64,
    pub macro_top1_pct: f64,
    pub macro_samples: usize,
    pub formation_loss: f64,
    pub uniform_formation_loss: f64,
    pub formation_top1_pct: f64,
    pub formation_samples: usize,
    pub target_loss: f64,
    pub uniform_target_loss: f64,
    pub target_pair_acc_pct: f64,
    pub target_pairs: usize,
}

#[derive(Debug, Clone)]
pub struct ImitationTrainOutcome {
    pub policy: TacticalPolicyNet,
    pub train_films: usize,
    pub val_films: usize,
    pub train_metrics: PolicyEvalMetrics,
    pub val_metrics: PolicyEvalMetrics,
}

pub(crate) struct TagCorpus {
    base_tag_paths: Vec<PathBuf>,
    base_ordered_paths: Vec<PathBuf>,
    installed: Vec<TagFileHead>,
    metaserver: String,
}

enum FilmOutcome {
    Extracted(FilmDemonstrations),
    SkippedMissingPlugin,
    SkippedStop,
    SkippedOther,
}

struct PendingMove {
    features: [i16; POLICY_FEATURES],
    has_objective_flag: bool,
    macro_label: MacroAction,
    formation_label: Option<FormationChoice>,
    team: i16,
}

struct PendingTargetPair {
    chosen: [i16; POLICY_TARGET_FEATURES],
    rival: [i16; POLICY_TARGET_FEATURES],
    team: i16,
}

pub fn extract_imitation_dataset(
    game_dir: &Path,
    films_dir: &Path,
    extra_plugins_dir: Option<&Path>,
    threads: usize,
) -> anyhow::Result<ImitationDataset> {
    let corpus = build_tag_corpus(game_dir, extra_plugins_dir)?;
    let mut film_paths = Vec::new();
    collect_m2rec_paths(films_dir, &mut film_paths);
    film_paths.sort();

    let total_films_found = film_paths.len();
    if total_films_found == 0 {
        bail!("no .m2rec files found in {}", films_dir.display());
    }

    let default_threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let worker_count = if threads == 0 {
        default_threads
    } else {
        threads
    }
    .clamp(1, total_films_found);

    let next_idx = AtomicUsize::new(0);
    let done_count = AtomicUsize::new(0);
    let outcomes: Mutex<Vec<(usize, FilmOutcome)>> =
        Mutex::new(Vec::with_capacity(total_films_found));

    std::thread::scope(|s| {
        for _ in 0..worker_count {
            s.spawn(|| {
                let vfs = NativeVfs::new(".");
                let mut thread_base: BTreeMap<PathBuf, TagArchive> = BTreeMap::new();
                for path in &corpus.base_ordered_paths {
                    if let Ok(arch) = TagArchive::open(&vfs, &path.to_string_lossy()) {
                        thread_base.insert(path.clone(), arch);
                    }
                }
                loop {
                    let i = next_idx.fetch_add(1, Ordering::Relaxed);
                    if i >= total_films_found {
                        break;
                    }
                    let res =
                        replay_and_extract_film(films_dir, &film_paths[i], &corpus, &thread_base);
                    let finished = done_count.fetch_add(1, Ordering::Relaxed) + 1;
                    if finished.is_multiple_of(10) || finished == total_films_found {
                        eprintln!("  replayed {finished}/{total_films_found} films...");
                    }
                    outcomes
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push((i, res));
                }
            });
        }
    });

    let mut ordered = outcomes.into_inner().unwrap_or_else(|e| e.into_inner());
    ordered.sort_by_key(|(idx, _)| *idx);

    let mut stats = DatasetExtractStats {
        total_films_found,
        ..DatasetExtractStats::default()
    };
    let mut films = Vec::new();

    for (_, outcome) in ordered {
        match outcome {
            FilmOutcome::Extracted(demo) => {
                stats.films_replayed += 1;
                stats.total_movement_samples += demo.movements.len();
                stats.total_target_pairs += demo.target_pairs.len();
                for m in &demo.movements {
                    stats.macro_counts[m.macro_label.index()] += 1;
                    if let Some(f) = m.formation_label {
                        stats.total_formation_samples += 1;
                        stats.formation_counts[f.index()] += 1;
                    }
                }
                if !demo.movements.is_empty() || !demo.target_pairs.is_empty() {
                    films.push(demo);
                }
            }
            FilmOutcome::SkippedMissingPlugin => stats.films_skipped_missing_plugin += 1,
            FilmOutcome::SkippedStop => stats.films_skipped_stop += 1,
            FilmOutcome::SkippedOther => stats.films_skipped_other += 1,
        }
    }

    Ok(ImitationDataset { films, stats })
}

pub(crate) fn build_tag_corpus(
    game_dir: &Path,
    extra_plugins_dir: Option<&Path>,
) -> anyhow::Result<TagCorpus> {
    let tags_dir = game_dir.join("tags");
    let mut base_tag_paths = Vec::new();
    for name in INTERNATIONAL_FILES.iter().chain(FOUNDATION_FILES.iter()) {
        let p = tags_dir.join(name);
        if p.is_file() {
            base_tag_paths.push(p);
        }
    }
    if base_tag_paths.is_empty() {
        bail!("no Myth II tag foundations found in {}", tags_dir.display());
    }

    let mut installed = Vec::new();
    let plugins_dir = game_dir.join("plugins");
    if plugins_dir.is_dir() {
        scan_plugin_files_flat(&plugins_dir, &mut installed);
    }
    if let Some(extra) = extra_plugins_dir
        && extra.is_dir()
    {
        scan_plugin_files_recursive(extra, &mut installed);
    }

    let metaserver = chosen_metaserver(game_dir);
    let base_check = order_engine_tag_files(
        &|name| {
            let p = tags_dir.join(name);
            p.is_file().then_some(p)
        },
        &installed,
        &[],
        &metaserver,
    );
    if base_check.paths.is_empty() {
        bail!("no Myth II tag archives found in {}", game_dir.display());
    }

    let vfs = NativeVfs::new(".");
    for path in &base_check.paths {
        let _ = TagArchive::open(&vfs, &path.to_string_lossy())
            .map_err(|e| anyhow!("opening {}: {e}", path.display()))?;
    }

    Ok(TagCorpus {
        base_tag_paths,
        base_ordered_paths: base_check.paths,
        installed,
        metaserver,
    })
}

fn scan_plugin_files_flat(dir: &Path, out: &mut Vec<TagFileHead>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_file()
            && !should_ignore_plugin_candidate(&path)
            && let Some(head) = read_tag_head(&path)
        {
            out.push(head);
        }
    }
}

fn scan_plugin_files_recursive(dir: &Path, out: &mut Vec<TagFileHead>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if fname.starts_with('.') || fname == "__MACOSX" {
            continue;
        }
        if path.is_dir() {
            scan_plugin_files_recursive(&path, out);
        } else if path.is_file()
            && !should_ignore_plugin_candidate(&path)
            && let Some(head) = read_tag_head(&path)
            && !out.iter().any(|existing| {
                existing.name.eq_ignore_ascii_case(&head.name)
                    && existing.header.checksum == head.header.checksum
            })
        {
            out.push(head);
        }
    }
}

fn should_ignore_plugin_candidate(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return true;
    };
    if name.starts_with('.') {
        return true;
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        return IGNORED_PLUGIN_EXTENSIONS
            .iter()
            .any(|ig| ext.eq_ignore_ascii_case(ig));
    }
    false
}

fn read_tag_head(path: &Path) -> Option<TagFileHead> {
    let name = plugin_name(path)?;
    let mut file = File::open(path).ok()?;
    let header = SBMonoHeader::read(&mut file).ok()?;
    (header.signature == SBMonoHeader::SIG_DNG2 || header.signature == SBMonoHeader::SIG_MTH2)
        .then_some(TagFileHead {
            path: path.to_path_buf(),
            name,
            header,
        })
}

fn collect_m2rec_paths(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_m2rec_paths(&path, out);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("m2rec"))
        {
            out.push(path);
        }
    }
}

pub(crate) fn resolve_film_tag_paths(
    rec: &Recording,
    corpus: &TagCorpus,
) -> Result<Vec<PathBuf>, ()> {
    let requested: Vec<&str> = rec
        .header
        .active_plugins
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    let mut files = order_engine_tag_files(
        &|name| {
            corpus
                .base_tag_paths
                .iter()
                .find(|p| p.file_name().and_then(|n| n.to_str()) == Some(name))
                .cloned()
        },
        &corpus.installed,
        &requested,
        &corpus.metaserver,
    );
    if files.paths.is_empty() {
        return Err(());
    }
    if !files.missing_plugins.is_empty() {
        let mut recovered = Vec::new();
        for missing_name in &files.missing_plugins {
            let info = rec
                .header
                .active_plugins
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(missing_name));
            let matched = corpus.installed.iter().find(|cand| {
                if cand.header.r#type != TYPE_PLUGIN {
                    return false;
                }
                if let Some(pinfo) = info
                    && pinfo.checksum != 0
                    && pinfo.checksum != u32::MAX
                    && u32::from_be_bytes(cand.header.checksum) == pinfo.checksum
                {
                    return true;
                }
                let internal_name = decode_c_string(&cand.header.name);
                !internal_name.is_empty() && internal_name.eq_ignore_ascii_case(missing_name)
            });
            match matched {
                Some(head) => recovered.push(head.path.clone()),
                None => return Err(()),
            }
        }
        files.paths.extend(recovered);
        files.missing_plugins.clear();
    }
    Ok(files.paths)
}

fn replay_and_extract_film(
    base_dir: &Path,
    path: &Path,
    corpus: &TagCorpus,
    thread_base: &BTreeMap<PathBuf, TagArchive>,
) -> FilmOutcome {
    let film_key = path
        .strip_prefix(base_dir)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned();
    let Ok(bytes) = std::fs::read(path) else {
        return FilmOutcome::SkippedOther;
    };
    let Ok(rec) = Recording::from_bytes(&bytes) else {
        return FilmOutcome::SkippedOther;
    };
    if rec.header.is_saved_game()
        || rec.header.game_type == 13
        || (rec.header.game_options_flags & game_options::COOPERATIVE != 0)
    {
        return FilmOutcome::SkippedOther;
    }

    let Ok(tag_paths) = resolve_film_tag_paths(&rec, corpus) else {
        return FilmOutcome::SkippedMissingPlugin;
    };

    let vfs = NativeVfs::new(".");
    let mut extra_archives: BTreeMap<PathBuf, TagArchive> = BTreeMap::new();
    for p in &tag_paths {
        if !thread_base.contains_key(p) && !extra_archives.contains_key(p) {
            let Ok(arch) = TagArchive::open(&vfs, &p.to_string_lossy()) else {
                return FilmOutcome::SkippedOther;
            };
            extra_archives.insert(p.clone(), arch);
        }
    }
    let ordered_archives: Vec<&TagArchive> = tag_paths
        .iter()
        .filter_map(|p| thread_base.get(p).or_else(|| extra_archives.get(p)))
        .collect();

    let tags = |g: [u8; 4], id: FourCC| {
        ordered_archives.iter().rev().find_map(|a| {
            a.find_tag_by_id(FourCC::new(g), id)
                .and_then(|e| a.get_tag_data(e).ok())
        })
    };
    let Some(mesh_data) = tags(*b"mesh", rec.header.mesh_tag_id) else {
        return FilmOutcome::SkippedMissingPlugin;
    };
    let Ok(mesh) = MeshTag::from_bytes(&mesh_data) else {
        return FilmOutcome::SkippedOther;
    };
    let Some(params) = GameParameters::from_film(&bytes) else {
        return FilmOutcome::SkippedOther;
    };
    let Some(setup) = GameSetup::from_film(&bytes) else {
        return FilmOutcome::SkippedOther;
    };

    let map = MapSource {
        mesh_data: &mesh_data,
        mesh: &mesh,
        tags: &tags,
        params,
    };
    let (mut sim, set_up) = Simulation::replay_film(&rec, setup, &map);
    if set_up.load.is_err() || sim.engine_stop.is_some() {
        return FilmOutcome::SkippedStop;
    }

    let fallback_names: Vec<String> = rec.header.players.iter().map(|p| p.name.clone()).collect();
    let bot_net_ids = collect_bot_net_ids(
        &sim.engine.players.players,
        &sim.engine.players.names,
        &fallback_names,
    );

    let mut syncs = BTreeMap::<u32, Vec<u32>>::new();
    for tc in &rec.tick_commands {
        for c in &tc.commands {
            if let CommandPayload::Sync(s) = &c.payload
                && s.snapshot_tick == tc.tick - tc.tick % SNAPSHOT_EVERY
            {
                syncs
                    .entry(s.snapshot_tick)
                    .or_default()
                    .push(s.random_seed);
            }
        }
    }

    let terrain = TerrainGrid::from_world(&sim.engine);
    let mut roles = RoleCache::default();
    let mut pending_moves: Vec<PendingMove> = Vec::new();
    let mut pending_targets: Vec<PendingTargetPair> = Vec::new();
    let mut last_move_tick: BTreeMap<(u8, i16), u32> = BTreeMap::new();
    let mut last_target_tick: BTreeMap<(u8, i16), u32> = BTreeMap::new();

    let film_last = rec.tick_commands.iter().map(|t| t.tick).max().unwrap_or(0);
    let tick_limit = film_last.saturating_add(400).min(MAX_REPLAY_TICKS);
    let mut tc_cursor = 0usize;

    while sim.current_tick <= tick_limit
        && sim.engine_stop.is_none()
        && !sim.ticks_stopped()
        && !sim.engine.game.game_over
    {
        let t = sim.current_tick;
        let seed = if t == 0 {
            rec.header.seed
        } else {
            sim.rng.state
        };
        if syncs.get(&t).is_some_and(|s| s.iter().any(|&x| x != seed)) {
            return FilmOutcome::SkippedStop;
        }

        while tc_cursor < rec.tick_commands.len() && rec.tick_commands[tc_cursor].tick < t {
            tc_cursor += 1;
        }
        let in_planning = sim.pre_game || sim.engine.game.state == 0;
        if !in_planning
            && tc_cursor < rec.tick_commands.len()
            && rec.tick_commands[tc_cursor].tick == t
        {
            for cmd in &rec.tick_commands[tc_cursor].commands {
                if is_bot_command(
                    &sim.engine.players.players,
                    sim.engine.formation_globals.gameplay_version,
                    &bot_net_ids,
                    cmd.player_index,
                ) {
                    continue;
                }
                match &cmd.payload {
                    CommandPayload::Movement(mov) => {
                        extract_movement_command(
                            &sim,
                            &terrain,
                            &mut roles,
                            t,
                            cmd.player_index,
                            mov,
                            &mut last_move_tick,
                            &mut pending_moves,
                        );
                    }
                    CommandPayload::Target(tgt) => {
                        extract_target_command(
                            &sim,
                            &mut roles,
                            t,
                            cmd.player_index,
                            tgt,
                            &mut last_target_tick,
                            &mut pending_targets,
                        );
                    }
                    _ => {}
                }
            }
        }

        sim.step_with_commands();
        if sim.current_tick <= t {
            break;
        }
    }

    if sim.engine_stop.is_some() {
        return FilmOutcome::SkippedStop;
    }

    let favored_teams = identify_winning_or_leading_teams(&sim, &mut roles);
    let team_weight = |team: i16| -> f32 {
        if favored_teams.contains(&team) {
            1.5
        } else {
            1.0
        }
    };

    let movements = pending_moves
        .into_iter()
        .map(|pm| MovementSample {
            features: pm.features,
            has_objective_flag: pm.has_objective_flag,
            macro_label: pm.macro_label,
            formation_label: pm.formation_label,
            weight: team_weight(pm.team),
        })
        .collect();
    let target_pairs = pending_targets
        .into_iter()
        .map(|pt| TargetPairSample {
            chosen: pt.chosen,
            rival: pt.rival,
            weight: team_weight(pt.team),
        })
        .collect();

    FilmOutcome::Extracted(FilmDemonstrations {
        film_key,
        game_type: rec.header.game_type,
        movements,
        target_pairs,
    })
}

fn collect_bot_net_ids(
    players: &[Player],
    names: &[PlayerName],
    fallback_names: &[String],
) -> BTreeSet<u8> {
    let infos = extract_player_infos(players, names, fallback_names);
    detect_bot_net_ids(&infos).into_iter().collect()
}

fn is_bot_command(
    players: &[Player],
    gameplay_version: i32,
    bot_net_ids: &BTreeSet<u8>,
    raw_player_index: u8,
) -> bool {
    if bot_net_ids.is_empty() || raw_player_index == 0xff {
        return false;
    }
    let net_id = if gameplay_version > game_options::GAMEPLAY_1_8_4 {
        let id = i32::from(raw_player_index as i8);
        players
            .iter()
            .find(|p| p.id == id)
            .and_then(|p| u8::try_from(p.id).ok())
    } else {
        players
            .get(usize::from(raw_player_index))
            .and_then(|p| u8::try_from(p.id).ok())
    };
    net_id.is_some_and(|id| bot_net_ids.contains(&id))
}

#[allow(clippy::too_many_arguments)]
fn extract_movement_command(
    sim: &Simulation,
    terrain: &TerrainGrid,
    roles: &mut RoleCache,
    tick: u32,
    player_key: u8,
    mov: &MovementCommand,
    last_move_tick: &mut BTreeMap<(u8, i16), u32>,
    out: &mut Vec<PendingMove>,
) {
    if mov.waypoints.is_empty() || mov.unit_ids.is_empty() {
        return;
    }
    let world = &sim.engine;
    let unit_indices: Vec<usize> = mov
        .unit_ids
        .iter()
        .filter_map(|&id| world.monster_index_by_identifier(id))
        .filter(|&idx| {
            let m = &world.monsters[idx];
            world
                .monster_definitions
                .get(m.definition)
                .is_some_and(|def| is_monster_alive_and_present(m, def) && m.team >= 0)
        })
        .collect();
    if unit_indices.is_empty() {
        return;
    }

    let first = &world.monsters[unit_indices[0]];
    let owner = first.owner;
    let team = first.team;
    if let Some(&prev) = last_move_tick.get(&(player_key, team))
        && tick.saturating_sub(prev) < MOVE_DEDUP_TICKS
    {
        return;
    }
    last_move_tick.insert((player_key, team), tick);

    let snapshot = build_world_snapshot(sim, roles, owner, team);
    if snapshot.our_value <= 0 {
        return;
    }
    let empty_influence = InfluenceGrid::default();
    let features = extract_policy_features(sim, team, &snapshot, terrain, &empty_influence, roles);

    let group_center = world.centerpoint(&unit_indices);
    let dest = (mov.waypoints[0].x, mov.waypoints[0].y);

    let threat_pos = snapshot
        .enemy_clusters
        .iter()
        .map(|c| c.center)
        .min_by_key(|&c| distance2d(c.0 - group_center.0, c.1 - group_center.1))
        .or_else(|| {
            snapshot
                .enemy_points
                .iter()
                .map(|&(p, _)| p)
                .min_by_key(|&p| distance2d(p.0 - group_center.0, p.1 - group_center.1))
        });

    let game_type = effective_game_type(sim);
    let cap_radius = if game_type == GAME_TYPE_LAST_MAN_ON_THE_HILL {
        LMOTH_CAPTURE_RADIUS
    } else {
        KOTH_CAPTURE_RADIUS
    };
    let obj_flag = select_primary_objective_flag(sim, team, snapshot.army_center)
        .map(|(pos, _)| (pos, cap_radius));
    let has_objective_flag = obj_flag.is_some();

    let macro_label =
        classify_human_macro_action(group_center, dest, threat_pos, obj_flag, terrain);
    let formation_label = if unit_indices.len() >= 2 && mov.flags & MOVEMENT_FLAG_FORMATION != 0 {
        FormationChoice::from_formation_id(mov.formation)
    } else {
        None
    };

    out.push(PendingMove {
        features,
        has_objective_flag,
        macro_label,
        formation_label,
        team,
    });
}

pub fn classify_human_macro_action(
    origin: (i32, i32),
    dest: (i32, i32),
    threat_pos: Option<(i32, i32)>,
    objective_flag: Option<((i32, i32), i32)>,
    terrain: &TerrainGrid,
) -> MacroAction {
    if let Some((flag_pos, cap_radius)) = objective_flag {
        let dist_dest_flag = distance2d(dest.0 - flag_pos.0, dest.1 - flag_pos.1);
        let dist_origin_flag = distance2d(origin.0 - flag_pos.0, origin.1 - flag_pos.1);
        if dist_dest_flag <= cap_radius + WORLD_UNITS_PER_CELL {
            return MacroAction::ContestObjective;
        }
        if dist_dest_flag <= cap_radius + 9 * WORLD_UNITS_PER_CELL
            && dist_dest_flag <= dist_origin_flag + 3 * WORLD_UNITS_PER_CELL
        {
            return MacroAction::StageNearObjective;
        }
    }

    let Some(threat) = threat_pos else {
        return MacroAction::DirectAdvance;
    };

    let tx = threat.0 - origin.0;
    let ty = threat.1 - origin.1;
    let t_dist = distance2d(tx, ty).max(1);

    let mx = dest.0 - origin.0;
    let my = dest.1 - origin.1;
    let m_dist = distance2d(mx, my);
    let dest_dist_threat = distance2d(dest.0 - threat.0, dest.1 - threat.1);

    let forward_wu = ((i64::from(mx) * i64::from(tx) + i64::from(my) * i64::from(ty))
        / i64::from(t_dist)) as i32;
    let lateral_wu = ((i64::from(mx) * i64::from(-ty) + i64::from(my) * i64::from(tx)).abs()
        / i64::from(t_dist)) as i32;

    if forward_wu <= -2 * WORLD_UNITS_PER_CELL
        && dest_dist_threat > t_dist + (3 * WORLD_UNITS_PER_CELL) / 2
    {
        return MacroAction::RetreatOrDisengage;
    }

    let origin_z = terrain.tile_at_world(origin.0, origin.1).mean_z;
    let dest_z = terrain.tile_at_world(dest.0, dest.1).mean_z;
    let threat_z = terrain.tile_at_world(threat.0, threat.1).mean_z;
    if m_dist <= 3 * WORLD_UNITS_PER_CELL
        || ((dest_z >= origin_z + 96 || dest_z >= threat_z + 128)
            && dest_dist_threat >= 5 * WORLD_UNITS_PER_CELL
            && forward_wu < t_dist / 2)
    {
        return MacroAction::HoldOrCrestPerch;
    }

    if lateral_wu >= (5 * WORLD_UNITS_PER_CELL) / 2 && lateral_wu * 10 >= forward_wu.max(1) * 7 {
        return MacroAction::FlankMove;
    }

    MacroAction::DirectAdvance
}

fn extract_target_command(
    sim: &Simulation,
    roles: &mut RoleCache,
    tick: u32,
    player_key: u8,
    tgt: &TargetCommand,
    last_target_tick: &mut BTreeMap<(u8, i16), u32>,
    out: &mut Vec<PendingTargetPair>,
) {
    if tgt.flags & TARGET_FLAG_SPECIAL != 0 || tgt.unit_ids.is_empty() || tgt.target_ids.is_empty()
    {
        return;
    }
    let world = &sim.engine;
    let attackers: Vec<usize> = tgt
        .unit_ids
        .iter()
        .filter_map(|&id| world.monster_index_by_identifier(id))
        .filter(|&idx| {
            let m = &world.monsters[idx];
            world
                .monster_definitions
                .get(m.definition)
                .is_some_and(|def| is_monster_alive_and_present(m, def) && m.team >= 0)
        })
        .collect();
    if attackers.is_empty() {
        return;
    }

    let team = world.monsters[attackers[0]].team;
    if let Some(&prev) = last_target_tick.get(&(player_key, team))
        && tick.saturating_sub(prev) < TARGET_DEDUP_TICKS
    {
        return;
    }

    let Some(chosen_idx) = world
        .monster_index_by_identifier(tgt.target_ids[0])
        .filter(|&idx| is_enemy_perceivable(world, idx, team))
    else {
        return;
    };
    last_target_tick.insert((player_key, team), tick);

    let shooter_center = world.centerpoint(&attackers);
    let shooter_z = sample_ground_z(world, shooter_center);
    let raw_max_range = attackers
        .iter()
        .map(|&idx| roles.monster_profile(world, idx).max_range)
        .max()
        .unwrap_or(8 * WORLD_UNITS_PER_CELL);
    let max_range_wu = raw_max_range.max(8 * WORLD_UNITS_PER_CELL);
    let high_arc = attackers
        .iter()
        .any(|&idx| roles.monster_profile(world, idx).role == UnitRole::ExplosiveArtillery);

    let chosen_feats = extract_target_features(
        world,
        roles,
        shooter_center,
        shooter_z,
        max_range_wu,
        high_arc,
        chosen_idx,
    );

    let candidate_window = (max_range_wu + 6 * WORLD_UNITS_PER_CELL).max(12 * WORLD_UNITS_PER_CELL);
    let mut candidates: Vec<(i32, usize)> = Vec::new();
    for idx in 0..world.monsters.len() {
        if idx == chosen_idx || !is_enemy_perceivable(world, idx, team) {
            continue;
        }
        let d = distance2d(
            world.monsters[idx].position.0 - shooter_center.0,
            world.monsters[idx].position.1 - shooter_center.1,
        );
        if d <= candidate_window {
            candidates.push((d, idx));
        }
    }
    candidates.sort_by_key(|&(d, idx)| (d, idx));

    let mut added = 0usize;
    for (_, rival_idx) in candidates {
        if added >= MAX_RIVAL_TARGETS {
            break;
        }
        let rival_feats = extract_target_features(
            world,
            roles,
            shooter_center,
            shooter_z,
            max_range_wu,
            high_arc,
            rival_idx,
        );
        if rival_feats == chosen_feats {
            continue;
        }
        out.push(PendingTargetPair {
            chosen: chosen_feats,
            rival: rival_feats,
            team,
        });
        added += 1;
    }
}

fn identify_winning_or_leading_teams(sim: &Simulation, roles: &mut RoleCache) -> Vec<i16> {
    let world = &sim.engine;
    let explicit_winner = if world.game.winner >= 0 {
        Some(world.game.winner)
    } else {
        sim.game_end()
            .and_then(|e| (e.winner >= 0).then_some(e.winner))
    };
    if let Some(win_team) = explicit_winner {
        let mut out = vec![win_team];
        for pl in &world.players.players {
            let t = i16::from(pl.team);
            if t >= 0 && !out.contains(&t) && world.teams_are_allied(win_team, t) {
                out.push(t);
            }
        }
        return out;
    }

    let mut team_scores: BTreeMap<i16, i64> = BTreeMap::new();
    for idx in 0..world.monsters.len() {
        let m = &world.monsters[idx];
        let Some(def) = world.monster_definitions.get(m.definition) else {
            continue;
        };
        if !is_monster_alive_and_present(m, def) || m.team < 0 {
            continue;
        }
        let profile = roles.monster_profile(world, idx);
        *team_scores.entry(m.team).or_insert(0) += i64::from(monster_combat_value(m, &profile));
    }
    for tr in &world.statistics.team_rankings {
        if tr.team >= 0 {
            *team_scores.entry(tr.team).or_insert(0) += i64::from(tr.damage_dealt) / 2;
        }
    }
    let Some(&best) = team_scores.values().max() else {
        return Vec::new();
    };
    if best <= 0 {
        return Vec::new();
    }
    team_scores
        .into_iter()
        .filter_map(|(t, s)| (s == best).then_some(t))
        .collect()
}

#[derive(Clone)]
struct FloatPolicyNet {
    w1: [[f32; POLICY_FEATURES]; POLICY_HIDDEN],
    b1: [f32; POLICY_HIDDEN],
    macro_w: [[f32; POLICY_HIDDEN]; POLICY_MACRO_ACTIONS],
    macro_b: [f32; POLICY_MACRO_ACTIONS],
    form_w: [[f32; POLICY_HIDDEN]; POLICY_FORMATIONS],
    form_b: [f32; POLICY_FORMATIONS],
    target_w: [f32; POLICY_TARGET_FEATURES],
}

impl FloatPolicyNet {
    fn new_he(rng: &mut OfflineRng) -> Self {
        let s1 = (2.0f32 / (POLICY_FEATURES as f32)).sqrt();
        let s2 = (1.0f32 / (POLICY_HIDDEN as f32)).sqrt();
        let mut w1 = [[0.0f32; POLICY_FEATURES]; POLICY_HIDDEN];
        for row in &mut w1 {
            for w in row.iter_mut() {
                *w = rng.next_normal() * s1;
            }
        }
        let mut macro_w = [[0.0f32; POLICY_HIDDEN]; POLICY_MACRO_ACTIONS];
        for row in &mut macro_w {
            for w in row.iter_mut() {
                *w = rng.next_normal() * s2;
            }
        }
        let mut form_w = [[0.0f32; POLICY_HIDDEN]; POLICY_FORMATIONS];
        for row in &mut form_w {
            for w in row.iter_mut() {
                *w = rng.next_normal() * s2;
            }
        }
        let mut target_w = [0.0f32; POLICY_TARGET_FEATURES];
        for w in &mut target_w {
            *w = rng.next_normal() * 0.25;
        }
        Self {
            w1,
            b1: [0.05; POLICY_HIDDEN],
            macro_w,
            macro_b: [0.0; POLICY_MACRO_ACTIONS],
            form_w,
            form_b: [0.0; POLICY_FORMATIONS],
            target_w,
        }
    }

    fn quantize(&self) -> TacticalPolicyNet {
        let q_i16 = |x: f32| -> i16 { (x * 256.0).round().clamp(-32_000.0, 32_000.0) as i16 };
        let q_b32 = |x: f32| -> i32 { (x * 65_536.0).round().clamp(-1.0e9, 1.0e9) as i32 };

        let mut net = TacticalPolicyNet::ZERO;
        for h in 0..POLICY_HIDDEN {
            net.b1[h] = q_b32(self.b1[h]);
            for j in 0..POLICY_FEATURES {
                net.w1[h][j] = q_i16(self.w1[h][j]);
            }
        }
        for a in 0..POLICY_MACRO_ACTIONS {
            net.macro_b[a] = q_b32(self.macro_b[a]);
            for h in 0..POLICY_HIDDEN {
                net.macro_w[a][h] = q_i16(self.macro_w[a][h]);
            }
        }
        for f in 0..POLICY_FORMATIONS {
            net.form_b[f] = q_b32(self.form_b[f]);
            for h in 0..POLICY_HIDDEN {
                net.form_w[f][h] = q_i16(self.form_w[f][h]);
            }
        }
        for k in 0..POLICY_TARGET_FEATURES {
            net.target_w[k] = q_i16(self.target_w[k]);
        }
        net
    }
}

#[derive(Clone)]
struct AdamState {
    m: Vec<f32>,
    v: Vec<f32>,
    step: u32,
}

impl AdamState {
    fn new(len: usize) -> Self {
        Self {
            m: vec![0.0; len],
            v: vec![0.0; len],
            step: 0,
        }
    }

    fn update(&mut self, params: &mut [f32], grads: &[f32], decay_mask: &[bool], lr: f32, wd: f32) {
        self.step = self.step.saturating_add(1);
        let beta1 = 0.9f32;
        let beta2 = 0.999f32;
        let eps = 1.0e-8f32;
        let bc1 = 1.0 - beta1.powi(self.step as i32);
        let bc2 = 1.0 - beta2.powi(self.step as i32);

        for i in 0..params.len() {
            let g = grads[i].clamp(-10.0, 10.0);
            self.m[i] = beta1 * self.m[i] + (1.0 - beta1) * g;
            self.v[i] = beta2 * self.v[i] + (1.0 - beta2) * g * g;
            let m_hat = self.m[i] / bc1;
            let v_hat = self.v[i] / bc2;
            if decay_mask[i] {
                params[i] *= 1.0 - lr * wd;
            }
            params[i] -= lr * m_hat / (v_hat.sqrt() + eps);
            params[i] = params[i].clamp(-16.0, 16.0);
        }
    }
}

const TOTAL_FLOAT_PARAMS: usize = POLICY_HIDDEN * POLICY_FEATURES
    + POLICY_HIDDEN
    + POLICY_MACRO_ACTIONS * POLICY_HIDDEN
    + POLICY_MACRO_ACTIONS
    + POLICY_FORMATIONS * POLICY_HIDDEN
    + POLICY_FORMATIONS
    + POLICY_TARGET_FEATURES;

fn flatten_net(net: &FloatPolicyNet) -> (Vec<f32>, Vec<bool>) {
    let mut p = Vec::with_capacity(TOTAL_FLOAT_PARAMS);
    let mut mask = Vec::with_capacity(TOTAL_FLOAT_PARAMS);
    for row in &net.w1 {
        p.extend_from_slice(row);
        mask.extend(std::iter::repeat_n(true, POLICY_FEATURES));
    }
    p.extend_from_slice(&net.b1);
    mask.extend(std::iter::repeat_n(false, POLICY_HIDDEN));
    for row in &net.macro_w {
        p.extend_from_slice(row);
        mask.extend(std::iter::repeat_n(true, POLICY_HIDDEN));
    }
    p.extend_from_slice(&net.macro_b);
    mask.extend(std::iter::repeat_n(false, POLICY_MACRO_ACTIONS));
    for row in &net.form_w {
        p.extend_from_slice(row);
        mask.extend(std::iter::repeat_n(true, POLICY_HIDDEN));
    }
    p.extend_from_slice(&net.form_b);
    mask.extend(std::iter::repeat_n(false, POLICY_FORMATIONS));
    p.extend_from_slice(&net.target_w);
    mask.extend(std::iter::repeat_n(true, POLICY_TARGET_FEATURES));
    (p, mask)
}

fn unflatten_net(p: &[f32], net: &mut FloatPolicyNet) {
    let mut off = 0usize;
    for row in &mut net.w1 {
        row.copy_from_slice(&p[off..off + POLICY_FEATURES]);
        off += POLICY_FEATURES;
    }
    net.b1.copy_from_slice(&p[off..off + POLICY_HIDDEN]);
    off += POLICY_HIDDEN;
    for row in &mut net.macro_w {
        row.copy_from_slice(&p[off..off + POLICY_HIDDEN]);
        off += POLICY_HIDDEN;
    }
    net.macro_b
        .copy_from_slice(&p[off..off + POLICY_MACRO_ACTIONS]);
    off += POLICY_MACRO_ACTIONS;
    for row in &mut net.form_w {
        row.copy_from_slice(&p[off..off + POLICY_HIDDEN]);
        off += POLICY_HIDDEN;
    }
    net.form_b.copy_from_slice(&p[off..off + POLICY_FORMATIONS]);
    off += POLICY_FORMATIONS;
    net.target_w
        .copy_from_slice(&p[off..off + POLICY_TARGET_FEATURES]);
}

pub fn split_films_train_val(
    films: &[FilmDemonstrations],
    val_fraction_pct: usize,
) -> (Vec<&FilmDemonstrations>, Vec<&FilmDemonstrations>) {
    let mut keyed: Vec<(u64, &FilmDemonstrations)> = films
        .iter()
        .map(|f| (hash_film_key(&f.film_key), f))
        .collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.film_key.cmp(&b.1.film_key)));

    if keyed.len() < 2 || val_fraction_pct == 0 {
        return (keyed.into_iter().map(|(_, f)| f).collect(), Vec::new());
    }
    let val_count = ((keyed.len() * val_fraction_pct + 50) / 100)
        .max(1)
        .min(keyed.len() - 1);
    let val: Vec<&FilmDemonstrations> = keyed[..val_count].iter().map(|&(_, f)| f).collect();
    let train: Vec<&FilmDemonstrations> = keyed[val_count..].iter().map(|&(_, f)| f).collect();
    (train, val)
}

pub fn train_imitation_policy(
    films: &[FilmDemonstrations],
    cfg: &ImitationTrainConfig,
) -> ImitationTrainOutcome {
    let (train_films_vec, val_films_vec) = split_films_train_val(films, cfg.val_fraction_pct);
    let train_moves: Vec<&MovementSample> = train_films_vec
        .iter()
        .flat_map(|f| f.movements.iter())
        .collect();
    let train_targets: Vec<&TargetPairSample> = train_films_vec
        .iter()
        .flat_map(|f| f.target_pairs.iter())
        .collect();

    let mut rng = OfflineRng::new(cfg.seed);
    let mut net = FloatPolicyNet::new_he(&mut rng);
    let (mut flat_params, decay_mask) = flatten_net(&net);
    let mut adam = AdamState::new(flat_params.len());

    let epochs = cfg.epochs.max(1);
    let batch_size = cfg.batch_size.max(8);
    let mut move_order: Vec<usize> = (0..train_moves.len()).collect();
    let mut target_order: Vec<usize> = (0..train_targets.len()).collect();

    let mut best_quantized = net.quantize();
    let mut best_score = f64::INFINITY;

    for epoch in 0..epochs {
        let progress = (epoch as f32) / (epochs.max(1) as f32);
        let cosine = 0.5 * (1.0 + (std::f32::consts::PI * progress).cos());
        let lr = cfg.learning_rate * (0.1 + 0.9 * cosine);

        rng.shuffle(&mut move_order);
        rng.shuffle(&mut target_order);

        let move_batches = move_order.len().div_ceil(batch_size);
        let target_batches = target_order.len().div_ceil(batch_size);
        let steps = move_batches.max(target_batches).max(1);

        for step_idx in 0..steps {
            unflatten_net(&flat_params, &mut net);
            let mut grads = vec![0.0f32; TOTAL_FLOAT_PARAMS];

            if !move_order.is_empty() {
                let m_batch_idx = step_idx % move_batches;
                let start = m_batch_idx * batch_size;
                let end = (start + batch_size).min(move_order.len());
                let slice = &move_order[start..end];
                accumulate_movement_batch_grads(&net, &train_moves, slice, &mut grads);
            }

            if !target_order.is_empty() {
                let t_batch_idx = step_idx % target_batches;
                let start = t_batch_idx * batch_size;
                let end = (start + batch_size).min(target_order.len());
                let slice = &target_order[start..end];
                accumulate_target_batch_grads(&net, &train_targets, slice, &mut grads);
            }

            adam.update(&mut flat_params, &grads, &decay_mask, lr, cfg.weight_decay);
        }

        unflatten_net(&flat_params, &mut net);
        let cand_q = net.quantize();
        let eval_slice = if val_films_vec.is_empty() {
            &train_films_vec
        } else {
            &val_films_vec
        };
        let metrics = evaluate_quantized_policy(&cand_q, eval_slice);
        let combined_loss =
            metrics.macro_loss + 0.75 * metrics.formation_loss + metrics.target_loss;
        if combined_loss <= best_score {
            best_score = combined_loss;
            best_quantized = cand_q;
        }
    }

    let train_metrics = evaluate_quantized_policy(&best_quantized, &train_films_vec);
    let val_metrics = if val_films_vec.is_empty() {
        train_metrics
    } else {
        evaluate_quantized_policy(&best_quantized, &val_films_vec)
    };

    ImitationTrainOutcome {
        policy: best_quantized,
        train_films: train_films_vec.len(),
        val_films: val_films_vec.len(),
        train_metrics,
        val_metrics,
    }
}

fn accumulate_movement_batch_grads(
    net: &FloatPolicyNet,
    samples: &[&MovementSample],
    indices: &[usize],
    grads: &mut [f32],
) {
    if indices.is_empty() {
        return;
    }
    let inv_n = 1.0f32 / (indices.len() as f32);

    let off_w1 = 0usize;
    let off_b1 = off_w1 + POLICY_HIDDEN * POLICY_FEATURES;
    let off_mw = off_b1 + POLICY_HIDDEN;
    let off_mb = off_mw + POLICY_MACRO_ACTIONS * POLICY_HIDDEN;
    let off_fw = off_mb + POLICY_MACRO_ACTIONS;
    let off_fb = off_fw + POLICY_FORMATIONS * POLICY_HIDDEN;

    for &sample_idx in indices {
        let s = samples[sample_idx];
        let w = s.weight * inv_n;

        let mut x = [0.0f32; POLICY_FEATURES];
        for j in 0..POLICY_FEATURES {
            x[j] = f32::from(s.features[j]) / 256.0;
        }

        let mut z = [0.0f32; POLICY_HIDDEN];
        let mut h = [0.0f32; POLICY_HIDDEN];
        for hi in 0..POLICY_HIDDEN {
            let mut acc = net.b1[hi];
            for j in 0..POLICY_FEATURES {
                acc += net.w1[hi][j] * x[j];
            }
            z[hi] = acc;
            h[hi] = acc.clamp(0.0, 8.0);
        }

        let active_macro = if s.has_objective_flag {
            POLICY_MACRO_ACTIONS
        } else {
            4
        };
        let mut m_logits = [-1.0e9f32; POLICY_MACRO_ACTIONS];
        for a in 0..active_macro {
            let mut acc = net.macro_b[a];
            for hi in 0..POLICY_HIDDEN {
                acc += net.macro_w[a][hi] * h[hi];
            }
            m_logits[a] = acc;
        }
        let m_probs = softmax_slice(&m_logits[..active_macro]);

        let mut dh = [0.0f32; POLICY_HIDDEN];
        let target_a = s.macro_label.index();
        if target_a < active_macro {
            for a in 0..active_macro {
                let indicator = if a == target_a { 1.0 } else { 0.0 };
                let dl = w * (m_probs[a] - indicator);
                grads[off_mb + a] += dl;
                for hi in 0..POLICY_HIDDEN {
                    grads[off_mw + a * POLICY_HIDDEN + hi] += dl * h[hi];
                    dh[hi] += dl * net.macro_w[a][hi];
                }
            }
        }

        if let Some(form_label) = s.formation_label {
            let mut f_logits = [0.0f32; POLICY_FORMATIONS];
            for f in 0..POLICY_FORMATIONS {
                let mut acc = net.form_b[f];
                for hi in 0..POLICY_HIDDEN {
                    acc += net.form_w[f][hi] * h[hi];
                }
                f_logits[f] = acc;
            }
            let f_probs = softmax_slice(&f_logits);
            let target_f = form_label.index();
            for f in 0..POLICY_FORMATIONS {
                let indicator = if f == target_f { 1.0 } else { 0.0 };
                let dl = 0.85 * w * (f_probs[f] - indicator);
                grads[off_fb + f] += dl;
                for hi in 0..POLICY_HIDDEN {
                    grads[off_fw + f * POLICY_HIDDEN + hi] += dl * h[hi];
                    dh[hi] += dl * net.form_w[f][hi];
                }
            }
        }

        for hi in 0..POLICY_HIDDEN {
            if z[hi] > 0.0 && z[hi] < 8.0 {
                let dz = dh[hi];
                grads[off_b1 + hi] += dz;
                for j in 0..POLICY_FEATURES {
                    grads[off_w1 + hi * POLICY_FEATURES + j] += dz * x[j];
                }
            }
        }
    }
}

fn accumulate_target_batch_grads(
    net: &FloatPolicyNet,
    pairs: &[&TargetPairSample],
    indices: &[usize],
    grads: &mut [f32],
) {
    if indices.is_empty() {
        return;
    }
    let inv_n = 1.0f32 / (indices.len() as f32);
    let off_tw = TOTAL_FLOAT_PARAMS - POLICY_TARGET_FEATURES;

    for &pair_idx in indices {
        let p = pairs[pair_idx];
        let mut diff_feats = [0.0f32; POLICY_TARGET_FEATURES];
        let mut score_diff = 0.0f32;
        for k in 0..POLICY_TARGET_FEATURES {
            let d = f32::from(p.chosen[k] - p.rival[k]) / 256.0;
            diff_feats[k] = d;
            score_diff += net.target_w[k] * d;
        }
        let prob_wrong = 1.0 / (1.0 + score_diff.clamp(-20.0, 20.0).exp());
        let scale = -p.weight * inv_n * prob_wrong;
        for k in 0..POLICY_TARGET_FEATURES {
            grads[off_tw + k] += scale * diff_feats[k];
        }
    }
}

pub fn evaluate_quantized_policy(
    policy: &TacticalPolicyNet,
    films: &[&FilmDemonstrations],
) -> PolicyEvalMetrics {
    let mut macro_loss_sum = 0.0f64;
    let mut macro_uniform_sum = 0.0f64;
    let mut macro_correct = 0.0f64;
    let mut macro_weight_sum = 0.0f64;
    let mut macro_samples = 0usize;

    let mut form_loss_sum = 0.0f64;
    let mut form_correct = 0.0f64;
    let mut form_weight_sum = 0.0f64;
    let mut formation_samples = 0usize;

    let mut target_loss_sum = 0.0f64;
    let mut target_correct = 0.0f64;
    let mut target_weight_sum = 0.0f64;
    let mut target_pairs = 0usize;

    for film in films {
        for m in &film.movements {
            let eval = policy.evaluate(&m.features, m.has_objective_flag);
            let active = if m.has_objective_flag {
                POLICY_MACRO_ACTIONS
            } else {
                4
            };
            let target_idx = m.macro_label.index();
            if target_idx < active {
                let w = f64::from(m.weight);
                let logits_f: Vec<f64> = eval.macro_logits[..active]
                    .iter()
                    .map(|&l| f64::from(l) / 256.0)
                    .collect();
                let lse = log_sum_exp(&logits_f);
                macro_loss_sum += w * (lse - logits_f[target_idx]);
                macro_uniform_sum += w * (active as f64).ln();
                if eval.best_macro == m.macro_label {
                    macro_correct += w;
                }
                macro_weight_sum += w;
                macro_samples += 1;
            }

            if let Some(fl) = m.formation_label {
                let w = f64::from(m.weight);
                let logits_f: Vec<f64> = eval
                    .formation_logits
                    .iter()
                    .map(|&l| f64::from(l) / 256.0)
                    .collect();
                let lse = log_sum_exp(&logits_f);
                form_loss_sum += w * (lse - logits_f[fl.index()]);
                if eval.best_formation == fl {
                    form_correct += w;
                }
                form_weight_sum += w;
                formation_samples += 1;
            }
        }

        for tp in &film.target_pairs {
            let w = f64::from(tp.weight);
            let cs = policy.score_target(&tp.chosen);
            let rs = policy.score_target(&tp.rival);
            let diff = f64::from(cs - rs) / 256.0;
            let loss = if diff >= 0.0 {
                (-diff).exp().ln_1p()
            } else {
                -diff + diff.exp().ln_1p()
            };
            target_loss_sum += w * loss;
            if cs > rs {
                target_correct += w;
            } else if cs == rs {
                target_correct += 0.5 * w;
            }
            target_weight_sum += w;
            target_pairs += 1;
        }
    }

    PolicyEvalMetrics {
        macro_loss: if macro_weight_sum > 0.0 {
            macro_loss_sum / macro_weight_sum
        } else {
            0.0
        },
        uniform_macro_loss: if macro_weight_sum > 0.0 {
            macro_uniform_sum / macro_weight_sum
        } else {
            0.0
        },
        macro_top1_pct: if macro_weight_sum > 0.0 {
            100.0 * macro_correct / macro_weight_sum
        } else {
            0.0
        },
        macro_samples,
        formation_loss: if form_weight_sum > 0.0 {
            form_loss_sum / form_weight_sum
        } else {
            0.0
        },
        uniform_formation_loss: if form_weight_sum > 0.0 {
            4.0f64.ln()
        } else {
            0.0
        },
        formation_top1_pct: if form_weight_sum > 0.0 {
            100.0 * form_correct / form_weight_sum
        } else {
            0.0
        },
        formation_samples,
        target_loss: if target_weight_sum > 0.0 {
            target_loss_sum / target_weight_sum
        } else {
            0.0
        },
        uniform_target_loss: if target_weight_sum > 0.0 {
            2.0f64.ln()
        } else {
            0.0
        },
        target_pair_acc_pct: if target_weight_sum > 0.0 {
            100.0 * target_correct / target_weight_sum
        } else {
            0.0
        },
        target_pairs,
    }
}

fn softmax_slice(logits: &[f32]) -> Vec<f32> {
    let max_l = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let mut exps: Vec<f32> = logits.iter().map(|&l| (l - max_l).exp()).collect();
    let sum: f32 = exps.iter().sum::<f32>().max(1.0e-9);
    for v in &mut exps {
        *v /= sum;
    }
    exps
}

fn log_sum_exp(logits: &[f64]) -> f64 {
    let max_l = logits.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let sum: f64 = logits.iter().map(|&l| (l - max_l).exp()).sum();
    max_l + sum.max(1.0e-12).ln()
}

fn hash_film_key(key: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in key.as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h = (h ^ (h >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^ (h >> 31)
}

struct OfflineRng(u64);

impl OfflineRng {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9e37_79b9_7f4a_7c15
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

    fn next_f32_open(&mut self) -> f32 {
        let bits = ((self.next_u64() >> 40) as u32) | 1;
        (bits as f32) * (1.0 / ((1u32 << 24) as f32))
    }

    fn next_normal(&mut self) -> f32 {
        let u1 = self.next_f32_open();
        let u2 = self.next_f32_open();
        (-2.0 * u1.ln()).sqrt() * (std::f32::consts::TAU * u2).cos()
    }

    fn shuffle(&mut self, slice: &mut [usize]) {
        for i in (1..slice.len()).rev() {
            let j = (self.next_u64() as usize) % (i + 1);
            slice.swap(i, j);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bot::strategy::GAME_TYPE_BODY_COUNT;

    #[test]
    fn behavioral_cloning_trainer_converges_above_85_pct_on_synthetic_human_habits() {
        let mut films = Vec::new();
        for film_idx in 0..20usize {
            let mut movements = Vec::new();
            let mut target_pairs = Vec::new();
            let jitter = ((film_idx as i16 % 5) - 2) * 8;

            let mut f_adv = [0i16; POLICY_FEATURES];
            f_adv[0] = 200 + jitter;
            f_adv[1] = 180 + jitter;
            f_adv[8] = 220;
            f_adv[12] = 230;
            f_adv[16] = -256;
            movements.push(MovementSample {
                features: f_adv,
                has_objective_flag: false,
                macro_label: MacroAction::DirectAdvance,
                formation_label: Some(FormationChoice::LongLine),
                weight: 1.5,
            });

            let mut f_flank = [0i16; POLICY_FEATURES];
            f_flank[3] = 240 + jitter;
            f_flank[4] = 190;
            f_flank[12] = 200;
            f_flank[16] = -256;
            movements.push(MovementSample {
                features: f_flank,
                has_objective_flag: false,
                macro_label: MacroAction::FlankMove,
                formation_label: Some(FormationChoice::LooseLine),
                weight: 1.5,
            });

            let mut f_perch = [0i16; POLICY_FEATURES];
            f_perch[2] = 210 + jitter;
            f_perch[6] = 200;
            f_perch[7] = 220;
            f_perch[13] = 230;
            f_perch[16] = -256;
            movements.push(MovementSample {
                features: f_perch,
                has_objective_flag: false,
                macro_label: MacroAction::HoldOrCrestPerch,
                formation_label: Some(FormationChoice::StaggeredLine),
                weight: 1.0,
            });

            let mut f_retreat = [0i16; POLICY_FEATURES];
            f_retreat[0] = -220 + jitter;
            f_retreat[1] = -210;
            f_retreat[14] = 220;
            f_retreat[15] = 256;
            f_retreat[16] = -256;
            movements.push(MovementSample {
                features: f_retreat,
                has_objective_flag: false,
                macro_label: MacroAction::RetreatOrDisengage,
                formation_label: Some(FormationChoice::LooseLine),
                weight: 1.0,
            });

            let mut f_contest = [0i16; POLICY_FEATURES];
            f_contest[0] = 140 + jitter;
            f_contest[16] = 256;
            f_contest[18] = -256;
            f_contest[19] = 240;
            movements.push(MovementSample {
                features: f_contest,
                has_objective_flag: true,
                macro_label: MacroAction::ContestObjective,
                formation_label: Some(FormationChoice::ShortLine),
                weight: 1.5,
            });

            let mut f_stage = [0i16; POLICY_FEATURES];
            f_stage[15] = 256;
            f_stage[16] = 256;
            f_stage[18] = 0;
            f_stage[19] = 20 + jitter.abs();
            movements.push(MovementSample {
                features: f_stage,
                has_objective_flag: true,
                macro_label: MacroAction::StageNearObjective,
                formation_label: Some(FormationChoice::StaggeredLine),
                weight: 1.2,
            });

            target_pairs.push(TargetPairSample {
                chosen: [256, 0, 0, 0, 64, 220, 256, 256],
                rival: [0, 0, 0, 0, 0, 180, 256, 256],
                weight: 1.5,
            });
            target_pairs.push(TargetPairSample {
                chosen: [0, 256, 0, 0, 128, 210, 256, 256],
                rival: [0, 0, 0, 256, 0, 140, 0, 0],
                weight: 1.0,
            });

            films.push(FilmDemonstrations {
                film_key: format!("synthetic_match_{film_idx:02}.m2rec"),
                game_type: if film_idx % 2 == 0 {
                    GAME_TYPE_BODY_COUNT
                } else {
                    9
                },
                movements,
                target_pairs,
            });
        }

        let outcome = train_imitation_policy(
            &films,
            &ImitationTrainConfig {
                epochs: 80,
                batch_size: 24,
                learning_rate: 0.02,
                weight_decay: 0.001,
                val_fraction_pct: 15,
                seed: 20_261_221,
            },
        );
        assert_eq!(outcome.train_films, 17);
        assert_eq!(outcome.val_films, 3);
        assert!(
            outcome.val_metrics.macro_loss < outcome.val_metrics.uniform_macro_loss * 0.4,
            "val macro loss {:.3} did not beat uniform {:.3}",
            outcome.val_metrics.macro_loss,
            outcome.val_metrics.uniform_macro_loss
        );
        assert!(
            outcome.val_metrics.macro_top1_pct >= 85.0,
            "expected >=85% val macro top-1 accuracy, got {:.1}%",
            outcome.val_metrics.macro_top1_pct
        );
        assert!(
            outcome.val_metrics.formation_top1_pct >= 85.0,
            "expected >=85% val formation top-1 accuracy, got {:.1}%",
            outcome.val_metrics.formation_top1_pct
        );
        assert!(
            outcome.val_metrics.target_pair_acc_pct >= 95.0,
            "expected >=95% val target ranking accuracy, got {:.1}%",
            outcome.val_metrics.target_pair_acc_pct
        );
    }

    fn encode_player_name(s: &str) -> PlayerName {
        let mut buf = [0u8; 32];
        let bytes = s.as_bytes();
        let len = bytes.len().min(buf.len() - 1);
        buf[..len].copy_from_slice(&bytes[..len]);
        buf
    }

    fn make_player(id: i32, team: i8) -> Player {
        Player {
            flags: 0,
            field_09: 0,
            team,
            field_0b: 0,
            id,
        }
    }

    #[test]
    fn bot_player_commands_are_detected_and_filtered() {
        let players = vec![
            make_player(0, 0),
            make_player(3, 1),
            make_player(5, 0),
            make_player(7, 1),
        ];
        let names = vec![
            encode_player_name("Alice"),
            encode_player_name("[Bot] Alpha"),
            encode_player_name("BotMaster"),
            [0u8; 32],
        ];
        let fallback_names = vec![
            "Alice".to_string(),
            "fallback".to_string(),
            "BotMaster".to_string(),
            "[Bot] Beta".to_string(),
        ];

        let bot_ids = collect_bot_net_ids(&players, &names, &fallback_names);
        assert_eq!(bot_ids, BTreeSet::from([3u8, 7u8]));

        let v_new = game_options::GAMEPLAY_1_8_4 + 1;
        assert!(!is_bot_command(&players, v_new, &bot_ids, 0));
        assert!(is_bot_command(&players, v_new, &bot_ids, 3));
        assert!(!is_bot_command(&players, v_new, &bot_ids, 5));
        assert!(is_bot_command(&players, v_new, &bot_ids, 7));
        assert!(!is_bot_command(&players, v_new, &bot_ids, 1));
        assert!(!is_bot_command(&players, v_new, &bot_ids, 0xff));

        let v_old = game_options::GAMEPLAY_1_8_4;
        assert!(!is_bot_command(&players, v_old, &bot_ids, 0));
        assert!(is_bot_command(&players, v_old, &bot_ids, 1));
        assert!(!is_bot_command(&players, v_old, &bot_ids, 2));
        assert!(is_bot_command(&players, v_old, &bot_ids, 3));
        assert!(!is_bot_command(&players, v_old, &bot_ids, 0xff));
    }
}
