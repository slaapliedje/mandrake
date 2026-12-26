//! Object-sprite tests that need a GPU atlas (the module is in mandrake-sprites).

use crate::media;
use crate::object_sprites::*;
use crate::sprite_manager::ClientSpriteManager;
use crate::unit_anim::{FrameVisual, SequenceVisual, UnitSpriteVisual, ViewSprite};
use mandrake_common::FourCC;
use mandrake_render::{
    BillboardRenderer, RenderPipelineConfig, create_atlas_from_images_with_offsets,
};
use mandrake_tag::{CollectionSequence, SequenceBounds};
use mandrake_view::billboard::{BILLBOARD_FLAG_FLIP_X, BILLBOARD_FLAG_MIRROR_Y};
use mandrake_view::projectile::EngineViewRows;
use std::collections::BTreeMap;

fn test_sequence(index: usize, flags: u32, num_views: u16, frames_per_view: u16) -> SequenceVisual {
    let mut frames = Vec::with_capacity(usize::from(frames_per_view));
    for _ in 0..frames_per_view {
        let mut views = Vec::with_capacity(usize::from(num_views));
        for v in 0..usize::from(num_views) {
            let is_stored =
                flags & 1 == 0 || v < mandrake_tag::displayed_views(usize::from(num_views));
            views.push(is_stored.then_some(ViewSprite {
                atlas_index: 0,
                world_size: [2.0, 2.0],
            }));
        }
        frames.push(FrameVisual {
            views,
            ..Default::default()
        });
    }
    let seq = CollectionSequence {
        index,
        name: String::new(),
        flags,
        pixels_to_world: 1,
        num_views,
        frames_per_view,
        ticks_per_frame: 1,
        key_frame: 0,
        loop_frame: 0,
        bitmap_indices: vec![0; usize::from(num_views) * usize::from(frames_per_view)],
        shadow_indices: vec![-1; usize::from(frames_per_view)],
        bounds: SequenceBounds::default(),
    };
    SequenceVisual {
        object_bounds: seq.bounds.world(),
        sequence: seq,
        frames,
    }
}

fn monster_object(
    archetype: FourCC,
    sequence: u8,
    frame: i32,
    facing: u16,
    mirror_x: bool,
    mirror_y: bool,
) -> DrawnObject {
    DrawnObject {
        kind: ObjectKind::Dormant,
        object: 1,
        world: [0, 512, 0],
        position: [0.0, 0.0, 0.0],
        velocity: [0; 3],
        facing,
        collection: archetype,
        sequence,
        frame,
        view: 0,
        scale: i32::from(mandrake_view::selection::OBJECT_SCALE_ONE),
        flags: 0,
        hidden: false,
        mirror_x,
        mirror_y,
        permutation: 0,
        player: -1,
        shading_slot: 0,
        core: None,
        colour_row: None,
        transfer: (0, 0, 0),
        monster: Some(MonsterDraw {
            id: 1,
            bob_height: 0,
            colour_row: None,
            bounds: mandrake_view::selection::ObjectBounds {
                half_width: 0,
                bottom: 0,
                top: 0,
            },
            still: true,
            definition_199: 0,
            underwater: media::UnderwaterVisibility::Visible,
            outer_ring: false,
        }),
    }
}

