use clap::Parser;
use mandrake_m3_render::{M3GroundMarkerDraw, M3SelectionTeamKind, M3ShadowMapUniforms};
use mandrake_m3_sim::{M3ProjectileSnapshot, M3Sim, M3SimSnapshot};
use mandrake_render::SceneUniforms;
use mandrake_view::camera::Camera;
use mandrake_view::m3::{m3_bone_matrix_yup, m3_mat4_mul};

use crate::args::Args;
use crate::clock::Instant;
use crate::headless_render::{Offscreen, headless_device};
use crate::m3_hud::M3HudState;
use crate::ui_scale::{UiScale, UiScaleMode};

use super::super::effects::*;
use super::super::hud_sync::*;
use super::super::map::*;
use super::super::ragdoll::M3RagdollManager;
use super::super::scene::*;
use super::super::skmd::{SkmdPoseKey, m3_fixed_to_world};
use super::types::*;

#[test]
fn pack_instanced_batches_sorts_opaque_by_alpha_and_merges_identical_meshes() {
    let m = |tx: f32| {
        let mut mat = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [tx, 0.0, 0.0, 1.0],
        ];
        mat[3][0] = tx;
        M3ModelUniforms::from_matrix(mat)
    };
    let k0 = SkmdPoseKey {
        part_idx: 0,
        anim_index: Some(0),
        q_frame: 0,
    };
    let k1 = SkmdPoseKey {
        part_idx: 0,
        anim_index: Some(0),
        q_frame: 4,
    };
    let mut entries = vec![
        VisibleModelEntry {
            skmd_idx: 2,
            part_idx: 0,
            pose_ref: PoseBufferRef::Cached(k0),
            alpha_tested: true,
            uniforms: m(1.0),
            shadow_anchor: None,
        },
        VisibleModelEntry {
            skmd_idx: 1,
            part_idx: 0,
            pose_ref: PoseBufferRef::Cached(k0),
            alpha_tested: false,
            uniforms: m(2.0),
            shadow_anchor: None,
        },
        VisibleModelEntry {
            skmd_idx: 2,
            part_idx: 0,
            pose_ref: PoseBufferRef::Cached(k0),
            alpha_tested: true,
            uniforms: m(3.0),
            shadow_anchor: None,
        },
        VisibleModelEntry {
            skmd_idx: 1,
            part_idx: 0,
            pose_ref: PoseBufferRef::Cached(k0),
            alpha_tested: false,
            uniforms: m(4.0),
            shadow_anchor: None,
        },
        VisibleModelEntry {
            skmd_idx: 1,
            part_idx: 0,
            pose_ref: PoseBufferRef::Cached(k1),
            alpha_tested: false,
            uniforms: m(5.0),
            shadow_anchor: None,
        },
    ];

    let mut uniforms = Vec::new();
    let mut batches = Vec::new();
    pack_instanced_batches(&mut entries, true, &mut uniforms, &mut batches);

    assert_eq!(uniforms.len(), 5);
    assert_eq!(batches.len(), 3);
    assert_eq!(
        batches[0],
        InstancedBatchSpec {
            skmd_idx: 1,
            part_idx: 0,
            pose_ref: PoseBufferRef::Cached(k0),
            start: 0,
            end: 2,
        }
    );
    assert_eq!(
        batches[1],
        InstancedBatchSpec {
            skmd_idx: 1,
            part_idx: 0,
            pose_ref: PoseBufferRef::Cached(k1),
            start: 2,
            end: 3,
        }
    );
    assert_eq!(
        batches[2],
        InstancedBatchSpec {
            skmd_idx: 2,
            part_idx: 0,
            pose_ref: PoseBufferRef::Cached(k0),
            start: 3,
            end: 5,
        }
    );
    let txs: Vec<f32> = uniforms.iter().map(|u| u.model_matrix[3][0]).collect();
    assert_eq!(txs, vec![2.0, 4.0, 5.0, 1.0, 3.0]);
}

