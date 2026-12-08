use mandrake_common::FourCC;
use mandrake_sim::attack_ai::{AttackDefinition, Own};
use mandrake_sim::engine_rng::{EngineWorld, Unmodelled};

pub use mandrake_hud::command_bar::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BarOutcome {
    NoSelection,
    LookedAt,
    General(u16),
    Formation { formation: i16, prompts: bool },
    SpecialTarget { list: Option<FourCC> },
    NoSpecialAbility,
    FormationMove(mandrake_sim::LocalMovement),
    Chat { mode: i16 },
    Ignored,
    NotPorted(&'static str),
    AllyMode,
}

pub const SPECIAL_NONE: i16 = -1;

pub fn special_ability_of_selection(
    w: &EngineWorld,
    selection: &[usize],
) -> Result<(i16, Option<FourCC>), Unmodelled> {
    let (mut kind, mut uniform, mut list) = (SPECIAL_NONE, true, None);
    for &i in selection {
        let Some((attack_index, a)) = special_attack(w, i)? else {
            continue;
        };
        let k = i16::from(a.flags & 0x40 == 0);
        if uniform && kind == SPECIAL_NONE {
            kind = k;
        } else if k != kind {
            uniform = false;
            kind = SPECIAL_NONE;
        }
        list = if attack_index == -0x45 {
            usize::try_from(w.combat(i).special)
                .ok()
                .and_then(|idx| w.catalog.artifacts.get(idx))
                .and_then(|(_, arti)| raw_tag_ref(arti, 0x94))
        } else {
            let d = &w.monster_definitions[w.monsters[i].definition].ai;
            definition_special_strings(&d.raw)
        };
    }
    Ok((kind, list))
}

fn special_attack(
    w: &EngineWorld,
    i: usize,
) -> Result<Option<(i16, AttackDefinition)>, Unmodelled> {
    let m = &w.monsters[i];
    let own = Own {
        position: m.position,
        timer: 0,
        speed: m.speed,
        facing: 0,
        desired_facing: 0,
    };
    let a = w.choose_attack(i, 2, &own)?;
    if a == -1 {
        return Ok(None);
    }
    Ok(w.attack_definition(i, a)?.map(|def| (a, def)))
}

fn definition_special_strings(mons: &[u8]) -> Option<FourCC> {
    let b: [u8; 4] = mons.get(0x20c..0x210)?.try_into().ok()?;
    let v = u32::from_be_bytes(b);
    (v != 0 && v != u32::MAX).then_some(FourCC(b))
}

pub fn special_against_friendlies(w: &EngineWorld, i: usize) -> Result<bool, Unmodelled> {
    if w.formation_globals.gameplay_version <= mandrake_common::game_options::GAMEPLAY_1_5 {
        let d = &w.monster_definitions[w.monsters[i].definition].ai;
        return Ok(d
            .attacks
            .iter()
            .any(|a| a.flags & 0x80 != 0 && a.flags_3c & 1 != 0));
    }
    Ok(special_attack(w, i)?.is_some_and(|(_, a)| a.flags & 0x80 != 0 && a.flags_3c & 1 != 0))
}

#[allow(clippy::too_many_arguments)]
pub fn run_bar_action(
    action: BarAction,
    shift: bool,
    selection: &[u32],
    look: bool,
    sim: &mut mandrake_sim::Simulation,
    hud: Option<&mut crate::hud::Hud>,
    sprites: &mut crate::move_marker::LocalSprites,
    order_hide: &mut crate::interface_state::OrderFlagHide,
    now: i32,
) -> BarOutcome {
    use crate::move_marker::RemoveMode;
    match action {
        BarAction::General(kind) => {
            if selection.is_empty() {
                return BarOutcome::NoSelection;
            }
            if look {
                return BarOutcome::LookedAt;
            }
            sim.queue_local_general(mandrake_sim::LocalGeneral {
                unit_ids: selection.to_vec(),
                kind,
            });
            bar_tail(sim, hud, sprites, order_hide, selection, now);
            BarOutcome::General(kind)
        }
        BarAction::Formation(formation) => {
            let mut most_used = formation;
            {
                let w = &mut sim.engine;
                let monsters: Vec<usize> = selection
                    .iter()
                    .filter_map(|&id| w.monster_index_by_identifier(id as u16))
                    .collect();
                match w.assign_formation(&monsters, formation) {
                    Ok(best) => most_used = best,
                    Err(e) => tracing::warn!("assign_formation_to_selection: {e}"),
                }
            }
            if shift && !selection.is_empty() {
                return match formation_movement(sim, selection, formation, most_used) {
                    Some(c) => {
                        sim.queue_local_movement(c.clone());
                        BarOutcome::FormationMove(c)
                    }
                    None => BarOutcome::NoSelection,
                };
            }
            sprites.remove_local_sprites(RemoveMode::ClearUnlessTimed, now);
            sim.local_waypoints.clear();
            if selection.is_empty() {
                return BarOutcome::NoSelection;
            }
            let quiet = look || (sim.engine.mode == 0);
            let prompts = !quiet && hud.is_some();
            if let (false, Some(h)) = (quiet, hud) {
                h.formation_mode(formation);
            }
            BarOutcome::Formation { formation, prompts }
        }
        BarAction::Special => {
            sprites.remove_local_sprites(RemoveMode::ClearUnlessTimed, now);
            sim.local_waypoints.clear();
            if selection.is_empty() {
                return BarOutcome::NoSelection;
            }
            if look {
                return BarOutcome::LookedAt;
            }
            let w = &sim.engine;
            if w.mode == 0 {
                return BarOutcome::NoSpecialAbility;
            }
            let monsters: Vec<usize> = selection
                .iter()
                .filter_map(|&id| w.monster_index_by_identifier(id as u16))
                .collect();
            let (kind, list) = match special_ability_of_selection(w, &monsters) {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!("make_selected_units_use_special_ability: {e}");
                    return BarOutcome::NotPorted(
                        "the special ability of an artifact (attack -0x45, [0x85f270])",
                    );
                }
            };
            match kind {
                0 => {
                    sim.queue_local_general(mandrake_sim::LocalGeneral {
                        unit_ids: selection.to_vec(),
                        kind: GENERAL_SPECIAL,
                    });
                    bar_tail(sim, hud, sprites, order_hide, selection, now);
                    BarOutcome::General(GENERAL_SPECIAL)
                }
                1 => {
                    if let Some(h) = hud {
                        h.special_ability_mode(list);
                    }
                    BarOutcome::SpecialTarget { list }
                }
                _ => BarOutcome::NoSpecialAbility,
            }
        }
        BarAction::Whisper => {
            let teams = crate::hud::BarTeams::of(&sim.engine);
            let Some(mode) = teams.chat_mode(shift) else {
                return BarOutcome::Ignored;
            };
            sprites.remove_local_sprites(RemoveMode::ClearUnlessTimed, now);
            if !sim.is_network_game() {
                return BarOutcome::Ignored;
            }
            if let Some(h) = hud {
                h.start_chat(mode, now);
            }
            BarOutcome::Chat { mode }
        }
        BarAction::Ally => {
            sprites.remove_local_sprites(RemoveMode::ClearUnlessTimed, now);
            let options = sim.game_setup.as_ref().map_or(0, |g| g.options);
            let selects = crate::hud::BarTeams::of(&sim.engine).ally_selects(options);
            if !selects {
                return BarOutcome::Ignored;
            }
            if let Some(h) = hud {
                let (left, right) = h
                    .prompt_tags()
                    .map(|t| t.selection_prompts(ALLY_STRINGS))
                    .unwrap_or_default();
                h.console.set(&left, &right, SELECTION_MODE_ALLY);
            }
            BarOutcome::AllyMode
        }
    }
}

