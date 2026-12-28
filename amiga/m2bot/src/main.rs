//! Plays solo missions without a screen, through the commands a player gives, to find crashes,
//! stops and games that never end; each game's film can then be replayed on the V4.
//!
//!     m2bot DATA_DIR [--map MESH[,MESH...]] [--seeds N] [--first-seed S] [--difficulty N]
//!           [--ticks MAX] [--out DIR] [--plan FILE]
//!
//!     m2bot DATA_DIR --actions MESH
//!
//! The second form lists a map's script: each action with its parameters, to see what ends it.
//! Some maps have a plan (`plan`); `--plan` tries another. Without `--map`, every map. Each game runs in a process of its own (`--one`), so a crash or a
//! hang costs only that game. In DIR: `MESH-SEED.m2rec` (the film), `.end` (the state it must
//! replay to, as `m2replay` prints it), `.log`, and `results.tsv` for all of them.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use m2bot::{plan, player};
use mandrake_common::FourCC;
use mandrake_rec::writer::{NewGameData, Recorder, SoloNewGame};
use mandrake_sim::Simulation;

/// A game that takes longer than this is reported as hung and ended.
const TIMEOUT: Duration = Duration::from_secs(600);

struct Opts {
    data: PathBuf,
    maps: Vec<String>,
    seeds: u32,
    first_seed: u32,
    difficulty: i16,
    ticks: u32,
    out: PathBuf,
    one: bool,
    actions: Option<String>,
    plan: Option<PathBuf>,
}

fn parse_args() -> Result<Opts, String> {
    let mut o = Opts {
        data: PathBuf::new(),
        maps: Vec::new(),
        seeds: 1,
        first_seed: 1,
        difficulty: 0,
        // Twenty minutes.
        ticks: 36_000,
        out: "m2bot-out".into(),
        one: false,
        actions: None,
        plan: None,
    };
    let mut args = std::env::args().skip(1);
    let mut data = None;
    while let Some(a) = args.next() {
        let mut val = || args.next().ok_or(format!("{a} needs a value"));
        let number = |v: String| v.parse::<u32>().map_err(|e| format!("{v}: {e}"));
        match a.as_str() {
            "--map" => o.maps = val()?.split(',').map(str::to_string).collect(),
            "--seeds" => o.seeds = number(val()?)?,
            "--first-seed" => o.first_seed = number(val()?)?,
            "--difficulty" => o.difficulty = number(val()?)? as i16,
            "--ticks" => o.ticks = number(val()?)?,
            "--out" => o.out = val()?.into(),
            "--one" => o.one = true,
            "--plan" => o.plan = Some(val()?.into()),
            "--actions" => o.actions = Some(val()?),
            _ if data.is_none() => data = Some(a),
            _ => return Err(format!("unknown argument {a}")),
        }
    }
    o.data = data
        .ok_or("usage: m2bot DATA_DIR [--map MESH,...] [--seeds N] [--out DIR]")?
        .into();
    Ok(o)
}

fn mesh_id(name: &str) -> Result<FourCC, String> {
    <[u8; 4]>::try_from(name.as_bytes())
        .or_else(|_| {
            let mut id = [b' '; 4];
            let n = name.len();
            (n < 4).then(|| id[..n].copy_from_slice(name.as_bytes()));
            if n < 4 { Ok(id) } else { Err(()) }
        })
        .map(FourCC::new)
        .map_err(|()| format!("not a map's id: {name}"))
}

/// What two runs of a game must agree on.
fn state(sim: &Simulation) -> String {
    format!(
        "next_tick={} rng={} checksum={} end={:?} stop={:?}",
        sim.current_tick,
        sim.rng.state,
        sim.state_checksum,
        sim.game_end(),
        sim.engine_stop.as_ref().map(ToString::to_string),
    )
}

