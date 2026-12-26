@fragment
fn fs_bed_dry(in: WaterVertexOutput) -> @location(0) vec4<f32> {
    if (!under_water(in)) {
        discard;
    }
    return vec4<f32>(0.0);
}

@fragment
fn fs_depth_only(in: WaterVertexOutput) -> @location(0) vec4<f32> {
    if (surface_missing(in)) {
        discard;
    }
    return vec4<f32>(0.0);
}
