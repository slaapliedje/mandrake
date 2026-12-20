use std::collections::{BTreeMap, BTreeSet, VecDeque};

use mandrake_net::game_description::{FLAG_PASSWORD, GAME_NAME_MAX, GameDescription, Plugin};
use mandrake_net::game_kind::GameKind;
pub use mandrake_net::metaserver::client::{LoginConfig, MetaserverEvent, RoomTarget};
use mandrake_net::metaserver::crypto::{decode_saved_password, encode_saved_password};
pub use mandrake_net::metaserver::wire::{
    BUDDY_LIST_SLOTS, BuddyEntry, CHAT_FLAG_LOCAL_ECHO, CHAT_FLAG_WHISPER, ChatPacket,
    DEFAULT_LOGIN_PORT, GameListEntry, GamePlayerTeams, GameScorePacket, HostProxyConnect,
    MetaserverGameBlob, MetaserverPlayerData, OrderMember, PLAYER_FLAG_ADMIN, PLAYER_FLAG_GUEST,
    PLAYER_FLAG_SPECIAL_RANK, PlayerAuxData, PlayerInfoReply, PlayerListEntry, PlayerSearchEntry,
    RoomInfo, SCORE_DATUM_COUNT, message_code, player_mode, verb,
};
use mandrake_net::player_data::{Appearance, until_nul};

use crate::chat_commands::{VERSION_LINE, format_userid_line};
use crate::net::{
    DataChecksums, TflExternalPlugin, description_valid, invalid_game_text, missing_plugins,
    other_game_text, tfl_data_text,
};
use crate::text::Text;

pub const DEFAULT_METASERVER_PLUGIN: &str = "bagrada metaserver";
pub const DEFAULT_METASERVER_HOST: &str = "meta.bagrada.net";
pub const DEFAULT_SERVER_LABEL: &str = "Default";
pub const BUDDY_ORDER_REFRESH_INTERVAL_MS: u64 = 60_000;
pub const STARTUP_JOIN_WAIT_MS: u64 = 3_000;

pub const SPECIAL_MAX_RANK: i16 = 800;

pub const ROOM_TYPE_UNRANKED: i16 = 0;
pub const ROOM_TYPE_RANKED: i16 = 1;
pub const ROOM_TYPE_TOURNAMENT: i16 = 2;

pub const ROOM_FLAG_LOCKED: u16 = 0x0004;

pub use mandrake_net::game_description::{
    FLAG_CLOSED as GAME_FLAG_CLOSED, FLAG_IN_PROGRESS as GAME_FLAG_IN_PROGRESS,
    FLAG_MIDGAME_ALLOWED as GAME_FLAG_MIDGAME_ALLOWED,
};

const ROOM_CHAT_CAPACITY: usize = 512;
const DISCONNECTED_NOTICE: &[u8] = b"Connection to metaserver lost.";

#[derive(Clone, PartialEq, Eq)]
pub struct MetaserverSettings {
    pub plugin: String,
    pub login: Text,
    pub encoded_password: Vec<u8>,
    pub save_password: bool,
    pub update_appearance: bool,
    pub last_room: Option<i16>,
    pub host_override: Option<String>,
    pub use_metaserver: bool,
}

impl std::fmt::Debug for MetaserverSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MetaserverSettings")
            .field("plugin", &self.plugin)
            .field("login", &self.login)
            .field("encoded_password", &"<REDACTED>")
            .field("save_password", &self.save_password)
            .field("update_appearance", &self.update_appearance)
            .field("last_room", &self.last_room)
            .field("host_override", &self.host_override)
            .field("use_metaserver", &self.use_metaserver)
            .finish()
    }
}

impl Default for MetaserverSettings {
    fn default() -> Self {
        Self {
            plugin: DEFAULT_METASERVER_PLUGIN.to_string(),
            login: Text::default(),
            encoded_password: Vec::new(),
            save_password: false,
            update_appearance: false,
            last_room: None,
            host_override: None,
            use_metaserver: true,
        }
    }
}

impl MetaserverSettings {
    pub fn set_password_plaintext(&mut self, password: &[u8]) {
        self.encoded_password = encode_saved_password(password);
    }

    pub fn password_plaintext(&self) -> Vec<u8> {
        decode_saved_password(&self.encoded_password)
    }

    pub fn clear_password(&mut self) {
        self.encoded_password.clear();
    }

