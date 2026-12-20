use std::path::{Path, PathBuf};
use std::time::Duration;

use mandrake_common::FourCC;
use mandrake_common::game_options::{CARRY_VETERANS, COOPERATIVE, VETERANS};
use mandrake_m3_sim::net_game::{GateStep, M3ChatEvent, M3SketchEvent, NetGame, OutOfSync};
use mandrake_m3_sim::{M3GameOutcomeKind, M3PlayerCommand, M3Sim, Stop};
use mandrake_net::endpoint::Event;
#[cfg(not(target_arch = "wasm32"))]
use mandrake_net::game_description::{GameDescription, PluginList};
#[cfg(not(target_arch = "wasm32"))]
use mandrake_net::game_kind::GameKind;
use mandrake_net::lobby::BarrierKind;
use mandrake_net::player_data::PlayerData;
use mandrake_rec::m3::{
    M3_WIRE_ATTACK_LOCATION, M3_WIRE_GENERAL, M3_WIRE_MOVEMENT, M3_WIRE_OBJECT_ACTIVATION,
    M3_WIRE_PICK_UP, M3_WIRE_RENAME, M3_WIRE_ROTATION, M3_WIRE_TARGET, M3MonsterInitializer,
    M3Recording, M3RecordingHeader, M3Thumbnail,
};
use mandrake_rec::{CommandPacket, TickCommands};
#[cfg(not(target_arch = "wasm32"))]
use mandrake_session::m3::m3_dir_foundation_checksum;
use mandrake_session::m3::{M3_LAST_RECORDING_FILE, m3_string_lines};
use mandrake_session::net::NetEvent;
#[cfg(not(target_arch = "wasm32"))]
use mandrake_session::net_game::PollClock;
use mandrake_session::net_game::{NetLoop, NetNews, NetSim};
use mandrake_session::screen::{TradeOffer, UnitTrading};
use mandrake_tag::TagArchive;
use tracing::{info, warn};

use crate::args::Args;
use crate::clock::Instant;
#[cfg(not(target_arch = "wasm32"))]
use crate::net_game::Lobbied;

use super::map::{M3Map, load_m3_map_by_id_with_options};

const HOST_POSTGAME: Duration = Duration::from_secs(2);
pub const STRING_PLAYER_LEFT: usize = crate::net_game::STRING_PLAYER_LEFT;
pub const STRING_HOST_LOST: usize = crate::net_game::STRING_HOST_LOST;

struct Incoming<'a> {
    net: &'a mut NetGame,
    tick: u32,
}

impl NetSim for Incoming<'_> {
    fn current_tick(&self) -> u32 {
        self.tick
    }
    fn net_horizon(&self) -> Option<u32> {
        Some(self.net.horizon)
    }
    fn queue_incoming_command(&mut self, packet: CommandPacket) {
        self.net.queue_incoming_command(packet);
    }
    fn take_outgoing_commands(&mut self) -> Vec<CommandPacket> {
        self.net.take_outgoing_commands()
    }
    fn update_head(&mut self, _filling: bool) {}
    fn net_game_speed(&self) -> Option<i16> {
        None
    }
    fn ticks_stopped(&self) -> bool {
        false
    }
    fn net_body_may_run(&mut self) -> bool {
        true
    }
}

