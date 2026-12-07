use std::collections::HashMap;

use mandrake_common::FourCC;

use crate::ctx::M3SimCtx;
use crate::data::{
    DAMAGE_FLAG_AREA, DAMAGE_FLAG_DELAYED_EXPLOSION, DAMAGE_FLAG_NO_FLINCH, DAMAGE_FLAG_PERMANENT,
    DAMAGE_TYPE_DREAM, DAMAGE_TYPE_EXPLOSION, DAMAGE_TYPE_HEALING, DAMAGE_TYPE_HEALING_M3,
    DAMAGE_TYPE_HOLDING, DAMAGE_TYPE_MAGIC, DAMAGE_TYPE_STONING, DAMAGE_TYPE_TAIN, DamageDef,
    M3Data, MONS_DEF_FLAG_UNDEAD, MonsterDef,
};
use crate::monsters::{
    ACTION_ACTION_15, ACTION_ACTION_16, ACTION_ACTION_17, ACTION_ATTACKING, ACTION_DEAD,
    ACTION_DYING, ACTION_FLINCHING, MONS_FLAG_CHASING, MONS_FLAG_HAS_TARGET, MONS_FLAG_INACTIVE,
    distance_2d, set_monster_action, set_most_appropriate_monster_action,
};
use crate::physics::{
    MeshHeightMode, distance_3d, get_mesh_height, isqrt, m3_arctangent as arctangent,
};
use crate::projectiles::{
    DEATH_EXPLODE, DEATH_NORMAL, DEATH_VAPORIZE, DetonationOpts, M3ExplosionVisualEvent,
    M3Projectile,
};
use crate::rng::M3Rng;
use crate::setup::{M3Monster, M3Object};

use super::*;

pub fn hit_ratio(amount: i32, max_hp: i32) -> u16 {
    if max_hp <= 0 {
        0
    } else if amount > max_hp {
        0xffff
    } else {
        ((amount << 16) / max_hp) as u16
    }
}

pub fn roll_damage(dmg: &DamageDef, rng: &mut M3Rng) -> i32 {
    let base = i32::from(dmg.damage_min);
    if dmg.damage_delta > 0 {
        base + rng.draw_scaled(SITE_DAMAGE_ROLL, i32::from(dmg.damage_delta))
    } else {
        base
    }
}