#[test]
fn pack_instanced_batches_preserves_translucent_order_and_merges_adjacent() {
    let m = |alpha: f32| {
        let mut u = M3ModelUniforms::from_matrix([
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]);
        u.tint[3] = alpha;
        u
    };
    let k0 = SkmdPoseKey {
        part_idx: 0,
        anim_index: Some(0),
        q_frame: 0,
    };
    let mut uniforms = vec![m(1.0), m(1.0)];
    let mut entries = vec![
        VisibleModelEntry {
            skmd_idx: 5,
            part_idx: 0,
            pose_ref: PoseBufferRef::Cached(k0),
            alpha_tested: false,
            uniforms: m(0.8),
            shadow_anchor: None,
        },
        VisibleModelEntry {
            skmd_idx: 5,
            part_idx: 0,
            pose_ref: PoseBufferRef::Cached(k0),
            alpha_tested: false,
            uniforms: m(0.6),
            shadow_anchor: None,
        },
        VisibleModelEntry {
            skmd_idx: 3,
            part_idx: 0,
            pose_ref: PoseBufferRef::Cached(k0),
            alpha_tested: false,
            uniforms: m(0.4),
            shadow_anchor: None,
        },
        VisibleModelEntry {
            skmd_idx: 5,
            part_idx: 0,
            pose_ref: PoseBufferRef::Cached(k0),
            alpha_tested: false,
            uniforms: m(0.2),
            shadow_anchor: None,
        },
    ];
    let mut batches = Vec::new();
    pack_instanced_batches(&mut entries, false, &mut uniforms, &mut batches);

    assert_eq!(uniforms.len(), 6);
    assert_eq!(batches.len(), 3);
    assert_eq!(
        (batches[0].skmd_idx, batches[0].start, batches[0].end),
        (5, 2, 4)
    );
    assert_eq!(
        (batches[1].skmd_idx, batches[1].start, batches[1].end),
        (3, 4, 5)
    );
    assert_eq!(
        (batches[2].skmd_idx, batches[2].start, batches[2].end),
        (5, 5, 6)
    );
    let alphas: Vec<f32> = uniforms[2..].iter().map(|u| u.tint[3]).collect();
    assert_eq!(alphas, vec![0.8, 0.6, 0.4, 0.2]);
}

#[test]
fn dynamic_vertex_buffer_packs_slices_grows_and_uploads_once_per_frame() {
    let Ok((device, queue)) = pollster::block_on(headless_device("M3 Dynamic Arena Unit")) else {
        return;
    };
    let mut arena = M3DynamicVertexBuffer::new(&device, 64, "Test Dynamic Arena");
    assert!(arena.is_empty());
    assert!(!arena.upload(&device, &queue));
    assert_eq!(arena.upload_count(), 0);

    let v = mandrake_view::model::ModelVertex::new([1.0, 2.0, 3.0], [0.0, 1.0, 0.0], [0.5, 0.5]);
    let slice_a = vec![v; 40];
    let slice_b = vec![v; 50];
    let off_a = arena.push_vertices(&slice_a);
    let off_b = arena.push_vertices(&slice_b);
    let stride = std::mem::size_of::<mandrake_view::model::ModelVertex>() as u64;
    assert_eq!(off_a, 0);
    assert_eq!(off_b, 40 * stride);
    assert_eq!(arena.len_verts(), 90);
    assert!(arena.upload(&device, &queue));
    assert_eq!(arena.upload_count(), 1);
    assert!(arena.capacity_verts() >= 90);
    assert!(arena.capacity_verts().is_power_of_two());

    let grown_cap = arena.capacity_verts();
    arena.clear();
    assert!(arena.is_empty());
    assert_eq!(arena.capacity_verts(), grown_cap);
    assert!(!arena.upload(&device, &queue));
    assert_eq!(arena.upload_count(), 1);
}

