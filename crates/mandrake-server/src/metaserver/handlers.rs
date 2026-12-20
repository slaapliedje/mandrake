use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use mandrake_net::metaserver::crypto::{
    AuthType, CHALLENGE_SALT_LEN, DhKeyPair, SESSION_KEY_LEN, password_challenge_response,
    random_bytes,
};
use mandrake_net::metaserver::wire::{
    BUDDY_LIST_SLOTS, BuddyEntry, CHAT_FLAG_LOCAL_ECHO, ChatPacket, FrameSplitter, GameAuxData,
    GameListEntry, LoginPacket, MetaserverGameBlob, MetaserverPacket, MetaserverPlayerData,
    PLAYER_FLAG_GUEST, PlayerAuxData, PlayerListEntry, PlayerSearchEntry, ROOM_TOKEN_LEN,
    message_code, player_mode, verb,
};
use mandrake_net::player_data::until_nul;
use tracing::{info, warn};

use super::commands::execute_dot_command;
use super::config::{RECORDING_STREAM_ROOM_MASK, TICKS_PER_SECOND};
use super::state::{
    MetaserverState, RecordingAssembler, RoomGame, RoomPlayer, RoomState, player_display_name,
};
use super::transport::{
    ClientOutbox, LoginStage, RoomConnState, broadcast_packet, broadcast_removed_effects,
    generate_session_token,
};

pub(super) fn process_login_packet(
    packet: MetaserverPacket,
    stage: &mut LoginStage,
    splitter: &mut FrameSplitter,
    session_key: &mut Option<[u8; SESSION_KEY_LEN]>,
    outbox: &ClientOutbox,
    state: &Arc<Mutex<MetaserverState>>,
) -> bool {
    match packet {
        MetaserverPacket::Keepalive => true,
        MetaserverPacket::Logout => false,
        MetaserverPacket::SessionKey(client_pub) => {
            if !matches!(stage, LoginStage::AwaitFirst) {
                return false;
            }
            let server_dh = DhKeyPair::generate();
            outbox.send(&MetaserverPacket::SessionKey(server_dh.public_key));
            let key = server_dh.derive_session_key(&client_pub);
            *session_key = Some(key);
            splitter.set_session_key(Some(key));
            *stage = LoginStage::AwaitLogin;
            true
        }
        MetaserverPacket::Login(login_pkt) => {
            if !matches!(stage, LoginStage::AwaitFirst | LoginStage::AwaitLogin) {
                return false;
            }
            handle_login_request(*login_pkt, stage, outbox, state)
        }
        MetaserverPacket::PasswordResponse(response) => {
            let LoginStage::AwaitPassword {
                username,
                auth_type,
                salt,
                update_appearance,
                login_player_data,
            } = std::mem::replace(stage, LoginStage::Done)
            else {
                return false;
            };
            let auth_result = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                let key = username.to_ascii_lowercase();
                let valid = st.accounts_by_name.get(&key).copied().and_then(|uid| {
                    let acc = st.accounts_by_id.get(&uid)?;
                    let expected =
                        password_challenge_response(acc.password.as_bytes(), &salt, auth_type);
                    let ok = match auth_type {
                        AuthType::Legacy => response.as_slice() == expected.as_slice(),
                        AuthType::Plaintext => until_nul(&response) == until_nul(&expected),
                        AuthType::Md5 => {
                            until_nul(&response).eq_ignore_ascii_case(until_nul(&expected))
                        }
                    };
                    ok.then(|| (uid, acc.order_id, acc.username.clone()))
                });
                if let Some((user_id, _, _)) = &valid
                    && update_appearance
                    && let Ok(mut parsed) = MetaserverPlayerData::read(&login_player_data)
                    && let Some(acc) = st.accounts_by_id.get_mut(user_id)
                {
                    parsed.caste_index = acc.caste as u8;
                    acc.player_data = parsed;
                }
                valid
            };

            let Some((user_id, order_id, canonical_name)) = auth_result else {
                outbox.send(&MetaserverPacket::Message {
                    code: message_code::BAD_AUTH,
                    text: b"Invalid username or password.".to_vec(),
                });
                outbox.close_after_flush();
                return false;
            };

            let client_version_build = MetaserverPlayerData::read(&login_player_data)
                .ok()
                .map(|pd| (pd.version, pd.build));
            outbox.send(&MetaserverPacket::VersionCheckRequest);
            *stage = LoginStage::AwaitVersion {
                user_id,
                username: canonical_name,
                order_id,
                is_guest: false,
                client_version_build,
            };
            true
        }
        MetaserverPacket::VersionControl {
            game_version,
            build_number,
            ..
        } => {
            let LoginStage::AwaitVersion {
                user_id,
                username,
                order_id,
                is_guest,
                client_version_build,
            } = std::mem::replace(stage, LoginStage::Done)
            else {
                return false;
            };

            let (token, canonical_pkt, rooms) = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                let token = if is_guest {
                    st.push_pending_guest_id(user_id);
                    [0u8; ROOM_TOKEN_LEN]
                } else {
                    let tok = generate_session_token();
                    st.insert_session(tok, user_id, username, order_id, Instant::now());
                    tok
                };
                let canonical = if !is_guest && let Some(acc) = st.accounts_by_id.get(&user_id) {
                    let mut pd = acc.player_data.clone();
                    if let Some((ver, bld)) = client_version_build {
                        pd.version = ver;
                        pd.build = bld;
                    } else if game_version != 0 {
                        pd.version = game_version as u16;
                        pd.build = build_number as u16;
                    }
                    let raw = pd.to_bytes();
                    let aux = st.canonical_aux_for_account(acc, -1, raw.len());
                    Some(MetaserverPacket::SetPlayerDataFromServer { aux, data: raw })
                } else {
                    None
                };
                let rooms = st.room_list();
                (token, canonical, rooms)
            };

            outbox.send(&MetaserverPacket::LoginSuccessful {
                user_id,
                order_id,
                unused: 0,
                token,
            });
            if let Some(pkt) = canonical_pkt {
                outbox.send(&pkt);
            }
            outbox.send(&MetaserverPacket::RoomList(rooms));
            *stage = LoginStage::Done;
            true
        }
        _ => false,
    }
}

