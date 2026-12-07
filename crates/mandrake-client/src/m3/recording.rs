use std::path::PathBuf;

use mandrake_m3_sim::{M3PlayerCommand, M3Sim};
use mandrake_rec::command::{
    AttackLocationCommand, CommandPacket, CommandPayload, CommandType, GeneralCommand,
    MovementCommand, PickUpCommand, TargetCommand, TickCommands, Waypoint,
};
use mandrake_rec::m3::{
    M3_WIRE_OBJECT_ACTIVATION, M3_WIRE_ROTATION, M3PlayerInfo, M3Recording, M3RecordingHeader,
    M3Thumbnail,
};
use tracing::{info, warn};

pub(super) struct M3LiveRecorder {
    pub(super) header: M3RecordingHeader,
    pub(super) tick_commands: Vec<TickCommands>,
    pub(super) last_checkpoint_tick: u32,
    pub(super) last_recording_dir: Option<PathBuf>,
    pub(super) pending_write: Option<std::thread::JoinHandle<()>>,
}

impl Drop for M3LiveRecorder {
    fn drop(&mut self) {
        self.join_pending_write();
    }
}

impl M3LiveRecorder {
    pub(super) fn default_solo_players() -> Vec<M3PlayerInfo> {
        vec![
            M3PlayerInfo {
                slot: 0,
                team: 0,
                field_02: 0,
                flags: 0,
                captain: -1,
                net_id: 0,
                name: "Light".to_owned(),
                team_name: String::new(),
                primary_color: [0xffff, 0xffff, 0xffff],
                secondary_color: [0xffff, 0xffff, 0xffff],
            },
            M3PlayerInfo {
                slot: 1,
                team: 1,
                field_02: 1,
                flags: 0,
                captain: -1,
                net_id: 0,
                name: "Dark".to_owned(),
                team_name: String::new(),
                primary_color: [0x4000, 0x4000, 0x4000],
                secondary_color: [0x4000, 0x4000, 0x4000],
            },
            M3PlayerInfo {
                slot: 2,
                team: 2,
                field_02: 1,
                flags: 0,
                captain: -1,
                net_id: 0,
                name: "Neutral".to_owned(),
                team_name: String::new(),
                primary_color: [0x4000, 0x0000, 0x0000],
                secondary_color: [0x4000, 0x0000, 0x0000],
            },
        ]
    }

    pub(super) fn new_solo(sim: &M3Sim, last_recording_dir: Option<PathBuf>) -> Option<Self> {
        let mesh_id = sim.data.film.header.mesh_tag_id;
        if mesh_id == mandrake_session::m3::M3_TRAINING_LEVEL {
            return None;
        }
        let header = M3RecordingHeader {
            name: "Last Recording".to_owned(),
            tag_type: M3RecordingHeader::TAG_TYPE,
            tag_id: mesh_id,
            version: 3,
            sub_version: 0,
            commands_offset: M3RecordingHeader::FIXED_HEADER_SIZE as u32,
            end_tick: 0,
            mode: 2,
            game_type: 13,
            game_options_flags: sim.data.film.header.game_options_flags,
            time_limit: 0,
            mesh_tag_id: mesh_id,
            difficulty: sim.difficulty,
            max_players: 16,
            team_size: -1,
            initial_seed: sim.data.film.header.initial_seed,
            planning_time: 0,
            local_player: 0,
            timestamp: crate::m3_menu::current_m3_timestamp(),
            active_plugins: sim.data.film.header.active_plugins.clone(),
            players: Self::default_solo_players(),
            thumbnail: None,
            monster_initializers: sim.data.film.header.monster_initializers.clone(),
        };
        Some(Self {
            header,
            tick_commands: Vec::new(),
            last_checkpoint_tick: 0,
            last_recording_dir,
            pending_write: None,
        })
    }

    pub(super) fn from_restored(sim: &M3Sim, last_recording_dir: Option<PathBuf>) -> Option<Self> {
        let mesh_id = sim.data.film.header.mesh_tag_id;
        if mesh_id == mandrake_session::m3::M3_TRAINING_LEVEL {
            return None;
        }
        let mut header = sim.data.film.header.clone();
        header.name = "Last Recording".to_owned();
        header.tag_type = M3RecordingHeader::TAG_TYPE;
        header.sub_version = 0;
        header.thumbnail = None;
        if header.players.is_empty() {
            header.players = Self::default_solo_players();
        }
        Some(Self {
            header,
            tick_commands: sim.data.film.tick_commands.clone(),
            last_checkpoint_tick: sim.tick,
            last_recording_dir,
            pending_write: None,
        })
    }

    pub(super) fn push_packet(&mut self, packet: CommandPacket) {
        if let Some(last) = self.tick_commands.last_mut()
            && last.tick == packet.tick
        {
            last.commands.push(packet);
            return;
        }
        let tick = packet.tick;
        self.tick_commands.push(TickCommands {
            tick,
            commands: vec![packet],
        });
    }

