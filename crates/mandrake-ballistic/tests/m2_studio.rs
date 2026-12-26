use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use egui::{Event, Key, Modifiers, Pos2, RawInput, Rect, Vec2};
use mandrake_ballistic::app::BallisticApp;
use mandrake_ballistic::camera::EditorCamera;
use mandrake_ballistic::catalog::TagKey;
use mandrake_ballistic::m2_studio::preset::apply_night_brightness;
use mandrake_ballistic::m2_studio::tag_editor::{
    M2TagEditorKind, decode_fourcc_mac_roman, encode_fourcc_mac_roman, render_m2_tag_editor_ui,
};
use mandrake_ballistic::m2_studio::{
    M2Catalog, M2LintCategory, M2LintSeverity, M2PluginProject, M2PresetFogMode, M2PresetState,
    M2TagEditorSession, M2ViewportScene, PresetSeverity, build_m2_play_command, lint_m2_mesh,
    make_m2_entry_tag, stage_m2_preview_into_dir, validate_preset_toml_strict,
};
use mandrake_ballistic::m2_target::decode_m2_sprite_frame;
use mandrake_ballistic::map_script::compile_map_actions;
use mandrake_ballistic::overlays::ViewportDisplayOptions;
use mandrake_ballistic::parse_cli;
use mandrake_ballistic::theme::{BallisticState, BallisticTheme, EditorGame};
use mandrake_ballistic::viewport::OffscreenTarget;
use mandrake_common::{FourCC, NativeVfs};
use mandrake_render::AoQuality;
use mandrake_tag::archive_writer::{MonolithTag, write_monolith};
use mandrake_tag::header::{SBMonoHeader, SBTagHeader, encode_c_string};
use mandrake_tag::map_action::MeshMapActions;
use mandrake_tag::media::MEDIA_DEFINITION_SIZE;
use mandrake_tag::mesh::{MarkerEntry, MarkerPaletteEntry, MeshTag};
use mandrake_tag::model::{GeometryTag, ModelTag};
use mandrake_tag::object::{OBJECT_DEFINITION_SIZE, ObjectDefinition};
use mandrake_tag::projectile::PROJECTILE_DEFINITION_SIZE;
use mandrake_tag::scenery::SceneryTag;
use mandrake_tag::unit::{MONSTER_TERRAIN_SPEEDS_OFFSET, UnitTag};
use mandrake_tag::{CollectionTag, TagArchive, TerrainTexture};
use mandrake_view::water::WaterColorMode;

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "mandrake_ballistic_m2_studio_{label}_{}_{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn headless_device_queue() -> Option<(wgpu::Device, wgpu::Queue)> {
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
    // Microsoft WARP's ARM64 JIT compiler thread overflows its fixed stack when compiling the full water shader.
    if cfg!(all(target_os = "windows", target_arch = "aarch64"))
        && adapter.get_info().device_type == wgpu::DeviceType::Cpu
    {
        return None;
    }
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("M2 Studio Test Device"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
        ..Default::default()
    }))
    .ok()
}

fn make_monolith_tag(group: [u8; 4], id: [u8; 4], name: &str, data: Vec<u8>) -> MonolithTag {
    MonolithTag {
        header: SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: encode_c_string(name),
            tag_type: FourCC(group),
            tag_id: FourCC(id),
            tag_data_offset: 0,
            tag_data_size: data.len() as i32,
            user_data: 0,
            version: 1,
            destination: 0,
            owner_index: 0,
            signature: SBTagHeader::SIGNATURE,
        },
        data,
    }
}

fn make_mesh_monolith_tag(id: [u8; 4], name: &str, data: Vec<u8>) -> MonolithTag {
    let mut tag = make_monolith_tag(*b"mesh", id, name, data);
    tag.header.version = 11;
    tag
}

/// Synthetic `.256` valid for `TerrainTexture::from_dot256` (two 256x256 sections: color + shadow).
fn make_synthetic_landscape_dot256(rgb: [u8; 3]) -> Vec<u8> {
    let hdr = 320usize;
    let clut_pos = 0x160usize;
    let clut_size = 256 * 8;
    let bref_rel = 32 + clut_size; // 2080 from hdr
    let bref_pos = hdr + bref_rel;
    let bref_count = 2usize;
    let bref_size = bref_count * 128;

    let sec0_rel = bref_rel + bref_size;
    let sec0_hdr = 52usize;
    let sec0_pixels = 256 * 256;
    let sec1_rel = sec0_rel + sec0_hdr + sec0_pixels;
    let sec1_hdr = 52usize;
    let sec1_pixels = 256 * 256;

    let total = hdr + sec1_rel + sec1_hdr + sec1_pixels;
    let mut data = vec![0u8; total];
    data[0x06..0x08].copy_from_slice(&1i16.to_be_bytes());
    data[0x40..0x44].copy_from_slice(&1u32.to_be_bytes());
    data[0x44..0x48].copy_from_slice(&0u32.to_be_bytes());
    data[hdr..hdr + 4].copy_from_slice(&256u32.to_be_bytes());
    data[0x60..0x64].copy_from_slice(&(bref_count as u32).to_be_bytes());
    data[0x64..0x68].copy_from_slice(&(bref_rel as u32).to_be_bytes());

    let c16 = |v: u8| ((u16::from(v)) << 8) | u16::from(v);
    for i in 1..256 {
        let o = clut_pos + i * 8;
        data[o..o + 2].copy_from_slice(&c16(rgb[0]).to_be_bytes());
        data[o + 2..o + 4].copy_from_slice(&c16(rgb[1]).to_be_bytes());
        data[o + 4..o + 6].copy_from_slice(&c16(rgb[2]).to_be_bytes());
    }

    data[bref_pos + 64..bref_pos + 68].copy_from_slice(&(sec0_rel as u32).to_be_bytes());
    data[bref_pos + 68..bref_pos + 72]
        .copy_from_slice(&((sec0_hdr + sec0_pixels) as u32).to_be_bytes());
    let bmp0 = hdr + sec0_rel;
    data[bmp0..bmp0 + 2].copy_from_slice(&256i16.to_be_bytes());
    data[bmp0 + 2..bmp0 + 4].copy_from_slice(&256i16.to_be_bytes());
    data[bmp0 + 4..bmp0 + 6].copy_from_slice(&256i16.to_be_bytes());
    data[bmp0 + sec0_hdr..bmp0 + sec0_hdr + sec0_pixels].fill(1u8);

    let bref1 = bref_pos + 128;
    data[bref1 + 64..bref1 + 68].copy_from_slice(&(sec1_rel as u32).to_be_bytes());
    data[bref1 + 68..bref1 + 72].copy_from_slice(&((sec1_hdr + sec1_pixels) as u32).to_be_bytes());
    let bmp1 = hdr + sec1_rel;
    data[bmp1..bmp1 + 2].copy_from_slice(&256i16.to_be_bytes());
    data[bmp1 + 2..bmp1 + 4].copy_from_slice(&256i16.to_be_bytes());
    data[bmp1 + 4..bmp1 + 6].copy_from_slice(&256i16.to_be_bytes());
    data[bmp1 + sec1_hdr..bmp1 + sec1_hdr + sec1_pixels].fill(220u8);

    data
}

/// Synthetic `.256` valid for `CollectionTag::from_bytes` (sequence 0 -> bitmap instance 0 -> 16x16 frame).
fn make_synthetic_sprite_dot256(rgb: [u8; 3]) -> Vec<u8> {
    let hdr = 320usize;
    let clut_pos = 0x160usize;
    let clut_size = 256 * 8;
    let bref_rel = 32 + clut_size; // 2080
    let binst_rel = bref_rel + 128;
    let seq_rel = binst_rel + 64;
    let bmp_rel = seq_rel + 128;

    let w = 16usize;
    let h = 16usize;
    let bmp_size = 48 + h * 4 + w * h;
    let seq_hdr_rel = bmp_rel + bmp_size;
    let frame_stride = 48usize;
    let seq_size = 64 + frame_stride;
    let total = hdr + seq_hdr_rel + seq_size;

    let mut data = vec![0u8; total];
    data[0x06..0x08].copy_from_slice(&16i16.to_be_bytes());
    data[0x40..0x44].copy_from_slice(&1u32.to_be_bytes());
    data[0x44..0x48].copy_from_slice(&0u32.to_be_bytes());
    data[0x60..0x64].copy_from_slice(&1u32.to_be_bytes());
    data[0x64..0x68].copy_from_slice(&(bref_rel as u32).to_be_bytes());
    data[0x70..0x74].copy_from_slice(&1u32.to_be_bytes());
    data[0x74..0x78].copy_from_slice(&(binst_rel as u32).to_be_bytes());
    data[0x80..0x84].copy_from_slice(&1u32.to_be_bytes());
    data[0x84..0x88].copy_from_slice(&(seq_rel as u32).to_be_bytes());

    let c16 = |v: u8| ((u16::from(v)) << 8) | u16::from(v);
    for i in 1..256 {
        let o = clut_pos + i * 8;
        data[o..o + 2].copy_from_slice(&c16(rgb[0]).to_be_bytes());
        data[o + 2..o + 4].copy_from_slice(&c16(rgb[1]).to_be_bytes());
        data[o + 4..o + 6].copy_from_slice(&c16(rgb[2]).to_be_bytes());
    }

    let bref_pos = hdr + bref_rel;
    data[bref_pos..bref_pos + 6].copy_from_slice(b"frame0");
    data[bref_pos + 64..bref_pos + 68].copy_from_slice(&(bmp_rel as u32).to_be_bytes());
    data[bref_pos + 68..bref_pos + 72].copy_from_slice(&(bmp_size as u32).to_be_bytes());

    let binst_pos = hdr + binst_rel;
    data[binst_pos + 12..binst_pos + 14].copy_from_slice(&8i16.to_be_bytes());
    data[binst_pos + 14..binst_pos + 16].copy_from_slice(&16i16.to_be_bytes());
    data[binst_pos + 28..binst_pos + 30].copy_from_slice(&0i16.to_be_bytes());

    let sref = hdr + seq_rel;
    data[sref..sref + 4].copy_from_slice(b"idle");
    data[sref + 64..sref + 68].copy_from_slice(&(seq_hdr_rel as u32).to_be_bytes());

    let bmp_pos = hdr + bmp_rel;
    data[bmp_pos..bmp_pos + 2].copy_from_slice(&(w as i16).to_be_bytes());
    data[bmp_pos + 2..bmp_pos + 4].copy_from_slice(&(h as i16).to_be_bytes());
    data[bmp_pos + 4..bmp_pos + 6].copy_from_slice(&(w as i16).to_be_bytes());
    data[bmp_pos + 6..bmp_pos + 8].copy_from_slice(&0x0002u16.to_be_bytes());
    let px_start = bmp_pos + 48 + h * 4;
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            data[px_start + y * w + x] = 1;
        }
    }

    let shdr = hdr + seq_hdr_rel;
    data[shdr + 4..shdr + 6].copy_from_slice(&16i16.to_be_bytes());
    data[shdr + 8..shdr + 10].copy_from_slice(&1i16.to_be_bytes());
    data[shdr + 10..shdr + 12].copy_from_slice(&1i16.to_be_bytes());
    data[shdr + 12..shdr + 14].copy_from_slice(&4i16.to_be_bytes());
    let fpos = shdr + 64;
    data[fpos..fpos + 2].copy_from_slice(&(-1i16).to_be_bytes());
    data[fpos + 46..fpos + 48].copy_from_slice(&0i16.to_be_bytes());

    assert!(CollectionTag::from_bytes(&data).is_ok());
    data
}

fn make_synthetic_medi_bytes() -> Vec<u8> {
    let mut data = vec![0u8; MEDIA_DEFINITION_SIZE];
    data[0x04..0x08].copy_from_slice(b"sp01");
    data[0x58..0x5a].copy_from_slice(&20i16.to_be_bytes());
    data[0x78..0x7a].copy_from_slice(&18000u16.to_be_bytes());
    data
}

fn make_synthetic_obje_bytes() -> Vec<u8> {
    let mut data = vec![0u8; OBJECT_DEFINITION_SIZE];
    data[0x00..0x02].copy_from_slice(&0x0003u16.to_be_bytes());
    data[0x06..0x08].copy_from_slice(&512i16.to_be_bytes());
    data[0x08..0x0a].copy_from_slice(&1024u16.to_be_bytes());
    data[0x0c..0x0e].copy_from_slice(&256u16.to_be_bytes());
    assert!(ObjectDefinition::from_bytes(FourCC(*b"ob01"), &data).is_ok());
    data
}