fn handle_login_request(
    login_pkt: LoginPacket,
    stage: &mut LoginStage,
    outbox: &ClientOutbox,
    state: &Arc<Mutex<MetaserverState>>,
) -> bool {
    let login_bytes = until_nul(&login_pkt.login_name);
    let username = String::from_utf8_lossy(login_bytes).into_owned();
    let is_guest = login_pkt.user_id < 0 || username.eq_ignore_ascii_case("guest");
    let raw_len = usize::from(login_pkt.player_data_length).min(login_pkt.player_data.len());
    let login_player_data = login_pkt.player_data[..raw_len].to_vec();

    if is_guest {
        let guest_id = {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.config.allow_guests {
                None
            } else {
                Some(st.alloc_guest_id())
            }
        };
        let Some(user_id) = guest_id else {
            outbox.send(&MetaserverPacket::Message {
                code: message_code::GUEST_NOT_ALLOWED,
                text: b"Guest login is not allowed.".to_vec(),
            });
            outbox.close_after_flush();
            return false;
        };
        outbox.send(&MetaserverPacket::VersionCheckRequest);
        *stage = LoginStage::AwaitVersion {
            user_id,
            username: if username.is_empty() {
                "Guest".to_string()
            } else {
                username
            },
            order_id: 0,
            is_guest: true,
            client_version_build: None,
        };
        return true;
    }

    let auth_type = if login_pkt.max_authentication_type >= 2 {
        AuthType::Md5
    } else {
        AuthType::Plaintext
    };
    // High-bit-set salt bytes ensure XOR with ASCII password bytes never creates an early NUL.
    let mut salt = random_bytes::<CHALLENGE_SALT_LEN>();
    for b in &mut salt {
        *b |= 0x80;
    }
    outbox.send(&MetaserverPacket::PasswordChallenge {
        auth_type: auth_type as u16,
        salt,
    });
    *stage = LoginStage::AwaitPassword {
        username,
        auth_type,
        salt,
        update_appearance: (login_pkt.flags & 1) != 0,
        login_player_data,
    };
    true
}

pub(super) fn process_room_packet(
    packet: MetaserverPacket,
    conn: &mut RoomConnState,
    splitter: &mut FrameSplitter,
    session_key: &mut Option<[u8; SESSION_KEY_LEN]>,
    outbox: &Arc<ClientOutbox>,
    state: &Arc<Mutex<MetaserverState>>,
) -> bool {
    match packet {
        MetaserverPacket::SessionKey(client_pub) => {
            if conn.dh_done || conn.logged_in {
                return false;
            }
            let server_dh = DhKeyPair::generate();
            outbox.send(&MetaserverPacket::SessionKey(server_dh.public_key));
            let key = server_dh.derive_session_key(&client_pub);
            *session_key = Some(key);
            splitter.set_session_key(Some(key));
            conn.dh_done = true;
            true
        }
        MetaserverPacket::RoomLogin { token, login } => {
            if conn.logged_in {
                return false;
            }
            handle_room_login(token, &login, conn, outbox, state)
        }
        MetaserverPacket::Keepalive => {
            // Only echo unsolicited client keepalives to prevent infinite ping-pong with peers
            // that immediately echo server keepalives.
            if conn.pending_pings == 0 {
                conn.pending_pings = 1;
                conn.last_ping_sent = Instant::now();
                outbox.send(&MetaserverPacket::Keepalive);
            } else {
                conn.pending_pings = 0;
            }
            true
        }
        MetaserverPacket::Logout => false,
        other => {
            if !conn.logged_in {
                return false;
            }
            handle_room_authenticated_packet(other, conn, outbox, state)
        }
    }
}

