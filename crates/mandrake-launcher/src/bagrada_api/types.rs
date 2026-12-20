use std::fmt;

use mandrake_tag::tfl::Game;
use serde_json::{Map, Value, json};

pub const DEFAULT_BAGRADA_RANK_SERVER_BASE: &str = "https://bagrada.net/rank-server";
pub const DEFAULT_BAGRADA_API_TITLE: &str = "mandrake";
pub const BAGRADA_PROTOCOL_VERSION: u32 = 1;
pub const MAX_OUTBOUND_WS_FRAME_BYTES: usize = 4096;
pub const MAX_CHAT_TEXT_CHARS: usize = 255;

fn obj_str(obj: &Map<String, Value>, key: &str) -> String {
    obj.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn obj_opt_str(obj: &Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn obj_u64(obj: &Map<String, Value>, key: &str) -> u64 {
    obj.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn obj_u32(obj: &Map<String, Value>, key: &str) -> u32 {
    obj_u64(obj, key).min(u64::from(u32::MAX)) as u32
}

fn obj_u16_opt(obj: &Map<String, Value>, key: &str) -> Option<u16> {
    obj.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u16::try_from(n).ok())
}

fn obj_i32(obj: &Map<String, Value>, key: &str) -> i32 {
    obj.get(key)
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(0)
}

fn obj_i16(obj: &Map<String, Value>, key: &str) -> i16 {
    obj.get(key)
        .and_then(Value::as_i64)
        .and_then(|n| i16::try_from(n).ok())
        .unwrap_or(0)
}

fn obj_bool(obj: &Map<String, Value>, key: &str) -> bool {
    obj.get(key).and_then(Value::as_bool).unwrap_or(false)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApprovedTitle {
    pub slug: String,
    pub name: String,
    pub tag: String,
    pub website: String,
    pub description: String,
}

impl ApprovedTitle {
    pub fn from_json_value(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        Some(Self {
            slug: obj_str(obj, "slug"),
            name: obj_str(obj, "name"),
            tag: obj_str(obj, "tag"),
            website: obj_str(obj, "website"),
            description: obj_str(obj, "description"),
        })
    }

    pub fn parse_list_json(bytes: &[u8]) -> Result<Vec<Self>, String> {
        let val: Value = serde_json::from_slice(bytes)
            .map_err(|e| format!("Invalid Bagrada titles JSON: {e}"))?;
        let arr = val
            .as_array()
            .ok_or_else(|| "Invalid Bagrada titles JSON: expected array.".to_owned())?;
        Ok(arr.iter().filter_map(Self::from_json_value).collect())
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct LinkStart {
    pub device_code: String,
    pub user_code: String,
    pub verify_url: String,
    pub expires_in: u64,
    pub interval: u64,
}

impl LinkStart {
    pub fn parse_json(bytes: &[u8]) -> Result<Self, String> {
        let val: Value =
            serde_json::from_slice(bytes).map_err(|e| format!("Invalid link/start JSON: {e}"))?;
        let obj = val
            .as_object()
            .ok_or_else(|| "Invalid link/start JSON: expected object.".to_owned())?;
        Ok(Self {
            device_code: obj_str(obj, "device_code"),
            user_code: obj_str(obj, "user_code"),
            verify_url: obj_str(obj, "verify_url"),
            expires_in: obj_u64(obj, "expires_in"),
            interval: obj_u64(obj, "interval"),
        })
    }
}

impl fmt::Debug for LinkStart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinkStart")
            .field("device_code", &"[REDACTED]")
            .field("user_code", &self.user_code)
            .field("verify_url", &self.verify_url)
            .field("expires_in", &self.expires_in)
            .field("interval", &self.interval)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum LinkPollOutcome {
    Pending,
    Linked {
        device_key: String,
        user_id: u64,
        device_id: u64,
        title: String,
    },
    Expired,
    Refused(String),
}

impl fmt::Debug for LinkPollOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pending => f.write_str("Pending"),
            Self::Linked {
                user_id,
                device_id,
                title,
                ..
            } => f
                .debug_struct("Linked")
                .field("device_key", &"[REDACTED]")
                .field("user_id", user_id)
                .field("device_id", device_id)
                .field("title", title)
                .finish(),
            Self::Expired => f.write_str("Expired"),
            Self::Refused(msg) => f.debug_tuple("Refused").field(msg).finish(),
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct ApiSession {
    pub token: String,
    pub expires_in: u64,
    pub user_id: u64,
    pub nick_name: String,
    pub title: String,
}

impl ApiSession {
    pub fn parse_json(bytes: &[u8]) -> Result<Self, String> {
        let val: Value =
            serde_json::from_slice(bytes).map_err(|e| format!("Invalid session JSON: {e}"))?;
        let obj = val
            .as_object()
            .ok_or_else(|| "Invalid session JSON: expected object.".to_owned())?;
        Ok(Self {
            token: obj_str(obj, "token"),
            expires_in: obj_u64(obj, "expires_in"),
            user_id: obj_u64(obj, "user_id"),
            nick_name: obj_str(obj, "nick_name"),
            title: obj_str(obj, "title"),
        })
    }
}

impl fmt::Debug for ApiSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiSession")
            .field("token", &"[REDACTED]")
            .field("expires_in", &self.expires_in)
            .field("user_id", &self.user_id)
            .field("nick_name", &self.nick_name)
            .field("title", &self.title)
            .finish()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct StatusInstance {
    pub instance_id: i32,
    pub api_url: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub rooms: Vec<StatusRoom>,
}

impl StatusInstance {
    pub fn from_json_value(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        let rooms = obj
            .get("rooms")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(StatusRoom::from_json_value).collect())
            .unwrap_or_default();
        Some(Self {
            instance_id: obj_i32(obj, "instance_id"),
            api_url: obj_opt_str(obj, "api_url"),
            host: obj_opt_str(obj, "host"),
            port: obj_u16_opt(obj, "port"),
            rooms,
        })
    }

    pub fn parse_list_json(bytes: &[u8]) -> Result<Vec<Self>, String> {
        let val: Value = serde_json::from_slice(bytes)
            .map_err(|e| format!("Invalid Bagrada room status JSON: {e}"))?;
        let arr = val
            .as_array()
            .ok_or_else(|| "Invalid Bagrada room status JSON: expected array.".to_owned())?;
        Ok(arr.iter().filter_map(Self::from_json_value).collect())
    }

    pub fn primary_room(&self) -> Option<&StatusRoom> {
        self.rooms
            .iter()
            .find(|r| r.active)
            .or_else(|| self.rooms.first())
    }

    pub fn has_api_url(&self) -> bool {
        self.api_url
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty())
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct StatusRoom {
    pub room_id: i32,
    pub room_name: Option<String>,
    pub name: Option<String>,
    pub active: bool,
    pub port: Option<u16>,
    pub player_count: u32,
    pub game_count: u32,
    pub room_type: i16,
    pub room_flags: u32,
    pub max_users: u32,
    pub requires_films: bool,
    pub lobby_players: Vec<Value>,
    pub games: Vec<Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusPlayerPreview {
    pub user_id: Option<u64>,
    pub name: String,
    pub team: String,
    pub tag: String,
    pub game: String,
    pub primary_color: Option<u32>,
    pub in_game: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusGamePreview {
    pub host_user_id: Option<u32>,
    pub host_name: String,
    pub title: String,
    pub name: String,
    pub map: String,
    pub mode: String,
    pub players: Option<u32>,
    pub max_players: Option<u32>,
    pub in_progress: bool,
    pub joinable: Option<bool>,
}

fn json_str_field<'a>(obj: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    for key in keys {
        if let Some(s) = obj.get(*key).and_then(Value::as_str).map(str::trim)
            && !s.is_empty()
        {
            return Some(s);
        }
    }
    None
}

fn json_u64_field(obj: &Map<String, Value>, keys: &[&str]) -> Option<u64> {
    for key in keys {
        let Some(v) = obj.get(*key) else {
            continue;
        };
        if let Some(n) = v.as_u64() {
            return Some(n);
        }
        if let Some(s) = v.as_str().map(str::trim)
            && let Ok(n) = s.parse::<u64>()
        {
            return Some(n);
        }
    }
    None
}

fn json_color_field(obj: &Map<String, Value>, keys: &[&str]) -> Option<u32> {
    for key in keys {
        let Some(v) = obj.get(*key) else {
            continue;
        };
        if let Some(n) = v.as_u64() {
            return Some((n as u32) & 0x00ff_ffff);
        }
        if let Some(s) = v.as_str().map(str::trim) {
            let hex = s
                .strip_prefix('#')
                .or_else(|| s.strip_prefix("0x"))
                .or_else(|| s.strip_prefix("0X"))
                .unwrap_or(s);
            if hex.len() == 6
                && let Ok(n) = u32::from_str_radix(hex, 16)
            {
                return Some(n);
            }
        }
    }
    None
}

impl StatusRoom {
    pub fn from_json_value(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        Some(Self {
            room_id: obj_i32(obj, "room_id"),
            room_name: obj_opt_str(obj, "room_name"),
            name: obj_opt_str(obj, "name"),
            active: obj_bool(obj, "active"),
            port: obj_u16_opt(obj, "port"),
            player_count: obj_u32(obj, "player_count"),
            game_count: obj_u32(obj, "game_count"),
            room_type: obj_i16(obj, "room_type"),
            room_flags: obj_u32(obj, "room_flags"),
            max_users: obj_u32(obj, "max_users"),
            requires_films: obj_bool(obj, "requires_films"),
            lobby_players: obj
                .get("lobby_players")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            games: obj
                .get("games")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
        })
    }

    pub fn room_id_i16(&self) -> Option<i16> {
        i16::try_from(self.room_id).ok().filter(|&id| id >= 0)
    }

    pub fn display_name(&self) -> Option<&str> {
        self.room_name
            .as_deref()
            .or(self.name.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn player_previews(&self) -> Vec<StatusPlayerPreview> {
        let mut out = Vec::with_capacity(self.lobby_players.len());
        for item in &self.lobby_players {
            match item {
                Value::String(s) => {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        out.push(StatusPlayerPreview {
                            name: trimmed.to_owned(),
                            ..Default::default()
                        });
                    }
                }
                Value::Object(obj) => {
                    let Some(name) =
                        json_str_field(obj, &["name", "nick_name", "login", "player_name"])
                    else {
                        continue;
                    };
                    let user_id = json_u64_field(obj, &["user_id", "id", "player_id"]);
                    let team = json_str_field(obj, &["team", "team_name"])
                        .unwrap_or("")
                        .to_owned();
                    let game = json_str_field(obj, &["game", "title", "client_type"])
                        .unwrap_or("")
                        .to_owned();
                    let tag = json_str_field(obj, &["tag"]).unwrap_or("").to_owned();
                    let primary_color =
                        json_color_field(obj, &["primary_color", "coat_color", "color"]);
                    let in_game = obj.get("in_game").and_then(Value::as_bool).unwrap_or(false);
                    out.push(StatusPlayerPreview {
                        user_id,
                        name: name.to_owned(),
                        team,
                        tag,
                        game,
                        primary_color,
                        in_game,
                    });
                }
                _ => {}
            }
        }
        out
    }

    pub fn game_previews(&self) -> Vec<StatusGamePreview> {
        let mut out = Vec::with_capacity(self.games.len());
        for item in &self.games {
            match item {
                Value::String(s) => {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        out.push(StatusGamePreview {
                            name: trimmed.to_owned(),
                            ..Default::default()
                        });
                    }
                }
                Value::Object(obj) => {
                    let Some(name) = json_str_field(obj, &["name", "game_name"]) else {
                        continue;
                    };
                    let map = json_str_field(obj, &["map", "map_name", "mesh_name"])
                        .unwrap_or("")
                        .to_owned();
                    let mode =
                        json_str_field(obj, &["mode", "scoring_name", "scoring", "game_type"])
                            .unwrap_or("")
                            .to_owned();
                    let title = json_str_field(obj, &["title", "game", "client_type"])
                        .unwrap_or("")
                        .to_owned();
                    let host_user_id = json_u64_field(
                        obj,
                        &["host", "host_user_id", "creating_player_id", "host_id"],
                    )
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|&n| n > 0);
                    let mut host_name =
                        json_str_field(obj, &["host_name", "creator_name", "host_nick"])
                            .unwrap_or("")
                            .to_owned();
                    if host_name.is_empty()
                        && let Some(h) = obj.get("host").and_then(Value::as_str).map(str::trim)
                        && !h.is_empty()
                        && h.parse::<u64>().is_err()
                    {
                        host_name = h.to_owned();
                    }
                    let players = json_u64_field(obj, &["players", "player_count"])
                        .and_then(|n| u32::try_from(n).ok())
                        .or_else(|| {
                            obj.get("players")
                                .and_then(Value::as_array)
                                .and_then(|arr| u32::try_from(arr.len()).ok())
                        });
                    let max_players =
                        json_u64_field(obj, &["max_players"]).and_then(|n| u32::try_from(n).ok());
                    let in_progress = obj
                        .get("in_progress")
                        .and_then(Value::as_bool)
                        .or_else(|| json_u64_field(obj, &["elapsed_seconds"]).map(|secs| secs > 0))
                        .unwrap_or(false);
                    let joinable = obj.get("joinable").and_then(Value::as_bool);
                    out.push(StatusGamePreview {
                        host_user_id,
                        host_name,
                        title,
                        name: name.to_owned(),
                        map,
                        mode,
                        players,
                        max_players,
                        in_progress,
                        joinable,
                    });
                }
                _ => {}
            }
        }
        out
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoomMember {
    pub user_id: u64,
    pub name: String,
    pub team: String,
    pub game: String,
    pub tag: String,
    pub primary_color: u32,
    pub secondary_color: u32,
    pub in_game: bool,
    pub system: bool,
}

impl RoomMember {
    pub fn from_json_value(v: Option<&Value>) -> Self {
        let Some(obj) = v.and_then(Value::as_object) else {
            return Self::default();
        };
        Self {
            user_id: obj_u64(obj, "user_id"),
            name: obj_str(obj, "name"),
            team: obj_str(obj, "team"),
            game: obj_str(obj, "game"),
            tag: obj_str(obj, "tag"),
            primary_color: obj_u32(obj, "primary_color"),
            secondary_color: obj_u32(obj, "secondary_color"),
            in_game: obj_bool(obj, "in_game"),
            system: obj_bool(obj, "system"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoomListing {
    pub host: u64,
    pub title: String,
    pub name: String,
    pub map: String,
    pub mode: String,
    pub players: u32,
    pub max_players: u32,
    pub in_progress: bool,
    pub joinable: bool,
    pub compat: String,
    pub attributes: Option<Value>,
    pub connect: Option<Value>,
}

impl RoomListing {
    pub fn from_json_value(v: Option<&Value>) -> Self {
        let Some(obj) = v.and_then(Value::as_object) else {
            return Self::default();
        };
        Self {
            host: obj_u64(obj, "host"),
            title: obj_str(obj, "title"),
            name: obj_str(obj, "name"),
            map: obj_str(obj, "map"),
            mode: obj_str(obj, "mode"),
            players: obj_u32(obj, "players"),
            max_players: obj_u32(obj, "max_players"),
            in_progress: obj_bool(obj, "in_progress"),
            joinable: obj_bool(obj, "joinable"),
            compat: obj_str(obj, "compat"),
            attributes: obj.get("attributes").cloned(),
            connect: obj.get("connect").cloned(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WelcomeRoom {
    pub instance_id: i32,
    pub room_id: i32,
    pub max_members: u32,
}

impl WelcomeRoom {
    pub fn from_json_value(v: Option<&Value>) -> Self {
        let Some(obj) = v.and_then(Value::as_object) else {
            return Self::default();
        };
        Self {
            instance_id: obj_i32(obj, "instance_id"),
            room_id: obj_i32(obj, "room_id"),
            max_members: obj_u32(obj, "max_members"),
        }
    }

    pub fn room_id_i16(&self) -> Option<i16> {
        i16::try_from(self.room_id).ok().filter(|&id| id >= 0)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WelcomePayload {
    pub version: u32,
    pub companion: bool,
    pub you: RoomMember,
    pub room: WelcomeRoom,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoomSnapshotPayload {
    pub members: Vec<RoomMember>,
    pub listings: Vec<RoomListing>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoomMovePayload {
    pub instance_id: i32,
    pub api_url: String,
    pub room_id: i32,
    pub room_name: String,
    pub reason: String,
    pub in_seconds: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServerErrorPayload {
    pub code: String,
    pub message: String,
    pub id: Option<Value>,
    pub version: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ServerMessage {
    Welcome(WelcomePayload),
    RoomSnapshot(RoomSnapshotPayload),
    MemberJoin {
        member: RoomMember,
    },
    MemberChange {
        member: RoomMember,
    },
    MemberLeave {
        user_id: u64,
    },
    You {
        member: RoomMember,
        companion: bool,
    },
    Chat {
        from: u64,
        name: String,
        text: String,
    },
    Whisper {
        from: u64,
        name: String,
        text: String,
    },
    Notice {
        text: String,
    },
    ListingPut {
        listing: RoomListing,
    },
    ListingRemove {
        host: u64,
    },
    RoomMove(RoomMovePayload),
    Error(ServerErrorPayload),
    Pong,
    Unknown {
        msg_type: String,
    },
}

impl ServerMessage {
    pub fn parse_json(raw: &str) -> Result<Self, String> {
        let val: Value =
            serde_json::from_str(raw).map_err(|e| format!("Invalid server WebSocket JSON: {e}"))?;
        let obj = val
            .as_object()
            .ok_or_else(|| "Expected JSON object for WebSocket message.".to_owned())?;
        let msg_type = obj_str(obj, "type");
        let parsed = match msg_type.as_str() {
            "welcome" => Self::Welcome(WelcomePayload {
                version: obj_u32(obj, "version"),
                companion: obj_bool(obj, "companion"),
                you: RoomMember::from_json_value(obj.get("you")),
                room: WelcomeRoom::from_json_value(obj.get("room")),
            }),
            "room.snapshot" => {
                let members = obj
                    .get("members")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .map(|item| RoomMember::from_json_value(Some(item)))
                            .collect()
                    })
                    .unwrap_or_default();
                let listings = obj
                    .get("listings")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .map(|item| RoomListing::from_json_value(Some(item)))
                            .collect()
                    })
                    .unwrap_or_default();
                Self::RoomSnapshot(RoomSnapshotPayload { members, listings })
            }
            "member.join" => Self::MemberJoin {
                member: RoomMember::from_json_value(obj.get("member")),
            },
            "member.change" => Self::MemberChange {
                member: RoomMember::from_json_value(obj.get("member")),
            },
            "member.leave" => Self::MemberLeave {
                user_id: obj_u64(obj, "user_id"),
            },
            "you" => Self::You {
                member: RoomMember::from_json_value(obj.get("member")),
                companion: obj_bool(obj, "companion"),
            },
            "chat" => Self::Chat {
                from: obj_u64(obj, "from"),
                name: obj_str(obj, "name"),
                text: obj_str(obj, "text"),
            },
            "whisper" => Self::Whisper {
                from: obj_u64(obj, "from"),
                name: obj_str(obj, "name"),
                text: obj_str(obj, "text"),
            },
            "notice" => Self::Notice {
                text: obj_str(obj, "text"),
            },
            "listing.put" => Self::ListingPut {
                listing: RoomListing::from_json_value(obj.get("listing")),
            },
            "listing.remove" => Self::ListingRemove {
                host: obj_u64(obj, "host"),
            },
            "room.move" => Self::RoomMove(RoomMovePayload {
                instance_id: obj_i32(obj, "instance_id"),
                api_url: obj_str(obj, "api_url"),
                room_id: obj_i32(obj, "room_id"),
                room_name: obj_str(obj, "room_name"),
                reason: obj_str(obj, "reason"),
                in_seconds: obj_u64(obj, "in_seconds"),
            }),
            "error" => Self::Error(ServerErrorPayload {
                code: obj_str(obj, "code"),
                message: obj_str(obj, "message"),
                id: obj.get("id").cloned(),
                version: obj.get("version").and_then(Value::as_u64),
            }),
            "pong" => Self::Pong,
            _ => Self::Unknown { msg_type },
        };
        Ok(parsed)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum ClientMessage {
    Hello { version: u32, token: String },
    Ping,
    ChatSend { text: String, target: Option<u64> },
    WhisperSend { to: u64, text: String },
}

impl fmt::Debug for ClientMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Hello { version, .. } => f
                .debug_struct("Hello")
                .field("version", version)
                .field("token", &"[REDACTED]")
                .finish(),
            Self::Ping => f.write_str("Ping"),
            Self::ChatSend { text, target } => f
                .debug_struct("ChatSend")
                .field("text", text)
                .field("target", target)
                .finish(),
            Self::WhisperSend { to, text } => f
                .debug_struct("WhisperSend")
                .field("to", to)
                .field("text", text)
                .finish(),
        }
    }
}

pub fn sanitize_chat_text(raw: &str) -> String {
    raw.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_CHAT_TEXT_CHARS)
        .collect()
}

impl ClientMessage {
    pub fn hello(token: impl Into<String>) -> Self {
        Self::Hello {
            version: BAGRADA_PROTOCOL_VERSION,
            token: token.into(),
        }
    }

    pub fn chat_send(raw_text: &str, target: Option<u64>) -> Result<Self, String> {
        let sanitized = sanitize_chat_text(raw_text);
        if sanitized.trim().is_empty() {
            return Err("Chat message cannot be empty.".to_owned());
        }
        Ok(Self::ChatSend {
            text: sanitized,
            target,
        })
    }

    pub fn whisper_send(to: u64, raw_text: &str) -> Result<Self, String> {
        let sanitized = sanitize_chat_text(raw_text);
        if sanitized.trim().is_empty() {
            return Err("Whisper message cannot be empty.".to_owned());
        }
        Ok(Self::WhisperSend {
            to,
            text: sanitized,
        })
    }

    pub fn encode_json(&self) -> Result<String, String> {
        let val = match self {
            Self::Hello { version, token } => json!({
                "type": "hello",
                "version": version,
                "token": token,
            }),
            Self::Ping => json!({ "type": "ping" }),
            Self::ChatSend {
                text,
                target: Some(target_id),
            } => json!({
                "type": "chat.send",
                "text": text,
                "target": target_id,
            }),
            Self::ChatSend { text, target: None } => json!({
                "type": "chat.send",
                "text": text,
            }),
            Self::WhisperSend { to, text } => json!({
                "type": "whisper.send",
                "to": to,
                "text": text,
            }),
        };
        let encoded = serde_json::to_string(&val)
            .map_err(|e| format!("Failed to encode WebSocket message: {e}"))?;
        if encoded.len() > MAX_OUTBOUND_WS_FRAME_BYTES {
            return Err(format!(
                "Outbound Bagrada WebSocket message ({} bytes) exceeds {} byte limit.",
                encoded.len(),
                MAX_OUTBOUND_WS_FRAME_BYTES
            ));
        }
        Ok(encoded)
    }
}

pub fn game_from_bagrada_title(title: &str) -> Option<Game> {
    match title.trim().to_ascii_lowercase().as_str() {
        "myth2" | "soulblighter" => Some(Game::Myth2),
        "tfl" | "myth1" => Some(Game::Tfl),
        "myth3" => Some(Game::Myth3),
        _ => None,
    }
}

pub fn bagrada_title_label(title: &str) -> String {
    match game_from_bagrada_title(title) {
        Some(Game::Myth2) => "Myth II".to_owned(),
        Some(Game::Tfl) => "TFL".to_owned(),
        Some(Game::Myth3) => "Myth III".to_owned(),
        None => {
            let trimmed = title.trim();
            if trimmed.is_empty() {
                "Myth".to_owned()
            } else {
                format!("[{}]", trimmed.to_ascii_uppercase())
            }
        }
    }
}
