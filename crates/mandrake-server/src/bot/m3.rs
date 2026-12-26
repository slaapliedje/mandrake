use mandrake_common::FourCC;
use mandrake_m3_sim::M3Sim;
use mandrake_m3_sim::commands::M3SpecialAbilityKind;
use mandrake_m3_sim::data::{
    ATTACK_FLAG_ALWAYS_IN_RANGE, ATTACK_FLAG_USES_AMMO, DAMAGE_FLAG_AREA,
    DAMAGE_FLAG_DELAYED_EXPLOSION, DAMAGE_TYPE_HEALING, M3Data, MONS_DEF_FLAG_UNDEAD,
    MonsterAttackDef, PROJ_FLAG_DETONATES_AT_CREATION, PROJ_FLAG_DETONATES_WITHOUT_TARGET,
    PROJ_FLAG_LIGHTNING, ProjectileDef,
};
use mandrake_m3_sim::formations::FormationDefinition;
use mandrake_m3_sim::monsters::{
    ACTION_ACTION_15, ACTION_ACTION_16, ACTION_ATTACKING, ACTION_DEAD, ACTION_DYING, ACTION_MOVING,
    ACTION_TURNING_TO_ATTACK, MONS_FLAG_HAS_TARGET, MONS_FLAG_INACTIVE, MONS_FLAG_UNCONTROLLABLE,
    monster_could_pick_up_object,
};
use mandrake_m3_sim::physics::{
    MeshHeightMode, OBJ_FLAG_AT_REST, OBJ_FLAG_INACTIVE, OBJ_FLAG_SUBMERGED, get_mesh_height,
    mesh_cell,
};
use mandrake_rec::m3::{
    M3_WIRE_ATTACK_LOCATION, M3_WIRE_DETACH, M3_WIRE_MOVEMENT, M3_WIRE_PICK_UP, M3_WIRE_TARGET,
    encode_m3_detach_payload, encode_m3_sync_formation, encode_m3_unit_adjustment,
};
use mandrake_rec::{CommandPacket, MAX_WAYPOINTS, WORLD_UNITS_PER_CELL};
use mandrake_sim::engine_move::trig_tables;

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

const M3_MAX_COMMAND_UNITS: usize = 0x7e;

const M3_MONS_FLAG_ATTACK_LOCATION: u32 = 0x0000_0010;
const M3_MONS_FLAG_SPECIAL_ORDER: u32 = 0x0080_0000;
const M3_MONS_FLAG2_MAGICAL_INVISIBLE_MASK: u32 = 0x0000_001c;
const M3_MONS_FLAG2_LOCKED_MASK: u32 = 0x0000_4100;

const M3_CELL_FLAG_MEDIA: u16 = 0x1800;
const M3_CELL_FLAG_KILLED: u16 = 0x4000;

const M3_TERRAIN_DEEP_MEDIA_NIBBLE: usize = 3;
const M3_TERRAIN_WALKING_IMPASSABLE: usize = 9;
const M3_TERRAIN_FLYING_IMPASSABLE: usize = 10;
const M3_DEEP_MEDIA_THRESHOLD_WU: i32 = 96;

const M3_PROJ_FLAG_MEDIA_EXTINGUISHED: u32 = 0x0001_0000;
const M3_ATTACK_FLAG_USES_CARRIED: u16 = 0x0020;
const M3_OBJ_FLAG_NO_SHAPE: u32 = 0x0000_0200;
const M3_OBJ_FLAG_FORCED_PICKUP: u32 = 0x0010_0000;

const M3_MOVEMENT_FLAG_FORMATION: u16 = 0x0008;
const M3_MOVEMENT_FLAG_FACING: u16 = 0x0010;

pub fn sanitize_m3_formation_definition(def: FormationDefinition) -> FormationDefinition {
    let positive_indices = [0usize, 2, 4, 6, 11];
    let nonzero_arc_indices = [13usize, 14];
    let ok = positive_indices.iter().all(|&i| def.fields[i] > 0)
        && nonzero_arc_indices.iter().all(|&i| def.fields[i] != 0);
    if ok {
        def
    } else {
        FormationDefinition::STATIC_DEFAULT
    }
}

pub struct M3WorldView<'a> {
    sim: &'a M3Sim,
    definitions: Vec<FourCC>,
    formation_definition: FormationDefinition,
}

impl<'a> M3WorldView<'a> {
    pub fn new(sim: &'a M3Sim) -> Self {
        Self::with_formation_definition(sim, sim.data.formation_def)
    }

    pub fn with_formation_definition(
        sim: &'a M3Sim,
        formation_definition: FormationDefinition,
    ) -> Self {
        let mut definitions = Vec::new();
        for p in &sim.data.mesh.mesh.palettes {
            if p.marker_type == 3
                && let Some(unit) = sim.data.unit_defs.get(&p.tag_id)
                && !definitions.contains(&unit.monster_tag)
            {
                definitions.push(unit.monster_tag);
            }
        }
        for m in &sim.monsters {
            if m.identifier != 0 && !definitions.contains(&m.monster_tag) {
                definitions.push(m.monster_tag);
            }
        }
        Self {
            sim,
            definitions,
            formation_definition: sanitize_m3_formation_definition(formation_definition),
        }
    }

    pub fn sim(&self) -> &'a M3Sim {
        self.sim
    }

    pub fn formation_definition(&self) -> &FormationDefinition {
        &self.formation_definition
    }

    fn definition_index(&self, monster_tag: FourCC) -> usize {
        self.definitions
            .iter()
            .position(|&d| d == monster_tag)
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
            .position(|m| m.identifier == target && m.alive && (m.flags & MONS_FLAG_INACTIVE) == 0)
    }

    fn clamp_world_point(&self, point: (i32, i32)) -> (i32, i32) {
        let cw = i32::from(self.sim.data.mesh.mesh.cell_width);
        let ch = i32::from(self.sim.data.mesh.mesh.cell_height);
        if cw > 2 && ch > 2 {
            (
                point.0.clamp(256, (cw << 9) - 256),
                point.1.clamp(256, (ch << 9) - 256),
            )
        } else if cw > 0 && ch > 0 {
            (
                point.0.clamp(0, ((cw << 9) - 1).max(0)),
                point.1.clamp(0, ((ch << 9) - 1).max(0)),
            )
        } else {
            point
        }
    }
}