#[test]
fn monster_instance_flags_flip_uvs_and_preserve_registration_bounds() {
    let Some((device, queue)) = crate::tests::test_gpu() else {
        return;
    };
    let config = RenderPipelineConfig {
        width: 16,
        height: 16,
        target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
    };
    let renderer = BillboardRenderer::new(&device, &queue, &config);

    let arch = FourCC(*b"test");
    let seq_plain = test_sequence(0, 0x2, 8, 2);
    let seq_mirrored = test_sequence(1, 0x3, 8, 2);
    let ax = 17.0_f32 / 41.0;
    let ay = 30.0_f32 / 40.0;
    let rows = EngineViewRows::from_camera_axes([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]);

    let facing_for_view = |seq: &SequenceVisual, target_view: usize, mirror_x: bool| {
        (0..8u16)
            .map(|step| step << 13)
            .find(|&facing| {
                let rel = crate::scenery::camera_relative_angle((0, 512), facing, (0, 0));
                let view = mandrake_tag::view_for_relative_angle(rel, 8, mirror_x);
                let _ = seq;
                view == target_view
            })
            .expect("facing for target view")
    };

    for mirrored_view in [false, true] {
        let (seq_id, seq, target_view) = if mirrored_view {
            (1u8, &seq_mirrored, 6usize)
        } else {
            (0u8, &seq_plain, 2usize)
        };
        let (stored, expected_flip) = seq.sequence.resolve_view(target_view);
        assert_eq!(expected_flip, mirrored_view);

        for object_mirror_x in [false, true] {
            for inst_mirror_x in [false, true] {
                let mut flags = vec![0u32; 8 * 2];
                let frame_idx = 1usize;
                flags[stored * 2 + frame_idx] = u32::from(inst_mirror_x);

                let mut visual = UnitSpriteVisual::default();
                visual.sequences.insert(usize::from(seq_id), seq.clone());
                visual.instance_flags.insert(usize::from(seq_id), flags);
                let mut unit_visuals = BTreeMap::new();
                unit_visuals.insert(arch, visual);

                let atlas_clone = create_atlas_from_images_with_offsets(
                    &device,
                    &queue,
                    &renderer.texture_bind_group_layout,
                    &[image::RgbaImage::from_pixel(
                        41,
                        40,
                        image::Rgba([255, 255, 255, 255]),
                    )],
                    &[(17, 30)],
                );
                let mgr = ClientSpriteManager::for_unit_test(atlas_clone, unit_visuals);
                let facing = facing_for_view(seq, target_view, object_mirror_x);
                let obj = monster_object(
                    arch,
                    seq_id,
                    frame_idx as i32,
                    facing,
                    object_mirror_x,
                    false,
                );
                let frame = ObjectFrame {
                    sprites: &mgr.sprites,
                    camera_ground: (0, 0),
                    axes: ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]),
                    tick: 0,
                    local_time: 0,
                    stopped: false,
                };

                assert_eq!(
                    mgr.instance_flags(&obj, stored * 2 + frame_idx),
                    u32::from(inst_mirror_x)
                );
                let inst = object_draw(&obj, &frame, &rows).unwrap().own.unwrap();
                let expect_uv_flip = mirrored_view ^ object_mirror_x ^ inst_mirror_x;
                assert_eq!(
                    inst.flags & BILLBOARD_FLAG_FLIP_X != 0,
                    expect_uv_flip,
                    "mirrored_view={mirrored_view} object_mirror_x={object_mirror_x} inst_mirror_x={inst_mirror_x}"
                );
                let ([x0, x1], _) = inst.effective_quad_bounds();
                let expect_ax = if mirrored_view ^ object_mirror_x {
                    1.0 - ax
                } else {
                    ax
                };
                assert!(
                    (x0 - (-expect_ax * 2.0)).abs() < 1e-5
                        && (x1 - (1.0 - expect_ax) * 2.0).abs() < 1e-5,
                    "mirrored_view={mirrored_view} object_mirror_x={object_mirror_x} inst_mirror_x={inst_mirror_x}: got [{x0}, {x1}]"
                );
            }
        }
    }

    for object_mirror_y in [false, true] {
        for inst_mirror_y in [false, true] {
            let mut flags = vec![0u32; 8 * 2];
            flags[0] = if inst_mirror_y { 2 } else { 0 };
            let mut visual = UnitSpriteVisual::default();
            visual.sequences.insert(0, seq_plain.clone());
            visual.instance_flags.insert(0, flags);
            let mut unit_visuals = BTreeMap::new();
            unit_visuals.insert(arch, visual);

            let atlas_y = create_atlas_from_images_with_offsets(
                &device,
                &queue,
                &renderer.texture_bind_group_layout,
                &[image::RgbaImage::from_pixel(
                    41,
                    40,
                    image::Rgba([255, 255, 255, 255]),
                )],
                &[(17, 30)],
            );
            let mgr = ClientSpriteManager::for_unit_test(atlas_y, unit_visuals);
            let facing = facing_for_view(&seq_plain, 0, false);
            let obj = monster_object(arch, 0, 0, facing, false, object_mirror_y);
            let frame = ObjectFrame {
                sprites: &mgr.sprites,
                camera_ground: (0, 0),
                axes: ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]),
                tick: 0,
                local_time: 0,
                stopped: false,
            };
            let inst = object_draw(&obj, &frame, &rows).unwrap().own.unwrap();
            let expect_uv_mirror_y = object_mirror_y ^ inst_mirror_y;
            assert_eq!(
                inst.flags & BILLBOARD_FLAG_MIRROR_Y != 0,
                expect_uv_mirror_y,
                "object_mirror_y={object_mirror_y} inst_mirror_y={inst_mirror_y}"
            );
            let (_, [raw_lo, raw_hi]) = inst.effective_quad_bounds();
            let [lo, hi] = if inst.flags & BILLBOARD_FLAG_MIRROR_Y != 0 {
                [-raw_hi, -raw_lo]
            } else {
                [raw_lo, raw_hi]
            };
            let [expect_lo, expect_hi] = if object_mirror_y {
                [-ay * 2.0, (1.0 - ay) * 2.0]
            } else {
                [-(1.0 - ay) * 2.0, ay * 2.0]
            };
            assert!(
                (lo - expect_lo).abs() < 1e-5 && (hi - expect_hi).abs() < 1e-5,
                "object_mirror_y={object_mirror_y} inst_mirror_y={inst_mirror_y}: got [{lo}, {hi}], expected [{expect_lo}, {expect_hi}]"
            );
        }
    }
}

