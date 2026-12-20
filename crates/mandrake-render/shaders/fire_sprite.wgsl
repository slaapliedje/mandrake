struct FireUniforms {
    // (time_seconds, proj_a, proj_b, bloom_strength)
    params: vec4<f32>,
    // (flame_feather_cells, explosion_feather_cells, flame_hdr_boost, explosion_hdr_boost)
    tuning: vec4<f32>,
};

@group(3) @binding(0)
var<uniform> fire_u: FireUniforms;

@group(3) @binding(1)
var t_scene_depth: texture_depth_2d;

const FIRE_FLAG_SMOKE: u32 = 2u;
const FIRE_FLAG_FLAME: u32 = 64u;
const FIRE_FLAG_EXPLOSION: u32 = 128u;
const FIRE_FLAG_ANY: u32 = 192u;
const FIRE_FLAG_NON_SOLID_MASK: u32 = 2u | 4u | 32u | 64u | 128u | 1024u | 4096u | 16384u | 131072u | 262144u;

fn fire_fbm(p: vec2<f32>) -> f32 {
    let a = fog_value_noise(p);
    let b = fog_value_noise(p * 2.07 + vec2<f32>(13.7, 7.1));
    return a * 0.65 + b * 0.35;
}

fn fire_linear_depth(z_ndc: f32) -> f32 {
    return fire_u.params.z / max(fire_u.params.y - z_ndc, 1.0e-5);
}

@vertex
fn vs_sprite_depth_stamp(
    @builtin(vertex_index) vertex_idx: u32,
    instance: InstanceInput,
) -> VertexOutput {
    if ((instance.flags & FIRE_FLAG_NON_SOLID_MASK) != 0u || instance.tint.a < 0.85) {
        return culled_vertex(instance);
    }
    return billboard_vertex(vertex_idx, instance);
}

@fragment
fn fs_sprite_depth_stamp(in: VertexOutput) {
    let tex0 = in.uv * in.frame.zw;
    let tex0_dx = dpdx(tex0);
    let tex0_dy = dpdy(tex0);
    let rho = max(length(tex0_dx), length(tex0_dy));
    let rate = vec2<f32>(
        length(vec2<f32>(tex0_dx.x, tex0_dy.x)),
        length(vec2<f32>(tex0_dx.y, tex0_dy.y)),
    );
    let layer = i32(round(in.shade_xyz.w));
    let slot = in.flags >> 22u;
    let sample = sample_sprite(in.frame, layer, in.uv, rho, rate, slot);
    if (sample.a * in.tint.a < 0.72) {
        discard;
    }
}

@vertex
fn vs_fire_hdr(
    @builtin(vertex_index) vertex_idx: u32,
    instance: InstanceInput,
) -> VertexOutput {
    if ((instance.flags & FIRE_FLAG_ANY) == 0u || (instance.flags & (4u | 4096u | 16384u)) != 0u) {
        return culled_vertex(instance);
    }
    var out = billboard_vertex(vertex_idx, instance);
    out.overlay = vec4<f32>(instance.position, 0.0);
    return out;
}

