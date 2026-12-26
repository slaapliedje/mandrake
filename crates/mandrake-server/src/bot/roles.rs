use mandrake_rec::WORLD_UNITS_PER_CELL;
use mandrake_sim::engine_rng::EngineWorld;

use crate::bot::myth2::Myth2EngineWorldView;
use crate::bot::world::BotWorldView;

pub use crate::bot::myth2::{
    MONSTER_FLAG_INVISIBLE, MONSTER_FLAG_UNCONTROLLABLE, MONSTER_FLAG8_LOCKED_MASK,
    MONSTER_FLAG8_MAGICAL_INVISIBLE_MASK, MONSTER_FLAG8_NONCOMBATANT, MONSTER_MODE_DEAD,
    MONSTER_MODE_DYING, OBJECT_FLAG_MEDIA_SUBMERGED, OBJECT_FLAG_NO_SHAPE,
    PROJECTILE_FLAG_MEDIA_EXTINGUISHED, classify_definition, classify_monster,
    is_enemy_perceivable, is_explosive_projectile, is_friendly_controllable,
    is_friendly_or_allied_present, is_high_damage_linear_projectile, is_monster_alive_and_present,
    is_projectile_extinguished_by_media, monster_combat_value, monster_hp_percent,
    projectile_heals_or_artifact_heals,
};

pub const MELEE_RANGE_THRESHOLD_WU: i32 = 2 * WORLD_UNITS_PER_CELL + (WORLD_UNITS_PER_CELL / 2);
pub const NORMAL_DAMAGE_MODIFIER: i16 = 0x100;
pub(crate) const MIN_SIGNIFICANT_AOE_RADIUS_WU: i32 = WORLD_UNITS_PER_CELL / 2;
pub(crate) const DEFAULT_EXPLOSIVE_BLAST_RADIUS_WU: i32 = 2 * WORLD_UNITS_PER_CELL;
pub(crate) const DEFAULT_PROJECTILE_SPEED_WU: i32 = 256;
pub(crate) const HIGH_DAMAGE_LINEAR_THRESHOLD: i32 = 256;
pub(crate) const MAX_PROJ_TREE_DEPTH: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UnitRole {
    MeleeVanguard,
    RangedDirect,
    ExplosiveArtillery,
    Detonator,
    HealerSupport,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitProfile {
    pub role: UnitRole,
    pub min_range: i32,
    pub max_range: i32,
    pub blast_radius: i32,
    pub projectile_speed: i32,
    pub unit_weight: i32,
    pub base_speed: i32,
    pub attack_recovery_ticks: i32,
    pub duds_in_water: bool,
    pub flat_trajectory_explosive: bool,
    pub self_detonation_untargeted: bool,
    pub heal_untargeted: bool,
    pub is_undead: bool,
    pub can_throw_carried: bool,
    pub primary_damage_mod_mask: u16,
}

pub(crate) fn damage_modifier_index(damage_type: i16, damage_flags: u16) -> Option<usize> {
    if damage_type < 0 {
        return None;
    }
    match damage_type as u16 {
        0 => Some(2),
        1 | 9 => Some(4),
        2 | 3 => None,
        6 => Some(6),
        8 => Some(3),
        10 => Some(7),
        11 => Some(8),
        _ => Some(usize::from((damage_flags >> 3) & 1)),
    }
}

pub fn effective_damage_modifier(damage_mod_mask: u16, target_modifiers: &[i16; 9]) -> i16 {
    if damage_mod_mask == 0 {
        return NORMAL_DAMAGE_MODIFIER;
    }
    let mut best = 0i16;
    for (idx, &modifier) in target_modifiers.iter().enumerate() {
        if damage_mod_mask & (1u16 << idx) != 0 {
            best = best.max(modifier.max(0));
        }
    }
    best
}

#[derive(Debug, Clone, Default)]
pub struct RoleCache {
    by_definition: Vec<Option<UnitProfile>>,
}

impl RoleCache {
    pub fn clear(&mut self) {
        self.by_definition.clear();
    }

    pub fn definition_profile_for<W: BotWorldView + ?Sized>(
        &mut self,
        world: &W,
        def_idx: usize,
    ) -> UnitProfile {
        let count = world.definition_count();
        if self.by_definition.len() != count {
            self.by_definition.clear();
            self.by_definition.resize(count, None);
        }
        if let Some(Some(cached)) = self.by_definition.get(def_idx) {
            return *cached;
        }
        let profile = world.classify_definition(def_idx);
        if let Some(slot) = self.by_definition.get_mut(def_idx) {
            *slot = Some(profile);
        }
        profile
    }

    pub fn unit_profile<W: BotWorldView + ?Sized>(
        &mut self,
        world: &W,
        unit_slot: usize,
    ) -> UnitProfile {
        let Some(unit) = world.unit(unit_slot) else {
            return default_melee_profile();
        };
        let base = self.definition_profile_for(world, unit.definition);
        world.refine_unit_profile(unit_slot, base)
    }

    pub fn definition_profile(&mut self, world: &EngineWorld, def_idx: usize) -> UnitProfile {
        let view = Myth2EngineWorldView::new(world);
        self.definition_profile_for(&view, def_idx)
    }

    pub fn monster_profile(&mut self, world: &EngineWorld, monster_idx: usize) -> UnitProfile {
        let view = Myth2EngineWorldView::new(world);
        self.unit_profile(&view, monster_idx)
    }
}

pub fn default_melee_profile() -> UnitProfile {
    UnitProfile {
        role: UnitRole::MeleeVanguard,
        min_range: 0,
        max_range: WORLD_UNITS_PER_CELL,
        blast_radius: 0,
        projectile_speed: DEFAULT_PROJECTILE_SPEED_WU,
        unit_weight: 200,
        base_speed: 12,
        attack_recovery_ticks: 15,
        duds_in_water: false,
        flat_trajectory_explosive: false,
        self_detonation_untargeted: false,
        heal_untargeted: false,
        is_undead: false,
        can_throw_carried: false,
        primary_damage_mod_mask: 0,
    }
}
