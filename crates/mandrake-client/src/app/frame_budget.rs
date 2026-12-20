use crate::app::ClientApp;
use crate::app::shell_menu::Menu;
use crate::args::Args;
use crate::clock::Instant;
use mandrake_render::DrawInterface;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub(crate) const BUDGET_MS: f32 = 4.0;
pub(crate) const WARM_UP: Duration = Duration::from_secs(2);
const READBACK_SLOTS: usize = 8;

#[derive(Clone, Copy)]
pub(crate) enum Mark {
    Start,
    Category2,
    Media,
    SoftEdgeMask,
    Category4,
    OpaqueModels,
    DryLandscape,
    Gtao,
    SpriteOccluders,
    Sprites,
    Interface,
}
const MARKS: usize = Mark::Interface as usize + 1;

const GPU_STAGES: [&str; MARKS - 1] = [
    "gpu category-2 models",
    "gpu media",
    "gpu category 4: soft edge mask",
    "gpu category 4: reflections",
    "gpu opaque models",
    "gpu landscape (dry)",
    "gpu gtao",
    "gpu sprite occluders (depth)",
    "gpu sprites",
    "gpu interface",
];

#[derive(Clone, Copy)]
pub(crate) enum Lap {
    Sim,
    Acquire,
    Billboards,
    LandscapeUpload,
    Prepare,
    Encode,
    Submit,
    GpuWait,
    Present,
}
const LAPS: usize = Lap::Present as usize + 1;
const LAP_NAMES: [&str; LAPS] = [
    "cpu sim and camera",
    "cpu acquire",
    "cpu build: billboards",
    "cpu build: landscape upload",
    "cpu build: region, models",
    "cpu build: encode",
    "cpu submit",
    "cpu wait for the GPU",
    "cpu present",
];

pub(crate) fn timer_features() -> wgpu::Features {
    wgpu::Features::TIMESTAMP_QUERY
        | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS
        | wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES
}

pub(crate) fn uncapped_present_mode(modes: &[wgpu::PresentMode]) -> wgpu::PresentMode {
    [wgpu::PresentMode::Immediate, wgpu::PresentMode::Mailbox]
        .into_iter()
        .find(|mode| modes.contains(mode))
        .unwrap_or(wgpu::PresentMode::Fifo)
}

pub(crate) fn window_present_mode(
    vsync: bool,
    budget: bool,
    modes: &[wgpu::PresentMode],
) -> wgpu::PresentMode {
    if vsync && !budget {
        wgpu::PresentMode::AutoVsync
    } else {
        uncapped_present_mode(modes)
    }
}

pub(crate) fn present_mode_line(
    mode: wgpu::PresentMode,
    vsync: bool,
    budget: bool,
    source: &str,
    modes: &[wgpu::PresentMode],
) -> String {
    let asked = if budget {
        "vsync off, --frame-budget".to_owned()
    } else {
        format!("vsync {}, {source}", if vsync { "on" } else { "off" })
    };
    let fallback = if (budget || !vsync) && mode == wgpu::PresentMode::Fifo {
        "; the surface has no Immediate or Mailbox, so vsync stays on"
    } else {
        ""
    };
    format!("present mode: {mode:?} ({asked}) of {modes:?}{fallback}")
}

#[derive(Clone, Debug)]
pub(crate) struct BudgetOptions {
    pub(crate) seconds: f32,
    pub(crate) from_tick: Option<u32>,
    pub(crate) scan_ticks: Option<u32>,
    pub(crate) wait: bool,
    pub(crate) follow: Option<u32>,
    pub(crate) focus: Option<(i32, i32)>,
    pub(crate) csv_path: Option<PathBuf>,
}

pub(crate) const DEFAULT_FOLLOW_UNIT: u32 = 10084;

pub(crate) struct Follow {
    pub(crate) unit: u32,
    archetype: Option<mandrake_common::FourCC>,
    point: Option<(i32, i32)>,
    fell: Option<u32>,
}

impl Follow {
    pub(crate) fn new(unit: u32) -> Self {
        Self {
            unit,
            archetype: None,
            point: None,
            fell: None,
        }
    }

    pub(crate) fn step(&mut self, sim: &mandrake_sim::Simulation) -> Option<(i32, i32)> {
        match sim.units.get(&self.unit) {
            Some(u) if u.is_alive() && self.fell.is_none() => {
                self.archetype.get_or_insert(u.archetype);
                self.point = Some(sim.world_to_command_point(u.position));
            }
            _ if self.point.is_some() && self.fell.is_none() => {
                self.fell = Some(sim.current_tick);
            }
            _ => {}
        }
        self.point
    }

    fn describe(&self) -> String {
        let kind = self
            .archetype
            .map_or_else(|| "never seen".to_string(), |a| a.to_string());
        let kind = if self.unit == DEFAULT_FOLLOW_UNIT {
            format!("{kind}, salvation_vic_new's benchmark dwarf")
        } else {
            kind
        };
        match self.fell {
            Some(tick) => format!("follow unit {} ({kind}), fell at tick {tick}", self.unit),
            None => format!("follow unit {} ({kind})", self.unit),
        }
    }
}

