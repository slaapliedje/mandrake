use super::*;

impl MapActions {
    pub(super) fn set_param(&mut self, i: usize, name: &[u8; 4], kind: i16, values: Vec<i32>) {
        let per = MapActionParameter::scalars_per_element(kind);
        let p = MapActionParameter {
            kind,
            count: (values.len() / per) as i16,
            name: FourCC::new(*name),
            values,
        };
        let link = Self::is_link(&p);
        let params = &mut self.actions[i].parameters;
        params.retain(|q| !(q.name.0 == *name && q.kind == kind));
        params.push(p);
        if link {
            self.forget_links();
        }
    }

    pub(crate) fn find_ref(
        &self,
        i: usize,
        flags: u32,
        name: &[u8; 4],
        kind: Option<i16>,
    ) -> Option<ParamRef> {
        self.iterate(
            i,
            (flags & ITER_NO_LINKS) | ITER_EMPTY,
            Some(tag(name)),
            kind,
        )
        .into_iter()
        .find(|&r| {
            let c = self.param(r).count;
            match (flags & 2 != 0, flags & 4 != 0) {
                (true, true) => c != 1,
                (true, false) => true,
                (false, true) => c > 1,
                (false, false) => c > 0,
            }
        })
    }

    pub(super) fn id_of(&self, i: usize) -> i32 {
        i32::from(self.actions[i].identifier as i16)
    }

    pub(super) fn platoon(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        if let Some(r) = self.find_ref(i, 0, b"stat", Some(TYPE_ACTIONS)) {
            let stat = self.param(r).values.clone();
            let k = i32::from(ctx.rng.draw(draw_site::PLATOON_STATE)) % stat.len() as i32;
            let t = self.index_of(stat[k as usize]);
            self.actions[r.0].parameters.remove(r.1);
            if self.actions[i].tag == tag(b"plat") {
                match t {
                    None => self.set_param(i, b"#cst", TYPE_ACTIONS, vec![]),
                    Some(t) => {
                        self.set_param(t, b"#sub", TYPE_INTEGER, vec![-1]);
                        let id = self.id_of(t);
                        self.set_param(i, b"#cst", TYPE_ACTIONS, vec![id]);
                        self.reset_platoon(i, ctx)?;
                    }
                }
            }
        }
        let Some(cst) = self.indexed(i, b"#cst", TYPE_ACTIONS, 0) else {
            return Ok(4);
        };
        let Some(a) = self.index_of(cst) else {
            return Ok(4);
        };
        let id = self.id_of(i);
        self.set_param(a, b"#own", TYPE_ACTIONS, vec![id]);
        self.trigger(a, ctx)?;
        Ok(0)
    }

