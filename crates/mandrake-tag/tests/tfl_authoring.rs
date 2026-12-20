use std::io::Cursor;

use mandrake_common::{FourCC, MemoryVfs};
use mandrake_tag::mesh::MarkerPaletteEntry;
use mandrake_tag::tfl::menus::{TFL_COLLECTION_VERSION, TFL_STRING_VERSION};
use mandrake_tag::tfl::{
    GorHeader, GorTagEntry, TFL_MESH_VERSION, TflExtraMarker, TflMesh, TflMeshPatch,
    decode_tfl_media_coverage_rows, pack_tfl_text_tag, patch_tfl_mesh_bytes,
    quantize_tfl_mesh_normal, read_gor_directory, tfl_mesh_normal_table, tfl_text, write_gor,
};
use mandrake_tag::{
    ArchiveFormat, CollectionTag, OVERHEAD_MAX_OPAQUE_COLORS, TagArchive, TerrainTexture,
    export_overhead_dot256_rgba, quantize_albedo_to_palette, replace_overhead_dot256_rgba,
};

fn synthetic_landscape_dot256(submesh_w: u32, submesh_h: u32) -> Vec<u8> {
    let n = (2 * submesh_w * submesh_h) as usize;
    let sec_off = 0x900;
    let pixels_rel = sec_off + n * TerrainTexture::SECSZ;
    let sec_len = TerrainTexture::TEXHDR + 256 * 256;
    let mut data = vec![0u8; TerrainTexture::HDR + pixels_rel + n * sec_len];
    data[96..100].copy_from_slice(&(n as i32).to_be_bytes());
    data[100..104].copy_from_slice(&(sec_off as i32).to_be_bytes());
    data[TerrainTexture::HDR..TerrainTexture::HDR + 4].copy_from_slice(&4u32.to_be_bytes());
    for (i, rgb) in [
        [0x3030u16, 0x5050, 0x2020],
        [0x7070, 0x6060, 0x4040],
        [0x1818, 0x3434, 0x7070],
        [0xa0a0, 0x9898, 0x8080],
    ]
    .into_iter()
    .enumerate()
    {
        let off = 0x160 + i * 8;
        data[off..off + 2].copy_from_slice(&rgb[0].to_be_bytes());
        data[off + 2..off + 4].copy_from_slice(&rgb[1].to_be_bytes());
        data[off + 4..off + 6].copy_from_slice(&rgb[2].to_be_bytes());
    }
    for i in 0..n {
        let rel = pixels_rel + i * sec_len;
        let e = TerrainTexture::HDR + sec_off + i * TerrainTexture::SECSZ + 64;
        data[e..e + 4].copy_from_slice(&(rel as u32).to_be_bytes());
        let p = TerrainTexture::HDR + rel + TerrainTexture::TEXHDR;
        let fill = if i % 2 == 0 { (i / 2) % 4 } else { 200 };
        data[p..p + 256 * 256].fill(fill as u8);
    }
    data
}

fn synthetic_overhead_dot256(w: i16, h: i16) -> Vec<u8> {
    const H: usize = CollectionTag::HEADER_SIZE;
    let bref = 0usize;
    let bmp = 128usize;
    let bmp_hdr = 48 + (h as usize) * 4;
    let bmp_size = bmp_hdr + (w as usize) * (h as usize);
    let inst = bmp + bmp_size;
    let sref = inst + 64;
    let sdata = sref + 128;
    let clut = sdata + 64 + 48;
    let clut_size = 32 + 256 * 8;
    let mut d = vec![0u8; H + clut + clut_size];

    let put16 = |buf: &mut [u8], o: usize, v: i16| buf[o..o + 2].copy_from_slice(&v.to_be_bytes());
    let put32 = |buf: &mut [u8], o: usize, v: i32| buf[o..o + 4].copy_from_slice(&v.to_be_bytes());

    put32(&mut d, 0x40, 1);
    put32(&mut d, 0x44, clut as i32);
    put32(&mut d, 0x60, 1);
    put32(&mut d, 0x64, bref as i32);
    put32(&mut d, 0x70, 1);
    put32(&mut d, 0x74, inst as i32);
    put32(&mut d, 0x80, 1);
    put32(&mut d, 0x84, sref as i32);
    let data_len = (d.len() - H) as i32;
    put32(&mut d, 0xc0, H as i32);
    put32(&mut d, 0xc4, data_len);

    put32(&mut d, H + clut, 256);
    d[H + clut + 32 + 8..H + clut + 32 + 14].copy_from_slice(&[0x40, 0x40, 0x60, 0x60, 0x30, 0x30]);

    put32(&mut d, H + bref + 64, bmp as i32);
    put32(&mut d, H + bref + 68, bmp_size as i32);
    put16(&mut d, H + bmp, w);
    put16(&mut d, H + bmp + 2, h);
    put16(&mut d, H + bmp + 4, w);
    put16(&mut d, H + bmp + 6, 0x0002);
    d[H + bmp + bmp_hdr..H + bmp + bmp_size].fill(1);

    put16(&mut d, H + inst + 0x1c, 0);
    put32(&mut d, H + sref + 64, sdata as i32);
    put16(&mut d, H + sdata + 8, 1);
    put16(&mut d, H + sdata + 10, 1);
    put16(&mut d, H + sdata + 64, -1);
    put16(&mut d, H + sdata + 64 + 46, 0);
    d
}

