use std::collections::BTreeMap;

use crate::game_kind::GameKind;
use crate::metaserver::crypto::{
    AuthType, DhKeyPair, SESSION_KEY_LEN, password_challenge_response,
};
use crate::metaserver::wire::{
    BUDDY_LIST_SLOTS, BuddyEntry, ChatPacket, DEFAULT_LOGIN_PORT, FrameSplitter, GameListEntry,
    GamePlayerTeams, GameScorePacket, HostProxyConnect, LoginPacket, MetaserverGameBlob,
    MetaserverPacket, MetaserverPlayerData, MetaserverWireError, OrderMember, PROTOCOL_VERSION,
    PlayerAuxData, PlayerInfoReply, PlayerListEntry, PlayerSearchEntry, ROOM_TOKEN_LEN, RoomInfo,
    message_code, verb,
};
use crate::player_data::{
    BUILD_NUMBER, GAMEPLAY_VERSION, M3_BUILD_NUMBER, M3_PLAYER_VERSION, TFL_BUILD_NUMBER,
    TFL_PLAYER_VERSION,
};

pub const KEEPALIVE_INTERVAL_MS: u64 = 180_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginConfig {
    pub login_host: String,
    pub login_port: u16,
    pub login: Vec<u8>,
    pub password: Vec<u8>,
    pub guest: bool,
    pub update_appearance: bool,
    pub player_data: MetaserverPlayerData,
    pub language: u32,
    pub game_kind: GameKind,
}

impl Default for LoginConfig {
    fn default() -> Self {
        Self {
            login_host: String::new(),
            login_port: DEFAULT_LOGIN_PORT,
            login: Vec::new(),
            password: Vec::new(),
            guest: false,
            update_appearance: false,
            player_data: MetaserverPlayerData::default(),
            language: 0,
            game_kind: GameKind::Myth2,
        }
    }
}

