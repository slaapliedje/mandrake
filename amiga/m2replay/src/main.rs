//! Headless film replay with only the simulation crates, for checking the Apollo V4 build against
//! the PC. It sets the game up the way `mandrake-client --replay --headless` does (startup.rs,
//! scenery.rs `client_game_on`, film_report.rs) and prints the same end-of-film state line, so
//! the output can be compared with the client's `.end` file or with this tool's PC build.
//!
//! m2replay DATA_DIR FILM [--draws FILE] [--every N] [--ticks N]
//!   DATA_DIR  the Myth II 1.8.5 folder (holding tags/ and plugins/); on AmigaOS a directory,
//!             not a bare volume ("Work:myth2", not "Work:")
//!   --draws   write the random-draw log (`tick site seed` per draw), as --film-report does
//!   --every   print `tick checksum rng` every N ticks, to find where two builds part
//!   --ticks   stop after N ticks even if the film has not ended

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use mandrake_common::{FourCC, NativeVfs};
use mandrake_rec::Recording;
use mandrake_sim::engine_rng::{DRAW_LOG, GameParameters};
use mandrake_sim::{MapSource, SetupRole, Simulation};
use mandrake_tag::{MeshTag, TagArchive, engine_tag_files};

struct Opts {
    data: String,
    film: String,
    draws: Option<String>,
    every: u32,
    ticks: Option<u32>,
}

fn parse_args() -> Result<Opts, String> {
    let mut args = std::env::args().skip(1);
    let mut pos = Vec::new();
    let (mut draws, mut every, mut ticks) = (None, 0, None);
    while let Some(a) = args.next() {
        let mut val = |name: &str| args.next().ok_or(format!("{name} needs a value"));
        match a.as_str() {
            "--draws" => draws = Some(val("--draws")?),
            "--every" => {
                every = val("--every")?
                    .parse()
                    .map_err(|e| format!("--every: {e}"))?
            }
            "--ticks" => {
                ticks = Some(
                    val("--ticks")?
                        .parse()
                        .map_err(|e| format!("--ticks: {e}"))?,
                )
            }
            _ => pos.push(a),
        }
    }
    let [data, film]: [String; 2] = pos
        .try_into()
        .map_err(|_| "usage: m2replay DATA_DIR FILM [--draws FILE] [--every N] [--ticks N]")?;
    Ok(Opts {
        data,
        film,
        draws,
        every,
        ticks,
    })
}

/// film_report.rs `state_line`, unchanged, so the two outputs compare line for line.
fn state_line(sim: &Simulation, draws: u64) -> String {
    let end = sim.game_end();
    let game = Some(&sim.engine.game);
    format!(
        "end_tick={:?} winner={:?} code={:?} state={:?} timer={:?} flags={:#x} report_open={:?} \
         next_tick={} rng={} checksum={} draws={draws} stop={:?}\n",
        end.map(|e| e.tick),
        end.map(|e| e.winner),
        end.map(|e| e.code),
        game.map(|g| g.state),
        game.map(|g| g.timer),
        game.map_or(0, |g| g.flags),
        game.map(|g| g.carnage_report_open),
        sim.current_tick,
        sim.rng.state,
        sim.state_checksum,
        sim.engine_stop.as_ref().map(ToString::to_string),
    )
}

struct DrawLog {
    out: Option<BufWriter<File>>,
    count: u64,
}

impl DrawLog {
    fn flush(&mut self, tick: i64) -> std::io::Result<()> {
        let lines = DRAW_LOG.with(|l| l.borrow_mut().as_mut().map(std::mem::take));
        for (site, seed) in lines.unwrap_or_default() {
            self.count += 1;
            if let Some(out) = &mut self.out {
                writeln!(out, "{tick} {site:#x} {seed:#x}")?;
            }
        }
        Ok(())
    }
}

