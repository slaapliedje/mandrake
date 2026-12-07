use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use egui::{Event, Key, Modifiers, Pos2, RawInput, Rect, Vec2};
use mandrake_ballistic::app::BallisticApp;
use mandrake_ballistic::camera::world_to_cell_coords;
use mandrake_ballistic::catalog::TagKey;
use mandrake_ballistic::colormap_paint::{ColormapBrushMode, ColormapBrushShape, ColormapCanvas};
use mandrake_ballistic::importers::save_rgba_png;
use mandrake_ballistic::map_linter::LintTarget;
use mandrake_ballistic::map_script::compile_map_actions;
use mandrake_ballistic::mesh_edit::{
    MeshEditTool, NewMeshSpec, create_new_mesh_in_project, make_palette_entry,
};
use mandrake_ballistic::mesh_editor::{MeshBottomDrawer, MeshUiAction};
use mandrake_ballistic::picking::MESH_FLAG_CELL_VOID;
use mandrake_ballistic::theme::BallisticTheme;
use mandrake_ballistic::undo::MeshSyncScope;
use mandrake_ballistic::viewport::OffscreenTarget;
use mandrake_common::FourCC;
use mandrake_tag::m3::{M3MarkerExtra, TxstTag};
use mandrake_tag::mesh::{MarkerEntry, MarkerPaletteEntry};

fn run_frame(ctx: &egui::Context, app: &mut BallisticApp, time: f64, events: Vec<Event>) {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1360.0, 860.0))),
        time: Some(time),
        events,
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| {
        app.render_root_ui(ui);
    });
    out.textures_delta.clear();
}

