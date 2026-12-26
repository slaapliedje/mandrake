fn fog_hash(p: vec2<f32>) -> f32 {
    var q = fract(vec3<f32>(p.x, p.y, p.x) * 0.1031);
    q += dot(q, q.yzx + vec3<f32>(33.33));
    return fract((q.x + q.y) * q.z);
}

fn fog_value_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (vec2<f32>(3.0) - 2.0 * f);
    return mix(
        mix(fog_hash(i), fog_hash(i + vec2<f32>(1.0, 0.0)), u.x),
        mix(fog_hash(i + vec2<f32>(0.0, 1.0)), fog_hash(i + vec2<f32>(1.0, 1.0)), u.x),
        u.y,
    );
}
