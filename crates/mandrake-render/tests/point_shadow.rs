mod support;

use support::gpu;

use mandrake_render::interface_scale::OffscreenTarget;
use mandrake_render::{
    BillboardRenderer, MAX_SHADOWED_POINT_LIGHTS, ModelMesh, ModelRenderer, ModelUniforms,
    PointLight, PointLightShadowAtlas, ReflectionEdge, RenderPipelineConfig, SceneUniforms,
    TerrainMesh, TerrainRenderer, TerrainVertex, create_atlas_from_images, select_shadowed_lights,
};
use mandrake_view::billboard::{
    BILLBOARD_FLAG_FIRE_FLAME, BILLBOARD_FLAG_SCREEN_ALIGNED, BillboardInstance,
};
use mandrake_view::camera::Mat4;
use mandrake_view::model::ModelVertex;

fn world_to_pixel(vp: &Mat4, p: [f32; 3], width: u32, height: u32) -> (u32, u32) {
    let ndc = vp.transform_point3(p);
    let px = ((ndc[0] * 0.5 + 0.5) * width as f32).clamp(0.0, (width - 1) as f32) as u32;
    let py = ((0.5 - ndc[1] * 0.5) * height as f32).clamp(0.0, (height - 1) as f32) as u32;
    (px, py)
}

fn luma_at(rgba: &[u8], width: u32, x: u32, y: u32) -> f32 {
    let idx = ((y * width + x) * 4) as usize;
    (f32::from(rgba[idx]) + f32::from(rgba[idx + 1]) + f32::from(rgba[idx + 2])) / (3.0 * 255.0)
}

#[test]
fn point_shadow_atlas_occludes_model_and_billboard_blockers_and_respects_toggle() {
    let Some((device, queue)) = gpu("point shadow test", wgpu::Features::empty()) else {
        return;
    };

    let size = (128u32, 128u32);
    let config = RenderPipelineConfig {
        width: size.0,
        height: size.1,
        target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
    };

    let mut terrain_renderer = TerrainRenderer::new(&device, &queue, &config);
    let mut billboard_renderer = BillboardRenderer::new(&device, &queue, &config);
    let model_renderer = ModelRenderer::new(&device, &queue, &config);
    let reflection_edge = ReflectionEdge::new(&device, &config);
    let atlas = PointLightShadowAtlas::new(&device, &queue);
    terrain_renderer.attach_point_shadow_atlas(&device, &atlas);

    let floor_verts = [
        TerrainVertex::new([-8.0, 0.0, -8.0], [0.0, 0.0], 0),
        TerrainVertex::new([-8.0, 0.0, 8.0], [0.0, 1.0], 0),
        TerrainVertex::new([8.0, 0.0, 8.0], [1.0, 1.0], 0),
        TerrainVertex::new([8.0, 0.0, -8.0], [1.0, 0.0], 0),
    ];
    let floor_mesh = TerrainMesh::from_raw(&device, "floor", &floor_verts, &[0, 1, 2, 0, 2, 3]);

    let blocker_verts = [
        ModelVertex::new([0.0, 0.0, -1.5], [-1.0, 0.0, 0.0], [0.0, 1.0]),
        ModelVertex::new([0.0, 0.0, 1.5], [-1.0, 0.0, 0.0], [1.0, 1.0]),
        ModelVertex::new([0.0, 3.0, 1.5], [-1.0, 0.0, 0.0], [1.0, 0.0]),
        ModelVertex::new([0.0, 3.0, -1.5], [-1.0, 0.0, 0.0], [0.0, 0.0]),
    ];
    let blocker_mesh = ModelMesh::from_raw(
        &device,
        "model_blocker",
        &blocker_verts,
        &[0, 1, 2, 0, 2, 3],
    );
    let mut blocker_matrix = ModelUniforms::default().model_matrix;
    blocker_matrix[3] = [2.0, 0.0, 0.0, 1.0];
    let (_blocker_buf, blocker_bg) =
        model_renderer.create_model_bind_group(&device, &blocker_matrix, &[1.0, 1.0, 1.0, 1.0]);

    let solid_img = image::RgbaImage::from_pixel(16, 16, image::Rgba([255, 255, 255, 255]));
    let sprite_atlas = create_atlas_from_images(
        &device,
        &queue,
        &billboard_renderer.texture_bind_group_layout,
        &[solid_img],
    );
    let mut blocker_billboard = sprite_atlas
        .create_instance_with_world_size(0, [-2.0, 0.0, 0.0], [2.5, 3.0], false)
        .expect("billboard frame 0");
    blocker_billboard.flags |= BILLBOARD_FLAG_SCREEN_ALIGNED;
    blocker_billboard.anchor = [0.5, 1.0];
    blocker_billboard.tint = [1.0, 1.0, 1.0, 1.0];
    let billboards = [blocker_billboard];
    let billboard_buf = billboard_renderer.upload_instances(&device, &queue, &billboards);

    let view = Mat4::look_at_rh([0.0, 20.0, 0.001], [0.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
    let proj = Mat4::perspective_rh_zo(55.0f32.to_radians(), 1.0, 0.5, 100.0);
    let vp = proj.mul_mat4(&view);

    let lights = [PointLight {
        pos: [0.0, 1.0, 0.0, 10.0],
        color: [1.0, 0.95, 0.85, 4.0],
    }];

    let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Point Shadow Test Depth"),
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

    let render_floor = |terrain_renderer: &TerrainRenderer,
                        uniforms: &SceneUniforms,
                        enable_shadow_pass: bool|
     -> Vec<u8> {
        terrain_renderer.update_uniforms(&queue, uniforms);
        let target = OffscreenTarget::new(&device, config.target_format, size);
        let mut encoder = device.create_command_encoder(&Default::default());

        if enable_shadow_pass {
            let selected = select_shadowed_lights(
                &lights,
                [0.0, 0.0, 0.0],
                MAX_SHADOWED_POINT_LIGHTS,
                |_, _| 0.0,
            );
            atlas.render_myth2_tfl(
                Some(&device),
                &queue,
                &mut encoder,
                &selected,
                &floor_mesh,
                &[(&blocker_bg, &blocker_mesh)],
                &billboard_renderer,
                &sprite_atlas,
                None,
                0,
                &billboard_buf,
                &billboards,
                0..1,
            );
        } else {
            atlas.upload_disabled(&queue);
        }

        reflection_edge.encode_mask_depth_cleared(
            &mut encoder,
            &terrain_renderer.uniform_bind_group,
            &floor_mesh,
            &depth_view,
        );

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Floor Lighting Pass"),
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
            terrain_renderer.render_terrain(&mut pass, &floor_mesh, None);
        }

        queue.submit([encoder.finish()]);
        target.read(&device, &queue)
    };

    let p_model_shadow = world_to_pixel(&vp, [4.5, 0.0, 0.0], size.0, size.1);
    let p_sprite_shadow = world_to_pixel(&vp, [-4.5, 0.0, 0.0], size.0, size.1);
    let p_unblocked_pos_z = world_to_pixel(&vp, [0.0, 0.0, 4.5], size.0, size.1);
    let p_unblocked_neg_z = world_to_pixel(&vp, [0.0, 0.0, -4.5], size.0, size.1);

    let base_uniforms = SceneUniforms {
        view_proj: vp.to_cols_array_2d(),
        camera_pos: [0.0, 20.0, 0.001, 1.0],
        ..Default::default()
    };
    let lit_uniforms = base_uniforms.with_lighting([0.08, 0.08, 0.08], true, &lights);

    let unshadowed = render_floor(&terrain_renderer, &lit_uniforms, false);
    let u_pos_x = luma_at(&unshadowed, size.0, p_model_shadow.0, p_model_shadow.1);
    let u_neg_x = luma_at(&unshadowed, size.0, p_sprite_shadow.0, p_sprite_shadow.1);
    let u_pos_z = luma_at(
        &unshadowed,
        size.0,
        p_unblocked_pos_z.0,
        p_unblocked_pos_z.1,
    );
    let u_neg_z = luma_at(
        &unshadowed,
        size.0,
        p_unblocked_neg_z.0,
        p_unblocked_neg_z.1,
    );
    assert!(
        u_pos_z > 0.35,
        "unshadowed floor should be brightly lit: {u_pos_z}"
    );
    assert!(
        (u_pos_x - u_pos_z).abs() < 0.03,
        "unshadowed symmetry +X={u_pos_x} +Z={u_pos_z}"
    );
    assert!(
        (u_neg_x - u_neg_z).abs() < 0.03,
        "unshadowed symmetry -X={u_neg_x} -Z={u_neg_z}"
    );

    let shadowed = render_floor(&terrain_renderer, &lit_uniforms, true);
    let s_pos_x = luma_at(&shadowed, size.0, p_model_shadow.0, p_model_shadow.1);
    let s_neg_x = luma_at(&shadowed, size.0, p_sprite_shadow.0, p_sprite_shadow.1);
    let s_pos_z = luma_at(&shadowed, size.0, p_unblocked_pos_z.0, p_unblocked_pos_z.1);
    let s_neg_z = luma_at(&shadowed, size.0, p_unblocked_neg_z.0, p_unblocked_neg_z.1);
    assert!(
        (s_pos_z - u_pos_z).abs() < 0.03,
        "unblocked +Z should remain lit: shadowed={s_pos_z} unshadowed={u_pos_z}"
    );
    assert!(
        (s_neg_z - u_neg_z).abs() < 0.03,
        "unblocked -Z should remain lit: shadowed={s_neg_z} unshadowed={u_neg_z}"
    );
    assert!(
        s_pos_x < s_pos_z * 0.35,
        "3D model blocker should cast shadow on +X: shadowed={s_pos_x} unblocked={s_pos_z}"
    );
    assert!(
        s_neg_x < s_neg_z * 0.35,
        "billboard blocker should cast shadow on -X: shadowed={s_neg_x} unblocked={s_neg_z}"
    );

    let gray_tex =
        terrain_renderer.create_texture_bind_group(&device, &queue, 1, 1, &[110, 110, 110, 255]);
    let bounce_uniforms = base_uniforms.with_fire_bounce_lights(&lights);
    terrain_renderer.update_uniforms(&queue, &bounce_uniforms);
    let bounce_target = OffscreenTarget::new(&device, config.target_format, size);
    {
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Bounce Shadow Pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                depth_slice: None,
                view: &bounce_target.view,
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
        terrain_renderer.render_terrain(&mut pass, &floor_mesh, Some(&gray_tex));
        drop(pass);
        queue.submit([encoder.finish()]);
    }
    let bounce_px = bounce_target.read(&device, &queue);
    let b_shadow = luma_at(&bounce_px, size.0, p_model_shadow.0, p_model_shadow.1);
    let b_lit = luma_at(&bounce_px, size.0, p_unblocked_pos_z.0, p_unblocked_pos_z.1);
    assert!(
        b_lit > b_shadow + 0.08,
        "fire-bounce branch should be dimmer behind blocker: shadow={b_shadow} lit={b_lit}"
    );

    let mut fire_sprite = blocker_billboard;
    fire_sprite.position = [0.0, 0.0, 2.0];
    fire_sprite.flags |= BILLBOARD_FLAG_FIRE_FLAME;
    let mut torch_post = blocker_billboard;
    torch_post.position = [0.0, 0.0, -0.2];
    let non_occluders = [fire_sprite, torch_post];
    let non_occluder_buf = BillboardRenderer::create_instance_buffer(&device, &non_occluders);
    {
        let selected = select_shadowed_lights(
            &lights,
            [0.0, 0.0, 0.0],
            MAX_SHADOWED_POINT_LIGHTS,
            |_, _| 0.0,
        );
        terrain_renderer.update_uniforms(&queue, &lit_uniforms);
        let check_target = OffscreenTarget::new(&device, config.target_format, size);
        let mut encoder = device.create_command_encoder(&Default::default());
        atlas.render_myth2_tfl(
            Some(&device),
            &queue,
            &mut encoder,
            &selected,
            &floor_mesh,
            &[],
            &billboard_renderer,
            &sprite_atlas,
            None,
            0,
            &non_occluder_buf,
            &non_occluders,
            0..2,
        );
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Emitter Clearance Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    depth_slice: None,
                    view: &check_target.view,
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
            terrain_renderer.render_terrain(&mut pass, &floor_mesh, None);
        }
        queue.submit([encoder.finish()]);
        let px = check_target.read(&device, &queue);
        let fire_side = luma_at(&px, size.0, p_unblocked_pos_z.0, p_unblocked_pos_z.1);
        let post_side = luma_at(&px, size.0, p_unblocked_neg_z.0, p_unblocked_neg_z.1);
        assert!(
            (fire_side - u_pos_z).abs() < 0.03,
            "fire sprite must not cast shadow: got={fire_side} expected={u_pos_z}"
        );
        assert!(
            (post_side - u_neg_z).abs() < 0.03,
            "emitter post within 0.42 cells must not self-occlude: got={post_side} expected={u_neg_z}"
        );
    }

    terrain_renderer.detach_point_shadow_atlas(&device);
    let detached = render_floor(&terrain_renderer, &lit_uniforms, true);
    let d_pos_x = luma_at(&detached, size.0, p_model_shadow.0, p_model_shadow.1);
    assert!(
        (d_pos_x - u_pos_x).abs() < 0.03,
        "detached renderer should ignore atlas: detached={d_pos_x} unshadowed={u_pos_x}"
    );
}