fn synthetic_tfl_mesh(submesh_w: u16, submesh_h: u16) -> Vec<u8> {
    let cw = (submesh_w as usize) * 16;
    let ch = (submesh_h as usize) * 16;
    let cells_bytes = cw * ch * 8;
    let pal_off = cells_bytes;
    let pal_bytes = 2 * 32;
    let mkr_off = pal_off + pal_bytes;
    let mkr_bytes = 64;
    let act_off = mkr_off + mkr_bytes;
    let act_bytes = 64;

    let mut d = vec![0u8; 1024 + act_off + act_bytes];
    d[0..4].copy_from_slice(b"01la");
    d[4..8].copy_from_slice(b"01wa");
    d[8..10].copy_from_slice(&submesh_w.to_be_bytes());
    d[10..12].copy_from_slice(&submesh_h.to_be_bytes());
    d[0x0c..0x10].copy_from_slice(&0u32.to_be_bytes());
    d[0x10..0x14].copy_from_slice(&(cells_bytes as u32).to_be_bytes());
    d[0x18..0x1c].copy_from_slice(&1024u32.to_be_bytes());
    d[0x1c..0x20].copy_from_slice(&((act_off + act_bytes) as u32).to_be_bytes());
    d[0x24..0x28].copy_from_slice(&2u32.to_be_bytes());
    d[0x28..0x2c].copy_from_slice(&(pal_off as u32).to_be_bytes());
    d[0x2c..0x30].copy_from_slice(&(pal_bytes as u32).to_be_bytes());
    d[0x34..0x38].copy_from_slice(&1u32.to_be_bytes());
    d[0x38..0x3c].copy_from_slice(&(mkr_off as u32).to_be_bytes());
    d[0x3c..0x40].copy_from_slice(&(mkr_bytes as u32).to_be_bytes());
    d[0x80..0x84].copy_from_slice(&1u32.to_be_bytes());
    d[0x84..0x88].copy_from_slice(&(act_off as u32).to_be_bytes());
    d[0x88..0x8c].copy_from_slice(&(act_bytes as u32).to_be_bytes());
    d[0x98..0x9c].copy_from_slice(b"01om");

    for i in 0..(cw * ch) {
        let off = 1024 + i * 8;
        d[off + 5] = 0x33;
        d[off + 6..off + 8].copy_from_slice(&(-1i16).to_be_bytes());
    }

    let p0 = 1024 + pal_off;
    d[p0..p0 + 2].copy_from_slice(&MarkerPaletteEntry::TYPE_UNIT.to_be_bytes());
    d[p0 + 4..p0 + 8].copy_from_slice(b"warr");

    let p1 = p0 + 32;
    d[p1..p1 + 2].copy_from_slice(&MarkerPaletteEntry::TYPE_WAYPOINT.to_be_bytes());
    d[p1 + 4..p1 + 8].copy_from_slice(&[0xff; 4]);

    let m0 = 1024 + mkr_off;
    d[m0 + 4..m0 + 6].copy_from_slice(&MarkerPaletteEntry::TYPE_UNIT.to_be_bytes());
    d[m0 + 6..m0 + 8].copy_from_slice(&0i16.to_be_bytes());
    d[m0 + 8..m0 + 10].copy_from_slice(&1000i16.to_be_bytes());
    d[m0 + 12..m0 + 16].copy_from_slice(&(4 * 1024i32).to_be_bytes());
    d[m0 + 16..m0 + 20].copy_from_slice(&(4 * 1024i32).to_be_bytes());

    d[1024 + act_off..1024 + act_off + act_bytes].fill(0x7e);
    d
}

