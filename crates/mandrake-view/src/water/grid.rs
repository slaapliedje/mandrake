pub fn coverage_for(
    info: &[[f32; 4]],
    size: (usize, usize),
    mesh: &mandrake_tag::MeshTag,
) -> Vec<f32> {
    coverage(info, size, mesh)
        .iter()
        .map(|&g| f32::from(g) / 255.0 * 16.0 - 8.0)
        .collect()
}

pub fn grid_info_for(mesh: &mandrake_tag::MeshTag, mesh_flags: u32) -> Vec<[f32; 4]> {
    grid_info(mesh, mesh_flags).2
}

pub fn grid_info(mesh: &mandrake_tag::MeshTag, mesh_flags: u32) -> (u32, u32, Vec<[f32; 4]>) {
    let (cw, ch) = (i64::from(mesh.cell_width), i64::from(mesh.cell_height));
    if cw == 0 || ch == 0 {
        return (0, 0, Vec::new());
    }
    let (w, h) = (cw as u32 + 1, ch as u32 + 1);
    let cell = |c: i64, r: i64| {
        mesh.cell_at(c.clamp(0, cw - 1) as usize, r.clamp(0, ch - 1) as usize)
            .copied()
            .unwrap_or_default()
    };
    let media = |c: i64, r: i64| {
        let v = cell(c, r);
        crate::media::is_media_height_vertex(v.flags, v.model_index, mesh_flags)
            .then_some(v.media_height)
    };
    let mut info = Vec::with_capacity((w * h) as usize);
    for r in 0..i64::from(h) {
        for c in 0..i64::from(w) {
            let physical = f32::from(cell(c, r).physical_height) / crate::WORLD_UNITS_PER_CELL;
            let (level, flag) = if let Some(h) = media(c, r) {
                (Some(h), 1.0)
            } else {
                let mut min_dist_sq = i64::MAX;
                let mut max_level: Option<i16> = None;
                for y in (r - 2).max(0)..=(r + 2).min(ch) {
                    let dy = y - r;
                    for x in (c - 2).max(0)..=(c + 2).min(cw) {
                        if let Some(m) = media(x, y) {
                            let dx = x - c;
                            min_dist_sq = min_dist_sq.min(dx * dx + dy * dy);
                            max_level = Some(max_level.map_or(m, |cur| cur.max(m)));
                        }
                    }
                }
                let nearest = if min_dist_sq == i64::MAX {
                    f32::INFINITY
                } else {
                    (min_dist_sq as f32).sqrt()
                };
                (max_level, 0.9 * (1.0 - nearest / 2.0).clamp(0.0, 1.0))
            };
            info.push([
                physical,
                level.map_or(physical, |l| f32::from(l) / crate::WORLD_UNITS_PER_CELL),
                if level.is_some() { 1.0 } else { 0.0 },
                flag,
            ]);
        }
    }
    (w, h, info)
}

pub fn chamfer(seed: &[bool], (w, h): (usize, usize)) -> Vec<u32> {
    let big = u32::MAX / 4;
    let mut d: Vec<u32> = seed.iter().map(|&x| if x { 0 } else { big }).collect();
    let at = |c: i64, r: i64| {
        (c >= 0 && r >= 0 && (c as usize) < w && (r as usize) < h)
            .then(|| r as usize * w + c as usize)
    };
    let mut relax = |i: usize, sign: i64| {
        let (c, r) = ((i % w) as i64, (i / w) as i64);
        let mut best = d[i];
        for (dc, dr, cost) in [
            (sign, 0, 3),
            (0, sign, 3),
            (sign, sign, 4),
            (-sign, sign, 4),
        ] {
            if let Some(j) = at(c + dc, r + dr) {
                best = best.min(d[j].saturating_add(cost));
            }
        }
        d[i] = best;
    };
    for i in 0..w * h {
        relax(i, -1);
    }
    for i in (0..w * h).rev() {
        relax(i, 1);
    }
    d
}

