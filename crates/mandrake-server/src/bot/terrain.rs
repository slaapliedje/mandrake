use std::cmp::Ordering;
use std::collections::BinaryHeap;

use mandrake_rec::{MAX_WAYPOINTS, WORLD_UNITS_PER_CELL};
use mandrake_sim::engine_move::distance2d;
use mandrake_sim::engine_rng::EngineWorld;

use crate::bot::myth2::{self, Myth2EngineWorldView};
use crate::bot::world::BotWorldView;

pub const TILE_CELLS: i32 = 4;
pub const TILE_WORLD_UNITS: i32 = TILE_CELLS * WORLD_UNITS_PER_CELL;

const MIN_WALKABLE_PER_MILLE: u16 = 450;
const BASE_ORTHO_COST: i32 = 10;
const BASE_DIAG_COST: i32 = 14;
const WET_TILE_PENALTY: i32 = 100;
const MAX_ASTAR_EXPANSIONS: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathOptions {
    pub avoid_wet: bool,
    pub enemy_threat_weight: i32,
    pub max_waypoints: usize,
}

impl Default for PathOptions {
    fn default() -> Self {
        Self {
            avoid_wet: false,
            enemy_threat_weight: 0,
            max_waypoints: MAX_WAYPOINTS,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AStarNode {
    f: i32,
    g: i32,
    idx: usize,
}

impl Ord for AStarNode {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .f
            .cmp(&self.f)
            .then_with(|| self.g.cmp(&other.g))
            .then_with(|| other.idx.cmp(&self.idx))
    }
}

impl PartialOrd for AStarNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MediaDepth {
    Dry,
    Shallow,
    Deep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoarseTile {
    pub tile_x: i32,
    pub tile_y: i32,
    pub center: (i32, i32),
    pub passable_per_mille: u16,
    pub mean_z: i32,
    pub media: MediaDepth,
}

impl CoarseTile {
    pub fn is_walkable(&self) -> bool {
        self.passable_per_mille >= MIN_WALKABLE_PER_MILLE
    }
}

#[derive(Debug, Clone)]
pub struct TerrainGrid {
    cell_width: i32,
    cell_height: i32,
    grid_width: usize,
    grid_height: usize,
    tiles: Vec<CoarseTile>,
}

#[derive(Debug, Clone, Default)]
pub struct InfluenceGrid {
    pub enemy_threat: Vec<i32>,
    pub friendly_presence: Vec<i32>,
}

impl TerrainGrid {
    pub fn from_world_view<W: BotWorldView + ?Sized>(world: &W) -> Self {
        let (cell_width, cell_height) = world.map_cells();
        let cell_width = cell_width.max(1);
        let cell_height = cell_height.max(1);

        let grid_width = ((cell_width + TILE_CELLS - 1) / TILE_CELLS).max(1) as usize;
        let grid_height = ((cell_height + TILE_CELLS - 1) / TILE_CELLS).max(1) as usize;
        let has_real_cells = world.has_terrain_cells();

        let map_w_wu = cell_width * WORLD_UNITS_PER_CELL;
        let map_h_wu = cell_height * WORLD_UNITS_PER_CELL;

        let mut tiles = Vec::with_capacity(grid_width * grid_height);
        for ty in 0..grid_height as i32 {
            for tx in 0..grid_width as i32 {
                let cx0 = tx * TILE_CELLS;
                let cy0 = ty * TILE_CELLS;
                let cx1 = (cx0 + TILE_CELLS).min(cell_width);
                let cy1 = (cy0 + TILE_CELLS).min(cell_height);

                let center_x = ((cx0 + cx1) * WORLD_UNITS_PER_CELL / 2).clamp(
                    WORLD_UNITS_PER_CELL / 2,
                    (map_w_wu - WORLD_UNITS_PER_CELL / 2).max(WORLD_UNITS_PER_CELL / 2),
                );
                let center_y = ((cy0 + cy1) * WORLD_UNITS_PER_CELL / 2).clamp(
                    WORLD_UNITS_PER_CELL / 2,
                    (map_h_wu - WORLD_UNITS_PER_CELL / 2).max(WORLD_UNITS_PER_CELL / 2),
                );

                if !has_real_cells {
                    tiles.push(CoarseTile {
                        tile_x: tx,
                        tile_y: ty,
                        center: (center_x, center_y),
                        passable_per_mille: 1000,
                        mean_z: 0,
                        media: MediaDepth::Dry,
                    });
                    continue;
                }

                let mut total_halves = 0i32;
                let mut walkable_halves = 0i32;
                let mut z_sum = 0i64;
                let mut z_count = 0i64;
                let mut z_all_sum = 0i64;
                let mut z_all_count = 0i64;
                let mut shallow_cells = 0i32;
                let mut deep_cells = 0i32;

                for cy in cy0..cy1 {
                    for cx in cx0..cx1 {
                        let sample = world.sample_cell_terrain(cx, cy);
                        z_all_sum += i64::from(sample.ground_z);
                        z_all_count += 1;
                        total_halves += 2;

                        if sample.killed {
                            continue;
                        }

                        let halves = i32::from(sample.walkable_halves.min(2));
                        walkable_halves += halves;
                        if halves > 0 {
                            z_sum += i64::from(sample.ground_z);
                            z_count += 1;
                        }

                        match sample.media {
                            MediaDepth::Dry => {}
                            MediaDepth::Shallow => shallow_cells += 1,
                            MediaDepth::Deep => deep_cells += 1,
                        }
                    }
                }

                let passable_per_mille = if total_halves > 0 {
                    ((walkable_halves * 1000) / total_halves).clamp(0, 1000) as u16
                } else {
                    0
                };
                let mean_z = if z_count > 0 {
                    (z_sum / z_count) as i32
                } else if z_all_count > 0 {
                    (z_all_sum / z_all_count) as i32
                } else {
                    0
                };
                let media = if deep_cells > 0 {
                    MediaDepth::Deep
                } else if shallow_cells > 0 {
                    MediaDepth::Shallow
                } else {
                    MediaDepth::Dry
                };

                tiles.push(CoarseTile {
                    tile_x: tx,
                    tile_y: ty,
                    center: (center_x, center_y),
                    passable_per_mille,
                    mean_z,
                    media,
                });
            }
        }

        Self {
            cell_width,
            cell_height,
            grid_width,
            grid_height,
            tiles,
        }
    }

    pub fn from_world(world: &EngineWorld) -> Self {
        Self::from_world_view(&Myth2EngineWorldView::new(world))
    }

    pub fn from_tiles(
        cell_width: i32,
        cell_height: i32,
        grid_width: usize,
        grid_height: usize,
        tiles: Vec<CoarseTile>,
    ) -> Self {
        debug_assert_eq!(tiles.len(), grid_width.saturating_mul(grid_height));
        Self {
            cell_width: cell_width.max(1),
            cell_height: cell_height.max(1),
            grid_width,
            grid_height,
            tiles,
        }
    }

    pub fn matches_world_view<W: BotWorldView + ?Sized>(&self, world: &W) -> bool {
        let (cw, ch) = world.map_cells();
        self.cell_width == cw.max(1) && self.cell_height == ch.max(1)
    }

    pub fn matches_world(&self, world: &EngineWorld) -> bool {
        self.matches_world_view(&Myth2EngineWorldView::new(world))
    }

    pub fn grid_dimensions(&self) -> (usize, usize) {
        (self.grid_width, self.grid_height)
    }

    pub fn tiles(&self) -> &[CoarseTile] {
        &self.tiles
    }

    pub fn tile(&self, tx: usize, ty: usize) -> Option<&CoarseTile> {
        if tx >= self.grid_width || ty >= self.grid_height {
            return None;
        }
        self.tiles.get(ty * self.grid_width + tx)
    }

    pub fn tile_index_at_world(&self, x: i32, y: i32) -> usize {
        let tx = (x / TILE_WORLD_UNITS).clamp(0, self.grid_width as i32 - 1) as usize;
        let ty = (y / TILE_WORLD_UNITS).clamp(0, self.grid_height as i32 - 1) as usize;
        ty * self.grid_width + tx
    }

    pub fn tile_at_world(&self, x: i32, y: i32) -> &CoarseTile {
        let idx = self.tile_index_at_world(x, y);
        &self.tiles[idx]
    }

    pub fn build_influence(
        &self,
        friendly_units: &[((i32, i32), i32)],
        enemy_units: &[((i32, i32), i32)],
    ) -> InfluenceGrid {
        let len = self.tiles.len();
        let mut grid = InfluenceGrid {
            enemy_threat: vec![0; len],
            friendly_presence: vec![0; len],
        };
        let influence_radius = 10 * WORLD_UNITS_PER_CELL;

        for (idx, tile) in self.tiles.iter().enumerate() {
            let mut threat = 0i32;
            for &(epos, eval) in enemy_units {
                let d = distance2d(tile.center.0 - epos.0, tile.center.1 - epos.1);
                if d < influence_radius {
                    let weight = influence_radius - d;
                    threat = threat.saturating_add(
                        ((i64::from(eval) * i64::from(weight)) / i64::from(influence_radius))
                            as i32,
                    );
                }
            }
            let mut friendly = 0i32;
            for &(fpos, fval) in friendly_units {
                let d = distance2d(tile.center.0 - fpos.0, tile.center.1 - fpos.1);
                if d < influence_radius {
                    let weight = influence_radius - d;
                    friendly = friendly.saturating_add(
                        ((i64::from(fval) * i64::from(weight)) / i64::from(influence_radius))
                            as i32,
                    );
                }
            }
            grid.enemy_threat[idx] = threat;
            grid.friendly_presence[idx] = friendly;
        }

        grid
    }

    pub fn choose_vanguard_anchor(
        &self,
        origin: (i32, i32),
        goal: (i32, i32),
        max_step_wu: i32,
        influence: &InfluenceGrid,
    ) -> (i32, i32) {
        let dist_to_goal = distance2d(goal.0 - origin.0, goal.1 - origin.1);
        if dist_to_goal <= 7 * WORLD_UNITS_PER_CELL {
            let goal_tile = self.tile_at_world(goal.0, goal.1);
            if goal_tile.is_walkable() && goal_tile.media != MediaDepth::Deep {
                return goal;
            }
        }
        let desired = if dist_to_goal <= max_step_wu || max_step_wu <= 0 {
            goal
        } else {
            let dx =
                i64::from(goal.0 - origin.0) * i64::from(max_step_wu) / i64::from(dist_to_goal);
            let dy =
                i64::from(goal.1 - origin.1) * i64::from(max_step_wu) / i64::from(dist_to_goal);
            (origin.0 + dx as i32, origin.1 + dy as i32)
        };

        let search_radius = 6 * WORLD_UNITS_PER_CELL;
        let mut best: Option<(i64, (i32, i32))> = None;
        for (idx, tile) in self.tiles.iter().enumerate() {
            if !tile.is_walkable() {
                continue;
            }
            let d = distance2d(tile.center.0 - desired.0, tile.center.1 - desired.1);
            if d > search_radius {
                continue;
            }
            let media_penalty = match tile.media {
                MediaDepth::Dry => 0i64,
                MediaDepth::Shallow => 300,
                MediaDepth::Deep => 2_500,
            };
            let score =
                -i64::from(d) + i64::from(tile.mean_z) * 2 + i64::from(tile.passable_per_mille) / 2
                    - i64::from(influence.enemy_threat[idx]) / 4
                    - media_penalty;
            if best.is_none_or(|(b, _)| score > b) {
                best = Some((score, tile.center));
            }
        }
        best.map_or(desired, |(_, pos)| pos)
    }

    pub fn choose_support_perch(
        &self,
        vanguard_pos: (i32, i32),
        threat_pos: (i32, i32),
        forbid_deep_media: bool,
        max_weapon_range: i32,
        influence: &InfluenceGrid,
    ) -> (i32, i32) {
        self.choose_support_perch_with_los_view::<Myth2EngineWorldView<'_>>(
            None,
            vanguard_pos,
            threat_pos,
            forbid_deep_media,
            max_weapon_range,
            false,
            5 * WORLD_UNITS_PER_CELL,
            4,
            influence,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn choose_support_perch_with_los(
        &self,
        world: Option<&EngineWorld>,
        vanguard_pos: (i32, i32),
        threat_pos: (i32, i32),
        forbid_deep_media: bool,
        max_weapon_range: i32,
        high_arc: bool,
        ideal_back_wu: i32,
        elevation_weight: i32,
        influence: &InfluenceGrid,
    ) -> (i32, i32) {
        let view = world.map(Myth2EngineWorldView::new);
        self.choose_support_perch_with_los_view(
            view.as_ref(),
            vanguard_pos,
            threat_pos,
            forbid_deep_media,
            max_weapon_range,
            high_arc,
            ideal_back_wu,
            elevation_weight,
            influence,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn choose_support_perch_with_los_view<W: BotWorldView + ?Sized>(
        &self,
        world: Option<&W>,
        vanguard_pos: (i32, i32),
        threat_pos: (i32, i32),
        forbid_deep_media: bool,
        max_weapon_range: i32,
        high_arc: bool,
        ideal_back_wu: i32,
        elevation_weight: i32,
        influence: &InfluenceGrid,
    ) -> (i32, i32) {
        let vx = vanguard_pos.0 - threat_pos.0;
        let vy = vanguard_pos.1 - threat_pos.1;
        let vlen = distance2d(vx, vy).max(1);
        let ideal_back = ideal_back_wu.clamp(3 * WORLD_UNITS_PER_CELL, 9 * WORLD_UNITS_PER_CELL);
        let ideal = (
            vanguard_pos.0 + ((i64::from(vx) * i64::from(ideal_back)) / i64::from(vlen)) as i32,
            vanguard_pos.1 + ((i64::from(vy) * i64::from(ideal_back)) / i64::from(vlen)) as i32,
        );

        let min_behind = 3 * WORLD_UNITS_PER_CELL;
        let max_behind = 9 * WORLD_UNITS_PER_CELL;
        let effective_range = max_weapon_range.max(6 * WORLD_UNITS_PER_CELL);
        let threat_z = world.map_or(self.tile_at_world(threat_pos.0, threat_pos.1).mean_z, |w| {
            w.sample_ground_z(threat_pos)
        });
        let elev_w = i64::from(elevation_weight.max(1));

        let mut best: Option<(i64, (i32, i32))> = None;
        for (idx, tile) in self.tiles.iter().enumerate() {
            if !tile.is_walkable() {
                continue;
            }
            if forbid_deep_media && tile.media == MediaDepth::Deep {
                continue;
            }
            let dist_vanguard = distance2d(
                tile.center.0 - vanguard_pos.0,
                tile.center.1 - vanguard_pos.1,
            );
            if !(min_behind..=max_behind).contains(&dist_vanguard) {
                continue;
            }
            let dist_ideal = distance2d(tile.center.0 - ideal.0, tile.center.1 - ideal.1);
            if dist_ideal > 8 * WORLD_UNITS_PER_CELL {
                continue;
            }
            let dist_threat =
                distance2d(tile.center.0 - threat_pos.0, tile.center.1 - threat_pos.1);
            let range_penalty = if dist_threat > effective_range + 2 * WORLD_UNITS_PER_CELL {
                i64::from(dist_threat - effective_range)
            } else if dist_threat < 3 * WORLD_UNITS_PER_CELL {
                3_000
            } else {
                0
            };
            let los_penalty = if let Some(w) = world
                && !w.has_clear_ballistic_los(
                    tile.center,
                    tile.mean_z,
                    threat_pos,
                    threat_z,
                    high_arc,
                ) {
                6_000i64
            } else {
                0
            };
            let media_bonus = match tile.media {
                MediaDepth::Dry => 1_200i64,
                MediaDepth::Shallow => -400,
                MediaDepth::Deep => -8_000,
            };
            let score = media_bonus + i64::from(tile.mean_z) * elev_w
                - i64::from(dist_ideal)
                - i64::from(influence.enemy_threat[idx])
                - range_penalty
                - los_penalty;
            if best.is_none_or(|(b, _)| score > b) {
                best = Some((score, tile.center));
            }
        }

        if let Some((_, pos)) = best {
            return pos;
        }

        let mut fallback: Option<(i64, (i32, i32))> = None;
        for (idx, tile) in self.tiles.iter().enumerate() {
            if !tile.is_walkable() || (forbid_deep_media && tile.media == MediaDepth::Deep) {
                continue;
            }
            let dist_ideal = distance2d(tile.center.0 - ideal.0, tile.center.1 - ideal.1);
            let media_bonus = if tile.media == MediaDepth::Dry {
                1_000i64
            } else {
                0
            };
            let los_penalty = if let Some(w) = world
                && !w.has_clear_ballistic_los(
                    tile.center,
                    tile.mean_z,
                    threat_pos,
                    threat_z,
                    high_arc,
                ) {
                4_000i64
            } else {
                0
            };
            let score = media_bonus + i64::from(tile.mean_z) * 3
                - i64::from(dist_ideal)
                - i64::from(influence.enemy_threat[idx])
                - los_penalty;
            if fallback.is_none_or(|(b, _)| score > b) {
                fallback = Some((score, tile.center));
            }
        }
        fallback.map_or(ideal, |(_, pos)| pos)
    }

    pub fn choose_high_ground_staging(
        &self,
        army_center: (i32, i32),
        reference_pos: (i32, i32),
        min_standoff_wu: i32,
        max_standoff_wu: i32,
        influence: &InfluenceGrid,
    ) -> (i32, i32) {
        let ax = i64::from(army_center.0 - reference_pos.0);
        let ay = i64::from(army_center.1 - reference_pos.1);
        let army_ref_dist = i64::from(distance2d(
            army_center.0 - reference_pos.0,
            army_center.1 - reference_pos.1,
        ));
        let mut best: Option<(i64, (i32, i32))> = None;
        for (idx, tile) in self.tiles.iter().enumerate() {
            if !tile.is_walkable() || tile.media == MediaDepth::Deep {
                continue;
            }
            let tx = i64::from(tile.center.0 - reference_pos.0);
            let ty = i64::from(tile.center.1 - reference_pos.1);
            let d_ref = distance2d(
                tile.center.0 - reference_pos.0,
                tile.center.1 - reference_pos.1,
            );
            if d_ref < min_standoff_wu || d_ref > max_standoff_wu {
                continue;
            }
            let d_army = distance2d(tile.center.0 - army_center.0, tile.center.1 - army_center.1);
            let approach_bonus = if army_ref_dist > 0 && d_ref > 0 {
                let cos_mille = (ax * tx + ay * ty) * 1_000 / (army_ref_dist * i64::from(d_ref));
                cos_mille * 4
            } else {
                0
            };
            let dry_bonus = if tile.media == MediaDepth::Dry {
                800i64
            } else {
                0
            };
            let score = dry_bonus + i64::from(tile.mean_z) * 3 + approach_bonus
                - i64::from(d_army)
                - i64::from(influence.enemy_threat[idx]) * 2;
            if best.is_none_or(|(b, _)| score > b) {
                best = Some((score, tile.center));
            }
        }
        best.map_or(army_center, |(_, pos)| pos)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn choose_safe_high_ground_staging(
        &self,
        army_center: (i32, i32),
        reference_pos: (i32, i32),
        min_standoff_wu: i32,
        max_standoff_wu: i32,
        avoid_pos: (i32, i32),
        min_avoid_dist_wu: i32,
        influence: &InfluenceGrid,
    ) -> Option<(i32, i32)> {
        let ax = i64::from(army_center.0 - reference_pos.0);
        let ay = i64::from(army_center.1 - reference_pos.1);
        let army_ref_dist = i64::from(distance2d(
            army_center.0 - reference_pos.0,
            army_center.1 - reference_pos.1,
        ));
        let mut best: Option<(i64, (i32, i32))> = None;
        for (idx, tile) in self.tiles.iter().enumerate() {
            if !tile.is_walkable() || tile.media == MediaDepth::Deep {
                continue;
            }
            let tx = i64::from(tile.center.0 - reference_pos.0);
            let ty = i64::from(tile.center.1 - reference_pos.1);
            let d_ref = distance2d(
                tile.center.0 - reference_pos.0,
                tile.center.1 - reference_pos.1,
            );
            if d_ref < min_standoff_wu || d_ref > max_standoff_wu {
                continue;
            }
            let d_avoid = distance2d(tile.center.0 - avoid_pos.0, tile.center.1 - avoid_pos.1);
            if d_avoid < min_avoid_dist_wu {
                continue;
            }
            let d_army = distance2d(tile.center.0 - army_center.0, tile.center.1 - army_center.1);
            let approach_bonus = if army_ref_dist > 0 && d_ref > 0 {
                let cos_mille = (ax * tx + ay * ty) * 1_000 / (army_ref_dist * i64::from(d_ref));
                cos_mille * 4
            } else {
                0
            };
            let dry_bonus = if tile.media == MediaDepth::Dry {
                800i64
            } else {
                0
            };
            let score =
                dry_bonus + i64::from(tile.mean_z) * 3 + approach_bonus + i64::from(d_avoid)
                    - i64::from(d_army)
                    - i64::from(influence.enemy_threat[idx]) * 6;
            if best.is_none_or(|(b, _)| score > b) {
                best = Some((score, tile.center));
            }
        }
        best.map(|(_, pos)| pos)
    }

    pub fn corridor_approach_penalty(&self, origin: (i32, i32), goal: (i32, i32)) -> (i32, u16) {
        let origin_tile = self.tile_at_world(origin.0, origin.1);
        let goal_tile = self.tile_at_world(goal.0, goal.1);
        let dist = distance2d(goal.0 - origin.0, goal.1 - origin.1);
        let steps = (dist / (TILE_WORLD_UNITS / 2)).max(1);
        let mut max_z = goal_tile.mean_z;
        let mut min_passable = origin_tile
            .passable_per_mille
            .min(goal_tile.passable_per_mille);

        for i in 1..steps {
            let sx = origin.0
                + ((i64::from(goal.0 - origin.0) * i64::from(i)) / i64::from(steps)) as i32;
            let sy = origin.1
                + ((i64::from(goal.1 - origin.1) * i64::from(i)) / i64::from(steps)) as i32;
            let tile = self.tile_at_world(sx, sy);
            max_z = max_z.max(tile.mean_z);
            min_passable = min_passable.min(tile.passable_per_mille);
        }

        let climb = (max_z - origin_tile.mean_z).max(0);
        (climb, min_passable)
    }

    pub fn corridor_has_wet_crossing(&self, origin: (i32, i32), goal: (i32, i32)) -> bool {
        let dist = distance2d(goal.0 - origin.0, goal.1 - origin.1);
        let steps = (dist / (TILE_WORLD_UNITS / 2)).max(1);
        for i in 1..=steps {
            let sx = origin.0
                + ((i64::from(goal.0 - origin.0) * i64::from(i)) / i64::from(steps)) as i32;
            let sy = origin.1
                + ((i64::from(goal.1 - origin.1) * i64::from(i)) / i64::from(steps)) as i32;
            if self.tile_at_world(sx, sy).media != MediaDepth::Dry {
                return true;
            }
        }
        false
    }

    pub fn plan_waypoints(
        &self,
        start: (i32, i32),
        goal: (i32, i32),
        influence: Option<&InfluenceGrid>,
        options: PathOptions,
    ) -> Vec<(i32, i32)> {
        let max_waypoints = options.max_waypoints.clamp(1, MAX_WAYPOINTS);
        if self.tiles.is_empty()
            || self.grid_width == 0
            || self.grid_height == 0
            || max_waypoints <= 1
        {
            return vec![goal];
        }
        if distance2d(goal.0 - start.0, goal.1 - start.1) <= 8 * WORLD_UNITS_PER_CELL {
            return vec![goal];
        }

        let start_idx = self.tile_index_at_world(start.0, start.1);
        let goal_idx = self.tile_index_at_world(goal.0, goal.1);
        if start_idx == goal_idx {
            return vec![goal];
        }

        if self.is_direct_segment_clear(start, goal, start_idx, goal_idx, influence, options) {
            return vec![goal];
        }

        let Some(tile_path) = self.astar_tile_path(start_idx, goal_idx, influence, options) else {
            return vec![goal];
        };

        self.simplify_tile_path(start, goal, &tile_path, influence, options, max_waypoints)
    }

    fn is_tile_passable(&self, idx: usize) -> bool {
        self.tiles
            .get(idx)
            .is_some_and(|t| t.is_walkable() && t.media != MediaDepth::Deep)
    }

    fn tile_threat_penalty(
        &self,
        tile_idx: usize,
        influence: Option<&InfluenceGrid>,
        weight: i32,
    ) -> i32 {
        if weight <= 0 {
            return 0;
        }
        let Some(grid) = influence else {
            return 0;
        };
        let threat = grid.enemy_threat.get(tile_idx).copied().unwrap_or(0).max(0);
        if threat == 0 {
            return 0;
        }
        let scaled = (i64::from(threat) * i64::from(weight)) / 32;
        scaled.clamp(1, 600) as i32
    }

    fn octile_heuristic(&self, a: usize, b: usize) -> i32 {
        let ax = (a % self.grid_width) as i32;
        let ay = (a / self.grid_width) as i32;
        let bx = (b % self.grid_width) as i32;
        let by = (b / self.grid_width) as i32;
        let dx = (ax - bx).abs();
        let dy = (ay - by).abs();
        let min = dx.min(dy);
        let max = dx.max(dy);
        BASE_DIAG_COST * min + BASE_ORTHO_COST * (max - min)
    }

    fn is_direct_segment_clear(
        &self,
        start: (i32, i32),
        goal: (i32, i32),
        start_idx: usize,
        goal_idx: usize,
        influence: Option<&InfluenceGrid>,
        options: PathOptions,
    ) -> bool {
        self.is_shortcut_segment_safe(
            start,
            goal,
            start_idx,
            goal_idx,
            influence,
            !options.avoid_wet,
            options.enemy_threat_weight,
            0,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn is_shortcut_segment_safe(
        &self,
        from: (i32, i32),
        to: (i32, i32),
        from_tile: usize,
        to_tile: usize,
        influence: Option<&InfluenceGrid>,
        allow_wet: bool,
        enemy_threat_weight: i32,
        max_allowed_threat_penalty: i32,
    ) -> bool {
        let dist = distance2d(to.0 - from.0, to.1 - from.1);
        let steps = (dist / (TILE_WORLD_UNITS / 2)).max(1);
        for i in 1..steps {
            let sx = from.0 + ((i64::from(to.0 - from.0) * i64::from(i)) / i64::from(steps)) as i32;
            let sy = from.1 + ((i64::from(to.1 - from.1) * i64::from(i)) / i64::from(steps)) as i32;
            let idx = self.tile_index_at_world(sx, sy);
            if idx == from_tile || idx == to_tile {
                continue;
            }
            if !self.is_tile_passable(idx) {
                return false;
            }
            if !allow_wet && self.tiles[idx].media != MediaDepth::Dry {
                return false;
            }
            if enemy_threat_weight > 0
                && self.tile_threat_penalty(idx, influence, enemy_threat_weight)
                    > max_allowed_threat_penalty
            {
                return false;
            }
        }
        true
    }

    fn astar_tile_path(
        &self,
        start_idx: usize,
        goal_idx: usize,
        influence: Option<&InfluenceGrid>,
        options: PathOptions,
    ) -> Option<Vec<usize>> {
        let n = self.tiles.len();
        let max_expansions = n.min(MAX_ASTAR_EXPANSIONS);
        let mut g_score = vec![i32::MAX; n];
        let mut came_from = vec![usize::MAX; n];
        let mut closed = vec![false; n];
        let mut open = BinaryHeap::new();

        g_score[start_idx] = 0;
        open.push(AStarNode {
            f: self.octile_heuristic(start_idx, goal_idx),
            g: 0,
            idx: start_idx,
        });

        let gw = self.grid_width as i32;
        let gh = self.grid_height as i32;
        let mut expansions = 0usize;

        while let Some(current) = open.pop() {
            if closed[current.idx] {
                continue;
            }
            if current.idx == goal_idx {
                let mut path = Vec::new();
                let mut cur = goal_idx;
                while cur != usize::MAX {
                    path.push(cur);
                    if cur == start_idx {
                        break;
                    }
                    cur = came_from[cur];
                }
                path.reverse();
                return Some(path);
            }

            closed[current.idx] = true;
            expansions += 1;
            if expansions > max_expansions {
                break;
            }

            let cx = (current.idx % self.grid_width) as i32;
            let cy = (current.idx / self.grid_width) as i32;

            for &(dx, dy) in &[
                (-1, 0),
                (1, 0),
                (0, -1),
                (0, 1),
                (-1, -1),
                (1, -1),
                (-1, 1),
                (1, 1),
            ] {
                let nx = cx + dx;
                let ny = cy + dy;
                if nx < 0 || nx >= gw || ny < 0 || ny >= gh {
                    continue;
                }
                let next_idx = (ny as usize) * self.grid_width + (nx as usize);
                if closed[next_idx] {
                    continue;
                }
                if next_idx != goal_idx && !self.is_tile_passable(next_idx) {
                    continue;
                }
                if dx != 0 && dy != 0 {
                    let ortho_a = (cy as usize) * self.grid_width + (nx as usize);
                    let ortho_b = (ny as usize) * self.grid_width + (cx as usize);
                    if !self.is_tile_passable(ortho_a) || !self.is_tile_passable(ortho_b) {
                        continue;
                    }
                }

                let mut step_cost = if dx != 0 && dy != 0 {
                    BASE_DIAG_COST
                } else {
                    BASE_ORTHO_COST
                };
                if next_idx != goal_idx {
                    if options.avoid_wet && self.tiles[next_idx].media != MediaDepth::Dry {
                        step_cost = step_cost.saturating_add(WET_TILE_PENALTY);
                    }
                    if options.enemy_threat_weight > 0 {
                        step_cost = step_cost.saturating_add(self.tile_threat_penalty(
                            next_idx,
                            influence,
                            options.enemy_threat_weight,
                        ));
                    }
                }

                let tentative_g = current.g.saturating_add(step_cost);
                if tentative_g < g_score[next_idx] {
                    came_from[next_idx] = current.idx;
                    g_score[next_idx] = tentative_g;
                    let f = tentative_g.saturating_add(self.octile_heuristic(next_idx, goal_idx));
                    open.push(AStarNode {
                        f,
                        g: tentative_g,
                        idx: next_idx,
                    });
                }
            }
        }

        None
    }

    fn simplify_tile_path(
        &self,
        start: (i32, i32),
        goal: (i32, i32),
        tile_path: &[usize],
        influence: Option<&InfluenceGrid>,
        options: PathOptions,
        max_waypoints: usize,
    ) -> Vec<(i32, i32)> {
        if tile_path.len() <= 2 {
            return vec![goal];
        }
        let start_idx = tile_path[0];
        let goal_idx = *tile_path.last().unwrap_or(&start_idx);

        let mut key_points: Vec<(i32, i32)> = Vec::new();
        let mut cur_i = 0usize;
        let mut cur_pos = start;

        while cur_i + 1 < tile_path.len() {
            let mut best_next = cur_i + 1;
            let mut path_has_wet = false;
            let mut path_max_threat = 0i32;

            for cand_i in (cur_i + 1)..tile_path.len() {
                let cand_tile = tile_path[cand_i];
                if cand_tile != start_idx && cand_tile != goal_idx {
                    if self.tiles[cand_tile].media != MediaDepth::Dry {
                        path_has_wet = true;
                    }
                    if options.enemy_threat_weight > 0 {
                        let p = self.tile_threat_penalty(
                            cand_tile,
                            influence,
                            options.enemy_threat_weight,
                        );
                        path_max_threat = path_max_threat.max(p);
                    }
                }
                let cand_pos = if cand_i + 1 == tile_path.len() {
                    goal
                } else {
                    self.tiles[cand_tile].center
                };
                let allow_wet = !options.avoid_wet || path_has_wet;
                if self.is_shortcut_segment_safe(
                    cur_pos,
                    cand_pos,
                    tile_path[cur_i],
                    cand_tile,
                    influence,
                    allow_wet,
                    options.enemy_threat_weight,
                    path_max_threat,
                ) {
                    best_next = cand_i;
                }
            }

            if best_next + 1 >= tile_path.len() {
                break;
            }
            let next_tile = tile_path[best_next];
            if self.is_tile_passable(next_tile) {
                let pt = self.tiles[next_tile].center;
                if pt != start && pt != goal && key_points.last().copied() != Some(pt) {
                    key_points.push(pt);
                }
                cur_pos = pt;
            }
            cur_i = best_next;
        }

        let max_intermediate = max_waypoints.saturating_sub(1);
        while key_points.len() > max_intermediate {
            let mut worst_idx = 0usize;
            let mut worst_dev = i64::MAX;
            for i in 0..key_points.len() {
                let prev = if i == 0 { start } else { key_points[i - 1] };
                let curr = key_points[i];
                let next = if i + 1 == key_points.len() {
                    goal
                } else {
                    key_points[i + 1]
                };
                let dev = point_line_deviation_wu(prev, curr, next);
                if dev < worst_dev {
                    worst_dev = dev;
                    worst_idx = i;
                }
            }
            key_points.remove(worst_idx);
        }

        key_points.push(goal);
        key_points
    }
}

fn point_line_deviation_wu(a: (i32, i32), b: (i32, i32), c: (i32, i32)) -> i64 {
    let dx = i64::from(c.0) - i64::from(a.0);
    let dy = i64::from(c.1) - i64::from(a.1);
    let cross = (i64::from(b.0) - i64::from(a.0)) * dy - (i64::from(b.1) - i64::from(a.1)) * dx;
    let len = i64::from(distance2d(c.0 - a.0, c.1 - a.1)).max(1);
    cross.abs() / len
}

pub fn sample_ground_z(world: &EngineWorld, pos: (i32, i32)) -> i32 {
    myth2::sample_ground_z(world, pos)
}

pub fn is_point_wet_for_explosives(world: &EngineWorld, pos: (i32, i32)) -> bool {
    myth2::is_point_wet_for_explosives(world, pos)
}

pub fn has_clear_ballistic_los_view<W: BotWorldView + ?Sized>(
    world: &W,
    shooter_pos: (i32, i32),
    shooter_z: i32,
    target_pos: (i32, i32),
    target_z: i32,
    high_arc: bool,
) -> bool {
    world.has_clear_ballistic_los(shooter_pos, shooter_z, target_pos, target_z, high_arc)
}

pub fn has_clear_ballistic_los(
    world: &EngineWorld,
    shooter_pos: (i32, i32),
    shooter_z: i32,
    target_pos: (i32, i32),
    target_z: i32,
    high_arc: bool,
) -> bool {
    has_clear_ballistic_los_view(
        &Myth2EngineWorldView::new(world),
        shooter_pos,
        shooter_z,
        target_pos,
        target_z,
        high_arc,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_grid(gw: usize, gh: usize) -> TerrainGrid {
        let mut tiles = Vec::with_capacity(gw * gh);
        for ty in 0..gh as i32 {
            for tx in 0..gw as i32 {
                tiles.push(CoarseTile {
                    tile_x: tx,
                    tile_y: ty,
                    center: (
                        tx * TILE_WORLD_UNITS + TILE_WORLD_UNITS / 2,
                        ty * TILE_WORLD_UNITS + TILE_WORLD_UNITS / 2,
                    ),
                    passable_per_mille: 1000,
                    mean_z: 0,
                    media: MediaDepth::Dry,
                });
            }
        }
        TerrainGrid::from_tiles(
            gw as i32 * TILE_CELLS,
            gh as i32 * TILE_CELLS,
            gw,
            gh,
            tiles,
        )
    }

    fn set_tile(grid: &mut TerrainGrid, tx: usize, ty: usize, passable: u16, media: MediaDepth) {
        let idx = ty * grid.grid_width + tx;
        grid.tiles[idx].passable_per_mille = passable;
        grid.tiles[idx].media = media;
    }

    fn segment_hits_blocked(grid: &TerrainGrid, a: (i32, i32), b: (i32, i32)) -> bool {
        let dist = distance2d(b.0 - a.0, b.1 - a.1);
        let steps = (dist / (TILE_WORLD_UNITS / 2)).max(1);
        for i in 1..steps {
            let sx = a.0 + ((i64::from(b.0 - a.0) * i64::from(i)) / i64::from(steps)) as i32;
            let sy = a.1 + ((i64::from(b.1 - a.1) * i64::from(i)) / i64::from(steps)) as i32;
            let idx = grid.tile_index_at_world(sx, sy);
            if !grid.is_tile_passable(idx) {
                return true;
            }
        }
        false
    }

    #[test]
    fn plan_waypoints_fast_path_on_short_move_and_open_ground() {
        let grid = synthetic_grid(16, 16);
        let start = grid.tile(2, 8).unwrap().center;
        let near_goal = (start.0 + 6 * WORLD_UNITS_PER_CELL, start.1);
        assert_eq!(
            grid.plan_waypoints(start, near_goal, None, PathOptions::default()),
            vec![near_goal]
        );

        let far_goal = grid.tile(14, 8).unwrap().center;
        assert_eq!(
            grid.plan_waypoints(start, far_goal, None, PathOptions::default()),
            vec![far_goal]
        );
    }

    #[test]
    fn plan_waypoints_routes_around_impassable_wall_and_deep_lake() {
        let mut grid = synthetic_grid(16, 16);
        for ty in 4..13 {
            set_tile(&mut grid, 8, ty, 0, MediaDepth::Dry);
            set_tile(&mut grid, 9, ty, 1000, MediaDepth::Deep);
        }

        let start = grid.tile(2, 8).unwrap().center;
        let goal = (
            grid.tile(14, 8).unwrap().center.0 + 123,
            grid.tile(14, 8).unwrap().center.1 - 77,
        );
        let waypoints = grid.plan_waypoints(start, goal, None, PathOptions::default());

        assert!(
            (2..=MAX_WAYPOINTS).contains(&waypoints.len()),
            "expected 2..=4 waypoints around obstacle, got {waypoints:?}"
        );
        assert_eq!(waypoints.last().copied(), Some(goal));

        let mut prev = start;
        for &wp in &waypoints {
            assert!(
                !segment_hits_blocked(&grid, prev, wp),
                "segment {prev:?} -> {wp:?} crossed blocked tile"
            );
            prev = wp;
        }
        for &wp in &waypoints[..waypoints.len() - 1] {
            let tile = grid.tile_at_world(wp.0, wp.1);
            assert!(tile.is_walkable() && tile.media != MediaDepth::Deep);
        }
    }

    #[test]
    fn plan_waypoints_routes_explosives_over_dry_bridge_and_others_directly() {
        let mut grid = synthetic_grid(16, 16);
        for ty in 0..16 {
            if ty != 3 {
                set_tile(&mut grid, 8, ty, 1000, MediaDepth::Shallow);
            }
        }

        let start = grid.tile(2, 8).unwrap().center;
        let goal = grid.tile(14, 8).unwrap().center;

        let direct = grid.plan_waypoints(
            start,
            goal,
            None,
            PathOptions {
                avoid_wet: false,
                enemy_threat_weight: 0,
                max_waypoints: MAX_WAYPOINTS,
            },
        );
        assert_eq!(direct, vec![goal]);

        let dry = grid.plan_waypoints(
            start,
            goal,
            None,
            PathOptions {
                avoid_wet: true,
                enemy_threat_weight: 0,
                max_waypoints: MAX_WAYPOINTS,
            },
        );
        assert!(
            (2..=MAX_WAYPOINTS).contains(&dry.len()),
            "expected dry-bridge detour waypoints, got {dry:?}"
        );
        assert_eq!(dry.last().copied(), Some(goal));

        let mut prev = start;
        for &wp in &dry {
            assert!(
                !grid.corridor_has_wet_crossing(prev, wp),
                "dry route segment {prev:?} -> {wp:?} crossed wet tile"
            );
            prev = wp;
        }
    }

    #[test]
    fn plan_waypoints_arcs_around_enemy_threat_zone_when_flanking() {
        let grid = synthetic_grid(18, 18);
        let center_enemy = grid.tile(9, 9).unwrap().center;
        let enemies = [
            (center_enemy, 250),
            ((center_enemy.0 + 512, center_enemy.1), 250),
            ((center_enemy.0 - 512, center_enemy.1), 250),
        ];
        let influence = grid.build_influence(&[], &enemies);

        let start = grid.tile(2, 9).unwrap().center;
        let goal = grid.tile(16, 9).unwrap().center;

        let direct = grid.plan_waypoints(start, goal, Some(&influence), PathOptions::default());
        assert_eq!(direct, vec![goal]);

        let flank = grid.plan_waypoints(
            start,
            goal,
            Some(&influence),
            PathOptions {
                avoid_wet: false,
                enemy_threat_weight: 16,
                max_waypoints: MAX_WAYPOINTS,
            },
        );
        assert!(
            (2..=MAX_WAYPOINTS).contains(&flank.len()),
            "expected flanking arc waypoints, got {flank:?}"
        );
        assert_eq!(flank.last().copied(), Some(goal));

        let max_lateral_dev = flank[..flank.len() - 1]
            .iter()
            .map(|&wp| (wp.1 - start.1).abs())
            .max()
            .unwrap_or(0);
        assert!(
            max_lateral_dev >= 2 * TILE_WORLD_UNITS,
            "expected meaningful lateral flanking arc, max_lateral_dev={max_lateral_dev}, flank={flank:?}"
        );
    }

    #[test]
    fn plan_waypoints_caps_winding_path_to_max_waypoints_without_duplicates() {
        let mut grid = synthetic_grid(20, 16);
        for ty in 0..12 {
            set_tile(&mut grid, 4, ty, 0, MediaDepth::Dry);
        }
        for ty in 4..16 {
            set_tile(&mut grid, 8, ty, 0, MediaDepth::Dry);
        }
        for ty in 0..12 {
            set_tile(&mut grid, 12, ty, 0, MediaDepth::Dry);
        }
        for ty in 4..16 {
            set_tile(&mut grid, 16, ty, 0, MediaDepth::Dry);
        }

        let start = grid.tile(1, 2).unwrap().center;
        let goal = grid.tile(18, 13).unwrap().center;

        let waypoints = grid.plan_waypoints(
            start,
            goal,
            None,
            PathOptions {
                avoid_wet: false,
                enemy_threat_weight: 0,
                max_waypoints: 10,
            },
        );
        assert!(waypoints.len() <= MAX_WAYPOINTS);
        assert!(waypoints.len() >= 2);
        assert_eq!(waypoints.last().copied(), Some(goal));
        for pair in waypoints.windows(2) {
            assert_ne!(pair[0], pair[1], "duplicate consecutive waypoints");
        }
    }

    #[test]
    fn choose_high_ground_staging_diversifies_by_approach_side() {
        let mut grid = synthetic_grid(20, 20);
        let hill = grid.tile(10, 10).unwrap().center;
        for ty in 8..=12 {
            grid.tiles[ty * grid.grid_width + 8].mean_z = 2_000;
        }
        grid.tiles[9 * grid.grid_width + 12].mean_z = 900;

        let influence = grid.build_influence(&[], &[]);
        let min_standoff = 7 * WORLD_UNITS_PER_CELL;
        let max_standoff = 12 * WORLD_UNITS_PER_CELL;

        let west_army = grid.tile(2, 10).unwrap().center;
        let east_army = grid.tile(18, 10).unwrap().center;

        let west_stage = grid.choose_high_ground_staging(
            west_army,
            hill,
            min_standoff,
            max_standoff,
            &influence,
        );
        let east_stage = grid.choose_high_ground_staging(
            east_army,
            hill,
            min_standoff,
            max_standoff,
            &influence,
        );

        assert_ne!(
            west_stage, east_stage,
            "opposite approaches must not collapse to one staging cell"
        );
        assert!(
            west_stage.0 < hill.0,
            "west approach should stage west of hill ({hill:?}), got {west_stage:?}"
        );
        assert!(
            east_stage.0 > hill.0,
            "east approach should stage east of hill ({hill:?}), got {east_stage:?}"
        );
        assert_eq!(
            east_stage,
            grid.tile(12, 9).unwrap().center,
            "east approach should still prefer the elevated ridge on its own side"
        );
    }
}