#[test]
fn tfl_gor_landscape_overhead_and_mesh_end_to_end_round_trip() {
    let table = tfl_mesh_normal_table();
    for (idx, &[nx, ny, nz]) in table.iter().enumerate() {
        assert_eq!(
            quantize_tfl_mesh_normal(f32::from(nx), f32::from(ny), f32::from(nz)),
            idx as u8
        );
    }

    let template_land = synthetic_landscape_dot256(1, 1);
    let orig_tex = TerrainTexture::from_dot256(&template_land, 1, 1).unwrap();
    assert_eq!(orig_tex.albedo_rgba().len(), 256 * 256 * 4);
    assert_eq!(orig_tex.shaded_rgba().len(), 256 * 256 * 4);

    let donor = [[12u8, 88, 44], [190, 175, 130]];
    let mut painted_rgb = Vec::with_capacity(256 * 256 * 3);
    for y in 0..256u32 {
        for x in 0..256u32 {
            let c = if (64..192).contains(&x) && (64..192).contains(&y) {
                [12, 88, 44]
            } else {
                [(x / 4) as u8 + 20, (y / 4) as u8 + 30, 50]
            };
            painted_rgb.extend_from_slice(&c);
        }
    }
    let (pal16, indices) = quantize_albedo_to_palette(&painted_rgb, 64, &donor);
    let mut palette16 = [[0u16; 3]; 256];
    palette16[..pal16.len()].copy_from_slice(&pal16);
    let shadow_map: Vec<u8> = (0..256 * 256).map(|i| (128 + (i % 100)) as u8).collect();
    let new_tex = TerrainTexture {
        width: 256,
        height: 256,
        color_index: indices.clone(),
        shadow_map: shadow_map.clone(),
        palette16,
        color_count: pal16.len(),
        blood_remap: None,
    };
    let encoded_land = new_tex.encode_into_dot256(&template_land, 1, 1).unwrap();
    let rt_land = TerrainTexture::from_dot256(&encoded_land, 1, 1).unwrap();
    assert_eq!(rt_land.color_index, indices);
    assert_eq!(rt_land.shadow_map, shadow_map);
    assert_eq!(rt_land.color_count, pal16.len());

    let template_oh = synthetic_overhead_dot256(32, 32);
    let (ow, oh, _) = export_overhead_dot256_rgba(&template_oh).unwrap();
    assert_eq!((ow, oh), (32, 32));
    let mut custom_oh = Vec::with_capacity(40 * 30 * 4);
    for y in 0..30u16 {
        for x in 0..40u16 {
            custom_oh.extend_from_slice(&[((x / 3) * 15) as u8, ((y / 2) * 15) as u8, 120, 255]);
        }
    }
    let encoded_oh = replace_overhead_dot256_rgba(&template_oh, 40, 30, &custom_oh).unwrap();
    let (got_ow, got_oh, got_rgba) = export_overhead_dot256_rgba(&encoded_oh).unwrap();
    assert_eq!((got_ow, got_oh), (40, 30));
    assert_eq!(got_rgba, custom_oh);
    let parsed_oh = CollectionTag::from_bytes(&encoded_oh).unwrap();
    assert!(
        parsed_oh.frames[0]
            .pixels
            .iter()
            .all(|&idx| (idx as usize) <= OVERHEAD_MAX_OPAQUE_COLORS)
    );

    let mut gradient_oh = Vec::with_capacity(40 * 30 * 4);
    for y in 0..30u16 {
        for x in 0..40u16 {
            gradient_oh.extend_from_slice(&[(x * 5) as u8, (y * 7) as u8, 120, 255]);
        }
    }
    let quantized_oh = replace_overhead_dot256_rgba(&template_oh, 40, 30, &gradient_oh).unwrap();
    let (_, _, quantized_rgba) = export_overhead_dot256_rgba(&quantized_oh).unwrap();
    let reimported_oh =
        replace_overhead_dot256_rgba(&template_oh, 40, 30, &quantized_rgba).unwrap();
    let (_, _, reimported_rgba) = export_overhead_dot256_rgba(&reimported_oh).unwrap();
    assert_eq!(reimported_rgba, quantized_rgba);

    let template_mesh = synthetic_tfl_mesh(1, 1);
    let mut heights = vec![120i16; 16 * 16];
    let mut water_mask = vec![false; 256 * 256];
    for cy in 4..10usize {
        for cx in 4..10usize {
            heights[cy * 16 + cx] = -300;
            for sy in 0..16usize {
                for sx in 0..16usize {
                    water_mask[(cy * 16 + sy) * 256 + (cx * 16 + sx)] = true;
                }
            }
        }
    }
    let extras = [
        TflExtraMarker::ambient_sound(FourCC(*b"amb1"), 5 * 1024, 5 * 1024, None),
        TflExtraMarker::ambient_sound(FourCC(*b"amb2"), 8 * 1024, 8 * 1024, Some(64)),
    ];
    let patched_mesh = patch_tfl_mesh_bytes(
        &template_mesh,
        &TflMeshPatch {
            cell_heights: Some(&heights),
            recompute_normals: true,
            water_pixels: Some(&water_mask),
            water_terrain_nibble: Some(0),
            narration_text_tag: Some(Some(FourCC(*b"01tx"))),
            ambient_sound_overrides: &[],
            extra_markers: &extras,
        },
    )
    .unwrap();

    let u32_be = |b: &[u8], o: usize| u32::from_be_bytes(b[o..o + 4].try_into().unwrap());
    assert_eq!(u32_be(&patched_mesh, 0x28), 16 * 16 * 8);
    assert_eq!(
        &patched_mesh[1024 + (16 * 16 * 8 + 64 + 64)..1024 + (16 * 16 * 8 + 64 + 64 + 64)],
        &[0x7eu8; 64],
        "map_actions bytes stayed intact at original offset"
    );
    let (cov_words, cov_rows) = decode_tfl_media_coverage_rows(&patched_mesh, 16, 16).unwrap();
    assert_eq!(cov_rows.len(), 256);
    assert!(!cov_words.is_empty());

    let mesh_after = TflMesh::from_bytes(&patched_mesh).unwrap();
    assert_eq!(
        mesh_after.palettes[0].marker_type,
        MarkerPaletteEntry::TYPE_UNIT,
        "unit palette slot was never overwritten"
    );
    assert_eq!(mesh_after.markers.len(), 3);
    assert_eq!(mesh_after.cell_at(6, 6).unwrap().byte_5, 0x00);
    assert_eq!(mesh_after.cell_at(2, 2).unwrap().byte_5, 0x33);

    let narration_bytes = pack_tfl_text_tag(b"October 14\r\nThe march begins.\n");
    let gor_bytes = write_gor(
        "test_campaign.gor",
        0,
        None,
        &[
            GorTagEntry::new(
                "01 landscape",
                FourCC(*b".256"),
                FourCC(*b"01la"),
                TFL_COLLECTION_VERSION,
                encoded_land,
            ),
            GorTagEntry::new(
                "01 overhead",
                FourCC(*b".256"),
                FourCC(*b"01om"),
                TFL_COLLECTION_VERSION,
                encoded_oh,
            ),
            GorTagEntry::new(
                "01 level",
                FourCC(*b"mesh"),
                FourCC(*b"01me"),
                TFL_MESH_VERSION,
                patched_mesh,
            ),
            GorTagEntry::new(
                "01 narration",
                FourCC(*b"text"),
                FourCC(*b"01tx"),
                TFL_STRING_VERSION,
                narration_bytes,
            ),
        ],
    )
    .unwrap();

    let (gor_hdr, gor_dir) = read_gor_directory(&mut Cursor::new(&gor_bytes))
        .unwrap()
        .unwrap();
    assert!(gor_hdr.is_valid_external_plugin(gor_bytes.len() as u64));
    assert!(gor_hdr.holds_its_data(&gor_dir));
    assert_eq!(gor_dir[0].offset, GorHeader::DATA_START);

    let vfs = MemoryVfs::new();
    vfs.insert("tags/plugins/test_campaign.gor", gor_bytes);
    let archive = TagArchive::open(&vfs, "tags/plugins/test_campaign.gor").unwrap();
    assert_eq!(archive.format(), ArchiveFormat::TflGor);
    assert_eq!(archive.tag_count(), 4);
    let text_entry = archive
        .find_tag_by_id(FourCC(*b"text"), FourCC(*b"01tx"))
        .unwrap();
    let loaded_text = tfl_text(
        FourCC(*b"01tx"),
        text_entry.header.version as u16,
        &archive.get_tag_data(text_entry).unwrap(),
    )
    .unwrap();
    assert_eq!(loaded_text, b"October 14\rThe march begins.\r");
}
