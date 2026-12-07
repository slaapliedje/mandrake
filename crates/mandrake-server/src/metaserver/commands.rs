use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use mandrake_net::metaserver::wire::MetaserverGameBlob;

use super::state::{MetaserverState, player_display_name};
use super::transport::RoomConnState;

pub(super) fn execute_dot_command(
    cmd_line: &str,
    conn: &RoomConnState,
    state: &Arc<Mutex<MetaserverState>>,
) -> String {
    let mut parts = cmd_line.splitn(2, char::is_whitespace);
    let cmd = parts.next().unwrap_or("").to_ascii_lowercase();
    let arg = parts.next().unwrap_or("").trim();

    match cmd.as_str() {
        "help" => "Commands: .help .time .userid [name] .caste [name] .whereami .gameinfo .who"
            .to_string(),
        "time" => format_utc_now(),
        "userid" => {
            let st = state.lock().unwrap_or_else(|e| e.into_inner());
            if arg.is_empty() {
                let name = st
                    .rooms
                    .get(&conn.room_id)
                    .and_then(|r| r.players.get(&conn.user_id))
                    .map(player_display_name)
                    .unwrap_or_else(|| conn.username.clone());
                format!("User ID for {name}: {}", conn.user_id)
            } else {
                let needle = arg.to_ascii_lowercase();
                let mut matches = Vec::new();
                for (&rid, room) in &st.rooms {
                    for p in room.players.values() {
                        let name = player_display_name(p);
                        if name.to_ascii_lowercase().contains(&needle)
                            || p.username.to_ascii_lowercase().contains(&needle)
                        {
                            matches.push(format!("{name}: {} (room {rid})", p.user_id));
                        }
                    }
                }
                if matches.is_empty() {
                    format!("No online player matching {arg:?}.")
                } else {
                    matches.join(", ")
                }
            }
        }
        "caste" => {
            let st = state.lock().unwrap_or_else(|e| e.into_inner());
            if arg.is_empty() {
                let (name, caste) = st
                    .rooms
                    .get(&conn.room_id)
                    .and_then(|r| r.players.get(&conn.user_id))
                    .map(|p| (player_display_name(p), p.aux.caste_icon as i16))
                    .unwrap_or_else(|| (conn.username.clone(), -1));
                format!("Caste for {name}: {caste}")
            } else {
                let needle = arg.to_ascii_lowercase();
                for room in st.rooms.values() {
                    for p in room.players.values() {
                        let name = player_display_name(p);
                        if name.to_ascii_lowercase().contains(&needle)
                            || p.username.to_ascii_lowercase().contains(&needle)
                        {
                            return format!("Caste for {name}: {}", p.aux.caste_icon as i16);
                        }
                    }
                }
                format!("No online player matching {arg:?}.")
            }
        }
        "whereami" => {
            let st = state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(room) = st.rooms.get(&conn.room_id) {
                format!(
                    "Room {} (type {}, flags {}): {}/{} players, {} games",
                    room.config.room_id,
                    room.config.room_type,
                    room.config.flags,
                    room.players.len(),
                    room.config.max_players,
                    room.games.len()
                )
            } else {
                format!("Room {}", conn.room_id)
            }
        }
        "gameinfo" => {
            let st = state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(room) = st.rooms.get(&conn.room_id) else {
                return "No active games in this room.".to_string();
            };
            if room.games.is_empty() {
                return "No active games in this room.".to_string();
            }
            let lines: Vec<String> = room
                .games
                .values()
                .map(|g| {
                    if let Ok(blob) = MetaserverGameBlob::read(&g.raw_data) {
                        let gname = String::from_utf8_lossy(&blob.game_name);
                        let mname = String::from_utf8_lossy(&blob.map_name);
                        format!(
                            "Game #{}: {} on {} ({} players, port {})",
                            g.game_id, gname, mname, blob.player_count, g.aux.port
                        )
                    } else {
                        format!("Game #{} (port {})", g.game_id, g.aux.port)
                    }
                })
                .collect();
            lines.join(" | ")
        }
        "who" => {
            let st = state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(room) = st.rooms.get(&conn.room_id) else {
                return "0 players in room.".to_string();
            };
            let names: Vec<String> = room
                .players
                .values()
                .map(|p| format!("{} ({})", player_display_name(p), p.user_id))
                .collect();
            format!(
                "{} player(s) in room {}: {}",
                names.len(),
                conn.room_id,
                names.join(", ")
            )
        }
        _ => format!("Unknown command .{cmd}. Try .help."),
    }
}

fn format_utc_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    let (year, month, day) = civil_from_days(days);
    format!("Server time: {year:04}-{month:02}-{day:02} {hour:02}:{min:02}:{sec:02} UTC")
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_date_matches_epoch() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_000), (2024, 10, 4));
    }
}
