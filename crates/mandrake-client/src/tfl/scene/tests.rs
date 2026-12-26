use clap::Parser;
use mandrake_view::camera::Camera;
use mandrake_view::landscape::ShadeOverlay;

use crate::app::view_settings::ViewSettings;
use crate::args::Args;
use crate::scenery_billboards::ObjectShadow;
use crate::tfl_objects::TFL_CELL_SIZE;

use super::cache::{TflSceneCaches, TflShadowCache, TflShadowKey, TflShadowShapeKey};
use super::cull::{TflViewFrustum, TflViewRegionCache, object_in_view, tfl_region_parts};
use super::ground::{
    TFL_FOOTPRINT_SHADE, tfl_deferred_tiles, tfl_ground_height_at, tfl_landscape_texels,
};
use super::look::{
    TflLook, resolve_tfl_enhancement_packs, tfl_fire_enhanced_warning, tfl_point_shadows_enabled,
};

fn write_enhancement_pack(dir: &std::path::Path, file_name: &str) {
    let mut header = [0u8; mandrake_tag::header::SBMonoHeader::SIZE];
    header[0..2].copy_from_slice(&6i16.to_be_bytes());
    std::fs::write(dir.join(file_name), header).unwrap();
}

#[test]
fn tfl_enhancement_packs_respect_explicit_list_none_and_tfl_dir_precedence() {
    let root = std::env::temp_dir().join(format!("mandrake-tfl-enh-packs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let tfl_root = root.join("tfl");
    let tfl_plugins = tfl_root.join("plugins");
    let m2_root = root.join("myth2");
    let m2_tags = m2_root.join("tags");
    let m2_plugins = m2_root.join("plugins");
    std::fs::create_dir_all(&tfl_plugins).unwrap();
    std::fs::create_dir_all(&m2_tags).unwrap();
    std::fs::create_dir_all(&m2_plugins).unwrap();
    let archive = m2_tags.join("international large install");

    write_enhancement_pack(&tfl_plugins, "TFL Pack");
    write_enhancement_pack(&tfl_plugins, "Shared Pack");
    write_enhancement_pack(&m2_plugins, "Shared Pack");
    write_enhancement_pack(&m2_plugins, "Myth2 Pack");

    let auto = resolve_tfl_enhancement_packs(
        &tfl_root,
        &archive,
        None,
        &[],
        &crate::args::EnhancementPackSelection::Auto,
    );
    assert_eq!(
        auto,
        vec![
            ("Shared Pack".to_owned(), tfl_plugins.join("Shared Pack")),
            ("TFL Pack".to_owned(), tfl_plugins.join("TFL Pack")),
            ("Myth2 Pack".to_owned(), m2_plugins.join("Myth2 Pack")),
        ]
    );

    let none = resolve_tfl_enhancement_packs(
        &tfl_root,
        &archive,
        None,
        &[],
        &crate::args::EnhancementPackSelection::None,
    );
    assert!(none.is_empty());

    let explicit = resolve_tfl_enhancement_packs(
        &tfl_root,
        &archive,
        None,
        &[],
        &crate::args::EnhancementPackSelection::Explicit(vec![
            "Shared Pack".to_owned(),
            "Myth2 Pack".to_owned(),
        ]),
    );
    assert_eq!(
        explicit,
        vec![
            ("Shared Pack".to_owned(), tfl_plugins.join("Shared Pack")),
            ("Myth2 Pack".to_owned(), m2_plugins.join("Myth2 Pack")),
        ]
    );

    let missing = resolve_tfl_enhancement_packs(
        &tfl_root,
        &archive,
        None,
        &[],
        &crate::args::EnhancementPackSelection::Explicit(vec!["No Such Pack".to_owned()]),
    );
    assert!(missing.is_empty());

    let cfg_dir = root.join("config");
    let cfg_enh = cfg_dir.join("Enhancements");
    std::fs::create_dir_all(&cfg_enh).unwrap();
    write_enhancement_pack(&cfg_enh, "Shared Pack");
    write_enhancement_pack(&cfg_enh, "Config TFL Pack");
    let with_cfg = resolve_tfl_enhancement_packs(
        &tfl_root,
        &archive,
        Some(&cfg_dir),
        &[],
        &crate::args::EnhancementPackSelection::Auto,
    );
    assert_eq!(
        with_cfg,
        vec![
            (
                "Config TFL Pack".to_owned(),
                cfg_enh.join("Config TFL Pack")
            ),
            ("Shared Pack".to_owned(), cfg_enh.join("Shared Pack")),
            ("TFL Pack".to_owned(), tfl_plugins.join("TFL Pack")),
            ("Myth2 Pack".to_owned(), m2_plugins.join("Myth2 Pack")),
        ]
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn tfl_fire_enhanced_emits_warning_only_when_enabled() {
    assert!(tfl_fire_enhanced_warning(crate::args::Fire::Off).is_none());
    let msg = tfl_fire_enhanced_warning(crate::args::Fire::Enhanced)
        .expect("expected warning for --fire enhanced in TFL");
    assert!(msg.contains("--fire enhanced"));
}

fn flat_tfl_cells(cols: u32, rows: u32) -> Vec<mandrake_tag::tfl::TflCell> {
    vec![
        mandrake_tag::tfl::TflCell {
            physical_height: 0,
            word_2: 0,
            flags: 0,
            byte_5: 0,
            first_object_index: -1,
        };
        (cols * rows) as usize
    ]
}

#[test]
fn tfl_view_region_cache_hits_and_invalidates_on_camera_size_and_ground() {
    let cells = (64, 64);
    let ground = flat_tfl_cells(cells.0, cells.1);
    let mut camera = Camera {
        target: [0.0, 0.0, 0.0],
        distance: 16.0,
        pitch: 0.6,
        ..Default::default()
    };

    let mut cache = TflViewRegionCache::default();
    let v1 = cache
        .resolve(&camera, (1024, 768), (0, 0), cells, 0, &ground)
        .version;
    assert_eq!(cache.builds, 1);

    let v2 = cache
        .resolve(&camera, (1024, 768), (0, 0), cells, 0, &ground)
        .version;
    assert_eq!(v1, v2);
    assert_eq!(cache.builds, 1);
    assert!(cache.get(&camera, (1024, 768), (0, 0), cells, 0).is_some());

    let v_other_size = cache
        .resolve(&camera, (1280, 720), (0, 0), cells, 0, &ground)
        .version;
    assert_ne!(v_other_size, v1);
    assert_eq!(cache.builds, 2);

    let v_back = cache
        .resolve(&camera, (1024, 768), (0, 0), cells, 0, &ground)
        .version;
    assert_eq!(v_back, v1);
    assert_eq!(cache.builds, 2);

    let v_ground = cache
        .resolve(&camera, (1024, 768), (0, 0), cells, 1, &ground)
        .version;
    assert_ne!(v_ground, v1);
    assert_eq!(cache.builds, 3);

    camera.yaw += 0.25;
    let v_yaw = cache
        .resolve(&camera, (1024, 768), (0, 0), cells, 1, &ground)
        .version;
    assert_ne!(v_yaw, v_ground);
    assert_eq!(cache.builds, 4);
}

#[test]
fn tfl_view_culling_respects_bounds_reflections_and_velocity_aligned() {
    let cells = (128, 128);
    let ground = flat_tfl_cells(cells.0, cells.1);
    let camera = Camera {
        target: [0.0, 0.0, 0.0],
        distance: 14.0,
        pitch: 0.55,
        yaw: 0.0,
        ..Default::default()
    };
    let (view, region) = tfl_region_parts(&camera, (1024, 768), (0, 0), cells, &ground);
    let frustum = TflViewFrustum::from_region_view(&view);

    let make_obj = |world: [i32; 3]| {
        crate::tfl_objects::drawn_object(
            0,
            world,
            cells,
            (0, 0, 0),
            (mandrake_common::FourCC(*b"test"), 0),
            (0, false, 0x100),
            None,
        )
    };
    let bounds = Some(crate::tfl_objects::SequenceCullBounds {
        velocity_aligned: false,
        max_radius_world: 256.0,
    });

    let center = make_obj([64 * 1024, 64 * 1024, 0]);
    assert!(object_in_view(
        &region, &frustum, &center, false, bounds, 0.0
    ));

    let far_offscreen = make_obj([2 * 1024, 2 * 1024, 0]);
    assert!(!object_in_view(
        &region,
        &frustum,
        &far_offscreen,
        false,
        bounds,
        0.0
    ));

    let vel_bounds = Some(crate::tfl_objects::SequenceCullBounds {
        velocity_aligned: true,
        max_radius_world: 256.0,
    });
    assert!(object_in_view(
        &region,
        &frustum,
        &far_offscreen,
        false,
        vel_bounds,
        0.0
    ));

    let huge_bounds = Some(crate::tfl_objects::SequenceCullBounds {
        velocity_aligned: false,
        max_radius_world: 200_000.0,
    });
    assert!(object_in_view(
        &region,
        &frustum,
        &far_offscreen,
        false,
        huge_bounds,
        0.0
    ));
}

#[test]
fn tfl_shadow_cache_reuses_slots_shares_shapes_and_invalidates_on_detail() {
    let mut cache = TflShadowCache::default();
    cache.begin_detail(true);

    let shape = TflShadowShapeKey {
        collection: mandrake_common::FourCC(*b"mufs"),
        sequence: 1,
        frame: 0,
        view: 0,
        facing: 0,
        scale: 0x100,
        flags: 0,
    };
    let key_a = TflShadowKey {
        shape,
        world: [10_000, 10_000, 0],
        above_ground: 0,
        in_water_top: None,
        transfer: (0, 0, 0),
    };
    let key_b = TflShadowKey {
        world: [20_000, 30_000, 0],
        ..key_a
    };
    let sprite = || {
        Some(crate::unit_anim::ShadowSprite {
            width: 2,
            height: 2,
            offset_x: 0,
            offset_y: 0,
            flags: 0,
            pixels: vec![0x80; 4].into(),
        })
    };

    let (s1, changed1) = cache.resolve_static(0, key_a, sprite);
    assert!(s1.is_some());
    assert!(changed1);
    assert_eq!(cache.shape_computes, 1);

    let (s1_again, changed1_again) = cache.resolve_static(0, key_a, || panic!("should hit"));
    assert_eq!(s1_again, s1);
    assert!(!changed1_again);
    assert_eq!(cache.shape_computes, 1);

    let (s2, changed2) = cache.resolve_static(1, key_b, || panic!("should share shape"));
    assert!(s2.is_some());
    assert!(changed2);
    assert_eq!(cache.shape_computes, 1);

    let (d1, d_changed1) = cache.resolve_dynamic(0, key_a, || panic!("should share shape"));
    assert!(d1.is_some());
    assert!(d_changed1);
    let (d2, d_changed2) = cache.resolve_dynamic(0, key_b, || panic!("should share shape"));
    assert!(d2.is_some());
    assert!(d_changed2);
    assert_eq!(cache.shape_computes, 1);

    cache.begin_detail(false);
    let (s3, changed3) = cache.resolve_static(0, key_a, sprite);
    assert!(s3.is_some());
    assert!(changed3);
    assert_eq!(cache.shape_computes, 2);
}

#[test]
fn tfl_scene_caches_invalidate_for_jump_clears_all_versioned_state() {
    for rewound in [false, true] {
        let mut caches = TflSceneCaches::default();
        caches.seed_for_jump_test();
        let prev_glow_version = caches.glow_version;
        let prev_ground_version = caches.ground_version;
        caches.invalidate_for_jump(rewound);
        caches.assert_cleared_after_jump(prev_glow_version, prev_ground_version);
    }
}

#[test]
fn tfl_view_outline_cache_reuses_until_camera_or_ground_changes() {
    let cells = (64, 64);
    let ground = flat_tfl_cells(cells.0, cells.1);
    let mut camera = Camera {
        target: [0.0, 0.0, 0.0],
        distance: 16.0,
        pitch: 0.6,
        ..Default::default()
    };
    let mut cache = TflViewRegionCache::default();
    let expected = crate::tfl_minimap::view_outline(&camera, (1024, 768), cells, &ground);
    let o1 = cache
        .resolve_outline(&camera, (1024, 768), (0, 0), cells, 0, &ground)
        .clone();
    assert_eq!(o1, expected);
    assert_eq!(cache.builds, 1);

    let o2 = cache
        .resolve_outline(&camera, (1024, 768), (0, 0), cells, 0, &ground)
        .clone();
    assert_eq!(o2, expected);
    assert_eq!(cache.builds, 1);

    camera.yaw += 0.35;
    let expected_moved = crate::tfl_minimap::view_outline(&camera, (1024, 768), cells, &ground);
    let o3 = cache
        .resolve_outline(&camera, (1024, 768), (0, 0), cells, 0, &ground)
        .clone();
    assert_eq!(o3, expected_moved);
    assert_eq!(cache.builds, 2);
}

#[test]
fn tfl_deferred_tiles_matches_flipped_x_and_flushes_on_pan() {
    let (cell_w, cell_h) = (128u32, 128u32);
    let (tex_w, tex_h) = (1024u32, 1024u32);
    let mut cells = flat_tfl_cells(cell_w, cell_h);
    for r in 0..cell_h {
        for c in 0..cell_w {
            let idx = (r * cell_w + c) as usize;
            if c < 24 {
                cells[idx].physical_height = 2048;
            } else if c > 96 {
                cells[idx].physical_height = -1024;
                cells[idx].flags = crate::tfl_landscape::CELL_WATER;
            }
        }
    }
    let mut tiles = tfl_deferred_tiles(&cells, (cell_w, cell_h), tex_w, tex_h);
    let half_w = cell_w as f32 * TFL_CELL_SIZE * 0.5;
    let half_d = cell_h as f32 * TFL_CELL_SIZE * 0.5;

    for (tx, ty) in [(0u32, 0u32), (15, 0), (0, 15), (15, 15), (4, 9)] {
        let aabb = tiles.aabb_of(tx, ty);
        assert!(aabb[0] < aabb[1] && aabb[2] < aabb[3] && aabb[4] < aabb[5]);
        let px0 = tx * 64;
        let px1 = (px0 + 64).min(tex_w);
        let py0 = ty * 64;
        let py1 = (py0 + 64).min(tex_h);
        for (px, py) in [(px0, py0), (px1, py0), (px0, py1), (px1, py1)] {
            let col = px as f32 * (cell_w as f32 / tex_w as f32);
            let row = py as f32 * (cell_h as f32 / tex_h as f32);
            let rx = half_w - col * TFL_CELL_SIZE;
            let rz = row * TFL_CELL_SIZE - half_d;
            assert!(rx >= aabb[0] && rx <= aabb[1]);
            assert!(rz >= aabb[4] && rz <= aabb[5]);
        }
    }

    let low_px = mandrake_view::landscape::PixelRect {
        x: 64,
        y: 512,
        width: 16,
        height: 16,
    };
    let high_px = mandrake_view::landscape::PixelRect {
        x: 928,
        y: 512,
        width: 16,
        height: 16,
    };
    let size = (1280, 720);
    let mut camera = Camera::new([112.0, 4.0, 0.0], 20.0, 0.0, 0.7);
    let mut dirty = vec![low_px, high_px];
    tiles.filter_dirty(&mut dirty, &camera, size);
    assert_eq!(dirty, vec![low_px]);
    assert!(tiles.has_deferred());

    camera.target = [-104.0, 0.0, 0.0];
    let mut flushed = Vec::new();
    tiles.filter_dirty(&mut flushed, &camera, size);
    assert_eq!(flushed, vec![high_px]);
    assert!(!tiles.has_deferred());

    tiles.expand_cell_y(8, 64, cell_w, cell_h, 20.0);
    assert!(tiles.aabb_of(1, 8)[3] >= 24.0);
}

#[test]
fn tfl_ground_static_dynamic_and_stain_upload_matches_whole_reference() {
    let (tex_w, tex_h) = (512u32, 512u32);
    let (cell_w, cell_h) = (64u32, 64u32);
    let mut palette16 = [[0u16; 3]; 256];
    for (i, c) in palette16.iter_mut().enumerate() {
        let v = (i as u16) << 8;
        *c = [v, v.wrapping_mul(3), v.wrapping_mul(5)];
    }
    let mut color_index = vec![0u8; (tex_w * tex_h) as usize];
    let mut shadow_map = vec![0u8; (tex_w * tex_h) as usize];
    for y in 0..tex_h {
        for x in 0..tex_w {
            let i = (y * tex_w + x) as usize;
            color_index[i] = ((x + y) % 64) as u8;
            shadow_map[i] = 128 + ((x ^ y) % 96) as u8;
        }
    }
    let blood_remap: Box<[u8; 256]> =
        Box::new(std::array::from_fn(|i| (i as u8).wrapping_add(17) % 64));
    let tex = mandrake_tag::collection::TerrainTexture {
        width: tex_w,
        height: tex_h,
        color_index,
        shadow_map,
        palette16,
        color_count: 64,
        blood_remap: Some(blood_remap),
    };

    let mut texels = tfl_landscape_texels(&tex);
    texels.prepare_stains();
    let mut framebuffer = texels.rgba_tracking(&[]);

    let make_shadow = |wx: i32, wy: i32, val: u8, mode_lighten: bool| {
        let sprite = crate::unit_anim::ShadowSprite {
            width: 8,
            height: 8,
            offset_x: 4,
            offset_y: 4,
            flags: u32::from(mode_lighten),
            pixels: vec![val; 64].into(),
        };
        ObjectShadow::at((wx, wy), 0x8000, &sprite)
    };

    let static_shadows = vec![
        make_shadow(32 * 64, 256 * 64, 160, false),
        make_shadow(460 * 64, 256 * 64, 140, false),
    ];
    let mut dynamic_shadows = vec![
        make_shadow(34 * 64, 256 * 64, 120, false),
        make_shadow(36 * 64, 258 * 64, 90, true),
    ];

    let mut static_grid = crate::myth2_rig::StaticShadowGridCache::default();
    let mut diff_scratch = mandrake_view::landscape::OverlayDiffScratch::default();
    let mut upload = crate::myth2_rig::LandscapeUpload::default();
    let cells = flat_tfl_cells(cell_w, cell_h);
    let mut deferred = tfl_deferred_tiles(&cells, (cell_w, cell_h), tex_w, tex_h);

    let mut dirty = Vec::new();
    let new_s: Vec<ShadeOverlay<'_>> = static_shadows.iter().map(ObjectShadow::overlay).collect();
    let new_d: Vec<ShadeOverlay<'_>> = dynamic_shadows.iter().map(ObjectShadow::overlay).collect();
    mandrake_view::landscape::changed_overlay_rects_into(
        &[],
        &new_s,
        tex_w,
        tex_h,
        &mut diff_scratch,
        &mut dirty,
    );
    mandrake_view::landscape::changed_overlay_rects_into(
        &[],
        &new_d,
        tex_w,
        tex_h,
        &mut diff_scratch,
        &mut dirty,
    );
    static_grid.ensure(
        &static_shadows,
        tex_w,
        tex_h,
        crate::scenery_billboards::DEFAULT_BAKED_SHADOW_SCALE_256,
        true,
    );
    upload.clear();
    texels.rebuild_regions_with_static(
        &mut dirty,
        &static_grid.grid,
        |i| static_shadows[i].overlay(),
        &new_d,
        |rect, write_rgba| upload.add_with(rect, |dst, padded| write_rgba(dst, padded)),
    );
    upload.apply_to_rgba(&mut framebuffer, tex_w);

    let old_dynamic = dynamic_shadows.clone();
    dynamic_shadows[0] = make_shadow(38 * 64, 254 * 64, 120, false);
    dirty.clear();
    let old_d: Vec<ShadeOverlay<'_>> = old_dynamic.iter().map(ObjectShadow::overlay).collect();
    let cur_d: Vec<ShadeOverlay<'_>> = dynamic_shadows.iter().map(ObjectShadow::overlay).collect();
    mandrake_view::landscape::changed_overlay_rects_into(
        &old_d,
        &cur_d,
        tex_w,
        tex_h,
        &mut diff_scratch,
        &mut dirty,
    );
    let mut rng = 0x1234u16;
    let mut next_rng = || {
        rng = rng.wrapping_mul(25173).wrapping_add(13849);
        rng
    };
    if let Some(r) = texels.bloody_mesh((464 * 64, 256 * 64), &|_, _| false, &mut next_rng) {
        dirty.push(r);
    }
    if let Some(r) = texels.footstep_above((33 * 64, 256 * 64), TFL_FOOTPRINT_SHADE, &mut next_rng)
    {
        dirty.push(r);
    }
    let stain = mandrake_view::landscape::StainBitmap {
        width: 4,
        height: 4,
        key_x: 2,
        key_y: 2,
        color: vec![5; 16],
        mask: vec![128; 16],
    };
    let remap: [u8; 256] = std::array::from_fn(|i| (i % 64) as u8);
    if let Some(r) = texels.apply_stain_remapped(
        &stain,
        &remap,
        (462 * 64, 258 * 64),
        (false, true),
        &|_, _| false,
    ) {
        dirty.push(r);
    }

    let mut camera = Camera::new([56.0, 0.0, 0.0], 14.0, 0.0, 0.8);
    deferred.filter_dirty(&mut dirty, &camera, (1280, 720));
    assert!(deferred.has_deferred());
    upload.clear();
    texels.rebuild_regions_with_static(
        &mut dirty,
        &static_grid.grid,
        |i| static_shadows[i].overlay(),
        &cur_d,
        |rect, write_rgba| upload.add_with(rect, |dst, padded| write_rgba(dst, padded)),
    );
    upload.apply_to_rgba(&mut framebuffer, tex_w);

    camera.target = [-52.0, 0.0, 0.0];
    dirty.clear();
    deferred.filter_dirty(&mut dirty, &camera, (1280, 720));
    assert!(!deferred.has_deferred());
    upload.clear();
    texels.rebuild_regions_with_static(
        &mut dirty,
        &static_grid.grid,
        |i| static_shadows[i].overlay(),
        &cur_d,
        |rect, write_rgba| upload.add_with(rect, |dst, padded| write_rgba(dst, padded)),
    );
    upload.apply_to_rgba(&mut framebuffer, tex_w);

    let all_overlays: Vec<ShadeOverlay<'_>> = static_shadows
        .iter()
        .chain(&dynamic_shadows)
        .map(ObjectShadow::overlay)
        .collect();
    let reference = texels.rgba(&all_overlays);
    assert_eq!(framebuffer, reference);
}

#[test]
fn tfl_ground_height_interpolates_bilinearly() {
    let cell = |h: i16| mandrake_tag::tfl::TflCell {
        physical_height: h,
        word_2: 0,
        flags: 0,
        byte_5: 0,
        first_object_index: 0,
    };
    let cells = [cell(0), cell(512), cell(1024), cell(1536)];
    let half_w = 2.0 * TFL_CELL_SIZE * 0.5;
    let half_d = 2.0 * TFL_CELL_SIZE * 0.5;
    assert!((tfl_ground_height_at((2, 2), &cells, half_w, -half_d) - 0.0).abs() < 1e-5);
    assert!(
        (tfl_ground_height_at((2, 2), &cells, half_w - TFL_CELL_SIZE, -half_d) - 1.0).abs() < 1e-5
    );
    assert!(
        (tfl_ground_height_at(
            (2, 2),
            &cells,
            half_w - TFL_CELL_SIZE * 0.5,
            TFL_CELL_SIZE * 0.5 - half_d
        ) - 1.5)
            .abs()
            < 1e-5
    );
}

#[test]
fn tfl_look_point_shadows_toggle_policy() {
    assert!(!TflLook::tfl_1_5().point_shadows);

    let args_default = Args::parse_from(["mandrake"]);
    let args_on = Args::parse_from(["mandrake", "--lighting", "on"]);
    let args_off = Args::parse_from(["mandrake", "--lighting", "off"]);

    let view_default = ViewSettings::of(&args_default);
    let view_on = ViewSettings::of(&args_on);
    let view_off = ViewSettings::of(&args_off);

    assert!(tfl_point_shadows_enabled(
        &args_default,
        view_default.extras,
        false
    ));
    assert!(tfl_point_shadows_enabled(&args_on, view_on.extras, false));
    assert!(!tfl_point_shadows_enabled(
        &args_off,
        view_off.extras,
        false
    ));

    assert!(!tfl_point_shadows_enabled(
        &args_default,
        view_default.extras,
        true
    ));
    assert!(tfl_point_shadows_enabled(&args_on, view_on.extras, true));
    assert!(!tfl_point_shadows_enabled(&args_off, view_off.extras, true));
}

#[test]
fn tfl_daytime_bounce_upload_sets_light_params_y_and_preserves_off_zero_lights() {
    let camera = Camera::default();
    let blue_bolt = mandrake_render::PointLight {
        pos: [10.0, 2.0, 10.0, 14.0],
        color: [0.52, 0.82, 1.0, 1.1],
    };

    let off = TflLook::tfl_1_5();
    assert!(!off.daytime_bounce_enabled());
    let u_off =
        crate::render_passes::world_uniforms(&camera, (1024, 768), &off.world_look(&[blue_bolt]));
    assert_eq!(u_off.ambient_tint[3], 0.0);
    assert_eq!(u_off.light_params, [0, 0, 0, 0]);

    let mut day_on = TflLook::tfl_1_5();
    day_on.view.extras.lighting = true;
    assert!(day_on.daytime_bounce_enabled());
    let u_day_empty =
        crate::render_passes::world_uniforms(&camera, (1024, 768), &day_on.world_look(&[]));
    assert_eq!(u_day_empty.ambient_tint[3], 0.0);
    assert_eq!(u_day_empty.light_params, [0, 0, 0, 0]);

    let u_day_bolt = crate::render_passes::world_uniforms(
        &camera,
        (1024, 768),
        &day_on.world_look(&[blue_bolt]),
    );
    assert_eq!(u_day_bolt.ambient_tint[3], 0.0);
    assert_eq!(u_day_bolt.light_params, [1, 1, 0, 0]);
    assert_eq!(u_day_bolt.lights[0], blue_bolt);

    let mut day_fire_only = TflLook::tfl_1_5();
    day_fire_only.view.fire = crate::args::Fire::Enhanced;
    assert!(day_fire_only.daytime_bounce_enabled());
    let u_day_fire = crate::render_passes::world_uniforms(
        &camera,
        (1024, 768),
        &day_fire_only.world_look(&[blue_bolt]),
    );
    assert_eq!(u_day_fire.ambient_tint[3], 0.0);
    assert_eq!(u_day_fire.light_params, [1, 1, 0, 0]);

    let mut night = TflLook::tfl_1_5();
    night.view.extras.lighting = true;
    night.lighting = Some(crate::lighting::MapLighting {
        enabled: true,
        ambient_tint: [0.46, 0.55, 0.72],
        base_ambient_tint: [0.46, 0.55, 0.72],
        ..Default::default()
    });
    assert!(!night.daytime_bounce_enabled());
    let u_night =
        crate::render_passes::world_uniforms(&camera, (1024, 768), &night.world_look(&[blue_bolt]));
    assert_eq!(u_night.ambient_tint[3], 1.0);
    assert_eq!(u_night.light_params, [1, 0, 0, 0]);
}

#[test]
fn tfl_ambient_pulse_blends_daytime_deepens_night_and_ignores_lighting_off() {
    let camera = Camera::default();
    let blast_light = mandrake_render::PointLight {
        pos: [10.0, 1.0, 10.0, 15.0],
        color: [0.48, 0.82, 1.0, 3.8],
    };
    let avma = [(0usize, 7i16, Some(mandrake_common::FourCC(*b"avma")), 0u16)];

    let mut day_look = TflLook::tfl_1_5();
    day_look.view.extras.lighting = true;
    day_look.ambient_pulse.update_from_projectiles(
        avma.into_iter(),
        10,
        65536,
        &day_look.projectile_lighting,
    );
    assert!(day_look.active_ambient_pulse().is_none());

    day_look.ambient_pulse.update_from_projectiles(
        std::iter::empty(),
        11,
        65536,
        &day_look.projectile_lighting,
    );
    day_look.ambient_pulse.update_from_projectiles(
        std::iter::empty(),
        15,
        65536,
        &day_look.projectile_lighting,
    );
    let pulse = day_look
        .active_ambient_pulse()
        .expect("TFL avma detonation must trigger ambient pulse");
    assert!(pulse.darkness > 0.5);

    let u_day_pulse = crate::render_passes::world_uniforms(
        &camera,
        (1024, 768),
        &day_look.world_look(&[blast_light]),
    );
    assert!(u_day_pulse.ambient_tint[3] > 0.5 && u_day_pulse.ambient_tint[3] < 1.0);
    assert_eq!(u_day_pulse.light_params, [1, 1, 0, 0]);

    let mut off_look = TflLook::tfl_1_5();
    off_look.ambient_pulse = day_look.ambient_pulse.clone();
    let u_off = crate::render_passes::world_uniforms(
        &camera,
        (1024, 768),
        &off_look.world_look(&[blast_light]),
    );
    assert_eq!(u_off.ambient_tint[3], 0.0);
    assert_eq!(u_off.light_params, [0, 0, 0, 0]);

    let mut night_look = TflLook::tfl_1_5();
    night_look.view.extras.lighting = true;
    let base_night = [0.46, 0.55, 0.72];
    night_look.lighting = Some(crate::lighting::MapLighting {
        enabled: true,
        ambient_tint: base_night,
        base_ambient_tint: base_night,
        ..Default::default()
    });
    night_look.ambient_pulse = day_look.ambient_pulse.clone();
    let u_night = crate::render_passes::world_uniforms(
        &camera,
        (1024, 768),
        &night_look.world_look(&[blast_light]),
    );
    assert_eq!(u_night.ambient_tint[3], 1.0);
    for c in 0..3 {
        assert!(u_night.ambient_tint[c] <= base_night[c]);
    }

    day_look.ambient_pulse.update_from_projectiles(
        std::iter::empty(),
        5,
        65536,
        &day_look.projectile_lighting,
    );
    assert!(
        day_look.active_ambient_pulse().is_none(),
        "rewind must reset TFL ambient pulse"
    );
}

#[test]
fn tfl_ambient_pulse_ignores_forward_seek_disappearance_and_clears_on_jump() {
    let avma = [(0usize, 7i16, Some(mandrake_common::FourCC(*b"avma")), 0u16)];
    let mut look = TflLook::tfl_1_5();
    look.view.extras.lighting = true;

    look.ambient_pulse.update_from_projectiles(
        avma.into_iter(),
        10,
        65536,
        &look.projectile_lighting,
    );
    assert!(look.active_ambient_pulse().is_none());

    look.ambient_pulse.update_from_projectiles(
        std::iter::empty(),
        35,
        65536,
        &look.projectile_lighting,
    );
    assert!(
        look.active_ambient_pulse().is_none(),
        "non-contiguous forward seek must not spawn a phantom ambient pulse"
    );

    look.ambient_pulse.update_from_projectiles(
        avma.into_iter(),
        40,
        65536,
        &look.projectile_lighting,
    );
    look.ambient_pulse.update_from_projectiles(
        std::iter::empty(),
        41,
        65536,
        &look.projectile_lighting,
    );
    look.ambient_pulse.update_from_projectiles(
        std::iter::empty(),
        45,
        65536,
        &look.projectile_lighting,
    );
    assert!(look.active_ambient_pulse().is_some());

    look.ambient_pulse.clear();
    assert!(look.active_ambient_pulse().is_none());
}

#[test]
fn tfl_static_caster_grid_queries_only_eligible_casters_in_xz_rect() {
    use super::cache::{StaticTickObject, TflStaticCasterGrid};
    use crate::object_sprites::DrawnObject;
    use crate::tfl_objects::world_render_position;
    use crate::world_assembly::ObjectRule;

    let cells = (64, 64);
    let make = |id: i32, cell_col: i32, cell_row: i32, rule: ObjectRule| {
        let world = [cell_col * 1024 + 512, cell_row * 1024 + 512, 0];
        let drawn = DrawnObject {
            kind: crate::object_sprites::ObjectKind::Dormant,
            object: id,
            world,
            position: world_render_position(world, cells),
            velocity: [0; 3],
            facing: 0,
            collection: mandrake_common::FourCC(*b"test"),
            sequence: 0,
            frame: 0,
            view: 0,
            scale: 256,
            flags: 0,
            hidden: false,
            mirror_x: false,
            mirror_y: false,
            permutation: 0,
            player: -1,
            shading_slot: 0,
            core: None,
            colour_row: None,
            transfer: (0, 0, 0),
            monster: None,
        };
        StaticTickObject {
            drawn,
            rule,
            still: true,
        }
    };

    let own_rule = ObjectRule::PLAIN;
    let half_rule = ObjectRule {
        half: true,
        ..ObjectRule::PLAIN
    };
    let no_own_rule = ObjectRule {
        own: false,
        ..ObjectRule::PLAIN
    };

    let objects = vec![
        make(1, 20, 20, own_rule),
        make(2, 21, 20, half_rule),
        make(3, 20, 21, no_own_rule),
        make(4, 55, 55, own_rule),
    ];

    let grid = TflStaticCasterGrid::build(&objects, cells);
    let p = objects[0].drawn.position;
    let mut out = Vec::new();
    grid.collect_xz_indices(
        cells,
        [p[0] - 4.0, p[2] - 4.0],
        [p[0] + 4.0, p[2] + 4.0],
        &mut out,
    );
    assert_eq!(out, vec![0]);
}

#[test]
fn tfl_poll_reloads_aligns_water_sun_unless_explicit() {
    let root = std::env::temp_dir().join(format!(
        "m2-tfl-sun-water-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let conf_path = root.join("mandrake.toml");
    std::fs::write(
        &conf_path,
        "[lighting.tfl.map.00tm]\ndarkness = 0.0\nsun_elevation = 20.0\nsun_azimuth = -120.0\nsun_intensity = 0.5\nsun_shadow_strength = 0.4\n",
    )
    .unwrap();
    let args = crate::args::Args::parse_from([
        "mandrake",
        "--conf",
        conf_path.to_str().unwrap(),
        "--lighting",
        "on",
    ]);

    let mut look = TflLook::tfl_1_5();
    look.lighting = Some(crate::lighting::MapLighting::default());
    look.lighting_reload = crate::lighting::LightingReload::for_tfl_with_active_plugins(
        &args,
        "00tm",
        root.clone(),
        Vec::new(),
    );
    look.water = Some(mandrake_view::water::WaterSettings::default());
    look.water_explicit_light = false;

    std::fs::write(
        &conf_path,
        "[lighting.tfl.map.00tm]\ndarkness = 0.0\nsun_elevation = 35.0\nsun_azimuth = -45.0\nsun_intensity = 0.6\nsun_shadow_strength = 0.5\n",
    )
    .unwrap();
    let mut last_res = Default::default();
    for _ in 0..3 {
        std::thread::sleep(crate::config_watch::INTERVAL);
        let res = look.poll_reloads();
        if res.any_changed {
            last_res = res;
        }
    }
    let expected = mandrake_view::water::light_from_angles(35.0, -45.0);
    assert!(last_res.any_changed);
    assert_eq!(last_res.water_light_changed, Some(Some(expected)));
    assert_eq!(look.water.unwrap().light_direction, Some(expected));

    let explicit_dir = [0.0, 1.0, 0.0];
    look.water = Some(mandrake_view::water::WaterSettings {
        light_direction: Some(explicit_dir),
        ..Default::default()
    });
    look.water_explicit_light = true;
    std::fs::write(
        &conf_path,
        "[lighting.tfl.map.00tm]\ndarkness = 0.0\nsun_elevation = 50.0\nsun_azimuth = 10.0\nsun_intensity = 0.6\nsun_shadow_strength = 0.5\n",
    )
    .unwrap();
    let mut explicit_res = Default::default();
    for _ in 0..3 {
        std::thread::sleep(crate::config_watch::INTERVAL);
        let res = look.poll_reloads();
        if res.any_changed {
            explicit_res = res;
        }
    }
    assert!(explicit_res.any_changed);
    assert_eq!(explicit_res.water_light_changed, None);
    assert_eq!(look.water.unwrap().light_direction, Some(explicit_dir));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn tfl_headless_look_disables_async_streaming_and_spawns_zero_workers() {
    let archive = mandrake_tag::TagArchive::from_tfl_tags("test", Vec::new());
    let tfl_mesh = mandrake_tag::tfl::TflMesh {
        landscape_tag: mandrake_common::FourCC(*b"00tm"),
        media_tag: None,
        submesh_w: 4,
        submesh_h: 4,
        cell_width: 64,
        cell_height: 64,
        cells: Vec::new(),
        palettes: Vec::new(),
        markers: Vec::new(),
        ambient_sound_tag: None,
        map_action_count: 0,
        string_list_tag: None,
        postgame_tag: None,
        pregame_tag: None,
        overhead_tag: None,
        next_mesh_tag: None,
    };
    let mesh = mandrake_tag::MeshTag {
        mesh_id: mandrake_common::FourCC(*b"00tm"),
        landscape_tag: mandrake_common::FourCC(*b"00tm"),
        media_tag: mandrake_common::FourCC(*b"00tm"),
        submesh_w: 4,
        submesh_h: 4,
        cell_width: 64,
        cell_height: 64,
        total_cells: 0,
        mesh_offset: 0,
        mesh_size: 0,
        cells: Vec::new(),
        palette_count: 0,
        palette_offset: 0,
        marker_count: 0,
        marker_offset: 0,
        palettes: Vec::new(),
        markers: Vec::new(),
        string_list_tag: None,
        overhead_tag: None,
        pregame_story_tag: None,
        postgame_tag: None,
        next_mesh_id: None,
        landscape_shading: Default::default(),
        reverb: None,
    };
    let mut map = crate::tfl_map::TflMap {
        tfl_mesh,
        mesh,
        mesh_name: "test".to_owned(),
        texture: None,
        water_color_texture: None,
        landscape_blend_table: None,
        archive,
        film: None,
        film_bytes: None,
        active_plugin: None,
    };

    let args =
        crate::args::Args::parse_from(["mandrake", "--game", "tfl", "--async-streaming", "on"]);
    let view = crate::app::view_settings::ViewSettings::of(&args);
    assert!(view.async_streaming);

    let headless_look = TflLook::new(&args, &mut map, &view, true);
    assert!(!headless_look.view.async_streaming);

    let streamer = crate::asset_stream::AssetStreamer::new(
        headless_look.view.async_streaming,
        headless_look.view.stream_budget_mb,
    );
    assert!(!streamer.is_enabled());
    assert_eq!(streamer.spawned_worker_count(), 0);
}

#[test]
fn tfl_baked_shadow_attenuation_scales_darken_and_preserves_lighten_across_live_toggles() {
    let (tex_w, tex_h) = (128u32, 128u32);
    let mut palette16 = [[0u16; 3]; 256];
    for (i, c) in palette16.iter_mut().take(64).enumerate() {
        let v = (i as u16 + 1) * 900;
        *c = [v, v, v];
    }
    let tex = mandrake_tag::collection::TerrainTexture {
        width: tex_w,
        height: tex_h,
        color_count: 64,
        palette16,
        color_index: vec![24u8; (tex_w * tex_h) as usize],
        shadow_map: vec![160u8; (tex_w * tex_h) as usize],
        blood_remap: None,
    };
    let mut texels = super::tfl_landscape_texels(&tex);
    texels.prepare_stains();
    let mut framebuffer = texels.rgba_tracking(&[]);

    let make_shadow = |wx: i32, wy: i32, val: u8, lighten: bool| {
        let sprite = crate::unit_anim::ShadowSprite {
            width: 8,
            height: 8,
            offset_x: 0,
            offset_y: 0,
            flags: u32::from(lighten),
            pixels: vec![val; 64].into(),
        };
        ObjectShadow::at((wx, wy), 0x8000, &sprite)
    };
    let static_shadows = [
        make_shadow(24 * 64, 24 * 64, 180, false),
        make_shadow(64 * 64, 24 * 64, 150, true),
    ];
    let dynamic_shadows = [make_shadow(24 * 64, 64 * 64, 160, false)];

    let mut static_grid = crate::myth2_rig::StaticShadowGridCache::default();
    let mut diff_scratch = mandrake_view::landscape::OverlayDiffScratch::default();
    let mut upload = crate::myth2_rig::LandscapeUpload::default();

    let mut apply_scale = |prev_scale: Option<u16>, next_scale: u16| -> Vec<u8> {
        let mut dirty = Vec::new();
        let old_s: Vec<ShadeOverlay<'_>> = match prev_scale {
            Some(ps) => static_shadows
                .iter()
                .map(|s| s.overlay_scaled(ps))
                .collect(),
            None => Vec::new(),
        };
        let new_s: Vec<ShadeOverlay<'_>> = static_shadows
            .iter()
            .map(|s| s.overlay_scaled(next_scale))
            .collect();
        mandrake_view::landscape::changed_overlay_rects_into(
            &old_s,
            &new_s,
            tex_w,
            tex_h,
            &mut diff_scratch,
            &mut dirty,
        );
        let old_d: Vec<ShadeOverlay<'_>> = match prev_scale {
            Some(ps) => dynamic_shadows
                .iter()
                .map(|s| s.overlay_scaled(ps))
                .collect(),
            None => Vec::new(),
        };
        let new_d: Vec<ShadeOverlay<'_>> = dynamic_shadows
            .iter()
            .map(|s| s.overlay_scaled(next_scale))
            .collect();
        mandrake_view::landscape::changed_overlay_rects_into(
            &old_d,
            &new_d,
            tex_w,
            tex_h,
            &mut diff_scratch,
            &mut dirty,
        );
        static_grid.ensure(&static_shadows, tex_w, tex_h, next_scale, false);
        upload.clear();
        texels.rebuild_regions_with_static(
            &mut dirty,
            &static_grid.grid,
            |i| static_shadows[i].overlay_scaled(next_scale),
            &new_d,
            |rect, write_rgba| upload.add_with(rect, |dst, padded| write_rgba(dst, padded)),
        );
        upload.apply_to_rgba(&mut framebuffer, tex_w);

        let all: Vec<ShadeOverlay<'_>> = new_s.into_iter().chain(new_d).collect();
        assert_eq!(framebuffer, texels.rgba(&all));
        framebuffer.clone()
    };

    let full_scale = crate::scenery_billboards::DEFAULT_BAKED_SHADOW_SCALE_256;
    let sun_scale = crate::scenery_billboards::baked_shadow_scale_for_sun(Some(0.32));
    assert_eq!(sun_scale, 41);
    assert!(sun_scale < full_scale);

    let full_fb = apply_scale(None, full_scale);
    let sun_fb = apply_scale(Some(full_scale), sun_scale);

    let px_luma = |rgba: &[u8], x: u32, y: u32| -> u32 {
        let i = ((y * tex_w + x) * 4) as usize;
        u32::from(rgba[i]) + u32::from(rgba[i + 1]) + u32::from(rgba[i + 2])
    };
    assert!(
        px_luma(&sun_fb, 24, 24) > px_luma(&full_fb, 24, 24),
        "static Darken drop-shadow must be lighter when sun shadows are active"
    );
    assert!(
        px_luma(&sun_fb, 24, 64) > px_luma(&full_fb, 24, 64),
        "dynamic Darken drop-shadow must be lighter when sun shadows are active"
    );
    assert_eq!(
        px_luma(&sun_fb, 64, 24),
        px_luma(&full_fb, 64, 24),
        "Lighten glow overlay must stay unattenuated"
    );

    let restored_fb = apply_scale(Some(sun_scale), full_scale);
    assert_eq!(restored_fb, full_fb);
}
