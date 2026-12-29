use super::*;

#[derive(Default)]
pub struct SceneryIndex {
    fast: std::sync::OnceLock<std::sync::Arc<SceneryCells>>,
    fallback: std::sync::Mutex<Option<std::sync::Arc<SceneryCells>>>,
}

impl Clone for SceneryIndex {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl std::fmt::Debug for SceneryIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SceneryIndex")
    }
}

pub(crate) enum SceneryCellsRef<'a> {
    Borrowed(&'a SceneryCells),
    Owned(std::sync::Arc<SceneryCells>),
}

impl std::ops::Deref for SceneryCellsRef<'_> {
    type Target = SceneryCells;
    fn deref(&self) -> &SceneryCells {
        match self {
            Self::Borrowed(c) => c,
            Self::Owned(c) => c,
        }
    }
}

impl SceneryIndex {
    pub(crate) fn of(&self, scenery: &[EngineScenery]) -> SceneryCellsRef<'_> {
        let fast = self
            .fast
            .get_or_init(|| std::sync::Arc::new(SceneryCells::new(scenery)));
        if fast.len == scenery.len() {
            #[cfg(feature = "identity-checks")]
            assert!(
                fast.made_from
                    .iter()
                    .copied()
                    .eq(scenery.iter().map(SceneryCells::key))
            );
            return SceneryCellsRef::Borrowed(fast);
        }
        SceneryCellsRef::Owned(self.arc_fallback(scenery))
    }

    pub(crate) fn arc(&self, scenery: &[EngineScenery]) -> std::sync::Arc<SceneryCells> {
        let fast = self
            .fast
            .get_or_init(|| std::sync::Arc::new(SceneryCells::new(scenery)));
        if fast.len == scenery.len() {
            #[cfg(feature = "identity-checks")]
            assert!(
                fast.made_from
                    .iter()
                    .copied()
                    .eq(scenery.iter().map(SceneryCells::key))
            );
            return fast.clone();
        }
        self.arc_fallback(scenery)
    }

    pub(super) fn arc_fallback(&self, scenery: &[EngineScenery]) -> std::sync::Arc<SceneryCells> {
        let mut guard = self.fallback.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(c) if c.len == scenery.len() => {
                #[cfg(feature = "identity-checks")]
                assert!(
                    c.made_from
                        .iter()
                        .copied()
                        .eq(scenery.iter().map(SceneryCells::key))
                );
                c.clone()
            }
            _ => {
                let c = std::sync::Arc::new(SceneryCells::new(scenery));
                *guard = Some(c.clone());
                c
            }
        }
    }
}

pub(super) const MONSTER_INDEX_EMPTY: u16 = u16::MAX;
pub(super) const MONSTER_INDEX_NONE_CELL: u32 = u32::MAX;
pub(super) const MONSTER_INDEX_NONE_IMP: u32 = u32::MAX;

type LinkKey = (u64, std::cmp::Reverse<usize>);

#[derive(Default)]
pub(crate) struct MonsterIndex {
    pub(crate) active: bool,
    width: i32,
    height: i32,
    cell_head: Vec<u16>,
    next: Vec<u16>,
    prev: Vec<u16>,
    cell_of: Vec<u32>,
    overflow: Vec<u16>,
    by_object: Vec<u16>,
    def_impassable: Vec<u32>,
    /// The monsters by `cell_link` as `build` last sorted them, and its two scratch lists.
    order: Vec<LinkKey>,
    order_before: Vec<LinkKey>,
    order_changed: Vec<LinkKey>,
    pub(crate) flights_has_solid: bool,
    pub(crate) dormant_has_solid: bool,
    pub(crate) markers_has_solid: bool,
}

impl Clone for MonsterIndex {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl std::fmt::Debug for MonsterIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MonsterIndex")
    }
}

impl MonsterIndex {
    #[inline]
    pub(super) fn cell_idx(&self, cx: i32, cy: i32) -> Option<u32> {
        if cx >= 0 && cy >= 0 && cx < self.width && cy < self.height {
            Some((cy * self.width + cx) as u32)
        } else {
            None
        }
    }

    pub(super) fn push_head(&mut self, cell: u32, m: u16) {
        let head = self.cell_head[cell as usize];
        self.prev[m as usize] = MONSTER_INDEX_EMPTY;
        self.next[m as usize] = head;
        if head != MONSTER_INDEX_EMPTY {
            self.prev[head as usize] = m;
        }
        self.cell_head[cell as usize] = m;
        self.cell_of[m as usize] = cell;
    }

    pub(super) fn unlink(&mut self, i: usize) {
        if i >= self.cell_of.len() {
            return;
        }
        let cell = self.cell_of[i];
        if cell != MONSTER_INDEX_NONE_CELL {
            let p = self.prev[i];
            let n = self.next[i];
            if p != MONSTER_INDEX_EMPTY {
                self.next[p as usize] = n;
            } else {
                self.cell_head[cell as usize] = n;
            }
            if n != MONSTER_INDEX_EMPTY {
                self.prev[n as usize] = p;
            }
            self.prev[i] = MONSTER_INDEX_EMPTY;
            self.next[i] = MONSTER_INDEX_EMPTY;
            self.cell_of[i] = MONSTER_INDEX_NONE_CELL;
        } else if !self.overflow.is_empty() {
            let m = i as u16;
            if let Some(pos) = self.overflow.iter().position(|&x| x == m) {
                self.overflow.remove(pos);
            }
        }
    }

    pub(super) fn clear_by_object(&mut self, object_index: i32, i: usize) {
        if let Ok(o) = usize::try_from(object_index)
            && let Some(slot) = self.by_object.get_mut(o)
            && *slot == i as u16
        {
            *slot = MONSTER_INDEX_EMPTY;
        }
    }

    pub(super) fn move_monster(&mut self, i: usize, cx: i32, cy: i32) {
        if !self.active || i >= self.cell_of.len() {
            return;
        }
        self.unlink(i);
        if let Some(cell) = self.cell_idx(cx, cy) {
            self.push_head(cell, i as u16);
        } else {
            self.overflow.insert(0, i as u16);
        }
    }

