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

fn smooth_separable_121(src: &[f32], (w, h): (usize, usize), passes: usize) -> Vec<f32> {
    let n = w * h;
    let mut cur = src.to_vec();
    let mut tmp = vec![0.0f32; n];
    for _ in 0..passes {
        for r in 0..h {
            let row = r * w;
            for c in 0..w {
                let cm = c.saturating_sub(1);
                let cp = (c + 1).min(w - 1);
                tmp[row + c] = 0.25 * cur[row + cm] + 0.5 * cur[row + c] + 0.25 * cur[row + cp];
            }
        }
        for r in 0..h {
            let rm = r.saturating_sub(1) * w;
            let r0 = r * w;
            let rp = (r + 1).min(h - 1) * w;
            for c in 0..w {
                cur[r0 + c] = 0.25 * tmp[rm + c] + 0.5 * tmp[r0 + c] + 0.25 * tmp[rp + c];
            }
        }
    }
    cur
}

fn smooth_separable_box_r3(src: &[f32], (w, h): (usize, usize), passes: usize) -> Vec<f32> {
    const INV7: f32 = 1.0 / 7.0;
    let n = w * h;
    let mut cur = src.to_vec();
    let mut tmp = vec![0.0f32; n];
    let last_c = (w - 1) as isize;
    let last_r = (h - 1) as isize;
    for _ in 0..passes {
        for r in 0..h {
            let row = r * w;
            for c in 0..w {
                let ci = c as isize;
                let mut sum = 0.0f32;
                for dc in -3..=3 {
                    sum += cur[row + (ci + dc).clamp(0, last_c) as usize];
                }
                tmp[row + c] = sum * INV7;
            }
        }
        for r in 0..h {
            let ri = r as isize;
            let r_rows: [usize; 7] =
                std::array::from_fn(|k| ((ri + k as isize - 3).clamp(0, last_r) as usize) * w);
            let row = r * w;
            for c in 0..w {
                let sum = tmp[r_rows[0] + c]
                    + tmp[r_rows[1] + c]
                    + tmp[r_rows[2] + c]
                    + tmp[r_rows[3] + c]
                    + tmp[r_rows[4] + c]
                    + tmp[r_rows[5] + c]
                    + tmp[r_rows[6] + c];
                cur[row + c] = sum * INV7;
            }
        }
    }
    cur
}

