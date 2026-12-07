use std::collections::HashMap;

use mandrake_common::FourCC;
use mandrake_math::engine::trig_tables;
use mandrake_tag::mesh::{MeshTag, Myth2Cell};

pub fn m3_arctangent(dx: i32, dy: i32) -> u16 {
    if (dx | dy) == 0 {
        return 0x4000;
    }
    let (a, base): (i32, i32) = if dx > dy {
        if dx > -dy {
            (dy.wrapping_shl(13).wrapping_div(dx), 0)
        } else {
            (dx.wrapping_shl(13).wrapping_neg().wrapping_div(dy), 0xc000)
        }
    } else if dx > -dy {
        (dx.wrapping_shl(13).wrapping_neg().wrapping_div(dy), 0x4000)
    } else {
        (dy.wrapping_shl(13).wrapping_div(dx), 0x8000)
    };
    let idx = ((a >> 4) & 0x3ff) as usize;
    let s = i32::from(trig_tables().sine[idx]);
    let corr = (s * 765) >> 14;
    (a.wrapping_add(corr).wrapping_add(base) & 0xffff) as u16
}

use crate::data::{ObjectDef, SkmdCollision, SkmdSummary};
use crate::setup::M3Object;

pub const MESH_HEIGHT_VOID: i32 = -0x1000;

pub const OBJ_FLAG_ON_GROUND: u32 = 0x10;
pub const OBJ_FLAG_ON_MEDIA: u32 = 0x20;
pub const OBJ_FLAG_IN_MEDIA: u32 = 0x40;
pub const OBJ_FLAG_SUBMERGED: u32 = 0x80;
pub const OBJ_FLAG_AT_REST: u32 = 0x100;
pub const OBJ_FLAG_INACTIVE: u32 = 0x200;
pub const OBJ_FLAG_COLLIDABLE: u32 = 0x400;
pub const OBJ_FLAG_FLOATS: u32 = 0x1000;
pub const OBJ_FLAG_NO_OBJ_COLLISION: u32 = 0x8000;

pub const OBJE_FLAG_FOLLOWS_GROUND: u16 = 0x0004;
pub const OBJE_FLAG_NO_OBJ_COLLISION: u16 = 0x0008;

pub const MOVE_FLAG_GROUND: u32 = 0x0001;
pub const MOVE_FLAG_CEILING: u32 = 0x0002;
pub const MOVE_FLAG_OBJECT: u32 = 0x0004;
pub const MOVE_FLAG_MULTI_OBJECT: u32 = 0x0008;
pub const MOVE_FLAG_WALL: u32 = 0x0010;
pub const MOVE_FLAG_BOUNDS: u32 = 0x0020;
pub const MOVE_FLAG_NO_REFLECT: u32 = 0x0040;
pub const MOVE_FLAG_CELL_CHANGED: u32 = 0x0080;
pub const MOVE_FLAG_ENTERED_MEDIA: u32 = 0x0100;
pub const MOVE_FLAG_EXITED_MEDIA: u32 = 0x0200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeshHeightMode {
    Surface = 0,
    Physical = 1,
    Media = 2,
    Mode3 = 3,
    Mode4 = 4,
}

fn clamp_cell(c: i32, n: usize) -> usize {
    if c <= 0 {
        0
    } else if (c as usize) >= n {
        n - 1
    } else {
        c as usize
    }
}

pub fn mesh_cell(mesh: &MeshTag, cx: i32, cy: i32) -> Myth2Cell {
    let w = mesh.cell_width as usize;
    let h = mesh.cell_height as usize;
    if w == 0 || h == 0 || mesh.cells.is_empty() {
        return Myth2Cell::default();
    }
    let x = clamp_cell(cx, w);
    let y = clamp_cell(cy, h);
    mesh.cells.get(y * w + x).copied().unwrap_or_default()
}

pub fn get_mesh_height(mesh: &MeshTag, x: i32, y: i32, mode: MeshHeightMode) -> i32 {
    let w = mesh.cell_width as usize;
    let h = mesh.cell_height as usize;
    if w == 0 || h == 0 || mesh.cells.is_empty() {
        return 0;
    }
    let cx = clamp_cell(x >> 9, w);
    let cy = clamp_cell(y >> 9, h);
    if mesh_cell(mesh, cx as i32, cy as i32).flags & 0x4000 != 0 {
        return MESH_HEIGHT_VOID;
    }

    let fx = x & 0x1ff;
    let fy = y & 0x1ff;
    let (verts, fxp, fyp): ([(usize, usize); 3], i32, i32) = if (x ^ y) & 0x200 != 0 {
        if fy < 0x200 - fx {
            ([(0, 0), (1, 0), (0, 1)], fx, fy)
        } else {
            ([(1, 1), (0, 1), (1, 0)], 0x200 - fx, 0x200 - fy)
        }
    } else if fy > fx {
        ([(0, 1), (1, 1), (0, 0)], fx, 0x200 - fy)
    } else {
        ([(1, 0), (0, 0), (1, 1)], 0x200 - fx, fy)
    };

    let sample = |(dx, dy): (usize, usize)| -> i32 {
        let cell = mesh_cell(mesh, (cx + dx) as i32, (cy + dy) as i32);
        let phys = i32::from(cell.physical_height);
        let media = i32::from(cell.media_height);
        match mode {
            MeshHeightMode::Surface => {
                if cell.flags & 0x1800 != 0 {
                    phys.max(media)
                } else {
                    phys
                }
            }
            MeshHeightMode::Physical => phys,
            MeshHeightMode::Media => media,
            MeshHeightMode::Mode3 => phys + i32::from(cell.model_index) + 1,
            MeshHeightMode::Mode4 => {
                let extra = if cell.model_index >= 0 {
                    i32::from(cell.model_index) + 1
                } else {
                    0
                };
                phys + extra
            }
        }
    };

    let h0 = sample(verts[0]);
    let h1 = sample(verts[1]);
    let h2 = sample(verts[2]);
    let result = h0 + (((h1 - h0) * fxp + (h2 - h0) * fyp) >> 9);
    i32::from(result as i16)
}

pub fn mesh_normal_table() -> &'static [[i16; 3]; 256] {
    static TABLE: std::sync::OnceLock<[[i16; 3]; 256]> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let t = trig_tables();
        let mut out = [[0i16; 3]; 256];
        let mut k = 0usize;
        let mut e: i32 = 0x4020;
        while k <= 0xff {
            let ei = ((e as u32 & 0xffff) >> 6) as usize;
            let c = i32::from(t.cosine[ei]);
            let n = (c << 16 >> 14) / 0x444 + 1;
            let step = if n != 0 { 0x10000 / n } else { 0 };
            let mut a: i32 = 0x20;
            let mut left = n;
            while k <= 0xff && left > 0 {
                let ai = ((a as u32 & 0xffff) >> 6) as usize;
                let x = (c * i32::from(t.cosine[ai])) >> 14;
                let y = (c * i32::from(t.sine[ai])) >> 14;
                out[k] = [x as i16, y as i16, t.sine[ei]];
                k += 1;
                left -= 1;
                a += step;
            }
            e -= 0x444;
        }
        out
    })
}

