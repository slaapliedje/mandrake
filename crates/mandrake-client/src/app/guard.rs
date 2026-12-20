use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU32, AtomicU64, Ordering};
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

static CAUGHT: AtomicI32 = AtomicI32::new(0);
static HEARTBEAT: AtomicU64 = AtomicU64::new(0);
static TICK: AtomicU32 = AtomicU32::new(u32::MAX);
static PHASE: AtomicU8 = AtomicU8::new(HangPhase::Idle as u8);
static STARTED: AtomicBool = AtomicBool::new(false);

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) const HANG_SECS: u64 = 20;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HangPhase {
    Idle = 0,
    AcquireSurface = 1,
    SceneFrame = 2,
    QueueSubmit = 3,
    QueuePresent = 4,
    PaceFrame = 5,
    FollowMonitor = 6,
    TflLoad = 7,
    TflSceneNew = 8,
    TflTick = 9,
    TflPrepare = 10,
    TflEncode = 11,
    TflSnapshotRead = 12,
    M2Tick = 13,
    M2Render = 14,
    M3Tick = 15,
    M3Render = 16,
    Readback = 17,
}

impl HangPhase {
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) const fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::AcquireSurface,
            2 => Self::SceneFrame,
            3 => Self::QueueSubmit,
            4 => Self::QueuePresent,
            5 => Self::PaceFrame,
            6 => Self::FollowMonitor,
            7 => Self::TflLoad,
            8 => Self::TflSceneNew,
            9 => Self::TflTick,
            10 => Self::TflPrepare,
            11 => Self::TflEncode,
            12 => Self::TflSnapshotRead,
            13 => Self::M2Tick,
            14 => Self::M2Render,
            15 => Self::M3Tick,
            16 => Self::M3Render,
            17 => Self::Readback,
            _ => Self::Idle,
        }
    }

    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) const fn label(self) -> Option<&'static str> {
        match self {
            Self::Idle => None,
            Self::AcquireSurface => Some("acquire_surface"),
            Self::SceneFrame => Some("scene_frame"),
            Self::QueueSubmit => Some("queue_submit"),
            Self::QueuePresent => Some("queue_present"),
            Self::PaceFrame => Some("pace_frame"),
            Self::FollowMonitor => Some("follow_monitor"),
            Self::TflLoad => Some("tfl_load"),
            Self::TflSceneNew => Some("tfl_scene_new"),
            Self::TflTick => Some("tfl_tick"),
            Self::TflPrepare => Some("tfl_prepare"),
            Self::TflEncode => Some("tfl_encode"),
            Self::TflSnapshotRead => Some("tfl_snapshot_read"),
            Self::M2Tick => Some("m2_tick"),
            Self::M2Render => Some("m2_render"),
            Self::M3Tick => Some("m3_tick"),
            Self::M3Render => Some("m3_render"),
            Self::Readback => Some("readback"),
        }
    }
}

pub(crate) struct PhaseGuard {
    prev: u8,
}

#[inline]
pub(crate) fn enter_phase(phase: HangPhase) -> PhaseGuard {
    let prev = PHASE.swap(phase as u8, Ordering::Relaxed);
    PhaseGuard { prev }
}

impl Drop for PhaseGuard {
    #[inline]
    fn drop(&mut self) {
        PHASE.store(self.prev, Ordering::Relaxed);
    }
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) fn current_phase() -> HangPhase {
    HangPhase::from_u8(PHASE.load(Ordering::Relaxed))
}

#[cfg(all(unix, not(target_arch = "wasm32")))]
mod imp {
    use super::{CAUGHT, Ordering};

    const SIGHUP: i32 = 1;
    const SIGINT: i32 = 2;
    const SIGTERM: i32 = 15;
    const SIG_DFL: usize = 0;

    unsafe extern "C" {
        fn signal(signum: i32, handler: usize) -> usize;
    }

    extern "C" fn on_signal(sig: i32) {
        CAUGHT.store(sig, Ordering::SeqCst);
        unsafe {
            signal(sig, SIG_DFL);
        }
    }

    pub(super) fn install() {
        let handler = on_signal as extern "C" fn(i32) as usize;
        for sig in [SIGHUP, SIGINT, SIGTERM] {
            unsafe {
                signal(sig, handler);
            }
        }
    }
}

#[cfg(not(all(unix, not(target_arch = "wasm32"))))]
mod imp {
    pub(super) fn install() {}
}

