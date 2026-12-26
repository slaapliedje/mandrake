use std::ops::Deref;

use mandrake_common::{FourCC, game_options};
use mandrake_rec::{CommandPacket, CommandType, WORLD_UNITS_PER_CELL};
use mandrake_tfl_sim::TflSim;
use mandrake_tfl_sim::combat::Attack;
use mandrake_tfl_sim::commands::heapsort;
use mandrake_tfl_sim::damage::DamageDef;
use mandrake_tfl_sim::data::Def;
use mandrake_tfl_sim::net_game::UNIT_ADJUSTMENT as TFL_WIRE_UNIT_ADJUSTMENT;

use crate::bot::commands;
use crate::bot::roles::{
    DEFAULT_EXPLOSIVE_BLAST_RADIUS_WU, DEFAULT_PROJECTILE_SPEED_WU, HIGH_DAMAGE_LINEAR_THRESHOLD,
    MAX_PROJ_TREE_DEPTH, MELEE_RANGE_THRESHOLD_WU, MIN_SIGNIFICANT_AOE_RADIUS_WU,
    NORMAL_DAMAGE_MODIFIER, UnitProfile, UnitRole, damage_modifier_index, default_melee_profile,
};
use crate::bot::terrain::MediaDepth;
use crate::bot::world::{
    BotCommandEncoder, BotPlayerInfo, BotWorldView, CellTerrainSample, HealerAction,
    ObjectiveFlagView, PickableItemView, ProjectileFlightView, UnitSpecialAction, UnitTradeRowView,
    UnitTradingView, UnitView,
};

const TFL_MAX_COMMAND_UNITS: usize = 90;
const TFL_MAX_WAYPOINTS: usize = 4;
const TFL_MAX_FORMATION_ID: i16 = 9;
const TFL_WIRE_DETACH: u8 = 10;

const TFL_MONSTER_FLAG_UNCONTROLLABLE: u32 = 0x1000_0000;
const TFL_MONSTER_FLAG_INVISIBLE: u32 = 0x4000_0000;
const TFL_MONSTER_FLAG_TARGET_ORDER: u32 = 0x0000_0008;
const TFL_MONSTER_FLAG_ATTACK_LOCATION_ORDER: u32 = 0x0000_0010;
const TFL_MONSTER_FLAG_SPECIAL_ORDER: u32 = 0x0080_0000;
const TFL_MONSTER_DEF_FLAG_UNDEAD: u32 = 0x0000_0400;

const TFL_OBJECT_FLAG_MEDIA_SUBMERGED: u32 = 0x0000_0080;
const TFL_OBJECT_FLAG_AT_REST: u32 = 0x0000_0100;
const TFL_OBJECT_FLAG_NO_SHAPE: u32 = 0x0000_0200;
const TFL_OBJECT_FLAG_FORCED_PICKUP: u32 = 0x0010_0000;

const TFL_CELL_FLAG_MEDIA_MASK: u8 = 0x18;
const TFL_CELL_FLAG_KILLED: u8 = 0x40;

const TFL_TERRAIN_DEEP_MEDIA_NIBBLE: usize = 3;
const TFL_TERRAIN_WALKING_IMPASSABLE: usize = 9;
const TFL_TERRAIN_FLYING_IMPASSABLE: usize = 10;
const TFL_DEEP_MEDIA_THRESHOLD_WU: i32 = 96;

const TFL_ATTACK_FLAG_USES_AMMO: u16 = 0x0010;
const TFL_ATTACK_FLAG_USES_CARRIED: u16 = 0x0020;
const TFL_ATTACK_FLAG_SELF_UNTARGETED: u16 = 0x0040;
const TFL_ATTACK_FLAG_SPECIAL: u16 = 0x0080;
const TFL_PROJECTILE_FLAG_DETONATES_AT_CREATION: u32 = 0x0000_2000;
const TFL_PROJECTILE_FLAG_MEDIA_EXTINGUISHED: u32 = 0x0001_0000;
const TFL_PROJECTILE_FLAG_LIGHTNING: u32 = 0x0100_0000;
const TFL_PROJECTILE_FLAG_DETONATES_WITHOUT_TARGET: u32 = 0x8000_0000;
const TFL_DAMAGE_FLAG_AREA: u16 = 0x0002;

const TFL_MOVEMENT_FLAG_FORMATION: u16 = 0x0008;
const TFL_MOVEMENT_FLAG_FACING: u16 = 0x0010;

const TFL_ACTION_ATTACKING: u8 = 8;
const TFL_ACTION_DYING: u8 = 13;

enum DefRef<'a> {
    Borrowed(&'a Def),
    Owned(Def),
}

impl Deref for DefRef<'_> {
    type Target = Def;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Borrowed(d) => d,
            Self::Owned(d) => d,
        }
    }
}

fn read_tfl_def<'a>(sim: &'a TflSim, group: &[u8; 4], id: FourCC) -> Option<DefRef<'a>> {
    if let Some(d) = sim.data.peek_def(group, id) {
        Some(DefRef::Borrowed(d))
    } else {
        sim.data.read_def(group, id).map(DefRef::Owned)
    }
}

pub struct TflWorldView<'a> {
    sim: &'a TflSim,
    definitions: Vec<FourCC>,
}

impl<'a> TflWorldView<'a> {
    pub fn new(sim: &'a TflSim) -> Self {
        let mut definitions = Vec::new();
        for p in &sim.data.mesh.palettes {
            if p.marker_type == 3
                && let Some(unit) = read_tfl_def(sim, b"unit", p.tag_id)
                && let Some(mons) = unit.tag(0)
                && !definitions.contains(&mons)
            {
                definitions.push(mons);
            }
        }
        for m in &sim.monsters {
            if m.identifier != 0 && !definitions.contains(&m.definition) {
                definitions.push(m.definition);
            }
        }
        Self { sim, definitions }
    }

    pub fn sim(&self) -> &'a TflSim {
        self.sim
    }

    fn definition_index(&self, def: FourCC) -> usize {
        self.definitions
            .iter()
            .position(|&d| d == def)
            .unwrap_or(self.definitions.len())
    }

    fn monster_slot_by_identifier(&self, id: u16) -> Option<usize> {
        let target = id as i16;
        if target == 0 {
            return None;
        }
        self.sim
            .monsters
            .iter()
            .position(|m| m.identifier == target)
    }

    fn tfl_cell_dims(&self) -> (i32, i32) {
        (
            self.sim.data.mesh.cell_width as i32,
            self.sim.data.mesh.cell_height as i32,
        )
    }

    fn clamp_world_point(&self, point: (i32, i32)) -> (i32, i32) {
        let (cw, ch) = self.tfl_cell_dims();
        if cw > 1 && ch > 1 {
            (
                point.0.clamp(256, (cw << 10) - 256),
                point.1.clamp(256, (ch << 10) - 256),
            )
        } else if cw > 0 && ch > 0 {
            (
                point.0.clamp(0, ((cw << 10) - 1).max(0)),
                point.1.clamp(0, ((ch << 10) - 1).max(0)),
            )
        } else {
            point
        }
    }
}

