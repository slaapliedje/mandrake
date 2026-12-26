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

@group(2) @binding(0)
var t_ground_fire: texture_2d_array<f32>;

@group(2) @binding(1)
var s_linear: sampler;

struct GroundCardInput {
    @location(0) base_width: vec4<f32>,
    @location(1) height_lean_seed: vec4<f32>,
    @location(2) layer_flip_int_fade: vec4<f32>,
};

struct GroundCardOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) local_xy: vec2<f32>,
    @location(2) world_pos: vec3<f32>,
    @location(3) @interpolate(flat) card_params: vec4<f32>,
    @location(4) @interpolate(flat) size_flip: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32, inst: GroundCardInput) -> GroundCardOutput {
    var out: GroundCardOutput;
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-0.5, 0.0),
        vec2<f32>(0.5, 0.0),
        vec2<f32>(0.5, 1.0),
        vec2<f32>(-0.5, 0.0),
        vec2<f32>(0.5, 1.0),
        vec2<f32>(-0.5, 1.0),
    );
    let corner = corners[vid % 6u];
    let base = inst.base_width.xyz;
    let width = inst.base_width.w;
    let height = inst.height_lean_seed.x;
    let lean_xz = inst.height_lean_seed.yz;
    let seed = inst.height_lean_seed.w;
    let layer_base = inst.layer_flip_int_fade.x;
    let flip = inst.layer_flip_int_fade.y;
    let intensity = inst.layer_flip_int_fade.z;
    let fade = inst.layer_flip_int_fade.w;
    let time = frame.camera_pos_time.w;

    let to_cam = frame.camera_pos_time.xyz - (base + vec3<f32>(0.0, height * 0.35, 0.0));
    let cam_dist = max(length(to_cam), 0.1);
    let view_dir = to_cam / cam_dist;

    let horiz = vec2<f32>(to_cam.x, to_cam.z);
    let hlen = length(horiz);
    var right = vec3<f32>(1.0, 0.0, 0.0);
    if (hlen > 1e-4) {
        right = vec3<f32>(horiz.y / hlen, 0.0, -horiz.x / hlen);
    }
    let cam_up = normalize(cross(view_dir, right));
    // Slight tilt toward camera up keeps flames readable from steep RTS pitch while standing upright up close.
    let up = normalize(mix(vec3<f32>(0.0, 1.0, 0.0), cam_up, 0.22));

    let h = corner.y;
    let h2 = h * h;
    let sway = sin(time * 4.4 + seed * 6.2831853) * 0.09 * width * h2;
    let wind_lean = clamp(
        lean_xz + frame.wind_vel_pad.xz * 0.16,
        vec2<f32>(-0.55),
        vec2<f32>(0.55),
    );
    let lean_offset = vec3<f32>(wind_lean.x, 0.0, wind_lean.y) * (height * 0.45 * h2);

    let world_pos = base + right * (corner.x * width + sway) + up * (h * height) + lean_offset;
    out.clip_position = frame.view_proj * vec4<f32>(world_pos, 1.0);
    let u = select(corner.x + 0.5, 0.5 - corner.x, flip < 0.0);
    out.uv = vec2<f32>(u, 1.0 - h);
    out.local_xy = vec2<f32>(corner.x * 2.0, h);
    out.world_pos = world_pos;
    out.card_params = vec4<f32>(layer_base, intensity, fade, seed);
    out.size_flip = vec2<f32>(width, height);
    return out;
}

fn hash21(p_in: vec2<f32>) -> f32 {
    var p = fract(p_in * vec2<f32>(123.34, 456.21));
    p += dot(p, p + 45.32);
    return fract(p.x * p.y);
}