pub fn encode_player_command(cmd: &M3PlayerCommand, sim: &M3Sim) -> (u8, Vec<u8>) {
    let push_ids = |out: &mut Vec<u8>, ids: &[i16]| {
        out.extend_from_slice(&(ids.len() as i16).to_be_bytes());
        for &id in ids {
            out.extend_from_slice(&(id as u16).to_be_bytes());
        }
    };
    let encode_general = |action: u16, unit_ids: &[i16]| -> (u8, Vec<u8>) {
        let mut raw = Vec::with_capacity(6 + unit_ids.len() * 2);
        raw.extend_from_slice(&0u16.to_be_bytes());
        raw.extend_from_slice(&action.to_be_bytes());
        push_ids(&mut raw, unit_ids);
        (M3_WIRE_GENERAL, raw)
    };
    let encode_target = |flags: u16, unit_ids: &[i16], target_ids: &[i16]| -> (u8, Vec<u8>) {
        let mut raw = Vec::with_capacity(6 + (unit_ids.len() + target_ids.len()) * 2);
        raw.extend_from_slice(&flags.to_be_bytes());
        push_ids(&mut raw, unit_ids);
        push_ids(&mut raw, target_ids);
        (M3_WIRE_TARGET, raw)
    };
    let encode_attack_loc = |flags: u16, target: [i32; 3], unit_ids: &[i16]| -> (u8, Vec<u8>) {
        let mut raw = Vec::with_capacity(18 + unit_ids.len() * 2);
        raw.extend_from_slice(&flags.to_be_bytes());
        raw.extend_from_slice(&0u16.to_be_bytes());
        raw.extend_from_slice(&target[0].to_be_bytes());
        raw.extend_from_slice(&target[1].to_be_bytes());
        raw.extend_from_slice(&target[2].to_be_bytes());
        push_ids(&mut raw, unit_ids);
        (M3_WIRE_ATTACK_LOCATION, raw)
    };

    match cmd {
        M3PlayerCommand::Move {
            unit_ids,
            waypoints,
            formation,
            facing,
        } => {
            let mut flags = 0x8u16;
            let f = if let Some(angle) = facing {
                flags |= 0x10;
                *angle as i16
            } else {
                0
            };
            let mut raw = Vec::with_capacity(12 + unit_ids.len() * 2 + waypoints.len() * 8);
            raw.extend_from_slice(&flags.to_be_bytes());
            raw.extend_from_slice(&formation.to_be_bytes());
            raw.extend_from_slice(&f.to_be_bytes());
            raw.extend_from_slice(&0u16.to_be_bytes());
            push_ids(&mut raw, unit_ids);
            raw.extend_from_slice(&(waypoints.len() as i16).to_be_bytes());
            for &(x, y) in waypoints {
                raw.extend_from_slice(&x.to_be_bytes());
                raw.extend_from_slice(&y.to_be_bytes());
            }
            (M3_WIRE_MOVEMENT, raw)
        }
        M3PlayerCommand::Formation {
            unit_ids,
            formation,
        } => {
            let facing = unit_ids
                .iter()
                .find_map(|&uid| {
                    sim.monsters
                        .iter()
                        .find(|m| m.identifier == uid && m.alive)
                        .and_then(|m| sim.objects.get(m.object_index))
                        .map(|o| o.facing as i16)
                })
                .unwrap_or(0);
            let mut raw = Vec::with_capacity(12 + unit_ids.len() * 2);
            raw.extend_from_slice(&0x58u16.to_be_bytes());
            raw.extend_from_slice(&formation.to_be_bytes());
            raw.extend_from_slice(&facing.to_be_bytes());
            raw.extend_from_slice(&0u16.to_be_bytes());
            push_ids(&mut raw, unit_ids);
            raw.extend_from_slice(&0i16.to_be_bytes());
            (M3_WIRE_MOVEMENT, raw)
        }
        M3PlayerCommand::Attack {
            unit_ids,
            target_ids,
        } => encode_target(0, unit_ids, target_ids),
        M3PlayerCommand::AttackLocation {
            unit_ids,
            target,
            special,
        } => encode_attack_loc(u16::from(*special), *target, unit_ids),
        M3PlayerCommand::Stop { unit_ids } => {
            encode_general(mandrake_m3_sim::commands::GENERAL_ACTION_STOP, unit_ids)
        }
        M3PlayerCommand::Scatter { unit_ids } => {
            encode_general(mandrake_m3_sim::commands::GENERAL_ACTION_SCATTER, unit_ids)
        }
        M3PlayerCommand::Guard { unit_ids } => {
            encode_general(mandrake_m3_sim::commands::GENERAL_ACTION_GUARD, unit_ids)
        }
        M3PlayerCommand::Retreat { unit_ids } => {
            encode_general(mandrake_m3_sim::commands::GENERAL_ACTION_RETREAT, unit_ids)
        }
        M3PlayerCommand::Taunt { unit_ids } => {
            encode_general(mandrake_m3_sim::commands::GENERAL_ACTION_TAUNT, unit_ids)
        }
        M3PlayerCommand::Special {
            unit_ids,
            target_id,
            target_pos,
        } => {
            if let Some(tid) = target_id {
                encode_target(2, unit_ids, &[*tid])
            } else if let Some(pos) = target_pos {
                encode_attack_loc(1, *pos, unit_ids)
            } else {
                encode_general(mandrake_m3_sim::commands::GENERAL_ACTION_SPECIAL, unit_ids)
            }
        }
        M3PlayerCommand::PickUp {
            unit_ids,
            object_index,
            object_identifier,
        } => {
            let mut raw = Vec::with_capacity(10 + unit_ids.len() * 2);
            raw.extend_from_slice(&0u16.to_be_bytes());
            raw.extend_from_slice(&0u16.to_be_bytes());
            raw.extend_from_slice(&object_index.to_be_bytes());
            raw.extend_from_slice(&object_identifier.to_be_bytes());
            push_ids(&mut raw, unit_ids);
            (M3_WIRE_PICK_UP, raw)
        }
        M3PlayerCommand::ObjectActivation {
            unit_ids,
            object_index,
            object_identifier,
            activate,
        } => {
            let mut raw = Vec::with_capacity(10 + unit_ids.len() * 2);
            raw.extend_from_slice(&u16::from(*activate).to_be_bytes());
            raw.extend_from_slice(&0u16.to_be_bytes());
            raw.extend_from_slice(&object_index.to_be_bytes());
            raw.extend_from_slice(&object_identifier.to_be_bytes());
            push_ids(&mut raw, unit_ids);
            (M3_WIRE_OBJECT_ACTIVATION, raw)
        }
        M3PlayerCommand::Rotate {
            unit_ids,
            delta_angle,
            pivot,
            flags,
        } => {
            let mut raw = Vec::with_capacity(14 + unit_ids.len() * 2);
            raw.extend_from_slice(&flags.to_be_bytes());
            raw.extend_from_slice(&delta_angle.to_be_bytes());
            raw.extend_from_slice(&pivot.0.to_be_bytes());
            raw.extend_from_slice(&pivot.1.to_be_bytes());
            push_ids(&mut raw, unit_ids);
            (M3_WIRE_ROTATION, raw)
        }
    }
}

pub fn encode_rename_payload(unit_id: u16, name: &str) -> Vec<u8> {
    let encoded = mandrake_common::mac_roman::encode(name);
    let len = encoded.len().min(31);
    let mut raw = Vec::with_capacity(4 + len);
    raw.extend_from_slice(&unit_id.to_be_bytes());
    raw.extend_from_slice(&(len as u16).to_be_bytes());
    raw.extend_from_slice(&encoded[..len]);
    raw
}

pub fn queue_rename(net: &mut NetGame, unit_id: u16, name: &str) {
    let payload = encode_rename_payload(unit_id, name);
    net.queue_outgoing_command(M3_WIRE_RENAME, &payload);
}

pub fn queue_sync_formation(net: &mut NetGame, fields: &[i16; 20]) {
    let payload = mandrake_rec::m3::encode_m3_sync_formation_payload(fields);
    net.queue_outgoing_command(mandrake_rec::m3::M3_WIRE_SYNC_FORMATION, &payload);
}

pub struct M3NetPlay {
    core: NetLoop,
    pub net: NetGame,
    pub header: M3RecordingHeader,
    pub lobby_players: Vec<PlayerData>,
    pub local_id: u8,
    dropped: Vec<i32>,
    forward: bool,
    session_events: Vec<NetEvent>,
    survivors: Vec<M3MonsterInitializer>,
    barrier_waiting: Option<i32>,
}

impl std::ops::Deref for M3NetPlay {
    type Target = NetLoop;
    fn deref(&self) -> &NetLoop {
        &self.core
    }
}

impl M3NetPlay {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn new(lobbied: Lobbied, sync_counter: i32) -> anyhow::Result<Self> {
        let Lobbied {
            endpoint, clock, ..
        } = lobbied;
        let core = NetLoop::new(endpoint, Box::new(move || clock.elapsed()), "m3-net");
        Self::from_loop(core, sync_counter, Vec::new())
    }

    pub fn from_loop(
        core: NetLoop,
        sync_counter: i32,
        survivors: Vec<M3MonsterInitializer>,
    ) -> anyhow::Result<Self> {
        Self::try_from_loop(core, sync_counter, survivors).map_err(|(_, err)| err)
    }

    pub fn try_from_loop(
        mut core: NetLoop,
        sync_counter: i32,
        survivors: Vec<M3MonsterInitializer>,
    ) -> Result<Self, (Box<NetLoop>, anyhow::Error)> {
        let parsed = {
            let j = core.endpoint.joiner();
            let local_id = j.local_id().unwrap_or(0);
            let lobby_players: Vec<PlayerData> = j.players().into_iter().map(|p| p.data).collect();
            match j.m3_new_game() {
                Some(Ok(header)) => Ok((local_id, lobby_players, header)),
                other => Err(anyhow::anyhow!(
                    "m3 net: no Myth III new-game data at the start: {other:?}"
                )),
            }
        };
        let (local_id, lobby_players, mut header) = match parsed {
            Ok(v) => v,
            Err(err) => return Err((Box::new(core), err)),
        };
        apply_carried_veterans(&mut header, &survivors);
        core.begin_map();
        Ok(Self {
            core,
            net: NetGame::new(i16::from(local_id), sync_counter),
            header,
            lobby_players,
            local_id,
            dropped: Vec::new(),
            forward: false,
            session_events: Vec::new(),
            survivors,
            barrier_waiting: None,
        })
    }

