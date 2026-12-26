use mandrake_common::game_options;
use mandrake_rec::{
    CommandPacket, CommandType, MAX_WAYPOINTS, MOVEMENT_FLAG_MATCHED, TARGET_FLAG_MATCHED,
};
use mandrake_sim::engine_rng::{EngineWorld, MovementHeader};
use mandrake_sim::formations::{FormationDefinition, build_formation};
use mandrake_sim::monster_matching::match_with_destinations;

pub const GENERAL_STOP: u16 = 0;
pub const GENERAL_SCATTER: u16 = 1;
pub const GENERAL_RETREAT: u16 = 2;
pub const GENERAL_SPECIAL: u16 = 3;
pub const GENERAL_HOLD: u16 = 4;

pub const FORMATION_SHORT_LINE: i16 = 0;
pub const FORMATION_LONG_LINE: i16 = 1;
pub const FORMATION_LOOSE_LINE: i16 = 2;
pub const FORMATION_STAGGERED_LINE: i16 = 3;
pub const FORMATION_BOX: i16 = 4;
pub const FORMATION_RABBLE: i16 = 5;
pub const FORMATION_SHALLOW_ENCIRCLEMENT: i16 = 6;
pub const FORMATION_DEEP_ENCIRCLEMENT: i16 = 7;
pub const FORMATION_VANGUARD: i16 = 8;
pub const FORMATION_CIRCLE: i16 = 9;

pub const TARGET_FLAG_SPECIAL: u16 = 0x0002;

const MAX_COMMAND_UNITS: usize = 0x7e;
const MOVEMENT_FLAG_FORMATION: u16 = 0x0008;
const MOVEMENT_FLAG_FACING: u16 = 0x0010;

pub fn sanitize_formation_definition(def: FormationDefinition) -> FormationDefinition {
    let mut raw = Vec::with_capacity(40);
    for field in def.fields {
        raw.extend_from_slice(&field.to_be_bytes());
    }
    if valid_sync_formation_bytes(&raw) {
        def
    } else {
        FormationDefinition::STATIC_DEFAULT
    }
}

pub fn encode_sync_formation(bot_net_id: u8, def: FormationDefinition) -> CommandPacket {
    let clean = sanitize_formation_definition(def);
    let mut raw = Vec::with_capacity(40);
    for field in clean.fields {
        raw.extend_from_slice(&field.to_be_bytes());
    }
    CommandPacket::parse(0, bot_net_id, CommandType::SyncFormation.to_u8(), &raw)
}

pub fn encode_general(bot_net_id: u8, action: u16, unit_ids: &[u16]) -> Option<CommandPacket> {
    let units = dedup_nonzero_units(unit_ids);
    if units.is_empty() {
        return None;
    }
    let mut raw = Vec::with_capacity(6 + 2 * units.len());
    raw.extend_from_slice(&0u16.to_be_bytes());
    raw.extend_from_slice(&action.to_be_bytes());
    write_u16_array(&mut raw, &units);
    Some(CommandPacket::parse(
        0,
        bot_net_id,
        CommandType::General.to_u8(),
        &raw,
    ))
}