pub fn ally_pick_team(
    w: &mandrake_sim::engine_rng::EngineWorld,
    number: usize,
    shift: bool,
) -> Option<i16> {
    let local = w.local_team();
    let teams = &w.players.teams;
    let others =
        |t: usize| t as i32 != i32::from(local) && teams[t].players != 0 && teams[t].flags & 1 == 0;
    let mut n = number;
    if shift {
        let count = (0..teams.len()).filter(|&t| others(t)).count();
        if n + 10 < count {
            n += 10;
        }
    }
    let own = usize::try_from(local).ok().and_then(|l| teams.get(l))?;
    if own.flags & 1 != 0 {
        return None;
    }
    (0..teams.len())
        .filter(|&t| others(t))
        .nth(n)
        .map(|t| t as i16)
}

pub fn ally_pick(
    sim: &mut mandrake_sim::Simulation,
    hud: Option<&mut crate::hud::Hud>,
    number: usize,
    shift: bool,
) -> Option<i16> {
    let w = &sim.engine;
    let team = ally_pick_team(w, number, shift)?;
    let local = w.local_team();
    sim.queue_local_ally(local, team);
    if let Some(h) = hud {
        h.console.clear();
    }
    Some(team)
}

pub fn bar_tail(
    sim: &mut mandrake_sim::Simulation,
    hud: Option<&mut crate::hud::Hud>,
    sprites: &mut crate::move_marker::LocalSprites,
    order_hide: &mut crate::interface_state::OrderFlagHide,
    selection: &[u32],
    now: i32,
) {
    sprites.remove_local_sprites(crate::move_marker::RemoveMode::ClearUnlessTimed, now);
    sim.local_waypoints.clear();
    if let Some(h) = hud {
        h.console.clear();
    }
    order_hide.order(selection);
}