pub(crate) fn install() {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    imp::install();
    #[cfg(not(target_arch = "wasm32"))]
    {
        let start = std::time::Instant::now();
        HEARTBEAT.store(1, Ordering::SeqCst);
        let clock = move || start.elapsed().as_millis() as u64 + 1;
        CLOCK.with(|c| *c.borrow_mut() = Some(Box::new(clock)));
        let _ = std::thread::Builder::new()
            .name("m2-watchdog".into())
            .spawn(move || watchdog(clock));
    }
}

thread_local! {
    static CLOCK: std::cell::RefCell<Option<Box<dyn Fn() -> u64>>> =
        const { std::cell::RefCell::new(None) };
}

pub(crate) fn frame(tick: Option<u32>) {
    crate::crash_report::update_tick_atomic(tick);
    let now = CLOCK.with(|c| c.borrow().as_ref().map(|f| f()));
    if let Some(now) = now {
        HEARTBEAT.store(now, Ordering::SeqCst);
        TICK.store(tick.unwrap_or(u32::MAX), Ordering::SeqCst);
    }
}

pub(crate) fn take_signal() -> Option<i32> {
    match CAUGHT.swap(0, Ordering::SeqCst) {
        0 => None,
        sig => Some(sig),
    }
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) fn hang_line(silent: u64, tick: u32, phase: HangPhase) -> String {
    let at = if tick == u32::MAX {
        "with no map".to_string()
    } else {
        format!("at game tick {tick}")
    };
    let in_phase = match phase.label() {
        Some(label) => format!(", in {label}"),
        None => String::new(),
    };
    format!(
        "mandrake: the window has run no frame for {} s, {at}{in_phase}: the client is hung (the last \
         recording holds the game to its last 30 s checkpoint)",
        silent / 1000
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn watchdog(clock: impl Fn() -> u64) {
    let mut reported = false;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let last = HEARTBEAT.load(Ordering::SeqCst);
        let silent = clock().saturating_sub(last);
        if silent >= HANG_SECS * 1000 {
            if !reported {
                reported = true;
                let tick = TICK.load(Ordering::SeqCst);
                let phase = current_phase();
                tracing::error!("{}", hang_line(silent, tick, phase));
                crate::crash_report::record_hang(
                    (tick != u32::MAX).then_some(tick),
                    silent,
                    phase.label(),
                );
            }
        } else if reported {
            reported = false;
            tracing::error!("mandrake: the window runs frames again");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hang_names_its_tick_and_phase() {
        let idle = hang_line(21_500, 1200, HangPhase::Idle);
        assert!(
            idle.contains("no frame for 21 s, at game tick 1200:"),
            "{idle}"
        );
        assert!(!idle.contains(", in "), "{idle}");

        let no_map = hang_line(20_000, u32::MAX, HangPhase::Idle);
        assert!(no_map.contains("with no map:"), "{no_map}");

        let present = hang_line(21_500, 1200, HangPhase::QueuePresent);
        assert!(
            present.contains("no frame for 21 s, at game tick 1200, in queue_present:"),
            "{present}"
        );

        let load = hang_line(20_000, u32::MAX, HangPhase::TflLoad);
        assert!(
            load.contains("no frame for 20 s, with no map, in tfl_load:"),
            "{load}"
        );
    }

    #[test]
    fn phase_guard_nests_and_restores_previous_phase() {
        static TEST_PHASE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _lock = TEST_PHASE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        PHASE.store(HangPhase::Idle as u8, Ordering::Relaxed);
        assert_eq!(current_phase(), HangPhase::Idle);

        {
            let _frame = enter_phase(HangPhase::SceneFrame);
            assert_eq!(current_phase(), HangPhase::SceneFrame);
            {
                let _prepare = enter_phase(HangPhase::TflPrepare);
                assert_eq!(current_phase(), HangPhase::TflPrepare);
            }
            assert_eq!(current_phase(), HangPhase::SceneFrame);
            {
                let _encode = enter_phase(HangPhase::TflEncode);
                assert_eq!(current_phase(), HangPhase::TflEncode);
            }
            assert_eq!(current_phase(), HangPhase::SceneFrame);
        }
        assert_eq!(current_phase(), HangPhase::Idle);

        for raw in 0u8..=17 {
            let phase = HangPhase::from_u8(raw);
            assert_eq!(phase as u8, raw);
            assert_eq!(phase.label().is_some(), raw != 0);
        }
        assert_eq!(HangPhase::from_u8(255), HangPhase::Idle);
    }

    #[test]
    fn a_signal_is_taken_once() {
        CAUGHT.store(2, Ordering::SeqCst);
        assert_eq!(take_signal(), Some(2));
        assert_eq!(take_signal(), None);
    }
}
