use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

use anyhow::{Context, anyhow, bail};
use mandrake_common::{FourCC, NativeVfs, game_options};
use mandrake_rec::Recording;
use mandrake_rec::command::CommandType;
use mandrake_sim::engine_rng::GameParameters;
use mandrake_sim::players::{GameSetup, Player, PlayerName};
use mandrake_sim::{MapSource, Simulation};
use mandrake_tag::{MeshTag, TagArchive};

use crate::bot::imitation::{build_tag_corpus, resolve_film_tag_paths};
use crate::bot::params::BotDifficulty;
use crate::bot::strategy::{
    GAME_TYPE_ASSASSIN, GAME_TYPE_BALLS_ON_PARADE, GAME_TYPE_BODY_COUNT,
    GAME_TYPE_CAPTURE_THE_FLAG, GAME_TYPE_CAPTURES, GAME_TYPE_FLAG_RALLY, GAME_TYPE_HUNTING,
    GAME_TYPE_KING_OF_THE_HILL, GAME_TYPE_LAST_MAN_ON_THE_HILL, GAME_TYPE_SCAVENGER_HUNT,
    GAME_TYPE_STAMPEDE, GAME_TYPE_STEAL_THE_BACON, GAME_TYPE_TERRITORIES, StrategicPosture,
};
use crate::bot::{BotMatchRoster, BotWorldView, Myth2WorldView};

const DEFAULT_MAX_REPLAY_TICKS: u32 = 60_000;
const BOT_NAME_PREFIX: &str = "[Bot] ";