#[test]
fn pack_instanced_batches_merges_shared_dynamic_arena_slices() {
    let m = |tx: f32| {
        M3ModelUniforms::from_matrix([
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [tx, 0.0, 0.0, 1.0],
        ])
    };
    let mut entries = vec![
        VisibleModelEntry {
            skmd_idx: 3,
            part_idx: 0,
            pose_ref: PoseBufferRef::DynamicArena(720),
            alpha_tested: false,
            uniforms: m(1.0),
            shadow_anchor: None,
        },
        VisibleModelEntry {
            skmd_idx: 3,
            part_idx: 0,
            pose_ref: PoseBufferRef::DynamicArena(0),
            alpha_tested: false,
            uniforms: m(2.0),
            shadow_anchor: None,
        },
        VisibleModelEntry {
            skmd_idx: 3,
            part_idx: 0,
            pose_ref: PoseBufferRef::DynamicArena(720),
            alpha_tested: false,
            uniforms: m(3.0),
            shadow_anchor: None,
        },
    ];
    let mut uniforms = Vec::new();
    let mut batches = Vec::new();
    pack_instanced_batches(&mut entries, true, &mut uniforms, &mut batches);
    assert_eq!(batches.len(), 2);
    assert_eq!(batches[0].pose_ref, PoseBufferRef::DynamicArena(0));
    assert_eq!(batches[0].start..batches[0].end, 0..1);
    assert_eq!(batches[1].pose_ref, PoseBufferRef::DynamicArena(720));
    assert_eq!(batches[1].start..batches[1].end, 1..3);
}

#[test]
fn frustum_extracts_six_planes_for_zo_perspective_and_sphere_margins() {
    let cam = Camera::new([0.0, 1.0, 10.0], 20.0, 0.0, 0.5);
    let aspect = 16.0 / 9.0;
    let vp = cam.view_proj_matrix(aspect);
    let frustum = Frustum::from_view_proj(vp.to_cols_array_2d());
    let eye = cam.eye_position();
    let target = cam.target;
    let fwd_raw = [target[0] - eye[0], target[1] - eye[1], target[2] - eye[2]];
    let fwd_len =
        (fwd_raw[0] * fwd_raw[0] + fwd_raw[1] * fwd_raw[1] + fwd_raw[2] * fwd_raw[2]).sqrt();
    let fwd = [
        fwd_raw[0] / fwd_len,
        fwd_raw[1] / fwd_len,
        fwd_raw[2] / fwd_len,
    ];
    let right = [fwd[2], 0.0, -fwd[0]];
    let r_len = (right[0] * right[0] + right[2] * right[2]).sqrt();
    let right = [right[0] / r_len, 0.0, right[2] / r_len];
    let up = [
        right[1] * fwd[2] - right[2] * fwd[1],
        right[2] * fwd[0] - right[0] * fwd[2],
        right[0] * fwd[1] - right[1] * fwd[0],
    ];

    assert!(frustum.intersects_sphere(target, 0.0));

    let behind_eye = [
        eye[0] - fwd[0] * 5.0,
        eye[1] - fwd[1] * 5.0,
        eye[2] - fwd[2] * 5.0,
    ];
    assert!(!frustum.intersects_sphere(behind_eye, 0.1));
    assert!(frustum.intersects_sphere(behind_eye, 6.0));
    let before_near = [
        eye[0] + fwd[0] * (cam.near * 0.25),
        eye[1] + fwd[1] * (cam.near * 0.25),
        eye[2] + fwd[2] * (cam.near * 0.25),
    ];
    assert!(!frustum.intersects_sphere(before_near, 0.05));
    let past_near = [
        eye[0] + fwd[0] * (cam.near + 0.5),
        eye[1] + fwd[1] * (cam.near + 0.5),
        eye[2] + fwd[2] * (cam.near + 0.5),
    ];
    assert!(frustum.intersects_sphere(past_near, 0.0));

    let beyond_far = [
        eye[0] + fwd[0] * (cam.far + 10.0),
        eye[1] + fwd[1] * (cam.far + 10.0),
        eye[2] + fwd[2] * (cam.far + 10.0),
    ];
    assert!(!frustum.intersects_sphere(beyond_far, 1.0));
    assert!(frustum.intersects_sphere(beyond_far, 12.0));
    let inside_far = [
        eye[0] + fwd[0] * (cam.far - 5.0),
        eye[1] + fwd[1] * (cam.far - 5.0),
        eye[2] + fwd[2] * (cam.far - 5.0),
    ];
    assert!(frustum.intersects_sphere(inside_far, 0.0));

    let half_h = cam.distance * (cam.fov_y * 0.5).tan();
    let half_w = half_h * aspect;
    let offset = |dir: [f32; 3], dist: f32| {
        [
            target[0] + dir[0] * dist,
            target[1] + dir[1] * dist,
            target[2] + dir[2] * dist,
        ]
    };
    assert!(frustum.intersects_sphere(offset(right, half_w - 0.5), 0.0));
    assert!(!frustum.intersects_sphere(offset(right, half_w + 2.0), 0.5));
    assert!(frustum.intersects_sphere(offset(right, half_w + 2.0), 2.5));

    assert!(frustum.intersects_sphere(offset(right, -(half_w - 0.5)), 0.0));
    assert!(!frustum.intersects_sphere(offset(right, -(half_w + 2.0)), 0.5));
    assert!(frustum.intersects_sphere(offset(right, -(half_w + 2.0)), 2.5));

    assert!(frustum.intersects_sphere(offset(up, half_h - 0.5), 0.0));
    assert!(!frustum.intersects_sphere(offset(up, half_h + 2.0), 0.5));
    assert!(frustum.intersects_sphere(offset(up, half_h + 2.0), 2.5));

    assert!(frustum.intersects_sphere(offset(up, -(half_h - 0.5)), 0.0));
    assert!(!frustum.intersects_sphere(offset(up, -(half_h + 2.0)), 0.5));
    assert!(frustum.intersects_sphere(offset(up, -(half_h + 2.0)), 2.5));
}