pub(super) fn apply_effect_modifier(
    dmg: &DamageDef,
    amount: i32,
    modifiers: &[i16; 9],
    dodge_fraction: u16,
    damage_threshold: i16,
    rng: &mut M3Rng,
) -> (i32, bool) {
    let mut blocked = false;
    let modified = match dmg.damage_type {
        DAMAGE_TYPE_EXPLOSION => (amount * i32::from(modifiers[2])) >> 8,
        8 => (amount * i32::from(modifiers[3])) >> 8,
        1 | 9 => (amount * i32::from(modifiers[4])) >> 8,
        DAMAGE_TYPE_HEALING => (amount * i32::from(modifiers[7])) >> 8,
        11 => 0,
        _ => {
            if rng.draw(SITE_DAMAGE_DODGE) < dodge_fraction {
                blocked = true;
            }
            if amount != 0 {
                let idx = usize::from((dmg.flags & 0x8) != 0);
                let scaled = (amount * i32::from(modifiers[idx])) >> 8;
                if scaled == 0 {
                    blocked = true;
                }
                scaled
            } else {
                0
            }
        }
    };
    if modified <= i32::from(damage_threshold) {
        blocked = true;
    }
    if blocked {
        (0, true)
    } else {
        (modified, false)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct M3ExplosionVictim {
    pub obj_idx: usize,
    pub obj_generation: u32,
    pub dist: i16,
}

#[derive(Debug, Clone)]
pub struct M3Explosion {
    pub alive: bool,
    pub current_radius: i16,
    pub max_radius: i32,
    pub dmg: DamageDef,
    pub origin: [i32; 3],
    pub owner_monster: Option<usize>,
    pub owner_team: i16,
    pub vel_scale: Option<i32>,
    pub water_lightning: bool,
    pub drained_mana: i16,
    pub victims: Vec<M3ExplosionVictim>,
}

fn explosion_visual_strength(dmg: &DamageDef, vel_scale: Option<i32>) -> i32 {
    let base = i32::from(dmg.damage_min)
        .saturating_add(i32::from(dmg.damage_delta) / 2)
        .max(0);
    if (dmg.flags & 0x0001) != 0
        && let Some(speed) = vel_scale
    {
        ((base * speed) >> 8).max(0)
    } else {
        base
    }
}

fn is_water_lightning(data: &M3Data, dmg: &DamageDef, origin: [i32; 3]) -> bool {
    if dmg.damage_type != 8 {
        return false;
    }
    let cx = origin[0] >> 9;
    let cy = origin[1] >> 9;
    let w = i32::from(data.mesh.mesh.cell_width);
    let h = i32::from(data.mesh.mesh.cell_height);
    if cx < 0 || cy < 0 || cx >= w || cy >= h {
        return false;
    }
    let cell_flags = data
        .mesh
        .mesh
        .cells
        .get((cy as usize) * (w as usize) + (cx as usize))
        .map_or(0, |c| c.flags);
    if (cell_flags & 0x1800) == 0 {
        return false;
    }
    let phys = get_mesh_height(
        &data.mesh.mesh,
        origin[0],
        origin[1],
        MeshHeightMode::Physical,
    );
    let media = get_mesh_height(&data.mesh.mesh, origin[0], origin[1], MeshHeightMode::Media);
    phys < media
}

fn apply_water_lightning_scale(scale: i32, obj_flags: u32, water_lightning: bool) -> i32 {
    if !water_lightning {
        return scale;
    }
    if (obj_flags & 7) == 0 {
        0
    } else {
        i32::from(((scale.wrapping_mul(0x180)) >> 8) as i16)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DamageSource {
    pub attacker_idx: Option<usize>,
    pub attacker_team: i16,
    pub origin: [i32; 3],
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct DirectHit {
    pub vel_scale: Option<i32>,
    pub hit_monster: Option<usize>,
    pub hit_object: Option<usize>,
}

fn accelerate_scenery(
    ctx: &mut M3SimCtx<'_>,
    obj_idx: usize,
    dmg: &DamageDef,
    amount: i32,
    knockback_speed: i16,
    origin: [i32; 3],
) {
    let data = ctx.data;
    let obj_def = ctx.objects[obj_idx]
        .object_tag
        .and_then(|t| data.object_defs.get(&t));
    let modifiers = obj_def.map_or([0x100i16; 9], |d| d.effect_modifiers);
    let damage_threshold = obj_def.map_or(0, |d| d.damage_threshold);
    let (dealt, blocked) =
        apply_effect_modifier(dmg, amount, &modifiers, 0, damage_threshold, ctx.rng);
    let mut killed = false;
    if !blocked && dealt > 0 {
        let cur_hp = i32::from(ctx.objects[obj_idx].vitality);
        let applied = dealt.min(cur_hp);
        if (dmg.flags & DAMAGE_FLAG_PERMANENT) != 0 {
            ctx.objects[obj_idx].max_vitality = ctx.objects[obj_idx]
                .max_vitality
                .wrapping_sub(applied as i16);
        }
        let new_hp = (cur_hp - applied) as i16;
        ctx.objects[obj_idx].vitality = new_hp;
        if new_hp < 1 {
            killed = true;
        }
    }

    let scen_tag = ctx.objects[obj_idx].scenery_tag;
    let scen = scen_tag.and_then(|t| data.scenery_defs.get(&t));
    let old_col_radius = i32::from(ctx.objects[obj_idx].col_radius);
    let old_radius = i32::from(ctx.objects[obj_idx].radius);
    let saved_pos = (ctx.objects[obj_idx].x, ctx.objects[obj_idx].y);
    let was_skeletal = ctx.objects[obj_idx].is_skeletal;
    let mut delete_me = false;
    let mut impassable_update: Option<(i32, i32, i32, bool)> = None;
    let objects = &mut *ctx.objects;
    let rng = &mut *ctx.rng;
    let prgr_tag = if !killed {
        if !blocked {
            scen_tag.and_then(|t| data.scenery_impact_prgr.get(&t).copied())
        } else {
            None
        }
    } else {
        if let Some(s) = scen {
            if !objects[obj_idx].is_skeletal {
                if s.destroyed_sequence_index == -1 {
                    delete_me = true;
                } else {
                    objects[obj_idx].owner_type = 0;
                    objects[obj_idx].flags &= !0x400;
                }
            } else if s.destroyed_skmd.is_none() {
                delete_me = true;
            } else {
                if s.destroyed_skmd != s.intact_skmd {
                    let (skmd_part, txst_perm, attached_skmd_parts) =
                        crate::setup::draw_skelmodel_instance(data, rng, s.destroyed_skmd, None);
                    let attached_skmds = crate::setup::build_initial_attached_skmds(
                        data,
                        s.destroyed_skmd,
                        skmd_part,
                        &attached_skmd_parts,
                    );
                    let (col_radius, min_z, max_z) = crate::setup::skmd_scaled_bounds(
                        data,
                        s.destroyed_skmd,
                        skmd_part,
                        objects[obj_idx].scale,
                    );
                    let obj = &mut objects[obj_idx];
                    obj.skmd_tag = s.destroyed_skmd;
                    obj.skelmodel_id = 0;
                    obj.skmd_part = skmd_part;
                    obj.txst_perm = txst_perm;
                    obj.attached_skmd_parts = attached_skmd_parts;
                    obj.attached_skmds = attached_skmds;
                    obj.col_radius = col_radius;
                    obj.min_z = min_z;
                    obj.max_z = max_z;
                    obj.current_anim = None;
                }
                let seq = s.destroyed_sequence_index;
                objects[obj_idx].flags &= !0xf;
                let anim = crate::projectiles::pick_skan_animation_index(
                    data,
                    rng,
                    objects[obj_idx].skmd_tag,
                    seq,
                    objects[obj_idx].current_anim,
                );
                objects[obj_idx].current_state = seq;
                objects[obj_idx].current_anim = anim;
                objects[obj_idx].anim_speed = 0x10000;
                objects[obj_idx].owner_type = 0;
                objects[obj_idx].flags &= !0x400;
                if (s.flags & 0x80) != 0 {
                    let new_r = i32::from(objects[obj_idx].col_radius);
                    if new_r > old_col_radius {
                        impassable_update = Some((saved_pos.0, saved_pos.1, new_r, true));
                    } else if new_r < old_col_radius {
                        impassable_update = Some((saved_pos.0, saved_pos.1, old_col_radius, false));
                    }
                }
            }
            s.destroyed_projectile_group
        } else {
            None
        }
    };

    if let Some(pg) = prgr_tag {
        let params = crate::projectiles::ProjectileGroupParams {
            flags: 0,
            origin,
            speed: i32::from(knockback_speed),
            vel: [0, 0, 0],
            owner_monster: None,
            owner_object: Some(obj_idx),
            visual_owner: None,
        };
        crate::projectiles::spawn_projectile_group_ctx(ctx, pg, obj_idx, params);
    }

    if delete_me {
        crate::setup::delete_object_slot_opt(ctx.datum_ids.as_deref_mut(), ctx.objects, obj_idx);
        if scen.is_some_and(|s| (s.flags & 0x80) != 0) {
            let r = if was_skeletal {
                old_col_radius
            } else {
                old_radius
            };
            impassable_update = Some((saved_pos.0, saved_pos.1, r, false));
        }
    } else if let Some(ids) = ctx.datum_ids.as_deref_mut() {
        ids.scenery_dirty = true;
    }
    if let (Some(upd), Some(ids)) = (impassable_update, ctx.datum_ids.as_deref_mut()) {
        ids.pending_impassable_updates.push(upd);
    }
}

fn compute_weighted_damage(
    data: &M3Data,
    mons_def: Option<&MonsterDef>,
    fallback_max_hp: i16,
    dealt: i32,
) -> i32 {
    if dealt <= 0 {
        return 0;
    }
    let max_hp = mons_def
        .and_then(|d| d.object_tag)
        .and_then(|t| data.object_defs.get(&t))
        .map(|o| i32::from(o.radius))
        .filter(|&r| r > 0)
        .unwrap_or_else(|| i32::from(fallback_max_hp));
    if max_hp <= 0 {
        return 0;
    }
    let cost = mons_def.map_or(1, |d| i32::from(d.i16_at(0x1f6)));
    if cost <= 0 {
        return 0;
    }
    ((dealt << 8) / max_hp).wrapping_mul(cost)
}

fn record_weighted_damage(
    team_stats: &mut HashMap<i16, TeamCombatStats>,
    attacker_team: i16,
    victim_team: i16,
    weighted_damage: i32,
) {
    if weighted_damage == 0 {
        return;
    }
    if let (Ok(att), Ok(vic)) = (usize::try_from(attacker_team), usize::try_from(victim_team))
        && att < 16
        && vic < 16
    {
        let st = team_stats.entry(attacker_team).or_default();
        st.weighted_damage_to[vic] = st.weighted_damage_to[vic].saturating_add(weighted_damage);
    }
}

fn record_team_kill(
    team_stats: &mut HashMap<i16, TeamCombatStats>,
    attacker_team: i16,
    victim_team: i16,
) {
    if let (Ok(att), Ok(vic)) = (usize::try_from(attacker_team), usize::try_from(victim_team))
        && att < 16
        && vic < 16
    {
        let st = team_stats.entry(attacker_team).or_default();
        st.kills_to[vic] = st.kills_to[vic].saturating_add(1);
    }
}

fn apply_tain_capture(ctx: &mut M3SimCtx<'_>, victim_idx: usize, source: DamageSource) {
    if victim_idx >= ctx.monsters.len()
        || !ctx.monsters[victim_idx].alive
        || (ctx.monsters[victim_idx].flags & MONS_FLAG_INACTIVE) != 0
    {
        return;
    }
    let mons_def = ctx
        .data
        .monster_defs
        .get(&ctx.monsters[victim_idx].monster_tag);
    if mons_def.is_some_and(|d| (d.flags & 0x0100_0000) != 0) {
        return;
    }
    if let Some(ve) = ctx.visual_events.as_deref_mut()
        && let Some(att) = source.attacker_idx
    {
        ve.tain_holder = Some(att);
    }
    let victim_team = ctx.monsters[victim_idx].team;
    let remaining_hp =
        i32::from(ctx.objects[ctx.monsters[victim_idx].object_index].vitality).max(0);
    let fallback_max = ctx.objects[ctx.monsters[victim_idx].object_index].max_vitality;
    let weighted = compute_weighted_damage(ctx.data, mons_def, fallback_max, remaining_hp);
    crate::projectiles::kill_monster_ctx(ctx, victim_idx, 0x30, None, Some((source.origin, 0)));
    ctx.team_stats.entry(victim_team).or_default().casualties += 1;
    if let Some(att) = source.attacker_idx
        && att < ctx.monsters.len()
    {
        let att_team = if source.attacker_team >= 0 {
            source.attacker_team
        } else {
            ctx.monsters[att].team
        };
        record_weighted_damage(ctx.team_stats, att_team, victim_team, weighted);
        record_team_kill(ctx.team_stats, att_team, victim_team);
        if ctx.monsters[att].team != victim_team {
            ctx.monsters[att].kills = ctx.monsters[att].kills.saturating_add(1);
            ctx.team_stats.entry(att_team).or_default().kills += 1;
        }
    }
}

pub(super) fn step_monster_being_healed(ctx: &mut M3SimCtx<'_>, mi: usize) {
    let obj_idx = ctx.monsters[mi].object_index;
    let Some(mons_def) = ctx.data.monster_defs.get(&ctx.monsters[mi].monster_tag) else {
        return;
    };
    let heal_fraction = i32::from(mons_def.i16_at(0x72));
    let max_hp = i32::from(ctx.objects[obj_idx].max_vitality);
    let cur_hp = i32::from(ctx.objects[obj_idx].vitality);
    let mut done = false;

    if heal_fraction == 0 {
        let step = max_hp / 0x4b;
        if cur_hp < 0 {
            done = true;
        } else {
            let dealt = step.min(cur_hp).max(0);
            if dealt > 0 {
                let victim_team = ctx.monsters[mi].team;
                ctx.monsters[mi].damage_taken =
                    ctx.monsters[mi].damage_taken.saturating_add(dealt as u32);
                ctx.team_stats.entry(victim_team).or_default().damage_taken += dealt as u32;
            }
            let next_hp = cur_hp.wrapping_sub(step);
            ctx.objects[obj_idx].vitality = if next_hp < 0 { -1 } else { next_hp as i16 };
        }
    } else if (ctx.monsters[mi].flags & 0x0400_0000) == 0 {
        let target_hp = (heal_fraction * max_hp) >> 8;
        if cur_hp < target_hp {
            let next_hp = (cur_hp + target_hp / 0x4b).min(target_hp);
            ctx.objects[obj_idx].vitality = next_hp.min(i32::from(i16::MAX)) as i16;
        } else {
            done = true;
        }
    } else {
        done = true;
    }

    crate::monsters::spawn_internal_prgr_ctx(ctx, mi, *b"inhe");

    if done && ctx.monsters[mi].timer_b2 < 0 {
        if heal_fraction != 0 {
            set_most_appropriate_monster_action(ctx.data, ctx.rng, ctx.objects, ctx.monsters, mi);
        } else {
            let healer = ctx.monsters[mi].last_attacker;
            let victim_team = ctx.monsters[mi].team;
            let victim_exp_pts = ctx
                .data
                .monster_defs
                .get(&ctx.monsters[mi].monster_tag)
                .map_or(0, |d| i32::from(d.i16_at(0x1ba)).abs());
            let o = &ctx.objects[obj_idx];
            let origin = [
                o.x,
                o.y,
                o.z + ((i32::from(o.min_z) + i32::from(o.max_z)) >> 1),
            ];
            crate::projectiles::kill_monster_ctx(ctx, mi, DEATH_NORMAL, None, Some((origin, 0)));
            ctx.team_stats.entry(victim_team).or_default().casualties += 1;
            if let Some((att, att_id)) = healer
                && att < ctx.monsters.len()
                && ctx.monsters[att].alive
                && ctx.monsters[att].identifier == att_id
            {
                let att_team = ctx.monsters[att].team;
                record_team_kill(ctx.team_stats, att_team, victim_team);
                if att_team != victim_team {
                    ctx.monsters[att].kills = ctx.monsters[att].kills.saturating_add(1);
                    let cur = i32::from(ctx.monsters[att].experience as i8);
                    ctx.monsters[att].experience = (cur + victim_exp_pts).min(0x7f) as i16;
                    ctx.team_stats.entry(att_team).or_default().kills += 1;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn damage_monster(
    data: &M3Data,
    rng: &mut M3Rng,
    objects: &mut Vec<M3Object>,
    monsters: &mut [M3Monster],
    projectiles: &mut Vec<M3Projectile>,
    team_stats: &mut HashMap<i16, TeamCombatStats>,
    victim_idx: usize,
    attacker_idx: Option<usize>,
    attacker_team: i16,
    dmg: &DamageDef,
    raw_amount: i32,
    impact_origin: [i32; 3],
) -> Option<(Option<FourCC>, usize)> {
    let mut ctx = M3SimCtx::minimal(0, data, rng, objects, monsters, projectiles, team_stats);
    damage_monster_ctx(
        &mut ctx,
        victim_idx,
        DamageSource {
            attacker_idx,
            attacker_team,
            origin: impact_origin,
        },
        dmg,
        raw_amount,
        0,
    )
}

fn damage_monster_ctx(
    ctx: &mut M3SimCtx<'_>,
    victim_idx: usize,
    source: DamageSource,
    dmg: &DamageDef,
    raw_amount: i32,
    drained_mana: i16,
) -> Option<(Option<FourCC>, usize)> {
    let attacker_idx = source.attacker_idx;
    let attacker_team = source.attacker_team;
    let impact_origin = source.origin;
    let data = ctx.data;
    let rng = &mut *ctx.rng;
    let objects = &mut *ctx.objects;
    let monsters = &mut *ctx.monsters;
    let projectiles = &mut *ctx.projectiles;
    let explosions = &mut ctx.explosions;
    let team_stats = &mut *ctx.team_stats;
    let visual_events = &mut ctx.visual_events;
    let sound = &mut ctx.sound;
    let mesh_effects = &mut ctx.mesh_effects;
    let datum_ids = &mut ctx.datum_ids;
    let tick = ctx.tick;
    if victim_idx >= monsters.len()
        || !monsters[victim_idx].alive
        || (monsters[victim_idx].flags & MONS_FLAG_INACTIVE) != 0
        || monsters[victim_idx].field_df != 0
    {
        return None;
    }

    let obj_idx = monsters[victim_idx].object_index;
    let mons_tag = monsters[victim_idx].monster_tag;
    let mons_def = data.monster_defs.get(&mons_tag);
    let mut prgr_override: Option<Option<FourCC>> = if matches!(dmg.damage_type, 5 | 7) {
        Some(mons_def.and_then(|d| d.prgr_dying))
    } else {
        None
    };

    let obj_def = objects[obj_idx]
        .object_tag
        .and_then(|id| data.object_defs.get(&id));
    let modifiers = obj_def.map_or([0x100i16; 9], |d| d.effect_modifiers);
    let damage_threshold = obj_def.map_or(0, |d| d.damage_threshold);
    let dodge_fraction = mons_def.map_or(0, |d| d.u16_at(0x6c));

    monsters[victim_idx].last_attacker = attacker_idx
        .filter(|&att| att < monsters.len())
        .map(|att| (att, monsters[att].identifier));

    if dmg.damage_type == DAMAGE_TYPE_HEALING_M3 {
        if monsters[victim_idx].action == ACTION_ATTACKING {
            let mut ictx = M3SimCtx {
                tick,
                data,
                rng,
                objects,
                monsters,
                projectiles,
                explosions: explosions.as_deref_mut(),
                team_stats,
                visual_events: visual_events.as_deref_mut(),
                sound: sound.as_mut().map(|s| crate::snapshot::M3SoundSink {
                    tick: s.tick,
                    events: s.events,
                }),
                mesh_effects: None,
                datum_ids: datum_ids.as_deref_mut(),
                fire: None,
                scenery_grid: None,
            };
            fire_interrupted_monster_attack(&mut ictx, victim_idx);
        }
        set_monster_action(data, rng, objects, monsters, victim_idx, ACTION_DYING, 0xff);
        let mut hctx = M3SimCtx {
            tick,
            data,
            rng,
            objects,
            monsters,
            projectiles,
            explosions: explosions.as_deref_mut(),
            team_stats,
            visual_events: visual_events.as_deref_mut(),
            sound: sound.as_mut().map(|s| crate::snapshot::M3SoundSink {
                tick: s.tick,
                events: s.events,
            }),
            mesh_effects: mesh_effects.as_deref_mut(),
            datum_ids: datum_ids.as_deref_mut(),
            fire: None,
            scenery_grid: None,
        };
        crate::monsters::spawn_internal_prgr_ctx(&mut hctx, victim_idx, *b"inhs");
        return Some((None, obj_idx));
    }
    if dmg.damage_type == DAMAGE_TYPE_HOLDING {
        if monsters[victim_idx].action != ACTION_DEAD {
            if monsters[victim_idx].action == ACTION_ATTACKING {
                let mut ictx = M3SimCtx {
                    tick,
                    data,
                    rng,
                    objects,
                    monsters,
                    projectiles,
                    explosions: explosions.as_deref_mut(),
                    team_stats,
                    visual_events: visual_events.as_deref_mut(),
                    sound: sound.as_mut().map(|s| crate::snapshot::M3SoundSink {
                        tick: s.tick,
                        events: s.events,
                    }),
                    mesh_effects: None,
                    datum_ids: datum_ids.as_deref_mut(),
                    fire: None,
                    scenery_grid: None,
                };
                fire_interrupted_monster_attack(&mut ictx, victim_idx);
            }
            set_monster_action(data, rng, objects, monsters, victim_idx, ACTION_DEAD, 0xff);
            monsters[victim_idx].timer_b2 = ((raw_amount.wrapping_mul(30)) >> 8) as i16;
            return Some((None, obj_idx));
        }
        return None;
    }
    if dmg.damage_type == DAMAGE_TYPE_STONING {
        if monsters[victim_idx].action != ACTION_ACTION_15 && modifiers[6] != 0 {
            set_monster_action(
                data,
                rng,
                objects,
                monsters,
                victim_idx,
                ACTION_ACTION_15,
                0x1b,
            );
            return Some((None, obj_idx));
        }
        return None;
    }

    let cur_hp = i32::from(objects[obj_idx].vitality);
    let max_hp = i32::from(objects[obj_idx].max_vitality);
    let raw_ratio = hit_ratio(raw_amount, max_hp);

    let mut raw_amount = raw_amount;
    let is_blocking_attacker = monsters[victim_idx].action == ACTION_FLINCHING
        && (monsters[victim_idx].flags & MONS_FLAG_HAS_TARGET) != 0
        && monsters[victim_idx].target.is_some()
        && monsters[victim_idx].target == attacker_idx;
    if is_blocking_attacker {
        let blocked_pg = mons_def.and_then(|d| d.prgr_blocked);
        prgr_override = Some(blocked_pg);
        if (dmg.flags & 0x40) != 0 {
            raw_amount >>= 1;
        } else {
            return Some((blocked_pg, obj_idx));
        }
    }

    if (monsters[victim_idx].flags2 & 4) != 0 {
        decloak_monster(objects, monsters, victim_idx);
    }

    if monsters[victim_idx].action == ACTION_ACTION_15 {
        raw_amount = raw_amount.wrapping_mul(2);
        if prgr_override.is_none() {
            prgr_override = Some(None);
        }
    } else if mons_def.is_some_and(|d| (d.flags & 0x100) != 0) && cur_hp < (max_hp >> 2) {
        set_monster_action(
            data,
            rng,
            objects,
            monsters,
            victim_idx,
            ACTION_ACTION_15,
            0x1b,
        );
    }

    let (modified, blocked) = apply_effect_modifier(
        dmg,
        raw_amount,
        &modifiers,
        dodge_fraction,
        damage_threshold,
        rng,
    );

    let paralyzed = (dmg.flags & 0x10) != 0 && modifiers[5] != 0;
    let dream_convert = dmg.damage_type == DAMAGE_TYPE_DREAM && modifiers[8] != 0;
    let confused = (dmg.flags & 0x8000) != 0 && modifiers[8] != 0;
    let will_die = !blocked && modified > 0 && cur_hp - modified <= 0;
    if !will_die
        && paralyzed
        && !matches!(
            monsters[victim_idx].action,
            ACTION_DYING | ACTION_DEAD | ACTION_ACTION_15 | ACTION_ACTION_16
        )
    {
        set_monster_action(
            data,
            rng,
            objects,
            monsters,
            victim_idx,
            ACTION_ACTION_16,
            0x1d,
        );
        crate::monsters::spawn_internal_prgr_with_id(
            data,
            rng,
            objects,
            projectiles,
            monsters,
            victim_idx,
            *b"inps",
            sound.as_mut(),
            datum_ids.as_deref_mut(),
        );
    }

    let dealt;
    let died;
    if blocked {
        prgr_override = Some(mons_def.and_then(|d| d.prgr_blocked));
        dealt = 0;
        died = false;
    } else if modified <= 0 {
        if prgr_override.is_some() {
            prgr_override = Some(None);
        }
        dealt = 0;
        died = false;
    } else {
        dealt = modified.min(cur_hp.max(0));
        let new_hp = cur_hp - modified;
        if (dmg.flags & DAMAGE_FLAG_PERMANENT) != 0 {
            objects[obj_idx].max_vitality = (max_hp - dealt).max(0) as i16;
        }
        objects[obj_idx].vitality = new_hp.max(0) as i16;
        died = new_hp <= 0;
    }

    if !died {
        if dream_convert && attacker_team != -1 && attacker_team != monsters[victim_idx].team {
            crate::projectiles::retarget_after_kill(data, rng, objects, monsters, victim_idx, true);
            if team_has_monster_palette(data, attacker_team, monsters[victim_idx].monster_tag) {
                monsters[victim_idx].team = attacker_team;
                let is_ambient = mons_def.is_some_and(MonsterDef::is_ambient);
                let new_owner = attacker_idx
                    .and_then(|ai| monsters.get(ai))
                    .map_or(if attacker_team == 0 { 0 } else { -1 }, |a| a.owner_player);
                monsters[victim_idx].owner_player = new_owner;
                let can_control = if data.film.header.mode == 1 {
                    new_owner >= 0
                } else {
                    attacker_team == 0
                };
                monsters[victim_idx].controllable = can_control
                    && (monsters[victim_idx].flags & crate::monsters::MONS_FLAG_UNCONTROLLABLE)
                        == 0
                    && !is_ambient;
            }
            monsters[victim_idx].flags2 &= 0xffff_7ddf;
            monsters[victim_idx].flags = (monsters[victim_idx].flags & 0xde7e_ffe0) | 0x8000;
            monsters[victim_idx].special_requested = false;
            monsters[victim_idx].target = None;
            set_most_appropriate_monster_action(data, rng, objects, monsters, victim_idx);
            prgr_override = None;
        }
        if confused && (monsters[victim_idx].flags2 & 0x100) == 0 {
            monsters[victim_idx].confusion_timer =
                (((i32::from(drained_mana) * 0x1e) >> 8) / 5) as i16;
            monsters[victim_idx].flags2 = (monsters[victim_idx].flags2 & 0xffff_7ddf) | 0x108;
            monsters[victim_idx].target = None;
            monsters[victim_idx].waypoint_count = 0;
            monsters[victim_idx].has_path = false;
            monsters[victim_idx].flags = (monsters[victim_idx].flags & 0xde7e_ff40) | 0x8000;
            monsters[victim_idx].special_requested = false;
        }
    }

    let victim_team = monsters[victim_idx].team;
    if dealt > 0 {
        monsters[victim_idx].damage_taken = monsters[victim_idx]
            .damage_taken
            .saturating_add(dealt as u32);
        team_stats.entry(victim_team).or_default().damage_taken += dealt as u32;

        if let Some(att) = attacker_idx
            && att < monsters.len()
        {
            monsters[att].damage_dealt = monsters[att].damage_dealt.saturating_add(dealt as u32);
            team_stats.entry(attacker_team).or_default().damage_dealt += dealt as u32;
            let weighted =
                compute_weighted_damage(data, mons_def, objects[obj_idx].max_vitality, dealt);
            record_weighted_damage(team_stats, attacker_team, victim_team, weighted);
        }
    }

    let explode_threshold = mons_def.map_or(0xffff, MonsterDef::explode_threshold);
    let flinch_threshold = mons_def.map_or(0, MonsterDef::flinch_threshold);

    let mut do_flinch = false;
    if (dmg.flags & DAMAGE_FLAG_NO_FLINCH) == 0 && (dealt != 0 || blocked) {
        let cur_act = monsters[victim_idx].action;
        if !matches!(cur_act, ACTION_DEAD | ACTION_ACTION_15 | ACTION_ACTION_16)
            && !(cur_act == ACTION_DYING && (monsters[victim_idx].flags & 0x0400_0000) != 0)
            && (raw_ratio >= flinch_threshold || (dmg.flags & 0x20) != 0)
        {
            do_flinch = true;
        }
    }

    if (monsters[victim_idx].flags2 & 0x4000) == 0
        && let Some(mdef) = mons_def
    {
        let shock_thresh = i32::from(mdef.u16_at(0x218));
        let vit_thresh = i32::from(mdef.u16_at(0x21a));
        let ratio_i32 = i32::from(raw_ratio);
        let clamped_hp = i32::from(objects[obj_idx].vitality);
        let shock_hit = shock_thresh != 0 && ratio_i32 > shock_thresh;
        let vit_hit = vit_thresh != 0 && max_hp != 0 && ((clamped_hp << 16) / max_hp) < vit_thresh;
        if shock_hit || vit_hit {
            if let Some(ids) = datum_ids.as_deref_mut() {
                crate::setup::reassign_monster_identifier(
                    &mut ids.next_monster_id,
                    monsters,
                    victim_idx,
                );
            } else {
                let mut fallback = i16::MIN;
                crate::setup::reassign_monster_identifier(&mut fallback, monsters, victim_idx);
            }
            monsters[victim_idx].flags2 |= 0x4000;
            monsters[victim_idx].flags &= 0xde7f_fff0;
            monsters[victim_idx].special_requested = false;
            monsters[victim_idx].target = None;
            crate::monsters::make_monster_taunt(data, rng, objects, monsters, victim_idx);
        }
    }

    if do_flinch && monsters[victim_idx].action == ACTION_ATTACKING {
        let atk_idx = monsters[victim_idx].attack_index;
        if (0..4).contains(&atk_idx)
            && let Some(mdef) = data.monster_defs.get(&monsters[victim_idx].monster_tag)
        {
            let atk = mdef.attacks[atk_idx as usize];
            if (atk.flags & 0x100) != 0 || (dmg.flags & 0x4) != 0 {
                do_flinch = false;
            } else {
                let mut ictx = M3SimCtx {
                    tick,
                    data,
                    rng,
                    objects,
                    monsters,
                    projectiles,
                    explosions: explosions.as_deref_mut(),
                    team_stats,
                    visual_events: visual_events.as_deref_mut(),
                    sound: sound.as_mut().map(|s| crate::snapshot::M3SoundSink {
                        tick: s.tick,
                        events: s.events,
                    }),
                    mesh_effects: None,
                    datum_ids: datum_ids.as_deref_mut(),
                    fire: None,
                    scenery_grid: None,
                };
                fire_interrupted_monster_attack(&mut ictx, victim_idx);
            }
        }
    }

    if died {
        let mut death_kind = if raw_ratio > explode_threshold {
            DEATH_EXPLODE
        } else {
            DEATH_NORMAL
        };
        if dmg.damage_type == DAMAGE_TYPE_HEALING {
            death_kind = DEATH_NORMAL;
        }
        if matches!(
            dmg.damage_type,
            DAMAGE_TYPE_EXPLOSION | DAMAGE_TYPE_MAGIC | 8
        ) || monsters[victim_idx].action == ACTION_ACTION_15
        {
            death_kind = DEATH_VAPORIZE;
        }
        let impact_speed = if (dmg.flags & 0x1000) == 0 {
            ((raw_amount * i32::from(dmg.velocity_scale)) >> 12).min(0x100)
        } else {
            0
        };
        if let Some(att) = attacker_idx
            && att < monsters.len()
            && monsters[att].alive
        {
            if !dmg.is_healing() && victim_team == monsters[att].team {
                let _ = rng.draw(SITE_DAMAGE_SOUND);
            } else if mons_def.is_none_or(|d| (d.flags & 0x80000) == 0)
                && (monsters[att].flags2 & 0x4000) != 0
                && (rng.draw(SITE_BERSERK_KILL_TAUNT) & 3) != 0
            {
                crate::monsters::make_monster_taunt(data, rng, objects, monsters, att);
            }
        }
        {
            let mut kctx = M3SimCtx {
                tick,
                data,
                rng,
                objects,
                monsters,
                projectiles,
                explosions: explosions.as_deref_mut(),
                team_stats,
                visual_events: visual_events.as_deref_mut(),
                sound: sound.as_mut().map(|s| crate::snapshot::M3SoundSink {
                    tick: s.tick,
                    events: s.events,
                }),
                mesh_effects: mesh_effects.as_deref_mut(),
                datum_ids: datum_ids.as_deref_mut(),
                fire: None,
                scenery_grid: None,
            };
            crate::projectiles::kill_monster_ctx(
                &mut kctx,
                victim_idx,
                death_kind,
                Some(dmg),
                Some((impact_origin, impact_speed)),
            );
        }
        team_stats.entry(victim_team).or_default().casualties += 1;
        if let Some(att) = attacker_idx
            && att < monsters.len()
        {
            let att_team = if attacker_team >= 0 {
                attacker_team
            } else {
                monsters[att].team
            };
            record_team_kill(team_stats, att_team, victim_team);
            if monsters[att].team != victim_team {
                monsters[att].kills = monsters[att].kills.saturating_add(1);
                let pts = mons_def.map_or(0, |d| i32::from(d.i16_at(0x1ba)).abs());
                let cur = i32::from(monsters[att].experience as i8);
                monsters[att].experience = (cur + pts).min(0x7f) as i16;
                team_stats.entry(att_team).or_default().kills += 1;
                if let Some(sink) = sound.as_mut()
                    && mons_def.is_none_or(|d| (d.flags & 0x80000) == 0)
                    && let Some(att_def) = data.monster_defs.get(&monsters[att].monster_tag)
                {
                    let kill_sound_type =
                        if mons_def.is_some_and(|d| (d.flags & MONS_DEF_FLAG_UNDEAD) != 0) {
                            15
                        } else {
                            13
                        };
                    if let Some(soun) = att_def.sound_for(kill_sound_type) {
                        let ao = &objects[monsters[att].object_index];
                        sink.emit(soun, Some([ao.x, ao.y, ao.z]));
                    }
                }
            }
        }
        return prgr_override.map(|_| (None, obj_idx));
    }

    if let Some(att) = attacker_idx
        && att < monsters.len()
        && monsters[att].alive
        && victim_team == monsters[att].team
        && (monsters[victim_idx].flags2 & 0x4100) == 0
        && !dmg.is_healing()
    {
        let _ = rng.draw(SITE_DAMAGE_SOUND);
        if !blocked && let Some(sink) = sound {
            if let Some(soun) = mons_def.and_then(|d| d.sound_for(8)) {
                let vo = &objects[obj_idx];
                sink.emit(soun, Some([vo.x, vo.y, vo.z]));
            }
            if let Some(att_def) = data.monster_defs.get(&monsters[att].monster_tag)
                && let Some(soun) = att_def.sound_for(7)
            {
                let ao = &objects[monsters[att].object_index];
                sink.emit(soun, Some([ao.x, ao.y, ao.z]));
            }
        }
    }

    if let Some(att) = attacker_idx
        && (monsters[victim_idx].flags2 & 0x4100) == 0
        && (monsters[victim_idx].flags & crate::monsters::MONS_FLAG_MAP_ACTION_MOVE) == 0
        && are_hostile(data, monsters, victim_idx, att)
        && let Some(vdef) = data.monster_defs.get(&monsters[victim_idx].monster_tag)
    {
        let vclass = vdef.monster_class();
        let mut can_retaliate = do_flinch || monsters[victim_idx].action != ACTION_ATTACKING;
        let mut force_retreat = false;
        let mut arg_flags = 0x2u32;
        let mut skip_retaliate = false;
        if (dmg.flags & 0x8) != 0 {
            if (monsters[victim_idx].flags & 0x0040_0000) != 0 {
                skip_retaliate = true;
            } else {
                let vo = &objects[monsters[victim_idx].object_index];
                let ao = &objects[monsters[att].object_index];
                let dist = distance_2d(vo.x, vo.y, ao.x, ao.y);
                if vclass == 0 {
                    if dist > i32::from(vdef.i16_at(0x70)) {
                        can_retaliate = false;
                    }
                } else if vclass == 1 {
                    let fl = monsters[victim_idx].flags;
                    if (fl & MONS_FLAG_HAS_TARGET) != 0
                        && (monsters[victim_idx].flags2 & 0x20) != 0
                        && (fl & 0x4) == 0
                    {
                        let mut nfl = fl & !MONS_FLAG_HAS_TARGET;
                        if (nfl & 0x10) == 0 {
                            nfl &= !MONS_FLAG_CHASING;
                        }
                        monsters[victim_idx].flags = nfl;
                    }
                    if dist > i32::from(vdef.i16_at(0x78)) {
                        force_retreat = true;
                    }
                } else if (2..=6).contains(&vclass) {
                    force_retreat = true;
                }
            }
        } else {
            arg_flags = 0x6;
            if (2..=6).contains(&vclass) {
                force_retreat = true;
            }
        }
        if !skip_retaliate && can_retaliate {
            if (monsters[victim_idx].flags & 0x4) != 0 {
                force_retreat = false;
            }
            if set_monster_target(data, objects, monsters, victim_idx, att, arg_flags) {
                if vclass == 0 && (dmg.flags & 0x8) == 0 {
                    monsters[victim_idx].flags |= 0x2000_0000;
                }
                if force_retreat {
                    monsters[victim_idx].flags |= 0x0008_0000;
                }
            }
        }
    }

    if do_flinch {
        set_monster_action(
            data,
            rng,
            objects,
            monsters,
            victim_idx,
            ACTION_ACTION_17,
            0,
        );
    }

    prgr_override.map(|pg| (pg, obj_idx))
}

pub(crate) fn apply_projectile_detonation_damage_ctx(
    ctx: &mut M3SimCtx<'_>,
    proj_idx: usize,
    hit_monster: Option<usize>,
    hit_object: Option<usize>,
) -> Option<(Option<FourCC>, usize)> {
    let (def_tag, obj_idx, owner_monster, owner_team) = {
        let p = &ctx.projectiles[proj_idx];
        let team = if p.owner_team >= 0 {
            p.owner_team
        } else {
            p.owner_monster
                .and_then(|mi| ctx.monsters.get(mi))
                .map_or(-1, |m| m.team)
        };
        (p.def_tag, p.object_index, p.owner_monster, team)
    };
    let def = ctx.data.proj_defs.get(&def_tag)?;
    let dmg = def.damage();
    if !dmg.deals_damage() {
        return None;
    }

    let origin = [
        ctx.objects[obj_idx].x,
        ctx.objects[obj_idx].y,
        ctx.objects[obj_idx].z
            + ((i32::from(ctx.objects[obj_idx].min_z) + i32::from(ctx.objects[obj_idx].max_z))
                >> 1),
    ];
    let vel_scale = if (dmg.flags & 0x0001) != 0 {
        let po = &ctx.objects[obj_idx];
        let vx = i32::from(po.vx);
        let vy = i32::from(po.vy);
        let vz = i32::from(po.vz);
        Some(isqrt(vx * vx + vy * vy + vz * vz))
    } else {
        None
    };

    cause_damage_ctx(
        ctx,
        dmg,
        DamageSource {
            attacker_idx: owner_monster,
            attacker_team: owner_team,
            origin,
        },
        DirectHit {
            vel_scale,
            hit_monster,
            hit_object,
        },
    )
}

pub(crate) fn cause_damage_ctx(
    ctx: &mut M3SimCtx<'_>,
    dmg: DamageDef,
    source: DamageSource,
    hit: DirectHit,
) -> Option<(Option<FourCC>, usize)> {
    if !dmg.deals_damage() {
        return None;
    }
    let origin = source.origin;
    let owner_monster = source.attacker_idx;
    let owner_team = source.attacker_team;
    let vel_scale = hit.vel_scale;

    let water_lightning = is_water_lightning(ctx.data, &dmg, origin);
    let mut drained_mana = 0i16;
    if (dmg.flags & 0x400) != 0
        && let Some(omi) = owner_monster
        && omi < ctx.monsters.len()
    {
        drained_mana = ctx.monsters[omi].mana;
        ctx.monsters[omi].mana = 0;
    }

    if (dmg.flags & DAMAGE_FLAG_AREA) != 0 && ctx.explosions.is_some() {
        return cause_immediate_area_damage_ctx(
            ctx,
            &dmg,
            source,
            vel_scale,
            water_lightning,
            drained_mana,
        );
    }

    let is_delayed =
        (dmg.flags & DAMAGE_FLAG_AREA) == 0 && (dmg.flags & DAMAGE_FLAG_DELAYED_EXPLOSION) != 0;

    let mut prgr_override: Option<(Option<FourCC>, usize)> = None;

    if is_delayed {
        let base_radius = i32::from(dmg.radius_min)
            + if dmg.radius_delta > 0 {
                ctx.rng
                    .draw_scaled(SITE_DAMAGE_RADIUS, i32::from(dmg.radius_delta))
            } else {
                0
            };
        if let Some(expl_list) = ctx.explosions.as_deref_mut() {
            let cells_w = i32::from(ctx.data.mesh.mesh.submesh_w) * 32;
            let cells_h = i32::from(ctx.data.mesh.mesh.submesh_h) * 32;
            let min_x = ((origin[0] - base_radius) >> 9).max(0);
            let max_x = ((origin[0] + base_radius + 0x1ff) >> 9).min(cells_w - 1);
            let min_y = ((origin[1] - base_radius) >> 9).max(0);
            let max_y = ((origin[1] + base_radius + 0x1ff) >> 9).min(cells_h - 1);
            let eff_radius = if water_lightning {
                i32::from(((base_radius.wrapping_mul(0x300)) >> 8) as i16)
            } else {
                base_radius
            };
            let clamped_radius = eff_radius.clamp(0, 0x1000);

            let mut victims: Vec<M3ExplosionVictim> = Vec::new();
            let mut replace_cursor = 0usize;
            let mut consider_victim = |oi: usize| {
                let o = &ctx.objects[oi];
                if (o.flags & 0x8200) != 0 {
                    return;
                }
                if !matches!(o.owner_type, 1 | 2 | 3 | 4 | 6) {
                    return;
                }
                if (dmg.flags & 0x2000) != 0 && o.owner_type == 2 && o.owner_index == owner_monster
                {
                    return;
                }
                let d2 =
                    (distance_2d(origin[0], origin[1], o.x, o.y) - i32::from(o.col_radius)).max(0);
                let z_min = o.z + i32::from(o.min_z);
                let z_max = o.z + i32::from(o.max_z);
                let dist = if origin[2] < z_min {
                    let dz = z_min - origin[2];
                    isqrt(d2 * d2 + dz * dz)
                } else if origin[2] > z_max {
                    let dz = origin[2] - z_max;
                    isqrt(d2 * d2 + dz * dz)
                } else {
                    d2
                };
                if dist >= clamped_radius {
                    return;
                }
                let rec = M3ExplosionVictim {
                    obj_idx: oi,
                    obj_generation: o.generation,
                    dist: dist as i16,
                };
                if victims.len() < 88 {
                    victims.push(rec);
                } else if (o.flags & 0x0040_0000) != 0 {
                    while replace_cursor < victims.len() {
                        let prev_oi = victims[replace_cursor].obj_idx;
                        if (ctx.objects[prev_oi].flags & 0x0040_0000) == 0 {
                            victims[replace_cursor] = rec;
                            replace_cursor += 1;
                            break;
                        }
                        replace_cursor += 1;
                    }
                }
            };

            if let Some(d) = ctx.datum_ids.as_deref()
                && d.object_grid.is_initialized()
            {
                for cy in min_y..=max_y {
                    for cx in min_x..max_x {
                        for oi in d.object_grid.iter_cell(cx, cy) {
                            consider_victim(oi);
                        }
                    }
                }
            } else {
                let mut cell_candidates: Vec<(i32, i32, u32, usize)> = Vec::new();
                for (oi, o) in ctx.objects.iter().enumerate() {
                    if (o.flags & 0x8200) != 0 {
                        continue;
                    }
                    if !matches!(o.owner_type, 1 | 2 | 3 | 4 | 6) {
                        continue;
                    }
                    let cx = o.x >> 9;
                    let cy = o.y >> 9;
                    if cy < min_y || cy > max_y || cx < min_x || cx >= max_x {
                        continue;
                    }
                    cell_candidates.push((cy, cx, o.cell_order, oi));
                }
                cell_candidates.sort_unstable_by(|a, b| {
                    a.0.cmp(&b.0)
                        .then_with(|| a.1.cmp(&b.1))
                        .then_with(|| b.2.cmp(&a.2))
                });
                for &(_, _, _, oi) in &cell_candidates {
                    consider_victim(oi);
                }
            }

            let expl = M3Explosion {
                alive: true,
                current_radius: 0,
                max_radius: clamped_radius,
                dmg,
                origin,
                owner_monster,
                owner_team,
                vel_scale,
                water_lightning,
                drained_mana,
                victims,
            };
            const MAX_EXPLOSIONS: usize = 256;
            let mut spawned_explosion = false;
            if let Some(slot) = expl_list.iter_mut().find(|e| !e.alive) {
                *slot = expl;
                spawned_explosion = true;
            } else if expl_list.len() < MAX_EXPLOSIONS {
                expl_list.push(expl);
                spawned_explosion = true;
            }
            if spawned_explosion
                && clamped_radius > 0
                && let Some(events) = ctx.visual_events.as_deref_mut()
            {
                events.push_explosion_event(M3ExplosionVisualEvent {
                    tick: ctx.tick,
                    origin,
                    max_radius: clamped_radius,
                    strength: explosion_visual_strength(&dmg, vel_scale),
                    velocity_scale: dmg.velocity_scale,
                    damage_type: dmg.damage_type,
                });
            }
        }
        return None;
    }

    if let Some(victim_idx) = hit.hit_monster
        && victim_idx < ctx.monsters.len()
        && ctx.monsters[victim_idx].alive
    {
        if dmg.damage_type == DAMAGE_TYPE_TAIN {
            apply_tain_capture(ctx, victim_idx, source);
            return None;
        }
        let base = roll_damage(&dmg, ctx.rng);
        let mut scale = vel_scale.unwrap_or(0x100);
        scale = apply_water_lightning_scale(
            scale,
            ctx.objects[ctx.monsters[victim_idx].object_index].flags,
            water_lightning,
        );
        let amount = ((base * scale) >> 8).max(0);
        if (dmg.flags & 0x0100) == 0 {
            prgr_override = damage_monster_ctx(ctx, victim_idx, source, &dmg, amount, drained_mana);
        }
    } else if let Some(other_obj_idx) = hit.hit_object
        && other_obj_idx < ctx.objects.len()
        && (ctx.objects[other_obj_idx].flags & 0x200) == 0
    {
        match ctx.objects[other_obj_idx].owner_type {
            1 => {
                let base = roll_damage(&dmg, ctx.rng);
                let mut scale = vel_scale.unwrap_or(0x100);
                scale = apply_water_lightning_scale(
                    scale,
                    ctx.objects[other_obj_idx].flags,
                    water_lightning,
                );
                let amount = ((base * scale) >> 8).max(0);
                let knockback_speed =
                    ((i32::from(dmg.velocity_scale) * amount) >> 12).min(0x100) as i16;
                accelerate_scenery(ctx, other_obj_idx, &dmg, amount, knockback_speed, origin);
            }
            3 | 4 => {
                let base = roll_damage(&dmg, ctx.rng);
                let mut scale = vel_scale.unwrap_or(0x100);
                scale = apply_water_lightning_scale(
                    scale,
                    ctx.objects[other_obj_idx].flags,
                    water_lightning,
                );
                let amount = ((base * scale) >> 8).max(0);
                let knockback_speed =
                    ((i32::from(dmg.velocity_scale) * amount) >> 12).min(0x100) as i16;
                if ctx.explosions.is_some() {
                    accelerate_projectile(
                        ctx,
                        other_obj_idx,
                        &dmg,
                        amount,
                        knockback_speed,
                        source,
                    );
                }
            }
            _ => {}
        }
    }
    prgr_override
}

#[allow(clippy::too_many_arguments)]
fn damage_projectile_object(
    data: &M3Data,
    rng: &mut M3Rng,
    objects: &mut [M3Object],
    projectiles: &[M3Projectile],
    obj_idx: usize,
    dmg: &DamageDef,
    amount: i32,
) -> bool {
    let obj_def = objects[obj_idx]
        .object_tag
        .and_then(|t| data.object_defs.get(&t));
    let modifiers = obj_def.map_or([0x100i16; 9], |d| d.effect_modifiers);
    let damage_threshold = obj_def.map_or(0, |d| d.damage_threshold);
    let (dealt, blocked) = apply_effect_modifier(dmg, amount, &modifiers, 0, damage_threshold, rng);
    let mut killed = false;
    if !blocked {
        let cur_hp = i32::from(objects[obj_idx].vitality);
        let applied = dealt.min(cur_hp);
        if (dmg.flags & DAMAGE_FLAG_PERMANENT) != 0 {
            objects[obj_idx].max_vitality =
                objects[obj_idx].max_vitality.wrapping_sub(applied as i16);
        }
        let new_hp = (cur_hp - applied) as i16;
        objects[obj_idx].vitality = new_hp;
        if new_hp <= 0 {
            killed = true;
        }
    }
    if objects[obj_idx].owner_type == 3
        && let Some(pi) = objects[obj_idx].owner_index
        && pi < projectiles.len()
        && let Some(pdef) = data.proj_defs.get(&projectiles[pi].def_tag)
        && (pdef.tag.flags & 0x20000) != 0
    {
        killed = false;
    }
    killed
}

fn accelerate_projectile(
    ctx: &mut M3SimCtx<'_>,
    obj_idx: usize,
    dmg: &DamageDef,
    amount: i32,
    knockback_speed: i16,
    source: DamageSource,
) {
    let origin = source.origin;
    let owner_team = source.attacker_team;
    if (dmg.flags & DAMAGE_FLAG_AREA) == 0 {
        if knockback_speed == 0 {
            return;
        }
        let proj_idx = match ctx.objects[obj_idx].owner_type {
            4 => crate::projectiles::wake_dormant_projectile(
                ctx.data,
                ctx.rng,
                ctx.objects,
                ctx.projectiles,
                obj_idx,
                owner_team,
                ctx.sound.as_mut(),
                ctx.datum_ids.as_deref_mut(),
            ),
            3 => ctx.objects[obj_idx].owner_index,
            _ => None,
        };
        let Some(pi) = proj_idx else {
            return;
        };
        if pi >= ctx.projectiles.len()
            || !ctx.projectiles[pi].alive
            || (ctx.projectiles[pi].flags & 0x1) != 0
        {
            return;
        }
        let p_obj = ctx.projectiles[pi].object_index;
        let (dx, dy, dz) = {
            let o = &ctx.objects[p_obj];
            let target_z = o.z + ((i32::from(o.min_z) + i32::from(o.max_z)) >> 1);
            (o.x - origin[0], o.y - origin[1], target_z - origin[2])
        };
        let len = isqrt(
            dx.wrapping_mul(dx)
                .wrapping_add(dy.wrapping_mul(dy))
                .wrapping_add(dz.wrapping_mul(dz)),
        )
        .max(1);
        let kb = i32::from(knockback_speed);
        let dvx = (dx.wrapping_mul(kb) / len) as i16;
        let dvy = (dy.wrapping_mul(kb) / len) as i16;
        let dvz = (dz.wrapping_mul(kb) / len) as i16;
        let horiz = isqrt(i32::from(dvx) * i32::from(dvx) + i32::from(dvy) * i32::from(dvy));
        let pitch = arctangent(horiz, i32::from(dvz)) as i16;
        {
            let o = &mut ctx.objects[p_obj];
            o.vx = o.vx.wrapping_add(dvx);
            o.vy = o.vy.wrapping_add(dvy);
            o.vz = o.vz.wrapping_add(dvz);
            o.pitch = pitch;
            if (o.flags & crate::physics::OBJ_FLAG_AT_REST) != 0 && o.vz < 0 {
                o.vz = o.vz.wrapping_neg();
            }
            o.flags &= !(crate::physics::OBJ_FLAG_AT_REST | 0x10);
        }
        if damage_projectile_object(
            ctx.data,
            ctx.rng,
            ctx.objects,
            ctx.projectiles,
            p_obj,
            dmg,
            amount,
        ) {
            crate::projectiles::detonate_projectile_ctx(
                ctx,
                pi,
                knockback_speed,
                DetonationOpts {
                    passed_origin: Some(origin),
                    ..DetonationOpts::default()
                },
            );
        }
    } else if damage_projectile_object(
        ctx.data,
        ctx.rng,
        ctx.objects,
        ctx.projectiles,
        obj_idx,
        dmg,
        amount,
    ) {
        let proj_idx = match ctx.objects[obj_idx].owner_type {
            4 => crate::projectiles::wake_dormant_projectile(
                ctx.data,
                ctx.rng,
                ctx.objects,
                ctx.projectiles,
                obj_idx,
                owner_team,
                ctx.sound.as_mut(),
                ctx.datum_ids.as_deref_mut(),
            ),
            3 => ctx.objects[obj_idx].owner_index,
            _ => None,
        };
        let Some(pi) = proj_idx else {
            return;
        };
        if pi >= ctx.projectiles.len()
            || !ctx.projectiles[pi].alive
            || (ctx.projectiles[pi].flags & 0x1) != 0
        {
            return;
        }
        crate::projectiles::detonate_projectile_ctx(
            ctx,
            pi,
            0,
            DetonationOpts {
                passed_origin: Some(origin),
                ..DetonationOpts::default()
            },
        );
    }
}

pub(crate) fn update_explosions_ctx(ctx: &mut M3SimCtx<'_>) {
    let mut ei = 0usize;
    loop {
        let Some((
            cur_r,
            max_r,
            dmg,
            origin,
            owner_monster,
            owner_team,
            vel_scale,
            water_lightning,
            drained_mana,
            victim_count,
        )) = ({
            let Some(explosions) = ctx.explosions.as_deref_mut() else {
                return;
            };
            if ei >= explosions.len() {
                break;
            }
            if !explosions[ei].alive {
                None
            } else {
                let next_r = explosions[ei]
                    .current_radius
                    .saturating_add(explosions[ei].dmg.rate_of_expansion);
                explosions[ei].current_radius = next_r;
                Some((
                    i32::from(next_r),
                    explosions[ei].max_radius,
                    explosions[ei].dmg,
                    explosions[ei].origin,
                    explosions[ei].owner_monster,
                    explosions[ei].owner_team,
                    explosions[ei].vel_scale,
                    explosions[ei].water_lightning,
                    explosions[ei].drained_mana,
                    explosions[ei].victims.len(),
                ))
            }
        })
        else {
            ei += 1;
            continue;
        };
        let source = DamageSource {
            attacker_idx: owner_monster,
            attacker_team: owner_team,
            origin,
        };

        for vi in 0..victim_count {
            let Some((v_dist, v_obj, v_gen)) = ctx.explosions.as_deref_mut().and_then(|e| {
                let v = &mut e[ei].victims[vi];
                if cur_r <= i32::from(v.dist) {
                    return None;
                }
                let out = (v.dist, v.obj_idx, v.obj_generation);
                v.dist = i16::MAX;
                Some(out)
            }) else {
                continue;
            };
            if v_obj >= ctx.objects.len() || ctx.objects[v_obj].generation != v_gen {
                continue;
            }
            if dmg.damage_type == DAMAGE_TYPE_TAIN {
                if ctx.objects[v_obj].owner_type == 2
                    && let Some(mi) = ctx.objects[v_obj].owner_index
                    && mi < ctx.monsters.len()
                    && ctx.monsters[mi].alive
                    && ctx.monsters[mi].object_index == v_obj
                {
                    apply_tain_capture(ctx, mi, source);
                }
                continue;
            }
            let d = i32::from(v_dist);
            let scale = if max_r > 0 {
                (0x100 - (((d - (d >> 2)) << 8) / max_r)).max(0)
            } else {
                0x100
            };
            let mut eff_scale = if (dmg.flags & 0x0001) != 0
                && let Some(speed) = vel_scale
            {
                (speed * scale) >> 8
            } else {
                scale
            };
            let base = roll_damage(&dmg, ctx.rng);
            eff_scale =
                apply_water_lightning_scale(eff_scale, ctx.objects[v_obj].flags, water_lightning);
            let amount = ((base * eff_scale) >> 8).max(0);
            let knockback_speed = if (dmg.flags & DAMAGE_FLAG_AREA) == 0 {
                ((i32::from(dmg.velocity_scale) * amount) >> 12).min(0x100) as i16
            } else {
                0
            };
            match ctx.objects[v_obj].owner_type {
                2 => {
                    if (dmg.flags & 0x100) == 0
                        && let Some(mi) = ctx.objects[v_obj].owner_index
                        && mi < ctx.monsters.len()
                        && ctx.monsters[mi].alive
                        && ctx.monsters[mi].object_index == v_obj
                    {
                        damage_monster_ctx(ctx, mi, source, &dmg, amount, drained_mana);
                    }
                }
                1 => {
                    accelerate_scenery(ctx, v_obj, &dmg, amount, knockback_speed, origin);
                }
                3 | 4 => {
                    accelerate_projectile(ctx, v_obj, &dmg, amount, knockback_speed, source);
                }
                _ => {}
            }
        }
        if (cur_r >= max_r || dmg.rate_of_expansion <= 0)
            && let Some(explosions) = ctx.explosions.as_deref_mut()
        {
            explosions[ei].alive = false;
        }
        ei += 1;
    }
}

pub(crate) fn cause_immediate_area_damage_ctx(
    ctx: &mut M3SimCtx<'_>,
    dmg: &DamageDef,
    source: DamageSource,
    vel_scale: Option<i32>,
    water_lightning: bool,
    drained_mana: i16,
) -> Option<(Option<FourCC>, usize)> {
    let origin = source.origin;
    let owner_monster = source.attacker_idx;
    let base_radius = i32::from(dmg.radius_min)
        + if dmg.radius_delta > 0 {
            ctx.rng
                .draw_scaled(SITE_DAMAGE_RADIUS, i32::from(dmg.radius_delta))
        } else {
            0
        };
    let eff_radius = if water_lightning {
        i32::from(((base_radius.wrapping_mul(0x300)) >> 8) as i16)
    } else {
        base_radius
    };
    let clamped_radius = eff_radius.clamp(0, 0x1000);
    if clamped_radius <= 0 {
        return None;
    }
    let cells_w = i32::from(ctx.data.mesh.mesh.cell_width);
    let cells_h = i32::from(ctx.data.mesh.mesh.cell_height);
    if cells_w <= 0 || cells_h <= 0 {
        return None;
    }
    let min_x = (origin[0].saturating_sub(base_radius) >> 9).max(0);
    let max_x = (origin[0].saturating_add(0x1ff).saturating_add(base_radius) >> 9).min(cells_w - 1);
    let min_y = (origin[1].saturating_sub(base_radius) >> 9).max(0);
    let max_y = (origin[1].saturating_add(0x1ff).saturating_add(base_radius) >> 9).min(cells_h - 1);
    if min_y > max_y || min_x >= max_x {
        return None;
    }

    if let Some(events) = ctx.visual_events.as_deref_mut() {
        events.push_explosion_event(M3ExplosionVisualEvent {
            tick: ctx.tick,
            origin,
            max_radius: clamped_radius,
            strength: explosion_visual_strength(dmg, vel_scale),
            velocity_scale: dmg.velocity_scale,
            damage_type: dmg.damage_type,
        });
    }

    let type_mask: u32 = if dmg.damage_type == 10 { 0x04 } else { 0x5e };
    let mut prgr_override: Option<(Option<FourCC>, usize)> = None;
    let (mut cell_list, mut fallback_list) = if let Some(d) = ctx.datum_ids.as_deref_mut() {
        (
            std::mem::take(&mut d.area_damage_cell_scratch),
            std::mem::take(&mut d.area_damage_fallback_scratch),
        )
    } else {
        (Vec::new(), Vec::new())
    };
    for cy in min_y..=max_y {
        for cx in min_x..max_x {
            cell_list.clear();
            if let Some(d) = ctx.datum_ids.as_deref()
                && d.object_grid.is_initialized()
            {
                for oi in d.object_grid.iter_cell(cx, cy) {
                    let o = &ctx.objects[oi];
                    if (o.flags & 0x8200) != 0 {
                        continue;
                    }
                    if ((1u32 << (o.owner_type & 0x1f)) & type_mask) == 0 {
                        continue;
                    }
                    cell_list.push(oi);
                }
            } else {
                fallback_list.clear();
                for (oi, o) in ctx.objects.iter().enumerate() {
                    if (o.flags & 0x8200) != 0 {
                        continue;
                    }
                    if ((1u32 << (o.owner_type & 0x1f)) & type_mask) == 0 {
                        continue;
                    }
                    if (o.x >> 9) == cx && (o.y >> 9) == cy {
                        fallback_list.push((o.cell_order, oi));
                    }
                }
                fallback_list.sort_unstable_by_key(|a| std::cmp::Reverse(a.0));
                cell_list.extend(fallback_list.iter().map(|&(_, oi)| oi));
            }
            let mut pos = 0usize;
            while pos < cell_list.len() {
                let oi = cell_list[pos];
                if oi >= ctx.objects.len() {
                    pos += 1;
                    continue;
                }
                let o = &ctx.objects[oi];
                if (o.flags & 0x8200) != 0 {
                    pos += 1;
                    continue;
                }
                if (dmg.flags & 0x2000) != 0 && o.owner_type == 2 && o.owner_index == owner_monster
                {
                    pos += 1;
                    continue;
                }
                let dist = distance_3d(origin, [o.x, o.y, o.z]);
                if dist >= clamped_radius {
                    pos += 1;
                    continue;
                }
                if dmg.damage_type == DAMAGE_TYPE_TAIN {
                    if ctx.objects[oi].owner_type == 2
                        && let Some(mi) = ctx.objects[oi].owner_index
                        && mi < ctx.monsters.len()
                        && ctx.monsters[mi].alive
                        && ctx.monsters[mi].object_index == oi
                    {
                        apply_tain_capture(ctx, mi, source);
                    }
                    pos += 1;
                    continue;
                }
                let was_dormant = ctx.objects[oi].owner_type == 4;
                let before_wake_max_order = if was_dormant {
                    crate::setup::current_max_cell_order_opt(ctx.datum_ids.as_deref(), ctx.objects)
                } else {
                    0
                };
                let mut scale = 0x100 - (((dist - (dist >> 2)) << 8) / clamped_radius);
                let base = roll_damage(dmg, ctx.rng);
                if let Some(speed) = vel_scale {
                    scale = (((speed << 8) >> 8) * scale) >> 8;
                }
                scale = apply_water_lightning_scale(scale, ctx.objects[oi].flags, water_lightning);
                let amount = ((base * scale) >> 8).max(0);
                match ctx.objects[oi].owner_type {
                    2 => {
                        if (dmg.flags & 0x100) == 0
                            && let Some(mi) = ctx.objects[oi].owner_index
                            && mi < ctx.monsters.len()
                            && ctx.monsters[mi].alive
                            && ctx.monsters[mi].object_index == oi
                            && let Some(ov) =
                                damage_monster_ctx(ctx, mi, source, dmg, amount, drained_mana)
                        {
                            prgr_override = Some(ov);
                        }
                    }
                    1 => {
                        accelerate_scenery(ctx, oi, dmg, amount, 0, origin);
                    }
                    3 | 4 => {
                        accelerate_projectile(ctx, oi, dmg, amount, 0, source);
                    }
                    _ => {}
                }
                if was_dormant && ctx.objects[oi].owner_type != 4 {
                    cell_list.clear();
                    if let Some(d) = ctx.datum_ids.as_deref()
                        && d.object_grid.is_initialized()
                    {
                        for oidx in d.object_grid.iter_cell(cx, cy) {
                            let o = &ctx.objects[oidx];
                            if oidx == oi || o.cell_order > before_wake_max_order {
                                continue;
                            }
                            if (o.flags & 0x8200) != 0 {
                                continue;
                            }
                            if ((1u32 << (o.owner_type & 0x1f)) & type_mask) == 0 {
                                continue;
                            }
                            cell_list.push(oidx);
                        }
                    } else {
                        fallback_list.clear();
                        for (oidx, o) in ctx.objects.iter().enumerate() {
                            if oidx == oi || o.cell_order > before_wake_max_order {
                                continue;
                            }
                            if (o.flags & 0x8200) != 0 {
                                continue;
                            }
                            if ((1u32 << (o.owner_type & 0x1f)) & type_mask) == 0 {
                                continue;
                            }
                            if (o.x >> 9) == cx && (o.y >> 9) == cy {
                                fallback_list.push((o.cell_order, oidx));
                            }
                        }
                        fallback_list.sort_unstable_by_key(|a| std::cmp::Reverse(a.0));
                        cell_list.extend(fallback_list.iter().map(|&(_, oidx)| oidx));
                    }
                    pos = 0;
                } else {
                    pos += 1;
                }
            }
        }
    }
    if let Some(d) = ctx.datum_ids.as_deref_mut() {
        cell_list.clear();
        if cell_list.capacity() >= d.area_damage_cell_scratch.capacity() {
            d.area_damage_cell_scratch = cell_list;
        }
        fallback_list.clear();
        if fallback_list.capacity() >= d.area_damage_fallback_scratch.capacity() {
            d.area_damage_fallback_scratch = fallback_list;
        }
    }
    prgr_override
}