impl BotWorldView for M3WorldView<'_> {
    fn current_tick(&self) -> u32 {
        self.sim.tick
    }

    fn ticks_per_second(&self) -> u32 {
        30
    }

    fn planning_time(&self) -> u32 {
        self.sim.mp_state.planning_ticks_remaining
    }

    fn is_game_over(&self) -> bool {
        self.sim.game_over() || self.sim.mp_state.ended_at.is_some()
    }

    fn is_pre_game(&self) -> bool {
        self.sim.mp_state.planning_ticks_remaining > 0
    }

    fn game_type(&self) -> i16 {
        if self.sim.mp_state.enabled {
            self.sim.mp_state.game_type.to_i16()
        } else {
            self.sim.data.film.header.game_type
        }
    }

    fn game_state(&self) -> i16 {
        if self.is_game_over() {
            5
        } else if self.is_pre_game() {
            0
        } else {
            2
        }
    }

    fn game_timer(&self) -> i32 {
        if self.is_pre_game() {
            self.sim.mp_state.planning_ticks_remaining as i32
        } else if self.is_game_over() {
            0
        } else {
            self.sim
                .mp_state
                .time_remaining
                .unwrap_or(self.sim.mp_state.time_limit) as i32
        }
    }

    fn game_time(&self) -> i32 {
        self.sim.mp_state.time_limit as i32
    }

    fn resolve_player(&self, net_id: u8) -> Option<BotPlayerInfo> {
        let target = i32::from(net_id);
        let player = self
            .sim
            .mp_state
            .players
            .iter()
            .find(|p| p.net_id == target && !p.dropped && !p.is_observer)?;
        Some(BotPlayerInfo {
            player_index: player.slot as i16,
            team: player.team,
        })
    }

    fn team_teammates(&self, bot_player_index: i16, bot_team: i16) -> Vec<i16> {
        if bot_team < 0 {
            return Vec::new();
        }
        let mut out: Vec<i16> = self
            .sim
            .mp_state
            .players
            .iter()
            .filter_map(|p| {
                let slot = p.slot as i16;
                (!p.dropped && !p.is_observer && p.team == bot_team && slot != bot_player_index)
                    .then_some(slot)
            })
            .collect();
        out.sort_unstable();
        out
    }

    fn is_team_captain(&self, bot_player_index: i16, bot_team: i16) -> bool {
        if bot_team < 0 {
            return false;
        }
        if let Some(team) = self.sim.mp_state.teams.iter().find(|t| t.team == bot_team)
            && team.captain_player >= 0
        {
            return team.captain_player == bot_player_index;
        }
        let teammates = self.team_teammates(bot_player_index, bot_team);
        teammates.iter().all(|&other| bot_player_index < other)
    }

    fn teams_are_allied(&self, team_a: i16, team_b: i16) -> bool {
        team_a >= 0 && team_b >= 0 && self.sim.data.teams_are_allied(team_a, team_b)
    }

    fn map_cells(&self) -> (i32, i32) {
        let cw = i32::from(self.sim.data.mesh.mesh.cell_width);
        let ch = i32::from(self.sim.data.mesh.mesh.cell_height);
        if cw > 0 && ch > 0 { (cw, ch) } else { (32, 32) }
    }

    fn has_terrain_cells(&self) -> bool {
        let m = &self.sim.data.mesh.mesh;
        m.cell_width > 0 && m.cell_height > 0 && !m.cells.is_empty()
    }

    fn has_terrain_heights(&self) -> bool {
        self.has_terrain_cells()
    }

    fn sample_cell_terrain(&self, cx: i32, cy: i32) -> CellTerrainSample {
        if !self.has_terrain_cells() {
            return CellTerrainSample::default();
        }
        let cell = mesh_cell(&self.sim.data.mesh.mesh, cx, cy);
        let phys_h = i32::from(cell.physical_height);
        let media_h = i32::from(cell.media_height);
        if cell.flags & M3_CELL_FLAG_KILLED != 0 {
            return CellTerrainSample {
                ground_z: phys_h,
                walkable_halves: 0,
                media: MediaDepth::Dry,
                killed: true,
            };
        }
        let lo = usize::from(cell.flags & 0x0f);
        let hi = usize::from((cell.flags >> 4) & 0x0f);
        let walkable_halves =
            u8::from(is_m3_nibble_walkable(hi)) + u8::from(is_m3_nibble_walkable(lo));
        let media = classify_m3_media(cell.flags, phys_h, media_h);
        CellTerrainSample {
            ground_z: phys_h,
            walkable_halves,
            media,
            killed: false,
        }
    }

    fn sample_ground_z(&self, pos: (i32, i32)) -> i32 {
        if !self.has_terrain_heights() {
            return 0;
        }
        get_mesh_height(
            &self.sim.data.mesh.mesh,
            pos.0,
            pos.1,
            MeshHeightMode::Physical,
        )
    }

    fn is_point_wet_for_explosives(&self, pos: (i32, i32)) -> bool {
        if !self.has_terrain_cells() {
            return false;
        }
        let mesh = &self.sim.data.mesh.mesh;
        let cw = i32::from(mesh.cell_width);
        let ch = i32::from(mesh.cell_height);
        let cx = pos.0 >> 9;
        let cy = pos.1 >> 9;
        if cx < 0 || cy < 0 || cx >= cw || cy >= ch {
            return false;
        }
        let cell = mesh_cell(mesh, cx, cy);
        if cell.flags & M3_CELL_FLAG_KILLED != 0 {
            return false;
        }
        let phys_h = i32::from(cell.physical_height);
        let media_h = i32::from(cell.media_height);
        if classify_m3_media(cell.flags, phys_h, media_h) != MediaDepth::Dry {
            return true;
        }
        cell.flags & M3_CELL_FLAG_MEDIA != 0
            && get_mesh_height(mesh, pos.0, pos.1, MeshHeightMode::Media)
                > get_mesh_height(mesh, pos.0, pos.1, MeshHeightMode::Physical)
    }

    fn definition_count(&self) -> usize {
        self.definitions.len()
    }

    fn classify_definition(&self, def_idx: usize) -> UnitProfile {
        let Some(&mons_tag) = self.definitions.get(def_idx) else {
            return default_melee_profile();
        };
        classify_m3_definition(&self.sim.data, mons_tag)
    }

    fn refine_unit_profile(&self, unit_slot: usize, mut base: UnitProfile) -> UnitProfile {
        let Some(m) = self.sim.monsters.get(unit_slot) else {
            return base;
        };
        if let Some(arti_tag) = m.carried_artifact
            && let Some(arti) = self.sim.data.artifact_defs.get(&arti_tag)
            && m3_attack_is_healing(&self.sim.data, &arti.attack)
        {
            base.role = UnitRole::HealerSupport;
            base.heal_untargeted = (arti.attack.flags & ATTACK_FLAG_ALWAYS_IN_RANGE) != 0;
            base.unit_weight = base.unit_weight.max(350);
            return base;
        }
        if base.role == UnitRole::HealerSupport {
            match self.sim.special_ability_kind(&[m.identifier]) {
                M3SpecialAbilityKind::Instant => base.heal_untargeted = true,
                M3SpecialAbilityKind::Targeted => base.heal_untargeted = false,
                M3SpecialAbilityKind::None => {}
            }
        }
        base
    }

    fn unit_count(&self) -> usize {
        self.sim.monsters.len()
    }

    fn unit(&self, slot: usize) -> Option<UnitView> {
        let m = self.sim.monsters.get(slot)?;
        let obj = self.sim.objects.get(m.object_index)?;
        let def = self.sim.data.monster_defs.get(&m.monster_tag);
        let is_ambient = def.is_some_and(|d| d.is_ambient() || d.monster_class() == 6);
        let alive = m.alive
            && m.identifier != 0
            && (m.flags & MONS_FLAG_INACTIVE) == 0
            && (obj.flags & OBJ_FLAG_INACTIVE) == 0
            && !matches!(m.action, ACTION_DYING | ACTION_DEAD | ACTION_ACTION_15);
        let invisible = (m.flags & MONS_FLAG_INACTIVE) != 0;
        let controllable = alive
            && m.controllable
            && !invisible
            && (m.flags & MONS_FLAG_UNCONTROLLABLE) == 0
            && (m.flags2 & M3_MONS_FLAG2_LOCKED_MASK) == 0
            && m.action != ACTION_ACTION_16;
        let submerged = (obj.flags & OBJ_FLAG_SUBMERGED) != 0;
        let submerged_hidden = submerged && is_m3_submerged_hidden(self.sim, obj);
        let is_vip = (m.flags2 & 0x0000_0800) != 0;
        let is_prey = (m.flags2 & 0x0000_2000) != 0;
        let perceivable_by_enemy = alive
            && !invisible
            && (!is_ambient || is_prey)
            && (m.flags2 & M3_MONS_FLAG2_MAGICAL_INVISIBLE_MASK) == 0
            && !submerged_hidden;

        let health = i32::from(obj.vitality).max(0);
        let max_health = i32::from(obj.max_vitality).max(health).max(1);
        let auto_engage_range = def.map_or(0, |d| d.sight_range().max(0));
        let velocity = estimate_m3_velocity(m, obj);

        Some(UnitView {
            slot,
            id: m.identifier as u16,
            definition: self.definition_index(m.monster_tag),
            player_index: m.owner_player,
            team: m.team,
            position: (obj.x, obj.y),
            z: obj.z,
            velocity,
            facing: obj.facing,
            health,
            max_health,
            alive,
            controllable,
            invisible,
            perceivable_by_enemy,
            submerged,
            in_melee_swing: matches!(m.action, ACTION_TURNING_TO_ATTACK | ACTION_ATTACKING),
            has_target_order: (m.flags & MONS_FLAG_HAS_TARGET) != 0,
            target_slot: m.target,
            has_attack_location_order: (m.flags & M3_MONS_FLAG_ATTACK_LOCATION) != 0
                && m.attack_target_pos.is_some(),
            attack_location: m.attack_target_pos.map_or((0, 0), |p| (p[0], p[1])),
            skip_ranged_squad_move: (m.flags & M3_MONS_FLAG_SPECIAL_ORDER) != 0
                || m.special_requested,
            auto_engage_range,
            is_vip,
            is_prey,
        })
    }

    fn unit_damage_modifiers(&self, unit_slot: usize) -> [i16; 9] {
        let Some(m) = self.sim.monsters.get(unit_slot) else {
            return [NORMAL_DAMAGE_MODIFIER; 9];
        };
        if let Some(arti_tag) = m.carried_artifact
            && let Some(arti) = self.sim.data.artifact_defs.get(&arti_tag)
            && (arti.flags & 0x1_0000) == 0
        {
            return arti.effect_modifiers;
        }
        self.sim
            .data
            .monster_defs
            .get(&m.monster_tag)
            .and_then(|d| d.object_tag)
            .and_then(|ot| self.sim.data.object_defs.get(&ot))
            .map_or([NORMAL_DAMAGE_MODIFIER; 9], |od| od.effect_modifiers)
    }

    fn healer_action(&self, unit_slot: usize) -> Option<HealerAction> {
        let m = self.sim.monsters.get(unit_slot)?;
        if !m.alive || m.identifier == 0 || (m.flags & MONS_FLAG_INACTIVE) != 0 {
            return None;
        }
        if let Some(arti_tag) = m.carried_artifact
            && let Some(arti) = self.sim.data.artifact_defs.get(&arti_tag)
            && m3_attack_is_healing(&self.sim.data, &arti.attack)
        {
            let has_charges = arti.initial_charges == 0
                || m.carried_object
                    .and_then(|oi| self.sim.objects.get(oi))
                    .is_some_and(|o| o.artifact_charges > 0)
                || self
                    .sim
                    .objects
                    .get(m.object_index)
                    .is_some_and(|o| o.artifact_charges > 0);
            if has_charges {
                return Some(HealerAction::Ready {
                    untargeted: (arti.attack.flags & ATTACK_FLAG_ALWAYS_IN_RANGE) != 0,
                });
            }
        }

        let def = self.sim.data.monster_defs.get(&m.monster_tag)?;
        for atk in &def.attacks {
            if !atk.is_valid() || !m3_attack_is_healing(&self.sim.data, atk) {
                continue;
            }
            let carried_ok =
                (atk.flags & M3_ATTACK_FLAG_USES_CARRIED) == 0 || m.carried_object.is_some();
            let ammo_ok = (atk.flags & ATTACK_FLAG_USES_AMMO) == 0 || m.ammo_remaining >= 1;
            let mana_ok = atk.mana_cost <= 0 || m.mana >= atk.mana_cost;
            if carried_ok && ammo_ok && mana_ok {
                let untargeted = if atk.is_special() {
                    match self.sim.special_ability_kind(&[m.identifier]) {
                        M3SpecialAbilityKind::Instant => true,
                        M3SpecialAbilityKind::Targeted => false,
                        M3SpecialAbilityKind::None => {
                            (atk.flags & ATTACK_FLAG_ALWAYS_IN_RANGE) != 0
                        }
                    }
                } else {
                    (atk.flags & ATTACK_FLAG_ALWAYS_IN_RANGE) != 0
                };
                return Some(HealerAction::Ready { untargeted });
            }
        }
        None
    }

    fn scavenged_item_action(&self, unit_slot: usize) -> Option<UnitSpecialAction> {
        let m = self.sim.monsters.get(unit_slot)?;
        if !m.alive || m.identifier == 0 || (m.flags & MONS_FLAG_INACTIVE) != 0 {
            return None;
        }
        if let Some(arti_tag) = m.carried_artifact
            && let Some(arti) = self.sim.data.artifact_defs.get(&arti_tag)
            && !m3_attack_is_healing(&self.sim.data, &arti.attack)
        {
            let has_charges = arti.initial_charges == 0
                || m.carried_object
                    .and_then(|oi| self.sim.objects.get(oi))
                    .is_some_and(|o| o.artifact_charges > 0)
                || self
                    .sim
                    .objects
                    .get(m.object_index)
                    .is_some_and(|o| o.artifact_charges > 0);
            if has_charges
                && (arti.attack.mana_cost <= 0 || m.mana >= arti.attack.mana_cost)
                && let Some(action) = m3_attack_to_action(&self.sim.data, &arti.attack, None, false)
            {
                return Some(action);
            }
        }
        if m.carried_object.is_some()
            && let Some(def) = self.sim.data.monster_defs.get(&m.monster_tag)
        {
            for atk in &def.attacks {
                if !atk.is_valid() || (atk.flags & M3_ATTACK_FLAG_USES_CARRIED) == 0 {
                    continue;
                }
                let ammo_ok = (atk.flags & ATTACK_FLAG_USES_AMMO) == 0 || m.ammo_remaining >= 1;
                let mana_ok = atk.mana_cost <= 0 || m.mana >= atk.mana_cost;
                if ammo_ok
                    && mana_ok
                    && let Some(action) = m3_attack_to_action(&self.sim.data, atk, None, false)
                {
                    return Some(action);
                }
            }
        }
        None
    }

    fn satchel_trap_action(&self, unit_slot: usize) -> Option<UnitSpecialAction> {
        let m = self.sim.monsters.get(unit_slot)?;
        if !m.alive || m.identifier == 0 || (m.flags & MONS_FLAG_INACTIVE) != 0 {
            return None;
        }
        let def = self.sim.data.monster_defs.get(&m.monster_tag)?;
        for atk in &def.attacks {
            if !atk.is_valid() {
                continue;
            }
            let mut visited = [FourCC([0; 4]); MAX_PROJ_TREE_DEPTH + 1];
            let traits = atk
                .projectile
                .map(|p| inspect_m3_projectile_tree(&self.sim.data, p, 0, &mut visited))
                .unwrap_or_default();
            if m3_is_satchel_trap_attack(&self.sim.data, atk, traits)
                && m.ammo_remaining >= 1
                && ((atk.flags & M3_ATTACK_FLAG_USES_CARRIED) == 0 || m.carried_object.is_some())
                && (atk.mana_cost <= 0 || m.mana >= atk.mana_cost)
            {
                return m3_attack_to_action(&self.sim.data, atk, None, true);
            }
        }
        None
    }

    fn combat_special_action(&self, unit_slot: usize) -> Option<UnitSpecialAction> {
        let m = self.sim.monsters.get(unit_slot)?;
        if !m.alive || m.identifier == 0 || (m.flags & MONS_FLAG_INACTIVE) != 0 {
            return None;
        }
        let def = self.sim.data.monster_defs.get(&m.monster_tag)?;
        let kind_override = match self.sim.special_ability_kind(&[m.identifier]) {
            M3SpecialAbilityKind::Instant => Some(true),
            M3SpecialAbilityKind::Targeted => Some(false),
            M3SpecialAbilityKind::None => None,
        };
        for atk in &def.attacks {
            if !atk.is_valid()
                || !atk.is_special()
                || (atk.flags & M3_ATTACK_FLAG_USES_CARRIED) != 0
            {
                continue;
            }
            let ammo_ok = (atk.flags & ATTACK_FLAG_USES_AMMO) == 0 || m.ammo_remaining >= 1;
            let mana_ok = atk.mana_cost <= 0 || m.mana >= atk.mana_cost;
            if !ammo_ok || !mana_ok {
                continue;
            }
            let mut visited = [FourCC([0; 4]); MAX_PROJ_TREE_DEPTH + 1];
            let traits = atk
                .projectile
                .map(|p| inspect_m3_projectile_tree(&self.sim.data, p, 0, &mut visited))
                .unwrap_or_default();
            if m3_is_satchel_trap_attack(&self.sim.data, atk, traits) {
                continue;
            }
            if let Some(action) = m3_attack_to_action(&self.sim.data, atk, kind_override, false) {
                return Some(action);
            }
        }
        None
    }

    fn flight_count(&self) -> usize {
        self.sim.projectiles.len()
    }

    fn flight(&self, index: usize) -> Option<ProjectileFlightView> {
        let p = self.sim.projectiles.get(index)?;
        if !p.alive {
            return None;
        }
        let obj = self.sim.objects.get(p.object_index)?;
        if obj.flags & OBJ_FLAG_INACTIVE != 0 {
            return None;
        }
        let proj_def = self.sim.data.proj_defs.get(&p.def_tag);
        let gravity = proj_def
            .and_then(|d| d.tag.object_tag)
            .and_then(|ot| self.sim.data.object_defs.get(&ot))
            .map_or(-2, |od| {
                let g = i32::from(od.gravity);
                if g == 0 { -2 } else { g }
            });
        let owner_team = if p.owner_team >= 0 {
            Some(p.owner_team)
        } else {
            p.owner_monster
                .and_then(|mi| self.sim.monsters.get(mi))
                .map(|m| m.team)
        };
        let tracking_key = if obj.identifier != 0 {
            i32::from(obj.identifier)
        } else {
            (index as i32) ^ 0x2000_0000
        };

        Some(ProjectileFlightView {
            tracking_key,
            position: (obj.x, obj.y),
            z: obj.z,
            velocity: (i32::from(obj.vx), i32::from(obj.vy), i32::from(obj.vz)),
            gravity,
            countdown: i32::from(if p.delay > 0 { p.delay } else { p.lifespan }),
            at_rest: (obj.flags & OBJ_FLAG_AT_REST) != 0,
            explosive_blast_radius: is_m3_explosive_projectile(&self.sim.data, p.def_tag),
            is_high_damage_linear: is_m3_high_damage_linear_projectile(&self.sim.data, p.def_tag),
            media_extinguished: is_m3_projectile_media_extinguished(&self.sim.data, p.def_tag),
            owner_team,
            target_slot: p.target_monster,
        })
    }

    fn objective_flag_count(&self) -> usize {
        self.sim.mp_state.flags.records.len()
    }

    fn objective_flag(&self, index: usize) -> Option<ObjectiveFlagView> {
        let flag = self.sim.mp_state.flags.records.get(index)?;
        let obj = self.sim.objects.get(flag.object_index);
        let position = obj
            .filter(|o| o.flags & OBJ_FLAG_INACTIVE == 0)
            .map_or((flag.x, flag.y), |o| (o.x, o.y));
        let touched_mask = if flag.number >= 0 {
            let bit = 1u32 << ((flag.number as u32) & 0x1f);
            let mut mask = 0u32;
            for rec in &self.sim.mp_state.teams {
                if rec.team >= 0 && rec.team < 32 && (rec.numbers_taken & bit) != 0 {
                    mask |= 1u32 << (rec.team as u32);
                }
            }
            mask
        } else {
            0
        };
        Some(ObjectiveFlagView {
            position,
            holder_team: flag.team,
            original_team: flag.original_team,
            is_movable_ball: flag.kind != 0,
            object_index: i16::try_from(flag.object_index).unwrap_or(-1),
            object_identifier: obj.map_or(0, |o| o.identifier),
            touched_mask,
        })
    }

    fn pickable_items(&self) -> Vec<PickableItemView> {
        let mut out = Vec::new();
        for (obj_idx, obj) in self.sim.objects.iter().enumerate() {
            if obj.identifier == 0
                || obj.flags & OBJ_FLAG_INACTIVE != 0
                || obj.flags & M3_OBJ_FLAG_NO_SHAPE != 0
                || obj.flags & M3_OBJ_FLAG_FORCED_PICKUP != 0
            {
                continue;
            }
            let Ok(object_index) = i16::try_from(obj_idx) else {
                continue;
            };
            let (def_tag, active_delay) = match obj.owner_type {
                4 => {
                    let Some(tag) = obj.dormant_proj_tag else {
                        continue;
                    };
                    (tag, 0i16)
                }
                3 => {
                    let at_rest = (obj.flags & OBJ_FLAG_AT_REST != 0)
                        || (obj.vx == 0 && obj.vy == 0 && obj.vz == 0);
                    if !at_rest {
                        continue;
                    }
                    let Some(tag) = obj.active_proj_tag else {
                        continue;
                    };
                    let delay = self
                        .sim
                        .projectiles
                        .iter()
                        .find(|p| p.alive && p.object_index == obj_idx)
                        .map_or(0, |p| p.delay);
                    (tag, delay)
                }
                _ => continue,
            };
            let Some((priority, is_explosive)) =
                score_m3_pickable_projectile(&self.sim.data, def_tag)
            else {
                continue;
            };
            if is_explosive && active_delay > 0 {
                continue;
            }
            out.push(PickableItemView {
                object_index,
                object_identifier: obj.identifier,
                position: (obj.x, obj.y),
                priority,
                is_explosive,
                is_healing: false,
            });
        }
        out
    }

    fn can_unit_pick_up(&self, unit_slot: usize, item: &PickableItemView) -> bool {
        if unit_slot >= self.sim.monsters.len() {
            return false;
        }
        let Ok(obj_idx) = usize::try_from(item.object_index) else {
            return false;
        };
        let Some(obj) = self.sim.objects.get(obj_idx) else {
            return false;
        };
        if obj.identifier == 0 || obj.identifier != item.object_identifier {
            return false;
        }
        let bits = monster_could_pick_up_object(
            &self.sim.data,
            &self.sim.objects,
            &self.sim.monsters,
            unit_slot,
            obj_idx,
            obj.generation,
        );
        bits != 0 && bits != 3
    }

    fn unit_trading_view(&self, bot_team: i16) -> Option<UnitTradingView> {
        let state = self.sim.unit_trading_state(bot_team)?;
        if !state.allowed && !state.unit_trading_applied {
            return None;
        }
        let rows: Vec<UnitTradeRowView> = state
            .rows
            .iter()
            .map(|row| {
                let monster_def_index = self
                    .sim
                    .data
                    .unit_defs
                    .get(&row.unit_tag)
                    .map_or(self.definitions.len(), |u| {
                        self.definition_index(u.monster_tag)
                    });
                UnitTradeRowView {
                    monster_def_index,
                    cost: i32::from(row.cost.max(0)),
                    initial_count: row.current,
                    min_count: row.minimum,
                    max_count: row.maximum,
                    tradable: row.adjustable,
                }
            })
            .collect();
        if rows.is_empty() {
            return None;
        }
        Some(UnitTradingView {
            available_points: (state.budget - state.spent).max(0),
            rows,
            already_applied: state.unit_trading_applied,
        })
    }
}

