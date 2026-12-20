use mandrake_common::FourCC;
use mandrake_common::game_options;

use crate::draw_site;
use crate::engine_rng::{
    EngineObject, EngineRng, EngineWorld, Unmodelled, be_i16, be_i32, tag_ref,
};

const MONS_HAS_INVENTORY: u32 = 0x20_0000;
const OBJECT_NO_SHAPE: u32 = 0x200;
const OBJECT_CLEARED_WHEN_CARRIED: u32 = 0x1_0000;

struct PickUp {
    projectile: Option<FourCC>,
    slot: u8,
    forced: bool,
}

struct Artifact<'a>(&'a [u8]);

impl Artifact<'_> {
    fn flags(&self) -> u32 {
        be_i32(self.0, 0) as u32
    }

    fn monster(&self) -> Option<FourCC> {
        tag_ref(self.0, 0x04)
    }

    fn max_charges(&self) -> i16 {
        match be_i16(self.0, 0x08) {
            -1 => 0x7fff,
            v => v,
        }
    }

    fn charges(&self, rng: &mut EngineRng, site: u32) -> i16 {
        let delta = be_i16(self.0, 0x0c);
        let extra = if delta > 0 {
            (i32::from(delta) * i32::from(rng.draw(site))) >> 16
        } else {
            0
        };
        be_i16(self.0, 0x0a).wrapping_add(extra as i16)
    }

    fn becomes(&self) -> Option<FourCC> {
        tag_ref(self.0, 0x98)
    }

    fn becomes_index(&self) -> i16 {
        be_i16(self.0, 0x30)
    }

    fn recharge(&self) -> Option<FourCC> {
        tag_ref(self.0, 0x1c)
    }

    fn recharges(&self) -> [Option<FourCC>; 4] {
        [
            tag_ref(self.0, 0x1c),
            tag_ref(self.0, 0x20),
            tag_ref(self.0, 0x24),
            tag_ref(self.0, 0x28),
        ]
    }

    fn recharges_with(&self, projectile: FourCC) -> bool {
        self.recharges().contains(&Some(projectile))
    }
}

impl EngineWorld {
    pub fn carried_projectile(&self, m: usize) -> Option<FourCC> {
        let carried = i32::from(self.combat(m).carried);
        self.projectiles
            .iter()
            .find(|p| p.object.index == carried && p.object.kind == 4)
            .map(|p| p.definition)
    }

    pub fn monster_artifact_charges(&self, m: usize) -> Result<i16, Unmodelled> {
        let c = self.combat(m);
        if c.carried == -1 || c.special == -1 {
            return Ok(0);
        }
        let carried = i32::from(c.carried);
        self.projectiles
            .iter()
            .find(|p| p.object.index == carried && p.object.kind == 4)
            .map(|p| p.object.charges)
            .ok_or_else(|| {
                Unmodelled::new(
                    draw_site::ARTIFACT_CHARGES_NOT_PROJECTILE,
                    format!(
                        "monster {}: the carried object {carried} isn't a projectile's",
                        self.monsters[m].identifier
                    ),
                )
            })
    }

    pub(crate) fn unit_control_add_charges(
        &mut self,
        m: usize,
        delta: i16,
    ) -> Result<(), Unmodelled> {
        let c = self.combat(m);
        if c.carried == -1 || c.special == -1 {
            return Ok(());
        }
        let carried = i32::from(c.carried);
        let Some(p) = self
            .projectiles
            .iter_mut()
            .find(|p| p.object.index == carried && p.object.kind == 4)
        else {
            return Err(Unmodelled::new(
                draw_site::ARTIFACT_CHARGES_NOT_PROJECTILE,
                format!(
                    "unit_control 'chr+': monster {}: the carried object {carried} isn't a projectile's",
                    self.monsters[m].identifier
                ),
            ));
        };
        p.object.charges = p.object.charges.wrapping_add(delta).max(0);
        self.combat_mut(m).byte_8d |= 8;
        Ok(())
    }

    pub(crate) fn artifact_flags(&self, projectile: FourCC) -> Result<Option<u32>, Unmodelled> {
        Ok(self.artifact_of(projectile)?.map(|(_, a)| a.flags()))
    }

    pub(crate) fn artifact_recharge(
        &self,
        projectile: FourCC,
    ) -> Result<Option<FourCC>, Unmodelled> {
        Ok(self
            .artifact_of(projectile)?
            .and_then(|(_, a)| a.recharge()))
    }

    fn artifact_of(&self, projectile: FourCC) -> Result<Option<(i16, Artifact<'_>)>, Unmodelled> {
        let Some(tag) = self
            .projectile_raw(projectile)?
            .and_then(|d| tag_ref(d, 0x78))
        else {
            return Ok(None);
        };
        let Some(k) = self.catalog.artifacts.iter().position(|(t, _)| *t == tag) else {
            return Err(Unmodelled::new(
                draw_site::ARTIFACT_NOT_IN_DATA,
                format!("projectile {projectile}: artifact {tag} isn't in the data"),
            ));
        };
        Ok(Some((k as i16, Artifact(&self.catalog.artifacts[k].1))))
    }

    fn projectile_raw(&self, projectile: FourCC) -> Result<Option<&[u8]>, Unmodelled> {
        match self.catalog.projectiles.get(&projectile) {
            Some(p) => Ok(Some(&p.raw)),
            None => Err(Unmodelled::new(
                draw_site::PROJECTILE_RAW_MISSING,
                format!("projectile {projectile} isn't in the catalog"),
            )),
        }
    }

    fn artifact_becomes_mons(&self, a: &Artifact<'_>) -> Option<FourCC> {
        let target = a.becomes()?;
        if self.formation_globals.gameplay_version > game_options::GAMEPLAY_1_7_2
            && a.flags() & 0x8_0000 != 0
        {
            Some(
                self.artifact_units
                    .get(&target)
                    .map_or(target, |info| info.mons),
            )
        } else {
            Some(target)
        }
    }

    fn artifact_becomes_index(&self, a: &Artifact<'_>) -> Option<i16> {
        if a.flags() & 4 == 0 {
            return None;
        }
        match self.artifact_becomes_mons(a) {
            None => Some(a.becomes_index()),
            Some(t) => self
                .monster_definitions
                .iter()
                .position(|d| d.tag == t)
                .map(|d| d as i16),
        }
    }

    fn flag_4(&self, a: &Artifact<'_>) -> bool {
        self.artifact_becomes_index(a).is_some()
    }

    fn held_definition(&self, index: i16) -> Option<FourCC> {
        self.projectiles
            .iter()
            .find(|p| p.object.index == i32::from(index))
            .map(|p| p.definition)
    }

    fn held_charges(&self, index: i16) -> i16 {
        self.projectiles
            .iter()
            .find(|p| p.object.index == i32::from(index))
            .map_or(-1, |p| p.object.charges)
    }

    fn recharge_target(&self, m: usize, projectile: FourCC) -> Result<Option<i16>, Unmodelled> {
        let c = self.combat(m);
        if c.special != -1 {
            let a = Artifact(&self.catalog.artifacts[c.special as usize].1);
            if c.carried != -1 && a.flags() & 0x2_0000 != 0 && a.recharges_with(projectile) {
                let charges = self.held_charges(c.carried);
                if a.max_charges() > charges && charges != -1 {
                    return Ok(Some(c.carried));
                }
            }
            if a.flags() & 0x20 != 0 {
                return Ok(None);
            }
        }
        for &object in c.inventory.objects() {
            if object == -1 {
                continue;
            }
            let Some(definition) = self.held_definition(object) else {
                return Err(Unmodelled::new(
                    draw_site::RECHARGE_NOT_AT_REST,
                    format!(
                        "monster {}: inventory object {object} isn't a projectile's at rest",
                        self.monsters[m].identifier
                    ),
                ));
            };
            let Some((_, a)) = self.artifact_of(definition)? else {
                continue;
            };
            let charges = self.held_charges(object);
            if a.flags() & 0x2_0000 != 0
                && a.recharges_with(projectile)
                && charges != -1
                && a.max_charges() > charges
            {
                return Ok(Some(object));
            }
        }
        Ok(None)
    }

    fn could_pick_up(
        &self,
        m: usize,
        projectile: FourCC,
        shading_slot: u8,
    ) -> Result<u32, Unmodelled> {
        let gameplay = self.formation_globals.gameplay_version;
        let o = &self.monsters[m];
        let c = self.combat(m);
        let raw = &self.monster_definitions[o.definition].ai.raw;
        let inventory = be_i32(raw, 0) as u32 & MONS_HAS_INVENTORY != 0;
        let room = c.inventory.len < c.inventory_size;
        let carried_keeps = if inventory && room && c.carried != -1 {
            let Some(d) = self.held_definition(c.carried) else {
                return Err(Unmodelled::new(
                    draw_site::PICK_UP_CARRIED_NOT_AT_REST,
                    format!(
                        "monster {}: the carried object {} isn't a projectile's at rest",
                        o.identifier, c.carried
                    ),
                ));
            };
            self.artifact_of(d)?
                .is_some_and(|(_, a)| a.flags() & 0x20 != 0)
        } else {
            false
        };
        let take = if !inventory {
            (c.carried == -1).then_some(0)
        } else if !room {
            (c.carried == -1 && gameplay <= game_options::GAMEPLAY_1_5_1).then_some(0)
        } else if c.carried == -1 || !carried_keeps {
            Some(0x10)
        } else {
            None
        };
        let mut first = 0;
        let mut proj = projectile;
        for replacement in [false, true] {
            let bits = if replacement { first | 8 } else { 0 };
            if tag_ref(raw, 0x1ec) == Some(proj)
                && shading_slot != 1
                && i16::from(c.ammunition as i8) < be_i16(raw, 0x19a)
            {
                return Ok(bits | 5);
            }
            if gameplay > game_options::GAMEPLAY_1_7_2 && self.recharge_target(m, proj)?.is_some() {
                return Ok(bits | 0x21);
            }
            if let Some(extra) = take {
                if !replacement {
                    first = extra;
                }
                if self.carrier_takes(m, proj)? {
                    return Ok(bits | extra | 1);
                }
            }
            if replacement {
                return Ok(0);
            }
            let d = self.projectile_raw(proj)?.unwrap_or_default();
            let Some(next) = tag_ref(d, 0x5c) else {
                return Ok(0);
            };
            proj = next;
        }
        unreachable!("the replacement pass returns")
    }

    fn calculate_monster_speed(&mut self, m: usize) -> Result<(), Unmodelled> {
        let c = self.combat(m);
        if c.carried != -1
            && c.special != -1
            && Artifact(&self.catalog.artifacts[c.special as usize].1).flags() & 0x20 != 0
        {
            return Ok(());
        }
        if c.inventory.is_empty() {
            return Ok(());
        }
        let mut speed = self.monsters[m].speed;
        for &object in c.inventory.objects() {
            let Some(definition) = self.held_definition(object) else {
                return Err(Unmodelled::new(
                    draw_site::SPEED_INVENTORY_NOT_AT_REST,
                    format!(
                        "monster {}: inventory object {object} isn't a projectile's at rest",
                        self.monsters[m].identifier
                    ),
                ));
            };
            let Some((_, a)) = self.artifact_of(definition)? else {
                continue;
            };
            if a.flags() & 0x1000 == 0 {
                continue;
            }
            let Some(idx) = self.artifact_becomes_index(&a) else {
                continue;
            };
            if idx == -1 {
                continue;
            }
            let Some(d) = usize::try_from(idx)
                .ok()
                .and_then(|i| self.monster_definitions.get(i))
            else {
                return Err(Unmodelled::new(
                    draw_site::SPEED_ARTIFACT_WITHOUT_UNIT,
                    format!(
                        "monster {}: an inventory artifact of flags 0x1004 with out-of-range +0x30 ({idx})",
                        self.monsters[m].identifier
                    ),
                ));
            };
            speed = speed.min(d.speed);
        }
        self.monsters[m].speed = speed;
        if let Some(Some(mv)) = self.movers.get_mut(m) {
            mv.speed = speed;
        }
        Ok(())
    }

    fn carrier_takes(&self, m: usize, proj: FourCC) -> Result<bool, Unmodelled> {
        let gameplay = self.formation_globals.gameplay_version;
        let current = &self.monster_definitions[self.monsters[m].definition];
        let own = &self.monster_definitions[self.own_definition(m)];
        let raw = &own.ai.raw;
        let d = self.projectile_raw(proj)?.unwrap_or_default();
        let class = be_i16(&current.ai.raw, 0x8a);
        if class != -1 && class == be_i16(d, 0x26) {
            return Ok(true);
        }
        let Some((_, a)) = self.artifact_of(proj)? else {
            return Ok(false);
        };
        let Some(t) = a.monster() else {
            return Ok(true);
        };
        if t == own.tag {
            return Ok(true);
        }
        if gameplay <= game_options::GAMEPLAY_1_5_1 || a.flags() & 0x100 == 0 {
            return Ok(false);
        }
        let Some(theirs) = self.monster_definitions.iter().find(|d| d.tag == t) else {
            return Err(Unmodelled::new(
                draw_site::CARRIER_MONSTER_NOT_LOADED,
                format!(
                    "monster {}: the artifact's monster {t} isn't loaded",
                    self.monsters[m].identifier
                ),
            ));
        };
        Ok(theirs.ai.raw.get(4..8) == raw.get(4..8))
    }