pub fn get_mesh_normal(mesh: &MeshTag, x: i32, y: i32) -> [i16; 3] {
    let cell = mesh_cell(mesh, x >> 9, y >> 9);
    let fx = x & 0x1ff;
    let fy = y & 0x1ff;
    let high = if ((x >> 9) ^ (y >> 9)) & 1 != 0 {
        fy < 0x200 - fx
    } else {
        fy > fx
    };
    let idx = if high {
        (cell.normal >> 8) as u8
    } else {
        (cell.normal & 0xff) as u8
    };
    mesh_normal_table()[idx as usize]
}

pub fn reflect_vector(v: [i16; 3], n: [i16; 3]) -> [i16; 3] {
    let d = (i32::from(v[0]) * i32::from(n[0])
        + i32::from(v[1]) * i32::from(n[1])
        + i32::from(v[2]) * i32::from(n[2]))
        >> 14;
    let r = |a: i16, b: i16| (i32::from(a) - ((i32::from(b) * d) >> 13)) as i16;
    [r(v[0], n[0]), r(v[1], n[1]), r(v[2], n[2])]
}

pub fn isqrt(n: i32) -> i32 {
    if n <= 0 {
        return 0;
    }
    let mut rem = n as u32;
    let mut root = 0u32;
    let mut bit = 1u32 << 30;
    while bit > rem {
        bit >>= 2;
    }
    while bit != 0 {
        if rem >= root + bit {
            rem -= root + bit;
            root = (root >> 1) + bit;
        } else {
            root >>= 1;
        }
        bit >>= 2;
    }
    if rem > root {
        root += 1;
    }
    root as i32
}

pub fn line_segment_to_vector(from: [i32; 3], to: [i32; 3], length: i32) -> [i16; 3] {
    let dx = from[0].wrapping_sub(to[0]);
    let dy = from[1].wrapping_sub(to[1]);
    let dz = from[2].wrapping_sub(to[2]);
    let dist_sq = dx
        .wrapping_mul(dx)
        .wrapping_add(dy.wrapping_mul(dy))
        .wrapping_add(dz.wrapping_mul(dz));
    let dist = isqrt(dist_sq).max(1);
    let vx = (dx.wrapping_mul(length) / dist) as i16;
    let vy = (dy.wrapping_mul(length) / dist) as i16;
    let vz = (dz.wrapping_mul(length) / dist) as i16;
    [vx, vy, vz]
}

fn mat3_mul_q14(a: &[i16; 9], b: &[i16; 9]) -> [i16; 9] {
    let mut out = [0i16; 9];
    for r in 0..3 {
        let ro = r * 3;
        for c in 0..3 {
            let sum = i32::from(a[ro]) * i32::from(b[c])
                + i32::from(a[ro + 1]) * i32::from(b[3 + c])
                + i32::from(a[ro + 2]) * i32::from(b[6 + c]);
            out[ro + c] = (sum >> 14) as i16;
        }
    }
    out
}

pub(crate) fn distance_3d(a: [i32; 3], b: [i32; 3]) -> i32 {
    let dx = a[0].wrapping_sub(b[0]);
    let dy = a[1].wrapping_sub(b[1]);
    let dz = a[2].wrapping_sub(b[2]);
    if dx >= 0x7fff
        || dx <= -0x8000
        || dy >= 0x7fff
        || dy <= -0x8000
        || dz >= 0x7fff
        || dz <= -0x8000
    {
        return 0x7fff;
    }
    isqrt(
        dx.wrapping_mul(dx)
            .wrapping_add(dy.wrapping_mul(dy))
            .wrapping_add(dz.wrapping_mul(dz)),
    )
}

pub(crate) fn object_rotation_matrix(yaw: u16, pitch: i16, roll: i16) -> [i16; 9] {
    let t = trig_tables();
    let i1 = (((i32::from(yaw) + 0x4020) & 0xffff) >> 6) as usize;
    let s1 = t.sine[i1];
    let c1 = t.cosine[i1];
    let rz = [c1, -s1, 0, s1, c1, 0, 0, 0, 0x4000];

    let i2 = (((i32::from(pitch) + 0x20) & 0xffff) >> 6) as usize;
    let s2 = t.sine[i2];
    let c2 = t.cosine[i2];
    let rx = [0x4000, 0, 0, 0, c2, s2, 0, -s2, c2];

    let i3 = (((i32::from(roll) + 0x20) & 0xffff) >> 6) as usize;
    let s3 = t.sine[i3];
    let c3 = t.cosine[i3];
    let ry = [c3, 0, -s3, 0, 0x4000, 0, s3, 0, c3];

    let tmp = mat3_mul_q14(&rz, &rx);
    mat3_mul_q14(&tmp, &ry)
}