impl BotWorldView for TflWorldView<'_> {
    fn current_tick(&self) -> u32 {
        self.sim.tick
    }

    fn ticks_per_second(&self) -> u32 {
        30
    }

    fn planning_time(&self) -> u32 {
        let (state, _) = self.sim.game_state();
        if state == 0 {
            (self.sim.data.film.header.planning_time as i32 - self.sim.tick as i32).max(0) as u32
        } else {
            0
        }
    }

    fn is_game_over(&self) -> bool {
        self.sim.game_over() || self.sim.game_state().0 == 5
    }

    fn is_pre_game(&self) -> bool {
        self.sim.game_state().0 == 0
    }

    fn game_type(&self) -> i16 {
        self.sim.data.film.header.game_type
    }

    fn game_state(&self) -> i16 {
        self.sim.game_state().0
    }

    fn game_timer(&self) -> i32 {
        let h = &self.sim.data.film.header;
        let (state, since) = self.sim.game_state();
        match state {
            0 => (h.planning_time as i32 - self.sim.tick as i32).max(0),
            2 => (h.time_limit as i32 - since).max(0),
            _ => 0,
        }
    }

    fn game_time(&self) -> i32 {
        (self.sim.data.film.header.time_limit as i32).max(0)
    }

    fn resolve_player(&self, net_id: u8) -> Option<BotPlayerInfo> {
        let (player_index, team) = self.sim.player_team_for_net_id(net_id)?;
        Some(BotPlayerInfo { player_index, team })
    }

    fn team_teammates(&self, bot_player_index: i16, bot_team: i16) -> Vec<i16> {
        if bot_team < 0 {
            return Vec::new();
        }
        let dropped = self.sim.dropped_players();
        self.sim
            .data
            .film
            .header
            .players
            .iter()
            .enumerate()
            .filter_map(|(idx, p)| {
                if dropped.contains(&idx) || idx as i16 == bot_player_index {
                    return None;
                }
                let net_id = u8::try_from(p.net_id).ok()?;
                let (p_idx, team) = self.sim.player_team_for_net_id(net_id)?;
                (team == bot_team && p_idx != bot_player_index).then_some(p_idx)
            })
            .collect()
    }

    fn is_team_captain(&self, bot_player_index: i16, bot_team: i16) -> bool {
        if bot_team < 0 {
            return false;
        }
        let dropped = self.sim.dropped_players();
        let mut active_captain = None;
        for (idx, p) in self.sim.data.film.header.players.iter().enumerate() {
            if dropped.contains(&idx) {
                continue;
            }
            let Ok(net_id) = u8::try_from(p.net_id) else {
                continue;
            };
            let Some((p_idx, team)) = self.sim.player_team_for_net_id(net_id) else {
                continue;
            };
            if team == bot_team && p.captain == p.net_id {
                active_captain = Some(p_idx);
                break;
            }
        }
        if let Some(cap) = active_captain {
            return cap == bot_player_index;
        }
        let teammates = self.team_teammates(bot_player_index, bot_team);
        teammates.iter().all(|&other| bot_player_index < other)
    }

    fn teams_are_allied(&self, team_a: i16, team_b: i16) -> bool {
        team_a >= 0 && team_a == team_b
    }

    fn map_cells(&self) -> (i32, i32) {
        // One TFL cell is 1024 world units, twice the 512-WU cell assumed by TerrainGrid.
        let (cw, ch) = self.tfl_cell_dims();
        if cw > 0 && ch > 0 {
            (cw.saturating_mul(2), ch.saturating_mul(2))
        } else {
            (32, 32)
        }
    }

    fn has_terrain_cells(&self) -> bool {
        let (cw, ch) = self.tfl_cell_dims();
        cw > 0 && ch > 0 && !self.sim.cells.is_empty()
    }

    fn has_terrain_heights(&self) -> bool {
        self.has_terrain_cells()
    }

    fn sample_cell_terrain(&self, cx: i32, cy: i32) -> CellTerrainSample {
        let (cw, ch) = self.tfl_cell_dims();
        if cw <= 0 || ch <= 0 || self.sim.cells.is_empty() {
            return CellTerrainSample::default();
        }
        let tcx = (cx >> 1).clamp(0, cw - 1);
        let tcy = (cy >> 1).clamp(0, ch - 1);
        let idx = (tcy * cw + tcx) as usize;
        let Some(&cell) = self.sim.cells.get(idx) else {
            return CellTerrainSample::default();
        };
        if cell.flags & TFL_CELL_FLAG_KILLED != 0 {
            return CellTerrainSample {
                ground_z: -0x1000,
                walkable_halves: 0,
                media: MediaDepth::Dry,
                killed: true,
            };
        }
        let wx = (cx * WORLD_UNITS_PER_CELL + WORLD_UNITS_PER_CELL / 2).clamp(0, (cw << 10) - 1);
        let wy = (cy * WORLD_UNITS_PER_CELL + WORLD_UNITS_PER_CELL / 2).clamp(0, (ch << 10) - 1);
        let ground_z = self
            .sim
            .mesh_height(wx, wy)
            .unwrap_or(i32::from(cell.physical_height));
        let lo = usize::from(cell.byte_5 & 0x0f);
        let hi = usize::from((cell.byte_5 >> 4) & 0x0f);
        let walkable_halves =
            u8::from(is_tfl_nibble_walkable(hi)) + u8::from(is_tfl_nibble_walkable(lo));
        let media = classify_tfl_media(self.sim, cell.flags, cell.byte_5, wx, wy, ground_z);
        CellTerrainSample {
            ground_z,
            walkable_halves,
            media,
            killed: false,
        }
    }

    fn sample_ground_z(&self, pos: (i32, i32)) -> i32 {
        let (cw, ch) = self.tfl_cell_dims();
        if cw <= 0 || ch <= 0 || self.sim.cells.is_empty() {
            return 0;
        }
        let x = pos.0.clamp(0, (cw << 10) - 1);
        let y = pos.1.clamp(0, (ch << 10) - 1);
        self.sim.mesh_height(x, y).unwrap_or(0)
    }

    fn is_point_wet_for_explosives(&self, pos: (i32, i32)) -> bool {
        let (cw, ch) = self.tfl_cell_dims();
        if cw <= 0 || ch <= 0 || self.sim.cells.is_empty() {
            return false;
        }
        let tcx = pos.0 >> 10;
        let tcy = pos.1 >> 10;
        if tcx < 0 || tcy < 0 || tcx >= cw || tcy >= ch {
            return false;
        }
        let idx = (tcy * cw + tcx) as usize;
        let Some(&cell) = self.sim.cells.get(idx) else {
            return false;
        };
        if cell.flags & TFL_CELL_FLAG_MEDIA_MASK == 0 {
            return false;
        }
        if !self.sim.media_at(pos.0, pos.1).unwrap_or(false) {
            return false;
        }
        let ground_z = self
            .sim
            .mesh_height(pos.0, pos.1)
            .unwrap_or(i32::from(cell.physical_height));
        ground_z < 0
    }

    fn definition_count(&self) -> usize {
        self.definitions.len()
    }

    fn classify_definition(&self, def_idx: usize) -> UnitProfile {
        let Some(&mons_id) = self.definitions.get(def_idx) else {
            return default_melee_profile();
        };
        classify_tfl_definition(self.sim, mons_id)
    }

    fn refine_unit_profile(&self, unit_slot: usize, mut base: UnitProfile) -> UnitProfile {
        let Some(m) = self.sim.monsters.get(unit_slot) else {
            return base;
        };
        if let Some(arti_id) = m.artifact
            && let Some(arti) = read_tfl_def(self.sim, b"arti", arti_id)
            && arti.u32(0) & 1 != 0
        {
            let atk = Attack::read_at(&arti, 0x4c);
            if tfl_attack_is_healing(self.sim, &atk) {
                base.role = UnitRole::HealerSupport;
                base.heal_untargeted = atk.flags & TFL_ATTACK_FLAG_SELF_UNTARGETED != 0;
                base.unit_weight = base.unit_weight.max(350);
                return base;
            }
        }
        base
    }

    fn unit_count(&self) -> usize {
        self.sim.monsters.len()
    }

    fn unit(&self, slot: usize) -> Option<UnitView> {
        let m = self.sim.monsters.get(slot)?;
        let obj = self.sim.objects.get(m.object)?;
        let mons = read_tfl_def(self.sim, b"mons", m.definition);
        let alive = m.identifier != 0
            && obj.flags & TFL_OBJECT_FLAG_NO_SHAPE == 0
            && m.vitality > 0
            && !matches!(m.action, 0 | TFL_ACTION_DYING);
        let invisible = m.flags & TFL_MONSTER_FLAG_INVISIBLE != 0;
        let controllable = alive && !invisible && (m.flags & TFL_MONSTER_FLAG_UNCONTROLLABLE == 0);
        let submerged = obj.flags & TFL_OBJECT_FLAG_MEDIA_SUBMERGED != 0;
        let submerged_hidden = submerged && i32::from(obj.top) + obj.z < 0;
        let perceivable_by_enemy = alive && !invisible && !submerged_hidden;

        let health = i32::from(m.vitality).max(0);
        let max_health = i32::from(m.max_vitality).max(health).max(1);
        let auto_engage_range = mons.as_ref().map_or(0, |d| i32::from(d.i16(0x7c)).max(0));
        let velocity = (i32::from(obj.velocity[0]), i32::from(obj.velocity[1]));

        Some(UnitView {
            slot,
            id: m.identifier as u16,
            definition: self.definition_index(m.definition),
            player_index: i16::from(m.player),
            team: m.team,
            position: (obj.x, obj.y),
            z: obj.z,
            velocity,
            facing: m.facing,
            health,
            max_health,
            alive,
            controllable,
            invisible,
            perceivable_by_enemy,
            submerged,
            in_melee_swing: m.action == TFL_ACTION_ATTACKING,
            has_target_order: m.flags & TFL_MONSTER_FLAG_TARGET_ORDER != 0,
            target_slot: usize::try_from(m.target).ok(),
            has_attack_location_order: m.flags & TFL_MONSTER_FLAG_ATTACK_LOCATION_ORDER != 0,
            attack_location: (m.attack_point.0, m.attack_point.1),
            skip_ranged_squad_move: m.flags & TFL_MONSTER_FLAG_SPECIAL_ORDER != 0,
            auto_engage_range,
            is_vip: false,
            is_prey: false,
        })
    }

    fn unit_damage_modifiers(&self, unit_slot: usize) -> [i16; 9] {
        let Some(m) = self.sim.monsters.get(unit_slot) else {
            return [NORMAL_DAMAGE_MODIFIER; 9];
        };
        let Some(mons) = read_tfl_def(self.sim, b"mons", m.definition) else {
            return [NORMAL_DAMAGE_MODIFIER; 9];
        };
        std::array::from_fn(|k| mons.i16(0x186 + 2 * k))
    }

    fn healer_action(&self, unit_slot: usize) -> Option<HealerAction> {
        let m = self.sim.monsters.get(unit_slot)?;
        if let Some(arti_id) = m.artifact
            && let Some(arti) = read_tfl_def(self.sim, b"arti", arti_id)
            && arti.u32(0) & 1 != 0
        {
            let has_charges = arti.i16(0x0a) == 0
                || usize::try_from(m.carried)
                    .ok()
                    .and_then(|o| self.sim.objects.get(o))
                    .is_some_and(|o| o.charges > 0);
            if has_charges {
                let atk = Attack::read_at(&arti, 0x4c);
                if tfl_attack_is_healing(self.sim, &atk) {
                    return Some(HealerAction::Ready {
                        untargeted: atk.flags & TFL_ATTACK_FLAG_SELF_UNTARGETED != 0,
                    });
                }
            }
        }
        let mons = read_tfl_def(self.sim, b"mons", m.definition)?;
        let count = mons.i16(0x94).max(0) as usize;
        for k in 0..count {
            let atk = Attack::read(&mons, k);
            if tfl_attack_is_healing(self.sim, &atk) {
                return Some(HealerAction::Ready {
                    untargeted: atk.flags & TFL_ATTACK_FLAG_SELF_UNTARGETED != 0,
                });
            }
        }
        None
    }

    fn scavenged_item_action(&self, unit_slot: usize) -> Option<UnitSpecialAction> {
        let m = self.sim.monsters.get(unit_slot)?;
        if let Some(arti_id) = m.artifact
            && let Some(arti) = read_tfl_def(self.sim, b"arti", arti_id)
            && arti.u32(0) & 1 != 0
        {
            let has_charges = arti.i16(0x0a) == 0
                || usize::try_from(m.carried)
                    .ok()
                    .and_then(|o| self.sim.objects.get(o))
                    .is_some_and(|o| o.charges > 0);
            if has_charges {
                let atk = Attack::read_at(&arti, 0x4c);
                if let Some(action) = tfl_attack_to_action(self.sim, &atk, false) {
                    return Some(action);
                }
            }
        }
        if m.carried != -1
            && let Some(mons) = read_tfl_def(self.sim, b"mons", m.definition)
        {
            let count = mons.i16(0x94).max(0) as usize;
            for k in 0..count {
                let atk = Attack::read(&mons, k);
                if atk.flags & TFL_ATTACK_FLAG_USES_CARRIED != 0
                    && (atk.flags & TFL_ATTACK_FLAG_USES_AMMO == 0 || m.ammunition >= 1)
                    && let Some(action) = tfl_attack_to_action(self.sim, &atk, false)
                {
                    return Some(action);
                }
            }
        }
        None
    }

    fn satchel_trap_action(&self, unit_slot: usize) -> Option<UnitSpecialAction> {
        let m = self.sim.monsters.get(unit_slot)?;
        let mons = read_tfl_def(self.sim, b"mons", m.definition)?;
        let count = mons.i16(0x94).max(0) as usize;
        for k in 0..count {
            let atk = Attack::read(&mons, k);
            let mut visited = [FourCC([0; 4]); MAX_PROJ_TREE_DEPTH + 1];
            let traits = atk
                .projectile
                .map(|p| inspect_tfl_projectile_tree(self.sim, p, 0, &mut visited))
                .unwrap_or_default();
            if tfl_is_satchel_trap_attack(self.sim, &atk, traits)
                && m.ammunition >= 1
                && (atk.flags & TFL_ATTACK_FLAG_USES_CARRIED == 0 || m.carried != -1)
            {
                return tfl_attack_to_action(self.sim, &atk, true);
            }
        }
        None
    }

    fn combat_special_action(&self, unit_slot: usize) -> Option<UnitSpecialAction> {
        let m = self.sim.monsters.get(unit_slot)?;
        let mons = read_tfl_def(self.sim, b"mons", m.definition)?;
        let count = mons.i16(0x94).max(0) as usize;
        for k in 0..count {
            let atk = Attack::read(&mons, k);
            if atk.flags & TFL_ATTACK_FLAG_SPECIAL == 0
                || atk.flags & TFL_ATTACK_FLAG_USES_CARRIED != 0
            {
                continue;
            }
            if atk.flags & TFL_ATTACK_FLAG_USES_AMMO != 0 && m.ammunition < 1 {
                continue;
            }
            let mut visited = [FourCC([0; 4]); MAX_PROJ_TREE_DEPTH + 1];
            let traits = atk
                .projectile
                .map(|p| inspect_tfl_projectile_tree(self.sim, p, 0, &mut visited))
                .unwrap_or_default();
            if tfl_is_satchel_trap_attack(self.sim, &atk, traits) {
                continue;
            }
            if let Some(action) = tfl_attack_to_action(self.sim, &atk, false) {
                return Some(action);
            }
        }
        None
    }

    fn flight_count(&self) -> usize {
        self.sim.projectiles.list.len()
    }

    fn flight(&self, index: usize) -> Option<ProjectileFlightView> {
        let p = self.sim.projectiles.list.get(index)?;
        if p.identifier == 0 {
            return None;
        }
        let o = self.sim.objects.get(p.object)?;
        let gravity = o
            .physics
            .and_then(|id| read_tfl_def(self.sim, b"obje", id))
            .map_or(-2, |phys| {
                let g = i32::from(phys.i16(0));
                if g == 0 { -2 } else { g }
            });
        let owner_team = usize::try_from(p.owner)
            .ok()
            .and_then(|idx| self.sim.monsters.get(idx))
            .map(|m| m.team);
        let target_slot = usize::try_from(p.target).ok();
        let (explosive_blast_radius, is_high_damage_linear, media_extinguished) =
            if let Some(def_id) = p.definition {
                (
                    is_tfl_explosive_projectile(self.sim, def_id),
                    is_tfl_high_damage_linear_projectile(self.sim, def_id),
                    is_tfl_projectile_media_extinguished(self.sim, def_id),
                )
            } else {
                (None, false, false)
            };

        Some(ProjectileFlightView {
            tracking_key: i32::from(p.identifier),
            position: (o.x, o.y),
            z: o.z,
            velocity: (
                i32::from(o.velocity[0]),
                i32::from(o.velocity[1]),
                i32::from(o.velocity[2]),
            ),
            gravity,
            countdown: i32::from(if p.delay > 0 { p.delay } else { p.lifetime }),
            at_rest: o.flags & TFL_OBJECT_FLAG_AT_REST != 0,
            explosive_blast_radius,
            is_high_damage_linear,
            media_extinguished,
            owner_team,
            target_slot,
        })
    }

    fn objective_flag_count(&self) -> usize {
        self.sim.flags.records.len()
    }

    fn objective_flag(&self, index: usize) -> Option<ObjectiveFlagView> {
        let flag = self.sim.flags.flag(index)?;
        let obj = self.sim.objects.get(flag.object)?;
        let touched_mask = if flag.number >= 0 {
            let bit = 1u32.wrapping_shl(flag.number as u32);
            let mut mask = 0u32;
            for (t, d) in self.sim.statistics.team_data.iter().enumerate().take(32) {
                if d.numbers_taken & bit != 0 {
                    mask |= 1u32 << (t as u32);
                }
            }
            mask
        } else {
            0
        };
        Some(ObjectiveFlagView {
            position: (obj.x, obj.y),
            holder_team: flag.team,
            original_team: flag.original_team,
            is_movable_ball: flag.kind != 0,
            object_index: i16::try_from(flag.object).unwrap_or(-1),
            object_identifier: obj.identifier,
            touched_mask,
        })
    }

    fn goal_zone_for_team(&self, team: i16) -> Option<[i32; 4]> {
        usize::try_from(team)
            .ok()
            .and_then(|t| self.sim.flags.goals.get(t).copied().flatten())
    }

    fn pickable_items(&self) -> Vec<PickableItemView> {
        let mut out = Vec::new();
        for (obj_idx, ob) in self.sim.objects.iter().enumerate() {
            if ob.identifier == 0
                || ob.flags & TFL_OBJECT_FLAG_NO_SHAPE != 0
                || ob.flags & TFL_OBJECT_FLAG_FORCED_PICKUP != 0
            {
                continue;
            }
            let Ok(object_index) = i16::try_from(obj_idx) else {
                continue;
            };
            let (def_tag, active_delay) = match ob.kind {
                4 => {
                    let Some(tag) = ob.sleeping else {
                        continue;
                    };
                    (tag, 0i16)
                }
                3 => {
                    let at_rest =
                        (ob.flags & TFL_OBJECT_FLAG_AT_REST != 0) || (ob.velocity == [0, 0, 0]);
                    if !at_rest {
                        continue;
                    }
                    let Some(proj) = self.sim.projectiles.list.get(ob.owner as usize) else {
                        continue;
                    };
                    let Some(tag) = proj.definition else {
                        continue;
                    };
                    (tag, proj.delay)
                }
                _ => continue,
            };
            let Some((priority, is_explosive)) = score_tfl_pickable_projectile(self.sim, def_tag)
            else {
                continue;
            };
            if is_explosive && active_delay > 0 {
                continue;
            }
            out.push(PickableItemView {
                object_index,
                object_identifier: ob.identifier,
                position: (ob.x, ob.y),
                priority,
                is_explosive,
                is_healing: false,
            });
        }
        out
    }

    fn can_unit_pick_up(&self, unit_slot: usize, item: &PickableItemView) -> bool {
        let Ok(obj_idx) = usize::try_from(item.object_index) else {
            return false;
        };
        let Some(ob) = self.sim.objects.get(obj_idx) else {
            return false;
        };
        if ob.identifier == 0 || ob.identifier != item.object_identifier {
            return false;
        }
        self.sim.could_take_object(unit_slot, obj_idx)
    }

    fn unit_trading_view(&self, bot_team: i16) -> Option<UnitTradingView> {
        if self.sim.game_options & game_options::UNIT_TRADING == 0
            || self.sim.game_state().0 != 0
            || bot_team < 0
        {
            return None;
        }

        #[derive(Clone, Copy)]
        struct TflPlacementRow {
            entry: (FourCC, bool),
            monster_def_index: usize,
            cost: i16,
            placed: i16,
            minimum: i16,
            maximum: i16,
        }

        let unit_palettes: Vec<(usize, &mandrake_tag::mesh::MarkerPaletteEntry)> = self
            .sim
            .data
            .mesh
            .palettes
            .iter()
            .filter(|p| p.marker_type == 3)
            .enumerate()
            .collect();

        let mut rows: Vec<TflPlacementRow> = Vec::new();
        for (index, p) in unit_palettes {
            if p.team_index() != bot_team || p.flags & 8 != 0 {
                continue;
            }
            let key = (p.tag_id, p.flags & 1 != 0);
            let at = match rows.iter().position(|r| r.entry == key) {
                Some(at) => at,
                None if rows.len() < 16 => {
                    let unit = read_tfl_def(self.sim, b"unit", p.tag_id)?;
                    let mons = unit.tag(0)?;
                    let cost = read_tfl_def(self.sim, b"mons", mons)?.i16(0x19e).max(0);
                    rows.push(TflPlacementRow {
                        entry: key,
                        monster_def_index: self.definition_index(mons),
                        cost,
                        placed: 0,
                        minimum: 0,
                        maximum: 0,
                    });
                    rows.len() - 1
                }
                None => continue,
            };
            for m in &self.sim.data.mesh.markers {
                if m.marker_type == 3 && m.palette_index as i32 == index as i32 {
                    let r = &mut rows[at];
                    r.maximum = r.maximum.wrapping_add(1);
                    if m.flags & 1 == 0 {
                        r.placed = r.placed.wrapping_add(1);
                        if p.flags & 2 == 0 {
                            r.minimum = r.minimum.wrapping_add(1);
                        }
                    }
                }
            }
        }

        if rows.is_empty() || rows.len() >= 16 {
            return None;
        }

        heapsort(&mut rows, |a, b| {
            let d = i32::from(b.cost) - i32::from(a.cost);
            if d != 0 {
                d
            } else {
                i32::from(b.maximum) - i32::from(a.maximum)
            }
        });

        let view_rows = rows
            .into_iter()
            .map(|r| UnitTradeRowView {
                monster_def_index: r.monster_def_index,
                cost: i32::from(r.cost.max(0)),
                initial_count: r.placed,
                min_count: r.minimum,
                max_count: r.maximum,
                tradable: r.minimum < r.maximum,
            })
            .collect();

        Some(UnitTradingView {
            available_points: 0,
            rows: view_rows,
            already_applied: false,
        })
    }
}

