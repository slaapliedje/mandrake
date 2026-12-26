struct SunShadowUniforms {
    light_view_proj: mat4x4<f32>,
    sun_dir_intensity: vec4<f32>,
    sun_color_shadow: vec4<f32>,
    shadow_params: vec4<f32>,
    pcf_params: vec4<f32>,
};

@group(0) @binding(4)
var<uniform> sun_shadow: SunShadowUniforms;