fn run(o: Opts) -> Result<(), String> {
    let data = Path::new(&o.data);
    let film = std::fs::read(&o.film).map_err(|e| format!("{}: {e}", o.film))?;
    let rec = Recording::from_bytes(&film).map_err(|e| format!("{}: {e}", o.film))?;
    if rec.header.is_saved_game() {
        return Err("a saved game, not a film".into());
    }
    let plugins: Vec<&str> = rec
        .header
        .active_plugins
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    println!(
        "film: {} ticks recorded, plugins {plugins:?}",
        rec.tick_commands.len()
    );

    let files = engine_tag_files(data, &plugins);
    if !files.complete() {
        println!(
            "warning: not the engine's tag set (missing patches {:?}, plugins {:?})",
            files.missing_patches, files.missing_plugins
        );
    }
    let vfs = NativeVfs::default_cwd();
    let open = |p: &Path| TagArchive::open(&vfs, &p.to_string_lossy()).ok();
    let archives: Vec<TagArchive> = files.paths.iter().filter_map(|p| open(p)).collect();
    println!(
        "{} of {} tag files opened",
        archives.len(),
        files.paths.len()
    );
    let tags = |g: [u8; 4], id: FourCC| {
        archives.iter().rev().find_map(|a| {
            a.find_tag_by_id(FourCC::new(g), id)
                .and_then(|e| a.get_tag_data(e).ok())
        })
    };

    let mesh_data =
        tags(*b"mesh", rec.header.mesh_tag_id).ok_or("the film's mesh tag is missing")?;
    let mesh = MeshTag::from_bytes(&mesh_data).map_err(|e| format!("mesh: {e}"))?;
    let params = GameParameters::from_film(&film).unwrap_or(GameParameters::COMMAND_LINE);

    let mut log = DrawLog {
        out: match &o.draws {
            Some(p) => Some(BufWriter::new(
                File::create(p).map_err(|e| format!("{p}: {e}"))?,
            )),
            None => None,
        },
        count: 0,
    };
    DRAW_LOG.with(|l| *l.borrow_mut() = Some(Vec::new()));

    let t0 = Instant::now();
    let mut sim = Simulation::from_film(&film).map_err(|e| format!("film setup: {e}"))?;
    let map = MapSource {
        mesh_data: &mesh_data,
        mesh: &mesh,
        tags: &tags,
        params,
    };
    let role = SetupRole::Game { live: false };
    sim.load_map(&map, role)
        .map_err(|e| format!("map load: {e:?}"))?;
    let monsters = sim.engine.monsters.clone();
    sim.populate_map(&map, role, Some(&monsters));

    // Combat definitions come from the two installs with every plugin over them (startup.rs).
    let foundation = data.join("tags");
    let overrides = || -> Vec<TagArchive> {
        files
            .paths
            .iter()
            .filter(|p| !p.starts_with(&foundation))
            .filter_map(|p| open(p))
            .collect()
    };
    let install = |name: &str| open(&foundation.join(name)).map(|a| a.with_overrides(overrides()));
    let large = install("large install").ok_or("tags/large install missing")?;
    let small = install("small install").ok_or("tags/small install missing")?;
    sim.load_combat_definitions(&[&large, &small]);
    let setup_ms = t0.elapsed().as_millis();
    println!("setup {setup_ms} ms, {} units", sim.units.len());

    let t1 = Instant::now();
    let mut stopped = false;
    let mut worst = (0u32, 0u128);
    let mut over_budget = 0u32;
    while o.ticks.is_none_or(|n| sim.current_tick < n) {
        if sim.ticks_stopped() || sim.engine_stop.is_some() {
            stopped = true;
            break;
        }
        log.flush(-1).map_err(|e| e.to_string())?;
        let t = sim.current_tick;
        let ts = Instant::now();
        sim.step();
        let us = ts.elapsed().as_micros();
        if us > worst.1 {
            worst = (t, us);
        }
        if us > 33_333 {
            over_budget += 1;
        }
        log.flush(t.into()).map_err(|e| e.to_string())?;
        if let Some(actions) = &mut sim.engine.map_actions {
            actions.camera_actions.clear();
        }
        sim.drain_combat_events();
        if o.every > 0 && t % o.every == 0 {
            println!(
                "tick {t} checksum {} rng {}",
                sim.state_checksum, sim.rng.state
            );
        }
    }
    let ms = t1.elapsed().as_millis().max(1);
    if let Some(out) = &mut log.out {
        out.flush().map_err(|e| e.to_string())?;
    }
    let ticks = sim.current_tick.max(1) as u128;
    println!(
        "{} ticks in {ms} ms: {:.2} ms per tick ({}x real time at 30 ticks/s)",
        sim.current_tick,
        ms as f64 / ticks as f64,
        (ticks * 1000 / 30) / ms
    );
    println!(
        "worst tick {} took {:.2} ms; {over_budget} ticks over 33.3 ms",
        worst.0,
        worst.1 as f64 / 1000.0
    );
    print!(
        "{}{}",
        if stopped { "stopped " } else { "running " },
        state_line(&sim, log.count)
    );
    Ok(())
}

fn main() -> ExitCode {
    match parse_args().and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("m2replay: {e}");
            ExitCode::FAILURE
        }
    }
}
