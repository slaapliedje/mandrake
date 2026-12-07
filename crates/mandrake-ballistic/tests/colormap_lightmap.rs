use mandrake_ballistic::app::BallisticApp;
use mandrake_ballistic::camera::EditorCamera;
use mandrake_ballistic::catalog::TagKey;
use mandrake_ballistic::colormap_paint::{
    ColormapBrushMode, ColormapBrushSettings, ColormapBrushShape, ColormapCanvas, TILE_RGBA_BYTES,
};
use mandrake_ballistic::lightmap_bake::{
    BakedLocalLight, GlliLightmapBaker, LightmapBakeOptions, SceneryShadowCaster,
};
use mandrake_ballistic::mesh_edit::{MeshEditTool, NewMeshSpec, create_new_mesh_in_project};
use mandrake_ballistic::mesh_editor::{MeshEditorSession, MeshUiAction};
use mandrake_ballistic::overlays::ViewportDisplayOptions;
use mandrake_ballistic::scene::BallisticMeshScene;
use mandrake_ballistic::tag_editors::TagEditorSession;
use mandrake_ballistic::undo::{MeshEditCommand, MeshUndoStack};
use mandrake_ballistic::viewport::{MeshViewport, OffscreenTarget};
use mandrake_common::FourCC;
use mandrake_tag::TagArchive;
use mandrake_tag::archive_writer::MonolithTag;
use mandrake_tag::header::SBTagHeader;
use mandrake_tag::m3::{
    GlliTag, LoliTag, M3_TERRAIN_TILE_SIZE, M3EditableMesh, TxstFormat, TxstStack, TxstTag,
    TxstTexture, build_m3_plugin, slice_colormap_to_txst,
};
use mandrake_view::m3::M3GlobalLight;

fn solid_stitched_rgba(submesh_w: usize, submesh_h: usize, rgb: [u8; 3]) -> Vec<u8> {
    let w = submesh_w * 2 * M3_TERRAIN_TILE_SIZE;
    let h = submesh_h * 2 * M3_TERRAIN_TILE_SIZE;
    let mut out = vec![0u8; w * h * 4];
    for px in out.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
    }
    out
}

fn make_monolith_tag(group: [u8; 4], id: [u8; 4], version: i16, data: Vec<u8>) -> MonolithTag {
    MonolithTag {
        header: SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: [0; 32],
            tag_type: FourCC(group),
            tag_id: FourCC(id),
            tag_data_offset: 0,
            tag_data_size: data.len() as i32,
            user_data: 0,
            version,
            destination: 0,
            owner_index: 0,
            signature: SBTagHeader::SIGNATURE,
        },
        data,
    }
}

fn headless_render_state() -> Option<egui_wgpu::RenderState> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .or_else(|_| {
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: true,
            ..Default::default()
        }))
    })
    .ok()?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("Colormap Lightmap Test Device"),
        ..Default::default()
    }))
    .ok()?;
    let target_format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let renderer = egui_wgpu::Renderer::new(
        &device,
        target_format,
        egui_wgpu::RendererOptions::default(),
    );
    Some(egui_wgpu::RenderState {
        adapter,
        available_adapters: Vec::new(),
        instance,
        device,
        queue,
        target_format,
        renderer: std::sync::Arc::new(egui::mutex::RwLock::new(renderer)),
    })
}

fn render_scene_avg_luma(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scene: &mut BallisticMeshScene,
    camera: &EditorCamera,
    options: &ViewportDisplayOptions,
) -> (f64, Vec<u8>) {
    let size = (160, 120);
    let target = OffscreenTarget::new(device, size.0, size.1);
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("Colormap Lightmap Test Render"),
    });
    scene.render_frame(
        device,
        queue,
        &mut encoder,
        &target.color_srgb,
        &target.color_unorm,
        &target.depth,
        size,
        camera,
        options,
        0.0,
    );
    queue.submit(Some(encoder.finish()));
    let rgba = target.readback_rgba(device, queue).expect("gpu readback");
    let sum: f64 = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| (f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2])) / 3.0)
        .sum();
    let avg = sum / (size.0 as f64 * size.1 as f64);
    (avg, rgba)
}

