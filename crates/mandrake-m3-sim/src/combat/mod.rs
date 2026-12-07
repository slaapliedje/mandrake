mod attacks;
mod ballistics;
mod damage;
mod targeting;

pub use attacks::*;
pub use damage::*;
pub use targeting::*;

use mandrake_common::FourCC;

use crate::data::{M3Data, MonsterDef};
use crate::monsters::MONS_FLAG_INACTIVE;
use crate::setup::{M3Monster, M3Object};

pub const SITE_DAMAGE_ROLL: u32 = 70;
pub const SITE_DAMAGE_RADIUS: u32 = 71;
pub const SITE_ATTACK_MISS: u32 = 72;
pub const SITE_ATTACK_VEL: u32 = 73;
pub const SITE_ATTACK_ERROR: u32 = 74;
pub const SITE_ATTACK_RECOVERY: u32 = 75;
pub const SITE_DAMAGE_DODGE: u32 = 77;
pub const SITE_DAMAGE_SOUND: u32 = 78;
pub const SITE_ATTACK_BLOCK: u32 = 79;
pub const SITE_BERSERK_KILL_TAUNT: u32 = 112;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TeamCombatStats {
    pub kills: u32,
    pub casualties: u32,
    pub damage_dealt: u32,
    pub damage_taken: u32,
    pub weighted_damage_to: [i32; 16],
    pub kills_to: [i32; 16],
}

fn team_has_monster_palette(data: &M3Data, team: i16, monster_tag: FourCC) -> bool {
    data.mesh.mesh.palettes.iter().any(|pal| {
        if pal.marker_type != 3 {
            return false;
        }
        let pal_team = if (pal.flags & 0x10) != 0 {
            0
        } else {
            pal.team_index()
        };
        pal_team == team
            && data
                .unit_defs
                .get(&pal.tag_id)
                .is_some_and(|u| u.monster_tag == monster_tag)
    })
}

pub fn are_hostile(data: &M3Data, monsters: &[M3Monster], mi: usize, other_mi: usize) -> bool {
    if mi == other_mi {
        return false;
    }
    let a = &monsters[mi];
    let b = &monsters[other_mi];
    if !a.alive
        || !b.alive
        || (a.flags & MONS_FLAG_INACTIVE) != 0
        || (b.flags & MONS_FLAG_INACTIVE) != 0
    {
        return false;
    }
    let a_ambient = data
        .monster_defs
        .get(&a.monster_tag)
        .is_some_and(MonsterDef::is_ambient);
    let b_ambient = data
        .monster_defs
        .get(&b.monster_tag)
        .is_some_and(MonsterDef::is_ambient);
    if a_ambient || b_ambient {
        return false;
    }
    if (a.flags2 & 0x4000) != 0 || (b.flags2 & 0x4000) != 0 {
        return true;
    }
    !data.teams_are_allied(a.team, b.team)
}

pub fn are_allies(data: &M3Data, monsters: &[M3Monster], mi: usize, other_mi: usize) -> bool {
    let a = &monsters[mi];
    let b = &monsters[other_mi];
    let a_ambient = data
        .monster_defs
        .get(&a.monster_tag)
        .is_some_and(|d| d.monster_class() == 5);
    let b_ambient = data
        .monster_defs
        .get(&b.monster_tag)
        .is_some_and(|d| d.monster_class() == 5);
    if a_ambient || b_ambient {
        return false;
    }
    if (a.flags2 & 0x4000) != 0 || (b.flags2 & 0x4000) != 0 {
        return false;
    }
    data.teams_are_allied(a.team, b.team)
}

pub(crate) fn decloak_monster(objects: &mut [M3Object], monsters: &mut [M3Monster], mi: usize) {
    let obj_idx = monsters[mi].object_index;
    objects[obj_idx].flags &= !0x3020_0000;
    monsters[mi].flags2 &= !0x1c;
}

#[cfg(test)]
mod tests {

    use super::damage::apply_effect_modifier;

    use crate::data::{DAMAGE_TYPE_DREAM, DAMAGE_TYPE_EXPLOSION, DAMAGE_TYPE_HEALING, DamageDef};

    use crate::rng::M3Rng;

    #[test]
    fn effect_modifier_handles_m3_damage_types() {
        let mut rng = M3Rng::new(0x1234_5678);
        let mods = [0x100, 0x100, 0x180, 0x200, 0x80, 0x100, 0x100, 0x100, 0x100];

        let expl = DamageDef {
            damage_type: DAMAGE_TYPE_EXPLOSION,
            ..Default::default()
        };
        assert_eq!(
            apply_effect_modifier(&expl, 100, &mods, 0, 0, &mut rng),
            (150, false)
        );

        let ligh = DamageDef {
            damage_type: crate::data::DAMAGE_TYPE_LIGHTNING,
            ..Default::default()
        };
        assert_eq!(
            apply_effect_modifier(&ligh, 100, &mods, 0, 0, &mut rng),
            (200, false)
        );

        let dream = DamageDef {
            damage_type: DAMAGE_TYPE_DREAM,
            ..Default::default()
        };
        assert_eq!(
            apply_effect_modifier(&dream, 100, &mods, 0, 0, &mut rng),
            (0, true)
        );

        let dt10 = DamageDef {
            damage_type: DAMAGE_TYPE_HEALING,
            ..Default::default()
        };
        assert_eq!(
            apply_effect_modifier(&dt10, 100, &mods, 0, 0, &mut rng),
            (100, false)
        );
    }
}
