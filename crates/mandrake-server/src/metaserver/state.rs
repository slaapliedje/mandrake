use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::ensure;
use mandrake_net::metaserver::wire::{
    BUDDY_LIST_SLOTS, BuddyEntry, GameAuxData, GameListEntry, GamePlayerTeamEntry,
    MetaserverPlayerData, OrderMember, PlayerAuxData, PlayerInfoReply, PlayerListEntry,
    PlayerScoreDatum, ROOM_TOKEN_LEN, RoomInfo, verb,
};
use mandrake_net::player_data::fixed;

use super::config::{FIRST_GUEST_USER_ID, MetaserverConfig, RoomConfig};
use super::transport::ClientOutbox;

pub(super) const SESSION_TTL: Duration = Duration::from_secs(3600);
pub(super) const MAX_SESSIONS_PER_USER: usize = 4;
pub(super) const MAX_TOTAL_SESSIONS: usize = 4096;
pub(super) const MAX_PENDING_GUEST_IDS: usize = 1024;

#[derive(Debug, Clone)]
pub(super) struct AccountState {
    pub(super) username: String,
    pub(super) password: String,
    pub(super) user_id: u32,
    pub(super) order_id: u16,
    pub(super) order_name: String,
    pub(super) caste: i16,
    pub(super) flags: u16,
    pub(super) city: String,
    pub(super) state: String,
    pub(super) country: String,
    pub(super) quote: String,
    pub(super) player_data: MetaserverPlayerData,
    pub(super) scores: [PlayerScoreDatum; 18],
}

#[derive(Debug, Clone)]
pub(super) struct SessionRecord {
    pub(super) user_id: u32,
    pub(super) username: String,
    pub(super) order_id: u16,
    pub(super) last_used_at: Instant,
}

#[derive(Clone)]
pub(super) struct RoomPlayer {
    pub(super) conn_id: u64,
    pub(super) user_id: u32,
    pub(super) username: String,
    pub(super) aux: PlayerAuxData,
    pub(super) raw_data: Vec<u8>,
    pub(super) deaf: bool,
    pub(super) outbox: Arc<ClientOutbox>,
}

pub(super) struct RoomGame {
    pub(super) game_id: u32,
    pub(super) host_user_id: u32,
    pub(super) host_conn_id: u64,
    pub(super) aux: GameAuxData,
    pub(super) raw_data: Vec<u8>,
    pub(super) time_limit_secs: i32,
    pub(super) started_at: Option<Instant>,
    pub(super) score_submitted: bool,
    pub(super) player_ids: Vec<u32>,
    pub(super) player_teams: Vec<GamePlayerTeamEntry>,
}

impl RoomGame {
    pub(super) fn live_aux(&self) -> GameAuxData {
        let mut aux = self.aux;
        if let Some(started) = self.started_at
            && self.time_limit_secs > 0
        {
            let elapsed = started.elapsed().as_secs() as i32;
            aux.seconds_remaining = (self.time_limit_secs - elapsed).max(0);
        }
        aux
    }
}

pub(super) struct RoomState {
    pub(super) config: RoomConfig,
    pub(super) bound_port: u16,
    pub(super) pending_seats: BTreeMap<u32, u64>,
    pub(super) players: BTreeMap<u32, RoomPlayer>,
    pub(super) games: BTreeMap<u32, RoomGame>,
}

impl RoomState {
    pub(super) fn occupied_seats(&self) -> usize {
        self.players.len() + self.pending_seats.len()
    }

    pub(super) fn non_deaf_outboxes(&self) -> Vec<Arc<ClientOutbox>> {
        self.players
            .values()
            .filter(|p| !p.deaf)
            .map(|p| p.outbox.clone())
            .collect()
    }
}

pub(super) struct RemovedRoomEffects {
    pub(super) recipients: Vec<Arc<ClientOutbox>>,
    pub(super) game_deletes: Vec<GameListEntry>,
    pub(super) player_delete: Option<PlayerListEntry>,
}

