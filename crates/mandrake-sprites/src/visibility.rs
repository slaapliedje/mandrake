//! What each team can see (the original's visibility stencils) and the minimap's blips: the
//! GPU-free half of the client's minimap, which unit animation needs too.

pub const VISIBILITY_STENCILS: [(i32, i32); 4] = [(20, 22), (26, 28), (10, 12), (36, 38)];

pub const M3_VISIBILITY_STENCILS: [(i32, i32); 3] = [(19, 23), (25, 29), (9, 11)];

#[derive(Debug, Clone, PartialEq, Eq)]
struct StencilRow {
    x_offset: i32,
    count: i32,
    words: Vec<u32>,
}

fn build_stencil(inner: i32, outer: i32) -> Vec<StencilRow> {
    (-outer..=outer)
        .map(|dy| {
            let w_out = isqrt((outer + 1) * (outer + 1) - dy * dy).min(outer);
            let w_in = if dy < inner && -inner < dy {
                isqrt((inner + 1) * (inner + 1) - dy * dy).min(inner)
            } else {
                0
            };
            let count = 2 * w_out + 1;
            let mut words = Vec::new();
            let mut shift = 0;
            for dx in -w_out..=w_out {
                let v = if w_in != 0 && -w_in <= dx && dx <= w_in {
                    3
                } else {
                    1
                };
                if shift == 0 {
                    words.push(v);
                    shift = 2;
                } else {
                    *words.last_mut().unwrap() |= v << shift;
                    shift += 2;
                    if shift >= 32 {
                        shift = 0;
                    }
                }
            }
            StencilRow {
                x_offset: outer - w_out,
                count: if w_out < -w_out { 0 } else { count },
                words,
            }
        })
        .collect()
}

