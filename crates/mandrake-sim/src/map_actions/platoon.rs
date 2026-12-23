use super::*;

#[derive(Debug, Clone, Copy)]
pub(super) struct PlatoonTarget {
    point: (i32, i32),
    facing: u16,
}

impl MapActions {
    pub(crate) fn long(&self, i: usize, name: &[u8; 4], kind: i16) -> Option<i32> {
        self.indexed(i, name, kind, 0)
    }

    pub(crate) fn flag(&self, i: usize, name: &[u8; 4]) -> bool {
        self.find(i, 2, name, Some(0)).is_some()
    }

    pub(super) fn waypoints(&self, i: usize) -> Option<Vec<(i32, i32)>> {
        self.find(i, 0, b"wayp", Some(TYPE_POINT))
            .map(|p| p.values.chunks(2).map(|c| (c[0], c[1])).collect())
    }

    pub(super) fn platoon_movement(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        let Some(p) = self
            .indexed(i, b"#own", TYPE_ACTIONS, 0)
            .and_then(|id| self.index_of(id))
        else {
            return Ok(0);
        };
        let Some(squads) = self
            .find(p, 3, b"#squ", Some(TYPE_ACTIONS))
            .map(|q| q.values.clone())
        else {
            return Ok(0);
        };
        let mut ids = Vec::new();
        for s in squads {
            if let Some(a) = self.index_of(s) {
                let left = 0x190 - ids.len();
                ids.extend(self.combined(a, b"subj", TYPE_MONSTERS, left));
            }
        }
        let subjects: Vec<usize> = ids
            .into_iter()
            .filter_map(ctx.world.monster_index_finder())
            .collect();
        let center = ctx.world.centerpoint(&subjects);
        let old = self.long(i, b"#sub", TYPE_INTEGER).unwrap_or(-1);
        let mut state = old;
        if let Some(r) = self.find_ref(p, 2, b"#att", Some(0)) {
            state = 3;
            self.actions[r.0].parameters.remove(r.1);
        }
        let mut target_group: Option<usize> = None;
        match &self.actions[i].tag.to_be_bytes() {
            b"plmo" => {
                state = match subjects.first() {
                    Some(&m) => {
                        let team = ctx.world.monsters[m].team;
                        match self.find(i, 0, b"radi", Some(TYPE_DISTANCE)) {
                            Some(r) if r.count == 2 => {
                                let (inner, outer) = (r.values[0], r.values[1]);
                                Self::platoon_engagement(ctx, center, team, inner, outer, state)?
                            }
                            _ => 0,
                        }
                    }
                    None => 0,
                };
            }
            b"plsc" => {
                state = match subjects.first() {
                    Some(&m) => {
                        let team = ctx.world.monsters[m].team;
                        match self.find(i, 0, b"radi", Some(TYPE_DISTANCE)) {
                            Some(r) if r.count == 2 => {
                                let outer = r.values[1];
                                let charge = self.flag(i, b"chrg");
                                let (s, g) = Self::platoon_charge(
                                    ctx, &subjects, center, team, outer, state, charge,
                                )?;
                                target_group = g;
                                s
                            }
                            _ => 0,
                        }
                    }
                    None => 0,
                };
            }
            _ => {}
        }
        match state {
            0 => self.platoon_walk(i, p, old, center, ctx)?,
            1 | 2 => {
                let Some(g) = target_group else {
                    return Err(Unmodelled::new(
                        draw_site::PLATOON_FALL_BACK_UNCHARGED,
                        "platoon fall-back without a charged group",
                    ));
                };
                let facing = if state == 2 {
                    let wpi = self.long(i, b"#wpi", TYPE_INTEGER);
                    match (self.waypoints(i), wpi) {
                        (Some(w), Some(k)) if k >= 0 && (k as usize) < w.len() => {
                            let q = w[k as usize];
                            arctangent(center.0 - q.0, center.1 - q.1)
                        }
                        _ => 0,
                    }
                } else {
                    match subjects.first() {
                        Some(&m) => {
                            let team = ctx.world.monsters[m].team;
                            let (mut sx, mut sy) = (0i32, 0i32);
                            for g in &ctx.world.spatial_groups {
                                if !ctx.world.teams_are_allied(team, g.team) {
                                    continue;
                                }
                                let dx = g.center.0.wrapping_sub(center.0);
                                let dy = g.center.1.wrapping_sub(center.1);
                                let d2 = dx.wrapping_mul(dx).wrapping_add(dy.wrapping_mul(dy));
                                if d2 == 0 || d2 > 0x9c3_ffff {
                                    continue;
                                }
                                let d = crate::projectiles::isqrt(d2 as u32);
                                sx = sx.wrapping_add((dx << 16) / d);
                                sy = sy.wrapping_add((dy << 16) / d);
                            }
                            arctangent(sx, sy)
                        }
                        None => 0,
                    }
                };
                let g = ctx.world.spatial_groups[g].clone();
                let reach = i32::from(g.radius) + i32::from(g.range);
                let a = i32::from(arctangent(
                    g.center.0.wrapping_sub(center.0),
                    g.center.1.wrapping_sub(center.1),
                ));
                let d = a - i32::from(facing);
                let turn = if ((d + 0x8000) as u32) <= 0x10000 {
                    let t = -d;
                    if t > 0x1000 { 0x1000 } else { t.max(-0x1000) }
                } else if d >= -0x7fff {
                    let t = d - 0x8000;
                    if t > 0x1000 { 0x1000 } else { t.max(-0x1000) }
                } else {
                    (d + 0x8000).max(-0x1000)
                };
                let angle = (turn + a) as u16;
                let t = trig_tables();
                let k = (angle.wrapping_add(0x20) >> 6) as usize;
                let lde = (
                    g.center.0 - ((i32::from(t.cosine[k]) * reach) >> 14),
                    g.center.1 - ((i32::from(t.sine[k]) * reach) >> 14),
                );
                let go = match self.indexed_point(i, b"#lde", 0) {
                    Some(old) => distance2d(old.0 - lde.0, old.1 - lde.1) > 0x100,
                    None => true,
                };
                if go {
                    self.platoon_orders(
                        p,
                        PlatoonTarget {
                            point: lde,
                            facing: angle,
                        },
                        ctx,
                    )?;
                    self.set_param(i, b"#lde", TYPE_POINT, vec![lde.0, lde.1]);
                }
            }
            3 => {
                if let Some(alli) = self.find(p, 0, b"alli", Some(TYPE_ACTIONS)) {
                    for id in alli.values.clone() {
                        if let Some(j) = self.index_of(id) {
                            self.set_param(j, b"#att", 0, vec![]);
                        }
                    }
                }
                let mut config = crate::map_attacks::AttackConfig::new();
                if let Some(r) = self.find(i, 0, b"radi", Some(TYPE_DISTANCE))
                    && r.count == 2
                {
                    config.flags &= !1;
                    config.radius = r.values[1];
                }
                config.point = center;
                crate::map_attacks::attack_with_monster_indexes(ctx.world, &subjects, config);
            }
            _ => {}
        }
        if old != state {
            self.set_param(i, b"#sub", TYPE_INTEGER, vec![state]);
        }
        Ok(0)
    }

