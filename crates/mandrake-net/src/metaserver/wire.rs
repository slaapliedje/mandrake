use std::fmt;

use crate::game_description::{
    GAME_NAME_MAX, GameDescription, GameParameters, MAP_NAME_MAX, PARAMETERS_SIZE,
    PLUGIN_LIST_SIZE, PluginList,
};
use crate::game_kind::{GameKind, M3_GAMEPLAY_VERSION};
use crate::metaserver::crypto::{
    CHALLENGE_SALT_LEN, CIPHER_OVERHEAD, CryptoError, SESSION_KEY_LEN, decode_payload,
    encode_payload,
};
use crate::player_data::{
    Appearance, BUILD_NUMBER, GAMEPLAY_VERSION, M3_BUILD_NUMBER, M3_PLAYER_VERSION,
    TFL_PLAYER_VERSION, fixed, until_nul,
};

pub const PACKET_MAGIC: u16 = 0xDEAD;
pub const HEADER_SIZE: usize = 8;
pub const MAX_PACKET_SIZE: usize = 65536;
pub const MAX_BUFFER_SIZE: usize = 2 * MAX_PACKET_SIZE;
pub const DEFAULT_LOGIN_PORT: u16 = 6321;

pub const ROOM_TOKEN_LEN: usize = 32;
pub const PLAYER_AUX_SIZE: usize = 24;
pub const PLAYER_DATA_HEADER_SIZE: usize = 0x26;
pub const GAME_AUX_SIZE: usize = 32;
pub const GAME_BLOB_FIXED_SIZE: usize = 0x238;
pub const ROOM_INFO_SIZE: usize = 24;
pub const CHAT_HEADER_SIZE: usize = 24;
pub const BUDDY_LIST_SLOTS: usize = 16;
pub const SCORE_DATUM_COUNT: usize = 36;
pub const SCORE_DATUM_SIZE: usize = 0x30;
pub const RANK_DATUM_COUNT: usize = 36;
pub const RANK_DATUM_SIZE: usize = 0x48;
pub const GAME_SCORE_TEAMS: usize = 16;
pub const GAME_SCORE_MIN_PLAYERS: usize = 16;
pub const LOGIN_BODY_SIZE: usize = 0x114;
pub const UPDATE_PLAYER_INFO_MAX_BYTES: usize = 0x1b0;

pub const PROTOCOL_VERSION: u32 = 300;

pub mod kind {
    pub const ROOM_LIST: u16 = 0x0000;
    pub const PLAYER_LIST: u16 = 0x0001;
    pub const GAME_LIST: u16 = 0x0002;
    pub const MESSAGE: u16 = 0x0003;
    pub const SERVER_NOTICE: u16 = 0x0004;
    pub const DATA_CHUNK_REQUEST: u16 = 0x0005;
    pub const PASSWORD_CHALLENGE: u16 = 0x0006;
    pub const LOGIN_SUCCESSFUL: u16 = 0x0007;
    pub const SET_PLAYER_DATA_FROM_SERVER: u16 = 0x0008;
    pub const ROOM_LOGIN_SUCCESSFUL: u16 = 0x0009;
    pub const MESSAGE_OF_THE_DAY: u16 = 0x000a;
    pub const UNUSED_0B: u16 = 0x000b;
    pub const VERSION_CHECK_REQUEST: u16 = 0x000c;
    pub const GAME_SEARCH_REPLY: u16 = 0x000d;
    pub const PLAYER_SEARCH_REPLY: u16 = 0x000e;
    pub const BUDDY_QUERY_REPLY: u16 = 0x000f;
    pub const ORDER_QUERY_REPLY: u16 = 0x0010;
    pub const PLAYER_INFO_REPLY: u16 = 0x0011;
    pub const UPDATE_INFO: u16 = 0x0012;
    pub const BUDDY_LIST: u16 = 0x0013;
    pub const ORDER_MEMBER_LIST: u16 = 0x0014;
    pub const URL: u16 = 0x0015;
    pub const HOST_PROXY_CONNECT: u16 = 0x0016;

    pub const LOGIN: u16 = 0x0064;
    pub const ROOM_LOGIN: u16 = 0x0065;
    pub const LOGOUT: u16 = 0x0066;
    pub const SET_PLAYER_DATA: u16 = 0x0067;
    pub const GAME_DATA: u16 = 0x0068;
    pub const REMOVE_GAME: u16 = 0x0069;
    pub const CHANGE_ROOM: u16 = 0x006a;
    pub const SET_PLAYER_MODE: u16 = 0x006b;
    pub const DATA_CHUNK_REPLY: u16 = 0x006c;
    pub const PASSWORD_RESPONSE: u16 = 0x006d;
    pub const REQUEST_FULL_UPDATE: u16 = 0x006e;
    pub const GAME_PLAYER_LIST: u16 = 0x006f;
    pub const GAME_SCORE: u16 = 0x0070;
    pub const RESET_GAME: u16 = 0x0071;
    pub const START_GAME: u16 = 0x0072;
    pub const VERSION_CONTROL: u16 = 0x0073;
    pub const PLAYER_SEARCH_QUERY: u16 = 0x0075;
    pub const BUDDY_QUERY: u16 = 0x0076;
    pub const ORDER_QUERY: u16 = 0x0077;
    pub const UPDATE_BUDDY: u16 = 0x0078;
    pub const PLAYER_INFO_QUERY: u16 = 0x0079;
    pub const UPDATE_PLAYER_INFO: u16 = 0x007a;
    pub const GAME_PLAYER_TEAMS: u16 = 0x007b;

    pub const ROOM_BROADCAST: u16 = 0x00c8;
    pub const DIRECTED_DATA: u16 = 0x00c9;
    pub const KEEPALIVE: u16 = 0x00ca;
    pub const SESSION_KEY: u16 = 0x00cb;
    pub const RECORDING_STREAM_HEADER: u16 = 0x00cc;
    pub const RECORDING_STREAM_COMMAND: u16 = 0x00cd;
    pub const RECORDING_STREAM_END: u16 = 0x00ce;
}

pub const PLAYER_FLAG_ADMIN: u16 = 0x0001;
pub const PLAYER_FLAG_GUEST: u16 = 0x0002;
pub const PLAYER_FLAG_SPECIAL_RANK: u16 = 0x0004;

pub const CHAT_FLAG_WHISPER: u16 = 0x0001;
pub const CHAT_FLAG_LOCAL_ECHO: u16 = 0x0002;

pub mod message_code {
    pub const SERVER_DOWN: u32 = 1;
    pub const OLD_VERSION: u32 = 2;
    pub const BAD_AUTH: u32 = 3;
    pub const BAD_PASSWORD: u32 = BAD_AUTH;
    pub const INVALID_TOKEN: u32 = 6;
    pub const ALREADY_LOGGED_IN_LOGIN: u32 = 6;
    pub const ROOM_LOGIN_OK: u32 = 8;
    pub const ALREADY_LOGGED_IN: u32 = 12;
    pub const DUPLICATE_LOGIN: u32 = ALREADY_LOGGED_IN;
    pub const ROOM_FULL: u32 = 13;
    pub const ACCOUNT_LOCKED: u32 = 14;
    pub const UNSUPPORTED_SERVER: u32 = 15;
    pub const GUEST_NOT_ALLOWED: u32 = 16;
    pub const GUEST_NAME_TAKEN: u32 = 17;
}

pub mod verb {
    pub const ADD: u16 = 0;
    pub const DELETE: u16 = 1;
    pub const CHANGE: u16 = 2;
}

pub mod player_mode {
    pub const NORMAL: u16 = 0;
    pub const DEAF: u16 = 1;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetaserverWireError {
    BadMagic(u16),
    BadLength(u32),
    TooLong(usize),
    BufferOverflow(usize),
    Crypto(CryptoError),
    UnknownPacketType(u16),
    BadBody { kind: u16, reason: &'static str },
}

impl fmt::Display for MetaserverWireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MetaserverWireError::BadMagic(m) => write!(f, "invalid packet magic {m:#06x}"),
            MetaserverWireError::BadLength(n) => {
                write!(
                    f,
                    "packet length {n} outside {HEADER_SIZE}..={MAX_PACKET_SIZE}"
                )
            }
            MetaserverWireError::TooLong(n) => {
                write!(f, "encoded packet length {n} exceeds {MAX_PACKET_SIZE}")
            }
            MetaserverWireError::BufferOverflow(n) => {
                write!(f, "receive buffer length {n} exceeds {MAX_BUFFER_SIZE}")
            }
            MetaserverWireError::Crypto(e) => write!(f, "packet crypto error: {e}"),
            MetaserverWireError::UnknownPacketType(k) => {
                write!(f, "unknown metaserver packet type {k:#06x}")
            }
            MetaserverWireError::BadBody { kind, reason } => {
                write!(f, "packet {kind:#06x}: {reason}")
            }
        }
    }
}

impl std::error::Error for MetaserverWireError {}

