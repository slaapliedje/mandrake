//! The landscape's mesh with fewer triangles: a square tile keeps only the points it needs for
//! its ground to stay within a height of the map's own mesh. Neighbouring tiles choose the points
//! along their shared edge the same way, so they meet without cracks.
//!
//! Tile coordinates here are cells from the tile's corner, `0..=size` each way.

/// Sides longer than this (cells, across or down) are split where the mesh has a point to do it
/// at: Maggie's textures have no perspective within a triangle, and near the camera a big one
/// smears.
const MAX_SIDE: i32 = 4;

/// A tile's ground: `heights` at each of its `(size + 1)^2` grid points, by the map's mesh.
pub struct Ground<'a> {
    pub size: i32,
    pub heights: &'a [f32],
}

impl Ground<'_> {
    fn at(&self, p: [i32; 2]) -> f32 {
        self.heights[(p[1] * (self.size + 1) + p[0]) as usize]
    }
}

/// Which of the points `(position along the edge, height, must keep)` along a tile's edge to
/// keep, so that straight lines between them pass within `error` of the others. The ends stay.
pub fn edge(points: &[(i32, f32, bool)], error: f32) -> Vec<i32> {
    fn split(p: &[(i32, f32, bool)], error: f32, out: &mut Vec<i32>) {
        let (Some(a), Some(b)) = (p.first(), p.last()) else {
            return;
        };
        let mut worst = (error, None);
        for (i, q) in p.iter().enumerate().take(p.len() - 1).skip(1) {
            let line = a.1 + (b.1 - a.1) * (q.0 - a.0) as f32 / (b.0 - a.0) as f32;
            let off = if q.2 {
                f32::INFINITY
            } else {
                (q.1 - line).abs()
            };
            if off > worst.0 {
                worst = (off, Some(i));
            }
        }
        if worst.1.is_none() && b.0 - a.0 > MAX_SIDE && p.len() > 2 {
            let off_middle = |i: &usize| (2 * p[*i].0 - a.0 - b.0).abs();
            worst.1 = (1..p.len() - 1).min_by_key(off_middle);
        }
        if let Some(i) = worst.1 {
            split(&p[..=i], error, out);
            out.push(p[i].0);
            split(&p[i..], error, out);
        }
    }
    let mut out: Vec<i32> = points.first().map(|p| p.0).into_iter().collect();
    split(points, error, &mut out);
    if points.len() > 1 {
        out.extend(points.last().map(|p| p.0));
    }
    out
}

/// Twice the signed area of `a b c`.
fn area(a: [i32; 2], b: [i32; 2], c: [i32; 2]) -> i32 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

/// Whether `d` lies inside the circle through `a b c` (positive area).
fn in_circle(a: [i32; 2], b: [i32; 2], c: [i32; 2], d: [i32; 2]) -> bool {
    let r = [a, b, c].map(|p| {
        let (x, y) = (i64::from(p[0] - d[0]), i64::from(p[1] - d[1]));
        (x, y, x * x + y * y)
    });
    let [a, b, c] = r;
    a.0 * (b.1 * c.2 - c.1 * b.2) - a.1 * (b.0 * c.2 - c.0 * b.2) + a.2 * (b.0 * c.1 - c.0 * b.1)
        > 0
}

struct Tri {
    /// Corners, with a positive [`area`].
    p: [[i32; 2]; 3],
    /// The furthest any grid point under it lies from it, and that point, once measured.
    worst: Option<(f32, [i32; 2])>,
}

impl Tri {
    fn new(p: [[i32; 2]; 3]) -> Self {
        Self { p, worst: None }
    }
}

struct Tile<'a> {
    ground: Ground<'a>,
    tris: Vec<Tri>,
}