/// Lists the script of the map `name`.
fn list_actions(o: &Opts, name: &str) -> Result<(), String> {
    let sim =
        m2replay::load_solo(&o.data, mesh_id(name)?, o.difficulty, 1, Default::default())?.sim;
    let own = player::own_units(&sim);
    // The terrain types some unit of the player's cannot walk on.
    let blocked = own.iter().fold(0u16, |mask, &id| {
        let mover = sim.units.get(&id).and_then(|u| u.engine.as_ref());
        mask | mover.map_or(0, |m| m.definition.impassable)
    });
    println!("blocked terrain {blocked:#06x}");
    // The ground, a character a cell: its terrain type (0-f), or `#` where they cannot walk.
    let cells = &sim.engine.cells;
    for y in 0..cells.height {
        let row: String = (0..cells.width)
            .map(|x| {
                let (a, b) = mandrake_sim::passability::cell_terrain_types(cells.cell_flags(x, y));
                if (blocked >> a | blocked >> b) & 1 != 0 {
                    return '#';
                }
                char::from_digit(b as u32, 16).unwrap_or('#')
            })
            .collect();
        println!("ground {:6} {row}", y << 9);
    }
    for m in &sim.engine.monsters {
        let Some(id) = m.unit_key() else { continue };
        let kind = &sim.engine.monster_definitions[m.definition];
        println!(
            "unit {id} {} team {} at {},{}{}{}",
            kind.tag,
            m.team,
            m.position.0,
            m.position.1,
            if own.contains(&id) { " OWN" } else { "" },
            if m.flags & 0x4000_0000 != 0 {
                " away"
            } else {
                ""
            },
        );
    }
    let actions = sim.engine.map_actions.as_ref().ok_or("no actions")?;
    for a in &actions.actions {
        let mut line = format!("{} {} time {}", a.identifier, a.tag_name(), a.time);
        for p in &a.parameters {
            let values: Vec<String> = p.values.iter().take(12).map(i32::to_string).collect();
            line += &format!(" {}={}", p.name, values.join(","));
        }
        println!("{line}");
    }
    Ok(())
}

fn over(sim: &Simulation) -> bool {
    sim.ticks_stopped() || sim.engine_stop.is_some() || sim.game_end().is_some()
}

/// Plays one game to its end (or `ticks`), writes its film, and replays that. The last line
/// printed is the game's row of the results.
fn play_one(o: &Opts) -> Result<(), String> {
    let name = &o.maps[0];
    let (mesh, seed) = (mesh_id(name)?, o.first_seed);
    let game = m2replay::load_solo(&o.data, mesh, o.difficulty, seed, Default::default())?;
    let mut sim = game.sim;
    let recorder = Recorder::new(
        NewGameData::solo(&SoloNewGame {
            mesh,
            difficulty: o.difficulty,
            seed: sim.sync_snapshot.0,
            options: sim.game_option_flags(),
            plugins: Vec::new(),
        }),
        &sim.carried_initializers,
    );
    sim.recorded_commands = Some(Vec::new());
    sim.recording_ended = false;
    let steps = match &o.plan {
        Some(p) => std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?,
        None => plan::of(name).to_string(),
    };
    let mut bot = player::Player::new(seed, plan::parse(&steps)?);
    let started = Instant::now();
    let start = player::census(&sim);
    let mut worst = (0, Duration::ZERO);
    while !over(&sim) && sim.current_tick < o.ticks {
        for order in bot.think(&sim) {
            order.give(&mut sim);
        }
        let t = Instant::now();
        m2replay::step(&mut sim);
        let t = t.elapsed();
        if t > worst.1 {
            worst = (sim.current_tick, t);
        }
        if sim.current_tick.is_multiple_of(900) {
            let (own, foes) = player::census(&sim);
            println!(
                "tick {}: {own} own around {:?}, {foes} enemies, {} orders",
                sim.current_tick,
                player::middle(&sim),
                bot.orders
            );
        }
    }
    let played = state(&sim);
    for id in player::own_units(&sim) {
        println!("left: {}", player::describe(&sim, id));
    }
    let (own, foes) = player::census(&sim);
    let outcome = match (&sim.engine_stop, sim.game_end()) {
        (Some(_), _) => "STOPPED".to_string(),
        (None, Some(e)) => format!("ended:{}", e.code),
        (None, None) if sim.current_tick >= o.ticks => "timeup".into(),
        (None, None) => "halted".into(),
    };
    println!("{played}");

    let mut recorder = recorder;
    for c in sim.recorded_commands.as_deref().unwrap_or_default() {
        recorder.record_packet(c);
    }
    let film = recorder.finish(sim.current_tick);
    let stem = o
        .out
        .join(format!("{}-{seed}", name.replace(['\'', ' '], "_")));
    let write = |ext: &str, data: &[u8]| {
        let p = stem.with_extension(ext);
        std::fs::write(&p, data).map_err(|e| format!("{}: {e}", p.display()))
    };
    write("m2rec", &film)?;
    write("end", format!("{played}\n").as_bytes())?;
    let ticks = sim.current_tick;
    let ms = started.elapsed().as_millis();
    drop(sim);

    // The film must replay to the same state.
    let mut replay = m2replay::load(&o.data, &film)?.sim;
    while replay.current_tick < ticks && !replay.ticks_stopped() && replay.engine_stop.is_none() {
        m2replay::step(&mut replay);
    }
    let again = state(&replay);
    let (a, b) = (rng_part(&played), rng_part(&again));
    let film = if a == b { "same" } else { "DIFFERS" };
    if a != b {
        println!("the film replays to {again}");
    }
    println!(
        "ROW\t{name}\t{seed}\t{outcome}\t{ticks}\t{}/{}\t{}/{}\t{}\t{film}\t{ms}\t{}@{}",
        own,
        start.0,
        foes,
        start.1,
        bot.orders,
        worst.1.as_micros(),
        worst.0,
    );
    Ok(())
}