    pub fn is_guest(&self) -> bool {
        self.login.0.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetaserverPlugin {
    pub name: String,
    pub host: String,
    pub port: u16,
}

impl MetaserverPlugin {
    pub fn from_host_spec(name: impl Into<String>, host_spec: &str) -> Self {
        let (host, port) = parse_host_port(host_spec, DEFAULT_LOGIN_PORT);
        Self {
            name: name.into(),
            host,
            port,
        }
    }
}

pub fn parse_host_port(spec: &str, default_port: u16) -> (String, u16) {
    let trimmed = spec.trim();
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((host, after)) = rest.split_once(']')
            && !host.is_empty()
        {
            if after.is_empty() {
                return (host.to_string(), default_port);
            }
            if let Some(port_str) = after.strip_prefix(':')
                && let Ok(port) = port_str.parse::<u16>()
                && port != 0
            {
                return (host.to_string(), port);
            }
        }
        return (trimmed.to_string(), default_port);
    }
    if let Some((host, port_str)) = trimmed.rsplit_once(':')
        && !host.contains(':')
        && let Ok(port) = port_str.parse::<u16>()
        && port != 0
    {
        return (host.to_string(), port);
    }
    (trimmed.to_string(), default_port)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetaserverConfig {
    pub settings: MetaserverSettings,
    pub installed_plugins: Vec<MetaserverPlugin>,
    pub active_plugin: Option<String>,
    pub default_host: String,
    pub default_port: u16,
    pub room_names: BTreeMap<i16, Text>,
}

impl Default for MetaserverConfig {
    fn default() -> Self {
        Self {
            settings: MetaserverSettings::default(),
            installed_plugins: Vec::new(),
            active_plugin: Some(DEFAULT_METASERVER_PLUGIN.to_string()),
            default_host: String::new(),
            default_port: DEFAULT_LOGIN_PORT,
            room_names: BTreeMap::new(),
        }
    }
}

impl MetaserverConfig {
    pub fn active_endpoint(&self) -> (String, u16) {
        if let Some(ref override_spec) = self.settings.host_override {
            let trimmed = override_spec.trim();
            if !trimmed.is_empty() {
                return parse_host_port(trimmed, DEFAULT_LOGIN_PORT);
            }
        }
        if let Some(ref active) = self.active_plugin
            && let Some(plugin) = self
                .installed_plugins
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(active))
        {
            return (plugin.host.clone(), plugin.port);
        }
        (self.default_host.clone(), self.default_port)
    }

    pub fn room_name(&self, room_id: i16) -> Text {
        self.room_names
            .get(&room_id)
            .cloned()
            .unwrap_or_else(|| Text(format!("Room {room_id}").into_bytes()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerPluginEntry {
    pub label: String,
    pub plugin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerSelect {
    pub entries: Vec<ServerPluginEntry>,
    pub selected: usize,
    pub active_plugin: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectStage {
    Login,
    Authenticating,
    EnteringRoom { room_id: i16 },
    SwitchingRoom { room_id: i16 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetaserverConnecting {
    pub stage: ConnectStage,
    pub message: Text,
    pub host: String,
    pub port: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorReturn {
    NetPlayer,
    MainMenu,
    Room,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetaserverError {
    pub message: Text,
    pub code: Option<u32>,
    pub return_to: ErrorReturn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RoomTab {
    #[default]
    Players,
    Buddies,
    Order,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomEntry {
    pub info: RoomInfo,
    pub name: Text,
    pub is_ranked: bool,
    pub is_tournament: bool,
    pub supports_film_stream: bool,
    pub is_full: bool,
    pub is_locked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomPlayer {
    pub player_id: u32,
    pub room_id: i32,
    pub name: Text,
    pub team_name: Text,
    pub icon_index: u8,
    pub caste_index: u8,
    pub rank_icon: i16,
    pub ranking: i32,
    pub order_id: u16,
    pub flags: u16,
    pub colors: [u16; 8],
    pub in_game: bool,
    pub is_admin: bool,
    pub is_guest: bool,
    pub is_buddy: bool,
    pub is_gagged: bool,
    pub version: u16,
    pub build: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameIncompatibility {
    OtherGame(GameKind),
    VersionMismatch(Text),
    FoundationChecksumMismatch { expected: u32, actual: u32 },
    MissingPlugins(Vec<Plugin>),
    TflPluginMismatch { host: u32, ours: u32 },
}

impl GameIncompatibility {
    pub fn message(&self) -> Text {
        match self {
            GameIncompatibility::OtherGame(kind) => other_game_text(*kind),
            GameIncompatibility::VersionMismatch(text) => text.clone(),
            GameIncompatibility::FoundationChecksumMismatch { expected, actual } => Text(
                format!(
                    "Foundation tagset checksum mismatch (expected {expected:08x}, host {actual:08x})."
                )
                .into_bytes(),
            ),
            GameIncompatibility::MissingPlugins(missing) => {
                let mut out = b"Missing required plugins: ".to_vec();
                for (i, plugin) in missing.iter().enumerate() {
                    if i > 0 {
                        out.extend_from_slice(b", ");
                    }
                    out.extend_from_slice(until_nul(&plugin.name));
                }
                Text(out)
            }
            GameIncompatibility::TflPluginMismatch { host, ours } => {
                tfl_data_text(mandrake_net::tfl::DataMismatch::Plugin {
                    host: *host,
                    ours: *ours,
                })
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomGame {
    pub game_id: u32,
    pub creating_player_id: u32,
    pub host_ip: u32,
    pub host_address: String,
    pub port: u16,
    pub scoring: u8,
    pub seconds_remaining: i32,
    pub room_id: i16,
    pub description: GameDescription,
    pub has_password: bool,
    pub in_progress: bool,
    pub allows_midgame: bool,
    pub is_closed: bool,
    pub incompatible: Option<GameIncompatibility>,
}

#[derive(Clone, PartialEq, Eq)]
pub enum MetaserverStartupAction {
    EnterRoomOnly,
    JoinGame {
        host_user_id: Option<u32>,
        game_name: Option<Text>,
    },
    HostGame {
        name: Text,
        password: Text,
        port: u16,
        autohost: bool,
    },
}

impl std::fmt::Debug for MetaserverStartupAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EnterRoomOnly => f.write_str("EnterRoomOnly"),
            Self::JoinGame {
                host_user_id,
                game_name,
            } => f
                .debug_struct("JoinGame")
                .field("host_user_id", host_user_id)
                .field("game_name", game_name)
                .finish(),
            Self::HostGame {
                name,
                password: _,
                port,
                autohost,
            } => f
                .debug_struct("HostGame")
                .field("name", name)
                .field("password", &"<REDACTED>")
                .field("port", port)
                .field("autohost", autohost)
                .finish(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetaserverStartupTarget {
    pub room_id: Option<i16>,
    pub action: MetaserverStartupAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoomChatKind {
    Chat,
    WhisperFrom,
    WhisperTo,
    ServerNotice,
    Motd,
    LocalCommand,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomChatLine {
    pub kind: RoomChatKind,
    pub sender_id: Option<u32>,
    pub sender_name: Text,
    pub color: [u16; 4],
    pub text: Text,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchPlayerResult {
    pub player_id: u32,
    pub room_id: i16,
    pub room_name: Text,
    pub name: Text,
    pub team_name: Text,
    pub rank_icon: i16,
    pub order_id: u16,
    pub flags: u16,
    pub in_game: bool,
    pub colors: [u16; 8],
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MetaserverRoom {
    pub user_id: u32,
    pub order_id: u16,
    pub is_guest: bool,
    pub connected: bool,
    pub active_room_id: Option<i16>,
    pub pending_room_id: Option<i16>,
    pub max_players_per_room: u16,
    pub rooms: Vec<RoomEntry>,
    pub rooms_rev: u64,
    pub players: Vec<RoomPlayer>,
    pub players_rev: u64,
    pub selected_player: Option<u32>,
    pub games: Vec<RoomGame>,
    pub games_rev: u64,
    pub selected_game: Option<u32>,
    pub chat: VecDeque<RoomChatLine>,
    pub chat_seq: u64,
    pub chat_clear_rev: u64,
    pub motd: Option<Text>,
    pub active_tab: RoomTab,
    pub buddies_tab_enabled: bool,
    pub order_tab_enabled: bool,
    pub buddies: Vec<BuddyEntry>,
    pub buddy_results: Vec<SearchPlayerResult>,
    pub buddies_rev: u64,
    pub order_members: Vec<OrderMember>,
    pub order_results: Vec<SearchPlayerResult>,
    pub order_rev: u64,
    pub gagged_players: BTreeSet<u32>,
    pub autohost_armed: bool,
    pub auto_fetch_plugins: bool,
}

impl MetaserverRoom {
    pub fn active_room(&self) -> Option<&RoomEntry> {
        let id = self.active_room_id?;
        self.rooms.iter().find(|r| r.info.room_id == id)
    }

    pub const fn display_room_id(&self) -> Option<i16> {
        match self.pending_room_id {
            Some(id) => Some(id),
            None => self.active_room_id,
        }
    }

    pub fn supports_recording_stream(&self) -> bool {
        self.active_room().is_some_and(|r| r.supports_film_stream)
    }

    pub fn player(&self, player_id: u32) -> Option<&RoomPlayer> {
        self.players.iter().find(|p| p.player_id == player_id)
    }

    pub fn game(&self, game_id: u32) -> Option<&RoomGame> {
        self.games.iter().find(|g| g.game_id == game_id)
    }

    pub fn is_buddy(&self, player_id: u32) -> bool {
        player_id != 0 && self.buddies.iter().any(|b| b.player_id == player_id)
    }

    pub fn is_gagged(&self, player_id: u32) -> bool {
        self.gagged_players.contains(&player_id)
    }

    pub fn push_chat(&mut self, line: RoomChatLine) {
        if self.chat.len() >= ROOM_CHAT_CAPACITY {
            self.chat.pop_front();
        }
        self.chat.push_back(line);
        self.chat_seq = self.chat_seq.wrapping_add(1);
    }

    pub fn clear_chat(&mut self) {
        self.chat.clear();
        self.chat_clear_rev = self.chat_clear_rev.wrapping_add(1);
    }

    fn refresh_player_flags(&mut self) {
        let buddies = &self.buddies;
        let gagged = &self.gagged_players;
        for player in &mut self.players {
            player.is_buddy = buddies.iter().any(|b| b.player_id == player.player_id);
            player.is_gagged = gagged.contains(&player.player_id);
        }
        self.players_rev = self.players_rev.wrapping_add(1);
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct GamePasswordPrompt {
    pub game_id: u32,
    pub game_name: Text,
    pub host_address: String,
    pub port: u16,
    pub target_room_id: i16,
    pub password: Text,
}

impl std::fmt::Debug for GamePasswordPrompt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GamePasswordPrompt")
            .field("game_id", &self.game_id)
            .field("game_name", &self.game_name)
            .field("host_address", &self.host_address)
            .field("port", &self.port)
            .field("target_room_id", &self.target_room_id)
            .field("password", &"<REDACTED>")
            .finish()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FindPlayerModal {
    pub query: Text,
    pub searching: bool,
    pub results: Vec<SearchPlayerResult>,
    pub selected: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerInfoModal {
    pub player_id: u32,
    pub is_self: bool,
    pub loading: bool,
    pub info: Option<Box<PlayerInfoReply>>,
    pub show_order_scores: bool,
    pub selected_category: usize,
    pub city: Text,
    pub state: Text,
    pub country: Text,
    pub quote: Text,
    pub dirty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlPromptModal {
    pub message: Text,
    pub url: Text,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MetaserverScreen<'a> {
    ServerSelect(&'a ServerSelect),
    Connecting(&'a MetaserverConnecting),
    Error(Option<&'a MetaserverRoom>, &'a MetaserverError),
    Room(&'a MetaserverRoom),
    PasswordPrompt(&'a MetaserverRoom, &'a GamePasswordPrompt),
    FindPlayer(&'a MetaserverRoom, &'a FindPlayerModal),
    PlayerInfo(&'a MetaserverRoom, &'a PlayerInfoModal),
    UrlPrompt(Option<&'a MetaserverRoom>, &'a UrlPromptModal),
}

#[derive(Clone, PartialEq, Eq)]
pub enum MetaserverAction {
    OpenServerSelect,
    SelectServer(usize),
    ConfirmServerSelect,
    SetHostOverride(Option<String>),
    UpdateLogin {
        login: Text,
        password: Option<Text>,
        save_password: bool,
        update_appearance: bool,
    },
    Connect {
        login: Text,
        password: Text,
        guest: bool,
        save_password: bool,
        update_appearance: bool,
    },
    ConnectTransient {
        login: Text,
        password: Text,
        guest: bool,
        update_appearance: bool,
    },
    Cancel,
    DismissError,
    Disconnect,
    SwitchRoom(i16),
    SelectPlayer(Option<u32>),
    SelectGame(Option<u32>),
    SelectTab(RoomTab),
    RefreshTab {
        now_ms: u64,
    },
    SendChat(Text),
    SendWhisper {
        target_id: u32,
        text: Text,
    },
    ToggleGag(u32),
    AddBuddy(u32),
    RemoveBuddy(u32),
    HostGame {
        name: Text,
        password: Text,
        port: u16,
        autohost: bool,
    },
    JoinSelectedGame,
    JoinGame(u32),
    SubmitGamePassword(Text),
    OpenFindPlayer,
    SearchPlayers(Text),
    SelectSearchResult(Option<usize>),
    GoToPlayer {
        player_id: u32,
        room_id: i16,
    },
    OpenPlayerInfo(u32),
    ToggleOrderScores,
    SelectScoreCategory(usize),
    EditProfile {
        city: Text,
        state: Text,
        country: Text,
        quote: Text,
    },
    SaveProfile,
    ConfirmUrl,
    DeclineUrl,
    Tick {
        now_ms: u64,
    },
}

impl std::fmt::Debug for MetaserverAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OpenServerSelect => f.write_str("OpenServerSelect"),
            Self::SelectServer(index) => f.debug_tuple("SelectServer").field(index).finish(),
            Self::ConfirmServerSelect => f.write_str("ConfirmServerSelect"),
            Self::SetHostOverride(host) => f.debug_tuple("SetHostOverride").field(host).finish(),
            Self::UpdateLogin {
                login,
                password: _,
                save_password,
                update_appearance,
            } => f
                .debug_struct("UpdateLogin")
                .field("login", login)
                .field("password", &"<REDACTED>")
                .field("save_password", save_password)
                .field("update_appearance", update_appearance)
                .finish(),
            Self::Connect {
                login,
                password: _,
                guest,
                save_password,
                update_appearance,
            } => f
                .debug_struct("Connect")
                .field("login", login)
                .field("password", &"<REDACTED>")
                .field("guest", guest)
                .field("save_password", save_password)
                .field("update_appearance", update_appearance)
                .finish(),
            Self::ConnectTransient {
                login,
                password: _,
                guest,
                update_appearance,
            } => f
                .debug_struct("ConnectTransient")
                .field("login", login)
                .field("password", &"<REDACTED>")
                .field("guest", guest)
                .field("update_appearance", update_appearance)
                .finish(),
            Self::Cancel => f.write_str("Cancel"),
            Self::DismissError => f.write_str("DismissError"),
            Self::Disconnect => f.write_str("Disconnect"),
            Self::SwitchRoom(room_id) => f.debug_tuple("SwitchRoom").field(room_id).finish(),
            Self::SelectPlayer(player_id) => {
                f.debug_tuple("SelectPlayer").field(player_id).finish()
            }
            Self::SelectGame(game_id) => f.debug_tuple("SelectGame").field(game_id).finish(),
            Self::SelectTab(tab) => f.debug_tuple("SelectTab").field(tab).finish(),
            Self::RefreshTab { now_ms } => f
                .debug_struct("RefreshTab")
                .field("now_ms", now_ms)
                .finish(),
            Self::SendChat(text) => f.debug_tuple("SendChat").field(text).finish(),
            Self::SendWhisper { target_id, text } => f
                .debug_struct("SendWhisper")
                .field("target_id", target_id)
                .field("text", text)
                .finish(),
            Self::ToggleGag(player_id) => f.debug_tuple("ToggleGag").field(player_id).finish(),
            Self::AddBuddy(player_id) => f.debug_tuple("AddBuddy").field(player_id).finish(),
            Self::RemoveBuddy(player_id) => f.debug_tuple("RemoveBuddy").field(player_id).finish(),
            Self::HostGame {
                name,
                password: _,
                port,
                autohost,
            } => f
                .debug_struct("HostGame")
                .field("name", name)
                .field("password", &"<REDACTED>")
                .field("port", port)
                .field("autohost", autohost)
                .finish(),
            Self::JoinSelectedGame => f.write_str("JoinSelectedGame"),
            Self::JoinGame(game_id) => f.debug_tuple("JoinGame").field(game_id).finish(),
            Self::SubmitGamePassword(_) => f
                .debug_tuple("SubmitGamePassword")
                .field(&"<REDACTED>")
                .finish(),
            Self::OpenFindPlayer => f.write_str("OpenFindPlayer"),
            Self::SearchPlayers(query) => f.debug_tuple("SearchPlayers").field(query).finish(),
            Self::SelectSearchResult(index) => {
                f.debug_tuple("SelectSearchResult").field(index).finish()
            }
            Self::GoToPlayer { player_id, room_id } => f
                .debug_struct("GoToPlayer")
                .field("player_id", player_id)
                .field("room_id", room_id)
                .finish(),
            Self::OpenPlayerInfo(player_id) => {
                f.debug_tuple("OpenPlayerInfo").field(player_id).finish()
            }
            Self::ToggleOrderScores => f.write_str("ToggleOrderScores"),
            Self::SelectScoreCategory(cat) => {
                f.debug_tuple("SelectScoreCategory").field(cat).finish()
            }
            Self::EditProfile {
                city,
                state,
                country,
                quote,
            } => f
                .debug_struct("EditProfile")
                .field("city", city)
                .field("state", state)
                .field("country", country)
                .field("quote", quote)
                .finish(),
            Self::SaveProfile => f.write_str("SaveProfile"),
            Self::ConfirmUrl => f.write_str("ConfirmUrl"),
            Self::DeclineUrl => f.write_str("DeclineUrl"),
            Self::Tick { now_ms } => f.debug_struct("Tick").field("now_ms", now_ms).finish(),
        }
    }
}

struct RedactedLoginConfig<'a>(&'a LoginConfig);

impl std::fmt::Debug for RedactedLoginConfig<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let cfg = self.0;
        f.debug_struct("LoginConfig")
            .field("login_host", &cfg.login_host)
            .field("login_port", &cfg.login_port)
            .field("login", &cfg.login)
            .field("password", &"<REDACTED>")
            .field("guest", &cfg.guest)
            .field("update_appearance", &cfg.update_appearance)
            .field("player_data", &cfg.player_data)
            .field("language", &cfg.language)
            .field("game_kind", &cfg.game_kind)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum MetaserverRequest {
    SwitchPlugin(Option<String>),
    SaveSettings(MetaserverSettings),
    ConnectLogin {
        host: String,
        port: u16,
        config: LoginConfig,
    },
    ConnectRoom(RoomTarget),
    SendChangeRoom(i16),
    Disconnect,
    SendRoomChat(ChatPacket),
    SendWhisper {
        target_id: u32,
        chat: ChatPacket,
    },
    QueryBuddies,
    QueryOrder,
    UpdateBuddy {
        player_id: u32,
        add: bool,
    },
    SearchPlayers(Text),
    QueryPlayerInfo(u32),
    UpdatePlayerInfo {
        city: Text,
        state: Text,
        country: Text,
        quote: Text,
    },
    OpenUrl(Text),
    SetInGame(bool),
    SetPlayerMode(u16),
    RequestFullUpdate,
    SyncGameAdd {
        port: u16,
        order_index: u16,
        blob: Box<MetaserverGameBlob>,
    },
    SyncGameUpdate {
        port: u16,
        order_index: u16,
        blob: Box<MetaserverGameBlob>,
    },
    SyncGameRemove,
    ConfigureGameTransport {
        on_metaserver: bool,
        use_greeting: bool,
        autohost: bool,
    },
    HostProxyConnect(HostProxyConnect),
    ResetScoring,
    SendGamePlayerList {
        game_id: u32,
        player_ids: Vec<u32>,
    },
    SendGamePlayerTeams(GamePlayerTeams),
    SendStartGame {
        game_id: u32,
        time_limit_secs: i32,
    },
    SendGameScore(Box<GameScorePacket>),
    SetRecordingStream(bool),
    SendRecordingHeader(Vec<u8>),
    SendRecordingCommand(Vec<u8>),
    SendRecordingEnd {
        final_tick: u32,
    },
}

impl std::fmt::Debug for MetaserverRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SwitchPlugin(plugin) => f.debug_tuple("SwitchPlugin").field(plugin).finish(),
            Self::SaveSettings(settings) => f.debug_tuple("SaveSettings").field(settings).finish(),
            Self::ConnectLogin { host, port, config } => f
                .debug_struct("ConnectLogin")
                .field("host", host)
                .field("port", port)
                .field("config", &RedactedLoginConfig(config))
                .finish(),
            Self::ConnectRoom(target) => f.debug_tuple("ConnectRoom").field(target).finish(),
            Self::SendChangeRoom(room_id) => {
                f.debug_tuple("SendChangeRoom").field(room_id).finish()
            }
            Self::Disconnect => f.write_str("Disconnect"),
            Self::SendRoomChat(chat) => f.debug_tuple("SendRoomChat").field(chat).finish(),
            Self::SendWhisper { target_id, chat } => f
                .debug_struct("SendWhisper")
                .field("target_id", target_id)
                .field("chat", chat)
                .finish(),
            Self::QueryBuddies => f.write_str("QueryBuddies"),
            Self::QueryOrder => f.write_str("QueryOrder"),
            Self::UpdateBuddy { player_id, add } => f
                .debug_struct("UpdateBuddy")
                .field("player_id", player_id)
                .field("add", add)
                .finish(),
            Self::SearchPlayers(query) => f.debug_tuple("SearchPlayers").field(query).finish(),
            Self::QueryPlayerInfo(player_id) => {
                f.debug_tuple("QueryPlayerInfo").field(player_id).finish()
            }
            Self::UpdatePlayerInfo {
                city,
                state,
                country,
                quote,
            } => f
                .debug_struct("UpdatePlayerInfo")
                .field("city", city)
                .field("state", state)
                .field("country", country)
                .field("quote", quote)
                .finish(),
            Self::OpenUrl(url) => f.debug_tuple("OpenUrl").field(url).finish(),
            Self::SetInGame(in_game) => f.debug_tuple("SetInGame").field(in_game).finish(),
            Self::SetPlayerMode(mode) => f.debug_tuple("SetPlayerMode").field(mode).finish(),
            Self::RequestFullUpdate => f.write_str("RequestFullUpdate"),
            Self::SyncGameAdd {
                port,
                order_index,
                blob,
            } => f
                .debug_struct("SyncGameAdd")
                .field("port", port)
                .field("order_index", order_index)
                .field("blob", blob)
                .finish(),
            Self::SyncGameUpdate {
                port,
                order_index,
                blob,
            } => f
                .debug_struct("SyncGameUpdate")
                .field("port", port)
                .field("order_index", order_index)
                .field("blob", blob)
                .finish(),
            Self::SyncGameRemove => f.write_str("SyncGameRemove"),
            Self::ConfigureGameTransport {
                on_metaserver,
                use_greeting,
                autohost,
            } => f
                .debug_struct("ConfigureGameTransport")
                .field("on_metaserver", on_metaserver)
                .field("use_greeting", use_greeting)
                .field("autohost", autohost)
                .finish(),
            Self::HostProxyConnect(proxy) => {
                f.debug_tuple("HostProxyConnect").field(proxy).finish()
            }
            Self::ResetScoring => f.write_str("ResetScoring"),
            Self::SendGamePlayerList {
                game_id,
                player_ids,
            } => f
                .debug_struct("SendGamePlayerList")
                .field("game_id", game_id)
                .field("player_ids", player_ids)
                .finish(),
            Self::SendGamePlayerTeams(teams) => {
                f.debug_tuple("SendGamePlayerTeams").field(teams).finish()
            }
            Self::SendStartGame {
                game_id,
                time_limit_secs,
            } => f
                .debug_struct("SendStartGame")
                .field("game_id", game_id)
                .field("time_limit_secs", time_limit_secs)
                .finish(),
            Self::SendGameScore(score) => f.debug_tuple("SendGameScore").field(score).finish(),
            Self::SetRecordingStream(enabled) => {
                f.debug_tuple("SetRecordingStream").field(enabled).finish()
            }
            Self::SendRecordingHeader(bytes) => {
                f.debug_tuple("SendRecordingHeader").field(bytes).finish()
            }
            Self::SendRecordingCommand(bytes) => {
                f.debug_tuple("SendRecordingCommand").field(bytes).finish()
            }
            Self::SendRecordingEnd { final_tick } => f
                .debug_struct("SendRecordingEnd")
                .field("final_tick", final_tick)
                .finish(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetaserverSessionEvent {
    Wire(MetaserverEvent),
    TransportError {
        message: Text,
        fatal: bool,
    },
    PluginReloaded {
        active_plugin: Option<String>,
        installed_plugins: Vec<MetaserverPlugin>,
        room_names: BTreeMap<i16, Text>,
    },
    GameScoringReport(Box<GameScorePacket>),
    GamePlayerTeamsReady(GamePlayerTeams),
    RecordingHeaderChunk(Vec<u8>),
    RecordingCommandChunk(Vec<u8>),
    RecordingEnded {
        final_tick: u32,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct MetaserverGameContext {
    pub is_host: bool,
    pub game_kind: GameKind,
    pub game_id: u32,
    pub port: u16,
    pub room_id: i16,
    pub autohost: bool,
    pub game_advertised: bool,
    pub in_progress: bool,
    pub recording_stream_allowed: bool,
    pub recording_stream_active: bool,
}

#[derive(Clone)]
pub(crate) struct PendingMetaserverJoin {
    pub game_id: u32,
    pub host_address: String,
    pub port: u16,
    pub password: Text,
    pub target_room_id: i16,
}

impl std::fmt::Debug for PendingMetaserverJoin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingMetaserverJoin")
            .field("game_id", &self.game_id)
            .field("host_address", &self.host_address)
            .field("port", &self.port)
            .field("password", &"<REDACTED>")
            .field("target_room_id", &self.target_room_id)
            .finish()
    }
}

#[derive(Debug)]
enum MetaserverUi {
    Hidden,
    ServerSelect(ServerSelect),
    Connecting(MetaserverConnecting),
    Error(MetaserverError),
    Room,
    PasswordPrompt(GamePasswordPrompt),
    FindPlayer(FindPlayerModal),
    PlayerInfo(PlayerInfoModal),
    UrlPrompt(UrlPromptModal),
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum SessionBridge {
    None,
    ReturnToNetPlayer,
    ReturnToMainMenu,
    LaunchHost {
        name: Text,
        password: Text,
        port: u16,
        room_id: i16,
    },
    LaunchJoin {
        address: Text,
        password: Text,
    },
    NotifyLobbyDisconnected,
    ResolveMissingPlugins {
        source: crate::plugin_fetch::PluginFetchSource,
        plugins: Vec<crate::plugin_fetch::MissingPluginSpec>,
    },
}

impl std::fmt::Debug for SessionBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::None => f.write_str("None"),
            Self::ReturnToNetPlayer => f.write_str("ReturnToNetPlayer"),
            Self::ReturnToMainMenu => f.write_str("ReturnToMainMenu"),
            Self::LaunchHost {
                name,
                password: _,
                port,
                room_id,
            } => f
                .debug_struct("LaunchHost")
                .field("name", name)
                .field("password", &"<REDACTED>")
                .field("port", port)
                .field("room_id", room_id)
                .finish(),
            Self::LaunchJoin {
                address,
                password: _,
            } => f
                .debug_struct("LaunchJoin")
                .field("address", address)
                .field("password", &"<REDACTED>")
                .finish(),
            Self::NotifyLobbyDisconnected => f.write_str("NotifyLobbyDisconnected"),
            Self::ResolveMissingPlugins { source, plugins } => f
                .debug_struct("ResolveMissingPlugins")
                .field("source", source)
                .field("plugins", plugins)
                .finish(),
        }
    }
}

#[derive(Debug)]
pub struct MetaserverSession {
    config: MetaserverConfig,
    ui: MetaserverUi,
    room: MetaserverRoom,
    login_host: String,
    canonical_player: Option<MetaserverPlayerData>,
    canonical_aux: Option<PlayerAuxData>,
    active_game: Option<MetaserverGameContext>,
    pending_join: Option<PendingMetaserverJoin>,
    pending_select_player: Option<u32>,
    startup_target: Option<MetaserverStartupTarget>,
    startup_join_waiting_room: Option<i16>,
    startup_join_wait_started_ms: Option<u64>,
    pending_room_entry_error: Option<MetaserverError>,
    transient_connect: bool,
    preserve_last_room_once: bool,
    connection_lost_in_game: bool,
    last_tab_refresh_ms: u64,
    requests: Vec<MetaserverRequest>,
    auto_fetch_plugins: bool,
}

impl MetaserverSession {
    pub fn new(config: MetaserverConfig) -> Self {
        Self {
            config,
            ui: MetaserverUi::Hidden,
            room: MetaserverRoom::default(),
            login_host: String::new(),
            canonical_player: None,
            canonical_aux: None,
            active_game: None,
            pending_join: None,
            pending_select_player: None,
            startup_target: None,
            startup_join_waiting_room: None,
            startup_join_wait_started_ms: None,
            pending_room_entry_error: None,
            transient_connect: false,
            preserve_last_room_once: false,
            connection_lost_in_game: false,
            last_tab_refresh_ms: 0,
            requests: Vec::new(),
            auto_fetch_plugins: false,
        }
    }

    pub fn set_startup_target(&mut self, target: Option<MetaserverStartupTarget>) {
        self.startup_target = target;
        self.startup_join_waiting_room = None;
        self.startup_join_wait_started_ms = None;
        self.pending_room_entry_error = None;
    }

    pub fn startup_target(&self) -> Option<&MetaserverStartupTarget> {
        self.startup_target.as_ref()
    }

    fn clear_startup_target(&mut self) {
        self.startup_target = None;
        self.startup_join_waiting_room = None;
        self.startup_join_wait_started_ms = None;
        self.pending_room_entry_error = None;
    }

    pub fn set_auto_fetch_plugins(&mut self, enabled: bool) {
        self.auto_fetch_plugins = enabled;
        self.room.auto_fetch_plugins = enabled;
    }

    pub fn update_config(&mut self, config: MetaserverConfig) {
        self.config = config;
        self.refresh_room_names();
    }

    pub fn config(&self) -> &MetaserverConfig {
        &self.config
    }

    pub fn settings(&self) -> &MetaserverSettings {
        &self.config.settings
    }

    pub fn room(&self) -> &MetaserverRoom {
        &self.room
    }

    pub fn connected(&self) -> bool {
        self.room.connected
    }

    pub fn user_id(&self) -> u32 {
        self.room.user_id
    }

    pub fn rank_icon(&self) -> i16 {
        self.canonical_aux.map_or(-1, |a| effective_rank_icon(&a))
    }

    pub fn canonical_appearance(&self) -> Option<Appearance> {
        let mut appearance = self.canonical_player.as_ref()?.to_appearance();
        if let Some(aux) = self.canonical_aux {
            appearance.rank = effective_rank_icon(&aux);
        }
        Some(appearance)
    }

    pub fn active_game_is_metaserver(&self) -> bool {
        self.active_game.is_some()
    }

    pub fn active_game_is_host(&self) -> bool {
        self.active_game.as_ref().is_some_and(|g| g.is_host)
    }

    pub fn autohost_armed(&self) -> bool {
        self.active_game.as_ref().is_some_and(|g| g.autohost)
    }

    pub fn connection_lost_in_game(&self) -> bool {
        self.connection_lost_in_game
    }

    pub fn drain_requests(&mut self) -> Vec<MetaserverRequest> {
        std::mem::take(&mut self.requests)
    }

    pub fn screen(&self) -> Option<MetaserverScreen<'_>> {
        if self.active_game.is_some() {
            return None;
        }
        match &self.ui {
            MetaserverUi::Hidden => None,
            MetaserverUi::ServerSelect(s) => Some(MetaserverScreen::ServerSelect(s)),
            MetaserverUi::Connecting(c) => Some(MetaserverScreen::Connecting(c)),
            MetaserverUi::Error(e) => {
                let under =
                    (self.room.connected && e.return_to == ErrorReturn::Room).then_some(&self.room);
                Some(MetaserverScreen::Error(under, e))
            }
            MetaserverUi::Room => Some(MetaserverScreen::Room(&self.room)),
            MetaserverUi::PasswordPrompt(p) => {
                Some(MetaserverScreen::PasswordPrompt(&self.room, p))
            }
            MetaserverUi::FindPlayer(f) => Some(MetaserverScreen::FindPlayer(&self.room, f)),
            MetaserverUi::PlayerInfo(i) => Some(MetaserverScreen::PlayerInfo(&self.room, i)),
            MetaserverUi::UrlPrompt(u) => {
                let under = self.room.connected.then_some(&self.room);
                Some(MetaserverScreen::UrlPrompt(under, u))
            }
        }
    }

    pub(crate) fn handle_action(
        &mut self,
        action: MetaserverAction,
        game_kind: GameKind,
        appearance: &Appearance,
        on_net_player: bool,
    ) -> SessionBridge {
        match action {
            MetaserverAction::OpenServerSelect if on_net_player => {
                self.open_server_select();
                SessionBridge::None
            }
            MetaserverAction::SelectServer(index) => {
                if let MetaserverUi::ServerSelect(select) = &mut self.ui
                    && index < select.entries.len()
                {
                    select.selected = index;
                }
                SessionBridge::None
            }
            MetaserverAction::ConfirmServerSelect => {
                if let MetaserverUi::ServerSelect(select) = &self.ui
                    && let Some(entry) = select.entries.get(select.selected)
                {
                    let chosen = entry.plugin.clone();
                    self.config.active_plugin = chosen.clone();
                    self.config.settings.plugin = chosen
                        .clone()
                        .unwrap_or_else(|| DEFAULT_SERVER_LABEL.to_string());
                    self.requests.push(MetaserverRequest::SwitchPlugin(chosen));
                    self.requests.push(MetaserverRequest::SaveSettings(
                        self.config.settings.clone(),
                    ));
                    self.ui = MetaserverUi::Hidden;
                    return SessionBridge::ReturnToNetPlayer;
                }
                SessionBridge::None
            }
            MetaserverAction::SetHostOverride(host) => {
                let normalized = host
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                if self.config.settings.host_override != normalized {
                    self.config.settings.host_override = normalized;
                    self.requests.push(MetaserverRequest::SaveSettings(
                        self.config.settings.clone(),
                    ));
                }
                SessionBridge::None
            }
            MetaserverAction::UpdateLogin {
                login,
                password,
                save_password,
                update_appearance,
            } => {
                self.config.settings.login = login;
                self.config.settings.save_password = save_password;
                self.config.settings.update_appearance = update_appearance;
                if save_password {
                    if let Some(pw) = password {
                        self.config.settings.set_password_plaintext(&pw.0);
                    }
                } else {
                    self.config.settings.clear_password();
                }
                self.requests.push(MetaserverRequest::SaveSettings(
                    self.config.settings.clone(),
                ));
                SessionBridge::None
            }
            MetaserverAction::Connect {
                login,
                password,
                guest,
                save_password,
                update_appearance,
            } if on_net_player => {
                self.begin_connect(
                    game_kind,
                    login,
                    password,
                    guest,
                    save_password,
                    update_appearance,
                    appearance,
                    true,
                );
                SessionBridge::None
            }
            MetaserverAction::ConnectTransient {
                login,
                password,
                guest,
                update_appearance,
            } if on_net_player => {
                self.begin_connect(
                    game_kind,
                    login,
                    password,
                    guest,
                    false,
                    update_appearance,
                    appearance,
                    false,
                );
                SessionBridge::None
            }
            MetaserverAction::Cancel => self.handle_cancel(),
            MetaserverAction::DismissError => self.handle_dismiss_error(),
            MetaserverAction::Disconnect => self.handle_disconnect(),
            MetaserverAction::SwitchRoom(room_id) => {
                if matches!(self.ui, MetaserverUi::Room) {
                    self.clear_startup_target();
                    self.switch_room(room_id);
                }
                SessionBridge::None
            }
            MetaserverAction::SelectPlayer(player_id) => {
                if matches!(self.ui, MetaserverUi::Room) {
                    self.room.selected_player =
                        player_id.filter(|id| self.room.player(*id).is_some());
                }
                SessionBridge::None
            }
            MetaserverAction::SelectGame(game_id) => {
                if matches!(self.ui, MetaserverUi::Room) {
                    self.room.selected_game = game_id.filter(|id| self.room.game(*id).is_some());
                }
                SessionBridge::None
            }
            MetaserverAction::SelectTab(tab) => {
                if matches!(self.ui, MetaserverUi::Room) {
                    self.select_tab(tab);
                }
                SessionBridge::None
            }
            MetaserverAction::RefreshTab { now_ms } => {
                self.maybe_refresh_tab(now_ms);
                SessionBridge::None
            }
            MetaserverAction::Tick { now_ms } => {
                self.maybe_check_startup_join_timeout(now_ms);
                self.maybe_refresh_tab(now_ms);
                SessionBridge::None
            }
            MetaserverAction::SendChat(text) => {
                if matches!(self.ui, MetaserverUi::Room) && self.room.pending_room_id.is_none() {
                    self.send_room_chat(text, appearance);
                }
                SessionBridge::None
            }
            MetaserverAction::SendWhisper { target_id, text } => {
                if matches!(self.ui, MetaserverUi::Room) && self.room.pending_room_id.is_none() {
                    self.send_whisper(target_id, text, appearance);
                }
                SessionBridge::None
            }
            MetaserverAction::ToggleGag(player_id) => {
                if matches!(self.ui, MetaserverUi::Room) && player_id != self.room.user_id {
                    if !self.room.gagged_players.remove(&player_id) {
                        self.room.gagged_players.insert(player_id);
                    }
                    self.room.refresh_player_flags();
                    self.room.buddies_rev = self.room.buddies_rev.wrapping_add(1);
                    self.room.order_rev = self.room.order_rev.wrapping_add(1);
                }
                SessionBridge::None
            }
            MetaserverAction::AddBuddy(player_id) => {
                if matches!(self.ui, MetaserverUi::Room)
                    && player_id != 0
                    && player_id != self.room.user_id
                {
                    self.requests.push(MetaserverRequest::UpdateBuddy {
                        player_id,
                        add: true,
                    });
                }
                SessionBridge::None
            }
            MetaserverAction::RemoveBuddy(player_id) => {
                if matches!(self.ui, MetaserverUi::Room) && player_id != 0 {
                    self.requests.push(MetaserverRequest::UpdateBuddy {
                        player_id,
                        add: false,
                    });
                }
                SessionBridge::None
            }
            MetaserverAction::HostGame {
                name,
                password,
                port,
                autohost,
            } => {
                if matches!(self.ui, MetaserverUi::Room)
                    && self.room.pending_room_id.is_none()
                    && let Some(room_id) = self.room.active_room_id
                {
                    self.clear_startup_target();
                    return self.begin_host(game_kind, name, password, port, room_id, autohost);
                }
                SessionBridge::None
            }
            MetaserverAction::JoinSelectedGame => {
                if matches!(self.ui, MetaserverUi::Room)
                    && let Some(game_id) = self.room.selected_game
                {
                    self.clear_startup_target();
                    return self.attempt_join_game(game_kind, game_id);
                }
                SessionBridge::None
            }
            MetaserverAction::JoinGame(game_id) => {
                if matches!(self.ui, MetaserverUi::Room) {
                    self.clear_startup_target();
                    self.room.selected_game = Some(game_id);
                    return self.attempt_join_game(game_kind, game_id);
                }
                SessionBridge::None
            }
            MetaserverAction::SubmitGamePassword(password) => {
                let prompt = match &self.ui {
                    MetaserverUi::PasswordPrompt(p) => p.clone(),
                    _ => return SessionBridge::None,
                };
                self.ui = MetaserverUi::Room;
                self.proceed_join(
                    game_kind,
                    prompt.game_id,
                    prompt.host_address,
                    prompt.port,
                    prompt.target_room_id,
                    password,
                )
            }
            MetaserverAction::OpenFindPlayer => {
                if matches!(self.ui, MetaserverUi::Room) {
                    self.ui = MetaserverUi::FindPlayer(FindPlayerModal::default());
                }
                SessionBridge::None
            }
            MetaserverAction::SearchPlayers(query) => {
                if let MetaserverUi::FindPlayer(modal) = &mut self.ui {
                    modal.query = query.clone();
                    modal.searching = true;
                    modal.results.clear();
                    modal.selected = None;
                    self.requests.push(MetaserverRequest::SearchPlayers(query));
                }
                SessionBridge::None
            }
            MetaserverAction::SelectSearchResult(index) => {
                if let MetaserverUi::FindPlayer(modal) = &mut self.ui {
                    modal.selected = index.filter(|&i| i < modal.results.len());
                }
                SessionBridge::None
            }
            MetaserverAction::GoToPlayer { player_id, room_id } => {
                if matches!(self.ui, MetaserverUi::Room | MetaserverUi::FindPlayer(_)) {
                    self.ui = MetaserverUi::Room;
                    if self.room.active_room_id == Some(room_id) {
                        self.room.active_tab = RoomTab::Players;
                        self.room.selected_player = Some(player_id);
                    } else {
                        self.pending_select_player = Some(player_id);
                        self.switch_room(room_id);
                    }
                }
                SessionBridge::None
            }
            MetaserverAction::OpenPlayerInfo(player_id) => {
                if matches!(self.ui, MetaserverUi::Room) {
                    let is_self = player_id == self.room.user_id && !self.room.is_guest;
                    self.ui = MetaserverUi::PlayerInfo(PlayerInfoModal {
                        player_id,
                        is_self,
                        loading: true,
                        info: None,
                        show_order_scores: false,
                        selected_category: 0,
                        city: Text::default(),
                        state: Text::default(),
                        country: Text::default(),
                        quote: Text::default(),
                        dirty: false,
                    });
                    self.requests
                        .push(MetaserverRequest::QueryPlayerInfo(player_id));
                }
                SessionBridge::None
            }
            MetaserverAction::ToggleOrderScores => {
                if let MetaserverUi::PlayerInfo(modal) = &mut self.ui {
                    modal.show_order_scores = !modal.show_order_scores;
                }
                SessionBridge::None
            }
            MetaserverAction::SelectScoreCategory(cat) => {
                if let MetaserverUi::PlayerInfo(modal) = &mut self.ui {
                    modal.selected_category = cat.min(SCORE_DATUM_COUNT - 1);
                }
                SessionBridge::None
            }
            MetaserverAction::EditProfile {
                city,
                state,
                country,
                quote,
            } => {
                if let MetaserverUi::PlayerInfo(modal) = &mut self.ui
                    && modal.is_self
                {
                    modal.city = city;
                    modal.state = state;
                    modal.country = country;
                    modal.quote = quote;
                    modal.dirty = true;
                }
                SessionBridge::None
            }
            MetaserverAction::SaveProfile => {
                if let MetaserverUi::PlayerInfo(modal) = &mut self.ui
                    && modal.is_self
                {
                    let city = modal.city.clone();
                    let state = modal.state.clone();
                    let country = modal.country.clone();
                    let quote = modal.quote.clone();
                    if let Some(info) = modal.info.as_mut() {
                        info.strings[3] = city.0.clone();
                        info.strings[4] = state.0.clone();
                        info.strings[5] = country.0.clone();
                        info.strings[6] = quote.0.clone();
                    }
                    modal.dirty = false;
                    self.requests.push(MetaserverRequest::UpdatePlayerInfo {
                        city,
                        state,
                        country,
                        quote,
                    });
                }
                SessionBridge::None
            }
            MetaserverAction::ConfirmUrl => {
                if let MetaserverUi::UrlPrompt(modal) = &self.ui {
                    let url = modal.url.clone();
                    self.requests.push(MetaserverRequest::OpenUrl(url));
                    self.ui = if self.room.connected {
                        MetaserverUi::Room
                    } else {
                        MetaserverUi::Hidden
                    };
                }
                SessionBridge::None
            }
            MetaserverAction::DeclineUrl => {
                if matches!(self.ui, MetaserverUi::UrlPrompt(_)) {
                    self.ui = if self.room.connected {
                        MetaserverUi::Room
                    } else {
                        MetaserverUi::Hidden
                    };
                }
                SessionBridge::None
            }
            _ => SessionBridge::None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn handle_event(
        &mut self,
        event: MetaserverSessionEvent,
        game_kind: GameKind,
        installed_plugins: &[Plugin],
        foundation_checksum: u32,
        tfl_data: DataChecksums,
        tfl_external_plugins: &[TflExternalPlugin],
        hosted_game_name: Option<&[u8]>,
    ) -> SessionBridge {
        match event {
            MetaserverSessionEvent::Wire(wire) => self.handle_wire_event(
                wire,
                game_kind,
                installed_plugins,
                foundation_checksum,
                tfl_data,
                tfl_external_plugins,
                hosted_game_name,
            ),
            MetaserverSessionEvent::TransportError { message, fatal } => {
                self.pending_join = None;
                self.room.pending_room_id = None;
                self.startup_join_waiting_room = None;
                self.startup_join_wait_started_ms = None;
                self.pending_room_entry_error = None;
                self.preserve_last_room_once = false;
                if self.active_game.is_some() {
                    self.room.connected = false;
                    self.connection_lost_in_game = true;
                    return SessionBridge::NotifyLobbyDisconnected;
                }
                let return_to = if fatal {
                    self.clear_startup_target();
                    self.room.connected = false;
                    ErrorReturn::MainMenu
                } else {
                    self.room.connected = false;
                    ErrorReturn::NetPlayer
                };
                self.requests.push(MetaserverRequest::Disconnect);
                self.ui = MetaserverUi::Error(MetaserverError {
                    message,
                    code: None,
                    return_to,
                });
                SessionBridge::None
            }
            MetaserverSessionEvent::PluginReloaded {
                active_plugin,
                installed_plugins,
                room_names,
            } => {
                self.config.active_plugin = active_plugin;
                self.config.installed_plugins = installed_plugins;
                self.config.room_names = room_names;
                self.refresh_room_names();
                SessionBridge::ReturnToNetPlayer
            }
            MetaserverSessionEvent::GameScoringReport(score) => {
                if self.room.connected && self.active_game_is_host() {
                    self.requests.push(MetaserverRequest::SendGameScore(score));
                }
                SessionBridge::None
            }
            MetaserverSessionEvent::GamePlayerTeamsReady(teams) => {
                if self.room.connected && self.active_game_is_host() {
                    self.requests
                        .push(MetaserverRequest::SendGamePlayerTeams(teams));
                }
                SessionBridge::None
            }
            MetaserverSessionEvent::RecordingHeaderChunk(bytes) => {
                if self.recording_stream_active() {
                    self.requests
                        .push(MetaserverRequest::SendRecordingHeader(bytes));
                }
                SessionBridge::None
            }
            MetaserverSessionEvent::RecordingCommandChunk(bytes) => {
                if self.recording_stream_active() {
                    self.requests
                        .push(MetaserverRequest::SendRecordingCommand(bytes));
                }
                SessionBridge::None
            }
            MetaserverSessionEvent::RecordingEnded { final_tick } => {
                if let Some(ctx) = &mut self.active_game
                    && ctx.is_host
                    && ctx.recording_stream_active
                {
                    self.requests
                        .push(MetaserverRequest::SendRecordingEnd { final_tick });
                    ctx.recording_stream_active = false;
                    self.requests
                        .push(MetaserverRequest::SetRecordingStream(false));
                }
                SessionBridge::None
            }
        }
    }

    pub(crate) fn recompute_game_compatibility(
        &mut self,
        game_kind: GameKind,
        installed_plugins: &[Plugin],
        foundation_checksum: u32,
        tfl_data: DataChecksums,
        tfl_external_plugins: &[TflExternalPlugin],
    ) {
        for game in &mut self.room.games {
            game.incompatible = check_game_compatibility_with_tfl(
                &game.description,
                game_kind,
                installed_plugins,
                foundation_checksum,
                tfl_data,
                tfl_external_plugins,
            );
        }
    }

    pub(crate) fn on_host_listening(&mut self, description: &GameDescription) {
        let Some(ctx) = &mut self.active_game else {
            return;
        };
        if !ctx.is_host || !self.room.connected {
            return;
        }
        let room_id = ctx.room_id;
        let port = ctx.port;
        let game_kind = ctx.game_kind;
        ctx.game_advertised = true;
        ctx.in_progress = false;
        let blob = build_hosted_game_blob(description, room_id, game_kind, false, false);
        self.requests.push(MetaserverRequest::SetInGame(true));
        self.requests.push(MetaserverRequest::SyncGameAdd {
            port,
            order_index: 0,
            blob: Box::new(blob),
        });
    }

    pub(crate) fn on_host_failed(&mut self, reason: Text) {
        self.active_game = None;
        self.room.autohost_armed = false;
        if self.room.connected {
            self.ui = MetaserverUi::Error(MetaserverError {
                message: reason,
                code: None,
                return_to: ErrorReturn::Room,
            });
        } else {
            self.ui = MetaserverUi::Error(MetaserverError {
                message: reason,
                code: None,
                return_to: ErrorReturn::MainMenu,
            });
        }
    }

    pub(crate) fn sync_hosted_game(&mut self, description: &GameDescription, locked: bool) {
        let Some(ctx) = &self.active_game else {
            return;
        };
        if !ctx.is_host || !ctx.game_advertised || !self.room.connected {
            return;
        }
        let blob = build_hosted_game_blob(
            description,
            ctx.room_id,
            ctx.game_kind,
            locked,
            ctx.in_progress,
        );
        self.requests.push(MetaserverRequest::SyncGameUpdate {
            port: ctx.port,
            order_index: 0,
            blob: Box::new(blob),
        });
    }

    pub(crate) fn on_game_starting(
        &mut self,
        description: &GameDescription,
        locked: bool,
        player_metaserver_ids: Vec<u32>,
    ) {
        let Some(ctx) = &mut self.active_game else {
            return;
        };
        if !self.room.connected {
            return;
        }
        self.requests
            .push(MetaserverRequest::SetPlayerMode(player_mode::DEAF));
        if ctx.is_host {
            ctx.in_progress = true;
            if ctx.game_advertised {
                let blob =
                    build_hosted_game_blob(description, ctx.room_id, ctx.game_kind, locked, true);
                self.requests.push(MetaserverRequest::SyncGameUpdate {
                    port: ctx.port,
                    order_index: 0,
                    blob: Box::new(blob),
                });
            }
            self.requests.push(MetaserverRequest::ResetScoring);
            self.requests.push(MetaserverRequest::SendGamePlayerList {
                game_id: ctx.game_id,
                player_ids: player_metaserver_ids,
            });
            self.requests.push(MetaserverRequest::SendStartGame {
                game_id: ctx.game_id,
                time_limit_secs: description.time_limit_secs(),
            });
            if ctx.recording_stream_allowed && !ctx.recording_stream_active {
                ctx.recording_stream_active = true;
                self.requests
                    .push(MetaserverRequest::SetRecordingStream(true));
            }
        }
    }

    pub(crate) fn on_game_map_over(&mut self) {
        let Some(ctx) = &mut self.active_game else {
            return;
        };
        if ctx.is_host && ctx.recording_stream_active {
            ctx.recording_stream_active = false;
            self.requests
                .push(MetaserverRequest::SetRecordingStream(false));
        }
    }

    pub(crate) fn on_return_to_lobby_after_game(
        &mut self,
        description: &GameDescription,
        locked: bool,
    ) {
        let Some(ctx) = &mut self.active_game else {
            return;
        };
        if !self.room.connected {
            return;
        }
        self.requests
            .push(MetaserverRequest::SetPlayerMode(player_mode::NORMAL));
        if ctx.is_host {
            ctx.in_progress = false;
            if ctx.recording_stream_active {
                ctx.recording_stream_active = false;
                self.requests
                    .push(MetaserverRequest::SetRecordingStream(false));
            }
            if ctx.game_advertised {
                let blob =
                    build_hosted_game_blob(description, ctx.room_id, ctx.game_kind, locked, false);
                self.requests.push(MetaserverRequest::SyncGameUpdate {
                    port: ctx.port,
                    order_index: 0,
                    blob: Box::new(blob),
                });
            }
        }
    }

    pub(crate) fn on_join_failed(&mut self, message: Text) -> bool {
        if !self.return_to_room() {
            return false;
        }
        if matches!(self.ui, MetaserverUi::Room) {
            self.ui = MetaserverUi::Error(MetaserverError {
                message,
                code: None,
                return_to: ErrorReturn::Room,
            });
        }
        true
    }

    pub(crate) fn return_to_room(&mut self) -> bool {
        let Some(ctx) = self.active_game.take() else {
            return false;
        };
        self.room.autohost_armed = false;
        let lost = std::mem::take(&mut self.connection_lost_in_game);
        if self.room.connected && !lost {
            if ctx.is_host {
                if ctx.recording_stream_active {
                    self.requests
                        .push(MetaserverRequest::SetRecordingStream(false));
                }
                if ctx.game_advertised {
                    self.requests.push(MetaserverRequest::SyncGameRemove);
                }
            }
            self.requests
                .push(MetaserverRequest::SetPlayerMode(player_mode::NORMAL));
            self.requests.push(MetaserverRequest::SetInGame(false));
            self.requests.push(MetaserverRequest::RequestFullUpdate);
            self.ui = MetaserverUi::Room;
        } else {
            self.room.connected = false;
            self.ui = MetaserverUi::Error(MetaserverError {
                message: Text(DISCONNECTED_NOTICE.to_vec()),
                code: None,
                return_to: ErrorReturn::MainMenu,
            });
        }
        true
    }

    fn recording_stream_active(&self) -> bool {
        self.room.connected
            && self
                .active_game
                .as_ref()
                .is_some_and(|ctx| ctx.is_host && ctx.recording_stream_active)
    }

    fn open_server_select(&mut self) {
        let mut entries: Vec<ServerPluginEntry> = self
            .config
            .installed_plugins
            .iter()
            .map(|p| ServerPluginEntry {
                label: p.name.clone(),
                plugin: Some(p.name.clone()),
            })
            .collect();
        entries.push(ServerPluginEntry {
            label: DEFAULT_SERVER_LABEL.to_string(),
            plugin: None,
        });
        let selected = match &self.config.active_plugin {
            Some(active) => entries
                .iter()
                .position(|e| {
                    e.plugin
                        .as_ref()
                        .is_some_and(|p| p.eq_ignore_ascii_case(active))
                })
                .unwrap_or(entries.len() - 1),
            None => entries.len() - 1,
        };
        self.ui = MetaserverUi::ServerSelect(ServerSelect {
            entries,
            selected,
            active_plugin: self.config.active_plugin.clone(),
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn begin_connect(
        &mut self,
        game_kind: GameKind,
        login: Text,
        password: Text,
        guest: bool,
        save_password: bool,
        update_appearance: bool,
        appearance: &Appearance,
        persist_settings: bool,
    ) {
        let effective_guest = guest || login.0.is_empty();
        self.transient_connect = !persist_settings;
        self.preserve_last_room_once = false;
        self.startup_join_waiting_room = None;
        self.startup_join_wait_started_ms = None;
        self.pending_room_entry_error = None;
        if persist_settings {
            self.config.settings.login = if effective_guest {
                Text::default()
            } else {
                login.clone()
            };
            self.config.settings.save_password = save_password;
            self.config.settings.update_appearance = update_appearance;
            if save_password && !effective_guest {
                self.config.settings.set_password_plaintext(&password.0);
            } else {
                self.config.settings.clear_password();
            }
            self.requests.push(MetaserverRequest::SaveSettings(
                self.config.settings.clone(),
            ));
        }

        let (host, port) = self.config.active_endpoint();
        self.login_host = host.clone();
        self.room = MetaserverRoom {
            is_guest: effective_guest,
            auto_fetch_plugins: self.auto_fetch_plugins,
            ..MetaserverRoom::default()
        };
        self.canonical_player = None;
        self.canonical_aux = None;
        self.pending_join = None;
        self.pending_select_player = None;
        self.connection_lost_in_game = false;

        let player_data =
            MetaserverPlayerData::from_appearance_for_kind(appearance, false, game_kind);
        let login_config = LoginConfig {
            login_host: host.clone(),
            login_port: port,
            login: if effective_guest { Vec::new() } else { login.0 },
            password: if effective_guest {
                Vec::new()
            } else {
                password.0
            },
            guest: effective_guest,
            update_appearance,
            player_data,
            language: 0,
            game_kind,
        };
        self.ui = MetaserverUi::Connecting(MetaserverConnecting {
            stage: ConnectStage::Login,
            message: Text(b"Connecting to metaserver...".to_vec()),
            host: host.clone(),
            port,
        });
        self.requests.push(MetaserverRequest::ConnectLogin {
            host,
            port,
            config: login_config,
        });
    }

    fn handle_cancel(&mut self) -> SessionBridge {
        match &self.ui {
            MetaserverUi::ServerSelect(_) => {
                self.ui = MetaserverUi::Hidden;
                SessionBridge::ReturnToNetPlayer
            }
            MetaserverUi::Connecting(_) => {
                self.pending_join = None;
                self.pending_select_player = None;
                self.clear_startup_target();
                self.transient_connect = false;
                self.preserve_last_room_once = false;
                self.room.connected = false;
                self.requests.push(MetaserverRequest::Disconnect);
                self.ui = MetaserverUi::Hidden;
                SessionBridge::ReturnToMainMenu
            }
            MetaserverUi::Error(_) => self.handle_dismiss_error(),
            MetaserverUi::PasswordPrompt(_)
            | MetaserverUi::FindPlayer(_)
            | MetaserverUi::PlayerInfo(_) => {
                self.ui = MetaserverUi::Room;
                SessionBridge::None
            }
            MetaserverUi::UrlPrompt(_) => {
                self.ui = if self.room.connected {
                    MetaserverUi::Room
                } else {
                    MetaserverUi::Hidden
                };
                SessionBridge::None
            }
            MetaserverUi::Room => self.handle_disconnect(),
            MetaserverUi::Hidden => SessionBridge::None,
        }
    }

    fn handle_dismiss_error(&mut self) -> SessionBridge {
        let return_to = match &self.ui {
            MetaserverUi::Error(err) => err.return_to,
            _ => return SessionBridge::None,
        };
        match return_to {
            ErrorReturn::NetPlayer => {
                self.ui = MetaserverUi::Hidden;
                SessionBridge::ReturnToNetPlayer
            }
            ErrorReturn::MainMenu => {
                self.ui = MetaserverUi::Hidden;
                SessionBridge::ReturnToMainMenu
            }
            ErrorReturn::Room => {
                self.ui = if self.room.connected {
                    MetaserverUi::Room
                } else {
                    MetaserverUi::Hidden
                };
                if self.room.connected {
                    SessionBridge::None
                } else {
                    SessionBridge::ReturnToMainMenu
                }
            }
        }
    }

    fn handle_disconnect(&mut self) -> SessionBridge {
        self.pending_join = None;
        self.pending_select_player = None;
        self.clear_startup_target();
        self.transient_connect = false;
        self.preserve_last_room_once = false;
        self.active_game = None;
        self.connection_lost_in_game = false;
        self.room.connected = false;
        self.room.active_room_id = None;
        self.room.pending_room_id = None;
        self.room.rooms_rev = self.room.rooms_rev.wrapping_add(1);
        self.room.players.clear();
        self.room.players_rev = self.room.players_rev.wrapping_add(1);
        self.room.games.clear();
        self.room.games_rev = self.room.games_rev.wrapping_add(1);
        self.ui = MetaserverUi::Hidden;
        self.requests.push(MetaserverRequest::Disconnect);
        SessionBridge::ReturnToMainMenu
    }

    fn switch_room(&mut self, room_id: i16) {
        if self.room.display_room_id() == Some(room_id) {
            return;
        }
        let Some(entry) = self
            .room
            .rooms
            .iter()
            .find(|r| r.info.room_id == room_id)
            .cloned()
        else {
            self.room.rooms_rev = self.room.rooms_rev.wrapping_add(1);
            self.ui = MetaserverUi::Error(MetaserverError {
                message: Text(b"Requested room does not exist.".to_vec()),
                code: None,
                return_to: ErrorReturn::Room,
            });
            return;
        };
        if entry.is_locked {
            self.pending_join = None;
            self.room.rooms_rev = self.room.rooms_rev.wrapping_add(1);
            self.ui = MetaserverUi::Error(MetaserverError {
                message: Text(b"That room is locked.".to_vec()),
                code: None,
                return_to: ErrorReturn::Room,
            });
            return;
        }
        if entry.is_full {
            self.pending_join = None;
            self.room.rooms_rev = self.room.rooms_rev.wrapping_add(1);
            self.ui = MetaserverUi::Error(MetaserverError {
                message: Text(b"That room is full.".to_vec()),
                code: Some(message_code::ROOM_FULL),
                return_to: ErrorReturn::Room,
            });
            return;
        }
        let target = RoomTarget {
            room_id: entry.info.room_id,
            host: entry.info.resolve_host(&self.login_host),
            port: entry.info.port,
            room_type: entry.info.room_type,
            room_flags: entry.info.room_flags,
        };
        self.room.pending_room_id = Some(room_id);
        self.room.rooms_rev = self.room.rooms_rev.wrapping_add(1);
        self.room.players.clear();
        self.room.players_rev = self.room.players_rev.wrapping_add(1);
        self.room.games.clear();
        self.room.games_rev = self.room.games_rev.wrapping_add(1);
        self.room.selected_player = None;
        self.room.selected_game = None;
        self.room.motd = None;
        self.room.clear_chat();
        self.ui = MetaserverUi::Room;
        self.requests
            .push(MetaserverRequest::SendChangeRoom(room_id));
        self.requests.push(MetaserverRequest::ConnectRoom(target));
    }

    fn select_tab(&mut self, tab: RoomTab) {
        match tab {
            RoomTab::Players => {
                self.room.active_tab = RoomTab::Players;
            }
            RoomTab::Buddies if self.room.buddies_tab_enabled => {
                self.room.active_tab = RoomTab::Buddies;
                self.requests.push(MetaserverRequest::QueryBuddies);
            }
            RoomTab::Order if self.room.order_tab_enabled => {
                self.room.active_tab = RoomTab::Order;
                self.requests.push(MetaserverRequest::QueryOrder);
            }
            _ => {}
        }
    }

    fn maybe_check_startup_join_timeout(&mut self, now_ms: u64) {
        if !self.room.connected
            || !matches!(self.ui, MetaserverUi::Room)
            || self.room.pending_room_id.is_some()
            || self.startup_join_waiting_room.is_none()
            || self.startup_join_waiting_room != self.room.active_room_id
            || !matches!(
                self.startup_target,
                Some(MetaserverStartupTarget {
                    action: MetaserverStartupAction::JoinGame { .. },
                    ..
                })
            )
        {
            return;
        }
        let started = *self.startup_join_wait_started_ms.get_or_insert(now_ms);
        if now_ms.saturating_sub(started) >= STARTUP_JOIN_WAIT_MS {
            self.clear_startup_target();
            self.ui = MetaserverUi::Error(MetaserverError {
                message: Text(b"The requested game is no longer listed in this room.".to_vec()),
                code: None,
                return_to: ErrorReturn::Room,
            });
        }
    }

    fn try_fulfill_startup_join(&mut self, game_kind: GameKind) -> SessionBridge {
        if !self.room.connected
            || !matches!(self.ui, MetaserverUi::Room)
            || self.room.pending_room_id.is_some()
            || self.startup_join_waiting_room.is_none()
            || self.startup_join_waiting_room != self.room.active_room_id
        {
            return SessionBridge::None;
        }
        let matched = match &self.startup_target {
            Some(MetaserverStartupTarget {
                action:
                    MetaserverStartupAction::JoinGame {
                        host_user_id,
                        game_name,
                    },
                ..
            }) => find_startup_join_game(
                &self.room.games,
                game_kind,
                *host_user_id,
                game_name.as_ref(),
            ),
            _ => None,
        };
        let Some(game_id) = matched else {
            return SessionBridge::None;
        };
        self.clear_startup_target();
        self.room.selected_game = Some(game_id);
        self.attempt_join_game(game_kind, game_id)
    }

    fn maybe_refresh_tab(&mut self, now_ms: u64) {
        if !self.room.connected || !matches!(self.ui, MetaserverUi::Room) {
            return;
        }
        if now_ms.saturating_sub(self.last_tab_refresh_ms) < BUDDY_ORDER_REFRESH_INTERVAL_MS {
            return;
        }
        match self.room.active_tab {
            RoomTab::Buddies if self.room.buddies_tab_enabled => {
                self.last_tab_refresh_ms = now_ms;
                self.requests.push(MetaserverRequest::QueryBuddies);
            }
            RoomTab::Order if self.room.order_tab_enabled => {
                self.last_tab_refresh_ms = now_ms;
                self.requests.push(MetaserverRequest::QueryOrder);
            }
            _ => {}
        }
    }

    fn send_room_chat(&mut self, text: Text, appearance: &Appearance) {
        if text.0.is_empty() {
            return;
        }
        if text.0 == b".clear" {
            self.room.clear_chat();
            return;
        }
        if text.0 == b".version" {
            self.room.push_chat(RoomChatLine {
                kind: RoomChatKind::LocalCommand,
                sender_id: None,
                sender_name: Text::default(),
                color: [0; 4],
                text: Text(VERSION_LINE.to_vec()),
            });
            return;
        }
        if text.0 == b".userid" {
            let line = if let Some(selected_id) = self.room.selected_player
                && let Some(player) = self.room.player(selected_id)
            {
                format_userid_line(&player.name.0, player.player_id)
            } else {
                let own_name = self.own_display_name(appearance);
                format_userid_line(&own_name, self.room.user_id)
            };
            self.room.push_chat(RoomChatLine {
                kind: RoomChatKind::LocalCommand,
                sender_id: None,
                sender_name: Text::default(),
                color: [0; 4],
                text: Text(line),
            });
            return;
        }

        let sender_name = self.own_display_name(appearance);
        let color = self.own_primary_color(appearance);
        let chat = ChatPacket::new(color, 0, self.room.user_id, 0, sender_name, text.0);
        self.requests.push(MetaserverRequest::SendRoomChat(chat));
    }

    fn send_whisper(&mut self, target_id: u32, text: Text, appearance: &Appearance) {
        if text.0.is_empty() {
            return;
        }
        let sender_name = self.own_display_name(appearance);
        let color = self.own_primary_color(appearance);
        let chat = ChatPacket::new(
            color,
            CHAT_FLAG_WHISPER,
            self.room.user_id,
            target_id,
            sender_name,
            text.0,
        );
        self.requests
            .push(MetaserverRequest::SendWhisper { target_id, chat });
    }

    fn begin_host(
        &mut self,
        game_kind: GameKind,
        name: Text,
        password: Text,
        port: u16,
        room_id: i16,
        autohost: bool,
    ) -> SessionBridge {
        let recording_stream_allowed =
            game_kind == GameKind::Myth2 && self.room.supports_recording_stream();
        self.room.autohost_armed = autohost;
        self.connection_lost_in_game = false;
        self.active_game = Some(MetaserverGameContext {
            is_host: true,
            game_kind,
            game_id: 0,
            port,
            room_id,
            autohost,
            game_advertised: false,
            in_progress: false,
            recording_stream_allowed,
            recording_stream_active: false,
        });
        self.requests
            .push(MetaserverRequest::ConfigureGameTransport {
                on_metaserver: true,
                use_greeting: false,
                autohost,
            });
        SessionBridge::LaunchHost {
            name,
            password,
            port,
            room_id,
        }
    }

    fn attempt_join_game(&mut self, game_kind: GameKind, game_id: u32) -> SessionBridge {
        self.attempt_join_game_with_fetch(game_kind, game_id, self.auto_fetch_plugins)
    }

    pub(crate) fn join_game_after_plugin_fetch(
        &mut self,
        game_kind: GameKind,
        game_id: u32,
    ) -> SessionBridge {
        if !matches!(self.ui, MetaserverUi::Room) {
            return SessionBridge::None;
        }
        self.attempt_join_game_with_fetch(game_kind, game_id, false)
    }

    fn attempt_join_game_with_fetch(
        &mut self,
        game_kind: GameKind,
        game_id: u32,
        allow_auto_fetch: bool,
    ) -> SessionBridge {
        let Some(game) = self.room.game(game_id).cloned() else {
            return SessionBridge::None;
        };
        if let Some(incompat) = &game.incompatible {
            if allow_auto_fetch
                && game_kind == GameKind::Myth2
                && let GameIncompatibility::MissingPlugins(missing) = incompat
                && !game.is_closed
                && (!game.in_progress || game.allows_midgame)
            {
                return SessionBridge::ResolveMissingPlugins {
                    source: crate::plugin_fetch::PluginFetchSource::MetaserverRoom { game_id },
                    plugins: missing
                        .iter()
                        .map(crate::plugin_fetch::MissingPluginSpec::from_net_plugin)
                        .collect(),
                };
            }
            self.ui = MetaserverUi::Error(MetaserverError {
                message: incompat.message(),
                code: None,
                return_to: ErrorReturn::Room,
            });
            return SessionBridge::None;
        }
        if game.is_closed {
            self.ui = MetaserverUi::Error(MetaserverError {
                message: Text(b"That game is closed to new players.".to_vec()),
                code: None,
                return_to: ErrorReturn::Room,
            });
            return SessionBridge::None;
        }
        if game.in_progress && !game.allows_midgame {
            self.ui = MetaserverUi::Error(MetaserverError {
                message: Text(b"That game is already in progress.".to_vec()),
                code: None,
                return_to: ErrorReturn::Room,
            });
            return SessionBridge::None;
        }
        if game.has_password {
            self.ui = MetaserverUi::PasswordPrompt(GamePasswordPrompt {
                game_id: game.game_id,
                game_name: Text(game.description.game_name.clone()),
                host_address: game.host_address,
                port: game.port,
                target_room_id: game.room_id,
                password: Text::default(),
            });
            return SessionBridge::None;
        }
        self.proceed_join(
            game_kind,
            game.game_id,
            game.host_address,
            game.port,
            game.room_id,
            Text::default(),
        )
    }

    fn proceed_join(
        &mut self,
        game_kind: GameKind,
        game_id: u32,
        host_address: String,
        port: u16,
        target_room_id: i16,
        password: Text,
    ) -> SessionBridge {
        let current_room = self.room.active_room_id;
        if current_room.is_some()
            && current_room != Some(target_room_id)
            && self
                .room
                .rooms
                .iter()
                .any(|r| r.info.room_id == target_room_id)
        {
            self.pending_join = Some(PendingMetaserverJoin {
                game_id,
                host_address,
                port,
                password,
                target_room_id,
            });
            self.switch_room(target_room_id);
            return SessionBridge::None;
        }

        let room_id = current_room.unwrap_or(target_room_id);
        self.connection_lost_in_game = false;
        self.active_game = Some(MetaserverGameContext {
            is_host: false,
            game_kind,
            game_id,
            port,
            room_id,
            autohost: false,
            game_advertised: false,
            in_progress: false,
            recording_stream_allowed: false,
            recording_stream_active: false,
        });
        self.requests
            .push(MetaserverRequest::ConfigureGameTransport {
                on_metaserver: true,
                use_greeting: false,
                autohost: false,
            });
        self.requests.push(MetaserverRequest::SetInGame(true));
        let address = Text(format!("{host_address}:{port}").into_bytes());
        SessionBridge::LaunchJoin { address, password }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_wire_event(
        &mut self,
        event: MetaserverEvent,
        game_kind: GameKind,
        installed_plugins: &[Plugin],
        foundation_checksum: u32,
        tfl_data: DataChecksums,
        tfl_external_plugins: &[TflExternalPlugin],
        hosted_game_name: Option<&[u8]>,
    ) -> SessionBridge {
        match event {
            MetaserverEvent::LoggedIn { user_id, order_id } => {
                self.room.user_id = user_id;
                self.room.order_id = order_id;
                self.room.order_tab_enabled = order_id != 0 || !self.room.order_members.is_empty();
                if let MetaserverUi::Connecting(conn) = &mut self.ui {
                    conn.stage = ConnectStage::Authenticating;
                    conn.message = Text(b"Loading room list...".to_vec());
                }
            }
            MetaserverEvent::CanonicalPlayerData { aux, data } => {
                self.canonical_aux = Some(aux);
                if aux.order_id != 0 {
                    self.room.order_id = aux.order_id;
                    self.room.order_tab_enabled = true;
                }
                if let Ok(parsed) = MetaserverPlayerData::read(&data) {
                    self.canonical_player = Some(parsed);
                }
            }
            MetaserverEvent::RoomList(rooms) => {
                self.update_rooms(&rooms);
                if matches!(
                    self.ui,
                    MetaserverUi::Connecting(MetaserverConnecting {
                        stage: ConnectStage::Login | ConnectStage::Authenticating,
                        ..
                    })
                ) {
                    if let Some(target) = self.pick_initial_room(&rooms) {
                        self.ui = MetaserverUi::Connecting(MetaserverConnecting {
                            stage: ConnectStage::EnteringRoom {
                                room_id: target.room_id,
                            },
                            message: Text(b"Entering room...".to_vec()),
                            host: target.host.clone(),
                            port: target.port,
                        });
                        self.requests.push(MetaserverRequest::ConnectRoom(target));
                    } else {
                        self.requests.push(MetaserverRequest::Disconnect);
                        let err = self.pending_room_entry_error.take().map_or_else(
                            || MetaserverError {
                                message: Text(b"No rooms available on metaserver.".to_vec()),
                                code: None,
                                return_to: ErrorReturn::NetPlayer,
                            },
                            |mut err| {
                                err.return_to = ErrorReturn::NetPlayer;
                                err
                            },
                        );
                        self.ui = MetaserverUi::Error(err);
                    }
                }
            }
            MetaserverEvent::ConnectRoom(target) => {
                self.requests.push(MetaserverRequest::ConnectRoom(target));
            }
            MetaserverEvent::RoomEntered {
                room_id,
                user_id,
                max_players_per_room,
            } => {
                if user_id != 0 {
                    self.room.user_id = user_id;
                }
                self.room.max_players_per_room = max_players_per_room;
                self.room.active_room_id = Some(room_id);
                self.room.pending_room_id = None;
                self.room.connected = true;
                let skip_last_room_save =
                    std::mem::take(&mut self.preserve_last_room_once) || self.transient_connect;
                if !skip_last_room_save {
                    self.config.settings.last_room = Some(room_id);
                    self.requests.push(MetaserverRequest::SaveSettings(
                        self.config.settings.clone(),
                    ));
                }
                self.refresh_room_full_flags();
                self.room.rooms_rev = self.room.rooms_rev.wrapping_add(1);
                if let Some(err) = self.pending_room_entry_error.take() {
                    self.ui = MetaserverUi::Error(err);
                    return SessionBridge::None;
                }
                self.ui = MetaserverUi::Room;
                if let Some(pending) = self.pending_join.take()
                    && pending.target_room_id == room_id
                {
                    return self.proceed_join(
                        game_kind,
                        pending.game_id,
                        pending.host_address,
                        pending.port,
                        pending.target_room_id,
                        pending.password,
                    );
                }
                if let Some(target) = self.startup_target.as_ref()
                    && target.room_id.is_none_or(|rid| rid == room_id)
                {
                    match &target.action {
                        MetaserverStartupAction::EnterRoomOnly => {
                            self.clear_startup_target();
                        }
                        MetaserverStartupAction::HostGame { .. } => {
                            let Some(MetaserverStartupTarget {
                                action:
                                    MetaserverStartupAction::HostGame {
                                        name,
                                        password,
                                        port,
                                        autohost,
                                    },
                                ..
                            }) = self.clear_and_take_startup_target()
                            else {
                                unreachable!();
                            };
                            return self
                                .begin_host(game_kind, name, password, port, room_id, autohost);
                        }
                        MetaserverStartupAction::JoinGame { .. } => {
                            self.startup_join_waiting_room = Some(room_id);
                            self.startup_join_wait_started_ms = None;
                            if !self.room.games.is_empty() {
                                return self.try_fulfill_startup_join(game_kind);
                            }
                        }
                    }
                }
            }
            MetaserverEvent::Motd(motd) => {
                let text = Text(motd);
                self.room.motd = Some(text.clone());
                if !text.0.is_empty() {
                    self.room.push_chat(RoomChatLine {
                        kind: RoomChatKind::Motd,
                        sender_id: None,
                        sender_name: Text::default(),
                        color: [0; 4],
                        text,
                    });
                }
            }
            MetaserverEvent::PlayerList(entries) => {
                self.apply_player_list(&entries);
            }
            MetaserverEvent::GameList(entries) => {
                self.apply_game_list(
                    &entries,
                    game_kind,
                    installed_plugins,
                    foundation_checksum,
                    tfl_data,
                    tfl_external_plugins,
                    hosted_game_name,
                );
                return self.try_fulfill_startup_join(game_kind);
            }
            MetaserverEvent::RoomChat(chat) => {
                if !self.room.is_gagged(chat.sender_id) {
                    self.room.push_chat(RoomChatLine {
                        kind: RoomChatKind::Chat,
                        sender_id: Some(chat.sender_id),
                        sender_name: Text(chat.sender_name),
                        color: chat.color,
                        text: Text(chat.message),
                    });
                }
            }
            MetaserverEvent::Whisper {
                sender_id,
                target_id,
                chat,
            } => {
                let is_outgoing = (self.room.user_id != 0 && sender_id == self.room.user_id)
                    || (chat.flags & CHAT_FLAG_LOCAL_ECHO) != 0;
                if is_outgoing {
                    let effective_target = if target_id != 0 {
                        target_id
                    } else {
                        chat.target_id
                    };
                    let target_name = self
                        .room
                        .player(effective_target)
                        .map(|p| p.name.clone())
                        .unwrap_or_else(|| Text(format!("Player {effective_target}").into_bytes()));
                    self.room.push_chat(RoomChatLine {
                        kind: RoomChatKind::WhisperTo,
                        sender_id: Some(effective_target),
                        sender_name: target_name,
                        color: chat.color,
                        text: Text(chat.message),
                    });
                } else if !self.room.is_gagged(sender_id) {
                    self.room.push_chat(RoomChatLine {
                        kind: RoomChatKind::WhisperFrom,
                        sender_id: Some(sender_id),
                        sender_name: Text(chat.sender_name),
                        color: chat.color,
                        text: Text(chat.message),
                    });
                }
            }
            MetaserverEvent::ServerMessage { code, text } => {
                return self.handle_server_message(code, text);
            }
            MetaserverEvent::ServerNotice { text, .. } => {
                if !text.is_empty() {
                    self.room.push_chat(RoomChatLine {
                        kind: RoomChatKind::ServerNotice,
                        sender_id: None,
                        sender_name: Text::default(),
                        color: [0; 4],
                        text: Text(text),
                    });
                }
            }
            MetaserverEvent::BuddyList(entries) => {
                self.room.buddies = entries.into_iter().filter(|b| b.player_id != 0).collect();
                self.room.buddies_tab_enabled = !self.room.buddies.is_empty();
                if !self.room.buddies_tab_enabled && self.room.active_tab == RoomTab::Buddies {
                    self.room.active_tab = RoomTab::Players;
                }
                self.room.refresh_player_flags();
                self.room.buddies_rev = self.room.buddies_rev.wrapping_add(1);
                self.room.order_rev = self.room.order_rev.wrapping_add(1);
            }
            MetaserverEvent::OrderMemberList(members) => {
                self.room.order_members = members;
                self.room.order_tab_enabled =
                    self.room.order_id != 0 || !self.room.order_members.is_empty();
                if !self.room.order_tab_enabled && self.room.active_tab == RoomTab::Order {
                    self.room.active_tab = RoomTab::Players;
                }
                self.room.order_rev = self.room.order_rev.wrapping_add(1);
            }
            MetaserverEvent::PlayerSearchReply(entries) => {
                let results = self.decode_search_entries(&entries);
                if let MetaserverUi::FindPlayer(modal) = &mut self.ui {
                    modal.searching = false;
                    modal.selected = (!results.is_empty()).then_some(0);
                    modal.results = results;
                }
            }
            MetaserverEvent::BuddyQueryReply(entries) => {
                self.room.buddy_results = self.decode_search_entries(&entries);
                self.room.buddies_rev = self.room.buddies_rev.wrapping_add(1);
            }
            MetaserverEvent::OrderQueryReply(entries) => {
                self.room.order_results = self.decode_search_entries(&entries);
                self.room.order_rev = self.room.order_rev.wrapping_add(1);
            }
            MetaserverEvent::PlayerInfoReply(info) => {
                if let MetaserverUi::PlayerInfo(modal) = &mut self.ui
                    && modal.player_id == info.user_id
                {
                    modal.loading = false;
                    modal.city = Text(info.strings[3].clone());
                    modal.state = Text(info.strings[4].clone());
                    modal.country = Text(info.strings[5].clone());
                    modal.quote = Text(info.strings[6].clone());
                    modal.dirty = false;
                    modal.info = Some(info);
                }
            }
            MetaserverEvent::UrlPrompt { message, url, .. } => {
                self.ui = MetaserverUi::UrlPrompt(UrlPromptModal {
                    message: Text(message),
                    url: Text(url),
                });
            }
            MetaserverEvent::HostProxyConnect(proxy) => {
                if self.active_game_is_host() {
                    self.requests
                        .push(MetaserverRequest::HostProxyConnect(proxy));
                }
            }
            MetaserverEvent::ProtocolError(err) => {
                let message = Text(format!("Metaserver protocol error: {err}").into_bytes());
                self.pending_join = None;
                self.room.pending_room_id = None;
                self.clear_startup_target();
                if self.active_game.is_some() {
                    self.room.connected = false;
                    self.connection_lost_in_game = true;
                    return SessionBridge::NotifyLobbyDisconnected;
                }
                self.room.connected = false;
                self.requests.push(MetaserverRequest::Disconnect);
                self.ui = MetaserverUi::Error(MetaserverError {
                    message,
                    code: None,
                    return_to: ErrorReturn::MainMenu,
                });
            }
            MetaserverEvent::Disconnected => {
                self.pending_join = None;
                self.room.pending_room_id = None;
                self.room.connected = false;
                if self.active_game.is_some() {
                    self.connection_lost_in_game = true;
                    return SessionBridge::NotifyLobbyDisconnected;
                }
                if !matches!(
                    self.ui,
                    MetaserverUi::Hidden | MetaserverUi::Error(_) | MetaserverUi::ServerSelect(_)
                ) {
                    self.clear_startup_target();
                    self.ui = MetaserverUi::Error(MetaserverError {
                        message: Text(DISCONNECTED_NOTICE.to_vec()),
                        code: None,
                        return_to: ErrorReturn::MainMenu,
                    });
                }
            }
            MetaserverEvent::RoomBroadcastRaw(_)
            | MetaserverEvent::DirectedRaw { .. }
            | MetaserverEvent::GameSearchReply(_)
            | MetaserverEvent::UpdateInfo { .. }
            | MetaserverEvent::DataChunkRequest { .. } => {}
        }
        SessionBridge::None
    }

    fn handle_server_message(&mut self, code: u32, text: Vec<u8>) -> SessionBridge {
        if code == message_code::ROOM_LOGIN_OK {
            return SessionBridge::None;
        }
        let message = if text.is_empty() {
            Text(default_message_for_code(code).to_vec())
        } else {
            Text(text)
        };
        match code {
            message_code::SERVER_DOWN
            | message_code::OLD_VERSION
            | message_code::BAD_AUTH
            | message_code::INVALID_TOKEN
            | message_code::ALREADY_LOGGED_IN
            | message_code::ACCOUNT_LOCKED
            | message_code::UNSUPPORTED_SERVER
            | message_code::GUEST_NOT_ALLOWED
            | message_code::GUEST_NAME_TAKEN => {
                self.pending_join = None;
                self.startup_join_waiting_room = None;
                self.startup_join_wait_started_ms = None;
                self.pending_room_entry_error = None;
                self.preserve_last_room_once = false;
                self.room.connected = false;
                self.requests.push(MetaserverRequest::Disconnect);
                self.ui = MetaserverUi::Error(MetaserverError {
                    message,
                    code: Some(code),
                    return_to: ErrorReturn::NetPlayer,
                });
            }
            message_code::ROOM_FULL => {
                self.pending_join = None;
                self.room.pending_room_id = None;
                if !self.room.connected
                    && let Some(target_room_id) =
                        self.startup_target.as_ref().and_then(|t| t.room_id)
                    && matches!(
                        self.ui,
                        MetaserverUi::Connecting(MetaserverConnecting {
                            stage: ConnectStage::EnteringRoom { room_id },
                            ..
                        }) if room_id == target_room_id
                    )
                {
                    if let Some(entry) = self
                        .room
                        .rooms
                        .iter_mut()
                        .find(|r| r.info.room_id == target_room_id)
                    {
                        entry.is_full = true;
                    }
                    self.clear_startup_target();
                    if let Some(fallback) = self.pick_fallback_room_excluding(Some(target_room_id))
                    {
                        self.pending_room_entry_error = Some(MetaserverError {
                            message: Text(
                                format!("Requested metaserver room {target_room_id} is full.")
                                    .into_bytes(),
                            ),
                            code: Some(code),
                            return_to: ErrorReturn::Room,
                        });
                        self.preserve_last_room_once = true;
                        self.ui = MetaserverUi::Connecting(MetaserverConnecting {
                            stage: ConnectStage::EnteringRoom {
                                room_id: fallback.room_id,
                            },
                            message: Text(b"Entering room...".to_vec()),
                            host: fallback.host.clone(),
                            port: fallback.port,
                        });
                        self.requests.push(MetaserverRequest::ConnectRoom(fallback));
                        return SessionBridge::None;
                    }
                }
                let return_to = if self.room.connected {
                    self.room.rooms_rev = self.room.rooms_rev.wrapping_add(1);
                    ErrorReturn::Room
                } else {
                    self.requests.push(MetaserverRequest::Disconnect);
                    ErrorReturn::NetPlayer
                };
                self.ui = MetaserverUi::Error(MetaserverError {
                    message,
                    code: Some(code),
                    return_to,
                });
            }
            _ => {
                if self.room.connected {
                    self.room.push_chat(RoomChatLine {
                        kind: RoomChatKind::ServerNotice,
                        sender_id: None,
                        sender_name: Text::default(),
                        color: [0; 4],
                        text: message,
                    });
                } else {
                    self.requests.push(MetaserverRequest::Disconnect);
                    self.ui = MetaserverUi::Error(MetaserverError {
                        message,
                        code: Some(code),
                        return_to: ErrorReturn::NetPlayer,
                    });
                }
            }
        }
        SessionBridge::None
    }

    fn update_rooms(&mut self, rooms: &[RoomInfo]) {
        let max_players = i32::from(self.room.max_players_per_room);
        self.room.rooms = rooms
            .iter()
            .map(|&info| RoomEntry {
                info,
                name: self.config.room_name(info.room_id),
                is_ranked: info.room_type == ROOM_TYPE_RANKED,
                is_tournament: info.room_type == ROOM_TYPE_TOURNAMENT,
                supports_film_stream: info.supports_recording_stream(),
                is_full: max_players > 0 && i32::from(info.player_count) >= max_players,
                is_locked: info.room_flags & ROOM_FLAG_LOCKED != 0,
            })
            .collect();
        self.room.rooms_rev = self.room.rooms_rev.wrapping_add(1);
    }

    fn refresh_room_names(&mut self) {
        for room in &mut self.room.rooms {
            room.name = self.config.room_name(room.info.room_id);
        }
        self.room.rooms_rev = self.room.rooms_rev.wrapping_add(1);
    }

    fn refresh_room_full_flags(&mut self) {
        let max_players = i32::from(self.room.max_players_per_room);
        if max_players <= 0 {
            return;
        }
        for room in &mut self.room.rooms {
            room.is_full = i32::from(room.info.player_count) >= max_players;
        }
        self.room.rooms_rev = self.room.rooms_rev.wrapping_add(1);
    }

    fn clear_and_take_startup_target(&mut self) -> Option<MetaserverStartupTarget> {
        self.startup_join_waiting_room = None;
        self.startup_join_wait_started_ms = None;
        self.pending_room_entry_error = None;
        self.startup_target.take()
    }

    fn room_target_of(&self, info: &RoomInfo) -> RoomTarget {
        RoomTarget {
            room_id: info.room_id,
            host: info.resolve_host(&self.login_host),
            port: info.port,
            room_type: info.room_type,
            room_flags: info.room_flags,
        }
    }

    fn pick_fallback_room_excluding(&self, excluded_room_id: Option<i16>) -> Option<RoomTarget> {
        let usable =
            |r: &&RoomEntry| excluded_room_id != Some(r.info.room_id) && !r.is_locked && !r.is_full;
        let chosen = self
            .config
            .settings
            .last_room
            .and_then(|last| {
                self.room
                    .rooms
                    .iter()
                    .find(|r| r.info.room_id == last && usable(r))
            })
            .or_else(|| self.room.rooms.iter().find(usable))?;
        Some(self.room_target_of(&chosen.info))
    }

    fn pick_initial_room(&mut self, rooms: &[RoomInfo]) -> Option<RoomTarget> {
        if let Some(target_room_id) = self.startup_target.as_ref().and_then(|t| t.room_id) {
            let entry = self
                .room
                .rooms
                .iter()
                .find(|r| r.info.room_id == target_room_id);
            if let Some(entry) = entry
                && !entry.is_locked
                && !entry.is_full
            {
                let target = self.room_target_of(&entry.info);
                self.preserve_last_room_once = true;
                return Some(target);
            }
            let err = match entry {
                None => MetaserverError {
                    message: Text(
                        format!("Requested metaserver room {target_room_id} is unavailable.")
                            .into_bytes(),
                    ),
                    code: None,
                    return_to: ErrorReturn::Room,
                },
                Some(e) if e.is_locked => MetaserverError {
                    message: Text(
                        format!("Requested metaserver room {target_room_id} is locked.")
                            .into_bytes(),
                    ),
                    code: None,
                    return_to: ErrorReturn::Room,
                },
                Some(_) => MetaserverError {
                    message: Text(
                        format!("Requested metaserver room {target_room_id} is full.").into_bytes(),
                    ),
                    code: Some(message_code::ROOM_FULL),
                    return_to: ErrorReturn::Room,
                },
            };
            self.clear_startup_target();
            if let Some(fallback) = self.pick_fallback_room_excluding(Some(target_room_id)) {
                self.pending_room_entry_error = Some(err);
                self.preserve_last_room_once = true;
                return Some(fallback);
            }
            if !rooms.is_empty() {
                self.pending_room_entry_error = Some(err);
            }
            return None;
        }
        let chosen = self
            .config
            .settings
            .last_room
            .and_then(|last| {
                rooms
                    .iter()
                    .find(|r| r.room_id == last && r.room_flags & ROOM_FLAG_LOCKED == 0)
            })
            .or_else(|| rooms.iter().find(|r| r.room_flags & ROOM_FLAG_LOCKED == 0))
            .or_else(|| rooms.first())?;
        Some(self.room_target_of(chosen))
    }

    fn apply_player_list(&mut self, entries: &[PlayerListEntry]) {
        for entry in entries {
            let id = entry.aux.player_id;
            match entry.aux.verb {
                verb::DELETE => {
                    self.room.players.retain(|p| p.player_id != id);
                    if self.room.selected_player == Some(id) {
                        self.room.selected_player = None;
                    }
                }
                verb::ADD | verb::CHANGE => {
                    let parsed = entry.player_data().unwrap_or_default();
                    let player = RoomPlayer {
                        player_id: id,
                        room_id: entry.aux.room_id,
                        name: Text(parsed.name),
                        team_name: Text(parsed.team_name),
                        icon_index: parsed.icon_index,
                        caste_index: parsed.caste_index,
                        rank_icon: effective_rank_icon(&entry.aux),
                        ranking: entry.aux.ranking,
                        order_id: entry.aux.order_id,
                        flags: entry.aux.flags,
                        colors: parsed.colors,
                        in_game: parsed.in_game != 0,
                        is_admin: entry.aux.flags & PLAYER_FLAG_ADMIN != 0,
                        is_guest: entry.aux.flags & PLAYER_FLAG_GUEST != 0,
                        is_buddy: self.room.is_buddy(id),
                        is_gagged: self.room.is_gagged(id),
                        version: parsed.version,
                        build: parsed.build,
                    };
                    if let Some(existing) = self.room.players.iter_mut().find(|p| p.player_id == id)
                    {
                        *existing = player;
                    } else {
                        self.room.players.push(player);
                    }
                }
                _ => {}
            }
        }
        self.room.players.sort_by(|a, b| {
            b.rank_icon
                .cmp(&a.rank_icon)
                .then_with(|| a.name.0.cmp(&b.name.0))
                .then_with(|| a.player_id.cmp(&b.player_id))
        });
        if let Some(target_id) = self.pending_select_player
            && self.room.player(target_id).is_some()
        {
            self.room.active_tab = RoomTab::Players;
            self.room.selected_player = Some(target_id);
            self.pending_select_player = None;
        }
        self.room.players_rev = self.room.players_rev.wrapping_add(1);
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_game_list(
        &mut self,
        entries: &[GameListEntry],
        game_kind: GameKind,
        installed_plugins: &[Plugin],
        foundation_checksum: u32,
        tfl_data: DataChecksums,
        tfl_external_plugins: &[TflExternalPlugin],
        hosted_game_name: Option<&[u8]>,
    ) {
        let fallback_host = self
            .room
            .active_room()
            .map(|r| r.info.resolve_host(&self.login_host))
            .unwrap_or_else(|| self.login_host.clone());
        let active_room_id = self.room.active_room_id.unwrap_or(0);
        let host_user_id = (self.room.user_id != 0).then_some(self.room.user_id);
        let expected_name = hosted_game_name.map(normalized_wire_game_name);
        let mut fallback_game_id = None;
        for entry in entries {
            let game_id = entry.aux.game_id;
            match u16::from(entry.aux.verb) {
                verb::DELETE => {
                    self.room.games.retain(|g| g.game_id != game_id);
                    if self.room.selected_game == Some(game_id) {
                        self.room.selected_game = None;
                    }
                    if let Some(ctx) = &mut self.active_game
                        && ctx.is_host
                        && ctx.game_id != 0
                        && ctx.game_id == game_id
                    {
                        ctx.game_id = 0;
                    }
                    if fallback_game_id == Some(game_id) {
                        fallback_game_id = None;
                    }
                }
                verb::ADD | verb::CHANGE => {
                    let Ok(blob) = entry.game_blob() else {
                        continue;
                    };
                    let blob_kind = blob.game_kind();
                    let (description, blob_room_id) = blob.to_game_description();
                    let room_id = if blob_room_id != 0 {
                        blob_room_id
                    } else {
                        active_room_id
                    };
                    if let Some(ctx) = &mut self.active_game
                        && ctx.is_host
                        && ctx.game_id == 0
                        && entry.aux.port == ctx.port
                        && blob_kind == ctx.game_kind
                        && expected_name
                            .is_some_and(|n| n == normalized_wire_game_name(&description.game_name))
                        && host_user_id.is_none_or(|uid| {
                            entry.aux.creating_player_id == 0 || entry.aux.creating_player_id == uid
                        })
                    {
                        if host_user_id.is_none_or(|uid| entry.aux.creating_player_id == uid) {
                            ctx.game_id = game_id;
                            fallback_game_id = None;
                        } else if fallback_game_id.is_none() {
                            fallback_game_id = Some(game_id);
                        }
                    }
                    let host_address = if entry.aux.host_ip != 0 && entry.aux.host_ip != u32::MAX {
                        let [a, b, c, d] = entry.aux.host_ip.to_be_bytes();
                        format!("{a}.{b}.{c}.{d}")
                    } else {
                        fallback_host.clone()
                    };
                    let incompatible = check_game_compatibility_with_tfl(
                        &description,
                        game_kind,
                        installed_plugins,
                        foundation_checksum,
                        tfl_data,
                        tfl_external_plugins,
                    );
                    let game = RoomGame {
                        game_id,
                        creating_player_id: entry.aux.creating_player_id,
                        host_ip: entry.aux.host_ip,
                        host_address,
                        port: entry.aux.port,
                        scoring: description.parameters.game_type as u8,
                        seconds_remaining: entry.aux.seconds_remaining,
                        room_id,
                        has_password: description.flags & FLAG_PASSWORD != 0,
                        in_progress: description.flags & GAME_FLAG_IN_PROGRESS != 0,
                        allows_midgame: description.flags & GAME_FLAG_MIDGAME_ALLOWED != 0,
                        is_closed: description.flags & GAME_FLAG_CLOSED != 0,
                        description,
                        incompatible,
                    };
                    if let Some(existing) =
                        self.room.games.iter_mut().find(|g| g.game_id == game_id)
                    {
                        *existing = game;
                    } else {
                        self.room.games.push(game);
                    }
                }
                _ => {}
            }
        }
        if let Some(ctx) = &mut self.active_game
            && ctx.is_host
            && ctx.game_id == 0
            && let Some(id) = fallback_game_id
        {
            ctx.game_id = id;
        }
        self.room.games_rev = self.room.games_rev.wrapping_add(1);
    }

    fn decode_search_entries(&self, entries: &[PlayerSearchEntry]) -> Vec<SearchPlayerResult> {
        entries
            .iter()
            .map(|entry| {
                let parsed = entry.player_data().unwrap_or_default();
                let room_id = entry.room_id as i16;
                SearchPlayerResult {
                    player_id: entry.aux.player_id,
                    room_id,
                    room_name: self.config.room_name(room_id),
                    name: Text(parsed.name),
                    team_name: Text(parsed.team_name),
                    rank_icon: effective_rank_icon(&entry.aux),
                    order_id: entry.aux.order_id,
                    flags: entry.aux.flags,
                    in_game: parsed.in_game != 0,
                    colors: parsed.colors,
                }
            })
            .collect()
    }

    fn own_display_name(&self, appearance: &Appearance) -> Vec<u8> {
        if let Some(canonical) = &self.canonical_player
            && !canonical.name.is_empty()
        {
            return canonical.name.clone();
        }
        until_nul(&appearance.name).to_vec()
    }

    fn own_primary_color(&self, appearance: &Appearance) -> [u16; 4] {
        let colors = self
            .canonical_player
            .as_ref()
            .map_or(appearance.colors, |p| p.colors);
        [colors[0], colors[1], colors[2], colors[3]]
    }
}

fn effective_rank_icon(aux: &PlayerAuxData) -> i16 {
    if aux.flags & PLAYER_FLAG_SPECIAL_RANK != 0 {
        SPECIAL_MAX_RANK
    } else {
        aux.caste_icon as i16
    }
}

pub fn normalized_wire_game_name(raw: &[u8]) -> &[u8] {
    let trimmed = until_nul(raw);
    &trimmed[..trimmed.len().min(GAME_NAME_MAX - 1)]
}

fn find_startup_join_game(
    games: &[RoomGame],
    game_kind: GameKind,
    host_user_id: Option<u32>,
    game_name: Option<&Text>,
) -> Option<u32> {
    let target_uid = host_user_id.filter(|&id| id != 0);
    if let Some(uid) = target_uid
        && let Some(game) = games
            .iter()
            .find(|g| g.creating_player_id == uid && GameKind::of(&g.description) == game_kind)
            .or_else(|| games.iter().find(|g| g.creating_player_id == uid))
    {
        return Some(game.game_id);
    }
    if let Some(target_name) = game_name {
        let wanted = normalized_wire_game_name(&target_name.0);
        if !wanted.is_empty() {
            let allow_any_creator = target_uid.is_none();
            let matches_name = |g: &&RoomGame| {
                (allow_any_creator || g.creating_player_id == 0)
                    && normalized_wire_game_name(&g.description.game_name)
                        .eq_ignore_ascii_case(wanted)
            };
            if let Some(game) = games
                .iter()
                .find(|g| matches_name(g) && GameKind::of(&g.description) == game_kind)
                .or_else(|| games.iter().find(matches_name))
            {
                return Some(game.game_id);
            }
        }
    }
    None
}

pub fn build_hosted_game_blob(
    description: &GameDescription,
    room_id: i16,
    game_kind: GameKind,
    locked: bool,
    in_progress: bool,
) -> MetaserverGameBlob {
    let mut blob =
        MetaserverGameBlob::from_game_description_for_kind(description, room_id, game_kind);
    if locked {
        blob.flags |= GAME_FLAG_CLOSED;
    } else {
        blob.flags &= !GAME_FLAG_CLOSED;
    }
    if in_progress {
        blob.flags |= GAME_FLAG_IN_PROGRESS;
    } else {
        blob.flags &= !GAME_FLAG_IN_PROGRESS;
    }
    blob
}

pub fn check_game_compatibility(
    description: &GameDescription,
    game_kind: GameKind,
    installed_plugins: &[Plugin],
    foundation_checksum: u32,
) -> Option<GameIncompatibility> {
    check_game_compatibility_with_tfl(
        description,
        game_kind,
        installed_plugins,
        foundation_checksum,
        [foundation_checksum, mandrake_net::tfl::NO_PLUGIN],
        &[],
    )
}

pub fn check_game_compatibility_with_tfl(
    description: &GameDescription,
    game_kind: GameKind,
    installed_plugins: &[Plugin],
    foundation_checksum: u32,
    tfl_data: DataChecksums,
    tfl_external_plugins: &[TflExternalPlugin],
) -> Option<GameIncompatibility> {
    let theirs = GameKind::of(description);
    if theirs != game_kind {
        return Some(GameIncompatibility::OtherGame(theirs));
    }
    match game_kind {
        GameKind::Myth2 => {
            if !description_valid(description) {
                return Some(GameIncompatibility::VersionMismatch(invalid_game_text(
                    description,
                    installed_plugins,
                )));
            }
            if foundation_checksum != 0 && description.foundation_checksum != foundation_checksum {
                return Some(GameIncompatibility::FoundationChecksumMismatch {
                    expected: foundation_checksum,
                    actual: description.foundation_checksum,
                });
            }
            let missing = missing_plugins(description, installed_plugins);
            if !missing.is_empty() {
                return Some(GameIncompatibility::MissingPlugins(missing));
            }
            None
        }
        GameKind::Tfl => {
            let host_archive = mandrake_net::tfl::archive_checksum(description);
            if tfl_data[0] != 0 && host_archive != tfl_data[0] {
                return Some(GameIncompatibility::FoundationChecksumMismatch {
                    expected: tfl_data[0],
                    actual: host_archive,
                });
            }
            let host_plugin = description.field_230;
            let have_plugin = host_plugin == tfl_data[1]
                || tfl_external_plugins
                    .iter()
                    .any(|p| p.checksum == host_plugin);
            if !have_plugin {
                return Some(GameIncompatibility::TflPluginMismatch {
                    host: host_plugin,
                    ours: tfl_data[1],
                });
            }
            None
        }
        GameKind::Myth3 => {
            if foundation_checksum != 0 && description.foundation_checksum != foundation_checksum {
                return Some(GameIncompatibility::FoundationChecksumMismatch {
                    expected: foundation_checksum,
                    actual: description.foundation_checksum,
                });
            }
            let missing = missing_plugins(description, installed_plugins);
            if !missing.is_empty() {
                return Some(GameIncompatibility::MissingPlugins(missing));
            }
            None
        }
    }
}

fn default_message_for_code(code: u32) -> &'static [u8] {
    match code {
        message_code::SERVER_DOWN => b"The metaserver is temporarily down.",
        message_code::OLD_VERSION => b"Your game version is too old for this metaserver.",
        message_code::BAD_AUTH => b"Incorrect login or password.",
        message_code::INVALID_TOKEN | message_code::ALREADY_LOGGED_IN => {
            b"Account is already logged in."
        }
        message_code::ROOM_FULL => b"The room is full.",
        message_code::ACCOUNT_LOCKED => b"This account is locked.",
        message_code::UNSUPPORTED_SERVER => b"Unsupported metaserver version.",
        message_code::GUEST_NOT_ALLOWED => b"Guest logins are not allowed on this server.",
        message_code::GUEST_NAME_TAKEN => b"That guest name is already in use.",
        _ => b"Metaserver error.",
    }
}

#[cfg(test)]
mod debug_redaction_tests {
    use super::*;

    fn assert_redacted(rendered: &str, raw_bytes: &[u8], plaintext: &str) {
        assert!(rendered.contains("<REDACTED>"), "{rendered}");
        assert!(!rendered.contains(plaintext), "{rendered}");
        assert!(!rendered.contains(&format!("{raw_bytes:?}")), "{rendered}");
    }

    #[test]
    fn metaserver_types_redact_passwords_in_debug() {
        let secret = "hunter2secret";
        let secret_bytes = secret.as_bytes();

        let mut settings = MetaserverSettings {
            login: Text(b"Alric".to_vec()),
            save_password: true,
            ..MetaserverSettings::default()
        };
        settings.set_password_plaintext(secret_bytes);
        let encoded = settings.encoded_password.clone();
        assert_redacted(&format!("{settings:?}"), &encoded, secret);

        let update_login = MetaserverAction::UpdateLogin {
            login: Text(b"Alric".to_vec()),
            password: Some(Text(secret_bytes.to_vec())),
            save_password: true,
            update_appearance: false,
        };
        assert_redacted(&format!("{update_login:?}"), secret_bytes, secret);

        let connect = MetaserverAction::Connect {
            login: Text(b"Alric".to_vec()),
            password: Text(secret_bytes.to_vec()),
            guest: false,
            save_password: true,
            update_appearance: false,
        };
        assert_redacted(&format!("{connect:?}"), secret_bytes, secret);

        let connect_transient = MetaserverAction::ConnectTransient {
            login: Text(b"Alric".to_vec()),
            password: Text(secret_bytes.to_vec()),
            guest: false,
            update_appearance: false,
        };
        assert_redacted(&format!("{connect_transient:?}"), secret_bytes, secret);

        let startup_host = MetaserverStartupAction::HostGame {
            name: Text(b"Game".to_vec()),
            password: Text(secret_bytes.to_vec()),
            port: 3453,
            autohost: false,
        };
        assert_redacted(&format!("{startup_host:?}"), secret_bytes, secret);

        let host_game = MetaserverAction::HostGame {
            name: Text(b"Game".to_vec()),
            password: Text(secret_bytes.to_vec()),
            port: 3453,
            autohost: false,
        };
        assert_redacted(&format!("{host_game:?}"), secret_bytes, secret);

        let submit_pw = MetaserverAction::SubmitGamePassword(Text(secret_bytes.to_vec()));
        assert_redacted(&format!("{submit_pw:?}"), secret_bytes, secret);

        let prompt = GamePasswordPrompt {
            game_id: 1,
            game_name: Text(b"Game".to_vec()),
            host_address: "127.0.0.1".to_owned(),
            port: 3453,
            target_room_id: 0,
            password: Text(secret_bytes.to_vec()),
        };
        assert_redacted(&format!("{prompt:?}"), secret_bytes, secret);

        let connect_req = MetaserverRequest::ConnectLogin {
            host: "example.invalid".to_owned(),
            port: DEFAULT_LOGIN_PORT,
            config: LoginConfig {
                login: b"Alric".to_vec(),
                password: secret_bytes.to_vec(),
                ..LoginConfig::default()
            },
        };
        assert_redacted(&format!("{connect_req:?}"), secret_bytes, secret);
    }
}

#[cfg(test)]
mod game_flag_tests {
    use super::*;

    /// The flags word is what original Myth II hosts send: 0x21 is a game in progress that can
    /// still be joined.
    #[test]
    fn listings_read_the_original_games_flags() {
        for (flags, in_progress, midgame, closed, password) in [
            (0x00, false, false, false, false),
            (0x21, true, true, false, false),
            (0x01, true, false, false, false),
            (0x11, true, false, true, false),
            (0x02, false, false, false, true),
        ] {
            let mut description =
                crate::net::host_description(&Text(b"Game".to_vec()), &Text::default(), 0);
            description.flags = flags;
            let blob = MetaserverGameBlob::from_game_description_for_kind(
                &description,
                1,
                GameKind::Myth2,
            );
            let mut entry = GameListEntry {
                aux: mandrake_net::metaserver::wire::GameAuxData::default(),
                raw_data: blob.to_bytes(),
            };
            entry.aux.game_id = 7;

            let mut session = MetaserverSession::new(MetaserverConfig::default());
            session.apply_game_list(
                &[entry],
                GameKind::Myth2,
                &[],
                0,
                DataChecksums::default(),
                &[],
                None,
            );
            let game = session.room.game(7).expect("listed");
            assert_eq!(
                (
                    game.in_progress,
                    game.allows_midgame,
                    game.is_closed,
                    game.has_password
                ),
                (in_progress, midgame, closed, password),
                "flags {flags:#x}"
            );
        }
    }
}