#[test]
fn wide_billboard_does_not_self_shadow_at_oblique_angle_but_receives_blocker_shadow() {
    let Some((device, queue)) = gpu("wide billboard point shadow test", wgpu::Features::empty())
    else {
        return;
    };

    let size = (128u32, 128u32);
    let config = RenderPipelineConfig {
        width: size.0,
        height: size.1,
        target_format: wgpu::TextureFormat::Rgba8Unorm,
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
    };

    let mut terrain_renderer = TerrainRenderer::new(&device, &queue, &config);
    let mut billboard_renderer = BillboardRenderer::new(&device, &queue, &config);
    let atlas = PointLightShadowAtlas::new(&device, &queue);
    terrain_renderer.attach_point_shadow_atlas(&device, &atlas);

    let floor_verts = [
        TerrainVertex::new([-8.0, 0.0, -8.0], [0.0, 0.0], 0),
        TerrainVertex::new([-8.0, 0.0, 8.0], [0.0, 1.0], 0),
        TerrainVertex::new([8.0, 0.0, 8.0], [1.0, 1.0], 0),
        TerrainVertex::new([8.0, 0.0, -8.0], [1.0, 0.0], 0),
    ];
    let floor_mesh = TerrainMesh::from_raw(&device, "floor", &floor_verts, &[0, 1, 2, 0, 2, 3]);

    let solid_img = image::RgbaImage::from_pixel(16, 16, image::Rgba([255, 255, 255, 255]));
    let sprite_atlas = create_atlas_from_images(
        &device,
        &queue,
        &billboard_renderer.texture_bind_group_layout,
        &[solid_img],
    );

    let mut wide_billboard = sprite_atlas
        .create_instance_with_world_size(0, [3.0, 0.0, 0.0], [3.0, 2.5], false)
        .expect("wide billboard frame 0");
    wide_billboard.flags |= BILLBOARD_FLAG_SCREEN_ALIGNED;
    wide_billboard.anchor = [0.5, 1.0];
    wide_billboard.tint = [1.0, 1.0, 1.0, 1.0];

    let mut blocker_billboard = sprite_atlas
        .create_instance_with_world_size(0, [1.5, 0.0, 0.0], [2.5, 3.0], false)
        .expect("blocker billboard frame 0");
    blocker_billboard.flags |= BILLBOARD_FLAG_SCREEN_ALIGNED;
    blocker_billboard.anchor = [0.5, 1.0];
    blocker_billboard.tint = [1.0, 1.0, 1.0, 1.0];

    let eye = [7.5f32, 3.0, 4.5];
    let target_pt = [3.0f32, 1.25, 0.0];
    let view = Mat4::look_at_rh(eye, target_pt, [0.0, 1.0, 0.0]);
    let proj = Mat4::perspective_rh_zo(50.0f32.to_radians(), 1.0, 0.5, 100.0);
    let vp = proj.mul_mat4(&view);

    let cols = vp.to_cols_array_2d();
    let rx = cols[0][0];
    let ry = cols[1][0];
    let rz = cols[2][0];
    let r_len = (rx * rx + ry * ry + rz * rz).sqrt();
    let right = [rx / r_len, ry / r_len, rz / r_len];

    let near_world = [3.0 - right[0] * 1.1, 1.25 - right[1] * 1.1, -right[2] * 1.1];
    let center_world = [3.0, 1.25, 0.0];
    let far_world = [3.0 + right[0] * 1.1, 1.25 + right[1] * 1.1, right[2] * 1.1];
    let p_near = world_to_pixel(&vp, near_world, size.0, size.1);
    let p_center = world_to_pixel(&vp, center_world, size.0, size.1);
    let p_far = world_to_pixel(&vp, far_world, size.0, size.1);

    let lights = [PointLight {
        pos: [0.0, 1.5, 0.0, 12.0],
        color: [1.0, 0.95, 0.85, 4.0],
    }];
    let base_uniforms = SceneUniforms {
        view_proj: vp.to_cols_array_2d(),
        camera_pos: [eye[0], eye[1], eye[2], 1.0],
        ..Default::default()
    };
    let lit_uniforms = base_uniforms.with_lighting([0.08, 0.08, 0.08], true, &lights);
    let bounce_uniforms = base_uniforms.with_fire_bounce_lights(&lights);

    let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Wide Billboard Shadow Test Depth"),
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

    let mut render_wide = |uniforms: &SceneUniforms,
                           tint: [f32; 4],
                           enable_shadow_pass: bool,
                           include_blocker: bool|
     -> Vec<u8> {
        let mut wide = wide_billboard;
        wide.tint = tint;
        let instances = if include_blocker {
            vec![wide, blocker_billboard]
        } else {
            vec![wide]
        };
        let instance_buf = billboard_renderer.upload_instances(&device, &queue, &instances);
        terrain_renderer.update_uniforms(&queue, uniforms);

        let target = OffscreenTarget::new(&device, config.target_format, size);
        let mut encoder = device.create_command_encoder(&Default::default());

        if enable_shadow_pass {
            let selected = select_shadowed_lights(
                &lights,
                [0.0, 0.0, 0.0],
                MAX_SHADOWED_POINT_LIGHTS,
                |_, _| 0.0,
            );
            atlas.render_myth2_tfl(
                Some(&device),
                &queue,
                &mut encoder,
                &selected,
                &floor_mesh,
                &[],
                &billboard_renderer,
                &sprite_atlas,
                None,
                0,
                &instance_buf,
                &instances,
                0..instances.len() as u32,
            );
        } else {
            atlas.upload_disabled(&queue);
        }

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Wide Billboard Pass"),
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
            billboard_renderer.render_range(
                &mut pass,
                Some(&terrain_renderer.uniform_bind_group),
                Some(&sprite_atlas.bind_group),
                &instance_buf,
                0..1,
            );
        }

        queue.submit([encoder.finish()]);
        target.read(&device, &queue)
    };

    let unshadowed = render_wide(&lit_uniforms, [1.0, 1.0, 1.0, 1.0], false, false);
    let u_near = luma_at(&unshadowed, size.0, p_near.0, p_near.1);
    let u_center = luma_at(&unshadowed, size.0, p_center.0, p_center.1);
    let u_far = luma_at(&unshadowed, size.0, p_far.0, p_far.1);
    assert!(
        u_near > 0.45 && u_center > 0.45 && u_far > 0.35,
        "unshadowed wide billboard should be brightly lit across width: near={u_near} center={u_center} far={u_far}"
    );

    let self_check = render_wide(&lit_uniforms, [1.0, 1.0, 1.0, 1.0], true, false);
    let s_near = luma_at(&self_check, size.0, p_near.0, p_near.1);
    let s_center = luma_at(&self_check, size.0, p_center.0, p_center.1);
    let s_far = luma_at(&self_check, size.0, p_far.0, p_far.1);
    assert!(
        (s_near - u_near).abs() < 0.03,
        "near edge must not self-shadow: shadowed={s_near} unshadowed={u_near}"
    );
    assert!(
        (s_center - u_center).abs() < 0.03,
        "center must not self-shadow: shadowed={s_center} unshadowed={u_center}"
    );
    assert!(
        (s_far - u_far).abs() < 0.03,
        "far edge must not self-shadow: shadowed={s_far} unshadowed={u_far}"
    );

    let blocked = render_wide(&lit_uniforms, [1.0, 1.0, 1.0, 1.0], true, true);
    let b_near = luma_at(&blocked, size.0, p_near.0, p_near.1);
    let b_center = luma_at(&blocked, size.0, p_center.0, p_center.1);
    let b_far = luma_at(&blocked, size.0, p_far.0, p_far.1);
    assert!(
        b_near < u_near * 0.4 && b_center < u_center * 0.4 && b_far < u_far * 0.45,
        "intervening blocker must shadow wide billboard: near={b_near}/{u_near} center={b_center}/{u_center} far={b_far}/{u_far}"
    );

    let gray_tint = [0.45, 0.45, 0.45, 1.0];
    let bounce_unshadowed = render_wide(&bounce_uniforms, gray_tint, false, false);
    let bounce_self = render_wide(&bounce_uniforms, gray_tint, true, false);
    let bounce_blocked = render_wide(&bounce_uniforms, gray_tint, true, true);
    let bu_far = luma_at(&bounce_unshadowed, size.0, p_far.0, p_far.1);
    let bs_far = luma_at(&bounce_self, size.0, p_far.0, p_far.1);
    let bb_far = luma_at(&bounce_blocked, size.0, p_far.0, p_far.1);
    assert!(
        (bs_far - bu_far).abs() < 0.03,
        "fire-bounce far edge must not self-shadow: shadowed={bs_far} unshadowed={bu_far}"
    );
    assert!(
        bu_far > bb_far + 0.08,
        "fire-bounce wide billboard must receive blocker shadow: unshadowed={bu_far} blocked={bb_far}"
    );
}