fn collide_segment_with_model(
    p1: [i32; 3],
    p2: &mut [i32; 3],
    radius: i32,
    normal_out: &mut [i16; 3],
    other: &M3Object,
    col: &SkmdCollision,
) -> bool {
    let scale = i32::from(other.scale);
    if scale == 0 || col.boxes.is_empty() {
        return false;
    }
    let m = object_rotation_matrix(other.facing, other.pitch, other.roll);
    let d1 = [
        p1[0].wrapping_sub(other.x),
        p1[1].wrapping_sub(other.y),
        p1[2].wrapping_sub(other.z),
    ];
    let d2 = [
        p2[0].wrapping_sub(other.x),
        p2[1].wrapping_sub(other.y),
        p2[2].wrapping_sub(other.z),
    ];
    let to_local = |d: [i32; 3]| -> [i32; 3] {
        let lx = (((i32::from(m[0])
            .wrapping_mul(d[0])
            .wrapping_add(i32::from(m[3]).wrapping_mul(d[1]))
            .wrapping_add(i32::from(m[6]).wrapping_mul(d[2])))
            >> 14)
            << 8)
            .wrapping_div(scale);
        let ly = (((i32::from(m[1])
            .wrapping_mul(d[0])
            .wrapping_add(i32::from(m[4]).wrapping_mul(d[1]))
            .wrapping_add(i32::from(m[7]).wrapping_mul(d[2])))
            >> 14)
            << 8)
            .wrapping_div(scale);
        let lz = (((i32::from(m[2])
            .wrapping_mul(d[0])
            .wrapping_add(i32::from(m[5]).wrapping_mul(d[1]))
            .wrapping_add(i32::from(m[8]).wrapping_mul(d[2])))
            >> 14)
            << 8)
            .wrapping_div(scale);
        [lx, ly, lz]
    };
    let l1 = to_local(d1);
    let mut l2 = to_local(d2);
    let r_q14 = radius.wrapping_mul(0x4000);

    let mut stack = [0usize; 256];
    let mut sp = 1usize;
    let mut overflow: Vec<usize> = Vec::new();
    let mut best_tri: Option<usize> = None;
    let max_steps = col.boxes.len().min(4096);
    let mut steps = 0usize;

    while let Some(bi) = if let Some(v) = overflow.pop() {
        Some(v)
    } else if sp > 0 {
        sp -= 1;
        Some(stack[sp])
    } else {
        None
    } {
        if steps >= max_steps {
            break;
        }
        steps += 1;
        let Some(b) = col.boxes.get(bi) else {
            continue;
        };
        let min_x = i32::from(b.min[0]).wrapping_sub(radius);
        let min_y = i32::from(b.min[1]).wrapping_sub(radius);
        let min_z = i32::from(b.min[2]).wrapping_sub(radius);
        let max_x = i32::from(b.max[0]).wrapping_add(radius);
        let max_y = i32::from(b.max[1]).wrapping_add(radius);
        let max_z = i32::from(b.max[2]).wrapping_add(radius);
        if (l1[0] < min_x && l2[0] < min_x)
            || (l1[1] < min_y && l2[1] < min_y)
            || (l1[2] < min_z && l2[2] < min_z)
            || (l1[0] > max_x && l2[0] > max_x)
            || (l1[1] > max_y && l2[1] > max_y)
            || (l1[2] > max_z && l2[2] > max_z)
        {
            continue;
        }
        if b.child_count > 0 && b.first_child >= 0 {
            let start = b.first_child as usize;
            let count = b.child_count as usize;
            for c in 0..count {
                let child = start.saturating_add(c);
                if child != bi && child < col.boxes.len() {
                    if sp < stack.len() {
                        stack[sp] = child;
                        sp += 1;
                    } else {
                        overflow.push(child);
                    }
                }
            }
        }
        if b.tri_count > 0 && b.first_tri >= 0 {
            let start = b.first_tri as usize;
            let count = b.tri_count as usize;
            for t in 0..count {
                let Some(tri) = col.tris.get(start.saturating_add(t)) else {
                    break;
                };
                let nx = i32::from(tri.normal[0]);
                let ny = i32::from(tri.normal[1]);
                let nz = i32::from(tri.normal[2]);
                let s1 = l1[0]
                    .wrapping_mul(nx)
                    .wrapping_add(l1[1].wrapping_mul(ny))
                    .wrapping_add(l1[2].wrapping_mul(nz))
                    .wrapping_sub(r_q14)
                    .wrapping_add(tri.d_plane);
                let s2 = l2[0]
                    .wrapping_mul(nx)
                    .wrapping_add(l2[1].wrapping_mul(ny))
                    .wrapping_add(l2[2].wrapping_mul(nz))
                    .wrapping_sub(r_q14)
                    .wrapping_add(tri.d_plane);
                if s1 >= 0 && s2 < 0 {
                    let denom = s1.wrapping_sub(s2);
                    let frac = if denom != 0 { s1 / denom } else { 0 };
                    let mut inside = true;
                    for e in 0..3 {
                        let ev = l1[0]
                            .wrapping_mul(i32::from(tri.edges[e][0]))
                            .wrapping_add(l1[1].wrapping_mul(i32::from(tri.edges[e][1])))
                            .wrapping_add(l1[2].wrapping_mul(i32::from(tri.edges[e][2])))
                            .wrapping_add(r_q14)
                            .wrapping_add(tri.d_edges[e]);
                        if ev < 0 {
                            inside = false;
                            break;
                        }
                    }
                    if inside {
                        best_tri = Some(start + t);
                        l2[0] = l1[0].wrapping_add(frac.wrapping_mul(l2[0].wrapping_sub(l1[0])));
                        l2[1] = l1[1].wrapping_add(frac.wrapping_mul(l2[1].wrapping_sub(l1[1])));
                        l2[2] = l1[2].wrapping_add(frac.wrapping_mul(l2[2].wrapping_sub(l1[2])));
                    }
                }
            }
        }
    }

    let Some(ti) = best_tri else {
        return false;
    };
    let tri = &col.tris[ti];
    p2[0] = (scale.wrapping_mul(
        i32::from(m[0])
            .wrapping_mul(l2[0])
            .wrapping_add(i32::from(m[1]).wrapping_mul(l2[1]))
            .wrapping_add(i32::from(m[2]).wrapping_mul(l2[2]))
            >> 14,
    ) >> 8)
        .wrapping_add(other.x);
    p2[1] = (scale.wrapping_mul(
        i32::from(m[3])
            .wrapping_mul(l2[0])
            .wrapping_add(i32::from(m[4]).wrapping_mul(l2[1]))
            .wrapping_add(i32::from(m[5]).wrapping_mul(l2[2]))
            >> 14,
    ) >> 8)
        .wrapping_add(other.y);
    p2[2] = (scale.wrapping_mul(
        i32::from(m[6])
            .wrapping_mul(l2[0])
            .wrapping_add(i32::from(m[7]).wrapping_mul(l2[1]))
            .wrapping_add(i32::from(m[8]).wrapping_mul(l2[2]))
            >> 14,
    ) >> 8)
        .wrapping_add(other.z);
    let nx = i32::from(tri.normal[0]);
    let ny = i32::from(tri.normal[1]);
    let nz = i32::from(tri.normal[2]);
    normal_out[0] = (i32::from(m[0])
        .wrapping_mul(nx)
        .wrapping_add(i32::from(m[1]).wrapping_mul(ny))
        .wrapping_add(i32::from(m[2]).wrapping_mul(nz))
        >> 14) as i16;
    normal_out[1] = (i32::from(m[3])
        .wrapping_mul(nx)
        .wrapping_add(i32::from(m[4]).wrapping_mul(ny))
        .wrapping_add(i32::from(m[5]).wrapping_mul(nz))
        >> 14) as i16;
    normal_out[2] = (i32::from(m[6])
        .wrapping_mul(nx)
        .wrapping_add(i32::from(m[7]).wrapping_mul(ny))
        .wrapping_add(i32::from(m[8]).wrapping_mul(nz))
        >> 14) as i16;
    true
}

#[derive(Debug, Clone)]
pub struct SceneryCollisionGrid {
    width: i32,
    height: i32,
    cells: Vec<Vec<usize>>,
    synced_objects: usize,
    tracked_scenery: Vec<(usize, u32, Option<FourCC>, u16, i16)>,
}

fn is_scenery_collider(obj: &M3Object) -> bool {
    obj.scenery_tag.is_some() && (obj.owner_type == 1 || obj.owner_type == 0)
}

impl SceneryCollisionGrid {
    pub fn new(mesh: &MeshTag) -> Self {
        let width = (i32::from(mesh.cell_width) >> 4).max(1);
        let height = (i32::from(mesh.cell_height) >> 4).max(1);
        Self {
            width,
            height,
            cells: vec![Vec::new(); (width * height) as usize],
            synced_objects: 0,
            tracked_scenery: Vec::new(),
        }
    }

    pub fn sync(&mut self, objects: &[M3Object], skmd_defs: &HashMap<FourCC, SkmdSummary>) {
        let stale = self.tracked_scenery.iter().any(
            |&(oi, generation, skmd_tag, skmd_part, col_radius)| {
                objects.get(oi).is_none_or(|o| {
                    !is_scenery_collider(o)
                        || o.generation != generation
                        || o.skmd_tag != skmd_tag
                        || o.skmd_part != skmd_part
                        || o.col_radius != col_radius
                })
            },
        );
        if stale {
            for cell in &mut self.cells {
                cell.clear();
            }
            self.tracked_scenery.clear();
            self.synced_objects = 0;
        }
        for (oi, obj) in objects.iter().enumerate().skip(self.synced_objects) {
            if !is_scenery_collider(obj) {
                continue;
            }
            self.tracked_scenery.push((
                oi,
                obj.generation,
                obj.skmd_tag,
                obj.skmd_part,
                obj.col_radius,
            ));
            let has_col = obj
                .skmd_tag
                .and_then(|id| skmd_defs.get(&id))
                .and_then(|s| s.part_collision.get(usize::from(obj.skmd_part)))
                .is_some_and(Option::is_some);
            if !has_col {
                continue;
            }
            let r = i32::from(obj.col_radius);
            let min_gx = ((obj.x - r) >> 13).clamp(0, self.width - 1);
            let max_gx = ((obj.x + r) >> 13).clamp(0, self.width - 1);
            let min_gy = ((obj.y - r) >> 13).clamp(0, self.height - 1);
            let max_gy = ((obj.y + r) >> 13).clamp(0, self.height - 1);
            for gy in min_gy..=max_gy {
                let row = (gy * self.width) as usize;
                for gx in min_gx..=max_gx {
                    let cell = &mut self.cells[row + gx as usize];
                    if cell.len() < 0x6f0 {
                        cell.push(oi);
                    }
                }
            }
        }
        self.synced_objects = objects.len();
    }
}

