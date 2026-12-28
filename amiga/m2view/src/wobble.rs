//! The water's wobble: the landscape's submerged water points move a little every local tick
//! (`MediaWobble`, from the map's media tag), as in the original and the PC client
//! (`mandrake_render::mesh::media_vertices`). The texture stays put on them, so the water's
//! surface swims.

use m2soft::fast::FastLandscape;
use mandrake_sprites::media::MapMedia;
use mandrake_tag::MeshTag;
use mandrake_view::camera::Mat4;
use mandrake_view::media::is_media_vertex;

/// `MediaWobble::offset`, taken apart: a point's sine index for an axis is
/// `((t * f + 0x20) & 0xffff) >> 6` with `t = local_time + col * 0x179 + row * 0xd3`, which (in
/// wrapping arithmetic) is the point's own 16-bit term plus `local_time * f`; and the offset for an
/// index is a table. On the V4 the direct form cost 17 ms a frame for 10la's 8,923 points, the
/// tables 6 ms; so only the points of tiles in view are moved.
pub struct Wobble {
    /// Each water point: its index in the landscape's points, where it rests, and its own term
    /// of the sine index per axis (x, y, height).
    points: Vec<(u32, [f32; 3], [u16; 3])>,
    frequency: [i16; 3],
    /// Per axis, the offset in the landscape's units (cells) for each sine index, signed as the
    /// landscape's axes: x against world x, z along world y, height up. `None`: no movement.
    tables: [Option<Box<[f32; 1024]>>; 3],
    /// Per landscape tile, its water points (indices into `points`); a point on a tile's edge
    /// is in each tile that uses it.
    by_tile: Vec<Vec<u32>>,
    /// Per point, the local time it was last moved for (`i32::MIN`: never).
    moved: Vec<i32>,
    /// The tiles in view this frame (kept for its allocation).
    visible: Vec<u32>,
}

impl Wobble {
    /// `None` when the map's water does not wobble or has no submerged points. Widens the
    /// landscape's tile boxes by the wobble's reach.
    pub fn new(mesh: &MeshTag, media: &MapMedia, fast: &mut FastLandscape) -> Option<Self> {
        let wobble = media.surface.wobble;
        if wobble.amplitude == [0; 3] {
            return None;
        }
        let mesh_flags = media.surface.mesh_flags;
        let vw = u32::from(mesh.cell_width) + 1;
        let pos = fast.points_mut().to_vec();
        let mut points = Vec::new();
        for row in 0..mesh.cell_height as usize {
            for col in 0..mesh.cell_width as usize {
                let Some(cell) = mesh.cell_at(col, row) else {
                    continue;
                };
                if is_media_vertex(cell.flags, cell.model_index, mesh_flags) {
                    let index = row as u32 * vw + col as u32;
                    if let Some(&p) = pos.get(index as usize) {
                        let phase = (col as i32)
                            .wrapping_mul(0x179)
                            .wrapping_add((row as i32).wrapping_mul(0xd3));
                        let own = wobble
                            .frequency
                            .map(|f| phase.wrapping_mul(i32::from(f)).wrapping_add(0x20) as u16);
                        points.push((index, p, own));
                    }
                }
            }
        }
        if points.is_empty() {
            return None;
        }
        let mut of_point = vec![u32::MAX; pos.len()];
        for (k, &(index, _, _)) in points.iter().enumerate() {
            of_point[index as usize] = k as u32;
        }
        let by_tile: Vec<Vec<u32>> = (0..fast.tile_count())
            .map(|t| {
                fast.tile_points(t)
                    .iter()
                    .map(|&i| of_point[i as usize])
                    .filter(|&k| k != u32::MAX)
                    .collect()
            })
            .collect();
        // An offset is amplitude * sine >> 14 world units (512 a cell).
        let reach = wobble
            .amplitude
            .map(|a| f32::from(a.unsigned_abs()) / 512.0);
        fast.widen_boxes([reach[0], reach[2], reach[1]]);
        let sine = &mandrake_math::engine::trig_tables().sine;
        // World x runs against the landscape's x, world y along its z, world z is height.
        let sign = [-1.0, 1.0, 1.0];
        let tables = core::array::from_fn(|axis| {
            let a = i32::from(wobble.amplitude[axis]);
            (a != 0).then(|| {
                Box::new(core::array::from_fn(|i| {
                    sign[axis] * ((a * i32::from(sine[i])) >> 14) as f32 / 512.0
                }))
            })
        });
        Some(Self {
            moved: vec![i32::MIN; points.len()],
            points,
            frequency: wobble.frequency,
            tables,
            by_tile,
            visible: Vec::new(),
        })
    }