pub(crate) fn squared_distance_f64(seed: &[bool], (w, h): (usize, usize)) -> Vec<f64> {
    if w == 0 || h == 0 {
        return Vec::new();
    }
    const FAR: f64 = 1.0e20;
    fn line(f: &[f64], out: &mut [f64], v: &mut [usize], z: &mut [f64]) {
        let n = f.len();
        if n == 0 {
            return;
        }
        let inf = f64::INFINITY;
        let mut k = 0usize;
        v[0] = 0;
        z[0] = -inf;
        z[1] = inf;
        for q in 1..n {
            let fq = f[q] + (q * q) as f64;
            loop {
                let p = v[k];
                let s = (fq - (f[p] + (p * p) as f64)) / (2.0 * q as f64 - 2.0 * p as f64);
                if s <= z[k] && k > 0 {
                    k -= 1;
                    continue;
                }
                if s <= z[k] {
                    v[0] = q;
                    z[0] = -inf;
                    z[1] = inf;
                    break;
                }
                k += 1;
                v[k] = q;
                z[k] = s;
                z[k + 1] = inf;
                break;
            }
        }
        let mut k = 0usize;
        for (q, dq) in out.iter_mut().enumerate() {
            while z[k + 1] < q as f64 {
                k += 1;
            }
            let p = v[k];
            let dx = q as f64 - p as f64;
            *dq = dx * dx + f[p];
        }
    }
    let mut d: Vec<f64> = seed.iter().map(|&x| if x { 0.0 } else { FAR }).collect();
    let n = w.max(h);
    let (mut v, mut z) = (vec![0usize; n], vec![0.0f64; n + 1]);
    let (mut f, mut out) = (vec![0.0f64; n], vec![0.0f64; n]);
    for c in 0..w {
        for r in 0..h {
            f[r] = d[r * w + c];
        }
        line(&f[..h], &mut out[..h], &mut v, &mut z);
        for r in 0..h {
            d[r * w + c] = out[r];
        }
    }
    for r in 0..h {
        f[..w].copy_from_slice(&d[r * w..(r + 1) * w]);
        line(&f[..w], &mut out[..w], &mut v, &mut z);
        d[r * w..(r + 1) * w].copy_from_slice(&out[..w]);
    }
    d
}

pub fn squared_distance(seed: &[bool], size: (usize, usize)) -> Vec<f32> {
    squared_distance_f64(seed, size)
        .into_iter()
        .map(|x| x.min(1.0e12) as f32)
        .collect()
}

pub fn coverage(
    info: &[[f32; 4]],
    (w, h): (usize, usize),
    mesh: &mandrake_tag::MeshTag,
) -> Vec<u8> {
    let has: Vec<bool> = (0..w * h)
        .map(|i| info.get(i).is_some_and(|v| v[2] > 0.5) || touches_model_cell(mesh, i % w, i / w))
        .collect();
    let none: Vec<bool> = has.iter().map(|&x| !x).collect();
    let inside = chamfer(&none, (w, h));
    let outside = chamfer(&has, (w, h));
    (0..w * h)
        .map(|i| {
            let sd = if has[i] {
                inside[i].min(48) as f32 / 3.0
            } else {
                -(outside[i].min(48) as f32 / 3.0)
            };
            ((sd + 8.0) / 16.0 * 255.0).round().clamp(0.0, 255.0) as u8
        })
        .collect()
}

fn touches_model_cell(mesh: &mandrake_tag::MeshTag, c: usize, r: usize) -> bool {
    [(0usize, 0usize), (1, 0), (0, 1), (1, 1)]
        .iter()
        .any(|&(dc, dr)| {
            c >= dc
                && r >= dr
                && mesh
                    .cell_at(c - dc, r - dr)
                    .is_some_and(|v| v.model_index >= 0)
        })
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0).max(1.0e-5)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub fn encode_flow_component(v: f32) -> u8 {
    if !v.is_finite() || v.abs() < 1.0 / 254.0 {
        128
    } else {
        (128.0 + v.clamp(-1.0, 1.0) * 127.0)
            .round()
            .clamp(1.0, 255.0) as u8
    }
}

pub fn decode_flow_component(b: u8) -> f32 {
    ((f32::from(b) - 128.0) / 127.0).clamp(-1.0, 1.0)
}