    pub fn is_host(&self) -> bool {
        self.core.endpoint.as_host().is_some()
    }

    pub fn forward_to_session(&mut self) {
        self.forward = true;
    }

    pub fn take_session_events(&mut self) -> Vec<NetEvent> {
        std::mem::take(&mut self.session_events)
    }

    pub fn core_mut(&mut self) -> &mut NetLoop {
        &mut self.core
    }

    pub fn set_waker(&mut self, waker: Option<mandrake_net::transport::Waker>) {
        self.core.endpoint.set_waker(waker);
    }

    fn note(&mut self, events: &[Event]) {
        log_events(events);
        if self.forward {
            self.session_events
                .extend(events.iter().filter_map(NetEvent::from_endpoint));
        }
        self.tell_barrier_waiting();
    }

    fn tell_barrier_waiting(&mut self) {
        let Some(host) = self.core.endpoint.as_host() else {
            return;
        };
        let lobby = host.lobby();
        let waiting = (lobby.barrier() == Some(BarrierKind::End))
            .then(|| {
                host.topology()
                    .joined_ids()
                    .into_iter()
                    .find(|id| !lobby.arrived().contains(id))
            })
            .flatten()
            .map(i32::from);
        if waiting != self.barrier_waiting {
            self.barrier_waiting = waiting;
            if self.forward {
                self.session_events.push(NetEvent::BarrierWaiting(waiting));
            }
        }
    }

    pub(crate) fn set_up(&mut self, game_dir: &Path) -> anyhow::Result<(M3Map, M3Sim)> {
        let plugins: Vec<String> = self
            .header
            .active_plugins
            .iter()
            .map(|p| p.name.clone())
            .collect();
        let map =
            load_m3_map_by_id_with_options(game_dir, self.header.mesh_tag_id, &plugins, false)?;
        let sim = M3Sim::new_network(&map.archive, self.header.clone())
            .map_err(|s| anyhow::anyhow!("m3 net: sim init stopped: {s}"))?;
        Ok((map, sim))
    }

    pub fn survivors(&self) -> &[M3MonsterInitializer] {
        &self.survivors
    }

    pub fn keep_survivors(&mut self, sim: &M3Sim) {
        let cooperative = (self.header.game_options_flags & COOPERATIVE) != 0;
        self.survivors = if cooperative {
            let victory = sim
                .map_actions
                .game_outcome
                .is_some_and(|o| o.kind == M3GameOutcomeKind::Victory);
            sim.map_end_veterans(victory)
        } else {
            sim.build_veterans()
        };
        info!(
            "m3 net: {} survivors kept for next game",
            self.survivors.len()
        );
    }

    pub fn film(
        &self,
        end_tick: u32,
        name: &str,
        thumbnail: Option<M3Thumbnail>,
    ) -> anyhow::Result<Vec<u8>> {
        let ran: Vec<CommandPacket> = self
            .net
            .recorded
            .iter()
            .filter(|c| c.tick < end_tick)
            .cloned()
            .collect();
        let mut header = self.header.clone();
        header.name = name.to_owned();
        header.tag_type = M3RecordingHeader::TAG_TYPE;
        header.version = 3;
        header.sub_version = 0;
        header.mode = 1;
        header.end_tick = end_tick;
        header.timestamp = crate::m3_menu::current_m3_timestamp();
        header.thumbnail = thumbnail.or_else(|| Some(M3Thumbnail::black()));
        let rec = M3Recording {
            header,
            tick_commands: TickCommands::group(&ran),
        };
        rec.to_bytes()
            .map_err(|e| anyhow::anyhow!("m3 net: encode v3 film: {e}"))
    }

    pub fn queue_player_command(&mut self, cmd: &M3PlayerCommand, sim: &M3Sim) {
        let (wire, payload) = encode_player_command(cmd, sim);
        self.net.queue_outgoing_command(wire, &payload);
    }

    fn poll_into(core: &mut NetLoop, net: &mut NetGame, tick: u32) -> (NetNews, Vec<Event>) {
        let mut sim = Incoming { net, tick };
        let (news, events) = core.poll_events(Some(&mut sim), |_| {});
        if let Some(host) = core.endpoint.as_host_mut() {
            for e in host.take_events() {
                mandrake_session::net_game::log_host_event("m3 net: host: ", &e, Some(tick));
            }
        }
        core.end_poll(Some(&mut sim));
        core.send_outgoing(&mut sim, Vec::new(), |_| {});
        (news, events)
    }

    pub fn poll(&mut self, tick: u32) -> NetNews {
        let (news, events) = Self::poll_into(&mut self.core, &mut self.net, tick);
        self.note(&events);
        news
    }

    pub fn frame(
        &mut self,
        sim: &mut M3Sim,
        polls: u32,
    ) -> Result<(NetNews, Option<GateStep>), Stop> {
        self.frame_with_before_body(sim, polls, |_, _, _| {})
    }

    pub fn frame_with_before_body(
        &mut self,
        sim: &mut M3Sim,
        polls: u32,
        before_body: impl FnMut(&M3Sim, usize, usize),
    ) -> Result<(NetNews, Option<GateStep>), Stop> {
        let tick = sim.tick;
        let mut seen = None;
        let core = &mut self.core;
        let step = if polls > 0 {
            self.net.frame_with_before_body(
                sim,
                polls.min(i16::MAX as u32) as i16,
                false,
                |n| {
                    seen = Some(Self::poll_into(core, n, tick));
                },
                before_body,
            )?
        } else {
            None
        };
        let (news, events) = match seen {
            Some(s) => s,
            None => Self::poll_into(&mut self.core, &mut self.net, tick),
        };
        self.note(&events);
        Ok((news, step))
    }

    pub fn map_loaded(&mut self) {
        self.core.map_loaded();
    }

    pub fn map_over(&mut self) {
        self.core.map_over();
    }

    pub fn take_dropped(&mut self, sim: &mut M3Sim) -> Vec<(usize, String)> {
        let mut out = Vec::new();
        for ev in sim.take_drop_events() {
            let slot = usize::from(ev.player);
            let Some(player) = self.header.players.get(slot) else {
                continue;
            };
            if self.dropped.contains(&player.net_id) {
                continue;
            }
            self.dropped.push(player.net_id);
            out.push((slot, player.name.clone()));
        }
        out
    }