pub(super) struct MetaserverState {
    pub(super) config: MetaserverConfig,
    pub(super) accounts_by_id: BTreeMap<u32, AccountState>,
    pub(super) accounts_by_name: BTreeMap<String, u32>,
    pub(super) order_scores: BTreeMap<u16, [PlayerScoreDatum; 18]>,
    pub(super) buddies: BTreeMap<u32, [BuddyEntry; BUDDY_LIST_SLOTS]>,
    pub(super) sessions: BTreeMap<[u8; ROOM_TOKEN_LEN], SessionRecord>,
    pub(super) pending_guest_ids: VecDeque<u32>,
    pub(super) rooms: BTreeMap<i16, RoomState>,
    next_guest_id: u32,
    next_game_id: u32,
    next_conn_id: u64,
}

impl MetaserverState {
    pub(super) fn new(
        config: MetaserverConfig,
        bound_rooms: &[(RoomConfig, u16)],
    ) -> anyhow::Result<Self> {
        let mut accounts_by_id = BTreeMap::new();
        let mut accounts_by_name = BTreeMap::new();
        let mut order_scores = BTreeMap::new();
        let mut next_auto_id = 1u32;

        for acc in &config.accounts {
            if acc.user_id >= next_auto_id && acc.user_id < FIRST_GUEST_USER_ID {
                next_auto_id = acc.user_id + 1;
            }
        }

        for acc in &config.accounts {
            let key = acc.username.to_ascii_lowercase();
            ensure!(
                !accounts_by_name.contains_key(&key),
                "duplicate metaserver account username {:?}",
                acc.username
            );
            let user_id = if acc.user_id == 0 {
                let id = next_auto_id;
                next_auto_id += 1;
                id
            } else {
                acc.user_id
            };
            ensure!(
                !accounts_by_id.contains_key(&user_id),
                "duplicate metaserver account user_id {user_id}"
            );
            let mut pd = MetaserverPlayerData {
                caste_index: acc.caste as u8,
                name: acc.username.as_bytes().to_vec(),
                team_name: acc.order_name.as_bytes().to_vec(),
                ..MetaserverPlayerData::default()
            };
            if pd.name.len() > 31 {
                pd.name.truncate(31);
            }
            if pd.team_name.len() > 31 {
                pd.team_name.truncate(31);
            }
            if acc.order_id != 0 {
                order_scores
                    .entry(acc.order_id)
                    .or_insert([PlayerScoreDatum::default(); 18]);
            }
            accounts_by_name.insert(key, user_id);
            accounts_by_id.insert(
                user_id,
                AccountState {
                    username: acc.username.clone(),
                    password: acc.password.clone(),
                    user_id,
                    order_id: acc.order_id,
                    order_name: acc.order_name.clone(),
                    caste: acc.caste,
                    flags: acc.flags,
                    city: acc.city.clone(),
                    state: acc.state.clone(),
                    country: acc.country.clone(),
                    quote: acc.quote.clone(),
                    player_data: pd,
                    scores: [PlayerScoreDatum::default(); 18],
                },
            );
        }

        let mut rooms = BTreeMap::new();
        for (room_cfg, bound_port) in bound_rooms {
            ensure!(
                !rooms.contains_key(&room_cfg.room_id),
                "duplicate room_id {}",
                room_cfg.room_id
            );
            rooms.insert(
                room_cfg.room_id,
                RoomState {
                    config: room_cfg.clone(),
                    bound_port: *bound_port,
                    pending_seats: BTreeMap::new(),
                    players: BTreeMap::new(),
                    games: BTreeMap::new(),
                },
            );
        }

        Ok(Self {
            config,
            accounts_by_id,
            accounts_by_name,
            order_scores,
            buddies: BTreeMap::new(),
            sessions: BTreeMap::new(),
            pending_guest_ids: VecDeque::new(),
            rooms,
            next_guest_id: FIRST_GUEST_USER_ID + 1,
            next_game_id: 1,
            next_conn_id: 1,
        })
    }