pub fn encode_movement(
    world: &EngineWorld,
    bot_net_id: u8,
    bot_formation: &FormationDefinition,
    unit_ids: &[u16],
    waypoints: &[(i32, i32)],
    formation: Option<i16>,
    facing: Option<u16>,
) -> Option<CommandPacket> {
    let units = dedup_nonzero_units(unit_ids);
    if units.is_empty() || waypoints.is_empty() {
        return None;
    }
    let selection: Vec<usize> = units
        .iter()
        .filter_map(|&id| world.monster_index_by_identifier(id))
        .collect();
    if selection.is_empty() {
        return None;
    }

    let points = clamp_waypoints(world, waypoints);
    let mut header = world
        .local_movement_header(&selection, facing)
        .unwrap_or_default();
    header.flags = 0;
    header.facing = 0;
    header.formation = 0;
    if let Some(f) = facing {
        header.flags |= MOVEMENT_FLAG_FACING;
        header.facing = f;
    }
    if let Some(form) = formation {
        let valid_form = if is_valid_formation_id(form) {
            form
        } else {
            FORMATION_SHORT_LINE
        };
        header.flags |= MOVEMENT_FLAG_FORMATION;
        header.formation = valid_form;
    }

    let mut ordered_units: Vec<u16> = selection
        .iter()
        .map(|&idx| world.monsters[idx].identifier as u16)
        .collect();
    let mut matched_centre: Option<(i32, i32)> = None;

    if world.formation_globals.gameplay_version > game_options::GAMEPLAY_1_8_3
        && header.flags & MOVEMENT_FLAG_FORMATION != 0
        && world.mesh_cells.0 > 0
        && world.mesh_cells.1 > 0
        && let Some((paired_order, centre)) =
            pair_bot_movement(world, &selection, &points, header, bot_formation)
    {
        ordered_units = paired_order
            .into_iter()
            .map(|idx| world.monsters[idx].identifier as u16)
            .collect();
        header.flags |= MOVEMENT_FLAG_MATCHED;
        matched_centre = Some(centre);
    }

    let extra = if matched_centre.is_some() { 8 } else { 0 };
    let mut raw =
        Vec::with_capacity(8 + 2 + 2 * ordered_units.len() + 2 + 8 * points.len() + extra);
    raw.extend_from_slice(&header.flags.to_be_bytes());
    raw.extend_from_slice(&header.formation.to_be_bytes());
    raw.extend_from_slice(&(header.facing as i16).to_be_bytes());
    raw.extend_from_slice(&0u16.to_be_bytes());
    write_u16_array(&mut raw, &ordered_units);
    raw.extend_from_slice(&(points.len() as u16).to_be_bytes());
    for &(x, y) in &points {
        raw.extend_from_slice(&x.to_be_bytes());
        raw.extend_from_slice(&y.to_be_bytes());
    }
    if let Some((cx, cy)) = matched_centre {
        raw.extend_from_slice(&cx.to_be_bytes());
        raw.extend_from_slice(&cy.to_be_bytes());
    }

    Some(CommandPacket::parse(
        0,
        bot_net_id,
        CommandType::Movement.to_u8(),
        &raw,
    ))
}

pub fn encode_target(
    world: &EngineWorld,
    bot_net_id: u8,
    mut flags: u16,
    attacker_ids: &[u16],
    target_ids: &[u16],
) -> Option<CommandPacket> {
    let attackers_u16 = dedup_nonzero_units(attacker_ids);
    let targets_u16 = dedup_nonzero_units(target_ids);
    if attackers_u16.is_empty() || targets_u16.is_empty() {
        return None;
    }

    let attacker_indices: Vec<usize> = attackers_u16
        .iter()
        .filter_map(|&id| world.monster_index_by_identifier(id))
        .collect();
    let target_indices: Vec<usize> = targets_u16
        .iter()
        .filter_map(|&id| world.monster_index_by_identifier(id))
        .collect();
    if attacker_indices.is_empty() || target_indices.is_empty() {
        return None;
    }

    let (mut final_attackers, mut final_targets): (Vec<u16>, Vec<u16>) = (
        attacker_indices
            .iter()
            .map(|&m| world.monsters[m].identifier as u16)
            .collect(),
        target_indices
            .iter()
            .map(|&m| world.monsters[m].identifier as u16)
            .collect(),
    );

    if world.formation_globals.gameplay_version > game_options::GAMEPLAY_1_8_3
        && target_indices.len() > 1
        && flags & TARGET_FLAG_SPECIAL == 0
        && let Some(pairs) = world.pair_local_targets(&attacker_indices, &target_indices)
        && pairs.len() == attacker_indices.len()
    {
        final_attackers = attacker_indices
            .iter()
            .map(|&m| world.monsters[m].identifier as u16)
            .collect();
        final_targets = pairs
            .into_iter()
            .map(|m| world.monsters[m].identifier as u16)
            .collect();
        flags |= TARGET_FLAG_MATCHED;
    }

    let mut raw = Vec::with_capacity(6 + 2 * (final_attackers.len() + final_targets.len()));
    raw.extend_from_slice(&flags.to_be_bytes());
    write_u16_array(&mut raw, &final_attackers);
    write_u16_array(&mut raw, &final_targets);
    Some(CommandPacket::parse(
        0,
        bot_net_id,
        CommandType::Target.to_u8(),
        &raw,
    ))
}

pub fn encode_attack_location(
    world: &EngineWorld,
    bot_net_id: u8,
    point: (i32, i32),
    special: bool,
    unit_ids: &[u16],
) -> Option<CommandPacket> {
    let units = dedup_nonzero_units(unit_ids);
    if units.is_empty() {
        return None;
    }
    let valid_units: Vec<u16> = units
        .into_iter()
        .filter(|&id| world.monster_index_by_identifier(id).is_some())
        .collect();
    if valid_units.is_empty() {
        return None;
    }
    let (flags, z) = if world.cells.width > 0 && world.cells.height > 0 {
        world.local_attack_location(point.0, point.1, special)
    } else {
        (u16::from(special), 0)
    };
    let mut raw = Vec::with_capacity(18 + 2 * valid_units.len());
    raw.extend_from_slice(&flags.to_be_bytes());
    raw.extend_from_slice(&0u16.to_be_bytes());
    raw.extend_from_slice(&point.0.to_be_bytes());
    raw.extend_from_slice(&point.1.to_be_bytes());
    raw.extend_from_slice(&z.to_be_bytes());
    write_u16_array(&mut raw, &valid_units);
    Some(CommandPacket::parse(
        0,
        bot_net_id,
        CommandType::AttackLocation.to_u8(),
        &raw,
    ))
}

