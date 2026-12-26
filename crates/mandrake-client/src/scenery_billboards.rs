use crate::clock::Instant;
use crate::myth2_rig::Myth2RenderRig;
pub(crate) use mandrake_sprites::scenery_billboards::*;
pub(crate) use mandrake_sprites::shadows::{
    DEFAULT_BAKED_SHADOW_SCALE_256, baked_shadow_scale_for_sun, scale_darken_overlay,
};
use mandrake_tag::{MeshConnectorList, MeshTag};
use tracing::info;

pub(crate) fn refresh_static_scenery(
    rig: &mut Myth2RenderRig,
    mesh_tag: &MeshTag,
    connectors: &MeshConnectorList,
    sim: &mandrake_sim::Simulation,
    local_time: i32,
    camera_eye: [f32; 3],
) {
    let start = Instant::now();
    let landscape_size = rig.landscape.as_ref().map(|(t, _)| (t.width, t.height));
    let fire_enhanced = rig.fire.is_some();
    let media_revision = rig.media_revision();
    let outcome = rig.static_scenery_cache.refresh(
        StaticSceneryRefreshInput {
            mesh_tag,
            connectors,
            sprite_mgr: &mut rig.sprite_mgr,
            animator: &rig.scenery_animator,
            local_time,
            camera_eye,
            fire_enhanced,
            media_revision,
            landscape_size,
        },
        &mut rig.scenery_billboards,
        &mut rig.scenery_ripples,
        &mut rig.static_shadows,
        &mut rig.scenery_shadow_rects,
    );
    if outcome.ripples_updated {
        rig.note_static_ripples_updated(local_time);
    }
    if outcome.billboards_changed {
        rig.on_static_scenery_rebuilt(mesh_tag);
    }
    if outcome.shadows_changed {
        rig.invalidate_static_shadow_grid();
        if outcome.lighten_shadows_changed {
            rig.static_lights =
                crate::lighting::extract_static_torch_lights(&rig.static_shadows, sim, mesh_tag);
        }
    }
    if outcome.billboards_changed || outcome.shadows_changed {
        info!(
            "Scenery changed: {} static billboards rebuilt in {:?}",
            rig.scenery_billboards.len(),
            start.elapsed()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{media, scenery};
    use mandrake_sprites::unit_anim::ShadowSprite;
    use mandrake_tag::MarkerEntry;
    use mandrake_view::landscape::OverlayMode;
    use std::sync::Arc;

    #[test]
    fn object_shadow_origin_recovers_world_position() {
        let shadow = ShadowSprite {
            flags: 1,
            offset_x: 32 << 16,
            offset_y: -18 << 16,
            width: 64,
            height: 64,
            pixels: Arc::from([0u8; 4]),
        };
        let placed = ObjectShadow::at((12_345, 67_890), 0x8000, &shadow);
        assert_ne!((placed.x, placed.y), (12_345, 67_890));
        assert_eq!(placed.origin(), (12_345, 67_890));
    }

    #[test]
    fn baked_shadow_scale_attenuates_darken_and_preserves_lighten() {
        assert_eq!(baked_shadow_scale_for_sun(None), 256);
        assert_eq!(baked_shadow_scale_for_sun(Some(0.0)), 256);
        assert_eq!(baked_shadow_scale_for_sun(Some(f32::NAN)), 256);
        let mid = baked_shadow_scale_for_sun(Some(0.16));
        let daylight = baked_shadow_scale_for_sun(Some(0.32));
        let full = baked_shadow_scale_for_sun(Some(1.0));
        assert_eq!(mid, 148);
        assert_eq!(daylight, 41);
        assert_eq!(full, 41);
        assert_eq!(baked_shadow_scale_for_sun(Some(2.0)), full);

        let darken_sprite = ShadowSprite {
            flags: 0,
            offset_x: 0,
            offset_y: 0,
            width: 8,
            height: 8,
            pixels: Arc::from([128u8; 64]),
        };
        let lighten_sprite = ShadowSprite {
            flags: 1,
            ..darken_sprite.clone()
        };
        let darken = ObjectShadow::at((0, 0), 0x8000, &darken_sprite);
        let lighten = ObjectShadow::at((0, 0), 0x8000, &lighten_sprite);

        assert_eq!(darken.overlay().mode, OverlayMode::Darken);
        assert_eq!(lighten.overlay().mode, OverlayMode::Lighten);

        assert_eq!(darken.overlay_scaled(256).intensity, 0x8000);
        assert_eq!(
            darken.overlay_scaled(full).intensity,
            ((0x8000u32 * u32::from(full)) >> 8) as u16
        );
        assert!(darken.overlay_scaled(full).intensity < darken.overlay_scaled(mid).intensity);
        assert_eq!(lighten.overlay_scaled(full).intensity, 0x8000);
        assert_eq!(lighten.overlay_scaled(0).intensity, 0x8000);
    }

    #[test]
    fn same_shadow_and_changed_shadow_rects_match_without_pixel_siphash() {
        let pixels_a: Arc<[u8]> = Arc::from([10u8, 20, 30, 40]);
        let pixels_a_dup: Arc<[u8]> = Arc::from([10u8, 20, 30, 40]);
        let pixels_b: Arc<[u8]> = Arc::from([10u8, 20, 30, 99]);

        let make = |x: i32, y: i32, pixels: Arc<[u8]>| ObjectShadow {
            x,
            y,
            intensity: 0x8000,
            shadow: ShadowSprite {
                flags: 0,
                offset_x: 0,
                offset_y: 0,
                width: 2,
                height: 2,
                pixels,
            },
        };

        let s1 = make(64 * 10, 64 * 12, Arc::clone(&pixels_a));
        let s1_same_arc = make(64 * 10, 64 * 12, Arc::clone(&pixels_a));
        let s1_dup_arc = make(64 * 10, 64 * 12, pixels_a_dup);
        let s1_diff_px = make(64 * 10, 64 * 12, pixels_b);
        let s2 = make(64 * 30, 64 * 40, pixels_a);

        assert!(s1.same_shadow(&s1_same_arc));
        assert!(s1.same_shadow(&s1_dup_arc));
        assert!(!s1.same_shadow(&s1_diff_px));
        assert!(!s1.same_shadow(&s2));

        assert!(
            changed_shadow_rects(
                &[s1.clone(), s2.clone()],
                &[s1_dup_arc, s2.clone()],
                (128, 128)
            )
            .is_empty()
        );

        let rects = changed_shadow_rects(
            &[s1.clone(), s2.clone()],
            std::slice::from_ref(&s1_diff_px),
            (128, 128),
        );
        let expected = vec![
            s1.overlay().pixel_rect(128, 128).unwrap(),
            s2.overlay().pixel_rect(128, 128).unwrap(),
            s1_diff_px.overlay().pixel_rect(128, 128).unwrap(),
        ];
        assert_eq!(rects, expected);
    }

    fn build_synthetic_flag_archive(
        scen_flag: mandrake_common::FourCC,
        core_flag: mandrake_common::FourCC,
        coll_flag: mandrake_common::FourCC,
        scen_tree: mandrake_common::FourCC,
        scen_bush: mandrake_common::FourCC,
        scen_torch: mandrake_common::FourCC,
        conn_id: mandrake_common::FourCC,
    ) -> mandrake_tag::TagArchive {
        use mandrake_tag::tfl::gor::GorTagHeader;

        let hdr = mandrake_tag::CollectionTag::HEADER_SIZE;
        let clut_off = 0usize;
        let hue_off = 0x820usize;
        let bref_off = 0x8a0usize;
        let binst_off = 0xa20usize;
        let seq_off = 0xae0usize;
        let shd_off = 0xbe0usize;
        let bmp0_off = 0xc20usize;
        let bmp_stride = 0x38usize;
        let seq0_data_off = bmp0_off + 3 * bmp_stride;
        let seq1_data_off = seq0_data_off + 64 + 2 * 48;
        let total_body = seq1_data_off + 64 + 48;

        let mut coll = vec![0u8; hdr + total_body];
        coll[0x06..0x08].copy_from_slice(&4i16.to_be_bytes());
        coll[0x40..0x44].copy_from_slice(&1u32.to_be_bytes());
        coll[0x44..0x48].copy_from_slice(&(clut_off as u32).to_be_bytes());
        coll[0x50..0x54].copy_from_slice(&1i32.to_be_bytes());
        coll[0x54..0x58].copy_from_slice(&(hue_off as i32).to_be_bytes());
        coll[0x60..0x64].copy_from_slice(&3i32.to_be_bytes());
        coll[0x64..0x68].copy_from_slice(&(bref_off as i32).to_be_bytes());
        coll[0x70..0x74].copy_from_slice(&3i32.to_be_bytes());
        coll[0x74..0x78].copy_from_slice(&(binst_off as i32).to_be_bytes());
        coll[0x80..0x84].copy_from_slice(&2i32.to_be_bytes());
        coll[0x84..0x88].copy_from_slice(&(seq_off as i32).to_be_bytes());
        coll[0x90..0x94].copy_from_slice(&2u32.to_be_bytes());
        coll[0x94..0x98].copy_from_slice(&(shd_off as u32).to_be_bytes());

        coll[hdr + clut_off..hdr + clut_off + 4].copy_from_slice(&256i32.to_be_bytes());
        for i in 1..256usize {
            let e = hdr + clut_off + 0x20 + i * 8;
            let v = (i as u16) << 8;
            coll[e..e + 2].copy_from_slice(&v.to_be_bytes());
            coll[e + 2..e + 4].copy_from_slice(&(v / 2).to_be_bytes());
            coll[e + 4..e + 6].copy_from_slice(&(v / 4).to_be_bytes());
        }
        let e1 = hdr + clut_off + 0x20 + 8;
        coll[e1..e1 + 2].copy_from_slice(&0xf000u16.to_be_bytes());
        coll[e1 + 2..e1 + 4].copy_from_slice(&0x2000u16.to_be_bytes());
        coll[e1 + 4..e1 + 6].copy_from_slice(&0x2000u16.to_be_bytes());

        let hc = hdr + hue_off;
        coll[hc + 0x40..hc + 0x42].copy_from_slice(&0u16.to_be_bytes());
        coll[hc + 0x42..hc + 0x44].copy_from_slice(&0xffffu16.to_be_bytes());
        coll[hc + 0x44] = 0xff;
        coll[hc + 0x68..hc + 0x6a].copy_from_slice(&1u16.to_be_bytes());

        let bmp_pixels = [[1u8, 1, 1, 1], [2u8, 2, 2, 2], [64u8, 128, 128, 64]];
        for (bi, px) in bmp_pixels.iter().enumerate() {
            let ro = hdr + bref_off + bi * 128;
            let boff = (bmp0_off + bi * bmp_stride) as i32;
            coll[ro + 0x40..ro + 0x44].copy_from_slice(&boff.to_be_bytes());
            coll[ro + 0x44..ro + 0x48].copy_from_slice(&(bmp_stride as i32).to_be_bytes());
            coll[ro + 0x4c..ro + 0x50].copy_from_slice(&((2u32 << 16) | 2u32).to_be_bytes());

            let bo = hdr + boff as usize;
            coll[bo..bo + 2].copy_from_slice(&2i16.to_be_bytes());
            coll[bo + 2..bo + 4].copy_from_slice(&2i16.to_be_bytes());
            coll[bo + 6..bo + 8].copy_from_slice(&0x0022u16.to_be_bytes());
            coll[bo + 0x34..bo + 0x38].copy_from_slice(px);

            let io = hdr + binst_off + bi * 64;
            coll[io + 12..io + 14].copy_from_slice(&1i16.to_be_bytes());
            coll[io + 14..io + 16].copy_from_slice(&2i16.to_be_bytes());
            coll[io + 28..io + 30].copy_from_slice(&(bi as i16).to_be_bytes());
        }

        for (si, flags) in [0u32, 1u32].into_iter().enumerate() {
            let so = hdr + shd_off + si * 32;
            coll[so..so + 4].copy_from_slice(&flags.to_be_bytes());
            coll[so + 12..so + 14].copy_from_slice(&2i16.to_be_bytes());
        }

        let sref0 = hdr + seq_off;
        coll[sref0 + 64..sref0 + 68].copy_from_slice(&(seq0_data_off as i32).to_be_bytes());
        let sh0 = hdr + seq0_data_off;
        coll[sh0..sh0 + 4].copy_from_slice(&4u32.to_be_bytes());
        coll[sh0 + 4..sh0 + 6].copy_from_slice(&4i16.to_be_bytes());
        coll[sh0 + 8..sh0 + 10].copy_from_slice(&1i16.to_be_bytes());
        coll[sh0 + 10..sh0 + 12].copy_from_slice(&2i16.to_be_bytes());
        coll[sh0 + 12..sh0 + 14].copy_from_slice(&2i16.to_be_bytes());
        let f0 = sh0 + 64;
        coll[f0..f0 + 2].copy_from_slice(&0i16.to_be_bytes());
        coll[f0 + 46..f0 + 48].copy_from_slice(&0i16.to_be_bytes());
        let f1 = sh0 + 64 + 48;
        coll[f1..f1 + 2].copy_from_slice(&1i16.to_be_bytes());
        coll[f1 + 46..f1 + 48].copy_from_slice(&1i16.to_be_bytes());

        let sref1 = hdr + seq_off + 128;
        coll[sref1 + 64..sref1 + 68].copy_from_slice(&(seq1_data_off as i32).to_be_bytes());
        let sh1 = hdr + seq1_data_off;
        coll[sh1..sh1 + 4].copy_from_slice(&4u32.to_be_bytes());
        coll[sh1 + 4..sh1 + 6].copy_from_slice(&4i16.to_be_bytes());
        coll[sh1 + 8..sh1 + 10].copy_from_slice(&1i16.to_be_bytes());
        coll[sh1 + 10..sh1 + 12].copy_from_slice(&1i16.to_be_bytes());
        coll[sh1 + 12..sh1 + 14].copy_from_slice(&2i16.to_be_bytes());
        let r0 = sh1 + 64;
        coll[r0..r0 + 2].copy_from_slice(&(-1i16).to_be_bytes());
        coll[r0 + 46..r0 + 48].copy_from_slice(&1i16.to_be_bytes());

        let mut core = vec![0u8; 0x180];
        core[0..4].copy_from_slice(&coll_flag.0);
        core[4..6].copy_from_slice(&1i16.to_be_bytes());
        core[8..10].copy_from_slice(&0xf000u16.to_be_bytes());
        core[10..12].copy_from_slice(&0x2000u16.to_be_bytes());
        core[12..14].copy_from_slice(&0x2000u16.to_be_bytes());

        let make_scen = |flags: u32, seq: i16, remains: i16| {
            let mut s = vec![0u8; 128];
            s[0..4].copy_from_slice(&flags.to_be_bytes());
            s[4..8].copy_from_slice(&core_flag.0);
            s[40..42].copy_from_slice(&seq.to_be_bytes());
            s[42..44].copy_from_slice(&remains.to_be_bytes());
            s
        };

        let mut conn = vec![0u8; 32];
        conn[4..8].copy_from_slice(&core_flag.0);
        conn[8..10].copy_from_slice(&0i16.to_be_bytes());
        conn[10..12].copy_from_slice(&192i16.to_be_bytes());
        conn[12..14].copy_from_slice(&256i16.to_be_bytes());
        conn[14..16].copy_from_slice(&(-1i16).to_be_bytes());

        let tag = |group: &[u8; 4], id: mandrake_common::FourCC, bytes: Vec<u8>| {
            (
                GorTagHeader {
                    name: id.to_string(),
                    name_bytes: [0; 32],
                    group: mandrake_common::FourCC::new(*group),
                    id,
                    reserved: 0,
                    version: 1,
                    unknown_2c: 0,
                    flags: 0,
                    offset: 0,
                    size: bytes.len() as u32,
                    user_data: 0,
                },
                bytes,
            )
        };

        let scen_anim = mandrake_common::FourCC::new(*b"anms");
        mandrake_tag::TagArchive::from_tfl_tags(
            "synthetic_scenery",
            vec![
                tag(b".256", coll_flag, coll),
                tag(b"core", core_flag, core),
                tag(b"scen", scen_flag, make_scen(0, 0, -1)),
                tag(b"scen", scen_tree, make_scen(0, 0, 1)),
                tag(b"scen", scen_bush, make_scen(0, 0, 1)),
                tag(b"scen", scen_torch, make_scen(0, 0, 1)),
                tag(
                    b"scen",
                    scen_anim,
                    make_scen(scenery::SCEN_FLAG_ANIMATING, 0, 1),
                ),
                tag(b"conn", conn_id, conn),
            ],
        )
    }

    #[test]
    fn incremental_refresh_static_scenery_matches_full_rebuild_across_mutations() {
        use crate::fast_hash::FxHashMap;
        use crate::myth2_rig::{Myth2RenderRig, RigBuildMode, RigBuildSpec};
        use crate::team_colours::{FlagTables, TeamColours};
        use crate::world_view::ViewScenery;
        use mandrake_common::FourCC;
        use mandrake_tag::collection::TerrainTexture;
        use mandrake_tag::connector::MeshConnector;
        use mandrake_tag::mesh::{MarkerPaletteEntry, MediaCoverage, Myth2Cell};

        let Some((device, queue)) = crate::tests::test_gpu() else {
            return;
        };

        let scen_flag = FourCC::new(*b"flgs");
        let core_flag = FourCC::new(*b"flgc");
        let coll_flag = FourCC::new(*b"flgb");
        let scen_tree = FourCC::new(*b"tres");
        let scen_bush = FourCC::new(*b"bshs");
        let scen_torch = FourCC::new(*b"trcs");
        let conn_id = FourCC::new(*b"wire");
        let archive = build_synthetic_flag_archive(
            scen_flag, core_flag, coll_flag, scen_tree, scen_bush, scen_torch, conn_id,
        );

        let cell_w = 8u16;
        let cell_h = 8u16;
        let mut cells = vec![Myth2Cell::default(); usize::from(cell_w * cell_h)];
        for r in 5..usize::from(cell_h) {
            for c in 0..usize::from(cell_w) {
                let cell = &mut cells[r * usize::from(cell_w) + c];
                cell.physical_height = -16;
                cell.media_height = 0;
                cell.flags = media::CELL_FLAG_MEDIA | media::CELL_FLAG_REFLECTIVE;
            }
        }

        let make_palette = |marker_type: i16, tag_id: FourCC| MarkerPaletteEntry {
            marker_type,
            flags: 0,
            tag_id,
            user_data: [0; 24],
        };
        let palettes = vec![
            make_palette(MarkerPaletteEntry::TYPE_SCENERY, scen_tree),
            make_palette(MarkerPaletteEntry::TYPE_UNIT, FourCC::new(*b"unit")),
            make_palette(MarkerPaletteEntry::TYPE_SCENERY, scen_bush),
            make_palette(MarkerPaletteEntry::TYPE_SCENERY, scen_flag),
            make_palette(MarkerPaletteEntry::TYPE_SCENERY, scen_torch),
            make_palette(MarkerPaletteEntry::TYPE_SCENERY, FourCC::new(*b"anms")),
        ];

        let make_marker =
            |marker_id: i16, marker_type: i16, palette_index: i16, cx: i32, cy: i32| MarkerEntry {
                flags: 0,
                marker_type,
                palette_index,
                marker_id,
                difficulty_flags: 0,
                x: cx * 512 + 256,
                y: cy * 512 + 256,
                z: 0,
                yaw: 0,
                pitch: 0,
                roll: 0,
                type_data: [0; 32],
            };

        let markers = vec![
            make_marker(10, MarkerPaletteEntry::TYPE_SCENERY, 0, 1, 1),
            make_marker(99, MarkerPaletteEntry::TYPE_UNIT, 0, 2, 1),
            make_marker(11, MarkerPaletteEntry::TYPE_SCENERY, 1, 3, 2),
            make_marker(12, MarkerPaletteEntry::TYPE_SCENERY, 0, 2, 6),
            make_marker(13, MarkerPaletteEntry::TYPE_SCENERY, 2, 5, 2),
            make_marker(14, MarkerPaletteEntry::TYPE_SCENERY, 3, 6, 3),
            make_marker(15, MarkerPaletteEntry::TYPE_SCENERY, 4, 4, 4),
        ];

        let mesh_tag = MeshTag {
            mesh_id: FourCC::new(*b"test"),
            landscape_tag: FourCC::new(*b"test"),
            media_tag: FourCC::new(*b"none"),
            submesh_w: 1,
            submesh_h: 1,
            cell_width: cell_w,
            cell_height: cell_h,
            total_cells: u32::from(cell_w * cell_h),
            mesh_offset: 0,
            mesh_size: 0,
            cells,
            palette_count: palettes.len() as u32,
            palette_offset: 0,
            marker_count: markers.len() as u32,
            marker_offset: 0,
            palettes,
            markers,
            string_list_tag: None,
            overhead_tag: None,
            pregame_story_tag: None,
            postgame_tag: None,
            next_mesh_id: None,
            landscape_shading: mandrake_tag::LandscapeShading::default(),
            reverb: None,
        };

        let cov_w = i32::from(cell_w) * 8;
        let cov_h = i32::from(cell_h) * 8;
        let mut map_media = media::MapMedia::load(&[], &mesh_tag, &[]);
        map_media.coverage = MediaCoverage {
            width: cov_w,
            height: cov_h,
            rows: (0..cov_h)
                .map(|py| {
                    if py >= 5 * 8 {
                        vec![-1, cov_w as i16]
                    } else {
                        vec![cov_w as i16]
                    }
                })
                .collect(),
        };
        map_media.ripple_amplitude = 48;
        map_media.ripple_frequency = 0x180;
        let map_media = Arc::new(map_media);

        let intact = scenery::SceneryObject {
            scale: 0x100,
            frame: 0,
            view: 0,
            tick: 0,
            permutation: 0,
            sequence: 0,
            kind: 1,
            flag_team: None,
        };
        let flag_team0 = scenery::SceneryObject {
            kind: 4,
            flag_team: Some(0),
            ..intact
        };
        let torch_lighten = scenery::SceneryObject { frame: 1, ..intact };
        let initial_objects = FxHashMap::from_iter([
            (0usize, intact),
            (2usize, intact),
            (3usize, intact),
            (4usize, flag_team0),
            (5usize, torch_lighten),
            (6usize, intact),
        ]);

        let team_colours = Arc::new(TeamColours {
            flags: Some(FlagTables {
                scenery: scen_flag,
                teams: vec![
                    Some(([0xf000, 0x1000, 0x1000, 0], [0xf000, 0x1000, 0x1000, 0])),
                    Some(([0x1000, 0x2000, 0xf000, 0], [0x1000, 0x2000, 0xf000, 0])),
                ],
            }),
            ..TeamColours::default()
        });

        let scenery_objects = scenery::SceneryObjects {
            objects: Some({
                let mut list = vec![None; 7];
                for (&marker, &object) in &initial_objects {
                    list[marker] = Some(object);
                }
                list
            }),
            media: Some(Arc::clone(&map_media)),
            history: Default::default(),
            team_colours,
            generation: 0,
            ..scenery::SceneryObjects::default()
        };

        let tex_w = u32::from(cell_w) * 8;
        let tex_h = u32::from(cell_h) * 8;
        let terrain_tex = TerrainTexture {
            width: tex_w,
            height: tex_h,
            color_index: vec![0u8; (tex_w * tex_h) as usize],
            shadow_map: vec![128u8; (tex_w * tex_h) as usize],
            palette16: [[0x8000, 0x8000, 0x8000]; 256],
            color_count: 256,
            blood_remap: None,
        };

        let connectors = MeshConnectorList {
            connector_tag: Some(conn_id),
            connectors: vec![MeshConnector {
                marker_identifiers: vec![10, 11],
            }],
        };
        let sim = mandrake_sim::Simulation::command_line_game(1);
        let eye = [0.0, 12.0, -8.0];

        let make_rig = |objs: scenery::SceneryObjects| {
            Myth2RenderRig::new(
                device.clone(),
                queue.clone(),
                RigBuildSpec {
                    output_size: (64, 64),
                    scene_format: wgpu::TextureFormat::Rgba8UnormSrgb,
                    interface_format: wgpu::TextureFormat::Rgba8UnormSrgb,
                    resolution_scale: 1.0,
                    reflection_soft_edge: false,
                    fire_enhanced: false,
                    ao_config: mandrake_render::GtaoConfig::default(),
                    sun_shadow_strength: None,
                    water: None,
                    terrain_texture: Some(&terrain_tex),
                    water_color_texture: None,
                    landscape_detail: None,
                    detail_textures: false,
                    detail_packs: &[],
                    hd_sprites: false,
                    hd_sprite_packs: &[],
                    async_streaming: false,
                    stream_budget_mb: 8.0,
                    archive: &archive,
                    large_archive: None,
                    mesh_tag: &mesh_tag,
                    connectors: &connectors,
                    interface_collection: None,
                    interface_colors: None,
                    scenery_objects: objs,
                    sim: &sim,
                    camera_eye: eye,
                    mode: RigBuildMode::Incremental,
                    progress: None,
                    m3_map: None,
                },
                None,
            )
        };

        let mut rig_inc = make_rig(scenery_objects.clone());
        let mut rig_full = make_rig(scenery_objects);

        let assert_rigs_match = |inc: &Myth2RenderRig, full: &Myth2RenderRig, step: &str| {
            assert_eq!(
                inc.scenery_billboards, full.scenery_billboards,
                "{step}: scenery_billboards mismatch"
            );
            assert_eq!(
                inc.scenery_ripples, full.scenery_ripples,
                "{step}: scenery_ripples mismatch"
            );
            assert_eq!(
                inc.static_shadows, full.static_shadows,
                "{step}: static_shadows mismatch"
            );
            assert_eq!(
                inc.scenery_shadow_rects, full.scenery_shadow_rects,
                "{step}: scenery_shadow_rects mismatch"
            );
            assert_eq!(
                inc.static_lights.len(),
                full.static_lights.len(),
                "{step}: static_lights mismatch"
            );
        };

        assert_rigs_match(&rig_inc, &rig_full, "initial");
        assert!(!rig_inc.scenery_ripples.is_empty());
        assert_eq!(rig_inc.static_lights.len(), 1);
        assert!(
            rig_inc
                .scenery_billboards
                .iter()
                .any(|b| b.flags & mandrake_view::billboard::BILLBOARD_FLAG_CONNECTOR != 0)
        );

        let mut live = initial_objects;
        let mut deleted = crate::fast_hash::FxHashSet::default();
        let to_views = |live: &FxHashMap<usize, scenery::SceneryObject>,
                        deleted: &crate::fast_hash::FxHashSet<usize>| {
            [0usize, 2, 3, 4, 5, 6]
                .into_iter()
                .map(|m| ViewScenery {
                    marker: m,
                    deleted: deleted.contains(&m),
                    object: live.get(&m).copied().unwrap_or(intact),
                })
                .collect::<Vec<_>>()
        };

        let step_both = |rig_inc: &mut Myth2RenderRig,
                         rig_full: &mut Myth2RenderRig,
                         views: &[ViewScenery],
                         local_time: i32|
         -> bool {
            rig_inc.scenery_shadow_rects.clear();
            rig_full.scenery_shadow_rects.clear();
            let c_inc = rig_inc
                .sprite_mgr
                .scenery_objects
                .follow(views.iter().copied());
            let c_full = rig_full
                .sprite_mgr
                .scenery_objects
                .follow(views.iter().copied());
            assert_eq!(c_inc, c_full);
            if c_inc {
                refresh_static_scenery(rig_inc, &mesh_tag, &connectors, &sim, local_time, eye);
                rig_full.invalidate_static_scenery_cache();
                refresh_static_scenery(rig_full, &mesh_tag, &connectors, &sim, local_time, eye);
            }
            c_inc
        };

        let before_flag_billboards = rig_inc.scenery_billboards.clone();
        let shadows_ptr_before = rig_inc.static_shadows.as_ptr();
        live.insert(
            4,
            scenery::SceneryObject {
                flag_team: Some(1),
                ..flag_team0
            },
        );
        let views = to_views(&live, &deleted);
        assert!(step_both(&mut rig_inc, &mut rig_full, &views, 5));
        assert_ne!(rig_inc.scenery_billboards, before_flag_billboards);
        assert!(rig_inc.scenery_shadow_rects.is_empty());
        assert_eq!(rig_inc.static_shadows.as_ptr(), shadows_ptr_before);
        assert_rigs_match(&rig_inc, &rig_full, "flag_team_change");
        assert!(!step_both(&mut rig_inc, &mut rig_full, &views, 6));

        deleted.insert(0);
        let views = to_views(&live, &deleted);
        assert!(step_both(&mut rig_inc, &mut rig_full, &views, 10));
        assert_eq!(rig_inc.scenery_shadow_rects.len(), 1);
        assert!(
            !rig_inc
                .scenery_billboards
                .iter()
                .any(|b| b.flags & mandrake_view::billboard::BILLBOARD_FLAG_CONNECTOR != 0)
        );
        assert_rigs_match(&rig_inc, &rig_full, "delete_marker_0_tick_t");
        assert!(!step_both(&mut rig_inc, &mut rig_full, &views, 11));

        live.insert(
            2,
            scenery::SceneryObject {
                sequence: 1,
                frame: 0,
                kind: 0,
                ..intact
            },
        );
        let views = to_views(&live, &deleted);
        assert!(step_both(&mut rig_inc, &mut rig_full, &views, 20));
        assert_eq!(rig_inc.scenery_shadow_rects.len(), 1);
        assert_rigs_match(&rig_inc, &rig_full, "bush_remains_tick_t");

        let shadows_ptr_tick_t = rig_inc.static_shadows.as_ptr();
        assert!(step_both(&mut rig_inc, &mut rig_full, &views, 21));
        assert!(rig_inc.scenery_shadow_rects.is_empty());
        assert_eq!(rig_inc.static_shadows.as_ptr(), shadows_ptr_tick_t);
        assert_rigs_match(&rig_inc, &rig_full, "bush_remains_tick_t_plus_1");
        assert!(!step_both(&mut rig_inc, &mut rig_full, &views, 22));

        live.insert(3, scenery::SceneryObject { frame: 1, ..intact });
        live.insert(
            5,
            scenery::SceneryObject {
                sequence: 1,
                frame: 0,
                kind: 0,
                ..intact
            },
        );
        let views = to_views(&live, &deleted);
        assert!(step_both(&mut rig_inc, &mut rig_full, &views, 33));
        assert_rigs_match(&rig_inc, &rig_full, "multi_mutation_tick_t");
        assert!(step_both(&mut rig_inc, &mut rig_full, &views, 34));
        assert_rigs_match(&rig_inc, &rig_full, "multi_mutation_tick_t_plus_1");

        let shadows_ptr_anim = rig_inc.static_shadows.as_ptr();
        live.insert(6, scenery::SceneryObject { frame: 1, ..intact });
        let views = to_views(&live, &deleted);
        assert!(step_both(&mut rig_inc, &mut rig_full, &views, 40));
        assert!(rig_inc.scenery_shadow_rects.is_empty());
        assert_eq!(rig_inc.static_shadows.as_ptr(), shadows_ptr_anim);
        assert_rigs_match(&rig_inc, &rig_full, "dynamic_only_mutation_tick_t");
        assert!(step_both(&mut rig_inc, &mut rig_full, &views, 41));
        assert!(rig_inc.scenery_shadow_rects.is_empty());
        assert_eq!(rig_inc.static_shadows.as_ptr(), shadows_ptr_anim);
        assert_rigs_match(&rig_inc, &rig_full, "dynamic_only_mutation_tick_t_plus_1");

        live.insert(
            6,
            scenery::SceneryObject {
                sequence: 1,
                frame: 0,
                kind: 0,
                ..intact
            },
        );
        let views = to_views(&live, &deleted);
        assert!(step_both(&mut rig_inc, &mut rig_full, &views, 45));
        assert_rigs_match(&rig_inc, &rig_full, "dynamic_to_static_remains_tick_t");
        assert!(step_both(&mut rig_inc, &mut rig_full, &views, 46));
        assert_rigs_match(
            &rig_inc,
            &rig_full,
            "dynamic_to_static_remains_tick_t_plus_1",
        );

        let (mut direct_billboards, direct_ripples, direct_shadows) =
            generate_scenery_billboards_with_fire(
                &mesh_tag,
                &rig_inc.sprite_mgr,
                46,
                SceneryView::new(&mesh_tag, eye, &rig_inc.scenery_animator, 0),
                SceneryPart::Static,
                false,
            );
        direct_billboards.extend(generate_connector_billboards(
            &mesh_tag,
            &connectors,
            &rig_inc.sprite_mgr,
        ));
        assert_eq!(rig_inc.scenery_billboards, direct_billboards);
        assert_eq!(rig_inc.scenery_ripples, direct_ripples);
        assert_eq!(rig_inc.static_shadows, direct_shadows);
    }
}