fn shortcut_event(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn create_test_app_with_mesh(
    ctx: &egui::Context,
    mesh_id: &[u8; 4],
) -> (BallisticApp, TagKey, TagKey) {
    BallisticApp::configure_style(ctx);
    let mut app = BallisticApp::new_with_wgpu(None, None, None);
    let bundle = create_new_mesh_in_project(
        app.project_mut(),
        &NewMeshSpec {
            mesh_id: FourCC(*mesh_id),
            name: "Wave B Test Map".to_owned(),
            pixel_width: 252,
            pixel_height: 252,
        },
    )
    .expect("create new 1x1 mesh bundle");
    app.open_tab(ctx, bundle.mesh_key);
    run_frame(ctx, &mut app, 0.1, Vec::new());
    (app, bundle.mesh_key, bundle.txst_key)
}

fn decode_project_txst_canvas(app: &mut BallisticApp, txst_key: TagKey) -> ColormapCanvas {
    let tag = app
        .project_mut()
        .get_tag(txst_key)
        .expect("terrain txst present in project");
    let txst = TxstTag::from_bytes(&tag.data).expect("parse terrain txst");
    ColormapCanvas::from_txst(&txst, 1, 1).expect("decode terrain txst canvas")
}

#[test]
fn colormap_paint_stroke_updates_txst_and_ctrl_z_ctrl_y_roundtrip_pixels() {
    let ctx = egui::Context::default();
    let (mut app, mesh_key, txst_key) = create_test_app_with_mesh(&ctx, b"cp01");

    const {
        assert!(MeshSyncScope::COLORMAP.colormap);
        assert!(MeshSyncScope::LIGHTMAP.lightmap);
    }
    assert!(MeshSyncScope::COLORMAP.any());
    assert!(MeshSyncScope::LIGHTMAP.any());
    let mut merged = MeshSyncScope::default();
    merged.merge(MeshSyncScope::COLORMAP);
    merged.merge(MeshSyncScope::LIGHTMAP);
    assert!(merged.colormap && merged.lightmap);

    let mut tool = MeshEditTool::PullGrid;
    let mut visited = Vec::new();
    for _ in 0..MeshEditTool::ALL.len() {
        visited.push(tool);
        tool = tool.cycle_next();
    }
    assert_eq!(tool, MeshEditTool::PullGrid);
    assert!(visited.contains(&MeshEditTool::ColormapPaint));

    assert!(app.ensure_colormap_canvas(mesh_key));
    let orig_rgba = app
        .mesh_session(mesh_key)
        .and_then(|s| s.colormap_canvas.as_ref())
        .expect("canvas loaded")
        .rgba()
        .to_vec();

    let mut actions = Vec::new();
    let dirty_tiles = {
        let session = app.mesh_session_mut(mesh_key).expect("mesh session");
        session.set_tool(MeshEditTool::ColormapPaint);
        session.colormap_brush.mode = ColormapBrushMode::Paint;
        session.colormap_brush.shape = ColormapBrushShape::Round;
        session.colormap_brush.color = [235, 35, 25];
        session.colormap_brush.radius_px = 18.0;
        session.colormap_brush.softness = 0.0;
        session.colormap_brush.opacity = 1.0;
        session.apply_colormap_stroke_points(&[(16.0, 16.0), (17.0, 16.5)], &mut actions)
    };
    assert!(
        dirty_tiles >= 1,
        "stroke at center should touch at least one tile"
    );
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, MeshUiAction::UploadColormapRegion(_)))
    );
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, MeshUiAction::CommitColormapTiles { .. }))
    );

    let committed = app
        .commit_colormap_tiles(&ctx, mesh_key, "Painted colormap".to_owned())
        .expect("commit painted colormap tiles to txst");
    assert_eq!(committed, dirty_tiles);

    let painted_rgba = app
        .mesh_session(mesh_key)
        .and_then(|s| s.colormap_canvas.as_ref())
        .expect("canvas")
        .rgba()
        .to_vec();
    assert_ne!(
        painted_rgba, orig_rgba,
        "paint stroke must modify canvas pixels"
    );

    let txst_after_paint = decode_project_txst_canvas(&mut app, txst_key);
    let painted_px = txst_after_paint
        .sample_color(16.0, 16.0, 32, 32)
        .expect("sample painted pixel from committed txst");
    assert!(
        painted_px[0] > 180 && painted_px[1] < 80 && painted_px[2] < 80,
        "committed txst should contain strong red paint at (16, 16), got {painted_px:?}"
    );

    let sampled_by_canvas = app
        .mesh_session(mesh_key)
        .and_then(|s| s.colormap_canvas.as_ref())
        .and_then(|c| c.sample_color(16.0, 16.0, 32, 32))
        .expect("sample canvas");
    assert_eq!(sampled_by_canvas, [235, 35, 25]);

    run_frame(
        &ctx,
        &mut app,
        0.2,
        vec![shortcut_event(Key::Z, Modifiers::COMMAND)],
    );
    let undone_rgba = app
        .mesh_session(mesh_key)
        .and_then(|s| s.colormap_canvas.as_ref())
        .expect("canvas")
        .rgba()
        .to_vec();
    assert_eq!(
        undone_rgba, orig_rgba,
        "Ctrl+Z must restore exact original canvas pixels"
    );
    let txst_after_undo = decode_project_txst_canvas(&mut app, txst_key);
    let undone_px = txst_after_undo
        .sample_color(16.0, 16.0, 32, 32)
        .expect("sample undone txst pixel");
    assert!(
        undone_px[0] < 160,
        "committed txst after Ctrl+Z should revert red paint, got {undone_px:?}"
    );

    run_frame(
        &ctx,
        &mut app,
        0.3,
        vec![shortcut_event(Key::Y, Modifiers::COMMAND)],
    );
    let redone_rgba = app
        .mesh_session(mesh_key)
        .and_then(|s| s.colormap_canvas.as_ref())
        .expect("canvas")
        .rgba()
        .to_vec();
    assert_eq!(
        redone_rgba, painted_rgba,
        "Ctrl+Y must restore exact painted canvas pixels"
    );
    let txst_after_redo = decode_project_txst_canvas(&mut app, txst_key);
    let redone_px = txst_after_redo
        .sample_color(16.0, 16.0, 32, 32)
        .expect("sample redone txst pixel");
    assert!(
        redone_px[0] > 180 && redone_px[1] < 80 && redone_px[2] < 80,
        "committed txst after Ctrl+Y should contain red paint again, got {redone_px:?}"
    );
}