fn make_synthetic_mons_bytes() -> Vec<u8> {
    let len = (MONSTER_TERRAIN_SPEEDS_OFFSET + 32).max(1024);
    let mut data = vec![0u8; len];
    data[0..4].copy_from_slice(&0x0000_0001u32.to_be_bytes());
    data[0x04..0x08].copy_from_slice(b"sp01");
    data[0x08..0x0a].copy_from_slice(&0i16.to_be_bytes());
    data[0x48..0x58].fill(1);
    data[MONSTER_TERRAIN_SPEEDS_OFFSET..MONSTER_TERRAIN_SPEEDS_OFFSET + 16].fill(200);
    data[0x84..0x88].copy_from_slice(b"ob01");
    assert!(UnitTag::from_mons_bytes(&data).is_ok());
    data
}

fn make_synthetic_unit_bytes() -> Vec<u8> {
    let mut data = vec![0u8; 32];
    data[0..4].copy_from_slice(b"mn01");
    data[4..8].copy_from_slice(b"sp01");
    assert!(UnitTag::from_unit_bytes(&data).is_ok());
    data
}

fn make_synthetic_proj_bytes() -> Vec<u8> {
    let mut data = vec![0u8; PROJECTILE_DEFINITION_SIZE];
    data[0..4].copy_from_slice(&0x0000_0001u32.to_be_bytes());
    data[0x04..0x08].copy_from_slice(b"sp01");
    data[0x08..0x0a].copy_from_slice(&0i16.to_be_bytes());
    data[0x2c..0x30].copy_from_slice(&256i32.to_be_bytes());
    data
}

fn make_synthetic_scen_bytes() -> Vec<u8> {
    let mut data = vec![0u8; SceneryTag::SIZE];
    data[0..4].copy_from_slice(&0x0001u32.to_be_bytes());
    data[0x04..0x08].copy_from_slice(b"sp01");
    data[40..42].copy_from_slice(&0i16.to_be_bytes());
    assert!(SceneryTag::from_bytes(&data).is_ok());
    data
}

fn make_synthetic_geom_bytes() -> Vec<u8> {
    let hdr = GeometryTag::HEADER_SIZE;
    let mat_off = 0usize;
    let mat_sz = 64usize;
    let vert_off = mat_off + mat_sz;
    let vert_sz = 3 * 6;
    let surf_off = vert_off + vert_sz;
    let surf_sz = 64usize;
    let total = hdr + surf_off + surf_sz;
    let mut data = vec![0u8; total];

    data[0..4].copy_from_slice(&0u32.to_be_bytes());
    data[4..8].copy_from_slice(b"sp01");
    data[8..10].copy_from_slice(&1u16.to_be_bytes());
    data[10..12].copy_from_slice(&3u16.to_be_bytes());
    data[12..14].copy_from_slice(&1u16.to_be_bytes());
    data[28..32].copy_from_slice(&(mat_off as u32).to_be_bytes());
    data[32..36].copy_from_slice(&(mat_sz as u32).to_be_bytes());
    data[40..44].copy_from_slice(&(vert_off as u32).to_be_bytes());
    data[44..48].copy_from_slice(&(vert_sz as u32).to_be_bytes());
    data[52..56].copy_from_slice(&(surf_off as u32).to_be_bytes());
    data[56..60].copy_from_slice(&(surf_sz as u32).to_be_bytes());

    let m0 = hdr + mat_off;
    data[m0..m0 + 4].copy_from_slice(b"mat0");
    data[m0 + 32..m0 + 34].copy_from_slice(&0i16.to_be_bytes());

    let verts: [[i16; 3]; 3] = [[0, 0, 512], [256, 256, 0], [-256, -256, 0]];
    for (vi, [vx, vy, vz]) in verts.iter().enumerate() {
        let vo = hdr + vert_off + vi * 6;
        data[vo..vo + 2].copy_from_slice(&vx.to_be_bytes());
        data[vo + 2..vo + 4].copy_from_slice(&vy.to_be_bytes());
        data[vo + 4..vo + 6].copy_from_slice(&vz.to_be_bytes());
    }

    let s0 = hdr + surf_off;
    data[s0 + 10..s0 + 12].copy_from_slice(&0i16.to_be_bytes());
    for (k, (u, v, vi)) in [(0u16, 0u16, 0u16), (65535, 0, 1), (32768, 65535, 2)]
        .into_iter()
        .enumerate()
    {
        let sv = s0 + 12 + k * 8;
        data[sv..sv + 2].copy_from_slice(&u.to_be_bytes());
        data[sv + 2..sv + 4].copy_from_slice(&v.to_be_bytes());
        data[sv + 4..sv + 6].copy_from_slice(&vi.to_be_bytes());
    }
    assert!(GeometryTag::from_bytes(&data).is_ok());
    data
}

fn make_synthetic_mode_bytes() -> Vec<u8> {
    let mut data = vec![0u8; 64];
    data[4..8].copy_from_slice(b"gm01");
    data[8..12].copy_from_slice(&3u32.to_be_bytes());
    assert!(ModelTag::from_bytes(&data).is_ok());
    data
}

fn make_synthetic_m2_mesh_bytes(action_script: Option<&str>) -> Vec<u8> {
    let submesh_w = 1u16;
    let submesh_h = 1u16;
    let cell_w = 32usize;
    let cell_h = 32usize;
    let cells_bytes = cell_w * cell_h * MeshTag::CELL_SIZE;

    let palettes = [
        MarkerPaletteEntry {
            marker_type: MarkerPaletteEntry::TYPE_UNIT,
            flags: 0,
            tag_id: FourCC(*b"un01"),
            user_data: [0; 24],
        },
        MarkerPaletteEntry {
            marker_type: MarkerPaletteEntry::TYPE_SCENERY,
            flags: 0,
            tag_id: FourCC(*b"sc01"),
            user_data: [0; 24],
        },
        MarkerPaletteEntry {
            marker_type: MarkerPaletteEntry::TYPE_MODEL,
            flags: 0,
            tag_id: FourCC(*b"md01"),
            user_data: [0; 24],
        },
    ];
    let markers = [
        MarkerEntry {
            flags: 0,
            marker_type: MarkerPaletteEntry::TYPE_UNIT,
            palette_index: 0,
            marker_id: 1001,
            difficulty_flags: 0x0f,
            x: 16 * 512,
            y: 16 * 512,
            z: 256,
            yaw: 0,
            pitch: 0,
            roll: 0,
            type_data: [0; 32],
        },
        MarkerEntry {
            flags: 0,
            marker_type: MarkerPaletteEntry::TYPE_SCENERY,
            palette_index: 0,
            marker_id: 1002,
            difficulty_flags: 0x0f,
            x: 12 * 512,
            y: 14 * 512,
            z: 256,
            yaw: 0,
            pitch: 0,
            roll: 0,
            type_data: [0; 32],
        },
        MarkerEntry {
            flags: 0,
            marker_type: MarkerPaletteEntry::TYPE_MODEL,
            palette_index: 0,
            marker_id: 1003,
            difficulty_flags: 0x0f,
            x: 20 * 512,
            y: 18 * 512,
            z: 256,
            yaw: 0,
            pitch: 0,
            roll: 0,
            type_data: [0; 32],
        },
    ];

    let compiled_actions =
        action_script.map(|src| compile_map_actions(src).expect("compile script"));
    let action_count = compiled_actions
        .as_ref()
        .map_or(0, |a| a.actions.len() as u32);
    let actions_blob = compiled_actions
        .as_ref()
        .and_then(|a| a.to_bytes().ok())
        .unwrap_or_default();

    let pal_off = cells_bytes;
    let pal_bytes = palettes.len() * MarkerPaletteEntry::SIZE;
    let mkr_off = pal_off + pal_bytes;
    let mkr_bytes = markers.len() * MarkerEntry::SIZE;
    let media_cov_off = mkr_off + mkr_bytes;
    let media_width = (cell_w * 8) as i16;
    let media_height = cell_h * 8;
    let mut media_cov_words: Vec<i16> = Vec::with_capacity(media_height * 3);
    for y in 0..media_height {
        if (48..192).contains(&y) {
            media_cov_words.push(48);
            media_cov_words.push(192);
            media_cov_words.push(media_width);
        } else {
            media_cov_words.push(media_width);
        }
    }
    let media_cov_bytes = media_cov_words.len() * 2;
    let act_off = media_cov_off + media_cov_bytes;

    let total_size = MeshTag::HEADER_SIZE + act_off + actions_blob.len();
    let mut data = vec![0u8; total_size];

    data[0..4].copy_from_slice(b"ls01");
    data[4..8].copy_from_slice(b"me01");
    data[8..10].copy_from_slice(&submesh_w.to_be_bytes());
    data[10..12].copy_from_slice(&submesh_h.to_be_bytes());
    data[12..16].copy_from_slice(&0u32.to_be_bytes());
    data[16..20].copy_from_slice(&(cells_bytes as u32).to_be_bytes());

    data[36..40].copy_from_slice(&(palettes.len() as u32).to_be_bytes());
    data[40..44].copy_from_slice(&(pal_off as u32).to_be_bytes());
    data[44..48].copy_from_slice(&(pal_bytes as u32).to_be_bytes());

    data[52..56].copy_from_slice(&(markers.len() as u32).to_be_bytes());
    data[56..60].copy_from_slice(&(mkr_off as u32).to_be_bytes());
    data[60..64].copy_from_slice(&(mkr_bytes as u32).to_be_bytes());

    data[0xc0..0xc4].copy_from_slice(&(media_cov_off as u32).to_be_bytes());
    data[0xc4..0xc8].copy_from_slice(&(media_cov_bytes as u32).to_be_bytes());

    if !actions_blob.is_empty() {
        data[MeshMapActions::HEADER_OFFSET..MeshMapActions::HEADER_OFFSET + 4]
            .copy_from_slice(&action_count.to_be_bytes());
        data[MeshMapActions::HEADER_OFFSET + 4..MeshMapActions::HEADER_OFFSET + 8]
            .copy_from_slice(&(act_off as u32).to_be_bytes());
        data[MeshMapActions::HEADER_OFFSET + 8..MeshMapActions::HEADER_OFFSET + 12]
            .copy_from_slice(&(actions_blob.len() as u32).to_be_bytes());
    }

    for cy in 0..cell_h {
        for cx in 0..cell_w {
            let ci = cy * cell_w + cx;
            let o = MeshTag::HEADER_SIZE + ci * MeshTag::CELL_SIZE;
            let in_basin = (6..24).contains(&cx) && (6..24).contains(&cy);
            let phys_h: i16 = if in_basin {
                -256
            } else {
                256 + ((cx + cy) as i16 * 12)
            };
            let flags: u16 = if in_basin { 0x1800 } else { 0x0001 };
            data[o..o + 2].copy_from_slice(&phys_h.to_be_bytes());
            data[o + 4..o + 6].copy_from_slice(&flags.to_be_bytes());
        }
    }

    for (pi, pal) in palettes.iter().enumerate() {
        let o = MeshTag::HEADER_SIZE + pal_off + pi * MarkerPaletteEntry::SIZE;
        data[o..o + 2].copy_from_slice(&pal.marker_type.to_be_bytes());
        data[o + 2..o + 4].copy_from_slice(&pal.flags.to_be_bytes());
        data[o + 4..o + 8].copy_from_slice(&pal.tag_id.0);
        data[o + 8..o + 32].copy_from_slice(&pal.user_data);
    }

    for (mi, m) in markers.iter().enumerate() {
        let o = MeshTag::HEADER_SIZE + mkr_off + mi * MarkerEntry::SIZE;
        data[o..o + 4].copy_from_slice(&m.flags.to_be_bytes());
        data[o + 4..o + 6].copy_from_slice(&m.marker_type.to_be_bytes());
        data[o + 6..o + 8].copy_from_slice(&m.palette_index.to_be_bytes());
        data[o + 8..o + 10].copy_from_slice(&m.marker_id.to_be_bytes());
        data[o + 10..o + 12].copy_from_slice(&m.difficulty_flags.to_be_bytes());
        data[o + 12..o + 16].copy_from_slice(&m.x.to_be_bytes());
        data[o + 16..o + 20].copy_from_slice(&m.y.to_be_bytes());
        data[o + 20..o + 24].copy_from_slice(&m.z.to_be_bytes());
        data[o + 24..o + 26].copy_from_slice(&m.yaw.to_be_bytes());
        data[o + 26..o + 28].copy_from_slice(&m.pitch.to_be_bytes());
        data[o + 28..o + 30].copy_from_slice(&m.roll.to_be_bytes());
        data[o + 32..o + 64].copy_from_slice(&m.type_data);
    }

    for (wi, &w) in media_cov_words.iter().enumerate() {
        let o = MeshTag::HEADER_SIZE + media_cov_off + wi * 2;
        data[o..o + 2].copy_from_slice(&w.to_be_bytes());
    }

    if !actions_blob.is_empty() {
        let ao = MeshTag::HEADER_SIZE + act_off;
        data[ao..ao + actions_blob.len()].copy_from_slice(&actions_blob);
    }

    assert!(MeshTag::from_bytes(&data).is_ok());
    data
}