impl BotCommandEncoder for TflWorldView<'_> {
    fn encode_movement(
        &self,
        bot_net_id: u8,
        unit_ids: &[u16],
        waypoints: &[(i32, i32)],
        formation: Option<i16>,
        facing: Option<u16>,
    ) -> Option<CommandPacket> {
        let valid_units: Vec<u16> = dedup_nonzero_tfl_units(unit_ids)
            .into_iter()
            .filter(|&id| self.monster_slot_by_identifier(id).is_some())
            .collect();
        if valid_units.is_empty() || waypoints.is_empty() {
            return None;
        }
        let points: Vec<(i32, i32)> = waypoints
            .iter()
            .take(TFL_MAX_WAYPOINTS)
            .map(|&p| self.clamp_world_point(p))
            .collect();
        let mut flags = 0u16;
        let mut form_val = 0u16;
        let mut face_val = 0u16;
        if let Some(f) = facing {
            flags |= TFL_MOVEMENT_FLAG_FACING;
            face_val = f;
        }
        if let Some(form) = formation {
            let clamped = if (0..=TFL_MAX_FORMATION_ID).contains(&form) {
                form as u16
            } else {
                commands::FORMATION_SHORT_LINE as u16
            };
            flags |= TFL_MOVEMENT_FLAG_FORMATION;
            form_val = clamped;
        }

        let mut raw = Vec::with_capacity(8 + 2 + 2 * valid_units.len() + 2 + 8 * points.len());
        raw.extend_from_slice(&flags.to_be_bytes());
        raw.extend_from_slice(&form_val.to_be_bytes());
        raw.extend_from_slice(&face_val.to_be_bytes());
        raw.extend_from_slice(&0u16.to_be_bytes());
        write_u16_array(&mut raw, &valid_units);
        raw.extend_from_slice(&(points.len() as u16).to_be_bytes());
        for &(x, y) in &points {
            raw.extend_from_slice(&x.to_be_bytes());
            raw.extend_from_slice(&y.to_be_bytes());
        }
        Some(CommandPacket::parse(
            0,
            bot_net_id,
            CommandType::Movement.to_u8(),
            &raw,
        ))
    }

    fn encode_target(
        &self,
        bot_net_id: u8,
        flags: u16,
        attacker_ids: &[u16],
        target_ids: &[u16],
    ) -> Option<CommandPacket> {
        let attackers: Vec<u16> = dedup_nonzero_tfl_units(attacker_ids)
            .into_iter()
            .filter(|&id| self.monster_slot_by_identifier(id).is_some())
            .collect();
        let targets: Vec<u16> = dedup_nonzero_tfl_units(target_ids)
            .into_iter()
            .filter(|&id| self.monster_slot_by_identifier(id).is_some())
            .collect();
        if attackers.is_empty() || targets.is_empty() {
            return None;
        }
        let mut raw = Vec::with_capacity(6 + 2 * (attackers.len() + targets.len()));
        raw.extend_from_slice(&flags.to_be_bytes());
        write_u16_array(&mut raw, &attackers);
        write_u16_array(&mut raw, &targets);
        Some(CommandPacket::parse(
            0,
            bot_net_id,
            CommandType::Target.to_u8(),
            &raw,
        ))
    }

    fn encode_attack_location(
        &self,
        bot_net_id: u8,
        point: (i32, i32),
        special: bool,
        unit_ids: &[u16],
    ) -> Option<CommandPacket> {
        let valid_units: Vec<u16> = dedup_nonzero_tfl_units(unit_ids)
            .into_iter()
            .filter(|&id| self.monster_slot_by_identifier(id).is_some())
            .collect();
        if valid_units.is_empty() {
            return None;
        }
        let pt = self.clamp_world_point(point);
        let z = i32::from(self.sim.attack_height(pt.0, pt.1).unwrap_or(0));
        let flags = u16::from(special);
        let mut raw = Vec::with_capacity(18 + 2 * valid_units.len());
        raw.extend_from_slice(&flags.to_be_bytes());
        raw.extend_from_slice(&0u16.to_be_bytes());
        raw.extend_from_slice(&pt.0.to_be_bytes());
        raw.extend_from_slice(&pt.1.to_be_bytes());
        raw.extend_from_slice(&z.to_be_bytes());
        write_u16_array(&mut raw, &valid_units);
        Some(CommandPacket::parse(
            0,
            bot_net_id,
            CommandType::AttackLocation.to_u8(),
            &raw,
        ))
    }

    fn encode_general(
        &self,
        bot_net_id: u8,
        action: u16,
        unit_ids: &[u16],
    ) -> Option<CommandPacket> {
        let valid_units: Vec<u16> = dedup_nonzero_tfl_units(unit_ids)
            .into_iter()
            .filter(|&id| self.monster_slot_by_identifier(id).is_some())
            .collect();
        if valid_units.is_empty() {
            return None;
        }
        commands::encode_general(bot_net_id, action, &valid_units)
    }

    fn encode_inventory(
        &self,
        _bot_net_id: u8,
        _projectile_definition: i16,
        _slot: i16,
        _unit_ids: &[u16],
    ) -> Option<CommandPacket> {
        None
    }

    fn encode_pick_up(
        &self,
        bot_net_id: u8,
        object_index: i16,
        object_identifier: i16,
        unit_ids: &[u16],
    ) -> Option<CommandPacket> {
        if object_index < 0 || object_identifier == 0 {
            return None;
        }
        let valid_units: Vec<u16> = dedup_nonzero_tfl_units(unit_ids)
            .into_iter()
            .filter(|&id| self.monster_slot_by_identifier(id).is_some())
            .collect();
        if valid_units.is_empty() {
            return None;
        }
        let mut raw = Vec::with_capacity(10 + 2 * valid_units.len());
        raw.extend_from_slice(&0u16.to_be_bytes());
        raw.extend_from_slice(&0u16.to_be_bytes());
        raw.extend_from_slice(&object_index.to_be_bytes());
        raw.extend_from_slice(&object_identifier.to_be_bytes());
        write_u16_array(&mut raw, &valid_units);
        Some(CommandPacket::parse(
            0,
            bot_net_id,
            CommandType::PickUp.to_u8(),
            &raw,
        ))
    }

    fn encode_detach(
        &self,
        bot_net_id: u8,
        target_player_index: i16,
        unit_ids: &[u16],
    ) -> Option<CommandPacket> {
        if target_player_index < 0 {
            return None;
        }
        let valid_units: Vec<u16> = dedup_nonzero_tfl_units(unit_ids)
            .into_iter()
            .filter(|&id| self.monster_slot_by_identifier(id).is_some())
            .collect();
        if valid_units.is_empty() {
            return None;
        }
        let mut raw = Vec::with_capacity(6 + 2 * valid_units.len());
        raw.extend_from_slice(&0u16.to_be_bytes());
        raw.extend_from_slice(&target_player_index.to_be_bytes());
        write_u16_array(&mut raw, &valid_units);
        Some(CommandPacket::parse(0, bot_net_id, TFL_WIRE_DETACH, &raw))
    }

    fn encode_unit_adjustment(&self, bot_net_id: u8, counts: &[i16]) -> Option<CommandPacket> {
        if counts.is_empty() || counts.len() >= 16 {
            return None;
        }
        let mut raw = Vec::with_capacity(4 + 2 * counts.len());
        raw.extend_from_slice(&0u16.to_be_bytes());
        raw.extend_from_slice(&(counts.len() as i16).to_be_bytes());
        for &count in counts {
            raw.extend_from_slice(&count.to_be_bytes());
        }
        Some(CommandPacket::parse(
            0,
            bot_net_id,
            TFL_WIRE_UNIT_ADJUSTMENT,
            &raw,
        ))
    }
}