fn handle_room_login(
    token: [u8; ROOM_TOKEN_LEN],
    login: &[u8],
    conn: &mut RoomConnState,
    outbox: &Arc<ClientOutbox>,
    state: &Arc<Mutex<MetaserverState>>,
) -> bool {
    let login_str = String::from_utf8_lossy(until_nul(login)).into_owned();
    let now = Instant::now();

    enum LoginOutcome {
        Ok {
            user_id: u32,
            username: String,
            order_id: u16,
            is_guest: bool,
            max_players: u16,
            motd: Vec<u8>,
        },
        Reject {
            code: u32,
            text: &'static [u8],
        },
        CloseSilent,
    }

    let outcome = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        let resolved = if token == [0u8; ROOM_TOKEN_LEN] {
            if !st.config.allow_guests {
                Err((
                    message_code::GUEST_NOT_ALLOWED,
                    b"Guest login is not allowed.".as_slice(),
                ))
            } else {
                let guest_id = loop {
                    match st.pending_guest_ids.pop_front() {
                        Some(id) if !st.is_user_in_any_room(id) => break id,
                        Some(_) => continue,
                        None => break st.alloc_guest_id(),
                    }
                };
                let name = if login_str.is_empty() {
                    "Guest".to_string()
                } else {
                    login_str
                };
                Ok((guest_id, name, 0, true))
            }
        } else {
            match st.lookup_and_touch_session(&token, now) {
                None => Err((
                    message_code::INVALID_TOKEN,
                    b"Invalid session token.".as_slice(),
                )),
                Some(session) if st.is_user_in_any_room(session.user_id) => Err((
                    message_code::ALREADY_LOGGED_IN,
                    b"User is already logged in.".as_slice(),
                )),
                Some(session) => Ok((session.user_id, session.username, session.order_id, false)),
            }
        };

        match resolved {
            Err((code, text)) => LoginOutcome::Reject { code, text },
            Ok((user_id, username, order_id, is_guest)) => {
                if let Some(room) = st.rooms.get_mut(&conn.room_id) {
                    if room.occupied_seats() >= usize::from(room.config.max_players) {
                        LoginOutcome::Reject {
                            code: message_code::ROOM_FULL,
                            text: b"Room is full.",
                        }
                    } else {
                        room.pending_seats.insert(user_id, conn.conn_id);
                        let max_players = room.config.max_players;
                        let motd = room.config.motd.as_bytes().to_vec();
                        LoginOutcome::Ok {
                            user_id,
                            username,
                            order_id,
                            is_guest,
                            max_players,
                            motd,
                        }
                    }
                } else {
                    LoginOutcome::CloseSilent
                }
            }
        }
    };

    match outcome {
        LoginOutcome::CloseSilent => false,
        LoginOutcome::Reject { code, text } => {
            outbox.send(&MetaserverPacket::Message {
                code,
                text: text.to_vec(),
            });
            outbox.close_after_flush();
            false
        }
        LoginOutcome::Ok {
            user_id,
            username,
            order_id,
            is_guest,
            max_players,
            motd,
        } => {
            conn.user_id = user_id;
            conn.username = username;
            conn.order_id = order_id;
            conn.is_guest = is_guest;
            conn.seat_reserved = true;
            conn.logged_in = true;

            outbox.send(&MetaserverPacket::RoomLoginSuccessful {
                user_id,
                unused: 0,
                max_players_per_room: max_players,
                extra: Vec::new(),
            });
            outbox.send(&MetaserverPacket::Message {
                code: message_code::ROOM_LOGIN_OK,
                text: Vec::new(),
            });
            outbox.send(&MetaserverPacket::MessageOfTheDay(motd));
            true
        }
    }
}