    pub fn dropped_slots(&self) -> Vec<usize> {
        self.header
            .players
            .iter()
            .filter(|p| self.dropped.contains(&p.net_id))
            .map(|p| p.slot)
            .collect()
    }

    pub fn next_map(&mut self) -> anyhow::Result<()> {
        let j = self.core.endpoint.joiner();
        let lobby_players: Vec<PlayerData> = j.players().into_iter().map(|p| p.data).collect();
        let mut header = match j.m3_new_game() {
            Some(Ok(h)) => h,
            other => anyhow::bail!("m3 net: no Myth III new-game data for next map: {other:?}"),
        };
        trim_dropped(&mut header, &self.dropped);
        apply_carried_veterans(&mut header, &self.survivors);
        self.header = header;
        self.lobby_players = lobby_players;
        self.dropped.clear();
        self.barrier_waiting = None;
        self.core.begin_map();
        self.net = NetGame::new(i16::from(self.local_id), self.net.sync_counter());
        Ok(())
    }

    pub fn leave(self) {
        self.core.endpoint.leave();
    }
}

fn apply_carried_veterans(header: &mut M3RecordingHeader, survivors: &[M3MonsterInitializer]) {
    let carry = (header.game_options_flags & CARRY_VETERANS) != 0
        && (header.game_options_flags & VETERANS) != 0;
    if carry {
        header.monster_initializers = survivors.to_vec();
    } else {
        header.monster_initializers.clear();
    }
}

pub fn trim_dropped(header: &mut M3RecordingHeader, dropped_net_ids: &[i32]) {
    let local = usize::try_from(header.local_player)
        .ok()
        .and_then(|i| header.players.get(i))
        .map(|p| p.net_id);
    header
        .players
        .retain(|p| !dropped_net_ids.contains(&p.net_id));
    for (slot, p) in header.players.iter_mut().enumerate() {
        p.slot = slot;
    }
    header.local_player = local
        .and_then(|id| header.players.iter().position(|p| p.net_id == id))
        .map_or(-1, |i| i as i16);
}

fn log_events(events: &[Event]) {
    for e in events {
        match e {
            Event::Commands { .. } | Event::AllSynced { .. } | Event::HostLost => {}
            Event::PlayerLeft { id } => info!("m3 net: player {id} left"),
            Event::Chat { from, chat } => info!(
                "m3 net: lobby chat from {from}: {}",
                String::from_utf8_lossy(&chat.text)
            ),
            other => tracing::debug!("m3 net: {other:?}"),
        }
    }
}

pub fn chat_shown(sim: &M3Sim, chat: &M3ChatEvent) -> bool {
    if !chat.team_only {
        return true;
    }
    let local_team = sim.local_player_team();
    if local_team < 0 {
        return true;
    }
    sim.mp_state.player_team(i16::from(chat.player)) == local_team
}

pub fn sketch_shown(sim: &M3Sim, player: i8) -> bool {
    if i16::from(player) == sim.data.film.header.local_player {
        return false;
    }
    let local_team = sim.local_player_team();
    if local_team < 0 {
        return true;
    }
    sim.mp_state.player_team(i16::from(player)) == local_team
}

pub fn scripted_orders(sim: &M3Sim) -> Option<(u8, Vec<u8>)> {
    let local_team = sim.local_player_team();
    if local_team < 0 {
        return None;
    }
    let snap = sim.snapshot();
    let ours: Vec<&mandrake_m3_sim::M3MonsterSnapshot> = snap
        .monsters
        .iter()
        .filter(|m| m.active && m.alive && m.controllable)
        .take(30)
        .collect();
    if ours.is_empty() {
        return None;
    }
    let n = ours.len() as i64;
    let (sx, sy) = ours.iter().fold((0i64, 0i64), |acc, m| {
        (acc.0 + i64::from(m.x), acc.1 + i64::from(m.y))
    });
    let center = (sx / n, sy / n);
    let mut enemies: Vec<(i64, i16)> = snap
        .monsters
        .iter()
        .filter(|m| m.active && m.alive && !m.is_ambient && m.team_index != local_team)
        .map(|m| {
            let dx = i64::from(m.x) - center.0;
            let dy = i64::from(m.y) - center.1;
            (dx * dx + dy * dy, m.monster_id)
        })
        .collect();
    if enemies.is_empty() {
        return None;
    }
    enemies.sort();
    let attackers: Vec<i16> = ours.iter().map(|m| m.monster_id).collect();
    let targets: Vec<i16> = enemies.iter().take(30).map(|&(_, id)| id).collect();
    Some(encode_player_command(
        &M3PlayerCommand::Attack {
            unit_ids: attackers,
            target_ids: targets,
        },
        sim,
    ))
}

pub fn trade_offer(sim: &M3Sim, archive: &TagArchive) -> Option<UnitTrading> {
    let local_team = sim.local_player_team();
    if local_team < 0 {
        return None;
    }
    if !sim
        .mp_state
        .is_team_captain(sim.data.film.header.local_player, local_team)
    {
        return None;
    }
    let state = sim
        .mp_state
        .unit_trading_state(local_team, sim.data.film.header.game_options_flags)?;
    if !state.allowed {
        return None;
    }
    let rows: Vec<_> = state
        .rows
        .into_iter()
        .take(mandrake_dialogs::screens::unit_trading::ROWS)
        .collect();
    if !rows.iter().any(|r| r.adjustable) {
        return None;
    }
    Some(UnitTrading {
        rows: rows
            .iter()
            .map(|r| TradeOffer {
                name: mandrake_session::Text(crate::m3_menu::m3_monster_display_name(
                    archive,
                    FourCC([0; 4]),
                    r.unit_tag,
                    2,
                )),
                adjustable: r.adjustable,
                minimum: r.minimum,
                maximum: r.maximum,
                placed: r.placed,
                cost: r.cost,
            })
            .collect(),
        counts: rows.iter().map(|r| r.placed).collect(),
        top: 0,
    })
}

#[derive(Debug, Default)]
pub struct M3WindowNetFrame {
    pub stepped: u32,
    pub penultimate_snapshot: Option<mandrake_m3_sim::M3SimSnapshot>,
    pub chats: Vec<(M3ChatEvent, bool)>,
    pub sketches: Vec<M3SketchEvent>,
    pub dropped: Vec<(usize, String)>,
    pub out_of_sync: Vec<OutOfSync>,
    pub host_lost: bool,
}

pub struct M3NetWindow {
    pub play: M3NetPlay,
    pub names: Vec<String>,
    film_path: Option<PathBuf>,
    film_written: bool,
    oos_reported: usize,
    loaded: bool,
    stopped: Option<String>,
    script_every: Option<u32>,
    next_order: Option<u32>,
    leave_after: Option<Instant>,
    started: Instant,
    tick: u32,
    pub host_gone: bool,
    pub reported: bool,
    strings: Vec<Vec<u8>>,
    trade: Option<UnitTrading>,
    trading: (bool, bool),
}

