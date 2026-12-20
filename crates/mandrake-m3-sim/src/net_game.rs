use std::collections::VecDeque;
use std::path::Path;

use mandrake_rec::command::{CommandPacket, TickCommands};
use mandrake_rec::m3::{
    M3_WIRE_ALLY, M3_WIRE_CHAT, M3_WIRE_DETACH, M3_WIRE_NULL, M3_WIRE_SKETCH, M3_WIRE_SYNC,
    M3_WIRE_UNIT_ADJUSTMENT, M3Recording, M3RecordingHeader, encode_m3_ally_payload,
    encode_m3_chat_payload, encode_m3_detach_payload, encode_m3_sketch_payload,
    encode_m3_unit_adjustment_payload,
};
use mandrake_tag::TagArchive;
use mandrake_tag::m3::open_m3_tags;

use crate::{M3Data, M3Sim, SYNC_SNAPSHOT_MASK, Stop};

pub const GAME_SPEEDS: [i16; 10] = [0, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096];
pub const NORMAL_SPEED_INDEX: i16 = 5;
pub const MAX_TICKS_PER_FRAME: [i16; 4] = [4, 30, 4, 4];
pub const NET_LEAD: i16 = 5;
pub const NET_LEAD_STEP: i16 = 2;
pub const NET_STARVATIONS: i16 = 12;
pub const NET_WINDOW: i32 = 600;
pub const SYNC_RESET: i32 = 0xaa;
pub const INCOMING_QUEUE_SIZE: i32 = 0x3000;
pub const NOBODY: u8 = 0xff;
pub const PLANNING_COMMAND_MASK: u32 = 0x27c;

const COMMAND_HEADER: i32 = 8;
const MAX_OUT_OF_SYNC_REPORTS: usize = 64;

pub const SOURCE_MYTH: &str = "myth.c";
pub const SOURCE_MONSTER_COMMANDS: &str = "monster_commands.c";
pub const SOURCE_COMMANDS: &str = "commands.c";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutOfSync {
    pub file: &'static str,
    pub line: u32,
    pub tick: u32,
}

