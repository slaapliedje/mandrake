@group(3) @binding(11)
var t_smooth_floor: texture_2d<f32>;

@group(3) @binding(12)
var s_clamp_linear: sampler;

fn low_smooth_floor(cr_in: vec2<f32>) -> f32 {
    let dims = vec2<f32>(textureDimensions(t_smooth_floor));
    let uv = (clamp(cr_in * 4.0, vec2<f32>(0.0), dims - vec2<f32>(1.0)) + vec2<f32>(0.5)) / dims;
    return textureSampleLevel(t_smooth_floor, s_clamp_linear, uv, 0.0).x;
}

fn low_wave_scale(depth: f32) -> f32 {
    return select(clamp(depth / water.grid.w, 0.0, 1.0), 1.0, water.grid.w <= 0.0);
}

fn low_cell_max_floor(cr: vec2<f32>) -> f32 {
    let last = vec2<i32>(textureDimensions(t_floor)) - vec2<i32>(1);
    let i = vec2<i32>(floor(clamp(cr, vec2<f32>(0.0), vec2<f32>(last))));
    let h00 = textureLoad(t_floor, clamp(i, vec2<i32>(0), last), 0).x;
    let h10 = textureLoad(t_floor, clamp(i + vec2<i32>(1, 0), vec2<i32>(0), last), 0).x;
    let h01 = textureLoad(t_floor, clamp(i + vec2<i32>(0, 1), vec2<i32>(0), last), 0).x;
    let h11 = textureLoad(t_floor, clamp(i + vec2<i32>(1, 1), vec2<i32>(0), last), 0).x;
    return max(max(h00, h10), max(h01, h11));
}

@vertex
fn vs_low_surface(in: VertexInput) -> WaterVertexOutput {
    let cr = round(in.uv * (vec2<f32>(textureDimensions(t_floor)) - vec2<f32>(1.0)) * 24.0) / 24.0;
    let info = grid_info(cr);
    let cell = 1.0 / water.grid.z;
    var p = vec3<f32>(water.grid.x - cr.x * cell, info.y, cr.y * cell - water.grid.y);
    if (info.z > 0.999) {
        let floor_h = low_smooth_floor(cr);
        let depth = max(info.y - water.reflection_extra.w - floor_h, 0.0);
        if (depth > 0.0) {
            let safe_clearance = max(info.y - max(max(info.x, floor_h), low_cell_max_floor(cr)), 0.0);
            let turns = (water.phase.x + cr.x * water.phase.y + cr.y * water.phase.z) / 65536.0;
            let dy = water.wobble.x * sin(WATER_TAU * fract(turns)) * water.falloff.z * low_wave_scale(depth) * smoothstep(0.0, 0.08, depth);
            let max_drop = 0.65 * max(safe_clearance - 0.30, 0.0) + 0.12 * min(safe_clearance, 0.30);
            p.y += max(dy, -max_drop);
        }
    }
    return water_vertex(p, in.uv, info);
}