#[test]
fn shadow_frustum_culls_ortho_box_and_keeps_offscreen_casters() {
    let light = mandrake_view::m3::M3GlobalLight::default();
    let target = [4.0, 1.0, -6.0];
    let extent = 20.0;
    let su = M3ShadowMapUniforms::from_light_and_target(&light, target, extent);
    let shadow_frustum = Frustum::from_view_proj(su.light_view_proj);

    assert!(shadow_frustum.intersects_sphere(target, 0.0));
    assert!(shadow_frustum.intersects_sphere([target[0] + 15.0, target[1], target[2]], 1.0));
    assert!(!shadow_frustum.intersects_sphere([target[0] + 55.0, target[1], target[2]], 1.0));
    assert!(!shadow_frustum.intersects_sphere([target[0], target[1], target[2] - 55.0], 1.0));

    let close_cam = Camera::new(target, 12.0, 0.0, 0.7);
    let cam_frustum =
        Frustum::from_view_proj(close_cam.view_proj_matrix(16.0 / 9.0).to_cols_array_2d());
    let offscreen_tree = [target[0] + 16.0, target[1] + 4.0, target[2]];
    assert!(!cam_frustum.intersects_sphere(offscreen_tree, 1.0));
    assert!(shadow_frustum.intersects_sphere(offscreen_tree, 1.0));
}