fn detect_pier_obstacles(
    wet: &[bool],
    (w, h): (usize, usize),
    mesh: &mandrake_tag::MeshTag,
) -> Vec<bool> {
    let n = w * h;
    let model_wet: Vec<bool> = (0..n)
        .map(|i| wet[i] && touches_model_cell(mesh, i % w, i / w))
        .collect();
    let mut pier = vec![false; n];
    if !model_wet.iter().any(|&x| x) {
        return pier;
    }
    let mut seen = vec![false; n];
    let mut dry_mark = vec![0u32; n];
    let mut stamp = 0u32;
    let mut stack = Vec::new();
    let mut comp = Vec::new();
    let mut ring_dry = Vec::new();

    for start in 0..n {
        if !model_wet[start] || seen[start] {
            continue;
        }
        stamp = stamp.wrapping_add(1).max(1);
        seen[start] = true;
        stack.clear();
        comp.clear();
        ring_dry.clear();
        stack.push(start);
        while let Some(i) = stack.pop() {
            comp.push(i);
            let (c, r) = ((i % w) as isize, (i / w) as isize);
            for (dc, dr) in [(-1isize, 0isize), (1, 0), (0, -1), (0, 1)] {
                let (nc, nr) = (c + dc, r + dr);
                if nc >= 0 && nr >= 0 && (nc as usize) < w && (nr as usize) < h {
                    let j = nr as usize * w + nc as usize;
                    if model_wet[j] && !seen[j] {
                        seen[j] = true;
                        stack.push(j);
                    }
                }
            }
            for dr in -1isize..=1 {
                for dc in -1isize..=1 {
                    if dc == 0 && dr == 0 {
                        continue;
                    }
                    let (nc, nr) = (c + dc, r + dr);
                    if nc >= 0 && nr >= 0 && (nc as usize) < w && (nr as usize) < h {
                        let j = nr as usize * w + nc as usize;
                        if !wet[j] && dry_mark[j] != stamp {
                            dry_mark[j] = stamp;
                            ring_dry.push(j);
                        }
                    }
                }
            }
        }
        // An in-water pier touches 0 dry groups and a shoreline dock touches 1, whereas an
        // overhead bridge deck spanning bank-to-bank touches >= 2 separated dry bank groups.
        let mut dry_groups = 0usize;
        let done_stamp = stamp.wrapping_add(0x4000_0000);
        for &d_start in &ring_dry {
            if dry_mark[d_start] != stamp {
                continue;
            }
            dry_groups += 1;
            dry_mark[d_start] = done_stamp;
            stack.push(d_start);
            while let Some(di) = stack.pop() {
                let (dc0, dr0) = ((di % w) as isize, (di / w) as isize);
                for dr in -1isize..=1 {
                    for dc in -1isize..=1 {
                        let (nc, nr) = (dc0 + dc, dr0 + dr);
                        if nc >= 0 && nr >= 0 && (nc as usize) < w && (nr as usize) < h {
                            let nj = nr as usize * w + nc as usize;
                            if dry_mark[nj] == stamp {
                                dry_mark[nj] = done_stamp;
                                stack.push(nj);
                            }
                        }
                    }
                }
            }
        }
        stamp = done_stamp;
        if dry_groups < 2 {
            for &i in &comp {
                pier[i] = true;
            }
        }
    }
    pier
}

