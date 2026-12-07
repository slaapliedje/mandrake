use std::path::PathBuf;

use mandrake_ballistic::catalog::TagKey;
use mandrake_ballistic::importers::{
    ColormapDimensionMatch, ColormapImportOptions, DisplacementImportOptions, DisplacementTarget,
    LoadedImage, MEDIA_CELL_FLAGS, MediaHeightMode, MediaImportOptions, cmd_import_displacement,
    cmd_import_media_map, cmd_import_terrain_type_map, import_colormap_to_txst,
    load_image_from_bytes, load_image_from_path, load_luma_from_bytes, load_luma_from_path,
    nearest_terrain_type, save_luma_png, save_rgb_png, save_rgba_png,
};
use mandrake_ballistic::mesh_edit::{cmd_add_palette, cmd_place_marker, make_palette_entry};
use mandrake_ballistic::mesh_header_editor::{
    GAME_SCORING_FLAG_DEFS, MESH_FLAG_DEFS, MeshHeaderDraft,
};
use mandrake_ballistic::overlays::TERRAIN_TYPES;
use mandrake_ballistic::project::PluginProject;
use mandrake_ballistic::tag_editors::{
    AmsoEditorState, GlliEditorState, GrspEditorState, LoliEditorState, LoliFields,
    MEDI_FLAG_DOES_NOT_REFLECT, MediEditorState, StliEditorState, TextEditorState, WindEditorState,
};
use mandrake_ballistic::txst_editor::{
    TXST_STACK_FLAG_DO_NOT_DOWNSAMPLE, TxstTextureInfo, TxstUseKind, run_collapse_terrain_detail,
    set_txst_texture_info, txst_merge_rgb_and_alpha, txst_preview_recompressed_size,
    txst_recompress_all, txst_recompress_texture, txst_split_rgba, txst_texture_info,
};
use mandrake_ballistic::undo::MeshUndoStack;
use mandrake_common::FourCC;
use mandrake_m3_render::m3_cell_render_height;
use mandrake_tag::m3::jpeg::encode_jfif_rgb;
use mandrake_tag::m3::{
    GlliTag, GrspSlot, GrspTag, LoliTag, M3AmsoTag, M3EditableMesh, M3MediTag, M3TempTag,
    M3TextTag, M3WindTag, TxstFormat, TxstStack, TxstTag, TxstTexture,
};
use mandrake_tag::mesh::MarkerPaletteEntry;
use mandrake_tag::stli::StringListTag;
use mandrake_view::m3::{M3GlobalLight, M3LocalLightParams, build_m3_landscape_rgba};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "mandrake_ballistic_b6_{name}_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn image_io_png_and_jpeg_roundtrip() {
    let dir = temp_dir("image_io");
    let png_path = dir.join("sample.png");
    let rgba = vec![
        220, 40, 20, 255, 20, 210, 40, 128, 30, 50, 230, 255, 240, 230, 10, 64,
    ];
    save_rgba_png(&png_path, 2, 2, &rgba).expect("save rgba png");
    let loaded = load_image_from_path(&png_path).expect("load rgba png");
    assert_eq!(loaded.width, 2);
    assert_eq!(loaded.height, 2);
    assert_eq!(loaded.rgba, rgba);
    assert!(loaded.has_non_opaque_alpha());

    let rgb_path = dir.join("rgb.png");
    save_rgb_png(&rgb_path, 2, 2, &loaded.to_rgb()).expect("save rgb png");
    let loaded_rgb = load_image_from_path(&rgb_path).expect("load rgb png");
    assert!(!loaded_rgb.has_non_opaque_alpha());

    let luma_path = dir.join("luma.png");
    let luma = vec![10u8, 80, 160, 250];
    save_luma_png(&luma_path, 2, 2, &luma).expect("save luma png");
    let (lw, lh, lpx) = load_luma_from_path(&luma_path).expect("load luma png");
    assert_eq!((lw, lh), (2, 2));
    assert_eq!(lpx, luma);

    let jpg_rgb = [180u8, 60, 40].repeat(16 * 16);
    let jfif = encode_jfif_rgb(16, 16, &jpg_rgb, 95).expect("encode jfif");
    let jpg_rgba = load_image_from_bytes(&jfif).expect("decode jfif rgba");
    assert_eq!((jpg_rgba.width, jpg_rgba.height), (16, 16));
    assert!((i32::from(jpg_rgba.rgba[0]) - 180).abs() <= 6);
    assert!((i32::from(jpg_rgba.rgba[1]) - 60).abs() <= 6);
    assert!((i32::from(jpg_rgba.rgba[2]) - 40).abs() <= 6);

    let (jw, jh, jluma) = load_luma_from_bytes(&jfif).expect("decode jfif luma");
    assert_eq!((jw, jh), (16, 16));
    assert_eq!(jluma.len(), 256);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn colormap_import_roundtrip_quadrants_and_resize_modes() {
    let w = 252u32;
    let h = 252u32;
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let color = match (x < w / 2, y < h / 2) {
                (true, true) => [230, 30, 30, 255],
                (false, true) => [30, 220, 40, 255],
                (true, false) => [30, 60, 230, 255],
                (false, false) => [235, 225, 30, 255],
            };
            let off = ((y * w + x) * 4) as usize;
            rgba[off..off + 4].copy_from_slice(&color);
        }
    }
    let img = LoadedImage {
        width: w,
        height: h,
        rgba,
    };

    let (txst, dim_match) = import_colormap_to_txst(
        &img,
        1,
        1,
        ColormapImportOptions {
            quality: 95,
            allow_resize: false,
        },
    )
    .expect("exact 252x252 colormap");
    assert_eq!(dim_match, ColormapDimensionMatch::ExactInner252);
    assert_eq!(txst.stacks.len(), 4);

    let editable = M3EditableMesh::new_flat(1, 1).expect("flat mesh");
    let (lw, lh, landscape) =
        build_m3_landscape_rgba(&editable.mesh, &txst, None).expect("rebuild landscape");
    assert_eq!((lw, lh), (256, 256));

    let sample = |x: u32, y: u32| -> [u8; 3] {
        let off = ((y * lw + x) * 4) as usize;
        [landscape[off], landscape[off + 1], landscape[off + 2]]
    };
    let tl = sample(40, 40);
    let tr = sample(210, 40);
    let bl = sample(40, 210);
    let br = sample(210, 210);
    assert!(tl[0] > 190 && tl[1] < 70 && tl[2] < 70, "TL red: {tl:?}");
    assert!(tr[1] > 180 && tr[0] < 70 && tr[2] < 80, "TR green: {tr:?}");
    assert!(bl[2] > 190 && bl[0] < 70 && bl[1] < 90, "BL blue: {bl:?}");
    assert!(
        br[0] > 190 && br[1] > 180 && br[2] < 70,
        "BR yellow: {br:?}"
    );

    let small = LoadedImage {
        width: 128,
        height: 128,
        rgba: [90, 140, 200, 255].repeat(128 * 128),
    };
    assert!(
        import_colormap_to_txst(
            &small,
            1,
            1,
            ColormapImportOptions {
                quality: 85,
                allow_resize: false,
            },
        )
        .is_err()
    );
    let (resized_txst, resized_match) = import_colormap_to_txst(
        &small,
        1,
        1,
        ColormapImportOptions {
            quality: 90,
            allow_resize: true,
        },
    )
    .expect("resized colormap");
    assert_eq!(
        resized_match,
        ColormapDimensionMatch::Resized {
            src_w: 128,
            src_h: 128,
            target_w: 252,
            target_h: 252,
        }
    );
    assert_eq!(resized_txst.stacks.len(), 4);

    let full_img = LoadedImage {
        width: 256,
        height: 256,
        rgba: [50, 180, 90, 255].repeat(256 * 256),
    };
    let (_, full_match) = import_colormap_to_txst(
        &full_img,
        1,
        1,
        ColormapImportOptions {
            quality: 90,
            allow_resize: false,
        },
    )
    .expect("exact 256x256");
    assert_eq!(full_match, ColormapDimensionMatch::ExactFull256);
}