    fn switch_monster_artifact(
        &mut self,
        m: usize,
        p: Option<usize>,
        rng: &mut EngineRng,
    ) -> Result<(), Unmodelled> {
        let gameplay = self.formation_globals.gameplay_version;
        let id = self.monsters[m].identifier;
        let mut special = if gameplay > game_options::GAMEPLAY_1_7_2 {
            -1
        } else {
            self.combat(m).special
        };
        self.combat_mut(m).byte_8d |= 8;
        let mut target = self.own_definition(m);
        if let Some(p) = p
            && self.projectiles[p].object.kind == 4
            && let Some((k, a)) = self.artifact_of(self.projectiles[p].definition)?
        {
            special = k;
            let charges = self.projectiles[p].object.charges;
            let flags = a.flags();
            let time = be_i16(a.0, 0x32);
            let new_charges =
                (charges == -1).then(|| a.charges(rng, draw_site::SWITCH_ARTIFACT_CHARGES));
            let becomes = match self.artifact_becomes_index(&a) {
                Some(idx) if self.carrier_becomes(m, &a)? => Some(idx),
                _ => None,
            };
            let held = &mut self.projectiles[p];
            if let Some(v) = new_charges {
                held.object.charges = v;
            }
            if held.charge_time < 1 {
                held.charge_time = time;
            }
            let mut timer = None;
            if let Some(idx) = becomes {
                let Some(d) = usize::try_from(idx)
                    .ok()
                    .filter(|&i| i < self.monster_definitions.len())
                else {
                    return Err(Unmodelled::new(
                        draw_site::SWITCH_ARTIFACT_WITHOUT_UNIT,
                        format!(
                            "monster {id}: an artifact of flag 4 with out-of-range +0x30 ({idx})"
                        ),
                    ));
                };
                target = d;
                if flags & 0x80 != 0 {
                    timer = Some(i32::from(held.charge_time) * 30);
                }
            }
            if let Some(ticks) = timer {
                self.combat_mut(m).artifact_timer = ticks;
            }
        }
        self.combat_mut(m).special = special;
        if self.monsters[m].definition != target {
            self.change_monster_definition(m, target, rng)?;
        } else {
            self.calculate_monster_speed(m)?;
            if gameplay <= 0x6ad
                && special != -1
                && self.flag_4(&Artifact(&self.catalog.artifacts[special as usize].1))
            {
                return Err(Unmodelled::new(
                    draw_site::SWITCH_ARTIFACT_OLD_GAMEPLAY,
                    format!(
                        "monster {id}: switch_monster_artifact's artifact branch at gameplay <= 0x6ad"
                    ),
                ));
            }
        }
        if self.combat(m).carried == -1 {
            self.combat_mut(m).special = -1;
        }
        Ok(())
    }

    fn carrier_becomes(&self, m: usize, a: &Artifact<'_>) -> Result<bool, Unmodelled> {
        let flags = a.flags();
        let Some(t) = a.monster().filter(|_| flags & 0x10 != 0) else {
            return Ok(true);
        };
        let own = &self.monster_definitions[self.own_definition(m)];
        if t == own.tag {
            return Ok(true);
        }
        if flags & 0x100 == 0 {
            return Ok(false);
        }
        let Some(theirs) = self.monster_definitions.iter().find(|d| d.tag == t) else {
            return Err(Unmodelled::new(
                draw_site::CARRIER_BECOMES_NOT_LOADED,
                format!(
                    "monster {}: the artifact's monster {t} isn't loaded",
                    self.monsters[m].identifier
                ),
            ));
        };
        Ok(theirs.ai.raw.get(4..8) == own.ai.raw.get(4..8))
    }

    fn change_monster_definition(
        &mut self,
        m: usize,
        d: usize,
        rng: &mut EngineRng,
    ) -> Result<(), Unmodelled> {
        let gameplay = self.formation_globals.gameplay_version;
        let id = self.monsters[m].identifier;
        let stop = |site: u32, why: &str| {
            Err(Unmodelled::new(
                site,
                format!("monster {id}: a definition change {why}"),
            ))
        };
        if gameplay <= 0x6ad {
            return stop(
                draw_site::CHANGE_DEFINITION_OLD_GAMEPLAY,
                "at gameplay <= 0x6ad",
            );
        }
        let target_collection = tag_ref(&self.monster_definitions[d].ai.raw, 4);
        let restore_unit =
            gameplay > game_options::GAMEPLAY_1_7_2 && self.monsters[m].flags_8 & 0x1000_0000 != 0;
        let special = self.combat(m).special;
        let new_unit = if gameplay > game_options::GAMEPLAY_1_7_2 && special != -1 {
            let a = Artifact(&self.catalog.artifacts[special as usize].1);
            if a.flags() & 0x8_0000 != 0 {
                a.becomes().and_then(|unit_tag| {
                    let info = *self.artifact_units.get(&unit_tag)?;
                    self.unit_rows
                        .contains_key(&(u32::from_be_bytes(unit_tag.0), self.monsters[m].owner))
                        .then_some((unit_tag, info))
                })
            } else {
                None
            }
        } else {
            None
        };
        let effective_collection = if let Some((_, info)) = new_unit {
            target_collection.unwrap_or(info.collection)
        } else if restore_unit {
            target_collection.unwrap_or_else(|| {
                self.morphed_units
                    .get(&m)
                    .map_or(self.monsters[m].object.collection, |p| {
                        p.original_collection
                    })
            })
        } else {
            self.monsters[m].object.collection
        };
        self.apply_pending_orders()?;
        let existing = self.movers.get_mut(m).and_then(Option::take);
        let has_mover = existing.is_some();
        let mode = self.monsters[m].mode;
        let skip_set_mode = (11..=14).contains(&mode) && gameplay > game_options::GAMEPLAY_1_5_1;
        if !has_mover && mode != 1 && !skip_set_mode {
            return stop(
                draw_site::CHANGE_DEFINITION_NO_MOVER,
                &format!("of a monster without its movement model in mode {mode}"),
            );
        }
        let new_tag = self.monster_definitions[d].tag;
        let movement = match self.movement_of_collection(d, effective_collection) {
            Ok(v) => v,
            Err(e) => {
                if let Some(mv) = existing {
                    self.movers[m] = Some(mv);
                }
                return stop(
                    draw_site::CHANGE_DEFINITION_COLLECTION,
                    &format!("to {new_tag}: {e}"),
                );
            }
        };
        let mut mv = match existing {
            Some(mv) => mv,
            None => {
                let (x, y) = self.monsters[m].position;
                Box::new(crate::engine_move::EngineMover::new(
                    movement.clone(),
                    x,
                    y,
                    self.monsters[m].facing,
                ))
            }
        };
        let new = &self.monster_definitions[d];
        let (speed, mana_max, mons_flags, field_199) =
            (new.speed, new.ai.word(0x214), new.flags, new.field_199);
        let own = self.own_definition(m);
        self.monsters[m].definition = d;
        self.refresh_def_impassable();
        self.combat_mut(m).own_definition = (own != d).then_some(own);
        self.monsters[m].speed = speed;
        mv.speed = speed;
        let c = self.combat_mut(m);
        c.mana = c.mana.min(mana_max);
        let restored_prev = if restore_unit {
            let prev = self.morphed_units.remove(&m);
            if let Some(ref prev) = prev {
                let o = &mut self.monsters[m].object;
                o.core = prev.original_core;
                o.collection = target_collection.unwrap_or(prev.original_collection);
                o.permutation = prev.original_permutation;
            } else if let Some(coll) = target_collection {
                self.monsters[m].object.collection = coll;
            }
            self.monsters[m].flags_8 &= !0x1000_0000;
            self.combat_mut(m).byte_8d |= 0x20;
            prev
        } else {
            None
        };
        if let Some((unit_tag, info)) = new_unit {
            let prev =
                if let Some(existing) = restored_prev.or_else(|| self.morphed_units.remove(&m)) {
                    crate::engine_rng::MorphedUnitState {
                        unit: unit_tag,
                        original_core: existing.original_core,
                        original_collection: existing.original_collection,
                        original_permutation: existing.original_permutation,
                    }
                } else {
                    crate::engine_rng::MorphedUnitState {
                        unit: unit_tag,
                        original_core: self.monsters[m].object.core,
                        original_collection: self.monsters[m].object.collection,
                        original_permutation: self.monsters[m].object.permutation,
                    }
                };
            let o = &mut self.monsters[m].object;
            o.core = Some(info.core);
            o.collection = target_collection.unwrap_or(info.collection);
            o.permutation = 0;
            self.monsters[m].flags_8 |= 0x1000_0000;
            self.combat_mut(m).byte_8d |= 0x20;
            self.morphed_units.insert(m, prev);
        }
        let o = &mut self.monsters[m].object;
        o.flags &= !0x1800;
        if mons_flags & 4 != 0 {
            o.flags |= 0x1800;
        }
        if gameplay > game_options::GAMEPLAY_1_7_1 && field_199 & 0x10 != 0 {
            o.flags |= 0x1000;
        }
        self.turn_off_monster_local_group(m);
        self.start_monster_ambient_local_group(m);
        crate::engine_move::set_movement(&mut mv, movement);
        let own_mover = if has_mover {
            self.movers[m] = Some(mv);
            None
        } else {
            Some(mv)
        };
        self.calculate_monster_speed(m)?;
        let mode = self.monsters[m].mode;
        if (11..=14).contains(&mode) && gameplay > game_options::GAMEPLAY_1_5_1 {
            return Ok(());
        }
        let Some(move_mode) = crate::engine_move::MoveMode::from_byte(mode) else {
            return stop(
                draw_site::CHANGE_DEFINITION_MODE,
                &format!("in mode {mode}"),
            );
        };
        let mut mv = match own_mover {
            Some(mv) => mv,
            None => {
                let Some(mv) = self.movers[m].take() else {
                    return stop(
                        draw_site::CHANGE_DEFINITION_NO_MOVER,
                        "of a monster without its movement model",
                    );
                };
                mv
            }
        };
        let mut actions = self.map_actions.take();
        let mut host = crate::engine_attack::NoHost;
        let r = {
            let mut hooks = crate::engine_rng::WorldHooks {
                world: self,
                actions: &mut actions,
                rng,
                monster: m,
                time: 0,
                host: &mut host,
            };
            mv.set_mode(move_mode, crate::engine_move::ModeState::Zero, &mut hooks)
        };
        self.restore_map_actions(actions);
        if has_mover {
            self.movers[m] = Some(mv);
        }
        r
    }

    fn movement_of(
        &self,
        m: usize,
        d: usize,
    ) -> Result<crate::engine_move::MovementDefinition, String> {
        self.movement_of_collection(d, self.monsters[m].object.collection)
    }

    fn movement_of_collection(
        &self,
        d: usize,
        collection: FourCC,
    ) -> Result<crate::engine_move::MovementDefinition, String> {
        let new = &self.monster_definitions[d];
        let headers = self.collections.get(&collection).map_or(&[][..], |v| v);
        crate::engine_move::MovementDefinition::from_tags(
            new.tag,
            &new.ai.raw,
            headers,
            self.formation_globals.gameplay_version,
        )
    }

    pub fn changed_movement(
        &self,
        m: usize,
        mover: &mut crate::engine_move::EngineMover,
    ) -> Result<(), Unmodelled> {
        let d = self.monsters[m].definition;
        if self.monster_definitions[d].tag == mover.definition.tag {
            return Ok(());
        }
        let movement = self.movement_of(m, d).map_err(|e| {
            Unmodelled::new(
                draw_site::CHANGE_DEFINITION_COLLECTION,
                format!(
                    "monster {}: a definition change to {}: {e}",
                    self.monsters[m].identifier, self.monster_definitions[d].tag
                ),
            )
        })?;
        crate::engine_move::set_movement(mover, movement);
        Ok(())
    }

    pub fn give_object_to_monster(
        &mut self,
        m: usize,
        identifier: i16,
        rng: &mut EngineRng,
    ) -> Result<u32, Unmodelled> {
        let Some(object) = self
            .filter_objects()
            .into_iter()
            .find(|o| o.identifier != 0 && o.identifier == identifier)
        else {
            return Ok(0);
        };
        self.give_object_at(m, object.index as i16, identifier, rng)
    }

    fn object_to_pick_up(
        &self,
        m: usize,
        index: i16,
        identifier: i16,
    ) -> Result<Option<PickUp>, Unmodelled> {
        self.object_to_pick_up_in(
            m,
            (index, identifier),
            &self.projectile_records,
            &self.dormant_objects,
        )
    }

    fn object_to_pick_up_in(
        &self,
        m: usize,
        (index, identifier): (i16, i16),
        records: &[Box<crate::projectiles::FlightProjectile>],
        dormant: &[crate::flight::DormantObject],
    ) -> Result<Option<PickUp>, Unmodelled> {
        let id = self.monsters[m].identifier;
        let index = i32::from(index);
        let is =
            |o: &crate::engine_rng::EngineObject| o.index == index && o.identifier == identifier;
        let found = self
            .projectiles
            .iter()
            .find(|p| is(&p.object))
            .map(|p| (Some(p.definition), &p.object))
            .or_else(|| {
                dormant
                    .iter()
                    .find(|d| is(&d.object))
                    .map(|d| (Some(d.definition), &d.object))
            })
            .or_else(|| {
                records.iter().find_map(|p| {
                    p.shape
                        .as_ref()
                        .filter(|o| is(o))
                        .map(|o| (Some(p.definition), o))
                })
            })
            .or_else(|| {
                self.scenery
                    .iter()
                    .find(|s| !s.deleted && is(&s.object))
                    .map(|s| (s.projectile, &s.object))
            });
        let Some((projectile, o)) = found else {
            return Ok(None);
        };
        if o.no_shape {
            return Ok(None);
        }
        let slot = o.shading_slot;
        if o.flags & 0x10_0000 != 0 {
            return Ok(Some(PickUp {
                projectile,
                slot,
                forced: true,
            }));
        }
        if o.kind != 3 && o.kind != 4 {
            return Ok(None);
        }
        if projectile.is_none() {
            return Err(Unmodelled::new(
                draw_site::PICK_UP_NO_LIST,
                format!("monster {id}: picking up object {index} of no list"),
            ));
        }
        Ok(Some(PickUp {
            projectile,
            slot,
            forced: false,
        }))
    }

    fn could_pick_up_found(&self, m: usize, found: &PickUp) -> Result<u32, Unmodelled> {
        match (found.forced, found.projectile) {
            (true, _) => Ok(3),
            (false, Some(projectile)) => self.could_pick_up(m, projectile, found.slot),
            (false, None) => unreachable!("object_to_pick_up stops first"),
        }
    }