#[test]
fn billboard_shaders_validate_wgsl_and_glsl_es_300() {
    use naga::back::glsl;
    for (name, src) in [
        ("billboard", BillboardRenderer::BILLBOARD_SHADER_SRC),
        (
            "billboard_multi",
            BillboardRenderer::BILLBOARD_MULTI_SHADER_SRC,
        ),
    ] {
        let module = naga::front::wgsl::parse_str(src)
            .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(src)));
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let (module, info) = naga::back::pipeline_constants::process_overrides(
            &module,
            &info,
            None,
            &naga::back::PipelineConstants::default(),
        )
        .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let options = glsl::Options {
            version: glsl::Version::Embedded {
                version: 300,
                is_webgl: true,
            },
            ..Default::default()
        };
        for ep in &module.entry_points {
            let pipe = glsl::PipelineOptions {
                shader_stage: ep.stage,
                entry_point: ep.name.clone(),
                multiview: None,
            };
            let mut out = String::new();
            glsl::Writer::new(
                &mut out,
                &module,
                &info,
                &options,
                &pipe,
                naga::proc::BoundsCheckPolicies::default(),
            )
            .and_then(|mut w| w.write().map(|_| ()))
            .unwrap_or_else(|e| panic!("{name}::{}: {e:?}", ep.name));
            assert!(out.starts_with("#version 300 es"), "{name}::{}", ep.name);
        }
    }
}