pub fn encode_inventory(
    bot_net_id: u8,
    projectile_definition: i16,
    slot: i16,
    unit_ids: &[u16],
) -> Option<CommandPacket> {
    let units = dedup_nonzero_units(unit_ids);
    if units.is_empty() {
        return None;
    }
    let mut raw = Vec::with_capacity(6 + 2 * units.len());
    raw.extend_from_slice(&projectile_definition.to_be_bytes());
    raw.extend_from_slice(&slot.to_be_bytes());
    write_u16_array(&mut raw, &units);
    Some(CommandPacket::parse(
        0,
        bot_net_id,
        CommandType::Inventory.to_u8(),
        &raw,
    ))
}

pub fn encode_pick_up(
    world: &EngineWorld,
    bot_net_id: u8,
    object_index: i16,
    object_identifier: i16,
    unit_ids: &[u16],
) -> Option<CommandPacket> {
    if object_index < 0 || object_identifier == 0 {
        return None;
    }
    let valid_units: Vec<u16> = dedup_nonzero_units(unit_ids)
        .into_iter()
        .filter(|&id| world.monster_index_by_identifier(id).is_some())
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

pub fn encode_detach(
    world: &EngineWorld,
    bot_net_id: u8,
    target_player_index: i16,
    unit_ids: &[u16],
) -> Option<CommandPacket> {
    if target_player_index < 0 {
        return None;
    }
    let valid_units: Vec<u16> = dedup_nonzero_units(unit_ids)
        .into_iter()
        .filter(|&id| world.monster_index_by_identifier(id).is_some())
        .collect();
    if valid_units.is_empty() {
        return None;
    }
    let mut raw = Vec::with_capacity(6 + 2 * valid_units.len());
    raw.extend_from_slice(&0u16.to_be_bytes());
    raw.extend_from_slice(&target_player_index.to_be_bytes());
    write_u16_array(&mut raw, &valid_units);
    Some(CommandPacket::parse(
        0,
        bot_net_id,
        CommandType::Detach.to_u8(),
        &raw,
    ))
}

pub fn encode_unit_adjustment(bot_net_id: u8, counts: &[i16]) -> Option<CommandPacket> {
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
        CommandType::UnitAdjustment.to_u8(),
        &raw,
    ))
}

pub fn is_valid_formation_id(formation: i16) -> bool {
    matches!(formation, 0..=11 | 13)
}

pub fn is_valid_dedicated_myth2_command(kind: u8, payload: &[u8], sim_players: usize) -> bool {
    match kind {
        2 => skip_counted_array(payload, 4, 2).is_some(),
        3 => {
            let (Some(flags), Some(formation)) = (u16_at(payload, 0), i16_at(payload, 2)) else {
                return false;
            };
            if flags & MOVEMENT_FLAG_FORMATION != 0 && !is_valid_formation_id(formation) {
                return false;
            }
            let Some(at) = skip_counted_array(payload, 8, 2) else {
                return false;
            };
            let Some(end) = skip_counted_array(payload, at, 8) else {
                return false;
            };
            if flags & MOVEMENT_FLAG_MATCHED != 0 {
                end.checked_add(8).is_some_and(|need| need <= payload.len())
            } else {
                true
            }
        }
        4 => skip_counted_array(payload, 2, 2)
            .and_then(|at| skip_counted_array(payload, at, 2))
            .is_some(),
        5 => skip_counted_array(payload, 16, 2).is_some(),
        6 => skip_counted_array(payload, 8, 2).is_some(),
        7 => skip_counted_array(payload, 2, 2).is_some(),
        8 => skip_counted_array(payload, 12, 2).is_some(),
        10 => payload.len() >= 2,
        11 => {
            let Some(target) = i16_at(payload, 2) else {
                return false;
            };
            if target != -1 && (target < 0 || (target as usize) >= sim_players) {
                return false;
            }
            skip_counted_array(payload, 4, 2).is_some()
        }
        12 => skip_counted_array(payload, 2, 2).is_some(),
        13 => skip_counted_array(payload, 2, 2).is_some(),
        14 => payload.len() >= 8,
        15 => skip_counted_array(payload, 2, 2).is_some(),
        16 => valid_sync_formation_bytes(payload),
        17..=20 => skip_counted_array(payload, 4, 2).is_some(),
        _ => false,
    }
}

