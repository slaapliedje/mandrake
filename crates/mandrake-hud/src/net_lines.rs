//! The console lines of a network game: chat and who left.

use mandrake_sim::Simulation;
use mandrake_sim::ally::AllianceChange;

pub const STRING_HOST_LOST: usize = 20;
pub const STRING_PLAYER_LEFT: usize = 7;

pub fn networking_string(strings: &[Vec<u8>], index: usize, arg: &[u8]) -> Vec<u8> {
    let text = strings.get(index).cloned().unwrap_or_default();
    match text.windows(2).position(|w| w == b"%s") {
        Some(at) => [&text[..at], arg, &text[at + 2..]].concat(),
        None => text,
    }
}

pub fn dropped_players(sim: &Simulation) -> Vec<usize> {
    sim.commands_by_tick
        .get(&sim.current_tick)
        .into_iter()
        .flatten()
        .filter(|c| c.command_type == mandrake_rec::CommandType::DropPlayer)
        .map(|c| usize::from(sim.command_player(c.player_index)))
        .collect()
}

pub fn chats(sim: &Simulation) -> Vec<(i16, u16, Vec<u8>)> {
    sim.commands_by_tick
        .get(&sim.current_tick)
        .into_iter()
        .flatten()
        .filter(|c| c.command_type == mandrake_rec::CommandType::Chat)
        .filter_map(|c| {
            let (flags, text) = crate::command_bar::chat_command_parts(&c.raw_payload)?;
            let player = sim.command_player(c.player_index);
            Some((i16::from(player as i8), flags, text.to_vec()))
        })
        .collect()
}

pub fn chat_shown(sim: &Simulation, sender: i16, flags: u16) -> (bool, Option<u16>) {
    let mode = sim.engine.mode;
    let local_team = sim.engine.local_team();
    let sender_team = usize::try_from(sender)
        .ok()
        .and_then(|s| sim.engine.players.players.get(s))
        .map_or(-1, |p| i16::from(p.team));

    let team = flags & 1 != 0;
    let shown = !team || mode == 0 || (mode == 1 && local_team == -1) || sender_team == local_team;
    if !shown {
        return (false, None);
    }
    let options = sim.game_setup.as_ref().map_or(0, |g| g.options);
    let sound = (mode != 0).then(|| {
        let tfl_co_op =
            mandrake_common::game_options::TFL | mandrake_common::game_options::COOPERATIVE;
        if options & tfl_co_op == tfl_co_op && mode == 1 {
            0x15
        } else {
            0x15 + u16::from(team)
        }
    });
    (true, sound)
}

/// Sends a typed chat line to the network game.
pub fn queue_chat(sim: &mut Simulation, team: bool, text: &[u8]) {
    let data = crate::command_bar::chat_command_data(team, text);
    sim.local_commands.push(mandrake_sim::QueuedCommand::Packet(
        mandrake_rec::CommandPacket::parse(0, 0xff, crate::command_bar::CHAT_COMMAND, &data),
    ));
}

/// The alliances made and broken since the last call, each with its console line, if it has one.
pub fn take_alliance_lines(
    sim: &mut Simulation,
    strings: &[Vec<u8>],
    names: &[(mandrake_session::Text, mandrake_session::Text)],
) -> Vec<(AllianceChange, Option<Vec<u8>>)> {
    let w = &mut sim.engine;
    let changes = std::mem::take(&mut w.alliance_changes);
    let (local, mode) = (w.local_team(), w.mode);
    changes
        .into_iter()
        .map(|c| {
            let name = |t| crate::console::team_display_name(&w.players.teams, names, t);
            let line = crate::console::alliance_line(strings, &c, local, mode, name);
            (c, line)
        })
        .collect()
}