    pub fn monster_could_pick_up_object(
        &self,
        m: usize,
        index: i16,
        identifier: i16,
    ) -> Result<u32, Unmodelled> {
        match self.object_to_pick_up(m, index, identifier)? {
            Some(found) => self.could_pick_up_found(m, &found),
            None => Ok(0),
        }
    }

    pub fn monster_could_pick_up_object_in(
        &self,
        m: usize,
        (index, identifier): (i16, i16),
        records: &[Box<crate::projectiles::FlightProjectile>],
        dormant: &[crate::flight::DormantObject],
    ) -> Result<u32, Unmodelled> {
        match self.object_to_pick_up_in(m, (index, identifier), records, dormant)? {
            Some(found) => self.could_pick_up_found(m, &found),
            None => Ok(0),
        }
    }

    pub(crate) fn pick_up_point(&self, index: i16, identifier: i16) -> Option<(i32, i32)> {
        self.filter_objects()
            .into_iter()
            .find(|o| o.index == i32::from(index) && o.identifier == identifier)
            .map(|o| o.point)
    }

    pub fn execute_pick_up_command(
        &mut self,
        monsters: &[usize],
        index: i16,
        identifier: i16,
        player: i16,
    ) -> Result<(), Unmodelled> {
        self.execute_pick_up(monsters, index, identifier, -1, player)
    }

    pub fn handle_pick_up_command(
        &mut self,
        source: i32,
        monsters: &[usize],
        index: i16,
        identifier: i16,
    ) -> Result<(), Unmodelled> {
        if source == -1 {
            return Err(Unmodelled::new(
                draw_site::PICK_UP_COMMAND_QUEUE,
                "handle_pick_up_command: queue_outgoing_command",
            ));
        }
        let max = if self.formation_globals.gameplay_version > game_options::GAMEPLAY_1_3 {
            0x7e
        } else {
            0x1e
        };
        let monsters: Vec<usize> = monsters.iter().take(max).copied().collect();
        let player = self.local_player;
        self.execute_pick_up(&monsters, index, identifier, source, player)
    }

    fn execute_pick_up(
        &mut self,
        monsters: &[usize],
        index: i16,
        identifier: i16,
        source: i32,
        player: i16,
    ) -> Result<(), Unmodelled> {
        for m in self.filter_command_monsters(monsters, source, player) {
            if self.monster_could_pick_up_object(m, index, identifier)? == 0 {
                continue;
            }
            let c = self.combat_mut(m);
            c.pending = -1;
            c.pick_up = (index, identifier);
            let o = &mut self.monsters[m];
            o.object.flags &= !crate::collide::OBJECT_POSED;
            o.flags_8 &= 0xf7db_f9ff;
            o.flags = (o.flags & 0x7f07_ff62) | 0x4022;
            if let Some(Some(mv)) = self.movers.get_mut(m) {
                mv.waypoints.clear();
            }
        }
        Ok(())
    }

    fn delete_object_at_rest(&mut self, index: i32) {
        self.projectiles.retain(|p| p.object.index != index);
        self.dormant_objects.retain(|d| d.object.index != index);
        for s in self.scenery.iter_mut() {
            if !s.deleted && s.object.index == index {
                s.deleted = true;
                self.scenery_changes = self.scenery_changes.wrapping_add(1);
                self.scenery_taken.push(index);
            }
        }
        self.free_objects.insert(index);
    }

    fn object_at_rest_mut(&mut self, index: i32) -> Option<(&mut EngineObject, &mut FourCC)> {
        if let Some(p) = self
            .projectiles
            .iter_mut()
            .find(|p| p.object.index == index)
        {
            return Some((&mut p.object, &mut p.definition));
        }
        if let Some(d) = self
            .dormant_objects
            .iter_mut()
            .find(|d| d.object.index == index)
        {
            return Some((&mut d.object, &mut d.definition));
        }
        self.scenery_changes = self.scenery_changes.wrapping_add(1);
        self.scenery
            .iter_mut()
            .find(|s| !s.deleted && s.object.index == index)
            .and_then(|s| Some((&mut s.object, s.projectile.as_mut()?)))
    }

    pub fn give_object_at(
        &mut self,
        m: usize,
        index: i16,
        identifier: i16,
        rng: &mut EngineRng,
    ) -> Result<u32, Unmodelled> {
        let gameplay = self.formation_globals.gameplay_version;
        let id = self.monsters[m].identifier;
        let Some(found) = self.object_to_pick_up(m, index, identifier)? else {
            return Ok(0);
        };
        let result = self.could_pick_up_found(m, &found)?;
        if matches!(result, 0 | 3) {
            return Ok(0);
        }
        let mut projectile = found.projectile;
        let object_index = i32::from(index);
        if let Some(at) = self
            .projectile_records
            .iter()
            .position(|p| p.shape.as_ref().is_some_and(|o| o.index == object_index))
        {
            let mut record = self.projectile_records.remove(at);
            if let Some(d) = crate::flight::sleep_projectile(&mut record, Some(&self.flag_data)) {
                self.dormant_objects.push(d);
                self.monster_index.mark_solid_dirty();
            }
        }
        if result & 8 != 0 {
            let from = projectile.expect("could_pick_up's replacement has a definition");
            let next = self
                .projectile_raw(from)?
                .and_then(|d| tag_ref(d, 0x5c))
                .expect("could_pick_up took the replacement");
            if let Some((_, definition)) = self.object_at_rest_mut(object_index) {
                *definition = next;
            }
            projectile = Some(next);
        }
        if result & 4 != 0 {
            let c = self.combat_mut(m);
            c.ammunition = c.ammunition.wrapping_add(1);
            c.byte_8d |= 0x80;
            self.delete_object_at_rest(object_index);
            return Ok(result);
        }
        if result & 0x20 != 0 {
            let projectile = projectile.expect("could_pick_up's charges have a definition");
            return self.recharge_from(m, object_index, projectile, result, rng);
        }
        self.hold_object(object_index);
        let Some(p) = self
            .projectiles
            .iter()
            .position(|p| p.object.index == object_index)
        else {
            return Err(Unmodelled::new(
                draw_site::GIVE_OBJECT_NO_LIST,
                format!("monster {id}: carrying object {object_index} of no list"),
            ));
        };
        let c = self.combat_mut(m);
        if result & 0x10 != 0 {
            c.inventory.push(index);
        }
        c.byte_8d |= 8;
        c.carried = index;
        let artifact = match projectile {
            Some(projectile) => self.artifact_of(projectile)?,
            None => None,
        };
        let new = match &artifact {
            Some((k, a)) => {
                if self.projectiles[p].object.charges == -1 {
                    let flags = a.flags();
                    let v = a.charges(rng, draw_site::GIVE_OBJECT_CHARGES);
                    self.projectiles[p].object.charges = v;
                    if flags & 0x2000 != 0 {
                        let facing = self.projectiles[p].facing;
                        self.monsters[m].facing = facing;
                        if let Some(Some(mv)) = self.movers.get_mut(m) {
                            mv.facing = facing;
                        }
                    }
                }
                Some(*k)
            }
            None => None,
        };
        self.combat_mut(m).special = new.unwrap_or(-1);
        if gameplay >= 0x515 {
            self.switch_monster_artifact(m, Some(p), rng)?;
            if gameplay > game_options::GAMEPLAY_1_7 && self.monsters[m].anim_state == 0xbb {
                self.monsters[m].anim_state = 0xff;
            }
        }
        let held = &mut self.projectiles[p].object;
        held.flags = held.flags & !OBJECT_CLEARED_WHEN_CARRIED | OBJECT_NO_SHAPE;
        held.no_shape = true;
        Ok(result)
    }

    pub(crate) fn put_away_carried_artifact(
        &mut self,
        m: usize,
        rng: &mut EngineRng,
    ) -> Result<(), Unmodelled> {
        let gameplay = self.formation_globals.gameplay_version;
        let raw = &self.monster_definitions[self.own_definition(m)].ai.raw;
        let c = self.combat(m);
        if be_i32(raw, 0) as u32 & MONS_HAS_INVENTORY == 0
            || c.inventory.len <= 0
            || c.carried == -1
        {
            return Ok(());
        }
        let keeps = raw.get(0x224).is_some_and(|b| b & 2 != 0);
        let carried = c.carried;
        let Some(definition) = self.held_definition(carried) else {
            return Err(Unmodelled::new(
                draw_site::PUT_AWAY_NOT_AT_REST,
                format!(
                    "monster {}: the carried object {carried} isn't a projectile's at rest",
                    self.monsters[m].identifier
                ),
            ));
        };
        let Some((_, a)) = self.artifact_of(definition)? else {
            return Ok(());
        };
        if a.flags() & 0x20 != 0 && (gameplay <= game_options::GAMEPLAY_1_7_2 || !keeps) {
            return Ok(());
        }
        self.combat_mut(m).carried = -1;
        self.switch_monster_artifact(m, None, rng)
    }

    pub fn initial_inventory(
        &mut self,
        m: usize,
        group: FourCC,
        rng: &mut EngineRng,
    ) -> Result<(), Unmodelled> {
        let gameplay = self.formation_globals.gameplay_version;
        let Some(g) = self.catalog.groups.get(&group).cloned() else {
            return Err(Unmodelled::new(
                draw_site::INITIAL_INVENTORY_GROUP_MISSING,
                format!("prgr {group} (an initial inventory) not loaded"),
            ));
        };
        for part in &g.parts {
            let (base, delta) = part.count();
            let mut n = i32::from(base);
            if delta > 0 {
                n += (i32::from(delta) * i32::from(rng.draw(draw_site::INITIAL_INVENTORY_COUNT)))
                    >> 16;
            }
            if part.projectile.is_some() {
                for _ in 0..n.max(0) {
                    let r = rng.draw(draw_site::INITIAL_INVENTORY_PART);
                    let definition = if r <= part.threshold() {
                        part.projectile
                    } else {
                        part.projectile_18
                    };
                    let Some(definition) = definition else {
                        continue;
                    };
                    if self.inventory_object(m, definition, rng)?
                        && gameplay > game_options::GAMEPLAY_1_7_2
                    {
                        self.put_away_carried_artifact(m, rng)?;
                    }
                }
            }
            if gameplay <= game_options::GAMEPLAY_1_7_2 {
                self.put_away_carried_artifact(m, rng)?;
            }
        }
        Ok(())
    }

    fn inventory_object(
        &mut self,
        m: usize,
        definition: FourCC,
        rng: &mut EngineRng,
    ) -> Result<bool, Unmodelled> {
        let o = &self.monsters[m];
        let desc = crate::projectile_groups::ProjectileDescriptor {
            definition,
            flags: 0,
            position: [o.position.0, o.position.1, o.object.z],
            velocity: o.object.velocity,
            facing: o.facing,
            elevation: 0,
            word_1c: 0,
            owner_monster: -1,
            parent: -1,
            owner_object: -1,
            target: -1,
            target_point: [0; 3],
        };
        let made = crate::projectile_groups::new_projectile(
            &mut crate::projectile_groups::EngineSpawn {
                world: self,
                rng,
                source: None,
                host: None,
            },
            &desc,
        )?;
        let Some(record) = made else {
            return Ok(false);
        };
        let Some((index, identifier)) = self
            .projectile_records
            .iter()
            .find(|p| p.index == record)
            .and_then(|p| p.shape.as_ref())
            .map(|o| (o.index, o.identifier))
        else {
            return Err(Unmodelled::new(
                draw_site::INITIAL_INVENTORY_NO_OBJECT,
                format!("initial inventory: record {record} of {definition} has no object"),
            ));
        };
        if self.give_object_at(m, index as i16, identifier, rng)? != 0 {
            return Ok(true);
        }
        if let Some(at) = self
            .projectile_records
            .iter()
            .position(|p| p.index == record)
        {
            self.projectile_records.remove(at);
        }
        self.delete_object_at_rest(index);
        Ok(false)
    }

    fn hold_object(&mut self, object_index: i32) {
        if let Some(pos) = self
            .dormant_objects
            .iter()
            .position(|d| d.object.index == object_index)
        {
            let d = self.dormant_objects.remove(pos);
            self.register_projectile_definition(d.definition);
            self.projectiles.push(crate::engine_rng::EngineProjectile {
                marker: usize::MAX,
                identifier: d.object.identifier,
                definition: d.definition,
                first_draw: 0,
                object: d.object,
                position: (d.position[0], d.position[1]),
                charge_time: 0,
                facing: d.facing,
                elevation: d.elevation,
                cell_link: d.cell_link,
            });
            self.monster_index.mark_solid_dirty();
        }
        if let Some(s) = self
            .scenery
            .iter_mut()
            .find(|s| !s.deleted && s.object.index == object_index)
            && let Some(definition) = s.projectile
        {
            s.deleted = true;
            self.scenery_taken.push(object_index);
            self.scenery_changes = self.scenery_changes.wrapping_add(1);
            let p = crate::engine_rng::EngineProjectile {
                marker: usize::MAX,
                identifier: s.object.identifier,
                definition,
                first_draw: 0,
                object: s.object.clone(),
                position: s.position,
                charge_time: 0,
                facing: s.facing,
                elevation: 0,
                cell_link: s.cell_link,
            };
            self.register_projectile_definition(definition);
            self.projectiles.push(p);
            self.monster_index.mark_solid_dirty();
        }
    }