impl LoginConfig {
    pub fn with_game_kind(mut self, game_kind: GameKind) -> Self {
        self.game_kind = game_kind;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomTarget {
    pub room_id: i16,
    pub host: String,
    pub port: u16,
    pub room_type: i16,
    pub room_flags: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientPhase {
    LoginDhWait,
    LoginAuthWait,
    LoginReady,
    RoomDhWait { room_id: i16 },
    RoomLoginWait { room_id: i16 },
    InRoom { room_id: i16 },
    Disconnected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetaserverEvent {
    LoggedIn {
        user_id: u32,
        order_id: u16,
    },
    RoomList(Vec<RoomInfo>),
    ConnectRoom(RoomTarget),
    RoomEntered {
        room_id: i16,
        user_id: u32,
        max_players_per_room: u16,
    },
    CanonicalPlayerData {
        aux: PlayerAuxData,
        data: Vec<u8>,
    },
    Motd(Vec<u8>),
    PlayerList(Vec<PlayerListEntry>),
    GameList(Vec<GameListEntry>),
    RoomChat(ChatPacket),
    RoomBroadcastRaw(Vec<u8>),
    Whisper {
        sender_id: u32,
        target_id: u32,
        chat: ChatPacket,
    },
    DirectedRaw {
        sender_id: u32,
        target_id: u32,
        payload: Vec<u8>,
    },
    ServerMessage {
        code: u32,
        text: Vec<u8>,
    },
    ServerNotice {
        code: u32,
        text: Vec<u8>,
    },
    BuddyList([BuddyEntry; BUDDY_LIST_SLOTS]),
    OrderMemberList(Vec<OrderMember>),
    PlayerSearchReply(Vec<PlayerSearchEntry>),
    BuddyQueryReply(Vec<PlayerSearchEntry>),
    OrderQueryReply(Vec<PlayerSearchEntry>),
    GameSearchReply(Vec<GameListEntry>),
    PlayerInfoReply(Box<PlayerInfoReply>),
    UpdateInfo {
        major: u32,
        minor: u32,
        patch: u16,
        build: u16,
        extra: Vec<u8>,
    },
    UrlPrompt {
        header_extra: [u8; 4],
        message: Vec<u8>,
        url: Vec<u8>,
    },
    HostProxyConnect(HostProxyConnect),
    DataChunkRequest {
        file_type: u32,
        offset: u32,
        length: u32,
        salt: u32,
    },
    ProtocolError(MetaserverWireError),
    Disconnected,
}

#[derive(Debug, Clone)]
pub struct MetaserverClient {
    config: LoginConfig,
    phase: ClientPhase,
    splitter: FrameSplitter,
    out: Vec<u8>,
    dh: DhKeyPair,
    session_key: Option<[u8; SESSION_KEY_LEN]>,
    user_id: Option<u32>,
    order_id: u16,
    room_token: Option<[u8; ROOM_TOKEN_LEN]>,
    raw_player_data: Vec<u8>,
    player_data: MetaserverPlayerData,
    max_players_per_room: u16,
    rooms: Vec<RoomInfo>,
    players: BTreeMap<u32, PlayerListEntry>,
    games: BTreeMap<u32, GameListEntry>,
    buddies: [BuddyEntry; BUDDY_LIST_SLOTS],
    order_members: Vec<OrderMember>,
    motd: Option<Vec<u8>>,
    hosting_game: bool,
    recording_stream_enabled: bool,
    last_tx_ms: u64,
}

impl MetaserverClient {
    pub fn new(config: LoginConfig, now_ms: u64) -> Self {
        Self::with_keypair(config, DhKeyPair::generate(), now_ms)
    }

    pub fn with_keypair(config: LoginConfig, dh: DhKeyPair, now_ms: u64) -> Self {
        let raw_player_data = config.player_data.to_bytes();
        let player_data = config.player_data.clone();
        let mut client = Self {
            config,
            phase: ClientPhase::LoginDhWait,
            splitter: FrameSplitter::new(),
            out: Vec::new(),
            dh,
            session_key: None,
            user_id: None,
            order_id: 0,
            room_token: None,
            raw_player_data,
            player_data,
            max_players_per_room: 0,
            rooms: Vec::new(),
            players: BTreeMap::new(),
            games: BTreeMap::new(),
            buddies: [BuddyEntry::default(); BUDDY_LIST_SLOTS],
            order_members: Vec::new(),
            motd: None,
            hosting_game: false,
            recording_stream_enabled: false,
            last_tx_ms: now_ms,
        };
        client.queue_packet(&MetaserverPacket::SessionKey(dh.public_key), now_ms);
        client
    }

    pub fn phase(&self) -> ClientPhase {
        self.phase
    }

    pub fn user_id(&self) -> Option<u32> {
        self.user_id
    }

    pub fn order_id(&self) -> u16 {
        self.order_id
    }

    pub fn room_token(&self) -> Option<&[u8; ROOM_TOKEN_LEN]> {
        self.room_token.as_ref()
    }

    pub fn current_room_id(&self) -> Option<i16> {
        match self.phase {
            ClientPhase::RoomDhWait { room_id }
            | ClientPhase::RoomLoginWait { room_id }
            | ClientPhase::InRoom { room_id } => Some(room_id),
            _ => None,
        }
    }

    pub fn current_room(&self) -> Option<&RoomInfo> {
        let id = self.current_room_id()?;
        self.rooms.iter().find(|r| r.room_id == id)
    }

    pub fn rooms(&self) -> &[RoomInfo] {
        &self.rooms
    }

    pub fn players(&self) -> &BTreeMap<u32, PlayerListEntry> {
        &self.players
    }

    pub fn games(&self) -> &BTreeMap<u32, GameListEntry> {
        &self.games
    }

    pub fn buddies(&self) -> &[BuddyEntry; BUDDY_LIST_SLOTS] {
        &self.buddies
    }

    pub fn order_members(&self) -> &[OrderMember] {
        &self.order_members
    }

    pub fn motd(&self) -> Option<&[u8]> {
        self.motd.as_deref()
    }

    pub fn player_data(&self) -> &MetaserverPlayerData {
        &self.player_data
    }

    pub fn max_players_per_room(&self) -> u16 {
        self.max_players_per_room
    }

    pub fn is_hosting_game(&self) -> bool {
        self.hosting_game
    }

    pub fn recording_stream_enabled(&self) -> bool {
        self.recording_stream_enabled
    }

    pub fn set_recording_stream_enabled(&mut self, enabled: bool) {
        self.recording_stream_enabled = enabled;
    }

    pub fn receive(&mut self, bytes: &[u8]) {
        if self.phase != ClientPhase::Disconnected {
            self.splitter.push(bytes);
        }
    }

    pub fn take_outgoing(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.out)
    }

    pub fn peek_outgoing(&self) -> &[u8] {
        &self.out
    }

    pub fn consume_outgoing(&mut self, n: usize) {
        let n = n.min(self.out.len());
        if n == self.out.len() {
            self.out.clear();
        } else if n > 0 {
            self.out.drain(..n);
        }
    }

    pub fn connection_lost(&mut self) -> MetaserverEvent {
        self.phase = ClientPhase::Disconnected;
        self.hosting_game = false;
        self.recording_stream_enabled = false;
        MetaserverEvent::Disconnected
    }

    pub fn connect_room(&mut self, room_id: i16, now_ms: u64) -> Option<RoomTarget> {
        self.connect_room_with_keypair(room_id, DhKeyPair::generate(), now_ms)
    }

    pub fn connect_room_with_keypair(
        &mut self,
        room_id: i16,
        dh: DhKeyPair,
        now_ms: u64,
    ) -> Option<RoomTarget> {
        self.room_token?;
        let room = *self.rooms.iter().find(|r| r.room_id == room_id)?;
        let target = RoomTarget {
            room_id: room.room_id,
            host: room.resolve_host(&self.config.login_host),
            port: room.port,
            room_type: room.room_type,
            room_flags: room.room_flags,
        };
        self.splitter.reset();
        self.out.clear();
        self.session_key = None;
        self.dh = dh;
        self.players.clear();
        self.games.clear();
        self.motd = None;
        self.hosting_game = false;
        self.recording_stream_enabled = false;
        self.phase = ClientPhase::RoomDhWait { room_id };
        self.queue_packet(&MetaserverPacket::SessionKey(dh.public_key), now_ms);
        Some(target)
    }

    pub fn send_change_room(&mut self, room_id: i16, now_ms: u64) -> bool {
        if !self.is_in_room() {
            return false;
        }
        self.queue_packet(&MetaserverPacket::ChangeRoom { room_id }, now_ms);
        true
    }

    pub fn send_room_chat(&mut self, chat: &ChatPacket, now_ms: u64) -> bool {
        if !self.is_in_room() {
            return false;
        }
        self.queue_packet(&MetaserverPacket::RoomBroadcast(chat.to_bytes()), now_ms);
        true
    }

    pub fn send_whisper(&mut self, target_id: u32, chat: &ChatPacket, now_ms: u64) -> bool {
        if !self.is_in_room() {
            return false;
        }
        let sender_id = self.user_id.unwrap_or(0);
        self.queue_packet(
            &MetaserverPacket::DirectedData {
                target_id,
                sender_id,
                payload: chat.to_bytes(),
            },
            now_ms,
        );
        true
    }

    pub fn add_game(
        &mut self,
        port: u16,
        order_index: u16,
        blob: &MetaserverGameBlob,
        now_ms: u64,
    ) -> bool {
        if !self.is_in_room() {
            return false;
        }
        self.queue_packet(
            &MetaserverPacket::GameData {
                port,
                order_index,
                game_data: blob.to_bytes(),
            },
            now_ms,
        );
        self.hosting_game = true;
        true
    }

    pub fn update_game(
        &mut self,
        port: u16,
        order_index: u16,
        blob: &MetaserverGameBlob,
        now_ms: u64,
    ) -> bool {
        if !self.is_in_room() || !self.hosting_game {
            return false;
        }
        self.queue_packet(
            &MetaserverPacket::GameData {
                port,
                order_index,
                game_data: blob.to_bytes(),
            },
            now_ms,
        );
        true
    }

    pub fn remove_game(&mut self, now_ms: u64) -> bool {
        if !self.is_in_room() || !self.hosting_game {
            return false;
        }
        self.queue_packet(&MetaserverPacket::RemoveGame, now_ms);
        self.hosting_game = false;
        self.recording_stream_enabled = false;
        true
    }

    pub fn set_player_data(&mut self, data: &MetaserverPlayerData, now_ms: u64) -> bool {
        self.player_data = data.clone();
        self.raw_player_data = data.to_bytes();
        if !self.is_in_room() {
            return false;
        }
        let raw = self.raw_player_data.clone();
        self.queue_packet(&MetaserverPacket::SetPlayerData(raw), now_ms);
        true
    }

    pub fn set_in_game(&mut self, in_game: bool, now_ms: u64) -> bool {
        let mut updated = self.player_data.clone();
        updated.in_game = u16::from(in_game);
        self.set_player_data(&updated, now_ms)
    }

    pub fn set_player_mode(&mut self, mode: u16, now_ms: u64) -> bool {
        if !self.is_in_room() {
            return false;
        }
        self.queue_packet(&MetaserverPacket::SetPlayerMode { mode }, now_ms);
        true
    }

    pub fn request_full_update(&mut self, now_ms: u64) -> bool {
        if !self.is_in_room() {
            return false;
        }
        self.queue_packet(&MetaserverPacket::RequestFullUpdate, now_ms);
        true
    }

    pub fn search_players(&mut self, query: &[u8], now_ms: u64) -> bool {
        if !self.is_in_room() {
            return false;
        }
        self.queue_packet(
            &MetaserverPacket::PlayerSearchQuery {
                query: query.to_vec(),
            },
            now_ms,
        );
        true
    }

    pub fn query_buddies(&mut self, now_ms: u64) -> bool {
        if !self.is_in_room() {
            return false;
        }
        self.queue_packet(&MetaserverPacket::BuddyQuery, now_ms);
        true
    }

    pub fn query_order(&mut self, now_ms: u64) -> bool {
        if !self.is_in_room() {
            return false;
        }
        self.queue_packet(&MetaserverPacket::OrderQuery, now_ms);
        true
    }

    pub fn update_buddy(&mut self, player_id: u32, add: bool, now_ms: u64) -> bool {
        if !self.is_in_room() {
            return false;
        }
        self.queue_packet(
            &MetaserverPacket::UpdateBuddy {
                player_id,
                action: u32::from(add),
            },
            now_ms,
        );
        true
    }

    pub fn query_player_info(&mut self, player_id: u32, now_ms: u64) -> bool {
        if !self.is_in_room() {
            return false;
        }
        self.queue_packet(&MetaserverPacket::PlayerInfoQuery { player_id }, now_ms);
        true
    }

    pub fn update_player_info(
        &mut self,
        city: &[u8],
        state: &[u8],
        country: &[u8],
        quote: &[u8],
        now_ms: u64,
    ) -> bool {
        if !self.is_in_room() {
            return false;
        }
        self.queue_packet(
            &MetaserverPacket::UpdatePlayerInfo {
                city: city.to_vec(),
                state: state.to_vec(),
                country: country.to_vec(),
                quote: quote.to_vec(),
            },
            now_ms,
        );
        true
    }

    pub fn reset_game_scoring(&mut self, now_ms: u64) -> bool {
        if !self.is_in_room() || !self.hosting_game {
            return false;
        }
        self.queue_packet(&MetaserverPacket::ResetGame, now_ms);
        true
    }

    pub fn send_game_player_list(&mut self, game_id: u32, player_ids: &[u32], now_ms: u64) -> bool {
        if !self.is_in_room() {
            return false;
        }
        self.queue_packet(
            &MetaserverPacket::GamePlayerList {
                game_id,
                player_ids: player_ids.to_vec(),
            },
            now_ms,
        );
        true
    }

    pub fn send_game_player_teams(&mut self, teams: GamePlayerTeams, now_ms: u64) -> bool {
        if !self.is_in_room() {
            return false;
        }
        self.queue_packet(&MetaserverPacket::GamePlayerTeams(teams), now_ms);
        true
    }

    pub fn send_start_game(&mut self, time_limit_secs: i32, now_ms: u64) -> bool {
        if !self.is_in_room() {
            return false;
        }
        self.queue_packet(
            &MetaserverPacket::StartGame {
                time_limit_secs,
                unused: [0; 8],
            },
            now_ms,
        );
        true
    }

    pub fn send_game_score(&mut self, score: GameScorePacket, now_ms: u64) -> bool {
        if !self.is_in_room() {
            return false;
        }
        self.queue_packet(&MetaserverPacket::GameScore(Box::new(score)), now_ms);
        true
    }

    pub fn send_recording_header(&mut self, bytes: &[u8], now_ms: u64) -> bool {
        if !self.is_in_room() || !self.hosting_game || !self.recording_stream_enabled {
            return false;
        }
        self.queue_packet(
            &MetaserverPacket::RecordingStreamHeader(bytes.to_vec()),
            now_ms,
        );
        true
    }

    pub fn send_recording_command(&mut self, bytes: &[u8], now_ms: u64) -> bool {
        if !self.is_in_room() || !self.hosting_game || !self.recording_stream_enabled {
            return false;
        }
        self.queue_packet(
            &MetaserverPacket::RecordingStreamCommand(bytes.to_vec()),
            now_ms,
        );
        true
    }

    pub fn send_recording_end(&mut self, final_tick: u32, now_ms: u64) -> bool {
        if !self.is_in_room() || !self.hosting_game || !self.recording_stream_enabled {
            return false;
        }
        self.queue_packet(&MetaserverPacket::RecordingStreamEnd { final_tick }, now_ms);
        true
    }

    pub fn send_data_chunk_reply(&mut self, words: [u32; 4], now_ms: u64) -> bool {
        if self.phase == ClientPhase::Disconnected {
            return false;
        }
        self.queue_packet(&MetaserverPacket::DataChunkReply(words), now_ms);
        true
    }

    pub fn logout(&mut self, now_ms: u64) {
        if self.phase != ClientPhase::Disconnected {
            self.queue_packet(&MetaserverPacket::Logout, now_ms);
            self.phase = ClientPhase::Disconnected;
            self.hosting_game = false;
            self.recording_stream_enabled = false;
        }
    }

    pub fn poll(&mut self, now_ms: u64) -> Vec<MetaserverEvent> {
        let mut events = Vec::new();
        while self.phase != ClientPhase::Disconnected {
            let raw = match self.splitter.next_frame() {
                Ok(Some(raw)) => raw,
                Ok(None) => break,
                Err(err) => {
                    self.phase = ClientPhase::Disconnected;
                    events.push(MetaserverEvent::ProtocolError(err));
                    events.push(MetaserverEvent::Disconnected);
                    return events;
                }
            };
            let packet = match MetaserverPacket::decode_raw(&raw) {
                Ok(p) => p,
                Err(err) => {
                    events.push(MetaserverEvent::ProtocolError(err));
                    continue;
                }
            };
            self.handle_packet(packet, now_ms, &mut events);
        }

        if self.should_send_keepalive(now_ms) {
            self.queue_packet(&MetaserverPacket::Keepalive, now_ms);
        }

        events
    }

    fn is_in_room(&self) -> bool {
        matches!(self.phase, ClientPhase::InRoom { .. })
    }

    fn should_send_keepalive(&self, now_ms: u64) -> bool {
        matches!(
            self.phase,
            ClientPhase::LoginAuthWait
                | ClientPhase::LoginReady
                | ClientPhase::RoomLoginWait { .. }
                | ClientPhase::InRoom { .. }
        ) && now_ms.saturating_sub(self.last_tx_ms) >= KEEPALIVE_INTERVAL_MS
    }

    fn queue_packet(&mut self, packet: &MetaserverPacket, now_ms: u64) {
        if let Ok(frame) = packet.encode(self.session_key.as_ref()) {
            self.out.extend_from_slice(&frame);
            self.last_tx_ms = now_ms;
        }
    }

    fn handle_packet(
        &mut self,
        packet: MetaserverPacket,
        now_ms: u64,
        events: &mut Vec<MetaserverEvent>,
    ) {
        match packet {
            MetaserverPacket::SessionKey(peer_pub) => {
                let key = self.dh.derive_session_key(&peer_pub);
                self.session_key = Some(key);
                self.splitter.set_session_key(Some(key));
                match self.phase {
                    ClientPhase::LoginDhWait => {
                        self.phase = ClientPhase::LoginAuthWait;
                        let login = LoginPacket::new_for_kind(
                            self.config.game_kind,
                            &self.config.login,
                            self.config.guest,
                            self.config.update_appearance,
                            &self.raw_player_data,
                        );
                        self.queue_packet(&MetaserverPacket::Login(Box::new(login)), now_ms);
                    }
                    ClientPhase::RoomDhWait { room_id } => {
                        self.phase = ClientPhase::RoomLoginWait { room_id };
                        if let Some(token) = self.room_token {
                            self.queue_packet(
                                &MetaserverPacket::RoomLogin {
                                    token,
                                    login: self.config.login.clone(),
                                },
                                now_ms,
                            );
                        }
                        let raw = self.raw_player_data.clone();
                        self.queue_packet(&MetaserverPacket::SetPlayerData(raw), now_ms);
                    }
                    _ => {}
                }
            }
            MetaserverPacket::PasswordChallenge { auth_type, salt } => {
                // A metaserver may challenge guests too; they answer with no password.
                let password: &[u8] = if self.config.guest {
                    b""
                } else {
                    &self.config.password
                };
                match AuthType::from_u16(auth_type) {
                    Ok(kind) => {
                        let response = password_challenge_response(password, &salt, kind);
                        self.queue_packet(&MetaserverPacket::PasswordResponse(response), now_ms);
                    }
                    Err(e) => events.push(MetaserverEvent::ProtocolError(e.into())),
                }
            }
            MetaserverPacket::VersionCheckRequest => {
                let (game_version, build_number) = match self.config.game_kind {
                    GameKind::Tfl => (u32::from(TFL_PLAYER_VERSION), u32::from(TFL_BUILD_NUMBER)),
                    GameKind::Myth2 => (u32::from(GAMEPLAY_VERSION), u32::from(BUILD_NUMBER)),
                    GameKind::Myth3 => (u32::from(M3_PLAYER_VERSION), u32::from(M3_BUILD_NUMBER)),
                };
                self.queue_packet(
                    &MetaserverPacket::VersionControl {
                        protocol_version: PROTOCOL_VERSION,
                        game_version,
                        language: self.config.language,
                        build_number,
                    },
                    now_ms,
                );
            }
            MetaserverPacket::LoginSuccessful {
                user_id,
                order_id,
                token,
                ..
            } => {
                self.user_id = Some(user_id);
                self.order_id = order_id;
                self.room_token = Some(token);
                if self.phase == ClientPhase::LoginAuthWait {
                    self.phase = ClientPhase::LoginReady;
                }
                events.push(MetaserverEvent::LoggedIn { user_id, order_id });
            }
            MetaserverPacket::SetPlayerDataFromServer { aux, data } => {
                self.raw_player_data = data.clone();
                if let Ok(parsed) = MetaserverPlayerData::read(&data) {
                    self.player_data = parsed;
                }
                events.push(MetaserverEvent::CanonicalPlayerData { aux, data });
            }
            MetaserverPacket::RoomList(rooms) => {
                self.rooms = rooms.clone();
                events.push(MetaserverEvent::RoomList(rooms));
            }
            MetaserverPacket::RoomLoginSuccessful {
                user_id,
                max_players_per_room,
                ..
            } => {
                if user_id != 0 {
                    self.user_id = Some(user_id);
                }
                self.max_players_per_room = max_players_per_room;
                let room_id = self.current_room_id().unwrap_or(0);
                let already_in_room = self.is_in_room();
                self.phase = ClientPhase::InRoom { room_id };
                if !already_in_room {
                    events.push(MetaserverEvent::RoomEntered {
                        room_id,
                        user_id: self.user_id.unwrap_or(user_id),
                        max_players_per_room,
                    });
                }
            }
            MetaserverPacket::Message { code, text } => {
                if code == message_code::ROOM_LOGIN_OK
                    && let ClientPhase::RoomLoginWait { room_id } = self.phase
                {
                    self.phase = ClientPhase::InRoom { room_id };
                    events.push(MetaserverEvent::RoomEntered {
                        room_id,
                        user_id: self.user_id.unwrap_or(0),
                        max_players_per_room: self.max_players_per_room,
                    });
                }
                events.push(MetaserverEvent::ServerMessage { code, text });
            }
            MetaserverPacket::ServerNotice { code, text } => {
                events.push(MetaserverEvent::ServerNotice { code, text });
            }
            MetaserverPacket::MessageOfTheDay(text) => {
                self.motd = Some(text.clone());
                events.push(MetaserverEvent::Motd(text));
            }
            MetaserverPacket::PlayerList(entries) => {
                for entry in &entries {
                    match entry.aux.verb {
                        verb::DELETE => {
                            self.players.remove(&entry.aux.player_id);
                        }
                        verb::ADD | verb::CHANGE => {
                            self.players.insert(entry.aux.player_id, entry.clone());
                        }
                        _ => {}
                    }
                }
                events.push(MetaserverEvent::PlayerList(entries));
            }
            MetaserverPacket::GameList(entries) => {
                for entry in &entries {
                    match u16::from(entry.aux.verb) {
                        verb::DELETE => {
                            self.games.remove(&entry.aux.game_id);
                        }
                        verb::ADD | verb::CHANGE => {
                            self.games.insert(entry.aux.game_id, entry.clone());
                        }
                        _ => {}
                    }
                }
                events.push(MetaserverEvent::GameList(entries));
            }
            MetaserverPacket::RoomBroadcast(raw) => match ChatPacket::read(&raw) {
                Ok(chat) => events.push(MetaserverEvent::RoomChat(chat)),
                Err(_) => events.push(MetaserverEvent::RoomBroadcastRaw(raw)),
            },
            MetaserverPacket::DirectedData {
                target_id,
                sender_id,
                payload,
            } => match ChatPacket::read(&payload) {
                Ok(chat) => events.push(MetaserverEvent::Whisper {
                    sender_id,
                    target_id,
                    chat,
                }),
                Err(_) => events.push(MetaserverEvent::DirectedRaw {
                    sender_id,
                    target_id,
                    payload,
                }),
            },
            MetaserverPacket::Keepalive => {
                self.queue_packet(&MetaserverPacket::Keepalive, now_ms);
            }
            MetaserverPacket::BuddyList(entries) => {
                self.buddies = entries;
                events.push(MetaserverEvent::BuddyList(entries));
            }
            MetaserverPacket::OrderMemberList(members) => {
                self.order_members = members.clone();
                events.push(MetaserverEvent::OrderMemberList(members));
            }
            MetaserverPacket::PlayerSearchReply(entries) => {
                events.push(MetaserverEvent::PlayerSearchReply(entries));
            }
            MetaserverPacket::BuddyQueryReply(entries) => {
                events.push(MetaserverEvent::BuddyQueryReply(entries));
            }
            MetaserverPacket::OrderQueryReply(entries) => {
                events.push(MetaserverEvent::OrderQueryReply(entries));
            }
            MetaserverPacket::GameSearchReply(entries) => {
                events.push(MetaserverEvent::GameSearchReply(entries));
            }
            MetaserverPacket::PlayerInfoReply(info) => {
                events.push(MetaserverEvent::PlayerInfoReply(info));
            }
            MetaserverPacket::UpdateInfo {
                major,
                minor,
                patch,
                build,
                extra,
            } => {
                events.push(MetaserverEvent::UpdateInfo {
                    major,
                    minor,
                    patch,
                    build,
                    extra,
                });
            }
            MetaserverPacket::Url {
                header_extra,
                message,
                url,
            } => {
                events.push(MetaserverEvent::UrlPrompt {
                    header_extra,
                    message,
                    url,
                });
            }
            MetaserverPacket::HostProxyConnect(proxy) => {
                events.push(MetaserverEvent::HostProxyConnect(proxy));
            }
            MetaserverPacket::DataChunkRequest {
                file_type,
                offset,
                length,
                salt,
            } => {
                events.push(MetaserverEvent::DataChunkRequest {
                    file_type,
                    offset,
                    length,
                    salt,
                });
            }
            _ => {}
        }
    }
}