    pub(super) fn alloc_guest_id(&mut self) -> u32 {
        let id = self.next_guest_id;
        self.next_guest_id = self
            .next_guest_id
            .wrapping_add(1)
            .max(FIRST_GUEST_USER_ID + 1);
        id
    }

    pub(super) fn push_pending_guest_id(&mut self, id: u32) {
        while self.pending_guest_ids.len() >= MAX_PENDING_GUEST_IDS {
            self.pending_guest_ids.pop_front();
        }
        self.pending_guest_ids.push_back(id);
    }

    pub(super) fn insert_session(
        &mut self,
        token: [u8; ROOM_TOKEN_LEN],
        user_id: u32,
        username: String,
        order_id: u16,
        now: Instant,
    ) {
        self.evict_expired_sessions(now);

        let mut user_tokens: Vec<([u8; ROOM_TOKEN_LEN], Instant)> = self
            .sessions
            .iter()
            .filter(|(_, rec)| rec.user_id == user_id)
            .map(|(&tok, rec)| (tok, rec.last_used_at))
            .collect();
        if user_tokens.len() >= MAX_SESSIONS_PER_USER {
            user_tokens.sort_by_key(|(_, ts)| *ts);
            let remove_count = user_tokens.len() + 1 - MAX_SESSIONS_PER_USER;
            for (tok, _) in user_tokens.into_iter().take(remove_count) {
                self.sessions.remove(&tok);
            }
        }

        if self.sessions.len() >= MAX_TOTAL_SESSIONS {
            let mut candidates: Vec<([u8; ROOM_TOKEN_LEN], bool, Instant)> = self
                .sessions
                .iter()
                .map(|(&tok, rec)| (tok, self.is_user_in_any_room(rec.user_id), rec.last_used_at))
                .collect();
            candidates.sort_by_key(|&(_, active, ts)| (active, ts));
            let remove_count = self.sessions.len() + 1 - MAX_TOTAL_SESSIONS;
            for (tok, _, _) in candidates.into_iter().take(remove_count) {
                self.sessions.remove(&tok);
            }
        }

        self.sessions.insert(
            token,
            SessionRecord {
                user_id,
                username,
                order_id,
                last_used_at: now,
            },
        );
    }

    pub(super) fn lookup_and_touch_session(
        &mut self,
        token: &[u8; ROOM_TOKEN_LEN],
        now: Instant,
    ) -> Option<SessionRecord> {
        let user_id = self.sessions.get(token)?.user_id;
        let active = self.is_user_in_any_room(user_id);
        let expired = self.sessions.get(token).is_some_and(|rec| {
            !active && now.saturating_duration_since(rec.last_used_at) >= SESSION_TTL
        });
        if expired {
            self.sessions.remove(token);
            return None;
        }
        let rec = self.sessions.get_mut(token)?;
        rec.last_used_at = now;
        Some(rec.clone())
    }

    fn evict_expired_sessions(&mut self, now: Instant) {
        let expired: Vec<[u8; ROOM_TOKEN_LEN]> = self
            .sessions
            .iter()
            .filter(|(_, rec)| {
                now.saturating_duration_since(rec.last_used_at) >= SESSION_TTL
                    && !self.is_user_in_any_room(rec.user_id)
            })
            .map(|(&tok, _)| tok)
            .collect();
        for tok in expired {
            self.sessions.remove(&tok);
        }
    }

    pub(super) fn alloc_conn_id(&mut self) -> u64 {
        let id = self.next_conn_id;
        self.next_conn_id = self.next_conn_id.wrapping_add(1).max(1);
        id
    }

    pub(super) fn alloc_game_id(&mut self) -> u32 {
        let id = self.next_game_id;
        self.next_game_id = self.next_game_id.wrapping_add(1).max(1);
        id
    }