fn handle_room_authenticated_packet(
    packet: MetaserverPacket,
    conn: &mut RoomConnState,
    outbox: &Arc<ClientOutbox>,
    state: &Arc<Mutex<MetaserverState>>,
) -> bool {
    match packet {
        MetaserverPacket::SetPlayerData(raw) => handle_set_player_data(raw, conn, outbox, state),
        MetaserverPacket::RequestFullUpdate => {
            send_full_room_update(conn, outbox, state);
            true
        }
        MetaserverPacket::SetPlayerMode { mode } => {
            let deaf = mode == player_mode::DEAF;
            conn.deaf = deaf;
            conn.last_rx = Instant::now();
            conn.pending_pings = 0;
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(room) = st.rooms.get_mut(&conn.room_id)
                && let Some(p) = room.players.get_mut(&conn.user_id)
                && p.conn_id == conn.conn_id
            {
                p.deaf = deaf;
            }
            true
        }
        MetaserverPacket::ChangeRoom { .. } => {
            let (effects, rooms) = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                let effects = if conn.seat_reserved || conn.joined_roster {
                    conn.seat_reserved = false;
                    conn.joined_roster = false;
                    st.remove_player_from_room(conn.room_id, conn.user_id, conn.conn_id)
                } else {
                    None
                };
                let rooms = st.room_list();
                (effects, rooms)
            };
            if let Some(effects) = effects {
                broadcast_removed_effects(effects);
            }
            outbox.send(&MetaserverPacket::RoomList(rooms));
            outbox.close_after_flush();
            false
        }
        MetaserverPacket::RoomBroadcast(raw) => {
            handle_room_broadcast(raw, conn, outbox, state);
            true
        }
        MetaserverPacket::DirectedData {
            target_id,
            sender_id: _,
            payload,
        } => {
            handle_directed_data(target_id, payload, conn, outbox, state);
            true
        }
        MetaserverPacket::GameData {
            port,
            order_index: _,
            game_data,
        } => {
            handle_game_data(port, game_data, conn, state);
            true
        }
        MetaserverPacket::RemoveGame => {
            handle_remove_game(conn, state);
            true
        }
        MetaserverPacket::PlayerSearchQuery { query } => {
            handle_player_search(&query, outbox, state);
            true
        }
        MetaserverPacket::BuddyQuery => {
            handle_buddy_query(conn, outbox, state);
            true
        }
        MetaserverPacket::OrderQuery => {
            handle_order_query(conn, outbox, state);
            true
        }
        MetaserverPacket::UpdateBuddy { player_id, action } => {
            handle_update_buddy(conn, player_id, action != 0, outbox, state);
            true
        }
        MetaserverPacket::PlayerInfoQuery { player_id } => {
            let reply = {
                let st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.build_player_info_reply(player_id)
            };
            outbox.send(&MetaserverPacket::PlayerInfoReply(Box::new(reply)));
            true
        }
        MetaserverPacket::UpdatePlayerInfo {
            city,
            state: region,
            country,
            quote,
        } => {
            if !conn.is_guest {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(acc) = st.accounts_by_id.get_mut(&conn.user_id) {
                    acc.city = String::from_utf8_lossy(until_nul(&city)).into_owned();
                    acc.state = String::from_utf8_lossy(until_nul(&region)).into_owned();
                    acc.country = String::from_utf8_lossy(until_nul(&country)).into_owned();
                    acc.quote = String::from_utf8_lossy(until_nul(&quote)).into_owned();
                }
            }
            true
        }
        MetaserverPacket::ResetGame => {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(room) = st.rooms.get_mut(&conn.room_id)
                && let Some(game) = room
                    .games
                    .values_mut()
                    .find(|g| g.host_user_id == conn.user_id && g.host_conn_id == conn.conn_id)
            {
                game.started_at = None;
                game.score_submitted = false;
                game.player_ids.clear();
                game.player_teams.clear();
                game.aux.seconds_remaining = 0;
            }
            conn.recording = None;
            true
        }
        MetaserverPacket::GamePlayerList {
            game_id,
            player_ids,
        } => {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(room) = st.rooms.get_mut(&conn.room_id)
                && let Some(game) = find_host_game_mut(room, game_id, conn.user_id, conn.conn_id)
            {
                game.player_ids = player_ids;
            }
            true
        }
        MetaserverPacket::GamePlayerTeams(teams) => {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(room) = st.rooms.get_mut(&conn.room_id)
                && let Some(game) =
                    find_host_game_mut(room, teams.game_id, conn.user_id, conn.conn_id)
            {
                game.player_teams = teams.teams;
            }
            true
        }
        MetaserverPacket::StartGame {
            time_limit_secs, ..
        } => {
            let broadcast = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.rooms.get_mut(&conn.room_id).and_then(|room| {
                    let entry =
                        find_host_game_mut(room, 0, conn.user_id, conn.conn_id).map(|game| {
                            game.time_limit_secs = time_limit_secs.max(0);
                            if game.started_at.is_none() {
                                game.started_at = Some(Instant::now());
                            }
                            let mut aux = game.live_aux();
                            aux.verb = verb::CHANGE as u8;
                            GameListEntry {
                                aux,
                                raw_data: game.raw_data.clone(),
                            }
                        })?;
                    let recipients = room.non_deaf_outboxes();
                    Some((recipients, MetaserverPacket::GameList(vec![entry])))
                })
            };
            if let Some((recipients, pkt)) = broadcast {
                broadcast_packet(&recipients, &pkt);
            }
            true
        }
        MetaserverPacket::GameScore(score) => {
            if conn.is_guest {
                return true;
            }
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            let authorized = st.rooms.get_mut(&conn.room_id).and_then(|room| {
                let room_type = room.config.room_type;
                let game = find_host_game_mut(room, score.game_id, conn.user_id, conn.conn_id)?;
                if game.started_at.is_none() || game.score_submitted {
                    return None;
                }
                let mut roster = BTreeSet::new();
                roster.insert(game.host_user_id);
                for &pid in &game.player_ids {
                    roster.insert(pid);
                }
                for team_entry in &game.player_teams {
                    roster.insert(team_entry.player_id);
                }
                game.score_submitted = true;
                Some((room_type, roster))
            });
            if let Some((room_type, roster)) = authorized {
                st.apply_game_score(room_type, &roster, &score);
            }
            true
        }
        MetaserverPacket::RecordingStreamHeader(chunk) => {
            handle_recording_header(chunk, conn, state);
            true
        }
        MetaserverPacket::RecordingStreamCommand(chunk) => {
            if let Some(rec) = conn.recording.as_mut() {
                rec.push_command(&chunk);
            }
            true
        }
        MetaserverPacket::RecordingStreamEnd { final_tick } => {
            handle_recording_end(final_tick, conn, state);
            true
        }
        MetaserverPacket::DataChunkReply(_) => true,
        _ => true,
    }
}

