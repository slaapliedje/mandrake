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
        &[],
        &crate::args::EnhancementPackSelection::None,
    );
    assert!(none.is_empty());

    let explicit = resolve_tfl_enhancement_packs(
        &tfl_root,
        &archive,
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
        &[],
        &crate::args::EnhancementPackSelection::Explicit(vec!["No Such Pack".to_owned()]),
    );
    assert!(missing.is_empty());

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
    static_grid.ensure(&static_shadows, tex_w, tex_h, true);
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