pub fn shore_wave_field(
    info: &[[f32; 4]],
    (w, h): (usize, usize),
    meters_per_cell: f32,
) -> Vec<[f32; 3]> {
    let n = w.saturating_mul(h);
    if w < 2 || h < 2 || info.len() < n {
        return vec![[0.0; 3]; n];
    }
    let mpc = if meters_per_cell.is_finite() {
        meters_per_cell.max(0.1)
    } else {
        1.589
    };
    let wet: Vec<bool> = (0..n)
        .map(|i| info[i][2] > 0.5 && info[i][1] > info[i][0])
        .collect();
    let dry: Vec<bool> = wet.iter().map(|&x| !x).collect();
    if !wet.iter().any(|&x| x) || !dry.iter().any(|&x| x) {
        return vec![[0.0; 3]; n];
    }

    let d_wet: Vec<f32> = squared_distance(&dry, (w, h))
        .into_iter()
        .zip(&wet)
        .map(|(d2, &is_wet)| if is_wet { d2.max(0.0).sqrt() } else { 0.0 })
        .collect();
    let d_dry: Vec<f32> = squared_distance(&wet, (w, h))
        .into_iter()
        .zip(&dry)
        .map(|(d2, &is_dry)| if is_dry { d2.max(0.0).sqrt() } else { 0.0 })
        .collect();
    let s_raw: Vec<f32> = (0..n)
        .map(|i| {
            if wet[i] {
                d_wet[i].min(44.0)
            } else {
                -d_dry[i].min(8.0)
            }
        })
        .collect();

    let s_near = smooth_separable_121(&s_raw, (w, h), 3);
    let s_far = smooth_separable_box_r3(&s_raw, (w, h), 3);
    let d_smooth_m: Vec<f32> = (0..n)
        .map(|i| {
            let t_far = smoothstep(1.2, 9.0, d_wet[i]);
            let s_cells = s_near[i] * (1.0 - t_far) + s_far[i] * t_far;
            (s_cells * mpc).clamp(-6.0, 64.0)
        })
        .collect();

    let mut ridge = d_wet.clone();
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
                        if wet[j] && ridge[j] > best {
                            best = ridge[j];
                        }
                    }
                }
                ridge_next[i] = best;
            }
        }
        std::mem::swap(&mut ridge, &mut ridge_next);
    }

    let mut comp_puddle = vec![0.0f32; n];
    let mut comp_channel = vec![0.0f32; n];
    let mut placed = wet.clone();
    let mut seen = vec![false; n];
    let mut stack = Vec::new();
    let mut comp = Vec::new();
    for start in 0..n {
        if !wet[start] || seen[start] {
            continue;
        }
        seen[start] = true;
        stack.clear();
        comp.clear();
        stack.push(start);
        let mut max_d = 0.0f32;
        let mut touches_border = false;
        while let Some(i) = stack.pop() {
            comp.push(i);
            max_d = max_d.max(d_wet[i]);
            let (c, r) = (i % w, i / w);
            if c == 0 || c + 1 == w || r == 0 || r + 1 == h {
                touches_border = true;
            }
            if c > 0 && wet[i - 1] && !seen[i - 1] {
                seen[i - 1] = true;
                stack.push(i - 1);
            }
            if c + 1 < w && wet[i + 1] && !seen[i + 1] {
                seen[i + 1] = true;
                stack.push(i + 1);
            }
            if r > 0 && wet[i - w] && !seen[i - w] {
                seen[i - w] = true;
                stack.push(i - w);
            }
            if r + 1 < h && wet[i + w] && !seen[i + w] {
                seen[i + w] = true;
                stack.push(i + w);
            }
        }
        let max_d_m = max_d * mpc;
        let puddle_scale = if touches_border {
            1.0
        } else {
            smoothstep(1.2, 6.0, max_d_m)
        };
        let span_ratio = (comp.len() as f32) / (max_d * max_d).max(1.0);
        let is_channel = if touches_border && max_d < 13.0 {
            smoothstep(4.5, 9.0, span_ratio)
        } else {
            smoothstep(7.5, 14.0, span_ratio)
        };
        for &i in &comp {
            comp_puddle[i] = puddle_scale;
            comp_channel[i] = is_channel;
        }
    }

    let mut next_placed = placed.clone();
    let mut next_puddle = comp_puddle.clone();
    let mut next_channel = comp_channel.clone();
    for _ in 0..2 {
        next_placed.copy_from_slice(&placed);
        next_puddle.copy_from_slice(&comp_puddle);
        next_channel.copy_from_slice(&comp_channel);
        for r in 0..h {
            let r0 = r.saturating_sub(1);
            let r1 = (r + 1).min(h - 1);
            for c in 0..w {
                let i = r * w + c;
                if placed[i] {
                    continue;
                }
                let c0 = c.saturating_sub(1);
                let c1 = (c + 1).min(w - 1);
                let (mut sum_p, mut sum_ch, mut cnt) = (0.0f32, 0.0f32, 0.0f32);
                for nr in r0..=r1 {
                    let row = nr * w;
                    for nc in c0..=c1 {
                        let j = row + nc;
                        if placed[j] {
                            sum_p += comp_puddle[j];
                            sum_ch += comp_channel[j];
                            cnt += 1.0;
                        }
                    }
                }
                if cnt > 0.0 {
                    next_placed[i] = true;
                    next_puddle[i] = sum_p / cnt;
                    next_channel[i] = sum_ch / cnt;
                }
            }
        }
        std::mem::swap(&mut placed, &mut next_placed);
        std::mem::swap(&mut comp_puddle, &mut next_puddle);
        std::mem::swap(&mut comp_channel, &mut next_channel);
    }

    let mut out = vec![[0.0f32; 3]; n];
    for r in 0..h {
        let rm = r.saturating_sub(1);
        let rp = (r + 1).min(h - 1);
        let dz_span = (rp - rm).max(1) as f32 * mpc;
        for c in 0..w {
            let i = r * w + c;
            let cm = c.saturating_sub(1);
            let cp = (c + 1).min(w - 1);
            let dc_span = (cp - cm).max(1) as f32 * mpc;
            let dd_dc = (d_smooth_m[r * w + cp] - d_smooth_m[r * w + cm]) / dc_span;
            let dd_dr = (d_smooth_m[rp * w + c] - d_smooth_m[rm * w + c]) / dz_span;
            let gx = -dd_dc;
            let gz = dd_dr;
            let grad_len = (gx * gx + gz * gz).sqrt();
            let scale = if grad_len > 1.0 { 1.0 / grad_len } else { 1.0 };
            let onshore = [-gx * scale, -gz * scale];

            let d_pos = d_smooth_m[i].max(0.0);
            let coastal_fade = 1.0 - smoothstep(28.0, 50.0, d_pos);
            let medial_fade = smoothstep(0.05, 0.36, grad_len);
            let river_core = comp_channel[i]
                * (1.0 - smoothstep(9.0, 20.0, ridge[i]))
                * smoothstep(0.75, 3.2, d_wet[i]);
            let river_keep = 1.0 - 0.78 * river_core;
            let dry_fade = smoothstep(-2.5, -0.15, d_smooth_m[i]);
            let env = (comp_puddle[i] * coastal_fade * medial_fade * river_keep * dry_fade)
                .clamp(0.0, 1.0);
            out[i] = [d_smooth_m[i], onshore[0] * env, onshore[1] * env];
        }
    }
    out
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

    #[test]
    fn shore_wave_field_wraps_360_deg_around_island_and_fades_offshore() {
        assert!(shore_wave_field(&[], (0, 0), 1.589).is_empty());
        let all_wet = vec![[-2.0, 0.0, 1.0, 1.0]; 16];
        assert_eq!(
            shore_wave_field(&all_wet, (4, 4), 1.589),
            vec![[0.0; 3]; 16]
        );
        let all_dry = vec![[2.0, 2.0, 0.0, 0.0]; 16];
        assert_eq!(
            shore_wave_field(&all_dry, (4, 4), 1.589),
            vec![[0.0; 3]; 16]
        );

        let (w, h) = (96usize, 96usize);
        let (cx, cy) = (48.0f32, 48.0f32);
        let island_r = 6.0f32;
        let info: Vec<[f32; 4]> = (0..w * h)
            .map(|i| {
                let (c, r) = ((i % w) as f32, (i / w) as f32);
                if (c - cx).hypot(r - cy) <= island_r {
                    [1.5, 1.5, 0.0, 0.0]
                } else {
                    [-2.0, 0.0, 1.0, 1.0]
                }
            })
            .collect();
        let field = shore_wave_field(&info, (w, h), 1.589);

        let ring_r = 11.0f32;
        for step in 0..16 {
            let ang = (step as f32) * std::f32::consts::TAU / 16.0;
            let c = (cx + ring_r * ang.cos()).round() as usize;
            let r = (cy + ring_r * ang.sin()).round() as usize;
            let v = field[r * w + c];
            assert!(v[0] > 4.0 && v[0] < 14.0, "step {step}: d_smooth={}", v[0]);
            let expected_render_to_island = [ang.cos(), -ang.sin()];
            let mag = v[1].hypot(v[2]);
            assert!(
                mag > 0.65,
                "step {step} at ({c},{r}) must have strong onshore vector, got {v:?} (mag={mag})"
            );
            let dot =
                (v[1] * expected_render_to_island[0] + v[2] * expected_render_to_island[1]) / mag;
            assert!(
                dot > 0.94,
                "step {step} at ({c},{r}) onshore vector {:?} must point radially at island {:?} (dot={dot})",
                &v[1..3],
                expected_render_to_island
            );
        }

        let far_corner = field[2 * w + 2];
        assert!(
            far_corner[0] > 50.0,
            "far offshore d_smooth={}",
            far_corner[0]
        );
        assert!(
            far_corner[1].hypot(far_corner[2]) < 1.0e-4,
            "beyond 50 m offshore shore_vec must fade to zero: {far_corner:?}"
        );

        let dry_interior = field[48 * w + 48];
        assert!(dry_interior[0] < -2.5);
        assert_eq!([dry_interior[1], dry_interior[2]], [0.0, 0.0]);
    }

    #[test]
    fn shore_wave_field_tapers_lake_medial_center_and_suppresses_river_core_vs_pond() {
        let (w, h) = (49usize, 49usize);
        let pond_info: Vec<[f32; 4]> = (0..w * h)
            .map(|i| {
                let (c, r) = ((i % w) as f32 - 24.0, (i / w) as f32 - 24.0);
                if (c / 13.0).powi(2) + (r / 10.0).powi(2) <= 1.0 {
                    [-1.5, 0.0, 1.0, 1.0]
                } else {
                    [1.0, 1.0, 0.0, 0.0]
                }
            })
            .collect();
        let pond = shore_wave_field(&pond_info, (w, h), 1.589);
        let pond_shore = pond[17 * w + 24];
        let pond_center = pond[24 * w + 24];
        assert!(
            pond_shore[2] < -0.65,
            "north shore of enclosed pond must propagate toward north (-z): {pond_shore:?}"
        );
        assert!(
            pond_center[1].hypot(pond_center[2]) < 0.08,
            "enclosed pond medial center must taper smoothly near zero: {pond_center:?}"
        );

        let (rw, rh) = (56usize, 25usize);
        let river_info: Vec<[f32; 4]> = (0..rw * rh)
            .map(|i| {
                let r = i / rw;
                if (8..=16).contains(&r) {
                    [-1.2, 0.0, 1.0, 1.0]
                } else {
                    [1.0, 1.0, 0.0, 0.0]
                }
            })
            .collect();
        let river = shore_wave_field(&river_info, (rw, rh), 1.589);
        let river_mid_side = river[10 * rw + 28];
        let pond_same_d = pond[16 * w + 24];
        assert!(
            river_mid_side[1].hypot(river_mid_side[2])
                < pond_same_d[1].hypot(pond_same_d[2]) * 0.55,
            "elongated river core must suppress cross-channel swells vs enclosed pond: river={river_mid_side:?}, pond={pond_same_d:?}"
        );
        let river_center = river[12 * rw + 28];
        assert!(
            river_center[1].hypot(river_center[2]) < 0.05,
            "river centerline must have near-zero cross-channel vector: {river_center:?}"
        );
    }
}