    pub(super) fn build(
        &mut self,
        width: i32,
        height: i32,
        monsters: &[EngineMonster],
        def_count: usize,
    ) {
        if monsters.len() >= MONSTER_INDEX_EMPTY as usize || width <= 0 || height <= 0 {
            self.active = false;
            return;
        }
        let grid_len = (width as usize).saturating_mul(height as usize);
        if self.cell_head.len() != grid_len {
            self.cell_head.clear();
            self.cell_head.resize(grid_len, MONSTER_INDEX_EMPTY);
        } else {
            for &c in &self.cell_of {
                if c != MONSTER_INDEX_NONE_CELL && (c as usize) < self.cell_head.len() {
                    self.cell_head[c as usize] = MONSTER_INDEX_EMPTY;
                }
            }
        }
        self.width = width;
        self.height = height;
        self.overflow.clear();
        self.next.clear();
        self.next.resize(monsters.len(), MONSTER_INDEX_EMPTY);
        self.prev.clear();
        self.prev.resize(monsters.len(), MONSTER_INDEX_EMPTY);
        self.cell_of.clear();
        self.cell_of.resize(monsters.len(), MONSTER_INDEX_NONE_CELL);

        // Few monsters change their link in a tick: those keep their order, and only the others
        // are sorted and merged in. (`cell_of` marks the ones kept.)
        const KEPT: u32 = 0;
        std::mem::swap(&mut self.order, &mut self.order_before);
        let cell_of = &mut self.cell_of;
        self.order_before.retain(|&(link, std::cmp::Reverse(i))| {
            let kept = monsters
                .get(i)
                .is_some_and(|m| m.identifier != 0 && m.cell_link == link);
            if kept {
                cell_of[i] = KEPT;
            }
            kept
        });
        self.order_changed.clear();
        let mut max_obj = 0usize;
        for (i, m) in monsters.iter().enumerate() {
            if m.identifier != 0 {
                if self.cell_of[i] == KEPT {
                    self.cell_of[i] = MONSTER_INDEX_NONE_CELL;
                } else {
                    self.order_changed.push((m.cell_link, std::cmp::Reverse(i)));
                }
                if let Ok(o) = usize::try_from(m.object.index)
                    && o > max_obj
                {
                    max_obj = o;
                }
            }
        }
        self.order_changed.sort_unstable();
        self.order.clear();
        let (a, b) = (&self.order_before, &self.order_changed);
        let mut ia = 0;
        for &k in b {
            while ia < a.len() && a[ia] < k {
                self.order.push(a[ia]);
                ia += 1;
            }
            self.order.push(k);
        }
        self.order.extend_from_slice(&a[ia..]);
        #[cfg(any(test, feature = "identity-checks"))]
        assert!(
            self.order.is_sorted()
                && self.order.len() == monsters.iter().filter(|m| m.identifier != 0).count()
        );
        for i in 0..self.order.len() {
            let m = self.order[i].1.0;
            let p = monsters[m].position;
            let (cx, cy) = (p.0 >> 9, p.1 >> 9);
            if let Some(cell) = self.cell_idx(cx, cy) {
                self.push_head(cell, m as u16);
            } else {
                self.overflow.insert(0, m as u16);
            }
        }

        let needed_obj = max_obj + 1;
        if self.by_object.len() < needed_obj {
            self.by_object.resize(needed_obj, MONSTER_INDEX_EMPTY);
        }
        self.by_object.fill(MONSTER_INDEX_EMPTY);
        for (i, m) in monsters.iter().enumerate() {
            if m.identifier != 0
                && let Ok(o) = usize::try_from(m.object.index)
                && self.by_object[o] == MONSTER_INDEX_EMPTY
            {
                self.by_object[o] = i as u16;
            }
        }

        self.refresh_def_impassable(monsters, def_count);
        self.active = true;
    }

    pub(super) fn refresh_def_impassable(&mut self, monsters: &[EngineMonster], def_count: usize) {
        self.def_impassable.clear();
        self.def_impassable
            .resize(def_count, MONSTER_INDEX_NONE_IMP);
        for m in monsters {
            if let Some(slot) = self.def_impassable.get_mut(m.definition)
                && *slot == MONSTER_INDEX_NONE_IMP
            {
                *slot = u32::from(m.impassable);
            }
        }
    }

    #[inline]
    pub(super) fn cell_iter<'a>(
        &'a self,
        cx: i32,
        cy: i32,
        monsters: &'a [EngineMonster],
    ) -> MonsterCellIter<'a> {
        if let Some(cell) = self.cell_idx(cx, cy) {
            MonsterCellIter::Grid {
                next: &self.next,
                cur: self.cell_head[cell as usize],
            }
        } else {
            MonsterCellIter::Overflow {
                overflow: &self.overflow,
                monsters,
                cx,
                cy,
                pos: 0,
            }
        }
    }

    #[inline]
    pub(super) fn monster_by_object(&self, index: i32) -> Option<usize> {
        let o = usize::try_from(index).ok()?;
        let &slot = self.by_object.get(o)?;
        (slot != MONSTER_INDEX_EMPTY).then_some(slot as usize)
    }

    pub(crate) fn mark_solid_dirty(&mut self) {
        self.flights_has_solid = true;
        self.dormant_has_solid = true;
        self.markers_has_solid = true;
    }

    #[inline]
    pub(super) fn impassable_of(&self, d: usize) -> u16 {
        self.def_impassable
            .get(d)
            .copied()
            .filter(|&v| v != MONSTER_INDEX_NONE_IMP)
            .map_or(0, |v| v as u16)
    }
}

pub(super) enum MonsterCellIter<'a> {
    Grid {
        next: &'a [u16],
        cur: u16,
    },
    Overflow {
        overflow: &'a [u16],
        monsters: &'a [EngineMonster],
        cx: i32,
        cy: i32,
        pos: usize,
    },
}