    fn recharge_from(
        &mut self,
        m: usize,
        object: i32,
        projectile: FourCC,
        result: u32,
        rng: &mut EngineRng,
    ) -> Result<u32, Unmodelled> {
        let gameplay = self.formation_globals.gameplay_version;
        let held = self
            .recharge_target(m, projectile)?
            .expect("could_pick_up's sub_50f2f0 found it");
        let target = self
            .projectiles
            .iter()
            .position(|p| p.object.index == i32::from(held))
            .expect("recharge_target holds it");
        let target_definition = self.projectiles[target].definition;
        let (max, base, delta) = {
            let (_, a) = self
                .artifact_of(target_definition)?
                .expect("sub_50f2f0's artifact");
            (
                i32::from(a.max_charges()),
                i32::from(be_i16(a.0, 0x0a)),
                be_i16(a.0, 0x0c),
            )
        };
        let own = self
            .object_at_rest_mut(object)
            .map_or(-1, |(o, _)| i32::from(o.charges));
        let add = if projectile != target_definition {
            1
        } else if own != -1 {
            own
        } else if delta > 0 {
            base + ((i32::from(delta) * i32::from(rng.draw(draw_site::RECHARGE_AMOUNT))) >> 16)
        } else {
            base
        };
        let total = i32::from(self.projectiles[target].object.charges) + add;
        let charges = total.min(max);
        self.projectiles[target].object.charges = charges as i16;
        let left = total - charges;
        if self.combat(m).carried != held {
            let c = self.combat_mut(m);
            c.carried = held;
            c.special = -1;
            self.switch_monster_artifact(m, Some(target), rng)?;
        }
        self.combat_mut(m).byte_8d |= 0x80;
        if left == 0 || gameplay <= 0x70d {
            self.delete_object_at_rest(object);
            return Ok(result);
        }
        if let Some((o, _)) = self.object_at_rest_mut(object) {
            o.charges = left as i16;
        }
        let c = self.combat(m);
        let raw = &self.monster_definitions[self.monsters[m].definition].ai.raw;
        if be_i32(raw, 0) as u32 & MONS_HAS_INVENTORY != 0 && c.inventory.len < c.inventory_size {
            self.hold_object(object);
            self.combat_mut(m).inventory.push(object as i16);
            if let Some(p) = self
                .projectiles
                .iter_mut()
                .find(|p| p.object.index == object)
            {
                p.object.flags = p.object.flags & !OBJECT_CLEARED_WHEN_CARRIED | OBJECT_NO_SHAPE;
                p.object.no_shape = true;
            }
        }
        Ok(result)
    }

    pub(crate) fn attack_takes_carried(&mut self, m: usize, a: i16) -> Result<FourCC, Unmodelled> {
        let id = self.monsters[m].identifier;
        let Some(projectile) = self.carried_projectile(m) else {
            return Err(Unmodelled::new(
                draw_site::ATTACK_CARRIED_NOT_AT_REST,
                format!("monster {id}: the carried object isn't a projectile's at rest"),
            ));
        };
        let definition = self.monsters[m].definition;
        if let Some(attack) = self.monster_definitions[definition].ai.attack_mut(a as i8) {
            attack.projectile = Some(projectile);
        }
        Ok(projectile)
    }

    pub(crate) fn special_launched(
        &mut self,
        m: usize,
        pre_launch_anim_state: u8,
    ) -> Result<bool, Unmodelled> {
        let c = self.combat(m);
        if c.special == -1 || c.carried == -1 {
            return Ok(false);
        }
        let special_attack = self.monsters[m].anim_state == 0xbb;
        let changed = self.own_definition(m) != self.monsters[m].definition;
        let art = Artifact(&self.catalog.artifacts[c.special as usize].1).flags();
        let charge_on_interrupt = !special_attack
            && !changed
            && pre_launch_anim_state == 0xbb
            && self.formation_globals.gameplay_version > game_options::GAMEPLAY_1_8_3
            && art & 0x20_0000 != 0;
        if !(special_attack || changed || charge_on_interrupt) {
            return Ok(false);
        }
        let carried = i32::from(c.carried);
        let Some(at) = self
            .projectiles
            .iter()
            .position(|p| p.object.index == carried)
        else {
            return Err(Unmodelled::new(
                draw_site::SPECIAL_LAUNCHED_NOT_PROJECTILE,
                format!(
                    "monster {}: the special ability's object isn't a projectile's",
                    self.monsters[m].identifier
                ),
            ));
        };
        let mut charges = self.projectiles[at].object.charges;
        if charges > 0 {
            if !charge_on_interrupt && pre_launch_anim_state != 0xbb && art & 0x4000 != 0 {
                return Ok(false);
            }
            charges -= 1;
            self.projectiles[at].object.charges = charges;
            self.combat_mut(m).byte_8d |= 8;
        }
        Ok(charges == 0 && art & 2 != 0)
    }

    pub fn carried_launched(
        &mut self,
        m: usize,
        record: Option<i32>,
        rng: &mut EngineRng,
    ) -> Result<(), Unmodelled> {
        let need_hold = self.carried_launched_prepare(m, record)?;
        if need_hold {
            self.set_monster_holding_mode(m, rng, 0)?;
        }
        self.carried_launched_finish(m, rng)
    }

    pub(crate) fn carried_launched_prepare(
        &mut self,
        m: usize,
        record: Option<i32>,
    ) -> Result<bool, Unmodelled> {
        let id = self.monsters[m].identifier;
        let gameplay = self.formation_globals.gameplay_version;
        let carried = i32::from(self.combat(m).carried);
        let at = if carried != -1 {
            let Some(at) = self
                .projectiles
                .iter()
                .position(|p| p.object.index == carried)
            else {
                return Err(Unmodelled::new(
                    draw_site::CARRIED_LAUNCHED_NOT_AT_REST,
                    format!("monster {id}: the carried object isn't a projectile's at rest"),
                ));
            };
            if let Some(index) = record {
                let identifier = self.projectiles[at].object.identifier;
                let Some(definition) = self
                    .projectile_records
                    .iter()
                    .find(|p| p.index == index)
                    .map(|p| p.definition)
                else {
                    return Err(Unmodelled::new(
                        draw_site::CARRIED_LAUNCHED_NO_RECORD,
                        format!("monster {id}: new_projectile's record {index} isn't there"),
                    ));
                };
                let charges = self
                    .artifact_of(definition)?
                    .is_some_and(|(_, a)| a.flags() & 8 != 0)
                    .then_some(self.projectiles[at].object.charges);
                let new = self
                    .projectile_records
                    .iter_mut()
                    .find(|p| p.index == index)
                    .expect("found above");
                if let Some(shape) = new.shape.as_mut() {
                    shape.identifier = identifier;
                    if let Some(charges) = charges {
                        shape.charges = charges;
                    }
                }
            }
            Some(at)
        } else {
            None
        };
        let n = self.combat(m).inventory.len;
        if n != 0 {
            self.inventory_launched_prepare(m, carried)?;
        } else if let Some(at) = at {
            let deleted = self.projectiles.remove(at);
            self.free_objects.insert(deleted.object.index);
            let c = self.combat_mut(m);
            c.carried = -1;
            c.special = -1;
        }
        let c = self.combat(m);
        let need_hold = self.monsters[m].mode == 8
            && ((c.inventory.len != 0 && c.carried != -1)
                || (gameplay > game_options::GAMEPLAY_1_8_3
                    && c.carried == -1
                    && self.own_definition(m) != self.monsters[m].definition));
        Ok(need_hold)
    }

    fn inventory_launched_prepare(&mut self, m: usize, old: i32) -> Result<(), Unmodelled> {
        let id = self.monsters[m].identifier;
        let gameplay = self.formation_globals.gameplay_version;
        let n = self.combat(m).inventory.len;
        if gameplay > game_options::GAMEPLAY_1_3 && n > 0 {
            let c = self.combat(m);
            let carried = c.carried;
            let slots = c.inventory.slots;
            let len = (n as usize).min(9);
            if let Some(k) = slots[..len].iter().position(|&o| o == carried) {
                if carried == -1 {
                    return Err(Unmodelled::new(
                        draw_site::INVENTORY_LAUNCHED_EMPTY_SLOT,
                        format!(
                            "monster {id}: an empty inventory slot taken as the carried object"
                        ),
                    ));
                }
                let mut next = k;
                if gameplay > game_options::GAMEPLAY_1_5 {
                    let definition = |o: i16| {
                        self.projectiles
                            .iter()
                            .find(|p| p.object.index == i32::from(o))
                            .map(|p| p.definition)
                    };
                    let Some(own) = definition(carried) else {
                        return Err(Unmodelled::new(
                            draw_site::INVENTORY_LAUNCHED_CARRIED_NOT_AT_REST,
                            format!(
                                "monster {id}: the carried object isn't a projectile's at rest"
                            ),
                        ));
                    };
                    for (j, &o) in slots[..len].iter().enumerate() {
                        if j == k {
                            continue;
                        }
                        let Some(d) = definition(o) else {
                            return Err(Unmodelled::new(
                                draw_site::INVENTORY_LAUNCHED_OBJECT_NOT_AT_REST,
                                format!(
                                    "monster {id}: inventory object {o} isn't a projectile's at rest"
                                ),
                            ));
                        };
                        if d == own {
                            next = if j > k { j - 1 } else { j };
                            break;
                        }
                    }
                }
                let c = self.combat_mut(m);
                let inv = &mut c.inventory;
                if len - 1 > k {
                    inv.slots.copy_within(k + 1..len, k);
                } else {
                    inv.slots[k] = -1;
                }
                inv.len -= 1;
                let left = i32::from(inv.len);
                if left <= next as i32 {
                    next = (left - 1).max(0) as usize;
                }
                if left == 0 {
                    self.delete_launched(m, old)?;
                    let c = self.combat_mut(m);
                    if i32::from(c.carried) == old {
                        c.carried = -1;
                        c.special = -1;
                    }
                } else {
                    if gameplay > game_options::GAMEPLAY_1_8_3 {
                        self.delete_launched(m, old)?;
                    }
                    let c = self.combat_mut(m);
                    c.carried = c.inventory.slots[next];
                }
            }
        }
        Ok(())
    }

    pub(crate) fn carried_launched_finish(
        &mut self,
        m: usize,
        rng: &mut EngineRng,
    ) -> Result<(), Unmodelled> {
        let id = self.monsters[m].identifier;
        let gameplay = self.formation_globals.gameplay_version;
        if gameplay > game_options::GAMEPLAY_1_3 {
            let carried = i32::from(self.combat(m).carried);
            let p = if carried == -1 {
                None
            } else {
                let Some(p) = self
                    .projectiles
                    .iter()
                    .position(|p| p.object.index == carried)
                else {
                    return Err(Unmodelled::new(
                        draw_site::INVENTORY_LAUNCHED_NOT_AT_REST,
                        format!("monster {id}: the carried object isn't a projectile's at rest"),
                    ));
                };
                Some(p)
            };
            self.switch_monster_artifact(m, p, rng)?;
        }
        self.combat_mut(m).byte_8d |= 8;
        if self.monsters[m].anim_state == 0xbb {
            self.monsters[m].anim_state = 0xff;
        }
        Ok(())
    }

    fn delete_launched(&mut self, m: usize, old: i32) -> Result<(), Unmodelled> {
        let Some(at) = self.projectiles.iter().position(|p| p.object.index == old) else {
            return Err(Unmodelled::new(
                draw_site::DELETE_LAUNCHED_NOT_AT_REST,
                format!(
                    "monster {}: the launched object {old} isn't a projectile's at rest",
                    self.monsters[m].identifier
                ),
            ));
        };
        let deleted = self.projectiles.remove(at);
        self.free_objects.insert(deleted.object.index);
        Ok(())
    }

    pub(crate) fn unit_control_switch(
        &mut self,
        m: usize,
        tag: i32,
        rng: &mut EngineRng,
    ) -> Result<(), Unmodelled> {
        let c = self.combat(m);
        if c.inventory.len == 0 {
            return Ok(());
        }
        if tag == 0x6e75_6c6c {
            self.combat_mut(m).carried = -1;
            return self.switch_monster_artifact(m, None, rng);
        }
        let tag = FourCC::new(tag.to_be_bytes());
        let objects = c.inventory.objects().to_vec();
        for object in objects {
            let Some(p) = self
                .projectiles
                .iter()
                .position(|p| p.object.index == i32::from(object))
            else {
                return Err(Unmodelled::new(
                    draw_site::SWITCH_CARRIED_OBJECT_NOT_PROJECTILE,
                    format!(
                        "unit_control 'swit': monster {}: inventory object {object} isn't a \
                         projectile's at rest",
                        self.monsters[m].identifier
                    ),
                ));
            };
            if self.projectiles[p].object.kind == 4 && self.projectiles[p].definition == tag {
                self.combat_mut(m).carried = object;
                return self.switch_monster_artifact(m, Some(p), rng);
            }
        }
        Ok(())
    }

    pub fn delete_monster_carried_object_unit_control(
        &mut self,
        m: usize,
        k: usize,
    ) -> Result<(), Unmodelled> {
        let id = self.monsters[m].identifier;
        let c = self.combat(m);
        if c.carried != -1 && c.inventory.len > 0 {
            let len = (c.inventory.len as usize).min(9);
            let carried = c.carried;
            if let Some(k) = c.inventory.slots[..len].iter().position(|&o| o == carried) {
                let inv = &mut self.combat_mut(m).inventory;
                if len - 1 > k {
                    inv.slots.copy_within(k + 1..len, k);
                } else {
                    inv.slots[k] = -1;
                }
                inv.len -= 1;
            }
        }
        let c = self.combat(m);
        if c.carried != -1 {
            if c.special != -1 && self.formation_globals.gameplay_version <= 0x6ad {
                return Err(Unmodelled::new(
                    draw_site::REMOVE_CARRIED_OLD_GAMEPLAY,
                    format!(
                        "monster {id}: remo's switch_monster_artifact({k}) at gameplay <= 0x6ad"
                    ),
                ));
            }
            let carried = i32::from(c.carried);
            let Some(at) = self
                .projectiles
                .iter()
                .position(|p| p.object.index == carried)
            else {
                return Err(Unmodelled::new(
                    draw_site::REMOVE_CARRIED_NOT_AT_REST,
                    format!("monster {id}: the carried object isn't a projectile's at rest"),
                ));
            };
            let deleted = self.projectiles.remove(at);
            self.free_objects.insert(deleted.object.index);
            self.combat_mut(m).carried = -1;
            if self.combat(m).special != -1 {
                self.calculate_monster_speed(m)?;
            }
        }
        let c = self.combat_mut(m);
        c.byte_8d |= 8;
        c.special = -1;
        if self.monsters[m].anim_state == 0xbb {
            self.monsters[m].anim_state = 0xff;
        }
        Ok(())
    }