impl M3NetWindow {
    pub fn new(args: &Args, play: M3NetPlay, started: Instant) -> Self {
        let names = play.header.players.iter().map(|p| p.name.clone()).collect();
        let film_path = args.net_film.clone().or_else(|| {
            crate::m3_menu::our_m3_films_dir()
                .map(|d| d.join(String::from_utf8_lossy(M3_LAST_RECORDING_FILE).as_ref()))
        });
        let script_every = args.net_script_every.filter(|&n| n > 0);
        Self {
            play,
            names,
            film_path,
            film_written: false,
            oos_reported: 0,
            loaded: false,
            stopped: None,
            script_every,
            next_order: script_every,
            leave_after: None,
            started,
            tick: 0,
            host_gone: false,
            reported: false,
            strings: Vec::new(),
            trade: None,
            trading: (false, false),
        }
    }

    pub(crate) fn load(&mut self, game_dir: &Path) -> anyhow::Result<(M3Map, M3Sim)> {
        let (map, sim) = self.play.set_up(game_dir)?;
        self.strings = m3_string_lines(&map.archive, FourCC(*b"inmn"));
        self.trading = (false, false);
        self.trade = trade_offer(&sim, &map.archive);
        info!(
            "m3 net: players {:?}, local player {}, local team {}, map {} loaded in {} ms",
            self.names,
            sim.data.film.header.local_player,
            sim.local_player_team(),
            self.play.header.mesh_tag_id,
            self.started.elapsed().as_millis()
        );
        Ok((map, sim))
    }

    pub fn trading_events(&mut self, sim: &M3Sim, may_open: bool) -> Vec<NetEvent> {
        let mut out = Vec::new();
        let (offered, over) = self.trading;
        let planning = sim.mp_state.planning_ticks_remaining > 0;
        if !offered
            && planning
            && may_open
            && let Some(trade) = self.trade.take()
        {
            info!("m3 net: opening unit trading at tick {}", sim.tick);
            out.push(NetEvent::UnitTrading(Box::new(trade)));
            self.trading.0 = true;
        }
        if self.trading.0 && !over && !planning {
            info!("m3 net: planning time ended at tick {}", sim.tick);
            out.push(NetEvent::TradingOver);
            self.trading.1 = true;
        }
        out
    }

    pub fn trade_units(&mut self, counts: &[i16]) {
        info!("m3 net: unit adjustment {counts:?} at tick {}", self.tick);
        self.play.net.queue_unit_adjustment(counts);
    }

    pub fn left_line(&self, name: &str) -> String {
        let bytes = crate::net_game::networking_string(
            &self.strings,
            STRING_PLAYER_LEFT,
            &mandrake_common::mac_roman::encode(name),
        );
        if bytes.is_empty() {
            format!("{name} has left the game.")
        } else {
            mandrake_common::mac_roman::decode(&bytes)
        }
    }

    pub fn host_lost_line(&self) -> String {
        self.strings
            .get(STRING_HOST_LOST)
            .filter(|s| !s.is_empty())
            .map(|s| mandrake_common::mac_roman::decode(s))
            .unwrap_or_else(|| "The host has disconnected.".to_owned())
    }

    pub fn player_name(&self, slot: i8) -> String {
        usize::try_from(slot)
            .ok()
            .and_then(|i| self.names.get(i))
            .cloned()
            .unwrap_or_else(|| format!("Player {}", i16::from(slot) + 1))
    }

    pub fn tick(&self) -> u32 {
        self.tick
    }

    pub fn stop(&self) -> Option<&str> {
        self.stopped.as_deref()
    }

    pub fn takes_polls(&self) -> bool {
        self.play.started && !self.film_written && self.stopped.is_none()
    }

    pub fn frame(&mut self, sim: &mut M3Sim, polls: u32) -> M3WindowNetFrame {
        let mut out = M3WindowNetFrame::default();
        if self.leave_after.is_some() && !self.play.is_host() {
            return out;
        }
        if !self.loaded {
            self.loaded = true;
            self.play.map_loaded();
            info!("m3 net: map loaded, pre-game barrier answered");
        }
        let polls = if self.takes_polls() { polls } else { 0 };
        let before = sim.tick;
        let mut penultimate_snapshot = None;
        let news =
            match self
                .play
                .frame_with_before_body(sim, polls, |sim, body_index, total_bodies| {
                    if body_index > 0 && body_index + 1 == total_bodies {
                        penultimate_snapshot = Some(sim.snapshot());
                    }
                }) {
                Ok((news, _)) => news,
                Err(stop) => {
                    if self.stopped.is_none() {
                        warn!("m3 net: sim stopped at tick {}: {stop}", sim.tick);
                    }
                    self.stopped = Some(stop.to_string());
                    self.play.poll(sim.tick)
                }
            };
        out.stepped = sim.tick.saturating_sub(before);
        out.penultimate_snapshot = penultimate_snapshot;
        if news.started {
            info!("m3 net: game begins");
        }
        let tick = sim.tick;
        self.tick = tick;
        let new_oos = self.collect_new_oos();
        if !new_oos.is_empty() {
            crate::crash_report::record_sim_stop(
                "m3_out_of_sync",
                &format!(
                    "Myth III network game out of sync at tick {tick} ({} mismatch(es))",
                    self.oos_reported
                ),
                self.film_path.as_deref(),
            );
            out.out_of_sync = new_oos;
        }
        if news.host_lost && !self.play.ended {
            out.host_lost = true;
            self.host_gone = true;
            self.write_film(tick);
            return out;
        }
        if out.stepped > 0 {
            for chat in self.play.net.take_chats() {
                let shown = chat_shown(sim, &chat);
                out.chats.push((chat, shown));
            }
            for sketch in self.play.net.take_sketches() {
                if sketch_shown(sim, sketch.player) {
                    out.sketches.push(sketch);
                }
            }
            out.dropped = self.play.take_dropped(sim);
            if let Some(n) = self.next_order.filter(|&n| tick >= n) {
                if let Some((kind, payload)) = scripted_orders(sim) {
                    self.play.net.queue_outgoing_command(kind, &payload);
                }
                self.next_order = Some(n + self.script_every.unwrap_or(1));
            }
        }
        if (sim.game_over() || self.stopped.is_some()) && !self.film_written {
            if sim.game_over() {
                self.play.keep_survivors(sim);
            }
            self.write_film(tick);
            self.play.map_over();
            info!(
                "m3 net: game over at tick {tick}: {} SYNCs checked, {} out of sync; end barrier answered",
                self.play.net.syncs_checked,
                self.play.net.out_of_sync.len()
            );
        }
        if self.leave_after.is_none()
            && (self.play.ended || (self.film_written && self.play.end_given_up()))
        {
            let oos = self.play.net.out_of_sync.len();
            info!(
                "m3 net: done at tick {tick}: {} received, {} sent, {} SYNCs checked, {oos} out of sync",
                self.play.received, self.play.sent, self.play.net.syncs_checked,
            );
            let wait = if self.play.is_host() {
                HOST_POSTGAME
            } else {
                Duration::ZERO
            };
            self.leave_after = Some(Instant::now() + wait);
        }
        out
    }