#[test]
fn raw_table0_object_does_not_fallback_to_collection_cores() {
    let Some((device, queue)) = crate::tests::test_gpu() else {
        return;
    };
    let config = RenderPipelineConfig {
        width: 16,
        height: 16,
        target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
    };
    let renderer = BillboardRenderer::new(&device, &queue, &config);
    let atlas = create_atlas_from_images_with_offsets(
        &device,
        &queue,
        &renderer.texture_bind_group_layout,
        &[
            image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 211, 0, 255])),
            image::RgbaImage::from_pixel(4, 4, image::Rgba([107, 75, 39, 255])),
        ],
        &[(0, 0), (0, 0)],
    );
    let mut mgr = ClientSpriteManager::for_unit_test(atlas, BTreeMap::new());
    let coll = FourCC::new(*b"ouks");
    let core = FourCC::new(*b"ouks");
    mgr.collection_cores.insert(coll, core);
    mgr.insert_test_permutation(core, 0, 0, 1);
    mgr.core_tints.insert(
        core,
        media::CoreRef {
            tint: media::CoreTint {
                fraction: 128,
                color: [65535, 0, 0],
            },
            global: false,
        },
    );

    let raw_obj = DrawnObject {
        kind: ObjectKind::Dormant,
        object: 1,
        world: [0; 3],
        position: [0.0; 3],
        velocity: [0; 3],
        facing: 0,
        collection: coll,
        sequence: 0,
        frame: 0,
        view: 0,
        scale: i32::from(mandrake_view::selection::OBJECT_SCALE_ONE),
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
    assert_eq!(mgr.atlas_index(&raw_obj, 0), 0);
    assert_eq!(mgr.table_core(&raw_obj).tint.fraction, 0);

    let mut core_obj = raw_obj;
    core_obj.core = Some(core);
    assert_eq!(mgr.atlas_index(&core_obj, 0), 1);
    assert_eq!(mgr.table_core(&core_obj).tint.fraction, 128);
}

#[test]
fn placed_uses_team_sprite_for_non_monster_object_with_colour_row() {
    let Some((device, queue)) = crate::tests::test_gpu() else {
        return;
    };
    let config = RenderPipelineConfig {
        width: 16,
        height: 16,
        target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
    };
    let renderer = BillboardRenderer::new(&device, &queue, &config);
    let atlas = create_atlas_from_images_with_offsets(
        &device,
        &queue,
        &renderer.texture_bind_group_layout,
        &[
            image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 211, 0, 255])),
            image::RgbaImage::from_pixel(4, 4, image::Rgba([220, 40, 40, 255])),
        ],
        &[(0, 0), (0, 0)],
    );
    let mut mgr = ClientSpriteManager::for_unit_test(atlas, BTreeMap::new());
    let unit = FourCC::new(*b"warr");
    mgr.insert_test_team_sprite(unit, 2, 0, 1);

    let mut corpse = DrawnObject {
        kind: ObjectKind::Dormant,
        object: 7,
        world: [0; 3],
        position: [0.0; 3],
        velocity: [0; 3],
        facing: 0,
        collection: FourCC::new(*b"wa01"),
        sequence: 3,
        frame: 0,
        view: 0,
        scale: i32::from(mandrake_view::selection::OBJECT_SCALE_ONE),
        flags: 0,
        hidden: false,
        mirror_x: false,
        mirror_y: false,
        permutation: 0,
        player: -1,
        shading_slot: 0,
        core: None,
        colour_row: Some((unit, 2)),
        transfer: (0, 0, 0),
        monster: None,
    };
    let (_, idx, flag) = mgr.placed(&corpse, 0).expect("placed team corpse");
    assert_eq!((idx, flag), (1, 0));

    corpse.colour_row = None;
    let (_, idx, flag) = mgr.placed(&corpse, 0).expect("placed plain corpse");
    assert_eq!((idx, flag), (0, 0));
}
