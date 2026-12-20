struct FireUniforms {
    params: vec4<f32>,
    tuning: vec4<f32>,
};

@group(1) @binding(0)
var<uniform> fire_u: FireUniforms;

@group(1) @binding(1)
var t_scene_depth: texture_depth_2d;

struct DistortInput {
    @location(0) pos_radius: vec4<f32>,
    @location(1) params: vec4<f32>,
};

struct DistortOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) params: vec4<f32>,
    @location(2) world_pos: vec3<f32>,
};

fn distort_linear_depth(z_ndc: f32) -> f32 {
    return fire_u.params.z / max(fire_u.params.y - z_ndc, 1.0e-5);
}

fn distort_fbm(p: vec2<f32>) -> f32 {
    let a = fog_value_noise(p);
    let b = fog_value_noise(p * 2.11 + vec2<f32>(11.3, 5.7));
    return a * 0.62 + b * 0.38;
}

@vertex
fn vs_distort(
    @builtin(vertex_index) vertex_idx: u32,
    inst: DistortInput,
) -> DistortOut {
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
    var world: vec3<f32>;
    var local: vec2<f32>;
    var out_params = inst.params;
    if (inst.params.w > 0.0) {
        let fwd = normalize(vec3<f32>(vp[0][3], vp[1][3], vp[2][3]));
        let up = cross(right, fwd);
        let radius = inst.pos_radius.w;
        world = inst.pos_radius.xyz
            + right * (corner.x * radius)
            + up * (corner.y * radius);
        local = corner;
        out_params.x = radius;
    } else {
        let half_w = inst.pos_radius.w;
        let h = inst.params.x;
        let y01 = corner.y * 0.5 + 0.5;
        world = inst.pos_radius.xyz + right * (corner.x * half_w) + vec3<f32>(0.0, y01 * h, 0.0);
        local = vec2<f32>(corner.x, y01);
    }

    var out: DistortOut;
    out.clip_position = vp * vec4<f32>(world, 1.0);
    out.local = local;
    out.params = out_params;
    out.world_pos = world;
    return out;
}

@fragment
fn fs_distort(in: DistortOut) -> @location(0) vec4<f32> {
    let depth_dims = vec2<i32>(textureDimensions(t_scene_depth));
    let px = clamp(
        vec2<i32>(in.clip_position.xy * 2.0),
        vec2<i32>(0),
        depth_dims - vec2<i32>(1),
    );
    let scene_z = textureLoad(t_scene_depth, px, 0);

    var fog_f = 1.0;
    if (scene.fog.a != 0.0 || scene.fog_height.x != 0.0) {
        fog_f = height_fog_factor(in.clip_position, in.world_pos);
    }

    if (in.params.w > 0.0) {
        let r = length(in.local);
        if (r >= 1.0 || r < 1.0e-4) {
            discard;
        }
        var soft = 1.0;
        if (scene_z < 0.99999) {
            let scene_d = distort_linear_depth(scene_z);
            let frag_d = distort_linear_depth(in.clip_position.z);
            let depth_bias = max(in.params.x, 0.5);
            let depth_diff = scene_d - (frag_d - depth_bias);
            if (depth_diff <= 0.0) {
                discard;
            }
            soft = smoothstep(0.0, 0.85, depth_diff);
        }
        let p = clamp(in.params.w, 0.0, 1.0);
        let ring_width = 0.14;
        let dist = (r - p) / ring_width;
        let ring_env = exp(-dist * dist)
            * smoothstep(0.0, 0.12, r)
            * (1.0 - smoothstep(0.82, 1.0, r));
        let env = ring_env * (1.0 - p) * soft * fog_f;
        if (env < 0.004) {
            discard;
        }
        let dir = in.local / r;
        let uv_dir = vec2<f32>(dir.x, -dir.y);
        let offset_px = uv_dir * in.params.y * env;
        return vec4<f32>(offset_px, 0.0, 0.0);
    }

    var soft = 1.0;
    if (scene_z < 0.99999) {
        let scene_d = distort_linear_depth(scene_z);
        let frag_d = distort_linear_depth(in.clip_position.z);
        let depth_diff = scene_d - (frag_d - 0.12);
        if (depth_diff <= 0.0) {
            discard;
        }
        soft = smoothstep(0.0, 0.55, depth_diff);
    }

    let env_x = 1.0 - smoothstep(0.12, 1.0, abs(in.local.x));
    let env_y = smoothstep(0.0, 0.20, in.local.y) * (1.0 - smoothstep(0.55, 1.0, in.local.y));
    let env = env_x * env_y * soft * fog_f;
    if (env < 0.004) {
        discard;
    }

    let time = fire_u.params.x;
    let seed = in.params.z;
    let p = vec2<f32>(in.local.x * 2.8 + seed, in.local.y * 3.6 - time * 4.0);
    let nx = distort_fbm(p) - 0.5;
    let ny = distort_fbm(p * 1.35 + vec2<f32>(17.3, -time * 1.8)) - 0.5;
    let offset_px = vec2<f32>(nx * 2.2, ny * 1.35) * in.params.y * env;
    return vec4<f32>(offset_px, 0.0, 0.0);
}