#[test]
fn displacement_import_full_res_and_eighth_scale_with_undo_redo() {
    let mut editable = M3EditableMesh::new_flat(2, 2).expect("flat 2x2 mesh");
    let pal = make_palette_entry(MarkerPaletteEntry::TYPE_UNIT, FourCC(*b"u001"), 0, 0, 0);
    cmd_add_palette(&mut editable, pal);
    let (m_idx, _) = cmd_place_marker(&mut editable, 0, 32.0, 32.0).expect("place marker");
    editable.set_marker_height(m_idx, 256);
    editable.mesh.markers[m_idx].z = 256;

    let orig_cells = editable.mesh.cells.clone();
    let orig_z = editable.mesh.markers[m_idx].z;
    let mut undo = MeshUndoStack::default();

    let mut full_luma = vec![0u8; 64 * 64];
    for r in 0..64 {
        for c in 0..64 {
            full_luma[r * 64 + c] = if (24..40).contains(&r) && (24..40).contains(&c) {
                255
            } else {
                0
            };
        }
    }
    let cmd = cmd_import_displacement(
        &mut editable,
        64,
        64,
        &full_luma,
        DisplacementImportOptions {
            min_height_wu: -2.0,
            max_height_wu: 6.0,
            target: DisplacementTarget {
                render: true,
                physics: true,
            },
            modify_markers: true,
        },
    )
    .expect("full-res displacement");
    undo.push(cmd);

    assert_eq!(editable.mesh.cells[0].physical_height, -2 * 512);
    assert_eq!(m3_cell_render_height(&editable.mesh.cells[0]), -2 * 512);
    assert_eq!(editable.mesh.cells[32 * 64 + 32].physical_height, 6 * 512);
    assert_eq!(
        m3_cell_render_height(&editable.mesh.cells[32 * 64 + 32]),
        6 * 512
    );
    assert_eq!(editable.mesh.markers[m_idx].z, 6 * 512 + 256);

    undo.undo(&mut editable).expect("undo displacement");
    assert_eq!(editable.mesh.cells, orig_cells);
    assert_eq!(editable.mesh.markers[m_idx].z, orig_z);

    undo.redo(&mut editable).expect("redo displacement");
    assert_eq!(editable.mesh.cells[32 * 64 + 32].physical_height, 6 * 512);

    let mut eighth_luma = vec![0u8; 8 * 8];
    eighth_luma[4 * 8 + 4] = 255;
    let cmd_render_only = cmd_import_displacement(
        &mut editable,
        8,
        8,
        &eighth_luma,
        DisplacementImportOptions {
            min_height_wu: 0.0,
            max_height_wu: 10.0,
            target: DisplacementTarget {
                render: true,
                physics: false,
            },
            modify_markers: false,
        },
    )
    .expect("1/8 scale render-only displacement");
    undo.push(cmd_render_only);

    assert_eq!(
        editable.mesh.cells[32 * 64 + 32].physical_height,
        6 * 512,
        "physics grid must remain untouched in render-only mode"
    );
    let peak_render = m3_cell_render_height(&editable.mesh.cells[36 * 64 + 36]);
    assert!(peak_render > 4 * 512, "bilinear peak render={peak_render}");
    assert_eq!(m3_cell_render_height(&editable.mesh.cells[0]), 0);
}