@fragment
fn fs_fire_hdr(in: VertexOutput) -> @location(0) vec4<f32> {
    let tex0 = in.uv * in.frame.zw;
    let tex0_dx = dpdx(tex0);
    let tex0_dy = dpdy(tex0);
    let rho = max(length(tex0_dx), length(tex0_dy));
    let rate = vec2<f32>(
        length(vec2<f32>(tex0_dx.x, tex0_dy.x)),
        length(vec2<f32>(tex0_dx.y, tex0_dy.y)),
    );

    let has_smoke = (in.flags & FIRE_FLAG_SMOKE) != 0u;
    let has_explosion = (in.flags & FIRE_FLAG_EXPLOSION) != 0u;
    let has_flame = (in.flags & FIRE_FLAG_FLAME) != 0u;
    let is_magic_glow = has_smoke && has_flame && !has_explosion;
    let is_lightning_glow = has_smoke && !has_flame && has_explosion;
    let is_contrail = !has_smoke && has_flame && has_explosion;
    let is_explosion = !has_smoke && has_explosion && !has_flame;
    let is_flame = !has_smoke && has_flame && !has_explosion;
    let time = fire_u.params.x;
    let seed = in.overlay.x * 0.73 + in.overlay.z * 1.19;

    var sample_uv = in.uv;
    if (is_flame) {
        let height_t = clamp(1.0 - in.uv.y, 0.0, 1.0);
        let tip_weight = smoothstep(0.08, 0.82, height_t);
        let edge_fade = smoothstep(0.0, 0.14, in.uv.x)
            * smoothstep(1.0, 0.86, in.uv.x)
            * smoothstep(0.0, 0.12, in.uv.y)
            * smoothstep(1.0, 0.92, in.uv.y);
        let nx = fire_fbm(vec2<f32>(in.uv.x * 3.8 + seed, in.uv.y * 4.6 + time * 4.4)) - 0.5;
        let ny = fire_fbm(vec2<f32>(in.uv.x * 3.8 + seed + 19.3, in.uv.y * 4.0 + time * 5.2)) - 0.5;
        let warp = vec2<f32>(nx * 0.105, ny * 0.052) * tip_weight * edge_fade;
        sample_uv = clamp(in.uv + warp, vec2<f32>(0.0), vec2<f32>(1.0));
    }

    let pixel = floor(in.clip_position.xy);
    let exact = pixel * (vec2<f32>(1.0) + in.software_snap.xy) + in.software_snap.zw;
    let shift = exact - in.clip_position.xy;
    let software_uv = sample_uv + dpdx(in.uv) * shift.x + dpdy(in.uv) * shift.y;

    let layer = i32(round(in.shade_xyz.w));
    let slot = in.flags >> 22u;
    var color: vec4<f32>;
    if (u32(scene.render_params.y) == SPRITE_FILTER_SOFTWARE) {
        color = sample_sprite_level(in.frame, layer, sprite_nearest_coord(in.frame, software_uv), 0u, slot);
    } else {
        color = sample_sprite(in.frame, layer, sample_uv, rho, rate, slot);
    }

    if ((in.flags & 8192u) != 0u) {
        let l = dot(vec3<f32>(0.4, 0.6, 0.2), color.rgb);
        let s = color.rgb * in.shade_kpqr.x + color.a * in.shade_kpqr.yzw + l * in.shade_xyz.xyz;
        color = vec4<f32>(s, color.a);
    }

    color = color * in.tint.a;
    color = vec4<f32>(color.rgb * in.tint.rgb, color.a);
    if (color.a < 0.01) {
        discard;
    }

    let depth_dims = vec2<i32>(textureDimensions(t_scene_depth));
    let px = clamp(vec2<i32>(in.clip_position.xy), vec2<i32>(0), depth_dims - vec2<i32>(1));
    let scene_z = textureLoad(t_scene_depth, px, 0);
    var soft_alpha = 1.0;
    if (scene_z < 0.99999) {
        let scene_d = fire_linear_depth(scene_z);
        let frag_d = fire_linear_depth(in.clip_position.z);
        let depth_diff = scene_d - frag_d;
        if (depth_diff <= 0.0) {
            discard;
        }
        let base_feather = select(fire_u.tuning.x, fire_u.tuning.y, is_explosion);
        let feather = select(base_feather, 0.12, is_lightning_glow);
        soft_alpha = smoothstep(0.0, max(feather, 0.05), depth_diff);
    }

    let alpha = color.a * soft_alpha;
    if (alpha < 0.005) {
        discard;
    }

    // Preserve Bungie's painted mid/dark brushwork; selectively lift only the true hottest core
    // texels into linear HDR so Dual-Kawase bloom catches true flame hearts without blowing out
    // rich orange-amber tongues into pale yellow.
    let srgb = clamp(color.rgb / max(color.a, 1.0e-4), vec3<f32>(0.0), vec3<f32>(1.0));
    let lin = srgb_to_linear(srgb);
    let luma = dot(srgb, vec3<f32>(0.299, 0.587, 0.114));
    let warmth = smoothstep(0.06, 0.34, srgb.r - srgb.b * 0.85);
    let white_hot = smoothstep(0.84, 0.98, luma);

    var hdr_lin = lin;
    var out_alpha = alpha;
    if (is_magic_glow) {
        let peak = max(srgb.r, max(srgb.g, srgb.b));
        let chroma = peak - min(srgb.r, min(srgb.g, srgb.b));
        let hot_core = smoothstep(0.45, 0.94, max(luma, peak * 0.85))
            * max(smoothstep(0.08, 0.35, chroma), white_hot);
        let core2 = hot_core * hot_core;
        let boost = fire_u.tuning.w;
        let core_tint = mix(lin, vec3<f32>(1.0), 0.35);
        hdr_lin = lin * (1.0 + core2 * boost)
            + core_tint * (hot_core * 0.22 + core2 * 0.32) * (boost * 0.38);
    } else if (is_lightning_glow) {
        let peak = max(srgb.r, max(srgb.g, srgb.b));
        let hot_core = smoothstep(0.35, 0.90, max(luma, peak));
        let core2 = hot_core * hot_core;
        let boost = fire_u.tuning.w * 0.85;
        let core_tint = mix(lin, vec3<f32>(1.0), 0.42);
        hdr_lin = lin * (1.0 + core2 * boost)
            + core_tint * (hot_core * 0.24 + core2 * 0.34) * (boost * 0.38);
    } else if (is_explosion) {
        let hot_core = smoothstep(0.42, 0.92, luma) * max(warmth, white_hot);
        let core2 = hot_core * hot_core;
        let boost = fire_u.tuning.w;
        hdr_lin = lin * (1.0 + core2 * boost)
            + vec3<f32>(1.0, 0.46, 0.09) * (hot_core * 0.30 + core2 * 0.42) * (boost * 0.36);
    } else if (is_contrail) {
        let hot_core = smoothstep(0.58, 0.96, luma) * max(warmth, white_hot);
        let core2 = hot_core * hot_core;
        let boost = fire_u.tuning.z * 0.40;
        let rich_lin = pow(max(lin, vec3<f32>(1.0e-5)), vec3<f32>(1.02, 1.06, 1.12));
        hdr_lin = rich_lin * (1.0 + core2 * boost)
            + vec3<f32>(1.0, 0.40, 0.06) * (hot_core * 0.12 + core2 * 0.18) * (boost * 0.36);
        out_alpha = pow(clamp(alpha, 0.0, 1.0), 1.04);
    } else {
        let hot_core = smoothstep(0.50, 0.95, luma) * max(warmth, white_hot);
        let core2 = hot_core * hot_core;
        let pulse = 1.0 + 0.12 * sin(time * 8.3 + seed) + 0.06 * sin(time * 17.9 + seed * 2.1);
        let boost = fire_u.tuning.z * pulse;
        let rich_lin = pow(max(lin, vec3<f32>(1.0e-5)), vec3<f32>(1.04, 1.12, 1.24));
        hdr_lin = rich_lin * (1.0 + core2 * boost)
            + vec3<f32>(1.0, 0.38, 0.05) * (hot_core * 0.24 + core2 * 0.34) * (boost * 0.36);
        out_alpha = pow(clamp(alpha, 0.0, 1.0), 1.08);
    }

    if (scene.fog.a != 0.0 || scene.fog_height.x != 0.0) {
        let fog_f = height_fog_factor(in.clip_position, in.world_pos);
        let fog_lin = srgb_to_linear(scene.fog.rgb);
        let base_fogged = mix(fog_lin, lin, fog_f);
        let extra_hdr = max(hdr_lin - lin, vec3<f32>(0.0)) * fog_f;
        hdr_lin = base_fogged + extra_hdr;
    }

    return vec4<f32>(hdr_lin * out_alpha, out_alpha);
}