#[test]
fn paint_round_vs_square_eyedropper_smudge_and_tint_brushes() {
    let cw = 32u16;
    let ch = 32u16;
    let mut canvas = ColormapCanvas::from_rgba(1, 1, solid_stitched_rgba(1, 1, [100, 100, 100]))
        .expect("1x1 canvas");

    let round_brush = ColormapBrushSettings {
        mode: ColormapBrushMode::Paint,
        shape: ColormapBrushShape::Round,
        radius_px: 10.0,
        softness: 0.0,
        opacity: 1.0,
        color: [240, 20, 20],
    };
    canvas.begin_stroke();
    let rect_round = canvas
        .apply_dab(8.0, 8.0, cw, ch, &round_brush)
        .expect("round dab dirty rect");
    assert!(rect_round.width > 0 && rect_round.height > 0);
    assert_eq!(canvas.pixel_rgb(64, 64), Some([240, 20, 20]));
    assert_eq!(
        canvas.pixel_rgb(55, 55),
        Some([100, 100, 100]),
        "corner outside inscribed circle must remain untouched"
    );

    let square_brush = ColormapBrushSettings {
        mode: ColormapBrushMode::Paint,
        shape: ColormapBrushShape::Square,
        radius_px: 10.0,
        softness: 0.0,
        opacity: 1.0,
        color: [20, 220, 40],
    };
    canvas
        .apply_dab(24.0, 8.0, cw, ch, &square_brush)
        .expect("square dab dirty rect");
    assert_eq!(canvas.pixel_rgb(192, 64), Some([20, 220, 40]));
    assert_eq!(
        canvas.pixel_rgb(183, 55),
        Some([20, 220, 40]),
        "corner inside square radius must be painted"
    );

    let eyedrop = ColormapBrushSettings {
        mode: ColormapBrushMode::Eyedropper,
        ..round_brush
    };
    assert_eq!(canvas.apply_dab(8.0, 8.0, cw, ch, &eyedrop), None);
    assert_eq!(canvas.sample_color(8.0, 8.0, cw, ch), Some([240, 20, 20]));
    assert_eq!(canvas.sample_color(24.0, 8.0, cw, ch), Some([20, 220, 40]));
    assert_eq!(canvas.sample_color(-1.0, 8.0, cw, ch), None);
    assert_eq!(canvas.sample_color(40.0, 8.0, cw, ch), None);

    let _ = canvas.finish_stroke();

    let mut tint_rgba = solid_stitched_rgba(1, 1, [200, 200, 200]);
    for py in 0..256usize {
        for px in 128..256usize {
            let idx = (py * 256 + px) * 4;
            tint_rgba[idx..idx + 4].copy_from_slice(&[100, 100, 100, 255]);
        }
    }
    let mut tint_canvas = ColormapCanvas::from_rgba(1, 1, tint_rgba).expect("tint canvas");
    let tint_brush = ColormapBrushSettings {
        mode: ColormapBrushMode::Tint,
        shape: ColormapBrushShape::Square,
        radius_px: 20.0,
        softness: 0.0,
        opacity: 1.0,
        color: [255, 128, 64],
    };
    tint_canvas.begin_stroke();
    tint_canvas
        .apply_dab(16.0, 8.0, cw, ch, &tint_brush)
        .expect("tint dab");
    let bright_side = tint_canvas.pixel_rgb(120, 64).expect("bright side");
    let dark_side = tint_canvas.pixel_rgb(136, 64).expect("dark side");
    assert!(bright_side[0] > bright_side[1] && bright_side[1] > bright_side[2]);
    assert!(dark_side[0] > dark_side[1] && dark_side[1] > dark_side[2]);
    assert!(
        bright_side[0] > dark_side[0] + 60,
        "tint must preserve luminance ratio: bright={bright_side:?} dark={dark_side:?}"
    );

    let mut smudge_rgba = solid_stitched_rgba(1, 1, [230, 20, 20]);
    for py in 0..256usize {
        for px in 64..256usize {
            let idx = (py * 256 + px) * 4;
            smudge_rgba[idx..idx + 4].copy_from_slice(&[20, 20, 230, 255]);
        }
    }
    let mut smudge_canvas = ColormapCanvas::from_rgba(1, 1, smudge_rgba).expect("smudge canvas");
    let smudge_brush = ColormapBrushSettings {
        mode: ColormapBrushMode::Smudge,
        shape: ColormapBrushShape::Round,
        radius_px: 8.0,
        softness: 0.25,
        opacity: 0.85,
        color: [0, 0, 0],
    };
    smudge_canvas.begin_stroke();
    smudge_canvas.apply_dab(6.0, 8.0, cw, ch, &smudge_brush);
    smudge_canvas.apply_dab(9.0, 8.0, cw, ch, &smudge_brush);
    let smeared = smudge_canvas.pixel_rgb(72, 64).expect("smeared pixel");
    assert!(
        smeared[0] > 120,
        "smudge should carry red pigment into blue half, got {smeared:?}"
    );
}

#[test]
fn tile_border_overlap_sync_and_undo_redo_exact_parity() {
    let cw = 32u16;
    let ch = 32u16;
    let mut canvas = ColormapCanvas::from_rgba(1, 1, solid_stitched_rgba(1, 1, [40, 80, 120]))
        .expect("1x1 canvas");
    let original_rgba = canvas.rgba().to_vec();

    let brush = ColormapBrushSettings {
        mode: ColormapBrushMode::Paint,
        shape: ColormapBrushShape::Round,
        radius_px: 10.0,
        softness: 0.5,
        opacity: 0.9,
        color: [245, 200, 30],
    };
    canvas.begin_stroke();
    let dirty_rect = canvas
        .apply_dab(16.0, 16.0, cw, ch, &brush)
        .expect("corner dab");
    let patches = canvas.finish_stroke();
    let after_rgba = canvas.rgba().to_vec();

    assert_eq!(patches.len(), 4, "4-tile corner stroke must dirty 4 tiles");
    for patch in &patches {
        assert_eq!(patch.before_rgba.len(), TILE_RGBA_BYTES);
        assert_eq!(patch.after_rgba.len(), TILE_RGBA_BYTES);
    }
    assert!(dirty_rect.x <= 126 && dirty_rect.x + dirty_rect.width >= 130);
    assert!(dirty_rect.y <= 126 && dirty_rect.y + dirty_rect.height >= 130);

    for y in 120..=136u32 {
        assert_eq!(
            canvas.pixel_rgb(128, y),
            canvas.pixel_rgb(126, y),
            "right tile left gutter must mirror left tile inner border at y={y}"
        );
        assert_eq!(
            canvas.pixel_rgb(127, y),
            canvas.pixel_rgb(129, y),
            "left tile right gutter must mirror right tile inner border at y={y}"
        );
    }
    for x in 120..=136u32 {
        assert_eq!(
            canvas.pixel_rgb(x, 128),
            canvas.pixel_rgb(x, 126),
            "bottom tile top gutter must mirror top tile inner border at x={x}"
        );
        assert_eq!(
            canvas.pixel_rgb(x, 127),
            canvas.pixel_rgb(x, 129),
            "top tile bottom gutter must mirror bottom tile inner border at x={x}"
        );
    }
    assert_eq!(canvas.pixel_rgb(128, 128), canvas.pixel_rgb(126, 126));
    assert_eq!(canvas.pixel_rgb(127, 128), canvas.pixel_rgb(129, 126));
    assert_eq!(canvas.pixel_rgb(128, 127), canvas.pixel_rgb(126, 129));
    assert_eq!(canvas.pixel_rgb(127, 127), canvas.pixel_rgb(129, 129));

    let undo_rects = canvas.apply_tile_patches(&patches, false);
    assert_eq!(undo_rects.len(), 4);
    assert_eq!(canvas.rgba(), original_rgba.as_slice());

    let redo_rects = canvas.apply_tile_patches(&patches, true);
    assert_eq!(redo_rects.len(), 4);
    assert_eq!(canvas.rgba(), after_rgba.as_slice());

    let mut edge_canvas =
        ColormapCanvas::from_rgba(1, 1, solid_stitched_rgba(1, 1, [30, 30, 30])).expect("canvas");
    let edge_before = edge_canvas.rgba().to_vec();
    let edge_brush = ColormapBrushSettings {
        mode: ColormapBrushMode::Paint,
        shape: ColormapBrushShape::Square,
        radius_px: 3.0,
        softness: 0.0,
        opacity: 1.0,
        color: [250, 50, 50],
    };
    edge_canvas.begin_stroke();
    edge_canvas.apply_dab(124.0 / 8.0, 64.0 / 8.0, cw, ch, &edge_brush);
    let edge_patches = edge_canvas.finish_stroke();
    assert_eq!(edge_canvas.pixel_rgb(126, 64), Some([250, 50, 50]));
    assert_eq!(edge_canvas.pixel_rgb(128, 64), Some([250, 50, 50]));
    assert!(
        edge_patches.iter().any(|p| p.tx == 1 && p.ty == 0),
        "neighbor tile (1,0) touched by 1px border sync must be included in undo patches"
    );
    edge_canvas.apply_tile_patches(&edge_patches, false);
    assert_eq!(edge_canvas.rgba(), edge_before.as_slice());
}