impl Tile<'_> {
    /// The furthest any grid point under triangle `p` lies from it, and that point.
    fn worst(&self, p: [[i32; 2]; 3]) -> (f32, [i32; 2]) {
        let ground = &self.ground;
        let h = p.map(|c| ground.at(c));
        // The plane through the corners.
        let scale = 1.0 / area(p[0], p[1], p[2]) as f32;
        let (h1, h2) = ((h[1] - h[0]) * scale, (h[2] - h[0]) * scale);
        let dx = h1 * (p[2][1] - p[0][1]) as f32 - h2 * (p[1][1] - p[0][1]) as f32;
        let dy = h2 * (p[1][0] - p[0][0]) as f32 - h1 * (p[2][0] - p[0][0]) as f32;
        let lo = [0, 1].map(|k| p[0][k].min(p[1][k]).min(p[2][k]));
        let hi = [0, 1].map(|k| p[0][k].max(p[1][k]).max(p[2][k]));
        // Each side's area with the point, and its change by a step in x and in y.
        let sides = [(p[0], p[1]), (p[1], p[2]), (p[2], p[0])];
        let step = sides.map(|(a, b)| [a[1] - b[1], b[0] - a[0]]);
        let mut row = sides.map(|(a, b)| area(a, b, lo));
        let mut worst = (0.0, p[0]);
        for y in lo[1]..hi[1] + 1 {
            let mut w = row;
            let start = y * (ground.size + 1);
            let heights = &ground.heights[(start + lo[0]) as usize..=(start + hi[0]) as usize];
            let mut flat = h[0] + (lo[0] - p[0][0]) as f32 * dx + (y - p[0][1]) as f32 * dy;
            for (x, height) in (lo[0]..).zip(heights) {
                if w[0] | w[1] | w[2] >= 0 {
                    let off = (flat - height).abs();
                    if off > worst.0 {
                        worst = (off, [x, y]);
                    }
                }
                w = [w[0] + step[0][0], w[1] + step[1][0], w[2] + step[2][0]];
                flat += dx;
            }
            row = [
                row[0] + step[0][1],
                row[1] + step[1][1],
                row[2] + step[2][1],
            ];
        }
        worst
    }

    /// Adds point `q`, splitting the triangles it lies in or on the edge of.
    fn insert(&mut self, q: [i32; 2]) {
        if self.tris.iter().any(|t| t.p.contains(&q)) {
            return;
        }
        let mut edges = Vec::new();
        let mut i = 0;
        while i < self.tris.len() {
            let p = self.tris[i].p;
            let sides = [[p[0], p[1]], [p[1], p[2]], [p[2], p[0]]];
            if sides.iter().any(|s| area(s[0], s[1], q) < 0) {
                i += 1;
                continue;
            }
            self.tris.swap_remove(i);
            edges.extend(sides.into_iter().filter(|s| area(s[0], s[1], q) > 0));
        }
        for e in edges {
            self.tris.push(Tri::new([e[0], e[1], q]));
            self.flip(e, q);
        }
    }

    /// Swaps edge `e` of the triangle to `q` for the other diagonal while that makes the
    /// triangles less thin (Delaunay).
    fn flip(&mut self, e: [[i32; 2]; 2], q: [i32; 2]) {
        let find = |tris: &[Tri], a, b| {
            tris.iter().enumerate().find_map(|(i, t)| {
                (0..3).find_map(|k| {
                    (t.p[k] == a && t.p[(k + 1) % 3] == b).then_some((i, t.p[(k + 2) % 3]))
                })
            })
        };
        let (Some((i, _)), Some((j, far))) =
            (find(&self.tris, e[0], e[1]), find(&self.tris, e[1], e[0]))
        else {
            return;
        };
        if !in_circle(e[0], e[1], q, far) {
            return;
        }
        self.tris[i] = Tri::new([e[0], far, q]);
        self.tris[j] = Tri::new([far, e[1], q]);
        self.flip([e[0], far], q);
        self.flip([far, e[1]], q);
    }
}

/// The point of `left` (and its place) nearest the middle of triangle `p`, among those in it, if
/// a side is longer than [`MAX_SIDE`].
fn split_point(p: [[i32; 2]; 3], left: &[[i32; 2]]) -> Option<(usize, &[i32; 2])> {
    let sides = [(p[0], p[1]), (p[1], p[2]), (p[2], p[0])];
    if !sides
        .iter()
        .any(|(a, b)| (a[0] - b[0]).abs().max((a[1] - b[1]).abs()) > MAX_SIDE)
    {
        return None;
    }
    let off = |q: &[i32; 2]| -> i32 {
        (0..2)
            .map(|k| (3 * q[k] - p[0][k] - p[1][k] - p[2][k]).pow(2))
            .sum()
    };
    left.iter()
        .enumerate()
        .filter(|(_, q)| sides.iter().all(|&(a, b)| area(a, b, **q) >= 0))
        .min_by_key(|(_, q)| off(q))
}