pub fn flow_vectors_for(
    info: &[[f32; 4]],
    (w, h): (usize, usize),
    mesh: &mandrake_tag::MeshTag,
) -> Vec<[f32; 2]> {
    let n = w * h;
    if w < 2 || h < 2 || info.len() < n {
        return vec![[0.0, 0.0]; n];
    }
    let wet: Vec<bool> = (0..n)
        .map(|i| info[i][2] > 0.5 && info[i][1] > info[i][0])
        .collect();
    if !wet.iter().any(|&x| x) {
        return vec![[0.0, 0.0]; n];
    }
    let dry: Vec<bool> = wet.iter().map(|&w_i| !w_i).collect();
    let pier = detect_pier_obstacles(&wet, (w, h), mesh);
    let obstacle: Vec<bool> = (0..n).map(|i| dry[i] || pier[i]).collect();
    if obstacle.iter().all(|&x| x) || dry.iter().all(|&x| !x) {
        return vec![[0.0, 0.0]; n];
    }

    let d_bank: Vec<f32> = squared_distance(&dry, (w, h))
        .into_iter()
        .zip(&dry)
        .map(|(d2, &is_dry)| if is_dry { 0.0 } else { d2.max(0.0).sqrt() })
        .collect();
    let d_shore: Vec<f32> = squared_distance(&obstacle, (w, h))
        .into_iter()
        .zip(&obstacle)
        .map(|(d2, &obs)| if obs { 0.0 } else { d2.max(0.0).sqrt() })
        .collect();

    let mut ridge = d_bank.clone();
    let mut ridge_next = vec![0.0f32; n];
    for _ in 0..16 {
        for r in 0..h {
            let r0 = r.saturating_sub(1);
            let r1 = (r + 1).min(h - 1);
            for c in 0..w {
                let i = r * w + c;
                if dry[i] {
                    ridge_next[i] = 0.0;
                    continue;
                }
                let mut best = ridge[i];
                let c0 = c.saturating_sub(1);
                let c1 = (c + 1).min(w - 1);
                for nr in r0..=r1 {
                    let row = nr * w;
                    for nc in c0..=c1 {
                        let j = row + nc;
                        if !dry[j] && ridge[j] > best {
                            best = ridge[j];
                        }
                    }
                }
                ridge_next[i] = best;
            }
        }
        std::mem::swap(&mut ridge, &mut ridge_next);
    }

    let mut shore_normals = vec![[0.0f32; 2]; n];
    let mut wall_normals = vec![[0.0f32; 2]; n];
    let mut grad_mag = vec![0.0f32; n];
    let mut corridor = vec![0.0f32; n];
    for r in 0..h {
        let rm = r.saturating_sub(1);
        let rp = (r + 1).min(h - 1);
        let dz_span = (rp - rm).max(1) as f32;
        for c in 0..w {
            let i = r * w + c;
            if obstacle[i] {
                continue;
            }
            let cm = c.saturating_sub(1);
            let cp = (c + 1).min(w - 1);
            let dc_span = (cp - cm).max(1) as f32;
            let dd_dc = (d_bank[r * w + cp] - d_bank[r * w + cm]) / dc_span;
            let dd_dr = (d_bank[rp * w + c] - d_bank[rm * w + c]) / dz_span;
            let gx = -dd_dc;
            let gz = dd_dr;
            let gl = (gx * gx + gz * gz).sqrt();
            grad_mag[i] = gl;
            if gl > 1.0e-4 {
                shore_normals[i] = [gx / gl, gz / gl];
            }
            let mut wx = 0.0f32;
            let mut wz = 0.0f32;
            if c > 0 && obstacle[i - 1] {
                wx -= 1.0;
            }
            if c + 1 < w && obstacle[i + 1] {
                wx += 1.0;
            }
            if r > 0 && obstacle[i - w] {
                wz += 1.0;
            }
            if r + 1 < h && obstacle[i + w] {
                wz -= 1.0;
            }
            let wl = (wx * wx + wz * wz).sqrt();
            if wl > 1.0e-4 {
                wall_normals[i] = [wx / wl, wz / wl];
            }
            corridor[i] = 1.0 - smoothstep(9.0, 20.0, ridge[i]);
        }
    }

    let mut vel = vec![[0.0f32; 2]; n];
    let mut seen = vec![false; n];
    let mut stack = Vec::new();
    let mut comp = Vec::new();
    for start in 0..n {
        if obstacle[start] || seen[start] {
            continue;
        }
        seen[start] = true;
        stack.clear();
        comp.clear();
        stack.push(start);
        while let Some(i) = stack.pop() {
            comp.push(i);
            let (c, r) = (i % w, i / w);
            if c > 0 && !obstacle[i - 1] && !seen[i - 1] {
                seen[i - 1] = true;
                stack.push(i - 1);
            }
            if c + 1 < w && !obstacle[i + 1] && !seen[i + 1] {
                seen[i + 1] = true;
                stack.push(i + 1);
            }
            if r > 0 && !obstacle[i - w] && !seen[i - w] {
                seen[i - w] = true;
                stack.push(i - w);
            }
            if r + 1 < h && !obstacle[i + w] && !seen[i + w] {
                seen[i + w] = true;
                stack.push(i + w);
            }
        }
        if comp.len() < 10 {
            continue;
        }

        let (mut m_xx, mut m_xz, mut m_zz) = (0.0f64, 0.0f64, 0.0f64);
        let (mut down_x, mut down_z) = (0.0f64, 0.0f64);
        for &i in &comp {
            let cw = f64::from(corridor[i]);
            if cw <= 1.0e-4 {
                continue;
            }
            let sn = shore_normals[i];
            let (tx, tz) = (f64::from(-sn[1]), f64::from(sn[0]));
            let tw = cw * f64::from(grad_mag[i].clamp(0.0, 1.0));
            m_xx += tw * tx * tx;
            m_xz += tw * tx * tz;
            m_zz += tw * tz * tz;

            let (c, r) = (i % w, i / w);
            if c > 0 && c + 1 < w && !obstacle[i - 1] && !obstacle[i + 1] {
                let dl = f64::from(info[i + 1][1] - info[i - 1][1]);
                let df = f64::from(info[i + 1][0] - info[i - 1][0]);
                down_x += cw * 0.5 * (dl + 0.15 * df);
            }
            if r > 0 && r + 1 < h && !obstacle[i - w] && !obstacle[i + w] {
                let dl = f64::from(info[i + w][1] - info[i - w][1]);
                let df = f64::from(info[i + w][0] - info[i - w][0]);
                down_z -= cw * 0.5 * (dl + 0.15 * df);
            }
        }

        let e1 = if m_xx + m_zz > 1.0e-6 {
            let theta = 0.5 * (2.0 * m_xz).atan2(m_xx - m_zz);
            [theta.cos() as f32, theta.sin() as f32]
        } else {
            [1.0f32, 0.0f32]
        };
        let dot_down = f64::from(e1[0]) * down_x + f64::from(e1[1]) * down_z;
        let u_ref = if dot_down.abs() > 1.0e-4 {
            if dot_down < 0.0 { [-e1[0], -e1[1]] } else { e1 }
        } else if e1[0] + 0.317 * e1[1] < 0.0 {
            [-e1[0], -e1[1]]
        } else {
            e1
        };

        for &i in &comp {
            let cw = corridor[i];
            if cw <= 1.0e-4 {
                continue;
            }
            let sn = shore_normals[i];
            let mut t = [-sn[1], sn[0]];
            if t[0] * u_ref[0] + t[1] * u_ref[1] < 0.0 {
                t = [-t[0], -t[1]];
            }
            let rb = smoothstep(0.05, 0.35, grad_mag[i]);
            let mx = u_ref[0] * (1.0 - rb) + t[0] * rb;
            let mz = u_ref[1] * (1.0 - rb) + t[1] * rb;
            let ml = (mx * mx + mz * mz).sqrt();
            let dir = if ml > 1.0e-4 {
                [mx / ml, mz / ml]
            } else {
                u_ref
            };
            vel[i] = [dir[0] * cw, dir[1] * cw];
        }
    }

    let mut vel_next = vec![[0.0f32; 2]; n];
    for _ in 0..12 {
        for r in 0..h {
            for c in 0..w {
                let i = r * w + c;
                if obstacle[i] {
                    vel_next[i] = [0.0, 0.0];
                    continue;
                }
                let (mut sx, mut sz, mut wt) = (vel[i][0] * 2.0, vel[i][1] * 2.0, 2.0f32);
                if c > 0 && !obstacle[i - 1] {
                    sx += vel[i - 1][0];
                    sz += vel[i - 1][1];
                    wt += 1.0;
                }
                if c + 1 < w && !obstacle[i + 1] {
                    sx += vel[i + 1][0];
                    sz += vel[i + 1][1];
                    wt += 1.0;
                }
                if r > 0 && !obstacle[i - w] {
                    sx += vel[i - w][0];
                    sz += vel[i - w][1];
                    wt += 1.0;
                }
                if r + 1 < h && !obstacle[i + w] {
                    sx += vel[i + w][0];
                    sz += vel[i + w][1];
                    wt += 1.0;
                }
                let (mut vx, mut vz) = (sx / wt, sz / wt);
                let wn = wall_normals[i];
                if wn[0] != 0.0 || wn[1] != 0.0 {
                    let proj = vx * wn[0] + vz * wn[1];
                    vx -= wn[0] * proj;
                    vz -= wn[1] * proj;
                }
                if c > 0 && c + 1 < w && obstacle[i - 1] && obstacle[i + 1] {
                    vx = 0.0;
                }
                if r > 0 && r + 1 < h && obstacle[i - w] && obstacle[i + w] {
                    vz = 0.0;
                }
                vel_next[i] = [vx, vz];
            }
        }
        std::mem::swap(&mut vel, &mut vel_next);
    }

    for i in 0..n {
        if obstacle[i] {
            vel[i] = [0.0, 0.0];
            continue;
        }
        let drag = 0.58 + 0.42 * smoothstep(0.5, 2.5, d_shore[i]);
        let (mut vx, mut vz) = (vel[i][0] * drag, vel[i][1] * drag);
        let mag = (vx * vx + vz * vz).sqrt();
        if mag > 1.0 {
            vx /= mag;
            vz /= mag;
        }
        vel[i] = [vx, vz];
    }
    vel
}

