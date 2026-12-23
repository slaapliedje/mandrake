use mandrake_common::FourCC;

use crate::Simulation;
use crate::engine_rng::{MovementHeader, Unmodelled};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectShape {
    pub collection: FourCC,
    pub sequence: u8,
    pub frame: i8,
    pub view: u8,
    pub facing: u16,
    pub permutation: i16,
    pub mirrored: bool,
    pub z: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ObjectKind {
    Projectile,
    Dormant,
    Copy,
}

impl Simulation {
    pub fn unit_shape(&self, id: u32) -> Option<ObjectShape> {
        let unit = self.units.get(&id)?;
        let facing = unit.engine.as_ref().map_or(0, |m| m.facing);
        let engine_monster = self
            .engine
            .monsters
            .iter()
            .find(|m| m.unit_key() == Some(id));
        let mirrored = engine_monster.is_some_and(|m| m.mirrored);
        let z = engine_monster.map_or(0, |m| m.object.z);
        if self.engine_stop.is_some() {
            return None;
        }
        let w = &self.engine;
        let m = w
            .monsters
            .iter()
            .find(|m| m.unit_key() == Some(id) && m.unmodelled.is_none())?;
        let o = &m.object;
        (o.sequence != 0xff).then_some(ObjectShape {
            collection: o.collection,
            sequence: o.sequence,
            frame: o.frame,
            view: o.view,
            facing,
            permutation: o.permutation,
            mirrored,
            z,
        })
    }

    /// Every unit's shape, as `unit_shape` gives them one at a time, in one pass over the
    /// monsters (in no particular order).
    pub fn unit_shapes(&self, mut each: impl FnMut(u32, ObjectShape)) {
        if self.engine_stop.is_some() {
            return;
        }
        let monsters = &self.engine.monsters;
        // For each id: its first monster, and its first monster that is modelled. Unit ids are
        // usually a compact range, so a table indexed by id (rebuilt each tick, read once a unit)
        // does it; a hash map is kept for a spread of ids. Either way only the order of `each`
        // calls could differ, and that follows `self.units` as before.
        let (mut lo, mut hi) = (u32::MAX, 0u32);
        for m in monsters {
            if let Some(id) = m.unit_key() {
                lo = lo.min(id);
                hi = hi.max(id);
            }
        }
        if lo > hi {
            return;
        }
        const NONE: u32 = u32::MAX;
        let span = (hi - lo) as usize + 1;
        let mut table: Vec<(u32, u32)> = Vec::new();
        let mut found: crate::entities::UnitIdMap<(usize, Option<usize>)> = Default::default();
        if span <= 4 * monsters.len() + 256 {
            table.resize(span, (NONE, NONE));
            for (i, m) in monsters.iter().enumerate() {
                let Some(id) = m.unit_key() else {
                    continue;
                };
                let e = &mut table[(id - lo) as usize];
                if e.0 == NONE {
                    e.0 = i as u32;
                }
                if e.1 == NONE && m.unmodelled.is_none() {
                    e.1 = i as u32;
                }
            }
        } else {
            // Sized up front: grown from empty, its resizes were a measurable share of the 68k's
            // tick.
            found.reserve(monsters.len());
            for (i, m) in monsters.iter().enumerate() {
                let Some(id) = m.unit_key() else {
                    continue;
                };
                let e = found.entry(id).or_insert((i, None));
                if e.1.is_none() && m.unmodelled.is_none() {
                    e.1 = Some(i);
                }
            }
        }
        for (&id, unit) in &self.units {
            let (first, modelled) = if table.is_empty() {
                let Some(&(first, Some(modelled))) = found.get(&id) else {
                    continue;
                };
                (first, modelled)
            } else {
                let Some(&(first, modelled)) =
                    id.checked_sub(lo).and_then(|k| table.get(k as usize))
                else {
                    continue;
                };
                if modelled == NONE {
                    continue;
                }
                (first as usize, modelled as usize)
            };
            let (f, o) = (&monsters[first], &monsters[modelled].object);
            if o.sequence == 0xff {
                continue;
            }
            each(
                id,
                ObjectShape {
                    collection: o.collection,
                    sequence: o.sequence,
                    frame: o.frame,
                    view: o.view,
                    facing: unit.engine.as_ref().map_or(0, |m| m.facing),
                    permutation: o.permutation,
                    mirrored: f.mirrored,
                    z: f.object.z,
                },
            );
        }
    }

    pub fn projectile_objects(&self) -> Vec<crate::ProjectileView> {
        self.projectile_views()
            .into_iter()
            .filter(|v| v.object >= 0)
            .collect()
    }

    #[allow(clippy::type_complexity)]
    pub fn movement_command_destinations(
        &self,
        unit_ids: &[u32],
        points: &[(i32, i32)],
        header: MovementHeader,
    ) -> Result<(Vec<Vec<(i32, i32)>>, Vec<u16>), Unmodelled> {
        let w = &self.engine;
        let monsters: Vec<usize> = unit_ids
            .iter()
            .copied()
            .filter_map(w.monster_index_finder())
            .collect();
        w.movement_command_destinations(&monsters, points, header)
    }

    pub fn unit_is_moving(&self, id: u32) -> bool {
        self.units
            .get(&id)
            .and_then(|u| u.engine.as_ref())
            .is_some_and(|m| m.is_moving(self.engine.monster_flags_by_identifier(id as u16)))
    }

    pub fn terrain_type_at(&self, x: i32, y: i32) -> Option<usize> {
        self.engine_terrain
            .as_ref()
            .or(Some(&self.engine.cells))
            .filter(|c| c.width > 0)
            .map(|c| c.terrain_type(x, y))
    }

    pub fn monster_impassable_mask(&self, id: u32) -> Option<u16> {
        let w = &self.engine;
        w.monsters
            .iter()
            .find(|m| m.unit_key() == Some(id))
            .map(|m| m.impassable)
    }
}