pub fn isqrt(v: i32) -> i32 {
    mandrake_math::engine::isqrt(v.max(0) as u32) as i32
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VisibilityMonster {
    pub used: bool,
    pub flag_8_2: bool,
    pub flag_7_40: bool,
    pub class: i16,
    pub stencil: i16,
    pub marker_flag_8: bool,
    pub team: i16,
    pub object_flag_80: bool,
    pub position: (i32, i32),
}

#[derive(Debug, Clone)]
pub struct Visibility {
    width: i32,
    height: i32,
    stencils: Vec<Vec<StencilRow>>,
    stencil_radii: Vec<i32>,
    accumulating: Vec<u32>,
    pub visible: Vec<u32>,
    pub explored: Vec<u32>,
    /// Counts the commits that added explored cells: a copy of `explored` is up to date while
    /// this is unchanged (comparing the grids cost ~0.5 ms a tick on the V4).
    explored_rev: u64,
    pub center: (i16, i16),
    sum: (i32, i32),
    count: u16,
}

impl Visibility {
    pub fn new(width: i32, height: i32) -> Self {
        Self::with_stencils(width, height, &VISIBILITY_STENCILS)
    }

    pub fn with_stencils(width: i32, height: i32, stencils: &[(i32, i32)]) -> Self {
        let words = (width * height / 4 / 4).max(0) as usize;
        Self {
            width,
            height,
            stencils: stencils.iter().map(|&(i, o)| build_stencil(i, o)).collect(),
            stencil_radii: stencils.iter().map(|&(_, o)| o).collect(),
            accumulating: vec![0; words],
            visible: vec![0; words],
            explored: vec![0; words],
            explored_rev: 0,
            center: (0, 0),
            sum: (0, 0),
            count: 0,
        }
    }

    pub fn reset_accumulating(&mut self) {
        self.accumulating.fill(0);
        self.reset_counters();
    }

    pub fn rasterize_cell(&mut self, stencil: usize, x: i32, y: i32) {
        self.rasterize(stencil, x, y);
    }

    pub fn commit_frame(&mut self, center_override: Option<(i16, i16)>) {
        if self.count == 0 {
            self.reset_counters();
            return;
        }
        if let Some(c) = center_override {
            self.center = c;
        } else {
            let n = self.count as i16 as i32;
            self.center = ((self.sum.0 / n) as i16, (self.sum.1 / n) as i16);
        }
        self.add_explored();
        std::mem::swap(&mut self.accumulating, &mut self.visible);
        self.accumulating.fill(0);
        self.reset_counters();
    }

    fn word_index(&self, x: i32, y: i32) -> usize {
        (((self.width as i16) >> 4) as i32 * y + (x >> 4)) as usize
    }

    pub fn is_visible(&self, x: i32, y: i32) -> bool {
        visible_cell_bits(&self.visible, (self.width, self.height), x, y) & 1 != 0
    }

    #[inline]
    pub fn is_explored(&self, x: i32, y: i32) -> bool {
        visible_cell_bits(&self.explored, (self.width, self.height), x, y) & 1 != 0
    }

    pub fn view_on_explored_cell(&self, x: i32, y: i32, facing: u16) -> bool {
        let trig = mandrake_math::engine::trig_tables();
        let along = ((i32::from(facing) + 0x20) >> 6 & 0x3ff) as usize;
        let across = ((i32::from(facing) + 0x4020) >> 6 & 0x3ff) as usize;
        let (c0, s0) = (i32::from(trig.cosine[along]), i32::from(trig.sine[along]));
        let (c1, s1) = (i32::from(trig.cosine[across]), i32::from(trig.sine[across]));
        [
            (0x3c00, -0x1e00),
            (0x3c00, 0x1e00),
            (0xc00, 0xe00),
            (0xc00, -0xe00),
        ]
        .into_iter()
        .any(|(ahead, side)| {
            let cx = ((c0 * ahead + c1 * side) >> 14) + x;
            let cy = ((s0 * ahead + s1 * side) >> 14) + y;
            self.explored_inner((cx >> 9) as i16, (cy >> 9) as i16)
        })
    }

    fn explored_inner(&self, x: i16, y: i16) -> bool {
        let (x, y) = (i32::from(x), i32::from(y));
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return false;
        }
        self.explored
            .get(self.word_index(x, y))
            .is_some_and(|w| w >> (2 * (x & 15)) & 2 != 0)
    }

    fn rasterize(&mut self, stencil: usize, x: i32, y: i32) {
        self.sum.0 += x;
        self.sum.1 += y;
        self.count = self.count.wrapping_add(1);
        let Some(rows) = self.stencils.get(stencil) else {
            return;
        };
        let radius = self.stencil_radii[stencil];
        let (x0, mut cy) = (x - radius, y - radius);
        for k in 0..rows.len() {
            let row = &self.stencils[stencil][k];
            if cy >= 0 && cy < self.height && row.count > 0 {
                let mut left = row.count;
                let mut src_pos = 0i32;
                let mut src_word = 0usize;
                let mut cx = row.x_offset + x0;
                let mut dst = self.word_index(cx, cy) as isize;
                while left > 0 {
                    let dbit = cx & 0xf;
                    let sbit = src_pos & 0xf;
                    let n = left.min(16).min(16 - dbit);
                    let w0 = row.words.get(src_word).copied().unwrap_or(0);
                    let mut bits = (w0 >> (2 * sbit as u32)).wrapping_shl(2 * dbit as u32);
                    if 16 - sbit <= n {
                        src_word += 1;
                        if 16 - sbit != n {
                            let w1 = row.words.get(src_word).copied().unwrap_or(0);
                            bits |= w1.wrapping_shl((2 * dbit + 2 * (16 - sbit)) as u32);
                        }
                    }
                    if cx >= 0 && cx < self.width {
                        let mask = (u32::MAX >> (32 - 2 * n) as u32).wrapping_shl(2 * dbit as u32);
                        if let Some(d) = self.accumulating.get_mut(dst as usize) {
                            *d |= bits & mask;
                        }
                    }
                    left -= n;
                    src_pos += n;
                    cx += n;
                    dst += 1;
                }
            }
            cy += 1;
        }
    }

    fn swap(&mut self, game_options: u32) {
        let option_4 = game_options & mandrake_common::game_options::LIMITED_VISIBILITY != 0;
        if self.count == 0 && option_4 {
            self.reset_counters();
            return;
        }
        if self.count != 0 {
            let n = self.count as i16 as i32;
            self.center = ((self.sum.0 / n) as i16, (self.sum.1 / n) as i16);
        }
        self.add_explored();
        std::mem::swap(&mut self.accumulating, &mut self.visible);
        let fill = if option_4 { 0 } else { u32::MAX };
        self.accumulating.fill(fill);
        self.reset_counters();
    }

    /// Adds the cells seen this frame to the explored ones.
    fn add_explored(&mut self) {
        let mut added = 0;
        for (e, a) in self.explored.iter_mut().zip(&self.accumulating) {
            added |= *a & !*e;
            *e |= *a;
        }
        if added != 0 {
            self.explored_rev += 1;
        }
    }

    /// Changes each time cells are added to `explored`.
    pub fn explored_rev(&self) -> u64 {
        self.explored_rev
    }

    fn reset_counters(&mut self) {
        self.sum = (0, 0);
        self.count = 0;
    }

    fn rasterize_monster(&mut self, m: &VisibilityMonster, local_team: i16) {
        if !m.used || m.flag_8_2 || m.class == 5 || m.stencil == -1 {
            return;
        }
        if !m.marker_flag_8 {
            if m.flag_7_40 {
                return;
            }
            if m.team != local_team && local_team != -1 {
                return;
            }
        }
        let stencil = if m.object_flag_80 { 2 } else { m.stencil };
        if !(0..4).contains(&stencil) {
            return;
        }
        self.rasterize(stencil as usize, m.position.0 >> 9, m.position.1 >> 9);
    }

    pub fn build_initial(
        &mut self,
        monsters: &[VisibilityMonster],
        local_team: i16,
        game_options: u32,
    ) {
        *self = Self::new(self.width, self.height);
        for _ in 0..2 {
            self.swap(game_options);
            for m in monsters {
                self.rasterize_monster(m, local_team);
            }
        }
    }

    pub fn update(
        &mut self,
        time: i32,
        monsters: &[VisibilityMonster],
        local_team: i16,
        game_options: u32,
    ) {
        let first = (time & 0x3f) as usize;
        self.update_due(
            time,
            monsters.iter().skip(first).step_by(SEER_PERIOD),
            local_team,
            game_options,
        );
    }

    /// `update` with only the monsters whose turn it is at `time`
    /// (`visibility_monsters_due`).
    pub fn update_due<'a>(
        &mut self,
        time: i32,
        due: impl Iterator<Item = &'a VisibilityMonster>,
        local_team: i16,
        game_options: u32,
    ) {
        if time & 0x3f == 0 {
            self.swap(game_options);
        }
        for m in due {
            self.rasterize_monster(m, local_team);
        }
    }
}