    pub fn write_film(&mut self, tick: u32) {
        if self.film_written {
            return;
        }
        self.film_written = true;
        let name = String::from_utf8_lossy(M3_LAST_RECORDING_FILE);
        let data = match self.play.film(tick, &name, None) {
            Ok(bytes) => bytes,
            Err(e) => {
                tracing::error!("m3 net: failed to encode film: {e}");
                return;
            }
        };
        info!(
            "m3 net: film ends at tick {tick} with {} commands recorded, local player {}",
            self.play.net.recorded.len(),
            self.play.header.local_player
        );
        let Some(path) = &self.film_path else {
            return;
        };
        if let Err(e) = crate::config_store::write_bytes(path, &data) {
            tracing::error!("m3 net: film wasn't written to {}: {e}", path.display());
        } else {
            info!("m3 net: wrote film {}", path.display());
        }
    }

    pub fn may_leave(&self) -> bool {
        self.leave_after.is_some_and(|t| Instant::now() >= t)
    }

    pub fn leave(mut self) {
        if !self.film_written {
            info!("m3 net: leaving game at tick {}", self.tick);
            self.write_film(self.tick);
        }
        self.play.leave();
    }

    fn collect_new_oos(&mut self) -> Vec<OutOfSync> {
        if self.play.net.out_of_sync.len() > self.oos_reported {
            let new_oos = self.play.net.out_of_sync[self.oos_reported..].to_vec();
            self.oos_reported = self.play.net.out_of_sync.len();
            new_oos
        } else {
            Vec::new()
        }
    }

    fn reset_per_map_state(&mut self) {
        self.film_written = false;
        self.oos_reported = 0;
        self.loaded = false;
        self.stopped = None;
        self.leave_after = None;
        self.reported = false;
        self.tick = 0;
        self.next_order = self.script_every;
    }

