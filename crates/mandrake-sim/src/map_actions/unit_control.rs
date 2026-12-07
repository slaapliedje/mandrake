use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct VisibilityMode {
    pub(super) visible: i16,
    pub(super) invisible: i16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct UnitControlMasks {
    pub(super) and_8: u32,
    pub(super) or_8: u32,
    pub(super) and_4: u32,
    pub(super) or_4: u32,
}

impl UnitControlMasks {
    pub(super) fn new(gameplay: i32, flag: impl Fn(&[u8; 4]) -> Option<bool>) -> Self {
        let mut m = UnitControlMasks {
            and_8: !0,
            or_8: 0,
            and_4: !0,
            or_4: 0,
        };
        if let Some(on) = flag(b"user") {
            m.and_4 &= !0x800_0000;
            m.or_4 |= if on { 0x800_0000 } else { 0 };
        }
        let set_8 = |m: &mut Self, name: &[u8; 4], bit: u32| {
            if let Some(on) = flag(name) {
                m.and_8 &= !bit;
                m.or_8 |= if on { bit } else { 0 };
            }
        };
        set_8(&mut m, b"dnat", 8);
        set_8(&mut m, b"cnba", 0x10);
        if gameplay > 0x708 {
            set_8(&mut m, b"ngtf", 0x800);
            set_8(&mut m, b"hdcf", 0x2000);
            set_8(&mut m, b"mamb", 0x1000);
        }
        if flag(b"igno") == Some(false) {
            m.and_8 &= !2;
            if gameplay > game_options::GAMEPLAY_1_3 && m.or_8 & 8 == 0 {
                m.and_8 &= !8;
            }
        }
        m
    }
}

impl MapActions {
    pub(super) fn general_command(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        let subjects = self.subjects(i, ctx, 0x190);
        if subjects.is_empty() {
            return Ok(0);
        }
        let Some(kind) = self.indexed(i, b"type", TYPE_INTEGER, 0) else {
            return Ok(0);
        };
        let id = self.id_of(i);
        for chunk in subjects.chunks(0x7e) {
            ctx.world
                .general_command(chunk, kind as u16, id as i16, ctx.rng, ctx.time)?;
        }
        Ok(2)
    }

    pub(super) fn visibility_mode(&self, i: usize, gameplay: i32) -> VisibilityMode {
        let mut mode = if self.has(i, b"blam") {
            1
        } else if self.has(i, b"moen") {
            0
        } else {
            -1
        };
        if self.has(i, b"tain") {
            mode = 2;
        }
        let invisible = if self.has(i, b"fade") { 3 } else { mode };
        let visible = if self.has(i, b"fade") && gameplay > game_options::GAMEPLAY_1_5_1 {
            3
        } else {
            mode
        };
        VisibilityMode { visible, invisible }
    }

    pub(super) fn raise_subject_markers(
        &self,
        i: usize,
        subjects: &[i32],
        ctx: &mut MapActionContext,
    ) -> Result<Option<i16>, Unmodelled> {
        let Some(p) = self.find(i, 0, b"heig", Some(TYPE_DISTANCE)) else {
            return Ok(None);
        };
        let (from, to) = (p.values[0], p.values.get(1).copied());
        let range = to.filter(|&to| p.count > 1 && to != from);
        let mut height = -1i16;
        for &id in subjects {
            if !ctx.world.has_unit_marker(id as i16)? {
                continue;
            }
            let amount = match range {
                Some(to) => from.wrapping_add(
                    i32::from(ctx.rng.draw(draw_site::UNIT_CONTROL_RAISE_MARKERS))
                        % to.wrapping_sub(from),
                ),
                None => from,
            };
            let (x, y, z) = ctx.world.raise_unit_marker(id as i16, amount);
            if ctx.world.formation_globals.gameplay_version > game_options::GAMEPLAY_1_3 {
                let ground = ctx
                    .world
                    .mesh_height(x, y, mandrake_tag::MeshHeightMode::Surface);
                height = z.wrapping_sub(ground) as i16;
            }
        }
        Ok((height != -1).then_some(height))
    }

    pub fn unit_control_action(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        self.unit_control(i, ctx)
    }

    pub(super) fn unit_control(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        for (a, p) in self.iterate(i, ITER_EMPTY, None, None) {
            let name = self.actions[a].parameters[p].name;
            if !UNIT_CONTROL_PARAMETERS.iter().any(|n| **n == name.0)
                && !is_framework_parameter(name.0)
            {
                return Err(Unmodelled::new(
                    draw_site::UNIT_CONTROL_PARAMETER_NOT_IMPLEMENTED,
                    format!(
                        "map action {} (#{i}, 'ctrl'): parameter '{name}' not implemented",
                        self.actions[i].identifier
                    ),
                ));
            }
        }
        let subjects = self.combined(i, b"subj", TYPE_MONSTERS, 0x190);
        let height = self.raise_subject_markers(i, &subjects, ctx)?;
        let mode = self.visibility_mode(i, ctx.world.formation_globals.gameplay_version);
        if self.has(i, b"visi") {
            let reinforcements = self.has(i, b"rein");
            for &id in &subjects {
                let shown =
                    ctx.world
                        .make_monster_visible(id as i16, mode.visible, ctx.rng, ctx.time)?;
                if let (Some(m), Some(h)) = (shown, height) {
                    ctx.world.monsters[m].flying_height = h;
                }
                if reinforcements
                    && let Some(m) = shown
                    && ctx.world.monsters[m].team == ctx.world.local_team()
                {
                    ctx.world
                        .game
                        .game_sound_requests
                        .push(crate::game_state::GAME_SOUND_UNIT_GAINED);
                }
            }
        }
        if self.has(i, b"invi") {
            for &id in &subjects {
                ctx.world.make_monster_invisible_with_mode(
                    id as i16,
                    mode.invisible,
                    ctx.rng,
                    ctx.time,
                )?;
            }
        }
        let monsters: Vec<usize> = subjects
            .iter()
            .filter_map(|&id| ctx.world.monster_index_by_identifier(id as u16))
            .collect();
        if self.has(i, b"elim")
            && let Some(&first) = monsters.first()
        {
            let team = ctx.world.monsters[first].team;
            ctx.world.eliminate_team(team, Some(ctx.rng))?;
            return Ok(2);
        }
        if let Some(p) = self.find(i, 0, b"proj", Some(TYPE_OBJECTS)) {
            for (&m, &object) in monsters.iter().zip(&p.values) {
                ctx.world
                    .give_object_to_monster(m, object as i16, ctx.rng)?;
            }
        }
        let flag = |name: &[u8; 4]| {
            self.find(i, 0, name, None)
                .map(|p| p.values.first().copied().unwrap_or(0) & 0xff != 0)
        };
        let gameplay = ctx.world.formation_globals.gameplay_version;
        let masks = UnitControlMasks::new(gameplay, flag);
        let igno = flag(b"igno");
        for &m in &monsters {
            let mon = &mut ctx.world.monsters[m];
            mon.flags_8 = mon.flags_8 & masks.and_8 | masks.or_8;
            mon.flags = mon.flags & masks.and_4 | masks.or_4;
            if let Some(on) = igno {
                ctx.world.set_monster_uncontrollable(m, on)?;
            }
        }
        if let Some(on) = flag(b"unco") {
            for &m in &monsters {
                let mon = &mut ctx.world.monsters[m];
                if on {
                    mon.flags_8 |= 0x8_0002;
                } else {
                    mon.flags_8 &= !0x8_0002;
                }
                if gameplay > game_options::GAMEPLAY_1_6 {
                    ctx.world.set_monster_uncontrollable(m, on)?;
                } else if on {
                    ctx.world.monsters[m].flags |= 0x1000_0000;
                } else {
                    ctx.world.monsters[m].flags &= !0x1000_0000;
                }
            }
        }
        if self.find(i, ITER_EMPTY, b"remo", Some(TYPE_FLAG)).is_some() {
            for (k, &m) in monsters.iter().enumerate() {
                ctx.world.delete_monster_carried_object_unit_control(m, k)?;
            }
        }
        if let Some(from) = self.indexed(i, b"hefr", 8, 0) {
            let range = self
                .indexed(i, b"hefr", 8, 1)
                .map_or(0, |to| to.wrapping_sub(from))
                >> 8;
            let from = from >> 8;
            for &m in &monsters {
                let share = if range > 0 {
                    (i32::from(ctx.rng.draw(draw_site::UNIT_CONTROL_RANGE)).wrapping_mul(range)
                        >> 16)
                        .wrapping_add(from)
                } else {
                    from
                };
                let object = &mut ctx.world.monsters[m].object;
                object.vitality = i32::from((share.wrapping_mul(object.max_vitality) >> 8) as i16);
            }
        }
        if let Some(ammo) = self.long(i, b"ammo", TYPE_INTEGER) {
            for &m in &monsters {
                let c = ctx.world.combat_mut(m);
                c.byte_8d |= 0x80;
                c.ammunition = ammo as u8;
            }
        }
        if gameplay > game_options::GAMEPLAY_1_3
            && let Some(tag) = self.indexed(i, b"swit", 7, 0)
        {
            for &m in &monsters {
                ctx.world.unit_control_switch(m, tag, ctx.rng)?;
            }
        }
        if gameplay > game_options::GAMEPLAY_1_3
            && let Some(add) = self.long(i, b"amm+", TYPE_INTEGER)
        {
            for &m in &monsters {
                let c = ctx.world.combat_mut(m);
                let sum = (c.ammunition as i8).wrapping_add(add as i8);
                c.ammunition = sum.max(0) as u8;
                c.byte_8d |= 0x80;
            }
        }
        if gameplay > game_options::GAMEPLAY_1_5_1
            && let Some(add) = self.long(i, b"exp+", TYPE_INTEGER)
        {
            for &m in &monsters {
                let c = ctx.world.combat_mut(m);
                c.experience = i32::from(c.experience).wrapping_add(add).clamp(0, 255) as u8;
                c.byte_8d |= 2;
            }
        }
        if gameplay > game_options::GAMEPLAY_1_3 {
            if let Some(amount) = self.long(i, b"mana", TYPE_FIXED) {
                let mut mana = if amount <= 0 { 0 } else { amount >> 8 };
                for &m in &monsters {
                    let max_mana = ctx.world.monster_definitions[ctx.world.monsters[m].definition]
                        .ai
                        .word(0x214);
                    if max_mana == 0 {
                        continue;
                    }
                    mana = mana.clamp(0, i32::from(max_mana));
                    ctx.world.combat_mut(m).mana = mana as i16;
                }
            }
            if let Some(amount) = self.long(i, b"lhfr", TYPE_FIXED) {
                let delta = amount >> 8;
                for &m in &monsters {
                    let object = &mut ctx.world.monsters[m].object;
                    let current = i32::from(object.vitality as i16);
                    let max = i32::from(object.max_vitality as i16);
                    object.vitality = i32::from(current.wrapping_sub(delta).min(max).max(1) as i16);
                }
            }
            if let Some(amount) = self.long(i, b"rhfr", TYPE_FIXED) {
                let delta = amount >> 8;
                for &m in &monsters {
                    let object = &mut ctx.world.monsters[m].object;
                    let current = i32::from(object.vitality as i16);
                    let max = i32::from(object.max_vitality as i16);
                    object.vitality = i32::from(current.wrapping_add(delta).min(max).max(1) as i16);
                }
            }
        }
        if let Some(name) = self.long(i, b"nena", TYPE_INTEGER) {
            for &m in &monsters {
                let c = ctx.world.combat_mut(m);
                c.byte_8d |= 1;
                c.name_index = name as i8;
            }
        }
        if let Some(xp) = self.long(i, b"expe", TYPE_INTEGER) {
            for &m in &monsters {
                let c = ctx.world.combat_mut(m);
                c.byte_8d |= 2;
                c.experience = xp as u8;
            }
        }
        if let Some(on) = flag(b"majk") {
            for &m in &monsters {
                ctx.world.set_monster_magical_invisibility(m, on);
            }
        }
        if let Some(on) = flag(b"tran") {
            for &m in &monsters {
                let object = &mut ctx.world.monsters[m].object;
                if on {
                    object.flags |= 0x1000_0000;
                } else {
                    object.flags &= !0x1000_0000;
                }
            }
        }
        if let Some(on) = flag(b"onii") {
            let (kind, other) = if on { (5u8, 6u8) } else { (6, 5) };
            for &m in &monsters {
                let object = &mut ctx.world.monsters[m].object;
                if object.sub_kind == kind {
                    continue;
                }
                object.sub_count = if object.sub_kind == other {
                    30u8.wrapping_sub(object.sub_count)
                } else {
                    0
                };
                object.sub_limit = 30;
                object.sub_kind = kind;
            }
        }
        let kill = self.long(i, b"kill", TYPE_INTEGER);
        if self.has(i, b"dele") && !(gameplay > game_options::GAMEPLAY_1_5_1 && kill.is_some()) {
            let mut actions = Some(std::mem::take(self));
            let r = (|| -> Result<(), Unmodelled> {
                for &m in &monsters {
                    if ctx.world.monsters[m].identifier == 0 {
                        continue;
                    }
                    ctx.world.deleted_by_action_statistics(m);
                    crate::engine_rng::WorldHooks {
                        world: &mut *ctx.world,
                        actions: &mut actions,
                        rng: &mut *ctx.rng,
                        monster: m,
                        time: ctx.time,
                        host: &mut crate::engine_attack::NoHost,
                    }
                    .delete_monster()?;
                }
                Ok(())
            })();
            *self = actions
                .take()
                .expect("map actions restored after ctrl dele");
            r?;
        }
        self.give_subjects_to_player(i, ctx, &monsters)?;
        if gameplay > game_options::GAMEPLAY_1_3
            && let Some(kill) = kill
        {
            self.kill_subjects(i, ctx, &monsters, kill)?;
        }
        if gameplay > game_options::GAMEPLAY_1_5_1
            && let Some(height) = self.long(i, b"smht", TYPE_INTEGER)
        {
            for &m in &monsters {
                let (x, y) = ctx.world.monsters[m].position;
                let ground = i32::from(ctx.world.mesh_height(
                    x,
                    y,
                    mandrake_tag::MeshHeightMode::Surface,
                ) as i16);
                let z = ground.max(height);
                let mon = &mut ctx.world.monsters[m];
                mon.object.z = z;
                mon.flying_height = z.wrapping_sub(ground) as i16;
            }
        }
        Ok(2)
    }

    pub(super) fn kill_subjects(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
        monsters: &[usize],
        kill: i32,
    ) -> Result<(), Unmodelled> {
        let code = if kill != 0 { 0x27 } else { 0x26 };
        let gameplay = ctx.world.formation_globals.gameplay_version;
        let dele = gameplay > game_options::GAMEPLAY_1_5_1 && self.has(i, b"dele");
        let identifier = self.actions[i].identifier;
        let mut actions = Some(std::mem::take(self));
        let r = kill_monsters(ctx, &mut actions, monsters, code, dele, (i, identifier));
        *self = actions
            .take()
            .expect("map actions restored after kill_monsters");
        r
    }
}

pub(super) fn change_owner(
    ctx: &mut MapActionContext,
    m: usize,
    player: i16,
    rename: bool,
) -> Result<(), Unmodelled> {
    let mut mover = ctx.world.movers.get_mut(m).and_then(Option::take);
    let r = crate::engine_rng::WorldHooks {
        world: &mut *ctx.world,
        actions: &mut None,
        rng: &mut *ctx.rng,
        monster: m,
        time: ctx.time,
        host: &mut crate::engine_attack::NoHost,
    }
    .change_monster_owner(mover.as_deref_mut(), player, rename);
    if let Some(slot) = ctx.world.movers.get_mut(m) {
        *slot = mover;
    }
    r
}

pub(super) fn kill_monsters(
    ctx: &mut MapActionContext,
    actions: &mut Option<MapActions>,
    monsters: &[usize],
    code: u8,
    dele: bool,
    (i, identifier): (usize, u16),
) -> Result<(), Unmodelled> {
    for &m in monsters {
        let mon = &ctx.world.monsters[m];
        if mon.identifier == 0 {
            return Err(Unmodelled::new(
                draw_site::UNIT_CONTROL_KILL_DEAD_MONSTER,
                format!(
                    "map action {identifier} (#{i}, 'ctrl'): 'kill' of monster {m}, which is dead"
                ),
            ));
        }
        if dele {
            let f8 = mon.flags_8;
            let hit_points = mon.object.vitality as i16;
            ctx.world.adjust_damage_statistics(
                crate::statistics::UnitRef::NONE,
                m,
                hit_points,
                true,
                f8 & 0x2800,
                f8 & 0x1000,
                true,
            );
        }
        let mon = &ctx.world.monsters[m];
        let point = [mon.position.0, mon.position.1, mon.object.z];
        crate::engine_rng::WorldHooks {
            world: &mut *ctx.world,
            actions,
            rng: &mut *ctx.rng,
            monster: m,
            time: ctx.time,
            host: &mut crate::engine_attack::NoHost,
        }
        .kill_monster_without_damage(code, point, 0x19)?;
    }
    Ok(())
}

impl MapActions {
    pub(super) fn give_subjects_to_player(
        &self,
        i: usize,
        ctx: &mut MapActionContext,
        monsters: &[usize],
    ) -> Result<(), Unmodelled> {
        let count = ctx.world.players.players.len() as i32;
        let mut player = -1;
        if ctx.world.formation_globals.gameplay_version > game_options::GAMEPLAY_1_7_2
            && let Some(p) = self.long(i, b"plyr", TYPE_INTEGER)
            && (0..count).contains(&p)
        {
            player = p;
        }
        let deta = if player == -1 {
            match self.long(i, b"deta", TYPE_INTEGER) {
                Some(n) => n,
                None => return Ok(()),
            }
        } else {
            0
        };
        let stop = |at: u32, what: String| {
            Err(Unmodelled::new(
                at,
                format!(
                    "map action {} (#{i}, 'ctrl'): {what}",
                    self.actions[i].identifier
                ),
            ))
        };
        for &m in monsters {
            let team = ctx.world.monsters[m].team as i8;
            let mut target = player;
            if player == -1 {
                let Some(record) = usize::try_from(team)
                    .ok()
                    .and_then(|t| ctx.world.players.teams.get(t))
                else {
                    return stop(
                        draw_site::UNIT_CONTROL_DETACH_TEAM,
                        format!("'deta' on a subject of team {team}"),
                    );
                };
                let captain = i32::from(record.player);
                if deta == 0 {
                    target = captain;
                } else {
                    let found = (0..count)
                        .filter(|&j| {
                            let pl = &ctx.world.players.players[j as usize];
                            j != captain && pl.team == team && pl.flags & 4 == 0
                        })
                        .nth(usize::try_from(deta - 1).unwrap_or(usize::MAX));
                    match found {
                        Some(j) => {
                            ctx.world.detach_monster(m, j as i16)?;
                            continue;
                        }
                        None => continue,
                    }
                }
            }
            if target >= count {
                continue;
            }
            let Some(record) = usize::try_from(target)
                .ok()
                .and_then(|p| ctx.world.players.players.get(p))
            else {
                return stop(
                    draw_site::UNIT_CONTROL_DETACH_PLAYER,
                    format!("'deta' to player {target}"),
                );
            };
            if record.team == team {
                ctx.world.detach_monster(m, target as i16)?;
            } else {
                change_owner(ctx, m, target as i16, false)?;
            }
        }
        Ok(())
    }
}
