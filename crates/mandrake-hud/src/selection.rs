//! How the local player relates to a unit: the engine's monster evaluation, shared by the
//! selection input and the control bar's inventory buttons.

use mandrake_sim::engine_rng::EngineWorld;

pub const EVAL_CONTROLLED: u8 = 1;
pub const EVAL_ALLIED: u8 = 2;
pub const EVAL_OWNED: u8 = 4;

pub const PALETTE_ALLY: u32 = 0x1000_0000;

pub fn evaluate_monster(w: &EngineWorld, i: usize) -> u8 {
    let m = &w.monsters[i];
    if !w.teams_are_allied(w.local_team(), m.team) {
        return 0;
    }
    let o = u8::from(m.owner == w.local_player);
    let mut e = if w.players.local_without_team(w.local_player) {
        4 * o + 1
    } else {
        5 * o
    };
    if m.flags & PALETTE_ALLY != 0 || w.mode == 0 {
        e &= !1;
    }
    e | EVAL_ALLIED
}
