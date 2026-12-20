use crate::billboard::{BillboardRenderer, TextureAtlas, for_each_multi_shard_chunk};
use crate::mesh::TerrainMesh;
use crate::model::ModelMesh;
use crate::point_shadow::{
    POINT_SHADOW_ALPHA_CUTOFF, PointShadowFaceUniforms, PointShadowPipelines,
    draw_opaque_model_ranges,
};
use bytemuck::{Pod, Zeroable};
use mandrake_view::billboard::BillboardInstance;
use std::sync::{Arc, Mutex, OnceLock};
use wgpu::util::DeviceExt;

#[cfg(not(target_arch = "wasm32"))]
pub const SUN_SHADOW_MAP_SIZE: u32 = 4096;
#[cfg(target_arch = "wasm32")]
pub const SUN_SHADOW_MAP_SIZE: u32 = 2048;
pub const SUN_SHADOW_HALF_EXTENT: f32 = 44.0;
pub const SUN_SHADOW_BACK_DIST: f32 = 160.0;
pub const SUN_SHADOW_FORWARD_DIST: f32 = 120.0;
pub const SUN_SHADOW_BASE_BIAS: f32 = 0.0005;
pub const SUN_SHADOW_SLOPE_BIAS: f32 = 0.0012;
pub const SUN_SHADOW_PCF_RADIUS_TEXELS: f32 = 1.35;
pub const DEFAULT_SUN_SOFTNESS: f32 = 1.0;
pub const SUN_PCSS_PENUMBRA_PER_UNIT: f32 = 0.085;
pub const SUN_PCSS_MAX_WORLD_RADIUS: f32 = 1.35;
pub const SUN_PCSS_MAX_RADIUS_TEXELS: f32 = 42.0;
const SUN_SHADOW_MAX_FOCUS_DIST: f32 = 32.0;
const SUN_SHADOW_MAX_GROUND_DIST: f32 = 48.0;
const SUN_SHADOW_MIN_HALF_X: f32 = 14.0;
const SUN_SHADOW_MIN_HALF_Y: f32 = 8.0;
const SUN_SHADOW_MAX_HALF_EXTENT: f32 = 46.0;
const SUN_SHADOW_EXTENT_STEP: f32 = 2.0;
const SUN_SHADOW_EXTENT_MARGIN_SCALE: f32 = 1.14;
const SUN_SHADOW_EXTENT_MARGIN_PAD: f32 = 1.0;
const SUN_SHADOW_VERTICAL_BELOW: f32 = 12.0;
const SUN_SHADOW_VERTICAL_ABOVE: f32 = 18.0;
const SUN_SHADOW_HEIGHT_SAMPLE_BELOW: f32 = 4.0;
const SUN_SHADOW_HEIGHT_SAMPLE_ABOVE: f32 = 10.0;
const SUN_SHADOW_MAX_CASTER_HEIGHT: f32 = 8.0;
const SUN_SHADOW_MAX_CASTER_REACH: f32 = 48.0;
const SUN_SHADOW_CASTER_XZ_MARGIN: f32 = 4.0;

