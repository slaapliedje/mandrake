use mandrake_hud::snapshot::black;
pub(crate) use mandrake_hud::snapshot::snapshot_of_frame;
use mandrake_rec::saved_game::{SavedGameHeader, Snapshot};
use mandrake_rec::writer::Recorder;
use tracing::{info, warn};

use super::ClientApp;

pub(crate) enum SnapshotUse {
    Prompt,
    Save(PendingSave),
}

pub(crate) struct PendingSave {
    pub(crate) name: Vec<u8>,
    line: &'static str,
    recorder: Recorder,
    end_tick: u32,
    header: SavedGameHeader,
}

pub(crate) enum SnapshotTaken {
    Prompt(Snapshot),
    Save {
        name: Vec<u8>,
        data: Vec<u8>,
        line: &'static str,
    },
}

impl ClientApp {
    fn recorder_now(&self) -> Option<Recorder> {
        let recording = self.recording.as_ref()?;
        let commands = self.sim.recorded_commands.as_deref().unwrap_or_default();
        Some(recording.recorder_with(commands))
    }

    fn saved_game_header(&self) -> SavedGameHeader {
        let observer = self
            .camera_control
            .observer(&self.observer, self.camera_frame());
        let cached = self
            .hud
            .as_ref()
            .map(|hud| hud.console_lines.cached())
            .unwrap_or_default();
        mandrake_hud::snapshot::saved_game_header(&observer, cached)
    }

    pub(crate) fn want_snapshot(&mut self) {
        self.snapshot_wanted = Some(SnapshotUse::Prompt);
    }

    pub(crate) fn saved_game_now(&self) -> Option<Vec<u8>> {
        let recorder = self.recorder_now()?;
        let snapshot = self.snapshot.clone().unwrap_or_else(black);
        let header = self.saved_game_header().to_bytes();
        Some(recorder.saved_game(self.sim.current_tick, &header, &snapshot.to_bytes()))
    }

    pub(crate) fn save_named(&mut self, name: Vec<u8>, line: &'static str) {
        let Some(recorder) = self.recorder_now() else {
            warn!("{line:?} not made: this map isn't recorded");
            return;
        };
        let save = PendingSave {
            name,
            line,
            recorder,
            end_tick: self.sim.current_tick,
            header: self.saved_game_header(),
        };
        self.snapshot_wanted = Some(SnapshotUse::Save(save));
    }

    pub(crate) fn snapshot_drawn(&mut self, snapshot: Option<Snapshot>) {
        let Some(wanted) = self.snapshot_wanted.take() else {
            return;
        };
        let snapshot = snapshot.unwrap_or_else(|| {
            warn!("snapshot: the frame couldn't be read: a black one");
            black()
        });
        info!("snapshot: drawn at tick {}", self.sim.current_tick);
        self.snapshot_taken = Some(match wanted {
            SnapshotUse::Prompt => {
                self.snapshot = Some(snapshot.clone());
                SnapshotTaken::Prompt(snapshot)
            }
            SnapshotUse::Save(save) => SnapshotTaken::Save {
                data: save.recorder.saved_game(
                    save.end_tick,
                    &save.header.to_bytes(),
                    &snapshot.to_bytes(),
                ),
                name: save.name,
                line: save.line,
            },
        });
    }

    pub(crate) fn take_snapshot(&mut self) -> Option<SnapshotTaken> {
        self.snapshot_taken.take()
    }

    pub(crate) fn world_rect(&self, window: (u32, u32)) -> (u32, u32, u32, u32) {
        let (logical_w, logical_h) = self.ui.logical;
        let ((_, height), (_, top)) = crate::interface_setup::world_frame(logical_w, logical_h);
        let scale = |v: i32| -> u32 {
            (i64::from(v.max(0)) * i64::from(window.1) / i64::from(logical_h.max(1))) as u32
        };
        let (top, height) = (scale(top), scale(height));
        (
            0,
            top.min(window.1),
            window.0,
            height.min(window.1 - top.min(window.1)).max(1),
        )
    }

    pub(crate) fn print_line(&mut self, line: &str) {
        let now = crate::media::local_time(self.sim.current_tick);
        if let Some(hud) = self.hud.as_mut() {
            hud.print_game_sound_line(line, now);
        }
    }

    pub(crate) fn set_console_cache(&mut self, lines: Vec<crate::console::ConsoleLine>) {
        if let Some(hud) = self.hud.as_mut() {
            hud.console_lines.set_cached(lines);
        }
    }
}
