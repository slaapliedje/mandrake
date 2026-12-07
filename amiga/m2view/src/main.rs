//! Replays a film on a V4 screen: the simulation at 30 ticks a second and the landscape drawn by
//! m2soft's Maggie path, with the camera following the recording player's units. Elsewhere than
//! the 68k there is no screen: it draws the same frames off screen and writes the last one.
//!
//! m2view DATA_DIR FILM [--seconds N] [--size WxH] [--shot OUT.ppm] [--team N]
//!   --seconds  stop after N seconds (default: at the film's end, or Esc / F10 / RAM:m2quit)
//!   --shot     where a screenshot goes (RAM:m2shot asks for one; one is always written at
//!              the end); default m2view.ppm
//!   --team     the team whose units the camera follows (default 0, the film's player's)

use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use m2soft::Landscape;
use m2soft::fast::{FastLandscape, Frame16, Scratch, draw_landscape_fast};
use m2soft::maggie::{MaggieLandscape, MaggieSpans};
use mandrake_view::camera::Camera;

const TICK: Duration = Duration::from_nanos(1_000_000_000 / 30);
/// Ticks stepped at most per drawn frame: past that the film runs slower than real time.
const MAX_CATCH_UP: u32 = 4;

struct Opts {
    data: String,
    film: String,
    seconds: Option<f32>,
    size: (u32, u32),
    shot: String,
    team: Option<u8>,
}

fn parse_args() -> Result<Opts, String> {
    let mut args = std::env::args().skip(1);
    let mut pos = Vec::new();
    let mut o = Opts {
        data: String::new(),
        film: String::new(),
        seconds: None,
        size: (640, 480),
        shot: "m2view.ppm".into(),
        team: None,
    };
    while let Some(a) = args.next() {
        let mut val = |name: &str| args.next().ok_or(format!("{name} needs a value"));
        match a.as_str() {
            "--seconds" => o.seconds = Some(val("--seconds")?.parse().map_err(|_| "--seconds")?),
            "--size" => {
                let s = val("--size")?;
                let (w, h) = s.split_once('x').ok_or("--size needs WxH")?;
                o.size = (
                    w.parse().map_err(|_| "--size")?,
                    h.parse().map_err(|_| "--size")?,
                );
            }
            "--shot" => o.shot = val("--shot")?,
            "--team" => o.team = Some(val("--team")?.parse().map_err(|_| "--team")?),
            _ => pos.push(a),
        }
    }
    let [data, film]: [String; 2] = pos.try_into().map_err(
        |_| "usage: m2view DATA_DIR FILM [--seconds N] [--size WxH] [--shot OUT.ppm] [--team N]",
    )?;
    o.data = data;
    o.film = film;
    Ok(o)
}

/// The display: a SAGA screen on the 68k, nothing elsewhere.
#[cfg(target_arch = "m68k")]
mod screen {
    unsafe extern "C" {
        fn v4_screen_open(w: i32, h: i32, mode: u32) -> i32;
        fn v4_screen_back() -> *mut u16;
        fn v4_screen_show();
        fn v4_screen_poll() -> u32;
        fn v4_screen_close();
    }

    pub struct Screen {
        len: usize,
    }

    impl Screen {
        pub fn open(w: u32, h: u32) -> Result<Self, String> {
            // SAFETY: plain calls into v4screen.c; it keeps its own state.
            match unsafe { v4_screen_open(w as i32, h as i32, 0) } {
                0 => Ok(Self {
                    len: (w * h) as usize,
                }),
                e => Err(format!("no {w}x{h} 16-bit screen (step {e})")),
            }
        }

        pub fn present(&mut self, pixels: &[u16]) {
            assert_eq!(pixels.len(), self.len);
            // SAFETY: the back buffer holds w * h pixels and is not being shown.
            unsafe {
                core::ptr::copy_nonoverlapping(pixels.as_ptr(), v4_screen_back(), self.len);
                v4_screen_show();
            }
        }

        /// Bit 0: quit; bit 1: screenshot.
        pub fn poll(&mut self) -> u32 {
            // SAFETY: as in `open`.
            unsafe { v4_screen_poll() }
        }
    }

    impl Drop for Screen {
        fn drop(&mut self) {
            // SAFETY: as in `open`; it restores the system's display.
            unsafe { v4_screen_close() }
        }
    }
}

#[cfg(not(target_arch = "m68k"))]
mod screen {
    pub struct Screen;

    impl Screen {
        pub fn open(_w: u32, _h: u32) -> Result<Self, String> {
            Ok(Self)
        }
        pub fn present(&mut self, _pixels: &[u16]) {}
        pub fn poll(&mut self) -> u32 {
            0
        }
    }

    // As the 68k's, so that closing the screen reads the same in `run`.
    impl Drop for Screen {
        fn drop(&mut self) {}
    }
}

/// Where the camera looks: the middle of the followed team's units, eased towards.
struct Follow {
    team: u8,
    target: Option<[f32; 3]>,
}