    pub(super) fn room_list(&self) -> Vec<RoomInfo> {
        self.rooms
            .values()
            .map(|r| RoomInfo {
                room_id: r.config.room_id,
                player_count: r.occupied_seats().min(i16::MAX as usize) as i16,
                host_ip: self.config.advertised_host,
                port: r.bound_port,
                game_count: r.games.len().min(i16::MAX as usize) as i16,
                room_type: r.config.room_type,
                room_flags: r.config.flags,
                unused: [0; 4],
            })
            .collect()
    }

    pub(super) fn is_user_in_any_room(&self, user_id: u32) -> bool {
        self.rooms
            .values()
            .any(|r| r.players.contains_key(&user_id) || r.pending_seats.contains_key(&user_id))
    }

    pub(super) fn find_online_player(&self, user_id: u32) -> Option<(i16, &RoomPlayer)> {
        for (&room_id, room) in &self.rooms {
            if let Some(p) = room.players.get(&user_id) {
                return Some((room_id, p));
            }
        }
        None
    }

    pub(super) fn buddies_for(&self, user_id: u32) -> [BuddyEntry; BUDDY_LIST_SLOTS] {
        self.buddies
            .get(&user_id)
            .copied()
            .unwrap_or([BuddyEntry::default(); BUDDY_LIST_SLOTS])
    }

    pub(super) fn order_members_for(&self, order_id: u16) -> Vec<OrderMember> {
        if order_id == 0 {
            return Vec::new();
        }
        self.accounts_by_id
            .values()
            .filter(|a| a.order_id == order_id)
            .map(|a| OrderMember {
                player_id: a.user_id,
                flags: u32::from(a.flags),
            })
            .collect()
    }

    pub(super) fn canonical_aux_for_account(
        &self,
        acc: &AccountState,
        room_id: i32,
        raw_len: usize,
    ) -> PlayerAuxData {
        PlayerAuxData {
            verb: verb::ADD,
            flags: acc.flags,
            ranking: i32::from(acc.scores[0].points),
            player_id: acc.user_id,
            room_id,
            caste_icon: acc.caste as u16,
            player_data_length: raw_len as u16,
            order_id: acc.order_id,
            unused: 0,
        }
    }

    pub(super) fn build_player_info_reply(&self, target_id: u32) -> PlayerInfoReply {
        let mut reply = PlayerInfoReply {
            user_id: target_id,
            totals: [
                self.accounts_by_id.len() as u32,
                self.order_scores.len() as u32,
            ],
            ..PlayerInfoReply::default()
        };

        let online = self.find_online_player(target_id);
        let online_pd = online.and_then(|(_, p)| MetaserverPlayerData::read(&p.raw_data).ok());

        if let Some(acc) = self.accounts_by_id.get(&target_id) {
            let pd = online_pd.as_ref().unwrap_or(&acc.player_data);
            reply.order_id = u32::from(acc.order_id);
            reply.icon_index = u16::from(pd.icon_index);
            reply.caste_icon = acc.caste as u16;
            reply.colors = pd.colors;
            for i in 0..18 {
                reply.scores[i] = acc.scores[i];
            }
            if acc.order_id != 0
                && let Some(os) = self.order_scores.get(&acc.order_id)
            {
                for i in 0..18 {
                    reply.scores[18 + i] = os[i];
                }
            }
            let display_name = if pd.name.is_empty() {
                acc.username.as_bytes().to_vec()
            } else {
                pd.name.clone()
            };
            reply.strings = [
                display_name,
                pd.team_name.clone(),
                acc.order_name.as_bytes().to_vec(),
                acc.city.as_bytes().to_vec(),
                acc.state.as_bytes().to_vec(),
                acc.country.as_bytes().to_vec(),
                acc.quote.as_bytes().to_vec(),
            ];
        } else if let Some((_, p)) = online {
            reply.order_id = u32::from(p.aux.order_id);
            reply.caste_icon = p.aux.caste_icon;
            if let Some(pd) = online_pd {
                reply.icon_index = u16::from(pd.icon_index);
                reply.colors = pd.colors;
                let name = if pd.name.is_empty() {
                    p.username.as_bytes().to_vec()
                } else {
                    pd.name
                };
                reply.strings[0] = name;
                reply.strings[1] = pd.team_name;
            } else {
                reply.strings[0] = p.username.as_bytes().to_vec();
            }
        }

        reply.ranks[0].name = fixed(b"Overall");
        reply.ranks[0].values[0] = i32::from(reply.scores[0].points);
        reply.ranks[1].name = fixed(b"Ranked");
        reply.ranks[1].values[0] = i32::from(reply.scores[1].points);

        reply
    }

