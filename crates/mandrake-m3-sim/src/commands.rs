use mandrake_common::Stop;
use mandrake_math::engine::trig_tables;
use mandrake_rec::command::CommandPacket;
use mandrake_rec::m3::{M3Command, decode_m3_command};

use crate::M3Sim;
use crate::data::{
    ATTACK_FLAG_ALWAYS_IN_RANGE, ATTACK_FLAG_USES_AMMO, ATTACK_FLAG3C_FRIENDLY, MonsterAttackDef,
};
use crate::formations::set_monster_waypoints;
use crate::monsters::{
    ACTION_ACTION_16, MONS_FLAG_HAS_TARGET, MONS_FLAG_INACTIVE, MONS_FLAG_STOP,
    MONS_FLAG_UNCONTROLLABLE, MONS_FLAG_USER_CONTROLLED, distance_2d, make_monster_celebrate,
    make_monster_taunt, set_monster_activate_object_index, set_monster_pick_up_object_index,
};
use crate::physics::{OBJ_FLAG_INACTIVE, m3_arctangent as arctangent};

pub const SITE_SYNC_MISMATCH: u32 = 100;

pub const GENERAL_ACTION_STOP: u16 = 0;
pub const GENERAL_ACTION_SCATTER: u16 = 1;
pub const GENERAL_ACTION_RETREAT: u16 = 2;
pub const GENERAL_ACTION_SPECIAL: u16 = 3;
pub const GENERAL_ACTION_GUARD: u16 = 4;
pub const GENERAL_ACTION_TAUNT: u16 = 5;
pub const GENERAL_ACTION_CELEBRATE: u16 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum M3SpecialAbilityKind {
    None,
    Instant,
    Targeted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum M3PlayerCommand {
    Move {
        unit_ids: Vec<i16>,
        waypoints: Vec<(i32, i32)>,
        formation: i16,
        facing: Option<u16>,
    },
    Attack {
        unit_ids: Vec<i16>,
        target_ids: Vec<i16>,
    },
    AttackLocation {
        unit_ids: Vec<i16>,
        target: [i32; 3],
        special: bool,
    },
    Stop {
        unit_ids: Vec<i16>,
    },
    Scatter {
        unit_ids: Vec<i16>,
    },
    Guard {
        unit_ids: Vec<i16>,
    },
    Formation {
        unit_ids: Vec<i16>,
        formation: i16,
    },
    Retreat {
        unit_ids: Vec<i16>,
    },
    Special {
        unit_ids: Vec<i16>,
        target_id: Option<i16>,
        target_pos: Option<[i32; 3]>,
    },
    PickUp {
        unit_ids: Vec<i16>,
        object_index: i16,
        object_identifier: i16,
    },
    ObjectActivation {
        unit_ids: Vec<i16>,
        object_index: i16,
        object_identifier: i16,
        activate: bool,
    },
    Rotate {
        unit_ids: Vec<i16>,
        delta_angle: i16,
        pivot: (i32, i32),
        flags: u16,
    },
    Taunt {
        unit_ids: Vec<i16>,
    },
}

impl M3Sim {
    pub fn push_player_command(&mut self, cmd: M3PlayerCommand) {
        self.pending_player_commands.push(cmd);
    }

    pub fn push_command(&mut self, cmd: M3PlayerCommand) {
        self.push_player_command(cmd);
    }

    pub(crate) fn execute_player_command(&mut self, cmd: M3PlayerCommand) {
        match cmd {
            M3PlayerCommand::Move {
                unit_ids,
                waypoints,
                formation,
                facing,
            } => self.issue_move(&unit_ids, &waypoints, formation, facing),
            M3PlayerCommand::Attack {
                unit_ids,
                target_ids,
            } => self.issue_attack(&unit_ids, &target_ids),
            M3PlayerCommand::AttackLocation {
                unit_ids,
                target,
                special,
            } => self.issue_attack_location(&unit_ids, target, special),
            M3PlayerCommand::Stop { unit_ids } => self.issue_stop(&unit_ids),
            M3PlayerCommand::Scatter { unit_ids } => self.issue_scatter(&unit_ids),
            M3PlayerCommand::Guard { unit_ids } => self.issue_guard(&unit_ids),
            M3PlayerCommand::Formation {
                unit_ids,
                formation,
            } => self.issue_formation(&unit_ids, formation),
            M3PlayerCommand::Retreat { unit_ids } => self.issue_retreat(&unit_ids),
            M3PlayerCommand::Special {
                unit_ids,
                target_id,
                target_pos,
            } => self.issue_special(&unit_ids, target_id, target_pos),
            M3PlayerCommand::PickUp {
                unit_ids,
                object_index,
                object_identifier,
            } => self.issue_pick_up(&unit_ids, object_index, object_identifier),
            M3PlayerCommand::ObjectActivation {
                unit_ids,
                object_index,
                object_identifier,
                activate,
            } => self.issue_object_activation(&unit_ids, object_index, object_identifier, activate),
            M3PlayerCommand::Rotate {
                unit_ids,
                delta_angle,
                pivot,
                flags,
            } => self.issue_rotate(&unit_ids, delta_angle, pivot, flags),
            M3PlayerCommand::Taunt { unit_ids } => self.issue_taunt(&unit_ids),
        }
    }

    pub(crate) fn execute_tick_commands_with(
        &mut self,
        external_commands: Option<&[CommandPacket]>,
    ) -> Result<(), Stop> {
        let queued = std::mem::take(&mut self.pending_player_commands);
        for cmd in queued {
            if self.is_network_game() && self.mp_state.planning_ticks_remaining > 0 {
                continue;
            }
            self.execute_player_command(cmd);
        }
        if let Some(cmds) = external_commands {
            for cmd in cmds {
                self.execute_command(cmd)?;
            }
            return Ok(());
        }
        let tick = self.tick;
        let mut idx = self.next_command_block;
        while idx < self.data.film.tick_commands.len() {
            let tc_tick = self.data.film.tick_commands[idx].tick;
            if tc_tick > tick {
                break;
            }
            if tc_tick == tick {
                let cmds = std::mem::take(&mut self.data.film.tick_commands[idx].commands);
                let mut res = Ok(());
                for cmd in &cmds {
                    if let Err(e) = self.execute_command(cmd) {
                        res = Err(e);
                        break;
                    }
                }
                self.data.film.tick_commands[idx].commands = cmds;
                res?;
            }
            idx += 1;
        }
        self.next_command_block = idx;
        Ok(())
    }

    pub fn execute_command(&mut self, cmd: &CommandPacket) -> Result<(), Stop> {
        let wire = cmd.command_type.to_u8();
        if self.is_network_game()
            && self.mp_state.planning_ticks_remaining > 0
            && wire < 32
            && (crate::net_game::PLANNING_COMMAND_MASK & (1u32 << wire)) != 0
        {
            return Ok(());
        }
        let Some(decoded) = decode_m3_command(cmd) else {
            return Ok(());
        };
        self.execute_decoded_command(cmd.player_index, decoded)
    }

    fn execute_decoded_command(
        &mut self,
        player_index: u8,
        decoded: M3Command,
    ) -> Result<(), Stop> {
        match decoded {
            M3Command::Sync(sync) => {
                if self.sync_tick == sync.snapshot_tick {
                    if self.sync_seed != sync.random_seed {
                        return Err(Stop::new(
                            SITE_SYNC_MISMATCH,
                            format!(
                                "out of sync at tick {} (snapshot tick {}): sim rng {:#010x} != film {:#010x}",
                                self.tick, sync.snapshot_tick, self.sync_seed, sync.random_seed
                            ),
                        ));
                    }
                    self.sync_checks_passed += 1;
                }
                self.last_sync_tick = Some(self.tick);
                Ok(())
            }
            M3Command::Movement(mv) => {
                let monster_indices =
                    self.take_player_command_subjects_for(player_index, &mv.unit_ids);
                if monster_indices.is_empty() && self.is_network_game() {
                    return Ok(());
                }
                let points: Vec<(i32, i32)> = mv.waypoints.iter().map(|wp| (wp.x, wp.y)).collect();
                let player_def = self
                    .player_formations
                    .get(usize::from(player_index))
                    .copied();
                crate::formations::execute_movement_command_with_def(
                    &self.data,
                    &mut self.objects,
                    &mut self.monsters,
                    &monster_indices,
                    &points,
                    mv.flags,
                    mv.formation,
                    mv.facing as u16,
                    None,
                    player_def,
                );
                Ok(())
            }
            M3Command::Target(tgt) => {
                let attackers = self.take_player_command_subjects_for(player_index, &tgt.unit_ids);
                let targets = self.resolve_alive_units(tgt.target_ids.iter().map(|&id| id as i16));
                self.apply_target_command(&attackers, &targets, tgt.flags);
                Ok(())
            }
            M3Command::AttackLocation(loc) => {
                let attackers = self.take_player_command_subjects_for(player_index, &loc.unit_ids);
                self.apply_attack_location_command(
                    &attackers,
                    [loc.target_x, loc.target_y, loc.target_z],
                    u32::from(loc.flags),
                );
                Ok(())
            }
            M3Command::General(general) => {
                let units = self.take_player_command_subjects_for(player_index, &general.unit_ids);
                self.apply_general_command(general.action, &units);
                Ok(())
            }
            M3Command::PickUp(pu) => {
                let units = self.take_player_command_subjects_for(player_index, &pu.unit_ids);
                if let Some(obj_idx) =
                    self.resolve_command_object(pu.object_index, pu.object_identifier)
                {
                    for mi in units {
                        set_monster_pick_up_object_index(
                            &self.data,
                            &mut self.objects,
                            &mut self.monsters,
                            mi,
                            obj_idx,
                        );
                    }
                }
                Ok(())
            }
            M3Command::ObjectActivation(oa) => {
                let units = self.take_player_command_subjects_for(player_index, &oa.unit_ids);
                if let Some(obj_idx) =
                    self.resolve_command_object(oa.object_index, oa.object_identifier)
                {
                    let activate = (oa.flags & 1) != 0;
                    for mi in units {
                        set_monster_activate_object_index(
                            &mut self.objects,
                            &mut self.monsters,
                            mi,
                            obj_idx,
                            activate,
                        );
                    }
                }
                Ok(())
            }
            M3Command::Rename(r) => {
                let is_net = self.is_network_game();
                let allowed_owner = if is_net {
                    self.resolve_active_command_player(player_index)
                } else {
                    None
                };
                if is_net && allowed_owner.is_none() {
                    return Ok(());
                }
                if let Some(m) = self.monsters.iter_mut().find(|m| {
                    if !m.alive || m.identifier != r.unit_id as i16 {
                        return false;
                    }
                    if let Some((p_slot, p_team, is_cap)) = allowed_owner {
                        m.team == p_team
                            && (m.owner_player == p_slot || (is_cap && m.owner_player < 0))
                    } else {
                        true
                    }
                }) {
                    m.custom_name = r.name;
                }
                Ok(())
            }
            M3Command::Rotation(rot) => {
                let units = self.take_player_command_subjects_for(player_index, &rot.unit_ids);
                self.apply_rotation_command(
                    &units,
                    rot.flags,
                    rot.delta_angle,
                    rot.pivot_x,
                    rot.pivot_y,
                );
                Ok(())
            }
            M3Command::SyncFormation(fields) => {
                let pidx = usize::from(player_index);
                if pidx < self.player_formations.len() {
                    self.player_formations[pidx] =
                        crate::formations::FormationDefinition { fields };
                }
                Ok(())
            }
            M3Command::DropPlayer(dropped) => {
                self.apply_drop_player(dropped);
                Ok(())
            }
            M3Command::Chat(chat) => {
                let sender = player_index as i8;
                let valid = sender == -1
                    || (sender >= 0
                        && (sender as usize) < self.data.film.header.players.len().max(16));
                if valid {
                    self.chat_events.push(crate::net_game::M3ChatEvent {
                        tick: self.tick,
                        player: sender,
                        team_only: chat.team_only(),
                        message: chat.message,
                    });
                }
                Ok(())
            }
            M3Command::Detach(detach) => {
                self.apply_detach_command(player_index, detach.target_player, &detach.unit_ids);
                Ok(())
            }
            M3Command::UnitAdjustment(adj) => {
                self.apply_unit_adjustment_command(player_index, &adj.counts);
                Ok(())
            }
            M3Command::PresetSelection(preset) => {
                self.apply_preset_selection_command(
                    player_index,
                    preset.preset_index,
                    &preset.unit_ids,
                );
                Ok(())
            }
            M3Command::Ally(ally) => {
                self.apply_ally_command(player_index, ally.team, ally.other_team);
                Ok(())
            }
            M3Command::Sketch(sketch) => {
                let sender = player_index as i8;
                let valid = sender == -1
                    || (sender >= 0
                        && (sender as usize) < self.data.film.header.players.len().max(16));
                if valid {
                    self.sketch_events.push(crate::net_game::M3SketchEvent {
                        tick: self.tick,
                        player: sender,
                        flags: sketch.flags,
                        points: sketch.points,
                    });
                }
                Ok(())
            }
            M3Command::Other(_) => Ok(()),
        }
    }

    fn resolve_command_object(&self, object_index: i16, object_identifier: i16) -> Option<usize> {
        if object_index >= 0 {
            let idx = object_index as usize;
            if let Some(obj) = self.objects.get(idx)
                && (obj.flags & OBJ_FLAG_INACTIVE) == 0
                && object_identifier != 0
                && obj.identifier == object_identifier
            {
                return Some(idx);
            }
        }
        if object_identifier != 0
            && let Some(idx) = self.objects.iter().position(|o| {
                o.identifier == object_identifier && (o.flags & OBJ_FLAG_INACTIVE) == 0
            })
        {
            return Some(idx);
        }
        if object_index >= 0 {
            let idx = object_index as usize;
            if let Some(obj) = self.objects.get(idx)
                && (obj.flags & OBJ_FLAG_INACTIVE) == 0
            {
                return Some(idx);
            }
        }
        None
    }

    fn resolve_active_command_player(&self, player_index: u8) -> Option<(i16, i16, bool)> {
        if player_index == crate::net_game::NOBODY {
            return None;
        }
        let pi = usize::from(player_index);
        let pl = self.mp_state.players.get(pi)?;
        if pl.dropped || pl.is_observer || pl.team < 0 {
            return None;
        }
        let slot = pi as i16;
        let is_captain = self.mp_state.is_team_captain(slot, pl.team);
        Some((slot, pl.team, is_captain))
    }

    fn take_player_command_subjects_for(
        &mut self,
        player_index: u8,
        unit_ids: &[u16],
    ) -> Vec<usize> {
        if !self.is_network_game() {
            return self.take_player_command_subjects(unit_ids);
        }
        let Some((p_slot, p_team, is_captain)) = self.resolve_active_command_player(player_index)
        else {
            return Vec::new();
        };
        let resolved: Vec<usize> = self
            .resolve_alive_units(unit_ids.iter().map(|&id| id as i16))
            .into_iter()
            .filter(|&mi| {
                let m = &self.monsters[mi];
                m.team == p_team && (m.owner_player == p_slot || (is_captain && m.owner_player < 0))
            })
            .collect();
        self.filter_controllable_subjects(resolved)
    }

    fn apply_drop_player(&mut self, dropped_player: u8) {
        if !self.is_network_game() || dropped_player == crate::net_game::NOBODY {
            return;
        }
        let pi = usize::from(dropped_player);
        let Some(player) = self.mp_state.players.get(pi) else {
            return;
        };
        if player.dropped {
            return;
        }
        let team = player.team;
        let mut reassigned_to = None;
        let mut eliminated_team = None;

        if team >= 0 {
            let ti = team as usize;
            let captain = self.mp_state.teams.get(ti).map_or(-1, |t| t.captain_player);
            let next_owner = if captain == pi as i16 {
                self.mp_state
                    .players
                    .iter()
                    .enumerate()
                    .find(|(j, other)| {
                        *j != pi && !other.dropped && !other.is_observer && other.team == team
                    })
                    .map(|(j, _)| j as i16)
            } else if captain >= 0
                && self
                    .mp_state
                    .players
                    .get(captain as usize)
                    .is_some_and(|c| !c.dropped && !c.is_observer && c.team == team)
            {
                Some(captain)
            } else {
                None
            };

            if let Some(next) = next_owner {
                reassigned_to = Some(next);
                for (mi, m) in self.monsters.iter_mut().enumerate() {
                    if m.identifier != 0 && m.alive && m.owner_player == pi as i16 {
                        m.owner_player = next;
                        self.mp_state
                            .owner_changes
                            .push(crate::scoring::M3OwnerChangeEvent {
                                tick: self.tick,
                                monster_index: mi,
                                monster_id: m.identifier,
                                from_player: pi as i16,
                                to_player: next,
                            });
                    }
                }
                if let Some(team_rec) = self.mp_state.teams.get_mut(ti) {
                    if team_rec.captain_player == pi as i16 {
                        team_rec.captain_player = next;
                    }
                    team_rec.active_players = team_rec.active_players.saturating_sub(1);
                }
            } else {
                eliminated_team = Some(team);
                if let Some(team_rec) = self.mp_state.teams.get_mut(ti) {
                    team_rec.active_players = 0;
                }
                self.eliminate_team(team);
            }
        }

        if let Some(pl) = self.mp_state.players.get_mut(pi) {
            pl.dropped = true;
            pl.team = -1;
            pl.flags |= 4;
        }
        self.mp_state.drop_events.push(crate::scoring::M3DropEvent {
            tick: self.tick,
            player: dropped_player,
            reassigned_to,
            eliminated_team,
        });
    }

    fn apply_detach_command(&mut self, player_index: u8, target_player: i16, unit_ids: &[u16]) {
        if !self.is_network_game() {
            return;
        }
        let Some((sender_slot, sender_team, is_captain)) =
            self.resolve_active_command_player(player_index)
        else {
            return;
        };
        if target_player == sender_slot || target_player < 0 {
            return;
        }
        let Some(target) = self.mp_state.players.get(target_player as usize) else {
            return;
        };
        if target.dropped || target.is_observer || target.team != sender_team {
            return;
        }
        let resolved = self.resolve_alive_units(unit_ids.iter().map(|&id| id as i16));
        for mi in resolved {
            let m = &mut self.monsters[mi];
            if m.team != sender_team {
                continue;
            }
            if m.owner_player != sender_slot && !(is_captain && m.owner_player < 0) {
                continue;
            }
            let from_player = m.owner_player;
            m.owner_player = target_player;
            self.mp_state
                .owner_changes
                .push(crate::scoring::M3OwnerChangeEvent {
                    tick: self.tick,
                    monster_index: mi,
                    monster_id: m.identifier,
                    from_player,
                    to_player: target_player,
                });
        }
    }

    fn apply_unit_adjustment_command(&mut self, player_index: u8, counts: &[i16]) {
        if !self.is_network_game() {
            return;
        }
        if (self.data.film.header.game_options_flags & mandrake_common::game_options::UNIT_TRADING)
            == 0
        {
            return;
        }
        let planning_time = self.data.film.header.planning_time;
        let within_deadline = self.mp_state.planning_ticks_remaining > 0
            || (planning_time > 0
                && self.tick
                    <= planning_time.saturating_add(crate::scoring::UNIT_TRADE_GRACE_TICKS));
        if !within_deadline {
            return;
        }
        let Some((sender_slot, team, is_captain)) =
            self.resolve_active_command_player(player_index)
        else {
            return;
        };
        if !is_captain || team < 0 {
            return;
        }
        let ti = team as usize;
        let Some(team_rec) = self.mp_state.teams.get(ti) else {
            return;
        };
        if !team_rec.occupied
            || team_rec.eliminated
            || team_rec.unit_trading_applied
            || counts.is_empty()
            || counts.len() > team_rec.trade_rows.len()
            || counts.len() > 16
        {
            return;
        }
        let rows = team_rec.trade_rows.clone();
        let budget = team_rec.trade_budget;
        let mut desired_counts = Vec::with_capacity(rows.len());
        let mut spent = 0i32;
        for (idx, row) in rows.iter().enumerate() {
            let desired = counts.get(idx).copied().unwrap_or(row.placed);
            if desired < row.minimum || desired > row.maximum {
                return;
            }
            if !row.adjustable && desired != row.placed {
                return;
            }
            spent = spent.saturating_add(i32::from(desired).saturating_mul(i32::from(row.cost)));
            desired_counts.push(desired);
        }
        if spent > budget {
            return;
        }

        self.mp_state.teams[ti].unit_trading_applied = true;

        let unit_palettes: Vec<(usize, mandrake_tag::mesh::MarkerPaletteEntry)> =
            crate::scoring::unit_trading::indexed_unit_palettes(&self.data)
                .into_iter()
                .map(|(idx, p)| (idx, p.clone()))
                .collect();

        for (row_idx, row) in rows.iter().enumerate() {
            let desired = desired_counts[row_idx].max(0) as usize;
            if !row.adjustable {
                self.mp_state.teams[ti].trade_rows[row_idx].current = desired_counts[row_idx];
                continue;
            }

            let crate::scoring::unit_trading::RowTradeMarkers {
                fixed_active,
                tradable_pals,
                marker_indices,
            } = crate::scoring::unit_trading::collect_row_trade_markers(
                &self.data,
                &unit_palettes,
                team,
                row,
            );

            let mut deleted_slots = Vec::new();
            for (mi, m) in self.monsters.iter_mut().enumerate() {
                if m.identifier != 0
                    && m.marker_index
                        .is_some_and(|mi_idx| marker_indices.iter().any(|&(k, _)| k == mi_idx))
                {
                    let obj_idx = m.object_index;
                    self.map_actions
                        .datum_ids
                        .delete_object_slot_fast(&mut self.objects, obj_idx);
                    m.alive = false;
                    m.identifier = 0;
                    m.flags |= MONS_FLAG_INACTIVE;
                    m.marker_index = None;
                    deleted_slots.push(mi);
                }
            }
            if !deleted_slots.is_empty() {
                for m in &mut self.monsters {
                    if m.target.is_some_and(|t| deleted_slots.contains(&t)) {
                        m.target = None;
                    }
                }
            }

            let mut remaining = desired.saturating_sub(fixed_active);
            for &(marker_idx, _) in &marker_indices {
                let mk = &mut self.data.mesh.mesh.markers[marker_idx];
                if (mk.flags & 1) == 0 {
                    if remaining > 0 {
                        remaining -= 1;
                    } else {
                        mk.flags |= 1;
                    }
                }
            }
            for &(marker_idx, _) in &marker_indices {
                let mk = &mut self.data.mesh.mesh.markers[marker_idx];
                if (mk.flags & 1) != 0 && remaining > 0 {
                    mk.flags &= !1;
                    remaining -= 1;
                }
            }

            for &(marker_idx, pal_pos) in &marker_indices {
                let mk = self.data.mesh.mesh.markers[marker_idx].clone();
                if (mk.flags & 1) != 0 {
                    continue;
                }
                let pal = &tradable_pals[pal_pos].1;
                if let Some(mi) = crate::setup::spawn_monster_from_marker(
                    &self.data,
                    &mut self.rng,
                    &mk,
                    pal,
                    None,
                    &mut self.objects,
                    &mut self.monsters,
                    &mut self.projectiles,
                    &mut self.mons_counters,
                    &mut self.map_actions.datum_ids,
                ) {
                    let is_ambient = self
                        .data
                        .monster_defs
                        .get(&self.monsters[mi].monster_tag)
                        .is_some_and(crate::data::MonsterDef::is_ambient);
                    self.monsters[mi].marker_index = Some(marker_idx);
                    self.monsters[mi].owner_player = sender_slot;
                    self.monsters[mi].controllable = !row.uncontrollable && !is_ambient;
                }
            }

            self.mp_state.teams[ti].trade_rows[row_idx].current = desired_counts[row_idx];
        }

        self.mp_state.init_objective_tracking(&self.monsters);
    }

    fn apply_preset_selection_command(
        &mut self,
        player_index: u8,
        preset_index: u16,
        unit_ids: &[u16],
    ) {
        if !self.is_network_game() {
            return;
        }
        let Some((p_slot, p_team, is_captain)) = self.resolve_active_command_player(player_index)
        else {
            return;
        };
        let filtered: Vec<u16> = unit_ids
            .iter()
            .copied()
            .filter(|&uid| {
                self.monsters.iter().any(|m| {
                    m.alive
                        && (m.flags & MONS_FLAG_INACTIVE) == 0
                        && m.identifier == uid as i16
                        && m.team == p_team
                        && (m.owner_player == p_slot || (is_captain && m.owner_player < 0))
                })
            })
            .collect();
        self.mp_state
            .preset_selections
            .insert((player_index, preset_index), filtered);
    }

    fn apply_ally_command(&mut self, player_index: u8, team: i16, other_team: i16) {
        if !self.is_network_game() {
            return;
        }
        let options = self.data.film.header.game_options_flags;
        if (options & mandrake_common::game_options::ALLIANCES) == 0
            || (options & mandrake_common::game_options::COOPERATIVE) != 0
        {
            return;
        }
        let Some((_, sender_team, _)) = self.resolve_active_command_player(player_index) else {
            return;
        };
        let a = if team < 0 { sender_team } else { team };
        if a != sender_team || a == other_team {
            return;
        }
        let (Ok(ai), Ok(bi)) = (usize::try_from(a), usize::try_from(other_team)) else {
            return;
        };
        if ai >= self.mp_state.teams.len()
            || bi >= self.mp_state.teams.len()
            || ai >= 16
            || bi >= 16
        {
            return;
        }
        if !self.mp_state.teams[ai].occupied
            || !self.mp_state.teams[bi].occupied
            || self.mp_state.teams[ai].eliminated
            || self.mp_state.teams[bi].eliminated
        {
            return;
        }
        let bit = 1u16 << bi;
        let now_allied = (self.data.alliances[ai] & bit) == 0;
        if now_allied {
            self.data.alliances[ai] |= bit;
        } else {
            self.data.alliances[ai] &= !bit;
        }
        self.mp_state
            .alliance_events
            .push(crate::scoring::M3AllianceChange {
                tick: self.tick,
                team: a,
                other_team,
                allied: now_allied,
            });
    }

    fn take_player_command_subjects(&mut self, unit_ids: &[u16]) -> Vec<usize> {
        let resolved = self.resolve_alive_units(unit_ids.iter().map(|&id| id as i16));
        self.filter_controllable_subjects(resolved)
    }

    fn take_player_command_subjects_i16(&mut self, unit_ids: &[i16]) -> Vec<usize> {
        if self.is_network_game() {
            let local = self.data.film.header.local_player;
            if local < 0 {
                return Vec::new();
            }
            let u16s: Vec<u16> = unit_ids.iter().map(|&id| id as u16).collect();
            return self.take_player_command_subjects_for(local as u8, &u16s);
        }
        let resolved = self.resolve_alive_units(unit_ids.iter().copied());
        self.filter_controllable_subjects(resolved)
    }

    fn filter_controllable_subjects(&mut self, resolved: Vec<usize>) -> Vec<usize> {
        let mut accepted = Vec::with_capacity(resolved.len());
        for mi in resolved {
            let m = &mut self.monsters[mi];
            let mut ok = (m.flags2 & 0x4100) == 0;
            if (m.flags & MONS_FLAG_UNCONTROLLABLE) == 0 && m.action != ACTION_ACTION_16 {
                m.flags |= MONS_FLAG_USER_CONTROLLED;
            } else {
                ok = false;
            }
            m.map_action_index = None;
            if ok {
                accepted.push(mi);
            }
        }
        accepted
    }

    fn resolve_alive_units(&self, unit_ids: impl IntoIterator<Item = i16>) -> Vec<usize> {
        unit_ids
            .into_iter()
            .filter_map(|uid| {
                self.monsters.iter().position(|m| {
                    m.identifier == uid && m.alive && (m.flags & MONS_FLAG_INACTIVE) == 0
                })
            })
            .collect()
    }

    fn command_monster_to_attack(&mut self, mi: usize, cmd_flags: u16, target: Option<usize>) {
        if (self.monsters[mi].flags2 & 0x8000) != 0 {
            return;
        }
        let orig_fl = self.monsters[mi].flags;
        if (cmd_flags & 0x04) != 0
            && (orig_fl & MONS_FLAG_HAS_TARGET) != 0
            && (orig_fl & 0x2000_0000) != 0
        {
            return;
        }
        let oi = self.monsters[mi].object_index;
        self.objects[oi].flags &= !0x0080_0000;
        self.monsters[mi].flags2 &= 0xfffc_f9ff;
        if let Some(ti) = target {
            let mut fl = orig_fl & 0x7f07_bf6f;
            if (orig_fl & MONS_FLAG_HAS_TARGET) == 0 || self.monsters[mi].target != Some(ti) {
                fl = (orig_fl & 0x5f06_be6f) | 0x8020;
            }
            fl |= 0x0f;
            if (cmd_flags & 0x01) != 0 {
                fl |= 0x0020_0000;
            }
            if (cmd_flags & 0x02) != 0 {
                fl |= 0x0080_0000;
            }
            self.monsters[mi].flags = fl;
            self.monsters[mi].target = Some(ti);
            self.monsters[mi].special_requested = (cmd_flags & 0x02) != 0;
        } else {
            self.monsters[mi].flags = orig_fl & 0x7f07_bf67;
            self.monsters[mi].target = None;
            self.monsters[mi].special_requested = false;
        }
        self.monsters[mi].attack_target_pos = None;
        self.monsters[mi].guard_pos = None;
        self.monsters[mi].waypoint_count = 0;
    }

    fn apply_target_command(&mut self, attackers: &[usize], targets: &[usize], cmd_flags: u16) {
        if attackers.is_empty() || targets.is_empty() {
            return;
        }
        let mut sx = 0i64;
        let mut sy = 0i64;
        for &mi in attackers {
            let o = &self.objects[self.monsters[mi].object_index];
            sx += i64::from(o.x);
            sy += i64::from(o.y);
        }
        let n = attackers.len() as i64;
        let cx = (sx / n) as i32;
        let cy = (sy / n) as i32;

        if (cmd_flags & 0x08) != 0 {
            let mut best_target: Option<(i32, usize)> = None;
            for &ti in targets {
                let to = &self.objects[self.monsters[ti].object_index];
                let dx = to.x.wrapping_sub(cx);
                let dy = to.y.wrapping_sub(cy);
                if dx < 0x7800 && dy < 0x7800 {
                    let dsq = dx.wrapping_mul(dx).wrapping_add(dy.wrapping_mul(dy));
                    if best_target.is_none_or(|(bd, _)| dsq < bd) {
                        best_target = Some((dsq, ti));
                    }
                }
            }
            let chosen = best_target.map(|(_, ti)| ti);
            for &mi in attackers {
                if (cmd_flags & 0x10) == 0 || (self.monsters[mi].flags & 0x18) == 0 {
                    self.command_monster_to_attack(mi, cmd_flags, chosen);
                }
            }
            return;
        }

        let mut sorted_targets: Vec<(i32, usize)> = targets
            .iter()
            .copied()
            .map(|ti| {
                let to = &self.objects[self.monsters[ti].object_index];
                let dx = to.x.wrapping_sub(cx);
                let dy = to.y.wrapping_sub(cy);
                let dsq = dx.wrapping_mul(dx).wrapping_add(dy.wrapping_mul(dy));
                (dsq, ti)
            })
            .collect();
        sorted_targets.sort_by_key(|&(dsq, _)| dsq);

        let mut used = vec![false; attackers.len()];
        let mut remaining = attackers.len();
        if (cmd_flags & 0x10) != 0 {
            for (i, &mi) in attackers.iter().enumerate() {
                if (self.monsters[mi].flags & 0x18) != 0 {
                    used[i] = true;
                    remaining -= 1;
                }
            }
        }

        while remaining > 0 {
            let prev_remaining = remaining;
            for &(_, ti) in &sorted_targets {
                if remaining == 0 {
                    break;
                }
                let to = &self.objects[self.monsters[ti].object_index];
                let mut best_subj: Option<(i32, usize)> = None;
                for (i, &mi) in attackers.iter().enumerate() {
                    if used[i] {
                        continue;
                    }
                    let mo = &self.objects[self.monsters[mi].object_index];
                    let dx = to.x.wrapping_sub(mo.x);
                    let dy = to.y.wrapping_sub(mo.y);
                    let dsq = dx.wrapping_mul(dx).wrapping_add(dy.wrapping_mul(dy));
                    if best_subj.is_none_or(|(bd, _)| dsq < bd) {
                        best_subj = Some((dsq, i));
                    }
                }
                if let Some((_, idx_s)) = best_subj {
                    let mi = attackers[idx_s];
                    used[idx_s] = true;
                    remaining -= 1;
                    self.command_monster_to_attack(mi, cmd_flags, Some(ti));
                }
            }
            if remaining == prev_remaining {
                break;
            }
        }
    }

    fn apply_attack_location_command(
        &mut self,
        attackers: &[usize],
        pos: [i32; 3],
        cmd_flags: u32,
    ) {
        let special = (cmd_flags & 0x1) != 0;
        let flag2 = (cmd_flags & 0x2) != 0;
        let target_pos = [pos[0], pos[1], i32::from(pos[2] as i16)];
        for &mi in attackers {
            if (self.monsters[mi].flags2 & 0x8000) != 0 {
                continue;
            }
            let cur_fl = self.monsters[mi].flags;
            if (cur_fl & 0x11) == 0x11
                && (self.monsters[mi]
                    .attack_target_pos
                    .is_some_and(|p| p[0] == target_pos[0] && p[1] == target_pos[1])
                    || (cur_fl & 0x4) != 0)
                && ((cur_fl & 0x0080_0000) != 0) == special
                && ((cur_fl & 0x200) != 0) == flag2
            {
                continue;
            }
            let oi = self.monsters[mi].object_index;
            self.objects[oi].flags &= !0x0080_0000;
            self.monsters[mi].attack_target_pos = Some(target_pos);
            self.monsters[mi].guard_pos = None;
            self.monsters[mi].special_requested = special;
            let cleared = cur_fl & 0x7f06_bf77;
            self.monsters[mi].flags = if special {
                cleared | 0x0080_8037
            } else {
                cleared | 0x8037
            };
            if flag2 {
                self.monsters[mi].flags2 = (self.monsters[mi].flags2 & 0xfffc_fbff) | 0x200;
            } else {
                self.monsters[mi].flags2 &= 0xfffc_f9ff;
            }
            self.monsters[mi].waypoint_count = 0;
        }
    }

    fn apply_general_command(&mut self, action: u16, units: &[usize]) {
        if units.is_empty() {
            return;
        }
        match action {
            GENERAL_ACTION_STOP => {
                self.apply_stop_flags(units, true, false, false);
            }
            GENERAL_ACTION_SCATTER => {
                let n = units.len() as i64;
                let (mut sx, mut sy) = (0i64, 0i64);
                for &mi in units {
                    let o = &self.objects[self.monsters[mi].object_index];
                    sx += i64::from(o.x);
                    sy += i64::from(o.y);
                }
                let cx = (sx / n) as i32;
                let cy = (sy / n) as i32;
                let max_x = ((i32::from(self.data.mesh.mesh.cell_width) - 1) * 0x200).max(0);
                let max_y = ((i32::from(self.data.mesh.mesh.cell_height) - 1) * 0x200).max(0);
                let t = trig_tables();

                for &mi in units {
                    let o = &self.objects[self.monsters[mi].object_index];
                    let angle = arctangent(o.x.wrapping_sub(cx), o.y.wrapping_sub(cy));
                    let tidx = (((i32::from(angle) + 0x20) & 0xffff) >> 6) as usize;
                    let dest_x = (((i32::from(t.cosine[tidx]) << 11) >> 14).wrapping_add(o.x))
                        .clamp(0, max_x);
                    let dest_y =
                        (((i32::from(t.sine[tidx]) << 11) >> 14).wrapping_add(o.y)).clamp(0, max_y);
                    set_monster_waypoints(
                        &mut self.objects,
                        &mut self.monsters,
                        mi,
                        &[[dest_x, dest_y]],
                        0,
                        angle,
                    );
                }
            }
            GENERAL_ACTION_RETREAT => {
                for &mi in units {
                    if let Some((rx, ry, facing)) = crate::map_actions::find_retreat_destination(
                        mi,
                        None,
                        &self.data,
                        &self.objects,
                        &self.monsters,
                    ) {
                        set_monster_waypoints(
                            &mut self.objects,
                            &mut self.monsters,
                            mi,
                            &[[rx, ry]],
                            0,
                            facing,
                        );
                    }
                }
            }
            GENERAL_ACTION_SPECIAL => {
                self.apply_stop_flags(units, false, false, true);
                for &mi in units {
                    self.monsters[mi].special_requested = true;
                }
            }
            GENERAL_ACTION_GUARD => {
                self.apply_stop_flags(units, false, true, false);
                for &mi in units {
                    let o = &self.objects[self.monsters[mi].object_index];
                    self.monsters[mi].guard_pos = Some([o.x, o.y]);
                }
            }
            GENERAL_ACTION_TAUNT => {
                for &mi in units {
                    make_monster_taunt(
                        &self.data,
                        &mut self.rng,
                        &mut self.objects,
                        &mut self.monsters,
                        mi,
                    );
                }
            }
            GENERAL_ACTION_CELEBRATE => {
                for &mi in units {
                    make_monster_celebrate(
                        &self.data,
                        &mut self.rng,
                        &mut self.objects,
                        &mut self.monsters,
                        mi,
                    );
                }
            }
            _ => {}
        }
    }

    fn apply_stop_flags(&mut self, units: &[usize], stop_hold: bool, guard: bool, special: bool) {
        for &mi in units {
            let mut flags = self.monsters[mi].flags;
            if stop_hold {
                flags |= 0x0040_0000 | MONS_FLAG_STOP;
            } else {
                flags = (flags & !0x0040_0000) | MONS_FLAG_STOP;
            }
            let is_melee = self
                .data
                .monster_defs
                .get(&self.monsters[mi].monster_tag)
                .is_some_and(|d| d.monster_class() == 0);
            if is_melee {
                if guard {
                    flags |= 0x8000_0000;
                } else {
                    flags &= !0x8000_0000;
                }
            }
            if special {
                flags |= 0x0080_0000;
            } else {
                flags &= !0x0080_0000;
            }
            self.monsters[mi].flags = flags;
            self.monsters[mi].special_requested = special;
        }
    }

    fn apply_rotation_command(
        &mut self,
        units: &[usize],
        flags: u16,
        delta_angle: i16,
        pivot_x: i32,
        pivot_y: i32,
    ) {
        let t = trig_tables();
        let delta = delta_angle as u16;
        for &mi in units {
            let (origin_x, origin_y, new_facing) = if self.monsters[mi].waypoint_count == 0 {
                let o = &self.objects[self.monsters[mi].object_index];
                (o.x, o.y, o.facing.wrapping_add(delta))
            } else {
                let wp_idx = self.monsters[mi].waypoint_index.max(0) as usize;
                let wp = self.monsters[mi]
                    .waypoints
                    .get(wp_idx)
                    .copied()
                    .unwrap_or_else(|| {
                        let o = &self.objects[self.monsters[mi].object_index];
                        [o.x, o.y]
                    });
                (
                    wp[0],
                    wp[1],
                    self.monsters[mi].goal_facing.wrapping_add(delta),
                )
            };
            self.monsters[mi].formation_facing = new_facing;
            let dist = distance_2d(pivot_x, pivot_y, origin_x, origin_y);
            let ang = arctangent(
                origin_x.wrapping_sub(pivot_x),
                origin_y.wrapping_sub(pivot_y),
            );
            let tidx = (((i32::from(delta) + 0x20 + i32::from(ang)) & 0xffff) >> 6) as usize;
            let dest_x =
                (i32::from(t.cosine[tidx]).wrapping_mul(dist) / 0x4000).wrapping_add(pivot_x);
            let dest_y =
                (i32::from(t.sine[tidx]).wrapping_mul(dist) / 0x4000).wrapping_add(pivot_y);
            set_monster_waypoints(
                &mut self.objects,
                &mut self.monsters,
                mi,
                &[[dest_x, dest_y]],
                flags,
                new_facing,
            );
        }
    }

    pub fn issue_move(
        &mut self,
        unit_ids: &[i16],
        waypoints: &[(i32, i32)],
        formation: i16,
        facing: Option<u16>,
    ) {
        let monster_indices = self.take_player_command_subjects_i16(unit_ids);
        let mut flags = 0x8u16;
        let f = if let Some(angle) = facing {
            flags |= 0x10;
            angle
        } else {
            0
        };
        crate::formations::execute_movement_command(
            &self.data,
            &mut self.objects,
            &mut self.monsters,
            &monster_indices,
            waypoints,
            flags,
            formation,
            f,
            None,
        );
    }

    pub fn issue_formation(&mut self, unit_ids: &[i16], formation: i16) {
        let monster_indices = self.take_player_command_subjects_i16(unit_ids);
        if monster_indices.is_empty() {
            return;
        }
        let facing = self.objects[self.monsters[monster_indices[0]].object_index].facing;
        crate::formations::execute_movement_command(
            &self.data,
            &mut self.objects,
            &mut self.monsters,
            &monster_indices,
            &[],
            0x58,
            formation,
            facing,
            None,
        );
    }

    pub fn issue_attack(&mut self, unit_ids: &[i16], target_ids: &[i16]) {
        let attackers = self.take_player_command_subjects_i16(unit_ids);
        let targets = self.resolve_alive_units(target_ids.iter().copied());
        self.apply_target_command(&attackers, &targets, 0);
    }

    pub fn issue_attack_location(&mut self, unit_ids: &[i16], target: [i32; 3], special: bool) {
        let attackers = self.take_player_command_subjects_i16(unit_ids);
        self.apply_attack_location_command(&attackers, target, u32::from(special));
    }

    pub fn issue_stop(&mut self, unit_ids: &[i16]) {
        let units = self.take_player_command_subjects_i16(unit_ids);
        self.apply_general_command(GENERAL_ACTION_STOP, &units);
    }

    pub fn issue_scatter(&mut self, unit_ids: &[i16]) {
        let units = self.take_player_command_subjects_i16(unit_ids);
        self.apply_general_command(GENERAL_ACTION_SCATTER, &units);
    }

    pub fn issue_guard(&mut self, unit_ids: &[i16]) {
        let units = self.take_player_command_subjects_i16(unit_ids);
        self.apply_general_command(GENERAL_ACTION_GUARD, &units);
    }

    pub fn issue_retreat(&mut self, unit_ids: &[i16]) {
        let units = self.take_player_command_subjects_i16(unit_ids);
        self.apply_general_command(GENERAL_ACTION_RETREAT, &units);
    }

    pub fn issue_special(
        &mut self,
        unit_ids: &[i16],
        target_id: Option<i16>,
        target_pos: Option<[i32; 3]>,
    ) {
        let units = self.take_player_command_subjects_i16(unit_ids);
        if let Some(tid) = target_id {
            let targets = self.resolve_alive_units([tid]);
            self.apply_target_command(&units, &targets, 0x02);
        } else if let Some(pos) = target_pos {
            self.apply_attack_location_command(&units, pos, 1);
        } else {
            self.apply_general_command(GENERAL_ACTION_SPECIAL, &units);
        }
    }

    pub fn issue_pick_up(&mut self, unit_ids: &[i16], object_index: i16, object_identifier: i16) {
        let units = self.take_player_command_subjects_i16(unit_ids);
        if let Some(obj_idx) = self.resolve_command_object(object_index, object_identifier) {
            for mi in units {
                set_monster_pick_up_object_index(
                    &self.data,
                    &mut self.objects,
                    &mut self.monsters,
                    mi,
                    obj_idx,
                );
            }
        }
    }

    pub fn issue_object_activation(
        &mut self,
        unit_ids: &[i16],
        object_index: i16,
        object_identifier: i16,
        activate: bool,
    ) {
        let units = self.take_player_command_subjects_i16(unit_ids);
        if let Some(obj_idx) = self.resolve_command_object(object_index, object_identifier) {
            for mi in units {
                set_monster_activate_object_index(
                    &mut self.objects,
                    &mut self.monsters,
                    mi,
                    obj_idx,
                    activate,
                );
            }
        }
    }

    pub fn issue_rotate(
        &mut self,
        unit_ids: &[i16],
        delta_angle: i16,
        pivot: (i32, i32),
        flags: u16,
    ) {
        let units = self.take_player_command_subjects_i16(unit_ids);
        self.apply_rotation_command(&units, flags, delta_angle, pivot.0, pivot.1);
    }

    pub fn issue_taunt(&mut self, unit_ids: &[i16]) {
        let units = self.take_player_command_subjects_i16(unit_ids);
        self.apply_general_command(GENERAL_ACTION_TAUNT, &units);
    }

    fn available_special_attack(&self, mi: usize) -> Option<&MonsterAttackDef> {
        let m = self.monsters.get(mi)?;
        if !m.alive
            || (m.flags & (MONS_FLAG_INACTIVE | MONS_FLAG_UNCONTROLLABLE)) != 0
            || (m.flags2 & 0x4100) != 0
        {
            return None;
        }
        let def = self.data.monster_defs.get(&m.monster_tag)?;
        def.attacks.iter().find(|atk| {
            atk.is_valid()
                && atk.is_special()
                && ((atk.flags & 0x20) == 0 || m.carried_object.is_some())
                && ((atk.flags & ATTACK_FLAG_USES_AMMO) == 0 || m.ammo_remaining >= 1)
                && (atk.mana_cost <= 0 || m.mana >= atk.mana_cost)
        })
    }

    pub fn special_ability_kind(&self, unit_ids: &[i16]) -> M3SpecialAbilityKind {
        let mut kind = M3SpecialAbilityKind::None;
        for mi in self.resolve_alive_units(unit_ids.iter().copied()) {
            let Some(atk) = self.available_special_attack(mi) else {
                continue;
            };
            let unit_kind = if (atk.flags & ATTACK_FLAG_ALWAYS_IN_RANGE) != 0 {
                M3SpecialAbilityKind::Instant
            } else {
                M3SpecialAbilityKind::Targeted
            };
            if kind == M3SpecialAbilityKind::None {
                kind = unit_kind;
            } else if kind != unit_kind {
                return M3SpecialAbilityKind::None;
            }
        }
        kind
    }

    pub fn special_against_friendlies(&self, unit_ids: &[i16]) -> Vec<i16> {
        let mut out = Vec::new();
        for mi in self.resolve_alive_units(unit_ids.iter().copied()) {
            if let Some(atk) = self.available_special_attack(mi)
                && (atk.flags_3c & ATTACK_FLAG3C_FRIENDLY) != 0
            {
                out.push(self.monsters[mi].identifier);
            }
        }
        out
    }
}
