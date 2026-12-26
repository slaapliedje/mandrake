fn decode_flow_dir(ba: vec2<f32>) -> vec2<f32> {
    let raw = (ba * 255.0 - vec2<f32>(128.0)) / 127.0;
    let d = clamp(raw, vec2<f32>(-1.0), vec2<f32>(1.0));
    return select(d, vec2<f32>(0.0), dot(d, d) < 1.0e-4);
}

fn fetch_peak(cr: vec2<f32>) -> f32 {
    if (water.fetch.x < 0.5 || water.fft.x < 0.5) {
        return water.spectrum.x;
    }
    return fetch_peak_from_r(fetch_sample(cr).x);
}

fn coverage_from_g(g: f32) -> f32 {
    return smoothstep(1.0, 2.5, g * 16.0 - 8.0);
}

fn coverage_at(cr: vec2<f32>) -> f32 {
    return coverage_from_g(fetch_sample(cr).y);
}

fn water_footprint(world: vec3<f32>) -> f32 {
    return max(length(dpdx(world)), length(dpdy(world)));
}

fn ripple_slope(cr: vec2<f32>) -> vec2<f32> {
    if (water.ripple.x < 0.5) {
        return vec2<f32>(0.0);
    }
    let dims = vec2<f32>(textureDimensions(t_ripple));
    let uv = (cr - water.ripple.yz) * water.ripple.w / dims;
    if (any(uv <= vec2<f32>(0.0)) || any(uv >= vec2<f32>(1.0))) {
        return vec2<f32>(0.0);
    }
    let e = vec2<f32>(1.0) / dims;
    let hx = textureSampleLevel(t_ripple, s_clamp_linear, uv + vec2<f32>(e.x, 0.0), 0.0).r
        - textureSampleLevel(t_ripple, s_clamp_linear, uv - vec2<f32>(e.x, 0.0), 0.0).r;
    let hy = textureSampleLevel(t_ripple, s_clamp_linear, uv + vec2<f32>(0.0, e.y), 0.0).r
        - textureSampleLevel(t_ripple, s_clamp_linear, uv - vec2<f32>(0.0, e.y), 0.0).r;
    return vec2<f32>(hx, hy) * (0.5 * water.ripple.w);
}