fn dedup_nonzero_tfl_units(unit_ids: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(unit_ids.len().min(TFL_MAX_COMMAND_UNITS));
    for &id in unit_ids {
        if id == 0 || out.contains(&id) {
            continue;
        }
        out.push(id);
        if out.len() >= TFL_MAX_COMMAND_UNITS {
            break;
        }
    }
    out
}

fn write_u16_array(out: &mut Vec<u8>, items: &[u16]) {
    out.extend_from_slice(&(items.len() as u16).to_be_bytes());
    for &item in items {
        out.extend_from_slice(&item.to_be_bytes());
    }
}

fn is_tfl_nibble_walkable(t: usize) -> bool {
    t != TFL_TERRAIN_WALKING_IMPASSABLE
        && t != TFL_TERRAIN_FLYING_IMPASSABLE
        && t != TFL_TERRAIN_DEEP_MEDIA_NIBBLE
}

fn classify_tfl_media(
    sim: &TflSim,
    cell_flags: u8,
    byte_5: u8,
    wx: i32,
    wy: i32,
    ground_z: i32,
) -> MediaDepth {
    if cell_flags & TFL_CELL_FLAG_MEDIA_MASK == 0 {
        return MediaDepth::Dry;
    }
    if !sim.media_at(wx, wy).unwrap_or(false) {
        return MediaDepth::Dry;
    }
    let depth = -ground_z;
    if depth <= 0 {
        return MediaDepth::Dry;
    }
    let lo = usize::from(byte_5 & 0x0f);
    let hi = usize::from((byte_5 >> 4) & 0x0f);
    if depth >= TFL_DEEP_MEDIA_THRESHOLD_WU
        || lo == TFL_TERRAIN_DEEP_MEDIA_NIBBLE
        || hi == TFL_TERRAIN_DEEP_MEDIA_NIBBLE
    {
        MediaDepth::Deep
    } else {
        MediaDepth::Shallow
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct TflProjectileTraits {
    deals_positive_damage: bool,
    blast_radius: i32,
    area_flag: bool,
    has_chain_lightning: bool,
    has_bouncing_submunitions: bool,
    detonates_without_target: bool,
    speed: i32,
    damage_mod_mask: u16,
}

impl TflProjectileTraits {
    fn is_explosive(&self) -> bool {
        self.blast_radius >= MIN_SIGNIFICANT_AOE_RADIUS_WU
            || (self.area_flag && self.blast_radius > 0)
            || self.has_chain_lightning
            || self.has_bouncing_submunitions
    }
}

fn classify_tfl_definition(sim: &TflSim, mons_id: FourCC) -> UnitProfile {
    let Some(mons) = read_tfl_def(sim, b"mons", mons_id) else {
        return default_melee_profile();
    };
    let attack_count = mons.i16(0x94).max(0) as usize;
    let attacks: Vec<Attack> = (0..attack_count).map(|k| Attack::read(&mons, k)).collect();

    let mut has_detonator = false;
    let mut det_untargeted = false;
    let mut det_blast = 0i32;

    let mut has_healer = false;
    let mut heal_untargeted = false;
    let mut can_throw_carried = false;

    let mut has_explosive = false;
    let mut explosive_duds_in_water = false;
    let mut max_blast = 0i32;

    let mut best_combat_max_range = 0i32;
    let mut best_combat_min_range = 0i32;
    let mut best_proj_speed = 0i32;
    let mut best_recovery_ticks = 0i32;
    let mut has_non_suicide_ranged = false;
    let mut primary_damage_mod_mask = 0u16;
    let mut fallback_damage_mod_mask = 0u16;

    for atk in &attacks {
        if tfl_attack_is_healing(sim, atk) {
            has_healer = true;
            heal_untargeted |= atk.flags & TFL_ATTACK_FLAG_SELF_UNTARGETED != 0;
            continue;
        }
        can_throw_carried |= atk.flags & TFL_ATTACK_FLAG_USES_CARRIED != 0;

        let mut visited = [FourCC([0; 4]); MAX_PROJ_TREE_DEPTH + 1];
        let traits = atk
            .projectile
            .map(|p| inspect_tfl_projectile_tree(sim, p, 0, &mut visited))
            .unwrap_or_default();
        let media_extinguished = atk
            .projectile
            .is_some_and(|p| is_tfl_projectile_media_extinguished(sim, p));

        let atk_max = i32::from(atk.max_range).max(0);
        let atk_min = i32::from(atk.min_range).max(0);
        let untargeted_self = atk.flags & TFL_ATTACK_FLAG_SELF_UNTARGETED != 0;

        let is_suicide_atk = (untargeted_self
            && (traits.deals_positive_damage
                || traits.detonates_without_target
                || traits.blast_radius > 0))
            || (traits.detonates_without_target
                && atk_max <= 3 * WORLD_UNITS_PER_CELL
                && (traits.blast_radius >= MIN_SIGNIFICANT_AOE_RADIUS_WU
                    || traits.has_bouncing_submunitions));

        if is_suicide_atk {
            has_detonator = true;
            det_untargeted |= untargeted_self;
            det_blast = det_blast.max(traits.blast_radius.max(3 * WORLD_UNITS_PER_CELL));
            continue;
        }

        let is_special_atk = atk.flags & TFL_ATTACK_FLAG_SPECIAL != 0;
        if atk_max > MELEE_RANGE_THRESHOLD_WU {
            has_non_suicide_ranged = true;
        }
        if atk_max > best_combat_max_range {
            best_combat_max_range = atk_max;
            best_combat_min_range = atk_min;
            best_recovery_ticks = i32::from(atk.recovery).max(0);
            if !is_special_atk {
                primary_damage_mod_mask = traits.damage_mod_mask;
            }
            fallback_damage_mod_mask = traits.damage_mod_mask;
        } else if atk_max == best_combat_max_range {
            best_combat_min_range = atk_min;
            best_recovery_ticks = i32::from(atk.recovery).max(0);
            if !is_special_atk {
                primary_damage_mod_mask |= traits.damage_mod_mask;
            }
            fallback_damage_mod_mask |= traits.damage_mod_mask;
        }

        let speed = i32::from(atk.velocity)
            .max(traits.speed)
            .max(DEFAULT_PROJECTILE_SPEED_WU);
        best_proj_speed = best_proj_speed.max(speed);

        if traits.is_explosive() {
            has_explosive = true;
            explosive_duds_in_water |= media_extinguished;
            max_blast = max_blast.max(traits.blast_radius.max(DEFAULT_EXPLOSIVE_BLAST_RADIUS_WU));
        }
    }

    let role = if has_detonator && !has_non_suicide_ranged {
        UnitRole::Detonator
    } else if has_healer {
        UnitRole::HealerSupport
    } else if has_explosive {
        UnitRole::ExplosiveArtillery
    } else if best_combat_max_range > MELEE_RANGE_THRESHOLD_WU {
        UnitRole::RangedDirect
    } else {
        UnitRole::MeleeVanguard
    };

    let max_range = match role {
        UnitRole::Detonator => WORLD_UNITS_PER_CELL,
        _ if best_combat_max_range > 0 => best_combat_max_range,
        _ => WORLD_UNITS_PER_CELL,
    };
    let blast_radius = match role {
        UnitRole::Detonator => det_blast.max(3 * WORLD_UNITS_PER_CELL),
        UnitRole::ExplosiveArtillery => max_blast.max(DEFAULT_EXPLOSIVE_BLAST_RADIUS_WU),
        _ => 0,
    };
    let unit_weight = compute_tfl_unit_weight(&mons, role);
    let base_speed = i32::from(mons.i16(0x8a)).max(0);

    UnitProfile {
        role,
        min_range: best_combat_min_range,
        max_range,
        blast_radius,
        projectile_speed: best_proj_speed.max(DEFAULT_PROJECTILE_SPEED_WU),
        unit_weight,
        base_speed,
        attack_recovery_ticks: best_recovery_ticks,
        duds_in_water: role == UnitRole::ExplosiveArtillery && explosive_duds_in_water,
        flat_trajectory_explosive: false,
        self_detonation_untargeted: det_untargeted,
        heal_untargeted,
        is_undead: mons.u32(0) & TFL_MONSTER_DEF_FLAG_UNDEAD != 0,
        can_throw_carried,
        primary_damage_mod_mask: if primary_damage_mod_mask != 0 {
            primary_damage_mod_mask
        } else {
            fallback_damage_mod_mask
        },
    }
}

fn compute_tfl_unit_weight(mons: &Def, role: UnitRole) -> i32 {
    let tag_cost = i32::from(mons.i16(0x19e));
    if tag_cost > 0 {
        return tag_cost * 100;
    }
    let base_hp = i32::from(mons.i16(0x128)).max(200);
    let role_bonus = match role {
        UnitRole::MeleeVanguard => 100,
        UnitRole::RangedDirect => 150,
        UnitRole::ExplosiveArtillery => 250,
        UnitRole::Detonator => 150,
        UnitRole::HealerSupport => 200,
    };
    (base_hp / 2 + role_bonus).clamp(150, 2500)
}

fn tfl_attack_is_healing(sim: &TflSim, atk: &Attack) -> bool {
    let Some(proj_tag) = atk.projectile else {
        return false;
    };
    let Some(proj) = read_tfl_def(sim, b"proj", proj_tag) else {
        return false;
    };
    let dmg = DamageDef::read(&proj, 0x6c);
    dmg.kind != -1 && dmg.amount < 0
}

fn tfl_is_satchel_trap_attack(sim: &TflSim, atk: &Attack, traits: TflProjectileTraits) -> bool {
    atk.flags & TFL_ATTACK_FLAG_SPECIAL != 0
        && atk.flags & TFL_ATTACK_FLAG_SELF_UNTARGETED == 0
        && atk.flags & TFL_ATTACK_FLAG_USES_AMMO != 0
        && i32::from(atk.max_range) <= 3 * WORLD_UNITS_PER_CELL
        && !tfl_attack_is_healing(sim, atk)
        && traits.is_explosive()
}

fn tfl_attack_to_action(
    sim: &TflSim,
    atk: &Attack,
    attack_location_only: bool,
) -> Option<UnitSpecialAction> {
    if tfl_attack_is_healing(sim, atk) {
        return None;
    }
    let mut visited = [FourCC([0; 4]); MAX_PROJ_TREE_DEPTH + 1];
    let traits = atk
        .projectile
        .map(|p| inspect_tfl_projectile_tree(sim, p, 0, &mut visited))
        .unwrap_or_default();
    if !traits.deals_positive_damage && !traits.is_explosive() {
        return None;
    }
    let media_extinguished = atk
        .projectile
        .is_some_and(|p| is_tfl_projectile_media_extinguished(sim, p));
    let blast_radius_wu = if traits.is_explosive() {
        traits.blast_radius.max(DEFAULT_EXPLOSIVE_BLAST_RADIUS_WU)
    } else {
        traits.blast_radius.max(0)
    };
    if atk.flags & TFL_ATTACK_FLAG_SELF_UNTARGETED != 0 {
        return Some(UnitSpecialAction::ReadyUntargeted {
            effect_radius_wu: blast_radius_wu
                .max(i32::from(atk.max_range))
                .max(2 * WORLD_UNITS_PER_CELL),
            friendly_fire_hazard: traits.is_explosive() || blast_radius_wu > 0,
        });
    }
    let projectile_speed = i32::from(atk.velocity)
        .max(traits.speed)
        .max(DEFAULT_PROJECTILE_SPEED_WU);
    Some(UnitSpecialAction::ReadyTargeted {
        min_range_wu: i32::from(atk.min_range).max(0),
        range_wu: i32::from(atk.max_range).max(WORLD_UNITS_PER_CELL),
        blast_radius_wu,
        projectile_speed,
        media_extinguished,
        high_arc: traits.is_explosive() && !traits.has_chain_lightning && !attack_location_only,
        attack_location_only,
        use_special_flag: atk.flags & TFL_ATTACK_FLAG_SPECIAL != 0,
    })
}

fn is_tfl_projectile_media_extinguished(sim: &TflSim, proj_tag: FourCC) -> bool {
    read_tfl_def(sim, b"proj", proj_tag)
        .is_some_and(|p| p.u32(0) & TFL_PROJECTILE_FLAG_MEDIA_EXTINGUISHED != 0)
}

fn is_tfl_explosive_projectile(sim: &TflSim, proj_tag: FourCC) -> Option<i32> {
    let mut visited = [FourCC([0; 4]); MAX_PROJ_TREE_DEPTH + 1];
    let traits = inspect_tfl_projectile_tree(sim, proj_tag, 0, &mut visited);
    if traits.is_explosive() {
        Some(traits.blast_radius.max(DEFAULT_EXPLOSIVE_BLAST_RADIUS_WU))
    } else {
        None
    }
}

fn is_tfl_high_damage_linear_projectile(sim: &TflSim, proj_tag: FourCC) -> bool {
    let Some(proj) = read_tfl_def(sim, b"proj", proj_tag) else {
        return false;
    };
    if proj.u32(0) & TFL_PROJECTILE_FLAG_DETONATES_AT_CREATION != 0 {
        return false;
    }
    let dmg = DamageDef::read(&proj, 0x6c);
    if dmg.kind == -1 {
        return false;
    }
    let max_dmg = i32::from(dmg.amount) + i32::from(dmg.amount_range).max(0);
    max_dmg >= HIGH_DAMAGE_LINEAR_THRESHOLD
}

fn inspect_tfl_projectile_tree(
    sim: &TflSim,
    proj_tag: FourCC,
    depth: usize,
    visited: &mut [FourCC; MAX_PROJ_TREE_DEPTH + 1],
) -> TflProjectileTraits {
    if depth > MAX_PROJ_TREE_DEPTH || visited[..depth].contains(&proj_tag) {
        return TflProjectileTraits::default();
    }
    let Some(proj) = read_tfl_def(sim, b"proj", proj_tag) else {
        return TflProjectileTraits::default();
    };
    visited[depth] = proj_tag;

    let mut out = direct_tfl_projectile_traits(&proj);

    for group_tag in [proj.tag(0x10), proj.tag(0x64)].into_iter().flatten() {
        let Some(prgr) = read_tfl_def(sim, b"prgr", group_tag) else {
            continue;
        };
        let part_count = prgr.i16(4).max(0) as usize;
        for k in 0..part_count {
            let a = 0x20 + 0x20 * k;
            let count = i32::from(prgr.i16(a + 0x08)).max(1) + i32::from(prgr.i16(a + 0x0a)).max(0);
            if let Some(sub_tag) = prgr.tag(a) {
                let is_mobile_sub = read_tfl_def(sim, b"proj", sub_tag)
                    .is_some_and(|sp| sp.u32(0) & TFL_PROJECTILE_FLAG_DETONATES_AT_CREATION == 0);
                let sub = inspect_tfl_projectile_tree(sim, sub_tag, depth + 1, visited);
                merge_tfl_sub_traits(&mut out, &sub, count, is_mobile_sub);
            }
        }
    }

    out
}

fn direct_tfl_projectile_traits(proj: &Def) -> TflProjectileTraits {
    let flags = proj.u32(0);
    let dmg = DamageDef::read(proj, 0x6c);
    let deals_damage = dmg.kind != -1;
    let positive_dmg = deals_damage && (dmg.amount > 0 || dmg.amount_range > 0) && dmg.amount >= 0;
    let area_flag = deals_damage && (dmg.flags & TFL_DAMAGE_FLAG_AREA != 0);
    let radius = if deals_damage && dmg.amount >= 0 {
        i32::from(dmg.radius).max(0) + i32::from(dmg.radius_range).max(0)
    } else {
        0
    };
    let has_lightning = flags & TFL_PROJECTILE_FLAG_LIGHTNING != 0;
    let mut damage_mod_mask = 0u16;
    if positive_dmg && let Some(idx) = damage_modifier_index(dmg.kind, dmg.flags) {
        damage_mod_mask |= 1u16 << idx;
    }
    if has_lightning {
        damage_mod_mask |= 1u16 << 3;
    }

    TflProjectileTraits {
        deals_positive_damage: positive_dmg,
        blast_radius: radius,
        area_flag,
        has_chain_lightning: has_lightning,
        has_bouncing_submunitions: false,
        detonates_without_target: flags & TFL_PROJECTILE_FLAG_DETONATES_WITHOUT_TARGET != 0,
        speed: i32::from(proj.i16(0x20)).max(0),
        damage_mod_mask,
    }
}

fn merge_tfl_sub_traits(
    dst: &mut TflProjectileTraits,
    sub: &TflProjectileTraits,
    spawn_count: i32,
    is_mobile_sub: bool,
) {
    dst.deals_positive_damage |= sub.deals_positive_damage;
    dst.blast_radius = dst.blast_radius.max(sub.blast_radius);
    dst.area_flag |= sub.area_flag;
    dst.has_chain_lightning |= sub.has_chain_lightning;
    dst.detonates_without_target |= sub.detonates_without_target;
    dst.damage_mod_mask |= sub.damage_mod_mask;
    if is_mobile_sub
        && sub.deals_positive_damage
        && (spawn_count > 1 || sub.blast_radius > 0 || sub.area_flag)
    {
        dst.has_bouncing_submunitions = true;
    }
    dst.has_bouncing_submunitions |= sub.has_bouncing_submunitions;
}

fn score_tfl_pickable_projectile(sim: &TflSim, proj_tag: FourCC) -> Option<(i32, bool)> {
    let proj = read_tfl_def(sim, b"proj", proj_tag)?;
    let promoted = proj.tag(0x60);
    let mut explosive_blast = is_tfl_explosive_projectile(sim, proj_tag);
    if let Some(next) = promoted
        && let Some(b) = is_tfl_explosive_projectile(sim, next)
    {
        explosive_blast = Some(explosive_blast.map_or(b, |cur| cur.max(b)));
    }
    let mut has_artifact = false;
    let mut has_healing_artifact = false;
    for tag in [Some(proj_tag), promoted].into_iter().flatten() {
        if let Some(p) = read_tfl_def(sim, b"proj", tag)
            && let Some(arti_id) = p.tag(0x7c)
            && let Some(arti) = read_tfl_def(sim, b"arti", arti_id)
        {
            has_artifact = true;
            if arti.u32(0) & 1 != 0 && tfl_attack_is_healing(sim, &Attack::read_at(&arti, 0x4c)) {
                has_healing_artifact = true;
            }
        }
    }
    let high_dmg = is_tfl_high_damage_linear_projectile(sim, proj_tag)
        || promoted.is_some_and(|next| is_tfl_high_damage_linear_projectile(sim, next))
        || DamageDef::read(&proj, 0x6c).kind != -1;
    let priority = if has_artifact {
        if explosive_blast.is_some() {
            1_000
        } else if has_healing_artifact {
            950
        } else {
            850
        }
    } else if let Some(blast) = explosive_blast {
        700 + (blast / WORLD_UNITS_PER_CELL).clamp(0, 6) * 50
    } else if high_dmg {
        400
    } else {
        250
    };
    Some((priority, explosive_blast.is_some()))
}