#[test]
fn projectile_casts_shadow_skips_tiny_resting_debris_and_keeps_flying_or_large() {
    let mut p = M3ProjectileSnapshot {
        object_index: 1,
        object_generation: 0,
        skelmodel_id: 0,
        x: 0,
        y: 0,
        z: 0,
        vx: 0,
        vy: 0,
        vz: 0,
        facing: 0,
        pitch: 0,
        roll: 0,
        proj_tag: FourCC(*b"arar"),
        skmd_tag: Some(FourCC(*b"arar")),
        skan_tag: None,
        anim_index: None,
        frame_index: 0,
        frame_frac: 0.0,
        prev_anim: None,
        prev_frame: 0,
        blend_weight: 0.0,
        anim_clamped: false,
        skmd_part: 0,
        attached_skmd_parts: Default::default(),
        attached_skmds: Default::default(),
        team_index: None,
        unit_tag: None,
        team_colors: None,
        spri_tag: None,
        scale: 256,
        fade_counter: -1,
    };

    assert!(!projectile_casts_shadow(&p, 0.001, 1.0));
    assert!(!projectile_casts_shadow(&p, 0.45, 1.0));
    assert!(projectile_casts_shadow(&p, 1.05, 1.0));
    assert!(!projectile_casts_shadow(&p, 1.05, 0.5));

    p.vx = 20;
    assert!(projectile_casts_shadow(&p, 0.45, 1.0));
    assert!(!projectile_casts_shadow(&p, 0.001, 1.0));
}

#[test]
fn attached_child_world_matrices_separates_mesh_rel_scale_from_lpgr_bone_scale() {
    let root_world = mandrake_view::m3::m3_model_matrix([10.0, 2.0, -5.0], 0, 1.0);
    let hand_bone_zup = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.2, 0.3, 0.5, 1.0],
    ];
    let wacs_bone_zup = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [-0.369_004, 0.0, -0.738_008, 1.0],
    ];

    let (child_mesh_world, child_lpgr_world) =
        attached_child_world_matrices(root_world, root_world, hand_bone_zup, 1.3, 0.001);
    let mesh_col0_len = (child_mesh_world[0][0].powi(2)
        + child_mesh_world[0][1].powi(2)
        + child_mesh_world[0][2].powi(2))
    .sqrt();
    assert!(
        (mesh_col0_len - 1300.0).abs() < 1e-2,
        "mesh transform keeps parent_scale/child_scale = 1300.0, got {mesh_col0_len}"
    );

    let lpgr_world = m3_mat4_mul(
        child_lpgr_world,
        m3_bone_matrix_yup(wacs_bone_zup, 0.001, 1.0),
    );
    let hand_world = m3_mat4_mul(root_world, m3_bone_matrix_yup(hand_bone_zup, 1.3, 1.0));
    let offset = ((lpgr_world[3][0] - hand_world[3][0]).powi(2)
        + (lpgr_world[3][1] - hand_world[3][1]).powi(2)
        + (lpgr_world[3][2] - hand_world[3][2]).powi(2))
    .sqrt();
    let expected_offset = (0.369_004_f32.powi(2) + 0.738_008_f32.powi(2)).sqrt() * 0.001;
    assert!(
        (offset - expected_offset).abs() < 1e-5,
        "LPGR offset must use child part.scale ({expected_offset:.6}), got {offset:.6}"
    );

    let (grandchild_mesh_world, grandchild_lpgr_world) = attached_child_world_matrices(
        child_mesh_world,
        child_lpgr_world,
        wacs_bone_zup,
        0.001,
        0.5,
    );
    let gc_mesh_col0 = (grandchild_mesh_world[0][0].powi(2)
        + grandchild_mesh_world[0][1].powi(2)
        + grandchild_mesh_world[0][2].powi(2))
    .sqrt();
    assert!(
        (gc_mesh_col0 - (1.3 / 0.5)).abs() < 1e-4,
        "2-level attached mesh inherits root part_scale / grandchild_scale (2.6), got {gc_mesh_col0}"
    );
    let gc_lpgr_col0 = (grandchild_lpgr_world[0][0].powi(2)
        + grandchild_lpgr_world[0][1].powi(2)
        + grandchild_lpgr_world[0][2].powi(2))
    .sqrt();
    assert!(
        (gc_lpgr_col0 - 1.0).abs() < 1e-5,
        "2-level attached LPGR basis stays unscaled (1.0), got {gc_lpgr_col0}"
    );
}