    pub(super) fn record_player_command(&mut self, tick: u32, cmd: &M3PlayerCommand, sim: &M3Sim) {
        let ids_u16 = |ids: &[i16]| -> Vec<u16> { ids.iter().map(|&id| id as u16).collect() };
        let packet = match cmd {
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
                CommandPacket {
                    tick,
                    player_index: 0,
                    command_type: CommandType::Movement,
                    payload: CommandPayload::Movement(MovementCommand {
                        flags,
                        formation: *formation,
                        facing: f,
                        unit_ids: ids_u16(unit_ids),
                        waypoints: waypoints
                            .iter()
                            .map(|&(x, y)| Waypoint {
                                x,
                                y,
                                facing_x: 0,
                                facing_y: 0,
                            })
                            .collect(),
                    }),
                    raw_payload: Vec::new(),
                }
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
                CommandPacket {
                    tick,
                    player_index: 0,
                    command_type: CommandType::Movement,
                    payload: CommandPayload::Movement(MovementCommand {
                        flags: 0x58,
                        formation: *formation,
                        facing,
                        unit_ids: ids_u16(unit_ids),
                        waypoints: Vec::new(),
                    }),
                    raw_payload: Vec::new(),
                }
            }
            M3PlayerCommand::Attack {
                unit_ids,
                target_ids,
            } => CommandPacket {
                tick,
                player_index: 0,
                command_type: CommandType::Target,
                payload: CommandPayload::Target(TargetCommand {
                    flags: 0,
                    unit_ids: ids_u16(unit_ids),
                    target_ids: ids_u16(target_ids),
                }),
                raw_payload: Vec::new(),
            },
            M3PlayerCommand::AttackLocation {
                unit_ids,
                target,
                special,
            } => CommandPacket {
                tick,
                player_index: 0,
                command_type: CommandType::AttackLocation,
                payload: CommandPayload::AttackLocation(AttackLocationCommand {
                    flags: u16::from(*special),
                    target_x: target[0],
                    target_y: target[1],
                    target_z: target[2],
                    unit_ids: ids_u16(unit_ids),
                }),
                raw_payload: Vec::new(),
            },
            M3PlayerCommand::Stop { unit_ids } => CommandPacket {
                tick,
                player_index: 0,
                command_type: CommandType::General,
                payload: CommandPayload::General(GeneralCommand {
                    action: mandrake_m3_sim::commands::GENERAL_ACTION_STOP,
                    unit_ids: ids_u16(unit_ids),
                }),
                raw_payload: Vec::new(),
            },
            M3PlayerCommand::Scatter { unit_ids } => CommandPacket {
                tick,
                player_index: 0,
                command_type: CommandType::General,
                payload: CommandPayload::General(GeneralCommand {
                    action: mandrake_m3_sim::commands::GENERAL_ACTION_SCATTER,
                    unit_ids: ids_u16(unit_ids),
                }),
                raw_payload: Vec::new(),
            },
            M3PlayerCommand::Guard { unit_ids } => CommandPacket {
                tick,
                player_index: 0,
                command_type: CommandType::General,
                payload: CommandPayload::General(GeneralCommand {
                    action: mandrake_m3_sim::commands::GENERAL_ACTION_GUARD,
                    unit_ids: ids_u16(unit_ids),
                }),
                raw_payload: Vec::new(),
            },
            M3PlayerCommand::Retreat { unit_ids } => CommandPacket {
                tick,
                player_index: 0,
                command_type: CommandType::General,
                payload: CommandPayload::General(GeneralCommand {
                    action: mandrake_m3_sim::commands::GENERAL_ACTION_RETREAT,
                    unit_ids: ids_u16(unit_ids),
                }),
                raw_payload: Vec::new(),
            },
            M3PlayerCommand::Special {
                unit_ids,
                target_id,
                target_pos,
            } => {
                if let Some(tid) = target_id {
                    CommandPacket {
                        tick,
                        player_index: 0,
                        command_type: CommandType::Target,
                        payload: CommandPayload::Target(TargetCommand {
                            flags: 2,
                            unit_ids: ids_u16(unit_ids),
                            target_ids: vec![*tid as u16],
                        }),
                        raw_payload: Vec::new(),
                    }
                } else if let Some(pos) = target_pos {
                    CommandPacket {
                        tick,
                        player_index: 0,
                        command_type: CommandType::AttackLocation,
                        payload: CommandPayload::AttackLocation(AttackLocationCommand {
                            flags: 1,
                            target_x: pos[0],
                            target_y: pos[1],
                            target_z: pos[2],
                            unit_ids: ids_u16(unit_ids),
                        }),
                        raw_payload: Vec::new(),
                    }
                } else {
                    CommandPacket {
                        tick,
                        player_index: 0,
                        command_type: CommandType::General,
                        payload: CommandPayload::General(GeneralCommand {
                            action: mandrake_m3_sim::commands::GENERAL_ACTION_SPECIAL,
                            unit_ids: ids_u16(unit_ids),
                        }),
                        raw_payload: Vec::new(),
                    }
                }
            }
            M3PlayerCommand::PickUp {
                unit_ids,
                object_index,
                object_identifier,
            } => CommandPacket {
                tick,
                player_index: 0,
                command_type: CommandType::PickUp,
                payload: CommandPayload::PickUp(PickUpCommand {
                    flags: 0,
                    object_index: *object_index,
                    object_identifier: *object_identifier,
                    unit_ids: ids_u16(unit_ids),
                }),
                raw_payload: Vec::new(),
            },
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
                raw.extend_from_slice(&(unit_ids.len() as i16).to_be_bytes());
                for &uid in unit_ids {
                    raw.extend_from_slice(&(uid as u16).to_be_bytes());
                }
                CommandPacket::parse(tick, 0, M3_WIRE_OBJECT_ACTIVATION, &raw)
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
                raw.extend_from_slice(&(unit_ids.len() as i16).to_be_bytes());
                for &uid in unit_ids {
                    raw.extend_from_slice(&(uid as u16).to_be_bytes());
                }
                CommandPacket::parse(tick, 0, M3_WIRE_ROTATION, &raw)
            }
            M3PlayerCommand::Taunt { unit_ids } => CommandPacket {
                tick,
                player_index: 0,
                command_type: CommandType::General,
                payload: CommandPayload::General(GeneralCommand {
                    action: mandrake_m3_sim::commands::GENERAL_ACTION_TAUNT,
                    unit_ids: ids_u16(unit_ids),
                }),
                raw_payload: Vec::new(),
            },
        };
        self.push_packet(packet);
    }

    pub(super) fn record_sync(&mut self, tick: u32, rng_state: u32) {
        self.push_packet(CommandPacket {
            tick,
            player_index: 0,
            command_type: CommandType::Sync,
            payload: mandrake_rec::writer::sync_command(rng_state, tick),
            raw_payload: Vec::new(),
        });
    }

    pub(super) fn snapshot_recording(
        &self,
        end_tick: u32,
        thumbnail: Option<M3Thumbnail>,
    ) -> M3Recording {
        let mut header = self.header.clone();
        header.end_tick = end_tick;
        header.timestamp = crate::m3_menu::current_m3_timestamp();
        header.thumbnail = thumbnail.or_else(|| Some(M3Thumbnail::black()));
        M3Recording {
            header,
            tick_commands: self.tick_commands.clone(),
        }
    }

    pub(super) fn join_pending_write(&mut self) {
        if let Some(handle) = self.pending_write.take() {
            let _ = handle.join();
        }
    }

    pub(super) fn write_last_recording(
        &mut self,
        end_tick: u32,
        thumbnail: Option<M3Thumbnail>,
    ) -> Option<PathBuf> {
        self.join_pending_write();
        let dir = self.last_recording_dir.as_deref()?;
        let rec = self.snapshot_recording(end_tick, thumbnail);
        match crate::m3_menu::write_m3_last_recording(dir, &rec) {
            Ok(path) => {
                self.last_checkpoint_tick = end_tick;
                info!(
                    "Myth III recording: wrote {} at tick {end_tick}",
                    path.display()
                );
                Some(path)
            }
            Err(e) => {
                warn!("Myth III recording: failed to write Last Recording: {e}");
                None
            }
        }
    }

    pub(super) fn write_last_recording_async(
        &mut self,
        end_tick: u32,
        thumbnail: Option<M3Thumbnail>,
    ) {
        let Some(dir) = self.last_recording_dir.clone() else {
            return;
        };
        if let Some(handle) = self.pending_write.as_ref() {
            if !handle.is_finished() {
                return;
            }
            self.join_pending_write();
        }
        let rec = self.snapshot_recording(end_tick, thumbnail);
        self.last_checkpoint_tick = end_tick;
        match std::thread::Builder::new()
            .name("m3-rec-writer".to_owned())
            .spawn(
                move || match crate::m3_menu::write_m3_last_recording(&dir, &rec) {
                    Ok(path) => {
                        info!(
                            "Myth III recording: wrote {} at tick {end_tick}",
                            path.display()
                        );
                    }
                    Err(e) => {
                        warn!("Myth III recording: failed to write Last Recording: {e}");
                    }
                },
            ) {
            Ok(handle) => {
                self.pending_write = Some(handle);
            }
            Err(e) => {
                warn!("Myth III recording: failed to spawn writer thread: {e}");
            }
        }
    }

    pub(super) fn maybe_checkpoint(&mut self, tick: u32) {
        if self.last_recording_dir.is_some()
            && tick
                >= self
                    .last_checkpoint_tick
                    .saturating_add(crate::app::recording::CHECKPOINT_TICKS)
        {
            self.write_last_recording_async(tick, None);
        }
    }
}