#[test]
fn bake_lightmap_preview_bake_to_colormap_png_export_and_undo_redo() {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let ctx = egui::Context::default();
    let (mut app, mesh_key, txst_key) = create_test_app_with_mesh(&ctx, b"lm01");

    {
        let session = app.mesh_session_mut(mesh_key).expect("mesh session");
        for r in 12..18usize {
            for c in 10..22usize {
                session.editable.mesh.cells[r * 32 + c].physical_height = 4096;
            }
        }
        session.lightmap_options.enable_terrain_shadows = true;
        session.lightmap_options.sun_shadow_strength = 0.85;
        session.lightmap_options.soft_blur_radius = 1;
        session.lightmap_options.bake_to_colormap_blend = 0.75;
    }

    assert!(app.ensure_colormap_canvas(mesh_key));
    let orig_rgba = app
        .mesh_session(mesh_key)
        .and_then(|s| s.colormap_canvas.as_ref())
        .expect("canvas")
        .rgba()
        .to_vec();

    app.open_bake_lightmap_modal(mesh_key);
    assert!(app.is_bake_lightmap_modal_open());

    app.select_theme(&ctx, BallisticTheme::Light);
    run_frame(&ctx, &mut app, 0.2, Vec::new());
    app.select_theme(&ctx, BallisticTheme::Dark);
    run_frame(&ctx, &mut app, 0.3, Vec::new());

    app.preview_baked_lightmap(&ctx, mesh_key)
        .expect("preview baked lightmap");
    {
        let session = app.mesh_session(mesh_key).expect("session");
        assert!(session.lightmap_preview_active);
        let baked = session
            .last_baked_lightmap
            .as_ref()
            .expect("baked lightmap stored");
        assert_eq!((baked.width, baked.height), (32, 32));
        let unique_luma: std::collections::HashSet<u8> = baked
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|px| ((u16::from(px[0]) + u16::from(px[1]) + u16::from(px[2])) / 3) as u8)
            .collect();
        assert!(
            unique_luma.len() > 2,
            "baked ridge lightmap should have varied lit/shadowed intensities"
        );

        let png_path = std::env::temp_dir().join(format!(
            "ballistic_wave_b_lightmap_{}_{}.png",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        baked.export_png(&png_path).expect("export lightmap PNG");
        let img = image::open(&png_path).expect("reopen exported PNG");
        assert_eq!((img.width(), img.height()), (32, 32));
        let _ = std::fs::remove_file(&png_path);
    }

    app.reset_lightmap_preview(&ctx, mesh_key);
    assert!(
        !app.mesh_session(mesh_key)
            .expect("session")
            .lightmap_preview_active
    );

    let baked_tiles = app
        .bake_lightmap_to_colormap(&ctx, mesh_key)
        .expect("bake lightmap to colormap");
    assert!(baked_tiles >= 1, "bake should dirty at least one tile");

    let baked_rgba = app
        .mesh_session(mesh_key)
        .and_then(|s| s.colormap_canvas.as_ref())
        .expect("canvas")
        .rgba()
        .to_vec();
    assert_ne!(baked_rgba, orig_rgba);
    assert_eq!(
        app.mesh_session(mesh_key)
            .expect("session")
            .undo
            .undo_label(),
        Some("Bake Lightmap to Colormap")
    );

    let txst_baked = decode_project_txst_canvas(&mut app, txst_key);
    assert_ne!(txst_baked.rgba(), orig_rgba.as_slice());

    assert!(app.undo_mesh(&ctx, mesh_key));
    let undone_rgba = app
        .mesh_session(mesh_key)
        .and_then(|s| s.colormap_canvas.as_ref())
        .expect("canvas")
        .rgba()
        .to_vec();
    assert_eq!(
        undone_rgba, orig_rgba,
        "undo after bake-to-colormap must restore exact original pixels"
    );

    assert!(app.redo_mesh(&ctx, mesh_key));
    let redone_rgba = app
        .mesh_session(mesh_key)
        .and_then(|s| s.colormap_canvas.as_ref())
        .expect("canvas")
        .rgba()
        .to_vec();
    assert_eq!(
        redone_rgba, baked_rgba,
        "redo after bake-to-colormap must restore exact baked pixels"
    );
}

#[test]
fn problems_drawer_counts_and_click_to_jump_targets_work() {
    let ctx = egui::Context::default();
    let (mut app, mesh_key, _txst_key) = create_test_app_with_mesh(&ctx, b"ln01");

    {
        let session = app.mesh_session_mut(mesh_key).expect("mesh session");
        session.editable.header.starting_locations = 0;

        let pal = make_palette_entry(MarkerPaletteEntry::TYPE_UNIT, FourCC(*b"miss"), 0, 0, 0);
        session.editable.mesh.palettes.push(pal);
        session.editable.mesh.palette_count = 1;

        session.editable.mesh.cells[10 * 32 + 12].flags |= MESH_FLAG_CELL_VOID;
        session.editable.mesh.cells[6 * 32 + 7].physical_height = 0;
        session.editable.mesh.cells[6 * 32 + 7].model_index = 6 * 512;

        let marker = MarkerEntry {
            flags: 0,
            marker_type: MarkerPaletteEntry::TYPE_UNIT,
            palette_index: 0,
            marker_id: 101,
            difficulty_flags: 0,
            x: 12 * 512 + 256,
            y: 10 * 512 + 256,
            z: 512,
            yaw: 0,
            pitch: 0,
            roll: 0,
            type_data: [0u8; 32],
        };
        session.editable.mesh.markers.push(marker);
        session
            .editable
            .marker_extras
            .push(M3MarkerExtra::default());
        session.editable.mesh.marker_count = 1;

        let actions = compile_map_actions(
            r#"
action 10 'move' {
    deactivates: on_success
    string 'name' = "Broken Link\0"
    action 'acos' = [999]
}
"#,
        )
        .expect("compile test map actions");
        session.editable.map_actions = actions;
        session.reload_script_from_mesh();
        session.lint_dirty = true;
    }

    app.open_problems_drawer(mesh_key);
    assert_eq!(
        app.mesh_session(mesh_key).expect("session").bottom_drawer,
        MeshBottomDrawer::Problems
    );

    app.select_theme(&ctx, BallisticTheme::Light);
    run_frame(&ctx, &mut app, 0.2, Vec::new());
    app.select_theme(&ctx, BallisticTheme::Dark);
    run_frame(&ctx, &mut app, 0.3, Vec::new());

    let report = app
        .mesh_session(mesh_key)
        .and_then(|s| s.lint_report.as_ref())
        .expect("lint report populated")
        .clone();
    assert!(
        report.error_count() >= 4,
        "expected >= 4 errors (header, palette, marker on void, broken action ref), got {}",
        report.error_count()
    );
    assert!(
        report.warning_count() >= 1,
        "expected >= 1 warning (terrain height divergence), got {}",
        report.warning_count()
    );

    assert!(
        report
            .issues
            .iter()
            .any(|i| i.target == LintTarget::Marker(0))
    );
    assert!(
        report
            .issues
            .iter()
            .any(|i| i.target == LintTarget::Palette(0))
    );
    assert!(
        report
            .issues
            .iter()
            .any(|i| i.target == LintTarget::MapAction(10))
    );
    assert!(
        report
            .issues
            .iter()
            .any(|i| i.target == LintTarget::Cell(7, 6))
    );
    assert!(
        report
            .issues
            .iter()
            .any(|i| i.target == LintTarget::MeshHeader)
    );

    app.jump_to_lint_target(mesh_key, LintTarget::Marker(0));
    {
        let session = app.mesh_session(mesh_key).expect("session");
        assert!(session.selected_markers.contains(&0));
        let (col, row) = world_to_cell_coords(&session.editable.mesh, app.viewport().camera.target);
        assert!(
            (col - 12.5).abs() < 0.05 && (row - 10.5).abs() < 0.05,
            "camera should focus on marker at (12.5, 10.5), got ({col}, {row})"
        );
    }

    app.jump_to_lint_target(mesh_key, LintTarget::Palette(0));
    {
        let session = app.mesh_session(mesh_key).expect("session");
        assert_eq!(session.selected_palette, Some(0));
        assert!(session.show_palette_sidebar);
    }

    app.jump_to_lint_target(mesh_key, LintTarget::MapAction(10));
    {
        let session = app.mesh_session(mesh_key).expect("session");
        assert_eq!(session.bottom_drawer, MeshBottomDrawer::MapActions);
        assert_eq!(session.map_actions_ui.selected_action, Some(0));
    }

    app.jump_to_lint_target(mesh_key, LintTarget::Cell(7, 6));
    {
        let session = app.mesh_session(mesh_key).expect("session");
        let (col, row) = world_to_cell_coords(&session.editable.mesh, app.viewport().camera.target);
        assert!(
            (col - 7.5).abs() < 0.05 && (row - 6.5).abs() < 0.05,
            "camera should focus on cell (7.5, 6.5), got ({col}, {row})"
        );
    }

    assert!(!app.is_mesh_header_modal_open());
    app.jump_to_lint_target(mesh_key, LintTarget::MeshHeader);
    assert!(app.is_mesh_header_modal_open());
}

fn headless_render_state_opt() -> Option<egui_wgpu::RenderState> {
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
        label: Some("Ballistic Wave B UI Capture Device"),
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

fn load_system_fonts(ctx: &egui::Context) {
    let mut defs = egui::FontDefinitions::default();
    let sans_candidates = [
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ];
    let mono_candidates = [
        "/usr/share/fonts/noto/NotoSansMono-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    ];
    if let Some(bytes) = sans_candidates.iter().find_map(|p| std::fs::read(p).ok()) {
        defs.font_data.insert(
            "system_sans".to_owned(),
            std::sync::Arc::new(egui::FontData::from_owned(bytes)),
        );
        defs.families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, "system_sans".to_owned());
    }
    if let Some(bytes) = mono_candidates.iter().find_map(|p| std::fs::read(p).ok()) {
        defs.font_data.insert(
            "system_mono".to_owned(),
            std::sync::Arc::new(egui::FontData::from_owned(bytes)),
        );
        defs.families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .insert(0, "system_mono".to_owned());
    }
    ctx.set_fonts(defs);
}

fn render_app_to_png(
    state: &egui_wgpu::RenderState,
    ctx: &egui::Context,
    app: &mut BallisticApp,
    size: (u32, u32),
    time_sec: &mut f64,
    out_path: &std::path::Path,
) {
    let (width, height) = size;
    let mut full_output = egui::FullOutput::default();
    for step in 0..4 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        *time_sec += 0.25;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                Vec2::new(width as f32, height as f32),
            )),
            time: Some(*time_sec),
            ..Default::default()
        };
        full_output = ctx.run_ui(input, |ui| {
            app.render_root_ui(ui);
        });
        let mut renderer = state.renderer.write();
        for (id, deltas) in &full_output.textures_delta.set {
            for delta in deltas {
                renderer.update_texture(&state.device, &state.queue, *id, delta);
            }
        }
        if step < 3 {
            for id in &full_output.textures_delta.free {
                renderer.free_texture(id);
            }
            full_output.textures_delta.clear();
        }
    }

    let paint_jobs = ctx.tessellate(full_output.shapes, full_output.pixels_per_point);
    let screen_desc = egui_wgpu::ScreenDescriptor {
        size_in_pixels: [width, height],
        pixels_per_point: full_output.pixels_per_point,
    };
    let target = OffscreenTarget::new(&state.device, width, height);

    {
        let mut renderer = state.renderer.write();
        let mut encoder = state
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Ballistic Wave B UI Capture Encoder"),
            });
        let extra_cmds = renderer.update_buffers(
            &state.device,
            &state.queue,
            &mut encoder,
            &paint_jobs,
            &screen_desc,
        );
        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Ballistic Wave B UI Capture Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.color_srgb,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let mut pass = pass.forget_lifetime();
            renderer.render(&mut pass, &paint_jobs, &screen_desc);
        }
        let mut submit_cmds = extra_cmds;
        submit_cmds.push(encoder.finish());
        state.queue.submit(submit_cmds);
        for id in &full_output.textures_delta.free {
            renderer.free_texture(id);
        }
        full_output.textures_delta.clear();
    }

    let rgba = target
        .readback_rgba(&state.device, &state.queue)
        .expect("readback captured UI frame");
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent).expect("create screenshot output dir");
    }
    save_rgba_png(out_path, width, height, &rgba).expect("save screenshot PNG");
}