    pub(super) fn platoon_walk(
        &mut self,
        i: usize,
        p: usize,
        old: i32,
        center: (i32, i32),
        ctx: &mut MapActionContext,
    ) -> Result<(), Unmodelled> {
        let mut ntrp = self.flag(i, b"ntrp");
        if self.flag(i, b"cong") {
            match self.waypoints(i) {
                None => self.set_param(i, b"wayp", TYPE_POINT, vec![center.0, center.1]),
                Some(w) if w.len() <= 0x1e => {
                    let mut v = vec![center.0, center.1];
                    v.extend(w.iter().flat_map(|&(x, y)| [x, y]));
                    self.set_param(i, b"wayp", TYPE_POINT, v);
                }
                Some(_) => {}
            }
            while let Some(r) = self.find_ref(i, 3, b"cong", Some(0)) {
                self.actions[r.0].parameters.remove(r.1);
            }
        }
        let Some(wayp) = self.waypoints(i) else {
            return Ok(());
        };
        let n = wayp.len() as i32;
        let mut wpi;
        let (mut iwi, mut iwc) = (0i32, 0i32);
        let found = self.long(i, b"#wpi", TYPE_INTEGER);
        if n == 1 {
            match found {
                Some(v) => wpi = v,
                None => {
                    ntrp = false;
                    wpi = 0;
                }
            }
        } else {
            wpi = found.unwrap_or(i32::from(ntrp));
        }
        let mut check_squads = false;
        if ntrp && !(n == 1 && found.is_some()) {
            iwi = self.long(i, b"#iwi", TYPE_INTEGER).unwrap_or(0);
            iwc = self.long(i, b"#iwc", TYPE_INTEGER).unwrap_or(0);
            if old == 0 {
                check_squads = true;
            } else {
                iwi = 0;
                iwc = self.interpolation_steps(i, wpi, iwc)?;
            }
        } else if old == 0 {
            ntrp = false;
            check_squads = true;
        } else {
            wpi = -1;
            if n > 0 {
                let mut best = distance2d(center.0 - wayp[0].0, center.1 - wayp[0].1);
                wpi = 0;
                for (k, w) in wayp.iter().enumerate().skip(1) {
                    let d = distance2d(center.0 - w.0, center.1 - w.1);
                    if d < best {
                        best = d;
                        wpi = k as i32;
                    }
                }
            }
            ntrp = false;
        }
        if check_squads {
            let Some(squads) = self
                .find(p, 0, b"#squ", Some(TYPE_ACTIONS))
                .map(|q| q.values.clone())
            else {
                return Ok(());
            };
            for &s in squads.iter().take(0x1e) {
                if let Some(a) = self.index_of(s) {
                    self.test_squad_for_elimination(a, ctx)?;
                }
            }
            if !self.test_actions_for_success(&squads, true) {
                return Ok(());
            }
            self.reset_platoon(p, ctx)?;
            if ntrp {
                iwi += 1;
                if iwi >= iwc {
                    iwi = 0;
                    wpi += 1;
                    iwc = self.interpolation_steps(i, wpi, iwc)?;
                }
            } else {
                wpi += 1;
            }
        }
        let looped = self.flag(i, b"loop");
        let target = if ntrp {
            if looped && n < wpi {
                wpi = 1;
            }
            if wpi <= 0 || n < wpi {
                None
            } else {
                Some(self.interpolated_target(i, wpi, iwi, iwc, n, looped)?)
            }
        } else {
            if looped && n == wpi {
                wpi = 0;
            }
            if wpi < 0 || n <= wpi {
                None
            } else {
                let k = wpi as usize;
                let facing = if n <= 1 {
                    0
                } else if k != 0 {
                    arctangent(wayp[k].0 - wayp[k - 1].0, wayp[k].1 - wayp[k - 1].1)
                } else {
                    arctangent(wayp[1].0 - wayp[0].0, wayp[1].1 - wayp[0].1)
                };
                Some(PlatoonTarget {
                    point: wayp[k],
                    facing,
                })
            }
        };
        match target {
            Some(mut t) => {
                if let Some(r) = self.find(i, 0, b"wayr", Some(TYPE_DISTANCE))
                    && wpi >= 0
                    && wpi < i32::from(r.count)
                {
                    let radius = r.values[wpi as usize];
                    if radius != 0 {
                        let angle = ctx.rng.draw(draw_site::PLATOON_WALK_ANGLE);
                        let d = i32::from(ctx.rng.draw(draw_site::PLATOON_WALK_DISTANCE)) % radius;
                        t.point = polar(t.point, angle, d);
                    }
                }
                self.platoon_orders(p, t, ctx)?;
            }
            None => {
                self.succeed(i, ctx)?;
                self.set_platoon_state(p, None, ctx)?;
            }
        }
        WAYPOINT_SAVE_LOG.with(|l| {
            if let Some(l) = l.borrow_mut().as_mut() {
                l.push(WaypointSave {
                    action: i,
                    wpi,
                    interpolated: ntrp.then_some((iwi, iwc)),
                });
            }
        });
        self.set_param(i, b"#wpi", TYPE_INTEGER, vec![wpi]);
        if ntrp {
            self.set_param(i, b"#iwi", TYPE_INTEGER, vec![iwi]);
            self.set_param(i, b"#iwc", TYPE_INTEGER, vec![iwc]);
        }
        Ok(())
    }