    /// How many ticks the water may stay put before it is seen to step: a twentieth of its
    /// shortest wave, a quarter of a second at most.
    pub fn step(&self) -> u32 {
        (0..3)
            .filter(|&k| self.tables[k].is_some() && self.frequency[k] != 0)
            .map(|k| 65536 / i32::from(self.frequency[k]).unsigned_abs() / 20)
            .min()
            .map_or(1, |t| t.clamp(1, 7))
    }

    /// How far the water moves on each axis (world units) and how long a wave takes (ticks).
    pub fn pace(&self) -> String {
        let axis = |k: usize| {
            let f = self.frequency[k];
            let reach = (self.tables[k].as_ref()).map_or(0.0, |t| {
                t.iter().fold(0.0f32, |m, v| m.max(v.abs())) * 512.0
            });
            format!("{reach:.0} in {}", 65536 / i32::from(f).abs().max(1))
        };
        format!("x {}, y {}, height {} ticks", axis(0), axis(1), axis(2))
    }

    pub fn len(&self) -> usize {
        self.points.len()
    }

    /// Moves the water's points in the tiles `view_proj` may show for `local_time` (each point
    /// once per local tick: the others keep where they were last moved to until they are seen).
    /// Whether it moved any.
    pub fn apply(&mut self, fast: &mut FastLandscape, view_proj: &Mat4, local_time: i32) -> bool {
        let mut any = false;
        let now = self
            .frequency
            .map(|f| local_time.wrapping_mul(i32::from(f)) as u16);
        let mut tiles = std::mem::take(&mut self.visible);
        tiles.clear();
        fast.visible_tiles(view_proj, |t| tiles.push(t as u32));
        let pos = fast.points_mut();
        let at = |tables: &[Option<Box<[f32; 1024]>>; 3], axis: usize, own: [u16; 3]| -> f32 {
            match &tables[axis] {
                Some(t) => t[usize::from(now[axis].wrapping_add(own[axis]) >> 6)],
                None => 0.0,
            }
        };
        for &t in &tiles {
            for &k in &self.by_tile[t as usize] {
                let moved = &mut self.moved[k as usize];
                if *moved == local_time {
                    continue;
                }
                *moved = local_time;
                any = true;
                let (index, [x, y, z], own) = self.points[k as usize];
                // Axis order of the tables: world x, world y, height.
                pos[index as usize] = [
                    x + at(&self.tables, 0, own),
                    y + at(&self.tables, 2, own),
                    z + at(&self.tables, 1, own),
                ];
            }
        }
        self.visible = tiles;
        any
    }
}

#[cfg(test)]
mod tests {
    use mandrake_view::media::{MediaWobble, media_sine_index};

    /// The split sine index (a point's own term plus the tick's) and the table give exactly
    /// `MediaWobble::offset`.
    #[test]
    fn split_index_and_table_match_offset() {
        let sine = &mandrake_math::engine::trig_tables().sine;
        let w = MediaWobble {
            amplitude: [37, -120, 300],
            frequency: [7, -13, 1021],
        };
        for (col, row) in [(0i32, 0i32), (1, 0), (0, 1), (17, 93), (255, 255), (511, 3)] {
            for time in [-5, 0, 1, 29, 30, 1000, 123_457] {
                let phase = col.wrapping_mul(0x179).wrapping_add(row.wrapping_mul(0xd3));
                let want = w.offset(col, row, time, sine);
                for axis in 0..3 {
                    let f = w.frequency[axis];
                    let own = phase.wrapping_mul(i32::from(f)).wrapping_add(0x20) as u16;
                    let now = time.wrapping_mul(i32::from(f)) as u16;
                    let i = usize::from(now.wrapping_add(own) >> 6);
                    assert_eq!(i, media_sine_index(time.wrapping_add(phase), f));
                    let a = i32::from(w.amplitude[axis]);
                    assert_eq!((a * i32::from(sine[i])) >> 14, want[axis]);
                }
            }
        }
    }
}