pub fn flow_field(
    info: &[[f32; 4]],
    size: (usize, usize),
    mesh: &mandrake_tag::MeshTag,
) -> Vec<[u8; 2]> {
    flow_vectors_for(info, size, mesh)
        .into_iter()
        .map(|[vx, vz]| [encode_flow_component(vx), encode_flow_component(vz)])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_info_handles_empty_mesh_without_panicking() {
        let empty = super::super::synthetic_mesh(0, 0, |_, _| 0);
        assert_eq!(grid_info(&empty, 0), (0, 0, Vec::new()));
        let empty_w = super::super::synthetic_mesh(0, 4, |_, _| 0);
        assert_eq!(grid_info(&empty_w, 0), (0, 0, Vec::new()));
        let empty_h = super::super::synthetic_mesh(4, 0, |_, _| 0);
        assert_eq!(grid_info(&empty_h, 0), (0, 0, Vec::new()));
        assert!(squared_distance(&[], (0, 0)).is_empty());
        assert!(flow_field(&[], (0, 0), &empty).is_empty());
    }

    #[test]
    fn grid_info_single_pass_sets_water_and_shore_flags() {
        let mut mesh = super::super::synthetic_mesh(5, 5, |_, _| 0);
        mesh.cells[2 * 5 + 2].flags = crate::media::CELL_FLAG_MEDIA_VERTEX;
        mesh.cells[2 * 5 + 2].media_height = 512;
        let (w, h, info) = grid_info(&mesh, 0);
        assert_eq!((w, h), (6, 6));
        let at = |c: usize, r: usize| info[r * w as usize + c];
        assert_eq!(at(2, 2), [0.0, 1.0, 1.0, 1.0]);
        assert!((at(3, 2)[3] - 0.45).abs() < 1e-6);
        assert_eq!(at(3, 2)[1], 1.0);
        assert_eq!(at(4, 2)[1], 1.0);
        assert_eq!(at(4, 2)[3], 0.0);
        assert_eq!(at(5, 5), [0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn flow_field_orients_opposing_river_banks_coherently_and_zeros_dry_land() {
        let (cw, ch) = (28u16, 16u16);
        let mut mesh = super::super::synthetic_mesh(cw, ch, |c, r| {
            if (4..=11).contains(&r) {
                -512 - (c as i16) * 8
            } else {
                512
            }
        });
        for r in 4..=11usize {
            for c in 0..usize::from(cw) {
                let cell = &mut mesh.cells[r * usize::from(cw) + c];
                cell.flags = crate::media::CELL_FLAG_MEDIA_VERTEX;
                cell.media_height = 0;
            }
        }
        let (w, h, info) = grid_info(&mesh, 0);
        let (wu, hu) = (w as usize, h as usize);
        let encoded = flow_field(&info, (wu, hu), &mesh);
        let vecs = flow_vectors_for(&info, (wu, hu), &mesh);

        assert_eq!(encoded[0], [128, 128]);
        assert_eq!(encoded[(hu - 1) * wu + 14], [128, 128]);
        assert_eq!(vecs[0], [0.0, 0.0]);

        let north_bank = vecs[5 * wu + 14];
        let center = vecs[8 * wu + 14];
        let south_bank = vecs[10 * wu + 14];
        let dot_banks = north_bank[0] * south_bank[0] + north_bank[1] * south_bank[1];
        assert!(
            dot_banks > 0.35,
            "opposing banks must flow the same way: north={north_bank:?}, south={south_bank:?}"
        );
        assert!(
            north_bank[0] < -0.4 && south_bank[0] < -0.4 && center[0] < -0.6,
            "downhill bed slope toward +col (-x) must orient flow toward -x: {north_bank:?} {center:?} {south_bank:?}"
        );

        // Also check a flat vertical (North-South) channel where tangents are purely along Z.
        let mut ns_mesh =
            super::super::synthetic_mesh(
                16,
                28,
                |c, _| {
                    if (5..=10).contains(&c) { -512 } else { 512 }
                },
            );
        for r in 0..28usize {
            for c in 5..=10usize {
                let cell = &mut ns_mesh.cells[r * 16 + c];
                cell.flags = crate::media::CELL_FLAG_MEDIA_VERTEX;
                cell.media_height = 0;
            }
        }
        let (nw, nh, ninfo) = grid_info(&ns_mesh, 0);
        let nvecs = flow_vectors_for(&ninfo, (nw as usize, nh as usize), &ns_mesh);
        let left_bank = nvecs[14 * nw as usize + 6];
        let right_bank = nvecs[14 * nw as usize + 9];
        assert!(
            left_bank[1] * right_bank[1] > 0.35,
            "North-South banks must align coherently: left={left_bank:?}, right={right_bank:?}"
        );
    }

    #[test]
    fn flow_field_parts_around_mid_river_pier_and_passes_under_bridge_span() {
        let (cw, ch) = (32u16, 16u16);
        let make_river = || {
            let mut m = super::super::synthetic_mesh(cw, ch, |_, r| {
                if (4..=11).contains(&r) { -512 } else { 512 }
            });
            for r in 4..=11usize {
                for c in 0..usize::from(cw) {
                    let cell = &mut m.cells[r * usize::from(cw) + c];
                    cell.flags = crate::media::CELL_FLAG_MEDIA_VERTEX;
                    cell.media_height = 0;
                }
            }
            m
        };

        let mut pier_mesh = make_river();
        pier_mesh.cells[8 * usize::from(cw) + 16].model_index = 0;
        let (w, h, pinfo) = grid_info(&pier_mesh, 0);
        let (wu, hu) = (w as usize, h as usize);
        let pencoded = flow_field(&pinfo, (wu, hu), &pier_mesh);
        let pvecs = flow_vectors_for(&pinfo, (wu, hu), &pier_mesh);
        assert_eq!(
            pencoded[8 * wu + 16],
            [128, 128],
            "pier vertex must be zero"
        );
        let above_pier = pvecs[6 * wu + 15];
        let below_pier = pvecs[10 * wu + 15];
        assert!(
            above_pier[0].abs() > 0.3 && below_pier[0].abs() > 0.3,
            "flow must continue past both sides of the pier: {above_pier:?} {below_pier:?}"
        );

        let mut bridge_mesh = make_river();
        for r in 3..=12usize {
            bridge_mesh.cells[r * usize::from(cw) + 16].model_index = 0;
        }
        let (_, _, binfo) = grid_info(&bridge_mesh, 0);
        let bvecs = flow_vectors_for(&binfo, (wu, hu), &bridge_mesh);
        let under_bridge = bvecs[8 * wu + 16];
        assert!(
            under_bridge[0].abs() > 0.5,
            "overhead bridge span must not dam the river: {under_bridge:?}"
        );
    }
}