/// A tile's triangles: with every point of `ring` (its edge, the corners among them) and `keep`,
/// and as many of `points` as bring its ground within `error` of the mesh's. Their winding is
/// that of `(0, 0) (1, 0) (0, 1)`.
pub fn tile(
    ground: Ground<'_>,
    ring: &[[i32; 2]],
    keep: &[[i32; 2]],
    points: &[[i32; 2]],
    error: f32,
) -> Vec<[[i32; 2]; 3]> {
    let n = ground.size;
    let mut t = Tile {
        ground,
        tris: Vec::new(),
    };
    for p in [[[0, 0], [n, 0], [n, n]], [[0, 0], [n, n], [0, n]]] {
        t.tris.push(Tri::new(p));
    }
    for &q in ring.iter().chain(keep) {
        t.insert(q);
    }
    let mut left: Vec<[i32; 2]> = points
        .iter()
        .copied()
        .filter(|p| p.iter().all(|&c| c > 0 && c < n))
        .collect();
    loop {
        let mut worst = (error, None);
        for i in 0..t.tris.len() {
            let w = match t.tris[i].worst {
                Some(w) => w,
                None => t.worst(t.tris[i].p),
            };
            t.tris[i].worst = Some(w);
            if w.0 > worst.0 {
                worst = (w.0, Some(w.1));
            }
        }
        // The mesh's point nearest the worst place, or else one inside a triangle too big.
        let found = if let Some(at) = worst.1 {
            let near = |q: &[i32; 2]| (q[0] - at[0]).pow(2) + (q[1] - at[1]).pow(2);
            left.iter().enumerate().min_by_key(|(_, q)| near(q))
        } else {
            t.tris.iter().find_map(|t| split_point(t.p, &left))
        };
        let Some((i, _)) = found else {
            break;
        };
        let q = left.swap_remove(i);
        t.insert(q);
    }
    t.tris.into_iter().map(|t| t.p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hills(n: i32) -> Vec<f32> {
        (0..=n)
            .flat_map(|y| (0..=n).map(move |x| ((x * 7 + y * 5) % 11) as f32 * 0.1))
            .collect()
    }

    fn all(n: i32) -> Vec<[i32; 2]> {
        (0..=n).flat_map(|y| (0..=n).map(move |x| [x, y])).collect()
    }

    #[test]
    fn an_edge_keeps_its_ends_bends_and_must_keeps() {
        let flat: Vec<_> = (0..=10).map(|i| (i, i as f32, false)).collect();
        assert_eq!(edge(&flat[..=4], 0.01), [0, 4]);
        // Longer than MAX_SIDE: split in the middle.
        assert_eq!(edge(&flat, 0.01), [0, 2, 5, 7, 10]);
        let mut bent = flat.clone();
        bent[4].1 += 1.0;
        assert_eq!(edge(&bent, 0.9), [0, 4, 7, 10]);
        let mut kept = flat;
        kept[1].2 = true;
        assert_eq!(edge(&kept[..=4], 0.5), [0, 1, 4]);
    }

    #[test]
    fn a_flat_tile_is_two_triangles_unless_it_is_big() {
        let flat = |n: i32| {
            let heights = vec![1.0; ((n + 1) * (n + 1)) as usize];
            let ground = Ground {
                size: n,
                heights: &heights,
            };
            tile(ground, &[], &[], &all(n), 0.01).len()
        };
        assert_eq!(flat(4), 2);
        assert!((3..200).contains(&flat(10)));
    }

    #[test]
    fn a_tile_covers_its_square_and_keeps_to_the_error() {
        let heights = hills(10);
        let ring: Vec<_> = all(10)
            .into_iter()
            .filter(|p| p.iter().any(|&c| c == 0 || c == 10))
            .collect();
        for error in [0.0, 0.2, 0.5] {
            let ground = || Ground {
                size: 10,
                heights: &heights,
            };
            let tris = tile(ground(), &ring, &[[5, 5]], &all(10), error);
            assert!(tris.iter().all(|t| area(t[0], t[1], t[2]) > 0));
            assert_eq!(
                tris.iter().map(|t| area(t[0], t[1], t[2])).sum::<i32>(),
                200
            );
            let used = |p| tris.iter().any(|t| t.contains(&p));
            assert!(ring.iter().all(|&p| used(p)) && used([5, 5]));
            let check = Tile {
                ground: ground(),
                tris: Vec::new(),
            };
            assert!(tris.iter().all(|&t| check.worst(t).0 <= error + 1e-5));
        }
    }
}