#[test]
fn terrain_type_and_media_map_importers_with_undo_redo() {
    let mut editable = M3EditableMesh::new_flat(1, 1).expect("flat 1x1 mesh");
    let orig_cells = editable.mesh.cells.clone();
    let mut undo = MeshUndoStack::default();

    for info in &TERRAIN_TYPES {
        let r = (info.color[0] * 255.0).round() as u8;
        let g = (info.color[1] * 255.0).round() as u8;
        let b = (info.color[2] * 255.0).round() as u8;
        assert_eq!(nearest_terrain_type(r, g, b), info.index);
    }

    let mut tt_rgba = vec![0u8; 32 * 32 * 4];
    for y in 0..32 {
        for x in 0..32 {
            let idx = match (x < 16, y < 16) {
                (true, true) => 6usize,
                (false, true) => 7,
                (true, false) => 10,
                (false, false) => 8,
            };
            let c = TERRAIN_TYPES[idx].color;
            let off = (y * 32 + x) * 4;
            tt_rgba[off] = (c[0] * 255.0).round() as u8;
            tt_rgba[off + 1] = (c[1] * 255.0).round() as u8;
            tt_rgba[off + 2] = (c[2] * 255.0).round() as u8;
            tt_rgba[off + 3] = 255;
        }
    }
    let tt_cmd = cmd_import_terrain_type_map(
        &mut editable,
        &LoadedImage {
            width: 32,
            height: 32,
            rgba: tt_rgba,
        },
    )
    .expect("import terrain type map");
    undo.push(tt_cmd);

    assert_eq!(editable.mesh.cells[4 * 32 + 4].flags & 0xff, 0x66);
    assert_eq!(editable.mesh.cells[4 * 32 + 24].flags & 0xff, 0x77);
    assert_eq!(editable.mesh.cells[24 * 32 + 4].flags & 0xff, 0xaa);
    assert_eq!(editable.mesh.cells[24 * 32 + 24].flags & 0xff, 0x88);

    undo.undo(&mut editable).expect("undo terrain map");
    assert_eq!(editable.mesh.cells, orig_cells);

    let mut media_luma = vec![0u8; 32 * 32];
    for y in 16..32 {
        for x in 0..32 {
            media_luma[y * 32 + x] = if x < 16 { 180 } else { 255 };
        }
    }
    let media_cmd = cmd_import_media_map(
        &mut editable,
        32,
        32,
        &media_luma,
        MediaImportOptions {
            threshold: 128,
            height_mode: MediaHeightMode::Scaled {
                min_wu: 1.0,
                max_wu: 3.0,
            },
            clear_below_threshold: true,
        },
    )
    .expect("import media map");
    undo.push(media_cmd);

    assert_eq!(editable.mesh.cells[4 * 32 + 4].flags & MEDIA_CELL_FLAGS, 0);
    assert_eq!(
        editable.mesh.cells[20 * 32 + 4].flags & MEDIA_CELL_FLAGS,
        MEDIA_CELL_FLAGS
    );
    assert_eq!(
        editable.mesh.cells[20 * 32 + 24].flags & MEDIA_CELL_FLAGS,
        MEDIA_CELL_FLAGS
    );
    assert_eq!(editable.mesh.cells[20 * 32 + 24].media_height, 3 * 512);
    assert!(editable.mesh.cells[20 * 32 + 4].media_height < 3 * 512);
    assert!(editable.mesh.cells[20 * 32 + 4].media_height > 512);

    let (_, scope) = undo.undo(&mut editable).expect("undo media map");
    assert!(scope.water);
    assert_eq!(editable.mesh.cells, orig_cells);
}