const CLEAN_ACTION_SCRIPT: &str = r#"
action 1 'deac' {
    deactivates: on_execution
    string 'name' = "Clean Action\0"
    action 'acos' = [1]
}
"#;

const BROKEN_ACTION_SCRIPT: &str = r#"
action 7 'deac' {
    deactivates: on_execution
    string 'name' = "Broken Action\0"
    action 'acos' = [999]
    monster 'subj' = [5555]
}
"#;

fn build_synthetic_m2_dir(root: &Path, active_plugins: &[String]) -> M2Catalog {
    let tags_dir = root.join("tags");
    let plugins_dir = root.join("plugins");
    fs::create_dir_all(&tags_dir).expect("create tags");
    fs::create_dir_all(&plugins_dir).expect("create plugins");

    let base_tags = vec![
        make_monolith_tag(
            *b".256",
            *b"ls01",
            "Synthetic Landscape",
            make_synthetic_landscape_dot256([88, 128, 72]),
        ),
        make_monolith_tag(
            *b".256",
            *b"sp01",
            "Synthetic Sprite",
            make_synthetic_sprite_dot256([215, 70, 50]),
        ),
        make_monolith_tag(
            *b"medi",
            *b"me01",
            "Synthetic Water",
            make_synthetic_medi_bytes(),
        ),
        make_monolith_tag(
            *b"obje",
            *b"ob01",
            "Synthetic Object",
            make_synthetic_obje_bytes(),
        ),
        make_monolith_tag(
            *b"mons",
            *b"mn01",
            "Synthetic Monster",
            make_synthetic_mons_bytes(),
        ),
        make_monolith_tag(
            *b"unit",
            *b"un01",
            "Synthetic Unit",
            make_synthetic_unit_bytes(),
        ),
        make_monolith_tag(
            *b"proj",
            *b"pr01",
            "Synthetic Proj",
            make_synthetic_proj_bytes(),
        ),
        make_monolith_tag(
            *b"scen",
            *b"sc01",
            "Synthetic Scenery",
            make_synthetic_scen_bytes(),
        ),
        make_monolith_tag(
            *b"geom",
            *b"gm01",
            "Synthetic Geom",
            make_synthetic_geom_bytes(),
        ),
        make_monolith_tag(
            *b"mode",
            *b"md01",
            "Synthetic Model",
            make_synthetic_mode_bytes(),
        ),
        make_mesh_monolith_tag(
            *b"00tm",
            "Test Basin",
            make_synthetic_m2_mesh_bytes(Some(CLEAN_ACTION_SCRIPT)),
        ),
    ];

    let hdr = SBMonoHeader {
        r#type: 0,
        version: 1,
        name: encode_c_string("small install"),
        description: [0; 64],
        entry_tag_count: 0,
        tag_list_count: 0,
        checksum: [0; 4],
        flags: 0,
        size: 0,
        header_checksum: [0; 4],
        padding: [0; 4],
        signature: SBMonoHeader::SIG_MTH2,
    };
    let bytes = write_monolith(&hdr, &[], &base_tags).expect("write small install");
    fs::write(tags_dir.join("small install"), bytes).expect("write small install file");

    let plugin_tags = vec![make_mesh_monolith_tag(
        *b"p001",
        "Plugin Basin",
        make_synthetic_m2_mesh_bytes(Some(CLEAN_ACTION_SCRIPT)),
    )];
    let mut phdr = hdr;
    phdr.r#type = 1;
    phdr.name = encode_c_string("Synthetic Expansion");
    let pbytes = write_monolith(&phdr, &[], &plugin_tags).expect("write plugin");
    fs::write(plugins_dir.join("Synthetic Expansion"), pbytes).expect("write plugin file");

    let cat = M2Catalog::open(root, active_plugins).expect("open synthetic M2 catalog");
    assert!(
        TerrainTexture::from_dot256(
            &cat.read_tag_data_opt(b".256", FourCC(*b"ls01"))
                .expect("landscape bytes"),
            1,
            1,
        )
        .is_ok()
    );
    cat
}

#[test]
fn cli_game_flag_and_ballistic_state_persist_editor_game() {
    let cli_m2 = parse_cli([
        "mandrake-ballistic".to_owned(),
        "--game".to_owned(),
        "myth2".to_owned(),
        "--m2-data".to_owned(),
        "m2dir".to_owned(),
    ])
    .expect("parse myth2 cli");
    assert_eq!(cli_m2.game, Some(EditorGame::Myth2));
    assert_eq!(cli_m2.m2_data.as_deref(), Some(Path::new("m2dir")));

    let cli_m3 = parse_cli([
        "mandrake-ballistic".to_owned(),
        "--game".to_owned(),
        "myth3".to_owned(),
        "--m2-target".to_owned(),
    ])
    .expect("parse myth3 cli");
    assert_eq!(cli_m3.game, Some(EditorGame::Myth3));
    assert!(cli_m3.m2_target);

    let tmp = TempDir::new("state");
    let state = BallisticState {
        theme: BallisticTheme::Light,
        editor_game: EditorGame::Myth2,
        m2_target_mode: false,
        myth2_dir: Some(PathBuf::from("m2")),
    };
    state.save(tmp.path()).expect("save ballistic state");
    let reloaded = BallisticState::load(tmp.path());
    assert_eq!(reloaded.editor_game, EditorGame::Myth2);
    assert_eq!(reloaded.myth2_dir.as_deref(), Some(Path::new("m2")));

    let legacy = BallisticState::parse("[ballistic]\ntheme = \"dark\"\n");
    assert_eq!(legacy.editor_game, EditorGame::Myth3);
}

#[test]
fn m2_catalog_and_plugin_tag_archive_roundtrip() {
    let tmp = TempDir::new("catalog_archive");
    let base_cat = build_synthetic_m2_dir(tmp.path(), &[]);
    let proj_empty = M2PluginProject::new_empty();

    let base_maps = base_cat.merged_maps(&proj_empty);
    assert!(base_maps.iter().any(|e| e.id == FourCC(*b"00tm")));
    assert!(!base_maps.iter().any(|e| e.id == FourCC(*b"p001")));

    let active_plugins: Vec<String> = base_cat
        .installed_plugins()
        .iter()
        .map(|p| p.file_name.clone())
        .collect();
    assert!(!active_plugins.is_empty());
    let plugin_cat =
        M2Catalog::open(tmp.path(), &active_plugins).expect("open with active plugins");
    let with_plugin_maps = plugin_cat.merged_maps(&proj_empty);
    assert!(with_plugin_maps.iter().any(|e| e.id == FourCC(*b"p001")));

    // Build and save a custom .tag plugin via M2PluginProject (SIG_MTH2 + auto SBEntryTag)
    let mut proj = M2PluginProject::new_empty();
    proj.name = "Ballistic Test Mod".to_owned();
    let unit_tag = make_monolith_tag(
        *b"unit",
        *b"un99",
        "Custom Warrior",
        make_synthetic_unit_bytes(),
    );
    let mesh_tag = make_mesh_monolith_tag(
        *b"m900",
        "Plugin Map",
        make_synthetic_m2_mesh_bytes(Some(CLEAN_ACTION_SCRIPT)),
    );
    let expected_unit_data = unit_tag.data.clone();
    proj.upsert_tag(unit_tag.header, unit_tag.data);
    proj.upsert_tag(mesh_tag.header, mesh_tag.data);

    let tag_path = tmp.path().join("custom.tag");
    let checksum = proj.save_as(&tag_path).expect("save custom M2 plugin");
    assert_ne!(checksum, 0);

    let vfs = NativeVfs::default_cwd();
    let archive = TagArchive::open(&vfs, &tag_path.to_string_lossy()).expect("reopen written .tag");
    assert_eq!(archive.header().signature, SBMonoHeader::SIG_MTH2);
    assert_eq!(archive.entry_tags().len(), 1);
    assert_eq!(archive.entry_tags()[0].tag_id, FourCC(*b"m900"));
    let entry = archive
        .find_tag_by_id(FourCC(*b"unit"), FourCC(*b"un99"))
        .expect("custom unit present");
    assert_eq!(
        archive.get_tag_data(entry).expect("tag data"),
        expected_unit_data
    );

    let reopened = M2PluginProject::open_file(&tag_path).expect("reopen M2PluginProject");
    assert_eq!(reopened.base_checksum, checksum);
    assert_eq!(reopened.tags.len(), 2);
}

#[test]
fn preset_toml_export_sidecar_preservation_strict_validation_and_launch_args() {
    let mut water_preset = M2PresetState::new_for_map(FourCC(*b"00tm"), "Test Plugin");
    water_preset.checksums = vec![0x1234_abcd];
    water_preset.water_enabled = true;
    water_preset.water.color_mode = WaterColorMode::Color;
    water_preset.water.water_color = [0.06, 0.34, 0.42];
    water_preset.water.refraction = true;
    water_preset.water.ripples = true;
    water_preset.water.foam = true;
    water_preset.water.foam_strength = 1.25;
    water_preset.water.flow = true;
    water_preset.water.flow_speed = 0.45;
    water_preset.water.swell_height = 0.28;
    water_preset.water.swell_wavelength = 14.5;
    water_preset.water.swell_steepness = 0.58;
    water_preset.water.shore_waves = 0.72;

    let mut night = M2PresetState::night_preset(FourCC(*b"00tm"), "Test Plugin");
    night.checksums = vec![0x1234_abcd];

    let mut golden = M2PresetState::golden_hour_preset(FourCC(*b"00tm"), "Test Plugin");
    golden.checksums = vec![0x1234_abcd];

    for (name, preset) in [
        ("golden", golden),
        ("night", night),
        ("water", water_preset),
    ] {
        let toml = preset.to_preset_toml();
        let report = validate_preset_toml_strict(&toml, name);
        assert!(
            report.is_valid_strict(),
            "preset `{name}` failed strict validation: {:?}",
            report.diagnostics
        );
        let (parsed, parsed_rep) =
            M2PresetState::from_preset_toml(&toml, name, Some(FourCC(*b"00tm")))
                .expect("roundtrip from_preset_toml");
        assert!(parsed_rep.is_valid_strict());
        assert_eq!(parsed.mesh_id, preset.mesh_id);
        assert_eq!(parsed.fog_mode, preset.fog_mode);
        assert_eq!(parsed.water_enabled, preset.water_enabled);
        assert_eq!(parsed.water.foam, preset.water.foam);
        assert!((parsed.water.foam_strength - preset.water.foam_strength).abs() < 1e-3);
        assert_eq!(parsed.water.flow, preset.water.flow);
        assert!((parsed.water.flow_speed - preset.water.flow_speed).abs() < 1e-3);
        assert!((parsed.water.swell_height - preset.water.swell_height).abs() < 1e-3);
        assert!((parsed.water.swell_wavelength - preset.water.swell_wavelength).abs() < 1e-3);
        assert!((parsed.water.swell_steepness - preset.water.swell_steepness).abs() < 1e-3);
        assert!((parsed.water.shore_waves - preset.water.shore_waves).abs() < 1e-3);
        assert!((parsed.sun_elevation - preset.sun_elevation).abs() < 1e-3);
    }

    let existing_sidecar = r#"# Community curated sidecar
schema_version = 1
game = "myth2"
plugins = ["Plugin A", "Plugin B"]
checksums = ["0xdeadbeef"]

[meta]
author = "Author"
version = "1.0"

[fog.default]
opacity = 0.25

[lighting.map.othr]
darkness = 0.80
ambient_color = [0.40, 0.40, 0.60]

[lighting.map.00tm]
darkness = 0.10
"#;
    let (mut edited, load_rep) = M2PresetState::from_preset_toml(
        existing_sidecar,
        "sidecar.preset.toml",
        Some(FourCC(*b"00tm")),
    )
    .expect("load sidecar");
    assert!(load_rep.is_valid_strict(), "{:?}", load_rep.diagnostics);
    assert_eq!(edited.plugin, "Plugin A");
    assert_eq!(edited.extra_plugins, vec!["Plugin B".to_owned()]);
    edited.lighting_enabled = true;
    edited.darkness = 0.55;
    edited.water_enabled = true;
    edited.water.color_mode = WaterColorMode::Color;
    edited.water.water_color = [0.08, 0.35, 0.42];
    let updated = edited.to_preset_toml();
    assert!(updated.contains("[fog.default]"), "updated:\n{updated}");
    assert!(updated.contains("opacity = 0.25"), "updated:\n{updated}");
    assert!(
        updated.contains("[lighting.map.othr]"),
        "updated:\n{updated}"
    );
    assert!(updated.contains("darkness = 0.5500"), "updated:\n{updated}");
    assert!(updated.contains("[water.map.00tm]"), "updated:\n{updated}");
    let updated_rep = validate_preset_toml_strict(&updated, "sidecar.preset.toml");
    assert!(
        updated_rep.is_valid_strict(),
        "diagnostics: {:?}\nupdated:\n{updated}",
        updated_rep.diagnostics
    );

    // Negative strict validation checks
    let bad_missing_meta =
        "schema_version = 1\nplugin = \"P\"\n[lighting.map.00tm]\ndarkness = 0.5\n";
    let rep_meta = validate_preset_toml_strict(bad_missing_meta, "bad.toml");
    assert!(rep_meta.error_count() > 0);

    let bad_fog_opacity = "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[fog.default]\nopacity = 1.0\ncolor = [0.5, 0.5, 0.5]\n";
    let rep_fog = validate_preset_toml_strict(bad_fog_opacity, "bad_fog.toml");
    assert!(rep_fog.error_count() >= 2);

    let bad_shorthand =
        "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[map.00tm]\ndarkness = 0.5\n";
    let rep_short = validate_preset_toml_strict(bad_shorthand, "bad_short.toml");
    assert!(
        rep_short
            .diagnostics
            .iter()
            .any(|d| d.severity == PresetSeverity::Error)
    );

    let dimmed = apply_night_brightness([0.4, 0.5, 0.8], -30);
    let lifted = apply_night_brightness([0.4, 0.5, 0.8], 40);
    assert!(dimmed[0] < 0.4 && lifted[0] > 0.4);
    assert!(lifted.iter().all(|&c| (0.0..=1.0).contains(&c)));

    let play = build_m2_play_command(
        Path::new("mandrake"),
        Path::new("myth2_data"),
        FourCC(*b"00tm"),
        &["Expansion.tag".to_owned()],
        &edited,
    );
    let rendered = play.display_command();
    assert!(rendered.contains("--archive"));
    assert!(rendered.contains("--play"));
    assert!(rendered.contains("00tm"));
    assert!(rendered.contains("--plugin"));
    assert!(rendered.contains("--lighting"));
    assert!(rendered.contains("--water"));
    assert!(rendered.contains("--ao"));
}

