fn cell_max_floor(cr: vec2<f32>) -> f32 {
    let dims = vec2<i32>(textureDimensions(t_floor));
    let last = dims - vec2<i32>(1);
    let c = clamp(cr, vec2<f32>(0.0), vec2<f32>(last));
    let i = vec2<i32>(floor(c));
    let h00 = textureLoad(t_floor, clamp(i, vec2<i32>(0), last), 0).x;
    let h10 = textureLoad(t_floor, clamp(i + vec2<i32>(1, 0), vec2<i32>(0), last), 0).x;
    let h01 = textureLoad(t_floor, clamp(i + vec2<i32>(0, 1), vec2<i32>(0), last), 0).x;
    let h11 = textureLoad(t_floor, clamp(i + vec2<i32>(1, 1), vec2<i32>(0), last), 0).x;
    return max(max(h00, h10), max(h01, h11));
}

fn surface_grid(uv: vec2<f32>) -> vec2<f32> {
    let dims = vec2<f32>(textureDimensions(t_floor)) - vec2<f32>(1.0);
    return round(uv * dims * 24.0) / 24.0;
}

@vertex
fn vs_surface(in: VertexInput) -> WaterVertexOutput {
    let cr = surface_grid(in.uv);
    let info = grid_info(cr);
    let cell = 1.0 / water.grid.z;
    var p = vec3<f32>(water.grid.x - cr.x * cell, info.y, cr.y * cell - water.grid.y);
    if (info.z > 0.999) {
        let floor_h = smooth_floor(cr);
        let depth = max(info.y - min_depth() - floor_h, 0.0);
        if (depth > 0.0) {
            let safe_clearance = max(info.y - max(max(info.x, floor_h), cell_max_floor(cr)), 0.0);
            let w_scale = wave_scale(depth);
            let shore_taper = smoothstep(0.0, 0.08, depth);
            let turns = (water.phase.x + cr.x * water.phase.y + cr.y * water.phase.z) / 65536.0;
            var dy = 0.0;
            var dxz = vec2<f32>(0.0);
            if (water.fft.x > 0.5) {
                var fetch_r = 1.0;
                if (water.fetch.x >= 0.5) {
                    fetch_r = fetch_sample(cr).x;
                }
                let k_p = fetch_peak_from_r(fetch_r);
                let local = gust_at(p);
                let ds = cell * max(water.fft.w, 0.25);
                var fft_h = 0.0;
                var fft_d = vec2<f32>(0.0);
                for (var c = 0; c < 3; c++) {
                    let cascade = water.cascades[c];
                    let pw = peak_weight(cascade.z, k_p);
                    if (pw > 0.02) {
                        let lod = clamp(log2(max(ds * cascade.x * 128.0, 1.0)), 0.0, 7.0);
                        let shoal = sqrt(tanh(cascade.y * max(depth, 1.0e-4)));
                        let keep = shoal * pw * local;
                        let uv = p.xz * cascade.x;
                        let wt = textureSampleLevel(t_waves, s_waves, uv, c, lod);
                        let ct = textureSampleLevel(t_waves, s_waves, uv, c + 3, lod);
                        fft_h += wt.w * keep;
                        fft_d += ct.xy * keep;
                    }
                }
                let inv_per_cell = 1.0 / max(water.fetch.z, 1.0e-4);
                dy += fft_h * inv_per_cell * shore_taper;
                let horiz_fade = shore_taper * smoothstep(0.0, 0.25, depth) * clamp(info.w, 0.0, 1.0);
                dxz += fft_d * (water.fft.z * inv_per_cell * horiz_fade);
                let swell = eval_gerstner_swell(p.xz, depth, fetch_r);
                let swell_vert_fade = smoothstep(0.35, 1.05, safe_clearance);
                let swell_horiz_fade = horiz_fade * smoothstep(0.30, 0.90, safe_clearance);
                dy += swell.disp_m.y * (inv_per_cell * swell_vert_fade);
                dxz += swell.disp_m.xz * (inv_per_cell * swell_horiz_fade);
                dy += water.wobble.x * sin(WATER_TAU * fract(turns)) * water.falloff.z * 0.2 * w_scale * shore_taper;
            } else {
                dy += water.wobble.x * sin(WATER_TAU * fract(turns)) * water.falloff.z * w_scale * shore_taper;
            }
            if (water.ripple.x > 0.5) {
                let r_dims = vec2<f32>(textureDimensions(t_ripple));
                let r_uv = (cr - water.ripple.yz) * water.ripple.w / r_dims;
                if (all(r_uv > vec2<f32>(0.0)) && all(r_uv < vec2<f32>(1.0))) {
                    dy += textureSampleLevel(t_ripple, s_clamp_linear, r_uv, 0.0).r * shore_taper;
                }
            }
            let max_drop = 0.65 * max(safe_clearance - 0.30, 0.0) + 0.12 * min(safe_clearance, 0.30);
            dy = max(dy, -max_drop);
            p = vec3<f32>(p.x + dxz.x, p.y + dy, p.z + dxz.y);
        }
    }
    return water_vertex(p, in.uv, info);
}