    pub(crate) fn tick_artifact_timer(
        &mut self,
        m: usize,
        count_down: bool,
        rng: &mut EngineRng,
    ) -> Result<(), Unmodelled> {
        let gameplay = self.formation_globals.gameplay_version;
        if gameplay <= game_options::GAMEPLAY_1_3 {
            return Ok(());
        }
        if count_down {
            let c = self.combat_mut(m);
            if c.artifact_timer != 0 {
                c.artifact_timer -= 1;
            }
        }
        let c = self.combat(m);
        if c.special == -1 || c.carried == -1 {
            return Ok(());
        }
        let timer = c.artifact_timer;
        if timer == 0 {
            let timed = usize::try_from(c.special)
                .ok()
                .and_then(|idx| self.catalog.artifacts.get(idx))
                .is_some_and(|(_, raw)| Artifact(raw).flags() & 0x80 != 0);
            if timed {
                self.delete_monster_carried_object_monsters(m, rng)?;
            }
        } else {
            let secs = (timer as u32 / 30) as i16;
            let carried = i32::from(c.carried);
            if let Some(held) = self
                .projectiles
                .iter_mut()
                .find(|p| p.object.index == carried)
            {
                let changed = held.charge_time != secs;
                held.charge_time = if secs == 0 {
                    i16::from(gameplay > game_options::GAMEPLAY_1_5_1)
                } else {
                    secs
                };
                if changed {
                    self.combat_mut(m).byte_8d |= 8;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn delete_monster_carried_object_monsters(
        &mut self,
        m: usize,
        rng: &mut EngineRng,
    ) -> Result<(), Unmodelled> {
        let gameplay = self.formation_globals.gameplay_version;
        let old_carried = self.combat(m).carried;
        if old_carried != -1 {
            let next_carried = {
                let c = self.combat_mut(m);
                let len = (c.inventory.len.max(0) as usize).min(9);
                if let Some(k) = c.inventory.slots[..len]
                    .iter()
                    .position(|&o| o == old_carried)
                {
                    if len - 1 > k {
                        c.inventory.slots.copy_within(k + 1..len, k);
                    } else {
                        c.inventory.slots[k] = -1;
                    }
                    c.inventory.len -= 1;
                    let left = c.inventory.len;
                    if left > 0 {
                        let next_slot = k.min((left - 1) as usize);
                        c.inventory.slots[next_slot]
                    } else if gameplay <= 0x63f {
                        -1
                    } else {
                        old_carried
                    }
                } else {
                    -1
                }
            };
            if next_carried != old_carried {
                let old = i32::from(old_carried);
                if let Some(at) = self.projectiles.iter().position(|p| p.object.index == old) {
                    let deleted = self.projectiles.remove(at);
                    self.free_objects.insert(deleted.object.index);
                }
                let c = self.combat_mut(m);
                c.carried = next_carried;
                c.special = -1;
            }
            if gameplay > game_options::GAMEPLAY_1_3 {
                let carried = self.combat(m).carried;
                let p = if carried == -1 {
                    None
                } else {
                    self.projectiles
                        .iter()
                        .position(|p| p.object.index == i32::from(carried))
                };
                self.switch_monster_artifact(m, p, rng)?;
            }
        }
        self.combat_mut(m).byte_8d |= 8;
        if self.monsters[m].anim_state == 0xbb {
            self.monsters[m].anim_state = 0xff;
        }
        Ok(())
    }

    fn untracked_catalog_projectiles(&self) -> Vec<FourCC> {
        if self.catalog.projectiles.len() <= self.catalog.projectile_order.len() {
            return Vec::new();
        }
        let mut extra: Vec<FourCC> = self
            .catalog
            .projectiles
            .keys()
            .copied()
            .filter(|t| {
                !self.catalog.projectile_order.contains(t)
                    && !self.extra_projectile_definitions.contains(t)
            })
            .collect();
        extra.sort_unstable_by_key(|t| t.0);
        extra
    }

    pub fn projectile_definition_index(&self, tag: FourCC) -> i16 {
        if let Some(i) = self.catalog.projectile_order.iter().position(|&t| t == tag) {
            return i16::try_from(i).unwrap_or(-1);
        }
        let base_len = self.catalog.projectile_order.len();
        if let Some(j) = self
            .extra_projectile_definitions
            .iter()
            .position(|&t| t == tag)
        {
            return i16::try_from(base_len + j).unwrap_or(-1);
        }
        let extra = self.untracked_catalog_projectiles();
        extra
            .binary_search_by_key(&tag.0, |t| t.0)
            .ok()
            .and_then(|k| {
                i16::try_from(base_len + self.extra_projectile_definitions.len() + k).ok()
            })
            .unwrap_or(-1)
    }

    pub fn projectile_definition_by_index(&self, index: i16) -> Option<FourCC> {
        let i = usize::try_from(index).ok()?;
        let base_len = self.catalog.projectile_order.len();
        if i < base_len {
            return Some(self.catalog.projectile_order[i]);
        }
        let extra_len = self.extra_projectile_definitions.len();
        if i < base_len + extra_len {
            return Some(self.extra_projectile_definitions[i - base_len]);
        }
        let extra = self.untracked_catalog_projectiles();
        extra.get(i - base_len - extra_len).copied()
    }

    pub(crate) fn switch_inventory_slot(
        &mut self,
        m: usize,
        target_proj: Option<FourCC>,
        slot: i16,
        rng: &mut EngineRng,
        time: i32,
    ) -> Result<(), Unmodelled> {
        if slot == -1 {
            if self.monsters[m].anim_state != 0xff && self.monsters[m].mode == 8 {
                self.set_monster_action_holding_for_attack(m, rng, time)?;
            }
            self.combat_mut(m).carried = -1;
            if self.combat(m).special != -1 {
                self.switch_monster_artifact(m, None, rng)?;
            }
            self.combat_mut(m).byte_8d |= 8;
            return Ok(());
        }
        let Some(target_proj) = target_proj else {
            return Ok(());
        };
        let c = self.combat(m);
        let len = c.inventory.len.clamp(0, 9) as usize;
        let slots = c.inventory.slots;
        let chosen = if slot >= 0
            && (slot as usize) < len
            && self.held_definition(slots[slot as usize]) == Some(target_proj)
        {
            Some(slot as usize)
        } else {
            slots[..len]
                .iter()
                .position(|&o| self.held_definition(o) == Some(target_proj))
        };
        if self.monsters[m].anim_state != 0xff && self.monsters[m].mode == 8 {
            self.set_monster_action_holding_for_attack(m, rng, time)?;
        }
        let next_obj = chosen.map_or(-1, |k| slots[k]);
        self.combat_mut(m).carried = next_obj;
        let held_pos = if next_obj == -1 {
            None
        } else {
            self.projectiles
                .iter()
                .position(|p| p.object.index == i32::from(next_obj))
        };
        self.switch_monster_artifact(m, held_pos, rng)?;
        self.combat_mut(m).byte_8d |= 8;
        Ok(())
    }

    pub(crate) fn drop_inventory_matching(
        &mut self,
        m: usize,
        target_proj: Option<FourCC>,
        slot: i16,
        rng: &mut EngineRng,
        time: i32,
    ) -> Result<(), Unmodelled> {
        let c = self.combat(m);
        let len = c.inventory.len.clamp(0, 9) as usize;
        if len == 0 {
            return Ok(());
        }
        let slots = c.inventory.slots;
        let chosen = if slot == -1 {
            if c.carried == -1 {
                return Ok(());
            }
            slots[..len].iter().position(|&o| o == c.carried)
        } else {
            let Some(target_proj) = target_proj else {
                return Ok(());
            };
            if slot >= 0
                && (slot as usize) < len
                && self.held_definition(slots[slot as usize]) == Some(target_proj)
            {
                Some(slot as usize)
            } else {
                slots[..len]
                    .iter()
                    .position(|&o| self.held_definition(o) == Some(target_proj))
            }
        };
        if let Some(k) = chosen {
            self.drop_inventory_slot(m, k, rng, time)?;
        }
        Ok(())
    }

    pub(crate) fn drop_inventory_slot(
        &mut self,
        m: usize,
        slot: usize,
        rng: &mut EngineRng,
        time: i32,
    ) -> Result<(), Unmodelled> {
        let len = self.combat(m).inventory.len.clamp(0, 9) as usize;
        if slot >= len {
            return Ok(());
        }
        let obj_idx = self.combat(m).inventory.slots[slot];
        let Some(p_pos) = self
            .projectiles
            .iter()
            .position(|p| p.object.index == i32::from(obj_idx))
        else {
            return Ok(());
        };
        let definition = self.projectiles[p_pos].definition;
        let obj_identifier = self.projectiles[p_pos].object.identifier;
        let obj_charges = self.projectiles[p_pos].object.charges;
        let arti_flags = self.artifact_flags(definition)?.unwrap_or(0);
        if arti_flags & 0x40 != 0 {
            return Ok(());
        }
        if self.monsters[m].anim_state != 0xff && self.monsters[m].mode == 8 {
            self.set_monster_action_holding_for_attack(m, rng, time)?;
        }
        let mon = &self.monsters[m];
        let desc = crate::projectile_groups::ProjectileDescriptor {
            definition,
            flags: 0,
            position: [mon.position.0, mon.position.1, mon.object.z],
            velocity: [0; 3],
            facing: mon.facing,
            elevation: 0,
            word_1c: 0,
            owner_monster: m as i16,
            parent: -1,
            owner_object: i32::from(obj_idx),
            target: -1,
            target_point: [0; 3],
        };
        let made = crate::projectile_groups::new_projectile(
            &mut crate::projectile_groups::EngineSpawn {
                world: self,
                rng,
                source: None,
                host: None,
            },
            &desc,
        )?;
        if let Some(record_idx) = made
            && let Some(rec) = self
                .projectile_records
                .iter_mut()
                .find(|p| p.index == record_idx)
            && let Some(shape) = rec.shape.as_mut()
        {
            shape.identifier = obj_identifier;
            if arti_flags & 8 != 0 {
                shape.charges = obj_charges;
            }
        }
        let was_carried = self.combat(m).carried == obj_idx;
        if was_carried {
            self.monsters[m].object.flags |= 4;
            self.combat_mut(m).carried = -1;
            self.switch_monster_artifact(m, None, rng)?;
            self.combat_mut(m).byte_8d |= 8;
        }
        if let Some(at) = self
            .projectiles
            .iter()
            .position(|p| p.object.index == i32::from(obj_idx))
        {
            let deleted = self.projectiles.remove(at);
            self.free_objects.insert(deleted.object.index);
        }
        {
            let inv = &mut self.combat_mut(m).inventory;
            let cur_len = inv.len.clamp(0, 9) as usize;
            inv.slots[slot] = -1;
            if cur_len > 0 && slot < cur_len - 1 {
                inv.slots.copy_within(slot + 1..cur_len, slot);
                inv.slots[cur_len - 1] = -1;
            }
            inv.len = cur_len.saturating_sub(1) as i8;
        }
        self.calculate_monster_speed(m)
    }

    pub fn execute_inventory_prev_command(
        &mut self,
        unit_ids: &[u16],
        player: i16,
        rng: &mut EngineRng,
        time: i32,
    ) -> Result<(), Unmodelled> {
        self.execute_inventory_cycle_command(unit_ids, false, player, rng, time)
    }

    pub fn execute_inventory_next_command(
        &mut self,
        unit_ids: &[u16],
        player: i16,
        rng: &mut EngineRng,
        time: i32,
    ) -> Result<(), Unmodelled> {
        self.execute_inventory_cycle_command(unit_ids, true, player, rng, time)
    }

    fn execute_inventory_cycle_command(
        &mut self,
        unit_ids: &[u16],
        forward: bool,
        player: i16,
        rng: &mut EngineRng,
        time: i32,
    ) -> Result<(), Unmodelled> {
        let max = if self.formation_globals.gameplay_version > game_options::GAMEPLAY_1_3 {
            0x7e
        } else {
            0x1e
        };
        let monsters: Vec<usize> = unit_ids
            .iter()
            .take(max)
            .filter_map(|&id| self.monster_index_by_identifier(id))
            .collect();
        let filtered = self.filter_command_monsters(&monsters, -1, player);
        for m in filtered {
            self.cycle_inventory_slot(m, forward, rng, time)?;
        }
        Ok(())
    }

    pub(crate) fn cycle_inventory_slot(
        &mut self,
        m: usize,
        forward: bool,
        rng: &mut EngineRng,
        time: i32,
    ) -> Result<(), Unmodelled> {
        let len = self.combat(m).inventory.len.clamp(0, 9) as usize;
        if len == 0 {
            return Ok(());
        }
        if self.monsters[m].anim_state != 0xff && self.monsters[m].mode == 8 {
            self.set_monster_action_holding_for_attack(m, rng, time)?;
        }
        let len = self.combat(m).inventory.len.clamp(0, 9) as usize;
        if len == 0 {
            return Ok(());
        }
        let slots = self.combat(m).inventory.slots;
        let carried = self.combat(m).carried;
        if carried == -1 {
            let next_obj = if forward { slots[0] } else { slots[len - 1] };
            self.combat_mut(m).carried = next_obj;
            let held_pos = if next_obj == -1 {
                None
            } else {
                self.projectiles
                    .iter()
                    .position(|p| p.object.index == i32::from(next_obj))
            };
            self.switch_monster_artifact(m, held_pos, rng)?;
            self.combat_mut(m).byte_8d |= 8;
            return Ok(());
        }
        let Some(cur_slot) = slots[..len].iter().position(|&o| o == carried) else {
            return Ok(());
        };
        let mut duplicate = [false; 9];
        for i in 0..len {
            if duplicate[i] {
                continue;
            }
            let Some(def_i) = self.held_definition(slots[i]) else {
                continue;
            };
            for j in (i + 1)..len {
                if self.held_definition(slots[j]) == Some(def_i) {
                    duplicate[j] = true;
                }
            }
        }
        let next_slot = if forward {
            ((cur_slot + 1)..len).find(|&k| !duplicate[k])
        } else {
            (0..cur_slot).rev().find(|&k| !duplicate[k])
        };
        if let Some(k) = next_slot {
            let next_obj = slots[k];
            self.combat_mut(m).carried = next_obj;
            let held_pos = if next_obj == -1 {
                None
            } else {
                self.projectiles
                    .iter()
                    .position(|p| p.object.index == i32::from(next_obj))
            };
            self.switch_monster_artifact(m, held_pos, rng)?;
            self.combat_mut(m).byte_8d |= 8;
        } else {
            self.combat_mut(m).carried = -1;
            if self.combat(m).special != -1 {
                self.switch_monster_artifact(m, None, rng)?;
            }
            self.combat_mut(m).byte_8d |= 8;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine_rng::{EngineObject, EngineProjectile, SiteCounts};
    use mandrake_math::BungieRng;

    fn make_arti(
        flags: u32,
        max_charges: i16,
        recharge_slots: [Option<FourCC>; 4],
        atk_flags_3c: u16,
    ) -> Vec<u8> {
        let mut raw = vec![0u8; 0xa8];
        raw[0..4].copy_from_slice(&flags.to_be_bytes());
        raw[4..8].copy_from_slice(&[0xff; 4]);
        raw[0x08..0x0a].copy_from_slice(&max_charges.to_be_bytes());
        raw[0x0a..0x0c].copy_from_slice(&max_charges.to_be_bytes());
        for (i, slot) in recharge_slots.into_iter().enumerate() {
            let off = 0x1c + i * 4;
            let bytes = slot.map_or([0xff; 4], |t| t.0);
            raw[off..off + 4].copy_from_slice(&bytes);
        }
        raw[0x90..0x92].copy_from_slice(&atk_flags_3c.to_be_bytes());
        raw
    }

    fn register_projectile(w: &mut EngineWorld, proj: FourCC, arti: Option<FourCC>) {
        let mut raw = vec![0u8; 0x100];
        let obje_tag = FourCC(*b"obj0");
        raw[0x04..0x08].copy_from_slice(b"coll");
        raw[0x08..0x0a].copy_from_slice(&(-1i16).to_be_bytes());
        raw[0x1c..0x20].copy_from_slice(&obje_tag.0);
        if let Some(a) = arti {
            raw[0x78..0x7c].copy_from_slice(&a.0);
        } else {
            raw[0x78..0x7c].copy_from_slice(&[0xff; 4]);
        }
        let def = mandrake_tag::projectile::ProjectileDefinition::from_bytes(proj, &raw)
            .expect("proj def");
        let obje = mandrake_tag::object::ObjectDefinition::from_bytes(obje_tag, &[0u8; 0x80])
            .expect("obje def");
        let flight =
            crate::projectiles::FlightDefinition::new(&def, Default::default(), Default::default());
        w.catalog.objects.entry(obje_tag).or_insert(obje);
        w.catalog.insert_projectile(proj, def);
        w.catalog.flights.insert(proj, std::sync::Arc::new(flight));
    }

    fn add_held_object(w: &mut EngineWorld, obj_idx: i32, proj: FourCC, charges: i16) {
        let mut obj = EngineObject::new(obj_idx, FourCC(*b"coll"));
        obj.kind = 4;
        obj.identifier = (obj_idx + 100) as i16;
        obj.charges = charges;
        w.projectiles.push(EngineProjectile {
            marker: 0,
            identifier: obj.identifier,
            definition: proj,
            first_draw: 0,
            object: obj,
            position: (0, 0),
            elevation: 0,
            facing: 0,
            charge_time: 0,
            cell_link: 0,
        });
    }

    fn setup_inventory_world() -> EngineWorld {
        let mut w = crate::collide::tests::world((10_000, 10_000), (20_000, 20_000));
        w.formation_globals.gameplay_version = 0x73c;
        w.players.players.push(crate::players::Player {
            flags: 0,
            field_09: 0,
            team: 0,
            field_0b: 0,
            id: 0,
        });
        w.players.teams.push(crate::players::Team {
            flags: 0,
            players: 1,
            player: 0,
        });
        w.monsters[0].owner = 0;
        w.monsters[0].team = 0;
        w.monster_definitions[0].flags |= MONS_HAS_INVENTORY;
        w.movers.resize_with(w.monsters.len(), || None);
        w.movers[0] = Some(Box::new(crate::collide::tests::mover(
            (10_000, 10_000),
            (0, 0),
        )));
        w.combat_mut(0).inventory_size = 9;
        w
    }

    #[test]
    fn inventory_command_switches_to_slot_and_none_and_exits_mode_8() {
        let mut w = setup_inventory_world();
        let p_a = FourCC(*b"prja");
        let p_b = FourCC(*b"prjb");
        let a_a = FourCC(*b"arta");
        let a_b = FourCC(*b"artb");
        w.catalog
            .artifacts
            .push((a_a, make_arti(0x0001, 5, [None; 4], 0)));
        w.catalog
            .artifacts
            .push((a_b, make_arti(0x0001, 3, [None; 4], 0)));
        register_projectile(&mut w, p_a, Some(a_a));
        register_projectile(&mut w, p_b, Some(a_b));
        add_held_object(&mut w, 50, p_a, 5);
        add_held_object(&mut w, 51, p_b, 3);
        let c = w.combat_mut(0);
        c.inventory.push(50);
        c.inventory.push(51);
        c.carried = 50;
        c.special = 0;
        w.monsters[0].mode = 8;
        w.monsters[0].anim_state = 0xbb;

        let id = w.monsters[0].identifier as u16;
        let idx_b = w.projectile_definition_index(p_b);
        let (mut rng, mut sites) = (BungieRng::new(1), SiteCounts::default());
        let mut r = EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        };

        w.execute_inventory_command(&[id], idx_b, 1, 0, &mut r, 0)
            .unwrap();
        assert_eq!(w.combat(0).carried, 51);
        assert_eq!(w.combat(0).special, 1);
        assert_eq!(w.monsters[0].mode, 6);
        assert_ne!(w.combat(0).byte_8d & 8, 0);

        w.combat_mut(0).byte_8d = 0;
        w.execute_inventory_command(&[id], -1, -1, 0, &mut r, 0)
            .unwrap();
        assert_eq!(w.combat(0).carried, -1);
        assert_eq!(w.combat(0).special, -1);
        assert_ne!(w.combat(0).byte_8d & 8, 0);

        w.execute_inventory_command(&[id], idx_b, 0, 0, &mut r, 0)
            .unwrap();
        assert_eq!(w.combat(0).carried, 51);
        assert_eq!(w.combat(0).special, 1);
    }

    #[test]
    fn inventory_drop_command_spawns_droppable_and_rejects_flag_40() {
        let mut w = setup_inventory_world();
        let p_drop = FourCC(*b"drop");
        let p_keep = FourCC(*b"keep");
        let a_drop = FourCC(*b"adrm");
        let a_keep = FourCC(*b"akep");
        w.catalog
            .artifacts
            .push((a_drop, make_arti(0x0009, 4, [None; 4], 0)));
        w.catalog
            .artifacts
            .push((a_keep, make_arti(0x0041, 4, [None; 4], 0)));
        register_projectile(&mut w, p_drop, Some(a_drop));
        register_projectile(&mut w, p_keep, Some(a_keep));
        add_held_object(&mut w, 60, p_drop, 4);
        add_held_object(&mut w, 61, p_keep, 4);
        let c = w.combat_mut(0);
        c.inventory.push(60);
        c.inventory.push(61);
        c.carried = 60;
        c.special = 0;

        let id = w.monsters[0].identifier as u16;
        let idx_keep = w.projectile_definition_index(p_keep);
        let idx_drop = w.projectile_definition_index(p_drop);
        let (mut rng, mut sites) = (BungieRng::new(2), SiteCounts::default());
        let mut r = EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        };

        w.execute_inventory_drop_command(&[id], idx_keep, 1, 0, &mut r, 0)
            .unwrap();
        assert_eq!(w.combat(0).inventory.objects(), &[60, 61]);
        assert!(w.projectile_records.is_empty());

        w.execute_inventory_drop_command(&[id], idx_drop, 0, 0, &mut r, 0)
            .unwrap();
        assert_eq!(w.combat(0).inventory.objects(), &[61]);
        assert_eq!(w.combat(0).carried, -1);
        assert_eq!(w.combat(0).special, -1);
        assert_eq!(w.projectile_records.len(), 1);
        let shape = w.projectile_records[0].shape.as_ref().unwrap();
        assert_eq!(shape.identifier, 160);
        assert_eq!(shape.charges, 4);
    }

    #[test]
    fn carried_launched_in_mode_8_with_inventory_transitions_to_holding() {
        let mut w = setup_inventory_world();
        let p_a = FourCC(*b"prja");
        let p_b = FourCC(*b"prjb");
        let a_a = FourCC(*b"arta");
        let a_b = FourCC(*b"artb");
        w.catalog
            .artifacts
            .push((a_a, make_arti(0x0003, 1, [None; 4], 0)));
        w.catalog
            .artifacts
            .push((a_b, make_arti(0x0003, 2, [None; 4], 0)));
        register_projectile(&mut w, p_a, Some(a_a));
        register_projectile(&mut w, p_b, Some(a_b));
        add_held_object(&mut w, 70, p_a, 0);
        add_held_object(&mut w, 71, p_b, 2);
        let c = w.combat_mut(0);
        c.inventory.push(70);
        c.inventory.push(71);
        c.carried = 70;
        c.special = 0;
        w.monsters[0].mode = 8;
        w.monsters[0].anim_state = 0xbb;

        let (mut rng, mut sites) = (BungieRng::new(3), SiteCounts::default());
        let mut r = EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        };
        w.carried_launched(0, None, &mut r).unwrap();
        assert_eq!(w.monsters[0].mode, 6);
        assert_eq!(w.combat(0).carried, 71);
        assert_eq!(w.combat(0).special, 1);
        assert_eq!(w.combat(0).inventory.objects(), &[71]);
        assert_eq!(w.monsters[0].anim_state, 0);
    }

    #[test]
    fn recharge_target_checks_all_four_slots() {
        let mut w = setup_inventory_world();
        let r0 = FourCC(*b"rch0");
        let r1 = FourCC(*b"rch1");
        let r2 = FourCC(*b"rch2");
        let r3 = FourCC(*b"rch3");
        let other = FourCC(*b"othr");
        let p_book = FourCC(*b"book");
        let a_book = FourCC(*b"abok");
        w.catalog.artifacts.push((
            a_book,
            make_arti(0x0002_0001, 5, [Some(r0), Some(r1), Some(r2), Some(r3)], 0),
        ));
        register_projectile(&mut w, p_book, Some(a_book));
        add_held_object(&mut w, 80, p_book, 2);
        let c = w.combat_mut(0);
        c.inventory.push(80);
        c.carried = 80;
        c.special = 0;

        for tag in [r0, r1, r2, r3] {
            assert_eq!(w.recharge_target(0, tag).unwrap(), Some(80), "{tag}");
        }
        assert_eq!(w.recharge_target(0, other).unwrap(), None);
    }

    #[test]
    fn special_launched_honors_flag_200000_above_1_8_3() {
        let mut w = setup_inventory_world();
        let p_heal = FourCC(*b"book");
        let a_heal = FourCC(*b"m&sh");
        w.catalog
            .artifacts
            .push((a_heal, make_arti(0x0020_000b, 1, [None; 4], 0)));
        register_projectile(&mut w, p_heal, Some(a_heal));
        add_held_object(&mut w, 90, p_heal, 1);
        let c = w.combat_mut(0);
        c.carried = 90;
        c.special = 0;
        w.monsters[0].anim_state = 0x1a;

        w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_3;
        assert!(!w.special_launched(0, 0xbb).unwrap());
        assert_eq!(w.projectiles[0].object.charges, 1);

        w.formation_globals.gameplay_version = 0x73c;
        assert!(w.special_launched(0, 0xbb).unwrap());
        assert_eq!(w.projectiles[0].object.charges, 0);
        assert_ne!(w.combat(0).byte_8d & 8, 0);
    }

    #[test]
    fn command_flags_resolves_artifact_attack_in_mode_8() {
        let mut w = setup_inventory_world();
        let p_book = FourCC(*b"book");
        let a_book = FourCC(*b"abok");
        w.catalog
            .artifacts
            .push((a_book, make_arti(0x0001, 5, [None; 4], 0x0004)));
        register_projectile(&mut w, p_book, Some(a_book));
        add_held_object(&mut w, 95, p_book, 5);
        let c = w.combat_mut(0);
        c.carried = 95;
        c.special = 0;
        w.monsters[0].mode = 8;
        w.monsters[0].anim_state = 0xbb;

        w.command_flags(&[0], false, false, false).unwrap();
        assert_eq!(w.monsters[0].mode, 6);
    }

    #[test]
    fn timed_definition_artifact_counts_down_and_expires_to_own_definition() {
        let mut w = setup_inventory_world();
        w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;
        let own_def = w.monster_definitions[0].clone();
        let mut alt_def = own_def.clone();
        alt_def.tag = FourCC(*b"altm");
        w.monster_definitions.push(alt_def);

        let p_morph = FourCC(*b"mrph");
        let a_morph = FourCC(*b"amrp");
        let mut raw = make_arti(0x0084, 1, [None; 4], 0);
        raw[0x32..0x34].copy_from_slice(&2i16.to_be_bytes());
        raw[0x98..0x9c].copy_from_slice(b"altm");
        w.catalog.artifacts.push((a_morph, raw));
        register_projectile(&mut w, p_morph, Some(a_morph));
        add_held_object(&mut w, 100, p_morph, 1);

        let c = w.combat_mut(0);
        c.inventory.push(100);
        c.carried = 100;
        let (mut rng, mut sites) = (BungieRng::new(7), SiteCounts::default());
        let mut r = EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        };

        w.switch_monster_artifact(0, Some(0), &mut r).unwrap();
        assert_eq!(w.monsters[0].definition, 1);
        assert_eq!(w.combat(0).artifact_timer, 60);
        assert_eq!(w.projectiles[0].charge_time, 2);

        w.combat_mut(0).byte_8d = 0;
        w.tick_artifact_timer(0, true, &mut r).unwrap();
        assert_eq!(w.combat(0).artifact_timer, 59);
        assert_eq!(w.projectiles[0].charge_time, 1);
        assert_ne!(w.combat(0).byte_8d & 8, 0);

        w.combat_mut(0).artifact_timer = 15;
        w.tick_artifact_timer(0, false, &mut r).unwrap();
        assert_eq!(w.combat(0).artifact_timer, 15);
        assert_eq!(w.projectiles[0].charge_time, 1);

        w.combat_mut(0).artifact_timer = 1;
        w.tick_artifact_timer(0, true, &mut r).unwrap();
        assert_eq!(w.combat(0).inventory.len, 0);
        assert_eq!(w.combat(0).carried, 100);
        assert_eq!(w.combat(0).artifact_timer, 30);

        w.combat_mut(0).artifact_timer = 1;
        w.tick_artifact_timer(0, true, &mut r).unwrap();
        assert_eq!(w.combat(0).carried, -1);
        assert_eq!(w.combat(0).special, -1);
        assert_eq!(w.monsters[0].definition, 0);
        assert!(w.projectiles.is_empty());
    }

    #[test]
    fn projectile_definition_indices_follow_load_order_and_ignore_live_spawn_despawn() {
        let mut w = setup_inventory_world();
        let p_z = FourCC(*b"prjz");
        let p_a = FourCC(*b"prja");
        let p_m = FourCC(*b"prjm");
        let p_live = FourCC(*b"live");
        let p_dyn = FourCC(*b"dyn0");

        register_projectile(&mut w, p_z, None);
        register_projectile(&mut w, p_a, None);
        register_projectile(&mut w, p_m, None);

        assert_eq!(w.projectile_definition_index(p_z), 0);
        assert_eq!(w.projectile_definition_index(p_a), 1);
        assert_eq!(w.projectile_definition_index(p_m), 2);
        assert_eq!(w.projectile_definition_by_index(0), Some(p_z));
        assert_eq!(w.projectile_definition_by_index(1), Some(p_a));
        assert_eq!(w.projectile_definition_by_index(2), Some(p_m));

        add_held_object(&mut w, 120, p_live, 1);
        assert_eq!(w.projectile_definition_index(p_z), 0);
        assert_eq!(w.projectile_definition_index(p_a), 1);
        assert_eq!(w.projectile_definition_index(p_m), 2);
        assert_eq!(w.projectile_definition_index(p_live), -1);

        w.projectiles.clear();
        assert_eq!(w.projectile_definition_index(p_z), 0);
        assert_eq!(w.projectile_definition_index(p_a), 1);
        assert_eq!(w.projectile_definition_index(p_m), 2);

        let dyn_idx = w.register_projectile_definition(p_dyn);
        assert_eq!(dyn_idx, 3);
        assert_eq!(w.projectile_definition_by_index(3), Some(p_dyn));
        assert_eq!(w.projectile_definition_index(p_z), 0);
        assert_eq!(w.projectile_definition_index(p_a), 1);
        assert_eq!(w.projectile_definition_index(p_m), 2);
    }

    #[test]
    fn chained_unit_override_morph_preserves_original_collection_core_and_permutation() {
        let mut w = setup_inventory_world();
        w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;

        let orig_coll = FourCC(*b"orig");
        let orig_core = FourCC(*b"cor0");
        let coll_a = FourCC(*b"cola");
        let core_a = FourCC(*b"cora");
        let unit_a = FourCC(*b"unia");
        let coll_b = FourCC(*b"colb");
        let core_b = FourCC(*b"corb");
        let unit_b = FourCC(*b"unib");

        let seqs = w.collections[&w.monsters[0].object.collection].clone();
        w.collections.insert(orig_coll, seqs.clone());
        w.collections.insert(coll_a, seqs.clone());
        w.collections.insert(coll_b, seqs);

        w.monsters[0].object.collection = orig_coll;
        w.monsters[0].object.core = Some(orig_core);
        w.monsters[0].object.permutation = 3;

        let base_def = w.monster_definitions[0].clone();
        let mut def_a = base_def.clone();
        def_a.tag = FourCC(*b"mnsa");
        def_a.ai.raw[4..8].copy_from_slice(&coll_a.0);
        let mut def_b = base_def.clone();
        def_b.tag = FourCC(*b"mnsb");
        def_b.ai.raw[4..8].copy_from_slice(&coll_b.0);
        w.monster_definitions.push(def_a);
        w.monster_definitions.push(def_b);

        w.artifact_units.insert(
            unit_a,
            crate::engine_rng::ArtifactUnitInfo {
                mons: FourCC(*b"mnsa"),
                core: core_a,
                collection: coll_a,
            },
        );
        w.artifact_units.insert(
            unit_b,
            crate::engine_rng::ArtifactUnitInfo {
                mons: FourCC(*b"mnsb"),
                core: core_b,
                collection: coll_b,
            },
        );
        w.unit_rows.insert(
            (u32::from_be_bytes(unit_a.0), 0),
            crate::engine_rng::UnitRow {
                owner: 0,
                custom_core: false,
            },
        );
        w.unit_rows.insert(
            (u32::from_be_bytes(unit_b.0), 0),
            crate::engine_rng::UnitRow {
                owner: 0,
                custom_core: false,
            },
        );

        let mut arti_a = make_arti(0x0008_0084, 1, [None; 4], 0);
        arti_a[0x98..0x9c].copy_from_slice(&unit_a.0);
        let mut arti_b = make_arti(0x0008_0084, 1, [None; 4], 0);
        arti_b[0x98..0x9c].copy_from_slice(&unit_b.0);
        w.catalog.artifacts.push((FourCC(*b"arta"), arti_a));
        w.catalog.artifacts.push((FourCC(*b"artb"), arti_b));

        let (mut rng, mut sites) = (BungieRng::new(11), SiteCounts::default());
        let mut r = EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        };

        w.combat_mut(0).special = 0;
        w.change_monster_definition(0, 1, &mut r).unwrap();
        assert_eq!(w.monsters[0].object.collection, coll_a);
        assert_eq!(w.monsters[0].object.core, Some(core_a));
        assert_eq!(w.monsters[0].object.permutation, 0);

        w.combat_mut(0).special = 1;
        w.change_monster_definition(0, 2, &mut r).unwrap();
        assert_eq!(w.monsters[0].object.collection, coll_b);
        assert_eq!(w.monsters[0].object.core, Some(core_b));
        assert_eq!(w.monsters[0].object.permutation, 0);
        let saved = w.morphed_units.get(&0).expect("morphed state");
        assert_eq!(saved.original_collection, orig_coll);
        assert_eq!(saved.original_core, Some(orig_core));
        assert_eq!(saved.original_permutation, 3);

        w.combat_mut(0).special = -1;
        w.change_monster_definition(0, 0, &mut r).unwrap();
        assert_eq!(w.monsters[0].object.collection, orig_coll);
        assert_eq!(w.monsters[0].object.core, Some(orig_core));
        assert_eq!(w.monsters[0].object.permutation, 3);
        assert!(!w.morphed_units.contains_key(&0));
    }

    #[test]
    fn clone_for_checkpoint_skips_immutable_tables_and_shares_cells_cow() {
        let mut w = setup_inventory_world();
        register_projectile(&mut w, FourCC(*b"prja"), None);
        w.key_points.insert(FourCC(*b"col0"), vec![vec![[1, 2, 3]]]);

        let cp = w.clone_for_checkpoint();
        assert!(cp.catalog.projectiles.is_empty());
        assert!(cp.collections.is_empty());
        assert!(cp.key_points.is_empty());
        assert!(w.cells.ptr_eq(&cp.cells));
        assert!(w.heights.ptr_eq(&cp.heights));

        w.cells.flags[0] ^= 0x100;
        assert!(!w.cells.ptr_eq(&cp.cells));
        assert_ne!(w.cells.flags[0], cp.cells.flags[0]);
        assert!(w.heights.ptr_eq(&cp.heights));

        w.heights[0].0 = w.heights[0].0.wrapping_add(17);
        assert!(!w.heights.ptr_eq(&cp.heights));
        assert_ne!(w.heights[0].0, cp.heights[0].0);
    }

    fn push_alt_monster_definition(w: &mut EngineWorld, tag: FourCC, speed: i16) -> usize {
        let mut alt_def = w.monster_definitions[0].clone();
        alt_def.tag = tag;
        alt_def.speed = speed;
        alt_def.ai.raw[0x56..0x58].copy_from_slice(&speed.to_be_bytes());
        let idx = w.monster_definitions.len();
        w.monster_definitions.push(alt_def);
        idx
    }

    #[test]
    fn change_definition_succeeds_on_recycled_slot_without_mover_in_mode_1() {
        let mut w = setup_inventory_world();
        w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;
        let alt_idx = push_alt_monster_definition(&mut w, FourCC(*b"altm"), 25);
        w.monsters[0].mode = 1;
        w.movers[0] = None;
        assert!(!w.movers.is_empty());

        let (mut rng, mut sites) = (BungieRng::new(13), SiteCounts::default());
        let mut r = EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        };
        w.change_monster_definition(0, alt_idx, &mut r).unwrap();
        assert_eq!(w.monsters[0].definition, alt_idx);
        assert_eq!(w.monsters[0].speed, 25);
        assert!(w.movers[0].is_none());
    }