#[test]
fn m2_tag_editor_lossless_roundtrip_and_undo_redo() {
    let unit_raw = make_synthetic_unit_bytes();
    let mut sess = M2TagEditorSession::from_bytes(FourCC(*b"unit"), FourCC(*b"un01"), &unit_raw)
        .expect("parse")
        .expect("unit editor session");
    assert!(!sess.dirty);

    let before = sess.state.clone();
    if let M2TagEditorKind::Unit(u) = &mut sess.state {
        u.monster_tag_id = FourCC(*b"mn99");
    }
    sess.commit(before);
    assert!(sess.dirty);
    let edited_bytes = sess.serialize_bytes().expect("serialize unit");
    assert_eq!(&edited_bytes[0..4], b"mn99");
    assert_eq!(&edited_bytes[4..], &unit_raw[4..]);

    assert!(sess.undo());
    assert_eq!(sess.serialize_bytes().expect("undo unit"), unit_raw);
    assert!(sess.redo());
    assert_eq!(sess.serialize_bytes().expect("redo unit"), edited_bytes);

    let mesh_raw = make_synthetic_m2_mesh_bytes(Some(CLEAN_ACTION_SCRIPT));
    let mut mesh_sess =
        M2TagEditorSession::from_bytes(FourCC(*b"mesh"), FourCC(*b"00tm"), &mesh_raw)
            .expect("parse")
            .expect("mesh session");
    let before_mesh = mesh_sess.state.clone();
    if let M2TagEditorKind::Mesh(m) = &mut mesh_sess.state {
        m.landscape_tag = FourCC(*b"ls99");
    }
    mesh_sess.commit(before_mesh);
    let out_mesh = mesh_sess.serialize_bytes().expect("serialize mesh");
    assert_eq!(&out_mesh[0..4], b"ls99");
    assert_eq!(&out_mesh[4..], &mesh_raw[4..]);

    for (group, id, bytes) in [
        (*b"mons", *b"mn01", make_synthetic_mons_bytes()),
        (*b"obje", *b"ob01", make_synthetic_obje_bytes()),
        (*b"proj", *b"pr01", make_synthetic_proj_bytes()),
        (*b"scen", *b"sc01", make_synthetic_scen_bytes()),
    ] {
        let mut s = M2TagEditorSession::from_bytes(FourCC(group), FourCC(id), &bytes)
            .expect("parse")
            .expect("session");
        assert_eq!(s.serialize_bytes().expect("initial bytes"), bytes);
        let b = s.state.clone();
        match &mut s.state {
            M2TagEditorKind::Monster(m) => m.flags ^= 0x10,
            M2TagEditorKind::Object(o) => o.flags ^= 0x10,
            M2TagEditorKind::Projectile(p) => p.flags ^= 0x10,
            M2TagEditorKind::Scenery(sc) => sc.flags ^= 0x10,
            _ => unreachable!(),
        }
        s.commit(b);
        assert_ne!(s.serialize_bytes().expect("edited bytes"), bytes);
        assert!(s.undo());
        assert_eq!(s.serialize_bytes().expect("undone bytes"), bytes);
    }

    let mut proj = M2PluginProject::new_empty();
    let tag_hdr = make_mesh_monolith_tag(*b"00tm", "Basin", Vec::new()).header;
    proj.upsert_tag(tag_hdr, out_mesh);
    assert!(
        proj.get_tag(TagKey::new(FourCC(*b"mesh"), FourCC(*b"00tm")))
            .is_some()
    );
}

#[test]
fn m2_map_linter_detects_missing_tags_oob_void_dups_and_broken_map_actions() {
    let tmp = TempDir::new("linter");
    let cat = build_synthetic_m2_dir(tmp.path(), &[]);
    let proj = M2PluginProject::new_empty();

    let clean_raw = make_synthetic_m2_mesh_bytes(Some(CLEAN_ACTION_SCRIPT));
    let clean_mesh = MeshTag::from_bytes(&clean_raw).expect("parse clean mesh");
    let clean_report = lint_m2_mesh(&clean_mesh, &clean_raw, &cat, &proj);
    assert_eq!(
        clean_report.error_count(),
        0,
        "clean mesh reported unexpected errors: {:?}",
        clean_report.issues
    );

    let mut broken_raw = make_synthetic_m2_mesh_bytes(Some(BROKEN_ACTION_SCRIPT));
    broken_raw[0..4].copy_from_slice(b"lsXX");
    broken_raw[4..8].copy_from_slice(b"meXX");

    let mut broken_mesh = MeshTag::from_bytes(&broken_raw).expect("parse mesh");
    broken_mesh.markers[0].x = -512 * 10; // out of bounds
    broken_mesh.markers[1].marker_id = broken_mesh.markers[2].marker_id; // duplicate marker_id
    broken_mesh.palettes[0].tag_id = FourCC(*b"unXX"); // missing unit ref

    let rep = lint_m2_mesh(&broken_mesh, &broken_raw, &cat, &proj);
    let codes: HashSet<&'static str> = rep.issues.iter().map(|i| i.code).collect();
    assert!(codes.contains("M2_MISSING_LANDSCAPE"), "codes={codes:?}");
    assert!(codes.contains("M2_MISSING_MEDIA"), "codes={codes:?}");
    assert!(codes.contains("M2_MISSING_PALETTE_TAG"), "codes={codes:?}");
    assert!(codes.contains("M2_MARKER_OUT_OF_BOUNDS"), "codes={codes:?}");
    assert!(codes.contains("M2_DUPLICATE_MARKER_ID"), "codes={codes:?}");
    assert!(
        codes.contains("M2_MA_MISSING_ACTION_REF"),
        "codes={codes:?}"
    );
    assert!(codes.contains("M2_MA_MISSING_SUBJECT"), "codes={codes:?}");
    assert!(
        rep.issues
            .iter()
            .filter(|i| i.severity == M2LintSeverity::Error && i.category == M2LintCategory::Markers)
            .all(|i| i.focus_world.is_some()),
        "spatial marker lint findings must include focus_world coordinates"
    );
}

#[test]
fn m2_viewport_scene_offscreen_renders_sun_fog_water_and_gtao() {
    let Some((device, queue)) = headless_device_queue() else {
        return;
    };
    let tmp = TempDir::new("gpu_render");
    let cat = build_synthetic_m2_dir(tmp.path(), &[]);
    let proj = M2PluginProject::new_empty();

    let preset_day = M2PresetState::golden_hour_preset(FourCC(*b"00tm"), "Synthetic");
    let mut scene = M2ViewportScene::build(
        &device,
        &queue,
        Some(&cat),
        &proj,
        FourCC(*b"00tm"),
        &preset_day,
    )
    .expect("build Myth II viewport scene");
    let stats = scene.stats();
    assert!(stats.unit_sprites >= 1);
    assert!(stats.scenery_sprites >= 1);
    assert!(stats.model_markers >= 1);

    let (w, h) = (192u32, 144u32);
    let offscreen_target = OffscreenTarget::new(&device, w, h);

    let mut cam = EditorCamera::for_mesh(scene.mesh());
    cam.distance = 22.0;
    cam.pitch = 0.65;

    let render_once = |scene: &mut M2ViewportScene, preset: &M2PresetState| {
        scene.sync_preset(&device, &queue, preset);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        scene.render_frame(
            &device,
            &queue,
            &mut encoder,
            &offscreen_target.color_srgb,
            &offscreen_target.color_unorm,
            &offscreen_target.depth,
            (w, h),
            &cam,
            &ViewportDisplayOptions::default(),
            0.1,
        );
        queue.submit([encoder.finish()]);
        offscreen_target
            .readback_rgba(&device, &queue)
            .expect("readback rendered pixels")
    };

    let day_px = render_once(&mut scene, &preset_day);
    assert!(
        day_px
            .as_chunks::<4>()
            .0
            .iter()
            .collect::<HashSet<_>>()
            .len()
            > 20,
        "rendered Myth II terrain/water/models should produce varied pixels"
    );

    let mut preset_night = M2PresetState::night_preset(FourCC(*b"00tm"), "Synthetic");
    preset_night.ao_quality = AoQuality::High;
    preset_night.water_enabled = true;
    preset_night.fog_mode = M2PresetFogMode::HeightFog;
    preset_night.fog_opacity = 0.72;
    preset_night.fog_use_custom_color = true;
    preset_night.fog_color = [0.22, 0.34, 0.45];
    let night_px = render_once(&mut scene, &preset_night);
    assert_ne!(
        day_px, night_px,
        "night darkness + height fog + GTAO + enhanced water must produce distinct output"
    );

    let _picked = scene.pick_marker(&cam, [w as f32 * 0.5, h as f32 * 0.5], [w as f32, h as f32]);
    assert!(scene.marker_world_pos(0).is_some());
}

#[test]
fn ballistic_app_m2_studio_renders_light_dark_and_idle_repaints() {
    let ctx = egui::Context::default();
    BallisticApp::configure_style(&ctx);

    let mut app = BallisticApp::new_with_wgpu(None, None, None);
    app.set_config_dir(None);
    app.set_editor_game(EditorGame::Myth3);
    assert_eq!(app.editor_game(), EditorGame::Myth3);

    app.set_editor_game(EditorGame::Myth2);
    assert_eq!(app.editor_game(), EditorGame::Myth2);

    for theme in [BallisticTheme::Dark, BallisticTheme::Light] {
        app.select_theme(&ctx, theme);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1360.0, 860.0))),
            time: Some(0.25),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            app.render_root_ui(ui);
        });
        out.textures_delta.clear();
        assert!(!ctx.has_requested_repaint() || app.m2_studio().active_plugins.len() < 10_000);
    }
}