    pub(super) fn interpolation_steps(
        &self,
        i: usize,
        k: i32,
        count: i32,
    ) -> Result<i32, Unmodelled> {
        let Some(w) = self.waypoints(i) else {
            return Ok(count);
        };
        let (a, b) = self.interpolation_leg(i, &w, k)?;
        let d = distance2d(a.0.wrapping_sub(b.0), a.1.wrapping_sub(b.1));
        let steps = if d == 0 {
            1
        } else {
            match self.long(i, b"spac", TYPE_DISTANCE) {
                Some(0) => 0,
                Some(s) => d / s,
                None => d / 0x200,
            }
        };
        if k > w.len() as i32 {
            PAST_WAYPOINTS_LOG.with(|l| {
                if let Some(l) = l.borrow_mut().as_mut() {
                    l.push(PastWaypointsRead {
                        action: i,
                        k,
                        n: w.len() as i32,
                        a,
                        b,
                        steps,
                        block: self.actions[i]
                            .parameters
                            .iter()
                            .map(|p| {
                                let name = String::from_utf8_lossy(&p.name.0).into_owned();
                                format!("{name}/{}/{}", p.kind, p.count)
                            })
                            .collect(),
                    });
                }
            });
        }
        Ok(steps)
    }

    pub(super) fn interpolation_leg(
        &self,
        i: usize,
        w: &[(i32, i32)],
        k: i32,
    ) -> Result<Leg, Unmodelled> {
        let n = w.len() as i32;
        if k < 1 {
            return Err(Unmodelled::new(
                draw_site::INTERPOLATION_BEFORE_WAYPOINTS,
                format!("interpolated waypoint {k} of {n} (reads before 'wayp')"),
            ));
        }
        let point = |j: i32| match w.get(j as usize) {
            Some(&p) => Ok(p),
            None => self.past_waypoints(i, j - n),
        };
        let a = point(k - 1)?;
        let b = if k == n {
            if self.flag(i, b"loop") { w[0] } else { a }
        } else {
            point(k)?
        };
        Ok((a, b))
    }