    pub(crate) fn next_map(&mut self, game_dir: &Path) -> anyhow::Result<(M3Map, M3Sim)> {
        self.play.next_map()?;
        self.names = self
            .play
            .header
            .players
            .iter()
            .map(|p| p.name.clone())
            .collect();
        self.reset_per_map_state();
        self.load(game_dir)
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
impl M3NetWindow {
    pub(super) fn new_test_host(mesh_id: FourCC) -> Self {
        use clap::Parser;

        let desc_bytes = vec![0u8; mandrake_net::game_description::FIXED_SIZE + 2];
        let options = mandrake_net::endpoint::HostOptions {
            player: mandrake_net::player_data::JoinRequest {
                name: b"Host".to_vec(),
                password: Vec::new(),
                player: mandrake_net::player_data::PlayerData::new(b"Host", b"", [0; 8]),
            },
            password: Vec::new(),
            description: mandrake_net::game_description::GameDescription::read(&desc_bytes)
                .unwrap(),
        };
        let endpoint = mandrake_net::endpoint::Endpoint::host(0, options, 0).unwrap();
        let clock = Instant::now();
        let core = NetLoop::new(endpoint, Box::new(move || clock.elapsed()), "m3-test");
        let play = M3NetPlay {
            core,
            net: NetGame::new(0, 0),
            lobby_players: Vec::new(),
            header: M3RecordingHeader {
                name: String::new(),
                tag_type: M3RecordingHeader::TAG_TYPE,
                tag_id: mesh_id,
                version: 3,
                sub_version: 0,
                commands_offset: 0,
                end_tick: 0,
                mode: 1,
                game_type: 0,
                game_options_flags: 0,
                time_limit: 0,
                mesh_tag_id: mesh_id,
                difficulty: 2,
                max_players: 2,
                team_size: 1,
                initial_seed: 1,
                planning_time: 0,
                local_player: 0,
                timestamp: String::new(),
                active_plugins: Vec::new(),
                players: Vec::new(),
                thumbnail: None,
                monster_initializers: Vec::new(),
            },
            local_id: 0,
            dropped: Vec::new(),
            forward: false,
            session_events: Vec::new(),
            survivors: Vec::new(),
            barrier_waiting: None,
        };
        let args = Args::try_parse_from(["mandrake", "--game", "myth3"]).unwrap();
        let mut window = Self::new(&args, play, clock);
        window.film_path = None;
        window
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod oos_reset_tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn next_map_resets_oos_reported_counter() {
        let desc_bytes = vec![0u8; mandrake_net::game_description::FIXED_SIZE + 2];
        let options = mandrake_net::endpoint::HostOptions {
            player: mandrake_net::player_data::JoinRequest {
                name: b"Host".to_vec(),
                password: Vec::new(),
                player: mandrake_net::player_data::PlayerData::new(b"Host", b"", [0; 8]),
            },
            password: Vec::new(),
            description: mandrake_net::game_description::GameDescription::read(&desc_bytes)
                .unwrap(),
        };
        let endpoint = mandrake_net::endpoint::Endpoint::host(0, options, 0).unwrap();
        let clock = Instant::now();
        let core = NetLoop::new(endpoint, Box::new(move || clock.elapsed()), "m3-test");
        let play = M3NetPlay {
            core,
            net: NetGame::new(0, 0),
            lobby_players: Vec::new(),
            header: M3RecordingHeader {
                name: String::new(),
                tag_type: M3RecordingHeader::TAG_TYPE,
                tag_id: FourCC(*b"test"),
                version: 0,
                sub_version: 0,
                commands_offset: 0,
                end_tick: 0,
                mode: 1,
                game_type: 0,
                game_options_flags: 0,
                time_limit: 0,
                mesh_tag_id: FourCC(*b"test"),
                difficulty: 0,
                max_players: 2,
                team_size: 1,
                initial_seed: 1,
                planning_time: 0,
                local_player: 0,
                timestamp: String::new(),
                active_plugins: Vec::new(),
                players: Vec::new(),
                thumbnail: None,
                monster_initializers: Vec::new(),
            },
            local_id: 0,
            dropped: Vec::new(),
            forward: false,
            session_events: Vec::new(),
            survivors: Vec::new(),
            barrier_waiting: None,
        };
        let args = Args::try_parse_from(["mandrake"]).unwrap();
        let mut window = M3NetWindow::new(&args, play, clock);

        window.play.net.out_of_sync.push(OutOfSync {
            file: "commands.c",
            line: 100,
            tick: 128,
        });
        assert_eq!(window.collect_new_oos().len(), 1);
        assert_eq!(window.oos_reported, 1);
        assert!(window.collect_new_oos().is_empty());

        window.play.net.out_of_sync.clear();
        window.reset_per_map_state();
        assert_eq!(window.oos_reported, 0);

        window.play.net.out_of_sync.push(OutOfSync {
            file: "commands.c",
            line: 200,
            tick: 128,
        });
        assert_eq!(window.collect_new_oos().len(), 1);
        assert_eq!(window.oos_reported, 1);
        window.play.leave();
    }
}

#[derive(Debug)]
pub struct Played {
    pub film: Vec<u8>,
    pub tick: u32,
    pub out_of_sync: usize,
    pub syncs_checked: u32,
    pub dropped: Vec<usize>,
    pub left: bool,
    pub stop: Option<String>,
    pub rng_state: u32,
    pub winning_team: Option<i16>,
}

#[cfg(not(target_arch = "wasm32"))]
fn refuse_myth2_aids(args: &Args) -> anyhow::Result<()> {
    for (given, what) in [
        (args.net_orders.is_some(), "--net-orders"),
        (args.net_load_save.is_some(), "--net-load-save"),
        (args.net_save_at.is_some(), "--net-save-at"),
        (args.net_detach_at.is_some(), "--net-detach-at"),
    ] {
        anyhow::ensure!(
            !given,
            "{what} is Myth II's: a Myth III network game has no such aid"
        );
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
pub fn lobby(args: &Args, game_dir: &Path) -> anyhow::Result<M3NetPlay> {
    lobby_with_description(args, game_dir, None)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn lobby_with_description(
    args: &Args,
    game_dir: &Path,
    custom_description: Option<GameDescription>,
) -> anyhow::Result<M3NetPlay> {
    let checksum = m3_dir_foundation_checksum(game_dir);
    let lobbied = if args.net_host.is_some() {
        let mut d = if let Some(desc) = custom_description {
            desc
        } else if args.net_description.is_some() {
            crate::net_game::host_game_description(args)?
        } else {
            mandrake_session::net::m3_host_description(
                &mandrake_session::Text(
                    args.net_name
                        .clone()
                        .unwrap_or_else(|| "Network Game".into())
                        .into_bytes(),
                ),
                &mandrake_session::Text(args.net_password.clone().unwrap_or_default().into_bytes()),
                checksum,
                None,
                PluginList::default(),
            )
        };
        crate::net_game::host_overrides(args, &mut d)?;
        crate::net_game::host_lobby(args, d, |_| Ok(()))?
    } else {
        crate::net_game::join_lobby_for_game(args, GameKind::Myth3, Some(checksum))?
    };
    let play = M3NetPlay::new(lobbied, 0)?;
    info!(
        "m3 net: game starts: net id {}, local player {} of {}, seed {:#x}, map {}",
        play.local_id,
        play.header.local_player,
        play.header.players.len(),
        play.header.initial_seed,
        play.header.mesh_tag_id
    );
    Ok(play)
}

#[cfg(not(target_arch = "wasm32"))]
fn write_headless_film(args: &Args, play: &M3NetPlay, tick: u32) -> anyhow::Result<Vec<u8>> {
    let name = String::from_utf8_lossy(M3_LAST_RECORDING_FILE);
    let data = play.film(tick, &name, None)?;
    info!(
        "m3 net: film ends at tick {tick} with {} commands recorded, local player {}",
        play.net.recorded.len(),
        play.header.local_player
    );
    if let Some(path) = &args.net_film {
        std::fs::write(path, &data)?;
        info!("m3 net: wrote {}", path.display());
    }
    Ok(data)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn run_peer(args: &Args, game_dir: &Path) -> anyhow::Result<Played> {
    run_peer_with(args, game_dir, None, |_, _, _| {})
}

#[cfg(not(target_arch = "wasm32"))]
pub fn run_peer_with(
    args: &Args,
    game_dir: &Path,
    custom_description: Option<GameDescription>,
    mut on_tick: impl FnMut(u32, &M3Sim, &mut M3NetPlay),
) -> anyhow::Result<Played> {
    refuse_myth2_aids(args)?;
    let started = Instant::now();
    let play = lobby_with_description(args, game_dir, custom_description)?;
    play_headless(args, game_dir, play, started, &mut on_tick)
}

#[cfg(not(target_arch = "wasm32"))]
fn play_headless(
    args: &Args,
    game_dir: &Path,
    mut play: M3NetPlay,
    started: Instant,
    on_tick: &mut impl FnMut(u32, &M3Sim, &mut M3NetPlay),
) -> anyhow::Result<Played> {
    let (_map, mut sim) = play.set_up(game_dir)?;
    let names: Vec<String> = play.header.players.iter().map(|p| p.name.clone()).collect();
    info!(
        "m3 net: players {names:?}, local player {}, local team {}, loaded in {} ms",
        sim.data.film.header.local_player,
        sim.local_player_team(),
        started.elapsed().as_millis()
    );
    play.map_loaded();
    let mut clock = PollClock::new(play.elapsed());
    let deadline = Duration::from_secs_f64(args.net_timeout);
    let frame = Duration::from_micros(4167);
    let mut film_bytes: Option<Vec<u8>> = None;
    let mut stopped: Option<String> = None;
    let mut dropped = Vec::new();
    let mut next_order = args.net_script_every.filter(|&n| n > 0);
    while started.elapsed() < deadline {
        let begun = Instant::now();
        let polls = if play.started && film_bytes.is_none() && stopped.is_none() {
            clock.polls(play.elapsed())
        } else {
            0
        };
        let before = sim.tick;
        let news = match play.frame(&mut sim, polls) {
            Ok((news, _)) => news,
            Err(stop) => {
                warn!("m3 net: sim stopped at tick {}: {stop}", sim.tick);
                stopped = Some(stop.to_string());
                NetNews::default()
            }
        };
        if news.started {
            info!("m3 net: game begins");
            clock = PollClock::new(play.elapsed());
        }
        if news.host_lost && !play.ended {
            let _ = write_headless_film(args, &play, sim.tick);
            anyhow::bail!("m3 net: host lost at tick {}", sim.tick);
        }
        if sim.tick != before {
            for chat in play.net.take_chats() {
                let shown = chat_shown(&sim, &chat);
                let name = usize::try_from(chat.player)
                    .ok()
                    .and_then(|p| names.get(p))
                    .cloned()
                    .unwrap_or_default();
                info!(
                    "m3 net: chat from player {} ({name}){} at tick {}: {} (shown={shown})",
                    chat.player,
                    if chat.team_only { " [team]" } else { "" },
                    sim.tick,
                    chat.message,
                );
            }
            let _ = play.net.take_sketches();
            for (player, name) in play.take_dropped(&mut sim) {
                dropped.push(player);
                info!(
                    "m3 net: player {player} ({name}) dropped at tick {}",
                    sim.tick
                );
            }
            on_tick(sim.tick, &sim, &mut play);
            if let Some(n) = next_order.filter(|&n| sim.tick >= n) {
                if let Some((kind, payload)) = scripted_orders(&sim) {
                    play.net.queue_outgoing_command(kind, &payload);
                }
                next_order = Some(n + args.net_script_every.unwrap_or(1));
            }
            if args.net_leave_at.is_some_and(|at| sim.tick >= at) && !play.is_host() {
                info!("m3 net: leaving game at tick {} (--net-leave-at)", sim.tick);
                let film = write_headless_film(args, &play, sim.tick)?;
                let played = Played {
                    film,
                    tick: sim.tick,
                    out_of_sync: play.net.out_of_sync.len(),
                    syncs_checked: play.net.syncs_checked,
                    dropped,
                    left: true,
                    stop: stopped,
                    rng_state: sim.rng.state(),
                    winning_team: sim.mp_state.winning_team,
                };
                play.leave();
                return Ok(played);
            }
        }
        let over = sim.game_over() || stopped.is_some();
        if over && film_bytes.is_none() {
            film_bytes = Some(write_headless_film(args, &play, sim.tick)?);
            play.map_over();
        }
        if play.ended || (film_bytes.is_some() && play.end_given_up()) {
            let oos = play.net.out_of_sync.len();
            info!(
                "m3 net: done at tick {}: {} received, {} sent, {} SYNCs checked, {oos} out of sync",
                sim.tick, play.received, play.sent, play.net.syncs_checked,
            );
            if play.is_host() {
                let until = Instant::now() + HOST_POSTGAME;
                while Instant::now() < until {
                    play.poll(sim.tick);
                    play.endpoint.wait(Duration::from_millis(10));
                }
            }
            let film = match film_bytes {
                Some(bytes) => bytes,
                None => write_headless_film(args, &play, sim.tick)?,
            };
            let played = Played {
                film,
                tick: sim.tick,
                out_of_sync: oos,
                syncs_checked: play.net.syncs_checked,
                dropped,
                left: false,
                stop: stopped,
                rng_state: sim.rng.state(),
                winning_team: sim.mp_state.winning_team,
            };
            play.leave();
            return Ok(played);
        }
        if let Some(rest) = frame.checked_sub(begun.elapsed()) {
            play.endpoint.wait(rest);
        }
    }
    if play.started && film_bytes.is_none() {
        let _ = write_headless_film(args, &play, sim.tick);
    }
    anyhow::bail!("m3 net: --net-timeout ran out at tick {}", sim.tick)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn run(args: &Args, game_dir: &Path) -> anyhow::Result<()> {
    if !args.headless {
        refuse_myth2_aids(args)?;
        let started = Instant::now();
        let play = lobby(args, game_dir)?;
        let net = M3NetWindow::new(args, play, started);
        return super::shell::run_m3_net_window(args, game_dir, net);
    }
    let played = run_peer(args, game_dir)?;
    println!(
        "Myth III network game: {} at tick {}: {} SYNCs checked, {} out of sync, dropped {:?}, film {} bytes",
        if played.left { "left" } else { "ended" },
        played.tick,
        played.syncs_checked,
        played.out_of_sync,
        played.dropped,
        played.film.len()
    );
    anyhow::ensure!(played.stop.is_none(), "m3 net: the Myth III sim stopped");
    anyhow::ensure!(
        played.out_of_sync == 0,
        "m3 net: {} out of sync",
        played.out_of_sync
    );
    Ok(())
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn run(_args: &Args, _game_dir: &Path) -> anyhow::Result<()> {
    anyhow::bail!("--net-host and --net-join CLI flags are not supported on wasm32")
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_rec::m3::{M3Command, M3PlayerInfo, decode_m3_command};

    fn dummy_header(local: i16) -> M3RecordingHeader {
        let player = |slot: usize, net_id: i32, name: &str| M3PlayerInfo {
            slot,
            team: -1,
            field_02: 0,
            flags: 0,
            captain: -1,
            net_id,
            name: name.to_owned(),
            team_name: String::new(),
            primary_color: [0; 3],
            secondary_color: [0; 3],
        };
        M3RecordingHeader {
            name: "test".to_owned(),
            tag_type: M3RecordingHeader::TAG_TYPE,
            tag_id: FourCC(*b"20ca"),
            version: 3,
            sub_version: 0,
            commands_offset: 0,
            end_tick: 0,
            mode: 1,
            game_type: 0,
            game_options_flags: 0,
            time_limit: 0,
            mesh_tag_id: FourCC(*b"20ca"),
            difficulty: 2,
            max_players: 16,
            team_size: -1,
            initial_seed: 1,
            planning_time: 0,
            local_player: local,
            timestamp: String::new(),
            active_plugins: Vec::new(),
            players: vec![
                player(0, 0, "Host"),
                player(1, 1, "Alpha"),
                player(2, 2, "Beta"),
            ],
            thumbnail: None,
            monster_initializers: Vec::new(),
        }
    }

    #[test]
    fn trim_dropped_updates_slots_and_local_player() {
        let mut h = dummy_header(2);
        trim_dropped(&mut h, &[1]);
        assert_eq!(
            h.players
                .iter()
                .map(|p| (p.slot, p.net_id))
                .collect::<Vec<_>>(),
            vec![(0, 0), (1, 2)]
        );
        assert_eq!(h.local_player, 1);

        let mut h2 = dummy_header(1);
        trim_dropped(&mut h2, &[1]);
        assert_eq!(h2.local_player, -1);
    }

    #[test]
    fn encode_rename_and_sync_formation_round_trip() {
        let mut net = NetGame::new(0, 0);
        queue_rename(&mut net, 10042, "Connacht");
        let fields = [
            1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
        ];
        queue_sync_formation(&mut net, &fields);
        let pkts = net.take_outgoing_commands();
        assert_eq!(pkts.len(), 2);
        match decode_m3_command(&pkts[0]) {
            Some(M3Command::Rename(r)) => {
                assert_eq!(r.unit_id, 10042);
                assert_eq!(r.name, "Connacht");
            }
            other => panic!("expected Rename, got {other:?}"),
        }
        match decode_m3_command(&pkts[1]) {
            Some(M3Command::SyncFormation(got)) => assert_eq!(got, fields),
            other => panic!("expected SyncFormation, got {other:?}"),
        }
    }
}