    pub(super) fn remove_player_from_room(
        &mut self,
        room_id: i16,
        user_id: u32,
        conn_id: u64,
    ) -> Option<RemovedRoomEffects> {
        let room = self.rooms.get_mut(&room_id)?;
        if room.pending_seats.get(&user_id) == Some(&conn_id) {
            room.pending_seats.remove(&user_id);
        }

        let existing = room.players.get(&user_id)?;
        if existing.conn_id != conn_id {
            return None;
        }
        let removed_player = room.players.remove(&user_id);

        let removed_game_ids: Vec<u32> = room
            .games
            .iter()
            .filter(|(_, g)| g.host_user_id == user_id && g.host_conn_id == conn_id)
            .map(|(&gid, _)| gid)
            .collect();
        let mut game_deletes = Vec::new();
        for gid in removed_game_ids {
            if let Some(mut g) = room.games.remove(&gid) {
                g.aux.verb = verb::DELETE as u8;
                g.aux.game_data_length = 0;
                game_deletes.push(GameListEntry {
                    aux: g.aux,
                    raw_data: Vec::new(),
                });
            }
        }

        let recipients = room.non_deaf_outboxes();
        let player_delete = removed_player.map(|mut p| {
            p.aux.verb = verb::DELETE;
            p.aux.player_data_length = 0;
            PlayerListEntry {
                aux: p.aux,
                raw_data: Vec::new(),
            }
        });

        Some(RemovedRoomEffects {
            recipients,
            game_deletes,
            player_delete,
        })
    }
}

pub(super) fn player_display_name(player: &RoomPlayer) -> String {
    if let Ok(pd) = MetaserverPlayerData::read(&player.raw_data)
        && !pd.name.is_empty()
    {
        return String::from_utf8_lossy(&pd.name).into_owned();
    }
    player.username.clone()
}

/// Builds a streamed film. The original game sends the recording header bare and each command in
/// a message of its own, so the server writes the tag header, packs the commands into blocks of
/// at most `MAX_BLOCK_BYTES` (the most the game reads at once) and ends the film with an empty
/// last block. Older Mandrake hosts sent the whole file, tag header and blocks included, and that
/// is kept as it came.
pub(super) struct RecordingAssembler {
    pub(super) game_id: u32,
    header_bytes: Vec<u8>,
    /// Finished blocks, or an older host's bytes as they came.
    command_bytes: Vec<u8>,
    /// The block being filled, and how many commands it holds.
    block: Vec<u8>,
    block_count: u16,
    max_bytes: usize,
    overflowed: bool,
}

const BLOCK_HEADER_SIZE: usize = 8;

impl RecordingAssembler {
    pub(super) fn new(game_id: u32, max_bytes: usize) -> Self {
        Self {
            game_id,
            header_bytes: Vec::new(),
            command_bytes: Vec::new(),
            block: Vec::new(),
            block_count: 0,
            max_bytes,
            overflowed: false,
        }
    }

    fn total_len(&self) -> usize {
        let open_block = if self.block.is_empty() {
            0
        } else {
            BLOCK_HEADER_SIZE + self.block.len()
        };
        self.header_bytes.len() + self.command_bytes.len() + open_block
    }