    pub(super) fn past_waypoints(&self, i: usize, j: i32) -> Result<(i32, i32), Unmodelled> {
        let past = |why: &str| {
            Unmodelled::new(
                draw_site::INTERPOLATION_BEFORE_WAYPOINTS,
                format!(
                    "map action {} (#{i}): waypoint {j} past the end of 'wayp' reads {why}",
                    self.actions[i].identifier
                ),
            )
        };
        let (a, p) = self
            .iterate(i, 0, Some(tag(b"wayp")), Some(TYPE_POINT))
            .into_iter()
            .next()
            .ok_or_else(|| past("without 'wayp'"))?;
        let want = 8 * (j as usize + 1);
        let mut bytes: Vec<Option<u8>> = Vec::with_capacity(want + 16);
        for q in &self.actions[a].parameters[p + 1..] {
            if bytes.len() >= want {
                break;
            }
            let header = i32::from(q.kind as u16) | (i32::from(q.count) << 16);
            bytes.extend(header.to_le_bytes().map(Some));
            bytes.extend(tag(&q.name.0).to_le_bytes().map(Some));
            let width = mandrake_tag::map_action::PARAMETER_TYPE_WIDTHS[q.kind as usize];
            let scalar = width / MapActionParameter::scalars_per_element(q.kind);
            let start = bytes.len();
            for v in &q.values {
                bytes.extend(v.to_le_bytes()[..scalar].iter().map(|&b| Some(b)));
            }
            while !(bytes.len() - start).is_multiple_of(4) {
                bytes.push(None);
            }
        }
        let word = |at: usize| -> Result<i32, Unmodelled> {
            let w = bytes
                .get(at..at + 4)
                .ok_or_else(|| past("past the block"))?;
            let mut b = [0u8; 4];
            for (to, from) in b.iter_mut().zip(w) {
                *to = from.ok_or_else(|| past("a parameter's padding"))?;
            }
            Ok(i32::from_le_bytes(b))
        };
        Ok((word(want - 8)?, word(want - 4)?))
    }

    pub(super) fn interpolated_point(
        &self,
        i: usize,
        k: i32,
        j: i32,
        count: i32,
    ) -> Result<(i32, i32), Unmodelled> {
        let t = if count != 0 { (j << 8) / count } else { 0 };
        let Some(w) = self.waypoints(i) else {
            return Err(Unmodelled::new(
                draw_site::INTERPOLATION_WITHOUT_WAYPOINTS,
                "interpolation without 'wayp'",
            ));
        };
        let (a, b) = self.interpolation_leg(i, &w, k)?;
        let t = i32::from(t as i16);
        Ok((
            a.0 + (((b.0 - a.0) * t) >> 8),
            a.1 + (((b.1 - a.1) * t) >> 8),
        ))
    }