fn handle_set_player_data(
    raw: Vec<u8>,
    conn: &mut RoomConnState,
    outbox: &Arc<ClientOutbox>,
    state: &Arc<Mutex<MetaserverState>>,
) -> bool {
    let first_join = !conn.joined_roster;

    struct FirstJoinPackets {
        other_recipients: Vec<Arc<ClientOutbox>>,
        delta_pkt: MetaserverPacket,
        all_players: Vec<PlayerListEntry>,
        all_games: Vec<GameListEntry>,
        aux: PlayerAuxData,
        canonical_raw: Vec<u8>,
        buddies: [BuddyEntry; BUDDY_LIST_SLOTS],
        order_members: Vec<mandrake_net::metaserver::wire::OrderMember>,
    }

    enum SetOutcome {
        FirstJoin(Box<FirstJoinPackets>),
        Update {
            recipients: Vec<Arc<ClientOutbox>>,
            delta_pkt: MetaserverPacket,
        },
    }

    let outcome = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        let owns_seat = st.rooms.get(&conn.room_id).is_some_and(|room| {
            if first_join {
                room.pending_seats.get(&conn.user_id) == Some(&conn.conn_id)
            } else {
                room.players
                    .get(&conn.user_id)
                    .is_some_and(|p| p.conn_id == conn.conn_id)
            }
        });
        if !owns_seat {
            return false;
        }

        let (canonical_raw, aux) = if conn.is_guest {
            let mut pd = MetaserverPlayerData::read(&raw).unwrap_or_default();
            pd.caste_index = 0xff;
            if pd.name.is_empty() {
                pd.name = conn.username.as_bytes().to_vec();
            }
            let encoded = pd.to_bytes();
            let aux = PlayerAuxData {
                verb: if first_join { verb::ADD } else { verb::CHANGE },
                flags: PLAYER_FLAG_GUEST,
                ranking: 0,
                player_id: conn.user_id,
                room_id: i32::from(conn.room_id),
                caste_icon: 0xffff,
                player_data_length: encoded.len() as u16,
                order_id: 0,
                unused: 0,
            };
            (encoded, aux)
        } else if let Some(acc) = st.accounts_by_id.get_mut(&conn.user_id) {
            let mut pd =
                MetaserverPlayerData::read(&raw).unwrap_or_else(|_| acc.player_data.clone());
            pd.caste_index = acc.caste as u8;
            if pd.name.is_empty() {
                pd.name = acc.username.as_bytes().to_vec();
            }
            let encoded = pd.to_bytes();
            acc.player_data = pd;
            let aux = PlayerAuxData {
                verb: if first_join { verb::ADD } else { verb::CHANGE },
                flags: acc.flags,
                ranking: i32::from(acc.scores[0].points),
                player_id: acc.user_id,
                room_id: i32::from(conn.room_id),
                caste_icon: acc.caste as u16,
                player_data_length: encoded.len() as u16,
                order_id: acc.order_id,
                unused: 0,
            };
            (encoded, aux)
        } else {
            let aux = PlayerAuxData {
                verb: if first_join { verb::ADD } else { verb::CHANGE },
                flags: 0,
                ranking: 0,
                player_id: conn.user_id,
                room_id: i32::from(conn.room_id),
                caste_icon: 0,
                player_data_length: raw.len() as u16,
                order_id: conn.order_id,
                unused: 0,
            };
            (raw, aux)
        };

        let buddies = st.buddies_for(conn.user_id);
        let order_members = st.order_members_for(conn.order_id);

        let Some(room) = st.rooms.get_mut(&conn.room_id) else {
            return false;
        };

        let entry = RoomPlayer {
            conn_id: conn.conn_id,
            user_id: conn.user_id,
            username: conn.username.clone(),
            aux,
            raw_data: canonical_raw.clone(),
            deaf: conn.deaf,
            outbox: outbox.clone(),
        };

        if first_join {
            room.pending_seats.remove(&conn.user_id);
            let other_recipients = room.non_deaf_outboxes();
            let delta_pkt = MetaserverPacket::PlayerList(vec![PlayerListEntry {
                aux,
                raw_data: canonical_raw.clone(),
            }]);

            room.players.insert(conn.user_id, entry);
            conn.joined_roster = true;
            conn.seat_reserved = false;

            let all_players: Vec<PlayerListEntry> = room
                .players
                .values()
                .map(|p| {
                    let mut a = p.aux;
                    a.verb = verb::ADD;
                    PlayerListEntry {
                        aux: a,
                        raw_data: p.raw_data.clone(),
                    }
                })
                .collect();
            let all_games: Vec<GameListEntry> = room
                .games
                .values()
                .map(|g| {
                    let mut a = g.live_aux();
                    a.verb = verb::ADD as u8;
                    GameListEntry {
                        aux: a,
                        raw_data: g.raw_data.clone(),
                    }
                })
                .collect();

            SetOutcome::FirstJoin(Box::new(FirstJoinPackets {
                other_recipients,
                delta_pkt,
                all_players,
                all_games,
                aux,
                canonical_raw,
                buddies,
                order_members,
            }))
        } else {
            room.players.insert(conn.user_id, entry);
            let recipients = room.non_deaf_outboxes();
            let delta_pkt = MetaserverPacket::PlayerList(vec![PlayerListEntry {
                aux,
                raw_data: canonical_raw,
            }]);
            SetOutcome::Update {
                recipients,
                delta_pkt,
            }
        }
    };

    match outcome {
        SetOutcome::FirstJoin(pkt) => {
            broadcast_packet(&pkt.other_recipients, &pkt.delta_pkt);
            outbox.send(&MetaserverPacket::PlayerList(pkt.all_players));
            outbox.send(&MetaserverPacket::GameList(pkt.all_games));
            outbox.send(&MetaserverPacket::SetPlayerDataFromServer {
                aux: pkt.aux,
                data: pkt.canonical_raw,
            });
            outbox.send(&MetaserverPacket::BuddyList(pkt.buddies));
            outbox.send(&MetaserverPacket::OrderMemberList(pkt.order_members));
            true
        }
        SetOutcome::Update {
            recipients,
            delta_pkt,
        } => {
            broadcast_packet(&recipients, &delta_pkt);
            true
        }
    }
}

