struct FireUniforms {
    params: vec4<f32>,
    tuning: vec4<f32>,
};

@group(1) @binding(0)
var<uniform> fire_u: FireUniforms;

@group(1) @binding(1)
var t_scene_depth: texture_depth_2d;

struct EmberInput {
    @location(0) pos_size: vec4<f32>,
    @location(1) color_alpha: vec4<f32>,
    @location(2) velocity: vec4<f32>,
};

struct EmberOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) color_alpha: vec4<f32>,
    @location(2) world_pos: vec3<f32>,
};

fn ember_linear_depth(z_ndc: f32) -> f32 {
    return fire_u.params.z / max(fire_u.params.y - z_ndc, 1.0e-5);
}

@vertex
fn vs_ember(
    @builtin(vertex_index) vertex_idx: u32,
    inst: EmberInput,
) -> EmberOut {
    var corner = vec2<f32>(0.0, 0.0);
    switch vertex_idx {
        case 0u: { corner = vec2<f32>(-1.0, -1.0); }
        case 1u: { corner = vec2<f32>( 1.0, -1.0); }
        case 2u: { corner = vec2<f32>( 1.0,  1.0); }
        case 3u: { corner = vec2<f32>(-1.0, -1.0); }
        case 4u: { corner = vec2<f32>( 1.0,  1.0); }
        case 5u: { corner = vec2<f32>(-1.0,  1.0); }
        default: { corner = vec2<f32>(0.0, 0.0); }
    }
    let vp = scene.view_proj;
    let right = normalize(vec3<f32>(vp[0][0], vp[1][0], vp[2][0]));
    let fwd = normalize(vec3<f32>(vp[0][3], vp[1][3], vp[2][3]));
    let up = cross(right, fwd);
    let r = inst.pos_size.w;

    let vel = inst.velocity.xyz;
    let vx = dot(vel, right);
    let vy = dot(vel, up);
    let speed_2d = length(vec2<f32>(vx, vy));
    var axis_long = up;
    var axis_wide = right;
    var stretch = 1.55;
    if (speed_2d > 0.05) {
        let dir2 = vec2<f32>(vx, vy) / speed_2d;
        axis_long = right * dir2.x + up * dir2.y;
        axis_wide = right * dir2.y - up * dir2.x;
        stretch = clamp(1.35 + speed_2d * inst.velocity.w, 1.35, 5.2);
    }

    let world = inst.pos_size.xyz
        + axis_wide * (corner.x * r)
        + axis_long * (corner.y * r * stretch);

    var out: EmberOut;
    out.clip_position = vp * vec4<f32>(world, 1.0);
    out.local = corner;
    out.color_alpha = inst.color_alpha;
    out.world_pos = world;
    return out;
}

@fragment
fn fs_ember(in: EmberOut) -> @location(0) vec4<f32> {
    let d2 = in.local.x * in.local.x * 1.45 + in.local.y * in.local.y;
    if (d2 >= 1.0) {
        discard;
    }

    let depth_dims = vec2<i32>(textureDimensions(t_scene_depth));
    let px = clamp(vec2<i32>(in.clip_position.xy), vec2<i32>(0), depth_dims - vec2<i32>(1));
    let scene_z = textureLoad(t_scene_depth, px, 0);
    var soft = 1.0;
    if (scene_z < 0.99999) {
        let depth_diff = ember_linear_depth(scene_z) - ember_linear_depth(in.clip_position.z);
        if (depth_diff <= 0.0) {
            discard;
        }
        soft = smoothstep(0.0, 0.25, depth_diff);
    }

    let falloff = pow(1.0 - d2, 1.65);
    let hot_core = pow(1.0 - d2, 4.5);
    var fog_f = 1.0;
    if (scene.fog.a != 0.0 || scene.fog_height.x != 0.0) {
        fog_f = height_fog_factor(in.clip_position, in.world_pos);
    }
    let a = clamp(falloff * in.color_alpha.a * soft * fog_f, 0.0, 1.0);
    if (a < 0.005) {
        discard;
    }
    let core_tint = mix(in.color_alpha.rgb, vec3<f32>(1.0), 0.58);
    let col = in.color_alpha.rgb + core_tint * (hot_core * 0.85);
    return vec4<f32>(col * a, 0.0);
}