fn vnoise2(x: vec2<f32>) -> f32 {
    let i = floor(x);
    let f = fract(x);
    let u = f * f * (3.0 - 2.0 * f);
    let a = hash21(i);
    let b = hash21(i + vec2<f32>(1.0, 0.0));
    let c = hash21(i + vec2<f32>(0.0, 1.0));
    let d = hash21(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn fbm2(p_in: vec2<f32>) -> f32 {
    var p = p_in;
    var sum = 0.0;
    sum += 0.62 * vnoise2(p);
    p = p * 2.07 + vec2<f32>(13.7, 29.1);
    sum += 0.38 * vnoise2(p);
    return sum;
}

fn ground_fire_palette(heat: f32) -> vec3<f32> {
    let ember = vec3<f32>(0.76, 0.055, 0.002);
    let orange = vec3<f32>(1.0, 0.175, 0.006);
    let amber = vec3<f32>(1.0, 0.40, 0.022);
    let gold = vec3<f32>(1.0, 0.66, 0.09);
    if (heat < 0.38) {
        return mix(ember, orange, heat / 0.38);
    } else if (heat < 0.76) {
        return mix(orange, amber, (heat - 0.38) / 0.38);
    }
    return mix(amber, gold, clamp((heat - 0.76) / 0.24, 0.0, 1.0));
}

@fragment
fn fs_main(in: GroundCardOutput) -> @location(0) vec4<f32> {
    let fade = in.card_params.z;
    if (fade <= 1e-4) {
        discard;
    }

    let vp = frame.viewport_near_far.xy;
    let px = clamp(
        vec2<i32>(in.clip_position.xy),
        vec2<i32>(0, 0),
        vec2<i32>(i32(vp.x) - 1, i32(vp.y) - 1),
    );
    let scene_z = textureLoad(t_depth, px, 0);
    let ro = frame.camera_pos_time.xyz;
    let card_t = length(in.world_pos - ro);

    var depth_soft = 1.0;
    if (scene_z < 0.99999) {
        let ndc_xy = vec2<f32>(
            (in.clip_position.x / vp.x) * 2.0 - 1.0,
            1.0 - (in.clip_position.y / vp.y) * 2.0,
        );
        let clip_scene = frame.inv_view_proj * vec4<f32>(ndc_xy, scene_z, 1.0);
        let scene_world = clip_scene.xyz / clip_scene.w;
        let scene_t = length(scene_world - ro);
        let depth_diff = scene_t - card_t;
        let feather = clamp(in.size_flip.x * 0.48, 0.14, 0.44);
        depth_soft = smoothstep(-0.025, feather, depth_diff);
        if (depth_soft <= 1e-4) {
            discard;
        }
    }

    let time = frame.camera_pos_time.w;
    let layer_base = in.card_params.x;
    let intensity = in.card_params.y;
    let seed = in.card_params.w;
    let h = clamp(in.local_xy.y, 0.0, 1.0);
    let x_abs = abs(in.local_xy.x);

    // Pin UV distortion near the ground root so flames stay anchored while upper tongues lick organically.
    let warp_amp = smoothstep(0.0, 0.24, h) * (0.38 + 0.62 * h);
    let seed_uv = vec2<f32>(seed * 17.3, seed * 11.9);
    let flow_coarse = vec2<f32>(in.uv.x * 3.1, in.uv.y * 2.8 + time * 2.3) + seed_uv;
    let flow_fine = vec2<f32>(in.uv.x * 6.4, in.uv.y * 5.6 + time * 4.5) + seed_uv * 1.7;

    let warp_x = (fbm2(flow_coarse) - 0.5) * 0.13 + (vnoise2(flow_fine) - 0.5) * 0.055;
    let warp_y = (fbm2(flow_coarse + vec2<f32>(19.4, 7.1)) - 0.5) * 0.085;
    let uv0 = clamp(
        in.uv + vec2<f32>(warp_x, warp_y) * warp_amp,
        vec2<f32>(0.015),
        vec2<f32>(0.985),
    );
    let uv1 = clamp(
        in.uv + vec2<f32>(-warp_x * 0.65 + warp_y * 0.42, warp_y * 0.85) * warp_amp,
        vec2<f32>(0.015),
        vec2<f32>(0.985),
    );

    let n_layers = max(textureNumLayers(t_ground_fire), 1u);
    let cycle = layer_base + time * 4.8 + seed * f32(n_layers);
    let wrapped = cycle - floor(cycle / f32(n_layers)) * f32(n_layers);
    let i0 = u32(floor(wrapped)) % n_layers;
    let i1 = (i0 + 1u) % n_layers;
    let blend = smoothstep(0.0, 1.0, fract(wrapped));

    let s0 = textureSampleLevel(t_ground_fire, s_linear, uv0, i0, 0.0);
    let s1 = textureSampleLevel(t_ground_fire, s_linear, uv1, i1, 0.0);
    let tex = mix(s0, s1, blend);

    // Organic arched-base flame vignette removes all straight bottom/side quad cut-lines.
    let base_lift = x_abs * x_abs * 0.28;
    let root_wave = (vnoise2(vec2<f32>(in.uv.x * 4.8 + seed * 11.3, time * 2.1)) - 0.5) * 0.09;
    let edge_bot = smoothstep(base_lift + root_wave, base_lift + root_wave + 0.34, h);
    let edge_x = smoothstep(0.96, 0.34, x_abs);
    let edge_top = smoothstep(1.0, 0.66, h);
    let edge_mask = edge_x * edge_top * edge_bot;

    let detail_wave = 0.78 + 0.38 * vnoise2(vec2<f32>(in.uv.x * 7.2 + warp_x * 2.0, in.uv.y * 6.2 + time * 5.8) + seed_uv);
    let raw_luma = tex.a;
    // Preserve the painted dark pockets inside the original flame sprite so terrain shows right through.
    let shaped = pow(smoothstep(0.07, 0.94, raw_luma), 1.25);
    let flame_density = shaped * edge_mask * detail_wave;
    if (flame_density <= 1e-4) {
        discard;
    }

    let flicker = 0.88 + 0.16 * sin(time * 13.5 + seed * 21.7 + h * 5.2);
    let max_c = max(tex.r, max(tex.g, tex.b));
    let min_c = min(tex.r, min(tex.g, tex.b));
    let is_colored = (max_c - min_c) > 0.08;

    let heat = clamp(flame_density * 0.88 + (1.0 - h) * 0.30 * shaped, 0.0, 1.0);
    let fire_col = select(
        ground_fire_palette(heat),
        pow(max(tex.rgb, vec3<f32>(0.0)), vec3<f32>(2.2)),
        is_colored,
    );

    // Warm incandescent boost on painted flame ridges catches bloom while thin wisps stay airy and translucent.
    let hot_ridge = smoothstep(0.28, 0.84, flame_density);
    let atten = fade * depth_soft * flicker;
    let hdr_rgb = fire_col * pow(flame_density, 1.08) * (1.0 + hot_ridge * 1.12) * intensity * atten;
    // Keep alpha low so grass, shadows, arrows, and units remain clearly visible through the flames.
    let out_alpha = clamp(flame_density * 0.14 * fade * depth_soft, 0.0, 0.16);
    return vec4<f32>(hdr_rgb, out_alpha);
}