fn send_full_room_update(
    conn: &RoomConnState,
    outbox: &Arc<ClientOutbox>,
    state: &Arc<Mutex<MetaserverState>>,
) {
    let snapshot = {
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(room) = st.rooms.get(&conn.room_id) else {
            return;
        };
        let all_players: Vec<PlayerListEntry> = room
            .players
            .values()
            .map(|p| {
                let mut a = p.aux;
                a.verb = verb::ADD;
                PlayerListEntry {
                    aux: a,
                    raw_data: p.raw_data.clone(),
                }
            })
            .collect();
        let all_games: Vec<GameListEntry> = room
            .games
            .values()
            .map(|g| {
                let mut a = g.live_aux();
                a.verb = verb::ADD as u8;
                GameListEntry {
                    aux: a,
                    raw_data: g.raw_data.clone(),
                }
            })
            .collect();
        let buddies = st.buddies_for(conn.user_id);
        let order_members = st.order_members_for(conn.order_id);
        let rooms = st.room_list();
        (all_players, all_games, buddies, order_members, rooms)
    };

    let (all_players, all_games, buddies, order_members, rooms) = snapshot;
    outbox.send(&MetaserverPacket::PlayerList(all_players));
    outbox.send(&MetaserverPacket::GameList(all_games));
    outbox.send(&MetaserverPacket::BuddyList(buddies));
    outbox.send(&MetaserverPacket::OrderMemberList(order_members));
    outbox.send(&MetaserverPacket::RoomList(rooms));
}

fn handle_room_broadcast(
    raw: Vec<u8>,
    conn: &RoomConnState,
    outbox: &Arc<ClientOutbox>,
    state: &Arc<Mutex<MetaserverState>>,
) {
    let Ok(mut chat) = ChatPacket::read(&raw) else {
        return;
    };
    if !conn.joined_roster {
        return;
    }
    chat.sender_id = conn.user_id;
    let msg_text = String::from_utf8_lossy(until_nul(&chat.message)).into_owned();
    if let Some(cmd_line) = msg_text.trim().strip_prefix('.') {
        let reply = execute_dot_command(cmd_line, conn, state);
        outbox.send(&MetaserverPacket::MessageOfTheDay(reply.into_bytes()));
        return;
    }

    let broadcast = {
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(room) = st.rooms.get(&conn.room_id) else {
            return;
        };
        let Some(sender) = room.players.get(&conn.user_id) else {
            return;
        };
        chat.sender_name = player_display_name(sender).into_bytes();
        let recipients = room.non_deaf_outboxes();
        (recipients, MetaserverPacket::RoomBroadcast(chat.to_bytes()))
    };
    broadcast_packet(&broadcast.0, &broadcast.1);
}

fn handle_directed_data(
    target_id: u32,
    payload: Vec<u8>,
    conn: &RoomConnState,
    outbox: &Arc<ClientOutbox>,
    state: &Arc<Mutex<MetaserverState>>,
) {
    let real_sender = conn.user_id;
    let (target_outbox, sender_name) = {
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        let target_outbox = st
            .rooms
            .get(&conn.room_id)
            .and_then(|r| r.players.get(&target_id))
            .or_else(|| st.find_online_player(target_id).map(|(_, p)| p))
            .map(|p| p.outbox.clone());
        let sender_name = st
            .rooms
            .get(&conn.room_id)
            .and_then(|r| r.players.get(&real_sender))
            .map(player_display_name)
            .unwrap_or_else(|| conn.username.clone());
        (target_outbox, sender_name)
    };

    let Some(target_outbox) = target_outbox else {
        outbox.send(&MetaserverPacket::MessageOfTheDay(
            b"Player not found.".to_vec(),
        ));
        return;
    };

    if let Ok(mut chat) = ChatPacket::read(&payload) {
        let orig_flags = chat.flags;
        chat.sender_id = real_sender;
        chat.target_id = target_id;
        chat.sender_name = sender_name.into_bytes();

        let mut for_target = chat.clone();
        for_target.flags = orig_flags & !CHAT_FLAG_LOCAL_ECHO;
        target_outbox.send(&MetaserverPacket::DirectedData {
            target_id,
            sender_id: real_sender,
            payload: for_target.to_bytes(),
        });

        if target_id != real_sender {
            let mut for_sender = chat;
            for_sender.flags = orig_flags | CHAT_FLAG_LOCAL_ECHO;
            outbox.send(&MetaserverPacket::DirectedData {
                target_id,
                sender_id: real_sender,
                payload: for_sender.to_bytes(),
            });
        }
    } else {
        target_outbox.send(&MetaserverPacket::DirectedData {
            target_id,
            sender_id: real_sender,
            payload,
        });
    }
}