    #[test]
    fn change_definition_succeeds_without_mover_in_modes_11_to_14_above_1_5_1() {
        let (mut rng, mut sites) = (BungieRng::new(14), SiteCounts::default());
        let mut r = EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        };
        for mode in 11..=14u8 {
            let mut w = setup_inventory_world();
            w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;
            let alt_idx = push_alt_monster_definition(&mut w, FourCC(*b"altm"), 25);
            w.monsters[0].mode = mode;
            w.movers[0] = None;

            w.change_monster_definition(0, alt_idx, &mut r).unwrap();
            assert_eq!(w.monsters[0].definition, alt_idx, "mode {mode}");
            assert!(w.movers[0].is_none(), "mode {mode}");
        }
    }

    #[test]
    fn change_definition_rejects_missing_mover_in_active_mode() {
        let mut w = setup_inventory_world();
        w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;
        let alt_idx = push_alt_monster_definition(&mut w, FourCC(*b"altm"), 25);
        w.monsters[0].mode = 4;
        w.movers[0] = None;

        let (mut rng, mut sites) = (BungieRng::new(15), SiteCounts::default());
        let mut r = EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        };
        let err = w.change_monster_definition(0, alt_idx, &mut r).unwrap_err();
        assert_eq!(err.site, draw_site::CHANGE_DEFINITION_NO_MOVER);
    }

    #[test]
    fn change_definition_restores_mover_on_collection_error() {
        let mut w = setup_inventory_world();
        w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;
        let alt_idx = push_alt_monster_definition(&mut w, FourCC(*b"altm"), 25);
        w.monsters[0].object.collection = FourCC(*b"miss");
        assert!(w.movers[0].is_some());

        let (mut rng, mut sites) = (BungieRng::new(16), SiteCounts::default());
        let mut r = EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        };
        let err = w.change_monster_definition(0, alt_idx, &mut r).unwrap_err();
        assert_eq!(err.site, draw_site::CHANGE_DEFINITION_COLLECTION);
        assert!(w.movers[0].is_some());
    }

    #[test]
    fn update_monsters_artifact_timer_expiry_updates_inflight_mover_in_walking_mode() {
        let mut w = setup_inventory_world();
        w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;
        w.monsters[1].identifier = 0;
        let own_tag = w.monster_definitions[0].tag;
        let own_speed = w.monster_definitions[0].speed;
        let alt_tag = FourCC(*b"altm");
        let alt_idx = push_alt_monster_definition(&mut w, alt_tag, 25);

        let p_morph = FourCC(*b"mrph");
        let a_morph = FourCC(*b"amrp");
        let mut raw = make_arti(0x0084, 1, [None; 4], 0);
        raw[0x32..0x34].copy_from_slice(&1i16.to_be_bytes());
        raw[0x98..0x9c].copy_from_slice(&alt_tag.0);
        w.catalog.artifacts.push((a_morph, raw));
        register_projectile(&mut w, p_morph, Some(a_morph));
        add_held_object(&mut w, 100, p_morph, 1);

        let c = w.combat_mut(0);
        c.carried = 100;
        let (mut rng, mut sites) = (BungieRng::new(17), SiteCounts::default());
        let mut r = EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        };

        w.switch_monster_artifact(0, Some(0), &mut r).unwrap();
        assert_eq!(w.monsters[0].definition, alt_idx);
        assert_eq!(w.movers[0].as_ref().unwrap().definition.tag, alt_tag);
        assert_eq!(w.movers[0].as_ref().unwrap().speed, 25);

        w.monsters[0].mode = 4;
        w.monsters[0].flags = 0;
        w.combat_mut(0).artifact_timer = 1;
        let mut host = crate::engine_attack::NoHost;
        w.update_monsters(&mut r, None, 0, &mut host).unwrap();

        assert_eq!(w.monsters[0].definition, 0);
        let mv = w.movers[0].as_ref().expect("mover returned to world");
        assert_eq!(mv.definition.tag, own_tag);
        assert_eq!(mv.speed, own_speed);
    }

    #[test]
    fn pick_up_handler_updates_inflight_mover_on_definition_change() {
        let mut w = setup_inventory_world();
        w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;
        let alt_tag = FourCC(*b"altm");
        let alt_idx = push_alt_monster_definition(&mut w, alt_tag, 25);

        let p_morph = FourCC(*b"mrph");
        let a_morph = FourCC(*b"amrp");
        let mut raw = make_arti(0x2004, 1, [None; 4], 0);
        raw[0x98..0x9c].copy_from_slice(&alt_tag.0);
        w.catalog.artifacts.push((a_morph, raw));
        register_projectile(&mut w, p_morph, Some(a_morph));
        add_held_object(&mut w, 105, p_morph, -1);
        w.projectiles[0].position = (10_000, 10_000);
        w.projectiles[0].facing = 0x1234;
        w.projectiles[0].object.flags = 0;

        w.monsters[0].mode = 10;
        w.monsters[0].object.anim_flags = 2;
        w.combat_mut(0).pick_up = (105, w.projectiles[0].identifier);

        let mut mv = w.movers[0].take().unwrap();
        mv.mode = crate::engine_move::MoveMode::PickingUp;

        let (mut rng, mut sites) = (BungieRng::new(18), SiteCounts::default());
        let mut r = EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        };
        let mut actions = None;
        let mut host = crate::engine_attack::NoHost;
        let mut hooks = crate::engine_rng::WorldHooks {
            world: &mut w,
            actions: &mut actions,
            rng: &mut r,
            monster: 0,
            time: 0,
            host: &mut host,
        };
        hooks.pick_up_handler(&mut mv).unwrap();

        assert_eq!(w.monsters[0].definition, alt_idx);
        assert_eq!(mv.definition.tag, alt_tag);
        assert_eq!(mv.speed, 25);
        assert_eq!(mv.facing, 0x1234);
        assert!(w.movers[0].is_none());
    }

    #[test]
    fn carried_launched_finish_via_with_mover_in_world_updates_inflight_mover_in_holding_mode() {
        let mut w = setup_inventory_world();
        w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;
        let own_tag = w.monster_definitions[0].tag;
        let own_speed = w.monster_definitions[0].speed;
        let alt_tag = FourCC(*b"altm");
        let alt_idx = push_alt_monster_definition(&mut w, alt_tag, 25);

        let p_morph = FourCC(*b"mrph");
        let a_morph = FourCC(*b"amrp");
        let mut raw = make_arti(0x0007, 1, [None; 4], 0);
        raw[0x98..0x9c].copy_from_slice(&alt_tag.0);
        w.catalog.artifacts.push((a_morph, raw));
        register_projectile(&mut w, p_morph, Some(a_morph));
        add_held_object(&mut w, 110, p_morph, 1);

        let c = w.combat_mut(0);
        c.inventory.push(110);
        c.carried = 110;
        let (mut rng, mut sites) = (BungieRng::new(19), SiteCounts::default());
        let mut r = EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        };
        w.switch_monster_artifact(0, Some(0), &mut r).unwrap();
        assert_eq!(w.monsters[0].definition, alt_idx);

        w.projectiles[0].object.charges = 0;
        w.monsters[0].mode = 6;
        w.carried_launched_prepare(0, None).unwrap();

        let mut mv = w.movers[0].take().unwrap();
        mv.mode = crate::engine_move::MoveMode::Holding;

        let mut actions = None;
        let mut host = crate::engine_attack::NoHost;
        let mut hooks = crate::engine_rng::WorldHooks {
            world: &mut w,
            actions: &mut actions,
            rng: &mut r,
            monster: 0,
            time: 0,
            host: &mut host,
        };
        hooks
            .with_mover_in_world(&mut mv, |world, rng| world.carried_launched_finish(0, rng))
            .unwrap();

        assert_eq!(w.monsters[0].definition, 0);
        assert_eq!(mv.definition.tag, own_tag);
        assert_eq!(mv.speed, own_speed);
        assert!(w.movers[0].is_none());
    }

    #[test]
    fn with_mover_in_world_does_not_clobber_mover_when_creation_seq_changes() {
        let mut w = setup_inventory_world();
        let mut mv = w.movers[0].take().unwrap();
        mv.x = 12_345;

        let (mut rng, mut sites) = (BungieRng::new(20), SiteCounts::default());
        let mut r = EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        };
        let mut actions = None;
        let mut host = crate::engine_attack::NoHost;
        let mut hooks = crate::engine_rng::WorldHooks {
            world: &mut w,
            actions: &mut actions,
            rng: &mut r,
            monster: 0,
            time: 0,
            host: &mut host,
        };
        hooks.with_mover_in_world(&mut mv, |world, _| {
            world.movers[0].as_mut().unwrap().x = 99_999;
            world.bump_monster_creation_seq(0);
        });

        assert_eq!(mv.x, 12_345);
        assert_eq!(w.movers[0].as_ref().unwrap().x, 99_999);
    }

    #[test]
    fn switch_monster_artifact_flag_4_without_becomes_tag_uses_raw_index() {
        let mut w = setup_inventory_world();
        w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;
        let alt_tag = FourCC(*b"altm");
        let alt_idx = push_alt_monster_definition(&mut w, alt_tag, 25);

        let p_relic = FourCC(*b"prlc");
        let a_relic = FourCC(*b"arlc");
        let mut raw = make_arti(0x05e5, 1, [None; 4], 0);
        raw[0x30..0x32].copy_from_slice(&(alt_idx as i16).to_be_bytes());
        raw[0x32..0x34].copy_from_slice(&190i16.to_be_bytes());
        raw[0x98..0x9c].copy_from_slice(&[0xff; 4]);
        w.catalog.artifacts.push((a_relic, raw));
        register_projectile(&mut w, p_relic, Some(a_relic));
        add_held_object(&mut w, 120, p_relic, 1);

        w.combat_mut(0).carried = 120;
        let (mut rng, mut sites) = (BungieRng::new(21), SiteCounts::default());
        let mut r = EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        };

        w.switch_monster_artifact(0, Some(0), &mut r).unwrap();
        assert_eq!(w.monsters[0].definition, alt_idx);
        assert_eq!(w.combat(0).artifact_timer, 190 * 30);

        let a_oob = FourCC(*b"aoob");
        let p_oob = FourCC(*b"poob");
        let mut oob_raw = make_arti(0x05e5, 1, [None; 4], 0);
        oob_raw[0x30..0x32].copy_from_slice(&99i16.to_be_bytes());
        oob_raw[0x98..0x9c].copy_from_slice(&[0xff; 4]);
        w.catalog.artifacts.push((a_oob, oob_raw));
        register_projectile(&mut w, p_oob, Some(a_oob));
        add_held_object(&mut w, 121, p_oob, 1);
        w.combat_mut(0).carried = 121;
        let err = w
            .switch_monster_artifact(0, Some(1), &mut r)
            .expect_err("out-of-range raw +0x30 should halt");
        assert_eq!(err.site, draw_site::SWITCH_ARTIFACT_WITHOUT_UNIT);
    }

    #[test]
    fn switch_monster_artifact_flag_4_unloaded_becomes_tag_clears_flag_4() {
        let mut w = setup_inventory_world();
        w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;
        let alt_tag = FourCC(*b"altm");
        let alt_idx = push_alt_monster_definition(&mut w, alt_tag, 25);

        let p_miss = FourCC(*b"pmis");
        let a_miss = FourCC(*b"amis");
        let mut raw = make_arti(0x0084, 1, [None; 4], 0);
        raw[0x30..0x32].copy_from_slice(&(alt_idx as i16).to_be_bytes());
        raw[0x32..0x34].copy_from_slice(&10i16.to_be_bytes());
        raw[0x98..0x9c].copy_from_slice(b"miss");
        w.catalog.artifacts.push((a_miss, raw));
        register_projectile(&mut w, p_miss, Some(a_miss));
        add_held_object(&mut w, 122, p_miss, 1);
        w.combat_mut(0).carried = 122;

        let (mut rng, mut sites) = (BungieRng::new(22), SiteCounts::default());
        let mut r = EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        };

        w.switch_monster_artifact(0, Some(0), &mut r).unwrap();
        assert_eq!(w.monsters[0].definition, 0);
        assert_eq!(w.combat(0).artifact_timer, 0);

        let p_unit_fb = FourCC(*b"pufb");
        let a_unit_fb = FourCC(*b"aufb");
        let mut fb_raw = make_arti(0x0008_0004, 1, [None; 4], 0);
        fb_raw[0x98..0x9c].copy_from_slice(&alt_tag.0);
        w.catalog.artifacts.push((a_unit_fb, fb_raw));
        register_projectile(&mut w, p_unit_fb, Some(a_unit_fb));
        add_held_object(&mut w, 123, p_unit_fb, 1);
        w.combat_mut(0).carried = 123;

        w.switch_monster_artifact(0, Some(1), &mut r).unwrap();
        assert_eq!(w.monsters[0].definition, alt_idx);
    }

    #[test]
    fn calculate_monster_speed_flag_1004_handles_missing_and_unloaded_becomes() {
        let mut w = setup_inventory_world();
        w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;
        let orig_speed = w.monsters[0].speed;
        let slow_speed = orig_speed.saturating_sub(20).max(1);
        let alt_tag = FourCC(*b"slow");
        let alt_idx = push_alt_monster_definition(&mut w, alt_tag, slow_speed);

        let p_skip = FourCC(*b"pskp");
        let a_skip = FourCC(*b"askp");
        let mut skip_raw = make_arti(0x1004, 1, [None; 4], 0);
        skip_raw[0x30..0x32].copy_from_slice(&(-1i16).to_be_bytes());
        skip_raw[0x98..0x9c].copy_from_slice(&[0xff; 4]);
        w.catalog.artifacts.push((a_skip, skip_raw));
        register_projectile(&mut w, p_skip, Some(a_skip));
        add_held_object(&mut w, 130, p_skip, 1);

        let p_unloaded = FourCC(*b"punl");
        let a_unloaded = FourCC(*b"aunl");
        let mut unl_raw = make_arti(0x0008_1004, 1, [None; 4], 0);
        unl_raw[0x98..0x9c].copy_from_slice(b"miss");
        w.catalog.artifacts.push((a_unloaded, unl_raw));
        register_projectile(&mut w, p_unloaded, Some(a_unloaded));
        add_held_object(&mut w, 131, p_unloaded, 1);

        w.combat_mut(0).inventory.push(130);
        w.combat_mut(0).inventory.push(131);
        w.calculate_monster_speed(0).unwrap();
        assert_eq!(w.monsters[0].speed, orig_speed);

        let p_raw = FourCC(*b"praw");
        let a_raw = FourCC(*b"araw");
        let mut raw_idx = make_arti(0x1004, 1, [None; 4], 0);
        raw_idx[0x30..0x32].copy_from_slice(&(alt_idx as i16).to_be_bytes());
        raw_idx[0x98..0x9c].copy_from_slice(&[0xff; 4]);
        w.catalog.artifacts.push((a_raw, raw_idx));
        register_projectile(&mut w, p_raw, Some(a_raw));
        add_held_object(&mut w, 132, p_raw, 1);

        w.combat_mut(0).inventory.push(132);
        w.calculate_monster_speed(0).unwrap();
        assert_eq!(w.monsters[0].speed, slow_speed);
        assert_eq!(w.movers[0].as_ref().unwrap().speed, slow_speed);

        let p_oob = FourCC(*b"poob");
        let a_oob = FourCC(*b"aoob");
        let mut oob_raw = make_arti(0x1004, 1, [None; 4], 0);
        oob_raw[0x30..0x32].copy_from_slice(&99i16.to_be_bytes());
        oob_raw[0x98..0x9c].copy_from_slice(&[0xff; 4]);
        w.catalog.artifacts.push((a_oob, oob_raw));
        register_projectile(&mut w, p_oob, Some(a_oob));
        add_held_object(&mut w, 133, p_oob, 1);

        w.combat_mut(0).inventory.push(133);
        let err = w
            .calculate_monster_speed(0)
            .expect_err("out-of-range raw +0x30 should halt");
        assert_eq!(err.site, draw_site::SPEED_ARTIFACT_WITHOUT_UNIT);
    }

    #[test]
    fn give_object_at_ignores_ball_object() {
        let mut w = setup_inventory_world();
        let mut ball = crate::engine_rng::EngineObject::new(140, FourCC::new(*b"ball"));
        ball.identifier = 19;
        ball.kind = crate::flags::OBJECT_KIND_FLAG;
        ball.flags = 0x10_0000;
        w.scenery.push(crate::engine_rng::EngineScenery {
            marker: 0,
            identifier: 19,
            first_draw: 0,
            object: ball,
            position: (0, 0),
            facing: 0,
            projectile: None,
            scenery_flags: 0,
            deleted: false,
            cell_link: 1,
        });

        assert_eq!(w.monster_could_pick_up_object(0, 140, 19).unwrap(), 3);

        let (mut rng, mut sites) = (BungieRng::new(1), SiteCounts::default());
        let mut r = EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        };
        assert_eq!(w.give_object_at(0, 140, 19, &mut r).unwrap(), 0);
        assert_eq!(w.combat(0).carried, -1);
        assert!(w.combat(0).inventory.is_empty());
        assert!(!w.scenery[0].deleted);
    }

    #[test]
    fn change_monster_definition_flushes_pending_orders_before_entering_idle() {
        let mut w = setup_inventory_world();
        w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;
        let alt_idx = push_alt_monster_definition(&mut w, FourCC(*b"altm"), 30);
        w.monsters[0].mode = 1;
        w.pending_orders.push(crate::map_actions::MovementOrder {
            monster: 0,
            waypoints: vec![(10_000, 10_000)],
            flags: 0,
            facing: 0x1000,
            action: -2,
        });

        let (mut rng, mut sites) = (BungieRng::new(7), SiteCounts::default());
        let mut r = EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        };
        w.change_monster_definition(0, alt_idx, &mut r).unwrap();

        assert!(w.pending_orders.is_empty());
        assert!(w.movers[0].as_ref().unwrap().waypoints.is_empty());
        assert_eq!(w.monsters[0].flags & 0x22, 0);
    }
}