#[test]
fn colocated_brazier_model_does_not_black_out_point_light() {
    let Some((device, queue)) = gpu("colocated brazier model test", wgpu::Features::empty()) else {
        return;
    };

    let size = (128u32, 128u32);
    let config = RenderPipelineConfig {
        width: size.0,
        height: size.1,
        target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
    };

    let mut terrain_renderer = TerrainRenderer::new(&device, &queue, &config);
    let billboard_renderer = BillboardRenderer::new(&device, &queue, &config);
    let model_renderer = ModelRenderer::new(&device, &queue, &config);
    let atlas = PointLightShadowAtlas::new(&device, &queue);
    terrain_renderer.attach_point_shadow_atlas(&device, &atlas);

    let floor_verts = [
        TerrainVertex::new([-8.0, 0.0, -8.0], [0.0, 0.0], 0),
        TerrainVertex::new([-8.0, 0.0, 8.0], [0.0, 1.0], 0),
        TerrainVertex::new([8.0, 0.0, 8.0], [1.0, 1.0], 0),
        TerrainVertex::new([8.0, 0.0, -8.0], [1.0, 0.0], 0),
    ];
    let floor_mesh = TerrainMesh::from_raw(&device, "floor", &floor_verts, &[0, 1, 2, 0, 2, 3]);

    let brazier_verts = [
        ModelVertex::new([-0.55, 0.0, -0.55], [0.0, 0.0, -1.0], [0.0, 1.0]),
        ModelVertex::new([0.55, 0.0, -0.55], [0.0, 0.0, -1.0], [1.0, 1.0]),
        ModelVertex::new([0.55, 2.2, -0.55], [0.0, 0.0, -1.0], [1.0, 0.0]),
        ModelVertex::new([-0.55, 2.2, -0.55], [0.0, 0.0, -1.0], [0.0, 0.0]),
        ModelVertex::new([-0.55, 0.0, 0.55], [0.0, 0.0, 1.0], [0.0, 1.0]),
        ModelVertex::new([0.55, 0.0, 0.55], [0.0, 0.0, 1.0], [1.0, 1.0]),
        ModelVertex::new([0.55, 2.2, 0.55], [0.0, 0.0, 1.0], [1.0, 0.0]),
        ModelVertex::new([-0.55, 2.2, 0.55], [0.0, 0.0, 1.0], [0.0, 0.0]),
        ModelVertex::new([0.55, 0.0, -0.55], [1.0, 0.0, 0.0], [0.0, 1.0]),
        ModelVertex::new([0.55, 0.0, 0.55], [1.0, 0.0, 0.0], [1.0, 1.0]),
        ModelVertex::new([0.55, 2.2, 0.55], [1.0, 0.0, 0.0], [1.0, 0.0]),
        ModelVertex::new([0.55, 2.2, -0.55], [1.0, 0.0, 0.0], [0.0, 0.0]),
        ModelVertex::new([-0.55, 0.0, -0.55], [-1.0, 0.0, 0.0], [0.0, 1.0]),
        ModelVertex::new([-0.55, 0.0, 0.55], [-1.0, 0.0, 0.0], [1.0, 1.0]),
        ModelVertex::new([-0.55, 2.2, 0.55], [-1.0, 0.0, 0.0], [1.0, 0.0]),
        ModelVertex::new([-0.55, 2.2, -0.55], [-1.0, 0.0, 0.0], [0.0, 0.0]),
    ];
    let brazier_indices = [
        0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7, 8, 9, 10, 8, 10, 11, 12, 13, 14, 12, 14, 15,
    ];
    let brazier_mesh = ModelMesh::from_raw(
        &device,
        "colocated_brazier",
        &brazier_verts,
        &brazier_indices,
    );
    let mut brazier_matrix = ModelUniforms::default().model_matrix;
    brazier_matrix[3] = [-0.1, 0.0, 0.05, 1.0];
    let (_brazier_buf, brazier_bg) =
        model_renderer.create_model_bind_group(&device, &brazier_matrix, &[1.0, 1.0, 1.0, 1.0]);

    let wall_verts = [
        ModelVertex::new([0.0, 0.0, -1.5], [-1.0, 0.0, 0.0], [0.0, 1.0]),
        ModelVertex::new([0.0, 0.0, 1.5], [-1.0, 0.0, 0.0], [1.0, 1.0]),
        ModelVertex::new([0.0, 3.0, 1.5], [-1.0, 0.0, 0.0], [1.0, 0.0]),
        ModelVertex::new([0.0, 3.0, -1.5], [-1.0, 0.0, 0.0], [0.0, 0.0]),
    ];
    let wall_mesh = ModelMesh::from_raw(&device, "distant_wall", &wall_verts, &[0, 1, 2, 0, 2, 3]);
    let mut wall_matrix = ModelUniforms::default().model_matrix;
    wall_matrix[3] = [2.0, 0.0, 0.0, 1.0];
    let (_wall_buf, wall_bg) =
        model_renderer.create_model_bind_group(&device, &wall_matrix, &[1.0, 1.0, 1.0, 1.0]);

    let solid_img = image::RgbaImage::from_pixel(16, 16, image::Rgba([255, 255, 255, 255]));
    let sprite_atlas = create_atlas_from_images(
        &device,
        &queue,
        &billboard_renderer.texture_bind_group_layout,
        &[solid_img],
    );
    let empty_billboard_buf = BillboardRenderer::create_instance_buffer(&device, &[]);

    let view = Mat4::look_at_rh([0.0, 20.0, 0.001], [0.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
    let proj = Mat4::perspective_rh_zo(55.0f32.to_radians(), 1.0, 0.5, 100.0);
    let vp = proj.mul_mat4(&view);

    let lights = [PointLight {
        pos: [0.0, 1.0, 0.0, 10.0],
        color: [1.0, 0.95, 0.85, 4.0],
    }];
    let lit_uniforms = SceneUniforms {
        view_proj: vp.to_cols_array_2d(),
        camera_pos: [0.0, 20.0, 0.001, 1.0],
        ..Default::default()
    }
    .with_lighting([0.08, 0.08, 0.08], true, &lights);
    terrain_renderer.update_uniforms(&queue, &lit_uniforms);

    let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Brazier Test Depth"),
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

    let selected = select_shadowed_lights(
        &lights,
        [0.0, 0.0, 0.0],
        MAX_SHADOWED_POINT_LIGHTS,
        |_, _| 0.0,
    );
    let target = OffscreenTarget::new(&device, config.target_format, size);
    let mut encoder = device.create_command_encoder(&Default::default());
    atlas.render_myth2_tfl(
        Some(&device),
        &queue,
        &mut encoder,
        &selected,
        &floor_mesh,
        &[(&brazier_bg, &brazier_mesh), (&wall_bg, &wall_mesh)],
        &billboard_renderer,
        &sprite_atlas,
        None,
        0,
        &empty_billboard_buf,
        &[],
        0..0,
    );
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Brazier Floor Pass"),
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
        terrain_renderer.render_terrain(&mut pass, &floor_mesh, None);
    }
    queue.submit([encoder.finish()]);
    let px = target.read(&device, &queue);

    let p_blocked = world_to_pixel(&vp, [4.5, 0.0, 0.0], size.0, size.1);
    let p_neg_x = world_to_pixel(&vp, [-4.5, 0.0, 0.0], size.0, size.1);
    let p_pos_z = world_to_pixel(&vp, [0.0, 0.0, 4.5], size.0, size.1);
    let p_neg_z = world_to_pixel(&vp, [0.0, 0.0, -4.5], size.0, size.1);

    let l_blocked = luma_at(&px, size.0, p_blocked.0, p_blocked.1);
    let l_neg_x = luma_at(&px, size.0, p_neg_x.0, p_neg_x.1);
    let l_pos_z = luma_at(&px, size.0, p_pos_z.0, p_pos_z.1);
    let l_neg_z = luma_at(&px, size.0, p_neg_z.0, p_neg_z.1);

    assert!(
        l_neg_x > 0.35 && l_pos_z > 0.35 && l_neg_z > 0.35,
        "colocated brazier model must not black out surrounding floor: -X={l_neg_x} +Z={l_pos_z} -Z={l_neg_z}"
    );
    assert!(
        l_blocked < l_pos_z * 0.35,
        "distant wall model must still cast shadow: blocked={l_blocked} lit={l_pos_z}"
    );
}

#[test]
fn world_quad_spanning_shadow_boundary_evaluates_shadow_per_fragment() {
    let Some((device, queue)) = gpu("world quad shadow boundary test", wgpu::Features::empty())
    else {
        return;
    };

    let size = (128u32, 128u32);
    let config = RenderPipelineConfig {
        width: size.0,
        height: size.1,
        target_format: wgpu::TextureFormat::Rgba8Unorm,
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
    };

    let mut terrain_renderer = TerrainRenderer::new(&device, &queue, &config);
    let mut billboard_renderer = BillboardRenderer::new(&device, &queue, &config);
    let model_renderer = ModelRenderer::new(&device, &queue, &config);
    let atlas = PointLightShadowAtlas::new(&device, &queue);
    terrain_renderer.attach_point_shadow_atlas(&device, &atlas);

    let floor_verts = [
        TerrainVertex::new([-8.0, 0.0, -8.0], [0.0, 0.0], 0),
        TerrainVertex::new([-8.0, 0.0, 8.0], [0.0, 1.0], 0),
        TerrainVertex::new([8.0, 0.0, 8.0], [1.0, 1.0], 0),
        TerrainVertex::new([8.0, 0.0, -8.0], [1.0, 0.0], 0),
    ];
    let floor_mesh = TerrainMesh::from_raw(&device, "floor", &floor_verts, &[0, 1, 2, 0, 2, 3]);

    let blocker_verts = [
        ModelVertex::new([0.0, 0.0, -1.5], [-1.0, 0.0, 0.0], [0.0, 1.0]),
        ModelVertex::new([0.0, 0.0, 1.5], [-1.0, 0.0, 0.0], [1.0, 1.0]),
        ModelVertex::new([0.0, 3.0, 1.5], [-1.0, 0.0, 0.0], [1.0, 0.0]),
        ModelVertex::new([0.0, 3.0, -1.5], [-1.0, 0.0, 0.0], [0.0, 0.0]),
    ];
    let blocker_mesh =
        ModelMesh::from_raw(&device, "wall_blocker", &blocker_verts, &[0, 1, 2, 0, 2, 3]);
    let mut blocker_matrix = ModelUniforms::default().model_matrix;
    blocker_matrix[3] = [2.0, 0.0, 0.0, 1.0];
    let (_blocker_buf, blocker_bg) =
        model_renderer.create_model_bind_group(&device, &blocker_matrix, &[1.0, 1.0, 1.0, 1.0]);

    let solid_img = image::RgbaImage::from_pixel(16, 16, image::Rgba([255, 255, 255, 255]));
    let sprite_atlas = create_atlas_from_images(
        &device,
        &queue,
        &billboard_renderer.texture_bind_group_layout,
        &[solid_img],
    );
    let frame = sprite_atlas.frame(0).expect("frame 0");
    let quad = BillboardInstance::world_quad(
        [
            [3.5, 0.1, 4.5],
            [5.5, 0.1, 4.5],
            [5.5, 0.1, -1.0],
            [3.5, 0.1, -1.0],
        ],
        frame.uv_min,
        frame.uv_max,
    )
    .with_layer(frame.layer)
    .with_atlas_shard(frame.shard)
    .with_tint([1.0, 1.0, 1.0, 1.0]);
    let quads = [quad];
    let quad_buf = billboard_renderer.upload_instances(&device, &queue, &quads);

    let view = Mat4::look_at_rh([4.5, 14.0, 1.8], [4.5, 0.1, 1.75], [0.0, 0.0, -1.0]);
    let proj = Mat4::perspective_rh_zo(55.0f32.to_radians(), 1.0, 0.5, 100.0);
    let vp = proj.mul_mat4(&view);

    let lights = [PointLight {
        pos: [0.0, 1.2, 0.0, 14.0],
        color: [1.0, 0.95, 0.85, 5.0],
    }];
    let lit_uniforms = SceneUniforms {
        view_proj: vp.to_cols_array_2d(),
        camera_pos: [4.5, 14.0, 1.8, 1.0],
        ..Default::default()
    }
    .with_lighting([0.08, 0.08, 0.08], true, &lights);
    terrain_renderer.update_uniforms(&queue, &lit_uniforms);

    let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("World Quad Shadow Depth"),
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

    let selected = select_shadowed_lights(
        &lights,
        [0.0, 0.0, 0.0],
        MAX_SHADOWED_POINT_LIGHTS,
        |_, _| 0.0,
    );
    let target = OffscreenTarget::new(&device, config.target_format, size);
    let mut encoder = device.create_command_encoder(&Default::default());
    atlas.render_myth2_tfl(
        Some(&device),
        &queue,
        &mut encoder,
        &selected,
        &floor_mesh,
        &[(&blocker_bg, &blocker_mesh)],
        &billboard_renderer,
        &sprite_atlas,
        None,
        0,
        &quad_buf,
        &quads,
        0..1,
    );
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("World Quad Shadow Pass"),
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
        billboard_renderer.render_range(
            &mut pass,
            Some(&terrain_renderer.uniform_bind_group),
            Some(&sprite_atlas.bind_group),
            &quad_buf,
            0..1,
        );
    }
    queue.submit([encoder.finish()]);
    let px = target.read(&device, &queue);

    let p_lit = world_to_pixel(&vp, [4.5, 0.1, 3.8], size.0, size.1);
    let p_shadowed = world_to_pixel(&vp, [4.5, 0.1, 0.0], size.0, size.1);
    let l_lit = luma_at(&px, size.0, p_lit.0, p_lit.1);
    let l_shadowed = luma_at(&px, size.0, p_shadowed.0, p_shadowed.1);
    assert!(
        l_lit > 0.3,
        "unblocked half of WORLD_QUAD should be brightly lit, got {l_lit}"
    );
    assert!(
        l_shadowed < l_lit * 0.35,
        "blocked half of WORLD_QUAD must be shadowed even when c0 is lit: shadowed={l_shadowed} lit={l_lit}"
    );
}