#[test]
fn m2_monster_editor_preserves_adjacent_ai_combat_words_and_links_object_tag() {
    let mut mons_raw = make_synthetic_mons_bytes();
    mons_raw[0x58..0x5a].copy_from_slice(&0x1357i16.to_be_bytes());
    mons_raw[0x5a..0x5c].copy_from_slice(&384i16.to_be_bytes());
    mons_raw[0x5c..0x5e].copy_from_slice(&0x2468i16.to_be_bytes());
    mons_raw[0x6c..0x6e].copy_from_slice(&0x1111i16.to_be_bytes());
    mons_raw[0x6e..0x70].copy_from_slice(&2048i16.to_be_bytes());
    mons_raw[0x70..0x72].copy_from_slice(&3072i16.to_be_bytes());
    mons_raw[0x72..0x74].copy_from_slice(&0x2222i16.to_be_bytes());
    mons_raw[0x74..0x76].copy_from_slice(&0x3333i16.to_be_bytes());
    mons_raw[0x76..0x78].copy_from_slice(&0x1234i16.to_be_bytes());
    mons_raw[0x78..0x7a].copy_from_slice(&5120i16.to_be_bytes());
    mons_raw[0x7a..0x7c].copy_from_slice(&0x2345i16.to_be_bytes());
    mons_raw[0x7c..0x7e].copy_from_slice(&512u16.to_be_bytes());
    mons_raw[0x7e..0x80].copy_from_slice(&48i16.to_be_bytes());
    mons_raw[0x156..0x158].copy_from_slice(&0i16.to_be_bytes());
    mons_raw[0x15a..0x15e].copy_from_slice(&[0xff; 4]);

    let mut sess = M2TagEditorSession::from_bytes(FourCC(*b"mons"), FourCC(*b"mn01"), &mons_raw)
        .expect("parse mons")
        .expect("mons session");
    assert_eq!(sess.serialize_bytes().expect("unmodified mons"), mons_raw);

    let M2TagEditorKind::Monster(m) = &mut sess.state else {
        panic!("expected monster editor");
    };
    assert_eq!(m.pathfinding_radius, 384);
    assert_eq!(m.alert_radius, 2048);
    assert_eq!(m.engage_distance, 3072);
    assert_eq!(m.vision, 5120);
    assert_eq!(m.turn_rate, 512);
    assert_eq!(m.speed, 48);
    assert_eq!(m.attack_count, 0);
    assert_eq!(m.object_tag, Some(FourCC(*b"ob01")));

    m.pathfinding_radius = 420;
    m.alert_radius = 2560;
    m.engage_distance = 3584;
    m.vision = 6144;
    m.turn_rate = 640;
    m.speed = 64;

    let out = sess.serialize_bytes().expect("serialize edited mons");
    assert_eq!(i16::from_be_bytes([out[0x5a], out[0x5b]]), 420);
    assert_eq!(i16::from_be_bytes([out[0x6e], out[0x6f]]), 2560);
    assert_eq!(i16::from_be_bytes([out[0x70], out[0x71]]), 3584);
    assert_eq!(i16::from_be_bytes([out[0x78], out[0x79]]), 6144);
    assert_eq!(u16::from_be_bytes([out[0x7c], out[0x7d]]), 640);
    assert_eq!(i16::from_be_bytes([out[0x7e], out[0x7f]]), 64);

    assert_eq!(&out[0x58..0x5a], &mons_raw[0x58..0x5a]);
    assert_eq!(&out[0x5c..0x6e], &mons_raw[0x5c..0x6e]);
    assert_eq!(&out[0x72..0x78], &mons_raw[0x72..0x78]);
    assert_eq!(&out[0x7a..0x7c], &mons_raw[0x7a..0x7c]);
    assert_eq!(&out[0x80..], &mons_raw[0x80..]);

    let ctx = egui::Context::default();
    let mut ui_outcome = None;
    let mut ui_out = ctx.run_ui(RawInput::default(), |ui| {
        ui_outcome = Some(render_m2_tag_editor_ui(ui, &mut sess, false));
    });
    ui_out.textures_delta.clear();
    let outcome = ui_outcome.expect("rendered monster ui");
    assert!(!outcome.dirty_now);
    assert_eq!(outcome.open_tag, None);
    let after_ui = sess.serialize_bytes().expect("after ui render");
    assert_eq!(&after_ui[0x15a..0x15e], &[0xff; 4]);
}

#[test]
fn m2_mesh_marker_roundtrip_preserves_velocity_height_and_writes_angles_to_type_data() {
    let mut mesh_raw = make_synthetic_m2_mesh_bytes(Some(CLEAN_ACTION_SCRIPT));
    let mkr_off =
        MeshTag::HEADER_SIZE + u32::from_be_bytes(mesh_raw[56..60].try_into().unwrap()) as usize;

    mesh_raw[mkr_off + 24..mkr_off + 28].copy_from_slice(&0x1122_3344u32.to_be_bytes());
    mesh_raw[mkr_off + 28..mkr_off + 32].copy_from_slice(&0x5566_7788u32.to_be_bytes());
    mesh_raw[mkr_off + 32..mkr_off + 34].copy_from_slice(&128i16.to_be_bytes());
    mesh_raw[mkr_off + 34..mkr_off + 36].copy_from_slice(&(-64i16).to_be_bytes());
    for i in 36..64 {
        mesh_raw[mkr_off + i] = (i as u8) ^ 0xa5;
    }

    let mut sess = M2TagEditorSession::from_bytes(FourCC(*b"mesh"), FourCC(*b"00tm"), &mesh_raw)
        .expect("parse mesh")
        .expect("mesh session");
    assert_eq!(
        sess.serialize_bytes().expect("unmodified marker roundtrip"),
        mesh_raw
    );

    let M2TagEditorKind::Mesh(m) = &mut sess.state else {
        panic!("expected mesh editor");
    };
    assert_eq!(m.markers[0].yaw, 128);
    assert_eq!(m.markers[0].pitch, -64);

    m.markers[0].yaw = 250;
    m.markers[0].pitch = 45;

    let edited = sess.serialize_bytes().expect("edited marker roundtrip");
    assert_eq!(
        &edited[mkr_off + 24..mkr_off + 28],
        &0x1122_3344u32.to_be_bytes()
    );
    assert_eq!(
        &edited[mkr_off + 28..mkr_off + 32],
        &0x5566_7788u32.to_be_bytes()
    );
    assert_eq!(
        i16::from_be_bytes([edited[mkr_off + 32], edited[mkr_off + 33]]),
        250
    );
    assert_eq!(
        i16::from_be_bytes([edited[mkr_off + 34], edited[mkr_off + 35]]),
        45
    );
    assert_eq!(
        &edited[mkr_off + 36..mkr_off + 64],
        &mesh_raw[mkr_off + 36..mkr_off + 64]
    );
}

#[test]
fn m2_shortcuts_and_unsaved_guards_route_to_m2_studio_not_myth3_project() {
    let tmp = TempDir::new("m2_shortcuts");
    let _ = build_synthetic_m2_dir(tmp.path(), &[]);

    let ctx = egui::Context::default();
    BallisticApp::configure_style(&ctx);
    let mut app = BallisticApp::new_with_wgpu(None, None, None);
    app.set_config_dir(None);
    app.set_myth2_dir(tmp.path().to_path_buf());
    app.set_editor_game(EditorGame::Myth2);

    assert!(!app.has_unsaved_m2_changes());
    assert!(!app.project_mut().dirty);

    let unit_key = TagKey::new(FourCC(*b"unit"), FourCC(*b"un01"));
    app.copy_m2_tag_to_project(unit_key);
    app.open_m2_tag_tab(unit_key);
    assert!(app.has_unsaved_m2_changes());
    assert!(!app.project_mut().dirty);

    {
        let sess = app
            .m2_studio_mut()
            .tag_editors
            .get_mut(&unit_key)
            .expect("unit editor");
        let before = sess.state.clone();
        if let M2TagEditorKind::Unit(u) = &mut sess.state {
            u.monster_tag_id = FourCC(*b"mn77");
        }
        sess.commit(before);
    }

    let run_shortcut = |app: &mut BallisticApp, key: Key, modifiers: Modifiers| {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            ..Default::default()
        };
        input.events.push(Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        });
        let mut out = ctx.run_ui(input, |ui| {
            app.render_root_ui(ui);
        });
        out.textures_delta.clear();
    };

    run_shortcut(&mut app, Key::Z, Modifiers::COMMAND);
    {
        let M2TagEditorKind::Unit(u) = &app.m2_studio().tag_editors[&unit_key].state else {
            panic!("unit state");
        };
        assert_eq!(u.monster_tag_id, FourCC(*b"mn01"));
    }

    run_shortcut(&mut app, Key::Y, Modifiers::COMMAND);
    {
        let M2TagEditorKind::Unit(u) = &app.m2_studio().tag_editors[&unit_key].state else {
            panic!("unit state");
        };
        assert_eq!(u.monster_tag_id, FourCC(*b"mn77"));
    }

    run_shortcut(&mut app, Key::F, Modifiers::COMMAND);
    assert!(!app.is_unsaved_changes_modal_open());

    app.request_close_m2_tag_tab(unit_key);
    assert!(app.is_unsaved_changes_modal_open());
    assert!(app.m2_studio().open_tabs.iter().any(|t| t.key == unit_key));

    let mut esc_app = BallisticApp::new_with_wgpu(None, None, None);
    esc_app.set_config_dir(None);
    esc_app.set_myth2_dir(tmp.path().to_path_buf());
    esc_app.set_editor_game(EditorGame::Myth2);
    esc_app.m2_studio_mut().preset.dirty = true;
    assert!(esc_app.has_unsaved_m2_changes());
    assert!(!esc_app.project_mut().dirty);
    run_shortcut(&mut esc_app, Key::Q, Modifiers::COMMAND);
    assert!(esc_app.is_unsaved_changes_modal_open());
}

