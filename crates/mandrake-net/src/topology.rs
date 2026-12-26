use std::collections::{BTreeMap, BTreeSet};

use crate::endpoint::Event;
use crate::player_data::{Appearance, JoinRequest, PlayerData, fixed};
use crate::wire::{Body, Chat, Message, TO_HOST};

pub const JOIN_ANSWER_TIMEOUT_MS: u64 = 5000;
pub const TFL_JOIN_ANSWER_TIMEOUT_MS: u64 = 15_000;
pub const NEW_PLAYER_IS_YOU: u16 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Player {
    pub id: u16,
    pub name: Vec<u8>,
    pub data: PlayerData,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinState {
    Waiting { deadline_ms: u64 },
    Joined { id: u8 },
    Failed,
}

#[derive(Debug, Clone)]
pub struct Topology {
    state: JoinState,
    request: JoinRequest,
    players: BTreeMap<u16, Player>,
    order: Vec<u16>,
    messages: Vec<Vec<u8>>,
}

pub const MAX_INTERNAL_MESSAGE: u32 = 10;

pub fn denial_code(error: &[u8]) -> Option<u32> {
    let text = std::str::from_utf8(crate::player_data::until_nul(error)).ok()?;
    let digits = text.trim_start().strip_prefix("error=")?;
    let end = digits
        .char_indices()
        .find(|&(i, c)| !(c.is_ascii_digit() || (i == 0 && (c == '-' || c == '+'))))
        .map_or(digits.len(), |(i, _)| i);
    digits[..end].parse::<i64>().ok().map(|n| n as u32)
}

fn internal_message(messages: &[Vec<u8>], n: u32) -> Option<&[u8]> {
    messages
        .get(n as usize)
        .map(Vec::as_slice)
        .filter(|m| !m.is_empty())
}

impl Topology {
    pub fn new(request: JoinRequest, now_ms: u64) -> (Topology, Message) {
        Topology::new_waiting(request, now_ms, JOIN_ANSWER_TIMEOUT_MS)
    }

    pub fn new_waiting(request: JoinRequest, now_ms: u64, wait_ms: u64) -> (Topology, Message) {
        let message = Message::new(TO_HOST, 0, request.to_body());
        let t = Topology {
            state: JoinState::Waiting {
                deadline_ms: now_ms + wait_ms,
            },
            request,
            players: BTreeMap::new(),
            order: Vec::new(),
            messages: Vec::new(),
        };
        (t, message)
    }

    pub fn state(&self) -> JoinState {
        self.state
    }

    pub fn set_join_answer_timeout(&mut self, deadline_ms: u64) {
        if let JoinState::Waiting {
            deadline_ms: current,
        } = &mut self.state
        {
            *current = deadline_ms;
        }
    }

    pub fn set_internal_messages(&mut self, messages: Vec<Vec<u8>>) {
        self.messages = messages;
    }

    pub fn local_id(&self) -> Option<u8> {
        match self.state {
            JoinState::Joined { id } => Some(id),
            _ => None,
        }
    }

    pub fn players(&self) -> impl Iterator<Item = &Player> {
        self.players.values()
    }

    pub fn list_order(&self) -> &[u16] {
        &self.order
    }

    pub fn sort_for_game(&mut self) {
        let mut records: Vec<PlayerData> = self
            .order
            .iter()
            .filter_map(|id| self.players.get(id))
            .map(|p| {
                let mut r = p.data.clone();
                r.net_id = i32::from(p.id);
                r
            })
            .collect();
        crate::player_data::sort_players(&mut records);
        self.order = records.iter().map(|r| r.net_id as u16).collect();
    }

    pub(crate) fn lower_ready(&mut self, ids: &[u16]) {
        for id in ids {
            if let Some(p) = self.players.get_mut(id) {
                p.data.ready = 0;
            }
        }
    }

    pub fn local_record(&self) -> &PlayerData {
        &self.request.player
    }

    pub fn handle(&mut self, message: &Message, events: &mut Vec<Event>) -> bool {
        match &message.body {
            Body::NewPlayer {
                id,
                flags,
                name,
                player_data,
            } => {
                let Ok(data) = PlayerData::read(player_data) else {
                    events.push(Event::Malformed(message.body.kind()));
                    return true;
                };
                let Some(net_id) = u8::try_from(*id).ok().filter(|&n| n <= MAX_NET_ID) else {
                    events.push(Event::Malformed(message.body.kind()));
                    return true;
                };
                if flags & NEW_PLAYER_IS_YOU != 0
                    && let JoinState::Waiting { .. } = self.state
                {
                    self.state = JoinState::Joined { id: net_id };
                    events.push(Event::Joined { id: net_id });
                }
                let player = Player {
                    id: *id,
                    name: name.clone(),
                    data,
                };
                let new = self.players.insert(*id, player.clone()).is_none();
                if new {
                    self.order.push(*id);
                }
                events.push(Event::Player { player, new });
                true
            }
            Body::JoinDenied { .. } if !matches!(self.state, JoinState::Waiting { .. }) => {
                events.push(Event::Ignored(message.body.kind()));
                true
            }
            Body::JoinDenied { reason, error } => {
                self.state = JoinState::Failed;
                let code = error.as_deref().and_then(denial_code);
                let reason = code
                    .filter(|&n| n <= MAX_INTERNAL_MESSAGE)
                    .and_then(|n| internal_message(&self.messages, n))
                    .map_or_else(|| reason.clone(), <[u8]>::to_vec);
                events.push(Event::Denied { reason });
                true
            }
            Body::PlayerDeleted { id } => {
                if self.players.remove(id).is_some() {
                    self.order.retain(|o| o != id);
                    events.push(Event::PlayerLeft { id: *id });
                }
                true
            }
            Body::JoinRequest { .. }
            | Body::PlayerDataChanged { .. }
            | Body::GameDataChanged(_)
            | Body::GameData(_)
            | Body::ConnectionClosed(_) => true,
            _ => false,
        }
    }

    pub fn poll(&mut self, now_ms: u64, events: &mut Vec<Event>) {
        if let JoinState::Waiting { deadline_ms } = self.state
            && now_ms >= deadline_ms
        {
            self.state = JoinState::Failed;
            events.push(Event::JoinTimedOut);
        }
    }

    pub fn lost(&mut self) {
        self.state = JoinState::Failed;
    }

    pub fn change_local(&mut self, change: impl FnOnce(&mut PlayerData)) -> Option<Message> {
        let id = self.local_id()?;
        if let Some(listed) = self.players.get(&u16::from(id)) {
            self.request.player = listed.data.clone();
        }
        let p = &mut self.request.player;
        p.net_id = i32::from(id);
        change(p);
        Some(Message::new(
            TO_HOST,
            id,
            Body::PlayerDataChanged {
                id: u16::from(id),
                player_data: p.to_bytes().to_vec(),
            },
        ))
    }

    pub fn record_message(&self, record: &PlayerData) -> Option<Message> {
        let id = self.local_id()?;
        Some(Message::new(
            TO_HOST,
            id,
            Body::PlayerDataChanged {
                id: record.net_id as u16,
                player_data: record.to_bytes().to_vec(),
            },
        ))
    }
}

pub const HOST_NET_ID: u8 = 0;
pub const NET_LAYER_SENDER: u8 = TO_HOST;
pub const MAX_NET_ID: u8 = 0x7f;
const RECORD_SIZE: usize = 0x7c;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Denial {
    Malformed,
    PasswordMissing,
    PasswordWrong,
    RecordSize,
    Version,
    Full,
    NotOnMetaserver,
    MetaserverOnly,
    Midgame(Vec<u8>),
}

impl Denial {
    pub fn body(&self) -> Body {
        self.body_with(&[])
    }

    pub fn code(&self) -> Option<u32> {
        match self {
            Denial::PasswordMissing => Some(9),
            Denial::PasswordWrong => Some(10),
            _ => None,
        }
    }

    pub fn body_with(&self, messages: &[Vec<u8>]) -> Body {
        let code = self.code();
        let reason: &[u8] = match self {
            Denial::Malformed | Denial::RecordSize => b"The join request could not be read.",
            Denial::PasswordMissing => b"This game requires a password.",
            Denial::PasswordWrong => b"The password is incorrect.",
            Denial::Version => b"Game versions don't match.",
            Denial::Full => b"The game is full.",
            Denial::NotOnMetaserver => b"Game is not hosted on a metaserver.",
            Denial::MetaserverOnly => b"Game only accepting players via metaserver",
            Denial::Midgame(reason) => reason,
        };
        let reason = code
            .and_then(|n| internal_message(messages, n))
            .unwrap_or(reason);
        Body::JoinDenied {
            reason: reason.to_vec(),
            error: code.map(|c| format!("error={c}").into_bytes()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostPlayer {
    pub id: u8,
    pub joined: Option<Player>,
}

const MAX_PENDING_UNJOINED: usize = 8;

/// Who a player is shown as while the game is anonymous.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alias {
    pub name: Vec<u8>,
    pub team_name: Vec<u8>,
    pub colors: [u16; 8],
    /// Distinct for each alias: clients order the players by caste, and with equal castes by join
    /// order, which would tell who is who.
    pub caste: i16,
    pub coat_of_arms: u16,
}

/// A player's own name and appearance, kept while they are shown as an alias.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RealIdentity {
    name: Vec<u8>,
    appearance: Appearance,
}

#[derive(Debug, Clone)]
pub struct HostTopology {
    players: BTreeMap<u8, HostPlayer>,
    bots: BTreeSet<u8>,
    next_id: u8,
    max_players: usize,
    bot_evict_cap: Option<usize>,
    password: Vec<u8>,
    accepting: bool,
    on_metaserver: bool,
    /// Some while anonymous: everyone, the player too, gets the alias in place of the record, so
    /// that all sort the players alike. The host's own records are the aliases as well.
    aliases: Option<Vec<Alias>>,
    dealt: BTreeMap<u8, usize>,
    /// Aliases of players who left, kept from newcomers until the next deal: units of a player
    /// who dropped out of a game stay under their alias.
    spent: BTreeSet<usize>,
    real: BTreeMap<u8, RealIdentity>,
}

pub type Outgoing = (u8, Message);

impl HostTopology {
    pub fn new(max_players: usize, password: Vec<u8>) -> HostTopology {
        Self::new_with_metaserver(max_players, password, false)
    }

    pub fn new_with_metaserver(
        max_players: usize,
        password: Vec<u8>,
        on_metaserver: bool,
    ) -> HostTopology {
        let mut t = HostTopology {
            players: BTreeMap::new(),
            bots: BTreeSet::new(),
            next_id: 1,
            max_players: max_players.clamp(1, crate::game_description::MAX_PLAYERS),
            bot_evict_cap: None,
            password,
            accepting: true,
            on_metaserver,
            aliases: None,
            dealt: BTreeMap::new(),
            spent: BTreeSet::new(),
            real: BTreeMap::new(),
        };
        t.players.insert(
            HOST_NET_ID,
            HostPlayer {
                id: HOST_NET_ID,
                joined: None,
            },
        );
        t
    }

    pub fn on_metaserver(&self) -> bool {
        self.on_metaserver
    }

    pub fn set_accepting(&mut self, accepting: bool) {
        self.accepting = accepting;
    }

    pub fn accepting(&self) -> bool {
        self.accepting
    }

    pub fn max_players(&self) -> usize {
        self.max_players
    }

    pub fn set_max_players(&mut self, max_players: usize) {
        self.max_players = max_players.clamp(1, crate::game_description::MAX_PLAYERS);
    }

    pub fn set_bot_evict_cap(&mut self, cap: Option<usize>) {
        self.bot_evict_cap = cap.map(|c| c.clamp(1, crate::game_description::MAX_PLAYERS));
    }

    pub fn bot_evict_cap(&self) -> Option<usize> {
        self.bot_evict_cap
    }

    pub fn bot_limit(&self) -> usize {
        self.bot_evict_cap
            .unwrap_or(self.max_players)
            .min(self.max_players)
    }

    pub fn effective_limit(&self) -> usize {
        if self.bots.is_empty() {
            self.max_players
        } else {
            self.bot_limit()
        }
    }

    pub fn is_bot(&self, id: u8) -> bool {
        self.bots.contains(&id)
    }

    pub fn bot_ids(&self) -> Vec<u8> {
        self.bots
            .iter()
            .copied()
            .filter(|&id| self.player(id).is_some())
            .collect()
    }

    pub fn non_bot_joined_count(&self) -> usize {
        self.players
            .iter()
            .filter(|(id, p)| {
                **id == HOST_NET_ID || (p.joined.is_some() && !self.bots.contains(id))
            })
            .count()
    }

    pub fn active_seat_count(&self) -> usize {
        self.non_bot_joined_count() + self.bots.len()
    }

    fn pending_unjoined_count(&self) -> usize {
        self.players
            .iter()
            .filter(|(id, p)| **id != HOST_NET_ID && p.joined.is_none() && !self.bots.contains(id))
            .count()
    }

    pub fn password(&self) -> &[u8] {
        &self.password
    }

    pub fn joined(&self) -> impl Iterator<Item = &Player> {
        self.players.values().filter_map(|p| p.joined.as_ref())
    }

    pub fn set_password(&mut self, password: Vec<u8>) {
        self.password = password;
    }

    pub fn anonymous(&self) -> bool {
        self.aliases.is_some()
    }

    /// A player's own name while they are shown as an alias, else their name.
    pub fn real_name(&self, id: u8) -> Option<&[u8]> {
        match self.real.get(&id) {
            Some(real) => Some(crate::player_data::until_nul(&real.appearance.name)),
            None => self
                .player(id)
                .map(|p| crate::player_data::until_nul(&p.data.appearance.name)),
        }
    }

    /// Shows everyone as an alias, dealt again in join order, or with None as themselves. What
    /// comes back tells every player about every other.
    pub fn set_aliases(&mut self, aliases: Option<Vec<Alias>>) -> Vec<Outgoing> {
        let aliases = aliases.filter(|a| !a.is_empty());
        let ids: Vec<u8> = self
            .joined_ids()
            .into_iter()
            .filter(|&id| id != HOST_NET_ID)
            .collect();
        for &id in &ids {
            self.unmask(id);
        }
        self.dealt.clear();
        self.spent.clear();
        self.aliases = aliases;
        for &id in &ids {
            self.mask(id);
        }
        let mut out = Vec::new();
        for &about in &ids {
            for to in self.joined_ids() {
                out.push(self.new_player(to, about));
            }
        }
        out
    }

    /// Puts the player's own identity back in their record.
    fn unmask(&mut self, id: u8) {
        let Some(real) = self.real.remove(&id) else {
            return;
        };
        if let Some(p) = self.players.get_mut(&id).and_then(|p| p.joined.as_mut()) {
            p.name = real.name;
            p.data.appearance = real.appearance;
        }
    }

    /// Deals the player the first alias nobody has, keeping their own identity.
    fn mask(&mut self, id: u8) {
        let Some(aliases) = &self.aliases else {
            return;
        };
        if self.bots.contains(&id) {
            return; // a bot is nobody's secret, and players should see it is a bot
        }
        let Some(p) = self.players.get_mut(&id).and_then(|p| p.joined.as_mut()) else {
            return;
        };
        let i = (0..)
            .find(|i| !self.spent.contains(i) && !self.dealt.values().any(|d| d == i))
            .unwrap_or(0);
        self.dealt.insert(id, i);
        self.real.insert(
            id,
            RealIdentity {
                name: p.name.clone(),
                appearance: p.data.appearance.clone(),
            },
        );
        disguise(
            &aliases[i % aliases.len()],
            i / aliases.len(),
            &mut p.name,
            &mut p.data,
        );
    }

    /// The alias again, over a record the player sent: what they change is the rest of it.
    fn remask(&self, id: u8, data: &mut PlayerData) {
        if let (Some(aliases), Some(&i)) = (&self.aliases, self.dealt.get(&id)) {
            let mut name = Vec::new();
            disguise(
                &aliases[i % aliases.len()],
                i / aliases.len(),
                &mut name,
                data,
            );
        }
    }

    /// Lobby chat goes out under the player's alias.
    pub fn disguise_chat(&self, from: u8, chat: &mut Chat) {
        if let (Some(aliases), Some(&i)) = (&self.aliases, self.dealt.get(&from)) {
            let a = &aliases[i % aliases.len()];
            chat.name = fixed(&alias_name(a, i / aliases.len()));
            chat.words[..3].copy_from_slice(&a.colors[..3]);
        }
    }

    pub fn joined_ids(&self) -> Vec<u8> {
        self.joined().map(|p| p.id as u8).collect()
    }

    pub fn player(&self, id: u8) -> Option<&Player> {
        self.players.get(&id)?.joined.as_ref()
    }

    pub fn has(&self, id: u8) -> bool {
        self.players.contains_key(&id)
    }

    pub fn accept(&mut self) -> Option<u8> {
        if !self.accepting {
            return None;
        }
        if self.bots.is_empty() {
            if self.players.len() + 1 > self.max_players {
                return None;
            }
        } else if self.non_bot_joined_count() + 1 > self.effective_limit()
            || self.pending_unjoined_count() >= MAX_PENDING_UNJOINED
        {
            return None;
        }
        let id = self.next_id()?;
        self.players.insert(id, HostPlayer { id, joined: None });
        Some(id)
    }

    pub(crate) fn accept_bot(&mut self) -> Option<u8> {
        if self.active_seat_count() + 1 > self.bot_limit() {
            return None;
        }
        let id = self.next_id()?;
        self.players.insert(id, HostPlayer { id, joined: None });
        self.bots.insert(id);
        Some(id)
    }

    fn next_id(&mut self) -> Option<u8> {
        for _ in 0..MAX_NET_ID {
            let id = self.next_id;
            self.next_id = if id >= MAX_NET_ID { 1 } else { id + 1 };
            if !self.players.contains_key(&id) {
                return Some(id);
            }
        }
        None
    }

    pub fn join_request(&mut self, id: u8, body: &Body) -> Result<Vec<Outgoing>, Denial> {
        self.join_request_with(id, body, |_| Ok(()))
    }

    pub(crate) fn validate_join_request(
        &self,
        id: u8,
        body: &Body,
        check: impl FnOnce(&PlayerData) -> Result<(), Denial>,
    ) -> Result<(Vec<u8>, PlayerData), Denial> {
        let deny = Err;
        if !self.players.contains_key(&id) {
            return deny(Denial::Malformed);
        }
        let Body::JoinRequest {
            name,
            password,
            player_data,
        } = body
        else {
            return deny(Denial::Malformed);
        };
        if !self.password.is_empty() && *password != self.password {
            return deny(if password.is_empty() {
                Denial::PasswordMissing
            } else {
                Denial::PasswordWrong
            });
        }
        if player_data.len() != RECORD_SIZE {
            return deny(Denial::RecordSize);
        }
        let Ok(data) = PlayerData::read(player_data) else {
            return deny(Denial::RecordSize);
        };
        if self.on_metaserver {
            if data.metaserver == 0 {
                return deny(Denial::MetaserverOnly);
            }
        } else if data.metaserver != 0 {
            return deny(Denial::NotOnMetaserver);
        }
        check(&data)?;
        let mut name = name.clone();
        name.truncate(0x1f);
        Ok((name, data))
    }

    pub(crate) fn commit_join(&mut self, id: u8, name: Vec<u8>, data: PlayerData) -> Vec<Outgoing> {
        self.players.get_mut(&id).unwrap().joined = Some(Player {
            id: u16::from(id),
            name,
            data,
        });
        self.mask(id);
        let mut out = Vec::new();
        for other in self.joined_ids() {
            out.push(self.new_player(id, other));
            out.push(self.new_player(other, id));
        }
        out
    }

    pub fn join_request_with(
        &mut self,
        id: u8,
        body: &Body,
        check: impl FnOnce(&PlayerData) -> Result<(), Denial>,
    ) -> Result<Vec<Outgoing>, Denial> {
        let (name, data) = self.validate_join_request(id, body, check)?;
        let mut out = Vec::new();
        let is_new_human = id != HOST_NET_ID
            && !self.bots.contains(&id)
            && self.players.get(&id).is_some_and(|p| p.joined.is_none());
        if is_new_human && self.active_seat_count() + 1 > self.effective_limit() {
            if let Some(&evicted) = self.bots.iter().next_back() {
                let (_, removed) = self.remove(evicted);
                out.extend(removed);
            } else {
                return Err(Denial::Full);
            }
        }
        out.extend(self.commit_join(id, name, data));
        Ok(out)
    }

    fn new_player(&self, to: u8, about: u8) -> Outgoing {
        let p = self.player(about).expect("a joined player");
        (
            to,
            Message::new(
                to,
                NET_LAYER_SENDER,
                Body::NewPlayer {
                    id: p.id,
                    flags: if to == about { NEW_PLAYER_IS_YOU } else { 0 },
                    name: p.name.clone(),
                    player_data: p.data.to_bytes().to_vec(),
                },
            ),
        )
    }

    pub fn player_changed(&mut self, id: u8, player_data: &[u8]) -> Option<Vec<Outgoing>> {
        let mut data = PlayerData::read(player_data).ok()?;
        if self.bots.contains(&id) {
            data.ready = 1;
            let bot_team = data.team >= 0
                && u8::try_from(data.team)
                    .is_ok_and(|t| self.bots.contains(&t) && self.player(t).is_some());
            if !bot_team {
                data.team = crate::player_data::NONE;
            }
            data.team_locked = 1;
            data.field_22 = crate::ours::BOT_MARK;
        } else if data.team >= 0 && u8::try_from(data.team).is_ok_and(|t| self.bots.contains(&t)) {
            return None;
        } else {
            self.remask(id, &mut data);
        }
        self.players.get_mut(&id)?.joined.as_mut()?.data = data;
        Some(
            self.joined_ids()
                .into_iter()
                .map(|to| self.new_player(to, id))
                .collect(),
        )
    }

    pub fn team_ended(&mut self, by: u8, id: u8, player_data: &[u8]) -> Option<Vec<Outgoing>> {
        const NO_TEAM: i32 = -1;
        if self.bots.contains(&by) || self.bots.contains(&id) {
            return None;
        }
        let sent = PlayerData::read(player_data).ok()?;
        self.player(by)?;
        let data = &mut self.players.get_mut(&id)?.joined.as_mut()?.data;
        let theirs = data.team == i32::from(by) || data.team == NO_TEAM;
        if id == HOST_NET_ID || id == by || sent.team != NO_TEAM || !theirs {
            return None;
        }
        data.team = NO_TEAM;
        data.team_locked = sent.team_locked;
        Some(
            self.joined_ids()
                .into_iter()
                .map(|to| self.new_player(to, id))
                .collect(),
        )
    }

    pub fn remove(&mut self, id: u8) -> (Option<Player>, Vec<Outgoing>) {
        self.bots.remove(&id);
        if let Some(i) = self.dealt.remove(&id) {
            self.spent.insert(i);
        }
        self.real.remove(&id);
        let Some(p) = self.players.remove(&id) else {
            return (None, Vec::new());
        };
        let Some(player) = p.joined else {
            return (None, Vec::new());
        };
        let out = self
            .joined_ids()
            .into_iter()
            .map(|to| {
                (
                    to,
                    Message::new(
                        to,
                        NET_LAYER_SENDER,
                        Body::PlayerDeleted { id: u16::from(id) },
                    ),
                )
            })
            .collect();
        (Some(player), out)
    }
}

/// The alias's name, numbered after the first time round the list.
fn alias_name(a: &Alias, lap: usize) -> Vec<u8> {
    let mut name = a.name.clone();
    if lap > 0 {
        name.extend_from_slice(format!(" {}", lap + 1).as_bytes());
    }
    name.truncate(0x1f);
    name
}

fn disguise(a: &Alias, lap: usize, name: &mut Vec<u8>, data: &mut PlayerData) {
    *name = alias_name(a, lap);
    let ap = &mut data.appearance;
    // All of each field is written, so nothing of the player's own name is left after the end.
    ap.name = fixed(name);
    ap.team_name = fixed(&a.team_name);
    ap.colors = a.colors;
    ap.rank = a.caste;
    ap.field_00 = a.coat_of_arms;
}

#[cfg(test)]
mod tests {
    use crate::endpoint::{Event, Joiner};
    use crate::game_kind::GameKind;
    use crate::player_data::{JoinRequest, PlayerData};
    use crate::topology::JoinState;
    use crate::topology::{Alias, HostTopology, Outgoing};
    use crate::wire::{Body, Chat};

    fn alias(name: &str, caste: i16) -> Alias {
        Alias {
            name: name.as_bytes().to_vec(),
            team_name: format!("The {name}s").into_bytes(),
            colors: [1, 2, 3, 0, 4, 5, 6, 0],
            caste,
            coat_of_arms: 7,
        }
    }

    fn join(t: &mut HostTopology, name: &str) -> (u8, Vec<Outgoing>) {
        let id = t.accept().unwrap();
        let mut player = PlayerData::new(name.as_bytes(), b"Real team", [9; 8]);
        player.appearance.rank = 3;
        let request = JoinRequest {
            name: name.as_bytes().to_vec(),
            password: Vec::new(),
            player,
        };
        let out = t.join_request(id, &request.to_body()).unwrap();
        (id, out)
    }

    /// The name and record a NewPlayer message tells about a player.
    fn told(out: &[Outgoing], to: u8, about: u16) -> Option<(Vec<u8>, PlayerData)> {
        out.iter().find_map(|(dest, m)| match &m.body {
            Body::NewPlayer {
                id,
                name,
                player_data,
                ..
            } if *dest == to && *id == about => {
                Some((name.clone(), PlayerData::read(player_data).unwrap()))
            }
            _ => None,
        })
    }

    fn shown(t: &HostTopology, id: u8) -> String {
        String::from_utf8(
            crate::player_data::until_nul(&t.player(id).unwrap().data.appearance.name).to_vec(),
        )
        .unwrap()
    }

    #[test]
    fn bots_keep_their_names_in_an_anonymous_game() {
        let mut t = HostTopology::new(8, Vec::new());
        let bot = t.accept_bot().unwrap();
        let mut player = PlayerData::new(b"Bot 1", b"Bot 1", [9; 8]);
        player.field_22 = crate::ours::BOT_MARK;
        let request = JoinRequest {
            name: b"Bot 1".to_vec(),
            password: Vec::new(),
            player,
        };
        t.join_request(bot, &request.to_body()).unwrap();
        t.set_aliases(Some(vec![alias("Grim Wight", 11), alias("Pale Ghol", 5)]));
        let (real, _) = join(&mut t, "Alexandra the Real");
        assert_eq!(shown(&t, bot), "Bot 1");
        assert_eq!(t.real_name(bot), Some(&b"Bot 1"[..]));
        assert_eq!(shown(&t, real), "Grim Wight", "the bot took no alias");
    }

    #[test]
    fn an_anonymous_game_shows_everyone_the_alias() {
        let mut t = HostTopology::new(8, Vec::new());
        let (real, _) = join(&mut t, "Alexandra the Real");
        t.set_aliases(Some(vec![alias("Grim Wight", 11), alias("Pale Ghol", 5)]));
        assert_eq!(shown(&t, real), "Grim Wight");
        assert_eq!(t.real_name(real), Some(&b"Alexandra the Real"[..]));

        let (late, out) = join(&mut t, "Bo");
        for to in [real, late] {
            let (name, data) = told(&out, to, u16::from(late)).expect("told about the newcomer");
            assert_eq!(name, b"Pale Ghol", "to {to}");
            assert_eq!(
                crate::player_data::until_nul(&data.appearance.name),
                b"Pale Ghol"
            );
            assert_eq!(
                crate::player_data::until_nul(&data.appearance.team_name),
                b"The Pale Ghols"
            );
            assert_eq!((data.appearance.rank, data.appearance.field_00), (5, 7));
            assert_eq!(data.appearance.colors, [1, 2, 3, 0, 4, 5, 6, 0]);
        }
        // Nothing of the longer real name is left behind the alias's.
        let (_, data) = told(&out, late, u16::from(real)).unwrap();
        assert!(
            data.appearance.name[b"Grim Wight".len()..]
                .iter()
                .all(|&b| b == 0)
        );

        // A record the player sends keeps the alias, and what they changed.
        let mut sent = PlayerData::new(b"Bo", b"Real team", [9; 8]);
        sent.team = i32::from(real);
        let out = t.player_changed(late, &sent.to_bytes()).unwrap();
        let (_, data) = told(&out, real, u16::from(late)).unwrap();
        assert_eq!(
            (
                data.team,
                crate::player_data::until_nul(&data.appearance.name)
            ),
            (i32::from(real), &b"Pale Ghol"[..])
        );

        let mut chat = Chat {
            name: crate::player_data::fixed(b"Bo"),
            words: [9, 9, 9, 0, 1, 2, 0xffff, 0],
            text: b"hi".to_vec(),
        };
        t.disguise_chat(late, &mut chat);
        assert_eq!(
            (crate::player_data::until_nul(&chat.name), &chat.words[..4]),
            (&b"Pale Ghol"[..], &[1, 2, 3, 0][..])
        );

        let out = t.set_aliases(None);
        assert!(!t.anonymous());
        assert_eq!(
            (shown(&t, real), shown(&t, late)),
            ("Alexandra the Real".to_owned(), "Bo".to_owned())
        );
        let (name, data) = told(&out, late, u16::from(real)).unwrap();
        assert_eq!(
            (name, data.appearance.rank),
            (b"Alexandra the Real".to_vec(), 3)
        );
    }

    #[test]
    fn aliases_go_round_again_numbered_and_stay_taken_until_the_next_deal() {
        let mut t = HostTopology::new(8, Vec::new());
        t.set_aliases(Some(vec![alias("Lone Trow", 1)]));
        let (a, _) = join(&mut t, "A");
        let (b, _) = join(&mut t, "B");
        assert_eq!(
            (shown(&t, a), shown(&t, b)),
            ("Lone Trow".to_owned(), "Lone Trow 2".to_owned())
        );
        t.remove(a);
        let (c, _) = join(&mut t, "C");
        assert_eq!(shown(&t, c), "Lone Trow 3", "A's alias is still A's");
        assert_eq!(t.real_name(c), Some(&b"C"[..]));
        t.set_aliases(Some(vec![alias("Lone Trow", 1)]));
        assert_eq!(
            (shown(&t, b), shown(&t, c)),
            ("Lone Trow".to_owned(), "Lone Trow 2".to_owned())
        );
    }

    #[test]
    fn a_tfl_joiner_waits_15_s_for_the_answer() {
        let request = || JoinRequest {
            name: b"Guest".to_vec(),
            password: Vec::new(),
            player: PlayerData::new(b"Guest", b"Team", [0; 8]),
        };
        let mut j = Joiner::new_as(GameKind::Tfl, request(), 1, 1000);
        assert!(j.poll(6000).is_empty());
        assert!(j.poll(15_999).is_empty());
        assert_eq!(j.poll(16_000), [Event::JoinTimedOut]);
        assert_eq!(j.join_state(), JoinState::Failed);
        let mut m = Joiner::new(request(), 1, 1000);
        assert!(m.poll(5999).is_empty());
        assert_eq!(m.poll(6000), [Event::JoinTimedOut]);
    }

    #[test]
    fn join_answer_timeout_can_be_overridden_while_waiting() {
        let request = JoinRequest {
            name: b"Guest".to_vec(),
            password: Vec::new(),
            player: PlayerData::new(b"Guest", b"Team", [0; 8]),
        };
        let mut j = Joiner::new_as(GameKind::Tfl, request, 1, 0);
        j.set_join_answer_timeout_ms(200);
        assert!(j.poll(199).is_empty());
        assert_eq!(j.poll(200), [Event::JoinTimedOut]);
        assert_eq!(j.join_state(), JoinState::Failed);
    }
}