    /// A host that sends the tag header sends whole blocks too.
    fn sent_whole_file(&self) -> bool {
        self.header_bytes.get(36..40) == Some(b"reco")
            && self.header_bytes.get(60..64) == Some(b"mth2")
    }

    fn fits(&mut self, more: usize) -> bool {
        if self.overflowed {
            return false;
        }
        if self.total_len().saturating_add(more) > self.max_bytes {
            self.overflowed = true;
            self.header_bytes.clear();
            self.command_bytes.clear();
            self.block.clear();
            self.block_count = 0;
            return false;
        }
        true
    }

    pub(super) fn push_header(&mut self, chunk: &[u8]) {
        if self.fits(chunk.len()) {
            self.header_bytes.extend_from_slice(chunk);
        }
    }

    pub(super) fn push_command(&mut self, chunk: &[u8]) {
        if self.sent_whole_file() {
            if self.fits(chunk.len()) {
                self.command_bytes.extend_from_slice(chunk);
            }
            return;
        }
        if chunk.is_empty() || chunk.len() > mandrake_rec::writer::MAX_BLOCK_BYTES {
            return;
        }
        if self.block.len() + chunk.len() > mandrake_rec::writer::MAX_BLOCK_BYTES {
            self.end_block();
        }
        let more = chunk.len()
            + if self.block.is_empty() {
                BLOCK_HEADER_SIZE
            } else {
                0
            };
        if !self.fits(more) {
            return;
        }
        self.block.extend_from_slice(chunk);
        self.block_count += 1;
    }

    fn end_block(&mut self) {
        if self.block.is_empty() {
            return;
        }
        self.command_bytes.extend_from_slice(&0u32.to_be_bytes());
        self.command_bytes
            .extend_from_slice(&(self.block.len() as u16).to_be_bytes());
        self.command_bytes
            .extend_from_slice(&self.block_count.to_be_bytes());
        self.command_bytes.append(&mut self.block);
        self.block_count = 0;
    }

    fn into_film(mut self, final_tick: u32) -> Option<Vec<u8>> {
        self.end_block();
        if self.overflowed || (self.header_bytes.is_empty() && self.command_bytes.is_empty()) {
            return None;
        }
        let whole = self.sent_whole_file();
        let mut out = Vec::with_capacity(
            mandrake_rec::writer::TAG_HEADER_SIZE
                + self.header_bytes.len()
                + self.command_bytes.len()
                + BLOCK_HEADER_SIZE,
        );
        if !whole {
            let name = format!("Game {}", self.game_id);
            out.extend_from_slice(&mandrake_rec::writer::tag_header(
                name.as_bytes(),
                mandrake_rec::writer::RECORDING_GROUP,
                mandrake_common::FourCC(*b"film"),
                mandrake_rec::writer::RECORDING_VERSION,
            ));
        }
        out.extend_from_slice(&self.header_bytes);
        out.extend_from_slice(&self.command_bytes);
        if !whole {
            out.extend_from_slice(&1u32.to_be_bytes());
            out.extend_from_slice(&[0; 4]);
        }

        let data_offset = mandrake_rec::header::data_offset(&out);
        if final_tick > 0
            && out.len() >= data_offset + mandrake_rec::writer::HEADER_SIZE
            && out.get(36..40) == Some(b"reco")
            && out[data_offset + 8..data_offset + 12] == [0, 0, 0, 0]
        {
            out[data_offset + 8..data_offset + 12].copy_from_slice(&final_tick.to_be_bytes());
        }
        Some(out)
    }

    pub(super) fn finish_and_write(
        self,
        dir: &Path,
        final_tick: u32,
    ) -> io::Result<Option<PathBuf>> {
        let game_id = self.game_id;
        let Some(assembled) = self.into_film(final_tick) else {
            return Ok(None);
        };
        std::fs::create_dir_all(dir)?;

        let filename = sanitize_recording_filename(game_id, final_tick);
        let path = dir.join(filename);
        std::fs::write(&path, &assembled)?;
        Ok(Some(path))
    }
}

