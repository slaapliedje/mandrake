struct BloomPassParams {
    texel: vec4<f32>,
    extra: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> bloom_u: BloomPassParams;

@group(0) @binding(1)
var t_src: texture_2d<f32>;

@group(0) @binding(2)
var s_linear: sampler;

@group(0) @binding(3)
var t_bloom: texture_2d<f32>;

@group(0) @binding(4)
var t_distort: texture_2d<f32>;

@group(0) @binding(5)
var t_scene_copy: texture_2d<f32>;

struct PostOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

override FIRE_ENCODE_SRGB: bool = false;

@vertex
fn vs_fullscreen(@builtin(vertex_index) i: u32) -> PostOut {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var out: PostOut;
    out.position = vec4<f32>(p * 2.0 - vec2<f32>(1.0), 0.0, 1.0);
    out.uv = vec2<f32>(p.x, 1.0 - p.y);
    return out;
}

fn karis_weight(c: vec3<f32>) -> f32 {
    let l = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    return 1.0 / (1.0 + l);
}

fn soft_threshold(c: vec3<f32>, thresh: f32, knee: f32) -> vec3<f32> {
    let br = max(c.r, max(c.g, c.b));
    let soft = clamp(br - thresh + knee, 0.0, 2.0 * knee);
    let contrib = max(br - thresh, (soft * soft) / max(4.0 * knee, 1.0e-5)) / max(br, 1.0e-5);
    return c * contrib;
}

@fragment
fn fs_prefilter(in: PostOut) -> @location(0) vec4<f32> {
    let d = bloom_u.texel.xy * bloom_u.texel.z;
    let c0 = max(textureSampleLevel(t_src, s_linear, in.uv + vec2<f32>(-d.x, -d.y), 0.0).rgb, vec3<f32>(0.0));
    let c1 = max(textureSampleLevel(t_src, s_linear, in.uv + vec2<f32>( d.x, -d.y), 0.0).rgb, vec3<f32>(0.0));
    let c2 = max(textureSampleLevel(t_src, s_linear, in.uv + vec2<f32>(-d.x,  d.y), 0.0).rgb, vec3<f32>(0.0));
    let c3 = max(textureSampleLevel(t_src, s_linear, in.uv + vec2<f32>( d.x,  d.y), 0.0).rgb, vec3<f32>(0.0));

    let w0 = karis_weight(c0);
    let w1 = karis_weight(c1);
    let w2 = karis_weight(c2);
    let w3 = karis_weight(c3);
    let avg = (c0 * w0 + c1 * w1 + c2 * w2 + c3 * w3) / max(w0 + w1 + w2 + w3, 1.0e-5);
    let bright = soft_threshold(avg, bloom_u.texel.w, bloom_u.extra.x);
    return vec4<f32>(bright, 1.0);
}

@fragment
fn fs_kawase_down(in: PostOut) -> @location(0) vec4<f32> {
    let d = bloom_u.texel.xy * bloom_u.texel.z;
    var sum = textureSampleLevel(t_src, s_linear, in.uv, 0.0).rgb * 4.0;
    sum += textureSampleLevel(t_src, s_linear, in.uv + vec2<f32>(-d.x, -d.y), 0.0).rgb;
    sum += textureSampleLevel(t_src, s_linear, in.uv + vec2<f32>( d.x, -d.y), 0.0).rgb;
    sum += textureSampleLevel(t_src, s_linear, in.uv + vec2<f32>(-d.x,  d.y), 0.0).rgb;
    sum += textureSampleLevel(t_src, s_linear, in.uv + vec2<f32>( d.x,  d.y), 0.0).rgb;
    return vec4<f32>(sum * 0.125, 1.0);
}

@fragment
fn fs_kawase_up(in: PostOut) -> @location(0) vec4<f32> {
    let d = bloom_u.texel.xy * bloom_u.texel.z;
    var sum = textureSampleLevel(t_src, s_linear, in.uv + vec2<f32>(-d.x * 2.0, 0.0), 0.0).rgb;
    sum += textureSampleLevel(t_src, s_linear, in.uv + vec2<f32>(-d.x,  d.y), 0.0).rgb * 2.0;
    sum += textureSampleLevel(t_src, s_linear, in.uv + vec2<f32>( 0.0,  d.y * 2.0), 0.0).rgb;
    sum += textureSampleLevel(t_src, s_linear, in.uv + vec2<f32>( d.x,  d.y), 0.0).rgb * 2.0;
    sum += textureSampleLevel(t_src, s_linear, in.uv + vec2<f32>( d.x * 2.0, 0.0), 0.0).rgb;
    sum += textureSampleLevel(t_src, s_linear, in.uv + vec2<f32>( d.x, -d.y), 0.0).rgb * 2.0;
    sum += textureSampleLevel(t_src, s_linear, in.uv + vec2<f32>( 0.0, -d.y * 2.0), 0.0).rgb;
    sum += textureSampleLevel(t_src, s_linear, in.uv + vec2<f32>(-d.x, -d.y), 0.0).rgb * 2.0;
    return vec4<f32>((sum / 12.0) * bloom_u.texel.w, 1.0);
}

fn warm_shoulder(c: vec3<f32>) -> vec3<f32> {
    let peak = max(c.r, max(c.g, c.b));
    let knee = 0.80;
    if (peak <= knee) {
        return c;
    }
    let excess = peak - knee;
    let compressed = knee + (1.0 - knee) * (excess / (excess + (1.0 - knee)));
    let scaled = c * (compressed / peak);
    let desat = clamp(excess / (excess + 4.2), 0.0, 0.14);
    let warmth = smoothstep(0.0, 0.25, (c.r - c.b) / max(peak, 1.0e-4));
    let shoulder_tint = mix(vec3<f32>(compressed), vec3<f32>(1.0, 0.68, 0.22) * compressed, warmth);
    return mix(scaled, shoulder_tint, desat);
}

fn decode_srgb_if_needed(c: vec3<f32>) -> vec3<f32> {
    if (!FIRE_ENCODE_SRGB) {
        return c;
    }
    let clamped = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    let lo = clamped / 12.92;
    let hi = pow((clamped + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, clamped <= vec3<f32>(0.04045));
}

fn encode_srgb_if_needed(c: vec3<f32>) -> vec3<f32> {
    if (!FIRE_ENCODE_SRGB) {
        return c;
    }
    let clamped = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    let lo = clamped * 12.92;
    let hi = 1.055 * pow(clamped, vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(hi, lo, clamped <= vec3<f32>(0.0031308));
}

@fragment
fn fs_composite(in: PostOut) -> @location(0) vec4<f32> {
    let hdr = textureSampleLevel(t_src, s_linear, in.uv, 0.0);
    let bloom_strength = bloom_u.extra.y;
    var bloom = vec3<f32>(0.0);
    if (bloom_strength > 0.0) {
        let bloom_raw = max(textureSampleLevel(t_bloom, s_linear, in.uv, 0.0).rgb, vec3<f32>(0.0));
        let bloom_peak = max(bloom_raw.r, max(bloom_raw.g, bloom_raw.b));
        let bloom_warm = smoothstep(0.0, 0.25, (bloom_raw.r - bloom_raw.b) / max(bloom_peak, 1.0e-4));
        let bloom_tint = mix(vec3<f32>(1.0, 1.0, 1.0), vec3<f32>(1.12, 0.80, 0.48), bloom_warm);
        let bloom_tinted = bloom_raw * bloom_tint * bloom_strength;
        bloom = bloom_tinted / (vec3<f32>(1.0) + bloom_tinted * 0.42);
    }

    let has_scene_copy = bloom_u.extra.x > 0.5;
    let has_distort = bloom_u.extra.z > 0.5;
    var offset_px = vec2<f32>(0.0);
    if (has_distort) {
        let d = textureSampleLevel(t_distort, s_linear, in.uv, 0.0);
        offset_px = clamp(d.xy, vec2<f32>(-12.0), vec2<f32>(12.0));
    }
    let distort_mag = length(offset_px);

    let a = clamp(hdr.a, 0.0, 1.0);
    if (a < 0.0005
        && max(bloom.r, max(bloom.g, bloom.b)) < 0.0005
        && max(hdr.r, max(hdr.g, hdr.b)) < 0.0005
        && distort_mag < 0.02) {
        discard;
    }

    let rgb = max(hdr.rgb, vec3<f32>(0.0));
    let norm_a = max(a, clamp(max(rgb.r, max(rgb.g, rgb.b)), 0.0, 1.0));
    var fire_premul = vec3<f32>(0.0);
    if (norm_a > 0.001) {
        let straight = rgb / norm_a;
        fire_premul = warm_shoulder(straight) * norm_a;
    } else {
        fire_premul = warm_shoulder(rgb);
    }

    let halo_weight = mix(1.0, 0.65, a);

    if (has_scene_copy && (FIRE_ENCODE_SRGB || distort_mag >= 0.02)) {
        var bg_raw: vec3<f32>;
        if (distort_mag >= 0.02) {
            let half_px = bloom_u.texel.xy * 0.5;
            let warped_uv = clamp(
                in.uv + offset_px * bloom_u.texel.xy,
                half_px,
                vec2<f32>(1.0) - half_px,
            );
            bg_raw = textureSampleLevel(t_scene_copy, s_linear, warped_uv, 0.0).rgb;
        } else {
            let dims = vec2<i32>(textureDimensions(t_scene_copy));
            let px = clamp(vec2<i32>(in.position.xy), vec2<i32>(0), dims - vec2<i32>(1));
            bg_raw = textureLoad(t_scene_copy, px, 0).rgb;
        }
        let bg = decode_srgb_if_needed(bg_raw);
        let final_lin = bg * (1.0 - a) + fire_premul + bloom * halo_weight;
        return vec4<f32>(encode_srgb_if_needed(final_lin), 1.0);
    }

    let combined = fire_premul + bloom * halo_weight;
    return vec4<f32>(encode_srgb_if_needed(combined), a);
}