impl BotCommandEncoder for M3WorldView<'_> {
    fn encode_sync_formation(&self, bot_net_id: u8) -> Option<CommandPacket> {
        Some(encode_m3_sync_formation(
            0,
            bot_net_id,
            &self.formation_definition.fields,
        ))
    }

    fn encode_movement(
        &self,
        bot_net_id: u8,
        unit_ids: &[u16],
        waypoints: &[(i32, i32)],
        formation: Option<i16>,
        facing: Option<u16>,
    ) -> Option<CommandPacket> {
        let valid_units: Vec<u16> = dedup_nonzero_m3_units(unit_ids)
            .into_iter()
            .filter(|&id| self.monster_slot_by_identifier(id).is_some())
            .collect();
        if valid_units.is_empty() || waypoints.is_empty() {
            return None;
        }
        let points: Vec<(i32, i32)> = waypoints
            .iter()
            .take(MAX_WAYPOINTS)
            .map(|&p| self.clamp_world_point(p))
            .collect();
        let mut flags = 0u16;
        let mut form_val = 0i16;
        let mut face_val = 0u16;
        if let Some(f) = facing {
            flags |= M3_MOVEMENT_FLAG_FACING;
            face_val = f;
        }
        if let Some(form) = formation {
            flags |= M3_MOVEMENT_FLAG_FORMATION;
            form_val = if commands::is_valid_formation_id(form) {
                form
            } else {
                commands::FORMATION_SHORT_LINE
            };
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
        Some(CommandPacket::parse(0, bot_net_id, M3_WIRE_MOVEMENT, &raw))
    }

    fn encode_target(
        &self,
        bot_net_id: u8,
        flags: u16,
        attacker_ids: &[u16],
        target_ids: &[u16],
    ) -> Option<CommandPacket> {
        let attackers: Vec<u16> = dedup_nonzero_m3_units(attacker_ids)
            .into_iter()
            .filter(|&id| self.monster_slot_by_identifier(id).is_some())
            .collect();
        let targets: Vec<u16> = dedup_nonzero_m3_units(target_ids)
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
        Some(CommandPacket::parse(0, bot_net_id, M3_WIRE_TARGET, &raw))
    }

    fn encode_attack_location(
        &self,
        bot_net_id: u8,
        point: (i32, i32),
        special: bool,
        unit_ids: &[u16],
    ) -> Option<CommandPacket> {
        let valid_units: Vec<u16> = dedup_nonzero_m3_units(unit_ids)
            .into_iter()
            .filter(|&id| self.monster_slot_by_identifier(id).is_some())
            .collect();
        if valid_units.is_empty() {
            return None;
        }
        let pt = self.clamp_world_point(point);
        let z = if self.has_terrain_heights() {
            get_mesh_height(
                &self.sim.data.mesh.mesh,
                pt.0,
                pt.1,
                MeshHeightMode::Surface,
            )
        } else {
            0
        };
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
            M3_WIRE_ATTACK_LOCATION,
            &raw,
        ))
    }

    fn encode_general(
        &self,
        bot_net_id: u8,
        action: u16,
        unit_ids: &[u16],
    ) -> Option<CommandPacket> {
        let valid_units: Vec<u16> = dedup_nonzero_m3_units(unit_ids)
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
        let valid_units: Vec<u16> = dedup_nonzero_m3_units(unit_ids)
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
        Some(CommandPacket::parse(0, bot_net_id, M3_WIRE_PICK_UP, &raw))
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
        let valid_units: Vec<u16> = dedup_nonzero_m3_units(unit_ids)
            .into_iter()
            .filter(|&id| self.monster_slot_by_identifier(id).is_some())
            .collect();
        if valid_units.is_empty() {
            return None;
        }
        let raw = encode_m3_detach_payload(0, target_player_index, &valid_units);
        Some(CommandPacket::parse(0, bot_net_id, M3_WIRE_DETACH, &raw))
    }

    fn encode_unit_adjustment(&self, bot_net_id: u8, counts: &[i16]) -> Option<CommandPacket> {
        if counts.is_empty() || counts.len() > 16 {
            return None;
        }
        Some(encode_m3_unit_adjustment(0, bot_net_id, 0, counts))
    }
}

