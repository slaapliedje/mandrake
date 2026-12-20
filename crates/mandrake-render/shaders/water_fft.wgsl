struct FftUniforms {
    time: vec4<f32>,
    tiles: vec4<f32>,
    stage: vec4<u32>,
};

@group(0) @binding(0)
var<uniform> fft_u: FftUniforms;

@group(0) @binding(1)
var t_spectrum: texture_2d<f32>;

@group(0) @binding(2)
var t_in_a: texture_2d<f32>;

@group(0) @binding(3)
var t_in_b: texture_2d<f32>;

struct FftOut {
    @location(0) a: vec4<f32>,
    @location(1) b: vec4<f32>,
};

const WATER_FFT_TAU: f32 = 6.28318530718;

@vertex
fn vs_fft(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

fn cmul(a: vec2<f32>, b: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(a.x * b.x - a.y * b.y, a.x * b.y + a.y * b.x);
}

fn cascade_tile(c: i32) -> f32 {
    return select(select(fft_u.tiles.x, fft_u.tiles.y, c == 1), fft_u.tiles.z, c >= 2);
}

@fragment
fn fs_fft_init(@builtin(position) frag: vec4<f32>) -> FftOut {
    let px = vec2<i32>(floor(frag.xy));
    let c = clamp(px.x / 128, 0, 2);
    let base_x = c * 128;
    let i = px.x - base_x;
    let j = clamp(px.y, 0, 127);
    let mi = (128 - i) & 127;
    let mj = (128 - j) & 127;

    let pos_s = textureLoad(t_spectrum, vec2<i32>(base_x + i, j), 0);
    let neg_s = textureLoad(t_spectrum, vec2<i32>(base_x + mi, mj), 0);
    if (pos_s.z == 0.0 && neg_s.z == 0.0) {
        return FftOut(vec4<f32>(0.0), vec4<f32>(0.0));
    }

    let turns = fract(pos_s.w * fft_u.time.x) + pos_s.w * fft_u.time.y;
    let phase = WATER_FFT_TAU * fract(turns);
    let cs = cos(phase);
    let sn = sin(phase);
    let e_pos = vec2<f32>(cs, sn);
    let e_neg = vec2<f32>(cs, -sn);
    let a = pos_s.xy * pos_s.z;
    let b_conj = vec2<f32>(neg_s.x, -neg_s.y) * neg_s.z;
    let h = cmul(a, e_pos) + cmul(b_conj, e_neg);

    let nx = f32(select(i, i - 128, i >= 64));
    let nz = f32(select(j, j - 128, j >= 64));
    let dk = WATER_FFT_TAU / max(cascade_tile(c), 1.0e-4);
    let kx = nx * dk;
    let kz = nz * dk;
    let k_len = sqrt(kx * kx + kz * kz);
    let z0 = vec2<f32>(-kx * h.y - kz * h.x, kx * h.x - kz * h.y);
    let inv_k = select(0.0, 1.0 / k_len, k_len > 1.0e-6);
    let z1 = z0 * inv_k;
    return FftOut(vec4<f32>(z0, z1), vec4<f32>(h, 0.0, 0.0));
}

@fragment
fn fs_fft_butterfly(@builtin(position) frag: vec4<f32>) -> FftOut {
    let px = vec2<i32>(floor(frag.xy));
    let axis = fft_u.stage.x;
    let stage = fft_u.stage.y;
    let c = clamp(px.x / 128, 0, 2);
    let base_x = c * 128;
    let lx = u32(clamp(px.x - base_x, 0, 127));
    let ly = u32(clamp(px.y, 0, 127));
    let idx = select(lx, ly, axis != 0u);

    let half_m = 1u << stage;
    let m = half_m << 1u;
    let q = idx / m;
    let r = idx & (m - 1u);
    let k = r & (half_m - 1u);
    let i0 = q * half_m + k;
    let i1 = i0 + 64u;

    let p0 = select(
        vec2<i32>(base_x + i32(i0), i32(ly)),
        vec2<i32>(px.x, i32(i0)),
        axis != 0u,
    );
    let p1 = select(
        vec2<i32>(base_x + i32(i1), i32(ly)),
        vec2<i32>(px.x, i32(i1)),
        axis != 0u,
    );

    let a0 = textureLoad(t_in_a, p0, 0);
    let a1 = textureLoad(t_in_a, p1, 0);
    let b0 = textureLoad(t_in_b, p0, 0).xy;
    let b1 = textureLoad(t_in_b, p1, 0).xy;

    let angle = WATER_FFT_TAU * f32(k) / f32(m);
    let w = vec2<f32>(cos(angle), sin(angle));
    let wb_z0 = cmul(a1.xy, w);
    let wb_z1 = cmul(a1.zw, w);
    let wb_z2 = cmul(b1, w);

    let sign = select(1.0, -1.0, r >= half_m);
    let out_z0 = a0.xy + wb_z0 * sign;
    let out_z1 = a0.zw + wb_z1 * sign;
    let out_z2 = b0 + wb_z2 * sign;
    return FftOut(vec4<f32>(out_z0, out_z1), vec4<f32>(out_z2, 0.0, 0.0));
}

@fragment
fn fs_fft_pack(@builtin(position) frag: vec4<f32>) -> FftOut {
    let px = vec2<i32>(floor(frag.xy));
    let c = clamp(px.x / 128, 0, 2);
    let base_x = c * 128;
    let i = clamp(px.x - base_x, 0, 127);
    let j = clamp(px.y, 0, 127);

    let a = textureLoad(t_in_a, vec2<i32>(base_x + i, j), 0);
    let b = textureLoad(t_in_b, vec2<i32>(base_x + i, j), 0);

    let ip = (i + 1) & 127;
    let im = (i + 127) & 127;
    let jp = (j + 1) & 127;
    let jm = (j + 127) & 127;
    let n_xp = textureLoad(t_in_a, vec2<i32>(base_x + ip, j), 0);
    let n_xm = textureLoad(t_in_a, vec2<i32>(base_x + im, j), 0);
    let n_zp = textureLoad(t_in_a, vec2<i32>(base_x + i, jp), 0);
    let n_zm = textureLoad(t_in_a, vec2<i32>(base_x + i, jm), 0);

    let inv_2dx = 64.0 / max(cascade_tile(c), 1.0e-4);
    let ddx_dx = (n_xp.z - n_xm.z) * inv_2dx;
    let ddz_dx = (n_xp.w - n_xm.w) * inv_2dx;
    let ddx_dz = (n_zp.z - n_zm.z) * inv_2dx;
    let ddz_dz = (n_zp.w - n_zm.w) * inv_2dx;

    let lam = fft_u.time.z;
    let jxx = 1.0 + lam * ddx_dx;
    let jzz = 1.0 + lam * ddz_dz;
    let jxz = lam * ddx_dz;
    let jzx = lam * ddz_dx;
    let jacobian = jxx * jzz - jxz * jzx;
    let slope_div = ((n_xp.x - n_xm.x) + (n_zp.y - n_zm.y)) * inv_2dx;

    let sx = a.x;
    let sz = a.y;
    let out_waves = vec4<f32>(sx, sz, sx * sx + sz * sz, b.x);
    let out_choppy = vec4<f32>(a.z, a.w, jacobian, slope_div);
    return FftOut(out_waves, out_choppy);
}

@fragment
fn fs_fft_downsample(@builtin(position) frag: vec4<f32>) -> FftOut {
    let base = vec2<i32>(floor(frag.xy)) * 2;
    let a00 = textureLoad(t_in_a, base, 0);
    let a10 = textureLoad(t_in_a, base + vec2<i32>(1, 0), 0);
    let a01 = textureLoad(t_in_a, base + vec2<i32>(0, 1), 0);
    let a11 = textureLoad(t_in_a, base + vec2<i32>(1, 1), 0);

    let b00 = textureLoad(t_in_b, base, 0);
    let b10 = textureLoad(t_in_b, base + vec2<i32>(1, 0), 0);
    let b01 = textureLoad(t_in_b, base + vec2<i32>(0, 1), 0);
    let b11 = textureLoad(t_in_b, base + vec2<i32>(1, 1), 0);

    return FftOut(
        (a00 + a10 + a01 + a11) * 0.25,
        (b00 + b10 + b01 + b11) * 0.25,
    );
}