#[inline]
pub const fn clamped_sun_shadow_map_size(max_texture_dimension_2d: u32) -> u32 {
    let limit = if max_texture_dimension_2d > 0 {
        max_texture_dimension_2d
    } else {
        1
    };
    if SUN_SHADOW_MAP_SIZE < limit {
        SUN_SHADOW_MAP_SIZE
    } else {
        limit
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct SunShadowUniforms {
    pub light_view_proj: [[f32; 4]; 4],
    pub sun_dir_intensity: [f32; 4],
    pub sun_color_shadow: [f32; 4],
    pub shadow_params: [f32; 4],
    pub pcf_params: [f32; 4],
}

impl Default for SunShadowUniforms {
    fn default() -> Self {
        Self::disabled()
    }
}

impl SunShadowUniforms {
    pub const fn disabled() -> Self {
        let texel = 1.0 / SUN_SHADOW_MAP_SIZE as f32;
        let radius = SUN_SHADOW_PCF_RADIUS_TEXELS * texel;
        Self {
            light_view_proj: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
            sun_dir_intensity: [0.0, 1.0, 0.0, 0.0],
            sun_color_shadow: [1.0, 0.85, 0.65, 0.0],
            shadow_params: [0.0, texel, SUN_SHADOW_BASE_BIAS, SUN_SHADOW_SLOPE_BIAS],
            pcf_params: [radius, radius, 0.0, 0.0],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SunShadowConfig {
    pub sun_dir: [f32; 3],
    pub sun_color: [f32; 3],
    pub sun_intensity: f32,
    pub sun_shadow_strength: f32,
    pub sun_softness: f32,
    pub focus: [f32; 3],
    pub half_x: f32,
    pub half_y: f32,
    pub cam_right_xz: [f32; 2],
}

impl SunShadowConfig {
    pub fn is_active(&self) -> bool {
        self.sun_intensity > 0.0 || self.sun_shadow_strength > 0.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SunShadowBounds {
    pub focus: [f32; 3],
    pub half_x: f32,
    pub half_y: f32,
    pub ground_xz_min: [f32; 2],
    pub ground_xz_max: [f32; 2],
    pub cam_right_xz: [f32; 2],
}

impl SunShadowBounds {
    pub fn fallback(focus: [f32; 3]) -> Self {
        Self {
            focus,
            half_x: SUN_SHADOW_HALF_EXTENT,
            half_y: SUN_SHADOW_HALF_EXTENT,
            ground_xz_min: [
                focus[0] - SUN_SHADOW_HALF_EXTENT,
                focus[2] - SUN_SHADOW_HALF_EXTENT,
            ],
            ground_xz_max: [
                focus[0] + SUN_SHADOW_HALF_EXTENT,
                focus[2] + SUN_SHADOW_HALF_EXTENT,
            ],
            cam_right_xz: [0.0, 0.0],
        }
    }

    pub fn caster_xz_bounds(&self, sun_dir: [f32; 3]) -> ([f32; 2], [f32; 2]) {
        let sun = normalize3(sun_dir, [0.0, 1.0, 0.0]);
        let reach =
            (SUN_SHADOW_MAX_CASTER_HEIGHT / sun[1].max(0.08)).min(SUN_SHADOW_MAX_CASTER_REACH);
        let shift_x = sun[0] * reach;
        let shift_z = sun[2] * reach;
        let margin = SUN_SHADOW_CASTER_XZ_MARGIN;
        (
            [
                self.ground_xz_min[0].min(self.ground_xz_min[0] + shift_x) - margin,
                self.ground_xz_min[1].min(self.ground_xz_min[1] + shift_z) - margin,
            ],
            [
                self.ground_xz_max[0].max(self.ground_xz_max[0] + shift_x) + margin,
                self.ground_xz_max[1].max(self.ground_xz_max[1] + shift_z) + margin,
            ],
        )
    }
}

pub use mandrake_view::billboard::is_sun_shadow_caster_billboard;

pub fn sun_shadow_focus(camera: &mandrake_view::camera::Camera) -> [f32; 3] {
    let eye = camera.eye_position();
    let dx = camera.target[0] - eye[0];
    let dy = camera.target[1] - eye[1];
    let dz = camera.target[2] - eye[2];
    let dist = (dx * dx + dy * dy + dz * dz).sqrt();
    if !dist.is_finite() || dist <= SUN_SHADOW_MAX_FOCUS_DIST || dist < 1.0e-4 {
        camera.target
    } else {
        let s = SUN_SHADOW_MAX_FOCUS_DIST / dist;
        [eye[0] + dx * s, eye[1] + dy * s, eye[2] + dz * s]
    }
}

fn sun_light_basis(sun_dir: [f32; 3]) -> ([f32; 3], [f32; 3], [f32; 3], [f32; 3]) {
    let sun_dir = normalize3(sun_dir, [0.0, 1.0, 0.0]);
    let fwd = [-sun_dir[0], -sun_dir[1], -sun_dir[2]];
    let ref_up = if sun_dir[1].abs() > 0.99 {
        [0.0, 0.0, 1.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let right = normalize3(cross3(fwd, ref_up), [1.0, 0.0, 0.0]);
    let up = cross3(right, fwd);
    (sun_dir, right, up, fwd)
}

pub fn camera_horizontal_right_xz(camera: &mandrake_view::camera::Camera) -> [f32; 2] {
    let (r, _, _) = camera.view_axes();
    let len = (r[0] * r[0] + r[2] * r[2]).sqrt();
    if len.is_finite() && len > 1.0e-5 {
        return [r[0] / len, r[2] / len];
    }
    let gr = camera.ground_right();
    let glen = (gr[0] * gr[0] + gr[2] * gr[2]).sqrt();
    if glen.is_finite() && glen > 1.0e-5 {
        [gr[0] / glen, gr[2] / glen]
    } else {
        [0.0, 0.0]
    }
}

pub fn sun_shadow_bounds_for_camera(
    camera: &mandrake_view::camera::Camera,
    viewport_aspect: f32,
    sun_dir: [f32; 3],
) -> SunShadowBounds {
    sun_shadow_bounds_inner(
        camera,
        viewport_aspect,
        sun_dir,
        None::<fn(f32, f32) -> f32>,
    )
}

pub fn sun_shadow_bounds_for_camera_with_height<F: Fn(f32, f32) -> f32>(
    camera: &mandrake_view::camera::Camera,
    viewport_aspect: f32,
    sun_dir: [f32; 3],
    ground_height: F,
) -> SunShadowBounds {
    sun_shadow_bounds_inner(camera, viewport_aspect, sun_dir, Some(ground_height))
}

fn sun_shadow_bounds_inner<F: Fn(f32, f32) -> f32>(
    camera: &mandrake_view::camera::Camera,
    viewport_aspect: f32,
    sun_dir: [f32; 3],
    ground_height: Option<F>,
) -> SunShadowBounds {
    let fallback_focus = sun_shadow_focus(camera);
    let cam_right_xz = camera_horizontal_right_xz(camera);
    let fallback = || SunShadowBounds {
        cam_right_xz,
        ..SunShadowBounds::fallback(fallback_focus)
    };
    if !viewport_aspect.is_finite() || viewport_aspect <= 1.0e-3 {
        return fallback();
    }
    let Some(inv_vp) = camera.view_proj_matrix(viewport_aspect).inverse() else {
        return fallback();
    };
    let eye = camera.eye_position();
    let ground_y = camera.target[1];
    if !eye.iter().all(|v| v.is_finite()) || !ground_y.is_finite() {
        return fallback();
    }

    const NDC_SAMPLES: [[f32; 2]; 9] = [
        [-1.0, -1.0],
        [0.0, -1.0],
        [1.0, -1.0],
        [-1.0, 0.0],
        [0.0, 0.0],
        [1.0, 0.0],
        [-1.0, 1.0],
        [0.0, 1.0],
        [1.0, 1.0],
    ];

    let mut ground_pts = [[0.0f32; 3]; 10];
    let mut pt_count = 0usize;
    for &[nx, ny] in &NDC_SAMPLES {
        let p0 = inv_vp.transform_point3([nx, ny, 0.0]);
        let p1 = inv_vp.transform_point3([nx, ny, 0.5]);
        let dir = normalize3([p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]], [0.0; 3]);
        if !dir.iter().all(|v| v.is_finite()) || dot3(dir, dir) < 0.5 {
            continue;
        }
        let dy = ground_y - eye[1];
        let pt = if dir[1].abs() > 0.02 && dy * dir[1] > 0.0 {
            let t = dy / dir[1];
            let mut dx = dir[0] * t;
            let mut dz = dir[2] * t;
            let horiz = (dx * dx + dz * dz).sqrt();
            if horiz > SUN_SHADOW_MAX_GROUND_DIST {
                let s = SUN_SHADOW_MAX_GROUND_DIST / horiz;
                dx *= s;
                dz *= s;
            }
            [eye[0] + dx, ground_y, eye[2] + dz]
        } else {
            let horiz = (dir[0] * dir[0] + dir[2] * dir[2]).sqrt();
            if horiz > 1.0e-4 {
                let s = SUN_SHADOW_MAX_GROUND_DIST / horiz;
                [eye[0] + dir[0] * s, ground_y, eye[2] + dir[2] * s]
            } else {
                [eye[0], ground_y, eye[2]]
            }
        };
        if pt.iter().all(|v| v.is_finite()) {
            ground_pts[pt_count] = pt;
            pt_count += 1;
        }
    }
    if fallback_focus.iter().all(|v| v.is_finite()) {
        ground_pts[pt_count] = [fallback_focus[0], ground_y, fallback_focus[2]];
        pt_count += 1;
    }
    if pt_count < 2 {
        return fallback();
    }

    let (_, right, up, fwd) = sun_light_basis(sun_dir);
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut min_z = f32::INFINITY;
    let mut max_z = f32::NEG_INFINITY;
    let mut ground_xz_min = [f32::INFINITY; 2];
    let mut ground_xz_max = [f32::NEG_INFINITY; 2];

    for &[gx, gy, gz] in &ground_pts[..pt_count] {
        ground_xz_min[0] = ground_xz_min[0].min(gx);
        ground_xz_min[1] = ground_xz_min[1].min(gz);
        ground_xz_max[0] = ground_xz_max[0].max(gx);
        ground_xz_max[1] = ground_xz_max[1].max(gz);
        let (y_min, y_max) = match &ground_height {
            Some(sample) => {
                let h = sample(gx, gz);
                let sampled = if h.is_finite() { h } else { gy };
                (
                    gy.min(sampled) - SUN_SHADOW_HEIGHT_SAMPLE_BELOW,
                    gy.max(sampled) + SUN_SHADOW_HEIGHT_SAMPLE_ABOVE,
                )
            }
            None => (
                gy - SUN_SHADOW_VERTICAL_BELOW,
                gy + SUN_SHADOW_VERTICAL_ABOVE,
            ),
        };
        for y in [y_min, y_max] {
            let p = [gx, y, gz];
            let lx = dot3(p, right);
            let ly = dot3(p, up);
            let lz = dot3(p, fwd);
            min_x = min_x.min(lx);
            max_x = max_x.max(lx);
            min_y = min_y.min(ly);
            max_y = max_y.max(ly);
            min_z = min_z.min(lz);
            max_z = max_z.max(lz);
        }
    }

    if !min_x.is_finite() || !max_x.is_finite() || !min_y.is_finite() || !max_y.is_finite() {
        return fallback();
    }

    let quantize = |raw: f32, min_val: f32| -> f32 {
        let padded = raw * SUN_SHADOW_EXTENT_MARGIN_SCALE + SUN_SHADOW_EXTENT_MARGIN_PAD;
        ((padded / SUN_SHADOW_EXTENT_STEP).ceil() * SUN_SHADOW_EXTENT_STEP)
            .clamp(min_val, SUN_SHADOW_MAX_HALF_EXTENT)
    };
    let half_x = quantize((max_x - min_x) * 0.5, SUN_SHADOW_MIN_HALF_X);
    let half_y = quantize((max_y - min_y) * 0.5, SUN_SHADOW_MIN_HALF_Y);

    let cx = (min_x + max_x) * 0.5;
    let cy = (min_y + max_y) * 0.5;
    let cz = (min_z + max_z) * 0.5;
    let focus = [
        right[0] * cx + up[0] * cy + fwd[0] * cz,
        right[1] * cx + up[1] * cy + fwd[1] * cz,
        right[2] * cx + up[2] * cy + fwd[2] * cz,
    ];

    SunShadowBounds {
        focus,
        half_x,
        half_y,
        ground_xz_min,
        ground_xz_max,
        cam_right_xz,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SunShadowFrustum {
    pub light_view_proj: [[f32; 4]; 4],
    pub sun_dir: [f32; 3],
    pub right: [f32; 3],
    pub up: [f32; 3],
    pub fwd: [f32; 3],
    pub snapped_center_xy: [f32; 2],
    pub focus_z: f32,
    pub half_x: f32,
    pub half_y: f32,
    pub back_dist: f32,
    pub forward_dist: f32,
    pub cam_right_xz: [f32; 2],
    pub map_size: u32,
}

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn normalize3(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let len = dot3(v, v).sqrt();
    if len.is_finite() && len > 1.0e-5 {
        [v[0] / len, v[1] / len, v[2] / len]
    } else {
        fallback
    }
}

impl SunShadowFrustum {
    pub fn build(config: &SunShadowConfig) -> Self {
        Self::build_with_map_size(config, SUN_SHADOW_MAP_SIZE)
    }

    pub fn build_with_map_size(config: &SunShadowConfig, map_size: u32) -> Self {
        let map_size = map_size.max(1);
        let (sun_dir, right, up, fwd) = sun_light_basis(config.sun_dir);

        let half_x = config.half_x.max(4.0);
        let half_y = config.half_y.max(4.0);
        let back_dist = SUN_SHADOW_BACK_DIST;
        let forward_dist = SUN_SHADOW_FORWARD_DIST;

        let texel_x = (2.0 * half_x) / map_size as f32;
        let texel_y = (2.0 * half_y) / map_size as f32;
        let fx = (dot3(config.focus, right) / texel_x).round() * texel_x;
        let fy = (dot3(config.focus, up) / texel_y).round() * texel_y;
        let fz = dot3(config.focus, fwd);

        let inv_hx = 1.0 / half_x;
        let inv_hy = 1.0 / half_y;
        let inv_d = 1.0 / (back_dist + forward_dist);

        let light_view_proj = [
            [right[0] * inv_hx, up[0] * inv_hy, fwd[0] * inv_d, 0.0],
            [right[1] * inv_hx, up[1] * inv_hy, fwd[1] * inv_d, 0.0],
            [right[2] * inv_hx, up[2] * inv_hy, fwd[2] * inv_d, 0.0],
            [-fx * inv_hx, -fy * inv_hy, (back_dist - fz) * inv_d, 1.0],
        ];

        let cam_right_xz = if config.cam_right_xz.iter().all(|v| v.is_finite()) {
            config.cam_right_xz
        } else {
            [0.0, 0.0]
        };

        Self {
            light_view_proj,
            sun_dir,
            right,
            up,
            fwd,
            snapped_center_xy: [fx, fy],
            focus_z: fz,
            half_x,
            half_y,
            back_dist,
            forward_dist,
            cam_right_xz,
            map_size,
        }
    }

    pub fn pcf_uv_radii(&self) -> [f32; 2] {
        let texel = 1.0 / self.map_size.max(1) as f32;
        let base_radius = SUN_SHADOW_PCF_RADIUS_TEXELS * texel;
        let min_half = self.half_x.min(self.half_y);
        [
            base_radius * (min_half / self.half_x),
            base_radius * (min_half / self.half_y),
        ]
    }

    pub fn uniforms(&self, config: &SunShadowConfig) -> SunShadowUniforms {
        let texel = 1.0 / self.map_size.max(1) as f32;
        let [radius_u, radius_v] = self.pcf_uv_radii();
        let softness = if config.sun_softness.is_finite() {
            config.sun_softness.clamp(0.0, 3.0)
        } else {
            DEFAULT_SUN_SOFTNESS
        };
        let depth_span = self.back_dist + self.forward_dist;
        let penumbra_scale_u = if softness > 0.0 {
            (softness * SUN_PCSS_PENUMBRA_PER_UNIT * depth_span) / (2.0 * self.half_x)
        } else {
            0.0
        };
        let min_half = self.half_x.min(self.half_y);
        let max_world_rad = SUN_PCSS_MAX_WORLD_RADIUS * softness.max(0.25);
        let max_texels = (16.0 + 10.0 * softness).min(SUN_PCSS_MAX_RADIUS_TEXELS);
        let max_uv_cap = (max_texels * texel) * (min_half / self.half_x);
        let max_penumbra_u = if softness > 0.0 {
            (max_world_rad / (2.0 * self.half_x))
                .min(max_uv_cap)
                .max(radius_u)
        } else {
            radius_u
        };
        SunShadowUniforms {
            light_view_proj: self.light_view_proj,
            sun_dir_intensity: [
                self.sun_dir[0],
                self.sun_dir[1],
                self.sun_dir[2],
                config.sun_intensity.max(0.0),
            ],
            sun_color_shadow: [
                config.sun_color[0].clamp(0.0, 1.0),
                config.sun_color[1].clamp(0.0, 1.0),
                config.sun_color[2].clamp(0.0, 1.0),
                config.sun_shadow_strength.clamp(0.0, 1.0),
            ],
            shadow_params: [1.0, texel, SUN_SHADOW_BASE_BIAS, SUN_SHADOW_SLOPE_BIAS],
            pcf_params: [radius_u, radius_v, penumbra_scale_u, max_penumbra_u],
        }
    }

    pub fn face_uniforms(&self) -> PointShadowFaceUniforms {
        PointShadowFaceUniforms {
            light_view_proj: self.light_view_proj,
            light_origin_radius: [self.sun_dir[0], self.sun_dir[1], self.sun_dir[2], 0.0],
            params: [
                self.cam_right_xz[0],
                POINT_SHADOW_ALPHA_CUTOFF,
                self.cam_right_xz[1],
                1.0,
            ],
        }
    }

    #[inline]
    pub fn intersects_aabb(&self, min: [f32; 3], max: [f32; 3]) -> bool {
        let c = [
            (min[0] + max[0]) * 0.5,
            (min[1] + max[1]) * 0.5,
            (min[2] + max[2]) * 0.5,
        ];
        let e = [
            (max[0] - min[0]) * 0.5,
            (max[1] - min[1]) * 0.5,
            (max[2] - min[2]) * 0.5,
        ];
        let rx =
            self.right[0].abs() * e[0] + self.right[1].abs() * e[1] + self.right[2].abs() * e[2];
        if (dot3(c, self.right) - self.snapped_center_xy[0]).abs() > self.half_x + rx {
            return false;
        }
        let ry = self.up[0].abs() * e[0] + self.up[1].abs() * e[1] + self.up[2].abs() * e[2];
        if (dot3(c, self.up) - self.snapped_center_xy[1]).abs() > self.half_y + ry {
            return false;
        }
        let rz = self.fwd[0].abs() * e[0] + self.fwd[1].abs() * e[1] + self.fwd[2].abs() * e[2];
        let cz = dot3(c, self.fwd);
        cz + rz >= self.focus_z - self.back_dist && cz - rz <= self.focus_z + self.forward_dist
    }

    #[inline]
    pub fn intersects_sphere(&self, center: [f32; 3], radius: f32) -> bool {
        let r = radius.max(0.0);
        if (dot3(center, self.right) - self.snapped_center_xy[0]).abs() > self.half_x + r {
            return false;
        }
        if (dot3(center, self.up) - self.snapped_center_xy[1]).abs() > self.half_y + r {
            return false;
        }
        let cz = dot3(center, self.fwd);
        cz + r >= self.focus_z - self.back_dist && cz - r <= self.focus_z + self.forward_dist
    }
}

struct SunShadowStorage {
    map_size: u32,
    _depth_texture: wgpu::Texture,
    depth_view: wgpu::TextureView,
    uniform_buffer: wgpu::Buffer,
    face_uniform_buffer: wgpu::Buffer,
    face_bind_group: wgpu::BindGroup,
}

impl Drop for SunShadowStorage {
    fn drop(&mut self) {
        self._depth_texture.destroy();
    }
}

impl SunShadowStorage {
    fn new(device: &wgpu::Device, face_bind_group_layout: &wgpu::BindGroupLayout) -> Self {
        let map_size = clamped_sun_shadow_map_size(device.limits().max_texture_dimension_2d);
        let depth_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Directional Sun Shadow Map"),
            size: wgpu::Extent3d {
                width: map_size,
                height: map_size,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let depth_view = depth_texture.create_view(&wgpu::TextureViewDescriptor::default());

        let disabled = SunShadowUniforms::disabled();
        let uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Directional Sun Shadow Uniform Buffer"),
            contents: bytemuck::bytes_of(&disabled),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let raw_face_size = core::mem::size_of::<PointShadowFaceUniforms>();
        let default_face = PointShadowFaceUniforms::default();
        let face_uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Directional Sun Shadow Face Uniform Buffer"),
            contents: bytemuck::bytes_of(&default_face),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let face_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Directional Sun Shadow Face Bind Group"),
            layout: face_bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &face_uniform_buffer,
                    offset: 0,
                    size: core::num::NonZeroU64::new(raw_face_size as u64),
                }),
            }],
        });

        Self {
            map_size,
            _depth_texture: depth_texture,
            depth_view,
            uniform_buffer,
            face_uniform_buffer,
            face_bind_group,
        }
    }
}

#[derive(Default)]
struct SunRenderScratch {
    single_runs: Vec<((bool, u32), core::ops::Range<u32>)>,
    multi_runs: Vec<(wgpu::BindGroup, core::ops::Range<u32>)>,
}

pub struct SunShadowMap {
    pipelines: Arc<OnceLock<PointShadowPipelines>>,
    storage: OnceLock<SunShadowStorage>,
    last_uniforms: Mutex<[u8; core::mem::size_of::<SunShadowUniforms>()]>,
    last_face: Mutex<[u8; core::mem::size_of::<PointShadowFaceUniforms>()]>,
    render_scratch: Mutex<SunRenderScratch>,
}

impl SunShadowMap {
    pub fn new(device: &wgpu::Device) -> Self {
        let map = Self::new_lazy(None);
        map.ensure_allocated(device);
        map
    }

    pub fn new_lazy(shared_pipelines: Option<Arc<OnceLock<PointShadowPipelines>>>) -> Self {
        Self {
            pipelines: shared_pipelines.unwrap_or_else(|| Arc::new(OnceLock::new())),
            storage: OnceLock::new(),
            last_uniforms: Mutex::new(bytemuck::cast(SunShadowUniforms::disabled())),
            last_face: Mutex::new(bytemuck::cast(PointShadowFaceUniforms::default())),
            render_scratch: Mutex::new(SunRenderScratch::default()),
        }
    }

    pub fn is_allocated(&self) -> bool {
        self.storage.get().is_some()
    }

    pub fn ensure_allocated(&self, device: &wgpu::Device) -> bool {
        let mut newly_allocated = false;
        self.storage.get_or_init(|| {
            newly_allocated = true;
            let pipelines = self
                .pipelines
                .get_or_init(|| PointShadowPipelines::new(device));
            SunShadowStorage::new(device, &pipelines.face_bind_group_layout)
        });
        newly_allocated
    }

    fn storage(&self) -> &SunShadowStorage {
        self.storage
            .get()
            .expect("SunShadowMap must be allocated before use")
    }

    fn pipelines(&self) -> &PointShadowPipelines {
        self.pipelines
            .get()
            .expect("SunShadowMap pipelines must be initialized before use")
    }

    pub fn uniform_buffer(&self) -> &wgpu::Buffer {
        &self.storage().uniform_buffer
    }

    pub fn depth_view(&self) -> &wgpu::TextureView {
        &self.storage().depth_view
    }

    pub fn map_size(&self) -> u32 {
        self.storage
            .get()
            .map_or(SUN_SHADOW_MAP_SIZE, |s| s.map_size)
    }

    fn write_uniforms(&self, queue: &wgpu::Queue, uniforms: &SunShadowUniforms) {
        let Some(storage) = self.storage.get() else {
            return;
        };
        let bytes = bytemuck::bytes_of(uniforms);
        let mut last = self.last_uniforms.lock().unwrap_or_else(|e| e.into_inner());
        if *last == bytes {
            return;
        }
        last.copy_from_slice(bytes);
        queue.write_buffer(&storage.uniform_buffer, 0, bytes);
    }

    fn write_face(&self, queue: &wgpu::Queue, face: &PointShadowFaceUniforms) {
        let storage = self.storage();
        let bytes = bytemuck::bytes_of(face);
        let mut last = self.last_face.lock().unwrap_or_else(|e| e.into_inner());
        if *last == bytes {
            return;
        }
        last.copy_from_slice(bytes);
        queue.write_buffer(&storage.face_uniform_buffer, 0, bytes);
    }

    pub fn upload_disabled(&self, queue: &wgpu::Queue) {
        self.write_uniforms(queue, &SunShadowUniforms::disabled());
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_myth2_tfl_with_bounds<'a>(
        &'a self,
        device: Option<&wgpu::Device>,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        config: &SunShadowConfig,
        terrain_mesh: &'a TerrainMesh,
        opaque_models: &[(&'a wgpu::BindGroup, &'a ModelMesh)],
        opaque_model_bounds: Option<&[([f32; 3], f32)]>,
        billboard_renderer: &'a BillboardRenderer,
        atlas: &'a TextureAtlas,
        team_atlas: Option<&'a TextureAtlas>,
        team_flag: u32,
        billboard_buf: &'a wgpu::Buffer,
        billboards: &[BillboardInstance],
        billboard_range: core::ops::Range<u32>,
    ) {
        self.render_myth2_tfl_with_terrain_vertices(
            device,
            queue,
            encoder,
            config,
            terrain_mesh,
            None,
            opaque_models,
            opaque_model_bounds,
            billboard_renderer,
            atlas,
            team_atlas,
            team_flag,
            billboard_buf,
            billboards,
            billboard_range,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_myth2_tfl_with_terrain_vertices<'a>(
        &'a self,
        device: Option<&wgpu::Device>,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        config: &SunShadowConfig,
        terrain_mesh: &'a TerrainMesh,
        terrain_vertices: Option<&'a wgpu::Buffer>,
        opaque_models: &[(&'a wgpu::BindGroup, &'a ModelMesh)],
        opaque_model_bounds: Option<&[([f32; 3], f32)]>,
        billboard_renderer: &'a BillboardRenderer,
        atlas: &'a TextureAtlas,
        team_atlas: Option<&'a TextureAtlas>,
        team_flag: u32,
        billboard_buf: &'a wgpu::Buffer,
        billboards: &[BillboardInstance],
        billboard_range: core::ops::Range<u32>,
    ) {
        if !config.is_active() {
            self.upload_disabled(queue);
            return;
        }
        if let Some(dev) = device {
            self.ensure_allocated(dev);
        }
        let storage = self.storage();
        let pipelines = self.pipelines();
        let map_size = storage.map_size;

        let frustum = SunShadowFrustum::build_with_map_size(config, map_size);
        let uniforms = frustum.uniforms(config);
        let face = frustum.face_uniforms();
        self.write_uniforms(queue, &uniforms);
        self.write_face(queue, &face);

        let is_caster = is_sun_shadow_caster_billboard;

        let clamped_end = billboard_range.end.min(billboards.len() as u32);
        let clamped_start = billboard_range.start.min(clamped_end);
        let clamped_range = clamped_start..clamped_end;

        let mut scratch = self
            .render_scratch
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        scratch.single_runs.clear();
        scratch.multi_runs.clear();

        if !clamped_range.is_empty() {
            if team_atlas.is_none() && atlas.shard_count() <= 1 {
                if billboards[clamped_range.start as usize..clamped_range.end as usize]
                    .iter()
                    .any(is_caster)
                {
                    scratch.single_runs.push(((false, 0), clamped_range));
                }
            } else if let Some(dev) = device {
                for_each_multi_shard_chunk(
                    billboards,
                    clamped_range,
                    team_atlas.is_some(),
                    team_flag,
                    is_caster,
                    |keys, range| {
                        let bg =
                            billboard_renderer.multi_shard_bind_group(dev, atlas, team_atlas, keys);
                        scratch.multi_runs.push((bg, range));
                    },
                );
            } else {
                let has_team = team_atlas.is_some();
                let mut cur_key: Option<(bool, u32)> = None;
                let mut run_start = 0u32;
                let mut run_end = 0u32;
                for idx in clamped_range {
                    let inst = &billboards[idx as usize];
                    if !is_caster(inst) {
                        continue;
                    }
                    let key = (
                        has_team && (inst.flags & team_flag) != 0,
                        inst.atlas_shard(),
                    );
                    match cur_key {
                        Some(prev) if prev == key && idx == run_end => {
                            run_end = idx + 1;
                        }
                        Some(prev) => {
                            scratch.single_runs.push((prev, run_start..run_end));
                            cur_key = Some(key);
                            run_start = idx;
                            run_end = idx + 1;
                        }
                        None => {
                            cur_key = Some(key);
                            run_start = idx;
                            run_end = idx + 1;
                        }
                    }
                }
                if let Some(prev) = cur_key {
                    scratch.single_runs.push((prev, run_start..run_end));
                }
            }
        }

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Directional Sun Shadow Pass"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &storage.depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            occlusion_query_set: None,
            timestamp_writes: None,
            multiview_mask: None,
        });

        let size_f = map_size as f32;
        pass.set_viewport(0.0, 0.0, size_f, size_f, 0.0, 1.0);
        pass.set_scissor_rect(0, 0, map_size, map_size);
        pass.set_bind_group(0, &storage.face_bind_group, &[0]);

        if terrain_mesh.num_indices > 0 {
            let terrain_vb = terrain_vertices.unwrap_or(&terrain_mesh.vertex_buffer);
            pass.set_pipeline(&pipelines.terrain_pipeline);
            pass.set_vertex_buffer(0, terrain_vb.slice(..));
            let chunks = terrain_mesh.shadow_chunks();
            if chunks.is_empty() {
                pass.set_index_buffer(
                    terrain_mesh.index_buffer.slice(..),
                    wgpu::IndexFormat::Uint32,
                );
                pass.draw_indexed(0..terrain_mesh.num_indices, 0, 0..1);
            } else {
                pass.set_index_buffer(
                    terrain_mesh.shadow_index_buffer().slice(..),
                    wgpu::IndexFormat::Uint32,
                );
                let mut run: Option<core::ops::Range<u32>> = None;
                for chunk in chunks {
                    if chunk.index_count == 0
                        || !frustum.intersects_aabb(
                            [chunk.min_x, chunk.min_y, chunk.min_z],
                            [chunk.max_x, chunk.max_y, chunk.max_z],
                        )
                    {
                        continue;
                    }
                    let start = chunk.index_start;
                    let end = start + chunk.index_count;
                    match run {
                        Some(ref mut prev) if prev.end == start => prev.end = end,
                        Some(prev) => {
                            pass.draw_indexed(prev, 0, 0..1);
                            run = Some(start..end);
                        }
                        None => run = Some(start..end),
                    }
                }
                if let Some(prev) = run {
                    pass.draw_indexed(prev, 0, 0..1);
                }
            }
        }

        if !opaque_models.is_empty() {
            let bounds = opaque_model_bounds.filter(|b| b.len() == opaque_models.len());
            let mut pipeline_bound = false;
            for (idx, &(model_bg, mesh)) in opaque_models.iter().enumerate() {
                if mesh.num_indices == 0 {
                    continue;
                }
                if let Some(bounds) = bounds {
                    let (center, radius) = bounds[idx];
                    if !frustum.intersects_sphere(center, radius) {
                        continue;
                    }
                }
                if !pipeline_bound {
                    pass.set_pipeline(&pipelines.model_pipeline);
                    pass.set_bind_group(1, &pipelines.empty_bind_group, &[]);
                    pipeline_bound = true;
                }
                pass.set_bind_group(2, model_bg, &[]);
                pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
                pass.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                draw_opaque_model_ranges(&mut pass, mesh);
            }
        }

        if !scratch.multi_runs.is_empty() {
            pass.set_pipeline(&pipelines.billboard_multi_pipeline);
            pass.set_vertex_buffer(0, billboard_buf.slice(..));
            for (tex_bg, range) in &scratch.multi_runs {
                pass.set_bind_group(1, tex_bg, &[]);
                pass.draw(0..6, range.clone());
            }
        } else if !scratch.single_runs.is_empty() {
            let bg_for = |(is_team, shard): (bool, u32)| match (is_team, team_atlas) {
                (true, Some(t)) => t.shard_bind_group(shard),
                _ => atlas.shard_bind_group(shard),
            };
            pass.set_pipeline(&pipelines.billboard_single_pipeline);
            pass.set_vertex_buffer(0, billboard_buf.slice(..));
            for &(key, ref range) in &scratch.single_runs {
                pass.set_bind_group(1, bg_for(key), &[]);
                pass.draw(0..6, range.clone());
            }
        }

        drop(pass);
        scratch.multi_runs.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mul_mat4_vec4(m: [[f32; 4]; 4], v: [f32; 4]) -> [f32; 4] {
        [
            m[0][0] * v[0] + m[1][0] * v[1] + m[2][0] * v[2] + m[3][0] * v[3],
            m[0][1] * v[0] + m[1][1] * v[1] + m[2][1] * v[2] + m[3][1] * v[3],
            m[0][2] * v[0] + m[1][2] * v[1] + m[2][2] * v[2] + m[3][2] * v[3],
            m[0][3] * v[0] + m[1][3] * v[1] + m[2][3] * v[2] + m[3][3] * v[3],
        ]
    }

    #[test]
    fn sun_shadow_uniforms_size_and_wgsl_parity() {
        assert_eq!(core::mem::size_of::<SunShadowUniforms>(), 128);
        assert_eq!(core::mem::size_of::<SunShadowUniforms>() % 16, 0);

        let scene_module = naga::front::wgsl::parse_str(crate::SCENE_UNIFORMS_WGSL).unwrap();
        let wgsl_size = scene_module
            .types
            .iter()
            .find(|(_, t)| t.name.as_deref() == Some("SunShadowUniforms"))
            .map(|(_, t)| t.inner.size(scene_module.to_ctx()) as usize)
            .expect("missing SunShadowUniforms in scene_uniforms.wgsl");
        assert_eq!(wgsl_size, core::mem::size_of::<SunShadowUniforms>());
    }

    #[test]
    fn ortho_frustum_maps_depth_and_snaps_to_texels() {
        let sun_dir = mandrake_view::water::light_from_angles(14.0, -134.3);
        let base_cfg = SunShadowConfig {
            sun_dir,
            sun_color: [1.0, 0.56, 0.24],
            sun_intensity: 0.65,
            sun_shadow_strength: 0.60,
            sun_softness: DEFAULT_SUN_SOFTNESS,
            focus: [12.3, 1.5, -8.7],
            half_x: 26.0,
            half_y: 12.0,
            cam_right_xz: [0.0, 0.0],
        };
        let f0 = SunShadowFrustum::build(&base_cfg);

        let p_sun = [
            base_cfg.focus[0] + sun_dir[0] * 10.0,
            base_cfg.focus[1] + sun_dir[1] * 10.0,
            base_cfg.focus[2] + sun_dir[2] * 10.0,
        ];
        let p_mid = base_cfg.focus;
        let p_shadow = [
            base_cfg.focus[0] - sun_dir[0] * 10.0,
            base_cfg.focus[1] - sun_dir[1] * 10.0,
            base_cfg.focus[2] - sun_dir[2] * 10.0,
        ];
        let c_sun = mul_mat4_vec4(f0.light_view_proj, [p_sun[0], p_sun[1], p_sun[2], 1.0]);
        let c_mid = mul_mat4_vec4(f0.light_view_proj, [p_mid[0], p_mid[1], p_mid[2], 1.0]);
        let c_shadow = mul_mat4_vec4(
            f0.light_view_proj,
            [p_shadow[0], p_shadow[1], p_shadow[2], 1.0],
        );
        assert!(
            c_sun[2] > 0.0 && c_sun[2] < c_mid[2] && c_mid[2] < c_shadow[2] && c_shadow[2] < 1.0
        );
        assert!((c_sun[0] - c_mid[0]).abs() < 1e-5);
        assert!((c_sun[1] - c_mid[1]).abs() < 1e-5);

        let world_pt = [15.25, 2.0, -6.4];
        let clip0 = mul_mat4_vec4(
            f0.light_view_proj,
            [world_pt[0], world_pt[1], world_pt[2], 1.0],
        );
        let uv0 = [clip0[0] * 0.5 + 0.5, 0.5 - clip0[1] * 0.5];

        let mut moved_cfg = base_cfg;
        moved_cfg.focus = [
            base_cfg.focus[0] + 0.37,
            base_cfg.focus[1],
            base_cfg.focus[2] - 0.61,
        ];
        let f1 = SunShadowFrustum::build(&moved_cfg);
        let clip1 = mul_mat4_vec4(
            f1.light_view_proj,
            [world_pt[0], world_pt[1], world_pt[2], 1.0],
        );
        let uv1 = [clip1[0] * 0.5 + 0.5, 0.5 - clip1[1] * 0.5];

        let du_texels = (uv1[0] - uv0[0]) * SUN_SHADOW_MAP_SIZE as f32;
        let dv_texels = (uv1[1] - uv0[1]) * SUN_SHADOW_MAP_SIZE as f32;
        assert!(
            (du_texels - du_texels.round()).abs() < 1e-3,
            "u shift must be an integer texel count: {du_texels}"
        );
        assert!(
            (dv_texels - dv_texels.round()).abs() < 1e-3,
            "v shift must be an integer texel count: {dv_texels}"
        );
    }

    #[test]
    fn gpu_directional_sun_casts_longer_shadow_at_low_elevation_and_zero_when_disabled() {
        fn block_on<F: core::future::Future>(f: F) -> F::Output {
            let mut f = core::pin::pin!(f);
            let waker = core::task::Waker::noop();
            let mut cx = core::task::Context::from_waker(waker);
            loop {
                match f.as_mut().poll(&mut cx) {
                    core::task::Poll::Ready(v) => return v,
                    core::task::Poll::Pending => std::thread::yield_now(),
                }
            }
        }

        let instance = wgpu::Instance::default();
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .ok()
        .or_else(|| {
            block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                force_fallback_adapter: true,
                ..Default::default()
            }))
            .ok()
        });
        let Some(adapter) = adapter else {
            return;
        };
        let Ok((device, queue)) =
            block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        else {
            return;
        };

        let size = (128u32, 128u32);
        let config = crate::RenderPipelineConfig {
            width: size.0,
            height: size.1,
            target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };
        let mut terrain_renderer = crate::TerrainRenderer::new(&device, &queue, &config);
        let mut billboard_renderer = crate::BillboardRenderer::new(&device, &queue, &config);

        let terrain_mesh = TerrainMesh::create_grid(&device, 48, 48, 1.0, |_, _| 0.0);

        let solid_img = image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 255, 255, 255]));
        let sprite_atlas = crate::create_atlas_from_images(
            &device,
            &queue,
            &billboard_renderer.texture_bind_group_layout,
            &[solid_img],
        );
        let frame = sprite_atlas.frame(0).expect("solid frame");
        let caster = BillboardInstance {
            position: [0.0, 0.0, 0.0],
            flags: 0,
            size: [2.0, 3.0],
            uv_min: frame.uv_min,
            uv_max: frame.uv_max,
            tint: [1.0, 1.0, 1.0, 1.0],
            anchor: [0.5, 1.0],
            media: [0.0; 4],
            shade_kpqr: [1.0, 0.0, 0.0, 0.0],
            shade_xyz: [0.0, 0.0, 0.0, frame.layer as f32],
        };
        let billboards = [caster];
        let billboard_buf = billboard_renderer.upload_instances(&device, &queue, &billboards);

        let view = mandrake_view::camera::Mat4::look_at_rh(
            [0.0, 26.0, 0.001],
            [0.0, 0.0, 0.0],
            [0.0, 0.0, -1.0],
        );
        let proj =
            mandrake_view::camera::Mat4::perspective_rh_zo(55.0f32.to_radians(), 1.0, 0.5, 100.0);
        let vp = proj.mul_mat4(&view);

        let uniforms = crate::SceneUniforms {
            view_proj: vp.to_cols_array_2d(),
            camera_pos: [0.0, 26.0, 0.001, 1.0],
            ..Default::default()
        };
        terrain_renderer.update_uniforms(&queue, &uniforms);

        let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Sun Shadow Test Depth"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let render_frame = |terrain_renderer: &mut crate::TerrainRenderer,
                            sun_map: &SunShadowMap,
                            sun_cfg: Option<&SunShadowConfig>|
         -> Vec<u8> {
            if let Some(cfg) = sun_cfg
                && cfg.is_active()
                && sun_map.ensure_allocated(&device)
            {
                terrain_renderer.attach_sun_shadow_map(&device, sun_map);
            }
            let target =
                crate::interface_scale::OffscreenTarget::new(&device, config.target_format, size);
            let mut encoder = device.create_command_encoder(&Default::default());
            if let Some(cfg) = sun_cfg {
                sun_map.render_myth2_tfl_with_bounds(
                    Some(&device),
                    &queue,
                    &mut encoder,
                    cfg,
                    &terrain_mesh,
                    &[],
                    None,
                    &billboard_renderer,
                    &sprite_atlas,
                    None,
                    0,
                    &billboard_buf,
                    &billboards,
                    0..1,
                );
            } else {
                sun_map.upload_disabled(&queue);
            }
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Sun Shadow Terrain Pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        depth_slice: None,
                        view: &target.view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    occlusion_query_set: None,
                    timestamp_writes: None,
                    multiview_mask: None,
                });
                terrain_renderer.render_terrain(&mut pass, &terrain_mesh, None);
            }
            queue.submit(Some(encoder.finish()));
            target.read(&device, &queue)
        };

        let sun_map = SunShadowMap::new_lazy(None);
        let disabled_none = render_frame(&mut terrain_renderer, &sun_map, None);
        assert!(!sun_map.is_allocated());

        let zero_cfg = SunShadowConfig {
            sun_dir: mandrake_view::water::light_from_angles(14.0, 0.0),
            sun_color: [1.0, 0.8, 0.6],
            sun_intensity: 0.0,
            sun_shadow_strength: 0.0,
            sun_softness: DEFAULT_SUN_SOFTNESS,
            focus: [0.0, 0.0, 0.0],
            half_x: 24.0,
            half_y: 14.0,
            cam_right_xz: [0.0, 0.0],
        };
        let disabled_zero = render_frame(&mut terrain_renderer, &sun_map, Some(&zero_cfg));
        assert!(!sun_map.is_allocated());
        assert_eq!(disabled_none, disabled_zero);

        let low_cfg = SunShadowConfig {
            sun_dir: mandrake_view::water::light_from_angles(14.0, 0.0),
            sun_color: [1.0, 0.7, 0.4],
            sun_intensity: 0.2,
            sun_shadow_strength: 0.65,
            sun_softness: DEFAULT_SUN_SOFTNESS,
            focus: [0.0, 0.0, 0.0],
            half_x: 24.0,
            half_y: 14.0,
            cam_right_xz: [0.0, 0.0],
        };
        let low_pixels = render_frame(&mut terrain_renderer, &sun_map, Some(&low_cfg));
        assert!(sun_map.is_allocated());

        let high_cfg = SunShadowConfig {
            sun_dir: mandrake_view::water::light_from_angles(45.0, 0.0),
            ..low_cfg
        };
        let high_pixels = render_frame(&mut terrain_renderer, &sun_map, Some(&high_cfg));

        let sample_luma = |rgba: &[u8], pos: [f32; 3]| -> f32 {
            let ndc = vp.transform_point3(pos);
            let px = ((ndc[0] * 0.5 + 0.5) * size.0 as f32).clamp(0.0, (size.0 - 1) as f32) as u32;
            let py = ((0.5 - ndc[1] * 0.5) * size.1 as f32).clamp(0.0, (size.1 - 1) as f32) as u32;
            let idx = ((py * size.0 + px) * 4) as usize;
            (f32::from(rgba[idx]) + f32::from(rgba[idx + 1]) + f32::from(rgba[idx + 2]))
                / (3.0 * 255.0)
        };

        let lit_open_low = sample_luma(&low_pixels, [0.0, 0.0, 6.0]);
        let near_shadow_low = sample_luma(&low_pixels, [1.5, 0.0, 0.0]);
        let far_shadow_low = sample_luma(&low_pixels, [6.5, 0.0, 0.0]);

        let lit_open_high = sample_luma(&high_pixels, [0.0, 0.0, 6.0]);
        let near_shadow_high = sample_luma(&high_pixels, [1.5, 0.0, 0.0]);
        let far_shadow_high = sample_luma(&high_pixels, [6.5, 0.0, 0.0]);

        assert!(
            near_shadow_low < lit_open_low * 0.6,
            "14 deg near point must be shadowed: near={near_shadow_low} open={lit_open_low}"
        );
        assert!(
            far_shadow_low < lit_open_low * 0.6,
            "14 deg far point must be shadowed: far={far_shadow_low} open={lit_open_low}"
        );
        assert!(
            near_shadow_high < lit_open_high * 0.6,
            "45 deg near point must be shadowed: near={near_shadow_high} open={lit_open_high}"
        );
        assert!(
            far_shadow_high > lit_open_high * 0.9,
            "45 deg far point must be unshadowed (shorter shadow): far={far_shadow_high} open={lit_open_high}"
        );

        let disabled_after = render_frame(&mut terrain_renderer, &sun_map, None);
        assert_eq!(disabled_after, disabled_none);
    }

    #[test]
    fn camera_fitted_bounds_are_asymmetric_at_low_sun_and_snap_stably() {
        let sun_dir = mandrake_view::water::light_from_angles(14.0, -134.3);
        let cam =
            mandrake_view::camera::Camera::from_myth_observer([10.0, 9.5, -12.0], 1.57, -0.5, 0.0);
        let bounds = sun_shadow_bounds_for_camera(&cam, 16.0 / 9.0, sun_dir);
        assert!(
            bounds.half_y < bounds.half_x,
            "expected half_y < half_x at 14 deg elevation, got half_x={} half_y={}",
            bounds.half_x,
            bounds.half_y
        );
        assert!(bounds.half_x <= SUN_SHADOW_MAX_HALF_EXTENT);
        assert!(bounds.half_y >= SUN_SHADOW_MIN_HALF_Y);

        let mut panned = cam.clone();
        panned.target[0] += 0.13;
        panned.target[2] -= 0.09;
        let bounds_panned = sun_shadow_bounds_for_camera(&panned, 16.0 / 9.0, sun_dir);
        assert_eq!(bounds.half_x, bounds_panned.half_x);
        assert_eq!(bounds.half_y, bounds_panned.half_y);

        let cfg0 = SunShadowConfig {
            sun_dir,
            sun_color: [1.0, 0.6, 0.3],
            sun_intensity: 0.5,
            sun_shadow_strength: 0.5,
            sun_softness: DEFAULT_SUN_SOFTNESS,
            focus: bounds.focus,
            half_x: bounds.half_x,
            half_y: bounds.half_y,
            cam_right_xz: bounds.cam_right_xz,
        };
        let cfg1 = SunShadowConfig {
            focus: bounds_panned.focus,
            half_x: bounds_panned.half_x,
            half_y: bounds_panned.half_y,
            cam_right_xz: bounds_panned.cam_right_xz,
            ..cfg0
        };
        let f0 = SunShadowFrustum::build(&cfg0);
        let f1 = SunShadowFrustum::build(&cfg1);

        let pt = [cam.target[0], cam.target[1], cam.target[2], 1.0];
        let c0 = mul_mat4_vec4(f0.light_view_proj, pt);
        let c1 = mul_mat4_vec4(f1.light_view_proj, pt);
        let du = ((c1[0] - c0[0]) * 0.5) * SUN_SHADOW_MAP_SIZE as f32;
        let dv = ((c0[1] - c1[1]) * 0.5) * SUN_SHADOW_MAP_SIZE as f32;
        assert!(
            (du - du.round()).abs() < 1e-3,
            "asymmetric u shift must be integer texels: {du}"
        );
        assert!(
            (dv - dv.round()).abs() < 1e-3,
            "asymmetric v shift must be integer texels: {dv}"
        );

        let (cmin, cmax) = bounds.caster_xz_bounds(sun_dir);
        assert!(cmin[0] <= bounds.ground_xz_min[0]);
        assert!(cmax[0] >= bounds.ground_xz_max[0]);
        assert!(cmin[1] <= bounds.ground_xz_min[1]);
        assert!(cmax[1] >= bounds.ground_xz_max[1]);
        let reach =
            (SUN_SHADOW_MAX_CASTER_HEIGHT / sun_dir[1].max(0.08)).min(SUN_SHADOW_MAX_CASTER_REACH);
        let sun_side_x = bounds.ground_xz_min[0] + sun_dir[0] * reach;
        let sun_side_z = bounds.ground_xz_min[1] + sun_dir[2] * reach;
        assert!(sun_side_x >= cmin[0] && sun_side_x <= cmax[0]);
        assert!(sun_side_z >= cmin[1] && sun_side_z <= cmax[1]);
    }

    #[test]
    fn asymmetric_frustum_culling_respects_independent_half_extents() {
        let sun_dir = [0.0, 0.0, 1.0];
        let cfg = SunShadowConfig {
            sun_dir,
            sun_color: [1.0, 1.0, 1.0],
            sun_intensity: 0.5,
            sun_shadow_strength: 0.5,
            sun_softness: DEFAULT_SUN_SOFTNESS,
            focus: [0.0, 0.0, 0.0],
            half_x: 24.0,
            half_y: 10.0,
            cam_right_xz: [0.0, 0.0],
        };
        let f = SunShadowFrustum::build(&cfg);

        assert!(f.intersects_aabb([18.0, -1.0, -1.0], [20.0, 1.0, 1.0]));
        assert!(!f.intersects_aabb([26.0, -1.0, -1.0], [28.0, 1.0, 1.0]));
        assert!(f.intersects_aabb([-1.0, 7.0, -1.0], [1.0, 9.0, 1.0]));
        assert!(!f.intersects_aabb([-1.0, 12.0, -1.0], [1.0, 14.0, 1.0]));

        assert!(f.intersects_sphere([20.0, 0.0, 0.0], 1.0));
        assert!(!f.intersects_sphere([26.0, 0.0, 0.0], 1.0));
        assert!(f.intersects_sphere([0.0, 8.0, 0.0], 1.0));
        assert!(!f.intersects_sphere([0.0, 12.0, 0.0], 1.0));
    }

    #[test]
    fn camera_horizontal_right_matches_view_proj_row0_and_packs_into_face_uniforms() {
        for facing in [0.0f32, 0.7, 1.57, 2.4, -1.1, core::f32::consts::PI] {
            let cam = mandrake_view::camera::Camera::from_myth_observer(
                [10.0, 9.5, -12.0],
                facing,
                -0.45,
                0.0,
            );
            let right_xz = camera_horizontal_right_xz(&cam);
            let vp = cam.view_proj_matrix(16.0 / 9.0);
            let vp_rx = vp.cols[0][0];
            let vp_rz = vp.cols[2][0];
            let vp_len = (vp_rx * vp_rx + vp_rz * vp_rz).sqrt();
            assert!((right_xz[0] - vp_rx / vp_len).abs() < 1e-5);
            assert!((right_xz[1] - vp_rz / vp_len).abs() < 1e-5);

            let sun_dir = mandrake_view::water::light_from_angles(14.0, -134.3);
            let bounds = sun_shadow_bounds_for_camera(&cam, 16.0 / 9.0, sun_dir);
            assert_eq!(bounds.cam_right_xz, right_xz);

            let cfg = SunShadowConfig {
                sun_dir,
                sun_color: [1.0, 0.8, 0.6],
                sun_intensity: 0.5,
                sun_shadow_strength: 0.6,
                sun_softness: DEFAULT_SUN_SOFTNESS,
                focus: bounds.focus,
                half_x: bounds.half_x,
                half_y: bounds.half_y,
                cam_right_xz: bounds.cam_right_xz,
            };
            let face = SunShadowFrustum::build(&cfg).face_uniforms();
            assert_eq!(
                face.params,
                [right_xz[0], POINT_SHADOW_ALPHA_CUTOFF, right_xz[1], 1.0]
            );
        }
    }

    #[test]
    fn gpu_asymmetric_billboard_shadow_is_not_mirrored_front_lit_back_lit_or_flipped() {
        fn block_on<F: core::future::Future>(f: F) -> F::Output {
            let mut f = core::pin::pin!(f);
            let waker = core::task::Waker::noop();
            let mut cx = core::task::Context::from_waker(waker);
            loop {
                match f.as_mut().poll(&mut cx) {
                    core::task::Poll::Ready(v) => return v,
                    core::task::Poll::Pending => std::thread::yield_now(),
                }
            }
        }

        let instance = wgpu::Instance::default();
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .ok()
        .or_else(|| {
            block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                force_fallback_adapter: true,
                ..Default::default()
            }))
            .ok()
        });
        let Some(adapter) = adapter else {
            return;
        };
        let Ok((device, queue)) =
            block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        else {
            return;
        };

        let size = (128u32, 128u32);
        let config = crate::RenderPipelineConfig {
            width: size.0,
            height: size.1,
            target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };
        let mut terrain_renderer = crate::TerrainRenderer::new(&device, &queue, &config);
        let mut billboard_renderer = crate::BillboardRenderer::new(&device, &queue, &config);
        let terrain_mesh = TerrainMesh::create_grid(&device, 48, 48, 1.0, |_, _| 0.0);

        let mut asym_img = image::RgbaImage::new(16, 16);
        for y in 0..16 {
            for x in 0..16 {
                let px = if x < 8 {
                    image::Rgba([255, 255, 255, 255])
                } else {
                    image::Rgba([0, 0, 0, 0])
                };
                asym_img.put_pixel(x, y, px);
            }
        }
        let sprite_atlas = crate::create_atlas_from_images(
            &device,
            &queue,
            &billboard_renderer.texture_bind_group_layout,
            &[asym_img],
        );
        let frame = sprite_atlas.frame(0).expect("asymmetric frame");

        let cam = mandrake_view::camera::Camera::new([0.0, 0.0, 0.0], 20.0, 0.0, 0.7);
        let cam_right_xz = camera_horizontal_right_xz(&cam);
        assert!(
            (cam_right_xz[0] - 1.0).abs() < 1e-5 && cam_right_xz[1].abs() < 1e-5,
            "expected +X screen-right, got {cam_right_xz:?}"
        );
        let vp = cam.view_proj_matrix(1.0);
        let eye = cam.eye_position();
        let uniforms = crate::SceneUniforms {
            view_proj: vp.to_cols_array_2d(),
            camera_pos: [eye[0], eye[1], eye[2], 1.0],
            ..Default::default()
        };
        terrain_renderer.update_uniforms(&queue, &uniforms);

        let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Asymmetric Sun Shadow Test Depth"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let sun_map = SunShadowMap::new(&device);
        terrain_renderer.attach_sun_shadow_map(&device, &sun_map);

        let sample_luma = |rgba: &[u8], pos: [f32; 3]| -> f32 {
            let ndc = vp.transform_point3(pos);
            let px = ((ndc[0] * 0.5 + 0.5) * size.0 as f32).clamp(0.0, (size.0 - 1) as f32) as u32;
            let py = ((0.5 - ndc[1] * 0.5) * size.1 as f32).clamp(0.0, (size.1 - 1) as f32) as u32;
            let idx = ((py * size.0 + px) * 4) as usize;
            (f32::from(rgba[idx]) + f32::from(rgba[idx + 1]) + f32::from(rgba[idx + 2]))
                / (3.0 * 255.0)
        };

        let render_case = |billboard_renderer: &mut crate::BillboardRenderer,
                           sun_dir: [f32; 3],
                           flags: u32|
         -> Vec<u8> {
            let caster = BillboardInstance {
                position: [0.0, 0.0, 0.0],
                flags,
                size: [4.0, 4.0],
                uv_min: frame.uv_min,
                uv_max: frame.uv_max,
                tint: [1.0, 1.0, 1.0, 1.0],
                anchor: [0.5, 1.0],
                media: [0.0; 4],
                shade_kpqr: [1.0, 0.0, 0.0, 0.0],
                shade_xyz: [0.0, 0.0, 0.0, frame.layer as f32],
            };
            let billboards = [caster];
            let billboard_buf = billboard_renderer.upload_instances(&device, &queue, &billboards);
            let sun_cfg = SunShadowConfig {
                sun_dir,
                sun_color: [1.0, 0.8, 0.6],
                sun_intensity: 0.25,
                sun_shadow_strength: 0.70,
                sun_softness: DEFAULT_SUN_SOFTNESS,
                focus: [0.0, 0.0, 0.0],
                half_x: 16.0,
                half_y: 16.0,
                cam_right_xz,
            };
            let target =
                crate::interface_scale::OffscreenTarget::new(&device, config.target_format, size);
            let mut encoder = device.create_command_encoder(&Default::default());
            sun_map.render_myth2_tfl_with_bounds(
                Some(&device),
                &queue,
                &mut encoder,
                &sun_cfg,
                &terrain_mesh,
                &[],
                None,
                billboard_renderer,
                &sprite_atlas,
                None,
                0,
                &billboard_buf,
                &billboards,
                0..1,
            );
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Asymmetric Sun Shadow Terrain Pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        depth_slice: None,
                        view: &target.view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    occlusion_query_set: None,
                    timestamp_writes: None,
                    multiview_mask: None,
                });
                terrain_renderer.render_terrain(&mut pass, &terrain_mesh, None);
            }
            queue.submit(Some(encoder.finish()));
            target.read(&device, &queue)
        };

        let front_sun = normalize3([0.0, 0.5, 1.0], [0.0, 1.0, 0.0]);
        let back_sun = normalize3([0.0, 0.5, -1.0], [0.0, 1.0, 0.0]);

        let front_unflipped = render_case(&mut billboard_renderer, front_sun, 0);
        let open_f = sample_luma(&front_unflipped, [6.0, 0.0, 0.0]);
        let left_f = sample_luma(&front_unflipped, [-1.0, 0.0, -3.0]);
        let right_f = sample_luma(&front_unflipped, [1.0, 0.0, -3.0]);
        assert!(
            left_f < open_f * 0.65 && right_f > open_f * 0.90,
            "front-lit unflipped shadow must fall on screen-left (-X): left={left_f} right={right_f} open={open_f}"
        );

        let back_unflipped = render_case(&mut billboard_renderer, back_sun, 0);
        let open_b = sample_luma(&back_unflipped, [6.0, 0.0, 0.0]);
        let left_b = sample_luma(&back_unflipped, [-1.0, 0.0, 3.0]);
        let right_b = sample_luma(&back_unflipped, [1.0, 0.0, 3.0]);
        assert!(
            left_b < open_b * 0.65 && right_b > open_b * 0.90,
            "back-lit unflipped shadow must stay on screen-left (-X): left={left_b} right={right_b} open={open_b}"
        );

        let front_flipped = render_case(
            &mut billboard_renderer,
            front_sun,
            mandrake_view::billboard::BILLBOARD_FLAG_FLIP_X,
        );
        let open_ff = sample_luma(&front_flipped, [6.0, 0.0, 0.0]);
        let left_ff = sample_luma(&front_flipped, [-1.0, 0.0, -3.0]);
        let right_ff = sample_luma(&front_flipped, [1.0, 0.0, -3.0]);
        assert!(
            right_ff < open_ff * 0.65 && left_ff > open_ff * 0.90,
            "front-lit FLIP_X shadow must fall on screen-right (+X): left={left_ff} right={right_ff} open={open_ff}"
        );

        let back_flipped = render_case(
            &mut billboard_renderer,
            back_sun,
            mandrake_view::billboard::BILLBOARD_FLAG_FLIP_X,
        );
        let open_bf = sample_luma(&back_flipped, [6.0, 0.0, 0.0]);
        let left_bf = sample_luma(&back_flipped, [-1.0, 0.0, 3.0]);
        let right_bf = sample_luma(&back_flipped, [1.0, 0.0, 3.0]);
        assert!(
            right_bf < open_bf * 0.65 && left_bf > open_bf * 0.90,
            "back-lit FLIP_X shadow must stay on screen-right (+X): left={left_bf} right={right_bf} open={open_bf}"
        );
    }

    #[test]
    fn isotropic_pcf_uv_radii_equalize_world_blur_across_asymmetric_frustums() {
        let sun_dir = mandrake_view::water::light_from_angles(14.0, -134.3);
        let asym_cfg = SunShadowConfig {
            sun_dir,
            sun_color: [1.0, 0.7, 0.4],
            sun_intensity: 0.5,
            sun_shadow_strength: 0.6,
            sun_softness: DEFAULT_SUN_SOFTNESS,
            focus: [0.0, 0.0, 0.0],
            half_x: 46.0,
            half_y: 8.0,
            cam_right_xz: [1.0, 0.0],
        };
        let frustum = SunShadowFrustum::build_with_map_size(&asym_cfg, 2048);
        let u = frustum.uniforms(&asym_cfg);
        let [ru, rv] = frustum.pcf_uv_radii();
        assert_eq!(u.pcf_params[0], ru);
        assert_eq!(u.pcf_params[1], rv);
        assert!((u.shadow_params[1] - 1.0 / 2048.0).abs() < 1e-8);

        let world_blur_x = ru * (2.0 * asym_cfg.half_x);
        let world_blur_y = rv * (2.0 * asym_cfg.half_y);
        assert!(
            (world_blur_x - world_blur_y).abs() < 1e-6,
            "world PCF blur must be isotropic: x={world_blur_x} y={world_blur_y}"
        );
        assert!(
            (rv / ru - (asym_cfg.half_x / asym_cfg.half_y)).abs() < 1e-4,
            "UV radius ratio must invert extent ratio: ru={ru} rv={rv}"
        );

        let sym_cfg = SunShadowConfig {
            half_x: 20.0,
            half_y: 20.0,
            ..asym_cfg
        };
        let sym = SunShadowFrustum::build_with_map_size(&sym_cfg, 4096);
        let [su, sv] = sym.pcf_uv_radii();
        let expected = SUN_SHADOW_PCF_RADIUS_TEXELS / 4096.0;
        assert!((su - expected).abs() < 1e-8);
        assert!((sv - expected).abs() < 1e-8);
    }

    #[test]
    fn hilly_terrain_stays_inside_low_sun_ndc_y_bounds() {
        let sun_dir = mandrake_view::water::light_from_angles(14.0, -134.3);
        let cam =
            mandrake_view::camera::Camera::from_myth_observer([10.0, 9.5, -12.0], 1.57, -0.5, 0.0);
        let bounds = sun_shadow_bounds_for_camera(&cam, 16.0 / 9.0, sun_dir);
        let cfg = SunShadowConfig {
            sun_dir,
            sun_color: [1.0, 0.8, 0.6],
            sun_intensity: 0.5,
            sun_shadow_strength: 0.6,
            sun_softness: DEFAULT_SUN_SOFTNESS,
            focus: bounds.focus,
            half_x: bounds.half_x,
            half_y: bounds.half_y,
            cam_right_xz: bounds.cam_right_xz,
        };
        let frustum = SunShadowFrustum::build(&cfg);

        for dy in [-11.0f32, 0.0, 12.0, 15.0] {
            let p = [cam.target[0], cam.target[1] + dy, cam.target[2], 1.0];
            let clip = mul_mat4_vec4(frustum.light_view_proj, p);
            let ndc_y = clip[1] / clip[3];
            assert!(
                ndc_y.abs() <= 1.0,
                "hilly point dy={dy} clipped out of ndc.y: {ndc_y}"
            );
        }

        let cliff_bounds =
            sun_shadow_bounds_for_camera_with_height(&cam, 16.0 / 9.0, sun_dir, |x, _| {
                if x > cam.target[0] {
                    cam.target[1] + 24.0
                } else {
                    cam.target[1] - 10.0
                }
            });
        let cliff_cfg = SunShadowConfig {
            focus: cliff_bounds.focus,
            half_x: cliff_bounds.half_x,
            half_y: cliff_bounds.half_y,
            ..cfg
        };
        let cliff_frustum = SunShadowFrustum::build(&cliff_cfg);
        let high_clip = mul_mat4_vec4(
            cliff_frustum.light_view_proj,
            [
                cam.target[0] + 4.0,
                cam.target[1] + 24.0,
                cam.target[2],
                1.0,
            ],
        );
        assert!(
            (high_clip[1] / high_clip[3]).abs() <= 1.0,
            "sampled 24-cell cliff must stay inside ndc.y: {}",
            high_clip[1] / high_clip[3]
        );
    }

    #[test]
    fn gpu_clamped_sun_shadow_map_size_propagates_to_storage_and_pass() {
        assert_eq!(clamped_sun_shadow_map_size(0), 1);
        assert_eq!(clamped_sun_shadow_map_size(1024), 1024);
        assert_eq!(clamped_sun_shadow_map_size(16384), SUN_SHADOW_MAP_SIZE);

        fn block_on<F: core::future::Future>(f: F) -> F::Output {
            let mut f = core::pin::pin!(f);
            let waker = core::task::Waker::noop();
            let mut cx = core::task::Context::from_waker(waker);
            loop {
                match f.as_mut().poll(&mut cx) {
                    core::task::Poll::Ready(v) => return v,
                    core::task::Poll::Pending => std::thread::yield_now(),
                }
            }
        }

        let instance = wgpu::Instance::default();
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .ok()
        .or_else(|| {
            block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                force_fallback_adapter: true,
                ..Default::default()
            }))
            .ok()
        });
        let Some(adapter) = adapter else {
            return;
        };
        let mut limits = wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits());
        let cap = 1024u32.min(adapter.limits().max_texture_dimension_2d);
        limits.max_texture_dimension_2d = cap;
        let Ok((device, queue)) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("Clamped Sun Shadow Device"),
            required_limits: limits,
            ..Default::default()
        })) else {
            return;
        };

        let sun_map = SunShadowMap::new(&device);
        assert_eq!(sun_map.map_size(), cap);
        assert_eq!(sun_map.storage()._depth_texture.width(), cap);
        assert_eq!(sun_map.storage()._depth_texture.height(), cap);

        let config = crate::RenderPipelineConfig {
            width: 64,
            height: 64,
            target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };
        let billboard_renderer = crate::BillboardRenderer::new(&device, &queue, &config);
        let terrain_mesh = TerrainMesh::create_grid(&device, 16, 16, 1.0, |_, _| 0.0);
        let solid_img = image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 255, 255, 255]));
        let atlas = crate::create_atlas_from_images(
            &device,
            &queue,
            &billboard_renderer.texture_bind_group_layout,
            &[solid_img],
        );
        let empty_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Empty Billboards"),
            size: core::mem::size_of::<BillboardInstance>() as u64,
            usage: wgpu::BufferUsages::VERTEX,
            mapped_at_creation: false,
        });
        let sun_cfg = SunShadowConfig {
            sun_dir: mandrake_view::water::light_from_angles(25.0, 45.0),
            sun_color: [1.0, 0.9, 0.7],
            sun_intensity: 0.4,
            sun_shadow_strength: 0.5,
            sun_softness: DEFAULT_SUN_SOFTNESS,
            focus: [0.0, 0.0, 0.0],
            half_x: 20.0,
            half_y: 12.0,
            cam_right_xz: [1.0, 0.0],
        };
        let mut encoder = device.create_command_encoder(&Default::default());
        sun_map.render_myth2_tfl_with_bounds(
            Some(&device),
            &queue,
            &mut encoder,
            &sun_cfg,
            &terrain_mesh,
            &[],
            None,
            &billboard_renderer,
            &atlas,
            None,
            0,
            &empty_buf,
            &[],
            0..0,
        );
        queue.submit(Some(encoder.finish()));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());

        let uploaded: SunShadowUniforms = bytemuck::pod_read_unaligned(
            &sun_map
                .last_uniforms
                .lock()
                .unwrap_or_else(|e| e.into_inner())[..],
        );
        assert!((uploaded.shadow_params[1] - 1.0 / cap as f32).abs() < 1e-8);
    }

    #[test]
    fn pcss_uniforms_pack_world_invariant_penumbra_and_disable_at_zero_softness() {
        let sun_dir = mandrake_view::water::light_from_angles(25.0, -134.3);
        let mk_cfg = |sun_softness: f32, half_x: f32, half_y: f32| SunShadowConfig {
            sun_dir,
            sun_color: [1.0, 0.85, 0.65],
            sun_intensity: 0.65,
            sun_shadow_strength: 0.60,
            sun_softness,
            focus: [0.0, 0.0, 0.0],
            half_x,
            half_y,
            cam_right_xz: [1.0, 0.0],
        };

        let cfg0 = mk_cfg(0.0, 24.0, 14.0);
        let f0 = SunShadowFrustum::build_with_map_size(&cfg0, 4096);
        let u0 = f0.uniforms(&cfg0);
        assert_eq!(u0.pcf_params[2], 0.0);
        assert_eq!(u0.pcf_params[3], u0.pcf_params[0]);

        let cfg1 = mk_cfg(1.0, 24.0, 14.0);
        let f1 = SunShadowFrustum::build_with_map_size(&cfg1, 4096);
        let u1 = f1.uniforms(&cfg1);
        assert!(u1.pcf_params[2] > 0.0);
        assert!(u1.pcf_params[3] > u1.pcf_params[0]);

        let cfg2 = mk_cfg(2.0, 24.0, 14.0);
        let f2 = SunShadowFrustum::build_with_map_size(&cfg2, 4096);
        let u2 = f2.uniforms(&cfg2);
        assert!(
            (u2.pcf_params[2] - 2.0 * u1.pcf_params[2]).abs() < 1e-6,
            "penumbra_scale_u must scale linearly with sun_softness: u1={} u2={}",
            u1.pcf_params[2],
            u2.pcf_params[2]
        );

        let cfg_wide = mk_cfg(1.0, 44.0, 24.0);
        let f_wide = SunShadowFrustum::build_with_map_size(&cfg_wide, 4096);
        let u_wide = f_wide.uniforms(&cfg_wide);
        let d_ndc = 6.0 / (f1.back_dist + f1.forward_dist);
        let world_growth_close = (u1.pcf_params[2] * d_ndc) * (2.0 * cfg1.half_x);
        let world_growth_wide = (u_wide.pcf_params[2] * d_ndc) * (2.0 * cfg_wide.half_x);
        assert!(
            (world_growth_close - 6.0 * SUN_PCSS_PENUMBRA_PER_UNIT).abs() < 1e-5
                && (world_growth_close - world_growth_wide).abs() < 1e-5,
            "world penumbra growth must stay invariant across zoom extents: close={world_growth_close} wide={world_growth_wide}"
        );

        let texel = 1.0 / 4096.0;
        let max_texels_1_v = (u1.pcf_params[3] * (u1.pcf_params[1] / u1.pcf_params[0])) / texel;
        assert!(
            (max_texels_1_v - 26.0).abs() < 1e-3,
            "softness=1.0 must scale max texel cap to 26.0: got {max_texels_1_v}"
        );
        let max_texels_2_v = (u2.pcf_params[3] * (u2.pcf_params[1] / u2.pcf_params[0])) / texel;
        assert!(
            (max_texels_2_v - 36.0).abs() < 1e-3,
            "softness=2.0 must scale max texel cap to 36.0: got {max_texels_2_v}"
        );
        let cfg3 = mk_cfg(3.0, 24.0, 14.0);
        let f3 = SunShadowFrustum::build_with_map_size(&cfg3, 4096);
        let u3 = f3.uniforms(&cfg3);
        let max_texels_u = u3.pcf_params[3] / texel;
        let max_texels_v = (u3.pcf_params[3] * (u3.pcf_params[1] / u3.pcf_params[0])) / texel;
        assert!(
            max_texels_u <= SUN_PCSS_MAX_RADIUS_TEXELS + 1e-4
                && (max_texels_v - SUN_PCSS_MAX_RADIUS_TEXELS).abs() < 1e-3,
            "max penumbra UV radius must clamp at SUN_PCSS_MAX_RADIUS_TEXELS: u={max_texels_u} v={max_texels_v}"
        );
    }

    #[test]
    fn gpu_pcss_softens_far_penumbra_and_applies_rayleigh_sky_tint() {
        fn block_on<F: core::future::Future>(f: F) -> F::Output {
            let mut f = core::pin::pin!(f);
            let waker = core::task::Waker::noop();
            let mut cx = core::task::Context::from_waker(waker);
            loop {
                match f.as_mut().poll(&mut cx) {
                    core::task::Poll::Ready(v) => return v,
                    core::task::Poll::Pending => std::thread::yield_now(),
                }
            }
        }

        let instance = wgpu::Instance::default();
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .ok()
        .or_else(|| {
            block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                force_fallback_adapter: true,
                ..Default::default()
            }))
            .ok()
        });
        let Some(adapter) = adapter else {
            return;
        };
        let Ok((device, queue)) =
            block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        else {
            return;
        };

        let size = (256u32, 256u32);
        let config = crate::RenderPipelineConfig {
            width: size.0,
            height: size.1,
            target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };
        let mut terrain_renderer = crate::TerrainRenderer::new(&device, &queue, &config);
        let mut billboard_renderer = crate::BillboardRenderer::new(&device, &queue, &config);
        let terrain_mesh = TerrainMesh::create_grid(&device, 48, 48, 1.0, |_, _| 0.0);

        let solid_img = image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 255, 255, 255]));
        let sprite_atlas = crate::create_atlas_from_images(
            &device,
            &queue,
            &billboard_renderer.texture_bind_group_layout,
            &[solid_img],
        );
        let frame = sprite_atlas.frame(0).expect("solid frame");
        let caster = BillboardInstance {
            position: [0.0, 0.0, 0.0],
            flags: 0,
            size: [4.0, 7.0],
            uv_min: frame.uv_min,
            uv_max: frame.uv_max,
            tint: [1.0, 1.0, 1.0, 1.0],
            anchor: [0.5, 1.0],
            media: [0.0; 4],
            shade_kpqr: [1.0, 0.0, 0.0, 0.0],
            shade_xyz: [0.0, 0.0, 0.0, frame.layer as f32],
        };
        let billboards = [caster];
        let billboard_buf = billboard_renderer.upload_instances(&device, &queue, &billboards);

        let view = mandrake_view::camera::Mat4::look_at_rh(
            [4.5, 16.0, 0.001],
            [4.5, 0.0, 0.0],
            [0.0, 0.0, -1.0],
        );
        let proj =
            mandrake_view::camera::Mat4::perspective_rh_zo(45.0f32.to_radians(), 1.0, 0.5, 100.0);
        let vp = proj.mul_mat4(&view);

        let uniforms = crate::SceneUniforms {
            view_proj: vp.to_cols_array_2d(),
            camera_pos: [4.5, 16.0, 0.001, 1.0],
            ..Default::default()
        };
        terrain_renderer.update_uniforms(&queue, &uniforms);

        let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("PCSS Test Depth"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let sun_map = SunShadowMap::new(&device);
        terrain_renderer.attach_sun_shadow_map(&device, &sun_map);

        let render_softness = |terrain_renderer: &mut crate::TerrainRenderer,
                               sun_softness: f32|
         -> Vec<u8> {
            let sun_cfg = SunShadowConfig {
                sun_dir: mandrake_view::water::light_from_angles(28.0, 0.0),
                sun_color: [1.0, 0.9, 0.75],
                sun_intensity: 0.0,
                sun_shadow_strength: 0.70,
                sun_softness,
                focus: [4.5, 0.0, 0.0],
                half_x: 32.0,
                half_y: 32.0,
                cam_right_xz: [0.0, -1.0],
            };
            let target =
                crate::interface_scale::OffscreenTarget::new(&device, config.target_format, size);
            let mut encoder = device.create_command_encoder(&Default::default());
            sun_map.render_myth2_tfl_with_bounds(
                Some(&device),
                &queue,
                &mut encoder,
                &sun_cfg,
                &terrain_mesh,
                &[],
                None,
                &billboard_renderer,
                &sprite_atlas,
                None,
                0,
                &billboard_buf,
                &billboards,
                0..1,
            );
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("PCSS Terrain Pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        depth_slice: None,
                        view: &target.view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    occlusion_query_set: None,
                    timestamp_writes: None,
                    multiview_mask: None,
                });
                terrain_renderer.render_terrain(&mut pass, &terrain_mesh, None);
            }
            queue.submit(Some(encoder.finish()));
            target.read(&device, &queue)
        };

        let hard_rgba = render_softness(&mut terrain_renderer, 0.0);
        let soft_rgba = render_softness(&mut terrain_renderer, 1.0);

        let sample_rgb = |rgba: &[u8], pos: [f32; 3]| -> [f32; 3] {
            let ndc = vp.transform_point3(pos);
            let px = ((ndc[0] * 0.5 + 0.5) * size.0 as f32).clamp(0.0, (size.0 - 1) as f32) as u32;
            let py = ((0.5 - ndc[1] * 0.5) * size.1 as f32).clamp(0.0, (size.1 - 1) as f32) as u32;
            let idx = ((py * size.0 + px) * 4) as usize;
            [
                f32::from(rgba[idx]) / 255.0,
                f32::from(rgba[idx + 1]) / 255.0,
                f32::from(rgba[idx + 2]) / 255.0,
            ]
        };

        let deep_shadow = sample_rgb(&soft_rgba, [5.0, 0.0, 0.0]);
        assert!(
            deep_shadow[2] > deep_shadow[1] && deep_shadow[1] > deep_shadow[0],
            "Rayleigh sky shadow fill must keep cool blue > green > warm red on neutral terrain: {deep_shadow:?}"
        );

        let lit_luma = {
            let c = sample_rgb(&soft_rgba, [4.5, 0.0, 5.0]);
            (c[0] + c[1] + c[2]) / 3.0
        };
        let umbra_luma = (deep_shadow[0] + deep_shadow[1] + deep_shadow[2]) / 3.0;
        let count_penumbra_row = |rgba: &[u8], x_throw: f32| -> usize {
            let mut penumbra_px = 0usize;
            for step in 0..160 {
                let z = 1.0 + step as f32 * 0.02;
                let c = sample_rgb(rgba, [x_throw, 0.0, z]);
                let luma = (c[0] + c[1] + c[2]) / 3.0;
                let t = (luma - umbra_luma) / (lit_luma - umbra_luma).max(1.0e-4);
                if t > 0.08 && t < 0.92 {
                    penumbra_px += 1;
                }
            }
            penumbra_px
        };

        let far_hard_penumbra = count_penumbra_row(&hard_rgba, 8.5);
        let far_soft_penumbra = count_penumbra_row(&soft_rgba, 8.5);
        let near_soft_penumbra = count_penumbra_row(&soft_rgba, 0.35);
        assert!(
            far_soft_penumbra > far_hard_penumbra + 6,
            "PCSS far penumbra must be wider than hard PCF: soft={far_soft_penumbra} hard={far_hard_penumbra}"
        );
        assert!(
            far_soft_penumbra > near_soft_penumbra + 6,
            "PCSS must contact-harden near the caster base: near={near_soft_penumbra} far={far_soft_penumbra}"
        );
    }

    #[test]
    fn gpu_model_vertical_facade_warms_without_boosting_horizontal_deck_and_preserves_headroom() {
        fn block_on<F: core::future::Future>(f: F) -> F::Output {
            let mut f = core::pin::pin!(f);
            let waker = core::task::Waker::noop();
            let mut cx = core::task::Context::from_waker(waker);
            loop {
                match f.as_mut().poll(&mut cx) {
                    core::task::Poll::Ready(v) => return v,
                    core::task::Poll::Pending => std::thread::yield_now(),
                }
            }
        }

        let instance = wgpu::Instance::default();
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .ok()
        .or_else(|| {
            block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                force_fallback_adapter: true,
                ..Default::default()
            }))
            .ok()
        });
        let Some(adapter) = adapter else {
            return;
        };
        let Ok((device, queue)) =
            block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        else {
            return;
        };

        let size = (64u32, 64u32);
        let config = crate::RenderPipelineConfig {
            width: size.0,
            height: size.1,
            target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };
        let mut terrain_renderer = crate::TerrainRenderer::new(&device, &queue, &config);
        let model_renderer = crate::ModelRenderer::new(&device, &queue, &config);
        let billboard_renderer = crate::BillboardRenderer::new(&device, &queue, &config);
        let terrain_mesh = TerrainMesh::create_grid(&device, 8, 8, 1.0, |_, _| -10.0);
        let solid_img = image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 255, 255, 255]));
        let atlas = crate::create_atlas_from_images(
            &device,
            &queue,
            &billboard_renderer.texture_bind_group_layout,
            &[solid_img],
        );
        let empty_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Empty Billboards"),
            size: core::mem::size_of::<BillboardInstance>() as u64,
            usage: wgpu::BufferUsages::VERTEX,
            mapped_at_creation: false,
        });

        let view = mandrake_view::camera::Mat4::look_at_rh(
            [0.0, 0.0, 6.0],
            [0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
        );
        let proj =
            mandrake_view::camera::Mat4::perspective_rh_zo(45.0f32.to_radians(), 1.0, 0.5, 50.0);
        let vp = proj.mul_mat4(&view);

        let scene_uniforms = crate::SceneUniforms {
            view_proj: vp.to_cols_array_2d(),
            camera_pos: [0.0, 0.0, 6.0, 1.0],
            ..Default::default()
        }
        .with_lighting([0.72, 0.76, 0.86], true, &[]);
        terrain_renderer.update_uniforms(&queue, &scene_uniforms);

        let sun_map = SunShadowMap::new(&device);
        terrain_renderer.attach_sun_shadow_map(&device, &sun_map);

        let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Model Facade Test Depth"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let (_model_buf, model_bg) = model_renderer.create_model_bind_group(
            &device,
            &crate::ModelUniforms::default().model_matrix,
            &[1.0, 1.0, 1.0, 1.0],
        );

        let sun_dir = normalize3([0.0, 0.50, 0.8660254], [0.0, 1.0, 0.0]);
        let sun_cfg = SunShadowConfig {
            sun_dir,
            sun_color: [1.0, 0.88, 0.68],
            sun_intensity: 0.60,
            sun_shadow_strength: 0.45,
            sun_softness: 1.0,
            focus: [0.0, 0.0, 0.0],
            half_x: 16.0,
            half_y: 16.0,
            cam_right_xz: [1.0, 0.0],
        };

        let render_quad = |normal: [f32; 3], albedo_u8: u8| -> [f32; 3] {
            let verts = [
                mandrake_view::model::ModelVertex::new([-2.0, -2.0, 0.0], normal, [0.0, 1.0]),
                mandrake_view::model::ModelVertex::new([2.0, -2.0, 0.0], normal, [1.0, 1.0]),
                mandrake_view::model::ModelVertex::new([2.0, 2.0, 0.0], normal, [1.0, 0.0]),
                mandrake_view::model::ModelVertex::new([-2.0, 2.0, 0.0], normal, [0.0, 0.0]),
            ];
            let mesh =
                ModelMesh::from_raw(&device, "facade_test_quad", &verts, &[0, 1, 2, 0, 2, 3]);
            let tex_img = image::RgbaImage::from_pixel(
                4,
                4,
                image::Rgba([albedo_u8, albedo_u8, albedo_u8, 255]),
            );
            let tex_bg =
                model_renderer.create_texture_bind_group(&device, &queue, &tex_img, Some("albedo"));
            let target =
                crate::interface_scale::OffscreenTarget::new(&device, config.target_format, size);
            let mut encoder = device.create_command_encoder(&Default::default());
            sun_map.render_myth2_tfl_with_bounds(
                Some(&device),
                &queue,
                &mut encoder,
                &sun_cfg,
                &terrain_mesh,
                &[],
                None,
                &billboard_renderer,
                &atlas,
                None,
                0,
                &empty_buf,
                &[],
                0..0,
            );
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Model Facade Pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        depth_slice: None,
                        view: &target.view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    occlusion_query_set: None,
                    timestamp_writes: None,
                    multiview_mask: None,
                });
                model_renderer.render(
                    &mut pass,
                    &terrain_renderer.uniform_bind_group,
                    Some(&tex_bg),
                    Some(&model_bg),
                    &mesh,
                );
            }
            queue.submit(Some(encoder.finish()));
            let px = target.read(&device, &queue);
            let idx = (((size.1 / 2) * size.0 + (size.0 / 2)) * 4) as usize;
            [
                f32::from(px[idx]) / 255.0,
                f32::from(px[idx + 1]) / 255.0,
                f32::from(px[idx + 2]) / 255.0,
            ]
        };

        let lit_vertical = render_quad([0.0, 0.0, 1.0], 68);
        let lit_horizontal_deck = render_quad([0.0, 1.0, 0.0], 68);
        assert!(
            lit_vertical[0] > lit_horizontal_deck[0] + 0.14,
            "sun-facing vertical facade must receive warm broadside sun boost over horizontal deck: facade={lit_vertical:?} deck={lit_horizontal_deck:?}"
        );
        assert!(
            lit_vertical[0] > lit_vertical[2],
            "sun-facing vertical facade must warm toward sunlight hue: {lit_vertical:?}"
        );

        let bright_whitewash = render_quad([0.0, 0.0, 1.0], 215);
        assert!(
            bright_whitewash[0] < 0.99 && bright_whitewash[1] < 0.99,
            "albedo headroom and shoulder compression must prevent bright facade blow-out: {bright_whitewash:?}"
        );

        let shaded_roof = render_quad([0.0, 0.92, -0.39], 80);
        let shaded_wall = render_quad([0.0, 0.0, -1.0], 80);
        assert!(
            shaded_roof[2] > shaded_wall[2],
            "upward-facing roof must receive stronger zenith sky-dome blue fill than shaded vertical wall: roof={shaded_roof:?} wall={shaded_wall:?}"
        );
    }

    #[test]
    fn gpu_lowered_terrain_vertices_override_prevents_raised_water_surface_shadowing_riverbed() {
        fn block_on<F: core::future::Future>(f: F) -> F::Output {
            let mut f = core::pin::pin!(f);
            let waker = core::task::Waker::noop();
            let mut cx = core::task::Context::from_waker(waker);
            loop {
                match f.as_mut().poll(&mut cx) {
                    core::task::Poll::Ready(v) => return v,
                    core::task::Poll::Pending => std::thread::yield_now(),
                }
            }
        }

        let instance = wgpu::Instance::default();
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .ok()
        .or_else(|| {
            block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                force_fallback_adapter: true,
                ..Default::default()
            }))
            .ok()
        });
        let Some(adapter) = adapter else {
            return;
        };
        let Ok((device, queue)) =
            block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        else {
            return;
        };

        let size = (64u32, 64u32);
        let config = crate::RenderPipelineConfig {
            width: size.0,
            height: size.1,
            target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };
        let mut terrain_renderer = crate::TerrainRenderer::new(&device, &queue, &config);
        let mut billboard_renderer = crate::BillboardRenderer::new(&device, &queue, &config);

        let raised_water_mesh = TerrainMesh::create_grid(&device, 24, 24, 1.0, |_, _| 1.5);
        let lowered_riverbed_mesh = TerrainMesh::create_grid(&device, 24, 24, 1.0, |_, _| 0.0);

        let solid_img = image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 255, 255, 255]));
        let sprite_atlas = crate::create_atlas_from_images(
            &device,
            &queue,
            &billboard_renderer.texture_bind_group_layout,
            &[solid_img],
        );
        let empty_buf = billboard_renderer.upload_instances(&device, &queue, &[]);

        let view = mandrake_view::camera::Mat4::look_at_rh(
            [0.0, 18.0, 0.001],
            [0.0, 0.0, 0.0],
            [0.0, 0.0, -1.0],
        );
        let proj =
            mandrake_view::camera::Mat4::perspective_rh_zo(55.0f32.to_radians(), 1.0, 0.5, 100.0);
        let vp = proj.mul_mat4(&view);

        terrain_renderer.update_uniforms(
            &queue,
            &crate::SceneUniforms {
                view_proj: vp.to_cols_array_2d(),
                camera_pos: [0.0, 18.0, 0.001, 1.0],
                ..Default::default()
            },
        );

        let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Riverbed Shadow Test Depth"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let sun_map = SunShadowMap::new(&device);
        terrain_renderer.attach_sun_shadow_map(&device, &sun_map);

        let sun_cfg = SunShadowConfig {
            sun_dir: mandrake_view::water::light_from_angles(25.0, 0.0),
            sun_color: [1.0, 0.9, 0.8],
            sun_intensity: 0.75,
            sun_shadow_strength: 0.85,
            sun_softness: DEFAULT_SUN_SOFTNESS,
            focus: [0.0, 0.0, 0.0],
            half_x: 16.0,
            half_y: 16.0,
            cam_right_xz: [0.0, 0.0],
        };

        let render_center_luma = |terrain_vertices: Option<&wgpu::Buffer>| -> f32 {
            let target =
                crate::interface_scale::OffscreenTarget::new(&device, config.target_format, size);
            let mut encoder = device.create_command_encoder(&Default::default());
            sun_map.render_myth2_tfl_with_terrain_vertices(
                Some(&device),
                &queue,
                &mut encoder,
                &sun_cfg,
                &raised_water_mesh,
                terrain_vertices,
                &[],
                None,
                &billboard_renderer,
                &sprite_atlas,
                None,
                0,
                &empty_buf,
                &[],
                0..0,
            );
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Riverbed Shadow Test Pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        depth_slice: None,
                        view: &target.view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    occlusion_query_set: None,
                    timestamp_writes: None,
                    multiview_mask: None,
                });
                terrain_renderer.render_terrain(&mut pass, &lowered_riverbed_mesh, None);
            }
            queue.submit(Some(encoder.finish()));
            let rgba = target.read(&device, &queue);
            let idx = (((size.1 / 2) * size.0 + (size.0 / 2)) * 4) as usize;
            (f32::from(rgba[idx]) + f32::from(rgba[idx + 1]) + f32::from(rgba[idx + 2]))
                / (3.0 * 255.0)
        };

        let shadowed_luma = render_center_luma(None);
        let lit_luma = render_center_luma(Some(&lowered_riverbed_mesh.vertex_buffer));
        assert!(
            lit_luma > shadowed_luma + 0.08,
            "passing lowered riverbed vertices must stop the raised water surface from shadowing the riverbed: lit={lit_luma:.4} shadowed={shadowed_luma:.4}"
        );
    }
}