#[derive(Debug, Clone)]
pub struct TraceFilmConfig {
    pub film_path: PathBuf,
    pub data_dir: PathBuf,
    pub extra_plugins_dir: Option<PathBuf>,
    pub difficulty: BotDifficulty,
    pub bots_override: Option<Vec<u8>>,
    pub filter_bot: Option<u8>,
    pub every_ticks: u32,
    pub max_ticks: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TracePlayerInfo {
    pub net_id: u8,
    pub player_index: i16,
    pub team: i16,
    pub name: String,
    pub is_bot: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QuietGap {
    pub duration: u32,
    pub start_tick: u32,
    pub end_tick: u32,
}

#[derive(Debug, Clone)]
pub struct QuietGapTracker {
    last_cmd_tick: u32,
    max_gap: QuietGap,
}

impl QuietGapTracker {
    pub fn new(start_tick: u32) -> Self {
        Self {
            last_cmd_tick: start_tick,
            max_gap: QuietGap {
                duration: 0,
                start_tick,
                end_tick: start_tick,
            },
        }
    }

    pub fn record_command(&mut self, tick: u32) {
        if tick >= self.last_cmd_tick {
            let duration = tick - self.last_cmd_tick;
            if duration > self.max_gap.duration {
                self.max_gap = QuietGap {
                    duration,
                    start_tick: self.last_cmd_tick,
                    end_tick: tick,
                };
            }
            self.last_cmd_tick = tick;
        }
    }

    pub fn finish(&self, end_tick: u32) -> QuietGap {
        if end_tick > self.last_cmd_tick {
            let trailing = end_tick - self.last_cmd_tick;
            if trailing > self.max_gap.duration {
                return QuietGap {
                    duration: trailing,
                    start_tick: self.last_cmd_tick,
                    end_tick,
                };
            }
        }
        self.max_gap
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotTraceSummary {
    pub net_id: u8,
    pub team: i16,
    pub name: String,
    pub doctrine: Option<&'static str>,
    pub recorded_cmds: u32,
    pub predicted_cmds: u32,
    pub max_quiet_gap: QuietGap,
    pub posture_ticks: BTreeMap<&'static str, u32>,
    pub start_alive_units: usize,
    pub end_alive_units: usize,
    pub eliminated_tick: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceRow {
    pub tick: u32,
    pub timer: i32,
    pub bot_net_id: u8,
    pub phase: Option<&'static str>,
    pub posture: String,
    pub active_enemies: usize,
    pub our_val: i32,
    pub enemy_val: i32,
    pub alive_units: usize,
    pub rec_cmds: u32,
    pub pred_cmds: u32,
}

#[derive(Debug, Clone)]
pub struct TraceFilmReport {
    pub film_path: PathBuf,
    pub map_name: String,
    pub mesh_tag_id: FourCC,
    pub game_type: i16,
    pub time_limit: u32,
    pub seed: u32,
    pub difficulty: BotDifficulty,
    pub players: Vec<TracePlayerInfo>,
    pub bot_net_ids: Vec<u8>,
    pub ticks_replayed: u32,
    pub end_tick: u32,
    pub out_of_sync: usize,
    pub engine_stop: Option<String>,
    pub summaries: Vec<BotTraceSummary>,
    pub rows: Vec<TraceRow>,
}

struct BotTracker {
    net_id: u8,
    player_index: i16,
    team: i16,
    name: String,
    doctrine: Option<&'static str>,
    recorded_cmds: u32,
    predicted_cmds: u32,
    window_rec_cmds: u32,
    window_pred_cmds: u32,
    quiet_gap: QuietGapTracker,
    posture_ticks: BTreeMap<&'static str, u32>,
    prev_posture_variant: Option<&'static str>,
    prev_phase_variant: Option<&'static str>,
    start_alive_units: Option<usize>,
    end_alive_units: usize,
    eliminated_tick: Option<u32>,
}

impl BotTracker {
    fn new(net_id: u8, player_index: i16, team: i16, name: String) -> Self {
        Self {
            net_id,
            player_index,
            team,
            name,
            doctrine: None,
            recorded_cmds: 0,
            predicted_cmds: 0,
            window_rec_cmds: 0,
            window_pred_cmds: 0,
            quiet_gap: QuietGapTracker::new(0),
            posture_ticks: BTreeMap::new(),
            prev_posture_variant: None,
            prev_phase_variant: None,
            start_alive_units: None,
            end_alive_units: 0,
            eliminated_tick: None,
        }
    }

    fn into_summary(self, final_tick: u32) -> BotTraceSummary {
        let active_end = self.eliminated_tick.unwrap_or(final_tick);
        BotTraceSummary {
            net_id: self.net_id,
            team: self.team,
            name: self.name,
            doctrine: self.doctrine,
            recorded_cmds: self.recorded_cmds,
            predicted_cmds: self.predicted_cmds,
            max_quiet_gap: self.quiet_gap.finish(active_end),
            posture_ticks: self.posture_ticks,
            start_alive_units: self.start_alive_units.unwrap_or(0),
            end_alive_units: self.end_alive_units,
            eliminated_tick: self.eliminated_tick,
        }
    }
}

pub fn trace_film(cfg: &TraceFilmConfig) -> anyhow::Result<TraceFilmReport> {
    let bytes = std::fs::read(&cfg.film_path)
        .with_context(|| format!("reading film {}", cfg.film_path.display()))?;
    let rec = Recording::from_bytes(&bytes)
        .map_err(|e| anyhow!("parsing film {}: {e}", cfg.film_path.display()))?;

    let corpus = build_tag_corpus(&cfg.data_dir, cfg.extra_plugins_dir.as_deref())?;
    let tag_paths = resolve_film_tag_paths(&rec, &corpus).map_err(|()| {
        let names: Vec<&str> = rec
            .header
            .active_plugins
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        anyhow!(
            "missing required plugin(s) for film {}: {:?}",
            cfg.film_path.display(),
            names
        )
    })?;

    let vfs = NativeVfs::new(".");
    let mut archives: Vec<TagArchive> = Vec::with_capacity(tag_paths.len());
    for p in &tag_paths {
        let arch = TagArchive::open(&vfs, &p.to_string_lossy())
            .map_err(|e| anyhow!("opening tag archive {}: {e}", p.display()))?;
        archives.push(arch);
    }

    let tags = |g: [u8; 4], id: FourCC| {
        archives.iter().rev().find_map(|a| {
            a.find_tag_by_id(FourCC::new(g), id)
                .and_then(|e| a.get_tag_data(e).ok())
        })
    };
    let mesh_data = tags(*b"mesh", rec.header.mesh_tag_id).with_context(|| {
        format!(
            "mesh tag {:?} not found in archives",
            rec.header.mesh_tag_id
        )
    })?;
    let mesh = MeshTag::from_bytes(&mesh_data)
        .map_err(|e| anyhow!("parsing mesh {:?}: {e}", rec.header.mesh_tag_id))?;
    let params = GameParameters::from_film(&bytes)
        .ok_or_else(|| anyhow!("failed to decode GameParameters from film"))?;
    let setup = GameSetup::from_film(&bytes)
        .ok_or_else(|| anyhow!("failed to decode GameSetup from film"))?;

    let map = MapSource {
        mesh_data: &mesh_data,
        mesh: &mesh,
        tags: &tags,
        params,
    };
    let (mut sim, set_up) = Simulation::replay_film(&rec, setup, &map);
    if let Err(e) = &set_up.load {
        bail!("map setup failed: {e}");
    }

    let fallback_names: Vec<String> = rec.header.players.iter().map(|p| p.name.clone()).collect();
    let players = extract_player_infos(
        &sim.engine.players.players,
        &sim.engine.players.names,
        &fallback_names,
    );

    let mut bot_net_ids = match &cfg.bots_override {
        Some(ids) => ids.clone(),
        None => detect_bot_net_ids(&players),
    };
    if let Some(filter_id) = cfg.filter_bot
        && cfg.bots_override.is_none()
        && !bot_net_ids.contains(&filter_id)
    {
        bot_net_ids.push(filter_id);
    }
    bot_net_ids.sort_unstable();
    bot_net_ids.dedup();

    let mut bot_roster = BotMatchRoster::from_sim_with_difficulty(
        &sim,
        rec.header.seed,
        &bot_net_ids,
        cfg.difficulty,
    );

    let mut trackers: BTreeMap<u8, BotTracker> = BTreeMap::new();
    for &net_id in &bot_net_ids {
        if let Some(p) = players.iter().find(|p| p.net_id == net_id) {
            trackers.insert(
                net_id,
                BotTracker::new(net_id, p.player_index, p.team, p.name.clone()),
            );
        } else if let Some(info) = Myth2WorldView::new(&sim).resolve_player(net_id) {
            trackers.insert(
                net_id,
                BotTracker::new(
                    net_id,
                    info.player_index,
                    info.team,
                    format!("player-{net_id}"),
                ),
            );
        }
    }

    let film_last = rec.tick_commands.iter().map(|t| t.tick).max().unwrap_or(0);
    let tick_limit = cfg.max_ticks.unwrap_or_else(|| {
        if rec.header.end_tick > 0 {
            rec.header.end_tick
        } else {
            film_last.saturating_add(400).min(DEFAULT_MAX_REPLAY_TICKS)
        }
    });

    let mut rows = Vec::new();
    let mut tc_cursor = 0usize;
    let mut ticks_replayed = 0u32;
    let mut last_tick = 0u32;

    while sim.current_tick <= tick_limit
        && sim.engine_stop.is_none()
        && !sim.ticks_stopped()
        && !sim.engine.game.game_over
    {
        let t = sim.current_tick;
        last_tick = t;
        ticks_replayed += 1;

        while tc_cursor < rec.tick_commands.len() && rec.tick_commands[tc_cursor].tick < t {
            tc_cursor += 1;
        }
        if tc_cursor < rec.tick_commands.len() && rec.tick_commands[tc_cursor].tick == t {
            for cmd in &rec.tick_commands[tc_cursor].commands {
                if !is_action_command(cmd.command_type) {
                    continue;
                }
                if let Some(net_id) = command_net_id(&sim, cmd.player_index)
                    && let Some(tr) = trackers.get_mut(&net_id)
                {
                    tr.recorded_cmds += 1;
                    tr.window_rec_cmds += 1;
                    if tr.eliminated_tick.is_none() {
                        tr.quiet_gap.record_command(t);
                    }
                }
            }
        }

        let predicted = bot_roster.tick(&sim);
        for bc in &predicted {
            if !is_action_command(bc.packet.command_type) {
                continue;
            }
            if let Some(tr) = trackers.get_mut(&bc.bot_net_id) {
                tr.predicted_cmds += 1;
                tr.window_pred_cmds += 1;
            }
        }

        let alive_by_bot = count_alive_units(&sim, &trackers);
        let timer = sim.engine.game.timer;
        let periodic = cfg.every_ticks > 0 && t.is_multiple_of(cfg.every_ticks);

        for brain in bot_roster.bots() {
            let net_id = brain.net_id();
            let Some(tr) = trackers.get_mut(&net_id) else {
                continue;
            };
            let alive = alive_by_bot.get(&net_id).copied().unwrap_or(0);
            if tr.start_alive_units.is_none() {
                tr.start_alive_units = Some(alive);
            }
            tr.end_alive_units = alive;
            if tr.start_alive_units.is_some_and(|s| s > 0)
                && alive == 0
                && tr.eliminated_tick.is_none()
            {
                tr.eliminated_tick = Some(t);
            }

            let plan = brain.strategic_plan();
            if tr.doctrine.is_none()
                && let Some(gp) = brain.game_plan()
            {
                tr.doctrine = Some(gp.doctrine.as_str());
            }
            let variant = plan.map(|p| posture_variant_name(&p.posture));
            if let Some(v) = variant {
                *tr.posture_ticks.entry(v).or_insert(0) += 1;
            }
            let phase_variant = plan
                .and_then(|p| p.phase)
                .map(|ph| ph.variant_name())
                .or_else(|| brain.game_plan().map(|gp| gp.phase.variant_name()));

            let posture_changed = variant != tr.prev_posture_variant && variant.is_some();
            if posture_changed {
                tr.prev_posture_variant = variant;
            }
            let phase_changed = phase_variant != tr.prev_phase_variant && phase_variant.is_some();
            if phase_changed {
                tr.prev_phase_variant = phase_variant;
            }

            let show_bot = cfg.filter_bot.is_none_or(|id| id == net_id);
            if show_bot && (posture_changed || phase_changed || periodic) {
                let posture = plan.map_or_else(
                    || String::from("None"),
                    |p| format_posture_compact(&p.posture),
                );
                rows.push(TraceRow {
                    tick: t,
                    timer,
                    bot_net_id: net_id,
                    phase: phase_variant,
                    posture,
                    active_enemies: plan.map_or(0, |p| p.active_enemy_teams),
                    our_val: plan.map_or(0, |p| p.our_value),
                    enemy_val: plan.map_or(0, |p| p.total_enemy_value),
                    alive_units: alive,
                    rec_cmds: tr.window_rec_cmds,
                    pred_cmds: tr.window_pred_cmds,
                });
                tr.window_rec_cmds = 0;
                tr.window_pred_cmds = 0;
            }
        }

        sim.step_with_commands();
        if sim.current_tick <= t {
            break;
        }
    }

    let summaries = trackers
        .into_values()
        .map(|tr| tr.into_summary(last_tick))
        .collect();

    Ok(TraceFilmReport {
        film_path: cfg.film_path.clone(),
        map_name: rec.header.map_name,
        mesh_tag_id: rec.header.mesh_tag_id,
        game_type: rec.header.game_type,
        time_limit: rec.header.time_limit,
        seed: rec.header.seed,
        difficulty: cfg.difficulty,
        players,
        bot_net_ids,
        ticks_replayed,
        end_tick: last_tick,
        out_of_sync: sim.out_of_sync.len(),
        engine_stop: sim.engine_stop.as_ref().map(|s| format!("{s:?}")),
        summaries,
        rows,
    })
}

pub fn format_trace_report(report: &TraceFilmReport) -> String {
    let mut out = String::new();
    let mesh = String::from_utf8_lossy(&report.mesh_tag_id.0);
    let _ = writeln!(out, "=== Film Trace ===");
    let _ = writeln!(out, "Film:           {}", report.film_path.display());
    let _ = writeln!(out, "Map:            {} ({mesh})", report.map_name);
    let _ = writeln!(
        out,
        "Game type:      {} ({})",
        report.game_type,
        game_type_name(report.game_type)
    );
    let _ = writeln!(out, "Time limit:     {} ticks", report.time_limit);
    let _ = writeln!(out, "Seed:           {}", report.seed);
    let _ = writeln!(out, "Difficulty:     {}", report.difficulty.as_str());
    let _ = writeln!(
        out,
        "Ticks replayed: {} (end_tick={})",
        report.ticks_replayed, report.end_tick
    );
    let _ = writeln!(
        out,
        "Out of sync:    {}{}",
        report.out_of_sync,
        report
            .engine_stop
            .as_ref()
            .map_or_else(String::new, |s| format!(" (engine_stop: {s})"))
    );
    let _ = writeln!(out, "Bot net IDs:    {:?}", report.bot_net_ids);
    let _ = writeln!(out, "Players:");
    for p in &report.players {
        let tag = if p.is_bot { " [bot]" } else { "" };
        let _ = writeln!(
            out,
            "  net_id={:<2} idx={:<2} team={:<2} {}{tag}",
            p.net_id, p.player_index, p.team, p.name
        );
    }

    let _ = writeln!(out, "\n=== Per-Bot Summary ===");
    let _ = writeln!(
        out,
        "{:<6} {:<20} {:<18} {:>8} {:>9} {:>22} {:>16}  Posture Ticks",
        "NetID", "Name", "Doctrine", "RecCmds", "PredCmds", "MaxQuietGap", "Alive(Start->End)"
    );
    for s in &report.summaries {
        let gap_str = format!(
            "{} ({}..{})",
            s.max_quiet_gap.duration, s.max_quiet_gap.start_tick, s.max_quiet_gap.end_tick
        );
        let alive_str = match s.eliminated_tick {
            Some(et) => format!("{}->{} (elim@{et})", s.start_alive_units, s.end_alive_units),
            None => format!("{}->{}", s.start_alive_units, s.end_alive_units),
        };
        let postures: Vec<String> = s
            .posture_ticks
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        let _ = writeln!(
            out,
            "{:<6} {:<20} {:<18} {:>8} {:>9} {:>22} {:>16}  {}",
            s.net_id,
            s.name,
            s.doctrine.unwrap_or("-"),
            s.recorded_cmds,
            s.predicted_cmds,
            gap_str,
            alive_str,
            postures.join(" "),
        );
    }

    let _ = writeln!(out, "\n=== Chronological Trace ===");
    let _ = writeln!(
        out,
        "{:>6} {:>7} {:>3} {:>3} {:>6} {:>6} {:>5} {:>4} {:>4}  {:<17} Posture",
        "Tick", "Timer", "Bot", "EnT", "OurVal", "EnVal", "Alive", "Rec", "Pred", "Phase"
    );
    for r in &report.rows {
        let _ = writeln!(
            out,
            "{:>6} {:>7} {:>3} {:>3} {:>6} {:>6} {:>5} {:>4} {:>4}  {:<17} {}",
            r.tick,
            r.timer,
            r.bot_net_id,
            r.active_enemies,
            r.our_val,
            r.enemy_val,
            r.alive_units,
            r.rec_cmds,
            r.pred_cmds,
            r.phase.unwrap_or("-"),
            r.posture,
        );
    }
    out
}

pub fn extract_player_infos(
    players: &[Player],
    names: &[PlayerName],
    fallback_names: &[String],
) -> Vec<TracePlayerInfo> {
    let mut out = Vec::with_capacity(players.len());
    for (idx, pl) in players.iter().enumerate() {
        let Ok(net_id) = u8::try_from(pl.id) else {
            continue;
        };
        let name = names
            .get(idx)
            .map(decode_player_name)
            .filter(|n| !n.is_empty())
            .or_else(|| fallback_names.get(idx).cloned())
            .unwrap_or_else(|| format!("player-{net_id}"));
        let is_bot = name.starts_with(BOT_NAME_PREFIX);
        out.push(TracePlayerInfo {
            net_id,
            player_index: idx as i16,
            team: i16::from(pl.team),
            name,
            is_bot,
        });
    }
    out
}

pub fn detect_bot_net_ids(players: &[TracePlayerInfo]) -> Vec<u8> {
    let mut ids: Vec<u8> = players
        .iter()
        .filter(|p| p.is_bot)
        .map(|p| p.net_id)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

fn decode_player_name(raw: &PlayerName) -> String {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    mandrake_rec::mac_roman::decode(&raw[..end])
}

fn is_action_command(kind: CommandType) -> bool {
    !matches!(kind, CommandType::Sync | CommandType::Null)
}

fn command_net_id(sim: &Simulation, raw_player_index: u8) -> Option<u8> {
    if raw_player_index == 0xff {
        return None;
    }
    let w = &sim.engine;
    if w.formation_globals.gameplay_version > game_options::GAMEPLAY_1_8_4 {
        let id = i32::from(raw_player_index as i8);
        w.players
            .players
            .iter()
            .find(|p| p.id == id)
            .and_then(|p| u8::try_from(p.id).ok())
    } else {
        w.players
            .players
            .get(usize::from(raw_player_index))
            .and_then(|p| u8::try_from(p.id).ok())
    }
}

fn count_alive_units(sim: &Simulation, trackers: &BTreeMap<u8, BotTracker>) -> BTreeMap<u8, usize> {
    let view = Myth2WorldView::new(sim);
    let mut counts: BTreeMap<u8, usize> = trackers.keys().map(|&id| (id, 0)).collect();
    for slot in 0..view.unit_count() {
        let Some(u) = view.unit(slot) else {
            continue;
        };
        if !u.controllable {
            continue;
        }
        for (&net_id, tr) in trackers {
            if u.is_friendly_controllable(tr.player_index, tr.team)
                && let Some(c) = counts.get_mut(&net_id)
            {
                *c += 1;
            }
        }
    }
    counts
}

pub fn posture_variant_name(posture: &StrategicPosture) -> &'static str {
    match posture {
        StrategicPosture::Advance { .. } => "Advance",
        StrategicPosture::FlankAttack { .. } => "FlankAttack",
        StrategicPosture::PokeAndScreen { .. } => "PokeAndScreen",
        StrategicPosture::HoldHighGround { .. } => "HoldHighGround",
        StrategicPosture::ControlHill { .. } => "ControlHill",
        StrategicPosture::StageOutsideHill { .. } => "StageOutsideHill",
        StrategicPosture::CommitHill { .. } => "CommitHill",
        StrategicPosture::ControlTerritories { .. } => "ControlTerritories",
        StrategicPosture::RallyFlags { .. } => "RallyFlags",
        StrategicPosture::EscortStampede { .. } => "EscortStampede",
        StrategicPosture::HuntPrey { .. } => "HuntPrey",
        StrategicPosture::StealTheBacon { .. } => "StealTheBacon",
        StrategicPosture::CaptureBalls { .. } => "CaptureBalls",
        StrategicPosture::AssassinHunt { .. } => "AssassinHunt",
        StrategicPosture::CaptureTheFlag { .. } => "CaptureTheFlag",
        StrategicPosture::BallsOnParade { .. } => "BallsOnParade",
    }
}

pub fn format_posture_compact(posture: &StrategicPosture) -> String {
    match *posture {
        StrategicPosture::Advance { target_pos } => {
            format!("Advance(tgt={})", fmt_pos(target_pos))
        }
        StrategicPosture::FlankAttack {
            center_goal,
            flank_goal,
            threat_pos,
            ..
        } => format!(
            "FlankAttack(ctr={} flk={} thr={})",
            fmt_pos(center_goal),
            fmt_pos(flank_goal),
            fmt_pos(threat_pos)
        ),
        StrategicPosture::PokeAndScreen {
            perch_pos,
            screen_pos,
            threat_pos,
        } => format!(
            "PokeAndScreen(perch={} scr={} thr={})",
            fmt_pos(perch_pos),
            fmt_pos(screen_pos),
            fmt_pos(threat_pos)
        ),
        StrategicPosture::HoldHighGround {
            anchor_pos,
            threat_pos,
        } => format!(
            "HoldHighGround(anc={} thr={})",
            fmt_pos(anchor_pos),
            fmt_pos(threat_pos)
        ),
        StrategicPosture::ControlHill {
            hill_pos,
            capture_radius,
            threat_pos,
        } => format!(
            "ControlHill(hill={} r={capture_radius} thr={})",
            fmt_pos(hill_pos),
            fmt_pos(threat_pos)
        ),
        StrategicPosture::StageOutsideHill {
            hill_pos,
            stage_pos,
            capture_radius,
        } => format!(
            "StageOutsideHill(hill={} stg={} r={capture_radius})",
            fmt_pos(hill_pos),
            fmt_pos(stage_pos)
        ),
        StrategicPosture::CommitHill {
            hill_pos,
            capture_radius,
            threat_pos,
        } => format!(
            "CommitHill(hill={} r={capture_radius} thr={})",
            fmt_pos(hill_pos),
            fmt_pos(threat_pos)
        ),
        StrategicPosture::ControlTerritories {
            primary_flag,
            defending_majority,
            threat_pos,
            ..
        } => format!(
            "ControlTerritories(p={} def={defending_majority} thr={})",
            fmt_pos(primary_flag),
            fmt_pos(threat_pos)
        ),
        StrategicPosture::RallyFlags {
            primary_flag,
            screen_pos,
            threat_pos,
            ..
        } => format!(
            "RallyFlags(p={} scr={} thr={})",
            fmt_pos(primary_flag),
            fmt_pos(screen_pos),
            fmt_pos(threat_pos)
        ),
        StrategicPosture::EscortStampede {
            goal_flag,
            escort_pos,
            threat_pos,
            ..
        } => format!(
            "EscortStampede(goal={} esc={} thr={})",
            fmt_pos(goal_flag),
            fmt_pos(escort_pos),
            fmt_pos(threat_pos)
        ),
        StrategicPosture::HuntPrey {
            prey_pos,
            threat_pos,
        } => format!(
            "HuntPrey(prey={} thr={})",
            fmt_pos(prey_pos),
            fmt_pos(threat_pos)
        ),
        StrategicPosture::StealTheBacon {
            ball_pos,
            holder_team,
            we_hold,
            endgame,
            threat_pos,
            ..
        } => format!(
            "StealTheBacon(ball={} hold={holder_team} ours={we_hold} end={endgame} thr={})",
            fmt_pos(ball_pos),
            fmt_pos(threat_pos)
        ),
        StrategicPosture::CaptureBalls {
            goal_center,
            defend_pos,
            threat_pos,
            ..
        } => format!(
            "CaptureBalls(goal={} def={} thr={})",
            fmt_pos(goal_center),
            fmt_pos(defend_pos),
            fmt_pos(threat_pos)
        ),
        StrategicPosture::AssassinHunt {
            enemy_vip_pos,
            vip_safe_pos,
            threat_pos,
        } => format!(
            "AssassinHunt(vip={} safe={} thr={})",
            fmt_pos(enemy_vip_pos),
            fmt_pos(vip_safe_pos),
            fmt_pos(threat_pos)
        ),
        StrategicPosture::CaptureTheFlag {
            home_under_threat,
            defense_pos,
            threat_pos,
            ..
        } => format!(
            "CaptureTheFlag(threat={home_under_threat} def={} thr={})",
            fmt_pos(defense_pos),
            fmt_pos(threat_pos)
        ),
        StrategicPosture::BallsOnParade {
            home_center,
            home_under_threat,
            defense_pos,
            threat_pos,
            ..
        } => format!(
            "BallsOnParade(home={} threat={home_under_threat} def={} thr={})",
            fmt_pos(home_center),
            fmt_pos(defense_pos),
            fmt_pos(threat_pos)
        ),
    }
}

fn fmt_pos(p: (i32, i32)) -> String {
    format!("({},{})", p.0, p.1)
}

pub fn game_type_name(game_type: i16) -> &'static str {
    match game_type {
        GAME_TYPE_BODY_COUNT => "Body Count",
        GAME_TYPE_STEAL_THE_BACON => "Steal the Bacon",
        GAME_TYPE_LAST_MAN_ON_THE_HILL => "Last Man on the Hill",
        GAME_TYPE_SCAVENGER_HUNT => "Scavenger Hunt",
        GAME_TYPE_FLAG_RALLY => "Flag Rally",
        GAME_TYPE_CAPTURE_THE_FLAG => "Capture the Flag",
        GAME_TYPE_BALLS_ON_PARADE => "Balls on Parade",
        GAME_TYPE_TERRITORIES => "Territories",
        GAME_TYPE_CAPTURES => "Captures",
        GAME_TYPE_KING_OF_THE_HILL => "King of the Hill",
        GAME_TYPE_STAMPEDE => "Stampede",
        GAME_TYPE_ASSASSIN => "Assassin",
        GAME_TYPE_HUNTING => "Hunting",
        13 => "Solo/Coop",
        _ => "Unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_sim::players::player_name;

    #[test]
    fn quiet_gap_tracker_finds_interior_and_trailing_gaps() {
        let mut tracker = QuietGapTracker::new(0);
        tracker.record_command(120);
        tracker.record_command(600);
        tracker.record_command(650);
        let gap = tracker.finish(1000);
        assert_eq!(
            gap,
            QuietGap {
                duration: 480,
                start_tick: 120,
                end_tick: 600,
            }
        );

        let trailing = tracker.finish(1500);
        assert_eq!(
            trailing,
            QuietGap {
                duration: 850,
                start_tick: 650,
                end_tick: 1500,
            }
        );
    }

    #[test]
    fn detect_bots_matches_prefix_and_sorts_net_ids() {
        let players = vec![
            Player {
                flags: 0,
                field_09: 0,
                team: 0,
                field_0b: 0,
                id: 5,
            },
            Player {
                flags: 0,
                field_09: 0,
                team: 1,
                field_0b: 0,
                id: 2,
            },
            Player {
                flags: 0,
                field_09: 0,
                team: 2,
                field_0b: 0,
                id: 7,
            },
        ];
        let names = vec![
            player_name(b"[Bot] Mauriac"),
            player_name(b"HumanPlayer"),
            player_name(b"[Bot] Rabican"),
        ];
        let infos = extract_player_infos(&players, &names, &[]);
        assert_eq!(detect_bot_net_ids(&infos), vec![5, 7]);
        assert!(!infos[1].is_bot);
        assert_eq!(infos[0].name, "[Bot] Mauriac");
    }

    #[test]
    fn format_posture_compact_renders_key_coords() {
        let p = StrategicPosture::StageOutsideHill {
            hill_pos: (10240, 20480),
            stage_pos: (8192, 18432),
            capture_radius: 2560,
        };
        assert_eq!(posture_variant_name(&p), "StageOutsideHill");
        assert_eq!(
            format_posture_compact(&p),
            "StageOutsideHill(hill=(10240,20480) stg=(8192,18432) r=2560)"
        );
    }
}