pub fn sanitize_recording_filename(game_id: u32, final_tick: u32) -> String {
    format!("game_{game_id}_{final_tick}.m2rec")
}

#[cfg(test)]
mod tests {
    use mandrake_rec::writer::{
        BlockSizes, NewGameData, RECORDING_GROUP, RECORDING_VERSION, SoloNewGame, film_file,
        recording_header, sync_command,
    };
    use mandrake_rec::{CommandPacket, CommandType, Recording};

    use super::*;

    fn bare_header() -> Vec<u8> {
        let game = NewGameData::solo(&SoloNewGame {
            mesh: mandrake_common::FourCC(*b"02wi"),
            difficulty: 2,
            seed: 0x1234_5678,
            options: 0,
            plugins: Vec::new(),
        });
        recording_header(0, &game, 0, BlockSizes::default(), false).to_vec()
    }

    fn sync_at(tick: u32) -> Vec<u8> {
        CommandPacket {
            tick,
            player_index: 0,
            command_type: CommandType::Sync,
            payload: sync_command(0x1111, tick),
            raw_payload: Vec::new(),
        }
        .to_bytes()
    }

    #[test]
    fn film_streamed_as_the_original_game_does_gets_a_tag_header_and_blocks() {
        let header = bare_header();
        let commands = [sync_at(30), sync_at(60)];
        let mut rec = RecordingAssembler::new(7, 1 << 20);
        let (a, b) = header.split_at(1024);
        rec.push_header(a);
        rec.push_header(b);
        for c in &commands {
            rec.push_command(c);
        }
        let film = rec.into_film(90).unwrap();

        let mut expected = Vec::new();
        expected.extend_from_slice(&header);
        expected[8..12].copy_from_slice(&90u32.to_be_bytes());
        expected.extend_from_slice(&[0, 0, 0, 0]);
        expected.extend_from_slice(&((commands[0].len() + commands[1].len()) as u16).to_be_bytes());
        expected.extend_from_slice(&[0, 2]);
        for c in &commands {
            expected.extend_from_slice(c);
        }
        expected.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 0]);
        assert_eq!(film[mandrake_rec::writer::TAG_HEADER_SIZE..], expected[..]);
        assert_eq!(&film[4..10], b"Game 7");
        assert_eq!(film.get(36..40), Some(&RECORDING_GROUP.0[..]));
        assert_eq!(
            u16::from_be_bytes([film[0x38], film[0x39]]),
            RECORDING_VERSION
        );

        let parsed = Recording::from_bytes(&film).expect("the film parses");
        assert_eq!(parsed.header.end_tick, 90);
        assert_eq!(parsed.total_command_count(), 2);
    }

    #[test]
    fn commands_fill_blocks_up_to_the_most_the_game_reads() {
        let header = bare_header();
        let commands: Vec<Vec<u8>> = (1..=300).map(|t| sync_at(t * 30)).collect();
        let mut rec = RecordingAssembler::new(7, 1 << 20);
        rec.push_header(&header);
        for c in &commands {
            rec.push_command(c);
        }
        let film = rec.into_film(9000).unwrap();

        let mut at = mandrake_rec::writer::TAG_HEADER_SIZE + header.len();
        let mut sizes = Vec::new();
        let mut counted = 0;
        loop {
            let flags = u32::from_be_bytes(film[at..at + 4].try_into().unwrap());
            let size = u16::from_be_bytes([film[at + 4], film[at + 5]]) as usize;
            let count = u16::from_be_bytes([film[at + 6], film[at + 7]]) as usize;
            at += BLOCK_HEADER_SIZE + size;
            if flags & 1 != 0 {
                assert_eq!((size, count), (0, 0));
                break;
            }
            sizes.push(size);
            counted += count;
        }
        assert_eq!(at, film.len());
        assert_eq!(counted, commands.len());
        assert!(sizes.len() > 1);
        assert!(
            sizes
                .iter()
                .all(|&s| s <= mandrake_rec::writer::MAX_BLOCK_BYTES)
        );
        // Every block but the last is full: the next command would not have fitted.
        let each = commands[0].len();
        assert!(
            sizes[..sizes.len() - 1]
                .iter()
                .all(|&s| s + each > mandrake_rec::writer::MAX_BLOCK_BYTES)
        );
        let parsed = Recording::from_bytes(&film).expect("the film parses");
        assert_eq!(parsed.total_command_count(), commands.len());
        assert_eq!(parsed.header.end_tick, 9000);
    }

    #[test]
    fn film_from_an_older_mandrake_host_is_kept_as_it_came() {
        let mut body = bare_header();
        let command = sync_at(30);
        body.extend_from_slice(&[0, 0, 0, 1]);
        body.extend_from_slice(&(command.len() as u16).to_be_bytes());
        body.extend_from_slice(&[0, 1]);
        body.extend_from_slice(&command);
        let whole = film_file(b"Old Host", mandrake_common::FourCC(*b"film"), &body);

        let mut rec = RecordingAssembler::new(7, 1 << 20);
        let split = mandrake_rec::writer::TAG_HEADER_SIZE + mandrake_rec::writer::HEADER_SIZE;
        rec.push_header(&whole[..split]);
        let (a, b) = whole[split..].split_at(5);
        rec.push_command(a);
        rec.push_command(b);
        let film = rec.into_film(90).unwrap();

        let mut expected = whole.clone();
        expected[split - mandrake_rec::writer::HEADER_SIZE + 8..][..4]
            .copy_from_slice(&90u32.to_be_bytes());
        assert_eq!(film, expected);
        assert_eq!(
            Recording::from_bytes(&film).unwrap().total_command_count(),
            1
        );
    }

    #[test]
    fn oversized_stream_is_dropped() {
        let mut rec = RecordingAssembler::new(7, 3000);
        rec.push_header(&bare_header());
        rec.push_command(&sync_at(30));
        rec.push_command(&[0; 400]);
        assert!(rec.into_film(90).is_none());
    }

    #[test]
    fn sanitize_filename_has_no_path_separators() {
        let name = sanitize_recording_filename(42, 1800);
        assert_eq!(name, "game_42_1800.m2rec");
        assert!(!name.contains('/'));
        assert!(!name.contains('\\'));
        assert!(!name.contains(".."));
    }

    #[test]
    fn sessions_and_pending_guest_ids_are_bounded() {
        let cfg = MetaserverConfig::default();
        let bound = vec![(cfg.rooms[0].clone(), 6335)];
        let mut st = MetaserverState::new(cfg, &bound).unwrap();
        let start = Instant::now();

        for i in 0..(MAX_SESSIONS_PER_USER + 3) {
            let mut tok = [0u8; ROOM_TOKEN_LEN];
            tok[0] = (i + 1) as u8;
            st.insert_session(
                tok,
                101,
                "Alric".to_string(),
                0,
                start + Duration::from_secs(i as u64),
            );
        }
        assert_eq!(st.sessions.len(), MAX_SESSIONS_PER_USER);

        let mut old_tok = [0u8; ROOM_TOKEN_LEN];
        old_tok[0] = 1;
        assert!(!st.sessions.contains_key(&old_tok));

        let expired_time = start + SESSION_TTL + Duration::from_secs(100);
        let mut newest = [0u8; ROOM_TOKEN_LEN];
        newest[0] = (MAX_SESSIONS_PER_USER + 3) as u8;
        assert!(st.lookup_and_touch_session(&newest, expired_time).is_none());

        for i in 0..(MAX_PENDING_GUEST_IDS + 50) {
            st.push_pending_guest_id(FIRST_GUEST_USER_ID + 1 + i as u32);
        }
        assert_eq!(st.pending_guest_ids.len(), MAX_PENDING_GUEST_IDS);
    }
}
