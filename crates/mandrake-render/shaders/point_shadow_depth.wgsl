struct PointShadowFaceUniforms {
    light_view_proj: mat4x4<f32>,
    light_origin_radius: vec4<f32>,
    params: vec4<f32>,
};

struct ShadowModelUniforms {
    model_matrix: mat4x4<f32>,
    tint: vec4<f32>,
    shade_kpqr: vec4<f32>,
    shade_xyz: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> face: PointShadowFaceUniforms;

@group(2) @binding(0)
var<uniform> model: ShadowModelUniforms;

struct TerrainDepthInput {
    @location(0) position: vec3<f32>,
};

@vertex
fn vs_terrain(in: TerrainDepthInput) -> @builtin(position) vec4<f32> {
    return face.light_view_proj * vec4<f32>(in.position, 1.0);
}

struct ModelDepthInput {
    @location(0) position: vec3<f32>,
};

const MODEL_SELF_EMITTER_CULL_RADIUS: f32 = 0.45;
const MODEL_SELF_EMITTER_CULL_MAX_DY: f32 = 2.5;

@vertex
fn vs_model(in: ModelDepthInput) -> @builtin(position) vec4<f32> {
    if (model.tint.a < 0.5) {
        return vec4<f32>(0.0, 0.0, -1.0, 1.0);
    }
    if (face.params.w <= 0.5) {
        let delta = model.model_matrix[3].xyz - face.light_origin_radius.xyz;
        let horiz_sq = delta.x * delta.x + delta.z * delta.z;
        if (horiz_sq < MODEL_SELF_EMITTER_CULL_RADIUS * MODEL_SELF_EMITTER_CULL_RADIUS
            && abs(delta.y) < MODEL_SELF_EMITTER_CULL_MAX_DY)
        {
            return vec4<f32>(0.0, 0.0, -1.0, 1.0);
        }
    }
    let world_pos = model.model_matrix * vec4<f32>(in.position, 1.0);
    return face.light_view_proj * world_pos;
}

const BILLBOARD_SHADOW_SKIP_MASK: u32 = 0x002cd4e6u;
const BILLBOARD_SHADOW_FLAG_FLIP_X: u32 = 1u;
const BILLBOARD_SHADOW_FLAG_CENTERED: u32 = 16u;
const BILLBOARD_SHADOW_FLAG_CONNECTOR: u32 = 256u;
const BILLBOARD_SHADOW_FLAG_MIRROR_Y: u32 = 65536u;

struct BillboardDepthInstance {
    @location(0) position: vec3<f32>,
    @location(1) flags: u32,
    @location(2) size: vec2<f32>,
    @location(3) uv_min: vec2<f32>,
    @location(4) uv_max: vec2<f32>,
    @location(5) tint: vec4<f32>,
    @location(6) anchor: vec2<f32>,
    @location(7) media: vec4<f32>,
    @location(8) shade_kpqr: vec4<f32>,
    @location(9) shade_xyz: vec4<f32>,
};

struct BillboardDepthOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) layer: i32,
    @location(2) @interpolate(flat) slot: u32,
};

fn culled_depth_vertex() -> BillboardDepthOutput {
    var out: BillboardDepthOutput;
    out.clip_position = vec4<f32>(0.0, 0.0, -1.0, 1.0);
    out.uv = vec2<f32>(0.0);
    out.layer = 0;
    out.slot = 0u;
    return out;
}