    pub(super) fn interpolated_target(
        &self,
        i: usize,
        wpi: i32,
        iwi: i32,
        iwc: i32,
        n: i32,
        looped: bool,
    ) -> Result<PlatoonTarget, Unmodelled> {
        let point = self.interpolated_point(i, wpi, iwi, iwc)?;
        let facing = if wpi == 1 && iwi == 0 {
            let next = if iwc > 1 {
                self.interpolated_point(i, 1, 1, iwc)?
            } else if n > 1 {
                self.interpolated_point(i, 2, 0, iwc)?
            } else if looped {
                self.interpolated_point(i, 1, 0, iwc)?
            } else {
                self.interpolated_point(i, n, 0, iwc)?
            };
            arctangent(next.0 - point.0, next.1 - point.1)
        } else {
            let (k, j) = if iwi - 1 < 0 {
                (wpi - 1, iwc - 1)
            } else {
                (wpi, iwi - 1)
            };
            let prev = self.interpolated_point(i, k, j, iwc)?;
            arctangent(point.0 - prev.0, point.1 - prev.1)
        };
        Ok(PlatoonTarget { point, facing })
    }

    pub(super) fn test_squad_for_elimination(
        &mut self,
        s: usize,
        ctx: &mut MapActionContext,
    ) -> Result<(), Unmodelled> {
        if self.subjects(s, ctx, 0x7e).is_empty() {
            self.succeed(s, ctx)?;
        }
        Ok(())
    }

    pub(super) fn test_actions_for_success(&self, ids: &[i32], all: bool) -> bool {
        for &id in ids {
            let Some(j) = self.index_of(id) else {
                continue;
            };
            let ok = self.actions[j].flags & FLAG_SUCCEEDED != 0;
            if ok && !all {
                return true;
            }
            if !ok && all {
                return false;
            }
        }
        all
    }

    pub(super) fn set_platoon_state(
        &mut self,
        p: usize,
        state: Option<usize>,
        ctx: &mut MapActionContext,
    ) -> Result<(), Unmodelled> {
        if self.actions[p].tag != tag(b"plat") {
            return Ok(());
        }
        match state {
            None => self.set_param(p, b"#cst", TYPE_ACTIONS, vec![]),
            Some(t) => {
                self.set_param(t, b"#sub", TYPE_INTEGER, vec![-1]);
                let id = self.id_of(t);
                self.set_param(p, b"#cst", TYPE_ACTIONS, vec![id]);
                self.reset_platoon(p, ctx)?;
            }
        }
        Ok(())
    }

    pub(super) fn platoon_orders(
        &mut self,
        p: usize,
        t: PlatoonTarget,
        ctx: &mut MapActionContext,
    ) -> Result<(), Unmodelled> {
        if self.actions[p].tag != tag(b"plat") {
            return Ok(());
        }
        let Some(pc) = self.indexed_point(p, b"cent", 0) else {
            return Ok(());
        };
        let Some(pf) = self.indexed(p, b"faci", 4, 0) else {
            return Ok(());
        };
        let Some(squads) = self
            .find(p, 3, b"#squ", Some(TYPE_ACTIONS))
            .map(|q| q.values.clone())
        else {
            return Ok(());
        };
        for s in squads {
            let Some(s) = self.index_of(s) else {
                continue;
            };
            if self.actions[s].tag != tag(b"squa") {
                self.succeed(s, ctx)?;
                continue;
            }
            let subjects = self.subjects(s, ctx, 0x7e);
            if subjects.is_empty() {
                self.succeed(s, ctx)?;
                continue;
            }
            let sf = self.indexed(s, b"faci", 4, 0).unwrap_or(0);
            let (Some(sc), Some(form)) = (
                self.indexed_point(s, b"cent", 0),
                self.indexed(s, b"form", TYPE_INTEGER, 0),
            ) else {
                self.succeed(s, ctx)?;
                continue;
            };
            let r = rotate_point2d(sc, pc, (pf as u16).wrapping_sub(t.facing));
            let dest = (r.0 - pc.0 + t.point.0, r.1 - pc.1 + t.point.1);
            let header = MovementHeader {
                flags: 0x18,
                formation: form as i16,
                facing: t.facing.wrapping_add(sf as u16),
            };
            let id = self.id_of(s);
            ctx.world.movement_command(&subjects, &[dest], header, id)?;
        }
        Ok(())
    }