impl OutOfSync {
    pub fn line_text(&self) -> String {
        format!("OOS occurred at line {} in {}", self.line, self.file)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3ChatEvent {
    pub tick: u32,
    pub player: i8,
    pub team_only: bool,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3SketchEvent {
    pub tick: u32,
    pub player: i8,
    pub flags: u16,
    pub points: Vec<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GateStep {
    pub bodies: i32,
    pub requested: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetGate {
    pub mode: i16,
    pub local_time: i32,
    pub speed_index: i16,
    pub max_ticks: i16,
    pub remainder: i16,
    pub fill: bool,
    pub lead: i16,
    pub window_start: i16,
    pub starvations: i16,
}

impl NetGate {
    pub fn new_map(mode: i16) -> Self {
        Self {
            mode,
            local_time: 0,
            speed_index: NORMAL_SPEED_INDEX,
            max_ticks: MAX_TICKS_PER_FRAME[mode.clamp(0, 3) as usize],
            remainder: 0,
            fill: false,
            lead: NET_LEAD,
            window_start: 0,
            starvations: 0,
        }
    }

    fn speed(&self) -> i32 {
        i32::from(GAME_SPEEDS[self.speed_index.clamp(0, 9) as usize])
    }

    pub fn frame(&mut self, polls: i16, tick: u32, horizon: u32, paused: bool) -> Option<GateStep> {
        self.local_time += i32::from(polls);
        let total = self.speed() * i32::from(polls) + i32::from(self.remainder);
        let requested = i32::from((total >> 8) as i16);
        self.remainder = (total & 0xff) as i16;
        if requested < 1 {
            return None;
        }
        let mut available = horizon as i32 - tick as i32;
        let lead = i32::from(self.lead);
        if self.fill {
            if available < lead {
                available = 0;
            } else {
                self.fill = false;
            }
        }
        let bodies = if requested < available && lead <= available {
            if requested < available - lead {
                available - lead
            } else {
                requested
            }
        } else if available < requested {
            available
        } else {
            requested
        };
        if bodies == 0 && self.mode != 0 && !self.fill {
            if i32::from(self.window_start) + NET_WINDOW < self.local_time {
                self.window_start = self.local_time as i16;
                self.starvations = 0;
            }
            self.starvations += 1;
            if self.starvations >= NET_STARVATIONS {
                self.lead += NET_LEAD_STEP;
                self.window_start = self.local_time as i16;
                self.starvations = 0;
            }
            self.fill = true;
        }
        let cap = if self.speed_index < 6 {
            i32::from(self.max_ticks)
        } else {
            i32::from(((self.speed() * i32::from(self.max_ticks)) >> 8) as i16)
        };
        let mut bodies = bodies.min(cap);
        let mut requested = requested.min(cap);
        if paused {
            bodies = 0;
            requested = 0;
        }
        Some(GateStep { bodies, requested })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandQueue {
    size: i32,
    read: i32,
    write: i32,
    wrap: i32,
    records: VecDeque<CommandPacket>,
}

fn record_size(p: &CommandPacket) -> i32 {
    COMMAND_HEADER + p.raw_payload.len() as i32
}

impl CommandQueue {
    pub fn new(size: i32) -> Self {
        Self {
            size,
            read: 0,
            write: 0,
            wrap: 0,
            records: VecDeque::new(),
        }
    }

    pub fn push(&mut self, p: CommandPacket) -> bool {
        let len = record_size(&p);
        let (next_write, next_wrap, fits) = if self.read <= self.write {
            let fits_in_tail = if self.read == 0 {
                self.write.checked_add(len).is_some_and(|w| w < self.size)
            } else {
                self.write.checked_add(len).is_some_and(|w| w <= self.size)
            };
            if fits_in_tail {
                (self.write + len, self.wrap, true)
            } else if self.read > 0 && len < self.read {
                (len, self.write, true)
            } else {
                (self.write, self.wrap, false)
            }
        } else if self.write.checked_add(len).is_some_and(|w| w < self.read) {
            (self.write + len, self.wrap, true)
        } else {
            (self.write, self.wrap, false)
        };
        if fits {
            self.wrap = next_wrap;
            self.write = next_write;
            self.records.push_back(p);
            true
        } else {
            false
        }
    }

    pub fn pop(&mut self, tick: u32) -> Option<CommandPacket> {
        if self.write < self.read && self.wrap <= self.read {
            self.read = 0;
        }
        if self.read == self.write {
            return None;
        }
        let front = self.records.front()?;
        if front.tick as i32 > tick as i32 {
            return None;
        }
        self.read += record_size(front);
        self.records.pop_front()
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetGame {
    pub local_net_id: i16,
    pub horizon: u32,
    pub sync_counter: i32,
    pub gate: NetGate,
    pub incoming: CommandQueue,
    pub outgoing: Vec<CommandPacket>,
    pub recorded: Vec<CommandPacket>,
    pub out_of_sync_flag: bool,
    pub out_of_sync: Vec<OutOfSync>,
    pub console_error: Option<i16>,
    pub syncs_checked: u32,
    pub chats: Vec<M3ChatEvent>,
    pub sketches: Vec<M3SketchEvent>,
}

impl NetGame {
    pub fn new(local_net_id: i16, sync_counter: i32) -> Self {
        Self {
            local_net_id,
            horizon: 0,
            sync_counter,
            gate: NetGate::new_map(1),
            incoming: CommandQueue::new(INCOMING_QUEUE_SIZE),
            outgoing: Vec::new(),
            recorded: Vec::new(),
            out_of_sync_flag: false,
            out_of_sync: Vec::new(),
            console_error: None,
            syncs_checked: 0,
            chats: Vec::new(),
            sketches: Vec::new(),
        }
    }

    pub fn is_host(&self) -> bool {
        self.local_net_id == 0
    }

    pub fn sync_counter(&self) -> i32 {
        self.sync_counter
    }

    pub fn take_chats(&mut self) -> Vec<M3ChatEvent> {
        std::mem::take(&mut self.chats)
    }

    pub fn take_sketches(&mut self) -> Vec<M3SketchEvent> {
        std::mem::take(&mut self.sketches)
    }

    pub fn game_is_out_of_sync(&mut self, file: &'static str, line: u32, tick: u32) {
        if self.console_error.is_none() {
            self.console_error = Some(0);
        }
        self.out_of_sync_flag = true;
        if self.out_of_sync.len() < MAX_OUT_OF_SYNC_REPORTS {
            self.out_of_sync.push(OutOfSync { file, line, tick });
        }
    }

    pub fn queue_incoming_command(&mut self, packet: CommandPacket) {
        let tick = packet.tick;
        if packet.command_type.to_u8() != M3_WIRE_NULL {
            self.recorded.push(packet.clone());
        }
        if !self.incoming.push(packet) && !self.out_of_sync_flag {
            self.game_is_out_of_sync(SOURCE_COMMANDS, 0xb4, tick);
        }
        if self.horizon as i32 <= tick as i32 {
            self.horizon = tick;
        }
    }

    pub fn queue_outgoing_command(&mut self, command_type: u8, raw_payload: &[u8]) {
        self.outgoing
            .push(CommandPacket::parse(0, NOBODY, command_type, raw_payload));
    }

    pub fn queue_chat(&mut self, team_only: bool, message: &str) {
        let payload = encode_m3_chat_payload(u16::from(team_only), message);
        self.queue_outgoing_command(M3_WIRE_CHAT, &payload);
    }

    pub fn queue_detach(&mut self, flags: u16, target_player: i16, unit_ids: &[u16]) {
        let payload = encode_m3_detach_payload(flags, target_player, unit_ids);
        self.queue_outgoing_command(M3_WIRE_DETACH, &payload);
    }

    pub fn queue_unit_adjustment(&mut self, counts: &[i16]) {
        let payload = encode_m3_unit_adjustment_payload(0, counts);
        self.queue_outgoing_command(M3_WIRE_UNIT_ADJUSTMENT, &payload);
    }

    pub fn queue_ally(&mut self, team: i16, other_team: i16) {
        let payload = encode_m3_ally_payload(team, other_team);
        self.queue_outgoing_command(M3_WIRE_ALLY, &payload);
    }

    pub fn queue_sketch(&mut self, flags: u16, points: &[u16]) {
        let payload = encode_m3_sketch_payload(flags, points);
        self.queue_outgoing_command(M3_WIRE_SKETCH, &payload);
    }

    pub fn take_outgoing_commands(&mut self) -> Vec<CommandPacket> {
        std::mem::take(&mut self.outgoing)
    }

    pub fn count_down_sync(&mut self, requested: i32, sample: (u32, u32)) {
        self.sync_counter -= requested;
        if self.sync_counter < 0 {
            if self.is_host() {
                let (tick, seed) = sample;
                let mut payload = [0u8; 12];
                payload[4..8].copy_from_slice(&seed.to_be_bytes());
                payload[8..12].copy_from_slice(&tick.to_be_bytes());
                self.queue_outgoing_command(M3_WIRE_SYNC, &payload);
            }
            self.sync_counter = SYNC_RESET;
        }
    }

    pub fn frame(
        &mut self,
        sim: &mut M3Sim,
        polls: i16,
        paused: bool,
        poll: impl FnOnce(&mut NetGame),
    ) -> Result<Option<GateStep>, Stop> {
        self.frame_with_before_body(sim, polls, paused, poll, |_, _, _| {})
    }

    pub fn frame_with_before_body(
        &mut self,
        sim: &mut M3Sim,
        polls: i16,
        paused: bool,
        poll: impl FnOnce(&mut NetGame),
        mut before_body: impl FnMut(&M3Sim, usize, usize),
    ) -> Result<Option<GateStep>, Stop> {
        let Some(step) = self.gate.frame(polls, sim.tick, self.horizon, paused) else {
            return Ok(None);
        };
        let sample = (sim.sync_tick, sim.sync_seed);
        self.count_down_sync(step.requested, sample);
        poll(self);
        if (step.bodies < 0 || (self.horizon as i64) < sim.tick as i64 + i64::from(step.bodies))
            && !self.out_of_sync_flag
        {
            self.game_is_out_of_sync(SOURCE_MYTH, 0x333, sim.tick);
        }
        let total_bodies = step.bodies.max(0) as usize;
        for body_index in 0..total_bodies {
            if sim.game_over() {
                break;
            }
            before_body(sim, body_index, total_bodies);
            self.body(sim)?;
        }
        Ok(Some(step))
    }

    pub fn body(&mut self, sim: &mut M3Sim) -> Result<(), Stop> {
        let t = sim.tick;
        if t != 0 && (t & SYNC_SNAPSHOT_MASK) == 0 {
            sim.sync_tick = t;
            sim.sync_seed = sim.rng.state();
        }
        let players = sim.data.film.header.players.len();
        let mut commands = Vec::new();
        while let Some(c) = self.incoming.pop(t) {
            if c.tick != t {
                self.game_is_out_of_sync(SOURCE_MONSTER_COMMANDS, 0x5c, t);
            }
            let player = c.player_index as i8;
            let from_a_player = player == -1 || (player >= 0 && (player as usize) < players);
            match c.command_type.to_u8() {
                M3_WIRE_NULL => {}
                M3_WIRE_SYNC if from_a_player => self.verify_sync(sim, &c.raw_payload),
                M3_WIRE_SYNC => {}
                _ => commands.push(c),
            }
        }
        sim.step_with_commands(&commands)?;
        self.chats.extend(sim.take_chats());
        self.sketches.extend(sim.take_sketches());
        Ok(())
    }

    fn verify_sync(&mut self, sim: &mut M3Sim, payload: &[u8]) {
        if payload.len() < 12 {
            if !self.out_of_sync_flag {
                self.game_is_out_of_sync(SOURCE_MONSTER_COMMANDS, 0x2d0, sim.tick);
            }
            return;
        }
        let remote_seed = u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]);
        let remote_tick = u32::from_be_bytes([payload[8], payload[9], payload[10], payload[11]]);
        self.syncs_checked += 1;
        sim.last_sync_tick = Some(sim.tick);
        if remote_tick == sim.sync_tick {
            if remote_seed != sim.sync_seed {
                if !self.out_of_sync_flag {
                    self.game_is_out_of_sync(SOURCE_MONSTER_COMMANDS, 0x2d1, sim.tick);
                }
            } else {
                sim.sync_checks_passed += 1;
            }
        }
    }

    pub fn to_recording(&self, header: &M3RecordingHeader, end_tick: u32) -> M3Recording {
        let mut out_header = header.clone();
        out_header.end_tick = end_tick;
        out_header.mode = 1;
        let mut tick_commands: Vec<TickCommands> = Vec::new();
        for pkt in &self.recorded {
            if let Some(last) = tick_commands.last_mut()
                && last.tick == pkt.tick
            {
                last.commands.push(pkt.clone());
            } else {
                tick_commands.push(TickCommands {
                    tick: pkt.tick,
                    commands: vec![pkt.clone()],
                });
            }
        }
        M3Recording {
            header: out_header,
            tick_commands,
        }
    }
}

impl M3Sim {
    pub fn new_network(archive: &TagArchive, header: M3RecordingHeader) -> Result<Self, Stop> {
        let data = M3Data::load_network(archive, header)?;
        Ok(Self::from_data(data, false))
    }

    pub fn new_network_from_dir(game_dir: &Path, header: M3RecordingHeader) -> Result<Self, Stop> {
        let archive = open_m3_tags(game_dir)
            .map_err(|e| Stop::new(0, format!("data: open archives: {e}")))?;
        Self::new_network(&archive, header)
    }
}

#[cfg(test)]
mod queue_tests {
    use super::*;

    fn packet(tick: u32, payload_len: usize) -> CommandPacket {
        CommandPacket::parse(tick, 0, M3_WIRE_NULL, &vec![0u8; payload_len])
    }

    #[test]
    fn command_queue_rejects_wrap_when_read_is_zero_without_stalling_pop() {
        let mut q = CommandQueue::new(32);
        assert!(q.push(packet(1, 4)));
        assert!(q.push(packet(2, 4)));
        assert!(!q.push(packet(3, 4)));
        assert_eq!(q.len(), 2);

        let p1 = q.pop(10).expect("first packet must not stall");
        let p2 = q.pop(10).expect("second packet must not stall");
        assert_eq!(p1.tick, 1);
        assert_eq!(p2.tick, 2);
        assert!(q.pop(10).is_none());
    }

    #[test]
    fn command_queue_wraps_cleanly_when_read_has_advanced() {
        let mut q = CommandQueue::new(32);
        assert!(q.push(packet(1, 4)));
        assert!(q.push(packet(2, 4)));
        assert_eq!(q.pop(10).unwrap().tick, 1);

        assert!(q.push(packet(3, 3)));
        assert!(!q.push(packet(4, 4)));

        assert_eq!(q.pop(10).unwrap().tick, 2);
        assert_eq!(q.pop(10).unwrap().tick, 3);
        assert!(q.pop(10).is_none());
    }

    fn minimal_network_sim() -> M3Sim {
        use mandrake_common::FourCC;
        use mandrake_tag::m3::M3MeshTag;
        use mandrake_tag::tfl::GorTagHeader;

        let mesh_id = FourCC(*b"01yu");
        let cell_bytes = 1024 * 32;
        let mut raw = vec![0u8; M3MeshTag::HEADER_SIZE + cell_bytes];
        raw[0x08..0x0a].copy_from_slice(&1u16.to_be_bytes());
        raw[0x0a..0x0c].copy_from_slice(&1u16.to_be_bytes());
        raw[0x18..0x1c].copy_from_slice(&(M3MeshTag::HEADER_SIZE as u32).to_be_bytes());
        raw[0x1c..0x20].copy_from_slice(&(cell_bytes as u32).to_be_bytes());

        let header_tag = GorTagHeader {
            name: "test".to_owned(),
            name_bytes: [0u8; 32],
            group: FourCC(*b"mesh"),
            id: mesh_id,
            reserved: 0,
            version: 1,
            unknown_2c: 0,
            flags: 0,
            offset: 0,
            size: raw.len() as u32,
            user_data: 0,
        };
        let archive = TagArchive::from_tfl_tags("test", vec![(header_tag, raw)]);
        let header = M3RecordingHeader {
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
        };
        M3Sim::new_network(&archive, header).expect("synthetic network sim")
    }

    #[test]
    fn frame_with_before_body_reports_index_total_and_sim_tick() {
        let mut sim = minimal_network_sim();
        let mut net = NetGame::new(0, 0);

        net.horizon = 5;
        let mut seen = Vec::new();
        let step = net
            .frame_with_before_body(
                &mut sim,
                1,
                false,
                |_| {},
                |s, body_index, total_bodies| {
                    seen.push((s.tick, body_index, total_bodies));
                },
            )
            .expect("single-body frame")
            .expect("gate step");
        assert_eq!(step.bodies, 1);
        assert_eq!(seen, vec![(0, 0, 1)]);
        assert_eq!(sim.tick, 1);

        net.horizon = 9;
        seen.clear();
        let step = net
            .frame_with_before_body(
                &mut sim,
                1,
                false,
                |_| {},
                |s, body_index, total_bodies| {
                    seen.push((s.tick, body_index, total_bodies));
                },
            )
            .expect("multi-body frame")
            .expect("gate step");
        assert_eq!(step.bodies, 3);
        assert_eq!(seen, vec![(1, 0, 3), (2, 1, 3), (3, 2, 3)]);
        assert_eq!(sim.tick, 4);
    }
}