#[test]
fn commit_dirty_tiles_round_trip_preserves_detail_masks_and_orientation() {
    let submesh_w = 2usize;
    let submesh_h = 2usize;
    let tiles_x = submesh_w * 2;
    let tiles_y = submesh_h * 2;
    let full_w = (tiles_x * M3_TERRAIN_TILE_SIZE) as u32;
    let full_h = (tiles_y * M3_TERRAIN_TILE_SIZE) as u32;

    let base_rgba = solid_stitched_rgba(submesh_w, submesh_h, [70, 90, 110]);
    let mut txst = slice_colormap_to_txst(
        &base_rgba,
        full_w,
        full_h,
        submesh_w as u16,
        submesh_h as u16,
        92,
    )
    .expect("slice base txst");

    for (idx, stack) in txst.stacks.iter_mut().enumerate() {
        stack.flags = (0x300 + idx) as u16;
        stack.textures[0].flags = (0x40 + idx) as u16;
        stack.textures[0].metadata = [idx as u32 + 1, idx as u32 + 2, idx as u32 + 3];
        stack.textures.push(TxstTexture {
            format: TxstFormat::Raw8,
            flags: 0x0100,
            width: 16,
            height: 16,
            metadata: [10, 20, 30],
            data: vec![(idx as u8).wrapping_mul(17); 16 * 16],
        });
    }
    let orig_txst = txst.clone();

    let mut canvas = ColormapCanvas::from_txst(&txst, submesh_w, submesh_h).expect("from_txst");
    let cw = (submesh_w * 32) as u16;
    let ch = (submesh_h * 32) as u16;
    let brush = ColormapBrushSettings {
        mode: ColormapBrushMode::Paint,
        shape: ColormapBrushShape::Square,
        radius_px: 12.0,
        softness: 0.0,
        opacity: 1.0,
        color: [235, 35, 35],
    };
    canvas.begin_stroke();
    canvas
        .apply_dab(8.0, 8.0, cw, ch, &brush)
        .expect("paint tile (0,0)");
    let patches = canvas.finish_stroke();
    assert_eq!(patches.len(), 1);
    assert!(canvas.has_dirty_tiles());

    let committed = canvas.commit_dirty_tiles(&mut txst, 95).expect("commit");
    assert_eq!(committed, 1);
    assert!(!canvas.has_dirty_tiles());

    let expected_dirty_stack = tiles_x - 1;
    for (idx, (got, orig)) in txst.stacks.iter().zip(&orig_txst.stacks).enumerate() {
        assert_eq!(got.flags, orig.flags);
        assert_eq!(got.textures[1..], orig.textures[1..]);
        if idx == expected_dirty_stack {
            assert_eq!(got.textures[0].flags, orig.textures[0].flags);
            assert_eq!(got.textures[0].metadata, orig.textures[0].metadata);
            assert_ne!(got.textures[0].data, orig.textures[0].data);
        } else {
            assert_eq!(got, orig);
        }
    }

    let reloaded = ColormapCanvas::from_txst(&txst, submesh_w, submesh_h).expect("reload");
    let painted = reloaded.pixel_rgb(64, 64).expect("painted center");
    let untouched = reloaded
        .pixel_rgb(full_w - 64, full_h - 64)
        .expect("far corner");
    assert!(
        painted[0] > 200 && painted[1] < 70 && painted[2] < 70,
        "reloaded painted tile should be red, got {painted:?}"
    );
    assert!(
        (i32::from(untouched[0]) - 70).abs() < 15 && (i32::from(untouched[2]) - 110).abs() < 15,
        "untouched tile should preserve base color, got {untouched:?}"
    );
}

