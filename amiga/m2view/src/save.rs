//! Saving a game in progress, as the client's `app/recording.rs` and `app/save_game.rs`: the
//! game's film so far (its start and the player's commands), with a header and a snapshot.

use mandrake_common::FourCC;
use mandrake_rec::saved_game::{SavedGameHeader, Snapshot};
use mandrake_rec::writer::{NewGameData, Recorder, SoloNewGame};
use mandrake_rec::{CommandPacket, Recording};
use mandrake_sim::Simulation;

use m2soft::fast::Frame16;

/// The film of the game being played: what a saved game is made of.
pub struct LiveRec {
    recorder: Recorder,
}

impl LiveRec {
    /// A solo game of `mesh` just set up (the client's `start_recording` for one); from here on
    /// the sim keeps the player's commands.
    pub fn solo(sim: &mut Simulation, mesh: FourCC, difficulty: i16) -> Self {
        let game = NewGameData::solo(&SoloNewGame {
            mesh,
            difficulty,
            seed: sim.sync_snapshot.0,
            options: sim.game_option_flags(),
            plugins: Vec::new(),
        });
        let recorder = Recorder::new(game, &sim.carried_initializers);
        sim.recorded_commands = Some(Vec::new());
        sim.recording_ended = false;
        Self { recorder }
    }

    /// A game restored from the saved game `save`: its film carries on from the save's commands.
    pub fn restored(sim: &mut Simulation, save: &[u8]) -> Option<Self> {
        let rec = Recording::from_bytes(save).ok()?;
        let at = mandrake_rec::header::data_offset(save);
        let mut game = save.get(at..).and_then(NewGameData::from_header)?;
        game.0[0..2].copy_from_slice(&2u16.to_be_bytes());
        let mut recorder = Recorder::new(game, &rec.header.monster_initializers);
        for c in rec.iter_commands() {
            recorder.record_packet(c);
        }
        sim.recorded_commands = Some(Vec::new());
        sim.recording_ended = false;
        Some(Self { recorder })
    }

    /// The saved game of the game so far.
    pub fn saved_game(
        &self,
        sim: &Simulation,
        header: &SavedGameHeader,
        snapshot: &Snapshot,
    ) -> Vec<u8> {
        let mut recorder = self.recorder.clone();
        let commands: &[CommandPacket] = sim.recorded_commands.as_deref().unwrap_or_default();
        for c in commands {
            recorder.record_packet(c);
        }
        recorder.saved_game(sim.current_tick, &header.to_bytes(), &snapshot.to_bytes())
    }
}

/// The saved game's snapshot from the rows `top..top + height` of `frame` (the world view).
pub fn snapshot(frame: &Frame16, top: usize, height: usize) -> Snapshot {
    let w = frame.width as usize;
    let rows = &frame.screen_pixels()[top * w..(top + height) * w];
    let mut rgba = Vec::with_capacity(rows.len() * 4);
    for &p in rows {
        let (r, g, b) = ((p >> 11) & 31, (p >> 5) & 63, p & 31);
        rgba.extend([
            ((r << 3) | (r >> 2)) as u8,
            ((g << 2) | (g >> 4)) as u8,
            ((b << 3) | (b >> 2)) as u8,
            0xff,
        ]);
    }
    mandrake_hud::snapshot::snapshot_of_frame(
        (w as u32, height as u32),
        &rgba,
        (0, 0, w as u32, height as u32),
    )
}