@vertex
fn vs_billboard(
    @builtin(vertex_index) vertex_idx: u32,
    instance: BillboardDepthInstance,
) -> BillboardDepthOutput {
    if ((instance.flags & BILLBOARD_SHADOW_SKIP_MASK) != 0u || instance.tint.a < 0.7) {
        return culled_depth_vertex();
    }

    var corner = vec2<f32>(0.0, 0.0);
    switch vertex_idx {
        case 0u: { corner = vec2<f32>(0.0, 0.0); }
        case 1u: { corner = vec2<f32>(1.0, 0.0); }
        case 2u: { corner = vec2<f32>(1.0, 1.0); }
        case 3u: { corner = vec2<f32>(0.0, 0.0); }
        case 4u: { corner = vec2<f32>(1.0, 1.0); }
        case 5u: { corner = vec2<f32>(0.0, 1.0); }
        default: { corner = vec2<f32>(0.0, 0.0); }
    }

    let light_origin = face.light_origin_radius.xyz;
    let light_radius = face.light_origin_radius.w;
    let min_caster_dist = face.params.z;

    let directional = face.params.w > 0.5;

    var world_pos: vec3<f32>;
    var uv: vec2<f32>;
    if ((instance.flags & BILLBOARD_SHADOW_FLAG_CONNECTOR) != 0u) {
        let span = vec3<f32>(instance.anchor.x, instance.size.x, instance.anchor.y);
        if (!directional) {
            let mid = instance.position + span * 0.5 + vec3<f32>(0.0, instance.size.y * 0.5, 0.0);
            let half_extent = length(span) * 0.5 + abs(instance.size.y) * 0.5;
            if (length(mid - light_origin) > light_radius + half_extent) {
                return culled_depth_vertex();
            }
        }
        world_pos = instance.position + span * corner.x + vec3<f32>(0.0, instance.size.y * corner.y, 0.0);
        uv = vec2<f32>(
            mix(instance.uv_min.x, instance.uv_max.x, corner.x),
            mix(instance.uv_max.y, instance.uv_min.y, corner.y),
        );
    } else {
        if (abs(instance.size.x) < 1.0e-4 || abs(instance.size.y) < 1.0e-4) {
            return culled_depth_vertex();
        }
        var dir_xz: vec2<f32>;
        if (directional) {
            let sun_xz = vec2<f32>(light_origin.x, light_origin.z);
            let sun_xz_len = length(sun_xz);
            dir_xz = select(vec2<f32>(1.0, 0.0), sun_xz / sun_xz_len, sun_xz_len > 1.0e-4);
        } else {
            let to_light = light_origin - instance.position;
            let horiz = vec2<f32>(to_light.x, to_light.z);
            let horiz_dist = length(horiz);
            let max_extent = max(abs(instance.size.x), abs(instance.size.y));
            if (horiz_dist < min_caster_dist || length(to_light) > light_radius + max_extent) {
                return culled_depth_vertex();
            }
            dir_xz = horiz / horiz_dist;
        }

        // Right-handed cross(up, dir_xz) keeps sprite silhouettes un-mirrored; for
        // back-lit directional shadows, align with the viewer's horizontal right so
        // asymmetric sprites stay consistent with their on-screen orientation.
        var right = vec3<f32>(dir_xz.y, 0.0, -dir_xz.x);
        if (directional) {
            let cam_right_xz = vec2<f32>(face.params.x, face.params.z);
            if (dot(vec2<f32>(right.x, right.z), cam_right_xz) < 0.0) {
                right = -right;
            }
        }
        let up = vec3<f32>(0.0, 1.0, 0.0);

        var anchor_x = instance.anchor.x;
        let flip_x = (instance.flags & BILLBOARD_SHADOW_FLAG_FLIP_X) != 0u;
        if (flip_x) {
            anchor_x = 1.0 - anchor_x;
        }
        let offset_x = (corner.x - anchor_x) * instance.size.x;
        var offset_y: f32;
        if ((instance.flags & BILLBOARD_SHADOW_FLAG_CENTERED) != 0u) {
            offset_y = (corner.y - 0.5) * instance.size.y;
        } else {
            offset_y = (corner.y - (1.0 - instance.anchor.y)) * instance.size.y;
        }
        if ((instance.flags & BILLBOARD_SHADOW_FLAG_MIRROR_Y) != 0u) {
            offset_y = -offset_y;
        }
        world_pos = instance.position + right * offset_x + up * offset_y;

        let u = select(
            mix(instance.uv_min.x, instance.uv_max.x, corner.x),
            mix(instance.uv_max.x, instance.uv_min.x, corner.x),
            flip_x,
        );
        let v = mix(instance.uv_max.y, instance.uv_min.y, corner.y);
        uv = vec2<f32>(u, v);
    }

    var out: BillboardDepthOutput;
    out.clip_position = face.light_view_proj * vec4<f32>(world_pos, 1.0);
    out.uv = uv;
    out.layer = i32(round(instance.shade_xyz.w));
    out.slot = atlas_slot_of(instance.flags);
    return out;
}

@fragment
fn fs_billboard(in: BillboardDepthOutput) {
    let alpha = atlas_sample_level(in.slot, in.uv, in.layer).a;
    if (alpha < face.params.y) {
        discard;
    }
}