fn change_basis2d(v: (f32, f32), basis: (f32, f32), forward: bool) -> (f32, f32) {
    let by = if forward { basis.1 } else { -basis.1 };
    (basis.0 * v.0 + by * v.1, basis.0 * v.1 - by * v.0)
}

fn formation_movement(
    sim: &mut mandrake_sim::Simulation,
    selection: &[u32],
    formation: i16,
    most_used: i16,
) -> Option<mandrake_sim::LocalMovement> {
    use mandrake_math::engine::{arctangent, distance2d, trig_tables};
    let w = &sim.engine;
    let t = trig_tables();
    let table = |facing: u16| ((usize::from(facing) + 0x20) >> 6) & 0x3ff;
    let ends: Vec<((i32, i32), u16)> = selection
        .iter()
        .filter_map(|&id| {
            let m = w.monster_index_by_identifier(id as u16)?;
            let mover = sim.units.get(&id)?.engine.as_ref();
            Some(match mover {
                Some(mv) if !mv.waypoints.is_empty() => (*mv.waypoints.last()?, mv.word_26),
                Some(mv) => ((mv.x, mv.y), mv.facing),
                None => (w.monsters[m].position, 0),
            })
        })
        .collect();
    let n = ends.len() as i64;
    if n == 0 {
        return None;
    }
    let (mut sx, mut sy, mut sc, mut ss) = (0i64, 0i64, 0i64, 0i64);
    for &((x, y), f) in &ends {
        sx += i64::from(x);
        sy += i64::from(y);
        sc += i64::from(t.cosine[table(f)]);
        ss += i64::from(t.sine[table(f)]);
    }
    let centre = ((sx / n) as i32, (sy / n) as i32);
    let facing = arctangent(i32::from((sc / n) as i16), i32::from((ss / n) as i16));
    let k = table(facing);
    let basis = (f32::from(t.cosine[k]), f32::from(t.sine[k]));
    let length = (basis.0 * basis.0 + basis.1 * basis.1).sqrt();
    let basis = (basis.0 * (1.0 / length), basis.1 * (1.0 / length));
    let (mut least, mut most) = (f32::MAX, f32::MIN_POSITIVE);
    for &((x, y), _) in &ends {
        let d = (
            x.wrapping_sub(centre.0) as f32,
            y.wrapping_sub(centre.1) as f32,
        );
        let along = change_basis2d(d, basis, true).0;
        least = along.min(least);
        most = along.max(most);
    }
    let ahead = match most_used as u16 {
        0..=4 | 8 => most,
        6 | 7 => least,
        _ => 0.0,
    };
    let offset = change_basis2d((ahead, 0.0), basis, false);
    let point = (
        (centre.0 as f32 + offset.0) as i32,
        (centre.1 as f32 + offset.1) as i32,
    );
    if !sim
        .local_waypoints
        .iter()
        .any(|w| distance2d(point.0.wrapping_sub(w.0), point.1.wrapping_sub(w.1)) < 0x200)
        && sim.local_waypoints.len() < 4
    {
        sim.local_waypoints.push(point);
    }
    Some(mandrake_sim::LocalMovement {
        unit_ids: selection.to_vec(),
        points: sim.local_waypoints.clone(),
        header: mandrake_sim::engine_rng::MovementHeader {
            flags: 0x18,
            formation,
            facing,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_tag::{Rect, TagLookup};

    fn ally_world(teams: &[(u16, u8)], local: i8) -> mandrake_sim::engine_rng::EngineWorld {
        let mut w = mandrake_sim::engine_rng::EngineWorld::default();
        w.mode = 1;
        w.players.teams = teams
            .iter()
            .map(|&(flags, players)| mandrake_sim::players::Team {
                flags,
                players,
                player: 0,
            })
            .collect();
        w.players.players = vec![mandrake_sim::players::Player {
            flags: 0,
            field_09: 0,
            team: local,
            field_0b: local,
            id: 0,
        }];
        w.local_player = 0;
        w
    }

    #[test]
    fn the_ally_pick_counts_the_other_teams_with_players() {
        let w = ally_world(&[(0, 1), (0, 0), (0, 1), (1, 1), (0, 1)], 0);
        assert_eq!(ally_pick_team(&w, 0, false), Some(2));
        assert_eq!(ally_pick_team(&w, 1, false), Some(4));
        assert_eq!(ally_pick_team(&w, 2, false), None);
        assert_eq!(ally_pick_team(&w, 0, true), Some(2));
        let many: Vec<(u16, u8)> = (0..14).map(|_| (0, 1)).collect();
        let w = ally_world(&many, 0);
        assert_eq!(ally_pick_team(&w, 2, true), Some(13));
        assert_eq!(
            ally_pick_team(&w, 3, true),
            Some(4),
            "3 + 10 is past the 13 others"
        );
        assert_eq!(
            ally_pick_team(&ally_world(&[(0, 1), (0, 1)], -1), 0, false),
            None
        );
        assert_eq!(
            ally_pick_team(&ally_world(&[(1, 1), (0, 1)], 0), 0, false),
            None
        );
    }

    #[test]
    fn the_ally_pick_queues_the_ally_command() {
        let mut sim = mandrake_sim::Simulation::new(1);
        sim.set_engine_world(ally_world(&[(0, 1), (0, 1), (0, 1)], 1));
        assert_eq!(ally_pick(&mut sim, None, 1, false), Some(2));
        let out = sim.take_outgoing_commands();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].command_type, mandrake_rec::CommandType::Ally);
        assert_eq!(out[0].raw_payload, [0, 0, 0, 0, 0, 1, 0, 2]);
    }

    #[test]
    fn kinds_follow_the_sub_4a4560_table() {
        assert_eq!(bar_action(3), Some(BarAction::General(0)));
        assert_eq!(bar_action(4), Some(BarAction::General(4)));
        assert_eq!(bar_action(5), bar_action(6));
        assert_eq!(bar_action(5), Some(BarAction::General(1)));
        assert_eq!(bar_action(7), Some(BarAction::Special));
        assert_eq!(bar_action(8), Some(BarAction::Formation(0)));
        assert_eq!(bar_action(17), Some(BarAction::Formation(9)));
        assert_eq!(bar_action(0), None);
        assert_eq!(bar_action(18), None);
        assert_eq!(bar_action(1), Some(BarAction::Whisper));
    }

    #[test]
    fn the_band_sits_above_the_control_bar() {
        let band = prompt_band(Rect::new(64, 0, 736, 1024));
        assert_eq!(band, Rect::new(710, 4, 732, 1020));
        let band = prompt_band(Rect::new(64, 0, 2128, 3840));
        assert_eq!(band, Rect::new(2102, 4, 2124, 3836));
    }

    #[test]
    fn the_chat_command_data() {
        assert_eq!(chat_command_data(true, b"hi"), b"\0\x01hi\0");
        let long = chat_command_data(false, &[b'a'; 300]);
        assert_eq!(long.len(), 2 + CHAT_INPUT_LENGTH + 1);
        assert_eq!(chat_command_parts(&long), Some((0, &[b'a'; 0xc0][..])));
        assert_eq!(chat_command_parts(b"\0\x01hi\0"), Some((1, &b"hi"[..])));
        assert_eq!(chat_command_parts(b"\0"), None);
    }

    #[test]
    fn prompts_change_only_when_they_differ() {
        let mut p = ConsolePrompts::default();
        assert!(!p.shown());
        p.set(b"Formation Mode", b"Short Line", SELECTION_MODE_FORMATION);
        let r = p.revision();
        assert!(p.shown());
        p.set(b"Formation Mode", b"Short Line", SELECTION_MODE_FORMATION);
        assert_eq!(p.revision(), r);
        p.clear();
        assert!(!p.shown());
        assert_eq!(p.selection_mode, SELECTION_MODE_NORMAL);
        p.set(&[b'x'; 200], b"", 1);
        assert_eq!(p.left.len(), 127);
    }

    #[test]
    fn coverage_image_clamps_empty_and_negative_dimensions() {
        let (w, h, rgba) = coverage_image(-10, 0, |_| {});
        assert_eq!((w, h, rgba.len()), (1, 1, 4));
    }

    #[test]
    fn selection_inventory_control_bar_layout_matches_width_thresholds() {
        let inv = SelectionInventory {
            none_label: b"None".to_vec(),
            items: vec![
                InventoryItem {
                    projectile: FourCC(*b"dwsc"),
                    name: b"Satchel Charge".to_vec(),
                    count: 2,
                    droppable: true,
                },
                InventoryItem {
                    projectile: FourCC(*b"hrot"),
                    name: b"Healing Root".to_vec(),
                    count: 1,
                    droppable: false,
                },
            ],
            active_unique: 0,
        };
        let wide = inv.control_bar_buttons(640);
        assert_eq!(wide.len(), 3);
        assert_eq!(wide[0].item, INVENTORY_BUTTON_FIRST_ITEM);
        assert_eq!(wide[0].slot, INVENTORY_SLOT_NONE);
        assert_eq!(wide[0].caption, b"None");
        assert_eq!(wide[0].color, INVENTORY_INACTIVE_COLOR);
        assert_eq!(wide[0].sequence, INVENTORY_BUTTON_SEQ_WIDE);
        assert_eq!(wide[0].rect, Rect::new(8, 16, 24, 144));
        assert_eq!(wide[1].item, INVENTORY_BUTTON_FIRST_ITEM + 1);
        assert_eq!(wide[1].slot, 0);
        assert_eq!(wide[1].caption, b"Satchel Charge (x2)");
        assert_eq!(wide[1].color, INVENTORY_ACTIVE_COLOR);
        assert_eq!(wide[1].rect, Rect::new(8, 160, 24, 288));
        assert_eq!(wide[2].slot, 1);
        assert_eq!(wide[2].caption, b"Healing Root");
        assert_eq!(wide[2].color, INVENTORY_INACTIVE_COLOR);

        let narrow_inv = SelectionInventory {
            none_label: b"None".to_vec(),
            items: (0..9)
                .map(|i| InventoryItem {
                    projectile: FourCC([b'p', b'0' + i, b'0', b'0']),
                    name: format!("Item {i}").into_bytes(),
                    count: 1,
                    droppable: true,
                })
                .collect(),
            active_unique: INVENTORY_SLOT_NONE,
        };
        let narrow = narrow_inv.control_bar_buttons(640);
        assert_eq!(narrow.len(), 10);
        assert_eq!(narrow[0].sequence, INVENTORY_BUTTON_SEQ_NARROW);
        assert_eq!(narrow[0].rect, Rect::new(8, 16, 24, 82));
        assert_eq!(narrow[0].color, INVENTORY_ACTIVE_COLOR);
        assert_eq!(narrow[1].rect, Rect::new(8, 98, 24, 164));
    }

    #[test]
    fn selection_inventory_intersects_multi_unit_duplicates_and_respects_flags() {
        let mut w = EngineWorld::default();
        w.mode = 2;
        w.local_player = 0;
        w.players.players.push(mandrake_sim::players::Player {
            flags: 0,
            field_09: 0,
            team: 0,
            field_0b: 0,
            id: 0,
        });
        w.players.teams.push(mandrake_sim::players::Team {
            flags: 0,
            players: 1,
            player: 0,
        });
        let mut raw_mons = vec![0u8; 0x300];
        raw_mons[0..4].copy_from_slice(&MONS_HAS_INVENTORY.to_be_bytes());
        let mdef =
            mandrake_sim::engine_rng::MonsterDefinition::from_bytes(FourCC(*b"test"), &raw_mons)
                .expect("monster def");
        w.monster_definitions.push(mdef);

        let proj_a = FourCC(*b"prja");
        let proj_b = FourCC(*b"prjb");
        let add_proj = |w: &mut EngineWorld, index: i32, def: FourCC| {
            let mut object = mandrake_sim::engine_rng::EngineObject::new(index, FourCC(*b"test"));
            object.kind = 4;
            w.projectiles
                .push(mandrake_sim::engine_rng::EngineProjectile {
                    marker: 0,
                    identifier: index as i16,
                    definition: def,
                    first_draw: 0,
                    object,
                    position: (0, 0),
                    elevation: 0,
                    facing: 0,
                    charge_time: 0,
                    cell_link: 0,
                });
        };
        add_proj(&mut w, 10, proj_a);
        add_proj(&mut w, 11, proj_a);
        add_proj(&mut w, 12, proj_b);
        add_proj(&mut w, 20, proj_a);
        add_proj(&mut w, 21, proj_b);

        let add_monster = |w: &mut EngineWorld, id: i16, carried: i16, slots: &[i16]| {
            let idx = w.monsters.len();
            w.monsters.push(mandrake_sim::engine_rng::EngineMonster {
                index: idx,
                identifier: id,
                first_draw: 0,
                definition: 0,
                object: mandrake_sim::engine_rng::EngineObject::new(idx as i32, FourCC(*b"test")),
                mode: 1,
                anim_state: 0x1a,
                speed: 0,
                position: (0, 0),
                flags: 0,
                flags_8: 0,
                ambient: None,
                unmodelled: None,
                mirrored: false,
                team: 0,
                owner: 0,
                facing: 0,
                impassable: 0,
                neighbours: 0,
                formation: Default::default(),
                cell_link: 0,
                flying_height: 0,
            });
            let mut inv = mandrake_sim::attack_ai::Inventory::default();
            for &s in slots {
                inv.push(s);
            }
            w.combat.push(mandrake_sim::attack_ai::MonsterCombat {
                carried,
                inventory_size: 9,
                inventory: inv,
                ..Default::default()
            });
        };
        add_monster(&mut w, 1, 10, &[10, 11, 12]);
        add_monster(&mut w, 2, 20, &[20, 21]);

        let tags = TagLookup::open(&mandrake_tag::EngineTagFiles::default());
        let inv = SelectionInventory::from_selection(&w, &[0, 1], &tags, false)
            .expect("shared inventory");
        assert_eq!(inv.none_label, b"None");
        assert_eq!(inv.items.len(), 2);
        assert_eq!(inv.items[0].projectile, proj_a);
        assert_eq!(inv.items[0].count, 1);
        assert_eq!(inv.items[1].projectile, proj_b);
        assert_eq!(inv.items[1].count, 1);
        assert_eq!(inv.active_unique, 0);

        let single = SelectionInventory::from_selection(&w, &[0], &tags, false)
            .expect("single monster inventory");
        assert_eq!(single.items[0].count, 2);
        assert_eq!(
            single.format_slot(0, true, true, true, true),
            b"1.\xc3Carried Projectile (x2)"
        );
        assert_eq!(
            single.format_slot(INVENTORY_SLOT_NONE, true, false, true, true),
            b"0.|x\xc3|pNone"
        );
    }

    fn artifact_world(
        built_in_attacks: u16,
        arti_flags: u32,
        arti_atk_flags: u16,
        arti_atk_flags_3c: u16,
        charges: i16,
    ) -> EngineWorld {
        let mut w = EngineWorld::default();
        w.formation_globals.gameplay_version = 0x73c;
        w.mode = 2;
        w.local_player = 0;
        w.players.players.push(mandrake_sim::players::Player {
            flags: 0,
            field_09: 0,
            team: 0,
            field_0b: 0,
            id: 0,
        });
        w.players.teams.push(mandrake_sim::players::Team {
            flags: 0,
            players: 1,
            player: 0,
        });
        let mut raw_mons = vec![0u8; 0x300];
        raw_mons[0..4].copy_from_slice(&MONS_HAS_INVENTORY.to_be_bytes());
        raw_mons[0x88..0x8a].copy_from_slice(&built_in_attacks.to_be_bytes());
        for k in 0..usize::from(built_in_attacks) {
            let base = 0x8c + k * 0x40;
            raw_mons[base..base + 2].copy_from_slice(&0u16.to_be_bytes());
            raw_mons[base + 0x04..base + 0x08].copy_from_slice(b"norm");
            raw_mons[base + 0x0a..base + 0x0c].copy_from_slice(&1024i16.to_be_bytes());
            raw_mons[base + 0x3c..base + 0x3e].copy_from_slice(&0u16.to_be_bytes());
        }
        let mdef =
            mandrake_sim::engine_rng::MonsterDefinition::from_bytes(FourCC(*b"zeal"), &raw_mons)
                .expect("monster def");
        w.monster_definitions.push(mdef);

        let proj_tag = FourCC(*b"book");
        let arti_tag = FourCC(*b"m&sh");
        let mut proj_raw = vec![0u8; 0x100];
        proj_raw[0x78..0x7c].copy_from_slice(&arti_tag.0);
        w.catalog.projectiles.insert(
            proj_tag,
            mandrake_tag::projectile::ProjectileDefinition::from_bytes(proj_tag, &proj_raw)
                .expect("proj def"),
        );
        let spell_tag = FourCC(*b"heal");
        w.catalog.projectiles.insert(
            spell_tag,
            mandrake_tag::projectile::ProjectileDefinition::from_bytes(spell_tag, &[0u8; 0x100])
                .expect("spell def"),
        );
        w.catalog.projectiles.insert(
            FourCC(*b"norm"),
            mandrake_tag::projectile::ProjectileDefinition::from_bytes(
                FourCC(*b"norm"),
                &[0u8; 0x100],
            )
            .expect("norm def"),
        );

        let mut arti_raw = vec![0u8; 0xa8];
        arti_raw[0..4].copy_from_slice(&arti_flags.to_be_bytes());
        arti_raw[4..8].copy_from_slice(&[0xff; 4]);
        arti_raw[0x08..0x0a].copy_from_slice(&charges.to_be_bytes());
        arti_raw[0x0a..0x0c].copy_from_slice(&charges.to_be_bytes());
        arti_raw[0x54..0x56].copy_from_slice(&arti_atk_flags.to_be_bytes());
        arti_raw[0x58..0x5c].copy_from_slice(&spell_tag.0);
        arti_raw[0x5e..0x60].copy_from_slice(&2048i16.to_be_bytes());
        arti_raw[0x90..0x92].copy_from_slice(&arti_atk_flags_3c.to_be_bytes());
        w.catalog.artifacts.push((arti_tag, arti_raw));

        let mut obj = mandrake_sim::engine_rng::EngineObject::new(10, FourCC(*b"test"));
        obj.kind = 4;
        obj.charges = charges;
        w.projectiles
            .push(mandrake_sim::engine_rng::EngineProjectile {
                marker: 0,
                identifier: 10,
                definition: proj_tag,
                first_draw: 0,
                object: obj,
                position: (0, 0),
                elevation: 0,
                facing: 0,
                charge_time: 0,
                cell_link: 0,
            });

        w.monsters.push(mandrake_sim::engine_rng::EngineMonster {
            index: 0,
            identifier: 1,
            first_draw: 0,
            definition: 0,
            object: mandrake_sim::engine_rng::EngineObject::new(0, FourCC(*b"test")),
            mode: 1,
            anim_state: 0x1a,
            speed: 0,
            position: (0, 0),
            flags: 0,
            flags_8: 0,
            ambient: None,
            unmodelled: None,
            mirrored: false,
            team: 0,
            owner: 0,
            facing: 0,
            impassable: 0,
            neighbours: 0,
            formation: Default::default(),
            cell_link: 0,
            flying_height: 0,
        });
        let mut inv = mandrake_sim::attack_ai::Inventory::default();
        inv.push(10);
        w.combat.push(mandrake_sim::attack_ai::MonsterCombat {
            carried: 10,
            special: 0,
            inventory_size: 9,
            inventory: inv,
            ..Default::default()
        });
        w
    }

    #[test]
    fn artifact_special_ability_resolves_friendly_targeting_no_target_and_zero_attacks() {
        let zealot = artifact_world(1, 0x0020_000b, 0x0080, 0x0001, 6);
        assert_eq!(special_ability_of_selection(&zealot, &[0]).unwrap().0, 1);
        assert!(special_against_friendlies(&zealot, 0).unwrap());

        let no_target = artifact_world(1, 0x0000_0003, 0x00c0, 0x0000, 3);
        assert_eq!(special_ability_of_selection(&no_target, &[0]).unwrap().0, 0);
        assert!(!special_against_friendlies(&no_target, 0).unwrap());

        let zero_atk = artifact_world(0, 0x0000_0003, 0x0080, 0x0001, 2);
        assert_eq!(special_ability_of_selection(&zero_atk, &[0]).unwrap().0, 1);
        assert!(special_against_friendlies(&zero_atk, 0).unwrap());

        let unswitchable = artifact_world(1, 0x0000_0021, 0x0080, 0x0000, 1);
        let tags = TagLookup::open(&mandrake_tag::EngineTagFiles::default());
        assert!(SelectionInventory::from_selection(&unswitchable, &[0], &tags, false).is_none());
        assert!(SelectionInventory::from_selection(&unswitchable, &[0], &tags, true).is_some());
    }

    #[test]
    fn special_ability_string_list_uses_artifact_or_monster_stli() {
        let mut w = artifact_world(1, 0x0020_000b, 0x0080, 0x0001, 6);
        let arti_stli = FourCC(*b"arst");
        let mons_stli = FourCC(*b"mnst");
        w.catalog.artifacts[0].1[0x94..0x98].copy_from_slice(&arti_stli.0);
        w.monster_definitions[0].ai.raw[0x20c..0x210].copy_from_slice(&mons_stli.0);

        assert_eq!(
            special_ability_of_selection(&w, &[0]).unwrap(),
            (1, Some(arti_stli))
        );

        w.catalog.artifacts[0].1[0x94..0x98].copy_from_slice(&[0xff; 4]);
        assert_eq!(special_ability_of_selection(&w, &[0]).unwrap(), (1, None));

        w.combat[0].special = -1;
        w.combat[0].carried = -1;
        w.monster_definitions[0].ai.attacks[0].flags = 0x0080;
        assert_eq!(
            special_ability_of_selection(&w, &[0]).unwrap(),
            (1, Some(mons_stli))
        );
    }
}
