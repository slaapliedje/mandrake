use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ambient {
    Chicken,
    Deer,
    Soaring,
    Peasant,
    Bear,
}

impl MapActions {
    pub(crate) fn subjects(&self, i: usize, ctx: &MapActionContext, max: usize) -> Vec<usize> {
        self.combined(i, b"subj", TYPE_MONSTERS, max)
            .into_iter()
            .filter_map(|id| ctx.world.monster_index_by_identifier(id as u16))
            .collect()
    }

    pub(super) fn ambient(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
        kind: Ambient,
    ) -> Result<u32, Unmodelled> {
        for m in self.subjects(i, ctx, 0x7e) {
            let mon = &ctx.world.monsters[m];
            if mon.ambient.is_none() {
                continue;
            }
            if mon.mode == 0xe || (0xb..=0xd).contains(&mon.mode) || mon.flags & 0x4000_0000 != 0 {
                continue;
            }
            match kind {
                Ambient::Chicken => chicken(m, ctx)?,
                Ambient::Deer => deer(m, ctx)?,
                Ambient::Soaring => soaring(m, ctx)?,
                Ambient::Peasant => peasant(m, ctx)?,
                Ambient::Bear => bear(m, ctx)?,
            }
        }
        Ok(0)
    }

    pub(super) fn action_list(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        let acti = self.combined(i, b"acti", TYPE_ACTIONS, 0x20);
        let mut acted = false;
        if !acti.is_empty() {
            let n = acti.len() as i32;
            let only = self.find(i, 2, b"only", None).is_some();
            let rand = self.find(i, 2, b"rand", None).is_some();
            let acch = self
                .find(i, 0, b"acch", None)
                .filter(|p| i32::from(p.count) == n)
                .map(|p| p.values.clone());
            if only || rand {
                let start = if rand {
                    i32::from(ctx.rng.draw(draw_site::ACTION_LIST_START)) % n
                } else {
                    0
                };
                let mut k = start;
                loop {
                    let j = self.index_of(acti[k as usize]);
                    let eligible = j.is_some_and(|j| self.actions[j].flags & 0x82 != 0x82);
                    if let (true, Some(slot)) = (eligible, j) {
                        let take = match &acch {
                            Some(c) => {
                                let Some(&chance) = c.get(slot) else {
                                    return Err(Unmodelled::new(
                                        draw_site::ACTION_LIST_CHANCE_PAST_END,
                                        format!(
                                            "acli 'acch' read past its {} chances at slot {slot}",
                                            c.len()
                                        ),
                                    ));
                                };
                                (chance >> 8) as i16
                                    > i16::from(
                                        (ctx.rng.draw(draw_site::ACTION_LIST_CHANCE) >> 8) as u8,
                                    )
                            }
                            None => true,
                        };
                        if take {
                            self.activate(j, ctx)?;
                            acted = true;
                            break;
                        }
                    }
                    k = (k + 1) % n;
                    if k == start {
                        break;
                    }
                }
            } else if let Some(c) = &acch {
                for (k, &id) in acti.iter().enumerate() {
                    let r = (ctx.rng.draw(draw_site::ACTION_LIST_SEQUENCE_CHANCE) >> 8) as u8;
                    if (c[k] >> 8) as i16 > i16::from(r) {
                        let j = self.index_of(id);
                        self.activate(j, ctx)?;
                        acted = true;
                    }
                }
            } else {
                for &id in &acti {
                    let j = self.index_of(id);
                    self.activate(j, ctx)?;
                }
                acted = true;
            }
        }
        let deac = self.combined(i, b"deac", TYPE_ACTIONS, 0x20);
        if !deac.is_empty() {
            let n = deac.len() as i32;
            let dech = self
                .find(i, 0, b"dech", None)
                .filter(|p| i32::from(p.count) == n)
                .map(|p| p.values.clone());
            match dech {
                Some(c) => {
                    for (k, &id) in deac.iter().enumerate() {
                        let r = (ctx.rng.draw(draw_site::ACTION_LIST_EACH_CHANCE) >> 8) as u8;
                        if (c[k] >> 8) as i16 > i16::from(r) {
                            let j = self.index_of(id);
                            self.deactivate(j, ctx)?;
                            acted = true;
                        }
                    }
                }
                None => {
                    for &id in &deac {
                        let j = self.index_of(id);
                        self.deactivate(j, ctx)?;
                    }
                    return Ok(2);
                }
            }
        }
        Ok(if acted { 2 } else { 0 })
    }