#[test]
fn lightmap_baker_flat_ridge_shadows_scenery_loli_bake_and_png() {
    let flat_editable = M3EditableMesh::new_flat(1, 1).expect("flat 32x32 mesh");
    let sun_from_pos_x = M3GlobalLight {
        shadow_color: [0.05, 0.05, 0.05],
        ambient_color: [0.15, 0.15, 0.15],
        sun_color: [0.80, 0.80, 0.75],
        fill_color: [0.0, 0.0, 0.0],
        sun_dir: [0.6, 0.8, 0.0],
        fill_dir: [0.0, -1.0, 0.0],
    };
    let flat_opts = LightmapBakeOptions {
        sun_shadow_strength: 1.0,
        enable_terrain_shadows: true,
        soft_blur_radius: 0,
        include_loli_lights: false,
        include_scenery_shadows: false,
        ambient_floor: 0.0,
        bake_to_colormap_blend: 1.0,
    };
    let flat_lm =
        GlliLightmapBaker::bake(&flat_editable.mesh, &sun_from_pos_x, &flat_opts, &[], &[]);
    assert_eq!((flat_lm.width, flat_lm.height), (32, 32));
    let expected_px = flat_lm.pixel_rgb(16, 16).expect("center");
    for y in 2..30u32 {
        for x in 2..30u32 {
            assert_eq!(
                flat_lm.pixel_rgb(x, y),
                Some(expected_px),
                "flat mesh should have uniform sunlit brightness at ({x},{y})"
            );
        }
    }
    assert!(
        expected_px[0] > 180,
        "sunlit flat ground should be bright, got {expected_px:?}"
    );

    let mut ridge_editable = M3EditableMesh::new_flat(1, 1).expect("ridge mesh");
    for r in 0..32usize {
        for c in 15..=17usize {
            ridge_editable.mesh.cells[r * 32 + c].physical_height = 6 * 512;
        }
    }
    let ridge_lm =
        GlliLightmapBaker::bake(&ridge_editable.mesh, &sun_from_pos_x, &flat_opts, &[], &[]);
    let upsun = ridge_lm.pixel_rgb(10, 16).expect("upsun");
    let downsun = ridge_lm.pixel_rgb(20, 16).expect("downsun");
    assert!(
        downsun[0] + 80 < upsun[0],
        "ridge must cast darker shadow down-sun (col=20): upsun={upsun:?}, downsun={downsun:?}"
    );

    let sun_from_neg_x = M3GlobalLight {
        sun_dir: [-0.6, 0.8, 0.0],
        ..sun_from_pos_x
    };
    let flipped_lm =
        GlliLightmapBaker::bake(&ridge_editable.mesh, &sun_from_neg_x, &flat_opts, &[], &[]);
    let flipped_shadow = flipped_lm.pixel_rgb(12, 16).expect("flipped shadow");
    let flipped_lit = flipped_lm.pixel_rgb(22, 16).expect("flipped lit");
    assert!(
        flipped_shadow[0] + 80 < flipped_lit[0],
        "flipped sun must shadow col=12: shadow={flipped_shadow:?}, lit={flipped_lit:?}"
    );

    let no_shadow_opts = LightmapBakeOptions {
        enable_terrain_shadows: false,
        ..flat_opts
    };
    let no_shadow_lm = GlliLightmapBaker::bake(
        &ridge_editable.mesh,
        &sun_from_pos_x,
        &no_shadow_opts,
        &[],
        &[],
    );
    assert_eq!(
        no_shadow_lm.pixel_rgb(10, 16),
        no_shadow_lm.pixel_rgb(20, 16)
    );

    let mut z_ridge = M3EditableMesh::new_flat(1, 1).expect("z ridge mesh");
    for c in 0..32usize {
        for r in 15..=17usize {
            z_ridge.mesh.cells[r * 32 + c].physical_height = 6 * 512;
        }
    }
    let sun_from_pos_z = M3GlobalLight {
        sun_dir: [0.0, 0.8, 0.6],
        ..sun_from_pos_x
    };
    let z_lm = GlliLightmapBaker::bake(&z_ridge.mesh, &sun_from_pos_z, &flat_opts, &[], &[]);
    let z_downsun = z_lm.pixel_rgb(16, 12).expect("z downsun");
    let z_upsun = z_lm.pixel_rgb(16, 22).expect("z upsun");
    assert!(
        z_downsun[0] + 80 < z_upsun[0],
        "Z ridge must shadow smaller row: downsun={z_downsun:?}, upsun={z_upsun:?}"
    );

    let caster = SceneryShadowCaster {
        cell_x: 14.0,
        cell_y: 16.0,
        base_height: 0.0,
        radius_cells: 1.5,
        height_cells: 6.0,
    };
    let scen_opts = LightmapBakeOptions {
        include_scenery_shadows: true,
        ..flat_opts
    };
    let scen_lm = GlliLightmapBaker::bake(
        &flat_editable.mesh,
        &sun_from_pos_x,
        &scen_opts,
        &[],
        &[caster],
    );
    let scen_shadow = scen_lm.pixel_rgb(17, 16).expect("scenery shadow");
    let scen_lit = scen_lm.pixel_rgb(10, 16).expect("scenery upsun");
    assert!(
        scen_shadow[0] + 80 < scen_lit[0],
        "scenery cylinder must cast down-sun shadow: shadow={scen_shadow:?}, lit={scen_lit:?}"
    );

    let dark_glli = GlliTag {
        colors: [
            [6553, 6553, 6553, 0],
            [6553, 6553, 6553, 0],
            [0, 0, 0, 0],
            [0, 0, 0, 0],
        ],
        vectors: [0, 0, 65536, 0, 0, 65536],
        extension: None,
    };
    let mut loli_words = [0u16; 22];
    loli_words[3] = 8 * 512;
    loli_words[4] = 65535;
    loli_words[5] = 45000;
    loli_words[6] = 10000;
    let loli = LoliTag {
        flags: 0,
        words: loli_words,
        extension: None,
    };
    let local_light = BakedLocalLight::from_loli(16.0, 16.0, 0.5, &loli);
    let loli_opts = LightmapBakeOptions {
        include_loli_lights: true,
        soft_blur_radius: 0,
        ambient_floor: 0.0,
        ..flat_opts
    };
    let loli_lm = GlliLightmapBaker::bake_from_glli(
        &flat_editable.mesh,
        &dark_glli,
        &loli_opts,
        &[local_light],
        &[],
    );
    let near = loli_lm.pixel_rgb(16, 16).expect("near loli");
    let mid = loli_lm.pixel_rgb(20, 16).expect("mid loli");
    let far = loli_lm.pixel_rgb(2, 2).expect("far loli");
    assert!(
        near[0] > mid[0] + 40 && mid[0] > far[0] + 40,
        "loli light must brighten nearby cells with falloff: near={near:?}, mid={mid:?}, far={far:?}"
    );

    let mut canvas = ColormapCanvas::from_rgba(1, 1, solid_stitched_rgba(1, 1, [200, 200, 200]))
        .expect("bake canvas");
    let orig_canvas = canvas.rgba().to_vec();
    let bake_patches = ridge_lm.bake_onto_colormap(&mut canvas, 1.0);
    assert!(!bake_patches.is_empty());
    let baked_lit = canvas.pixel_rgb(10 * 8, 16 * 8).expect("baked upsun");
    let baked_shadow = canvas.pixel_rgb(20 * 8, 16 * 8).expect("baked downsun");
    assert!(
        baked_shadow[0] + 50 < baked_lit[0],
        "baked colormap should be darker in shadow: lit={baked_lit:?}, shadow={baked_shadow:?}"
    );
    canvas.apply_tile_patches(&bake_patches, false);
    assert_eq!(canvas.rgba(), orig_canvas.as_slice());

    let soft_opts = LightmapBakeOptions {
        soft_blur_radius: 2,
        ambient_floor: 0.25,
        ..flat_opts
    };
    let soft_lm = GlliLightmapBaker::bake_with_archive(
        &ridge_editable.mesh,
        Some(&dark_glli),
        None,
        &soft_opts,
    );
    let floored = soft_lm.pixel_rgb(20, 16).expect("floored cell");
    assert!(
        floored[0] >= 63,
        "ambient_floor=0.25 should keep minimum channel >= 63, got {floored:?}"
    );

    let tmp_png = std::env::temp_dir().join(format!(
        "mandrake-ballistic-lightmap-test-{}.png",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&tmp_png);
    ridge_lm.export_png(&tmp_png).expect("export PNG");
    let loaded = image::open(&tmp_png)
        .expect("decode exported PNG")
        .to_rgba8();
    assert_eq!((loaded.width(), loaded.height()), (32, 32));
    assert_eq!(loaded.as_raw().as_slice(), ridge_lm.rgba.as_slice());
    let _ = std::fs::remove_file(&tmp_png);
}

#[test]
fn gpu_partial_landscape_update_custom_lightmap_and_live_tag_sync() {
    let Some(state) = headless_render_state() else {
        return;
    };
    let mut editable = M3EditableMesh::new_flat(1, 1).expect("flat 1x1 mesh");
    let txst_id = FourCC(*b"colr");
    editable.header.terrain_txst = Some(txst_id);
    let mesh_bytes = editable.to_bytes().expect("mesh bytes");
    let mesh_id = FourCC(*b"cmts");

    let initial_rgba = solid_stitched_rgba(1, 1, [60, 80, 200]);
    let txst = slice_colormap_to_txst(&initial_rgba, 256, 256, 1, 1, 95).expect("slice txst");
    let txst_bytes = txst.to_bytes().expect("txst bytes");

    let plugin_bytes = build_m3_plugin(
        "Colormap GPU Test",
        "",
        &[
            make_monolith_tag(*b"mesh", mesh_id.0, 11, mesh_bytes.clone()),
            make_monolith_tag(*b"txst", txst_id.0, 1, txst_bytes),
        ],
        &[],
    )
    .expect("build plugin");
    let mut viewport = MeshViewport::new(Some(state.clone()));
    let mesh_key = TagKey {
        group: FourCC(*b"mesh"),
        id: mesh_id,
    };
    viewport.ensure_mesh_loaded(
        mesh_key,
        1,
        || TagArchive::from_bytes(plugin_bytes.clone()).map_err(Into::into),
        &mesh_bytes,
        None,
    );
    assert!(viewport.scene().is_some());
    assert_eq!(
        viewport.scene().unwrap().landscape_dimensions(),
        Some((256, 256))
    );

    let camera = EditorCamera::for_mesh(&viewport.scene().unwrap().mesh().mesh);
    let opts = ViewportDisplayOptions::default();

    let (base_luma, base_frame) = render_scene_avg_luma(
        &state.device,
        &state.queue,
        viewport.scene_mut().unwrap(),
        &camera,
        &opts,
    );

    let mut canvas = ColormapCanvas::from_txst(&txst, 1, 1).expect("canvas");
    canvas.begin_stroke();
    let bright_brush = ColormapBrushSettings {
        mode: ColormapBrushMode::Paint,
        shape: ColormapBrushShape::Square,
        radius_px: 120.0,
        softness: 0.0,
        opacity: 1.0,
        color: [250, 245, 220],
    };
    let rect = canvas
        .apply_dab(16.0, 16.0, 32, 32, &bright_brush)
        .expect("big brush");
    let sub_rgba = canvas.extract_region_rgba(rect);
    viewport.write_landscape_region(rect, &sub_rgba);
    assert!(viewport.is_dirty());

    let (painted_luma, painted_frame) = render_scene_avg_luma(
        &state.device,
        &state.queue,
        viewport.scene_mut().unwrap(),
        &camera,
        &opts,
    );
    assert_ne!(base_frame, painted_frame);
    assert!(
        painted_luma > base_luma + 15.0,
        "partial bright colormap write should brighten rendered frame: base={base_luma:.1}, painted={painted_luma:.1}"
    );

    let dark_lm = vec![24u8; 32 * 32 * 4];
    viewport.set_custom_lightmap(32, 32, &dark_lm);
    let (dark_luma, _) = render_scene_avg_luma(
        &state.device,
        &state.queue,
        viewport.scene_mut().unwrap(),
        &camera,
        &opts,
    );
    assert!(
        dark_luma + 20.0 < painted_luma,
        "custom dark lightmap must darken frame: painted={painted_luma:.1}, dark={dark_luma:.1}"
    );

    viewport.restore_glli_lightmap();
    let (restored_luma, _) = render_scene_avg_luma(
        &state.device,
        &state.queue,
        viewport.scene_mut().unwrap(),
        &camera,
        &opts,
    );
    assert!(
        (restored_luma - painted_luma).abs() < 2.0,
        "restored glli lightmap should match prior brightness: painted={painted_luma:.1}, restored={restored_luma:.1}"
    );

    let green_rgba = solid_stitched_rgba(1, 1, [20, 220, 40]);
    let green_txst = slice_colormap_to_txst(&green_rgba, 256, 256, 1, 1, 95).expect("green txst");
    let green_txst_bytes = green_txst.to_bytes().expect("green txst bytes");
    let synced_match = viewport.sync_live_tag_edit(
        TagKey {
            group: FourCC(*b"txst"),
            id: txst_id,
        },
        &green_txst_bytes,
        || TagArchive::from_bytes(plugin_bytes.clone()).map_err(Into::into),
        None,
    );
    assert!(synced_match, "matching terrain_txst edit must sync");

    let synced_other = viewport.sync_live_tag_edit(
        TagKey {
            group: FourCC(*b"txst"),
            id: FourCC(*b"nope"),
        },
        &green_txst_bytes,
        || TagArchive::from_bytes(plugin_bytes.clone()).map_err(Into::into),
        None,
    );
    assert!(!synced_other, "unrelated txst edit should return false");

    let before_rebuilds = viewport.scene().unwrap().skmd_rebuild_count();
    for group in [*b"unit", *b"mons", *b"scen", *b"proj", *b"lpgr"] {
        let ok = viewport.sync_live_tag_edit(
            TagKey {
                group: FourCC(group),
                id: FourCC(*b"test"),
            },
            &[],
            || TagArchive::from_bytes(plugin_bytes.clone()).map_err(Into::into),
            None,
        );
        assert!(
            ok,
            "gameplay tag {:?} edit must trigger marker refresh",
            FourCC(group)
        );
    }
    assert_eq!(
        viewport.scene().unwrap().skmd_rebuild_count(),
        before_rebuilds + 5
    );

    let solid_white = solid_stitched_rgba(1, 1, [250, 250, 250]);
    viewport.replace_landscape_rgba(256, 256, &solid_white);
    let (white_luma, _) = render_scene_avg_luma(
        &state.device,
        &state.queue,
        viewport.scene_mut().unwrap(),
        &camera,
        &opts,
    );
    assert!(
        white_luma > base_luma + 15.0,
        "replace_landscape_rgba should upload full white colormap: base={base_luma:.1}, white={white_luma:.1}"
    );
}

#[test]
fn non_128_colormap_canvas_round_trip_and_mixed_stack_rejection() {
    for tile_dim in [64usize, 256usize] {
        let base_rgb = vec![50u8; tile_dim * tile_dim * 3];
        let base_tex =
            TxstTexture::encode_jpeg_rgb(tile_dim as u16, tile_dim as u16, &base_rgb, 92)
                .expect("encode non-128 base tile");
        let mut txst = TxstTag {
            stacks: (0..4)
                .map(|_| TxstStack {
                    flags: 0,
                    textures: vec![base_tex.clone()],
                })
                .collect(),
        };

        let mut canvas = ColormapCanvas::from_txst(&txst, 1, 1).expect("load non-128 canvas");
        assert_eq!(canvas.tile_w(), tile_dim);
        assert_eq!(canvas.tile_h(), tile_dim);
        assert_eq!(canvas.width(), (tile_dim * 2) as u32);
        assert_eq!(canvas.height(), (tile_dim * 2) as u32);
        let original_rgba = canvas.rgba().to_vec();

        canvas.begin_stroke();
        let brush = ColormapBrushSettings {
            mode: ColormapBrushMode::Paint,
            shape: ColormapBrushShape::Square,
            radius_px: 10.0,
            softness: 0.0,
            opacity: 1.0,
            color: [230, 30, 40],
        };
        let rect = canvas
            .apply_dab(16.0, 8.0, 32, 32, &brush)
            .expect("dab across vertical seam");
        assert!(rect.width > 0 && rect.height > 0);
        let seam_y = (tile_dim / 2) as u32;
        assert_eq!(
            canvas.pixel_rgb((tile_dim - 2) as u32, seam_y),
            canvas.pixel_rgb(tile_dim as u32, seam_y),
            "left inner pixel must propagate to right tile gutter for {tile_dim}px tiles"
        );
        assert_eq!(
            canvas.pixel_rgb((tile_dim + 1) as u32, seam_y),
            canvas.pixel_rgb((tile_dim - 1) as u32, seam_y),
            "right inner pixel must propagate to left tile gutter for {tile_dim}px tiles"
        );

        let patches = canvas.finish_stroke();
        assert!(
            patches.len() >= 2,
            "seam stroke should dirty both adjacent tiles"
        );
        for p in &patches {
            assert_eq!(p.tile_w, tile_dim);
            assert_eq!(p.tile_h, tile_dim);
            assert_eq!(p.before_rgba.len(), tile_dim * tile_dim * 4);
            assert_eq!(p.after_rgba.len(), tile_dim * tile_dim * 4);
        }

        let committed = canvas
            .commit_dirty_tiles(&mut txst, 95)
            .expect("commit non-128 tiles");
        assert_eq!(committed, patches.len());
        for stack in &txst.stacks {
            let tex = stack.textures.first().expect("stack base tex");
            assert_eq!(usize::from(tex.width), tile_dim);
            assert_eq!(usize::from(tex.height), tile_dim);
        }

        let reloaded = ColormapCanvas::from_txst(&txst, 1, 1).expect("reload updated non-128");
        let px = reloaded
            .pixel_rgb((tile_dim - 2) as u32, seam_y)
            .expect("painted pixel");
        assert!(px[0] > 180 && px[1] < 80 && px[2] < 80, "got {px:?}");

        let undo_rects = canvas.apply_tile_patches(&patches, false);
        assert_eq!(undo_rects.len(), patches.len());
        assert_eq!(canvas.rgba(), original_rgba.as_slice());

        let mixed_tex =
            TxstTexture::encode_jpeg_rgb(32, 32, &vec![10u8; 32 * 32 * 3], 90).expect("32x32");
        txst.stacks[2].textures[0] = mixed_tex;
        assert!(
            ColormapCanvas::from_txst(&txst, 1, 1).is_err(),
            "mixed stack tile sizes must be rejected"
        );
    }
}

#[test]
fn colormap_undo_invariants_prune_refuse_none_dirty_after_save_and_preserve_dirty_txst_tab() {
    let ctx = egui::Context::default();
    BallisticApp::configure_style(&ctx);
    let mut app = BallisticApp::new_with_wgpu(None, None, None);
    let bundle = create_new_mesh_in_project(
        app.project_mut(),
        &NewMeshSpec {
            mesh_id: FourCC(*b"e2cm"),
            name: "E2 Test Mesh".to_owned(),
            pixel_width: 252,
            pixel_height: 252,
        },
    )
    .expect("create mesh bundle");

    let mesh_bytes = app
        .project_mut()
        .get_tag(bundle.mesh_key)
        .expect("mesh tag")
        .data
        .clone();
    let mut standalone = MeshEditorSession::from_bytes(&mesh_bytes).expect("session");
    let txst_bytes = app
        .project_mut()
        .get_tag(bundle.txst_key)
        .expect("txst tag")
        .data
        .clone();
    let txst = TxstTag::from_bytes(&txst_bytes).expect("parse txst");
    let mut canvas = ColormapCanvas::from_txst(&txst, 1, 1).expect("canvas");
    canvas.begin_stroke();
    let _ = canvas.apply_dab(
        10.0,
        10.0,
        32,
        32,
        &ColormapBrushSettings {
            mode: ColormapBrushMode::Paint,
            shape: ColormapBrushShape::Square,
            radius_px: 8.0,
            softness: 0.0,
            opacity: 1.0,
            color: [220, 40, 40],
        },
    );
    let patches = canvas.finish_stroke();
    assert!(!patches.is_empty());

    let mut stack = MeshUndoStack::default();
    let mut editable = standalone.editable.clone();
    let before_cell = editable.mesh.cells[0];
    let mut after_cell = before_cell;
    after_cell.physical_height = 512;
    stack.push(MeshEditCommand::Cells {
        label: "Raise".to_owned(),
        changes: vec![(0, before_cell, after_cell)],
        marker_heights: Vec::new(),
        affects_water: false,
    });
    stack.push(MeshEditCommand::ColormapTiles {
        label: "Paint".to_owned(),
        tiles: patches.clone(),
    });
    assert!(
        stack.undo_with_colormap(&mut editable, None).is_none(),
        "undo_with_colormap must refuse to pop ColormapTiles when canvas is None"
    );
    assert!(stack.next_undo_is_colormap());
    assert!(
        stack
            .undo_with_colormap(&mut editable, Some(&mut canvas))
            .is_some()
    );
    assert!(
        stack.redo_with_colormap(&mut editable, None).is_none(),
        "redo_with_colormap must refuse to pop ColormapTiles when canvas is None"
    );
    assert!(stack.next_redo_is_colormap());

    standalone.undo = stack;
    standalone.colormap_canvas = Some(canvas);
    standalone.invalidate_colormap_cache();
    assert!(standalone.colormap_canvas.is_none());
    assert!(!standalone.undo.next_undo_is_colormap());
    assert!(!standalone.undo.next_redo_is_colormap());
    assert!(
        standalone.undo.can_undo(),
        "non-colormap undo entries must survive invalidate_colormap_cache"
    );

    app.open_tab(&ctx, bundle.mesh_key);
    assert!(app.ensure_colormap_canvas(bundle.mesh_key));
    let mut actions = Vec::new();
    {
        let session = app.mesh_session_mut(bundle.mesh_key).expect("session");
        session.set_tool(MeshEditTool::ColormapPaint);
        session.colormap_brush.color = [210, 50, 30];
        session.colormap_brush.opacity = 1.0;
        let n = session.apply_colormap_stroke_points(&[(16.0, 16.0)], &mut actions);
        assert!(n > 0);
        assert!(session.colormap_canvas.as_ref().unwrap().has_dirty_tiles());
    }

    let saved_txst_bytes = app
        .project_mut()
        .get_tag(bundle.txst_key)
        .expect("txst")
        .data
        .clone();
    app.project_mut().delete_tag(bundle.txst_key);
    let err = app.commit_colormap_tiles(&ctx, bundle.mesh_key, "Paint".to_owned());
    assert!(err.is_err());
    assert!(
        app.mesh_session(bundle.mesh_key)
            .unwrap()
            .colormap_canvas
            .as_ref()
            .unwrap()
            .has_dirty_tiles(),
        "dirty_tiles must remain set when commit fails"
    );

    app.project_mut()
        .create_tag(bundle.txst_key.group, bundle.txst_key.id, "Colormap")
        .expect("recreate txst");
    app.project_mut()
        .replace_tag_data(bundle.txst_key, saved_txst_bytes);

    app.open_tab(&ctx, bundle.txst_key);
    let mut open_out = ctx.run_ui(egui::RawInput::default(), |ui| app.render_root_ui(ui));
    open_out.textures_delta.clear();
    match app.tag_editor_mut(bundle.txst_key) {
        Some(TagEditorSession::Txst(ed)) => ed.dirty = true,
        other => panic!("expected open TXST editor, got {}", other.is_some()),
    }
    let committed = app
        .commit_colormap_tiles(&ctx, bundle.mesh_key, "Paint ok".to_owned())
        .expect("commit with dirty txst tab");
    assert!(committed > 0);
    assert!(
        !app.mesh_session(bundle.mesh_key)
            .unwrap()
            .colormap_canvas
            .as_ref()
            .unwrap()
            .has_dirty_tiles()
    );
    assert!(
        app.tag_editor(bundle.txst_key)
            .is_some_and(TagEditorSession::is_dirty),
        "dirty open TXST editor tab must be preserved, not destroyed"
    );
    assert!(
        app.error_banner()
            .is_some_and(|m| m.contains("unsaved changes")),
        "expected warning banner for dirty open TXST tab, got {:?}",
        app.error_banner()
    );

    if let Some(TagEditorSession::Txst(ed)) = app.tag_editor_mut(bundle.txst_key) {
        ed.dirty = false;
    }
    let mut actions2 = Vec::new();
    {
        let session = app.mesh_session_mut(bundle.mesh_key).expect("session");
        let n = session.apply_colormap_stroke_points(&[(18.0, 18.0)], &mut actions2);
        assert!(n > 0);
    }
    app.commit_colormap_tiles(&ctx, bundle.mesh_key, "Paint clean tab".to_owned())
        .expect("commit with clean txst tab");
    assert!(app.error_banner().is_none());
    assert!(
        app.tag_editor(bundle.txst_key)
            .is_some_and(|e| !e.is_dirty()),
        "clean open TXST tab should reload cleanly"
    );

    {
        let session = app.mesh_session_mut(bundle.mesh_key).expect("session");
        session.colormap_canvas = None;
        assert!(session.undo.next_undo_is_colormap());
    }
    assert!(
        app.undo_mesh(&ctx, bundle.mesh_key),
        "undo_mesh must reload missing canvas and undo ColormapTiles"
    );
    assert!(
        app.mesh_session(bundle.mesh_key)
            .unwrap()
            .colormap_canvas
            .is_some()
    );
    assert!(
        app.redo_mesh(&ctx, bundle.mesh_key),
        "redo_mesh must redo ColormapTiles cleanly"
    );
    let _ = MeshUiAction::Undo;
    let _ = MeshUiAction::Redo;
}

#[test]
fn lightmap_bake_invalidates_stale_preview_and_guards_off_edge_aabbs() {
    let mut flat = M3EditableMesh::new_flat(1, 1).expect("flat 1x1");
    let glli_bytes =
        mandrake_ballistic::defaults::default_payload_for_group(FourCC(*b"glli"), "glli")
            .expect("default glli payload");
    let glli = GlliTag::from_bytes(&glli_bytes).expect("default glli");
    let base_opts = LightmapBakeOptions {
        sun_shadow_strength: 0.8,
        enable_terrain_shadows: true,
        soft_blur_radius: 0,
        include_loli_lights: true,
        include_scenery_shadows: true,
        ambient_floor: 0.1,
        bake_to_colormap_blend: 0.5,
    };

    let clean = GlliLightmapBaker::bake(
        &flat.mesh,
        &M3GlobalLight::from_glli(&glli),
        &base_opts,
        &[],
        &[],
    );
    let off_edge_light = BakedLocalLight {
        cell_x: -5.0,
        cell_y: 16.0,
        height: 1.0,
        radius_cells: 1.0,
        color: [1.0, 1.0, 1.0],
        intensity: 4.0,
    };
    let off_edge_caster = SceneryShadowCaster {
        cell_x: -5.0,
        cell_y: 16.0,
        base_height: 0.0,
        radius_cells: 1.0,
        height_cells: 10.0,
    };
    let with_off_edge = GlliLightmapBaker::bake(
        &flat.mesh,
        &M3GlobalLight::from_glli(&glli),
        &base_opts,
        &[off_edge_light],
        &[off_edge_caster],
    );
    assert_eq!(
        clean.rgba, with_off_edge.rgba,
        "off-edge local light and shadow caster must not darken or brighten edge cells"
    );

    let ctx = egui::Context::default();
    BallisticApp::configure_style(&ctx);
    let mut app = BallisticApp::new_with_wgpu(None, None, None);
    let bundle = create_new_mesh_in_project(
        app.project_mut(),
        &NewMeshSpec {
            mesh_id: FourCC(*b"lm12"),
            name: "E12 Lightmap Mesh".to_owned(),
            pixel_width: 252,
            pixel_height: 252,
        },
    )
    .expect("create mesh");
    app.open_tab(&ctx, bundle.mesh_key);
    let mut init_out = ctx.run_ui(egui::RawInput::default(), |ui| app.render_root_ui(ui));
    init_out.textures_delta.clear();
    {
        let session = app.mesh_session_mut(bundle.mesh_key).expect("mesh session");
        let cw = usize::from(session.editable.mesh.cell_width);
        for r in 4..28 {
            for c in 12..18 {
                session.editable.mesh.cells[r * cw + c].physical_height = 6 * 512;
                session.editable.mesh.cells[r * cw + c].model_index = 6 * 512;
            }
        }
        session.lightmap_options.ambient_floor = 0.0;
        session.lightmap_options.sun_shadow_strength = 1.0;
    }
    app.preview_baked_lightmap(&ctx, bundle.mesh_key)
        .expect("preview lightmap");
    let first_rgba = app
        .mesh_session(bundle.mesh_key)
        .unwrap()
        .last_baked_lightmap
        .as_ref()
        .unwrap()
        .rgba
        .clone();
    assert_eq!(
        app.mesh_session(bundle.mesh_key)
            .unwrap()
            .last_baked_lightmap_options,
        Some(app.mesh_session(bundle.mesh_key).unwrap().lightmap_options)
    );

    app.mesh_session_mut(bundle.mesh_key)
        .unwrap()
        .lightmap_options
        .enable_terrain_shadows = false;
    app.mesh_session_mut(bundle.mesh_key)
        .unwrap()
        .lightmap_options
        .ambient_floor = 0.95;
    app.mesh_session_mut(bundle.mesh_key)
        .unwrap()
        .invalidate_baked_lightmap();
    assert!(
        app.mesh_session(bundle.mesh_key)
            .unwrap()
            .last_baked_lightmap
            .is_none()
    );
    app.preview_baked_lightmap(&ctx, bundle.mesh_key)
        .expect("re-preview after option change");
    let updated_rgba = app
        .mesh_session(bundle.mesh_key)
        .unwrap()
        .last_baked_lightmap
        .as_ref()
        .unwrap()
        .rgba
        .clone();
    assert_ne!(first_rgba, updated_rgba);
    let _ = &mut flat;
}
