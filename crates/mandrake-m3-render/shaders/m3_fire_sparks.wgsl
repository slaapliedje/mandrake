struct FireFrameUniforms {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    camera_pos_time: vec4<f32>,
    viewport_near_far: vec4<f32>,
    sun_dir_strength: vec4<f32>,
    sun_color_ambient: vec4<f32>,
    wind_vel_pad: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> frame: FireFrameUniforms;

@group(1) @binding(0)
var t_depth: texture_depth_2d;

struct SparkInput {
    @location(0) pos_size: vec4<f32>,
    @location(1) vel_temp: vec4<f32>,
    @location(2) alpha_stretch: vec4<f32>,
};

struct SparkOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) local_uv: vec2<f32>,
    @location(1) world_pos: vec3<f32>,
    @location(2) @interpolate(flat) temp_alpha_seed: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32, inst: SparkInput) -> SparkOutput {
    var out: SparkOutput;
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(1.0, -1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, 1.0),
    );
    let corner = corners[vid % 6u];
    let pos = inst.pos_size.xyz;
    let base_size = inst.pos_size.w;
    let vel = inst.vel_temp.xyz;
    let temp = inst.vel_temp.w;
    let alpha = inst.alpha_stretch.x;
    let stretch = inst.alpha_stretch.y;
    let seed = inst.alpha_stretch.z;
    let spark_kind = inst.alpha_stretch.w;

    let to_cam = frame.camera_pos_time.xyz - pos;
    let dist = max(length(to_cam), 0.1);
    let view_dir = to_cam / dist;

    let is_glob = spark_kind > 0.5;
    let min_world_size = dist * select(0.0023, 0.0055, is_glob);
    let width = max(base_size * select(0.65, 1.0, is_glob), min_world_size);

    let vel_proj = vel - view_dir * dot(vel, view_dir);
    let vp_len = length(vel_proj);
    var axis_long: vec3<f32>;
    var axis_short: vec3<f32>;
    var half_len: f32;
    if (vp_len > 0.05) {
        axis_long = vel_proj / vp_len;
        axis_short = normalize(cross(view_dir, axis_long));
        let max_stretch = select(6.5, 0.42, is_glob);
        half_len = width * (1.0 + clamp(vp_len * stretch, 0.0, max_stretch));
    } else {
        let up_ref = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(view_dir.y) > 0.95);
        axis_short = normalize(cross(up_ref, view_dir));
        axis_long = cross(view_dir, axis_short);
        half_len = width;
    }

    let tail_shift = select(0.0, (half_len - width) * 0.24, is_glob);
    let world_pos = pos
        - axis_long * tail_shift
        + axis_short * (corner.x * width)
        + axis_long * (corner.y * half_len);
    out.clip_position = frame.view_proj * vec4<f32>(world_pos, 1.0);
    out.local_uv = corner;
    out.world_pos = world_pos;
    out.temp_alpha_seed = vec4<f32>(temp, alpha, seed, spark_kind);
    return out;
}

fn spark_blackbody(t_norm: f32) -> vec3<f32> {
    let hot = vec3<f32>(1.0, 0.88, 0.55);
    let mid = vec3<f32>(1.0, 0.34, 0.04);
    let cool = vec3<f32>(0.85, 0.08, 0.008);
    if (t_norm > 0.5) {
        return mix(mid, hot, (t_norm - 0.5) * 2.0);
    }
    return mix(cool, mid, t_norm * 2.0);
}

fn glob_fire_color(heat_in: f32) -> vec3<f32> {
    let h = clamp(heat_in, 0.0, 1.0);
    let crimson = vec3<f32>(0.55, 0.008, 0.0);
    let tangerine = vec3<f32>(1.0, 0.19, 0.0);
    let canary = vec3<f32>(1.0, 0.86, 0.018);
    let white_gold = vec3<f32>(1.0, 0.98, 0.50);
    if (h < 0.45) {
        return mix(crimson, tangerine, h / 0.45);
    } else if (h < 0.82) {
        return mix(tangerine, canary, (h - 0.45) / 0.37);
    }
    return mix(canary, white_gold, (h - 0.82) / 0.18);
}

@fragment
fn fs_main(in: SparkOutput) -> @location(0) vec4<f32> {
    let vp = frame.viewport_near_far.xy;
    let px = clamp(
        vec2<i32>(in.clip_position.xy),
        vec2<i32>(0, 0),
        vec2<i32>(i32(vp.x) - 1, i32(vp.y) - 1),
    );
    let scene_z = textureLoad(t_depth, px, 0);
    if (scene_z < 0.99999 && in.clip_position.z > scene_z) {
        discard;
    }

    let temp_norm = clamp(in.temp_alpha_seed.x, 0.0, 1.0);
    let alpha = in.temp_alpha_seed.y;
    let seed = in.temp_alpha_seed.z;
    let spark_kind = in.temp_alpha_seed.w;

    if (spark_kind > 0.5) {
        let time = frame.camera_pos_time.w;
        // Offset hot core slightly toward leading +Y edge for a plump fiery glob with a soft trailing wake.
        let head_uv = vec2<f32>(in.local_uv.x, in.local_uv.y - 0.08);
        let r_head = length(head_uv);
        let tail_uv = vec2<f32>(in.local_uv.x * 1.18, (in.local_uv.y + 0.16) * 0.90);
        let r_tail = length(tail_uv);
        let ang = atan2(head_uv.y, head_uv.x);
        let phase = seed * 37.7 + time * 14.0;
        let wobble = 0.065 * sin(ang * 3.0 + phase)
            + 0.055 * cos(ang * 4.0 - phase * 1.25)
            + 0.040 * sin(ang * 5.0 + phase * 0.8);
        let r_eff = min(r_head, r_tail * 1.06) + wobble;
        if (r_eff >= 1.0) {
            discard;
        }
        let body = smoothstep(1.0, 0.30, r_eff);
        let hot_core = exp(-r_head * r_head * 6.0);
        let flicker = 0.90 + 0.14 * sin(time * 22.0 + seed * 29.3);
        let local_heat = clamp(
            hot_core * 0.58 + body * (0.24 + temp_norm * 0.40) + (0.06 - wobble * 0.5),
            0.05,
            0.94,
        );
        let col = glob_fire_color(local_heat)
            * (body * 1.38 + hot_core * 2.15)
            * alpha * flicker;
        return vec4<f32>(col, 0.0);
    }

    let d2 = dot(in.local_uv, in.local_uv);
    if (d2 >= 1.0) {
        discard;
    }
    let core = exp(-d2 * 10.5);
    let halo = pow(max(1.0 - d2, 0.0), 3.0) * 0.25;
    let twinkle = 0.78 + 0.28 * sin(frame.camera_pos_time.w * 24.0 + seed * 31.4);

    let col = spark_blackbody(temp_norm) * (core * 5.8 + halo * 1.1) * alpha * twinkle;
    return vec4<f32>(col, 0.0);
}