#[test]
fn capture_wave_b_ui_screenshots_when_requested() {
    let Ok(dir_os) = std::env::var("BALLISTIC_CAPTURE_WAVE_B_DIR") else {
        return;
    };
    let out_dir = PathBuf::from(dir_os);
    let state = headless_render_state_opt().expect("headless wgpu required for UI capture");

    for (theme_name, theme) in [
        ("dark", BallisticTheme::Dark),
        ("light", BallisticTheme::Light),
    ] {
        let ctx = egui::Context::default();
        load_system_fonts(&ctx);
        BallisticApp::configure_style(&ctx);
        let mut app = BallisticApp::new_with_wgpu(None, None, Some(state.clone()));
        app.select_theme(&ctx, theme);

        let bundle = create_new_mesh_in_project(
            app.project_mut(),
            &NewMeshSpec {
                mesh_id: FourCC(*b"cap2"),
                name: "Ballistic Wave B Demo".to_owned(),
                pixel_width: 252,
                pixel_height: 252,
            },
        )
        .expect("create demo mesh");

        {
            let raw = app
                .project_mut()
                .get_tag(bundle.mesh_key)
                .expect("demo mesh tag")
                .data
                .clone();
            let mut editable =
                mandrake_tag::m3::M3EditableMesh::from_bytes(&raw).expect("parse demo mesh");
            for r in 8..24usize {
                for c in 8..24usize {
                    let dr = (r as f32 - 16.0).abs();
                    let dc = (c as f32 - 16.0).abs();
                    let h = ((5.0 - (dr.hypot(dc) * 0.6)).max(0.0) * 512.0) as i16;
                    editable.mesh.cells[r * 32 + c].physical_height = h;
                    editable.mesh.cells[r * 32 + c].model_index = h;
                }
            }
            editable.header.starting_locations = 0;
            let pal = make_palette_entry(MarkerPaletteEntry::TYPE_UNIT, FourCC(*b"miss"), 0, 0, 0);
            editable.mesh.palettes.push(pal);
            editable.mesh.palette_count = 1;
            editable.mesh.cells[10 * 32 + 12].flags |= MESH_FLAG_CELL_VOID;
            editable.mesh.cells[6 * 32 + 7].model_index = 6 * 512;
            editable.mesh.markers.push(MarkerEntry {
                flags: 0,
                marker_type: MarkerPaletteEntry::TYPE_UNIT,
                palette_index: 0,
                marker_id: 101,
                difficulty_flags: 0,
                x: 12 * 512 + 256,
                y: 10 * 512 + 256,
                z: 512,
                yaw: 0,
                pitch: 0,
                roll: 0,
                type_data: [0u8; 32],
            });
            editable.marker_extras.push(M3MarkerExtra::default());
            editable.mesh.marker_count = 1;
            editable.map_actions = compile_map_actions(
                r#"
action 10 'move' {
    deactivates: on_success
    string 'name' = "Advance Patrol\0"
    action 'acos' = [999]
}
"#,
            )
            .expect("compile demo map actions");
            app.project_mut()
                .replace_tag_data(bundle.mesh_key, editable.to_bytes().expect("mesh bytes"));
        }

        app.open_tab(&ctx, bundle.mesh_key);

        let mut time_sec = 0.0;
        {
            let mut init_out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1360.0, 860.0))),
                    time: Some(time_sec),
                    ..Default::default()
                },
                |ui| app.render_root_ui(ui),
            );
            let mut renderer = state.renderer.write();
            for (id, deltas) in &init_out.textures_delta.set {
                for delta in deltas {
                    renderer.update_texture(&state.device, &state.queue, *id, delta);
                }
            }
            for id in &init_out.textures_delta.free {
                renderer.free_texture(id);
            }
            init_out.textures_delta.clear();
        }

        if let Some(session) = app.mesh_session_mut(bundle.mesh_key) {
            session.set_tool(MeshEditTool::ColormapPaint);
            session.colormap_brush.color = [210, 72, 48];
            session.colormap_brush.radius_px = 20.0;
            session.colormap_brush.softness = 0.45;
            session.colormap_brush.opacity = 0.9;
        }

        assert!(app.ensure_colormap_canvas(bundle.mesh_key));
        let mut paint_acts = Vec::new();
        if let Some(session) = app.mesh_session_mut(bundle.mesh_key) {
            session.apply_colormap_stroke_points(
                &[(12.0, 15.0), (14.5, 16.0), (17.0, 15.5), (19.5, 14.5)],
                &mut paint_acts,
            );
        }
        let _ = app.commit_colormap_tiles(&ctx, bundle.mesh_key, "Painted colormap".to_owned());
        if let Some(canvas) = app
            .mesh_session(bundle.mesh_key)
            .and_then(|s| s.colormap_canvas.as_ref())
        {
            let (w, h, rgba) = (canvas.width(), canvas.height(), canvas.rgba().to_vec());
            app.viewport_mut().replace_landscape_rgba(w, h, &rgba);
        }

        app.open_problems_drawer(bundle.mesh_key);
        render_app_to_png(
            &state,
            &ctx,
            &mut app,
            (1360, 860),
            &mut time_sec,
            &out_dir.join(format!("{theme_name}_colormap_problems.png")),
        );

        if let Some(session) = app.mesh_session_mut(bundle.mesh_key) {
            session.bottom_drawer = MeshBottomDrawer::None;
        }
        let _ = app.preview_baked_lightmap(&ctx, bundle.mesh_key);
        app.open_bake_lightmap_modal(bundle.mesh_key);
        render_app_to_png(
            &state,
            &ctx,
            &mut app,
            (1360, 860),
            &mut time_sec,
            &out_dir.join(format!("{theme_name}_bake_lightmap_modal.png")),
        );
    }
}
