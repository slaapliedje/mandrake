use super::*;

const INVISIBLE_SUBJECTS: usize = 0x20;
const INVISIBLE_WAYPOINTS: usize = 0x10;
const MEDIA_RADIUS: i32 = 0x1000;
const LAND_RADIUS: i32 = 0x800;
const DEFAULT_SPREAD: i32 = 0x600;
const CHANCE_UP: i16 = 0x15;
const CHANCE_DOWN: i16 = 0xa;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvisibleEntry {
    pub monster: i16,
    pub identifier: i16,
    pub state: i16,
    pub timer: i8,
    pub repeats: i8,
    pub chance: i16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvisibleState {
    pub action: i16,
    pub monster: i16,
    pub identifier: i16,
    pub last: (i32, i32),
    pub moved: i32,
    pub media_radius: i32,
    pub radius: i32,
    pub chance: i16,
    pub chance_up: i16,
    pub chance_down: i16,
    pub spread: i32,
    pub entries: Vec<InvisibleEntry>,
    pub waypoints: Vec<(i32, i32)>,
    pub waypoint_spread: i32,
}

fn monster_datum(world: &EngineWorld, slot: i16, identifier: i16) -> Option<usize> {
    let s = usize::try_from(slot).ok()?;
    world
        .monsters
        .get(s)
        .is_some_and(|m| m.identifier != 0 && m.identifier == identifier)
        .then_some(s)
}

impl MapActions {
    pub(super) fn invisible_action(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        let mut state = match self.invisible_glo.get(&i) {
            Some(s) => s.clone(),
            None => match self.invisible_globals(i, ctx) {
                Some(s) => s,
                None => return Ok(0),
            },
        };
        let target = monster_datum(ctx.world, state.monster, state.identifier);
        self.invisible_variables(&mut state, ctx)?;
        if state.entries.is_empty() {
            return Ok(4);
        }
        let Some(t) = target else {
            return Ok(4);
        };
        if ctx.world.monsters[t].flags_8 & 4 == 0 {
            self.activate_first_action_list(i, b"visi", ctx)?;
            return Ok(4);
        }
        self.invisible_states(&mut state, ctx)?;
        self.invisible_glo.insert(i, state);
        Ok(0)
    }

    fn invisible_globals(&self, i: usize, ctx: &mut MapActionContext) -> Option<InvisibleState> {
        let target: Vec<usize> = self
            .combined(i, b"invi", TYPE_MONSTERS, 1)
            .into_iter()
            .filter_map(|id| ctx.world.monster_index_by_identifier(id as u16))
            .collect();
        if target.len() != 1 {
            return None;
        }
        let subjects = self.subjects(i, ctx, INVISIBLE_SUBJECTS);
        let mut state = InvisibleState {
            action: i as i16,
            monster: target[0] as i16,
            identifier: ctx.world.monsters[target[0]].identifier,
            last: (0, 0),
            moved: 0,
            media_radius: MEDIA_RADIUS,
            radius: LAND_RADIUS,
            chance: 0,
            chance_up: CHANCE_UP,
            chance_down: CHANCE_DOWN,
            spread: DEFAULT_SPREAD,
            entries: Vec::with_capacity(subjects.len()),
            waypoints: Vec::new(),
            waypoint_spread: 0,
        };
        for m in subjects {
            let r = ctx.rng.draw(draw_site::INVISIBLE_GLOBALS);
            state.entries.push(InvisibleEntry {
                monster: m as i16,
                identifier: ctx.world.monsters[m].identifier,
                state: 0,
                timer: (r % 12) as i8,
                repeats: 0,
                chance: state.chance,
            });
        }
        if let Some(p) = self.find(i, ITER_EMPTY, b"wayp", Some(TYPE_POINT)) {
            if p.count > INVISIBLE_WAYPOINTS as i16 {
                return None;
            }
            state.waypoints = p
                .values
                .as_chunks::<2>()
                .0
                .iter()
                .take(p.count.max(0) as usize)
                .map(|&[x, y]| (x, y))
                .collect();
            state.waypoint_spread = DEFAULT_SPREAD;
        }
        Some(state)
    }

    fn activate_first_action_list(
        &mut self,
        i: usize,
        name: &[u8; 4],
        ctx: &mut MapActionContext,
    ) -> Result<(), Unmodelled> {
        let actions: Vec<i32> = self
            .find(i, 0, name, Some(TYPE_ACTIONS))
            .map(|p| p.values.iter().take(0x1e).copied().collect())
            .unwrap_or_default();
        for id in actions {
            let j = self.index_of(id);
            self.activate(j, ctx)?;
        }
        Ok(())
    }

    fn invisible_variables(
        &mut self,
        state: &mut InvisibleState,
        ctx: &mut MapActionContext,
    ) -> Result<(), Unmodelled> {
        let Some(t) = monster_datum(ctx.world, state.monster, state.identifier) else {
            return Ok(());
        };
        let (tx, ty) = ctx.world.monsters[t].position;
        let media = ctx.world.monsters[t].object.flags & 0xe0 != 0;
        // Original engine compares only the low 16 bits of the target coordinates.
        state.moved =
            i32::from(tx as i16 != state.last.0 as i16 || ty as i16 != state.last.1 as i16);
        let mut k = 0;
        while k < state.entries.len() {
            let entry = state.entries[k];
            let Some(m) = monster_datum(ctx.world, entry.monster, entry.identifier) else {
                state.entries.remove(k);
                self.activate_first_action_list(state.action as usize, b"casu", ctx)?;
                continue;
            };
            if state.moved != 0 {
                let mon = &ctx.world.monsters[m];
                let (x, y) = mon.position;
                let facing = mon.facing;
                let d = distance2d(tx.wrapping_sub(x), ty.wrapping_sub(y));
                let radius = if media {
                    state.media_radius
                } else {
                    state.radius
                };
                if d < radius && (0..=1).contains(&entry.state) {
                    let tr = trig_tables();
                    let ix = (((u32::from(facing) + 0x20) >> 6) & 0x3ff) as usize;
                    let front = tx
                        .wrapping_sub(x)
                        .wrapping_mul(i32::from(tr.cosine[ix]))
                        .wrapping_add(ty.wrapping_sub(y).wrapping_mul(i32::from(tr.sine[ix])));
                    if front > 0
                        || i32::from(ctx.rng.draw(draw_site::INVISIBLE_VARIABLES_CHANCE) & 0xff)
                            < i32::from(entry.chance)
                    {
                        let next_state = if media { 2 } else { 5 };
                        self.set_invisible_unit_state(state, k, next_state, Some((tx, ty)), ctx)?;
                    }
                }
            }
            k += 1;
        }
        state.last = (tx, ty);
        Ok(())
    }

    fn invisible_states(
        &mut self,
        state: &mut InvisibleState,
        ctx: &mut MapActionContext,
    ) -> Result<(), Unmodelled> {
        let Some(t) = monster_datum(ctx.world, state.monster, state.identifier) else {
            return Ok(());
        };
        let at = ctx.world.monsters[t].position;
        for k in 0..state.entries.len() {
            let timer = state.entries[k].timer.wrapping_sub(1);
            state.entries[k].timer = timer;
            match state.entries[k].state {
                0 | 1 if timer < 0 => {
                    self.set_invisible_unit_state(state, k, 0, None, ctx)?;
                    let e = &mut state.entries[k];
                    e.chance = e.chance.wrapping_sub(state.chance_down);
                    if e.chance < 0 {
                        e.chance = 0;
                    }
                }
                2 => {
                    if timer <= 1 {
                        if state.moved != 0 {
                            self.set_invisible_unit_state(state, k, 3, None, ctx)?;
                        } else if timer < 0 {
                            let r =
                                (ctx.rng.draw(draw_site::INVISIBLE_STATE_2_CHANCE) & 0xff) as i16;
                            let e = &mut state.entries[k];
                            e.chance = e.chance.wrapping_add(state.chance_up);
                            let next = if r < e.chance { 3 } else { 1 };
                            self.set_invisible_unit_state(state, k, next, None, ctx)?;
                        }
                    }
                }
                3 if timer < 0 => {
                    self.set_invisible_unit_state(state, k, 6, None, ctx)?;
                }
                4 if timer < 0 => {
                    self.set_invisible_unit_state(state, k, 7, Some(at), ctx)?;
                }
                5 if timer < 0 => {
                    let r = (ctx.rng.draw(draw_site::INVISIBLE_STATE_5_CHANCE) & 0xff) as i16;
                    let e = &mut state.entries[k];
                    e.chance = e.chance.wrapping_add(state.chance_up);
                    let chance = e.chance;
                    if r < chance {
                        if r < (chance >> 1) {
                            self.set_invisible_unit_state(state, k, 4, None, ctx)?;
                        } else {
                            self.set_invisible_unit_state(state, k, 1, Some(at), ctx)?;
                        }
                    } else {
                        self.set_invisible_unit_state(state, k, 1, None, ctx)?;
                    }
                }
                7 => {
                    if state.moved != 0 {
                        state.entries[k].repeats = state.entries[k].repeats.wrapping_add(1);
                    }
                    if timer < 0 {
                        state.entries[k].repeats = state.entries[k].repeats.wrapping_sub(1);
                        if state.entries[k].repeats >= 0 {
                            self.set_invisible_unit_state(state, k, 7, Some(at), ctx)?;
                        } else {
                            self.set_invisible_unit_state(state, k, 0, None, ctx)?;
                            state.entries[k].repeats = 0;
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn set_invisible_unit_state(
        &self,
        state: &mut InvisibleState,
        k: usize,
        next_state: i16,
        at: Option<(i32, i32)>,
        ctx: &mut MapActionContext,
    ) -> Result<(), Unmodelled> {
        state.entries[k].state = next_state;
        let m = state.entries[k].monster as usize;
        let sender = self.id_of(state.action as usize);
        let pos = ctx.world.monsters[m].position;
        match next_state {
            0 | 1 => {
                let (header, dest) = match at {
                    Some(p) => (
                        MovementHeader {
                            flags: 0x10,
                            formation: 0,
                            facing: arctangent(p.0.wrapping_sub(pos.0), p.1.wrapping_sub(pos.1)),
                        },
                        p,
                    ),
                    None => {
                        let n = state.waypoints.len() as i32;
                        if n == 0 {
                            return Err(Unmodelled::new(
                                draw_site::INVISIBLE_WALK_NO_WAYPOINTS,
                                "invi: walk without waypoints (division by zero)",
                            ));
                        }
                        let w = (i32::from(ctx.rng.draw(draw_site::INVISIBLE_WALK_WAYPOINT)) % n)
                            as usize;
                        let (mut x, mut y) = state.waypoints[w];
                        let sp = state.waypoint_spread;
                        if sp == 0 {
                            return Err(Unmodelled::new(
                                draw_site::INVISIBLE_WALK_SPREAD_ZERO,
                                "invi: walk waypoint spread is zero (division by zero)",
                            ));
                        }
                        x = x.wrapping_sub(sp).wrapping_add(
                            i32::from(ctx.rng.draw(draw_site::INVISIBLE_WALK_OFFSET_X)) % (2 * sp),
                        );
                        y = y.wrapping_sub(sp).wrapping_add(
                            i32::from(ctx.rng.draw(draw_site::INVISIBLE_WALK_OFFSET_Y)) % (2 * sp),
                        );
                        (MovementHeader::default(), (x, y))
                    }
                };
                ctx.world.movement_command(&[m], &[dest], header, sender)?;
                let d = distance2d(dest.0.wrapping_sub(pos.0), dest.1.wrapping_sub(pos.1));
                let speed = i32::from(ctx.world.monsters[m].speed);
                state.entries[k].timer = if speed == 0 {
                    2
                } else {
                    ((d / (speed << 5)) + 2) as i8
                };
            }
            2 | 5 => {
                if let Some(p) = at {
                    let header = MovementHeader {
                        flags: 0x10,
                        formation: 0,
                        facing: arctangent(p.0.wrapping_sub(pos.0), p.1.wrapping_sub(pos.1)),
                    };
                    ctx.world.movement_command(&[m], &[pos], header, sender)?;
                    let r = ctx.rng.draw(draw_site::INVISIBLE_TURN_TIMER);
                    state.entries[k].timer = ((r & 3) + 2) as i8;
                }
            }
            3 | 4 => {
                ctx.world
                    .general_command(&[m], 3, sender as i16, ctx.rng, ctx.time)?;
                state.entries[k].timer = 1;
            }
            6 => {
                if let Some(t) = monster_datum(ctx.world, state.monster, state.identifier) {
                    crate::map_attacks::handle_target_command(ctx.world, sender, 0, &[m], &[t])?;
                }
            }
            7 => {
                if let Some(p) = at {
                    let sp = state.spread;
                    if sp == 0 {
                        return Err(Unmodelled::new(
                            draw_site::INVISIBLE_ATTACK_SPREAD_ZERO,
                            "invi: attack spread is zero (division by zero)",
                        ));
                    }
                    let half = sp / 2;
                    let x = p
                        .0
                        .wrapping_sub(half)
                        .wrapping_add(i32::from(ctx.rng.draw(draw_site::INVISIBLE_ATTACK_X)) % sp);
                    let y = p
                        .1
                        .wrapping_sub(half)
                        .wrapping_add(i32::from(ctx.rng.draw(draw_site::INVISIBLE_ATTACK_Y)) % sp);
                    let mut z = i32::from(ctx.world.mesh_height(
                        x,
                        y,
                        mandrake_tag::MeshHeightMode::Surface,
                    ) as i16);
                    if ctx.world.cells.width > 0 && ctx.world.cells.height > 0 {
                        let cell = ctx.world.cells.cell_index(x >> 9, y >> 9);
                        if ctx.world.cells.flags.get(cell).copied().unwrap_or(0) & 0x1800 != 0 {
                            let media_z = ctx.world.heights.get(cell).map_or(0, |h| i32::from(h.1));
                            if z < media_z {
                                z = media_z;
                            }
                        }
                    }
                    ctx.world
                        .handle_attack_location_command(sender, &[m], 4, (x, y, z))?;
                    let e = &mut state.entries[k];
                    e.timer = 4;
                    if e.repeats == 0 {
                        e.repeats = (ctx.rng.draw(draw_site::INVISIBLE_REPEATS) % 6) as i8;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}