pub(crate) enum FocusTarget {
    Follow(Follow),
    Point((i32, i32)),
}

impl FocusTarget {
    pub(crate) fn step(&mut self, sim: &mandrake_sim::Simulation) -> Option<(i32, i32)> {
        match self {
            Self::Follow(follow) => follow.step(sim),
            Self::Point(point) => Some(*point),
        }
    }

    pub(crate) fn unit(&self) -> Option<u32> {
        match self {
            Self::Follow(follow) => Some(follow.unit),
            Self::Point(_) => None,
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Follow(follow) => follow.describe(),
            Self::Point((x, y)) => format!("focus point {x},{y}"),
        }
    }
}

struct Readback {
    buffer: wgpu::Buffer,
    in_flight: bool,
    mapped: Arc<AtomicBool>,
}

pub(crate) struct GpuTimer {
    set: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    slots: Vec<Readback>,
    next: usize,
    oldest: usize,
    period: f32,
}

const QUERY_BYTES: u64 = MARKS as u64 * wgpu::QUERY_SIZE as u64;

impl GpuTimer {
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let set = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("Frame Budget Timestamps"),
            ty: wgpu::QueryType::Timestamp,
            count: MARKS as u32,
        });
        let resolve = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Frame Budget Resolve"),
            size: QUERY_BYTES,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let slots = (0..READBACK_SLOTS)
            .map(|_| Readback {
                buffer: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Frame Budget Readback"),
                    size: QUERY_BYTES,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                }),
                in_flight: false,
                mapped: Arc::new(AtomicBool::new(false)),
            })
            .collect();
        Self {
            set,
            resolve,
            slots,
            next: 0,
            oldest: 0,
            period: queue.get_timestamp_period(),
        }
    }

    pub(crate) fn mark(&self, encoder: &mut wgpu::CommandEncoder, mark: Mark) {
        encoder.write_timestamp(&self.set, mark as u32);
    }

    pub(crate) fn mark_in_pass(&self, pass: &mut wgpu::RenderPass<'_>, mark: Mark) {
        pass.write_timestamp(&self.set, mark as u32);
    }

    pub(crate) fn encode_resolve(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        if self.slots[self.next].in_flight {
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            let slot = &mut self.slots[self.next];
            if slot.mapped.swap(false, Ordering::AcqRel) {
                slot.buffer.unmap();
            }
            slot.in_flight = false;
            if self.oldest == self.next {
                self.oldest = (self.oldest + 1) % self.slots.len();
            }
        }
        encoder.resolve_query_set(&self.set, 0..MARKS as u32, &self.resolve, 0);
        encoder.copy_buffer_to_buffer(
            &self.resolve,
            0,
            &self.slots[self.next].buffer,
            0,
            QUERY_BYTES,
        );
    }

    fn after_submit(&mut self) {
        let slot = &mut self.slots[self.next];
        slot.in_flight = true;
        slot.mapped.store(false, Ordering::Release);
        let mapped = slot.mapped.clone();
        slot.buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                mapped.store(result.is_ok(), Ordering::Release);
            });
        self.next = (self.next + 1) % self.slots.len();
    }

    fn collect(&mut self, device: &wgpu::Device, mut each: impl FnMut([f32; MARKS - 1])) {
        let _ = device.poll(wgpu::PollType::Poll);
        loop {
            let slot = &mut self.slots[self.oldest];
            if !slot.in_flight || !slot.mapped.load(Ordering::Acquire) {
                return;
            }
            if let Ok(bytes) = slot.buffer.slice(..).get_mapped_range() {
                let tick = |i: usize| {
                    let at = i * wgpu::QUERY_SIZE as usize;
                    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap_or_default())
                };
                let mut spans = [0.0; MARKS - 1];
                for (i, span) in spans.iter_mut().enumerate() {
                    *span = tick(i + 1).saturating_sub(tick(i)) as f32 * self.period / 1e6;
                }
                each(spans);
            }
            slot.buffer.unmap();
            slot.in_flight = false;
            self.oldest = (self.oldest + 1) % self.slots.len();
        }
    }
}

pub(crate) struct FrameClock {
    last: Instant,
    laps: [f32; LAPS],
}