#[inline]
pub fn visible_cell_bits(visible: &[u32], mesh: (i32, i32), col: i32, row: i32) -> u32 {
    if col < 0 || row < 0 || col >= mesh.0 || row >= mesh.1 {
        return 0;
    }
    let word = ((mesh.0 as i16) >> 4) as i32 * row + (col >> 4);
    visible
        .get(word as usize)
        .map_or(0, |w| w >> ((col * 2) & 0x1e))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectVisibility {
    pub drawn: bool,
    pub full: bool,
}

pub fn local_object_visibility(
    flags: u32,
    kind: u8,
    bits: u32,
    game_type: i16,
    gameplay_version: i32,
) -> ObjectVisibility {
    if flags & 0x2000_0200 != 0 {
        return ObjectVisibility {
            drawn: false,
            full: false,
        };
    }
    let (mut drawn, mut full) = (true, true);
    if flags & 0x400_0000 != 0 {
        drawn = bits & 1 != 0;
        full = false;
        if bits & 2 != 0 && flags & 0x1000_0000 == 0 {
            drawn = true;
            full = true;
        }
    }
    if kind == 6
        && (game_type != 3 || gameplay_version <= mandrake_common::game_options::GAMEPLAY_1_5_1)
    {
        drawn = true;
        full = true;
    }
    ObjectVisibility { drawn, full }
}

const UNCLAIMED_TEAM_COLORS: [[u16; 3]; 8] = [
    [0, 0xffff, 0],
    [0xffff, 0, 0],
    [0, 0, 0],
    [0, 0, 0],
    [0xffff, 0xffff, 0],
    [0, 0, 0xffff],
    [0xffff, 0xffff, 0],
    [0xffff, 0, 0],
];

pub fn team_blip_colors(claimed: &[Option<[u16; 3]>]) -> Vec<[u16; 3]> {
    claimed
        .iter()
        .enumerate()
        .map(|(team, c)| match c {
            Some(c) => *c,
            None => UNCLAIMED_TEAM_COLORS
                .get(team)
                .copied()
                .unwrap_or([0, 0, 0]),
        })
        .collect()
}

pub const BLIP_COLORS: [[u8; 3]; 6] = [
    [0xff, 0xff, 0],
    [0, 0, 0xff],
    [0xff, 0xff, 0],
    [0xff, 0, 0],
    [0, 0xff, 0],
    [0xff, 0, 0],
];

pub const OUTLINE_COLOR: [u8; 3] = BLIP_COLORS[0];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlipTable {
    pub shading: Vec<u32>,
    pub index: [u8; 20],
}

impl BlipTable {
    pub fn color(&self, k: usize) -> Option<[u8; 3]> {
        let i = *self.index.get(k)?;
        let c = *self.shading.get(i as usize)?;
        Some([(c >> 16) as u8, (c >> 8) as u8, c as u8])
    }
}

pub fn free_blip_colors(
    pixels: &mut [u8],
    color_table: &mut [[u16; 4]],
    team_colors: Option<&[[u16; 3]]>,
) -> BlipTable {
    let mut shading: Vec<u32> = (0..256)
        .map(|i| {
            color_table.get(i).map_or(0, |c| {
                (u32::from(c[0] >> 8) << 16) | (u32::from(c[1] >> 8) << 8) | u32::from(c[2] >> 8)
            })
        })
        .collect();
    shading[0] = 0;
    let n = team_colors.map_or(6, |t| t.len() + 4);
    let mut index = [0xffu8; 20];
    let mut counts = [0i32; 256];
    for &p in pixels.iter() {
        counts[p as usize] += 1;
    }
    for slot in index.iter_mut().take(n.min(20)) {
        let (mut best, mut low) = (-1i32, i32::MAX);
        for (i, &c) in counts.iter().enumerate() {
            if c < low {
                low = c;
                best = i as i32;
            }
        }
        if best < 0 {
            break;
        }
        let freed = best as usize;
        counts[freed] = i32::MAX;
        *slot = freed as u8;
        let Some(old) = color_table.get(freed).copied() else {
            continue;
        };
        color_table[freed] = [0, 0, 0, 0];
        let mut nearest = -1i32;
        let mut dist = 0i32;
        for (i, c) in color_table.iter().enumerate() {
            let dr = (old[0] as i32 - c[0] as i32) >> 4;
            let dg = (old[1] as i32 - c[1] as i32) >> 4;
            let db = (old[2] as i32 - c[2] as i32) >> 4;
            let d = 2 * dr * dr + 5 * dg * dg + db * db;
            if nearest == -1 || d < dist {
                nearest = i as i32;
                dist = d;
            }
        }
        for p in pixels.iter_mut().filter(|p| **p as usize == freed) {
            *p = nearest as u8;
        }
    }
    for (k, &i) in index.iter().enumerate().take(n.min(20)) {
        let c = match team_colors {
            Some(t) if k >= 4 => {
                let c = t[k - 4];
                [(c[0] >> 8) as u8, (c[1] >> 8) as u8, (c[2] >> 8) as u8]
            }
            _ => BLIP_COLORS[k.min(5)],
        };
        shading[i as usize] = (u32::from(c[0]) << 16) | (u32::from(c[1]) << 8) | u32::from(c[2]);
    }
    BlipTable { shading, index }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BlipMonster {
    pub used: bool,
    pub flag_7_40: bool,
    pub flag_7_10: bool,
    pub flag_9_10: bool,
    pub flag_9_20: bool,
    pub team: i16,
    pub owner: i16,
    pub definition_flags: u32,
    pub class: i16,
    pub object: i32,
    pub object_flags: u32,
    pub object_33: u8,
    pub position: (i32, i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlipRules {
    pub mode: i16,
    pub game_type: i16,
    pub game_options: u32,
    pub local_team: i16,
    pub local_player: i16,
    pub team_mode: bool,
    pub solo_replay: bool,
    pub allied_selectable: bool,
    pub alliances: mandrake_sim::ally::AllianceView,
}

fn evaluate_for_selection(m: &BlipMonster, rules: &BlipRules) -> i32 {
    let mut e = 0;
    if rules.alliances.teams_are_allied(rules.local_team, m.team) {
        let owned = (m.owner == rules.local_player) as i32;
        e = if rules.allied_selectable {
            owned * 4 + 1
        } else {
            owned * 5
        };
        if m.flag_7_10 || rules.mode == 0 {
            e &= !1;
        }
        e |= 2;
    }
    if m.flag_9_10 || m.class == 5 {
        e = if m.definition_flags & 0x200_0000 == 0 {
            e & !1
        } else {
            e & !3
        };
    }
    e
}

pub fn blip_type(m: &BlipMonster, rules: &BlipRules, visible: &dyn Fn(i32, i32) -> bool) -> i16 {
    if !m.used || m.flag_7_40 {
        return -1;
    }
    let mut t: i16 = -1;
    if m.class != 5 {
        let e = evaluate_for_selection(m, rules);
        let ambient = m.flag_9_10;
        if ambient {
            t = if m.definition_flags & 0x200_0000 != 0 {
                5
            } else {
                2
            };
            if m.definition_flags & 0x1_0000 != 0 && !(rules.game_type == 12 && m.flag_9_20) {
                t = -1;
            }
        } else if e & 2 != 0 || rules.alliances.teams_are_allied(m.team, rules.local_team) {
            t = if e & 4 != 0 && !m.flag_7_10 { 4 } else { 1 };
        } else {
            let red = rules.game_options & mandrake_common::game_options::SHOW_ENEMY != 0
                || (rules.mode == 0 && !rules.solo_replay);
            if red && m.object_flags & 0x800_0080 == 0 && m.object_33 != 6 {
                t = 5;
            }
        }
        if t != -1 && rules.team_mode {
            t = m.team + 4;
        }
        if rules.game_options & mandrake_common::game_options::LIMITED_VISIBILITY != 0
            && !(rules.alliances.teams_are_allied(m.team, rules.local_team)
                && m.team != rules.local_team)
        {
            let (cx, cy) = (m.position.0 >> 9, m.position.1 >> 9);
            if !visible(cx, cy) {
                t = -1;
            }
        }
    }
    if rules.mode == 1 && rules.local_team == -1 {
        t = m.team + 4;
    }
    if rules.game_type == 12 && m.flag_9_20 {
        t = 2;
    }
    t
}

/// Each monster looks once in this many ticks.
const SEER_PERIOD: usize = 64;

/// The sim's monsters as visibility sees them.
pub fn visibility_monsters(
    world: &mandrake_sim::engine_rng::EngineWorld,
) -> Vec<VisibilityMonster> {
    (0..world.monsters.len())
        .map(|i| visibility_monster(world, i))
        .collect()
}

/// The monsters that look at tick `time`, into `out`: the ones `Visibility::update` would take
/// from the whole list.
pub fn visibility_monsters_due(
    world: &mandrake_sim::engine_rng::EngineWorld,
    time: i32,
    out: &mut Vec<VisibilityMonster>,
) {
    out.clear();
    out.extend(
        ((time & 0x3f) as usize..world.monsters.len())
            .step_by(SEER_PERIOD)
            .map(|i| visibility_monster(world, i)),
    );
}

fn visibility_monster(
    world: &mandrake_sim::engine_rng::EngineWorld,
    i: usize,
) -> VisibilityMonster {
    let m = &world.monsters[i];
    let def = world.monster_definitions.get(m.definition);
    VisibilityMonster {
        used: m.identifier != 0,
        flag_8_2: m.flags_8 & 2 != 0,
        flag_7_40: m.flags & 0x4000_0000 != 0,
        class: def.map_or(0, |d| d.field_1b6),
        stencil: def.map_or(-1, |d| d.ai.word(0x1f0)),
        marker_flag_8: world.combat(i).marker_flags & 8 != 0,
        team: m.team,
        object_flag_80: m.object.flags & 0x80 != 0,
        position: m.position,
    }
}

pub fn local_team(world: &mandrake_sim::engine_rng::EngineWorld) -> i16 {
    world.local_team()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pre_myth_951_isqrt(v: i32) -> i32 {
        if v <= 0 {
            return 0;
        }
        let mut r = (v as f64).sqrt() as i32;
        while r * r > v {
            r -= 1;
        }
        while (r + 1) * (r + 1) <= v {
            r += 1;
        }
        let rem = v - r * r;
        if r < rem { r + 1 } else { r }
    }

    #[test]
    fn explored_rev_moves_only_when_cells_are_added() {
        let mut v = Visibility::new(64, 64);
        let r0 = v.explored_rev();
        v.commit_frame(None);
        assert_eq!(v.explored_rev(), r0, "nothing seen");
        v.rasterize_cell(0, 20, 20);
        v.commit_frame(None);
        let r1 = v.explored_rev();
        assert_ne!(r1, r0, "new cells");
        assert!(v.is_explored(20, 20));
        v.rasterize_cell(0, 20, 20);
        v.commit_frame(None);
        assert_eq!(v.explored_rev(), r1, "the same cells again");
        v.rasterize_cell(0, 50, 50);
        v.commit_frame(None);
        assert_ne!(v.explored_rev(), r1, "more cells");
    }

    #[test]
    fn isqrt_matches_the_old_copy() {
        const TOP: i64 = 46340 * 46340;
        for k in 0i64..46340 {
            for v in [k * k, k * k + k, k * k + k + 1]
                .into_iter()
                .flat_map(|v| [v - 1, v, v + 1])
                .filter(|&v| v < TOP)
            {
                let v = v as i32;
                assert_eq!(isqrt(v), pre_myth_951_isqrt(v), "isqrt({v})");
            }
        }
        for v in [i32::MIN, -1_000_000, -1, 0] {
            assert_eq!(isqrt(v), pre_myth_951_isqrt(v), "isqrt({v})");
        }
    }

    #[test]
    #[ignore = "exhaustive, 2^31 inputs"]
    fn isqrt_matches_the_old_copy_everywhere() {
        const TOP: i32 = 46340 * 46340;
        let threads = std::thread::available_parallelism().map_or(8, |n| n.get()) as i32;
        std::thread::scope(|s| {
            for t in 0..threads {
                s.spawn(move || {
                    for v in (t..TOP).step_by(threads as usize) {
                        assert_eq!(isqrt(v), pre_myth_951_isqrt(v), "isqrt({v})");
                    }
                });
            }
        });
    }

    #[test]
    fn stencils_have_the_engine_radii() {
        let s = build_stencil(20, 22);
        assert_eq!(s.len(), 45);
        let mid = &s[22];
        assert_eq!((mid.x_offset, mid.count), (0, 45));
        let cell = |r: &StencilRow, i: i32| (r.words[(i / 16) as usize] >> (2 * (i % 16))) & 3;
        assert_eq!(cell(mid, 0), 1);
        assert_eq!(cell(mid, 1), 1);
        assert_eq!(cell(mid, 2), 3);
        assert_eq!(cell(mid, 22), 3);
        assert_eq!(cell(mid, 44), 1);
        assert_eq!(isqrt(45), 7);
        assert_eq!(isqrt(672), 26);
        assert_eq!(isqrt(42), 6);
        assert_eq!((s[0].x_offset, s[0].count), (15, 15));
        assert!((0..15).all(|i| cell(&s[0], i) == 1));
    }
}
