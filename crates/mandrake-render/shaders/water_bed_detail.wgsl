fn detail_as_water_vertex(in: WaterDetailVertexOutput) -> WaterVertexOutput {
    var out: WaterVertexOutput;
    out.clip_position = in.clip_position;
    out.uv = in.uv;
    out.affine = in.affine;
    out.world_pos = in.world_pos;
    out.level = in.level;
    return out;
}

fn uv_to_screen_shift(shift: vec2<f32>, uv_dx: vec2<f32>, uv_dy: vec2<f32>) -> vec2<f32> {
    if (any(shift != vec2<f32>(0.0))) {
        let det = uv_dx.x * uv_dy.y - uv_dy.x * uv_dx.y;
        if (abs(det) > 1.0e-10) {
            return vec2<f32>(
                (shift.x * uv_dy.y - uv_dy.x * shift.y) / det,
                (uv_dx.x * shift.y - shift.x * uv_dx.y) / det,
            );
        }
    }
    return vec2<f32>(0.0);
}

fn water_detail_factor(
    coord0: vec2<f32>,
    coord1: vec2<f32>,
    coord2: vec2<f32>,
    c0_dx: vec2<f32>,
    c0_dy: vec2<f32>,
    c1_dx: vec2<f32>,
    c1_dy: vec2<f32>,
    c2_dx: vec2<f32>,
    c2_dy: vec2<f32>,
    layers: u32,
    weights: vec3<f32>,
    uv_dx: vec2<f32>,
    uv_dy: vec2<f32>,
    shift: vec2<f32>,
) -> vec3<f32> {
    let screen_shift = uv_to_screen_shift(shift, uv_dx, uv_dy);
    var factor = vec3<f32>(1.0);
    if (weights.x > 0.0) {
        let c0 = coord0 + c0_dx * screen_shift.x + c0_dy * screen_shift.y;
        factor += detail_term(c0, c0_dx, c0_dy, layers & 0xffu) * weights.x;
    }
    if (weights.y > 0.0) {
        let c1 = coord1 + c1_dx * screen_shift.x + c1_dy * screen_shift.y;
        factor += detail_term(c1, c1_dx, c1_dy, (layers >> 8u) & 0xffu) * weights.y;
    }
    if (weights.z > 0.0) {
        let c2 = coord2 + c2_dx * screen_shift.x + c2_dy * screen_shift.y;
        factor += detail_term(c2, c2_dx, c2_dy, (layers >> 16u) & 0xffu) * weights.z;
    }
    return factor;
}
