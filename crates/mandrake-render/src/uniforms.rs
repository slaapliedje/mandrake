use crate::camera::Camera;
use crate::interface_scale::{FilterModes, InterfaceFilter};
use bytemuck::{Pod, Zeroable};
use mandrake_tag::MeshFog;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextureSampling {
    Software,
    #[default]
    Linear,
    Bicubic,
    Sharp,
}

const SPRITE_MODE_SOFTWARE: u32 = 4;

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct PointLight {
    pub pos: [f32; 4],
    pub color: [f32; 4],
}

impl Default for PointLight {
    fn default() -> Self {
        Self {
            pos: [0.0; 4],
            color: [0.0; 4],
        }
    }
}

const MAX_LIGHT_COORD: f32 = 1.0e6;
const MAX_LIGHT_RADIUS: f32 = 256.0;
const MAX_LIGHT_COLOR: f32 = 16.0;
const MAX_LIGHT_INTENSITY: f32 = 50.0;

fn sanitize_point_light(light: PointLight) -> Option<PointLight> {
    if !light.pos.iter().all(|v| v.is_finite()) || !light.color.iter().all(|v| v.is_finite()) {
        return None;
    }
    Some(PointLight {
        pos: [
            light.pos[0].clamp(-MAX_LIGHT_COORD, MAX_LIGHT_COORD),
            light.pos[1].clamp(-MAX_LIGHT_COORD, MAX_LIGHT_COORD),
            light.pos[2].clamp(-MAX_LIGHT_COORD, MAX_LIGHT_COORD),
            light.pos[3].clamp(0.0, MAX_LIGHT_RADIUS),
        ],
        color: [
            light.color[0].clamp(0.0, MAX_LIGHT_COLOR),
            light.color[1].clamp(0.0, MAX_LIGHT_COLOR),
            light.color[2].clamp(0.0, MAX_LIGHT_COLOR),
            light.color[3].clamp(-MAX_LIGHT_INTENSITY, MAX_LIGHT_INTENSITY),
        ],
    })
}

pub const MAX_LIGHTS: usize = 16;

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct SceneUniforms {
    pub view_proj: [[f32; 4]; 4],
    pub camera_pos: [f32; 4],
    pub render_params: [f32; 4],
    pub fog: [f32; 4],
    pub fog_height: [f32; 4],
    pub fog_motion: [f32; 4],
    pub fog_shape: [f32; 4],
    pub ambient_tint: [f32; 4],
    pub light_params: [u32; 4],
    pub lights: [PointLight; MAX_LIGHTS],
}

impl Default for SceneUniforms {
    fn default() -> Self {
        Self {
            view_proj: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
            camera_pos: [0.0, 30.0, 30.0, 1.0],
            render_params: [0.0; 4],
            fog: [0.0; 4],
            fog_height: [0.0; 4],
            fog_motion: [0.0; 4],
            fog_shape: [0.0; 4],
            ambient_tint: [1.0, 1.0, 1.0, 0.0],
            light_params: [0; 4],
            lights: [PointLight::default(); MAX_LIGHTS],
        }
    }
}

impl SceneUniforms {
    pub fn from_camera(camera: &Camera, aspect_ratio: f32) -> Self {
        let vp = camera.view_proj_matrix(aspect_ratio);
        let eye = camera.eye_position();

        Self {
            view_proj: vp.to_cols_array_2d(),
            camera_pos: [eye[0], eye[1], eye[2], 1.0],
            ..Default::default()
        }
    }

    pub fn with_viewport(mut self, width: u32, height: u32) -> Self {
        self.render_params[2] = width.max(1) as f32;
        self.render_params[3] = height.max(1) as f32;
        self
    }

    pub fn with_sampling(mut self, sampling: TextureSampling) -> Self {
        let (scene, sprites) = match sampling {
            TextureSampling::Linear => (0.0, 0.0),
            TextureSampling::Software => (1.0, SPRITE_MODE_SOFTWARE as f32),
            TextureSampling::Bicubic => (2.0, InterfaceFilter::Lanczos2.sprite_mode() as f32),
            TextureSampling::Sharp => (3.0, InterfaceFilter::Sharp.sprite_mode() as f32),
        };
        self.render_params[0] = scene;
        self.render_params[1] = sprites;
        self
    }

    pub fn with_sprite_filter(mut self, filter: InterfaceFilter) -> Self {
        self.render_params[1] = filter.sprite_mode() as f32;
        self
    }

