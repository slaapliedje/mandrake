use super::*;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TestUnitsState {
    pub most_subjects: i16,
    pub vitality_at_start: i32,
}

pub(super) fn clos_band_draw(
    rng: &mut EngineRng,
    site: u32,
    inner: i32,
    outer: i32,
    dist: i32,
) -> bool {
    let r = i32::from((rng.draw(site) >> 8) as u8);
    let q = ((i32::from((outer - dist) as i16) << 8) / (outer - inner)) as i16;
    r < i32::from(q)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubjectThresholds {
    pub ammunition: i32,
    pub mana: i32,
    pub experience: i32,
    pub charges: Option<i32>,
    pub height: Option<i32>,
    pub selected: bool,
    pub taunting: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SubjectFacts {
    pub ammunition: i8,
    pub experience: u8,
    pub flying_height: i16,
    pub mana: i16,
    pub max_mana: i16,
    pub charges: i16,
    pub selected: bool,
    pub mode: u8,
}

impl SubjectThresholds {
    pub fn read(
        mode: i16,
        gameplay: i32,
        has: impl Fn(&[u8; 4]) -> bool,
        long: impl Fn(&[u8; 4], i16) -> Option<i32>,
    ) -> Option<Self> {
        let selected = has(b"sele") && mode == 2;
        let taunting = has(b"taun");
        let mut t = SubjectThresholds {
            ammunition: -1,
            mana: -1,
            experience: -1,
            charges: None,
            height: None,
            selected,
            taunting,
        };
        if let Some(v) = long(b"ammo", TYPE_INTEGER) {
            t.ammunition = v;
        } else if let Some(v) = long(b"mana", 8) {
            t.mana = v;
        } else if let Some(v) = long(b"exp>", TYPE_INTEGER) {
            t.experience = v;
        } else if let Some(v) = (gameplay > game_options::GAMEPLAY_1_5_1)
            .then(|| long(b"chr>", TYPE_INTEGER))
            .flatten()
        {
            t.charges = Some(v);
        } else if let Some(v) = (gameplay > game_options::GAMEPLAY_1_5_1)
            .then(|| long(b"hei>", TYPE_INTEGER))
            .flatten()
        {
            t.height = Some(v);
        } else if !selected && !taunting {
            return None;
        }
        Some(t)
    }

    pub fn pass(&self, subjects: &[SubjectFacts], gameplay: i32) -> bool {
        let mut ok = true;
        if subjects.is_empty() {
            return gameplay < 0x6af && !self.taunting;
        }
        let mut taunting = false;
        for s in subjects {
            if let Some(v) = self.charges
                && i32::from(s.charges) <= v
            {
                ok = false;
            }
            if i32::from(s.ammunition) <= self.ammunition {
                ok = false;
            }
            if i32::from(s.experience) <= self.experience {
                ok = false;
            }
            if let Some(v) = self.height
                && i32::from(s.flying_height) <= v
            {
                ok = false;
            }
            if s.max_mana != 0
                && (i32::from(s.mana) << 16).wrapping_div(i32::from(s.max_mana)) <= self.mana
            {
                ok = false;
            }
            if self.selected && !s.selected {
                ok = false;
            }
            if s.mode == 3 {
                taunting = true;
            }
        }
        ok && !(self.taunting && !taunting)
    }
}

pub fn devi_moved(vitality_at_start: i32, mean: i32, threshold: i32) -> bool {
    vitality_at_start.wrapping_sub(mean).wrapping_abs() > threshold
}

impl MapActions {
    pub fn test_units_state(&self, i: usize) -> Option<TestUnitsState> {
        self.glo.get(&i).copied()
    }

    pub(super) fn test_units_terrain(
        &self,
        i: usize,
        subjects: &[usize],
        world: &EngineWorld,
    ) -> bool {
        let Some(p) = self.find(i, 0, b"terr", Some(TYPE_INTEGER)) else {
            return true;
        };
        let mut allowed = [false; 16];
        let mut any_valid = false;
        for &v in &p.values[..p.count as usize] {
            if let Ok(idx) = usize::try_from(v)
                && idx < 16
            {
                allowed[idx] = true;
                any_valid = true;
            }
        }
        if !any_valid || subjects.is_empty() {
            return true;
        }
        let has_cells =
            world.cells.width > 0 && world.cells.height > 0 && !world.cells.flags.is_empty();
        for &m in subjects {
            let (x, y) = world.monsters[m].position;
            let terrain = if has_cells {
                world.cells.terrain_type(x, y)
            } else {
                0
            };
            if terrain >= 16 || !allowed[terrain] {
                return false;
            }
        }
        true
    }

    pub fn test_units(&mut self, i: usize, ctx: &mut MapActionContext) -> Result<u32, Unmodelled> {
        let w = &*ctx.world;
        let repo = self.has(i, b"repo");
        let igin = self.has(i, b"igin");
        let mut state = self.glo.get(&i).copied().unwrap_or_default();
        let mut glo = state.most_subjects;
        let mut subjects: Vec<usize> = match self.long(i, b"team", TYPE_INTEGER) {
            Some(team) => w
                .monsters
                .iter()
                .enumerate()
                .filter(|(_, m)| m.identifier != 0 && i32::from(m.team as i8) == team)
                .map(|(k, _)| k)
                .take(0x190)
                .collect(),
            None => self.subjects(i, ctx, 0x190),
        };
        if subjects.len() as i16 > glo {
            glo = subjects.len() as i16;
        }
        let mut ok = true;
        let gameplay = w.formation_globals.gameplay_version;
        if self.flag(i, b"_tfl") && w.game_options & game_options::TFL == 0 {
            ok = false;
        }
        if self.flag(i, b"clmp") && w.game_options & game_options::ANTI_CLUMP == 0 {
            ok = false;
        }
        let same = self.flag(i, b"same");
        if self.flag(i, b"diff") || same {
            let enemies: Vec<usize> = self
                .combined(i, b"enem", TYPE_MONSTERS, 0x190)
                .into_iter()
                .filter_map(|id| w.monster_index_by_identifier(id as u16))
                .collect();
            if same {
                if subjects.len() != enemies.len() || !subjects.iter().all(|s| enemies.contains(s))
                {
                    ok = false;
                }
            } else if !subjects.iter().any(|s| enemies.contains(s)) {
                ok = false;
            }
        }
        if gameplay > game_options::GAMEPLAY_1_5_1
            && gameplay <= game_options::GAMEPLAY_1_7_1
            && !self.test_units_terrain(i, &subjects, w)
        {
            ok = false;
        }
        let mon = |m: usize| &w.monsters[m];
        if let Some(poly) = self.find(i, 0, b"poly", Some(TYPE_POINT)) {
            let v: Vec<(i32, i32)> = poly
                .values
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&[x, y]| (x, y))
                .collect();
            let closed = self.has(i, b"clpo");
            subjects.retain(|&m| {
                (!igin || mon(m).flags_8 & 4 == 0)
                    && point_in_polygon(mon(m).position, &v, closed) != repo
            });
        }
        if let Some(radi) = self.find(i, 0, b"radi", Some(TYPE_POINT)) {
            let p0 = (radi.values[0], radi.values[1]);
            let radius = match radi.count {
                1 => self.indexed(i, b"crad", TYPE_DISTANCE, 0).unwrap_or(0),
                2 => distance2d(p0.0 - radi.values[2], p0.1 - radi.values[3]),
                _ => 0,
            };
            subjects.retain(|&m| {
                let o = mon(m);
                if o.object.no_shape || (igin && o.flags_8 & 4 != 0) {
                    return false;
                }
                let d = distance2d(o.position.0 - p0.0, o.position.1 - p0.1);
                (d >= radius) == repo
            });
        }
        subjects.retain(|&m| mon(m).flags & 0x4000_0000 == 0);
        if gameplay > game_options::GAMEPLAY_1_7_1 && !self.test_units_terrain(i, &subjects, w) {
            ok = false;
        }
        if let Some(fwan) = self.indexed_point(i, b"fwan", 0) {
            if subjects.is_empty() {
                if gameplay > game_options::GAMEPLAY_1_7_1 {
                    ok = false;
                }
            } else {
                for &m in &subjects {
                    let pos = mon(m).position;
                    let last_wp = w
                        .pending_orders
                        .iter()
                        .rev()
                        .find(|o| {
                            o.monster == m && !(o.waypoints.len() == 1 && o.waypoints[0] == pos)
                        })
                        .map(|o| o.waypoints.iter().take(4).next_back().copied())
                        .unwrap_or_else(|| {
                            w.movers
                                .get(m)
                                .and_then(Option::as_ref)
                                .and_then(|mv| mv.waypoints.last().copied())
                        });
                    let near = last_wp.is_some_and(|(wx, wy)| {
                        distance2d(fwan.0.wrapping_sub(wx), fwan.1.wrapping_sub(wy)) <= 0x600
                    });
                    if !near {
                        ok = false;
                    }
                }
            }
        }
        let por_lt = self.indexed(i, b"por<", TYPE_FIXED, 0);
        let por_gt = self.indexed(i, b"por>", TYPE_FIXED, 0);
        if por_lt.is_some() || por_gt.is_some() {
            let mut team0_power = 0i32;
            let mut team1_power = 0i32;
            for &m in &subjects {
                let o = mon(m);
                let strength =
                    i32::from(w.monster_definitions[o.definition].spatial_group_strength);
                match o.team as u8 {
                    0 => team0_power = team0_power.wrapping_add(strength),
                    1 => team1_power = team1_power.wrapping_add(strength),
                    _ => {}
                }
            }
            let ratio = if team1_power == 0 {
                i32::MAX
            } else {
                team0_power.wrapping_shl(16).wrapping_div(team1_power)
            };
            if por_lt.is_some_and(|v| v < ratio) {
                ok = false;
            }
            if por_gt.is_some_and(|v| v > ratio) {
                ok = false;
            }
        }
        let count = subjects.len() as i32;
        if let Some(v) = self.indexed(i, b"___>", TYPE_INTEGER, 0)
            && count <= v
        {
            ok = false;
        }
        if let Some(v) = self.indexed(i, b"___<", TYPE_INTEGER, 0)
            && count >= v
        {
            ok = false;
        }
        if let Some(v) = self.indexed(i, b"___=", TYPE_INTEGER, 0)
            && count != v
        {
            ok = false;
        }
        let thresholds = SubjectThresholds::read(
            w.mode,
            w.formation_globals.gameplay_version,
            |name| self.flag(i, name),
            |name, kind| self.indexed(i, name, kind, 0),
        );
        if let Some(t) = thresholds {
            let mut facts = Vec::with_capacity(subjects.len());
            for &m in &subjects {
                let o = mon(m);
                let c = w.combat(m);
                let charges = if t.charges.is_some() {
                    w.monster_artifact_charges(m)?
                } else {
                    0
                };
                facts.push(SubjectFacts {
                    ammunition: c.ammunition as i8,
                    experience: c.experience,
                    flying_height: o.flying_height,
                    mana: c.mana,
                    max_mana: w.monster_definitions[o.definition].ai.word(0x214),
                    charges,
                    selected: w.local_selection.contains(&o.identifier),
                    mode: o.mode,
                });
            }
            if !t.pass(&facts, w.formation_globals.gameplay_version) {
                ok = false;
            }
        }
        let gt = self.indexed(i, b">vit", TYPE_FIXED, 0);
        let lt = self.indexed(i, b"<vit", TYPE_FIXED, 0);
        let devi = self.indexed(i, b"devi", TYPE_FIXED, 0);
        let gt_pow = self.indexed(i, b">pow", TYPE_FIXED, 0);
        let lt_pow = self.indexed(i, b"<pow", TYPE_FIXED, 0);
        if gt.is_some() || lt.is_some() || devi.is_some() || gt_pow.is_some() || lt_pow.is_some() {
            let mut sum = 0i32;
            let mut sum_pow = 0i32;
            for &m in &subjects {
                let o = mon(m);
                let def = &w.monster_definitions[o.definition];
                let max = def.object_vitality;
                if max != 0 {
                    sum = sum
                        .wrapping_add((i32::from(o.object.vitality as i16) << 16) / i32::from(max));
                }
                sum_pow = sum_pow.wrapping_add(i32::from(def.spatial_group_strength));
            }
            let (mean, mean_pow) = if glo == 0 {
                (0, 0)
            } else {
                let divisor = i32::from(glo) as u32;
                (
                    ((sum as u32) / divisor) as i32,
                    ((sum_pow as u32).wrapping_shl(16) / divisor) as i32,
                )
            };
            if gt.is_some_and(|v| v >= mean) {
                ok = false;
            }
            if lt.is_some_and(|v| v <= mean) {
                ok = false;
            }
            if let Some(threshold) = devi {
                if self.actions[i].flags & 0x100 != 0 {
                    state.vitality_at_start = mean;
                    ok = false;
                } else if !devi_moved(state.vitality_at_start, mean, threshold) {
                    ok = false;
                }
            }
            if gt_pow.is_some_and(|v| v >= mean_pow) {
                ok = false;
            }
            if lt_pow.is_some_and(|v| v <= mean_pow) {
                ok = false;
            }
        }
        let hold = self.long(i, b"hold", TAG_NAME);
        let holi = self.long(i, b"holi", TAG_NAME);
        if let Some(first) = hold.or(holi) {
            let gameplay = w.formation_globals.gameplay_version;
            let mut value = first;
            let mut carrying = 0;
            for &m in &subjects {
                let counted = if w.combat(m).carried != -1 {
                    w.carried_projectile(m)
                        .is_some_and(|p| i32::from_be_bytes(p.0) == value)
                } else {
                    hold.is_some() && gameplay > game_options::GAMEPLAY_1_7_2 && value == -1
                };
                if counted {
                    carrying += 1;
                    continue;
                }
                if let Some(v) = holi {
                    value = v;
                    let inventory = &w.combat(m).inventory;
                    if gameplay > game_options::GAMEPLAY_1_7_2 && value == -1 {
                        if inventory.len == 0 {
                            carrying += 1;
                        }
                    } else {
                        for &o in inventory.objects() {
                            let Some(p) = w
                                .projectiles
                                .iter()
                                .find(|p| p.object.index == i32::from(o))
                            else {
                                return Err(Unmodelled::new(
                                    draw_site::TEST_UNITS_HOLDING_OBJECT_NOT_PROJECTILE,
                                    format!(
                                        "test_units 'holi': monster {}: inventory object {o} \
                                         isn't a projectile's at rest",
                                        w.monsters[m].identifier
                                    ),
                                ));
                            };
                            if p.object.kind == 4 && i32::from_be_bytes(p.definition.0) == value {
                                carrying += 1;
                                break;
                            }
                        }
                    }
                }
            }
            if carrying == 0 || (self.flag(i, b"_all") && carrying != subjects.len()) {
                ok = false;
            }
        }
        if self.flag(i, b"user") {
            ok = subjects.iter().any(|&m| mon(m).flags & 0x0800_0000 != 0);
        }
        let d = i32::from(ctx.world.difficulty);
        if self
            .indexed(i, b">dif", TYPE_INTEGER, 0)
            .is_some_and(|v| d < v)
        {
            ok = false;
        }
        if self
            .indexed(i, b"<dif", TYPE_INTEGER, 0)
            .is_some_and(|v| d > v)
        {
            ok = false;
        }
        if self
            .indexed(i, b"=dif", TYPE_INTEGER, 0)
            .is_some_and(|v| d != v)
        {
            ok = false;
        }
        if self
            .indexed(i, b"diff", TYPE_INTEGER, 0)
            .is_some_and(|v| d < v)
        {
            ok = false;
        }
        if let Some(clos) = self.find(i, 0, b"clos", Some(TYPE_DISTANCE)) {
            let inner = clos.values[0];
            let outer = if clos.count > 1 {
                clos.values[1]
            } else {
                inner + 1
            };
            let listed = self.combined(i, b"enem", TYPE_MONSTERS, 0x190);
            let scan_all = listed.is_empty();
            let enemies: Vec<usize> = listed
                .into_iter()
                .filter_map(|id| w.monster_index_by_identifier(id as u16))
                .collect();
            ok = false;
            'subjects: for &s in &subjects {
                let sp = mon(s).position;
                if scan_all {
                    for o in &w.monsters {
                        if o.identifier == 0
                            || o.flags & 0x4000_0000 != 0
                            || o.team == mon(s).team
                            || (igin && o.flags_8 & 4 != 0)
                        {
                            continue;
                        }
                        let dist = distance2d(o.position.0 - sp.0, o.position.1 - sp.1);
                        if outer <= dist {
                            continue;
                        }
                        if inner < dist
                            && !clos_band_draw(
                                ctx.rng,
                                draw_site::TEST_UNITS_CLOSE_BAND,
                                inner,
                                outer,
                                dist,
                            )
                        {
                            continue;
                        }
                        if w.monster_definitions[o.definition].ai.class != 5 {
                            ok = true;
                            break 'subjects;
                        }
                    }
                    continue;
                }
                for &e in &enemies {
                    if igin && mon(e).flags_8 & 4 != 0 {
                        continue;
                    }
                    let ep = mon(e).position;
                    let dist = distance2d(ep.0 - sp.0, ep.1 - sp.1);
                    if outer <= dist {
                        continue;
                    }
                    let site = if igin {
                        draw_site::TEST_UNITS_ENEMY_IGNORING_INVISIBLE
                    } else {
                        draw_site::TEST_UNITS_ENEMY
                    };
                    if inner >= dist || clos_band_draw(ctx.rng, site, inner, outer, dist) {
                        ok = true;
                        break 'subjects;
                    }
                }
            }
        }
        state.most_subjects = glo;
        self.glo.insert(i, state);
        Ok(if ok { 2 } else { 0 })
    }
}