fn dedup_nonzero_m3_units(unit_ids: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(unit_ids.len().min(M3_MAX_COMMAND_UNITS));
    for &id in unit_ids {
        if id == 0 || out.contains(&id) {
            continue;
        }
        out.push(id);
        if out.len() >= M3_MAX_COMMAND_UNITS {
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

fn is_m3_nibble_walkable(t: usize) -> bool {
    t != M3_TERRAIN_WALKING_IMPASSABLE
        && t != M3_TERRAIN_FLYING_IMPASSABLE
        && t != M3_TERRAIN_DEEP_MEDIA_NIBBLE
}

fn classify_m3_media(flags: u16, phys_h: i32, media_h: i32) -> MediaDepth {
    let depth = media_h - phys_h;
    let flag_media = flags & M3_CELL_FLAG_MEDIA != 0;
    if !flag_media && depth <= 0 {
        return MediaDepth::Dry;
    }
    if depth >= M3_DEEP_MEDIA_THRESHOLD_WU {
        return MediaDepth::Deep;
    }
    if depth <= 0 && flag_media {
        let lo = usize::from(flags & 0x0f);
        let hi = usize::from((flags >> 4) & 0x0f);
        if (1..=3).contains(&hi) || (1..=3).contains(&lo) {
            return MediaDepth::Deep;
        }
    }
    MediaDepth::Shallow
}

fn is_m3_submerged_hidden(sim: &M3Sim, obj: &mandrake_m3_sim::M3Object) -> bool {
    let mesh = &sim.data.mesh.mesh;
    if mesh.cell_width == 0 || mesh.cell_height == 0 || mesh.cells.is_empty() {
        return false;
    }
    let media_h = get_mesh_height(mesh, obj.x, obj.y, MeshHeightMode::Media);
    let top_bound = i32::from(obj.max_z).max(WORLD_UNITS_PER_CELL / 2);
    media_h > obj.z + top_bound
}

fn estimate_m3_velocity(
    m: &mandrake_m3_sim::M3Monster,
    obj: &mandrake_m3_sim::M3Object,
) -> (i32, i32) {
    let vx = i32::from(obj.vx);
    let vy = i32::from(obj.vy);
    if vx != 0 || vy != 0 {
        return (vx, vy);
    }
    if m.action == ACTION_MOVING && m.movement_speed > 0 {
        let t = trig_tables();
        let idx = ((obj.facing.wrapping_add(0x20)) >> 6) as usize & 0x3ff;
        let wx = (i32::from(t.cosine[idx]) * i32::from(m.movement_speed)) >> 14;
        let wy = (i32::from(t.sine[idx]) * i32::from(m.movement_speed)) >> 14;
        return (wx, wy);
    }
    (0, 0)
}

#[derive(Debug, Clone, Copy, Default)]
struct M3ProjectileTraits {
    deals_positive_damage: bool,
    blast_radius: i32,
    area_flag: bool,
    has_chain_lightning: bool,
    has_bouncing_submunitions: bool,
    detonates_without_target: bool,
    speed: i32,
    damage_mod_mask: u16,
}

impl M3ProjectileTraits {
    fn is_explosive(&self) -> bool {
        self.blast_radius >= MIN_SIGNIFICANT_AOE_RADIUS_WU
            || (self.area_flag && self.blast_radius > 0)
            || self.has_chain_lightning
            || self.has_bouncing_submunitions
    }
}

fn classify_m3_definition(data: &M3Data, mons_tag: FourCC) -> UnitProfile {
    let Some(mons) = data.monster_defs.get(&mons_tag) else {
        return default_melee_profile();
    };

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

    for atk in &mons.attacks {
        if !atk.is_valid() {
            continue;
        }
        if m3_attack_is_healing(data, atk) {
            has_healer = true;
            heal_untargeted |= (atk.flags & ATTACK_FLAG_ALWAYS_IN_RANGE) != 0;
            continue;
        }
        can_throw_carried |= (atk.flags & M3_ATTACK_FLAG_USES_CARRIED) != 0;

        let mut visited = [FourCC([0; 4]); MAX_PROJ_TREE_DEPTH + 1];
        let traits = atk
            .projectile
            .map(|p| inspect_m3_projectile_tree(data, p, 0, &mut visited))
            .unwrap_or_default();
        let media_extinguished = atk
            .projectile
            .is_some_and(|p| is_m3_projectile_media_extinguished(data, p));

        let atk_max = i32::from(atk.max_range).max(0);
        let atk_min = i32::from(atk.min_range).max(0);
        let untargeted_self = (atk.flags & ATTACK_FLAG_ALWAYS_IN_RANGE) != 0;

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

        let is_special_atk = atk.is_special();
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
    let unit_weight = compute_m3_unit_weight(mons, role);
    let base_speed = i32::from(mons.i16_at(0x7e)).max(0);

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
        is_undead: mons.flags & MONS_DEF_FLAG_UNDEAD != 0,
        can_throw_carried,
        primary_damage_mod_mask: if primary_damage_mod_mask != 0 {
            primary_damage_mod_mask
        } else {
            fallback_damage_mod_mask
        },
    }
}

fn compute_m3_unit_weight(mons: &mandrake_m3_sim::data::MonsterDef, role: UnitRole) -> i32 {
    let tag_cost = i32::from(mons.i16_at(0x1f6));
    if tag_cost > 0 {
        return tag_cost * 100;
    }
    let role_bonus = match role {
        UnitRole::MeleeVanguard => 200,
        UnitRole::RangedDirect => 250,
        UnitRole::ExplosiveArtillery => 350,
        UnitRole::Detonator => 250,
        UnitRole::HealerSupport => 300,
    };
    role_bonus.clamp(150, 2500)
}

fn m3_attack_is_healing(data: &M3Data, atk: &MonsterAttackDef) -> bool {
    let Some(proj_tag) = atk.projectile else {
        return false;
    };
    let Some(proj) = data.proj_defs.get(&proj_tag) else {
        return false;
    };
    let dmg = proj.damage();
    dmg.is_healing()
        || dmg.damage_type == DAMAGE_TYPE_HEALING
        || (dmg.deals_damage() && dmg.damage_min < 0)
}

fn m3_is_satchel_trap_attack(
    data: &M3Data,
    atk: &MonsterAttackDef,
    traits: M3ProjectileTraits,
) -> bool {
    atk.is_special()
        && (atk.flags & ATTACK_FLAG_ALWAYS_IN_RANGE) == 0
        && (atk.flags & ATTACK_FLAG_USES_AMMO) != 0
        && i32::from(atk.max_range) <= 3 * WORLD_UNITS_PER_CELL
        && !m3_attack_is_healing(data, atk)
        && traits.is_explosive()
}

fn m3_attack_to_action(
    data: &M3Data,
    atk: &MonsterAttackDef,
    instant_override: Option<bool>,
    attack_location_only: bool,
) -> Option<UnitSpecialAction> {
    if m3_attack_is_healing(data, atk) {
        return None;
    }
    let mut visited = [FourCC([0; 4]); MAX_PROJ_TREE_DEPTH + 1];
    let traits = atk
        .projectile
        .map(|p| inspect_m3_projectile_tree(data, p, 0, &mut visited))
        .unwrap_or_default();
    if !traits.deals_positive_damage && !traits.is_explosive() {
        return None;
    }
    let media_extinguished = atk
        .projectile
        .is_some_and(|p| is_m3_projectile_media_extinguished(data, p));
    let blast_radius_wu = if traits.is_explosive() {
        traits.blast_radius.max(DEFAULT_EXPLOSIVE_BLAST_RADIUS_WU)
    } else {
        traits.blast_radius.max(0)
    };
    let untargeted = instant_override.unwrap_or((atk.flags & ATTACK_FLAG_ALWAYS_IN_RANGE) != 0);
    if untargeted {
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
        use_special_flag: atk.is_special(),
    })
}

fn is_m3_projectile_media_extinguished(data: &M3Data, proj_tag: FourCC) -> bool {
    data.proj_defs
        .get(&proj_tag)
        .is_some_and(|p| p.tag.flags & M3_PROJ_FLAG_MEDIA_EXTINGUISHED != 0)
}

fn is_m3_explosive_projectile(data: &M3Data, proj_tag: FourCC) -> Option<i32> {
    let mut visited = [FourCC([0; 4]); MAX_PROJ_TREE_DEPTH + 1];
    let traits = inspect_m3_projectile_tree(data, proj_tag, 0, &mut visited);
    if traits.is_explosive() {
        Some(traits.blast_radius.max(DEFAULT_EXPLOSIVE_BLAST_RADIUS_WU))
    } else {
        None
    }
}

fn is_m3_high_damage_linear_projectile(data: &M3Data, proj_tag: FourCC) -> bool {
    let Some(proj) = data.proj_defs.get(&proj_tag) else {
        return false;
    };
    if proj.tag.flags & PROJ_FLAG_DETONATES_AT_CREATION != 0 {
        return false;
    }
    let dmg = proj.damage();
    if !dmg.deals_damage() || dmg.is_healing() || dmg.damage_type == DAMAGE_TYPE_HEALING {
        return false;
    }
    let max_dmg = i32::from(dmg.damage_min) + i32::from(dmg.damage_delta).max(0);
    max_dmg >= HIGH_DAMAGE_LINEAR_THRESHOLD
}

fn inspect_m3_projectile_tree(
    data: &M3Data,
    proj_tag: FourCC,
    depth: usize,
    visited: &mut [FourCC; MAX_PROJ_TREE_DEPTH + 1],
) -> M3ProjectileTraits {
    if depth > MAX_PROJ_TREE_DEPTH || visited[..depth].contains(&proj_tag) {
        return M3ProjectileTraits::default();
    }
    let Some(proj) = data.proj_defs.get(&proj_tag) else {
        return M3ProjectileTraits::default();
    };
    visited[depth] = proj_tag;

    let mut out = direct_m3_projectile_traits(data, proj);

    if let Some(sec_proj) = proj.tag.secondary_projectile {
        let is_mobile_sub = data
            .proj_defs
            .get(&sec_proj)
            .is_some_and(|sp| sp.tag.flags & PROJ_FLAG_DETONATES_AT_CREATION == 0);
        let sub = inspect_m3_projectile_tree(data, sec_proj, depth + 1, visited);
        merge_m3_sub_traits(&mut out, &sub, 1, is_mobile_sub);
    }

    for group_tag in [proj.tag.detonation_group, proj.tag.secondary_group]
        .into_iter()
        .flatten()
    {
        let Some(prgr) = data.prgr_defs.get(&group_tag) else {
            continue;
        };
        for part in &prgr.parts {
            let (count_base, count_delta) = part.count();
            let count = i32::from(count_base).max(1) + i32::from(count_delta).max(0);
            let Some(sub_tag) = part.projectile else {
                continue;
            };
            let is_mobile_sub = data
                .proj_defs
                .get(&sub_tag)
                .is_some_and(|sp| sp.tag.flags & PROJ_FLAG_DETONATES_AT_CREATION == 0);
            let sub = inspect_m3_projectile_tree(data, sub_tag, depth + 1, visited);
            merge_m3_sub_traits(&mut out, &sub, count, is_mobile_sub);
        }
    }

    out
}

fn direct_m3_projectile_traits(data: &M3Data, proj: &ProjectileDef) -> M3ProjectileTraits {
    let flags = proj.tag.flags;
    let dmg = proj.damage();
    let deals_damage =
        dmg.deals_damage() && !dmg.is_healing() && dmg.damage_type != DAMAGE_TYPE_HEALING;
    let positive_dmg =
        deals_damage && (dmg.damage_min > 0 || dmg.damage_delta > 0) && dmg.damage_min >= 0;
    let area_flag =
        deals_damage && (dmg.flags & (DAMAGE_FLAG_AREA | DAMAGE_FLAG_DELAYED_EXPLOSION) != 0);
    let mut radius = if deals_damage && dmg.damage_min >= 0 {
        i32::from(dmg.radius_min).max(0) + i32::from(dmg.radius_delta).max(0)
    } else {
        0
    };
    let has_lightning = (flags & PROJ_FLAG_LIGHTNING != 0)
        || proj
            .tag
            .lightning_tag
            .and_then(|lt| data.ligh_defs.get(&lt))
            .is_some();
    if let Some(ligh) = proj
        .tag
        .lightning_tag
        .and_then(|lt| data.ligh_defs.get(&lt))
    {
        let lr =
            i32::from(ligh.damage.radius_min).max(0) + i32::from(ligh.damage.radius_delta).max(0);
        radius = radius.max(lr);
    }
    let mut damage_mod_mask = 0u16;
    if positive_dmg && let Some(idx) = damage_modifier_index(dmg.damage_type, dmg.flags) {
        damage_mod_mask |= 1u16 << idx;
    }
    if has_lightning {
        damage_mod_mask |= 1u16 << 3;
    }

    M3ProjectileTraits {
        deals_positive_damage: positive_dmg,
        blast_radius: radius,
        area_flag,
        has_chain_lightning: has_lightning,
        has_bouncing_submunitions: false,
        detonates_without_target: flags & PROJ_FLAG_DETONATES_WITHOUT_TARGET != 0,
        speed: i32::from(proj.i16_at(0x20)).max(0),
        damage_mod_mask,
    }
}

fn merge_m3_sub_traits(
    dst: &mut M3ProjectileTraits,
    sub: &M3ProjectileTraits,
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

fn score_m3_pickable_projectile(data: &M3Data, proj_tag: FourCC) -> Option<(i32, bool)> {
    let proj = data.proj_defs.get(&proj_tag)?;
    let explosive_blast = is_m3_explosive_projectile(data, proj_tag);
    let mut has_artifact = false;
    let mut has_healing_artifact = false;
    for tag in [Some(proj_tag), proj.tag.secondary_projectile]
        .into_iter()
        .flatten()
    {
        if let Some(p) = data.proj_defs.get(&tag)
            && let Some(arti_tag) = p.artifact_tag()
            && let Some(arti) = data.artifact_defs.get(&arti_tag)
        {
            has_artifact = true;
            if m3_attack_is_healing(data, &arti.attack) {
                has_healing_artifact = true;
            }
        }
    }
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
    } else if is_m3_high_damage_linear_projectile(data, proj_tag) || proj.damage().deals_damage() {
        400
    } else {
        250
    };
    Some((priority, explosive_blast.is_some()))
}
