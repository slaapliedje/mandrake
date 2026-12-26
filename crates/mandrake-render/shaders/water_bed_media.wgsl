@fragment
fn fs_bed_media(in: WaterVertexOutput) -> @location(0) vec4<f32> {
    let normal = terrain_surface_normal(dpdx(in.world_pos), dpdy(in.world_pos));
    let uv_dx = dpdx(in.uv);
    let uv_dy = dpdy(in.uv);
    let affine_uv = in.affine.xy / in.affine.z;
    let affine_dx = dpdx(affine_uv);
    let affine_dy = dpdy(affine_uv);
    if (under_water(in)) {
        return vec4<f32>(0.0);
    }
    let texel = landscape_color_grad(
        in.clip_position,
        in.uv,
        uv_dx,
        uv_dy,
        affine_uv,
        affine_dx,
        affine_dy,
    );
    let c = lit_and_fogged_with_normal(texel, in.clip_position, in.world_pos, normal).rgb;
    return scene_out(vec4<f32>(c, 1.0));
}

@fragment
fn fs_bed_media_detail(in: WaterDetailVertexOutput) -> @location(0) vec4<f32> {
    let base = detail_as_water_vertex(in);
    let normal = terrain_surface_normal(dpdx(in.world_pos), dpdy(in.world_pos));
    let uv_dx = dpdx(in.uv);
    let uv_dy = dpdy(in.uv);
    let affine_uv = in.affine.xy / in.affine.z;
    let affine_dx = dpdx(affine_uv);
    let affine_dy = dpdy(affine_uv);
    let c0_dx = dpdx(in.coord0);
    let c0_dy = dpdy(in.coord0);
    let c1_dx = dpdx(in.coord1);
    let c1_dy = dpdy(in.coord1);
    let c2_dx = dpdx(in.coord2);
    let c2_dy = dpdy(in.coord2);
    if (under_water(base)) {
        return vec4<f32>(0.0);
    }
    let texel = landscape_color_grad(
        in.clip_position,
        in.uv,
        uv_dx,
        uv_dy,
        affine_uv,
        affine_dx,
        affine_dy,
    );
    let factor = water_detail_factor(
        in.coord0,
        in.coord1,
        in.coord2,
        c0_dx,
        c0_dy,
        c1_dx,
        c1_dy,
        c2_dx,
        c2_dy,
        in.layers,
        in.weights,
        uv_dx,
        uv_dy,
        vec2<f32>(0.0),
    );
    let c = lit_and_fogged_with_normal(texel * factor, in.clip_position, in.world_pos, normal).rgb;
    return scene_out(vec4<f32>(c, 1.0));
}