    pub(super) fn reset_platoon(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<(), Unmodelled> {
        if self.actions[i].tag != tag(b"plat") {
            return Ok(());
        }
        if let Some(r) = self.find_ref(i, 3, b"#squ", Some(TYPE_ACTIONS)) {
            self.actions[r.0].parameters.remove(r.1);
        }
        self.set_param(i, b"#squ", TYPE_ACTIONS, vec![]);
        let Some(init) = self
            .find(i, 0, b"init", Some(TYPE_ACTIONS))
            .map(|p| p.values.clone())
        else {
            return Ok(());
        };
        let id = self.id_of(i);
        for s in init {
            if let Some(a) = self.index_of(s) {
                self.set_param(a, b"#owp", TYPE_ACTIONS, vec![id]);
                self.trigger(a, ctx)?;
            }
        }
        Ok(())
    }

    pub(super) fn squad(
        &mut self,
        i: usize,
        _ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        let Some(owner) = self
            .indexed(i, b"#owp", TYPE_ACTIONS, 0)
            .and_then(|id| self.index_of(id))
        else {
            return Ok(0);
        };
        let Some(r) = self.find_ref(owner, 3, b"#squ", Some(TYPE_ACTIONS)) else {
            return Ok(0);
        };
        let id = self.id_of(i);
        let p = &mut self.actions[r.0].parameters[r.1];
        p.values.push(id);
        p.count += 1;
        Ok(0)
    }

    pub(super) fn lead(&mut self, i: usize, ctx: &mut MapActionContext) -> Result<u32, Unmodelled> {
        let subjects = self.subjects(i, ctx, 0x190);
        let code = self.lead_inner(i, &subjects, ctx)?;
        let list: Option<&[u8; 4]> = match code {
            -1 => return Ok(0),
            0 | 1 => None,
            2 => Some(b"died"),
            3 => Some(b"gone"),
            4 => Some(b"succ"),
            _ => return Ok(0),
        };
        if let Some(name) = list {
            self.activate_listed(i, name, 5, ctx)?;
        }
        Ok(4)
    }

    pub(super) fn activate_listed(
        &mut self,
        i: usize,
        name: &[u8; 4],
        max: usize,
        ctx: &mut MapActionContext,
    ) -> Result<(), Unmodelled> {
        for id in self.combined(i, name, TYPE_ACTIONS, max) {
            let j = self.index_of(id);
            self.activate(j, ctx)?;
        }
        Ok(())
    }

    pub(super) fn lead_inner(
        &mut self,
        i: usize,
        subjects: &[usize],
        ctx: &mut MapActionContext,
    ) -> Result<i32, Unmodelled> {
        if subjects.is_empty() {
            return Ok(1);
        }
        let Some(leader_id) = self.indexed(i, b"lead", TYPE_MONSTERS, 0) else {
            return Ok(0);
        };
        let (Some(mira), Some(dera), Some(mara)) = (
            self.long(i, b"mira", TYPE_DISTANCE),
            self.long(i, b"dera", TYPE_DISTANCE),
            self.long(i, b"mara", TYPE_DISTANCE),
        ) else {
            return Ok(0);
        };
        if mira > dera || dera > mara {
            return Ok(0);
        }
        let Some(kind) = self.long(i, b"type", TYPE_INTEGER) else {
            return Ok(0);
        };
        let w = &*ctx.world;
        let Some(leader) = w.monster_index_by_identifier(leader_id as u16) else {
            return Ok(2);
        };
        let lp = w.monsters[leader].position;
        let n = subjects.len() as i32;
        let mut near = (0, 0);
        let mut best = -1;
        let mut center = (0i32, 0i32);
        for &m in subjects {
            let q = w.monsters[m].position;
            let d = distance2d(q.0 - lp.0, q.1 - lp.1);
            if best == -1 || d < best {
                best = d;
                near = q;
            }
            center.0 = center.0.wrapping_add(q.0 / n);
            center.1 = center.1.wrapping_add(q.1 / n);
        }
        let rata = self.long(i, b"rata", TYPE_DISTANCE).unwrap_or(0x400);
        let pair = |s: &Self, name: &[u8; 4]| match s.find(i, 0, name, Some(TYPE_INTEGER)) {
            Some(p) if p.count == 2 => (p.values[0], p.values[1]),
            _ => (0x78, 0),
        };
        let deby = pair(self, b"deby");
        let debe = pair(self, b"debe");
        let mrbf = self.long(i, b"mrbf", TYPE_DISTANCE).unwrap_or(0xc00);
        let flra = self.long(i, b"flra", TYPE_DISTANCE).unwrap_or(0x400);
        let yect = self.long(i, b"yect", TYPE_INTEGER).unwrap_or(-1);
        let bect = self.long(i, b"bect", TYPE_INTEGER).unwrap_or(-1);
        let mut route = [(0i32, 0i32); 16];
        let count: i32 = match kind {
            0 => match self.waypoints(i) {
                Some(r) if r.len() < route.len() => {
                    route[..r.len()].copy_from_slice(&r);
                    r.len() as i32
                }
                _ => return Ok(0),
            },
            1 => {
                let Some(id) = self.indexed(i, b"mons", TYPE_MONSTERS, 0) else {
                    return Ok(0);
                };
                match w.monster_index_by_identifier(id as u16) {
                    Some(m) => {
                        route[0] = w.monsters[m].position;
                        1
                    }
                    None => return Ok(3),
                }
            }
            2 => {
                let Some(id) = self.indexed(i, b"obje", TYPE_OBJECTS, 0) else {
                    return Ok(0);
                };
                let id = id as i16;
                if id != 0 && w.fade_with_identifier(id) {
                    return Err(Unmodelled::new(
                        draw_site::LEAD_FADE_RECORD_OBJECT,
                        format!("lead: 'obje' names {id}, a fade record's object"),
                    ));
                }
                let mut found = None;
                for o in w.filter_objects() {
                    if id == 0 || o.identifier != id {
                        continue;
                    }
                    if !o.no_shape {
                        found = Some((o.point, false));
                        break;
                    }
                    let carrier = (0..w.monsters.len()).find(|&m| {
                        let mon = &w.monsters[m];
                        mon.identifier != 0
                            && mon.flags & 0x4000_0000 == 0
                            && i32::from(w.combat(m).carried) == o.index
                    });
                    if let Some(m) = carrier {
                        let friendly = w.monsters[m].team == w.monsters[leader].team;
                        found = Some((w.monsters[m].position, friendly));
                        break;
                    }
                }
                match found {
                    Some((_, true)) => return Ok(4),
                    Some((p, false)) => {
                        route[0] = p;
                        1
                    }
                    None => return Ok(3),
                }
            }
            _ => 0,
        };
        let mut code = -1;
        let mut stt = self.long(i, b"#stt", TYPE_INTEGER).unwrap_or(1);
        let mut tye = self.long(i, b"#tye", TYPE_INTEGER).unwrap_or(0);
        let mut yel = self.long(i, b"#yel", TYPE_INTEGER).unwrap_or(yect);
        let mut tbe = self.long(i, b"#tbe", TYPE_INTEGER).unwrap_or(0);
        let mut bec = self.long(i, b"#bec", TYPE_INTEGER).unwrap_or(bect);
        let mut way = self.long(i, b"#way", TYPE_INTEGER).unwrap_or(0);
        let target = usize::try_from(way)
            .ok()
            .and_then(|k| route.get(k).copied())
            .ok_or_else(|| {
                Unmodelled::new(
                    draw_site::LEAD_ROUTE_INDEX_OUTSIDE,
                    "lead route index outside the route",
                )
            })?;
        if distance2d(target.0 - lp.0, target.1 - lp.1) < rata {
            way += 1;
            if way >= count {
                code = 4;
            }
        } else {
            let succeeded = self.actions[i].flags & FLAG_SUCCEEDED != 0;
            let held = if succeeded { 0 } else { stt as i16 as i32 };
            let d = distance2d(near.0 - lp.0, near.1 - lp.1);
            let new = if d < mira || d > mara {
                if way < count {
                    let mut k = way;
                    let mut b =
                        distance2d(near.0 - route[k as usize].0, near.1 - route[k as usize].1);
                    for j in way + 1..count {
                        let e =
                            distance2d(near.0 - route[j as usize].0, near.1 - route[j as usize].1);
                        if e < b {
                            b = e;
                            k = j;
                        }
                    }
                    way = k;
                }
                1
            } else {
                held
            };
            let changed = stt != new;
            stt = new;
            let dest = match new {
                0 => lp,
                1 => closest_point_on_circle(near, dera, target),
                _ => {
                    return Err(Unmodelled::new(
                        draw_site::LEAD_STATE_UNKNOWN,
                        format!("lead state {new}"),
                    ));
                }
            };
            let w = &*ctx.world;
            let team = w.monsters[leader].team;
            let mut enemy: Option<(i32, usize)> = None;
            for (k, m) in w.monsters.iter().enumerate() {
                if m.identifier == 0 || m.flags & 0x4000_0000 != 0 || m.team == team || m.team == -1
                {
                    continue;
                }
                let e = distance2d(dest.0 - m.position.0, dest.1 - m.position.1);
                if enemy.is_none_or(|(b, _)| e < b) {
                    enemy = Some((e, k));
                }
            }
            if let Some((e, k)) = enemy
                && mrbf > e
            {
                let from = w.monsters[k].position;
                let away = closest_point_on_circle(center, -flra, from);
                let id = self.id_of(i);
                ctx.world.order_waypoints(&[leader], &[away], 0, id)?;
                if ctx.time > tye && !(yel != -1 && yel <= 0) {
                    self.activate_listed(i, b"flee", 5, ctx)?;
                    let mut t = 0;
                    if deby.1 > 0 {
                        t = (i32::from(ctx.rng.draw(draw_site::LEAD_DELAY_BY)) * deby.1) >> 16;
                    }
                    tye = t + deby.0 + ctx.time;
                    if yel > 0 {
                        yel -= 1;
                    }
                }
            } else {
                if changed {
                    yel = yect;
                    bec = bect;
                }
                match stt {
                    0 => {
                        if ctx.time > tbe && !(bec != -1 && bec <= 0) {
                            self.activate_listed(i, b"beck", 5, ctx)?;
                            let mut t = 0;
                            if debe.1 > 0 {
                                t = (i32::from(ctx.rng.draw(draw_site::LEAD_DELAY_BETWEEN))
                                    * debe.1)
                                    >> 16;
                            }
                            tbe = t + debe.0 + ctx.time;
                            if bec > 0 {
                                bec -= 1;
                            }
                        }
                    }
                    1 => {
                        let id = self.id_of(i);
                        ctx.world.order_waypoints(&[leader], &[dest], 0, id)?;
                    }
                    _ => {}
                }
            }
        }
        for (name, v) in [
            (b"#stt", stt),
            (b"#tye", tye),
            (b"#yel", yel),
            (b"#tbe", tbe),
            (b"#bec", bec),
            (b"#way", way),
        ] {
            self.set_param(i, name, TYPE_INTEGER, vec![v]);
        }
        Ok(code)
    }

    pub(super) fn movement_command(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        let subjects: Vec<usize> = self
            .subjects(i, ctx, 0x7e)
            .into_iter()
            .filter(|&m| ctx.world.monsters[m].flags & 0x0800_0000 == 0)
            .collect();
        if self.combined(i, b"subj", TYPE_MONSTERS, 0x7e).is_empty() {
            return Ok(0);
        }
        let wayp_ref = self.find_ref(i, 2, b"wayp", Some(TYPE_POINT));
        if let Some(r) = wayp_ref
            && self.has(i, b"clos")
        {
            let c = ctx.world.centerpoint(&subjects);
            let pts: Vec<(i32, i32)> = self
                .param(r)
                .values
                .chunks(2)
                .map(|c| (c[0], c[1]))
                .collect();
            let mut best = 0usize;
            if !pts.is_empty() {
                let mut d = distance2d(c.0 - pts[0].0, c.1 - pts[0].1);
                for (k, p) in pts.iter().enumerate().skip(1) {
                    let e = distance2d(c.0 - p.0, c.1 - p.1);
                    if d > e {
                        d = e;
                        best = k;
                    }
                }
                let p = pts[best];
                let param = &mut self.actions[r.0].parameters[r.1];
                param.values = vec![p.0, p.1];
                param.count = 1;
            }
        }
        let wayp: Vec<(i32, i32)> = wayp_ref
            .map(|r| {
                self.param(r)
                    .values
                    .chunks(2)
                    .map(|c| (c[0], c[1]))
                    .collect()
            })
            .unwrap_or_default();
        if wayp.len() > 4 {
            return Ok(0);
        }
        let mut header = MovementHeader::default();
        if self.has(i, b"cycl") {
            header.flags |= 1;
        } else if self.has(i, b"back") {
            header.flags |= 3;
        }
        if self.has(i, b"prta") {
            header.flags |= 4;
        }
        if let Some(f) = self.indexed(i, b"form", TYPE_INTEGER, 0) {
            header.flags |= 8;
            header.formation = f as i16;
        }
        let obfa: Vec<usize> = self
            .combined(i, b"obfa", TYPE_MONSTERS, 0x7e)
            .into_iter()
            .filter_map(|id| ctx.world.monster_index_by_identifier(id as u16))
            .collect();
        if !obfa.is_empty() {
            let a = ctx.world.centerpoint(&subjects);
            let b = ctx.world.centerpoint(&obfa);
            header.flags |= 0x10;
            header.facing = arctangent(b.0.wrapping_sub(a.0), b.1.wrapping_sub(a.1));
        }
        if let Some(f) = self.indexed(i, b"fifa", 4, 0) {
            header.flags |= 0x10;
            header.facing = f as u16;
        }
        if subjects.is_empty() {
            return Ok(0);
        }
        let id = self.id_of(i);
        ctx.world.movement_command(&subjects, &wayp, header, id)?;
        Ok(0)
    }

    pub(super) fn sniffer_action(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        let Some(case) = self.indexed(i, b"case", TYPE_INTEGER, 0) else {
            return Ok(0);
        };
        let mut flags = 0;
        if !self.has(i, b"nclr") {
            flags |= 1;
        }
        if self.has(i, b"keep") {
            flags |= 2;
        }
        let (mut base, mut range) = (0x96, 0);
        if let Some(t) = self.find(i, 0, b"time", Some(TYPE_INTEGER))
            && t.count == 2
        {
            (base, range) = (t.values[0], t.values[1]);
        }
        let timeout = self.indexed(i, b"inde", TYPE_INTEGER, 0).unwrap_or(0x96);
        let case = case as i16;
        if case == 1 {
            return Ok(if self.overhead_map_state == 2 { 2 } else { 0 });
        }
        self.sniffer = Some(Sniffer {
            case,
            flags: flags | 8,
            action: self.actions[i].identifier as i16,
            delay: base,
            range,
            deadline: ctx.time + timeout,
        });
        Ok(0)
    }

    pub(super) fn sniffer_matched(&mut self, ctx: &mut MapActionContext) -> Result<(), Unmodelled> {
        let Some(s) = self.sniffer else {
            return Ok(());
        };
        if s.flags & 4 == 0
            && let Some(j) = self.index_of(i32::from(s.action))
        {
            self.succeed(j, ctx)?;
        }
        let Some(s) = self.sniffer.as_mut() else {
            return Ok(());
        };
        if s.flags & 1 != 0 {
            s.case = 0;
        }
        if s.flags & 2 == 0 {
            s.flags &= !8;
        }
        s.flags |= 4;
        Ok(())
    }

    pub(super) fn sniffer_time_out(
        &mut self,
        site: u32,
        ctx: &mut MapActionContext,
    ) -> Result<(), Unmodelled> {
        let Some(s) = self.sniffer else {
            return Ok(());
        };
        if s.flags & 8 == 0 || (s.deadline != -1 && ctx.time <= s.deadline) {
            return Ok(());
        }
        if let Some(j) = self.index_of(i32::from(s.action)) {
            self.error(j, ctx)?;
        }
        let r = delay_draw(s.range, site, ctx.rng);
        if let Some(s) = self.sniffer.as_mut() {
            s.deadline = ctx.time + s.delay + r;
        }
        Ok(())
    }

    pub fn handle_command_sniffing(
        &mut self,
        command: &SniffedCommand,
        ctx: &mut MapActionContext,
    ) -> Result<bool, Unmodelled> {
        let case = self.sniffer.map_or(0, |s| s.case);
        if !(0x64..=0xa2).contains(&case) || command.kind() <= 1 {
            return Ok(true);
        }
        let matched = match (case, command) {
            (100..=104, SniffedCommand::General { command }) => *command == case - 100,
            (105..=108, c) => i32::from(c.kind()) == i32::from(case) - 102,
            (109, SniffedCommand::Movement { .. } | SniffedCommand::Target { .. }) => true,
            (109, SniffedCommand::General { command }) => *command == 0,
            (
                150 | 151,
                SniffedCommand::Target {
                    flags,
                    units,
                    targets,
                },
            ) if flags & 2 != 0 => {
                let n = units.len().min(targets.len());
                (units[..n] == targets[..n]) == (case == 150)
            }
            (152, SniffedCommand::Target { flags, .. }) => flags & 2 != 0,
            (160, SniffedCommand::Movement { flags, formation }) => {
                flags & 8 != 0 && *formation == 2
            }
            (161, SniffedCommand::Movement { flags, formation }) => {
                flags & 8 != 0 && *formation == 8
            }
            (162, SniffedCommand::Movement { flags, .. }) => flags & 8 != 0,
            _ => false,
        };
        if matched {
            self.sniffer_matched(ctx)?;
            return Ok(true);
        }
        self.sniffer_time_out(draw_site::SNIFFING_COMMAND_TIME_OUT, ctx)?;
        Ok(false)
    }

    pub fn handle_action_sniffing(
        &mut self,
        action: &InputAction,
        ctx: &mut MapActionContext,
    ) -> Result<bool, Unmodelled> {
        let case = self.sniffer.map_or(0, |s| s.case);
        if !(0x32..=0x37).contains(&case) {
            return Ok(true);
        }
        const WATCHED: [u32; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 0x1e, 0x1f];
        let any = WATCHED.iter().any(|&f| action.flag(f));
        let plain_key = action.key == -1 || (0..=15).contains(&action.key);
        if plain_key && !any {
            return Ok(true);
        }
        let own = match case {
            0x32 => vec![0x1e],
            c => {
                let k = (c - 0x33) as u32 * 2;
                vec![k, k + 1]
            }
        };
        if own.iter().any(|&f| action.flag(f)) {
            self.sniffer_matched(ctx)?;
            return Ok(true);
        }
        self.sniffer_time_out(draw_site::SNIFFING_ACTION_TIME_OUT, ctx)?;
        Ok(false)
    }

    pub(super) fn scan_attack_targets(
        w: &EngineWorld,
        max: usize,
        wanted: impl Fn(&crate::engine_rng::EngineMonster) -> bool,
    ) -> Vec<usize> {
        let mut out = Vec::new();
        for (j, m) in w.monsters.iter().enumerate() {
            if out.len() >= max {
                break;
            }
            if m.identifier == 0 || !wanted(m) {
                continue;
            }
            if m.flags_8 & 0x1004 != 0 || w.combat(j).marker_flags & 8 != 0 {
                continue;
            }
            out.push(j);
        }
        out
    }

    pub fn attack_command(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        let id = self.actions[i].identifier;
        let chrm = self.flag(i, b"chrm");
        let mut subjects = self.subjects(i, ctx, 0x190);
        if !chrm {
            subjects.retain(|&m| ctx.world.monsters[m].flags & 0x0800_0000 == 0);
        }
        if subjects.is_empty() {
            return Ok(4);
        }
        if self.flag(i, b"_all") {
            crate::map_attacks::attack_with_monster_indexes(
                ctx.world,
                &subjects,
                crate::map_attacks::AttackConfig::new(),
            );
            return Ok(2);
        }
        if let Some(q) = self.find(i, 2, b"wayp", Some(TYPE_POINT)) {
            if q.count == 0 {
                return Ok(0);
            }
            let mut flags = 4u16;
            if self.flag(i, b"spec") {
                flags |= 1;
            }
            let n = i32::from(q.count);
            let k = (i32::from(ctx.rng.draw(draw_site::ATTACK_TARGET)) % n) as usize;
            let Some(&[x, y]) = k.checked_mul(2).and_then(|j| q.values.get(j..j + 2)) else {
                return Err(Unmodelled::new(
                    draw_site::ATTACK_TARGET,
                    format!(
                        "map action {id} (#{i}, 'atta'): 'wayp' index {k} out of range (count {})",
                        q.count
                    ),
                ));
            };
            let (_, z) = ctx.world.local_attack_location(x, y, false);
            ctx.world
                .handle_attack_location_command(i32::from(id), &subjects, flags, (x, y, z))?;
            return Ok(2);
        }
        if let Some(q) = self.find(i, 2, b"proj", Some(TYPE_OBJECTS)) {
            if q.count == 0 {
                return Ok(0);
            }
            let flags = u16::from(self.flag(i, b"spec"));
            let n = i32::from(q.count);
            let values = q.values.clone();
            let k = ctx.rng.draw_mod(draw_site::ATTACK_OBJECT_TARGET, n)? as usize;
            let wanted = values.get(k).copied().unwrap_or(0) as i16;
            if wanted != 0 && ctx.world.fade_with_identifier(wanted) {
                return Err(Unmodelled::new(
                    draw_site::ATTACK_FADE_RECORD_OBJECT,
                    format!(
                        "map action {id} (#{i}, 'atta'): 'proj' names {wanted}, a fade record's object"
                    ),
                ));
            }
            let Some(o) = ctx
                .world
                .filter_objects()
                .into_iter()
                .find(|o| wanted != 0 && o.identifier == wanted)
            else {
                return Ok(0);
            };
            ctx.world.handle_attack_location_command(
                i32::from(id),
                &subjects,
                flags,
                (o.point.0, o.point.1, o.z),
            )?;
            return Ok(2);
        }
        let repo = self.flag(i, b"repo");
        let mut targets: Vec<usize> = self
            .combined(i, b"obje", TYPE_MONSTERS, 0x7e)
            .into_iter()
            .filter_map(|t| ctx.world.monster_index_by_identifier(t as u16))
            .collect();
        let max = if ctx.world.formation_globals.gameplay_version < 0x515 {
            0x1e
        } else {
            0x7e
        };
        if let Some(team) = self.long(i, b"team", TYPE_INTEGER) {
            if targets.is_empty() {
                targets = Self::scan_attack_targets(ctx.world, max, |m| i32::from(m.team) == team);
            } else {
                targets.retain(|&t| {
                    let m = &ctx.world.monsters[t];
                    m.flags_8 & 4 == 0 && i32::from(m.team) == team
                });
            }
        }
        if let Some(kind) = self.long(i, b"type", TYPE_INTEGER) {
            if targets.is_empty() {
                let own = subjects.first().map(|&m| ctx.world.monsters[m].team);
                let defs = &ctx.world.monster_definitions;
                targets = Self::scan_attack_targets(ctx.world, max, |m| {
                    i32::from(defs[m.definition].field_1b6) == kind && Some(m.team) != own
                });
            } else {
                targets.retain(|&t| {
                    let m = &ctx.world.monsters[t];
                    let class = ctx.world.monster_definitions[m.definition].field_1b6;
                    m.flags_8 & 4 == 0 && ((kind == 0) == (class == 1))
                });
            }
        }
        if let Some(poly) = self
            .find(i, 0, b"poly", Some(TYPE_POINT))
            .map(|p| p.values.chunks(2).map(|v| (v[0], v[1])).collect::<Vec<_>>())
        {
            let closed = self.flag(i, b"clpo");
            targets.retain(|&t| {
                let m = &ctx.world.monsters[t];
                m.flags_8 & 4 == 0 && point_in_polygon(m.position, &poly, closed) != repo
            });
        }
        if targets.is_empty() {
            return Ok(0);
        }
        if chrm && ctx.world.formation_globals.gameplay_version > game_options::GAMEPLAY_1_5_1 {
            let first = subjects[0];
            let (team, owner) = {
                let m = &ctx.world.monsters[first];
                (m.team, m.owner)
            };
            let mut result = 0;
            for &t in &targets {
                let m = &ctx.world.monsters[t];
                if m.team == team && m.owner == owner {
                    continue;
                }
                let definition = ctx.world.own_definition(t) as i16;
                if !ctx
                    .world
                    .statistics
                    .units
                    .iter()
                    .any(|u| u.owner == owner && u.mons == definition)
                {
                    continue;
                }
                change_owner(ctx, t, owner, true)?;
                result = 2;
            }
            return Ok(result);
        }
        let mut flags = 0u16;
        if self.flag(i, b"dore") {
            flags |= 0x10;
        }
        if self.flag(i, b"clos") {
            flags |= 1;
        }
        if self.flag(i, b"near") {
            flags |= 8;
        } else if self.flag(i, b"spec") {
            flags |= 2;
        }
        for chunk in subjects.chunks(0x7e) {
            crate::map_attacks::handle_target_command(ctx.world, i as i32, flags, chunk, &targets)?;
        }
        Ok(2)
    }

    pub(super) fn game_type_action(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        let types = self.combined(i, b"type", TYPE_INTEGER, 10);
        let mut ok = types.is_empty() || types.contains(&i32::from(ctx.world.game_type));
        let score = self.indexed(i, b"scor", TYPE_INTEGER, 0).unwrap_or(0);
        if let Some(team) = self.indexed(i, b"team", TYPE_INTEGER, 0) {
            ok = false;
            let ties = self.flag(i, b"ties");
            for r in &ctx.world.statistics.team_rankings {
                if r.rank != 0 {
                    continue;
                }
                if i32::from(r.team) == team {
                    if r.score >= score {
                        ok = true;
                    }
                } else if !ties {
                    return Ok(0);
                }
            }
        }
        if let Some(patch) = self.indexed(i, b"patc", TYPE_INTEGER, 0) {
            let gameplay = ctx.world.formation_globals.gameplay_version;
            let mut level = (gameplay - 0x3e8) / 100;
            if gameplay <= 0x709 {
                level = level.max(5);
            }
            if patch > level {
                return Ok(0);
            }
        }
        Ok(if ok { 2 } else { 0 })
    }

    pub(super) fn pick_up_object(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        let subjects = self.subjects(i, ctx, 0x190);
        if subjects.is_empty() {
            return Ok(0);
        }
        let ids = self.combined(i, b"obje", TYPE_OBJECTS, 0x14);
        let objects = ctx.world.filter_objects();
        let mut targets: Vec<(i16, i16)> = Vec::new();
        for &id in &ids {
            let id = id as i16;
            if id != 0 && ctx.world.fade_with_identifier(id) {
                return Err(Unmodelled::new(
                    draw_site::PICK_FADE_RECORD_OBJECT,
                    format!("pick: 'obje' names {id}, a fade record's object"),
                ));
            }
            if let Some(o) = objects
                .iter()
                .find(|o| id != 0 && o.identifier == id && !o.no_shape)
            {
                targets.push((o.index as i16, id));
            }
        }
        if targets.is_empty() {
            return Ok(0);
        }
        let source = i32::from(self.actions[i].identifier as i16);
        for (k, &m) in subjects.iter().enumerate() {
            let (index, identifier) = targets[k % targets.len()];
            ctx.world
                .handle_pick_up_command(source, &[m], index, identifier)?;
        }
        Ok(0)
    }
}