#[inline]
pub(crate) fn lap(clock: &mut Option<FrameClock>, which: Lap) {
    if let Some(clock) = clock {
        let now = Instant::now();
        clock.laps[which as usize] = now.duration_since(clock.last).as_secs_f32() * 1e3;
        clock.last = now;
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct FrameScene {
    pub(crate) tick: u32,
    pub(crate) billboards: usize,
    pub(crate) models: usize,
    pub(crate) living: usize,
    pub(crate) living_middle: [f32; 2],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Seeking,
    WarmingUp,
    Measuring,
    Done,
}

pub(crate) struct FrameBudget {
    options: BudgetOptions,
    phase: Phase,
    phase_start: Instant,
    last_frame_start: Option<Instant>,
    frame_ms: Vec<f32>,
    frame_samples: Vec<(u32, f32)>,
    laps: Vec<[f32; LAPS]>,
    gpu: Vec<[f32; MARKS - 1]>,
    per_tick_ms: Vec<f32>,
    first_tick: Option<u32>,
    last_scene: FrameScene,
    billboards: Vec<usize>,
    scan_next_tick: u32,
    pub(crate) surface: String,
    current_size: (u32, u32),
    measured_sizes: Vec<(u32, u32)>,
    ticks_before: u32,
    dialog: Option<(f32, bool)>,
    dialog_still_ms: Vec<f32>,
    dialog_redrawn_ms: Vec<f32>,
    session_ms: Vec<f32>,
    pub(crate) focus: Option<FocusTarget>,
}

impl FrameBudget {
    pub(crate) fn new(options: BudgetOptions) -> Self {
        let phase = if options.from_tick.is_some() {
            Phase::Seeking
        } else {
            Phase::WarmingUp
        };
        let focus = match (options.follow, options.focus) {
            (Some(unit), _) => Some(FocusTarget::Follow(Follow::new(unit))),
            (None, Some(point)) => Some(FocusTarget::Point(point)),
            (None, None) => None,
        };
        Self {
            options,
            phase,
            phase_start: Instant::now(),
            last_frame_start: None,
            frame_ms: Vec::new(),
            frame_samples: Vec::new(),
            laps: Vec::new(),
            gpu: Vec::new(),
            per_tick_ms: Vec::new(),
            first_tick: None,
            last_scene: FrameScene::default(),
            billboards: Vec::new(),
            scan_next_tick: 0,
            surface: String::new(),
            current_size: (0, 0),
            measured_sizes: Vec::new(),
            ticks_before: 0,
            dialog: None,
            dialog_still_ms: Vec::new(),
            dialog_redrawn_ms: Vec::new(),
            session_ms: Vec::new(),
            focus,
        }
    }

    fn at_measuring_tick(&self) -> bool {
        self.phase != Phase::Seeking
    }

    pub(crate) fn wait_for_gpu(&self) -> bool {
        self.options.wait
    }

    pub(crate) fn needs_scan_middle(&self, tick: u32) -> bool {
        self.phase == Phase::Measuring
            && self.options.scan_ticks.is_some()
            && tick >= self.scan_next_tick
    }

    pub(crate) fn finished(&self) -> bool {
        self.phase == Phase::Done
    }

    pub(crate) fn begin_play(&mut self) {
        if self.phase == Phase::WarmingUp {
            self.phase_start = Instant::now();
        }
    }

    pub(crate) fn note_session(&mut self, spent: Duration) {
        if self.phase == Phase::Measuring {
            self.session_ms.push(spent.as_secs_f32() * 1e3);
        }
    }

    pub(crate) fn reached_seek_tick(&mut self, tick: u32) -> bool {
        if self.phase == Phase::Seeking && self.options.from_tick.is_some_and(|t| tick >= t) {
            self.phase = Phase::WarmingUp;
            self.phase_start = Instant::now();
            return true;
        }
        false
    }

    pub(crate) fn gpu_resized(&mut self, width: u32, height: u32) {
        let size = (width.max(1), height.max(1));
        self.current_size = size;
        if self.phase == Phase::Measuring && self.measured_sizes.last() != Some(&size) {
            self.measured_sizes.push(size);
        }
    }

    fn effective_size(&self) -> (u32, u32) {
        if self.current_size != (0, 0) {
            self.current_size
        } else if let Some(((w, h), _)) = parse_leading_size(&self.surface) {
            (w, h)
        } else {
            (0, 0)
        }
    }

    pub(crate) fn size_header(&self) -> String {
        let sizes = if !self.measured_sizes.is_empty() {
            &self.measured_sizes[..]
        } else {
            let eff = self.effective_size();
            if eff != (0, 0) {
                return format!("{}x{}", eff.0, eff.1);
            } else {
                return String::new();
            }
        };

        match sizes {
            [] => String::new(),
            [(w, h)] => format!("{w}x{h}"),
            _ => {
                let formatted = sizes
                    .iter()
                    .map(|(w, h)| format!("{w}x{h}"))
                    .collect::<Vec<_>>()
                    .join(" -> ");
                format!("{formatted} (resized)")
            }
        }
    }

    pub(crate) fn surface_header(&self) -> String {
        let size_str = self.size_header();
        if size_str.is_empty() {
            return self.surface.clone();
        }
        if let Some((_size, rest)) = parse_leading_size(&self.surface) {
            if rest.is_empty() {
                size_str
            } else {
                format!("{size_str} {rest}")
            }
        } else if self.surface.is_empty() {
            size_str
        } else {
            format!("{size_str} {}", self.surface)
        }
    }

    pub(crate) fn start_frame(&mut self, tick: u32) -> FrameClock {
        let now = Instant::now();
        if self.phase == Phase::WarmingUp && now.duration_since(self.phase_start) >= WARM_UP {
            self.phase = Phase::Measuring;
            self.phase_start = now;
            self.gpu.clear();
            self.last_frame_start = None;
            self.measured_sizes.clear();
            let size = self.effective_size();
            if size != (0, 0) {
                self.measured_sizes.push(size);
            }
        }
        if self.phase == Phase::Measuring && self.measured_sizes.is_empty() {
            let size = self.effective_size();
            if size != (0, 0) {
                self.measured_sizes.push(size);
            }
        }
        if self.phase == Phase::Measuring
            && let Some(last) = self.last_frame_start
        {
            let dt_ms = now.duration_since(last).as_secs_f32() * 1e3;
            self.frame_ms.push(dt_ms);
            self.frame_samples.push((tick, dt_ms));
        }
        self.last_frame_start = Some(now);
        self.ticks_before = tick;
        FrameClock {
            last: now,
            laps: [0.0; LAPS],
        }
    }

    pub(crate) fn end_frame(
        &mut self,
        clock: FrameClock,
        scene: FrameScene,
        timer: Option<&mut GpuTimer>,
        device: &wgpu::Device,
    ) {
        if let Some(timer) = timer {
            timer.after_submit();
            let measuring = self.phase == Phase::Measuring;
            let gpu = &mut self.gpu;
            timer.collect(device, |spans| {
                if measuring {
                    gpu.push(spans);
                }
            });
        }
        self.last_scene = scene;
        if self.phase != Phase::Measuring {
            return;
        }
        let ran = scene.tick.saturating_sub(self.ticks_before);
        if ran > 0 {
            self.per_tick_ms
                .push(clock.laps[Lap::Sim as usize] / ran as f32);
        }
        if let Some((step, redrew)) = self.dialog.take() {
            let ms = step + clock.laps[Lap::Encode as usize];
            if redrew {
                self.dialog_redrawn_ms.push(ms);
            } else {
                self.dialog_still_ms.push(ms);
            }
        }
        self.laps.push(clock.laps);
        self.billboards.push(scene.billboards);
        self.first_tick.get_or_insert(self.ticks_before);
        if let Some(every) = self.options.scan_ticks {
            if scene.tick >= self.scan_next_tick {
                self.scan_next_tick = scene.tick + every.max(1);
                self.print_scan_line(&scene);
            }
        } else if self.phase_start.elapsed().as_secs_f32() >= self.options.seconds {
            self.print_report();
            self.phase = Phase::Done;
        }
    }

    pub(crate) fn finish_early(&mut self) -> bool {
        if self.phase == Phase::Done {
            return false;
        }
        if self.options.scan_ticks.is_none() {
            self.print_report();
        }
        self.phase = Phase::Done;
        true
    }

    fn print_scan_line(&mut self, scene: &FrameScene) {
        let gpu_total = |spans: &[f32; MARKS - 1]| spans.iter().sum::<f32>();
        let gpu: Vec<f32> = self.gpu.iter().map(gpu_total).collect();
        let build: Vec<f32> = self.laps.iter().map(build_ms).collect();
        if let Some(focus) = &self.focus {
            println!("frame-budget scan: {}", focus.describe());
        }
        println!(
            "frame-budget scan tick {} billboards avg {:.0} max {} models {} living {} middle \
             {:.1},{:.1} gpu avg {:.3} max {:.3} build avg {:.3} max {:.3} sim/tick avg {:.3} \
             max {:.3}",
            scene.tick,
            self.billboards.iter().sum::<usize>() as f32 / self.billboards.len().max(1) as f32,
            self.billboards.iter().copied().max().unwrap_or(0),
            scene.models,
            scene.living,
            scene.living_middle[0],
            scene.living_middle[1],
            average(&gpu),
            gpu.iter().copied().fold(0.0, f32::max),
            average(&build),
            build.iter().copied().fold(0.0, f32::max),
            average(&self.per_tick_ms),
            self.per_tick_ms.iter().copied().fold(0.0, f32::max),
        );
        self.gpu.clear();
        self.laps.clear();
        self.per_tick_ms.clear();
        self.frame_ms.clear();
        self.frame_samples.clear();
        self.billboards.clear();
    }

    fn write_csv(&self) {
        let Some(path) = self.options.csv_path.as_deref() else {
            return;
        };
        #[cfg(not(target_arch = "wasm32"))]
        {
            match write_csv_file(path, &self.frame_samples) {
                Ok(()) => println!(
                    "frame-budget: wrote {} rows to {}",
                    self.frame_samples.len(),
                    path.display()
                ),
                Err(err) => tracing::error!("--frame-budget-csv {}: {err}", path.display()),
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            tracing::warn!(
                "--frame-budget-csv {} is not supported on wasm32 ({} rows collected)",
                path.display(),
                self.frame_samples.len(),
            );
        }
    }

    fn print_report(&self) {
        let seconds = self.phase_start.elapsed().as_secs_f32();
        let frames = self.laps.len();
        println!(
            "frame-budget: {} | ticks {}..{} | {frames} frames in {seconds:.1} s, {:.1} fps | \
             billboards avg {:.0} max {} | models {} | living {} | budget {BUDGET_MS} ms",
            self.surface_header(),
            self.first_tick.unwrap_or(0),
            self.last_scene.tick,
            frames as f32 / seconds.max(0.001),
            self.billboards.iter().sum::<usize>() as f32 / frames.max(1) as f32,
            self.billboards.iter().copied().max().unwrap_or(0),
            self.last_scene.models,
            self.last_scene.living,
        );
        if let Some(focus) = &self.focus {
            println!("frame-budget: {}", focus.describe());
        }
        let row = |name: &str, samples: &[f32]| {
            println!("{}", format_row_with_median(name, samples));
        };
        println!(
            "{:<34} {:>8} {:>8} {:>8} {:>8}",
            "stage, ms", "p50", "avg", "p99", "max"
        );
        row("whole frame (interval)", &self.frame_ms);
        println!("{}", fps_summary_line(&self.frame_ms));
        println!(
            "frames over {BUDGET_MS} ms: {} of {}",
            count_over_budget(&self.frame_ms),
            self.frame_ms.len(),
        );
        for (i, name) in LAP_NAMES.iter().enumerate() {
            if i == Lap::GpuWait as usize && !self.options.wait {
                continue;
            }
            let samples: Vec<f32> = self.laps.iter().map(|l| l[i]).collect();
            row(name, &samples);
        }
        let build: Vec<f32> = self.laps.iter().map(build_ms).collect();
        row("cpu build total", &build);
        row("cpu sim per tick", &self.per_tick_ms);
        if !self.session_ms.is_empty() {
            row("cpu session", &self.session_ms);
        }
        if !self.dialog_still_ms.is_empty() {
            row("cpu dialog + encode, still", &self.dialog_still_ms);
            row("cpu dialog + encode, redrawn", &self.dialog_redrawn_ms);
        }
        if self.gpu.is_empty() {
            println!("gpu: no timestamps on this device");
        } else {
            for (i, name) in GPU_STAGES.iter().enumerate() {
                let samples: Vec<f32> = self.gpu.iter().map(|g| g[i]).collect();
                row(name, &samples);
            }
            let cat4: Vec<f32> = self.gpu.iter().map(|g| g[2] + g[3]).collect();
            row("gpu category 4 total", &cat4);
            let gpu_total: Vec<f32> = self.gpu.iter().map(|g| g.iter().sum()).collect();
            row("gpu total", &gpu_total);
        }
        self.write_csv();
    }
}

pub(crate) fn overlay_frame<'a>(
    dialog: &'a mut Option<Menu>,
    args: &Args,
    app: &mut ClientApp,
) -> Option<&'a mut dyn DrawInterface> {
    let which = args.frame_budget_overlay?;
    let screen = app.dialog_ui().logical;
    let budget = app.frame_budget.as_mut()?;
    if !budget.at_measuring_tick() {
        return None;
    }
    if dialog.is_none() {
        match Menu::for_budget(args, app.mesh_tag.mesh_id, which) {
            Ok(menu) => *dialog = Some(menu),
            Err(e) => {
                tracing::error!("--frame-budget-overlay: {e:#}");
                return None;
            }
        }
    }
    let menu = dialog.as_mut()?;
    let started = Instant::now();
    let redrew = menu.budget_step(screen, which);
    budget.dialog = Some((started.elapsed().as_secs_f32() * 1e3, redrew));
    app.set_paused(true);
    Some(menu.front_end())
}

fn parse_leading_size(s: &str) -> Option<((u32, u32), &str)> {
    let (first, rest) = match s.split_once(' ') {
        Some((first, rest)) => (first, rest),
        None => (s, ""),
    };
    let (w, h) = first.split_once('x')?;
    let w: u32 = w.parse().ok()?;
    let h: u32 = h.parse().ok()?;
    if w == 0 || h == 0 {
        return None;
    }
    Some(((w, h), rest))
}

fn build_ms(laps: &[f32; LAPS]) -> f32 {
    laps[Lap::Billboards as usize]
        + laps[Lap::LandscapeUpload as usize]
        + laps[Lap::Prepare as usize]
        + laps[Lap::Encode as usize]
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SampleStats {
    pub median: f32,
    pub avg: f32,
    pub p99: f32,
    pub max: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WarmupStep {
    WarmingUp,
    Measuring,
    Done,
}

pub(crate) struct WarmupWindow {
    duration_secs: f32,
    started: Option<Instant>,
    measure_started: Option<Instant>,
}

impl WarmupWindow {
    pub(crate) fn new(duration_secs: f32) -> Self {
        Self {
            duration_secs: duration_secs.max(0.1),
            started: None,
            measure_started: None,
        }
    }

    pub(crate) fn step(&mut self, now: Instant) -> WarmupStep {
        let start = *self.started.get_or_insert(now);
        if now.saturating_duration_since(start) < WARM_UP {
            return WarmupStep::WarmingUp;
        }
        let mstart = *self.measure_started.get_or_insert(now);
        if now.saturating_duration_since(mstart).as_secs_f32() >= self.duration_secs {
            WarmupStep::Done
        } else {
            WarmupStep::Measuring
        }
    }

    pub(crate) fn is_measuring(&self) -> bool {
        self.measure_started.is_some()
    }
}

pub(crate) fn count_over_budget(samples: &[f32]) -> usize {
    samples.iter().filter(|&&ms| ms > BUDGET_MS).count()
}

pub(crate) fn percentile(sorted: &[f32], quantile: f32) -> f32 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = (sorted.len() as f32 * quantile).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

pub(crate) fn summarize(samples: &[f32]) -> SampleStats {
    let mut sorted = samples.to_vec();
    sorted.sort_by(f32::total_cmp);
    SampleStats {
        median: percentile(&sorted, 0.5),
        avg: average(&sorted),
        p99: percentile(&sorted, 0.99),
        max: sorted.last().copied().unwrap_or(0.0),
    }
}

pub(crate) fn format_row_with_median(name: &str, samples: &[f32]) -> String {
    let stats = summarize(samples);
    format!(
        "{name:<34} {:>8.3} {:>8.3} {:>8.3} {:>8.3}",
        stats.median, stats.avg, stats.p99, stats.max
    )
}

fn average(samples: &[f32]) -> f32 {
    samples.iter().sum::<f32>() / samples.len().max(1) as f32
}

fn fps_from_ms(ms: f32) -> f32 {
    if ms > 0.0 { 1000.0 / ms } else { 0.0 }
}

pub(crate) fn fps_summary_line(samples: &[f32]) -> String {
    let stats = summarize(samples);
    format!(
        "fps: p50 {:.1} | p99 {:.1} | p100 {:.1} (from whole-frame intervals)",
        fps_from_ms(stats.median),
        fps_from_ms(stats.p99),
        fps_from_ms(stats.max),
    )
}

#[cfg(any(not(target_arch = "wasm32"), test))]
pub(crate) fn format_csv(samples: &[(u32, f32)]) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("tick,frame_ms\n");
    for &(tick, ms) in samples {
        let _ = writeln!(out, "{tick},{ms:.6}");
    }
    out
}

#[cfg(not(target_arch = "wasm32"))]
fn write_csv_file(path: &std::path::Path, samples: &[(u32, f32)]) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, format_csv(samples))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentile_is_the_nearest_rank() {
        let hundred: Vec<f32> = (1..=100).map(|i| i as f32).collect();
        assert_eq!(percentile(&hundred, 0.99), 99.0);
        assert_eq!(percentile(&hundred, 0.5), 50.0);
        assert_eq!(percentile(&[5.0], 0.99), 5.0);
        assert_eq!(percentile(&[], 0.99), 0.0);
    }

    #[test]
    fn uncapped_mode_prefers_immediate_and_says_fifo_when_it_cannot() {
        use wgpu::PresentMode::{Fifo, Immediate, Mailbox};
        assert_eq!(
            uncapped_present_mode(&[Fifo, Mailbox, Immediate]),
            Immediate
        );
        assert_eq!(uncapped_present_mode(&[Fifo, Mailbox]), Mailbox);
        assert_eq!(uncapped_present_mode(&[Fifo]), Fifo);
    }

    #[test]
    fn window_mode_is_uncapped_unless_vsync_is_wanted() {
        use wgpu::PresentMode::{AutoVsync, Fifo, Immediate, Mailbox};
        let all = [Fifo, Mailbox, Immediate];
        assert_eq!(window_present_mode(false, false, &all), Immediate);
        assert_eq!(window_present_mode(false, false, &[Fifo, Mailbox]), Mailbox);
        assert_eq!(window_present_mode(true, false, &all), AutoVsync);
        assert_eq!(window_present_mode(true, true, &all), Immediate);
        assert_eq!(
            present_mode_line(Immediate, false, false, "the default", &all),
            "present mode: Immediate (vsync off, the default) of [Fifo, Mailbox, Immediate]"
        );
        assert_eq!(
            present_mode_line(AutoVsync, true, false, "--vsync", &all),
            "present mode: AutoVsync (vsync on, --vsync) of [Fifo, Mailbox, Immediate]"
        );
        assert_eq!(
            present_mode_line(Immediate, true, true, "the settings file", &all),
            "present mode: Immediate (vsync off, --frame-budget) of [Fifo, Mailbox, Immediate]"
        );
        let mode = window_present_mode(false, false, &[Fifo]);
        assert_eq!(mode, Fifo);
        assert_eq!(
            present_mode_line(mode, false, false, "the settings file", &[Fifo]),
            "present mode: Fifo (vsync off, the settings file) of [Fifo]; the surface has no \
             Immediate or Mailbox, so vsync stays on"
        );
        assert_eq!(
            present_mode_line(Fifo, true, false, "--vsync", &[Fifo]),
            "present mode: Fifo (vsync on, --vsync) of [Fifo]"
        );
    }

    fn test_options() -> BudgetOptions {
        BudgetOptions {
            seconds: 1.0,
            from_tick: None,
            scan_ticks: None,
            wait: false,
            follow: None,
            focus: None,
            csv_path: None,
        }
    }

    #[test]
    fn follow_defaults_to_the_benchmark_dwarf() {
        use clap::Parser;
        let parse = |extra: &[&str]| {
            Args::try_parse_from(std::iter::once("mandrake").chain(extra.iter().copied()))
        };
        let bare = parse(&["--frame-budget", "5", "--frame-budget-follow"]).unwrap();
        assert_eq!(bare.frame_budget_follow, Some(DEFAULT_FOLLOW_UNIT));
        let named = parse(&["--frame-budget", "5", "--frame-budget-follow", "7"]).unwrap();
        assert_eq!(named.frame_budget_follow, Some(7));
        assert_eq!(
            parse(&["--frame-budget", "5"]).unwrap().frame_budget_follow,
            None
        );
        assert!(parse(&["--frame-budget-follow"]).is_err());
    }

    #[test]
    fn focus_parses_world_coordinates_and_conflicts_with_follow() {
        use clap::Parser;
        let parse = |extra: &[&str]| {
            Args::try_parse_from(std::iter::once("mandrake").chain(extra.iter().copied()))
        };
        let valid = parse(&["--frame-budget", "5", "--frame-budget-focus", "1024,2048"]).unwrap();
        assert_eq!(valid.frame_budget_focus, Some((1024, 2048)));
        let negative =
            parse(&["--frame-budget", "5", "--frame-budget-focus", "-512, 768"]).unwrap();
        assert_eq!(negative.frame_budget_focus, Some((-512, 768)));
        assert!(parse(&["--frame-budget-focus", "1024,2048"]).is_err());
        assert!(parse(&["--frame-budget", "5", "--frame-budget-focus", "1024"]).is_err());
        assert!(parse(&["--frame-budget", "5", "--frame-budget-focus", "1,2,3"]).is_err());
        assert!(parse(&["--frame-budget", "5", "--frame-budget-focus", "abc,2048"]).is_err());
        assert!(
            parse(&[
                "--frame-budget",
                "5",
                "--frame-budget-focus",
                "1024,2048",
                "--frame-budget-follow",
            ])
            .is_err()
        );
    }

    #[test]
    fn csv_flag_requires_frame_budget_and_parses_path() {
        use clap::Parser;
        let parse = |extra: &[&str]| {
            Args::try_parse_from(std::iter::once("mandrake").chain(extra.iter().copied()))
        };
        let parsed = parse(&[
            "--frame-budget",
            "5",
            "--frame-budget-csv",
            "out/frames.csv",
        ])
        .unwrap();
        assert_eq!(
            parsed.frame_budget_csv,
            Some(PathBuf::from("out/frames.csv"))
        );
        assert!(parse(&["--frame-budget-csv", "out/frames.csv"]).is_err());
    }

    #[test]
    fn fps_summary_line_computes_p50_p99_p100_and_handles_empty() {
        assert_eq!(
            fps_summary_line(&[]),
            "fps: p50 0.0 | p99 0.0 | p100 0.0 (from whole-frame intervals)"
        );
        let samples = [2.0, 2.5, 4.0, 5.0];
        assert_eq!(
            fps_summary_line(&samples),
            "fps: p50 400.0 | p99 200.0 | p100 200.0 (from whole-frame intervals)"
        );
    }

    #[test]
    fn csv_formatting_and_file_write_produce_header_and_rows() {
        let samples = [(0, 2.5), (1, 3.125), (42, 4.0)];
        let expected = "tick,frame_ms\n0,2.500000\n1,3.125000\n42,4.000000\n";
        assert_eq!(format_csv(&samples), expected);

        let dir =
            std::env::temp_dir().join(format!("mandrake-frame-budget-csv-{}", std::process::id()));
        let path = dir.join("nested").join("frames.csv");
        let _ = std::fs::remove_dir_all(&dir);
        write_csv_file(&path, &samples).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_early_writes_csv_once_and_is_idempotent() {
        let dir = std::env::temp_dir().join(format!(
            "mandrake-frame-budget-early-{}",
            std::process::id()
        ));
        let path = dir.join("early.csv");
        let _ = std::fs::remove_dir_all(&dir);

        let mut opts = test_options();
        opts.seconds = 60.0;
        opts.csv_path = Some(path.clone());
        let mut budget = FrameBudget::new(opts);
        budget.phase = Phase::Measuring;
        budget.start_frame(10);
        budget.start_frame(11);
        budget.start_frame(12);
        assert_eq!(budget.frame_samples.len(), 2);
        assert!(!budget.finished());

        assert!(budget.finish_early());
        assert!(budget.finished());
        let first_csv = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = first_csv.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], "tick,frame_ms");
        assert!(lines[1].starts_with("11,"));
        assert!(lines[2].starts_with("12,"));

        std::fs::write(&path, "sentinel").unwrap();
        assert!(!budget.finish_early());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "sentinel");

        let mut warming = FrameBudget::new(test_options());
        assert!(warming.finish_early());
        assert!(warming.finished());
        assert!(!warming.finish_early());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_seek_ends_once_and_leaves_the_measuring_to_the_warm_up() {
        let mut opts = test_options();
        opts.from_tick = Some(100);
        let mut budget = FrameBudget::new(opts);
        assert!(!budget.reached_seek_tick(99));
        assert!(budget.reached_seek_tick(100));
        assert!(!budget.reached_seek_tick(101));
        assert!(budget.phase == Phase::WarmingUp);
    }

    #[test]
    fn a_session_level_warms_up_from_begin_play() {
        let mut budget = FrameBudget::new(test_options());
        let created = budget.phase_start;
        std::thread::sleep(Duration::from_millis(2));
        budget.begin_play();
        assert!(budget.phase == Phase::WarmingUp);
        assert!(budget.phase_start > created);
        budget.phase = Phase::Measuring;
        let measuring = budget.phase_start;
        budget.begin_play();
        assert!(budget.phase_start == measuring);
    }

    #[test]
    fn header_shows_single_measured_size() {
        let mut budget = FrameBudget::new(test_options());
        budget.surface = "1270x1382 AutoVsync of [AutoVsync, Fifo], GPU Vulkan".into();
        budget.gpu_resized(1920, 1080);
        budget.phase = Phase::Measuring;
        budget.start_frame(0);
        assert_eq!(budget.size_header(), "1920x1080");
        assert_eq!(
            budget.surface_header(),
            "1920x1080 AutoVsync of [AutoVsync, Fifo], GPU Vulkan"
        );
    }

    #[test]
    fn header_shows_size_at_measurement_start_if_resized_before() {
        let mut budget = FrameBudget::new(test_options());
        budget.surface = "1270x1382 AutoVsync, GPU Vulkan".into();
        budget.gpu_resized(1270, 1382);
        budget.gpu_resized(3840, 2160);
        budget.phase = Phase::Measuring;
        budget.start_frame(0);
        assert_eq!(budget.size_header(), "3840x2160");
        assert_eq!(budget.surface_header(), "3840x2160 AutoVsync, GPU Vulkan");
    }

    #[test]
    fn header_indicates_when_size_changed_during_measurement() {
        let mut budget = FrameBudget::new(test_options());
        budget.surface = "1270x1382 AutoVsync, GPU Vulkan".into();
        budget.gpu_resized(1270, 1382);
        budget.phase = Phase::Measuring;
        budget.start_frame(0);
        assert_eq!(budget.size_header(), "1270x1382");

        budget.gpu_resized(3840, 2160);
        assert_eq!(budget.size_header(), "1270x1382 -> 3840x2160 (resized)");
        assert_eq!(
            budget.surface_header(),
            "1270x1382 -> 3840x2160 (resized) AutoVsync, GPU Vulkan"
        );
    }

    #[test]
    fn header_shows_multiple_resizes_during_measurement() {
        let mut budget = FrameBudget::new(test_options());
        budget.gpu_resized(800, 600);
        budget.phase = Phase::Measuring;
        budget.start_frame(0);

        budget.gpu_resized(1024, 768);
        budget.gpu_resized(1920, 1080);
        budget.gpu_resized(1920, 1080);

        assert_eq!(
            budget.size_header(),
            "800x600 -> 1024x768 -> 1920x1080 (resized)"
        );
    }

    #[test]
    fn header_distinguishes_resizes_before_from_resizes_during() {
        let mut budget = FrameBudget::new(test_options());
        budget.surface = "1270x1382 Fifo, GPU".into();
        budget.gpu_resized(1270, 1382);
        budget.gpu_resized(1920, 1080);

        budget.phase = Phase::Measuring;
        budget.start_frame(0);

        budget.gpu_resized(3840, 2160);

        assert_eq!(budget.size_header(), "1920x1080 -> 3840x2160 (resized)");
        assert_eq!(
            budget.surface_header(),
            "1920x1080 -> 3840x2160 (resized) Fifo, GPU"
        );
    }

    #[test]
    fn gpu_timer_unmaps_busy_readback_slot_before_copy() {
        let Some((device, queue)) = crate::tests::test_gpu() else {
            return;
        };
        if !device.features().contains(timer_features()) {
            return;
        }
        let mut timer = GpuTimer::new(&device, &queue);
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        for _ in 0..(READBACK_SLOTS + 2) {
            let mut encoder = device.create_command_encoder(&Default::default());
            timer.mark(&mut encoder, Mark::Start);
            timer.mark(&mut encoder, Mark::Interface);
            timer.encode_resolve(&device, &mut encoder);
            queue.submit(std::iter::once(encoder.finish()));
            timer.after_submit();
        }
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        timer.collect(&device, |_| {});
        let error = pollster::block_on(scope.pop());
        assert!(error.is_none(), "{error:?}");
    }
}