impl Follow {
    fn update(&mut self, sim: &m2replay::Simulation) {
        let (mut sum, mut n) = ([0.0f32; 3], 0u32);
        for u in sim.units.values().filter(|u| u.team == self.team) {
            sum[0] += u.position.x.to_f32();
            sum[1] += u.position.y.to_f32();
            sum[2] += u.position.z.to_f32();
            n += 1;
        }
        if n == 0 {
            return;
        }
        let aim = sum.map(|s| s / n as f32);
        self.target = Some(match self.target {
            None => aim,
            Some(t) => [0, 1, 2].map(|i| t[i] + (aim[i] - t[i]) * 0.08),
        });
    }
}

fn run(o: Opts) -> Result<(), String> {
    let film = std::fs::read(&o.film).map_err(|e| format!("{}: {e}", o.film))?;
    let mut game = m2replay::load(Path::new(&o.data), &film)?;
    let tex = game
        .tag(*b".256", game.mesh.landscape_tag)
        .ok_or("the landscape texture is missing")?;
    let t0 = Instant::now();
    let land = Landscape::from_tags(&game.mesh_data, &game.mesh, &tex)?;
    let (cols, rows) = (game.mesh.cell_width.into(), game.mesh.cell_height.into());
    let fast = FastLandscape::new(&land, cols, rows);
    let mag_land = MaggieLandscape::new(&land, cols, rows, fast.tris());
    let mag = MaggieSpans { land: &mag_land };
    // Team 0 is the recording player's, as the client's LOCAL_PLAYER_TEAM.
    let team = o.team.unwrap_or(0);
    println!(
        "setup {} ms, landscape {} ms; {} units, following team {team}",
        game.setup_ms,
        t0.elapsed().as_millis(),
        game.sim.units.len()
    );

    let (w, h) = o.size;
    let mut frame = Frame16::new(w, h);
    let mut scratch = Scratch::default();
    let mut follow = Follow { team, target: None };
    let mut cam = Camera::from_myth_observer([0.0; 3], 0.0, 0.0, 0.0);
    cam.distance = 24.0;
    cam.yaw = 2.2;
    cam.pitch = 0.75;
    let aspect = w as f32 / h as f32;

    let mut screen = Screen::open(w, h)?;
    let start = Instant::now();
    let (mut frames, mut late_ticks) = (0u32, 0u32);
    let (mut sim_time, mut draw_time, mut show_time) =
        (Duration::ZERO, Duration::ZERO, Duration::ZERO);
    let mut window = (Instant::now(), 0u32);
    let mut ended = false;
    let mut played = Duration::ZERO;
    loop {
        let input = screen.poll();
        if input & 1 != 0
            || o.seconds
                .is_some_and(|s| start.elapsed().as_secs_f32() >= s)
        {
            break;
        }
        // The sim: the ticks that are due, up to MAX_CATCH_UP; past that, the film slows down.
        let ts = Instant::now();
        let mut stepped = 0;
        while !ended && played + TICK <= start.elapsed() {
            if stepped == MAX_CATCH_UP {
                late_ticks += 1;
                played = start.elapsed();
                break;
            }
            if game.sim.ticks_stopped() || game.sim.engine_stop.is_some() {
                ended = true;
                println!("film ended at tick {}", game.sim.current_tick);
                break;
            }
            m2replay::step(&mut game.sim);
            played += TICK;
            stepped += 1;
        }
        sim_time += ts.elapsed();

        follow.update(&game.sim);
        if let Some(t) = follow.target {
            cam.target = t;
        }
        let td = Instant::now();
        frame.clear();
        let vp = cam.view_proj_matrix(aspect);
        draw_landscape_fast(&land, &fast, &vp, &mut scratch, &mut frame, Some(&mag));
        draw_time += td.elapsed();
        let tp = Instant::now();
        screen.present(frame.pixels());
        show_time += tp.elapsed();
        frames += 1;
        if input & 2 != 0 {
            write_shot(&o.shot, &frame)?;
        }
        if window.0.elapsed() >= Duration::from_secs(5) {
            let f = frames - window.1;
            println!(
                "tick {}: {:.1} fps",
                game.sim.current_tick,
                f64::from(f) / window.0.elapsed().as_secs_f64()
            );
            window = (Instant::now(), frames);
        }
    }
    drop(screen);
    if !frame.guards_ok() {
        return Err("the frame's guard words were overwritten".into());
    }
    let secs = start.elapsed().as_secs_f64();
    let per = |d: Duration| d.as_secs_f64() * 1000.0 / f64::from(frames.max(1));
    println!(
        "{frames} frames in {secs:.1} s: {:.1} fps; per frame sim {:.1} ms, draw {:.1} ms, show {:.1} ms; \
         {} ticks, {late_ticks} times behind",
        f64::from(frames) / secs,
        per(sim_time),
        per(draw_time),
        per(show_time),
        game.sim.current_tick
    );
    write_shot(&o.shot, &frame)?;
    Ok(())
}

fn write_shot(path: &str, frame: &Frame16) -> Result<(), String> {
    std::fs::write(path, frame.ppm()).map_err(|e| format!("{path}: {e}"))
}

use screen::Screen;

fn main() -> ExitCode {
    match parse_args().and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("m2view: {e}");
            ExitCode::FAILURE
        }
    }
}