fn collide_segment_with_scenery_models(
    grid: &SceneryCollisionGrid,
    skmd_defs: &HashMap<FourCC, SkmdSummary>,
    objects: &[M3Object],
    old_pos: [i32; 3],
    new_pos: &mut [i32; 3],
    normal_out: &mut [i16; 3],
    radius: i32,
) -> bool {
    let min_gx = ((old_pos[0].min(new_pos[0]) - radius) >> 13).clamp(0, grid.width - 1);
    let max_gx = ((old_pos[0].max(new_pos[0]) + radius) >> 13).clamp(0, grid.width - 1);
    let min_gy = ((old_pos[1].min(new_pos[1]) - radius) >> 13).clamp(0, grid.height - 1);
    let max_gy = ((old_pos[1].max(new_pos[1]) + radius) >> 13).clamp(0, grid.height - 1);

    let mut hit = false;
    for gy in min_gy..=max_gy {
        let row = (gy * grid.width) as usize;
        for gx in min_gx..=max_gx {
            for &oi in &grid.cells[row + gx as usize] {
                let Some(other) = objects.get(oi) else {
                    continue;
                };
                if (other.flags & OBJ_FLAG_INACTIVE) != 0 {
                    continue;
                }
                let r_sum = i64::from(i32::from(other.col_radius) + radius);
                let r_sq = r_sum * r_sum;
                let dx1 = i64::from(other.x - old_pos[0]);
                let dy1 = i64::from(other.y - old_pos[1]);
                let dz1 = i64::from(other.z - old_pos[2]);
                let dx2 = i64::from(other.x - new_pos[0]);
                let dy2 = i64::from(other.y - new_pos[1]);
                let dz2 = i64::from(other.z - new_pos[2]);
                if dx1 * dx1 + dy1 * dy1 + dz1 * dz1 <= r_sq
                    || dx2 * dx2 + dy2 * dy2 + dz2 * dz2 <= r_sq
                {
                    let Some(col) = other
                        .skmd_tag
                        .and_then(|id| skmd_defs.get(&id))
                        .and_then(|s| s.part_collision.get(usize::from(other.skmd_part)))
                        .and_then(Option::as_ref)
                    else {
                        continue;
                    };
                    if collide_segment_with_model(old_pos, new_pos, radius, normal_out, other, col)
                    {
                        hit = true;
                    }
                }
            }
        }
    }
    hit
}