#[test]
fn txst_recompress_split_merge_info_and_collapse_detail() {
    let mut rgba = Vec::with_capacity(16 * 16 * 4);
    for y in 0..16u8 {
        for x in 0..16u8 {
            rgba.extend_from_slice(&[x * 16, y * 16, 128, if x < 8 { 40 } else { 240 }]);
        }
    }
    let mut tex = TxstTexture::encode_jpeg_rgba(16, 16, &rgba, 90).expect("encode jpeg rgba");
    let info = TxstTextureInfo {
        origin: [-12, 34],
        du: [64, 0],
        dv: [0, -64],
        use_kind: TxstUseKind::TeamLogoMask,
        layer_index: 3,
    };
    set_txst_texture_info(&mut tex, info);
    assert_eq!(txst_texture_info(&tex), info);

    let est_raw = txst_preview_recompressed_size(&tex, None).expect("est raw");
    assert_eq!(est_raw, 16 * 16 * 4);
    txst_recompress_texture(&mut tex, None).expect("recompress raw");
    assert_eq!(tex.format, TxstFormat::RawRgba32);
    assert_eq!(txst_texture_info(&tex), info);

    txst_recompress_texture(&mut tex, Some(85)).expect("recompress jpeg");
    assert_eq!(tex.format, TxstFormat::JpegRgba);
    assert_eq!(txst_texture_info(&tex), info);

    let (split_rgb, split_alpha) = txst_split_rgba(&tex).expect("split rgba");
    assert_eq!(split_rgb.len(), 16 * 16 * 3);
    assert_eq!(split_alpha.len(), 16 * 16);
    assert!(split_alpha[2] < 80);
    assert!(split_alpha[12] > 200);

    let mut rgb_as_rgba = Vec::with_capacity(16 * 16 * 4);
    for px in split_rgb.as_chunks::<3>().0 {
        rgb_as_rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
    }
    let merged_raw = txst_merge_rgb_and_alpha(
        &LoadedImage {
            width: 16,
            height: 16,
            rgba: rgb_as_rgba.clone(),
        },
        16,
        16,
        &split_alpha,
        None,
    )
    .expect("merge raw");
    assert_eq!(merged_raw.format, TxstFormat::RawRgba32);
    let merged_jpg = txst_merge_rgb_and_alpha(
        &LoadedImage {
            width: 16,
            height: 16,
            rgba: rgb_as_rgba,
        },
        16,
        16,
        &split_alpha,
        Some(90),
    )
    .expect("merge jpeg");
    assert_eq!(merged_jpg.format, TxstFormat::JpegRgba);

    let mut tag = TxstTag {
        stacks: vec![TxstStack {
            flags: TXST_STACK_FLAG_DO_NOT_DOWNSAMPLE,
            textures: vec![tex],
        }],
    };
    txst_recompress_all(&mut tag, Some(80)).expect("recompress all");
    let parsed = TxstTag::from_bytes(&tag.to_bytes().expect("txst bytes")).expect("reparse txst");
    assert_eq!(parsed.stacks[0].flags, TXST_STACK_FLAG_DO_NOT_DOWNSAMPLE);
    assert_eq!(txst_texture_info(&parsed.stacks[0].textures[0]), info);

    let mut project = PluginProject::new_empty();
    let base_rgb = vec![200u8; 16 * 16 * 3];
    let base_tex = TxstTexture::encode_jpeg_rgb(16, 16, &base_rgb, 95).expect("base");
    let mut mask_tex =
        TxstTexture::encode_jpeg_luma(16, 16, &vec![255u8; 16 * 16], 95).expect("mask");
    mask_tex.flags = 0x0100;
    let terrain_tag = TxstTag {
        stacks: vec![TxstStack {
            flags: 0,
            textures: vec![base_tex, mask_tex],
        }],
    };
    let detail_tex =
        TxstTexture::encode_jpeg_rgb(16, 16, &vec![64u8; 16 * 16 * 3], 95).expect("det");
    let detail_tag = TxstTag {
        stacks: vec![TxstStack {
            flags: 0,
            textures: vec![detail_tex],
        }],
    };
    let txst_grp = FourCC(*b"txst");
    project
        .create_tag(txst_grp, FourCC(*b"tcol"), "Terrain")
        .expect("create terrain");
    project.replace_tag_data(
        TagKey::new(txst_grp, FourCC(*b"tcol")),
        terrain_tag.to_bytes().unwrap(),
    );
    project
        .create_tag(txst_grp, FourCC(*b"tdet"), "Detail")
        .expect("create detail");
    project.replace_tag_data(
        TagKey::new(txst_grp, FourCC(*b"tdet")),
        detail_tag.to_bytes().unwrap(),
    );

    let out_key = run_collapse_terrain_detail(
        &mut project,
        None,
        FourCC(*b"tcol"),
        FourCC(*b"tdet"),
        FourCC(*b"cOut"),
        "Collapsed",
        92,
    )
    .expect("collapse terrain detail");
    let collapsed = TxstTag::from_bytes(&project.get_tag(out_key).unwrap().data).unwrap();
    assert_eq!(collapsed.stacks.len(), 1);
    assert_eq!(collapsed.stacks[0].textures.len(), 1);
    let collapsed_px = collapsed.stacks[0].textures[0].decode_rgba().unwrap();
    assert!(
        collapsed_px[0] < 100,
        "detail multiply should darken base 200 -> {}",
        collapsed_px[0]
    );
}