fn handle_game_data(
    port: u16,
    game_data: Vec<u8>,
    conn: &RoomConnState,
    state: &Arc<Mutex<MetaserverState>>,
) {
    let broadcast = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        let existing_id = st.rooms.get(&conn.room_id).and_then(|r| {
            r.games
                .values()
                .find(|g| g.host_user_id == conn.user_id && g.host_conn_id == conn.conn_id)
                .map(|g| g.game_id)
        });

        let (game_id, is_new) = match existing_id {
            Some(id) => (id, false),
            None => (st.alloc_game_id(), true),
        };

        let time_limit_secs = MetaserverGameBlob::read(&game_data)
            .ok()
            .map_or(0, |b| b.parameters.time_limit.max(0) / TICKS_PER_SECOND);

        let Some(room) = st.rooms.get_mut(&conn.room_id) else {
            return;
        };

        let prev = room.games.get(&game_id);
        let started_at = prev.and_then(|g| g.started_at);
        let score_submitted = prev.is_some_and(|g| g.score_submitted);
        let player_ids = prev.map(|g| g.player_ids.clone()).unwrap_or_default();
        let player_teams = prev.map(|g| g.player_teams.clone()).unwrap_or_default();

        let aux = GameAuxData {
            game_id,
            host_ip: conn.peer_ip,
            port,
            verb: if is_new {
                verb::ADD as u8
            } else {
                verb::CHANGE as u8
            },
            game_version: 0,
            seconds_remaining: 0,
            creating_player_id: conn.user_id,
            game_data_length: game_data.len() as u16,
            unused_16: [0; 2],
            unused_18: [0; 8],
        };

        let game = RoomGame {
            game_id,
            host_user_id: conn.user_id,
            host_conn_id: conn.conn_id,
            aux,
            raw_data: game_data.clone(),
            time_limit_secs,
            started_at,
            score_submitted,
            player_ids,
            player_teams,
        };
        let live_aux = game.live_aux();
        room.games.insert(game_id, game);

        let recipients = room.non_deaf_outboxes();
        let pkt = MetaserverPacket::GameList(vec![GameListEntry {
            aux: live_aux,
            raw_data: game_data,
        }]);
        (recipients, pkt)
    };

    broadcast_packet(&broadcast.0, &broadcast.1);
}

fn handle_remove_game(conn: &mut RoomConnState, state: &Arc<Mutex<MetaserverState>>) {
    conn.recording = None;
    let broadcast = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(room) = st.rooms.get_mut(&conn.room_id) else {
            return;
        };
        let game_id = room
            .games
            .values()
            .find(|g| g.host_user_id == conn.user_id && g.host_conn_id == conn.conn_id)
            .map(|g| g.game_id);
        let Some(gid) = game_id else {
            return;
        };
        let Some(mut game) = room.games.remove(&gid) else {
            return;
        };
        game.aux.verb = verb::DELETE as u8;
        game.aux.game_data_length = 0;
        let recipients = room.non_deaf_outboxes();
        let pkt = MetaserverPacket::GameList(vec![GameListEntry {
            aux: game.aux,
            raw_data: Vec::new(),
        }]);
        (recipients, pkt)
    };
    broadcast_packet(&broadcast.0, &broadcast.1);
}

fn handle_player_search(
    query: &[u8],
    outbox: &Arc<ClientOutbox>,
    state: &Arc<Mutex<MetaserverState>>,
) {
    let needle = String::from_utf8_lossy(until_nul(query)).to_ascii_lowercase();
    let results = {
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        let mut results = Vec::new();
        for (&room_id, room) in &st.rooms {
            for p in room.players.values() {
                let display = player_display_name(p).to_ascii_lowercase();
                let team = MetaserverPlayerData::read(&p.raw_data)
                    .ok()
                    .map(|pd| String::from_utf8_lossy(&pd.team_name).to_ascii_lowercase())
                    .unwrap_or_default();
                if needle.is_empty()
                    || display.contains(&needle)
                    || team.contains(&needle)
                    || p.username.to_ascii_lowercase().contains(&needle)
                {
                    let mut aux = p.aux;
                    aux.verb = verb::ADD;
                    results.push(PlayerSearchEntry {
                        room_id: room_id as u32,
                        aux,
                        raw_data: p.raw_data.clone(),
                    });
                }
            }
        }
        results
    };
    outbox.send(&MetaserverPacket::PlayerSearchReply(results));
}