    pub fn with_fog(mut self, fog: &MeshFog) -> Self {
        let c = |v: u16| f32::from(v) / 65535.0;
        self.fog = [
            c(fog.color[0]),
            c(fog.color[1]),
            c(fog.color[2]),
            fog.density() * 512.0,
        ];
        self
    }

    pub fn with_height_fog(
        mut self,
        color: [f32; 3],
        fog_height: [f32; 4],
        fog_motion: [f32; 4],
        fog_shape: [f32; 4],
    ) -> Self {
        self.fog[..3].copy_from_slice(&color);
        self.fog_height = fog_height;
        self.fog_motion = fog_motion;
        self.fog_shape = fog_shape;
        self
    }

    pub fn with_lighting(
        self,
        ambient_tint: [f32; 3],
        enabled: bool,
        lights: &[PointLight],
    ) -> Self {
        self.with_blended_lighting(ambient_tint, if enabled { 1.0 } else { 0.0 }, lights)
    }

    pub fn with_blended_lighting(
        mut self,
        ambient_tint: [f32; 3],
        ambient_blend: f32,
        lights: &[PointLight],
    ) -> Self {
        let blend = if ambient_blend.is_finite() {
            ambient_blend.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let sanitize_tint = |c: f32| if c.is_finite() { c.max(0.0) } else { 1.0 };
        self.ambient_tint = [
            sanitize_tint(ambient_tint[0]),
            sanitize_tint(ambient_tint[1]),
            sanitize_tint(ambient_tint[2]),
            blend,
        ];
        let mut count = 0usize;
        for &src in lights {
            if count >= MAX_LIGHTS {
                break;
            }
            if let Some(clean) = sanitize_point_light(src) {
                self.lights[count] = clean;
                count += 1;
            }
        }
        for dst in &mut self.lights[count..] {
            *dst = PointLight::default();
        }
        let day_lights = u32::from(blend > 0.0 && blend < 1.0 && count > 0);
        self.light_params = [count as u32, day_lights, 0, 0];
        self
    }

    pub fn with_fire_bounce_lights(mut self, lights: &[PointLight]) -> Self {
        if lights.is_empty() {
            return self;
        }
        if self.ambient_tint[3] > 0.0 {
            let mut count = (self.light_params[0] as usize).min(MAX_LIGHTS);
            for &src in lights {
                if count >= MAX_LIGHTS {
                    break;
                }
                if let Some(clean) = sanitize_point_light(src) {
                    self.lights[count] = clean;
                    count += 1;
                }
            }
            self.light_params[0] = count as u32;
            if self.ambient_tint[3] < 1.0 && count > 0 {
                self.light_params[1] = 1;
            }
            return self;
        }
        let mut count = 0usize;
        for &src in lights {
            if count >= MAX_LIGHTS {
                break;
            }
            if let Some(clean) = sanitize_point_light(src) {
                self.lights[count] = clean;
                count += 1;
            }
        }
        self.light_params = [count as u32, u32::from(count > 0), 0, 0];
        for dst in &mut self.lights[count..] {
            *dst = PointLight::default();
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_uniform_alignment_and_size() {
        assert_eq!(core::mem::size_of::<SceneUniforms>(), 704);
        assert_eq!(core::mem::align_of::<SceneUniforms>(), 4);
        assert_eq!(core::mem::size_of::<SceneUniforms>() % 16, 0);
        let def = SceneUniforms::default();
        let bytes = bytemuck::bytes_of(&def);
        assert_eq!(bytes.len(), 704);
    }

    #[test]
    fn shaders_declare_the_same_struct() {
        for src in [
            crate::pipeline::TerrainRenderer::TERRAIN_SHADER_SRC,
            crate::pipeline::TerrainRenderer::OCCLUDER_SHADER_SRC,
            crate::reflection_edge::ReflectionEdge::SHADER_SRC,
            crate::model::ModelRenderer::MODEL_SHADER_SRC,
            crate::BillboardRenderer::BILLBOARD_SHADER_SRC,
        ] {
            let module = naga::front::wgsl::parse_str(src).unwrap();
            let span = module
                .types
                .iter()
                .find(|(_, t)| t.name.as_deref() == Some("SceneUniforms"))
                .map(|(_, t)| t.inner.size(module.to_ctx()))
                .unwrap();
            assert_eq!(span as usize, core::mem::size_of::<SceneUniforms>());
        }
    }

    #[test]
    fn world_shaders_use_all_max_lights() {
        let expected = format!("min(scene.light_params.x, {MAX_LIGHTS}u)");
        for (name, src) in [
            (
                "terrain",
                crate::pipeline::TerrainRenderer::TERRAIN_SHADER_SRC,
            ),
            ("model", crate::model::ModelRenderer::MODEL_SHADER_SRC),
            ("billboard", crate::BillboardRenderer::BILLBOARD_SHADER_SRC),
        ] {
            assert!(src.contains(&expected), "{name} missing {expected}");
            assert!(
                !src.contains("min(scene.light_params.x, 8u)"),
                "{name} still caps lights at 8"
            );
        }
    }

    #[test]
    fn lighting_uniforms() {
        let def = SceneUniforms::default();
        assert_eq!(def.ambient_tint, [1.0, 1.0, 1.0, 0.0]);
        assert_eq!(def.light_params[0], 0);

        let lights = [PointLight {
            pos: [1.0, 2.0, 3.0, 8.0],
            color: [1.0, 0.5, 0.2, 1.5],
        }];
        let lit = def.with_lighting([0.1, 0.15, 0.2], true, &lights);
        assert_eq!(lit.ambient_tint, [0.1, 0.15, 0.2, 1.0]);
        assert_eq!(lit.light_params[0], 1);
        assert_eq!(lit.lights[0], lights[0]);
    }

    #[test]
    fn fire_bounce_lights_leave_ambient_untouched_and_merge_when_lit() {
        let fire = [PointLight {
            pos: [4.0, 1.0, 5.0, 6.0],
            color: [1.0, 0.45, 0.12, 0.8],
        }];
        let u = SceneUniforms::default().with_fire_bounce_lights(&fire);
        assert_eq!(u.ambient_tint[3], 0.0);
        assert_eq!(u.light_params[0], 1);
        assert_eq!(u.light_params[1], 1);
        assert_eq!(u.lights[0], fire[0]);

        let torch = [PointLight {
            pos: [1.0, 2.0, 3.0, 5.0],
            color: [1.0, 0.6, 0.2, 1.0],
        }];
        let merged = SceneUniforms::default()
            .with_lighting([0.5, 0.5, 0.6], true, &torch)
            .with_fire_bounce_lights(&fire);
        assert_eq!(merged.ambient_tint[3], 1.0);
        assert_eq!(merged.light_params[0], 2);
        assert_eq!(merged.light_params[1], 0);
        assert_eq!(merged.lights[0], torch[0]);
        assert_eq!(merged.lights[1], fire[0]);

        let many: Vec<PointLight> = (0..MAX_LIGHTS)
            .map(|i| PointLight {
                pos: [i as f32, 1.0, 0.0, 5.5],
                color: [1.0, 0.44, 0.08, 1.3],
            })
            .collect();
        let lit_fire_only = SceneUniforms::default()
            .with_lighting([0.325, 0.377, 0.481], true, &[])
            .with_fire_bounce_lights(&many);
        assert_eq!(lit_fire_only.ambient_tint[3], 1.0);
        assert_eq!(lit_fire_only.light_params[0], MAX_LIGHTS as u32);
        assert_eq!(lit_fire_only.light_params[1], 0);
        assert_eq!(lit_fire_only.lights[0], many[0]);
        assert_eq!(lit_fire_only.lights[MAX_LIGHTS - 1], many[MAX_LIGHTS - 1]);
    }

    #[test]
    fn blended_lighting_clamps_and_interoperates_with_fire_bounce() {
        let l1 = PointLight {
            pos: [2.0, 1.0, 3.0, 10.0],
            color: [0.48, 0.82, 1.0, 3.5],
        };
        let l2 = PointLight {
            pos: [6.0, 1.0, 4.0, 8.0],
            color: [1.0, 0.55, 0.15, 1.2],
        };

        let off = SceneUniforms::default().with_blended_lighting([0.3, 0.4, 0.7], 0.0, &[]);
        assert_eq!(off.ambient_tint, [0.3, 0.4, 0.7, 0.0]);
        assert_eq!(off.light_params, [0, 0, 0, 0]);

        let nan_blend =
            SceneUniforms::default().with_blended_lighting([0.3, 0.4, 0.7], f32::NAN, &[]);
        assert_eq!(nan_blend.ambient_tint[3], 0.0);

        let clamped_hi =
            SceneUniforms::default().with_blended_lighting([0.3, 0.4, 0.7], 1.75, &[l1]);
        assert_eq!(clamped_hi.ambient_tint[3], 1.0);
        assert_eq!(clamped_hi.light_params, [1, 0, 0, 0]);

        let pulse_no_fire =
            SceneUniforms::default().with_blended_lighting([0.22, 0.26, 0.43], 0.65, &[l1]);
        assert_eq!(pulse_no_fire.ambient_tint, [0.22, 0.26, 0.43, 0.65]);
        assert_eq!(pulse_no_fire.light_params, [1, 1, 0, 0]);
        assert_eq!(pulse_no_fire.lights[0], l1);

        let pulse_empty =
            SceneUniforms::default().with_blended_lighting([0.22, 0.26, 0.43], 0.65, &[]);
        assert_eq!(pulse_empty.light_params, [0, 0, 0, 0]);

        let pulse_with_fire = SceneUniforms::default()
            .with_blended_lighting([0.22, 0.26, 0.43], 0.65, &[])
            .with_fire_bounce_lights(&[l1, l2]);
        assert_eq!(pulse_with_fire.ambient_tint, [0.22, 0.26, 0.43, 0.65]);
        assert_eq!(pulse_with_fire.light_params, [2, 1, 0, 0]);
        assert_eq!(pulse_with_fire.lights[0], l1);
        assert_eq!(pulse_with_fire.lights[1], l2);

        let night_with_fire = SceneUniforms::default()
            .with_blended_lighting([0.22, 0.26, 0.43], 1.0, &[l1])
            .with_fire_bounce_lights(&[l2]);
        assert_eq!(night_with_fire.ambient_tint[3], 1.0);
        assert_eq!(night_with_fire.light_params, [2, 0, 0, 0]);
    }

    #[test]
    fn point_lights_sanitize_non_finite_and_clamp_extremes() {
        let nan_pos = PointLight {
            pos: [f32::NAN, 1.0, 2.0, 8.0],
            color: [1.0, 0.5, 0.2, 1.0],
        };
        let inf_rad = PointLight {
            pos: [1.0, 2.0, 3.0, f32::INFINITY],
            color: [1.0, 0.5, 0.2, 1.0],
        };
        let neg_inf_intensity = PointLight {
            pos: [1.0, 2.0, 3.0, 8.0],
            color: [1.0, 0.5, 0.2, f32::NEG_INFINITY],
        };
        let extreme = PointLight {
            pos: [1.0e9, -1.0e9, 4.0, 1.0e20],
            color: [-2.0, 50.0, 0.5, 1.0e12],
        };
        let neg_extreme = PointLight {
            pos: [1.0, 2.0, 3.0, -5.0],
            color: [0.4, 0.5, 0.6, -999.0],
        };

        let u = SceneUniforms::default().with_blended_lighting(
            [f32::NAN, -0.5, 0.4],
            0.5,
            &[nan_pos, inf_rad, neg_inf_intensity, extreme, neg_extreme],
        );
        assert_eq!(u.ambient_tint, [1.0, 0.0, 0.4, 0.5]);
        assert_eq!(u.light_params, [2, 1, 0, 0]);
        assert_eq!(
            u.lights[0],
            PointLight {
                pos: [MAX_LIGHT_COORD, -MAX_LIGHT_COORD, 4.0, MAX_LIGHT_RADIUS],
                color: [0.0, MAX_LIGHT_COLOR, 0.5, MAX_LIGHT_INTENSITY],
            }
        );
        assert_eq!(
            u.lights[1],
            PointLight {
                pos: [1.0, 2.0, 3.0, 0.0],
                color: [0.4, 0.5, 0.6, -MAX_LIGHT_INTENSITY],
            }
        );
        assert_eq!(u.lights[2], PointLight::default());
        assert!((u.lights[0].pos[3] * u.lights[0].pos[3]).is_finite());

        let all_bad =
            SceneUniforms::default().with_blended_lighting([0.2, 0.3, 0.4], 0.5, &[nan_pos]);
        assert_eq!(all_bad.light_params, [0, 0, 0, 0]);

        let fire_bad = SceneUniforms::default().with_fire_bounce_lights(&[nan_pos, inf_rad]);
        assert_eq!(fire_bad.light_params, [0, 0, 0, 0]);

        let fire_mixed = SceneUniforms::default().with_fire_bounce_lights(&[nan_pos, extreme]);
        assert_eq!(fire_mixed.light_params, [1, 1, 0, 0]);
        assert_eq!(fire_mixed.lights[0].pos[3], MAX_LIGHT_RADIUS);
        assert_eq!(fire_mixed.lights[0].color[3], MAX_LIGHT_INTENSITY);
    }

    #[test]
    fn fog_from_the_mesh_header() {
        assert_eq!(SceneUniforms::default().fog, [0.0; 4]);
        let cr01 = MeshFog {
            color: [52428; 3],
            density_bits: 3e-5f32.to_bits(),
        };
        let u = SceneUniforms::default().with_fog(&cr01);
        assert_eq!(u.fog[..3], [52428.0 / 65535.0; 3]);
        assert_eq!(u.fog[3], 3e-5f32 * 512.0);
        let none = SceneUniforms::default().with_fog(&MeshFog::default());
        assert_eq!(none.fog, [0.0; 4]);
    }

    #[test]
    fn height_fog_keeps_the_density() {
        let cr01 = MeshFog {
            color: [52428; 3],
            density_bits: 3e-5f32.to_bits(),
        };
        let u = SceneUniforms::default().with_fog(&cr01).with_height_fog(
            [0.25, 0.5, 0.75],
            [1.0, 2.0, 3.0, 4.0],
            [6.0, 0.7, 0.1, 0.2],
            [0.25, 2.0, 0.0, 0.0],
        );
        assert_eq!(u.fog, [0.25, 0.5, 0.75, 3e-5f32 * 512.0]);
        assert_eq!(u.fog_height, [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(u.fog_motion, [6.0, 0.7, 0.1, 0.2]);
        assert_eq!(u.fog_shape, [0.25, 2.0, 0.0, 0.0]);
    }

    #[test]
    fn sampling_slots() {
        let d = SceneUniforms::default();
        assert_eq!(d.render_params[0], 0.0);
        let l = d.with_sampling(TextureSampling::Linear);
        assert_eq!(l.render_params[0], 0.0);
        assert_eq!(l.render_params[1], 0.0);
        let s = SceneUniforms::default().with_sampling(TextureSampling::Software);
        assert_eq!(s.render_params[0], 1.0);
        let src = crate::BillboardRenderer::BILLBOARD_SHADER_SRC;
        let line = format!(
            "const SPRITE_FILTER_SOFTWARE: u32 = {}u;",
            s.render_params[1] as u32
        );
        assert!(src.contains(&line), "{line}");
        let e = s.with_sprite_filter(InterfaceFilter::Linear);
        assert_eq!(e.render_params[0], 1.0);
        assert_eq!(e.render_params[1], 0.0);
    }

    #[test]
    fn bicubic_and_sharp_slots() {
        let slots = |s| {
            let p = SceneUniforms::default()
                .with_viewport(640, 480)
                .with_sampling(s)
                .render_params;
            assert_eq!(
                p[2..],
                [640.0, 480.0],
                "the viewport stays in its own slots"
            );
            [p[0], p[1]]
        };
        let bicubic = slots(TextureSampling::Bicubic);
        let sharp = slots(TextureSampling::Sharp);
        assert_eq!(bicubic[1], InterfaceFilter::Lanczos2.sprite_mode() as f32);
        assert_eq!(sharp[1], InterfaceFilter::Sharp.sprite_mode() as f32);
        for src in [
            include_str!("../shaders/terrain.wgsl"),
            include_str!("../shaders/model.wgsl"),
        ] {
            for (name, value) in [("BICUBIC", bicubic[0]), ("SHARP", sharp[0])] {
                let line = format!("const SAMPLING_{name}: u32 = {}u;", value as u32);
                assert!(src.contains(&line), "{line}");
            }
            let line = format!(
                "const SAMPLING_SOFTWARE: u32 = {}u;",
                slots(TextureSampling::Software)[0] as u32
            );
            assert!(src.contains(&line), "{line}");
        }
        let e = SceneUniforms::default()
            .with_sampling(TextureSampling::Bicubic)
            .with_sprite_filter(InterfaceFilter::Nearest);
        assert_eq!(e.render_params[..2], [2.0, 2.0]);
        assert_eq!(slots(TextureSampling::Linear), [0.0, 0.0]);
    }

    #[test]
    fn sprite_filter_slot() {
        let mode = |f| SceneUniforms::default().with_sprite_filter(f).render_params[1];
        assert_eq!(SceneUniforms::default().render_params[1], 0.0);
        assert_eq!(mode(InterfaceFilter::Linear), 0.0);
        let src = crate::BillboardRenderer::BILLBOARD_SHADER_SRC;
        for (filter, name) in [
            (InterfaceFilter::Sharp, "SHARP"),
            (InterfaceFilter::Nearest, "NEAREST"),
            (InterfaceFilter::Lanczos2, "LANCZOS2"),
        ] {
            let line = format!(
                "const SPRITE_FILTER_{name}: u32 = {}u;",
                mode(filter) as u32
            );
            assert!(src.contains(&line), "{line}");
        }
        let u = SceneUniforms::default()
            .with_viewport(640, 480)
            .with_sprite_filter(InterfaceFilter::Lanczos2);
        assert_eq!(u.render_params, [0.0, 3.0, 640.0, 480.0]);
    }
}