#[test]
fn lazy_point_shadow_atlas_allocates_on_first_use_and_shares_pipelines() {
    let Some((device, queue)) = gpu("lazy point shadow atlas test", wgpu::Features::empty()) else {
        return;
    };

    let shared_pipelines = std::sync::Arc::new(std::sync::OnceLock::new());
    let atlas_a = PointLightShadowAtlas::new_lazy(Some(std::sync::Arc::clone(&shared_pipelines)));
    assert!(!atlas_a.is_allocated());
    assert!(shared_pipelines.get().is_none());

    atlas_a.upload_disabled(&queue);
    assert!(!atlas_a.is_allocated());
    assert!(shared_pipelines.get().is_none());

    assert!(atlas_a.ensure_allocated(&device));
    assert!(atlas_a.is_allocated());
    assert!(shared_pipelines.get().is_some());
    assert!(!atlas_a.ensure_allocated(&device));

    let atlas_b = PointLightShadowAtlas::new_lazy(Some(std::sync::Arc::clone(&shared_pipelines)));
    assert!(!atlas_b.is_allocated());
    assert!(atlas_b.ensure_allocated(&device));
    assert!(atlas_b.is_allocated());
    assert_eq!(
        atlas_a.face_bind_group_layout(),
        atlas_b.face_bind_group_layout()
    );

    let pipelines = shared_pipelines.get().expect("pipelines initialized");
    let atlas_c = PointLightShadowAtlas::sharing_pipelines(&device, &queue, pipelines);
    assert!(atlas_c.is_allocated());
    assert_eq!(
        atlas_a.face_bind_group_layout(),
        atlas_c.face_bind_group_layout()
    );
}

#[test]
fn night_billboard_soft_knee_compresses_blast_blood_without_clipping_to_lava() {
    let Some((device, queue)) = gpu("billboard soft knee test", wgpu::Features::empty()) else {
        return;
    };

    let size = (64u32, 64u32);
    let config = RenderPipelineConfig {
        width: size.0,
        height: size.1,
        target_format: wgpu::TextureFormat::Rgba8Unorm,
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
    };

    let mut terrain_renderer = TerrainRenderer::new(&device, &queue, &config);
    let mut billboard_renderer = BillboardRenderer::new(&device, &queue, &config);
    let atlas = PointLightShadowAtlas::new(&device, &queue);
    atlas.upload_disabled(&queue);
    terrain_renderer.attach_point_shadow_atlas(&device, &atlas);

    let blood_img = image::RgbaImage::from_pixel(16, 16, image::Rgba([115, 10, 10, 255]));
    let sprite_atlas = create_atlas_from_images(
        &device,
        &queue,
        &billboard_renderer.texture_bind_group_layout,
        &[blood_img],
    );
    let mut blood = sprite_atlas
        .create_instance_with_world_size(0, [0.0, 0.0, 0.0], [3.0, 3.0], false)
        .expect("blood frame 0");
    blood.flags |= BILLBOARD_FLAG_SCREEN_ALIGNED;
    blood.anchor = [0.5, 0.5];
    let billboards = [blood];
    let billboard_buf = billboard_renderer.upload_instances(&device, &queue, &billboards);

    let view = Mat4::look_at_rh([0.0, 0.0, 6.0], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    let proj = Mat4::perspective_rh_zo(50.0f32.to_radians(), 1.0, 0.5, 100.0);
    let vp = proj.mul_mat4(&view);

    let blast_lights = [PointLight {
        pos: [0.0, 0.0, 0.0, 12.5],
        color: [1.0, 0.56, 0.16, 5.5],
    }];
    let uniforms = SceneUniforms {
        view_proj: vp.to_cols_array_2d(),
        camera_pos: [0.0, 0.0, 6.0, 1.0],
        ..Default::default()
    }
    .with_lighting([0.325, 0.377, 0.481], true, &blast_lights);
    terrain_renderer.update_uniforms(&queue, &uniforms);

    let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Soft Knee Depth"),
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
    let target = OffscreenTarget::new(&device, config.target_format, size);

    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Soft Knee Billboard Pass"),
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
        billboard_renderer.render_range(
            &mut pass,
            Some(&terrain_renderer.uniform_bind_group),
            Some(&sprite_atlas.bind_group),
            &billboard_buf,
            0..1,
        );
    }
    queue.submit([encoder.finish()]);

    let px = target.read(&device, &queue);
    let idx = (((size.1 / 2) * size.0 + (size.0 / 2)) * 4) as usize;
    let r = f32::from(px[idx]) / 255.0;
    let g = f32::from(px[idx + 1]) / 255.0;
    let b = f32::from(px[idx + 2]) / 255.0;
    assert!(
        r > 0.45 && r < 0.80,
        "blood inside blast should be brightly lit crimson without clipping to neon red: rgb=({r:.3}, {g:.3}, {b:.3})"
    );
    assert!(
        g < 0.12 && b < 0.12,
        "blood green/blue channels should stay dark crimson: rgb=({r:.3}, {g:.3}, {b:.3})"
    );
}

