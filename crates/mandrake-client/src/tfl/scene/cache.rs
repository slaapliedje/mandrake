use mandrake_view::billboard::BillboardInstance;

use crate::object_sprites::DrawnObject;
use crate::scenery_billboards::ObjectShadow;
use crate::world_assembly::ObjectRule;

use super::cull::TflViewRegionCache;
use super::ground::OBJECT_NO_SHADOW;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct TflShadowShapeKey {
    pub(super) collection: mandrake_common::FourCC,
    pub(super) sequence: u8,
    pub(super) frame: i32,
    pub(super) view: u8,
    pub(super) facing: u16,
    pub(super) scale: i32,
    pub(super) flags: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct TflShadowKey {
    pub(super) shape: TflShadowShapeKey,
    pub(super) world: [i32; 3],
    pub(super) above_ground: i16,
    pub(super) in_water_top: Option<i32>,
    pub(super) transfer: (u8, u8, u8),
}

#[derive(Default)]
pub(super) struct TflShadowCache {
    detail: Option<bool>,
    shape_map: std::collections::HashMap<TflShadowShapeKey, Option<crate::unit_anim::ShadowSprite>>,
    prev_static: Vec<(TflShadowKey, Option<ObjectShadow>)>,
    prev_dynamic: Vec<(TflShadowKey, Option<ObjectShadow>)>,
    pub(super) static_version: u64,
    pub(super) dynamic_version: u64,
    #[cfg(test)]
    pub(super) shape_computes: usize,
}

impl TflShadowCache {
    pub(super) fn begin_detail(&mut self, detail: bool) {
        if self.detail != Some(detail) {
            self.shape_map.clear();
            self.prev_static.clear();
            self.prev_dynamic.clear();
            self.detail = Some(detail);
            self.static_version = self.static_version.wrapping_add(1);
            self.dynamic_version = self.dynamic_version.wrapping_add(1);
        }
        if self.shape_map.len() > 8192 {
            self.shape_map.clear();
        }
    }

    pub(super) fn key_for(
        sim: &mandrake_tfl_sim::TflSim,
        o: &DrawnObject,
        rule: &ObjectRule,
    ) -> Option<TflShadowKey> {
        if !rule.own || o.hidden || o.sequence == 0xff || o.flags & OBJECT_NO_SHADOW != 0 {
            return None;
        }
        let object = sim.objects.get(usize::try_from(o.object).ok()?)?;
        Some(TflShadowKey {
            shape: TflShadowShapeKey {
                collection: o.collection,
                sequence: o.sequence,
                frame: o.frame,
                view: o.view,
                facing: o.facing,
                scale: o.scale,
                flags: o.flags,
            },
            world: o.world,
            above_ground: object.above_ground,
            in_water_top: rule.in_water.then(|| object.z + i32::from(object.top)),
            transfer: o.transfer,
        })
    }

    fn resolve_in(
        prev: &mut Vec<(TflShadowKey, Option<ObjectShadow>)>,
        shape_map: &mut std::collections::HashMap<
            TflShadowShapeKey,
            Option<crate::unit_anim::ShadowSprite>,
        >,
        #[cfg(test)] shape_computes: &mut usize,
        slot: usize,
        key: TflShadowKey,
        compute_shape: impl FnOnce() -> Option<crate::unit_anim::ShadowSprite>,
    ) -> (Option<ObjectShadow>, bool) {
        if let Some((prev_key, prev_val)) = prev.get(slot)
            && *prev_key == key
        {
            return (prev_val.clone(), false);
        }
        let (mode, count, period) = key.transfer;
        let place = mandrake_view::landscape::TflShadowPlace {
            above_ground: key.above_ground,
            drawn_height: key.world[2],
            in_water_top: key.in_water_top,
            transfer: (
                mode,
                mandrake_view::projectile::fade_ratio(count, period).unwrap_or(0) as u16,
            ),
        };
        let computed =
            mandrake_view::landscape::tfl_shadow_intensity(&place).and_then(|intensity| {
                let sprite = if let Some(cached) = shape_map.get(&key.shape) {
                    cached.as_ref()?
                } else {
                    #[cfg(test)]
                    {
                        *shape_computes += 1;
                    }
                    let built = compute_shape();
                    shape_map.entry(key.shape).or_insert(built).as_ref()?
                };
                Some(ObjectShadow::at(
                    (key.world[0], key.world[1]),
                    intensity,
                    sprite,
                ))
            });
        if slot < prev.len() {
            prev[slot] = (key, computed.clone());
        } else {
            debug_assert_eq!(slot, prev.len());
            prev.push((key, computed.clone()));
        }
        (computed, true)
    }

    pub(super) fn resolve_static(
        &mut self,
        slot: usize,
        key: TflShadowKey,
        compute_shape: impl FnOnce() -> Option<crate::unit_anim::ShadowSprite>,
    ) -> (Option<ObjectShadow>, bool) {
        Self::resolve_in(
            &mut self.prev_static,
            &mut self.shape_map,
            #[cfg(test)]
            &mut self.shape_computes,
            slot,
            key,
            compute_shape,
        )
    }

    pub(super) fn resolve_dynamic(
        &mut self,
        slot: usize,
        key: TflShadowKey,
        compute_shape: impl FnOnce() -> Option<crate::unit_anim::ShadowSprite>,
    ) -> (Option<ObjectShadow>, bool) {
        Self::resolve_in(
            &mut self.prev_dynamic,
            &mut self.shape_map,
            #[cfg(test)]
            &mut self.shape_computes,
            slot,
            key,
            compute_shape,
        )
    }

    pub(super) fn finish_static(&mut self, count: usize, any_changed: bool) {
        if self.prev_static.len() != count || any_changed {
            self.prev_static.truncate(count);
            self.static_version = self.static_version.wrapping_add(1);
        }
    }

    pub(super) fn finish_dynamic(&mut self, count: usize, any_changed: bool) {
        if self.prev_dynamic.len() != count || any_changed {
            self.prev_dynamic.truncate(count);
            self.dynamic_version = self.dynamic_version.wrapping_add(1);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TflTickCacheKey {
    pub(super) live_version: u64,
    pub(super) ground_version: u64,
    pub(super) observer: bool,
    pub(super) glides: bool,
    pub(super) interp_enabled: bool,
    pub(super) has_ground: bool,
    pub(super) detail_shadows: bool,
}

pub(super) struct StaticTickObject {
    pub(super) drawn: DrawnObject,
    pub(super) rule: ObjectRule,
    pub(super) still: bool,
}

pub(super) struct DynamicTickEntry {
    pub(super) live_index: usize,
    pub(super) moving_slot: Option<usize>,
    pub(super) has_stride: bool,
}

#[derive(Default)]
pub(super) struct TflStaticCasterGrid {
    rows: i32,
    row_offsets: Vec<u32>,
    entries: Vec<(i16, u32)>,
    out_of_bounds: Vec<(i32, i32, u32)>,
}

impl TflStaticCasterGrid {
    pub(super) fn build(static_objects: &[StaticTickObject], cells: (u32, u32)) -> Self {
        let cell_size = crate::tfl_objects::TFL_CELL_SIZE;
        let half_w = cells.0 as f32 * cell_size * 0.5;
        let half_d = cells.1 as f32 * cell_size * 0.5;
        let rows = cells.1 as i32;
        if rows <= 0 || static_objects.is_empty() {
            return Self::default();
        }
        let mut counts = vec![0u32; rows as usize];
        let mut out_of_bounds = Vec::new();
        let mut in_bounds_count = 0usize;

        for (idx, s) in static_objects.iter().enumerate() {
            if !s.rule.own || s.rule.half {
                continue;
            }
            let col = ((half_w - s.drawn.position[0]) / cell_size).floor() as i32;
            let row = ((s.drawn.position[2] + half_d) / cell_size).floor() as i32;
            if row >= 0 && row < rows && i16::try_from(col).is_ok() {
                counts[row as usize] += 1;
                in_bounds_count += 1;
            } else {
                out_of_bounds.push((col, row, idx as u32));
            }
        }

        let mut row_offsets = Vec::with_capacity(rows as usize + 1);
        let mut running = 0u32;
        for &c in &counts {
            row_offsets.push(running);
            running += c;
        }
        row_offsets.push(running);

        let mut cursor = row_offsets[..rows as usize].to_vec();
        let mut entries = vec![(0i16, 0u32); in_bounds_count];
        for (idx, s) in static_objects.iter().enumerate() {
            if !s.rule.own || s.rule.half {
                continue;
            }
            let col = ((half_w - s.drawn.position[0]) / cell_size).floor() as i32;
            let row = ((s.drawn.position[2] + half_d) / cell_size).floor() as i32;
            if row >= 0
                && row < rows
                && let Ok(col16) = i16::try_from(col)
            {
                let pos = cursor[row as usize] as usize;
                entries[pos] = (col16, idx as u32);
                cursor[row as usize] += 1;
            }
        }

        Self {
            rows,
            row_offsets,
            entries,
            out_of_bounds,
        }
    }

    pub(super) fn collect_xz_indices(
        &self,
        cells: (u32, u32),
        cmin: [f32; 2],
        cmax: [f32; 2],
        out: &mut Vec<u32>,
    ) {
        out.clear();
        if self.entries.is_empty() && self.out_of_bounds.is_empty() {
            return;
        }
        let cell_size = crate::tfl_objects::TFL_CELL_SIZE;
        let half_w = cells.0 as f32 * cell_size * 0.5;
        let half_d = cells.1 as f32 * cell_size * 0.5;
        let min_col = ((half_w - cmax[0]) / cell_size).floor() as i32 - 1;
        let max_col = ((half_w - cmin[0]) / cell_size).floor() as i32 + 1;
        let min_row = ((cmin[1] + half_d) / cell_size).floor() as i32 - 1;
        let max_row = ((cmax[1] + half_d) / cell_size).floor() as i32 + 1;
        if min_col > max_col || min_row > max_row {
            return;
        }
        if self.rows > 0 && !self.row_offsets.is_empty() {
            let r0 = min_row.max(0);
            let r1 = (max_row + 1).min(self.rows);
            for row in r0..r1 {
                let start = self.row_offsets[row as usize] as usize;
                let end = self.row_offsets[row as usize + 1] as usize;
                for &(col, idx) in &self.entries[start..end] {
                    let c = i32::from(col);
                    if c >= min_col && c <= max_col {
                        out.push(idx);
                    }
                }
            }
        }
        for &(col, row, idx) in &self.out_of_bounds {
            if col >= min_col && col <= max_col && row >= min_row && row <= max_row {
                out.push(idx);
            }
        }
        out.sort_unstable();
    }
}

#[derive(Default)]
pub(super) struct TflTickCache {
    pub(super) key: Option<TflTickCacheKey>,
    pub(super) version: u64,
    pub(super) static_objects: Vec<StaticTickObject>,
    pub(super) static_caster_grid: TflStaticCasterGrid,
    pub(super) static_scenery_shadows: Vec<(i32, ObjectShadow)>,
    pub(super) static_unit_shadows: Vec<(i32, ObjectShadow)>,
    pub(super) dynamic_entries: Vec<DynamicTickEntry>,
    pub(super) visible_static_key: Option<(u64, u64, usize)>,
    pub(super) visible_static_drawn: Vec<(
        i32,
        BillboardInstance,
        Option<BillboardInstance>,
        ObjectRule,
    )>,
    pub(super) rippling_static_indices: Vec<usize>,
    pub(super) offscreen_sun_rect_key: Option<(u64, [i32; 4])>,
    pub(super) offscreen_sun_rect_indices: Vec<u32>,
    pub(super) offscreen_sun_static_key: Option<(u64, u64, usize, [i32; 4])>,
    pub(super) offscreen_sun_static_drawn: Vec<BillboardInstance>,
}

#[derive(Default)]
pub(super) struct TflPrepareScratch {
    pub(super) dynamic_objects: Vec<(DrawnObject, ObjectRule, bool)>,
    pub(super) dynamic_scenery_shadows: Vec<(i32, ObjectShadow)>,
    pub(super) dynamic_shadows: Vec<(i32, ObjectShadow)>,
    pub(super) dynamic_drawn: Vec<(
        i32,
        BillboardInstance,
        Option<BillboardInstance>,
        ObjectRule,
    )>,
    pub(super) rippling_drawn: Vec<(
        i32,
        BillboardInstance,
        Option<BillboardInstance>,
        ObjectRule,
    )>,
    pub(super) local_ground: Vec<(DrawnObject, ObjectRule)>,
    pub(super) fire_lights: Vec<mandrake_render::PointLight>,
}

#[derive(Default)]
pub(super) struct TflSceneCaches {
    pub(super) ground_version: u64,
    pub(super) pending_static_shadows: Option<Vec<ObjectShadow>>,
    pub(super) pending_dynamic_shadows: Option<Vec<ObjectShadow>>,
    pub(super) applied_static_version: Option<(u64, u64)>,
    pub(super) applied_dynamic_version: Option<(u64, u64, u64)>,
    pub(super) glow_version: u64,
    pub(super) glow_scratch: Vec<ObjectShadow>,
    pub(super) sight_cache: Option<(u32, bool, Option<crate::world_view::ViewSight>)>,
    pub(super) lit_projectiles: Vec<(usize, mandrake_common::FourCC)>,
    pub(super) lit_projectiles_version: Option<(Option<u64>, u64)>,
    pub(super) view_region: TflViewRegionCache,
    pub(super) live: crate::world_view::tfl::TflLiveCache,
    pub(super) tick: TflTickCache,
    pub(super) shadow: TflShadowCache,
}

impl TflSceneCaches {
    pub(super) fn bump_ground_version(&mut self) {
        self.ground_version = self.ground_version.wrapping_add(1);
    }

    pub(super) fn bump_glow_version(&mut self) {
        self.glow_version = self.glow_version.wrapping_add(1);
    }

    pub(super) fn take_pending_shadows(
        &mut self,
    ) -> (Option<Vec<ObjectShadow>>, Option<Vec<ObjectShadow>>) {
        (
            self.pending_static_shadows.take(),
            self.pending_dynamic_shadows.take(),
        )
    }

    pub(super) fn invalidate_for_jump(&mut self, _rewound: bool) {
        self.applied_static_version = None;
        self.applied_dynamic_version = None;
        self.pending_static_shadows = None;
        self.pending_dynamic_shadows = None;
        self.lit_projectiles_version = None;
        self.lit_projectiles.clear();
        self.bump_glow_version();
        self.bump_ground_version();
        self.sight_cache = None;
        self.live = crate::world_view::tfl::TflLiveCache::default();
        self.tick = TflTickCache::default();
        self.shadow = TflShadowCache::default();
    }

    #[cfg(test)]
    pub(super) fn seed_for_jump_test(&mut self) {
        self.applied_static_version = Some((1, 2));
        self.applied_dynamic_version = Some((1, 2, 3));
        self.pending_static_shadows = Some(Vec::new());
        self.pending_dynamic_shadows = Some(Vec::new());
        self.lit_projectiles_version = Some((Some(9), 0));
        self.lit_projectiles
            .push((42, mandrake_common::FourCC(*b"dwbo")));
        self.sight_cache = Some((7, false, None));
        self.tick.version = 5;
        self.shadow.static_version = 3;
        self.shadow.dynamic_version = 4;
    }

    #[cfg(test)]
    pub(super) fn assert_cleared_after_jump(
        &self,
        prev_glow_version: u64,
        prev_ground_version: u64,
    ) {
        assert_eq!(self.applied_static_version, None);
        assert_eq!(self.applied_dynamic_version, None);
        assert!(self.pending_static_shadows.is_none());
        assert!(self.pending_dynamic_shadows.is_none());
        assert_eq!(self.lit_projectiles_version, None);
        assert!(self.lit_projectiles.is_empty());
        assert_ne!(self.glow_version, prev_glow_version);
        assert_ne!(self.ground_version, prev_ground_version);
        assert!(self.sight_cache.is_none());
        assert!(self.tick.key.is_none());
        assert_eq!(self.tick.version, 0);
        assert_eq!(self.shadow.static_version, 0);
        assert_eq!(self.shadow.dynamic_version, 0);
    }
}