impl Iterator for MonsterCellIter<'_> {
    type Item = usize;

    #[inline]
    fn next(&mut self) -> Option<usize> {
        match self {
            Self::Grid { next, cur } => {
                if *cur == MONSTER_INDEX_EMPTY {
                    return None;
                }
                let m = *cur as usize;
                *cur = next[m];
                Some(m)
            }
            Self::Overflow {
                overflow,
                monsters,
                cx,
                cy,
                pos,
            } => {
                while *pos < overflow.len() {
                    let m = overflow[*pos] as usize;
                    *pos += 1;
                    let p = monsters[m].position;
                    if (p.0 >> 9, p.1 >> 9) == (*cx, *cy) {
                        return Some(m);
                    }
                }
                None
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SceneryCells {
    len: usize,
    x0: i32,
    y0: i32,
    cols: i32,
    rows: i32,
    starts: Vec<u32>,
    items: Vec<u32>,
    by_object: Vec<(i32, u32)>,
    #[cfg(feature = "identity-checks")]
    made_from: Vec<(i32, i32, u64, i32)>,
}

impl SceneryCells {
    #[cfg(feature = "identity-checks")]
    pub(super) fn key(sc: &EngineScenery) -> (i32, i32, u64, i32) {
        (
            sc.position.0 >> 9,
            sc.position.1 >> 9,
            sc.cell_link,
            sc.object.index,
        )
    }

    pub(super) fn new(scenery: &[EngineScenery]) -> Self {
        let cell = |sc: &EngineScenery| (sc.position.0 >> 9, sc.position.1 >> 9);
        let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for sc in scenery {
            let (x, y) = cell(sc);
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
        let (cols, rows) = if scenery.is_empty() {
            (0, 0)
        } else {
            (x1 - x0 + 1, y1 - y0 + 1)
        };
        let mut keyed: Vec<(usize, std::cmp::Reverse<u64>, u32)> = scenery
            .iter()
            .enumerate()
            .map(|(i, sc)| {
                let (x, y) = cell(sc);
                (
                    ((y - y0) * cols + (x - x0)) as usize,
                    std::cmp::Reverse(sc.cell_link),
                    i as u32,
                )
            })
            .collect();
        keyed.sort_unstable();
        let n = (cols as usize) * (rows as usize);
        let mut starts = vec![0u32; n + 1];
        for &(k, _, _) in &keyed {
            starts[k + 1] += 1;
        }
        for k in 0..n {
            starts[k + 1] += starts[k];
        }
        let mut by_object: Vec<(i32, u32)> = scenery
            .iter()
            .enumerate()
            .map(|(i, sc)| (sc.object.index, i as u32))
            .collect();
        by_object.sort_unstable();
        Self {
            len: scenery.len(),
            x0,
            y0,
            cols,
            rows,
            starts,
            items: keyed.into_iter().map(|e| e.2).collect(),
            by_object,
            #[cfg(feature = "identity-checks")]
            made_from: scenery.iter().map(Self::key).collect(),
        }
    }

    pub(crate) fn cell(&self, x: i32, y: i32) -> &[u32] {
        let (col, row) = (x.wrapping_sub(self.x0), y.wrapping_sub(self.y0));
        if !(0..self.cols).contains(&col) || !(0..self.rows).contains(&row) {
            return &[];
        }
        let k = (row * self.cols + col) as usize;
        &self.items[self.starts[k] as usize..self.starts[k + 1] as usize]
    }

    pub(crate) fn of_object(&self, index: i32) -> impl Iterator<Item = usize> + '_ {
        let from = self.by_object.partition_point(|e| e.0 < index);
        self.by_object[from..]
            .iter()
            .take_while(move |e| e.0 == index)
            .map(|e| e.1 as usize)
    }
}

impl crate::pathfinding::ObstacleWorld for EngineWorld {
    fn cells(&self) -> &MeshCells {
        &self.cells
    }

    fn fire_of(&self, monster: i16) -> crate::pathfinding::WorldFireCells<'_> {
        match usize::try_from(monster) {
            Ok(monster) => crate::pathfinding::WorldFireCells::World(crate::fire::WorldFire {
                world: self,
                monster,
            }),
            Err(_) => crate::pathfinding::WorldFireCells::None,
        }
    }

    fn cell_objects(
        &self,
        x: i32,
        y: i32,
    ) -> Result<Vec<crate::pathfinding::ObjectView>, Unmodelled> {
        let mut v: Vec<(u64, crate::pathfinding::ObjectView)> = Vec::new();
        let sc_index = self.scenery_index.of(&self.scenery);
        for &i in sc_index.cell(x, y) {
            let sc = &self.scenery[i as usize];
            if !sc.deleted {
                v.push((sc.cell_link, self.scenery_view(i as usize)));
            }
        }
        for i in self.monsters_in_cell(x, y) {
            v.push((self.monsters[i].cell_link, self.monster_object_view(i)));
        }
        for r in self
            .solid_copies()
            .filter(|r| (r.position.0 >> 9, r.position.1 >> 9) == (x, y))
        {
            v.push((r.cell_link, self.copy_view(r)));
        }
        v.extend(
            self.solid_projectile_objects()
                .filter(|(_, o)| (o.position.0 >> 9, o.position.1 >> 9) == (x, y)),
        );
        for pr in &self.projectiles {
            if !pr.object.no_shape
                && pr.object.flags & 0x600 == 0x400
                && (pr.position.0 >> 9, pr.position.1 >> 9) == (x, y)
            {
                v.push((pr.cell_link, self.resting_projectile_view(pr)));
            }
        }
        v.sort_by_key(|&(link, _)| std::cmp::Reverse(link));
        Ok(v.into_iter().map(|(_, o)| o).collect())
    }

    fn window_objects(&self, x: i32, y: i32) -> Option<Vec<Vec<crate::pathfinding::ObjectView>>> {
        Some(self.objects_in_box_for_walk(x, y, 16, 16))
    }

    fn with_window_objects(
        &self,
        x: i32,
        y: i32,
        f: &mut crate::pathfinding::WindowObjectsVisitor<'_>,
    ) -> Option<Result<(), Unmodelled>> {
        struct Window16x16Scratch {
            keyed: Vec<(usize, std::cmp::Reverse<u64>, u8, usize)>,
            moving: Vec<Option<crate::pathfinding::ObjectView>>,
            cells: Box<[Vec<crate::pathfinding::ObjectView>; 256]>,
        }
        impl Default for Window16x16Scratch {
            fn default() -> Self {
                Self {
                    keyed: Vec::new(),
                    moving: Vec::new(),
                    cells: Box::new(std::array::from_fn(|_| Vec::new())),
                }
            }
        }
        thread_local! {
            static WINDOW_SCRATCH: std::cell::RefCell<Window16x16Scratch> =
                std::cell::RefCell::new(Window16x16Scratch::default());
        }
        Some(WINDOW_SCRATCH.with(|cell| {
            let mut fallback;
            let mut borrowed = cell.try_borrow_mut().ok();
            let s: &mut Window16x16Scratch = match borrowed.as_mut() {
                Some(s) => s,
                None => {
                    fallback = Window16x16Scratch::default();
                    &mut fallback
                }
            };
            let Window16x16Scratch {
                keyed,
                moving,
                cells,
            } = s;
            keyed.clear();
            moving.clear();
            for c in cells.iter_mut() {
                c.clear();
            }
            self.fill_objects_in_box(x, y, 16, 16, keyed, moving, &mut **cells, true);
            #[cfg(feature = "identity-checks")]
            {
                let occupied = self.window_cells(x, y);
                for row in 0..16 {
                    for col in 0..16 {
                        let expected = self.cell_objects_scan(x + col, y + row, true);
                        let actual = &cells[(row * 16 + col) as usize];
                        assert_eq!(actual, &expected);
                        if !actual.is_empty() {
                            assert_ne!(
                                occupied[row as usize] >> col & 1,
                                0,
                                "window_cells left out cell ({}, {})",
                                x + col,
                                y + row
                            );
                        }
                    }
                }
            }
            f(cells)
        }))
    }

    fn window_cells(&self, x: i32, y: i32) -> [u16; 16] {
        let mut cells = [0u16; 16];
        let index = self.scenery_index.of(&self.scenery);
        for (j, row) in cells.iter_mut().enumerate() {
            for i in 0..16 {
                let here = index.cell(x + i, y + j as i32);
                if here.iter().any(|&k| !self.scenery[k as usize].deleted) {
                    *row |= 1 << i;
                }
            }
        }
        if self.monster_index.active {
            for (j, row) in cells.iter_mut().enumerate() {
                for i in 0..16 {
                    if *row & (1 << i) == 0
                        && self
                            .monster_index
                            .cell_iter(x + i, y + j as i32, &self.monsters)
                            .next()
                            .is_some()
                    {
                        *row |= 1 << i;
                    }
                }
            }
        }
        let mut mark = |p: (i32, i32)| {
            let (i, j) = ((p.0 >> 9) - x, (p.1 >> 9) - y);
            if (0..16).contains(&i) && (0..16).contains(&j) {
                cells[j as usize] |= 1 << i;
            }
        };
        if !self.monster_index.active {
            for m in self.monsters.iter().filter(|m| m.identifier != 0) {
                mark(m.position);
            }
        }
        for r in self.solid_copies() {
            mark(r.position);
        }
        let scan_flights = !self.monster_index.active || self.monster_index.flights_has_solid;
        let scan_dormant = !self.monster_index.active || self.monster_index.dormant_has_solid;
        let scan_markers = !self.monster_index.active || self.monster_index.markers_has_solid;
        if scan_flights {
            for p in &self.projectile_records {
                if let Some(o) = p.shape.as_ref()
                    && !o.no_shape
                    && o.flags & 0x600 == 0x400
                {
                    mark((p.object.x, p.object.y));
                }
            }
        }
        if scan_dormant {
            for d in &self.dormant_objects {
                if !d.object.no_shape && d.object.flags & 0x600 == 0x400 {
                    mark((d.position[0], d.position[1]));
                }
            }
        }
        for (_, o) in &self.solid_elsewhere {
            mark(o.position);
        }
        if scan_markers {
            for pr in &self.projectiles {
                if !pr.object.no_shape && pr.object.flags & 0x600 == 0x400 {
                    mark(pr.position);
                }
            }
        }
        cells
    }

    fn object(&self, index: i16) -> Result<crate::pathfinding::ObjectView, Unmodelled> {
        let idx = i32::from(index);
        if let Some(i) = self.monster_index_by_object(idx) {
            return Ok(self.monster_object_view(i));
        }
        let sc_index = self.scenery_index.of(&self.scenery);
        if let Some(i) = sc_index.of_object(idx).find(|&i| !self.scenery[i].deleted) {
            return Ok(self.scenery_view(i));
        }
        if let Some(r) = self.solid_copies().find(|r| r.object.index == idx) {
            return Ok(self.copy_view(r));
        }
        if let Some((_, o)) = self.solid_projectile_object_by_index(index) {
            return Ok(o);
        }
        if let Some(pr) = self
            .projectiles
            .iter()
            .find(|p| p.object.index == idx && !p.object.no_shape)
        {
            return Ok(self.resting_projectile_view(pr));
        }
        Err(Unmodelled::new(
            draw_site::OBJECT_NO_ENGINE_MODEL,
            format!("object {index} is not modelled"),
        ))
    }

    fn monster(&self, index: i16) -> Result<crate::pathfinding::MonsterView, Unmodelled> {
        let m = self.monsters.get(index as usize).ok_or_else(|| {
            Unmodelled::new(
                draw_site::OBJECT_NO_ENGINE_MODEL,
                format!("monster {index} is not modelled"),
            )
        })?;
        Ok(crate::pathfinding::MonsterView {
            index,
            definition: m.definition as i16,
            flags: m.flags,
            flags_8: m.flags_8,
            object: m.object.index as i16,
            team: m.team as i8,
            target: self.combat(index as usize).target,
            pick_up: self.combat(index as usize).pick_up.0,
            pick_up_identifier: self.combat(index as usize).pick_up.1 as u16,
            flying_height: m.flying_height,
            speed: m.speed,
            mode: m.mode,
        })
    }

    fn definition(&self, d: i16) -> Result<crate::pathfinding::DefinitionView, Unmodelled> {
        let def = self.monster_definitions.get(d as usize).ok_or_else(|| {
            Unmodelled::new(
                draw_site::OBJECT_NO_ENGINE_MODEL,
                format!("monster definition {d} is not modelled"),
            )
        })?;
        let impassable = if self.monster_index.active {
            let imp = self.monster_index.impassable_of(d as usize);
            #[cfg(feature = "identity-checks")]
            assert_eq!(
                imp,
                self.monsters
                    .iter()
                    .find(|m| m.definition == d as usize)
                    .map_or(0, |m| m.impassable)
            );
            imp
        } else {
            self.monsters
                .iter()
                .find(|m| m.definition == d as usize)
                .map_or(0, |m| m.impassable)
        };
        Ok(crate::pathfinding::DefinitionView {
            flags: def.flags,
            impassable,
            radius: def.pathfinding_radius,
            field_82: def.field_82,
            field_1b5: def.field_1b5,
            class: def.field_1b6,
        })
    }

    fn scenery_flags(&self, _definition: i16) -> Result<u32, Unmodelled> {
        Err(Unmodelled::new(
            draw_site::SCENERY_FLAGS_NO_ENGINE_MODEL,
            "scenery definition flags by index (the model keeps them per object)",
        ))
    }

    fn scenery_flags_of_object(&self, index: i16) -> Result<u32, Unmodelled> {
        let by_index = self.scenery_index.of(&self.scenery);
        by_index
            .of_object(i32::from(index))
            .map(|i| &self.scenery[i])
            .find(|s| !s.deleted)
            .map(|s| s.scenery_flags)
            .ok_or_else(|| {
                Unmodelled::new(
                    draw_site::SCENERY_FLAGS_NO_ENGINE_MODEL,
                    format!("scenery object {index}"),
                )
            })
    }

    fn game_options(&self) -> u32 {
        self.game_options
    }
    fn alliances(&self) -> crate::ally::AllianceView {
        self.alliance_view()
    }
}

impl EngineWorld {
    pub(super) fn scenery_view(&self, i: usize) -> crate::pathfinding::ObjectView {
        let sc = &self.scenery[i];
        let o = &sc.object;
        let (radius, low, high) = o.bounds(self.headers(o.collection)).unwrap_or((0, 0, 0));
        let mut flags = o.flags;
        if o.no_shape {
            flags |= 0x200;
        }
        crate::pathfinding::ObjectView {
            index: o.index as i16,
            identifier: o.identifier as u16,
            flags,
            position: sc.position,
            facing: sc.facing,
            radius,
            bounds_low: low,
            bounds_high: high,
            owner: o.owner,
            kind: o.kind,
            z: o.z,
        }
    }

    pub(crate) fn monster_object_view(&self, i: usize) -> crate::pathfinding::ObjectView {
        let m = &self.monsters[i];
        let def = &self.monster_definitions[m.definition];
        let o = &m.object;
        let (radius, low, high) = o.bounds(self.headers(o.collection)).unwrap_or((0, 0, 0));
        let mut flags = o.flags;
        if def.flags & 0x4000 != 0 {
            if matches!(m.mode, 4 | 5) {
                flags &= !0x400;
            } else {
                flags |= 0x400;
            }
        }
        if o.no_shape {
            flags |= 0x200;
        }
        if m.mirrored {
            flags |= 0x20000;
        }
        crate::pathfinding::ObjectView {
            index: o.index as i16,
            identifier: o.identifier as u16,
            flags,
            position: m.position,
            facing: m.facing,
            radius,
            bounds_low: low,
            bounds_high: high,
            owner: i as i16,
            kind: 2,
            z: o.z,
        }
    }

    pub(super) fn copy_view(&self, r: &FadeRecord) -> crate::pathfinding::ObjectView {
        let o = &r.object;
        let (radius, low, high) = o.bounds(self.headers(o.collection)).unwrap_or((0, 0, 0));
        crate::pathfinding::ObjectView {
            index: o.index as i16,
            identifier: o.identifier as u16,
            flags: o.flags,
            position: r.position,
            facing: r.facing,
            radius,
            bounds_low: low,
            bounds_high: high,
            owner: o.owner,
            kind: o.kind,
            z: o.z,
        }
    }

    const CELL_LINK_STEP: u64 = 1 << 16;

    pub fn next_cell_link(&mut self) -> u64 {
        self.cell_links += Self::CELL_LINK_STEP;
        self.cell_links
    }

    pub(crate) fn copy_cell_link(&mut self, source: u64) -> u64 {
        self.copy_links += 1;
        source.saturating_sub(Self::CELL_LINK_STEP) + self.copy_links % Self::CELL_LINK_STEP
    }

    pub(crate) fn activate_monster_index(&mut self) {
        let (w, h) = if self.cells.width > 0 && self.cells.height > 0 {
            (self.cells.width, self.cells.height)
        } else {
            self.mesh_cells
        };
        self.monster_index
            .build(w, h, &self.monsters, self.monster_definitions.len());
        let solid = |o: &EngineObject| !o.no_shape && o.flags & 0x600 == 0x400;
        self.monster_index.flights_has_solid = self
            .projectile_records
            .iter()
            .any(|p| p.shape.as_ref().is_some_and(solid));
        self.monster_index.dormant_has_solid =
            self.dormant_objects.iter().any(|d| solid(&d.object));
        self.monster_index.markers_has_solid = self.projectiles.iter().any(|pr| solid(&pr.object));
    }

    pub(crate) fn deactivate_monster_index(&mut self) {
        self.monster_index.active = false;
    }

    pub(crate) fn invalidate_monster_index(&mut self) {
        self.monster_index.active = false;
    }

    pub(crate) fn unlink_monster_from_index(&mut self, i: usize) {
        if self.monster_index.active {
            self.monster_index.unlink(i);
            if let Some(m) = self.monsters.get(i) {
                self.monster_index.clear_by_object(m.object.index, i);
            }
        }
    }

    pub(crate) fn refresh_def_impassable(&mut self) {
        if self.monster_index.active {
            self.monster_index
                .refresh_def_impassable(&self.monsters, self.monster_definitions.len());
        }
    }

    #[inline]
    pub(crate) fn monster_index_by_object(&self, index: i32) -> Option<usize> {
        if self.monster_index.active {
            let hit = self.monster_index.monster_by_object(index);
            #[cfg(feature = "identity-checks")]
            assert_eq!(
                hit,
                self.monsters
                    .iter()
                    .position(|m| m.identifier != 0 && m.object.index == index)
            );
            hit
        } else {
            self.monsters
                .iter()
                .position(|m| m.identifier != 0 && m.object.index == index)
        }
    }

    pub(super) fn solid_projectile_object_by_index(
        &self,
        index: i16,
    ) -> Option<(u64, crate::pathfinding::ObjectView)> {
        let idx = i32::from(index);
        let view = |o: &EngineObject, position: [i32; 3], facing: u16, owner: i16, kind: u8| {
            let (radius, low, high) = o.bounds(self.headers(o.collection)).unwrap_or((0, 0, 0));
            crate::pathfinding::ObjectView {
                index: o.index as i16,
                identifier: o.identifier as u16,
                flags: o.flags,
                position: (position[0], position[1]),
                facing,
                radius,
                bounds_low: low,
                bounds_high: high,
                owner,
                kind,
                z: position[2],
            }
        };
        let solid = |o: &EngineObject| !o.no_shape && o.flags & 0x600 == 0x400;
        for p in &self.projectile_records {
            if let Some(o) = p.shape.as_ref()
                && solid(o)
                && o.index == idx
            {
                let at = [p.object.x, p.object.y, p.object.z];
                return Some((p.cell_link, view(o, at, p.facing, p.index as i16, 3)));
            }
        }
        for d in &self.dormant_objects {
            let o = &d.object;
            if solid(o) && o.index == idx {
                return Some((d.cell_link, view(o, d.position, d.facing, o.owner, o.kind)));
            }
        }
        self.solid_elsewhere
            .iter()
            .copied()
            .find(|(_, o)| o.index == index)
    }

    pub fn move_monster(&mut self, i: usize, position: (i32, i32)) {
        let old = self.monsters[i].position;
        let new_cell = (position.0 >> 9, position.1 >> 9);
        if (old.0 >> 9, old.1 >> 9) != new_cell {
            self.monsters[i].cell_link = self.next_cell_link();
            if self.monster_index.active && self.monsters[i].identifier != 0 {
                self.monster_index.move_monster(i, new_cell.0, new_cell.1);
            }
        }
        self.monsters[i].position = position;
    }

    pub fn monsters_in_cell(&self, cx: i32, cy: i32) -> Vec<usize> {
        if self.monster_index.active {
            let v: Vec<usize> = self
                .monster_index
                .cell_iter(cx, cy, &self.monsters)
                .collect();
            #[cfg(feature = "identity-checks")]
            {
                let mut expected: Vec<usize> = (0..self.monsters.len())
                    .filter(|&i| {
                        let p = self.monsters[i].position;
                        self.monsters[i].identifier != 0 && (p.0 >> 9, p.1 >> 9) == (cx, cy)
                    })
                    .collect();
                expected.sort_by_key(|&i| std::cmp::Reverse(self.monsters[i].cell_link));
                assert_eq!(v, expected);
            }
            return v;
        }
        let mut v: Vec<usize> = (0..self.monsters.len())
            .filter(|&i| {
                let p = self.monsters[i].position;
                self.monsters[i].identifier != 0 && (p.0 >> 9, p.1 >> 9) == (cx, cy)
            })
            .collect();
        v.sort_by_key(|&i| std::cmp::Reverse(self.monsters[i].cell_link));
        v
    }

    pub fn monsters_in_cell_box(&self, x0: i32, y0: i32, cols: i32, rows: i32) -> Vec<usize> {
        if self.monster_index.active {
            let mut out = Vec::new();
            for row in 0..rows.max(0) {
                for col in 0..cols.max(0) {
                    out.extend(
                        self.monster_index
                            .cell_iter(x0 + col, y0 + row, &self.monsters),
                    );
                }
            }
            #[cfg(feature = "identity-checks")]
            {
                let mut v: Vec<(i32, i32, std::cmp::Reverse<u64>, usize)> = self
                    .monsters
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| m.identifier != 0)
                    .filter_map(|(i, m)| {
                        let (row, col) = ((m.position.1 >> 9) - y0, (m.position.0 >> 9) - x0);
                        ((0..rows).contains(&row) && (0..cols).contains(&col)).then_some((
                            row,
                            col,
                            std::cmp::Reverse(m.cell_link),
                            i,
                        ))
                    })
                    .collect();
                v.sort_unstable();
                let expected: Vec<usize> = v.into_iter().map(|e| e.3).collect();
                assert_eq!(out, expected);
            }
            return out;
        }
        let mut v: Vec<(i32, i32, std::cmp::Reverse<u64>, usize)> = self
            .monsters
            .iter()
            .enumerate()
            .filter(|(_, m)| m.identifier != 0)
            .filter_map(|(i, m)| {
                let (row, col) = ((m.position.1 >> 9) - y0, (m.position.0 >> 9) - x0);
                ((0..rows).contains(&row) && (0..cols).contains(&col)).then_some((
                    row,
                    col,
                    std::cmp::Reverse(m.cell_link),
                    i,
                ))
            })
            .collect();
        v.sort_unstable();
        v.into_iter().map(|e| e.3).collect()
    }

    pub(crate) fn with_objects_in_2x2<R>(
        &self,
        x0: i32,
        y0: i32,
        f: impl FnOnce(&[Vec<crate::pathfinding::ObjectView>; 4]) -> R,
    ) -> R {
        #[derive(Default)]
        struct Box2x2Scratch {
            keyed: Vec<(usize, std::cmp::Reverse<u64>, u8, usize)>,
            moving: Vec<Option<crate::pathfinding::ObjectView>>,
            cells: [Vec<crate::pathfinding::ObjectView>; 4],
        }
        thread_local! {
            static SCRATCH: std::cell::RefCell<Box2x2Scratch> =
                std::cell::RefCell::new(Box2x2Scratch::default());
        }
        SCRATCH.with(|cell| {
            let mut fallback;
            let mut borrowed = cell.try_borrow_mut().ok();
            let s: &mut Box2x2Scratch = match borrowed.as_mut() {
                Some(s) => s,
                None => {
                    fallback = Box2x2Scratch::default();
                    &mut fallback
                }
            };
            let Box2x2Scratch {
                keyed,
                moving,
                cells,
            } = s;
            keyed.clear();
            moving.clear();
            for c in cells.iter_mut() {
                c.clear();
            }
            self.fill_objects_in_box(x0, y0, 2, 2, keyed, moving, cells, true);
            #[cfg(feature = "identity-checks")]
            assert!((0..2).all(|row| (0..2).all(|col| {
                self.cell_objects_scan(x0 + col, y0 + row, true) == cells[(row * 2 + col) as usize]
            })));
            f(cells)
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn fill_objects_in_box(
        &self,
        x0: i32,
        y0: i32,
        cols: i32,
        rows: i32,
        keyed: &mut Vec<(usize, std::cmp::Reverse<u64>, u8, usize)>,
        moving: &mut Vec<Option<crate::pathfinding::ObjectView>>,
        cells: &mut [Vec<crate::pathfinding::ObjectView>],
        include_resting: bool,
    ) {
        let place = |p: (i32, i32)| {
            let (col, row) = ((p.0 >> 9) - x0, (p.1 >> 9) - y0);
            ((0..cols).contains(&col) && (0..rows).contains(&row))
                .then_some((row * cols + col) as usize)
        };
        let index = self.scenery_index.of(&self.scenery);
        for row in 0..rows.max(0) {
            for col in 0..cols.max(0) {
                let k = (row * cols + col) as usize;
                for &i in index.cell(x0 + col, y0 + row) {
                    let sc = &self.scenery[i as usize];
                    if !sc.deleted {
                        keyed.push((k, std::cmp::Reverse(sc.cell_link), 0, i as usize));
                    }
                }
            }
        }
        if self.monster_index.active {
            for row in 0..rows.max(0) {
                for col in 0..cols.max(0) {
                    let k = (row * cols + col) as usize;
                    for i in self
                        .monster_index
                        .cell_iter(x0 + col, y0 + row, &self.monsters)
                    {
                        keyed.push((k, std::cmp::Reverse(self.monsters[i].cell_link), 1, i));
                    }
                }
            }
        } else {
            for (i, m) in self.monsters.iter().enumerate() {
                if let Some(k) = place(m.position).filter(|_| m.identifier != 0) {
                    keyed.push((k, std::cmp::Reverse(m.cell_link), 1, i));
                }
            }
        }
        for (i, r) in self.fade_records.iter().enumerate() {
            if r.host == FadeRecord::NO_HOST
                && !r.object.no_shape
                && r.object.flags & 0x400 != 0
                && let Some(k) = place(r.position)
            {
                keyed.push((k, std::cmp::Reverse(r.cell_link), 2, i));
            }
        }
        let view = |o: &EngineObject, position: [i32; 3], facing: u16, owner: i16, kind: u8| {
            let (radius, low, high) = o.bounds(self.headers(o.collection)).unwrap_or((0, 0, 0));
            crate::pathfinding::ObjectView {
                index: o.index as i16,
                identifier: o.identifier as u16,
                flags: o.flags,
                position: (position[0], position[1]),
                facing,
                radius,
                bounds_low: low,
                bounds_high: high,
                owner,
                kind,
                z: position[2],
            }
        };
        let solid = |o: &EngineObject| !o.no_shape && o.flags & 0x600 == 0x400;
        let scan_flights = !self.monster_index.active || self.monster_index.flights_has_solid;
        let scan_dormant = !self.monster_index.active || self.monster_index.dormant_has_solid;
        let scan_markers = !self.monster_index.active || self.monster_index.markers_has_solid;
        #[cfg(any(test, feature = "identity-checks"))]
        assert!(
            scan_flights
                || !(self.projectile_records.iter()).any(|p| p.shape.as_ref().is_some_and(solid)),
            "a solid record in flight that nothing told of"
        );
        if scan_flights {
            for p in &self.projectile_records {
                if let Some(o) = p.shape.as_ref()
                    && solid(o)
                    && let Some(k) = place((p.object.x, p.object.y))
                {
                    let at = [p.object.x, p.object.y, p.object.z];
                    keyed.push((k, std::cmp::Reverse(p.cell_link), 3, moving.len()));
                    moving.push(Some(view(o, at, p.facing, p.index as i16, 3)));
                }
            }
        }
        if scan_dormant {
            for d in &self.dormant_objects {
                let o = &d.object;
                if solid(o)
                    && let Some(k) = place((d.position[0], d.position[1]))
                {
                    keyed.push((k, std::cmp::Reverse(d.cell_link), 3, moving.len()));
                    moving.push(Some(view(o, d.position, d.facing, o.owner, o.kind)));
                }
            }
        }
        for &(link, o) in &self.solid_elsewhere {
            if let Some(k) = place(o.position) {
                keyed.push((k, std::cmp::Reverse(link), 3, moving.len()));
                moving.push(Some(o));
            }
        }
        if include_resting && scan_markers {
            for pr in &self.projectiles {
                if solid(&pr.object)
                    && let Some(k) = place(pr.position)
                {
                    keyed.push((k, std::cmp::Reverse(pr.cell_link), 3, moving.len()));
                    moving.push(Some(self.resting_projectile_view(pr)));
                }
            }
        }
        keyed.sort_unstable();
        let mut last_coll: Option<(FourCC, &[SequenceHeader])> = None;
        let mut headers_for = |c: FourCC| -> &[SequenceHeader] {
            if let Some((k, h)) = last_coll
                && k == c
            {
                return h;
            }
            let h = self.headers(c);
            last_coll = Some((c, h));
            h
        };
        for &(k, _, kind, i) in keyed.iter() {
            cells[k].push(match kind {
                0 => {
                    let sc = &self.scenery[i];
                    let o = &sc.object;
                    let (radius, low, high) =
                        o.bounds(headers_for(o.collection)).unwrap_or((0, 0, 0));
                    let mut flags = o.flags;
                    if o.no_shape {
                        flags |= 0x200;
                    }
                    crate::pathfinding::ObjectView {
                        index: o.index as i16,
                        identifier: o.identifier as u16,
                        flags,
                        position: sc.position,
                        facing: sc.facing,
                        radius,
                        bounds_low: low,
                        bounds_high: high,
                        owner: o.owner,
                        kind: o.kind,
                        z: o.z,
                    }
                }
                1 => {
                    let m = &self.monsters[i];
                    let def = &self.monster_definitions[m.definition];
                    let o = &m.object;
                    let (radius, low, high) =
                        o.bounds(headers_for(o.collection)).unwrap_or((0, 0, 0));
                    let mut flags = o.flags;
                    if def.flags & 0x4000 != 0 {
                        if matches!(m.mode, 4 | 5) {
                            flags &= !0x400;
                        } else {
                            flags |= 0x400;
                        }
                    }
                    if o.no_shape {
                        flags |= 0x200;
                    }
                    if m.mirrored {
                        flags |= 0x20000;
                    }
                    crate::pathfinding::ObjectView {
                        index: o.index as i16,
                        identifier: o.identifier as u16,
                        flags,
                        position: m.position,
                        facing: m.facing,
                        radius,
                        bounds_low: low,
                        bounds_high: high,
                        owner: i as i16,
                        kind: 2,
                        z: o.z,
                    }
                }
                2 => self.copy_view(&self.fade_records[i]),
                _ => moving[i].take().expect("each once"),
            });
        }
    }

    pub(crate) fn objects_in_box(
        &self,
        x0: i32,
        y0: i32,
        cols: i32,
        rows: i32,
    ) -> Vec<Vec<crate::pathfinding::ObjectView>> {
        self.objects_in_box_inner(x0, y0, cols, rows, false)
    }

    pub(super) fn objects_in_box_for_walk(
        &self,
        x0: i32,
        y0: i32,
        cols: i32,
        rows: i32,
    ) -> Vec<Vec<crate::pathfinding::ObjectView>> {
        self.objects_in_box_inner(x0, y0, cols, rows, true)
    }

    pub(super) fn objects_in_box_inner(
        &self,
        x0: i32,
        y0: i32,
        cols: i32,
        rows: i32,
        include_resting: bool,
    ) -> Vec<Vec<crate::pathfinding::ObjectView>> {
        let mut keyed = Vec::new();
        let mut moving = Vec::new();
        let mut cells = vec![Vec::new(); (cols.max(0) * rows.max(0)) as usize];
        self.fill_objects_in_box(
            x0,
            y0,
            cols,
            rows,
            &mut keyed,
            &mut moving,
            &mut cells,
            include_resting,
        );
        #[cfg(feature = "identity-checks")]
        assert!((0..rows).all(|row| (0..cols).all(|col| {
            self.cell_objects_scan(x0 + col, y0 + row, include_resting)
                == cells[(row * cols + col) as usize]
        })));
        cells
    }

    #[cfg(feature = "identity-checks")]
    pub(super) fn cell_objects_scan(
        &self,
        x: i32,
        y: i32,
        include_resting: bool,
    ) -> Vec<crate::pathfinding::ObjectView> {
        let mut v: Vec<(u64, crate::pathfinding::ObjectView)> = Vec::new();
        for (i, sc) in self.scenery.iter().enumerate() {
            if sc.deleted || (sc.position.0 >> 9, sc.position.1 >> 9) != (x, y) {
                continue;
            }
            v.push((sc.cell_link, self.scenery_view(i)));
        }
        let mut ms: Vec<usize> = (0..self.monsters.len())
            .filter(|&i| {
                let p = self.monsters[i].position;
                self.monsters[i].identifier != 0 && (p.0 >> 9, p.1 >> 9) == (x, y)
            })
            .collect();
        ms.sort_by_key(|&i| std::cmp::Reverse(self.monsters[i].cell_link));
        for i in ms {
            v.push((self.monsters[i].cell_link, self.monster_object_view(i)));
        }
        for r in self
            .solid_copies()
            .filter(|r| (r.position.0 >> 9, r.position.1 >> 9) == (x, y))
        {
            v.push((r.cell_link, self.copy_view(r)));
        }
        v.extend(
            self.solid_projectile_objects()
                .filter(|(_, o)| (o.position.0 >> 9, o.position.1 >> 9) == (x, y)),
        );
        if include_resting {
            for pr in &self.projectiles {
                if !pr.object.no_shape
                    && pr.object.flags & 0x600 == 0x400
                    && (pr.position.0 >> 9, pr.position.1 >> 9) == (x, y)
                {
                    v.push((pr.cell_link, self.resting_projectile_view(pr)));
                }
            }
        }
        v.sort_by_key(|&(link, _)| std::cmp::Reverse(link));
        v.into_iter().map(|(_, o)| o).collect()
    }
}

#[cfg(test)]
mod tests {
    use mandrake_common::FourCC;

    use crate::engine_rng::{EngineMonster, EngineObject, EngineWorld, MonsterDefinition};

    #[test]
    fn monster_object_views_preserve_object_identifier() {
        let mut w = EngineWorld::default();
        w.cells.width = 16;
        w.cells.height = 16;
        w.monster_definitions
            .push(MonsterDefinition::from_bytes(FourCC::new(*b"mon0"), &vec![0u8; 0x224]).unwrap());
        let mut obj = EngineObject::new(12, FourCC::new(*b"col0"));
        obj.identifier = 0x1234;
        w.monsters.push(EngineMonster {
            index: 0,
            identifier: 7,
            first_draw: 0,
            definition: 0,
            object: obj,
            mode: 1,
            anim_state: 0,
            speed: 0,
            position: (2 * 512 + 100, 3 * 512 + 100),
            flags: 0,
            flags_8: 0,
            neighbours: 0,
            impassable: 0,
            ambient: None,
            unmodelled: None,
            mirrored: false,
            team: 0,
            owner: 0,
            facing: 0,
            formation: Default::default(),
            cell_link: 1,
            flying_height: 0,
        });

        assert_eq!(w.monster_object_view(0).identifier, 0x1234);

        let cells = w.objects_in_box(2, 3, 1, 1);
        assert_eq!(cells.len(), 1);
        assert_eq!(cells[0].len(), 1);
        assert_eq!(cells[0][0].identifier, 0x1234);
    }

    #[test]
    fn monster_index_by_object_excludes_deleted_monsters() {
        let mut w = EngineWorld::default();
        w.cells.width = 16;
        w.cells.height = 16;
        w.monster_definitions
            .push(MonsterDefinition::from_bytes(FourCC::new(*b"mon0"), &vec![0u8; 0x224]).unwrap());
        let make_monster = |index: usize, identifier: i16, obj_index: i32| EngineMonster {
            index,
            identifier,
            first_draw: 0,
            definition: 0,
            object: EngineObject::new(obj_index, FourCC::new(*b"col0")),
            mode: 1,
            anim_state: 0,
            speed: 0,
            position: (2 * 512 + 100, 3 * 512 + 100),
            flags: 0,
            flags_8: 0,
            neighbours: 0,
            impassable: 0,
            ambient: None,
            unmodelled: None,
            mirrored: false,
            team: 0,
            owner: 0,
            facing: 0,
            formation: Default::default(),
            cell_link: 1,
            flying_height: 0,
        };

        w.monsters.push(make_monster(0, 7, 12));
        w.activate_monster_index();
        assert_eq!(w.monster_index_by_object(12), Some(0));

        w.unlink_monster_from_index(0);
        w.monsters[0].identifier = 0;
        assert_eq!(w.monster_index_by_object(12), None);

        w.deactivate_monster_index();
        assert_eq!(w.monster_index_by_object(12), None);

        w.activate_monster_index();
        assert_eq!(w.monster_index_by_object(12), None);

        w.monsters.push(make_monster(1, 8, 12));
        w.deactivate_monster_index();
        assert_eq!(w.monster_index_by_object(12), Some(1));

        w.activate_monster_index();
        assert_eq!(w.monster_index_by_object(12), Some(1));
    }
}