#[test]
fn daytime_smoke_and_model_bounce_preserve_blue_lightning_hue() {
    let Some((device, queue)) = gpu("daytime bounce color test", wgpu::Features::empty()) else {
        return;
    };
    let size = (96u32, 96u32);
    let config = RenderPipelineConfig {
        width: size.0,
        height: size.1,
        target_format: wgpu::TextureFormat::Rgba8Unorm,
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
    };
    let mut terrain_renderer = TerrainRenderer::new(&device, &queue, &config);
    let mut billboard_renderer = BillboardRenderer::new(&device, &queue, &config);
    let model_renderer = ModelRenderer::new(&device, &queue, &config);
    let atlas = PointLightShadowAtlas::new(&device, &queue);
    atlas.upload_disabled(&queue);
    terrain_renderer.attach_point_shadow_atlas(&device, &atlas);

    let grey_img = image::RgbaImage::from_pixel(16, 16, image::Rgba([102, 102, 102, 255]));
    let sprite_atlas = create_atlas_from_images(
        &device,
        &queue,
        &billboard_renderer.texture_bind_group_layout,
        std::slice::from_ref(&grey_img),
    );
    let mut smoke = sprite_atlas
        .create_instance_with_world_size(0, [0.0, 0.0, 0.0], [3.0, 3.0], false)
        .expect("smoke frame 0");
    smoke.flags |=
        BILLBOARD_FLAG_SCREEN_ALIGNED | mandrake_view::billboard::BILLBOARD_FLAG_FIRE_SMOKE;
    smoke.anchor = [0.5, 0.5];
    let billboard_buf = billboard_renderer.upload_instances(&device, &queue, &[smoke]);

    let view = Mat4::look_at_rh([0.0, 0.0, 6.0], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    let proj = Mat4::perspective_rh_zo(50.0f32.to_radians(), 1.0, 0.5, 100.0);
    let vp = proj.mul_mat4(&view);

    let blue_light = [PointLight {
        pos: [0.0, -0.5, 0.5, 14.0],
        color: [0.35, 0.72, 1.0, 1.4],
    }];
    let uniforms = SceneUniforms {
        view_proj: vp.to_cols_array_2d(),
        camera_pos: [0.0, 0.0, 6.0, 1.0],
        ..Default::default()
    }
    .with_fire_bounce_lights(&blue_light);
    assert_eq!(uniforms.ambient_tint[3], 0.0);
    assert_eq!(uniforms.light_params, [1, 1, 0, 0]);
    terrain_renderer.update_uniforms(&queue, &uniforms);

    let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Daytime Bounce Depth"),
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
    let target = OffscreenTarget::new(&device, config.target_format, size);

    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Daytime Smoke Bounce Pass"),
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
        billboard_renderer.render_range(
            &mut pass,
            Some(&terrain_renderer.uniform_bind_group),
            Some(&sprite_atlas.bind_group),
            &billboard_buf,
            0..1,
        );
    }
    queue.submit([encoder.finish()]);

    let px = target.read(&device, &queue);
    let idx = (((size.1 * 2 / 3) * size.0 + (size.0 / 2)) * 4) as usize;
    let r = f32::from(px[idx]) / 255.0;
    let g = f32::from(px[idx + 1]) / 255.0;
    let b = f32::from(px[idx + 2]) / 255.0;
    assert!(
        b > g && g > r && b > 0.55,
        "smoke under blue lightning bounce must stay cool blue-white: rgb=({r:.3}, {g:.3}, {b:.3})"
    );

    let quad_verts = [
        ModelVertex::new([-2.0, -2.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0]),
        ModelVertex::new([2.0, -2.0, 0.0], [0.0, 0.0, 1.0], [1.0, 1.0]),
        ModelVertex::new([2.0, 2.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0]),
        ModelVertex::new([-2.0, 2.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0]),
    ];
    let model_mesh = ModelMesh::from_raw(&device, "daytime_quad", &quad_verts, &[0, 1, 2, 0, 2, 3]);
    let model_tex_bg =
        model_renderer.create_texture_bind_group(&device, &queue, &grey_img, Some("grey"));
    let (_model_buf, model_bg) = model_renderer.create_model_bind_group(
        &device,
        &ModelUniforms::default().model_matrix,
        &[1.0, 1.0, 1.0, 1.0],
    );
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Daytime Model Bounce Pass"),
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
            Some(&model_tex_bg),
            Some(&model_bg),
            &model_mesh,
        );
    }
    queue.submit([encoder.finish()]);

    let px = target.read(&device, &queue);
    let idx = (((size.1 / 2) * size.0 + (size.0 / 2)) * 4) as usize;
    let mr = f32::from(px[idx]) / 255.0;
    let mg = f32::from(px[idx + 1]) / 255.0;
    let mb = f32::from(px[idx + 2]) / 255.0;
    assert!(
        mb > mg && mg > mr,
        "3D model under blue daytime bounce must preserve cool blue hue: rgb=({mr:.3}, {mg:.3}, {mb:.3})"
    );
}