#[test]
fn overlay_shaders_preserve_single_srgb_across_unorm_and_srgb_targets() {
    let Ok((device, queue)) = pollster::block_on(headless_device("M3 Overlay Color Space")) else {
        return;
    };
    let (w, h) = (64u32, 64u32);
    let mut raw_mesh = vec![0u8; mandrake_tag::m3::M3MeshTag::HEADER_SIZE + 1024 * 32];
    raw_mesh[0x08..0x0a].copy_from_slice(&1u16.to_be_bytes());
    raw_mesh[0x0a..0x0c].copy_from_slice(&1u16.to_be_bytes());
    raw_mesh[0x18..0x1c]
        .copy_from_slice(&(mandrake_tag::m3::M3MeshTag::HEADER_SIZE as u32).to_be_bytes());
    raw_mesh[0x1c..0x20].copy_from_slice(&((1024 * 32) as u32).to_be_bytes());
    let mut mesh = mandrake_tag::m3::M3MeshTag::from_bytes(&raw_mesh)
        .expect("synthetic mesh")
        .mesh;
    mesh.cell_width = 8;
    mesh.cell_height = 8;
    mesh.cells = vec![mandrake_tag::mesh::Myth2Cell::default(); 64];

    let camera = Camera::new([0.0, 0.0, 0.0], 1.5, 0.0, 1.45);
    let uniforms = SceneUniforms::from_camera(&camera, 1.0).with_viewport(w, h);
    let terrain_renderer = TerrainRenderer::new(
        &device,
        &queue,
        &mandrake_render::RenderPipelineConfig {
            target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
            ..Default::default()
        },
    );
    terrain_renderer.update_uniforms(&queue, &uniforms);

    let midtone_layer = || {
        let mut rgba = Vec::with_capacity(4 * 4 * 4);
        for _ in 0..16 {
            rgba.extend_from_slice(&[128, 64, 192, 255]);
        }
        (4u32, 4u32, rgba)
    };

    for target_format in [
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    ] {
        let cfg = mandrake_render::RenderPipelineConfig {
            target_format,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
            ..Default::default()
        };
        let is_srgb = target_format.is_srgb();

        let mut gm = M3GroundMarkerRenderer::new(
            &device,
            &queue,
            &terrain_renderer.uniform_bind_group_layout,
            &cfg,
            &[midtone_layer()],
        )
        .expect("ground marker renderer");
        gm.update(
            &device,
            &queue,
            &mesh,
            &[M3GroundMarkerDraw {
                layer: 0,
                fixed_xy: [4 * 512, 4 * 512],
                alpha: 1.0,
            }],
        );
        let off = Offscreen::new(&device, (w, h), wgpu::TextureFormat::Rgba8Unorm);
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("GM Color Check"),
        });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("GM Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: if is_srgb { &off.color } else { &off.interface },
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &off.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            gm.draw(&mut pass, &terrain_renderer.uniform_bind_group);
        }
        let gm_px = off.read(&device, &queue, enc).expect("read gm");
        let center = ((h / 2) * w + (w / 2)) as usize * 4;
        let (r, g, b) = (gm_px[center], gm_px[center + 1], gm_px[center + 2]);
        assert!(
            r.abs_diff(128) <= 3 && g.abs_diff(64) <= 3 && b.abs_diff(192) <= 3,
            "ground marker on {target_format:?} must preserve single-sRGB (128,64,192), got ({r},{g},{b})"
        );

        let layers: Vec<_> = (0..7).map(|_| midtone_layer()).collect();
        let mut sel = M3SelectionRenderer::new(
            &device,
            &queue,
            &terrain_renderer.uniform_bind_group_layout,
            &cfg,
            &layers,
        )
        .expect("selection renderer");
        let unit = M3SelectionUnitDraw {
            cell_xy: [4.0, 4.0],
            radius_cells: 0.6,
            height_cells: 1.5,
            team_kind: M3SelectionTeamKind::Enemy,
            selected: true,
            hovered: false,
            show_status_bars: true,
            submerged: false,
            health_fraction: Some(1.0),
            mana_fraction: Some(1.0),
        };
        sel.update(
            &device,
            &queue,
            &mesh,
            &[unit],
            0.0,
            M3SelectionAnimState::at_tick(0),
        );
        let off = Offscreen::new(&device, (w, h), wgpu::TextureFormat::Rgba8Unorm);
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Selection Color Check"),
        });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Selection Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: if is_srgb { &off.color } else { &off.interface },
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &off.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            sel.draw(&mut pass, &terrain_renderer.uniform_bind_group);
        }
        let sel_px = off.read(&device, &queue, enc).expect("read selection");
        let max_r_on_ring = sel_px
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[1] == 0 && p[2] == 0 && p[0] > 20)
            .map(|p| p[0])
            .max()
            .expect("enemy red ring pixels");
        assert!(
            max_r_on_ring <= 132,
            "enemy ring with 128/255 texel on {target_format:?} must not double-sRGB encode (~188), got max R={max_r_on_ring}"
        );

        let mut ligh = mandrake_m3_render::M3LightningRenderer::new(
            &device,
            &queue,
            &terrain_renderer.uniform_bind_group_layout,
            &cfg,
            &[midtone_layer()],
        )
        .expect("lightning renderer");
        let bolt = mandrake_m3_render::M3LightningBoltDraw {
            def: mandrake_m3_render::M3LightningDef {
                flags: 0,
                txst_tag: *b"ligh",
                dwell_time: 10,
                fade_time: 10,
                bolt_length: 4096,
                branch_stack_index: -1,
                body_stack_index: 0,
                velocity: 4096,
                branch_steps: 0,
                branch_steps_random: 0,
                branch_spread: 0,
                bolts: 1,
            },
            body_slot: Some(mandrake_m3_render::M3LightningTextureSlot {
                layer: 0,
                aspect_shift: 1,
            }),
            branch_slot: None,
            origin: [3 * 512, 4 * 512, 0],
            dest: [5 * 512, 4 * 512, 0],
            cp1: [4 * 512, 4 * 512, 0],
            cp2: [4 * 512, 4 * 512, 0],
            age: 4,
            state_ticks: 0,
            state: 0,
            segments: 4,
        };
        let mut rng = mandrake_m3_render::LocalRng::new(7);
        ligh.update(
            &device,
            &queue,
            (8, 8),
            &[bolt],
            camera.eye_position(),
            &mut rng,
        );
        let off = Offscreen::new(&device, (w, h), wgpu::TextureFormat::Rgba8Unorm);
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Lightning Color Check"),
        });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Lightning Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: if is_srgb { &off.color } else { &off.interface },
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &off.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            ligh.draw(&mut pass, &terrain_renderer.uniform_bind_group);
        }
        let ligh_px = off.read(&device, &queue, enc).expect("read lightning");
        let brightest = ligh_px
            .as_chunks::<4>()
            .0
            .iter()
            .max_by_key(|p| u16::from(p[2]))
            .expect("lightning pixels");
        assert!(
            brightest[2] >= 40,
            "expected visible lightning pixels on {target_format:?}, got {brightest:?}"
        );
        let g_over_b = f32::from(brightest[1]) / f32::from(brightest[2]);
        let expected_ratio = 64.0f32 / 192.0;
        assert!(
            (g_over_b - expected_ratio).abs() < 0.08,
            "lightning G/B ratio on {target_format:?} must match single-sRGB {expected_ratio:.3} (double-sRGB would be ~0.61), got {g_over_b:.3} from {brightest:?}"
        );
    }
}
