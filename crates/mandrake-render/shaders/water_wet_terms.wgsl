fn shore_wetness(in: WaterVertexOutput, depth: f32) -> f32 {
    if (water.wet.y <= 0.0 && water.wet.z <= 0.0) {
        return 0.0;
    }
    let near = min(grid_info(water_grid(in.world_pos)).w / 0.9, 1.0);
    let side = 1.0 - smoothstep(0.0, max(water.wet.w, 1.0e-4), 2.0 * (1.0 - near));
    return (1.0 - smoothstep(0.0, max(water.wet.x, 1.0e-4), -depth)) * in.level.y * side;
}

fn wet_sand_terms_with_sun_and_fog(
    in: WaterVertexOutput,
    n: vec3<f32>,
    wet: f32,
    wlight: WaterLight,
    sun_vis: f32,
    fog: f32,
) -> vec4<f32> {
    let v = normalize(scene.camera_pos.xyz - in.world_pos);
    let h = normalize(wlight.dir + v);
    let up = select(-n, n, n.y >= 0.0);
    let night_scale = select(
        mix(
            vec3<f32>(1.0),
            scene.ambient_tint.rgb * 1.35,
            clamp(scene.ambient_tint.a, 0.0, 1.0),
        ),
        vec3<f32>(1.0),
        wlight.sun_coupled || water.optics.z > 0.5,
    );
    let spec = wlight.color_srgb * night_scale * wlight.specular * water.wet.z * sun_vis
        * pow(clamp(dot(up, h), 0.0, 1.0), max(water.light_color.w, 1.0)) * wet * fog;
    return vec4<f32>(
        water_filmic(srgb_to_linear(max(spec, vec3<f32>(0.0)))),
        1.0 - water.wet.y * wet * fog,
    );
}

fn wet_sand_terms_with_sun(
    in: WaterVertexOutput,
    n: vec3<f32>,
    wet: f32,
    wlight: WaterLight,
    sun_vis: f32,
) -> vec4<f32> {
    var fog = 1.0;
    if (scene.fog.a != 0.0 || scene.fog_height.x != 0.0) {
        fog = height_fog_factor(in.clip_position, in.world_pos);
    }
    return wet_sand_terms_with_sun_and_fog(in, n, wet, wlight, sun_vis, fog);
}

fn wet_sand_terms(in: WaterVertexOutput, n: vec3<f32>, wet: f32) -> vec4<f32> {
    let wlight = active_water_light();
    let sun_vis = water_sun_visibility(in.world_pos);
    return wet_sand_terms_with_sun(in, n, wet, wlight, sun_vis);
}

fn wet_sand_on_with_sun(
    in: WaterVertexOutput,
    n: vec3<f32>,
    lit: vec3<f32>,
    wet: f32,
    wlight: WaterLight,
    sun_vis: f32,
) -> vec3<f32> {
    let terms = wet_sand_terms_with_sun(in, n, wet, wlight, sun_vis);
    return lit * terms.a + terms.rgb;
}