fn pair_bot_movement(
    world: &EngineWorld,
    selection: &[usize],
    points: &[(i32, i32)],
    header: MovementHeader,
    bot_formation: &FormationDefinition,
) -> Option<(Vec<usize>, (i32, i32))> {
    let local_uses_same = {
        let local_idx = world.local_player;
        let local_def = world
            .player_formations
            .iter()
            .find(|(p, _)| *p == local_idx && local_idx != -1)
            .map_or(FormationDefinition::STATIC_DEFAULT, |(_, d)| *d);
        local_def == *bot_formation
    };
    if local_uses_same {
        return world.pair_local_movement(selection, points, header).ok()?;
    }

    let list: Vec<usize> = selection.iter().take(MAX_COMMAND_UNITS).copied().collect();
    if list.is_empty() || points.is_empty() {
        return None;
    }
    let centre = world.centerpoint(&list);
    let last = *points.last()?;
    let facing = if header.flags & MOVEMENT_FLAG_FACING != 0 {
        header.facing
    } else if points.len() == 1 {
        mandrake_sim::engine_move::arctangent(
            last.0.wrapping_sub(centre.0),
            last.1.wrapping_sub(centre.1),
        )
    } else {
        mandrake_sim::engine_move::arctangent(
            points[1].0.wrapping_sub(points[0].0),
            points[1].1.wrapping_sub(points[0].1),
        )
    };
    let mut slots = build_formation(
        bot_formation,
        world.formation_globals,
        header.formation,
        points[0],
        facing,
        list.len() as i32,
    )
    .ok()?;
    if slots.len() < list.len() {
        slots.resize(list.len(), (points[0], facing));
    }
    let (cw, ch) = world.mesh_cells;
    let to: Vec<(i32, i32)> = slots
        .into_iter()
        .take(list.len())
        .map(|(p, _)| (p.0.clamp(0, (cw << 9) - 1), p.1.clamp(0, (ch << 9) - 1)))
        .collect();
    let from: Vec<(i32, i32)> = list.iter().map(|&m| world.monsters[m].position).collect();
    match_with_destinations(&from, &to)
        .map(|order| (order.into_iter().map(|k| list[k]).collect(), centre))
}

fn clamp_waypoints(world: &EngineWorld, waypoints: &[(i32, i32)]) -> Vec<(i32, i32)> {
    let cw = world.cells.width.max(world.mesh_cells.0);
    let ch = world.cells.height.max(world.mesh_cells.1);
    waypoints
        .iter()
        .take(MAX_WAYPOINTS)
        .map(|&(x, y)| {
            if cw > 2 && ch > 2 {
                (x.clamp(256, (cw << 9) - 256), y.clamp(256, (ch << 9) - 256))
            } else if cw > 0 && ch > 0 {
                (
                    x.clamp(0, ((cw << 9) - 1).max(0)),
                    y.clamp(0, ((ch << 9) - 1).max(0)),
                )
            } else {
                (x, y)
            }
        })
        .collect()
}

fn dedup_nonzero_units(unit_ids: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(unit_ids.len().min(MAX_COMMAND_UNITS));
    for &id in unit_ids {
        if id == 0 || out.contains(&id) {
            continue;
        }
        out.push(id);
        if out.len() >= MAX_COMMAND_UNITS {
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

fn valid_sync_formation_bytes(p: &[u8]) -> bool {
    if p.len() < 40 {
        return false;
    }
    let positive_fields = [0, 4, 8, 12, 22]
        .into_iter()
        .all(|off| i16_at(p, off).is_some_and(|v| v > 0));
    let nonzero_arcs = [26, 28]
        .into_iter()
        .all(|off| i16_at(p, off).is_some_and(|v| v != 0));
    positive_fields && nonzero_arcs
}

fn u16_at(p: &[u8], offset: usize) -> Option<u16> {
    let b = p.get(offset..offset + 2)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

fn i16_at(p: &[u8], offset: usize) -> Option<i16> {
    let b = p.get(offset..offset + 2)?;
    Some(i16::from_be_bytes([b[0], b[1]]))
}

fn skip_counted_array(p: &[u8], offset: usize, elem_size: usize) -> Option<usize> {
    let count = i16_at(p, offset)?;
    if count < 0 {
        return None;
    }
    let bytes = (count as usize).checked_mul(elem_size)?;
    let end = offset.checked_add(2)?.checked_add(bytes)?;
    (end <= p.len()).then_some(end)
}