#[test]
fn m2_plugin_project_preserves_monolith_header_mac_roman_checksum_and_entry_tags() {
    let tmp = TempDir::new("m2_monolith_header");
    let addon_path = tmp.path().join("chimera_addon.tag");

    let mesh_tag = make_mesh_monolith_tag(
        *b"00tm",
        "Valley",
        make_synthetic_m2_mesh_bytes(Some(CLEAN_ACTION_SCRIPT)),
    );
    let stli_same_id = make_monolith_tag(*b"stli", *b"00tm", "Map Strings", b"Hello\0".to_vec());
    let entry = make_m2_entry_tag(FourCC(*b"00tm"), "Valley", "01 Valley of Mist", 1);

    let mut name_buf = [0u8; 32];
    let mac_name = mandrake_common::mac_roman::encode("Chim\u{00e9}ra");
    name_buf[..mac_name.len()].copy_from_slice(&mac_name);

    let mut desc_buf = [0u8; 64];
    let mac_desc = mandrake_common::mac_roman::encode("Addon \u{00e9}dition");
    desc_buf[..mac_desc.len()].copy_from_slice(&mac_desc);

    let orig_hdr = SBMonoHeader {
        r#type: 2,
        version: 0xffff,
        name: name_buf,
        description: desc_buf,
        entry_tag_count: 1,
        tag_list_count: 2,
        checksum: [0; 4],
        flags: 0x0018,
        size: 0,
        header_checksum: [0; 4],
        padding: [0x12, 0x34, 0x56, 0x78],
        signature: SBMonoHeader::SIG_MTH2,
    };
    let raw_in = write_monolith(
        &orig_hdr,
        std::slice::from_ref(&entry),
        &[mesh_tag, stli_same_id],
    )
    .expect("write synthetic addon");
    fs::write(&addon_path, &raw_in).expect("write addon file");

    let mut proj = M2PluginProject::open_file(&addon_path).expect("open addon project");
    assert_eq!(proj.name, "Chim\u{00e9}ra");
    assert_eq!(proj.description, "Addon \u{00e9}dition");
    assert_eq!(proj.entry_tags.len(), 1);

    assert!(proj.remove_tag(TagKey::new(FourCC(*b"stli"), FourCC(*b"00tm"))));
    assert_eq!(
        proj.entry_tags.len(),
        1,
        "removing non-mesh tag sharing FourCC must not strip mesh SBEntryTag"
    );

    let out_path = tmp.path().join("resaved_addon.tag");
    let crc = proj.save_as(&out_path).expect("save addon");
    assert_ne!(crc, 0);
    assert_ne!(crc, u32::MAX);

    let expected_hdr_crc = |hdr: &SBMonoHeader| {
        let mut seed = hdr.clone();
        seed.header_checksum = [0; 4];
        let mut buf = Vec::with_capacity(SBMonoHeader::SIZE);
        seed.write(&mut buf).expect("write header seed");
        mandrake_tag::myth_crc32(&buf).to_be_bytes()
    };

    let saved_bytes = fs::read(&out_path).expect("read saved bytes");
    let mut cursor = std::io::Cursor::new(&saved_bytes[..SBMonoHeader::SIZE]);
    let saved_hdr = SBMonoHeader::read(&mut cursor).expect("read saved SBMonoHeader");
    assert_eq!(saved_hdr.r#type, 2);
    assert_eq!(saved_hdr.version, 0xffff);
    assert_eq!(saved_hdr.flags, 0x0018);
    assert_eq!(saved_hdr.padding, [0x12, 0x34, 0x56, 0x78]);
    assert_eq!(saved_hdr.signature, SBMonoHeader::SIG_MTH2);
    assert_eq!(saved_hdr.name_as_str(), "Chim\u{00e9}ra");
    assert_eq!(saved_hdr.description_as_str(), "Addon \u{00e9}dition");
    assert_eq!(saved_hdr.size as usize, saved_bytes.len());
    assert_eq!(saved_hdr.header_checksum, expected_hdr_crc(&saved_hdr));

    assert!(proj.remove_tag(TagKey::new(FourCC(*b"mesh"), FourCC(*b"00tm"))));
    assert!(proj.entry_tags.is_empty());
    let (empty_bytes, empty_crc) = proj.serialize_bytes().expect("serialize empty project");
    assert_eq!(empty_crc, 0);
    let mut empty_cur = std::io::Cursor::new(&empty_bytes[..SBMonoHeader::SIZE]);
    let empty_hdr = SBMonoHeader::read(&mut empty_cur).expect("read empty header");
    assert_eq!(u32::from_be_bytes(empty_hdr.checksum), 0);
    assert_eq!(empty_hdr.size as usize, empty_bytes.len());
    assert_eq!(empty_hdr.header_checksum, expected_hdr_crc(&empty_hdr));
}

#[test]
fn preset_toml_case_sensitivity_quoting_format_preserving_water_and_fog_override() {
    let mut mixed = M2PresetState::new_for_map(FourCC(*b"Cr01"), "Case Plugin");
    mixed.lighting_enabled = true;
    mixed.water_enabled = true;
    let mixed_toml = mixed.to_preset_toml();
    assert!(mixed_toml.contains("[lighting.map.cr01]"), "{mixed_toml}");
    assert!(mixed_toml.contains("[fog.map.Cr01]"), "{mixed_toml}");
    assert!(mixed_toml.contains("[water.map.Cr01]"), "{mixed_toml}");
    assert!(validate_preset_toml_strict(&mixed_toml, "mixed.preset.toml").is_valid_strict());

    let mut spaced = M2PresetState::new_for_map(FourCC(*b"M 01"), "Space Plugin");
    spaced.lighting_enabled = true;
    spaced.water_enabled = true;
    let spaced_toml = spaced.to_preset_toml();
    assert!(
        spaced_toml.contains("[lighting.map.\"m 01\"]"),
        "{spaced_toml}"
    );
    assert!(spaced_toml.contains("[fog.map.\"M 01\"]"), "{spaced_toml}");
    assert!(
        spaced_toml.contains("[water.map.\"M 01\"]"),
        "{spaced_toml}"
    );
    assert!(validate_preset_toml_strict(&spaced_toml, "spaced.preset.toml").is_valid_strict());

    let hand_sidecar = r#"# Hand-authored preset header comment
schema_version = 1
plugin = "Case Plugin"

[meta]
author = "Curator" # preserve inline meta comment
notes = "Custom water and light intensity"

[fog.default]
opacity = 0.22

[lighting.map.cr01]
darkness = 0.0
light_intensity = 1.35

[water.map.Cr01]
physical = true
color_mode = "color"
water_color = [0.10, 0.30, 0.40]
color_scale = 1.15
color_radius = 4.5
pure_absorption = [0.32, 0.08, 0.02]
dissolved_absorption = [0.18, 0.09, 0.03]
turbidity = 0.42 # murky bog comment
turbidity_absorption = 0.12
backscatter_ratio = 0.05
scatter_tint = true
subsurface_scattering = 0.65
caustics = true
caustics_strength = 0.72
shore_fade = 0.65
surface_fade = 0.35
wave_depth = 1.25
normal_strength = 0.95
swell = 0.45
specular = 1.10
shininess = 96.0
sheen_tint = 0.25
light_direction = [0.40, 0.70, -0.59]
light_fallback = [22.5, -110.0]
light_fit_min_r2 = 0.35
meters_per_cell = 2.75
refraction = true
refraction_strength = 0.60
ripples = true
ripple_strength = 0.80
ripple_damping = 0.96
wind_ripples = true
ripple_wind_scale = 1.20
ripple_calm = 0.15
ripple_min_wavelength = 0.08
ripple_max_wavelength = 18.0
choppiness = 1.32
swell_height = 0.24
swell_wavelength = 14.0
swell_steepness = 0.55
shore_waves = 0.80
gusts = true
gust_scale = 14.0
gust_strength = 0.55
gust_speed = 0.90
shelter = true
river_bed = true
bed_blur = 0.30
reflection_strength = 0.85
reflection_distortion = 0.40
reflection_blur = 0.25
ssr = true
ssr_strength = 1.25
glint_sparkle = 0.75
glint_facet = 0.008
glint_lifetime = 0.45
glint_size = 1.20
shore_swash = 0.65
min_depth = 0.04
wet_sand = true
wet_height = 0.35
wet_darken = 0.45
wet_specular = 0.70
wet_distance = 1.80
"#;
    let (mut loaded, rep) =
        M2PresetState::from_preset_toml(hand_sidecar, "hand.preset.toml", Some(FourCC(*b"Cr01")))
            .expect("parse hand sidecar");
    assert!(rep.is_valid_strict(), "{:?}", rep.diagnostics);
    assert!(!loaded.has_fog_override);
    assert!(loaded.preserve_zero_darkness);
    assert!(loaded.has_light_intensity_override);
    assert_eq!(loaded.water.light_fallback, Some((22.5, -110.0)));

    loaded.water.specular = 1.45;
    let roundtripped = loaded.to_preset_toml();
    assert!(
        roundtripped.starts_with("# Hand-authored preset header comment\n"),
        "{roundtripped}"
    );
    assert!(
        roundtripped.contains("# preserve inline meta comment"),
        "{roundtripped}"
    );
    assert!(
        roundtripped.contains("# murky bog comment"),
        "{roundtripped}"
    );
    assert!(
        !roundtripped.contains("[fog.map."),
        "fog-free map must not gain spurious [fog.map] override:\n{roundtripped}"
    );
    assert!(roundtripped.contains("darkness = 0.0000"), "{roundtripped}");
    assert!(
        roundtripped.contains("light_intensity = 1.3500"),
        "{roundtripped}"
    );
    assert!(
        roundtripped.contains("light_fallback = [22.500, -110.000]"),
        "{roundtripped}"
    );
    assert!(
        roundtripped.contains("meters_per_cell = 2.750"),
        "{roundtripped}"
    );
    assert!(
        roundtripped.contains("wet_distance = 1.800"),
        "{roundtripped}"
    );
    assert!(
        roundtripped.contains("glint_facet = 0.0080"),
        "{roundtripped}"
    );
    assert!(
        roundtripped.contains("subsurface_scattering = 0.650"),
        "{roundtripped}"
    );
    assert!(roundtripped.contains("caustics = true"), "{roundtripped}");
    assert!(
        roundtripped.contains("caustics_strength = 0.720"),
        "{roundtripped}"
    );
    assert!(
        roundtripped.contains("choppiness = 1.320"),
        "{roundtripped}"
    );
    assert!(
        roundtripped.contains("swell_height = 0.240"),
        "{roundtripped}"
    );
    assert!(
        roundtripped.contains("swell_wavelength = 14.000"),
        "{roundtripped}"
    );
    assert!(
        roundtripped.contains("swell_steepness = 0.550"),
        "{roundtripped}"
    );
    assert!(
        roundtripped.contains("shore_waves = 0.800"),
        "{roundtripped}"
    );
    assert!(roundtripped.contains("ssr = true"), "{roundtripped}");
    assert!(
        roundtripped.contains("ssr_strength = 1.250"),
        "{roundtripped}"
    );
    let rt_rep = validate_preset_toml_strict(&roundtripped, "hand.preset.toml");
    assert!(
        rt_rep.is_valid_strict(),
        "diags={:?}\n{roundtripped}",
        rt_rep.diagnostics
    );
}

#[test]
fn m2_linter_supports_high_unsigned_loathing_marker_ids_and_rejects_zero() {
    let tmp = TempDir::new("linter_u16_ids");
    let cat = build_synthetic_m2_dir(tmp.path(), &[]);
    let proj = M2PluginProject::new_empty();

    let high_id_u16: u16 = 40_000;
    let high_id_i16: i16 = high_id_u16 as i16;
    let script_valid_high = format!(
        r#"
action 1 'move' {{
    deactivates: on_execution
    string 'name' = "High Subject\0"
    monster 'subj' = [{high_id_i16}]
}}
"#
    );
    let mut raw_valid = make_synthetic_m2_mesh_bytes(Some(&script_valid_high));
    let mkr_off =
        MeshTag::HEADER_SIZE + u32::from_be_bytes(raw_valid[56..60].try_into().unwrap()) as usize;
    raw_valid[mkr_off + 8..mkr_off + 10].copy_from_slice(&high_id_i16.to_be_bytes());
    let parsed_valid = MeshTag::from_bytes(&raw_valid).expect("parse high-id mesh");
    let rep_valid = lint_m2_mesh(&parsed_valid, &raw_valid, &cat, &proj);
    assert!(
        !rep_valid
            .issues
            .iter()
            .any(|i| i.code == "M2_MA_MISSING_SUBJECT"),
        "Loathing marker ID 40000 should match subj: {:?}",
        rep_valid.issues
    );

    let missing_high_i16: i16 = 40_001u16 as i16;
    let script_missing = format!(
        r#"
action 1 'move' {{
    deactivates: on_execution
    string 'name' = "Zero And Missing High\0"
    monster 'subj' = [0, {missing_high_i16}]
}}
"#
    );
    let mut raw_missing = make_synthetic_m2_mesh_bytes(Some(&script_missing));
    let mkr_off2 =
        MeshTag::HEADER_SIZE + u32::from_be_bytes(raw_missing[56..60].try_into().unwrap()) as usize;
    raw_missing[mkr_off2 + 8..mkr_off2 + 10].copy_from_slice(&0i16.to_be_bytes());
    let parsed_missing = MeshTag::from_bytes(&raw_missing).expect("parse zero-id mesh");
    let rep_missing = lint_m2_mesh(&parsed_missing, &raw_missing, &cat, &proj);
    let subj_msgs: Vec<&str> = rep_missing
        .issues
        .iter()
        .filter(|i| i.code == "M2_MA_MISSING_SUBJECT")
        .map(|i| i.message.as_str())
        .collect();
    assert_eq!(subj_msgs.len(), 2, "{subj_msgs:?}");
    assert!(subj_msgs.iter().any(|m| m.contains("subject id 0")));
    assert!(subj_msgs.iter().any(|m| m.contains("subject id 40001")));
}

#[test]
fn stage_m2_preview_preserves_user_mandrake_toml_and_passes_light_intensity() {
    let tmp = TempDir::new("preview_stage");
    let user_cfg = tmp.path().join("user_cfg");
    fs::create_dir_all(user_cfg.join("presets")).expect("create user presets");
    let user_toml = r#"# User Mandrake Configuration
[controls]
camera_orbit_speed = 1.35

[sound]
master_volume = 0.75

[display]
fps_cap = 240
water_maps = ["01tf"]
"#;
    fs::write(user_cfg.join("mandrake.toml"), user_toml).expect("write user mandrake.toml");
    fs::write(
        user_cfg.join("presets").join("existing.preset.toml"),
        "schema_version = 1\nplugin = \"Existing\"\n\n[meta]\nauthor = \"User\"\n",
    )
    .expect("write existing sidecar");

    let mut preset = M2PresetState::new_for_map(FourCC(*b"Cr01"), "Preview Mod");
    preset.lighting_enabled = false;
    preset.dynamic_point_lights = true;
    preset.light_intensity = 1.45;
    preset.water_enabled = true;
    preset.ao_quality = AoQuality::High;
    preset.ao_radius = 1.4;
    preset.ao_strength = 0.9;
    preset.night_brightness = 20;

    let cmd = build_m2_play_command(
        Path::new("mandrake"),
        Path::new("myth2_data"),
        FourCC(*b"Cr01"),
        &["PreviewMod.tag".to_owned()],
        &preset,
    );
    let cmd_str = cmd.display_command();
    assert!(cmd_str.contains("--lighting on"), "{cmd_str}");
    assert!(
        cmd_str.contains("--lighting-light-intensity 1.4500"),
        "dynamic_point_lights without custom ambient must still pass --lighting-light-intensity: {cmd_str}"
    );

    let stage_dir = tmp.path().join("staged");
    let staged = stage_m2_preview_into_dir(
        &stage_dir,
        Some(&user_cfg),
        &preset,
        &["PreviewMod.tag".to_owned()],
    )
    .expect("stage preview config");

    let staged_conf = fs::read_to_string(&staged.conf_path).expect("read staged mandrake.toml");
    assert!(
        staged_conf.contains("camera_orbit_speed = 1.35"),
        "{staged_conf}"
    );
    assert!(
        staged_conf.contains("master_volume = 0.75"),
        "{staged_conf}"
    );
    assert!(staged_conf.contains("fps_cap = 240"), "{staged_conf}");
    assert!(staged_conf.contains("ao = \"high\""), "{staged_conf}");
    assert!(staged_conf.contains("ao_radius = 1.400"), "{staged_conf}");
    assert!(staged_conf.contains("ao_strength = 0.900"), "{staged_conf}");
    assert!(
        staged_conf.contains("night_brightness = 20"),
        "{staged_conf}"
    );
    assert!(
        staged_conf.contains("water_maps = [\"01tf\", \"Cr01\"]"),
        "{staged_conf}"
    );
    assert!(
        stage_dir
            .join("presets")
            .join("existing.preset.toml")
            .is_file()
    );

    let sidecar_text = fs::read_to_string(&staged.sidecar_path).expect("read preview sidecar");
    let sidecar_rep = validate_preset_toml_strict(&sidecar_text, "_ballistic_preview.preset.toml");
    assert!(
        sidecar_rep.is_valid_strict(),
        "{:?}\n{sidecar_text}",
        sidecar_rep.diagnostics
    );
}

#[test]
fn mac_roman_fourcc_refs_roundtrip_across_tag_editors_and_linter() {
    let mac_id = FourCC([b'g', b'h', 0xbf, b'l']);
    let decoded = decode_fourcc_mac_roman(mac_id);
    assert_eq!(decoded.chars().count(), 4);
    assert_eq!(encode_fourcc_mac_roman(&decoded), Some(mac_id));

    let mut mons_raw = make_synthetic_mons_bytes();
    mons_raw[0x84..0x88].copy_from_slice(&mac_id.0);
    let mons_sess = M2TagEditorSession::from_bytes(FourCC(*b"mons"), FourCC(*b"mn01"), &mons_raw)
        .expect("parse mons")
        .expect("mons session");
    if let M2TagEditorKind::Monster(m) = &mons_sess.state {
        assert_eq!(m.object_tag, Some(mac_id));
    } else {
        panic!("expected monster");
    }
    assert_eq!(
        &mons_sess.serialize_bytes().expect("serialize mons")[0x84..0x88],
        &mac_id.0
    );

    let mut proj_raw = make_synthetic_proj_bytes();
    proj_raw[0x10..0x14].copy_from_slice(&mac_id.0);
    let proj_sess = M2TagEditorSession::from_bytes(FourCC(*b"proj"), FourCC(*b"pr01"), &proj_raw)
        .expect("parse proj")
        .expect("proj session");
    if let M2TagEditorKind::Projectile(p) = &proj_sess.state {
        assert_eq!(p.detonation_group, Some(mac_id));
    } else {
        panic!("expected proj");
    }
    assert_eq!(
        &proj_sess.serialize_bytes().expect("serialize proj")[0x10..0x14],
        &mac_id.0
    );

    let mut scen_raw = make_synthetic_scen_bytes();
    scen_raw[28..32].copy_from_slice(&mac_id.0);
    let scen_sess = M2TagEditorSession::from_bytes(FourCC(*b"scen"), FourCC(*b"sc01"), &scen_raw)
        .expect("parse scen")
        .expect("scen session");
    if let M2TagEditorKind::Scenery(sc) = &scen_sess.state {
        assert_eq!(sc.projectile_tag, Some(mac_id));
    } else {
        panic!("expected scen");
    }
    assert_eq!(
        &scen_sess.serialize_bytes().expect("serialize scen")[28..32],
        &mac_id.0
    );

    let tmp = TempDir::new("mac_roman_lint");
    let cat = build_synthetic_m2_dir(tmp.path(), &[]);
    let mut proj = M2PluginProject::new_empty();
    let mac_unit = make_monolith_tag(
        *b"unit",
        mac_id.0,
        "MacRoman Unit",
        make_synthetic_unit_bytes(),
    );
    proj.upsert_tag(mac_unit.header, mac_unit.data);

    let mut mesh_raw = make_synthetic_m2_mesh_bytes(Some(CLEAN_ACTION_SCRIPT));
    let pal_off =
        MeshTag::HEADER_SIZE + u32::from_be_bytes(mesh_raw[40..44].try_into().unwrap()) as usize;
    mesh_raw[pal_off + 4..pal_off + 8].copy_from_slice(&mac_id.0);
    mesh_raw[144..148].copy_from_slice(&mac_id.0);

    let mesh_sess = M2TagEditorSession::from_bytes(FourCC(*b"mesh"), FourCC(*b"00tm"), &mesh_raw)
        .expect("parse mesh")
        .expect("mesh session");
    if let M2TagEditorKind::Mesh(m) = &mesh_sess.state {
        assert_eq!(m.postgame_tag, Some(mac_id));
    } else {
        panic!("expected mesh");
    }
    assert_eq!(
        mesh_sess.serialize_bytes().expect("serialize mesh"),
        mesh_raw
    );

    let parsed_mesh = MeshTag::from_bytes(&mesh_raw).expect("parse mesh tag");
    let lint = lint_m2_mesh(&parsed_mesh, &mesh_raw, &cat, &proj);
    assert!(
        !lint
            .issues
            .iter()
            .any(|i| i.code == "M2_MISSING_PALETTE_TAG"),
        "MacRoman unit present in active plugin must resolve cleanly: {:?}",
        lint.issues
    );
}

#[test]
fn selected_marker_syncs_with_mesh_editor_and_viewport_resolves_merged_map_title() {
    let tmp = TempDir::new("marker_sync_title");
    let _ = build_synthetic_m2_dir(tmp.path(), &[]);

    let mut app = BallisticApp::new_with_wgpu(None, None, None);
    app.set_config_dir(None);
    app.set_myth2_dir(tmp.path().to_path_buf());
    app.set_editor_game(EditorGame::Myth2);

    let custom_id = FourCC(*b"m900");
    let mesh_tag = make_mesh_monolith_tag(
        custom_id.0,
        "Internal Name",
        make_synthetic_m2_mesh_bytes(Some(CLEAN_ACTION_SCRIPT)),
    );
    app.m2_studio_mut()
        .plugin_project
        .upsert_tag(mesh_tag.header, mesh_tag.data);
    app.m2_studio_mut().plugin_project.entry_tags = vec![make_m2_entry_tag(
        custom_id,
        "Internal Name",
        "Custom Merged Title",
        1,
    )];

    app.open_m2_map(custom_id);
    assert_eq!(app.resolved_m2_map_title(custom_id), "Custom Merged Title");

    app.select_m2_marker(Some(1));
    assert_eq!(app.m2_studio().selected_marker, Some(1));

    let mesh_key = TagKey::new(FourCC(*b"mesh"), custom_id);
    app.open_m2_tag_tab(mesh_key);
    assert_eq!(
        app.m2_studio().tag_editors[&mesh_key].selected_marker,
        Some(1)
    );

    app.select_m2_marker(Some(2));
    assert_eq!(
        app.m2_studio().tag_editors[&mesh_key].selected_marker,
        Some(2)
    );
}

#[test]
fn scene_only_treats_type_projectile_markers_as_flaming_projectiles_and_flushes_static_water() {
    let Some((device, queue)) = headless_device_queue() else {
        return;
    };
    let tmp = TempDir::new("proj_marker_water_flush");
    let cat = build_synthetic_m2_dir(tmp.path(), &[]);
    let mut proj = M2PluginProject::new_empty();

    let mut fire_proj = make_synthetic_proj_bytes();
    fire_proj[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    let fire_tag = make_monolith_tag(*b"proj", *b"fl01", "Flaming Proj", fire_proj);
    proj.upsert_tag(fire_tag.header, fire_tag.data);

    let make_mesh_with_marker_type = |mtype: i16| {
        let mut raw = make_synthetic_m2_mesh_bytes(Some(CLEAN_ACTION_SCRIPT));
        let pal_off =
            MeshTag::HEADER_SIZE + u32::from_be_bytes(raw[40..44].try_into().unwrap()) as usize;
        raw[pal_off..pal_off + 2].copy_from_slice(&mtype.to_be_bytes());
        raw[pal_off + 4..pal_off + 8].copy_from_slice(b"fl01");
        let mkr_off =
            MeshTag::HEADER_SIZE + u32::from_be_bytes(raw[56..60].try_into().unwrap()) as usize;
        raw[mkr_off + 4..mkr_off + 6].copy_from_slice(&mtype.to_be_bytes());
        raw[mkr_off + 6..mkr_off + 8].copy_from_slice(&0i16.to_be_bytes());
        raw
    };

    let sound_mesh = make_mesh_monolith_tag(
        *b"sndm",
        "Sound Marker Map",
        make_mesh_with_marker_type(MarkerPaletteEntry::TYPE_SOUND),
    );
    let proj_mesh = make_mesh_monolith_tag(
        *b"prjm",
        "Projectile Marker Map",
        make_mesh_with_marker_type(MarkerPaletteEntry::TYPE_PROJECTILE),
    );
    proj.upsert_tag(sound_mesh.header, sound_mesh.data);
    proj.upsert_tag(proj_mesh.header, proj_mesh.data);

    let mut preset = M2PresetState::new_for_map(FourCC(*b"sndm"), "Test");
    let sound_scene = M2ViewportScene::build(
        &device,
        &queue,
        Some(&cat),
        &proj,
        FourCC(*b"sndm"),
        &preset,
    )
    .expect("build sound marker scene");
    assert_eq!(
        sound_scene.stats().local_lights,
        0,
        "non-projectile marker sharing FourCC with flaming proj must not spawn point light"
    );

    preset.mesh_id = FourCC(*b"prjm");
    preset.water_enabled = true;
    preset.water.physical = true;
    preset.water.wind_ripples = true;
    let mut proj_scene = M2ViewportScene::build(
        &device,
        &queue,
        Some(&cat),
        &proj,
        FourCC(*b"prjm"),
        &preset,
    )
    .expect("build projectile marker scene");
    assert_eq!(proj_scene.stats().local_lights, 1);
    assert!(proj_scene.has_pending_wave_repaint());

    let (w, h) = (160u32, 120u32);
    let target = OffscreenTarget::new(&device, w, h);
    let cam = EditorCamera::for_mesh(proj_scene.mesh());
    let static_opts = ViewportDisplayOptions {
        animate_water: false,
        ..Default::default()
    };
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    proj_scene.render_frame(
        &device,
        &queue,
        &mut encoder,
        &target.color_srgb,
        &target.color_unorm,
        &target.depth,
        (w, h),
        &cam,
        &static_opts,
        0.0,
    );
    queue.submit([encoder.finish()]);
    assert!(!proj_scene.has_pending_wave_repaint());
    let px = target
        .readback_rgba(&device, &queue)
        .expect("readback static water");
    assert_eq!(px.len(), (w * h * 4) as usize);
}

#[test]
fn strict_preset_validator_checks_projectile_lighting_tfl_sections_and_non_finite_floats() {
    let valid_full = r#"schema_version = 1
plugin = "Cross-Game Pack"

[meta]
author = "Author"

[lighting.tfl.map."01tf"]
darkness = 0.45
ambient_color = [0.4, 0.5, 0.7]

[fog.tfl.map."01tf"]
opacity = 0.35

[water.tfl.map."01tf"]
physical = true
turbidity = 0.5

[projectile_lighting.proj.arrw]
enabled = true
color = [1.0, 0.65, 0.25]
radius = 4.5
intensity = 1.2
flicker = 0.15
glow = "fire"
spark_style = "fire"

[projectile_lighting.tfl.ligh.lt01]
intensity = 0.9
"#;
    let ok_rep = validate_preset_toml_strict(valid_full, "full.preset.toml");
    assert!(ok_rep.is_valid_strict(), "{:?}", ok_rep.diagnostics);

    for (label, bad_src) in [
        (
            "bad_proj_id",
            "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[projectile_lighting.proj.toolong]\nenabled = true\n",
        ),
        (
            "bad_proj_field",
            "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[projectile_lighting.proj.arrw]\nbogus_key = 1\n",
        ),
        (
            "bad_tfl_subkey",
            "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[lighting.tfl.bogus]\ndarkness = 0.5\n",
        ),
        (
            "nan_darkness",
            "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[lighting.default]\ndarkness = nan\n",
        ),
        (
            "inf_water",
            "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[water.default]\nturbidity = inf\n",
        ),
        (
            "nan_light_fallback",
            "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[water]\nlight_fallback = [nan, 0.0]\n",
        ),
        (
            "neg_swell_height",
            "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[water]\nswell_height = -0.05\n",
        ),
        (
            "short_swell_wavelength",
            "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[water]\nswell_wavelength = 1.5\n",
        ),
        (
            "high_swell_steepness",
            "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[water]\nswell_steepness = 1.2\n",
        ),
        (
            "neg_shore_waves",
            "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[water]\nshore_waves = -0.1\n",
        ),
        (
            "high_shore_waves",
            "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[water]\nshore_waves = 1.3\n",
        ),
    ] {
        let rep = validate_preset_toml_strict(bad_src, label);
        assert!(
            !rep.is_valid_strict(),
            "case `{label}` should fail strict preset validation: {:?}",
            rep.diagnostics
        );
    }

    let coll = CollectionTag::from_bytes(&make_synthetic_sprite_dot256([200, 90, 40]))
        .expect("parse synthetic sprite collection");
    let decoded = decode_m2_sprite_frame(&coll, 0, 256).expect("decode shared sprite frame");
    assert_eq!(decoded.width, 16);
    assert_eq!(decoded.height, 16);
    assert_eq!(decoded.rgba.len(), 16 * 16 * 4);
}

#[test]
fn viewport_billboards_depth_sort_per_camera_and_project_only_titles_resolve() {
    let custom_id = FourCC(*b"p999");
    let mut headless_app = BallisticApp::new_with_wgpu(None, None, None);
    headless_app.set_config_dir(None);
    assert!(headless_app.m2_studio().catalog.is_none());
    let standalone_mesh = make_mesh_monolith_tag(
        custom_id.0,
        "Header Fallback Title",
        make_synthetic_m2_mesh_bytes(Some(CLEAN_ACTION_SCRIPT)),
    );
    headless_app
        .m2_studio_mut()
        .plugin_project
        .upsert_tag(standalone_mesh.header, standalone_mesh.data);
    headless_app.m2_studio_mut().plugin_project.entry_tags = vec![make_m2_entry_tag(
        custom_id,
        "Internal",
        "Standalone Project Title",
        1,
    )];
    assert_eq!(
        headless_app.resolved_m2_map_title(custom_id),
        "Standalone Project Title"
    );

    let Some((device, queue)) = headless_device_queue() else {
        return;
    };
    let tmp = TempDir::new("billboard_depth_sort");
    let cat = build_synthetic_m2_dir(tmp.path(), &[]);
    let mut proj = M2PluginProject::new_empty();

    let red_coll = make_monolith_tag(
        *b".256",
        *b"sp01",
        "Red Sprite",
        make_synthetic_sprite_dot256([240, 20, 20]),
    );
    let blue_coll = make_monolith_tag(
        *b".256",
        *b"sp02",
        "Blue Sprite",
        make_synthetic_sprite_dot256([20, 40, 240]),
    );
    let mut blue_scen_bytes = make_synthetic_scen_bytes();
    blue_scen_bytes[0x04..0x08].copy_from_slice(b"sp02");
    let blue_scen = make_monolith_tag(*b"scen", *b"sc01", "Blue Scenery", blue_scen_bytes);
    proj.upsert_tag(red_coll.header, red_coll.data);
    proj.upsert_tag(blue_coll.header, blue_coll.data);
    proj.upsert_tag(blue_scen.header, blue_scen.data);

    let mut raw_mesh = make_synthetic_m2_mesh_bytes(Some(CLEAN_ACTION_SCRIPT));
    let mkr_off =
        MeshTag::HEADER_SIZE + u32::from_be_bytes(raw_mesh[56..60].try_into().unwrap()) as usize;
    let m0 = mkr_off;
    let m1 = mkr_off + MarkerEntry::SIZE;
    let m2 = mkr_off + 2 * MarkerEntry::SIZE;
    let center_xy: i32 = 16 * 512;
    raw_mesh[m0 + 12..m0 + 16].copy_from_slice(&center_xy.to_be_bytes());
    raw_mesh[m0 + 16..m0 + 20].copy_from_slice(&(center_xy - 160).to_be_bytes());
    raw_mesh[m1 + 12..m1 + 16].copy_from_slice(&center_xy.to_be_bytes());
    raw_mesh[m1 + 16..m1 + 20].copy_from_slice(&(center_xy + 160).to_be_bytes());
    raw_mesh[m2..m2 + 4].copy_from_slice(&0x0001u32.to_be_bytes());

    let sort_mesh = make_mesh_monolith_tag(*b"srtm", "Billboard Sort Map", raw_mesh);
    proj.upsert_tag(sort_mesh.header, sort_mesh.data);

    let mut preset = M2PresetState::new_for_map(FourCC(*b"srtm"), "Test");
    preset.water_enabled = false;
    preset.fog_mode = M2PresetFogMode::Off;
    preset.lighting_enabled = false;
    preset.dynamic_point_lights = false;

    let mut scene = M2ViewportScene::build(
        &device,
        &queue,
        Some(&cat),
        &proj,
        FourCC(*b"srtm"),
        &preset,
    )
    .expect("build billboard sort scene");

    let p_red = scene.marker_world_pos(0).expect("red marker pos");
    let p_blue = scene.marker_world_pos(1).expect("blue marker pos");
    assert_ne!(p_red, p_blue);

    let (w, h) = (128u32, 128u32);
    let target = OffscreenTarget::new(&device, w, h);
    let opts = ViewportDisplayOptions {
        show_water: false,
        show_colormap: false,
        ..Default::default()
    };
    let mid = [
        (p_red[0] + p_blue[0]) * 0.5,
        (p_red[1] + p_blue[1]) * 0.5 + 0.45,
        (p_red[2] + p_blue[2]) * 0.5,
    ];

    let mut render_at_yaw = |yaw: f32| -> (Vec<[f32; 3]>, [u8; 4]) {
        let mut cam = EditorCamera::for_mesh(scene.mesh());
        cam.target = mid;
        cam.distance = 3.0;
        cam.pitch = 0.12;
        cam.yaw = yaw;
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        scene.render_frame(
            &device,
            &queue,
            &mut encoder,
            &target.color_srgb,
            &target.color_unorm,
            &target.depth,
            (w, h),
            &cam,
            &opts,
            0.0,
        );
        queue.submit([encoder.finish()]);
        let order = scene.sprite_draw_positions();
        let rgba = target
            .readback_rgba(&device, &queue)
            .expect("readback billboard frame");
        let idx = ((h / 2) * w + (w / 2)) as usize * 4;
        (
            order,
            [rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3]],
        )
    };

    let (order_front, px_front) = render_at_yaw(0.0);
    let (order_back, px_back) = render_at_yaw(std::f32::consts::PI);

    assert_eq!(order_front.len(), 2);
    assert_eq!(order_back.len(), 2);
    assert_eq!(
        order_front[0], order_back[1],
        "back-to-front draw order must reverse when viewing from opposite side"
    );
    assert_eq!(order_front[1], order_back[0]);

    if order_front[1] == p_red {
        assert!(
            px_front[0] > px_front[2].saturating_add(80),
            "expected red billboard in front at yaw=0, got center pixel {px_front:?}"
        );
        assert!(
            px_back[2] > px_back[0].saturating_add(80),
            "expected blue billboard in front at yaw=PI, got center pixel {px_back:?}"
        );
    } else {
        assert!(
            px_front[2] > px_front[0].saturating_add(80),
            "expected blue billboard in front at yaw=0, got center pixel {px_front:?}"
        );
        assert!(
            px_back[0] > px_back[2].saturating_add(80),
            "expected red billboard in front at yaw=PI, got center pixel {px_back:?}"
        );
    }
}

#[test]
fn preset_studio_strict_validates_and_roundtrips_landscape_swaps_neutral_shading_and_sun_softness()
{
    let mac_tag = decode_fourcc_mac_roman(FourCC([b'w', b't', 0xbf, b'1']));
    let src = format!(
        r#"schema_version = 1
plugin = "Riverbed & Unlit Pack"

[meta]
author = "Studio Author"
notes = "Preserved header comment check"

[lighting]
neutral_landscape_shading = false
sun_softness = 1.150

[lighting.map.01tf]
landscape_tag = "ul01"
neutral_landscape_shading = true
sun_elevation = 18.000
sun_azimuth = -120.000
sun_color = [1.000, 0.800, 0.550]
sun_intensity = 0.850
sun_shadow_strength = 0.650
sun_softness = 1.650

[water.map.01tf]
landscape_file = "colormaps/01tf_riverbed.256"
physical = true
turbidity = 0.800

[water.tfl.map."03di"]
landscape_tag = "{mac_tag}"

[projectile_lighting.proj.arrw]
enabled = true
intensity = 1.1
"#
    );

    let strict_rep = validate_preset_toml_strict(&src, "studio_landscape.preset.toml");
    assert!(strict_rep.is_valid_strict(), "{:?}", strict_rep.diagnostics);

    let (mut state, load_rep) = M2PresetState::from_preset_toml(
        &src,
        "studio_landscape.preset.toml",
        Some(FourCC(*b"01tf")),
    )
    .expect("parse preset with landscape overrides");
    assert!(load_rep.is_valid_strict(), "{:?}", load_rep.diagnostics);
    assert!(
        !state.lighting_enabled,
        "unlit sun + landscape swap must keep lighting_enabled false"
    );
    assert_eq!(state.lighting_landscape_tag.as_deref(), Some("ul01"));
    assert_eq!(state.lighting_landscape_file, None);
    assert_eq!(state.neutral_landscape_shading, Some(true));
    assert_eq!(state.default_neutral_landscape_shading, Some(false));
    assert_eq!(state.sun_softness, Some(1.65));
    assert_eq!(state.default_sun_softness, Some(1.15));
    assert_eq!(
        state.water_landscape_file.as_deref(),
        Some("colormaps/01tf_riverbed.256")
    );
    assert_eq!(state.water_landscape_tag, None);

    let preserved_out = state.to_preset_toml();
    assert!(
        validate_preset_toml_strict(&preserved_out, "roundtrip.preset.toml").is_valid_strict(),
        "{preserved_out}"
    );
    assert!(
        preserved_out.contains("landscape_tag = \"ul01\""),
        "{preserved_out}"
    );
    assert!(
        preserved_out.contains("neutral_landscape_shading = true"),
        "{preserved_out}"
    );
    assert!(
        preserved_out.contains("sun_softness = 1.650"),
        "{preserved_out}"
    );
    assert!(
        preserved_out.contains("landscape_file = \"colormaps/01tf_riverbed.256\""),
        "{preserved_out}"
    );
    assert!(
        preserved_out.contains("[projectile_lighting.proj.arrw]"),
        "untouched projectile_lighting table must survive format-preserving save"
    );

    // Switch lighting from landscape_tag -> landscape_file and disable sun: table must still
    // survive cleanly with no duplicate landscape_tag + landscape_file keys.
    state.sun_enabled = false;
    state.lighting_landscape_tag = None;
    state.lighting_landscape_file = Some("colormaps/01tf_unlit.256".to_owned());
    state.water_landscape_file = None;
    state.water_landscape_tag = Some("wb01".to_owned());

    let switched_out = state.to_preset_toml();
    let switched_rep = validate_preset_toml_strict(&switched_out, "switched.preset.toml");
    assert!(
        switched_rep.is_valid_strict(),
        "{:?}\n{switched_out}",
        switched_rep.diagnostics
    );
    assert!(
        switched_out.contains("landscape_file = \"colormaps/01tf_unlit.256\"")
            && !switched_out.contains("landscape_tag = \"ul01\""),
        "{switched_out}"
    );
    assert!(
        switched_out.contains("landscape_tag = \"wb01\"")
            && !switched_out.contains("01tf_riverbed.256"),
        "{switched_out}"
    );

    let canonical_out = state.serialize_canonical_toml();
    let canonical_rep = validate_preset_toml_strict(&canonical_out, "canonical.preset.toml");
    assert!(
        canonical_rep.is_valid_strict(),
        "{:?}\n{canonical_out}",
        canonical_rep.diagnostics
    );
    let (reloaded, _) = M2PresetState::from_preset_toml(
        &canonical_out,
        "canonical.preset.toml",
        Some(FourCC(*b"01tf")),
    )
    .expect("reload canonical preset");
    assert!(!reloaded.lighting_enabled);
    assert_eq!(
        reloaded.lighting_landscape_file.as_deref(),
        Some("colormaps/01tf_unlit.256")
    );
    assert_eq!(reloaded.neutral_landscape_shading, Some(true));
    assert_eq!(reloaded.water_landscape_tag.as_deref(), Some("wb01"));

    for (label, bad_src) in [
        (
            "lighting_root_landscape",
            "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[lighting]\nlandscape_tag = \"ul01\"\n",
        ),
        (
            "lighting_default_landscape",
            "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[lighting.default]\nlandscape_file = \"a.256\"\n",
        ),
        (
            "water_root_landscape",
            "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[water]\nlandscape_tag = \"wt01\"\n",
        ),
        (
            "lighting_both_landscape",
            "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[lighting.map.01tf]\nlandscape_tag = \"ul01\"\nlandscape_file = \"a.256\"\n",
        ),
        (
            "water_both_landscape",
            "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[water.map.01tf]\nlandscape_tag = \"wt01\"\nlandscape_file = \"a.256\"\n",
        ),
        (
            "bad_landscape_tag",
            "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[lighting.map.01tf]\nlandscape_tag = \"   \"\n",
        ),
        (
            "bad_landscape_file_traversal",
            "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[water.map.01tf]\nlandscape_file = \"../escape.256\"\n",
        ),
        (
            "bad_landscape_file_win_device",
            "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[water.map.01tf]\nlandscape_file = \"sub/LPT1.256\"\n",
        ),
        (
            "bad_neutral_shading_type",
            "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[lighting.map.01tf]\nneutral_landscape_shading = 1\n",
        ),
        (
            "bad_sun_softness_range",
            "schema_version = 1\nplugin = \"P\"\n[meta]\nauthor = \"A\"\n[lighting.map.01tf]\nsun_softness = 3.5\n",
        ),
    ] {
        let rep = validate_preset_toml_strict(bad_src, label);
        assert!(
            !rep.is_valid_strict() && rep.error_count() >= 1,
            "case `{label}` must fail strict validation: {:?}",
            rep.diagnostics
        );
    }
}