fn handle_buddy_query(
    conn: &RoomConnState,
    outbox: &Arc<ClientOutbox>,
    state: &Arc<Mutex<MetaserverState>>,
) {
    let results = {
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        let buddies = st.buddies_for(conn.user_id);
        let mut results = Vec::new();
        for slot in buddies {
            if slot.player_id == 0 {
                continue;
            }
            if let Some((room_id, p)) = st.find_online_player(slot.player_id) {
                let mut aux = p.aux;
                aux.verb = verb::ADD;
                results.push(PlayerSearchEntry {
                    room_id: room_id as u32,
                    aux,
                    raw_data: p.raw_data.clone(),
                });
            }
        }
        results
    };
    outbox.send(&MetaserverPacket::BuddyQueryReply(results));
}

fn handle_order_query(
    conn: &RoomConnState,
    outbox: &Arc<ClientOutbox>,
    state: &Arc<Mutex<MetaserverState>>,
) {
    let results = {
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        let mut results = Vec::new();
        if conn.order_id != 0 {
            for (&room_id, room) in &st.rooms {
                for p in room.players.values() {
                    if p.aux.order_id == conn.order_id {
                        let mut aux = p.aux;
                        aux.verb = verb::ADD;
                        results.push(PlayerSearchEntry {
                            room_id: room_id as u32,
                            aux,
                            raw_data: p.raw_data.clone(),
                        });
                    }
                }
            }
        }
        results
    };
    outbox.send(&MetaserverPacket::OrderQueryReply(results));
}

fn handle_update_buddy(
    conn: &RoomConnState,
    target_id: u32,
    add: bool,
    outbox: &Arc<ClientOutbox>,
    state: &Arc<Mutex<MetaserverState>>,
) {
    if conn.is_guest || target_id == 0 || target_id == conn.user_id {
        return;
    }
    let my_list = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.accounts_by_id.contains_key(&conn.user_id) {
            return;
        }
        if add && !st.accounts_by_id.contains_key(&target_id) {
            return;
        }
        let list = st
            .buddies
            .entry(conn.user_id)
            .or_insert([BuddyEntry::default(); BUDDY_LIST_SLOTS]);
        if add {
            insert_buddy_slot(list, target_id, 1);
        } else {
            remove_buddy_slot(list, target_id);
        }
        *list
    };

    outbox.send(&MetaserverPacket::BuddyList(my_list));
}

fn insert_buddy_slot(list: &mut [BuddyEntry; BUDDY_LIST_SLOTS], player_id: u32, buddy_type: u8) {
    if let Some(existing) = list.iter_mut().find(|e| e.player_id == player_id) {
        existing.buddy_type = buddy_type;
        return;
    }
    if let Some(empty) = list.iter_mut().find(|e| e.player_id == 0) {
        *empty = BuddyEntry {
            player_id,
            buddy_type,
            padding: [0; 3],
        };
    }
}

fn remove_buddy_slot(list: &mut [BuddyEntry; BUDDY_LIST_SLOTS], player_id: u32) {
    for entry in list.iter_mut() {
        if entry.player_id == player_id {
            *entry = BuddyEntry::default();
        }
    }
}

fn handle_recording_header(
    chunk: Vec<u8>,
    conn: &mut RoomConnState,
    state: &Arc<Mutex<MetaserverState>>,
) {
    let target = {
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(room) = st.rooms.get(&conn.room_id) else {
            return;
        };
        let enabled = st.config.recordings_dir.is_some()
            && (room.config.flags & RECORDING_STREAM_ROOM_MASK) == RECORDING_STREAM_ROOM_MASK;
        if !enabled {
            return;
        }
        let game_id = room
            .games
            .values()
            .find(|g| {
                g.host_user_id == conn.user_id
                    && g.host_conn_id == conn.conn_id
                    && g.started_at.is_some()
            })
            .map(|g| g.game_id);
        game_id.map(|gid| (gid, st.config.max_recording_bytes))
    };
    let Some((game_id, max_bytes)) = target else {
        return;
    };
    let rec = conn
        .recording
        .get_or_insert_with(|| RecordingAssembler::new(game_id, max_bytes));
    if rec.game_id == 0 {
        rec.game_id = game_id;
    }
    rec.push_header(&chunk);
}

fn handle_recording_end(
    final_tick: u32,
    conn: &mut RoomConnState,
    state: &Arc<Mutex<MetaserverState>>,
) {
    let Some(rec) = conn.recording.take() else {
        return;
    };
    let dir = {
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        st.config.recordings_dir.clone()
    };
    let Some(dir) = dir else {
        return;
    };
    match rec.finish_and_write(&dir, final_tick) {
        Ok(Some(path)) => info!("metaserver: saved streamed recording {}", path.display()),
        Ok(None) => warn!("metaserver: discarded empty or oversized recording stream"),
        Err(err) => warn!("metaserver: failed to write streamed recording: {err}"),
    }
}

fn find_host_game_mut(
    room: &mut RoomState,
    game_id: u32,
    host_user_id: u32,
    host_conn_id: u64,
) -> Option<&mut RoomGame> {
    if game_id != 0 {
        return room
            .games
            .get_mut(&game_id)
            .filter(|g| g.host_user_id == host_user_id && g.host_conn_id == host_conn_id);
    }
    room.games
        .values_mut()
        .find(|g| g.host_user_id == host_user_id && g.host_conn_id == host_conn_id)
}