    pub(super) fn platoon_engagement(
        ctx: &mut MapActionContext,
        center: (i32, i32),
        team: i16,
        inner: i32,
        outer: i32,
        state: i32,
    ) -> Result<i32, Unmodelled> {
        if ctx.world.spatial_groups.is_empty() {
            return Ok(0);
        }
        let mut best = i32::MAX;
        let mut found = false;
        for g in &ctx.world.spatial_groups {
            if g.team == team || ctx.world.teams_are_allied(team, g.team) {
                continue;
            }
            let d = distance2d(center.0 - g.center.0, center.1 - g.center.1) - i32::from(g.radius);
            if !found || best > d {
                best = d;
                found = true;
            }
        }
        if outer <= best {
            return Ok(0);
        }
        let d = best - inner;
        if d < 0 {
            return Ok(3);
        }
        if d > 0x1fff {
            return Ok(0);
        }
        if state == 3 {
            return Ok(3);
        }
        let r = i32::from(ctx.rng.draw(draw_site::PLATOON_ENGAGEMENT_DISTANCE));
        if outer - inner == 0 {
            return Err(Unmodelled::new(
                draw_site::PLATOON_ENGAGEMENT_BAND_ZERO,
                "'radi' band 0 (division by zero)",
            ));
        }
        Ok(if 0x4000 - ((d << 14) / (outer - inner)) > r {
            3
        } else {
            0
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn platoon_charge(
        ctx: &mut MapActionContext,
        subjects: &[usize],
        center: (i32, i32),
        team: i16,
        outer: i32,
        state: i32,
        charge: bool,
    ) -> Result<(i32, Option<usize>), Unmodelled> {
        let w = &ctx.world;
        if w.spatial_groups.is_empty() {
            return Ok((0, None));
        }
        let charging = state == 3 && charge;
        let mut best: Option<(usize, i32, i32, bool)> = None;
        for (k, g) in w.spatial_groups.iter().enumerate() {
            if g.team == team || w.teams_are_allied(team, g.team) {
                continue;
            }
            let d = distance2d(center.0 - g.center.0, center.1 - g.center.1) - i32::from(g.radius);
            let e = d - i32::from(g.range);
            if charging {
                if best.is_none_or(|b| e < b.2) {
                    best = Some((k, d, e, true));
                }
                continue;
            }
            let flag = w.monster_definitions[g.definition].flags & 0x80 != 0;
            if !flag && e >= 0 {
                continue;
            }
            if best.is_none_or(|b| b.2 > e) {
                best = Some((k, d, e, flag));
            }
        }
        let Some((k, d, _, flag)) = best else {
            return Ok((0, None));
        };
        if outer <= d {
            return Ok((0, None));
        }
        let g = &w.spatial_groups[k];
        let ours = subjects.iter().fold(0i32, |a, &m| {
            a.wrapping_add(i32::from(
                w.monster_definitions[w.monsters[m].definition].spatial_group_strength,
            ))
        });
        let a = arctangent(center.0 - g.center.0, center.1 - g.center.1);
        let mut theirs = i32::from(g.strength);
        if crate::engine_rng::angular_difference(g.facing, a) >= 0x4001 {
            theirs >>= 1;
        }
        let ratio = if theirs != 0 {
            (ours << 16) / theirs
        } else {
            i32::MAX
        };
        let fallback = if flag { 1 } else { 2 };
        let reach = i32::from(g.range >> 1) + 2 * i32::from(g.radius);
        let dist = distance2d(g.center.0 - center.0, g.center.1 - center.1);
        if dist >= reach && !charging && obstructing_group(w, center, k, team) {
            return Ok((fallback, Some(k)));
        }
        if state != 3 {
            let r = i32::from(ctx.rng.draw(draw_site::PLATOON_CHARGE_DISTANCE));
            if r >= ratio - 0xc000 {
                return Ok((fallback, Some(k)));
            }
        }
        if ratio > 0xc000 || flag {
            return Ok((3, Some(k)));
        }
        Ok((fallback, Some(k)))
    }
}

pub(super) fn obstructing_group(w: &EngineWorld, p: (i32, i32), group: usize, team: i16) -> bool {
    let groups = &w.spatial_groups;
    let g = &groups[group];
    let (dx, dy) = (p.0.wrapping_sub(g.center.0), p.1.wrapping_sub(g.center.1));
    let a0 = arctangent(dx, dy);
    let d0 = dx.wrapping_mul(dx).wrapping_add(dy.wrapping_mul(dy));
    groups.iter().enumerate().any(|(k, h)| {
        if w.monster_definitions[h.definition].field_1b6 != 0
            || k == group
            || h.team == team
            || w.teams_are_allied(team, h.team)
            || h.team != g.team
        {
            return false;
        }
        let (ex, ey) = (p.0.wrapping_sub(h.center.0), p.1.wrapping_sub(h.center.1));
        let d = ex
            .wrapping_mul(ex)
            .wrapping_add(ey.wrapping_mul(ey))
            .wrapping_sub(i32::from(h.radius));
        d0 > d && crate::engine_rng::angular_difference(a0, arctangent(ex, ey)) <= 0x1fff
    })
}