impl From<CryptoError> for MetaserverWireError {
    fn from(err: CryptoError) -> Self {
        MetaserverWireError::Crypto(err)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketHeader {
    pub magic: u16,
    pub kind: u16,
    pub total_length: u32,
}

impl PacketHeader {
    pub fn read(bytes: &[u8]) -> Option<Self> {
        let b = bytes.get(..HEADER_SIZE)?;
        Some(Self {
            magic: u16::from_be_bytes([b[0], b[1]]),
            kind: u16::from_be_bytes([b[2], b[3]]),
            total_length: u32::from_be_bytes([b[4], b[5], b[6], b[7]]),
        })
    }

    pub fn to_bytes(&self) -> [u8; HEADER_SIZE] {
        let [m0, m1] = self.magic.to_be_bytes();
        let [k0, k1] = self.kind.to_be_bytes();
        let [l0, l1, l2, l3] = self.total_length.to_be_bytes();
        [m0, m1, k0, k1, l0, l1, l2, l3]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawPacket {
    pub kind: u16,
    pub body: Vec<u8>,
}

pub fn encode_frame(
    kind: u16,
    body: &[u8],
    session_key: Option<&[u8; SESSION_KEY_LEN]>,
) -> Result<Vec<u8>, MetaserverWireError> {
    let payload = match session_key {
        Some(key) if kind != kind::SESSION_KEY => encode_payload(body, key),
        _ => body.to_vec(),
    };
    let total_length = HEADER_SIZE + payload.len();
    if total_length > MAX_PACKET_SIZE {
        return Err(MetaserverWireError::TooLong(total_length));
    }
    let header = PacketHeader {
        magic: PACKET_MAGIC,
        kind,
        total_length: total_length as u32,
    };
    let mut out = Vec::with_capacity(total_length);
    out.extend_from_slice(&header.to_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

#[derive(Debug, Clone, Default)]
pub struct FrameSplitter {
    buf: Vec<u8>,
    at: usize,
    session_key: Option<[u8; SESSION_KEY_LEN]>,
    failed: Option<MetaserverWireError>,
}

impl FrameSplitter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_session_key(&mut self, key: Option<[u8; SESSION_KEY_LEN]>) {
        self.session_key = key;
    }

    pub fn session_key(&self) -> Option<&[u8; SESSION_KEY_LEN]> {
        self.session_key.as_ref()
    }

    pub fn reset(&mut self) {
        self.buf.clear();
        self.at = 0;
        self.session_key = None;
        self.failed = None;
    }

    pub fn push(&mut self, bytes: &[u8]) {
        if self.failed.is_some() {
            return;
        }
        if self.at > 0
            && (self.at * 2 >= self.buf.len()
                || self.buf.len().saturating_add(bytes.len()) > MAX_BUFFER_SIZE)
        {
            self.buf.drain(..self.at);
            self.at = 0;
        }
        let new_len = (self.buf.len() - self.at).saturating_add(bytes.len());
        if new_len > MAX_BUFFER_SIZE {
            self.buf.clear();
            self.at = 0;
            self.failed = Some(MetaserverWireError::BufferOverflow(new_len));
            return;
        }
        self.buf.extend_from_slice(bytes);
    }

    pub fn try_push(&mut self, bytes: &[u8]) -> Result<(), MetaserverWireError> {
        self.push(bytes);
        if let Some(err) = &self.failed {
            return Err(err.clone());
        }
        Ok(())
    }

    pub fn has_failed(&self) -> bool {
        self.failed.is_some()
    }

    pub fn pending(&self) -> usize {
        self.buf.len() - self.at
    }

    pub fn next_frame(&mut self) -> Result<Option<RawPacket>, MetaserverWireError> {
        if let Some(err) = &self.failed {
            return Err(err.clone());
        }
        let rest = &self.buf[self.at..];
        let Some(header) = PacketHeader::read(rest) else {
            return Ok(None);
        };
        if header.magic != PACKET_MAGIC {
            let err = MetaserverWireError::BadMagic(header.magic);
            self.failed = Some(err.clone());
            return Err(err);
        }
        let len = header.total_length as usize;
        if !(HEADER_SIZE..=MAX_PACKET_SIZE).contains(&len) {
            let err = MetaserverWireError::BadLength(header.total_length);
            self.failed = Some(err.clone());
            return Err(err);
        }
        if rest.len() < len {
            return Ok(None);
        }
        let raw_payload = &rest[HEADER_SIZE..len];
        let body = match self.session_key {
            Some(ref key) if header.kind != kind::SESSION_KEY => {
                match decode_payload(raw_payload, key) {
                    Ok(plain) => plain,
                    Err(e) => {
                        let err = MetaserverWireError::Crypto(e);
                        self.failed = Some(err.clone());
                        return Err(err);
                    }
                }
            }
            _ => raw_payload.to_vec(),
        };
        self.at += len;
        Ok(Some(RawPacket {
            kind: header.kind,
            body,
        }))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RoomInfo {
    pub room_id: i16,
    pub player_count: i16,
    pub host_ip: u32,
    pub port: u16,
    pub game_count: i16,
    pub room_type: i16,
    pub room_flags: u16,
    pub unused: [u16; 4],
}

impl RoomInfo {
    pub fn supports_recording_stream(&self) -> bool {
        (self.room_flags & 3) == 3
    }

    pub fn resolve_host(&self, login_host: &str) -> String {
        if self.host_ip != 0 && self.host_ip != u32::MAX {
            let [a, b, c, d] = self.host_ip.to_be_bytes();
            format!("{a}.{b}.{c}.{d}")
        } else {
            login_host.to_string()
        }
    }

    pub fn read(b: &[u8]) -> Result<Self, MetaserverWireError> {
        if b.len() < ROOM_INFO_SIZE {
            return Err(bad(kind::ROOM_LIST, "room entry shorter than 24 bytes"));
        }
        Ok(Self {
            room_id: be16(b, 0) as i16,
            player_count: be16(b, 2) as i16,
            host_ip: be32(b, 4),
            port: be16(b, 8),
            game_count: be16(b, 10) as i16,
            room_type: be16(b, 12) as i16,
            room_flags: be16(b, 14),
            unused: [be16(b, 16), be16(b, 18), be16(b, 20), be16(b, 22)],
        })
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.room_id.to_be_bytes());
        out.extend_from_slice(&self.player_count.to_be_bytes());
        out.extend_from_slice(&self.host_ip.to_be_bytes());
        out.extend_from_slice(&self.port.to_be_bytes());
        out.extend_from_slice(&self.game_count.to_be_bytes());
        out.extend_from_slice(&self.room_type.to_be_bytes());
        out.extend_from_slice(&self.room_flags.to_be_bytes());
        for w in self.unused {
            out.extend_from_slice(&w.to_be_bytes());
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PlayerAuxData {
    pub verb: u16,
    pub flags: u16,
    pub ranking: i32,
    pub player_id: u32,
    pub room_id: i32,
    pub caste_icon: u16,
    pub player_data_length: u16,
    pub order_id: u16,
    pub unused: u16,
}

impl PlayerAuxData {
    pub fn read(b: &[u8], pkt_kind: u16) -> Result<Self, MetaserverWireError> {
        if b.len() < PLAYER_AUX_SIZE {
            return Err(bad(pkt_kind, "player aux header shorter than 24 bytes"));
        }
        Ok(Self {
            verb: be16(b, 0x00),
            flags: be16(b, 0x02),
            ranking: be32(b, 0x04) as i32,
            player_id: be32(b, 0x08),
            room_id: be32(b, 0x0c) as i32,
            caste_icon: be16(b, 0x10),
            player_data_length: be16(b, 0x12),
            order_id: be16(b, 0x14),
            unused: be16(b, 0x16),
        })
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.verb.to_be_bytes());
        out.extend_from_slice(&self.flags.to_be_bytes());
        out.extend_from_slice(&self.ranking.to_be_bytes());
        out.extend_from_slice(&self.player_id.to_be_bytes());
        out.extend_from_slice(&self.room_id.to_be_bytes());
        out.extend_from_slice(&self.caste_icon.to_be_bytes());
        out.extend_from_slice(&self.player_data_length.to_be_bytes());
        out.extend_from_slice(&self.order_id.to_be_bytes());
        out.extend_from_slice(&self.unused.to_be_bytes());
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetaserverPlayerData {
    pub icon_index: u8,
    pub caste_index: u8,
    pub in_game: u16,
    pub colors: [u16; 8],
    pub unused_14: u16,
    pub version: u16,
    pub build: u16,
    pub unused_1a: [u16; 6],
    pub name: Vec<u8>,
    pub team_name: Vec<u8>,
}

impl Default for MetaserverPlayerData {
    fn default() -> Self {
        Self {
            icon_index: 0,
            caste_index: 0,
            in_game: 0,
            colors: [0; 8],
            unused_14: 0,
            version: GAMEPLAY_VERSION,
            build: BUILD_NUMBER,
            unused_1a: [0; 6],
            name: Vec::new(),
            team_name: Vec::new(),
        }
    }
}

impl MetaserverPlayerData {
    pub fn from_appearance(appearance: &Appearance, in_game: bool) -> Self {
        Self::from_appearance_for_kind(appearance, in_game, GameKind::Myth2)
    }

    pub fn from_appearance_for_kind(
        appearance: &Appearance,
        in_game: bool,
        game_kind: GameKind,
    ) -> Self {
        let (version, build) = match game_kind {
            GameKind::Tfl => (TFL_PLAYER_VERSION, 0),
            GameKind::Myth2 => (GAMEPLAY_VERSION, BUILD_NUMBER),
            GameKind::Myth3 => (M3_PLAYER_VERSION, M3_BUILD_NUMBER),
        };
        Self {
            icon_index: appearance.field_00 as u8,
            caste_index: appearance.rank as u8,
            in_game: u16::from(in_game),
            colors: appearance.colors,
            unused_14: 0,
            version,
            build,
            unused_1a: [0; 6],
            name: until_nul(&appearance.name).to_vec(),
            team_name: until_nul(&appearance.team_name).to_vec(),
        }
    }

    pub fn to_appearance(&self) -> Appearance {
        Appearance {
            field_00: self.icon_index as i8 as i16 as u16,
            rank: i16::from(self.caste_index as i8),
            name: fixed(&self.name),
            team_name: fixed(&self.team_name),
            colors: self.colors,
        }
    }

    pub fn read(b: &[u8]) -> Result<Self, MetaserverWireError> {
        if b.len() < PLAYER_DATA_HEADER_SIZE {
            return Err(bad(
                kind::SET_PLAYER_DATA,
                "metaserver player data shorter than 0x26 bytes",
            ));
        }
        let mut colors = [0u16; 8];
        for (i, c) in colors.iter_mut().enumerate() {
            *c = be16(b, 0x04 + i * 2);
        }
        let mut unused_1a = [0u16; 6];
        for (i, u) in unused_1a.iter_mut().enumerate() {
            *u = be16(b, 0x1a + i * 2);
        }
        let mut r = Reader::new(kind::SET_PLAYER_DATA, &b[PLAYER_DATA_HEADER_SIZE..]);
        let name = r.cstr_or_empty();
        let team_name = r.cstr_or_empty();
        Ok(Self {
            icon_index: b[0x00],
            caste_index: b[0x01],
            in_game: be16(b, 0x02),
            colors,
            unused_14: be16(b, 0x14),
            version: be16(b, 0x16),
            build: be16(b, 0x18),
            unused_1a,
            name,
            team_name,
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(
            PLAYER_DATA_HEADER_SIZE + self.name.len() + self.team_name.len() + 2,
        );
        out.push(self.icon_index);
        out.push(self.caste_index);
        out.extend_from_slice(&self.in_game.to_be_bytes());
        for c in self.colors {
            out.extend_from_slice(&c.to_be_bytes());
        }
        out.extend_from_slice(&self.unused_14.to_be_bytes());
        out.extend_from_slice(&self.version.to_be_bytes());
        out.extend_from_slice(&self.build.to_be_bytes());
        for u in self.unused_1a {
            out.extend_from_slice(&u.to_be_bytes());
        }
        put_cstr_capped(&mut out, &self.name, 31);
        put_cstr_capped(&mut out, &self.team_name, 31);
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerListEntry {
    pub aux: PlayerAuxData,
    pub raw_data: Vec<u8>,
}

impl PlayerListEntry {
    pub fn player_data(&self) -> Result<MetaserverPlayerData, MetaserverWireError> {
        MetaserverPlayerData::read(&self.raw_data)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerSearchEntry {
    pub room_id: u32,
    pub aux: PlayerAuxData,
    pub raw_data: Vec<u8>,
}

impl PlayerSearchEntry {
    pub fn player_data(&self) -> Result<MetaserverPlayerData, MetaserverWireError> {
        MetaserverPlayerData::read(&self.raw_data)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GameAuxData {
    pub game_id: u32,
    pub host_ip: u32,
    pub port: u16,
    pub verb: u8,
    pub game_version: u8,
    pub seconds_remaining: i32,
    pub creating_player_id: u32,
    pub game_data_length: u16,
    pub unused_16: [u8; 2],
    pub unused_18: [u8; 8],
}

impl GameAuxData {
    pub fn read(b: &[u8], pkt_kind: u16) -> Result<Self, MetaserverWireError> {
        if b.len() < GAME_AUX_SIZE {
            return Err(bad(pkt_kind, "game aux header shorter than 32 bytes"));
        }
        Ok(Self {
            game_id: be32(b, 0x00),
            host_ip: be32(b, 0x04),
            port: be16(b, 0x08),
            verb: b[0x0a],
            game_version: b[0x0b],
            seconds_remaining: be32(b, 0x0c) as i32,
            creating_player_id: be32(b, 0x10),
            game_data_length: be16(b, 0x14),
            unused_16: [b[0x16], b[0x17]],
            unused_18: b[0x18..0x20].try_into().unwrap(),
        })
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.game_id.to_be_bytes());
        out.extend_from_slice(&self.host_ip.to_be_bytes());
        out.extend_from_slice(&self.port.to_be_bytes());
        out.push(self.verb);
        out.push(self.game_version);
        out.extend_from_slice(&self.seconds_remaining.to_be_bytes());
        out.extend_from_slice(&self.creating_player_id.to_be_bytes());
        out.extend_from_slice(&self.game_data_length.to_be_bytes());
        out.extend_from_slice(&self.unused_16);
        out.extend_from_slice(&self.unused_18);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetaserverGameBlob {
    pub parameters: GameParameters,
    pub plugins: PluginList,
    pub foundation_checksum: u32,
    pub private_checksum: u32,
    pub flags: u16,
    pub player_count: u8,
    pub padding: u8,
    pub game_name: Vec<u8>,
    pub map_name: Vec<u8>,
}

impl MetaserverGameBlob {
    pub fn from_game_description(desc: &GameDescription, room_id: i16) -> Self {
        Self::from_game_description_for_kind(desc, room_id, GameKind::of(desc))
    }

    pub fn from_game_description_for_kind(
        desc: &GameDescription,
        room_id: i16,
        game_kind: GameKind,
    ) -> Self {
        let mut parameters = desc.parameters.clone();
        parameters.field_28 = room_id as u16;
        if game_kind == GameKind::Tfl && parameters.version == 0 {
            parameters.version = u32::from(TFL_PLAYER_VERSION);
        } else if game_kind == GameKind::Myth3 && parameters.version == 0 {
            parameters.version = M3_GAMEPLAY_VERSION;
        }
        Self {
            parameters,
            plugins: desc.plugins.clone(),
            foundation_checksum: desc.foundation_checksum,
            private_checksum: desc.field_230,
            flags: desc.flags,
            player_count: desc.player_count,
            padding: 0,
            game_name: desc.game_name.clone(),
            map_name: desc.map_name.clone(),
        }
    }

    pub fn game_kind(&self) -> GameKind {
        GameKind::of_version(self.parameters.version)
    }

    pub fn to_game_description(&self) -> (GameDescription, i16) {
        let room_id = self.parameters.field_28 as i16;
        let desc = GameDescription {
            parameters: self.parameters.clone(),
            plugins: self.plugins.clone(),
            foundation_checksum: self.foundation_checksum,
            field_230: self.private_checksum,
            flags: self.flags,
            player_count: self.player_count,
            game_name: self.game_name.clone(),
            map_name: self.map_name.clone(),
        };
        (desc, room_id)
    }

    pub fn room_id(&self) -> i16 {
        self.parameters.field_28 as i16
    }

    pub fn read(b: &[u8]) -> Result<Self, MetaserverWireError> {
        if b.len() < GAME_BLOB_FIXED_SIZE {
            return Err(bad(
                kind::GAME_DATA,
                "metaserver game blob shorter than 0x238 bytes",
            ));
        }
        let parameters = GameParameters::read(b[..PARAMETERS_SIZE].try_into().unwrap());
        let plugins = PluginList::read(
            b[PARAMETERS_SIZE..PARAMETERS_SIZE + PLUGIN_LIST_SIZE]
                .try_into()
                .unwrap(),
        )
        .map_err(|_| bad(kind::GAME_DATA, "invalid plugin list in game blob"))?;
        let mut r = Reader::new(kind::GAME_DATA, &b[GAME_BLOB_FIXED_SIZE..]);
        let game_name = r.cstr()?;
        let map_name = r.cstr()?;
        Ok(Self {
            parameters,
            plugins,
            foundation_checksum: be32(b, 0x22c),
            private_checksum: be32(b, 0x230),
            flags: be16(b, 0x234),
            player_count: b[0x236],
            padding: b[0x237],
            game_name,
            map_name,
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = vec![0u8; GAME_BLOB_FIXED_SIZE];
        out[..PARAMETERS_SIZE].copy_from_slice(&self.parameters.to_bytes());
        out[PARAMETERS_SIZE..0x22c].copy_from_slice(&self.plugins.to_bytes());
        out[0x22c..0x230].copy_from_slice(&self.foundation_checksum.to_be_bytes());
        out[0x230..0x234].copy_from_slice(&self.private_checksum.to_be_bytes());
        out[0x234..0x236].copy_from_slice(&self.flags.to_be_bytes());
        out[0x236] = self.player_count;
        out[0x237] = self.padding;
        put_cstr_capped(&mut out, &self.game_name, GAME_NAME_MAX - 1);
        put_cstr_capped(&mut out, &self.map_name, MAP_NAME_MAX - 1);
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameListEntry {
    pub aux: GameAuxData,
    pub raw_data: Vec<u8>,
}

impl GameListEntry {
    pub fn game_blob(&self) -> Result<MetaserverGameBlob, MetaserverWireError> {
        MetaserverGameBlob::read(&self.raw_data)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatPacket {
    pub packet_type: u16,
    pub color: [u16; 4],
    pub flags: u16,
    pub unused: u16,
    pub sender_id: u32,
    pub target_id: u32,
    pub sender_name: Vec<u8>,
    pub message: Vec<u8>,
}

impl ChatPacket {
    pub fn new(
        color: [u16; 4],
        flags: u16,
        sender_id: u32,
        target_id: u32,
        sender_name: impl Into<Vec<u8>>,
        message: impl Into<Vec<u8>>,
    ) -> Self {
        Self {
            packet_type: 0,
            color,
            flags,
            unused: 0,
            sender_id,
            target_id,
            sender_name: sender_name.into(),
            message: message.into(),
        }
    }

    pub fn read(b: &[u8]) -> Result<Self, MetaserverWireError> {
        if b.len() < CHAT_HEADER_SIZE {
            return Err(bad(
                kind::ROOM_BROADCAST,
                "chat payload shorter than 24-byte header",
            ));
        }
        let packet_type = be16(b, 0x00);
        let declared_len = be16(b, 0x02) as usize;
        if declared_len < CHAT_HEADER_SIZE || declared_len > b.len() {
            return Err(bad(
                kind::ROOM_BROADCAST,
                "chat payload inner length out of bounds",
            ));
        }
        let color = [be16(b, 0x04), be16(b, 0x06), be16(b, 0x08), be16(b, 0x0a)];
        let flags = be16(b, 0x0c);
        let unused = be16(b, 0x0e);
        let sender_id = be32(b, 0x10);
        let target_id = be32(b, 0x14);
        let mut r = Reader::new(kind::ROOM_BROADCAST, &b[CHAT_HEADER_SIZE..declared_len]);
        let sender_name = r.cstr()?;
        let message = r.cstr()?;
        Ok(Self {
            packet_type,
            color,
            flags,
            unused,
            sender_id,
            target_id,
            sender_name,
            message,
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let sender = until_nul(&self.sender_name);
        let msg = until_nul(&self.message);
        let total = CHAT_HEADER_SIZE + sender.len() + 1 + msg.len() + 1;
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&self.packet_type.to_be_bytes());
        out.extend_from_slice(&(total as u16).to_be_bytes());
        for c in self.color {
            out.extend_from_slice(&c.to_be_bytes());
        }
        out.extend_from_slice(&self.flags.to_be_bytes());
        out.extend_from_slice(&self.unused.to_be_bytes());
        out.extend_from_slice(&self.sender_id.to_be_bytes());
        out.extend_from_slice(&self.target_id.to_be_bytes());
        out.extend_from_slice(sender);
        out.push(0);
        out.extend_from_slice(msg);
        out.push(0);
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BuddyEntry {
    pub player_id: u32,
    pub buddy_type: u8,
    pub padding: [u8; 3],
}

impl BuddyEntry {
    pub fn read(b: &[u8]) -> Result<Self, MetaserverWireError> {
        if b.len() < 8 {
            return Err(bad(kind::BUDDY_LIST, "buddy entry shorter than 8 bytes"));
        }
        Ok(Self {
            player_id: be32(b, 0),
            buddy_type: b[4],
            padding: [b[5], b[6], b[7]],
        })
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.player_id.to_be_bytes());
        out.push(self.buddy_type);
        out.extend_from_slice(&self.padding);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OrderMember {
    pub player_id: u32,
    pub flags: u32,
}

impl OrderMember {
    pub fn read(b: &[u8]) -> Result<Self, MetaserverWireError> {
        if b.len() < 8 {
            return Err(bad(
                kind::ORDER_MEMBER_LIST,
                "order member entry shorter than 8 bytes",
            ));
        }
        Ok(Self {
            player_id: be32(b, 0),
            flags: be32(b, 4),
        })
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.player_id.to_be_bytes());
        out.extend_from_slice(&self.flags.to_be_bytes());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PlayerScoreDatum {
    pub games_played: u16,
    pub wins: u16,
    pub losses: u16,
    pub ties: u16,
    pub damage_inflicted: i32,
    pub damage_received: i32,
    pub disconnects: u16,
    pub points: i16,
    pub rank: i16,
    pub highest_points: i16,
    pub highest_rank: i16,
    pub numerical_rank: u16,
    pub reserved: u32,
    pub unused: [u8; 16],
}

impl PlayerScoreDatum {
    pub fn read(b: &[u8]) -> Result<Self, MetaserverWireError> {
        if b.len() < SCORE_DATUM_SIZE {
            return Err(bad(
                kind::PLAYER_INFO_REPLY,
                "score datum shorter than 48 bytes",
            ));
        }
        Ok(Self {
            games_played: be16(b, 0x00),
            wins: be16(b, 0x02),
            losses: be16(b, 0x04),
            ties: be16(b, 0x06),
            damage_inflicted: be32(b, 0x08) as i32,
            damage_received: be32(b, 0x0c) as i32,
            disconnects: be16(b, 0x10),
            points: be16(b, 0x12) as i16,
            rank: be16(b, 0x14) as i16,
            highest_points: be16(b, 0x16) as i16,
            highest_rank: be16(b, 0x18) as i16,
            numerical_rank: be16(b, 0x1a),
            reserved: be32(b, 0x1c),
            unused: b[0x20..0x30].try_into().unwrap(),
        })
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.games_played.to_be_bytes());
        out.extend_from_slice(&self.wins.to_be_bytes());
        out.extend_from_slice(&self.losses.to_be_bytes());
        out.extend_from_slice(&self.ties.to_be_bytes());
        out.extend_from_slice(&self.damage_inflicted.to_be_bytes());
        out.extend_from_slice(&self.damage_received.to_be_bytes());
        out.extend_from_slice(&self.disconnects.to_be_bytes());
        out.extend_from_slice(&self.points.to_be_bytes());
        out.extend_from_slice(&self.rank.to_be_bytes());
        out.extend_from_slice(&self.highest_points.to_be_bytes());
        out.extend_from_slice(&self.highest_rank.to_be_bytes());
        out.extend_from_slice(&self.numerical_rank.to_be_bytes());
        out.extend_from_slice(&self.reserved.to_be_bytes());
        out.extend_from_slice(&self.unused);
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlayerRankDatum {
    pub name: [u8; 32],
    pub values: [i32; 10],
}

impl PlayerRankDatum {
    pub fn read(b: &[u8]) -> Result<Self, MetaserverWireError> {
        if b.len() < RANK_DATUM_SIZE {
            return Err(bad(
                kind::PLAYER_INFO_REPLY,
                "rank datum shorter than 72 bytes",
            ));
        }
        let mut values = [0i32; 10];
        for (i, v) in values.iter_mut().enumerate() {
            *v = be32(b, 32 + i * 4) as i32;
        }
        Ok(Self {
            name: b[..32].try_into().unwrap(),
            values,
        })
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.name);
        for v in self.values {
            out.extend_from_slice(&v.to_be_bytes());
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerInfoReply {
    pub user_id: u32,
    pub order_id: u32,
    pub icon_index: u16,
    pub caste_icon: u16,
    pub colors: [u16; 8],
    pub scores: Box<[PlayerScoreDatum; SCORE_DATUM_COUNT]>,
    pub totals: [u32; 2],
    pub ranks: Box<[PlayerRankDatum; RANK_DATUM_COUNT]>,
    pub strings: [Vec<u8>; 7],
}

impl Default for PlayerInfoReply {
    fn default() -> Self {
        Self {
            user_id: 0,
            order_id: 0,
            icon_index: 0,
            caste_icon: 0,
            colors: [0; 8],
            scores: Box::new([PlayerScoreDatum::default(); SCORE_DATUM_COUNT]),
            totals: [0; 2],
            ranks: Box::new([PlayerRankDatum::default(); RANK_DATUM_COUNT]),
            strings: Default::default(),
        }
    }
}

impl PlayerInfoReply {
    pub const FIXED_BODY_SIZE: usize =
        28 + SCORE_DATUM_COUNT * SCORE_DATUM_SIZE + 8 + RANK_DATUM_COUNT * RANK_DATUM_SIZE;

    pub fn read(b: &[u8]) -> Result<Self, MetaserverWireError> {
        if b.len() < Self::FIXED_BODY_SIZE {
            return Err(bad(
                kind::PLAYER_INFO_REPLY,
                "player info reply shorter than fixed body",
            ));
        }
        let user_id = be32(b, 0x00);
        let order_id = be32(b, 0x04);
        let icon_index = be16(b, 0x08);
        let caste_icon = be16(b, 0x0a);
        let mut colors = [0u16; 8];
        for (i, c) in colors.iter_mut().enumerate() {
            *c = be16(b, 0x0c + i * 2);
        }
        let mut at = 28;
        let mut scores = Box::new([PlayerScoreDatum::default(); SCORE_DATUM_COUNT]);
        for s in scores.iter_mut() {
            *s = PlayerScoreDatum::read(&b[at..at + SCORE_DATUM_SIZE])?;
            at += SCORE_DATUM_SIZE;
        }
        let totals = [be32(b, at), be32(b, at + 4)];
        at += 8;
        let mut ranks = Box::new([PlayerRankDatum::default(); RANK_DATUM_COUNT]);
        for r in ranks.iter_mut() {
            *r = PlayerRankDatum::read(&b[at..at + RANK_DATUM_SIZE])?;
            at += RANK_DATUM_SIZE;
        }
        let mut reader = Reader::new(kind::PLAYER_INFO_REPLY, &b[at..]);
        let strings = [
            reader.cstr_or_empty(),
            reader.cstr_or_empty(),
            reader.cstr_or_empty(),
            reader.cstr_or_empty(),
            reader.cstr_or_empty(),
            reader.cstr_or_empty(),
            reader.cstr_or_empty(),
        ];
        Ok(Self {
            user_id,
            order_id,
            icon_index,
            caste_icon,
            colors,
            scores,
            totals,
            ranks,
            strings,
        })
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.user_id.to_be_bytes());
        out.extend_from_slice(&self.order_id.to_be_bytes());
        out.extend_from_slice(&self.icon_index.to_be_bytes());
        out.extend_from_slice(&self.caste_icon.to_be_bytes());
        for c in self.colors {
            out.extend_from_slice(&c.to_be_bytes());
        }
        for s in self.scores.iter() {
            s.write(out);
        }
        out.extend_from_slice(&self.totals[0].to_be_bytes());
        out.extend_from_slice(&self.totals[1].to_be_bytes());
        for r in self.ranks.iter() {
            r.write(out);
        }
        for s in &self.strings {
            put_cstr(out, s);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginPacket {
    pub platform_type: u16,
    pub application_version: u16,
    pub flags: u32,
    pub user_id: i32,
    pub max_authentication_type: u16,
    pub player_data_length: u16,
    pub application_name: [u8; 32],
    pub build_date: [u8; 32],
    pub build_time: [u8; 32],
    pub login_name: [u8; 32],
    pub player_data: [u8; 128],
    pub country_code: u16,
    pub unused: u16,
}

impl LoginPacket {
    pub fn new(
        login_name: &[u8],
        guest: bool,
        update_appearance: bool,
        player_data_bytes: &[u8],
    ) -> Self {
        Self::new_for_kind(
            GameKind::Myth2,
            login_name,
            guest,
            update_appearance,
            player_data_bytes,
        )
    }

    pub fn new_for_kind(
        game_kind: GameKind,
        login_name: &[u8],
        guest: bool,
        update_appearance: bool,
        player_data_bytes: &[u8],
    ) -> Self {
        let mut player_data = [0u8; 128];
        let copy_len = player_data_bytes.len().min(player_data.len());
        player_data[..copy_len].copy_from_slice(&player_data_bytes[..copy_len]);
        let (app_name, application_version): (&[u8], u16) = match game_kind {
            GameKind::Tfl => (b"MYTH1", PROTOCOL_VERSION as u16),
            GameKind::Myth2 => (b"MYTH2", PROTOCOL_VERSION as u16),
            GameKind::Myth3 => (b"MYTH3", M3_PLAYER_VERSION),
        };
        Self {
            platform_type: 0,
            application_version,
            flags: u32::from(update_appearance),
            user_id: if guest { -1 } else { 0 },
            max_authentication_type: 2,
            player_data_length: copy_len as u16,
            application_name: fixed(app_name),
            build_date: fixed(b"Apr 29 2025"),
            build_time: fixed(b"14:57:16"),
            login_name: fixed(login_name),
            player_data,
            country_code: 0,
            unused: 0,
        }
    }

    pub fn read(b: &[u8]) -> Result<Self, MetaserverWireError> {
        if b.len() != LOGIN_BODY_SIZE {
            return Err(bad(kind::LOGIN, "login body must be 0x114 bytes"));
        }
        Ok(Self {
            platform_type: be16(b, 0x00),
            application_version: be16(b, 0x02),
            flags: be32(b, 0x04),
            user_id: be32(b, 0x08) as i32,
            max_authentication_type: be16(b, 0x0c),
            player_data_length: be16(b, 0x0e),
            application_name: b[0x10..0x30].try_into().unwrap(),
            build_date: b[0x30..0x50].try_into().unwrap(),
            build_time: b[0x50..0x70].try_into().unwrap(),
            login_name: b[0x70..0x90].try_into().unwrap(),
            player_data: b[0x90..0x110].try_into().unwrap(),
            country_code: be16(b, 0x110),
            unused: be16(b, 0x112),
        })
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.platform_type.to_be_bytes());
        out.extend_from_slice(&self.application_version.to_be_bytes());
        out.extend_from_slice(&self.flags.to_be_bytes());
        out.extend_from_slice(&self.user_id.to_be_bytes());
        out.extend_from_slice(&self.max_authentication_type.to_be_bytes());
        out.extend_from_slice(&self.player_data_length.to_be_bytes());
        out.extend_from_slice(&self.application_name);
        out.extend_from_slice(&self.build_date);
        out.extend_from_slice(&self.build_time);
        out.extend_from_slice(&self.login_name);
        out.extend_from_slice(&self.player_data);
        out.extend_from_slice(&self.country_code.to_be_bytes());
        out.extend_from_slice(&self.unused.to_be_bytes());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GameScoreTeam {
    /// 0 is first place.
    pub place: i16,
    /// Index of the team's captain in the packet's player list.
    pub captain_index: i16,
    pub valid: u16,
    pub eliminated: u16,
    pub time_of_elimination: i32,
}

impl GameScoreTeam {
    pub const SIZE: usize = 12;

    pub fn read(b: &[u8]) -> Result<Self, MetaserverWireError> {
        if b.len() < Self::SIZE {
            return Err(bad(kind::GAME_SCORE, "team score shorter than 12 bytes"));
        }
        Ok(Self {
            place: be16(b, 0) as i16,
            captain_index: be16(b, 2) as i16,
            valid: be16(b, 4),
            eliminated: be16(b, 6),
            time_of_elimination: be32(b, 8) as i32,
        })
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.place.to_be_bytes());
        out.extend_from_slice(&self.captain_index.to_be_bytes());
        out.extend_from_slice(&self.valid.to_be_bytes());
        out.extend_from_slice(&self.eliminated.to_be_bytes());
        out.extend_from_slice(&self.time_of_elimination.to_be_bytes());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GameScorePlayer {
    pub team_index: i16,
    /// 0 if the player dropped before the game ended.
    pub finished: u16,
    pub time_played: i32,
    pub units_killed: i32,
    pub units_lost: i32,
    pub damage_given: i32,
    pub damage_taken: i32,
    /// `NO_METASERVER_ID` for a player who isn't signed in to the metaserver.
    pub metaserver_id: i32,
}

impl GameScorePlayer {
    pub const SIZE: usize = 28;

    pub fn read(b: &[u8]) -> Result<Self, MetaserverWireError> {
        if b.len() < Self::SIZE {
            return Err(bad(kind::GAME_SCORE, "player score shorter than 28 bytes"));
        }
        Ok(Self {
            team_index: be16(b, 0x00) as i16,
            finished: be16(b, 0x02),
            time_played: be32(b, 0x04) as i32,
            units_killed: be32(b, 0x08) as i32,
            units_lost: be32(b, 0x0c) as i32,
            damage_given: be32(b, 0x10) as i32,
            damage_taken: be32(b, 0x14) as i32,
            metaserver_id: be32(b, 0x18) as i32,
        })
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.team_index.to_be_bytes());
        out.extend_from_slice(&self.finished.to_be_bytes());
        out.extend_from_slice(&self.time_played.to_be_bytes());
        out.extend_from_slice(&self.units_killed.to_be_bytes());
        out.extend_from_slice(&self.units_lost.to_be_bytes());
        out.extend_from_slice(&self.damage_given.to_be_bytes());
        out.extend_from_slice(&self.damage_taken.to_be_bytes());
        out.extend_from_slice(&self.metaserver_id.to_be_bytes());
    }
}

pub const NO_METASERVER_ID: i32 = -1;

/// `GameScorePacket::ended_code` values.
pub mod game_ended {
    pub const NORMALLY: u16 = 0;
    pub const SERVER_LOST: u16 = 1;
    pub const PLAYER_QUIT: u16 = 2;
}

/// One team's result, before it is packed into a `GameScorePacket`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TeamResult {
    pub team: i16,
    /// Only the order and ties matter; `set_teams` makes the best rank first place.
    pub rank: i16,
    pub eliminated: bool,
    /// The captain's metaserver id, if known.
    pub captain: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameScorePacket {
    pub game_id: u32,
    pub ended_code: u16,
    pub game_type: u16,
    pub game_version: u32,
    pub time_limit: i32,
    pub elapsed_time: i32,
    pub host_player_id: i32,
    pub player_count: u16,
    pub team_count: u16,
    pub teams: [GameScoreTeam; GAME_SCORE_TEAMS],
    pub players: Vec<GameScorePlayer>,
}

impl Default for GameScorePacket {
    fn default() -> Self {
        Self {
            game_id: 0,
            ended_code: game_ended::NORMALLY,
            game_type: 0,
            game_version: 0,
            time_limit: 0,
            elapsed_time: 0,
            host_player_id: -1,
            player_count: 0,
            team_count: 0,
            teams: [GameScoreTeam::default(); GAME_SCORE_TEAMS],
            players: Vec::new(),
        }
    }
}

impl GameScorePacket {
    pub const FIXED_HEADER_AND_TEAMS: usize = 28 + GAME_SCORE_TEAMS * GameScoreTeam::SIZE;

    /// Packs team results in place order. Call after `players` is filled in: each team entry
    /// names its captain by index into that list, and a team with no players is left out.
    pub fn set_teams(&mut self, mut results: Vec<TeamResult>) {
        results.sort_by_key(|r| r.rank);
        self.teams = Default::default();
        let mut count = 0;
        let mut best_rank = 0;
        let active_players =
            &self.players[..usize::from(self.player_count).min(self.players.len())];
        for result in results {
            if count == GAME_SCORE_TEAMS {
                break;
            }
            let members = || {
                active_players
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.team_index == result.team)
            };
            // The metaserver discards a team whose captain it doesn't know, so prefer a member
            // who is signed in.
            let Some((captain, _)) = members()
                .find(|(_, p)| p.metaserver_id > 0 && Some(p.metaserver_id) == result.captain)
                .or_else(|| members().find(|(_, p)| p.metaserver_id > 0))
                .or_else(|| members().next())
            else {
                continue;
            };
            if count == 0 {
                best_rank = result.rank;
            }
            self.teams[count] = GameScoreTeam {
                place: result.rank.saturating_sub(best_rank),
                captain_index: captain as i16,
                valid: 1,
                eliminated: u16::from(result.eliminated),
                time_of_elimination: 0,
            };
            count += 1;
        }
        self.team_count = count as u16;
    }

    /// Marks a lost co-op game: its only team places second.
    pub fn set_coop_loss(&mut self) {
        let team_count = usize::from(self.team_count).min(GAME_SCORE_TEAMS);
        for team in &mut self.teams[..team_count] {
            team.place = team.place.max(1);
        }
    }

    /// The result of the team that `team_index` (as used in `players`) refers to.
    pub fn team_result(&self, team_index: i16) -> Option<&GameScoreTeam> {
        let active_players =
            &self.players[..usize::from(self.player_count).min(self.players.len())];
        self.valid_teams().find(|t| {
            usize::try_from(t.captain_index)
                .ok()
                .and_then(|i| active_players.get(i))
                .is_some_and(|captain| captain.team_index == team_index)
        })
    }

    pub fn is_tied(&self, place: i16) -> bool {
        self.valid_teams().filter(|t| t.place == place).count() > 1
    }

    fn valid_teams(&self) -> impl Iterator<Item = &GameScoreTeam> {
        self.teams
            .iter()
            .take(usize::from(self.team_count))
            .filter(|t| t.valid != 0)
    }

    pub fn read(b: &[u8]) -> Result<Self, MetaserverWireError> {
        if b.len() < Self::FIXED_HEADER_AND_TEAMS {
            return Err(bad(
                kind::GAME_SCORE,
                "game score packet shorter than header and teams",
            ));
        }
        let game_id = be32(b, 0x00);
        let ended_code = be16(b, 0x04);
        let game_type = be16(b, 0x06);
        let game_version = be32(b, 0x08);
        let time_limit = be32(b, 0x0c) as i32;
        let elapsed_time = be32(b, 0x10) as i32;
        let host_player_id = be32(b, 0x14) as i32;
        let player_count = be16(b, 0x18);
        let team_count = be16(b, 0x1a);
        let mut at = 28;
        let mut teams = [GameScoreTeam::default(); GAME_SCORE_TEAMS];
        for t in &mut teams {
            *t = GameScoreTeam::read(&b[at..at + GameScoreTeam::SIZE])?;
            at += GameScoreTeam::SIZE;
        }
        let rem = b.len() - at;
        if !rem.is_multiple_of(GameScorePlayer::SIZE) {
            return Err(bad(
                kind::GAME_SCORE,
                "game score trailing player entries not multiple of 28 bytes",
            ));
        }
        let slot_count = rem / GameScorePlayer::SIZE;
        let mut players = Vec::with_capacity(slot_count);
        for _ in 0..slot_count {
            players.push(GameScorePlayer::read(&b[at..at + GameScorePlayer::SIZE])?);
            at += GameScorePlayer::SIZE;
        }
        Ok(Self {
            game_id,
            ended_code,
            game_type,
            game_version,
            time_limit,
            elapsed_time,
            host_player_id,
            player_count,
            team_count,
            teams,
            players,
        })
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.game_id.to_be_bytes());
        out.extend_from_slice(&self.ended_code.to_be_bytes());
        out.extend_from_slice(&self.game_type.to_be_bytes());
        out.extend_from_slice(&self.game_version.to_be_bytes());
        out.extend_from_slice(&self.time_limit.to_be_bytes());
        out.extend_from_slice(&self.elapsed_time.to_be_bytes());
        out.extend_from_slice(&self.host_player_id.to_be_bytes());
        out.extend_from_slice(&self.player_count.to_be_bytes());
        out.extend_from_slice(&self.team_count.to_be_bytes());
        for t in &self.teams {
            t.write(out);
        }
        let max_players =
            (MAX_PACKET_SIZE - HEADER_SIZE - CIPHER_OVERHEAD - Self::FIXED_HEADER_AND_TEAMS)
                / GameScorePlayer::SIZE;
        let written_players = self.players.len().min(max_players);
        let target_slots = written_players.max(GAME_SCORE_MIN_PLAYERS);
        for i in 0..target_slots {
            if let Some(p) = self.players.get(i).filter(|_| i < written_players) {
                p.write(out);
            } else {
                GameScorePlayer::default().write(out);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GamePlayerTeamEntry {
    pub player_id: u32,
    pub team_index: i16,
    pub unused: u16,
}

impl GamePlayerTeamEntry {
    pub const SIZE: usize = 8;

    pub fn read(b: &[u8]) -> Result<Self, MetaserverWireError> {
        if b.len() < Self::SIZE {
            return Err(bad(
                kind::GAME_PLAYER_TEAMS,
                "game player team entry shorter than 8 bytes",
            ));
        }
        Ok(Self {
            player_id: be32(b, 0),
            team_index: be16(b, 4) as i16,
            unused: be16(b, 6),
        })
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.player_id.to_be_bytes());
        out.extend_from_slice(&self.team_index.to_be_bytes());
        out.extend_from_slice(&self.unused.to_be_bytes());
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GamePlayerTeams {
    pub game_id: u32,
    pub flags: u16,
    pub teams: Vec<GamePlayerTeamEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostProxyConnect {
    pub port: u16,
    pub host: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetaserverPacket {
    RoomList(Vec<RoomInfo>),
    PlayerList(Vec<PlayerListEntry>),
    GameList(Vec<GameListEntry>),
    Message {
        code: u32,
        text: Vec<u8>,
    },
    ServerNotice {
        code: u32,
        text: Vec<u8>,
    },
    DataChunkRequest {
        file_type: u32,
        offset: u32,
        length: u32,
        salt: u32,
    },
    PasswordChallenge {
        auth_type: u16,
        salt: [u8; CHALLENGE_SALT_LEN],
    },
    LoginSuccessful {
        user_id: u32,
        order_id: u16,
        unused: u16,
        token: [u8; ROOM_TOKEN_LEN],
    },
    SetPlayerDataFromServer {
        aux: PlayerAuxData,
        data: Vec<u8>,
    },
    RoomLoginSuccessful {
        user_id: u32,
        unused: u16,
        max_players_per_room: u16,
        extra: Vec<u8>,
    },
    MessageOfTheDay(Vec<u8>),
    Unused0b(Vec<u8>),
    VersionCheckRequest,
    GameSearchReply(Vec<GameListEntry>),
    PlayerSearchReply(Vec<PlayerSearchEntry>),
    BuddyQueryReply(Vec<PlayerSearchEntry>),
    OrderQueryReply(Vec<PlayerSearchEntry>),
    PlayerInfoReply(Box<PlayerInfoReply>),
    UpdateInfo {
        major: u32,
        minor: u32,
        patch: u16,
        build: u16,
        extra: Vec<u8>,
    },
    BuddyList([BuddyEntry; BUDDY_LIST_SLOTS]),
    OrderMemberList(Vec<OrderMember>),
    Url {
        header_extra: [u8; 4],
        message: Vec<u8>,
        url: Vec<u8>,
    },
    HostProxyConnect(HostProxyConnect),

    Login(Box<LoginPacket>),
    RoomLogin {
        token: [u8; ROOM_TOKEN_LEN],
        login: Vec<u8>,
    },
    Logout,
    SetPlayerData(Vec<u8>),
    GameData {
        port: u16,
        order_index: u16,
        game_data: Vec<u8>,
    },
    RemoveGame,
    ChangeRoom {
        room_id: i16,
    },
    SetPlayerMode {
        mode: u16,
    },
    DataChunkReply([u32; 4]),
    PasswordResponse(Vec<u8>),
    RequestFullUpdate,
    GamePlayerList {
        game_id: u32,
        player_ids: Vec<u32>,
    },
    GameScore(Box<GameScorePacket>),
    ResetGame,
    StartGame {
        time_limit_secs: i32,
        unused: [u8; 8],
    },
    VersionControl {
        protocol_version: u32,
        game_version: u32,
        language: u32,
        build_number: u32,
    },
    PlayerSearchQuery {
        query: Vec<u8>,
    },
    BuddyQuery,
    OrderQuery,
    UpdateBuddy {
        player_id: u32,
        action: u32,
    },
    PlayerInfoQuery {
        player_id: u32,
    },
    UpdatePlayerInfo {
        city: Vec<u8>,
        state: Vec<u8>,
        country: Vec<u8>,
        quote: Vec<u8>,
    },
    GamePlayerTeams(GamePlayerTeams),

    RoomBroadcast(Vec<u8>),
    DirectedData {
        target_id: u32,
        sender_id: u32,
        payload: Vec<u8>,
    },
    Keepalive,
    SessionKey([u8; SESSION_KEY_LEN]),
    RecordingStreamHeader(Vec<u8>),
    RecordingStreamCommand(Vec<u8>),
    RecordingStreamEnd {
        final_tick: u32,
    },
}

impl MetaserverPacket {
    pub fn kind(&self) -> u16 {
        use kind::*;
        match self {
            MetaserverPacket::RoomList(_) => ROOM_LIST,
            MetaserverPacket::PlayerList(_) => PLAYER_LIST,
            MetaserverPacket::GameList(_) => GAME_LIST,
            MetaserverPacket::Message { .. } => MESSAGE,
            MetaserverPacket::ServerNotice { .. } => SERVER_NOTICE,
            MetaserverPacket::DataChunkRequest { .. } => DATA_CHUNK_REQUEST,
            MetaserverPacket::PasswordChallenge { .. } => PASSWORD_CHALLENGE,
            MetaserverPacket::LoginSuccessful { .. } => LOGIN_SUCCESSFUL,
            MetaserverPacket::SetPlayerDataFromServer { .. } => SET_PLAYER_DATA_FROM_SERVER,
            MetaserverPacket::RoomLoginSuccessful { .. } => ROOM_LOGIN_SUCCESSFUL,
            MetaserverPacket::MessageOfTheDay(_) => MESSAGE_OF_THE_DAY,
            MetaserverPacket::Unused0b(_) => UNUSED_0B,
            MetaserverPacket::VersionCheckRequest => VERSION_CHECK_REQUEST,
            MetaserverPacket::GameSearchReply(_) => GAME_SEARCH_REPLY,
            MetaserverPacket::PlayerSearchReply(_) => PLAYER_SEARCH_REPLY,
            MetaserverPacket::BuddyQueryReply(_) => BUDDY_QUERY_REPLY,
            MetaserverPacket::OrderQueryReply(_) => ORDER_QUERY_REPLY,
            MetaserverPacket::PlayerInfoReply(_) => PLAYER_INFO_REPLY,
            MetaserverPacket::UpdateInfo { .. } => UPDATE_INFO,
            MetaserverPacket::BuddyList(_) => BUDDY_LIST,
            MetaserverPacket::OrderMemberList(_) => ORDER_MEMBER_LIST,
            MetaserverPacket::Url { .. } => URL,
            MetaserverPacket::HostProxyConnect(_) => HOST_PROXY_CONNECT,
            MetaserverPacket::Login(_) => LOGIN,
            MetaserverPacket::RoomLogin { .. } => ROOM_LOGIN,
            MetaserverPacket::Logout => LOGOUT,
            MetaserverPacket::SetPlayerData(_) => SET_PLAYER_DATA,
            MetaserverPacket::GameData { .. } => GAME_DATA,
            MetaserverPacket::RemoveGame => REMOVE_GAME,
            MetaserverPacket::ChangeRoom { .. } => CHANGE_ROOM,
            MetaserverPacket::SetPlayerMode { .. } => SET_PLAYER_MODE,
            MetaserverPacket::DataChunkReply(_) => DATA_CHUNK_REPLY,
            MetaserverPacket::PasswordResponse(_) => PASSWORD_RESPONSE,
            MetaserverPacket::RequestFullUpdate => REQUEST_FULL_UPDATE,
            MetaserverPacket::GamePlayerList { .. } => GAME_PLAYER_LIST,
            MetaserverPacket::GameScore(_) => GAME_SCORE,
            MetaserverPacket::ResetGame => RESET_GAME,
            MetaserverPacket::StartGame { .. } => START_GAME,
            MetaserverPacket::VersionControl { .. } => VERSION_CONTROL,
            MetaserverPacket::PlayerSearchQuery { .. } => PLAYER_SEARCH_QUERY,
            MetaserverPacket::BuddyQuery => BUDDY_QUERY,
            MetaserverPacket::OrderQuery => ORDER_QUERY,
            MetaserverPacket::UpdateBuddy { .. } => UPDATE_BUDDY,
            MetaserverPacket::PlayerInfoQuery { .. } => PLAYER_INFO_QUERY,
            MetaserverPacket::UpdatePlayerInfo { .. } => UPDATE_PLAYER_INFO,
            MetaserverPacket::GamePlayerTeams(_) => GAME_PLAYER_TEAMS,
            MetaserverPacket::RoomBroadcast(_) => ROOM_BROADCAST,
            MetaserverPacket::DirectedData { .. } => DIRECTED_DATA,
            MetaserverPacket::Keepalive => KEEPALIVE,
            MetaserverPacket::SessionKey(_) => SESSION_KEY,
            MetaserverPacket::RecordingStreamHeader(_) => RECORDING_STREAM_HEADER,
            MetaserverPacket::RecordingStreamCommand(_) => RECORDING_STREAM_COMMAND,
            MetaserverPacket::RecordingStreamEnd { .. } => RECORDING_STREAM_END,
        }
    }

    pub fn encode_body(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            MetaserverPacket::RoomList(rooms) => {
                for r in rooms {
                    r.write(&mut out);
                }
            }
            MetaserverPacket::PlayerList(entries) => {
                for e in entries {
                    let mut aux = e.aux;
                    aux.player_data_length = e.raw_data.len() as u16;
                    aux.write(&mut out);
                    out.extend_from_slice(&e.raw_data);
                }
            }
            MetaserverPacket::GameList(entries) | MetaserverPacket::GameSearchReply(entries) => {
                for e in entries {
                    let mut aux = e.aux;
                    aux.game_data_length = e.raw_data.len() as u16;
                    aux.write(&mut out);
                    out.extend_from_slice(&e.raw_data);
                }
            }
            MetaserverPacket::Message { code, text }
            | MetaserverPacket::ServerNotice { code, text } => {
                out.extend_from_slice(&code.to_be_bytes());
                if !text.is_empty() {
                    put_cstr(&mut out, text);
                }
            }
            MetaserverPacket::DataChunkRequest {
                file_type,
                offset,
                length,
                salt,
            } => {
                out.extend_from_slice(&file_type.to_be_bytes());
                out.extend_from_slice(&offset.to_be_bytes());
                out.extend_from_slice(&length.to_be_bytes());
                out.extend_from_slice(&salt.to_be_bytes());
            }
            MetaserverPacket::PasswordChallenge { auth_type, salt } => {
                out.extend_from_slice(&auth_type.to_be_bytes());
                out.extend_from_slice(salt);
            }
            MetaserverPacket::LoginSuccessful {
                user_id,
                order_id,
                unused,
                token,
            } => {
                out.extend_from_slice(&user_id.to_be_bytes());
                out.extend_from_slice(&order_id.to_be_bytes());
                out.extend_from_slice(&unused.to_be_bytes());
                out.extend_from_slice(token);
            }
            MetaserverPacket::SetPlayerDataFromServer { aux, data } => {
                let mut aux = *aux;
                aux.player_data_length = data.len() as u16;
                aux.write(&mut out);
                out.extend_from_slice(data);
            }
            MetaserverPacket::RoomLoginSuccessful {
                user_id,
                unused,
                max_players_per_room,
                extra,
            } => {
                out.extend_from_slice(&user_id.to_be_bytes());
                out.extend_from_slice(&unused.to_be_bytes());
                out.extend_from_slice(&max_players_per_room.to_be_bytes());
                out.extend_from_slice(extra);
            }
            MetaserverPacket::MessageOfTheDay(text) => {
                put_cstr(&mut out, text);
            }
            MetaserverPacket::Unused0b(raw) => {
                out.extend_from_slice(raw);
            }
            MetaserverPacket::VersionCheckRequest
            | MetaserverPacket::Logout
            | MetaserverPacket::RemoveGame
            | MetaserverPacket::RequestFullUpdate
            | MetaserverPacket::ResetGame
            | MetaserverPacket::BuddyQuery
            | MetaserverPacket::OrderQuery
            | MetaserverPacket::Keepalive => {}
            MetaserverPacket::PlayerSearchReply(entries)
            | MetaserverPacket::BuddyQueryReply(entries)
            | MetaserverPacket::OrderQueryReply(entries) => {
                for e in entries {
                    out.extend_from_slice(&e.room_id.to_be_bytes());
                    let mut aux = e.aux;
                    aux.player_data_length = e.raw_data.len() as u16;
                    aux.write(&mut out);
                    out.extend_from_slice(&e.raw_data);
                }
            }
            MetaserverPacket::PlayerInfoReply(info) => info.write(&mut out),
            MetaserverPacket::UpdateInfo {
                major,
                minor,
                patch,
                build,
                extra,
            } => {
                out.extend_from_slice(&major.to_be_bytes());
                out.extend_from_slice(&minor.to_be_bytes());
                out.extend_from_slice(&patch.to_be_bytes());
                out.extend_from_slice(&build.to_be_bytes());
                out.extend_from_slice(extra);
            }
            MetaserverPacket::BuddyList(entries) => {
                for e in entries {
                    e.write(&mut out);
                }
            }
            MetaserverPacket::OrderMemberList(members) => {
                out.extend_from_slice(&(members.len() as u32).to_be_bytes());
                for m in members {
                    m.write(&mut out);
                }
            }
            MetaserverPacket::Url {
                header_extra,
                message,
                url,
            } => {
                out.extend_from_slice(header_extra);
                put_cstr(&mut out, message);
                put_cstr(&mut out, url);
            }
            MetaserverPacket::HostProxyConnect(p) => {
                out.extend_from_slice(&p.port.to_be_bytes());
                put_cstr(&mut out, &p.host);
            }
            MetaserverPacket::Login(pkt) => pkt.write(&mut out),
            MetaserverPacket::RoomLogin { token, login } => {
                out.extend_from_slice(token);
                put_cstr(&mut out, login);
            }
            MetaserverPacket::SetPlayerData(raw) => out.extend_from_slice(raw),
            MetaserverPacket::GameData {
                port,
                order_index,
                game_data,
            } => {
                out.extend_from_slice(&port.to_be_bytes());
                out.extend_from_slice(&order_index.to_be_bytes());
                out.extend_from_slice(game_data);
            }
            MetaserverPacket::ChangeRoom { room_id } => {
                out.extend_from_slice(&room_id.to_be_bytes());
            }
            MetaserverPacket::SetPlayerMode { mode } => {
                out.extend_from_slice(&mode.to_be_bytes());
            }
            MetaserverPacket::DataChunkReply(words) => {
                for w in words {
                    out.extend_from_slice(&w.to_be_bytes());
                }
            }
            MetaserverPacket::PasswordResponse(raw) => out.extend_from_slice(raw),
            MetaserverPacket::GamePlayerList {
                game_id,
                player_ids,
            } => {
                out.extend_from_slice(&game_id.to_be_bytes());
                for id in player_ids {
                    out.extend_from_slice(&id.to_be_bytes());
                }
            }
            MetaserverPacket::GameScore(score) => score.write(&mut out),
            MetaserverPacket::StartGame {
                time_limit_secs,
                unused,
            } => {
                out.extend_from_slice(&time_limit_secs.to_be_bytes());
                out.extend_from_slice(unused);
            }
            MetaserverPacket::VersionControl {
                protocol_version,
                game_version,
                language,
                build_number,
            } => {
                out.extend_from_slice(&protocol_version.to_be_bytes());
                out.extend_from_slice(&game_version.to_be_bytes());
                out.extend_from_slice(&language.to_be_bytes());
                out.extend_from_slice(&build_number.to_be_bytes());
            }
            MetaserverPacket::PlayerSearchQuery { query } => {
                put_cstr(&mut out, query);
            }
            MetaserverPacket::UpdateBuddy { player_id, action } => {
                out.extend_from_slice(&player_id.to_be_bytes());
                out.extend_from_slice(&action.to_be_bytes());
            }
            MetaserverPacket::PlayerInfoQuery { player_id } => {
                out.extend_from_slice(&player_id.to_be_bytes());
            }
            MetaserverPacket::UpdatePlayerInfo {
                city,
                state,
                country,
                quote,
            } => {
                let mut budget = UPDATE_PLAYER_INFO_MAX_BYTES;
                let fields = [city, state, country, quote];
                for (i, field) in fields.iter().enumerate() {
                    let remaining_nuls = fields.len() - i;
                    let max_chars = budget.saturating_sub(remaining_nuls);
                    let slice = until_nul(field);
                    let take = slice.len().min(max_chars);
                    out.extend_from_slice(&slice[..take]);
                    out.push(0);
                    budget = budget.saturating_sub(take + 1);
                }
            }
            MetaserverPacket::GamePlayerTeams(teams) => {
                out.extend_from_slice(&teams.game_id.to_be_bytes());
                out.extend_from_slice(&teams.flags.to_be_bytes());
                out.extend_from_slice(&(teams.teams.len() as u16).to_be_bytes());
                for t in &teams.teams {
                    t.write(&mut out);
                }
            }
            MetaserverPacket::RoomBroadcast(raw) => out.extend_from_slice(raw),
            MetaserverPacket::DirectedData {
                target_id,
                sender_id,
                payload,
            } => {
                out.extend_from_slice(&target_id.to_be_bytes());
                out.extend_from_slice(&sender_id.to_be_bytes());
                out.extend_from_slice(payload);
            }
            MetaserverPacket::SessionKey(key) => out.extend_from_slice(key),
            MetaserverPacket::RecordingStreamHeader(raw)
            | MetaserverPacket::RecordingStreamCommand(raw) => out.extend_from_slice(raw),
            MetaserverPacket::RecordingStreamEnd { final_tick } => {
                out.extend_from_slice(&final_tick.to_be_bytes());
            }
        }
        out
    }

    pub fn encode(
        &self,
        session_key: Option<&[u8; SESSION_KEY_LEN]>,
    ) -> Result<Vec<u8>, MetaserverWireError> {
        let body = self.encode_body();
        encode_frame(self.kind(), &body, session_key)
    }

    pub fn decode_body(pkt_kind: u16, body: &[u8]) -> Result<Self, MetaserverWireError> {
        use kind::*;
        let mut r = Reader::new(pkt_kind, body);
        match pkt_kind {
            ROOM_LIST => {
                if !body.len().is_multiple_of(ROOM_INFO_SIZE) {
                    return Err(bad(pkt_kind, "room list length not a multiple of 24 bytes"));
                }
                let mut rooms = Vec::with_capacity(body.len() / ROOM_INFO_SIZE);
                for chunk in body.as_chunks::<ROOM_INFO_SIZE>().0 {
                    rooms.push(RoomInfo::read(chunk)?);
                }
                Ok(MetaserverPacket::RoomList(rooms))
            }
            PLAYER_LIST => {
                let mut entries = Vec::new();
                while !r.done() {
                    let aux = PlayerAuxData::read(r.take(PLAYER_AUX_SIZE)?, pkt_kind)?;
                    let raw_data = r.take(usize::from(aux.player_data_length))?.to_vec();
                    entries.push(PlayerListEntry { aux, raw_data });
                }
                Ok(MetaserverPacket::PlayerList(entries))
            }
            GAME_LIST | GAME_SEARCH_REPLY => {
                let mut entries = Vec::new();
                while !r.done() {
                    let aux = GameAuxData::read(r.take(GAME_AUX_SIZE)?, pkt_kind)?;
                    let raw_data = r.take(usize::from(aux.game_data_length))?.to_vec();
                    entries.push(GameListEntry { aux, raw_data });
                }
                if pkt_kind == GAME_LIST {
                    Ok(MetaserverPacket::GameList(entries))
                } else {
                    Ok(MetaserverPacket::GameSearchReply(entries))
                }
            }
            MESSAGE | SERVER_NOTICE => {
                let code = r.u32()?;
                let text = if r.done() {
                    Vec::new()
                } else {
                    r.cstr_or_empty()
                };
                if pkt_kind == MESSAGE {
                    Ok(MetaserverPacket::Message { code, text })
                } else {
                    Ok(MetaserverPacket::ServerNotice { code, text })
                }
            }
            DATA_CHUNK_REQUEST => Ok(MetaserverPacket::DataChunkRequest {
                file_type: r.u32()?,
                offset: r.u32()?,
                length: r.u32()?,
                salt: r.u32()?,
            }),
            PASSWORD_CHALLENGE => {
                let auth_type = r.u16()?;
                let salt: [u8; CHALLENGE_SALT_LEN] =
                    r.take(CHALLENGE_SALT_LEN)?.try_into().unwrap();
                Ok(MetaserverPacket::PasswordChallenge { auth_type, salt })
            }
            LOGIN_SUCCESSFUL => {
                let user_id = r.u32()?;
                let order_id = r.u16()?;
                let unused = r.u16()?;
                let token: [u8; ROOM_TOKEN_LEN] = r.take(ROOM_TOKEN_LEN)?.try_into().unwrap();
                Ok(MetaserverPacket::LoginSuccessful {
                    user_id,
                    order_id,
                    unused,
                    token,
                })
            }
            SET_PLAYER_DATA_FROM_SERVER => {
                let aux = PlayerAuxData::read(r.take(PLAYER_AUX_SIZE)?, pkt_kind)?;
                let data = r.take(usize::from(aux.player_data_length))?.to_vec();
                Ok(MetaserverPacket::SetPlayerDataFromServer { aux, data })
            }
            ROOM_LOGIN_SUCCESSFUL => {
                let user_id = r.u32()?;
                let unused = r.u16()?;
                let max_players_per_room = r.u16()?;
                let extra = r.rest();
                Ok(MetaserverPacket::RoomLoginSuccessful {
                    user_id,
                    unused,
                    max_players_per_room,
                    extra,
                })
            }
            MESSAGE_OF_THE_DAY => Ok(MetaserverPacket::MessageOfTheDay(r.cstr_or_empty())),
            UNUSED_0B => Ok(MetaserverPacket::Unused0b(r.rest())),
            VERSION_CHECK_REQUEST => Ok(MetaserverPacket::VersionCheckRequest),
            PLAYER_SEARCH_REPLY | BUDDY_QUERY_REPLY | ORDER_QUERY_REPLY => {
                let mut entries = Vec::new();
                while !r.done() {
                    let room_id = r.u32()?;
                    let aux = PlayerAuxData::read(r.take(PLAYER_AUX_SIZE)?, pkt_kind)?;
                    let raw_data = r.take(usize::from(aux.player_data_length))?.to_vec();
                    entries.push(PlayerSearchEntry {
                        room_id,
                        aux,
                        raw_data,
                    });
                }
                match pkt_kind {
                    PLAYER_SEARCH_REPLY => Ok(MetaserverPacket::PlayerSearchReply(entries)),
                    BUDDY_QUERY_REPLY => Ok(MetaserverPacket::BuddyQueryReply(entries)),
                    _ => Ok(MetaserverPacket::OrderQueryReply(entries)),
                }
            }
            PLAYER_INFO_REPLY => Ok(MetaserverPacket::PlayerInfoReply(Box::new(
                PlayerInfoReply::read(body)?,
            ))),
            UPDATE_INFO => Ok(MetaserverPacket::UpdateInfo {
                major: r.u32()?,
                minor: r.u32()?,
                patch: r.u16()?,
                build: r.u16()?,
                extra: r.rest(),
            }),
            BUDDY_LIST => {
                if body.len() < BUDDY_LIST_SLOTS * 8 {
                    return Err(bad(pkt_kind, "buddy list shorter than 128 bytes"));
                }
                let mut entries = [BuddyEntry::default(); BUDDY_LIST_SLOTS];
                for (i, slot) in entries.iter_mut().enumerate() {
                    *slot = BuddyEntry::read(&body[i * 8..i * 8 + 8])?;
                }
                Ok(MetaserverPacket::BuddyList(entries))
            }
            ORDER_MEMBER_LIST => {
                let count = r.u32()? as usize;
                let need = count
                    .checked_mul(8)
                    .ok_or_else(|| bad(pkt_kind, "order member count overflow"))?;
                if r.remaining() < need {
                    return Err(bad(pkt_kind, "order member list truncated"));
                }
                let mut members = Vec::with_capacity(count);
                for _ in 0..count {
                    members.push(OrderMember::read(r.take(8)?)?);
                }
                Ok(MetaserverPacket::OrderMemberList(members))
            }
            URL => {
                let header_extra: [u8; 4] = r.take(4)?.try_into().unwrap();
                let message = r.cstr()?;
                let url = r.cstr()?;
                Ok(MetaserverPacket::Url {
                    header_extra,
                    message,
                    url,
                })
            }
            HOST_PROXY_CONNECT => {
                let port = r.u16()?;
                let host = r.cstr_or_empty();
                Ok(MetaserverPacket::HostProxyConnect(HostProxyConnect {
                    port,
                    host,
                }))
            }
            LOGIN => Ok(MetaserverPacket::Login(Box::new(LoginPacket::read(body)?))),
            ROOM_LOGIN => {
                let token: [u8; ROOM_TOKEN_LEN] = r.take(ROOM_TOKEN_LEN)?.try_into().unwrap();
                let login = r.cstr()?;
                Ok(MetaserverPacket::RoomLogin { token, login })
            }
            LOGOUT => Ok(MetaserverPacket::Logout),
            SET_PLAYER_DATA => Ok(MetaserverPacket::SetPlayerData(r.rest())),
            GAME_DATA => {
                let port = r.u16()?;
                let order_index = r.u16()?;
                let game_data = r.rest();
                Ok(MetaserverPacket::GameData {
                    port,
                    order_index,
                    game_data,
                })
            }
            REMOVE_GAME => Ok(MetaserverPacket::RemoveGame),
            CHANGE_ROOM => Ok(MetaserverPacket::ChangeRoom {
                room_id: r.u16()? as i16,
            }),
            SET_PLAYER_MODE => Ok(MetaserverPacket::SetPlayerMode { mode: r.u16()? }),
            DATA_CHUNK_REPLY => Ok(MetaserverPacket::DataChunkReply([
                r.u32()?,
                r.u32()?,
                r.u32()?,
                r.u32()?,
            ])),
            PASSWORD_RESPONSE => Ok(MetaserverPacket::PasswordResponse(r.rest())),
            REQUEST_FULL_UPDATE => Ok(MetaserverPacket::RequestFullUpdate),
            GAME_PLAYER_LIST => {
                let game_id = r.u32()?;
                if !r.remaining().is_multiple_of(4) {
                    return Err(bad(
                        pkt_kind,
                        "game player list length not a multiple of 4 bytes",
                    ));
                }
                let mut player_ids = Vec::with_capacity(r.remaining() / 4);
                while !r.done() {
                    player_ids.push(r.u32()?);
                }
                Ok(MetaserverPacket::GamePlayerList {
                    game_id,
                    player_ids,
                })
            }
            GAME_SCORE => Ok(MetaserverPacket::GameScore(Box::new(
                GameScorePacket::read(body)?,
            ))),
            RESET_GAME => Ok(MetaserverPacket::ResetGame),
            START_GAME => {
                let time_limit_secs = r.u32()? as i32;
                let unused: [u8; 8] = r.take(8)?.try_into().unwrap();
                Ok(MetaserverPacket::StartGame {
                    time_limit_secs,
                    unused,
                })
            }
            VERSION_CONTROL => Ok(MetaserverPacket::VersionControl {
                protocol_version: r.u32()?,
                game_version: r.u32()?,
                language: r.u32()?,
                build_number: r.u32()?,
            }),
            PLAYER_SEARCH_QUERY => Ok(MetaserverPacket::PlayerSearchQuery {
                query: r.cstr_or_empty(),
            }),
            BUDDY_QUERY => Ok(MetaserverPacket::BuddyQuery),
            ORDER_QUERY => Ok(MetaserverPacket::OrderQuery),
            UPDATE_BUDDY => Ok(MetaserverPacket::UpdateBuddy {
                player_id: r.u32()?,
                action: r.u32()?,
            }),
            PLAYER_INFO_QUERY => Ok(MetaserverPacket::PlayerInfoQuery {
                player_id: r.u32()?,
            }),
            UPDATE_PLAYER_INFO => {
                let city = r.cstr()?;
                let state = r.cstr()?;
                let country = r.cstr()?;
                let quote = r.cstr()?;
                Ok(MetaserverPacket::UpdatePlayerInfo {
                    city,
                    state,
                    country,
                    quote,
                })
            }
            GAME_PLAYER_TEAMS => {
                let game_id = r.u32()?;
                let flags = r.u16()?;
                let count = usize::from(r.u16()?);
                let need = count * GamePlayerTeamEntry::SIZE;
                if r.remaining() < need {
                    return Err(bad(pkt_kind, "game player teams truncated"));
                }
                let mut teams = Vec::with_capacity(count);
                for _ in 0..count {
                    teams.push(GamePlayerTeamEntry::read(
                        r.take(GamePlayerTeamEntry::SIZE)?,
                    )?);
                }
                Ok(MetaserverPacket::GamePlayerTeams(GamePlayerTeams {
                    game_id,
                    flags,
                    teams,
                }))
            }
            ROOM_BROADCAST => Ok(MetaserverPacket::RoomBroadcast(r.rest())),
            DIRECTED_DATA => {
                let target_id = r.u32()?;
                let sender_id = r.u32()?;
                let payload = r.rest();
                Ok(MetaserverPacket::DirectedData {
                    target_id,
                    sender_id,
                    payload,
                })
            }
            KEEPALIVE => Ok(MetaserverPacket::Keepalive),
            SESSION_KEY => {
                let key: [u8; SESSION_KEY_LEN] = r.take(SESSION_KEY_LEN)?.try_into().unwrap();
                Ok(MetaserverPacket::SessionKey(key))
            }
            RECORDING_STREAM_HEADER => Ok(MetaserverPacket::RecordingStreamHeader(r.rest())),
            RECORDING_STREAM_COMMAND => Ok(MetaserverPacket::RecordingStreamCommand(r.rest())),
            RECORDING_STREAM_END => Ok(MetaserverPacket::RecordingStreamEnd {
                final_tick: r.u32()?,
            }),
            other => Err(MetaserverWireError::UnknownPacketType(other)),
        }
    }

    pub fn decode_raw(raw: &RawPacket) -> Result<Self, MetaserverWireError> {
        Self::decode_body(raw.kind, &raw.body)
    }
}

fn bad(kind: u16, reason: &'static str) -> MetaserverWireError {
    MetaserverWireError::BadBody { kind, reason }
}

fn be16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn put_cstr(out: &mut Vec<u8>, s: &[u8]) {
    let slice = until_nul(s);
    out.extend_from_slice(slice);
    out.push(0);
}

fn put_cstr_capped(out: &mut Vec<u8>, s: &[u8], max_len: usize) {
    let slice = until_nul(s);
    let take = slice.len().min(max_len);
    out.extend_from_slice(&slice[..take]);
    out.push(0);
}

struct Reader<'a> {
    kind: u16,
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(kind: u16, bytes: &'a [u8]) -> Self {
        Self { kind, bytes, at: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.at
    }

    fn done(&self) -> bool {
        self.at >= self.bytes.len()
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], MetaserverWireError> {
        let end = self
            .at
            .checked_add(n)
            .ok_or_else(|| bad(self.kind, "body length overflow"))?;
        let slice = self
            .bytes
            .get(self.at..end)
            .ok_or_else(|| bad(self.kind, "body truncated"))?;
        self.at = end;
        Ok(slice)
    }

    fn u16(&mut self) -> Result<u16, MetaserverWireError> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, MetaserverWireError> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn cstr(&mut self) -> Result<Vec<u8>, MetaserverWireError> {
        let rest = &self.bytes[self.at..];
        let end = rest
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| bad(self.kind, "unterminated string"))?;
        self.at += end + 1;
        Ok(rest[..end].to_vec())
    }

    fn cstr_or_empty(&mut self) -> Vec<u8> {
        let rest = &self.bytes[self.at..];
        if rest.is_empty() {
            return Vec::new();
        }
        match rest.iter().position(|&b| b == 0) {
            Some(end) => {
                self.at += end + 1;
                rest[..end].to_vec()
            }
            None => {
                self.at = self.bytes.len();
                rest.to_vec()
            }
        }
    }

    fn rest(&mut self) -> Vec<u8> {
        let r = self.bytes[self.at..].to_vec();
        self.at = self.bytes.len();
        r
    }
}