/// The tick and the random generator: a film has no local player, so its end can be told
/// differently.
fn rng_part(state: &str) -> &str {
    state.split(" end=").next().unwrap_or(state)
}

const HEADER: &str = "map\tseed\toutcome\tticks\town\tenemies\torders\tfilm\tms\tworst_us";

/// Runs one game in its own process; its row.
fn run_child(o: &Opts, name: &str, seed: u32) -> Result<String, String> {
    let log = o
        .out
        .join(format!("{}-{seed}.log", name.replace(['\'', ' '], "_")));
    let file = std::fs::File::create(&log).map_err(|e| format!("{}: {e}", log.display()))?;
    let err = file.try_clone().map_err(|e| e.to_string())?;
    let mut child = Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
        .arg(&o.data)
        .args(["--one", "--map", name, "--first-seed", &seed.to_string()])
        .args([
            "--difficulty",
            &o.difficulty.to_string(),
            "--ticks",
            &o.ticks.to_string(),
        ])
        .arg("--out")
        .arg(&o.out)
        .args(
            o.plan
                .iter()
                .flat_map(|p| ["--plan".as_ref(), p.as_os_str()]),
        )
        .stdout(Stdio::from(file))
        .stderr(Stdio::from(err))
        .spawn()
        .map_err(|e| e.to_string())?;
    let started = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break Some(s);
        }
        if started.elapsed() > TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    if let Some(row) = text.lines().rev().find_map(|l| l.strip_prefix("ROW\t")) {
        return Ok(row.to_string());
    }
    let last = text.lines().last().unwrap_or("").replace('\t', " ");
    let what = match status {
        None => "HUNG",
        Some(s) if s.code() == Some(1) => "ERROR",
        Some(_) => "CRASHED",
    };
    Ok(format!("{name}\t{seed}\t{what}\t{last}"))
}

fn run_all(o: &Opts) -> Result<(), String> {
    let maps = if o.maps.is_empty() {
        m2replay::maps(Path::new(&o.data))
            .into_iter()
            .map(|(id, _)| id.to_string())
            .collect()
    } else {
        o.maps.clone()
    };
    std::fs::create_dir_all(&o.out).map_err(|e| format!("{}: {e}", o.out.display()))?;
    let path = o.out.join("results.tsv");
    let mut results =
        std::fs::File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut line = |l: &str| {
        println!("{l}");
        writeln!(results, "{l}").map_err(|e| e.to_string())
    };
    line(HEADER)?;
    for name in &maps {
        for seed in o.first_seed..o.first_seed + o.seeds {
            line(&run_child(o, name.trim(), seed)?)?;
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let run = parse_args().and_then(|o| match &o.actions {
        Some(map) => list_actions(&o, map),
        None if o.one => play_one(&o),
        None => run_all(&o),
    });
    match run {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("m2bot: {e}");
            ExitCode::FAILURE
        }
    }
}
