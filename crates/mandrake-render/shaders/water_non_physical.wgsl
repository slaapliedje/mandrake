fn reflection_keep_depth(depth: f32, n: vec3<f32>, v: vec3<f32>) -> f32 {
    let grazing = pow(1.0 - clamp(dot(n, v), 0.0, 1.0), water.surface.z);
    return mix(water.surface.y, 1.0, grazing) * smoothstep(0.0, max(water.wobble.z, 1.0e-4), depth);
}

@fragment
fn fs_reflection_keep(in: WaterVertexOutput) -> @location(0) vec4<f32> {
    let footprint = water_footprint(in.world_pos);
    if (surface_missing(in)) {
        discard;
    }
    let cr = water_grid(in.world_pos);
    let depth = max(in.level.x - min_depth() - smooth_floor(cr), 0.0);
    let sample = water_sample_with_depth(in.world_pos, cr, depth, footprint);
    let v = normalize(scene.camera_pos.xyz - in.world_pos);
    return vec4<f32>(reflection_keep_depth(depth, sample.normal.xyz, v) * sample.cover);
}

@fragment
fn fs_surface_under(in: WaterVertexOutput) -> @location(0) vec4<f32> {
    let body = lit_and_fogged(water_color_at(in.world_pos), in.clip_position, in.world_pos).rgb;
    let footprint = water_footprint(in.world_pos);
    if (surface_missing(in)) {
        discard;
    }
    let cr = water_grid(in.world_pos);
    let depth = max(in.level.x - min_depth() - smooth_floor(cr), 0.0);
    let sample = water_sample_with_depth(in.world_pos, cr, depth, footprint);
    let v = normalize(scene.camera_pos.xyz - in.world_pos);
    let shore = smoothstep(0.0, max(water.wobble.w, 1.0e-4), depth);
    let alpha = select(water.surface.x, 0.0, water.extinction.w > 0.5) * shore * sample.cover;
    let sheen = surface_sheen(in, sample.normal, v, shore, footprint) * sample.cover;
    return vec4<f32>(water_out(body) * alpha + water_out(sheen), alpha);
}