#[test]
fn negative_lights_darken_terrain_models_billboards_and_respect_point_shadows() {
    let Some((device, queue)) = gpu("negative light shader test", wgpu::Features::empty()) else {
        return;
    };
    let size = (96u32, 96u32);
    let config = RenderPipelineConfig {
        width: size.0,
        height: size.1,
        target_format: wgpu::TextureFormat::Rgba8Unorm,
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
    };
    let mut terrain_renderer = TerrainRenderer::new(&device, &queue, &config);
    let mut billboard_renderer = BillboardRenderer::new(&device, &queue, &config);
    let model_renderer = ModelRenderer::new(&device, &queue, &config);
    let atlas = PointLightShadowAtlas::new(&device, &queue);
    atlas.upload_disabled(&queue);
    terrain_renderer.attach_point_shadow_atlas(&device, &atlas);

    let grey_img = image::RgbaImage::from_pixel(16, 16, image::Rgba([180, 180, 180, 255]));
    let terrain_bg =
        terrain_renderer.create_texture_bind_group(&device, &queue, 16, 16, grey_img.as_raw());
    let model_tex_bg =
        model_renderer.create_texture_bind_group(&device, &queue, &grey_img, Some("grey_mod"));
    let (_model_buf, model_bg) = model_renderer.create_model_bind_group(
        &device,
        &ModelUniforms::default().model_matrix,
        &[1.0, 1.0, 1.0, 1.0],
    );
    let sprite_atlas = create_atlas_from_images(
        &device,
        &queue,
        &billboard_renderer.texture_bind_group_layout,
        std::slice::from_ref(&grey_img),
    );

    let floor_verts = [
        TerrainVertex::new([-8.0, 0.0, -8.0], [0.0, 0.0], 0),
        TerrainVertex::new([-8.0, 0.0, 8.0], [0.0, 1.0], 0),
        TerrainVertex::new([8.0, 0.0, 8.0], [1.0, 1.0], 0),
        TerrainVertex::new([8.0, 0.0, -8.0], [1.0, 0.0], 0),
    ];
    let floor_mesh = TerrainMesh::from_raw(&device, "neg_floor", &floor_verts, &[0, 1, 2, 0, 2, 3]);

    let quad_verts = [
        ModelVertex::new([-2.0, -2.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0]),
        ModelVertex::new([2.0, -2.0, 0.0], [0.0, 0.0, 1.0], [1.0, 1.0]),
        ModelVertex::new([2.0, 2.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0]),
        ModelVertex::new([-2.0, 2.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0]),
    ];
    let model_mesh = ModelMesh::from_raw(&device, "neg_quad", &quad_verts, &[0, 1, 2, 0, 2, 3]);

    let mut plain_bb = sprite_atlas
        .create_instance_with_world_size(0, [0.0, 0.0, 0.0], [3.0, 3.0], false)
        .expect("bb frame 0");
    plain_bb.flags |= BILLBOARD_FLAG_SCREEN_ALIGNED;
    plain_bb.anchor = [0.5, 0.5];
    let mut smoke_bb = plain_bb;
    smoke_bb.flags |= mandrake_view::billboard::BILLBOARD_FLAG_FIRE_SMOKE;
    let plain_buf = billboard_renderer.upload_instances(&device, &queue, &[plain_bb]);
    let smoke_buf = billboard_renderer.upload_instances(&device, &queue, &[smoke_bb]);

    let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Neg Light Depth"),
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

    let view_front = Mat4::look_at_rh([0.0, 0.0, 6.0], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    let proj = Mat4::perspective_rh_zo(50.0f32.to_radians(), 1.0, 0.5, 100.0);
    let vp_front = proj.mul_mat4(&view_front);

    let view_top = Mat4::look_at_rh([0.0, 16.0, 0.001], [0.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
    let vp_top = proj.mul_mat4(&view_top);

    let sample_center = |px: &[u8]| -> [f32; 3] {
        let idx = (((size.1 / 2) * size.0 + (size.0 / 2)) * 4) as usize;
        [
            f32::from(px[idx]) / 255.0,
            f32::from(px[idx + 1]) / 255.0,
            f32::from(px[idx + 2]) / 255.0,
        ]
    };

    let render_kind = |uniforms: &SceneUniforms, kind: u8| -> [f32; 3] {
        terrain_renderer.update_uniforms(&queue, uniforms);
        let target = OffscreenTarget::new(&device, config.target_format, size);
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Neg Light Pass"),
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
            match kind {
                0 => terrain_renderer.render_terrain(&mut pass, &floor_mesh, Some(&terrain_bg)),
                1 => model_renderer.render(
                    &mut pass,
                    &terrain_renderer.uniform_bind_group,
                    Some(&model_tex_bg),
                    Some(&model_bg),
                    &model_mesh,
                ),
                2 => billboard_renderer.render_range(
                    &mut pass,
                    Some(&terrain_renderer.uniform_bind_group),
                    Some(&sprite_atlas.bind_group),
                    &plain_buf,
                    0..1,
                ),
                _ => billboard_renderer.render_range(
                    &mut pass,
                    Some(&terrain_renderer.uniform_bind_group),
                    Some(&sprite_atlas.bind_group),
                    &smoke_buf,
                    0..1,
                ),
            }
        }
        queue.submit([encoder.finish()]);
        sample_center(&target.read(&device, &queue))
    };

    let neutral_void_top = [PointLight {
        pos: [0.0, 0.8, 0.0, 12.0],
        color: [1.0, 1.0, 1.0, -4.0],
    }];
    let tinted_void_top = [PointLight {
        pos: [0.0, 0.8, 0.0, 12.0],
        color: [1.0, 1.0, 0.15, -4.0],
    }];
    let neutral_void_front = [PointLight {
        pos: [0.0, 0.0, 0.8, 12.0],
        color: [1.0, 1.0, 1.0, -4.0],
    }];
    let tinted_void_front = [PointLight {
        pos: [0.0, 0.0, 0.8, 12.0],
        color: [1.0, 1.0, 0.15, -4.0],
    }];

    for (mode_name, is_night) in [("night", true), ("daytime", false)] {
        for kind in 0..4u8 {
            let (vp, cam, neutral, tinted) = if kind == 0 {
                (
                    vp_top,
                    [0.0, 16.0, 0.001, 1.0],
                    &neutral_void_top,
                    &tinted_void_top,
                )
            } else {
                (
                    vp_front,
                    [0.0, 0.0, 6.0, 1.0],
                    &neutral_void_front,
                    &tinted_void_front,
                )
            };
            let base_u = SceneUniforms {
                view_proj: vp.to_cols_array_2d(),
                camera_pos: cam,
                ..Default::default()
            };
            let unlit = if is_night {
                base_u.with_lighting([0.7, 0.7, 0.7], true, &[])
            } else {
                base_u.with_fire_bounce_lights(&[])
            };
            let dark_neutral = if is_night {
                base_u.with_lighting([0.7, 0.7, 0.7], true, neutral)
            } else {
                base_u.with_fire_bounce_lights(neutral)
            };
            let dark_tinted = if is_night {
                base_u.with_lighting([0.7, 0.7, 0.7], true, tinted)
            } else {
                base_u.with_fire_bounce_lights(tinted)
            };

            let c_base = render_kind(&unlit, kind);
            let c_neg = render_kind(&dark_neutral, kind);
            let c_tint = render_kind(&dark_tinted, kind);

            assert!(
                c_neg[0] < c_base[0] * 0.25
                    && c_neg[1] < c_base[1] * 0.25
                    && c_neg[2] < c_base[2] * 0.25,
                "{mode_name} kind={kind}: neutral void must strongly darken all channels: base={c_base:?} neg={c_neg:?}"
            );
            assert!(
                c_tint[2] > c_tint[0] * 2.5 && c_tint[2] > c_tint[1] * 2.5,
                "{mode_name} kind={kind}: tinted [1,1,0.15] void must drain R/G while leaving B: tint={c_tint:?}"
            );
        }
    }

    let blocker_verts = [
        ModelVertex::new([0.0, 0.0, -2.0], [-1.0, 0.0, 0.0], [0.0, 1.0]),
        ModelVertex::new([0.0, 0.0, 2.0], [-1.0, 0.0, 0.0], [1.0, 1.0]),
        ModelVertex::new([0.0, 3.0, 2.0], [-1.0, 0.0, 0.0], [1.0, 0.0]),
        ModelVertex::new([0.0, 3.0, -2.0], [-1.0, 0.0, 0.0], [0.0, 0.0]),
    ];
    let blocker_mesh =
        ModelMesh::from_raw(&device, "neg_blocker", &blocker_verts, &[0, 1, 2, 0, 2, 3]);
    let mut blocker_matrix = ModelUniforms::default().model_matrix;
    blocker_matrix[3] = [2.0, 0.0, 0.0, 1.0];
    let (_blocker_buf, blocker_bg) =
        model_renderer.create_model_bind_group(&device, &blocker_matrix, &[1.0, 1.0, 1.0, 1.0]);

    let shadow_light = [PointLight {
        pos: [0.0, 1.0, 0.0, 12.0],
        color: [1.0, 1.0, 1.0, -5.0],
    }];
    let selected = select_shadowed_lights(
        &shadow_light,
        [0.0, 0.0, 0.0],
        MAX_SHADOWED_POINT_LIGHTS,
        |_, _| 0.0,
    );
    assert_eq!(selected.count, 1);

    let shadow_u = SceneUniforms {
        view_proj: vp_top.to_cols_array_2d(),
        camera_pos: [0.0, 16.0, 0.001, 1.0],
        ..Default::default()
    }
    .with_fire_bounce_lights(&shadow_light);
    terrain_renderer.update_uniforms(&queue, &shadow_u);
    let target = OffscreenTarget::new(&device, config.target_format, size);
    let mut encoder = device.create_command_encoder(&Default::default());
    atlas.render_myth2_tfl(
        Some(&device),
        &queue,
        &mut encoder,
        &selected,
        &floor_mesh,
        &[(&blocker_bg, &blocker_mesh)],
        &billboard_renderer,
        &sprite_atlas,
        None,
        0,
        &plain_buf,
        &[],
        0..0,
    );
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Neg Shadow Floor Pass"),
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
        terrain_renderer.render_terrain(&mut pass, &floor_mesh, Some(&terrain_bg));
    }
    queue.submit([encoder.finish()]);
    let px = target.read(&device, &queue);
    let p_open = world_to_pixel(&vp_top, [-4.0, 0.0, 0.0], size.0, size.1);
    let p_occluded = world_to_pixel(&vp_top, [4.0, 0.0, 0.0], size.0, size.1);
    let l_open = luma_at(&px, size.0, p_open.0, p_open.1);
    let l_occluded = luma_at(&px, size.0, p_occluded.0, p_occluded.1);
    assert!(
        l_occluded > l_open * 1.4,
        "occluded side behind blocker must stay brighter than unblocked void side: occluded={l_occluded:.3} open={l_open:.3}"
    );
}

#[test]
fn continuous_ambient_blend_interpolates_terrain_models_and_billboards_with_pos_and_neg_lights() {
    let Some((device, queue)) = gpu("continuous ambient blend test", wgpu::Features::empty())
    else {
        return;
    };
    let size = (96u32, 96u32);
    let config = RenderPipelineConfig {
        width: size.0,
        height: size.1,
        target_format: wgpu::TextureFormat::Rgba8Unorm,
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
    };
    let mut terrain_renderer = TerrainRenderer::new(&device, &queue, &config);
    let mut billboard_renderer = BillboardRenderer::new(&device, &queue, &config);
    let model_renderer = ModelRenderer::new(&device, &queue, &config);
    let atlas = PointLightShadowAtlas::new(&device, &queue);
    atlas.upload_disabled(&queue);
    terrain_renderer.attach_point_shadow_atlas(&device, &atlas);

    let bright_img = image::RgbaImage::from_pixel(16, 16, image::Rgba([210, 200, 190, 255]));
    let terrain_bg =
        terrain_renderer.create_texture_bind_group(&device, &queue, 16, 16, bright_img.as_raw());
    let model_tex_bg =
        model_renderer.create_texture_bind_group(&device, &queue, &bright_img, Some("blend_mod"));
    let (_model_buf, model_bg) = model_renderer.create_model_bind_group(
        &device,
        &ModelUniforms::default().model_matrix,
        &[1.0, 1.0, 1.0, 1.0],
    );
    let sprite_atlas = create_atlas_from_images(
        &device,
        &queue,
        &billboard_renderer.texture_bind_group_layout,
        std::slice::from_ref(&bright_img),
    );

    let floor_verts = [
        TerrainVertex::new([-8.0, 0.0, -8.0], [0.0, 0.0], 0),
        TerrainVertex::new([-8.0, 0.0, 8.0], [0.0, 1.0], 0),
        TerrainVertex::new([8.0, 0.0, 8.0], [1.0, 1.0], 0),
        TerrainVertex::new([8.0, 0.0, -8.0], [1.0, 0.0], 0),
    ];
    let floor_mesh =
        TerrainMesh::from_raw(&device, "blend_floor", &floor_verts, &[0, 1, 2, 0, 2, 3]);

    let quad_verts = [
        ModelVertex::new([-2.0, -2.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0]),
        ModelVertex::new([2.0, -2.0, 0.0], [0.0, 0.0, 1.0], [1.0, 1.0]),
        ModelVertex::new([2.0, 2.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0]),
        ModelVertex::new([-2.0, 2.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0]),
    ];
    let model_mesh = ModelMesh::from_raw(&device, "blend_quad", &quad_verts, &[0, 1, 2, 0, 2, 3]);

    let mut plain_bb = sprite_atlas
        .create_instance_with_world_size(0, [0.0, 0.0, 0.0], [3.0, 3.0], false)
        .expect("bb frame 0");
    plain_bb.flags |= BILLBOARD_FLAG_SCREEN_ALIGNED;
    plain_bb.anchor = [0.5, 0.5];
    let mut smoke_bb = plain_bb;
    smoke_bb.flags |= mandrake_view::billboard::BILLBOARD_FLAG_FIRE_SMOKE;
    let plain_buf = billboard_renderer.upload_instances(&device, &queue, &[plain_bb]);
    let smoke_buf = billboard_renderer.upload_instances(&device, &queue, &[smoke_bb]);

    let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Blend Light Depth"),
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

    let view_front = Mat4::look_at_rh([0.0, 0.0, 6.0], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    let proj = Mat4::perspective_rh_zo(50.0f32.to_radians(), 1.0, 0.5, 100.0);
    let vp_front = proj.mul_mat4(&view_front);
    let view_top = Mat4::look_at_rh([0.0, 16.0, 0.001], [0.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
    let vp_top = proj.mul_mat4(&view_top);

    let render_kind = |u: &SceneUniforms, kind: u8| -> [f32; 3] {
        terrain_renderer.update_uniforms(&queue, u);
        let target = OffscreenTarget::new(&device, config.target_format, size);
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Continuous Blend Pass"),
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
            match kind {
                0 => terrain_renderer.render_terrain(&mut pass, &floor_mesh, Some(&terrain_bg)),
                1 => model_renderer.render(
                    &mut pass,
                    &terrain_renderer.uniform_bind_group,
                    Some(&model_tex_bg),
                    Some(&model_bg),
                    &model_mesh,
                ),
                2 => billboard_renderer.render_range(
                    &mut pass,
                    Some(&terrain_renderer.uniform_bind_group),
                    Some(&sprite_atlas.bind_group),
                    &plain_buf,
                    0..1,
                ),
                _ => billboard_renderer.render_range(
                    &mut pass,
                    Some(&terrain_renderer.uniform_bind_group),
                    Some(&sprite_atlas.bind_group),
                    &smoke_buf,
                    0..1,
                ),
            }
        }
        queue.submit([encoder.finish()]);
        let px = target.read(&device, &queue);
        let idx = ((size.1 / 2) * size.0 + (size.0 / 2)) as usize * 4;
        [
            f32::from(px[idx]) / 255.0,
            f32::from(px[idx + 1]) / 255.0,
            f32::from(px[idx + 2]) / 255.0,
        ]
    };

    let tint = [0.22, 0.27, 0.44];
    let pos_top = [PointLight {
        pos: [0.0, 2.0, 0.0, 12.0],
        color: [0.48, 0.82, 1.0, 2.5],
    }];
    let pos_front = [PointLight {
        pos: [0.0, 0.0, 2.0, 12.0],
        color: [0.48, 0.82, 1.0, 2.5],
    }];
    let neg_top = [PointLight {
        pos: [0.0, 2.0, 0.0, 12.0],
        color: [1.0, 1.0, 0.2, -2.0],
    }];
    let neg_front = [PointLight {
        pos: [0.0, 0.0, 2.0, 12.0],
        color: [1.0, 1.0, 0.2, -2.0],
    }];

    for kind in 0..4u8 {
        let (vp, cam, pos_l, neg_l) = if kind == 0 {
            (vp_top, [0.0, 16.0, 0.001, 1.0], &pos_top, &neg_top)
        } else {
            (vp_front, [0.0, 0.0, 6.0, 1.0], &pos_front, &neg_front)
        };
        let base_u = SceneUniforms {
            view_proj: vp.to_cols_array_2d(),
            camera_pos: cam,
            ..Default::default()
        };

        let c_default = render_kind(&base_u, kind);
        let c0 = render_kind(&base_u.with_blended_lighting(tint, 0.0, &[]), kind);
        let c25 = render_kind(&base_u.with_blended_lighting(tint, 0.25, &[]), kind);
        let c50 = render_kind(&base_u.with_blended_lighting(tint, 0.50, &[]), kind);
        let c75 = render_kind(&base_u.with_blended_lighting(tint, 0.75, &[]), kind);
        let c100 = render_kind(&base_u.with_blended_lighting(tint, 1.0, &[]), kind);
        let c_night = render_kind(&base_u.with_lighting(tint, true, &[]), kind);

        assert_eq!(c0, c_default, "kind={kind}: a==0 must match unlit default");
        assert_eq!(c100, c_night, "kind={kind}: a==1 must match night path");
        for ch in 0..3 {
            assert!(
                c0[ch] > c25[ch] && c25[ch] > c50[ch] && c50[ch] > c75[ch] && c75[ch] > c100[ch],
                "kind={kind} ch={ch}: unlit blend must darken monotonically: {c0:?} -> {c25:?} -> {c50:?} -> {c75:?} -> {c100:?}"
            );
            let expected_mid = 0.5 * (c0[ch] + c100[ch]);
            assert!(
                (c50[ch] - expected_mid).abs() < 0.04,
                "kind={kind} ch={ch}: blend=0.5 should sit near midpoint {expected_mid:.3}, got {:.3}",
                c50[ch]
            );
        }

        let day_pos = render_kind(&base_u.with_fire_bounce_lights(pos_l), kind);
        let mid_pos = render_kind(
            &base_u
                .with_blended_lighting(tint, 0.5, &[])
                .with_fire_bounce_lights(pos_l),
            kind,
        );
        let night_pos = render_kind(&base_u.with_lighting(tint, true, pos_l), kind);
        for ch in 0..3 {
            let lo = day_pos[ch].min(night_pos[ch]) - 0.03;
            let hi = day_pos[ch].max(night_pos[ch]) + 0.03;
            assert!(
                mid_pos[ch] >= lo && mid_pos[ch] <= hi,
                "kind={kind} ch={ch}: positive light mid={:.3} outside [{lo:.3}, {hi:.3}] (day={day_pos:?}, night={night_pos:?})",
                mid_pos[ch]
            );
        }

        let day_neg = render_kind(&base_u.with_fire_bounce_lights(neg_l), kind);
        let mid_neg = render_kind(
            &base_u
                .with_blended_lighting(tint, 0.5, &[])
                .with_fire_bounce_lights(neg_l),
            kind,
        );
        let night_neg = render_kind(&base_u.with_lighting(tint, true, neg_l), kind);
        for ch in 0..3 {
            let lo = day_neg[ch].min(night_neg[ch]) - 0.03;
            let hi = day_neg[ch].max(night_neg[ch]) + 0.03;
            assert!(
                mid_neg[ch] >= lo && mid_neg[ch] <= hi,
                "kind={kind} ch={ch}: negative light mid={:.3} outside [{lo:.3}, {hi:.3}] (day={day_neg:?}, night={night_neg:?})",
                mid_neg[ch]
            );
        }
        assert!(
            mid_neg[2] > mid_neg[0] && mid_neg[2] > mid_neg[1],
            "kind={kind}: tinted negative light must preserve cool blue bias during blend: {mid_neg:?}"
        );
    }
}