#[test]
fn all_mvp_tag_editors_roundtrip_load_edit_apply_parse() {
    let mut editable = M3EditableMesh::new_flat(1, 1).expect("flat mesh");
    let mut draft = MeshHeaderDraft::from_editable(&editable);
    draft.header.terrain_txst = Some(FourCC(*b"tx01"));
    draft.header.detail_txst = Some(FourCC(*b"dt01"));
    draft.header.ground_sprites_tag = Some(FourCC(*b"gr01"));
    draft.header.media_tag = Some(FourCC(*b"md01"));
    draft.header.global_lighting_tag = Some(FourCC(*b"gl01"));
    draft.header.weather_tag = Some(FourCC(*b"pt01"));
    draft.header.ambient_sound_tag = Some(FourCC(*b"am01"));
    draft.header.wind_tag = Some(FourCC(*b"wn01"));
    draft.header.string_list_tag = Some(FourCC(*b"sl01"));
    draft.header.hints_stli = Some(FourCC(*b"hn01"));
    draft.header.journal_text_tag = Some(FourCC(*b"jr01"));
    draft.header.overhead_map_tag = Some(FourCC(*b"ov01"));
    draft.header.map_art_tag = Some(FourCC(*b"ma01"));
    draft.header.level_picture_256 = Some(FourCC(*b"lp01"));
    draft.header.next_mesh = Some(FourCC(*b"nx01"));
    draft.header.narration_audio = Some(FourCC(*b"na01"));
    draft.header.victory_jpeg = Some(FourCC(*b"vj01"));
    draft.header.defeat_jpeg = Some(FourCC(*b"dj01"));
    draft.header.victory_text = Some(FourCC(*b"vt01"));
    draft.header.defeat_text = Some(FourCC(*b"dt02"));
    draft.header.victory_audio = Some(FourCC(*b"va01"));
    draft.header.defeat_audio = Some(FourCC(*b"da01"));
    draft.header.pre_briefing_cutscenes = [Some(FourCC(*b"c101")), Some(FourCC(*b"c201"))];
    draft.header.post_briefing_cutscene = Some(FourCC(*b"cp01"));
    draft.header.edge_margins = [10, 12, 14, 16];
    draft.header.starting_locations = 6;
    draft.header.flags = MESH_FLAG_DEFS[0].0
        | MESH_FLAG_DEFS[4].0
        | GAME_SCORING_FLAG_DEFS[0].0
        | GAME_SCORING_FLAG_DEFS[5].0;
    draft.header.briefing_map_x = 123;
    draft.header.briefing_map_y = 456;
    draft.header.briefing_zoom_duration_fp = 65536 * 3;
    draft.header.campaign_flags = 0x55;
    draft.postgame_tag = Some(FourCC(*b"pg01"));
    draft.connector_tag = Some(FourCC(*b"cn01"));
    draft.environment_texture_tag = Some(FourCC(*b"ev01"));
    draft.collapsed_detail_txst = Some(FourCC(*b"cd01"));
    draft.ceiling_height_wu = 24.0;
    draft.fog_color_rgb = [0.25, 0.5, 0.75];
    draft.fog_density = 0.0125;
    draft.apply_to_editable(&mut editable);

    let reparsed_mesh = M3EditableMesh::from_bytes(&editable.to_bytes().expect("mesh bytes"))
        .expect("reparse mesh");
    assert_eq!(reparsed_mesh.header, draft.header);
    assert_eq!(reparsed_mesh.mesh.postgame_tag, Some(FourCC(*b"pg01")));
    assert!((reparsed_mesh.mesh.landscape_shading.fog.density() - 0.0125).abs() < 1e-6);
    let reparsed_draft = MeshHeaderDraft::from_editable(&reparsed_mesh);
    assert_eq!(reparsed_draft.connector_tag, Some(FourCC(*b"cn01")));
    assert_eq!(
        reparsed_draft.environment_texture_tag,
        Some(FourCC(*b"ev01"))
    );
    assert_eq!(reparsed_draft.collapsed_detail_txst, Some(FourCC(*b"cd01")));
    assert!((reparsed_draft.ceiling_height_wu - 24.0).abs() < 1e-3);

    let glli_init = GlliTag {
        colors: [[0x1000; 4]; 4],
        vectors: [0, 0, 65536, 0, 0, -65536],
        extension: Some(0x1234_5678),
    };
    let mut glli_ed = GlliEditorState::from_bytes(&glli_init.to_bytes()).expect("glli state");
    glli_ed.value.colors[2] = [0xffff, 0xd000, 0x8000, 0xffff];
    glli_ed.value.vectors[0..3].copy_from_slice(&[32768, 32768, 46341]);
    let reparsed_glli = GlliTag::from_bytes(&glli_ed.value.to_bytes()).expect("reparse glli");
    assert_eq!(reparsed_glli, glli_ed.value);
    let gl = M3GlobalLight::from_glli(&reparsed_glli);
    assert!(gl.sun_color[0] > 0.99 && gl.sun_color[2] < 0.55);

    let loli_init = LoliTag {
        flags: 0,
        words: [0; 22],
        extension: Some([1, 2, 3]),
    };
    let mut loli_ed = LoliEditorState::from_bytes(&loli_init.to_bytes()).expect("loli state");
    loli_ed.value.flags = 0x0007;
    loli_ed.value.fade_in_ticks = 15;
    loli_ed.value.sustain_ticks = -1;
    loli_ed.value.fade_out_ticks = 25;
    loli_ed.value.radius_wu = 12.5;
    loli_ed.value.dim_color = [0x8000, 0x4000, 0x2000];
    loli_ed.value.bright_color = [0xffff, 0xe000, 0x6000];
    loli_ed.value.flicker_speed_0 = 2048;
    loli_ed.value.flicker_amplitude_1 = 33;
    loli_ed.value.jitter_speed = [512, 1024, 1536];
    loli_ed.value.jitter_size_wu = [0.5, 1.0, 0.25];
    let reparsed_loli =
        LoliTag::from_bytes(&loli_ed.value.to_tag().to_bytes()).expect("reparse loli");
    let reparsed_fields = LoliFields::from_tag(&reparsed_loli);
    assert_eq!(reparsed_fields, loli_ed.value);
    let ll = M3LocalLightParams::from_loli(&reparsed_loli);
    assert!((ll.radius_cells - 12.5).abs() < 0.01);

    let empty_slot = || GrspSlot {
        sprite_or_model_tag: None,
        density: 0,
        mask_filename: String::new(),
        mask_jfif: Vec::new(),
    };
    let grsp_init = GrspTag {
        slots: [empty_slot(), empty_slot(), empty_slot(), empty_slot()],
    };
    let mut grsp_ed =
        GrspEditorState::from_bytes(&grsp_init.to_bytes().unwrap()).expect("grsp state");
    grsp_ed.value.slots[0].sprite_or_model_tag = Some(FourCC(*b"sp01"));
    grsp_ed.value.slots[0].density = 42000;
    grsp_ed
        .set_slot_mask_luma(0, 16, 16, &vec![200u8; 256], "grass_mask.png".to_owned())
        .expect("set grsp mask");
    let reparsed_grsp =
        GrspTag::from_bytes(&grsp_ed.value.to_bytes().unwrap()).expect("reparse grsp");
    assert_eq!(
        reparsed_grsp.slots[0].sprite_or_model_tag,
        Some(FourCC(*b"sp01"))
    );
    assert_eq!(reparsed_grsp.slots[0].density, 42000);
    assert_eq!(reparsed_grsp.slots[0].mask_filename, "grass_mask.png");
    let decoded_mask = reparsed_grsp.slots[0]
        .decode_density_mask()
        .expect("decode mask")
        .expect("mask present");
    assert_eq!((decoded_mask.width, decoded_mask.height), (16, 16));
    grsp_ed.clear_slot_mask(0);
    assert!(grsp_ed.value.slots[0].mask_jfif.is_empty());

    let mut medi_raw = M3MediTag::default().to_bytes();
    medi_raw[0xf0] = 0xab;
    let mut medi_ed = MediEditorState::from_bytes(&medi_raw).expect("medi state");
    medi_ed.value.flags = MEDI_FLAG_DOES_NOT_REFLECT;
    medi_ed.value.texture_stack = Some(FourCC(*b"wtx1"));
    medi_ed.value.surface_effect_lpgr = Some(FourCC(*b"wlp1"));
    medi_ed.value.min_opacity = 64;
    medi_ed.value.max_opacity = 240;
    medi_ed.value.tex_layers[1].wobble_scale = 123;
    let reparsed_medi = M3MediTag::from_bytes(&medi_ed.value.to_bytes()).expect("reparse medi");
    assert_eq!(reparsed_medi.flags, MEDI_FLAG_DOES_NOT_REFLECT);
    assert_eq!(reparsed_medi.texture_stack, Some(FourCC(*b"wtx1")));
    assert_eq!(reparsed_medi.tex_layers[1].wobble_scale, 123);
    assert_eq!(reparsed_medi.raw[0xf0], 0xab);

    let mut amso_raw = M3AmsoTag::default().to_bytes();
    amso_raw[0x3e] = 0x5c;
    let mut amso_ed = AmsoEditorState::from_bytes(&amso_raw).expect("amso state");
    amso_ed.value.inner_radius = 1024;
    amso_ed.value.outer_radius = 4096;
    amso_ed.value.sound_tags[0] = Some(FourCC(*b"bg01"));
    amso_ed.value.sound_tags[1] = Some(FourCC(*b"rn01"));
    let reparsed_amso = M3AmsoTag::from_bytes(&amso_ed.value.to_bytes()).expect("reparse amso");
    assert_eq!(reparsed_amso.inner_radius, 1024);
    assert_eq!(reparsed_amso.sound_tags[0], Some(FourCC(*b"bg01")));
    assert_eq!(reparsed_amso.raw[0x3e], 0x5c);

    let mut wind_raw = M3WindTag::default().to_bytes();
    wind_raw[0x7f] = 0x77;
    let mut wind_ed = WindEditorState::from_bytes(&wind_raw).expect("wind state");
    wind_ed.value.time_between_adjustments_lower_bound = 90;
    wind_ed.value.maximum_adjustment_per_tick = 1024;
    wind_ed.value.velocity_lower_bound = [4096, -2048, 0];
    let reparsed_wind = M3WindTag::from_bytes(&wind_ed.value.to_bytes()).expect("reparse wind");
    assert_eq!(reparsed_wind.time_between_adjustments_lower_bound, 90);
    assert_eq!(reparsed_wind.velocity_lower_bound, [4096, -2048, 0]);
    assert_eq!(reparsed_wind.raw[0x7f], 0x77);

    let stli_init = StringListTag {
        strings: vec!["First".to_owned(), "Second".to_owned()],
    };
    let mut stli_ed = StliEditorState::from_bytes(&stli_init.to_bytes()).expect("stli state");
    stli_ed.value.strings.push("Third".to_owned());
    stli_ed.value.strings.swap(0, 2);
    let reparsed_stli = StringListTag::from_bytes(&stli_ed.value.to_bytes()).expect("reparse stli");
    assert_eq!(reparsed_stli.strings, vec!["Third", "Second", "First"]);

    let mut text_ed = TextEditorState::from_bytes(
        &M3TextTag {
            text: "Hello".to_owned(),
        }
        .to_bytes(),
        false,
    );
    text_ed.value = "Line One\nLine Two".to_owned();
    assert_eq!(
        M3TextTag::from_bytes(&text_ed.serialize()).text,
        "Line One\nLine Two"
    );

    let mut temp_ed = TextEditorState::from_bytes(
        &M3TempTag {
            text: "Tpl".to_owned(),
        }
        .to_bytes(),
        true,
    );
    temp_ed.value = "Template A\nTemplate B".to_owned();
    assert_eq!(
        M3TempTag::from_bytes(&temp_ed.serialize()).text,
        "Template A\nTemplate B"
    );
}