#[allow(clippy::too_many_arguments)]
pub fn move_object(
    mesh: &MeshTag,
    mesh_flags: u32,
    mesh_ceiling: i16,
    obj_defs: &HashMap<FourCC, ObjectDef>,
    skmd_defs: &HashMap<FourCC, SkmdSummary>,
    scenery_grid: Option<&SceneryCollisionGrid>,
    objects: &mut [M3Object],
    obj_idx: usize,
) -> u32 {
    move_object_with_datum_ids(
        mesh,
        mesh_flags,
        mesh_ceiling,
        obj_defs,
        skmd_defs,
        scenery_grid,
        objects,
        obj_idx,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn move_object_with_datum_ids(
    mesh: &MeshTag,
    mesh_flags: u32,
    mesh_ceiling: i16,
    obj_defs: &HashMap<FourCC, ObjectDef>,
    skmd_defs: &HashMap<FourCC, SkmdSummary>,
    scenery_grid: Option<&SceneryCollisionGrid>,
    objects: &mut [M3Object],
    obj_idx: usize,
    mut datum_ids: Option<&mut crate::setup::DatumIds>,
) -> u32 {
    let obj_def = objects[obj_idx]
        .object_tag
        .and_then(|id| obj_defs.get(&id))
        .copied()
        .unwrap_or_default();

    let w = i32::from(mesh.cell_width);
    let h = i32::from(mesh.cell_height);
    let old_x = objects[obj_idx].x;
    let old_y = objects[obj_idx].y;
    let old_z = objects[obj_idx].z;
    let old_cx = old_x >> 9;
    let old_cy = old_y >> 9;

    let mut move_flags = 0u32;
    let mut new_obj_flags = 0u32;
    let mut collided = false;
    let mut normal = [0i16; 3];

    let mut new_x = old_x + i32::from(objects[obj_idx].vx);
    let mut new_y = old_y + i32::from(objects[obj_idx].vy);

    if new_x < 0x3e0 {
        new_x = 0x3e0;
        objects[obj_idx].vx = objects[obj_idx].vx.wrapping_neg();
        move_flags |= MOVE_FLAG_BOUNDS;
    }
    let max_x = (w << 9) - 0x3e0;
    if new_x >= max_x {
        new_x = max_x - 1;
        objects[obj_idx].vx = objects[obj_idx].vx.wrapping_neg();
        move_flags |= MOVE_FLAG_BOUNDS;
    }
    if new_y < 0x3e0 {
        new_y = 0x3e0;
        objects[obj_idx].vy = objects[obj_idx].vy.wrapping_neg();
        move_flags |= MOVE_FLAG_BOUNDS;
    }
    let max_y = (h << 9) - 0x3e0;
    if new_y >= max_y {
        new_y = max_y - 1;
        objects[obj_idx].vy = objects[obj_idx].vy.wrapping_neg();
        move_flags |= MOVE_FLAG_BOUNDS;
    }

    let mut new_cx = new_x >> 9;
    let mut new_cy = new_y >> 9;
    let mut new_cell = mesh_cell(mesh, new_cx, new_cy);

    let mut floor_z = get_mesh_height(mesh, new_x, new_y, MeshHeightMode::Physical);
    let has_media = if new_cell.flags & 0x1800 == 0 {
        false
    } else {
        let media_z = get_mesh_height(mesh, new_x, new_y, MeshHeightMode::Media);
        let above = media_z > floor_z;
        if (objects[obj_idx].flags & OBJ_FLAG_FLOATS) != 0 && above {
            floor_z = media_z;
        }
        above
    };

    let mut new_z = if (obj_def.flags & OBJE_FLAG_FOLLOWS_GROUND) != 0 {
        let surf_z = get_mesh_height(mesh, new_x, new_y, MeshHeightMode::Surface);
        let target_z = if surf_z == MESH_HEIGHT_VOID {
            old_z
        } else {
            i32::from((surf_z + i32::from(objects[obj_idx].hover_height)) as i16)
        };
        let diff = (old_z - target_z) as i16;
        if diff > 0 {
            target_z.max(old_z - 0x20)
        } else if diff < 0 {
            target_z.min(old_z + 0x20)
        } else {
            target_z
        }
    } else {
        let term = i32::from(obj_def.terminal_velocity);
        let mut vz = i32::from(objects[obj_idx].vz);
        if term == 0 || vz > term {
            vz = i32::from((vz + i32::from(obj_def.gravity)) as i16);
            objects[obj_idx].vz = vz as i16;
        }
        old_z + vz
    };

    if new_z < floor_z {
        if has_media && floor_z == i32::from(new_cell.media_height) {
            normal = [0, 0, -0x4000];
        } else {
            normal = get_mesh_normal(mesh, new_x, new_y);
        }
        move_flags |= MOVE_FLAG_GROUND;
        new_z = floor_z;
        if has_media {
            new_obj_flags = OBJ_FLAG_IN_MEDIA;
        }
        collided = true;
    } else if (mesh_flags & 0x0200_0000) != 0 && new_z > i32::from(mesh_ceiling) {
        normal = [0, 0, 0x4000];
        move_flags |= MOVE_FLAG_CEILING;
        new_z = i32::from(mesh_ceiling);
        collided = true;
    }

    if (new_cx, new_cy) != (old_cx, old_cy)
        && ((new_cell.flags & 0xf0) == 0xf0 || (new_cell.flags & 0x0f) == 0x0f)
    {
        move_flags |= MOVE_FLAG_WALL;
        if new_cx > old_cx {
            new_x = (new_cx << 9) - 1;
            normal = [0x4000, 0, 0];
        } else if new_cx < old_cx {
            new_x = old_cx << 9;
            normal = [-0x4000, 0, 0];
        }
        if new_cy > old_cy {
            new_y = (new_cy << 9) - 1;
            normal = [0, 0x4000, 0];
        } else if new_cy < old_cy {
            new_y = old_cy << 9;
            normal = [0, -0x4000, 0];
        }
        new_cx = old_cx;
        new_cy = old_cy;
        new_cell = mesh_cell(mesh, new_cx, new_cy);
        collided = true;
    }

    let height_above_mesh = (new_z - floor_z) as i16;
    if has_media && new_z < i32::from(new_cell.media_height) {
        new_obj_flags |= OBJ_FLAG_IN_MEDIA;
        if (objects[obj_idx].flags & OBJ_FLAG_IN_MEDIA) == 0 {
            move_flags |= MOVE_FLAG_ENTERED_MEDIA;
        }
        if new_z + i32::from(objects[obj_idx].max_z) < i32::from(new_cell.media_height) {
            new_obj_flags |= OBJ_FLAG_SUBMERGED;
        }
    } else if (objects[obj_idx].flags & OBJ_FLAG_IN_MEDIA) != 0 {
        move_flags |= MOVE_FLAG_EXITED_MEDIA;
    }

    if (obj_def.flags & OBJE_FLAG_NO_OBJ_COLLISION) == 0
        && (objects[obj_idx].flags & OBJ_FLAG_NO_OBJ_COLLISION) == 0
        && (new_x != old_x || new_y != old_y || new_z != old_z)
    {
        let mut multi_hit = false;
        let mut col_pos = [new_x, new_y, new_z];
        let mut col_normal = [0i16; 3];
        if let Some(grid) = scenery_grid
            && collide_segment_with_scenery_models(
                grid,
                skmd_defs,
                objects,
                [old_x, old_y, old_z],
                &mut col_pos,
                &mut col_normal,
                i32::from(objects[obj_idx].col_radius),
            )
        {
            normal = col_normal;
            new_x = col_pos[0];
            new_y = col_pos[1];
            new_z = col_pos[2];
            new_cx = new_x >> 9;
            new_cy = new_y >> 9;
            new_cell = mesh_cell(mesh, new_cx, new_cy);
            move_flags |= MOVE_FLAG_GROUND;
            collided = true;
            if new_z < get_mesh_height(mesh, new_x, new_y, MeshHeightMode::Physical) {
                multi_hit = true;
            }
        }
        let dx_cell = if (new_x & 0x1ff) < 0x100 { -1 } else { 1 };
        let dy_cell = if (new_y & 0x1ff) < 0x100 { -1 } else { 1 };
        let my_r = i32::from(objects[obj_idx].col_radius);
        let my_min_z = i32::from(objects[obj_idx].min_z);
        let my_max_z = i32::from(objects[obj_idx].max_z);
        let my_owner = objects[obj_idx].owner_object;
        let my_flags = objects[obj_idx].flags;

        let use_grid = datum_ids
            .as_deref()
            .is_some_and(|d| d.object_grid.is_initialized());
        let mut cell_candidates: Vec<(u32, usize)> = Vec::new();
        'cells: for d in 0..4 {
            if multi_hit {
                break 'cells;
            }
            let cx = new_cx + if (d & 1) != 0 { dx_cell } else { 0 };
            let cy = new_cy + if (d & 2) != 0 { dy_cell } else { 0 };
            if use_grid {
                let grid = &datum_ids.as_deref().unwrap().object_grid;
                let mut check_other = |other_idx: usize| -> bool {
                    if other_idx == obj_idx || Some(other_idx) == my_owner {
                        return false;
                    }
                    let other = &objects[other_idx];
                    if (other.flags & OBJ_FLAG_COLLIDABLE) == 0
                        || (other.flags & OBJ_FLAG_INACTIVE) != 0
                    {
                        return false;
                    }
                    let dx = new_x - other.x;
                    let dy = new_y - other.y;
                    let r_sum = i32::from(other.col_radius) + my_r;
                    if dx.abs() >= r_sum || dy.abs() >= r_sum {
                        return false;
                    }
                    let dz = other.z - new_z;
                    let z_lo = my_min_z - i32::from(other.max_z);
                    let z_hi = my_max_z - i32::from(other.min_z);
                    if dz <= z_lo || dz >= z_hi {
                        return false;
                    }
                    if dx * dx + dy * dy >= r_sum * r_sum {
                        return false;
                    }
                    if (move_flags & MOVE_FLAG_OBJECT) != 0 {
                        move_flags |= MOVE_FLAG_MULTI_OBJECT;
                        multi_hit = true;
                        return true;
                    }
                    let old_dz = other.z - old_z;
                    if old_dz < z_lo {
                        normal = [0, 0, 0x4000];
                        new_z = other.z + i32::from(other.max_z);
                    } else if old_dz > z_hi {
                        normal = [0, 0, -0x4000];
                        new_z = other.z + i32::from(other.min_z);
                    } else {
                        let angle = m3_arctangent(dx, dy);
                        let tidx = (((i32::from(angle) + 0x20) & 0xffff) >> 6) as usize;
                        let t = trig_tables();
                        let cos_a = t.cosine[tidx];
                        let sin_a = t.sine[tidx];
                        normal = [cos_a, sin_a, 0];
                        let push = r_sum + 0x20;
                        new_x = other.x + ((i32::from(cos_a) * push) >> 14);
                        new_y = other.y + ((i32::from(sin_a) * push) >> 14);
                    }
                    move_flags |= MOVE_FLAG_OBJECT | ((other_idx as u32) << 16);
                    if ((other.flags | my_flags) & 0x2000) != 0 {
                        move_flags |= MOVE_FLAG_NO_REFLECT;
                    }
                    collided = true;
                    if other.owner_type == 3 {
                        multi_hit = true;
                        return true;
                    }
                    false
                };
                for other_idx in grid.iter_cell(cx, cy) {
                    if check_other(other_idx) {
                        break 'cells;
                    }
                }
                if !grid.oob_objects().is_empty() {
                    for &other_idx in grid.oob_objects() {
                        if (objects[other_idx].x >> 9) == cx
                            && (objects[other_idx].y >> 9) == cy
                            && check_other(other_idx)
                        {
                            break 'cells;
                        }
                    }
                }
                continue;
            }
            cell_candidates.clear();
            for (other_idx, other) in objects.iter().enumerate() {
                if other_idx == obj_idx || Some(other_idx) == my_owner {
                    continue;
                }
                if (other.flags & OBJ_FLAG_COLLIDABLE) == 0
                    || (other.flags & OBJ_FLAG_INACTIVE) != 0
                {
                    continue;
                }
                if (other.x >> 9) != cx || (other.y >> 9) != cy {
                    continue;
                }
                cell_candidates.push((other.cell_order, other_idx));
            }
            if cell_candidates.len() > 1 {
                cell_candidates.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
            }
            for &(_, other_idx) in &cell_candidates {
                let other = &objects[other_idx];
                let dx = new_x - other.x;
                let dy = new_y - other.y;
                let r_sum = i32::from(other.col_radius) + my_r;
                if dx.abs() >= r_sum || dy.abs() >= r_sum {
                    continue;
                }
                let dz = other.z - new_z;
                let z_lo = my_min_z - i32::from(other.max_z);
                let z_hi = my_max_z - i32::from(other.min_z);
                if dz <= z_lo || dz >= z_hi {
                    continue;
                }
                if dx * dx + dy * dy >= r_sum * r_sum {
                    continue;
                }
                if (move_flags & MOVE_FLAG_OBJECT) != 0 {
                    move_flags |= MOVE_FLAG_MULTI_OBJECT;
                    multi_hit = true;
                    break 'cells;
                }
                let old_dz = other.z - old_z;
                if old_dz < z_lo {
                    normal = [0, 0, 0x4000];
                    new_z = other.z + i32::from(other.max_z);
                } else if old_dz > z_hi {
                    normal = [0, 0, -0x4000];
                    new_z = other.z + i32::from(other.min_z);
                } else {
                    let angle = m3_arctangent(dx, dy);
                    let tidx = (((i32::from(angle) + 0x20) & 0xffff) >> 6) as usize;
                    let t = trig_tables();
                    let cos_a = t.cosine[tidx];
                    let sin_a = t.sine[tidx];
                    normal = [cos_a, sin_a, 0];
                    let push = r_sum + 0x20;
                    new_x = other.x + ((i32::from(cos_a) * push) >> 14);
                    new_y = other.y + ((i32::from(sin_a) * push) >> 14);
                }
                move_flags |= MOVE_FLAG_OBJECT | ((other_idx as u32) << 16);
                if ((other.flags | my_flags) & 0x2000) != 0 {
                    move_flags |= MOVE_FLAG_NO_REFLECT;
                }
                collided = true;
                if other.owner_type == 3 {
                    multi_hit = true;
                    break 'cells;
                }
            }
        }
        if multi_hit {
            let gz = get_mesh_height(mesh, old_x, old_y, MeshHeightMode::Surface);
            objects[obj_idx].z = gz;
            objects[obj_idx].vx = 0;
            objects[obj_idx].vy = 0;
            objects[obj_idx].vz = 0;
            return move_flags;
        }
    }

    if collided {
        if (move_flags & MOVE_FLAG_NO_REFLECT) == 0 {
            let mut e = i32::from(obj_def.elasticity);
            if (move_flags & MOVE_FLAG_OBJECT) == 0 {
                let nz_abs = i32::from(normal[2]).abs();
                if nz_abs < 0x800 && e < 0xc0 {
                    e += ((0x800 - nz_abs) * (0xc0 - e)) >> 11;
                }
            }
            let v = reflect_vector(
                [
                    objects[obj_idx].vx,
                    objects[obj_idx].vy,
                    objects[obj_idx].vz,
                ],
                normal,
            );
            objects[obj_idx].vx = ((i32::from(v[0]) * e) >> 8) as i16;
            objects[obj_idx].vy = ((i32::from(v[1]) * e) >> 8) as i16;
            objects[obj_idx].vz = ((i32::from(v[2]) * e) >> 8) as i16;
        }
        if (move_flags & MOVE_FLAG_GROUND) != 0 {
            let l1 = i32::from(objects[obj_idx].vx).abs()
                + i32::from(objects[obj_idx].vy).abs()
                + i32::from(objects[obj_idx].vz).abs();
            if l1 < 5 {
                if normal[2] > 0x3000
                    || has_media
                    || (i32::from(objects[obj_idx].vx) < 5 && i32::from(objects[obj_idx].vy) < 5)
                {
                    objects[obj_idx].vx = 0;
                    objects[obj_idx].vy = 0;
                    objects[obj_idx].vz = 0;
                    new_obj_flags |= OBJ_FLAG_AT_REST | OBJ_FLAG_ON_GROUND;
                    if has_media && floor_z == i32::from(new_cell.media_height) {
                        new_obj_flags |= OBJ_FLAG_ON_MEDIA;
                    }
                } else {
                    objects[obj_idx].vz = 5;
                }
            }
        }
        new_cx = new_x >> 9;
        new_cy = new_y >> 9;
    }

    objects[obj_idx].x = new_x;
    objects[obj_idx].y = new_y;
    objects[obj_idx].z = new_z;
    objects[obj_idx].height_above_mesh = height_above_mesh;
    if let Some(attached_idx) = objects[obj_idx].attached_object
        && attached_idx < objects.len()
        && attached_idx != obj_idx
    {
        let (x, y, z, vx, vy, vz, ham, facing, pitch, roll, scale) = {
            let src = &objects[obj_idx];
            (
                src.x,
                src.y,
                src.z,
                src.vx,
                src.vy,
                src.vz,
                src.height_above_mesh,
                src.facing,
                src.pitch,
                src.roll,
                src.scale,
            )
        };
        let child = &mut objects[attached_idx];
        child.x = x;
        child.y = y;
        child.z = z;
        child.vx = vx;
        child.vy = vy;
        child.vz = vz;
        child.height_above_mesh = ham;
        child.facing = facing;
        child.pitch = pitch;
        child.roll = roll;
        child.scale = scale;
        if let Some(d) = datum_ids.as_deref_mut() {
            d.object_grid.update_object(objects, attached_idx);
        }
    }
    if (new_cx, new_cy) != (old_cx, old_cy) {
        move_flags |= MOVE_FLAG_CELL_CHANGED;
        let next_order = crate::setup::alloc_cell_order_opt(datum_ids.as_deref_mut(), objects);
        objects[obj_idx].cell_order = next_order;
        if let Some(d) = datum_ids {
            d.object_grid.update_object(objects, obj_idx);
        }
    }
    objects[obj_idx].flags = (objects[obj_idx].flags & !0x1f0) | (new_obj_flags & 0xffff);
    move_flags
}

pub const MAX_MESH_EFFECTS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3MeshEffect {
    pub def_tag: FourCC,
    pub center_cell_x: i16,
    pub center_cell_y: i16,
    pub time: i32,
}

pub fn new_mesh_effect(
    data: &crate::data::M3Data,
    effects: &mut Vec<Option<M3MeshEffect>>,
    def_tag: FourCC,
    x: i32,
    y: i32,
) {
    if !data.meef_defs.contains_key(&def_tag) {
        return;
    }
    let effect = M3MeshEffect {
        def_tag,
        center_cell_x: ((x + 0x100) >> 9) as i16,
        center_cell_y: ((y + 0x100) >> 9) as i16,
        time: 0,
    };
    if let Some(slot) = effects.iter_mut().find(|s| s.is_none()) {
        *slot = Some(effect);
    } else if effects.len() < MAX_MESH_EFFECTS {
        effects.push(Some(effect));
    }
}

pub fn update_mesh_effects(
    data: &mut crate::data::M3Data,
    effects: &mut [Option<M3MeshEffect>],
    objects: &mut [M3Object],
    monsters: &[crate::setup::M3Monster],
) {
    let _ = update_mesh_effects_with_grid(data, effects, objects, monsters, None, None);
}

pub(crate) fn update_mesh_effects_with_grid(
    data: &mut crate::data::M3Data,
    effects: &mut [Option<M3MeshEffect>],
    objects: &mut [M3Object],
    monsters: &[crate::setup::M3Monster],
    object_grid: Option<&crate::setup::ObjectCellGrid>,
    mut visual_events: Option<&mut crate::projectiles::M3ProjectileVisualEvents>,
) -> bool {
    let w = i32::from(data.mesh.mesh.cell_width);
    let h = i32::from(data.mesh.mesh.cell_height);
    if w <= 0 || h <= 0 || data.mesh.mesh.cells.is_empty() {
        return false;
    }
    let mut any_height_changed = false;
    let mut any_scenery_z_changed = false;
    for slot in effects.iter_mut() {
        let Some(mut effect) = *slot else {
            continue;
        };
        let Some(&def) = data.meef_defs.get(&effect.def_tag) else {
            *slot = None;
            continue;
        };
        let radius = i32::from(def.radius);
        if radius < 1 {
            *slot = None;
            continue;
        }
        let span = (radius + 0x1ff) >> 9;
        let cx = i32::from(effect.center_cell_x);
        let cy = i32::from(effect.center_cell_y);
        let min_x = (cx - span).clamp(0, w - 1);
        let max_x = (cx + span).clamp(0, w - 1);
        let min_y = (cy - span).clamp(0, h - 1);
        let max_y = (cy + span).clamp(0, h - 1);

        let speed = i32::from(def.speed);
        let cur_r = i32::from(def.initial_distance).wrapping_add(speed.wrapping_mul(effect.time));
        if cur_r > radius || (speed <= 0 && effect.time > 0) {
            *slot = None;
            continue;
        }
        let amp = i32::from(def.amplitude);
        let (prev_r, prev_amp) = if effect.time == 0 {
            (cur_r, 0)
        } else {
            let pr = cur_r.wrapping_sub(speed);
            let f = (0x10000 - (pr.wrapping_mul(0x10000)) / radius).max(0);
            (pr, (f.wrapping_mul(amp)) >> 16)
        };
        let f_cur = (0x10000 - (cur_r.wrapping_mul(0x10000)) / radius).max(0);
        let cur_amp = (amp.wrapping_mul(f_cur)) >> 16;
        let wl = i32::from(def.wavelength);

        for y in min_y..=max_y {
            for x in min_x..=max_x {
                let dx = (x - cx) * 0x200;
                let dy = (y - cy) * 0x200;
                let dist = isqrt(dx.wrapping_mul(dx).wrapping_add(dy.wrapping_mul(dy)));
                let dp = prev_r - dist;
                let dc = cur_r - dist;
                let prev_h =
                    (prev_amp - (((dp.wrapping_mul(dp) >> 9).wrapping_mul(wl)) >> 8)).max(0);
                let cur_h = (cur_amp - ((wl.wrapping_mul(dc.wrapping_mul(dc) >> 9)) >> 8)).max(0);
                let mut delta = (cur_h as i16).wrapping_sub(prev_h as i16);
                if (def.flags & 1) != 0 {
                    delta = delta.wrapping_neg();
                }
                let cell_idx = (y as usize) * (w as usize) + (x as usize);
                let cell_flags = {
                    let Some(cell) = data.mesh_cells_mut().get_mut(cell_idx) else {
                        continue;
                    };
                    if (cell.flags & 0x1800) == 0 {
                        cell.physical_height = cell.physical_height.wrapping_add(delta);
                    } else {
                        cell.media_height = cell.media_height.wrapping_add(delta);
                    }
                    if delta != 0 {
                        any_height_changed = true;
                        if let Some(ve) = visual_events.as_deref_mut() {
                            ve.touched_mesh_cells.insert(cell_idx);
                        }
                    }
                    cell.flags
                };
                let mut update_obj = |obj: &mut M3Object| {
                    if (obj.flags & OBJ_FLAG_INACTIVE) != 0 || (obj.flags & OBJ_FLAG_ON_GROUND) == 0
                    {
                        return;
                    }
                    if obj.owner_type == 1 {
                        return;
                    }
                    if obj.owner_type == 2
                        && let Some(mi) = obj.owner_index
                        && let Some(m) = monsters.get(mi)
                        && data
                            .monster_defs
                            .get(&m.monster_tag)
                            .is_some_and(|md| (md.flags & 8) != 0)
                    {
                        return;
                    }
                    let mode = if (cell_flags & 0x1800) == 0 || (obj.flags & OBJ_FLAG_FLOATS) == 0 {
                        MeshHeightMode::Physical
                    } else {
                        MeshHeightMode::Media
                    };
                    let new_z = get_mesh_height(&data.mesh.mesh, obj.x, obj.y, mode);
                    if obj.z != new_z {
                        obj.z = new_z;
                        if obj.scenery_tag.is_some() {
                            any_scenery_z_changed = true;
                        }
                    }
                };
                if let Some(grid) = object_grid.filter(|g| g.is_initialized()) {
                    for oi in grid.iter_cell(x, y) {
                        update_obj(&mut objects[oi]);
                    }
                } else {
                    for obj in objects.iter_mut() {
                        if (obj.x >> 9) != x || (obj.y >> 9) != y {
                            continue;
                        }
                        update_obj(obj);
                    }
                }
            }
        }
        effect.time = effect.time.wrapping_add(1);
        *slot = Some(effect);
    }
    if any_height_changed && let Some(ve) = visual_events {
        ve.mesh_height_epoch = ve.mesh_height_epoch.wrapping_add(1);
    }
    any_scenery_z_changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_mesh(w: u16, h: u16, cells: Vec<Myth2Cell>) -> MeshTag {
        MeshTag {
            mesh_id: FourCC([0; 4]),
            landscape_tag: FourCC([0; 4]),
            media_tag: FourCC([0; 4]),
            submesh_w: w / 32,
            submesh_h: h / 32,
            cell_width: w,
            cell_height: h,
            total_cells: u32::from(w) * u32::from(h),
            mesh_offset: 0,
            mesh_size: 0,
            cells,
            palette_count: 0,
            palette_offset: 0,
            marker_count: 0,
            marker_offset: 0,
            palettes: Vec::new(),
            markers: Vec::new(),
            string_list_tag: None,
            overhead_tag: None,
            pregame_story_tag: None,
            postgame_tag: None,
            next_mesh_id: None,
            landscape_shading: Default::default(),
            reverb: None,
        }
    }

    #[test]
    fn get_mesh_height_interpolates_triangles_void_and_surface_max() {
        let mut cells = vec![Myth2Cell::default(); 9];
        cells[0] = Myth2Cell {
            physical_height: 100,
            media_height: 250,
            flags: 0x0800,
            ..Default::default()
        };
        cells[1] = Myth2Cell {
            physical_height: 300,
            media_height: 200,
            flags: 0x1000,
            ..Default::default()
        };
        cells[3] = Myth2Cell {
            physical_height: 500,
            media_height: 100,
            flags: 0,
            ..Default::default()
        };
        cells[4] = Myth2Cell {
            physical_height: 700,
            media_height: 400,
            flags: 0x4000,
            ..Default::default()
        };
        let mesh = test_mesh(3, 3, cells);

        assert_eq!(get_mesh_height(&mesh, 0, 0, MeshHeightMode::Physical), 100);
        assert_eq!(get_mesh_height(&mesh, 0, 0, MeshHeightMode::Media), 250);
        assert_eq!(get_mesh_height(&mesh, 0, 0, MeshHeightMode::Surface), 250);
        assert_eq!(get_mesh_height(&mesh, 512, 0, MeshHeightMode::Surface), 300);
        assert_eq!(
            get_mesh_height(&mesh, 512, 512, MeshHeightMode::Physical),
            MESH_HEIGHT_VOID
        );
        assert_eq!(
            get_mesh_height(&mesh, 256, 256, MeshHeightMode::Physical),
            400
        );
        assert_eq!(
            get_mesh_height(&mesh, 128, 384, MeshHeightMode::Physical),
            450
        );
    }

    #[test]
    fn reflect_and_line_segment_math() {
        assert_eq!(
            reflect_vector([10, -20, -30], [0, 0, 0x4000]),
            [10, -20, 30]
        );
        assert_eq!(isqrt(144), 12);
        assert_eq!(
            line_segment_to_vector([100, 0, 0], [0, 0, 0], 40),
            [40, 0, 0]
        );
    }

    #[test]
    fn move_object_syncs_attached_child_object() {
        let mesh = test_mesh(8, 8, vec![Myth2Cell::default(); 64]);
        let mut parent = M3Object {
            object_tag: None,
            skmd_tag: None,
            is_skeletal: false,
            x: 1024,
            y: 1024,
            z: 200,
            vx: 16,
            vy: -8,
            vz: 4,
            height_above_mesh: 200,
            facing: 0x1234,
            pitch: 12,
            roll: -7,
            scale: 0x100,
            radius: 32,
            vitality: 100,
            max_vitality: 100,
            col_radius: 32,
            min_z: 0,
            max_z: 64,
            hover_height: 0,
            fade_counter: -1,
            owner_object: None,
            attached_object: Some(1),
            identifier: 0,
            owner_type: 0,
            owner_index: None,
            dormant_proj_tag: None,
            dormant_visual_owner: None,
            active_proj_tag: None,
            scenery_tag: None,
            scenery_impassable: false,
            animating_scenery: false,
            sway: false,
            skmd_part: 0,
            attached_skmd_parts: crate::setup::AttachedSkmdParts::new(),
            attached_skmds: Vec::new(),
            txst_perm: 0,
            flags: 0,
            activation_flags: 0,
            current_state: -1,
            current_anim: None,
            current_frame: -1,
            prev_anim: None,
            prev_frame: -1,
            anim_speed: 0x10000,
            anim_accum: 0,
            blend_weight: 0.0,
            blend_duration: 0.1,
            anim_just_changed: false,
            anim_finished: false,
            anim_origin: [0, 0, 0],
            anim_prev_facing: 0,
            cell_order: 0,
            generation: 1,
            skelmodel_id: 0,
            artifact_charges: -1,
        };
        let mut child = parent.clone();
        child.attached_object = None;
        child.x = 0;
        child.y = 0;
        child.z = 0;
        child.facing = 0;
        parent.attached_object = Some(1);
        let mut objects = vec![parent, child];
        let _ = move_object(
            &mesh,
            0,
            0,
            &HashMap::new(),
            &HashMap::new(),
            None,
            &mut objects,
            0,
        );
        assert_eq!(objects[1].x, objects[0].x);
        assert_eq!(objects[1].y, objects[0].y);
        assert_eq!(objects[1].z, objects[0].z);
        assert_eq!(objects[1].vx, objects[0].vx);
        assert_eq!(objects[1].vy, objects[0].vy);
        assert_eq!(objects[1].vz, objects[0].vz);
        assert_eq!(objects[1].height_above_mesh, objects[0].height_above_mesh);
        assert_eq!(objects[1].facing, objects[0].facing);
        assert_eq!(objects[1].pitch, objects[0].pitch);
        assert_eq!(objects[1].roll, objects[0].roll);
        assert_eq!(objects[1].scale, objects[0].scale);
    }

    #[test]
    fn cyclic_bvh_and_extreme_coords_terminate_cleanly() {
        let col = crate::data::SkmdCollision {
            boxes: vec![
                crate::data::SkmdCollisionBox {
                    min: [-1000, -1000, -1000],
                    max: [1000, 1000, 1000],
                    first_child: 0,
                    child_count: 2,
                    first_tri: 0,
                    tri_count: 0,
                },
                crate::data::SkmdCollisionBox {
                    min: [-1000, -1000, -1000],
                    max: [1000, 1000, 1000],
                    first_child: 0,
                    child_count: 1,
                    first_tri: 0,
                    tri_count: 0,
                },
            ],
            tris: Vec::new(),
        };
        let obj = M3Object {
            object_tag: None,
            skmd_tag: None,
            is_skeletal: true,
            x: 0,
            y: 0,
            z: 0,
            vx: 0,
            vy: 0,
            vz: 0,
            height_above_mesh: 0,
            facing: 0,
            pitch: 0,
            roll: 0,
            scale: 0x100,
            radius: 64,
            vitality: 1,
            max_vitality: 1,
            col_radius: 64,
            min_z: -64,
            max_z: 64,
            hover_height: 0,
            fade_counter: -1,
            owner_object: None,
            attached_object: None,
            identifier: 1,
            owner_type: 1,
            owner_index: None,
            dormant_proj_tag: None,
            dormant_visual_owner: None,
            active_proj_tag: None,
            scenery_tag: None,
            scenery_impassable: false,
            animating_scenery: false,
            sway: false,
            skmd_part: 0,
            attached_skmds: Vec::new(),
            attached_skmd_parts: crate::setup::AttachedSkmdParts::new(),
            txst_perm: 0,
            flags: 0,
            activation_flags: 0,
            current_state: -1,
            current_anim: None,
            current_frame: -1,
            prev_anim: None,
            prev_frame: -1,
            anim_speed: 0x10000,
            anim_accum: 0,
            blend_weight: 0.0,
            blend_duration: 0.1,
            anim_just_changed: false,
            anim_finished: false,
            anim_origin: [0, 0, 0],
            anim_prev_facing: 0,
            cell_order: 0,
            generation: 1,
            skelmodel_id: 0,
            artifact_charges: -1,
        };
        let mut p2 = [100, 0, 0];
        let mut normal = [0i16; 3];
        assert!(!collide_segment_with_model(
            [-100, 0, 0],
            &mut p2,
            16,
            &mut normal,
            &obj,
            &col,
        ));
        let mut p2_extreme = [i32::MAX, i32::MIN, 0];
        assert!(!collide_segment_with_model(
            [i32::MIN, i32::MAX, 0],
            &mut p2_extreme,
            16,
            &mut normal,
            &obj,
            &col,
        ));
    }
}