    pub(super) fn wander(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        let subjects = self.subjects(i, ctx, 0x7e);
        if subjects.is_empty() {
            return Ok(0);
        }
        let Some(center) = self.indexed_point(i, b"cent", 0) else {
            return Ok(0);
        };
        let Some(radius) = self.indexed(i, b"radi", TYPE_DISTANCE, 0) else {
            return Ok(0);
        };
        let player = i32::from(self.actions[i].identifier as i16);
        for m in subjects {
            let angle = ctx.rng.draw(draw_site::WANDER_ANGLE);
            let r = i32::from(ctx.rng.draw(draw_site::WANDER_DISTANCE));
            if radius == 0 {
                return Err(Unmodelled::new(
                    draw_site::WANDER_RADIUS_ZERO,
                    "wander radius 0 (division by zero)",
                ));
            }
            let dest = polar(center, angle, r % radius);
            ctx.world.order_movement(&[m], dest, 0, player)?;
        }
        Ok(2)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeanderSubject {
    pub monster: usize,
    pub identifier: i16,
    pub timer: i16,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MeanderState {
    pub subjects: Vec<MeanderSubject>,
    pub waypoints: Vec<(i32, i32)>,
    pub spread: i32,
    pub threat_cells: i32,
}

pub(super) fn meander_window(c: i32, k: i32, size: i32) -> (i32, i32) {
    let clamp = |v: i32| {
        if v < 0 {
            0
        } else if v < size {
            v
        } else {
            size - 1
        }
    };
    (clamp(c - k), clamp(c + k))
}

impl MapActions {
    pub(super) fn meander(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        let mut state = match self.meander_glo.get(&i) {
            Some(s) => s.clone(),
            None => {
                let mut s = MeanderState::default();
                for monster in self.subjects(i, ctx, 0x40) {
                    let identifier = ctx.world.monsters[monster].identifier;
                    let timer = (ctx.rng.draw(draw_site::MEANDER_TIMER) % 12) as i16;
                    s.subjects.push(MeanderSubject {
                        monster,
                        identifier,
                        timer,
                    });
                }
                if let Some(p) = self.find(i, 2, b"wayp", Some(TYPE_POINT)) {
                    if p.count > 0x20 {
                        return Ok(0);
                    }
                    s.waypoints = p
                        .values
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|&[x, y]| (x, y))
                        .collect();
                    s.spread = 0xa00;
                }
                s.threat_cells = self.long(i, b"tscw", TYPE_INTEGER).unwrap_or(3);
                s
            }
        };
        let mut k = 0;
        while k < state.subjects.len() {
            let s = state.subjects[k];
            if s.identifier != 0 && ctx.world.monsters[s.monster].identifier == s.identifier {
                k += 1;
                continue;
            }
            state.subjects.remove(k);
            let casualty: Vec<i32> = self
                .find(i, 0, b"casu", Some(TYPE_ACTIONS))
                .map(|p| p.values.iter().take(0x1e).copied().collect())
                .unwrap_or_default();
            for id in casualty {
                let j = self.index_of(id);
                self.activate(j, ctx)?;
            }
        }
        if state.subjects.is_empty() {
            return Ok(4);
        }
        let thre = self.flag(i, b"thre");
        let source = i32::from(self.actions[i].identifier as i16);
        for s in &mut state.subjects {
            let m = s.monster;
            if thre && let Some(threat) = meander_threat(ctx.world, m, state.threat_cells) {
                let (p, q) = (
                    ctx.world.monsters[m].position,
                    ctx.world.monsters[threat].position,
                );
                let angle = arctangent(p.0 - q.0, p.1 - q.1);
                let dest = polar(p, angle, 0x1000);
                ctx.world.order_movement(&[m], dest, 0, -2)?;
                s.timer = 0;
                continue;
            }
            s.timer = s.timer.wrapping_sub(1);
            if s.timer >= 0 {
                continue;
            }
            let mut dest = if state.waypoints.is_empty() {
                ctx.rng.draw(draw_site::MEANDER_NO_WAYPOINTS);
                (0, 0)
            } else {
                let r = i32::from(ctx.rng.draw(draw_site::MEANDER_WAYPOINT));
                state.waypoints[r as usize % state.waypoints.len()]
            };
            if state.spread == 0 {
                ctx.rng.draw(draw_site::MEANDER_SPREAD_X);
                ctx.rng.draw(draw_site::MEANDER_SPREAD_Y);
            } else {
                let w = 2 * state.spread;
                let r = i32::from(ctx.rng.draw(draw_site::MEANDER_OFFSET_X));
                dest.0 = dest.0.wrapping_add(r % w - state.spread);
                let r = i32::from(ctx.rng.draw(draw_site::MEANDER_OFFSET_Y));
                dest.1 = dest.1.wrapping_add(r % w - state.spread);
            }
            ctx.world.order_movement(&[m], dest, 0, source)?;
            let mon = &ctx.world.monsters[m];
            let d = distance2d(
                dest.0.wrapping_sub(mon.position.0),
                dest.1.wrapping_sub(mon.position.1),
            );
            let speed = i32::from(mon.speed);
            let n = if speed == 0 {
                1
            } else {
                i32::from(((d / (speed << 5) + 2) as i16) >> 1)
            };
            let r = ctx.rng.draw_mod(draw_site::MEANDER_WAIT, n)?;
            s.timer = (n + r) as i16;
        }
        self.meander_glo.insert(i, state);
        Ok(0)
    }
}

pub(super) fn meander_threat(w: &EngineWorld, m: usize, cells: i32) -> Option<usize> {
    let me = &w.monsters[m];
    let (cw, ch) = w.mesh_cells;
    let (x0, x1) = meander_window(me.position.0 >> 9, cells, cw);
    let (y0, y1) = meander_window(me.position.1 >> 9, cells, ch);
    let mut best: Option<(i32, usize)> = None;
    for j in w.monsters_in_cell_box(x0, y0, x1 - x0 + 1, y1 - y0 + 1) {
        let o = &w.monsters[j];
        if o.object.no_shape || o.team == me.team || o.flags_8 & 4 != 0 {
            continue;
        }
        let d = distance2d(me.position.0 - o.position.0, me.position.1 - o.position.1);
        if best.is_none_or(|(b, _)| d < b) {
            best = Some((d, j));
        }
    }
    best.map(|(_, j)| j)
}

pub(super) fn chicken(m: usize, ctx: &mut MapActionContext) -> Result<(), Unmodelled> {
    let w = &ctx.world;
    let me = &w.monsters[m];
    let (x, y) = me.position;
    let (cw, ch) = w.mesh_cells;
    let (x0, x1) = cell_window(x >> 9, 3, cw);
    let (y0, y1) = cell_window(y >> 9, 3, ch);
    let threat = w.nearest_monster(m, (x0, x1), (y0, y1), |o| {
        o.definition != me.definition && o.flags_8 & 4 == 0
    });
    let Some(AmbientData::Chicken { timer, home }) = me.ambient.clone() else {
        return Err(Unmodelled::new(
            draw_site::CHICKEN_WITHOUT_DATA,
            "chicken without chicken data",
        ));
    };
    let speed = i32::from(me.speed);
    let mut dest = None;
    if let Some(o) = threat {
        let (ox, oy) = ctx.world.monsters[o].position;
        let angle = arctangent(x - ox, y - oy);
        let r = u32::from(ctx.rng.draw(draw_site::CHICKEN_ALARM));
        let d = ((r * 3) >> 6) as i32 + 0x600;
        let p = polar(home, angle, d);
        ctx.world.order_movement(&[m], p, 0, -2)?;
        dest = Some(p);
        if timer > 0 {
            set_chicken_timer(ctx, m, timer - 30);
        }
    } else if timer > 0 {
        set_chicken_timer(ctx, m, timer - 30);
        return Ok(());
    }
    if timer <= 0 {
        let angle = ctx.rng.draw(draw_site::CHICKEN_WANDER_ANGLE);
        let r = u32::from(ctx.rng.draw(draw_site::CHICKEN_WANDER_DISTANCE));
        let d = ((r * 5) >> 7) as i32;
        let (cw, ch) = ctx.world.mesh_cells;
        let p = polar(home, angle, d);
        let p = (clamp_world(p.0, cw), clamp_world(p.1, ch));
        ctx.world.order_movement(&[m], p, 0, -2)?;
        dest = Some(p);
    }
    let p = dest.expect("a chicken order was issued");
    let mut t = -60;
    if speed != 0 {
        let (x, y) = ctx.world.monsters[m].position;
        t += distance2d(x - p.0, y - p.1) / speed;
    }
    t += (i32::from(ctx.rng.draw(draw_site::CHICKEN_TIMER)) * 150) >> 16;
    set_chicken_timer(ctx, m, t);
    Ok(())
}

pub(super) fn set_chicken_timer(ctx: &mut MapActionContext, m: usize, t: i32) {
    if let Some(AmbientData::Chicken { timer, .. }) = ctx.world.monsters[m].ambient.as_mut() {
        *timer = t;
    }
}

pub(super) fn peasant(m: usize, ctx: &mut MapActionContext) -> Result<(), Unmodelled> {
    let me = &ctx.world.monsters[m];
    let Some(AmbientData::Peasant { timer, home }) = me.ambient.clone() else {
        return Err(Unmodelled::new(
            draw_site::PEASANT_WITHOUT_DATA,
            "peasant without peasant data",
        ));
    };
    let speed = i32::from(me.speed);
    if timer > 0 {
        set_peasant_timer(ctx, m, timer - 30);
        return Ok(());
    }
    let rng = ctx.rng.rng.state;
    let angle = ctx.rng.draw(draw_site::PEASANT_WANDER_ANGLE);
    let r = u32::from(ctx.rng.draw(draw_site::PEASANT_WANDER_DISTANCE));
    let d = ((r * 5) >> 6) as i32 + 0x1400;
    let (cw, ch) = ctx.world.mesh_cells;
    let p = polar(home, angle, d);
    let p = (clamp_world(p.0, cw), clamp_world(p.1, ch));
    ctx.world.order_movement(&[m], p, 0, -2)?;
    let mut t = -60;
    if speed != 0 {
        let (x, y) = ctx.world.monsters[m].position;
        t += distance2d(x - p.0, y - p.1) / speed;
    }
    t += (i32::from(ctx.rng.draw(draw_site::PEASANT_TIMER)) * 300) >> 16;
    set_peasant_timer(ctx, m, t);
    PEASANT_LOG.with(|l| {
        if let Some(log) = l.borrow_mut().as_mut() {
            log.push(PeasantRun {
                time: ctx.time,
                identifier: ctx.world.monsters[m].identifier,
                rng,
                destination: p,
                timer: t,
            });
        }
    });
    Ok(())
}

pub(super) fn set_peasant_timer(ctx: &mut MapActionContext, m: usize, t: i32) {
    if let Some(AmbientData::Peasant { timer, .. }) = ctx.world.monsters[m].ambient.as_mut() {
        *timer = t;
    }
}

pub(super) fn deer(m: usize, ctx: &mut MapActionContext) -> Result<(), Unmodelled> {
    let w = &ctx.world;
    let me = &w.monsters[m];
    let (x, y) = me.position;
    let (cw, ch) = w.mesh_cells;
    let (x0, x1) = cell_window(x >> 9, 6, cw);
    let (y0, y1) = cell_window(y >> 9, 6, ch);
    let defs = &w.monster_definitions;
    let alarm = w.first_monster(m, (x0, x1), (y0, y1), |o| {
        o.definition != me.definition && o.flags_8 & 4 == 0 && defs[o.definition].field_1b6 != 5
    });
    if alarm.is_some() {
        ctx.world.retreat_command(&[m], -2)?;
        let t = 0x96 + ((i32::from(ctx.rng.draw(draw_site::DEER_ALARM_TIMER)) * 60) >> 16);
        set_monster_movement_animation(m, 0x13, ctx)?;
        set_deer(ctx, m, |d| {
            if let AmbientData::Deer { flags, timer, .. } = d {
                *flags |= 1;
                *timer = t;
            }
        });
    }
    let me = &ctx.world.monsters[m];
    let vitality = me.object.vitality as u16;
    let Some(AmbientData::Deer { vitality: seen, .. }) = me.ambient.clone() else {
        return Err(Unmodelled::new(
            draw_site::DEER_WITHOUT_DATA,
            "deer without deer data",
        ));
    };
    if (vitality as i16) < (seen as i16) {
        let attacker = usize::try_from(ctx.world.combat(m).attacker)
            .ok()
            .filter(|&a| a < ctx.world.monsters.len() && ctx.world.monsters[a].identifier != 0);
        let (mx, my) = me.position;
        if let (Some(a), Some(AmbientData::Deer { home, .. })) = (attacker, me.ambient.clone()) {
            let (ax, ay) = ctx.world.monsters[a].position;
            let angle = arctangent(mx - ax, my - ay);
            let (cw, ch) = ctx.world.mesh_cells;
            let p = polar(home, angle, 0x1e00);
            let p = (clamp_world(p.0, cw), clamp_world(p.1, ch));
            ctx.world.order_movement(&[m], p, 0x20, -2)?;
            let t = 0x96 + ((i32::from(ctx.rng.draw(draw_site::DEER_HURT_TIMER)) * 60) >> 16);
            set_deer(ctx, m, |d| {
                if let AmbientData::Deer { flags, timer, .. } = d {
                    *flags |= 1;
                    *timer = t;
                }
            });
        }
        set_deer(ctx, m, |d| {
            if let AmbientData::Deer { vitality: seen, .. } = d {
                *seen = vitality;
            }
        });
    }
    let Some(AmbientData::Deer {
        flags, timer, home, ..
    }) = ctx.world.monsters[m].ambient.clone()
    else {
        unreachable!()
    };
    if timer > 0 {
        set_deer(ctx, m, |d| {
            if let AmbientData::Deer { timer, .. } = d {
                *timer -= 30;
            }
        });
        return Ok(());
    }
    let angle = ctx.rng.draw(draw_site::DEER_WANDER_ANGLE);
    let r = u32::from(ctx.rng.draw(draw_site::DEER_WANDER_DISTANCE));
    let d = ((r * 5) >> 7) as i32 + 0x200;
    let home = if flags & 1 != 0 {
        ctx.world.monsters[m].position
    } else {
        home
    };
    let (cw, ch) = ctx.world.mesh_cells;
    let p = polar(home, angle, d);
    let p = (clamp_world(p.0, cw), clamp_world(p.1, ch));
    ctx.world.order_movement(&[m], p, 0, -2)?;
    set_monster_movement_animation(m, 0x12, ctx)?;
    let speed = i32::from(ctx.world.monsters[m].speed);
    let mut t = -60;
    if speed != 0 {
        let (x, y) = ctx.world.monsters[m].position;
        t += distance2d(x - p.0, y - p.1) / speed;
    }
    t += 0x258 + ((i32::from(ctx.rng.draw(draw_site::DEER_TIMER)) * 600) >> 16);
    set_deer(ctx, m, |d| {
        if let AmbientData::Deer {
            flags: f,
            timer,
            home: h,
            ..
        } = d
        {
            *f &= !1;
            *h = home;
            *timer = t;
        }
    });
    Ok(())
}

pub(super) fn set_deer(ctx: &mut MapActionContext, m: usize, f: impl FnOnce(&mut AmbientData)) {
    if let Some(d) = ctx.world.monsters[m].ambient.as_mut() {
        f(d);
    }
}

pub(super) fn bear(m: usize, ctx: &mut MapActionContext) -> Result<(), Unmodelled> {
    let Some(AmbientData::Bear { flags, .. }) = ctx.world.monsters[m].ambient.clone() else {
        return Err(Unmodelled::new(
            draw_site::BEAR_WITHOUT_DATA,
            "bear without bear data",
        ));
    };
    if flags & 1 == 0 {
        let w = &ctx.world;
        let me = &w.monsters[m];
        let (x, y) = me.position;
        let (cw, ch) = w.mesh_cells;
        let (x0, x1) = cell_window(x >> 9, 6, cw);
        let (y0, y1) = cell_window(y >> 9, 6, ch);
        let defs = &w.monster_definitions;
        let target = w.first_monster(m, (x0, x1), (y0, y1), |o| {
            o.definition != me.definition && o.flags_8 & 4 == 0 && defs[o.definition].field_1b6 != 5
        });
        if let Some(t) = target {
            crate::map_attacks::handle_target_command(ctx.world, -2, 0, &[m], &[t])?;
            return Ok(());
        }
    }
    let me = &ctx.world.monsters[m];
    let vitality = me.object.vitality as u16;
    let Some(AmbientData::Bear { vitality: seen, .. }) = me.ambient.clone() else {
        unreachable!()
    };
    if (vitality as i16) < (seen as i16) {
        let attacker = usize::try_from(ctx.world.combat(m).attacker)
            .ok()
            .filter(|&a| a < ctx.world.monsters.len() && ctx.world.monsters[a].identifier != 0);
        let (mx, my) = me.position;
        if let (Some(a), Some(AmbientData::Bear { home, .. })) = (attacker, me.ambient.clone()) {
            let (ax, ay) = ctx.world.monsters[a].position;
            let angle = arctangent(mx - ax, my - ay);
            let (cw, ch) = ctx.world.mesh_cells;
            let p = polar(home, angle, 0x1e00);
            let p = (clamp_world(p.0, cw), clamp_world(p.1, ch));
            ctx.world.order_movement(&[m], p, 0x20, -2)?;
            let t = 0x96 + ((i32::from(ctx.rng.draw(draw_site::BEAR_HURT_TIMER)) * 60) >> 16);
            set_bear(ctx, m, |d| {
                if let AmbientData::Bear { flags, timer, .. } = d {
                    *flags |= 1;
                    *timer = t;
                }
            });
        }
        let vitality = ctx.world.monsters[m].object.vitality as u16;
        set_bear(ctx, m, |d| {
            if let AmbientData::Bear { vitality: seen, .. } = d {
                *seen = vitality;
            }
        });
    }
    let Some(AmbientData::Bear {
        flags, timer, home, ..
    }) = ctx.world.monsters[m].ambient.clone()
    else {
        unreachable!()
    };
    if timer > 0 {
        set_bear(ctx, m, |d| {
            if let AmbientData::Bear { timer, .. } = d {
                *timer -= 30;
            }
        });
        return Ok(());
    }
    let angle = ctx.rng.draw(draw_site::BEAR_WANDER_ANGLE);
    let r = u32::from(ctx.rng.draw(draw_site::BEAR_WANDER_DISTANCE));
    let d = ((r * 5) >> 6) as i32 + 0x200;
    let home = if flags & 1 != 0 {
        let pos = ctx.world.monsters[m].position;
        set_bear(ctx, m, |d| {
            if let AmbientData::Bear {
                flags: f, home: h, ..
            } = d
            {
                *f &= !1;
                *h = pos;
            }
        });
        pos
    } else {
        home
    };
    let (cw, ch) = ctx.world.mesh_cells;
    let p = polar(home, angle, d);
    let p = (clamp_world(p.0, cw), clamp_world(p.1, ch));
    ctx.world.order_movement(&[m], p, 0, -2)?;
    set_monster_movement_animation(m, 0x12, ctx)?;
    let speed = i32::from(ctx.world.monsters[m].speed);
    let mut t = 0;
    if speed != 0 {
        let (x, y) = ctx.world.monsters[m].position;
        t = distance2d(x - p.0, y - p.1) / speed;
    }
    t += (i32::from(ctx.rng.draw(draw_site::BEAR_TIMER)) * 0xf0) >> 16;
    set_bear(ctx, m, |d| {
        if let AmbientData::Bear { timer, .. } = d {
            *timer = t;
        }
    });
    Ok(())
}

pub(super) fn set_bear(ctx: &mut MapActionContext, m: usize, f: impl FnOnce(&mut AmbientData)) {
    if let Some(d) = ctx.world.monsters[m].ambient.as_mut() {
        f(d);
    }
}

pub(super) fn soaring(m: usize, ctx: &mut MapActionContext) -> Result<(), Unmodelled> {
    let Some(AmbientData::Soaring {
        timer,
        animation_timer,
    }) = ctx.world.monsters[m].ambient.clone()
    else {
        return Err(Unmodelled::new(
            draw_site::SOARING_WITHOUT_DATA,
            "soaring monster without soaring data",
        ));
    };
    if animation_timer > 0 {
        set_soaring(ctx, m, None, Some(animation_timer - 30));
    } else {
        let (site, state) = if ctx.world.monsters[m].anim_state == 0x14 {
            (draw_site::SOARING_ANIMATION_TO_12, 0x12)
        } else {
            (draw_site::SOARING_ANIMATION_TO_14, 0x14)
        };
        let t = 0x5a + ((i32::from(ctx.rng.draw(site)) * 0x1e) >> 16);
        set_soaring(ctx, m, None, Some(t));
        set_monster_movement_animation(m, state, ctx)?;
    }
    let me = &ctx.world.monsters[m];
    if me.mode == 4 && me.has_velocity() {
        if timer > 0 {
            set_soaring(ctx, m, Some(timer - 30), None);
            return Ok(());
        }
    } else {
        set_soaring(ctx, m, Some(0), None);
    }
    let (cw, ch) = ctx.world.mesh_cells;
    let mut coord = |cells: i32, cell_site: u32, frac_site: u32| {
        let mut v = 0;
        if cells as i16 > 1 {
            v = ((i32::from(ctx.rng.draw(cell_site)) * (cells - 1)) >> 16) << 9;
        }
        let r = i32::from(ctx.rng.draw(frac_site));
        v + ((r * 511) >> 16)
    };
    let px = coord(
        cw,
        draw_site::SOARING_TARGET_X,
        draw_site::SOARING_TARGET_X_FINE,
    );
    let py = coord(
        ch,
        draw_site::SOARING_TARGET_Y,
        draw_site::SOARING_TARGET_Y_FINE,
    );
    ctx.world.order_movement(&[m], (px, py), 0, -2)?;
    let speed = i32::from(ctx.world.monsters[m].speed);
    let t = if speed != 0 {
        let (x, y) = ctx.world.monsters[m].position;
        distance2d(x - px, y - py) / speed - 0x3c
    } else {
        -0x3c
    };
    set_soaring(ctx, m, Some(t), None);
    Ok(())
}

pub(super) fn set_soaring(ctx: &mut MapActionContext, m: usize, t: Option<i32>, a: Option<i32>) {
    if let Some(AmbientData::Soaring {
        timer,
        animation_timer,
    }) = ctx.world.monsters[m].ambient.as_mut()
    {
        if let Some(t) = t {
            *timer = t;
        }
        if let Some(a) = a {
            *animation_timer = a;
        }
    }
}

pub fn set_monster_movement_animation(
    m: usize,
    state: u8,
    ctx: &mut MapActionContext,
) -> Result<(), Unmodelled> {
    ctx.world.apply_pending_orders()?;
    let w = &mut *ctx.world;
    let mon = &w.monsters[m];
    if (mon.flags as i32) < 0 {
        return Err(Unmodelled::new(
            draw_site::MOVEMENT_ANIMATION_FLAG_80000000,
            "set_monster_movement_animation for monster flag 0x80000000",
        ));
    }
    if mon.object.flags & 0x80_0000 != 0 {
        return Ok(());
    }
    if mon.mode == 0xb {
        return Err(Unmodelled::new(
            draw_site::MOVEMENT_ANIMATION_MODE_B,
            "set_monster_movement_animation in mode 0xb",
        ));
    }
    if mon.flags & 0x0100_0000 != 0 {
        return Err(Unmodelled::new(
            draw_site::MOVEMENT_ANIMATION_FLAG_1000000,
            "set_monster_movement_animation with monster flag 0x1000000",
        ));
    }
    let def = &w.monster_definitions[mon.definition];
    let sequence = match state {
        0x13 if def.sequence_22 != -1 => def.sequence_22,
        0x14 if def.sequence_2a != -1 => def.sequence_2a,
        _ => def.walk_sequence,
    };
    let collection = mon.object.collection;
    let crate::engine_rng::EngineWorld {
        monsters,
        collections,
        movers,
        ..
    } = &mut *w;
    let mon = &mut monsters[m];
    mon.flags_8 &= !0x0100_0000;
    mon.flags &= !0x20000;
    mon.anim_state = state;
    mon.mode = 4;
    mon.object.velocity = [0; 3];
    let mut clock = None;
    if sequence != -1 {
        let headers = collections
            .get(&collection)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let changed = i32::from(sequence) != i32::from(mon.object.sequence);
        set_object_shape(
            &mut mon.object,
            headers,
            i32::from(sequence),
            0x100,
            3,
            ctx.rng,
        )?;
        clock = changed.then_some((mon.object.tick, mon.object.ticks_per_frame));
    }
    if let Some(Some(mv)) = movers.get_mut(m) {
        mv.mode = crate::engine_move::MoveMode::Walking;
        mv.animation_state = state;
        mv.velocity = [0; 3];
        if let Some((tick, tpf)) = clock {
            mv.frame_tick = tick;
            mv.walk_phase = tick;
            mv.ticks_per_frame = tpf;
            mv.frame_advanced = false;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_monster_movement_animation_flushes_pending_retreat_and_clears_pose() {
        let mut w = crate::collide::tests::world((4000, 4000), (6000, 6000));
        w.mesh_cells = (32, 32);
        let col = FourCC::new(*b"deer");
        w.collections.insert(
            col,
            vec![
                mandrake_tag::SequenceHeader {
                    flags: 0,
                    ticks_per_frame: 2,
                    frames_per_view: 4,
                    ..Default::default()
                },
                mandrake_tag::SequenceHeader {
                    flags: 0,
                    ticks_per_frame: 2,
                    frames_per_view: 4,
                    ..Default::default()
                },
                mandrake_tag::SequenceHeader {
                    flags: 0,
                    ticks_per_frame: 3,
                    frames_per_view: 6,
                    ..Default::default()
                },
            ],
        );
        w.monster_definitions[0].walk_sequence = 1;
        w.monster_definitions[0].sequence_22 = 2;
        w.monsters[0].object.collection = col;
        w.monsters[0].object.sequence = 0;
        w.monsters[0].object.flags |= crate::collide::OBJECT_POSED;
        w.monsters[0].mode = 1;
        w.movers = vec![
            Some(Box::new(crate::collide::tests::mover((4000, 4000), (0, 0)))),
            Some(Box::new(crate::collide::tests::mover((6000, 6000), (0, 0)))),
        ];
        w.movers[0].as_mut().unwrap().mode = crate::engine_move::MoveMode::Idle;

        w.retreat_command(&[0], -2).unwrap();
        assert_ne!(w.monsters[0].object.flags & crate::collide::OBJECT_POSED, 0);

        let mut rng = mandrake_math::BungieRng::new(1);
        let mut sites = Default::default();
        let mut erng = EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        };
        let mut ctx = MapActionContext {
            world: &mut w,
            rng: &mut erng,
            time: 0,
        };
        set_monster_movement_animation(0, 0x13, &mut ctx).unwrap();

        assert_eq!(w.monsters[0].object.flags & crate::collide::OBJECT_POSED, 0);
        assert_eq!(w.monsters[0].object.sequence, 2);
        assert_eq!(w.monsters[0].mode, 4);
        assert_eq!(w.monsters[0].anim_state, 0x13);
        let mv = w.movers[0].as_ref().unwrap();
        assert_eq!(mv.mode, crate::engine_move::MoveMode::Walking);
        assert_eq!(mv.animation_state, 0x13);
        assert_eq!(mv.velocity, [0; 3]);
    }
}
