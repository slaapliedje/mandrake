use mandrake_common::FourCC;
use mandrake_tag::TagArchive;
use mandrake_tag::m3::{SkanTag, SkmdPart, SkmdTag};
use mandrake_view::m3::{PreparedSkmdPart, resolve_skan_state_anim};
use mandrake_view::model::ModelVertex;

use crate::model::{M3GpuStaticPart, M3ModelRenderer};
use crate::textures::{TxstBindGroupCache, tag_data};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct M3LocalBounds {
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub center: [f32; 3],
    pub radius: f32,
}

impl M3LocalBounds {
    pub fn from_vertices(verts: &[ModelVertex]) -> Option<Self> {
        if verts.is_empty() {
            return None;
        }
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for v in verts {
            for axis in 0..3 {
                min[axis] = min[axis].min(v.position[axis]);
                max[axis] = max[axis].max(v.position[axis]);
            }
        }
        let center = [
            (min[0] + max[0]) * 0.5,
            (min[1] + max[1]) * 0.5,
            (min[2] + max[2]) * 0.5,
        ];
        let dx = (max[0] - min[0]) * 0.5;
        let dy = (max[1] - min[1]) * 0.5;
        let dz = (max[2] - min[2]) * 0.5;
        let radius = (dx * dx + dy * dy + dz * dz).sqrt();
        Some(Self {
            min,
            max,
            center,
            radius,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum M3BoneEffectTag {
    Lpgr(FourCC),
    Loli(FourCC),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct M3BoneAttachment {
    pub local_pos: [f32; 3],
    pub tag: M3BoneEffectTag,
}

pub struct M3StaticSkmdPart {
    pub gpu: M3GpuStaticPart,
    pub vertex_buffer: wgpu::Buffer,
    pub bounds: Option<M3LocalBounds>,
    pub weight: u32,
    pub scale: f32,
    pub skmd_attachments: Vec<(usize, FourCC)>,
    pub attach_bones: Vec<[[f32; 4]; 4]>,
}

pub struct M3StaticSkmd {
    pub parts: Vec<M3StaticSkmdPart>,
    pub attachments: Vec<M3BoneAttachment>,
}

impl M3StaticSkmd {
    pub fn pick_part_index(&self, sequence_index: i16, seed: usize) -> usize {
        if self.parts.len() <= 1 {
            return 0;
        }
        if sequence_index >= 0 && (sequence_index as usize) < self.parts.len() {
            return sequence_index as usize;
        }
        let total: u32 = self.parts.iter().map(|p| p.weight).sum();
        if total == 0 {
            return seed % self.parts.len();
        }
        let mut target = (seed.wrapping_mul(2_654_435_761) as u32) % total;
        for (i, part) in self.parts.iter().enumerate() {
            if target < part.weight {
                return i;
            }
            target -= part.weight;
        }
        0
    }

    pub fn part_bounds(&self, part_idx: usize) -> Option<M3LocalBounds> {
        self.parts.get(part_idx).and_then(|p| p.bounds)
    }
}

pub struct UploadedSkmdPart {
    pub prepared: PreparedSkmdPart,
    pub gpu: M3GpuStaticPart,
    pub vertex_buffer: wgpu::Buffer,
    pub bones: Vec<[[f32; 4]; 4]>,
    pub bounds: Option<M3LocalBounds>,
}

#[allow(clippy::too_many_arguments)]
pub fn upload_skmd_part_pose(
    archive: &TagArchive,
    part: &SkmdPart,
    skan: Option<&SkanTag>,
    anim_index: usize,
    frame_index: usize,
    primary_color: Option<[u8; 3]>,
    secondary_color: Option<[u8; 3]>,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &M3ModelRenderer,
    txst_cache: &mut TxstBindGroupCache,
) -> Option<UploadedSkmdPart> {
    let prepared = PreparedSkmdPart::from_part(part)?;
    let (tex_bg, alpha_tested) = txst_cache.get_or_load(
        archive,
        part.texture_stack,
        primary_color,
        secondary_color,
        device,
        queue,
        renderer,
    )?;
    let (verts, bones) = prepared.skin_frame_with_bones(skan, anim_index, frame_index);
    let bounds = M3LocalBounds::from_vertices(&verts);
    let gpu =
        renderer.upload_static_part_with_alpha(device, prepared.indices(), tex_bg, alpha_tested);
    let vertex_buffer = renderer.upload_vertices(device, &verts);
    Some(UploadedSkmdPart {
        prepared,
        gpu,
        vertex_buffer,
        bones,
        bounds,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn load_static_skmd_cached(
    archive: &TagArchive,
    skmd_id: FourCC,
    preferred_state: &str,
    primary_color: Option<[u8; 3]>,
    secondary_color: Option<[u8; 3]>,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &M3ModelRenderer,
    txst_cache: &mut TxstBindGroupCache,
) -> Option<M3StaticSkmd> {
    let raw = tag_data(archive, b"skmd", skmd_id)?;
    let skmd = SkmdTag::from_bytes(&raw).ok()?;
    let skan = skmd
        .skan_tag
        .and_then(|id| tag_data(archive, b"skan", id))
        .and_then(|d| SkanTag::from_bytes(&d).ok());

    let default_anim = skan
        .as_ref()
        .and_then(|s| resolve_skan_state_anim(s, preferred_state))
        .unwrap_or(0);

    let mut parts = Vec::new();
    let mut attachments = Vec::new();

    for part in &skmd.parts {
        let scale = if part.scale.is_finite() && part.scale > 0.0 {
            part.scale
        } else {
            1.0
        };
        let mut skmd_attachments = Vec::new();
        for (bi, bone) in part.bones.iter().enumerate() {
            if let Some(loli_tag) = bone.loli_tag {
                let bp = bone.bind_position;
                attachments.push(M3BoneAttachment {
                    local_pos: [bp[0] * scale, bp[2] * scale, -bp[1] * scale],
                    tag: M3BoneEffectTag::Loli(loli_tag),
                });
            }
            if let Some(lpgr_tag) = bone.lpgr_tag {
                let bp = bone.bind_position;
                attachments.push(M3BoneAttachment {
                    local_pos: [bp[0] * scale, bp[2] * scale, -bp[1] * scale],
                    tag: M3BoneEffectTag::Lpgr(lpgr_tag),
                });
            }
            if let Some(child_skmd) = bone.skmd_tag {
                skmd_attachments.push((bi, child_skmd));
            }
        }
        let Some(uploaded) = upload_skmd_part_pose(
            archive,
            part,
            skan.as_ref(),
            default_anim,
            0,
            primary_color,
            secondary_color,
            device,
            queue,
            renderer,
            txst_cache,
        ) else {
            continue;
        };
        let attach_bones = skmd_attachments
            .iter()
            .filter_map(|&(bi, _)| uploaded.bones.get(bi).copied())
            .collect();
        parts.push(M3StaticSkmdPart {
            gpu: uploaded.gpu,
            vertex_buffer: uploaded.vertex_buffer,
            bounds: uploaded.bounds,
            weight: part.permutation_weight(),
            scale,
            skmd_attachments,
            attach_bones,
        });
    }

    if parts.is_empty() && attachments.is_empty() {
        return None;
    }

    Some(M3StaticSkmd { parts, attachments })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_bounds_computes_extents_center_and_radius() {
        let verts = [
            ModelVertex {
                position: [-1.0, 0.0, -2.0],
                normal: [0.0, 1.0, 0.0],
                uv: [0.0, 0.0],
                alpha: 1.0,
            },
            ModelVertex {
                position: [3.0, 4.0, 2.0],
                normal: [0.0, 1.0, 0.0],
                uv: [1.0, 1.0],
                alpha: 1.0,
            },
        ];
        let b = M3LocalBounds::from_vertices(&verts).expect("bounds");
        assert_eq!(b.min, [-1.0, 0.0, -2.0]);
        assert_eq!(b.max, [3.0, 4.0, 2.0]);
        assert_eq!(b.center, [1.0, 2.0, 0.0]);
        assert!((b.radius - (4.0f32 + 4.0 + 4.0).sqrt()).abs() < 1e-5);
        assert!(M3LocalBounds::from_vertices(&[]).is_none());
    }

    fn make_synthetic_skmd_part_bytes(txst_id: Option<FourCC>) -> Vec<u8> {
        use mandrake_tag::m3::SkmdBone;
        let bone_count = 1usize;
        let max_v = 3usize;
        let tri_cnt = 1usize;
        let qv_cnt = 4usize;
        let wref_cnt = max_v * 2;

        let uv_off = (SkmdPart::HEADER_SIZE + bone_count * SkmdBone::SIZE + 15) & !15;
        let lod_off = (uv_off + max_v * 8 + 15) & !15;
        let tris_off = lod_off + 0x24;
        let wpb_off = tris_off + tri_cnt * 6;
        let ec_off = wpb_off + bone_count * 2 - max_v * 2;
        let mvt_off = ec_off + max_v * 2;
        let wref_off = mvt_off + tri_cnt * 2;
        let vwc_off = wref_off + wref_cnt * 2;
        let qv_off = (vwc_off + max_v + 15) & !15;
        let total_len = qv_off + qv_cnt * 16;

        let mut raw = vec![0u8; total_len];
        raw[0..4].copy_from_slice(b"part");
        if let Some(id) = txst_id {
            raw[0x20..0x24].copy_from_slice(&id.0);
        } else {
            raw[0x20..0x24].fill(0xff);
        }
        raw[0x24..0x26].copy_from_slice(&(qv_cnt as u16).to_be_bytes());
        raw[0x26..0x28].copy_from_slice(&(max_v as u16).to_be_bytes());
        raw[0x28..0x2a].copy_from_slice(&(max_v as u16).to_be_bytes());
        raw[0x2a..0x2c].copy_from_slice(&1u16.to_be_bytes());
        raw[0x2c..0x2e].copy_from_slice(&(bone_count as u16).to_be_bytes());
        raw[0x34..0x38].copy_from_slice(&1.0f32.to_be_bytes());

        let bone_base = SkmdPart::HEADER_SIZE;
        raw[bone_base..bone_base + 4].copy_from_slice(b"root");
        raw[bone_base + 68..bone_base + 70].copy_from_slice(&(-1i16).to_be_bytes());
        raw[bone_base + 0x54..bone_base + 0x58].copy_from_slice(&1.0f32.to_be_bytes());
        raw[bone_base + 0x74..bone_base + 0x78].fill(0xff);

        let desc = SkmdPart::GROUP_TABLE_OFFSET;
        raw[desc..desc + 2].copy_from_slice(&(max_v as u16).to_be_bytes());
        raw[desc + 2..desc + 4].copy_from_slice(&(max_v as u16).to_be_bytes());
        raw[desc + 4..desc + 8].copy_from_slice(&(lod_off as u32).to_le_bytes());
        raw[desc + 8..desc + 12].copy_from_slice(&((total_len - lod_off) as u32).to_be_bytes());

        raw[lod_off..lod_off + 2].copy_from_slice(&(qv_cnt as u16).to_be_bytes());
        raw[lod_off + 4..lod_off + 6].copy_from_slice(&(tri_cnt as u16).to_be_bytes());
        raw[lod_off + 6..lod_off + 8].copy_from_slice(&(wref_cnt as u16).to_be_bytes());

        raw[tris_off..tris_off + 2].copy_from_slice(&0u16.to_be_bytes());
        raw[tris_off + 2..tris_off + 4].copy_from_slice(&1u16.to_be_bytes());
        raw[tris_off + 4..tris_off + 6].copy_from_slice(&2u16.to_be_bytes());
        raw[wpb_off..wpb_off + 2].copy_from_slice(&(qv_cnt as u16).to_be_bytes());

        for v in 0..max_v {
            raw[vwc_off + v] = 1;
            let base = wref_off + v * 4;
            raw[base..base + 2].copy_from_slice(&(v as u16).to_be_bytes());
            raw[base + 2..base + 4].copy_from_slice(&3u16.to_be_bytes());
        }
        let qvs = [
            [0.0f32, 0.0, 0.0, 1.0],
            [1.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, 1.0, 1.0],
            [0.0, 0.0, -1.0, 0.0],
        ];
        for (i, qv) in qvs.iter().enumerate() {
            let base = qv_off + i * 16;
            for (j, &val) in qv.iter().enumerate() {
                raw[base + j * 4..base + j * 4 + 4].copy_from_slice(&val.to_be_bytes());
            }
        }
        assert!(SkmdPart::from_bytes(&raw, 1).is_ok());
        raw
    }

    fn make_synthetic_skmd_tag_bytes(part_txsts: &[Option<FourCC>]) -> Vec<u8> {
        let mut raw = vec![0u8; SkmdTag::HEADER_SIZE];
        raw[0..4].fill(0xff);
        raw[8..10].copy_from_slice(&(part_txsts.len() as u16).to_be_bytes());
        for (i, &txst) in part_txsts.iter().enumerate() {
            let part_bytes = make_synthetic_skmd_part_bytes(txst);
            let off = raw.len();
            let sz = part_bytes.len();
            let desc = 0x0c + i * 16;
            raw[desc..desc + 4].copy_from_slice(&(off as u32).to_be_bytes());
            raw[desc + 4..desc + 8].copy_from_slice(&(sz as u32).to_be_bytes());
            raw[desc + 8..desc + 12].copy_from_slice(&1u32.to_be_bytes());
            raw.extend_from_slice(&part_bytes);
        }
        assert!(SkmdTag::from_bytes(&raw).is_ok());
        raw
    }

    #[test]
    fn skmd_loader_skips_untextured_missing_txst_parts_and_keeps_textured_parts() {
        use mandrake_tag::m3::{TxstFormat, TxstStack, TxstTag, TxstTexture};
        use mandrake_tag::tfl::gor::GorTagHeader;

        fn block_on<F: core::future::Future>(f: F) -> F::Output {
            let mut f = core::pin::pin!(f);
            let mut cx = core::task::Context::from_waker(core::task::Waker::noop());
            loop {
                if let core::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                    return v;
                }
                std::thread::yield_now();
            }
        }
        let instance = wgpu::Instance::default();
        let Ok(adapter) =
            block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
        else {
            return;
        };
        let Ok((device, queue)) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: adapter.limits(),
            ..Default::default()
        })) else {
            return;
        };
        let config = mandrake_render::RenderPipelineConfig {
            width: 32,
            height: 32,
            target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };
        let terrain = mandrake_render::TerrainRenderer::new(&device, &queue, &config);
        let renderer =
            M3ModelRenderer::new(&device, &queue, &terrain.uniform_bind_group_layout, &config);

        let valid_txst_id = FourCC::new(*b"txok");
        let missing_txst_id = FourCC::new(*b"txno");
        let untextured_skmd_id = FourCC::new(*b"skno");
        let mixed_skmd_id = FourCC::new(*b"skmx");

        let txst_bytes = TxstTag {
            stacks: vec![TxstStack {
                flags: 0,
                textures: vec![TxstTexture {
                    format: TxstFormat::RawRgba32,
                    flags: 0,
                    width: 2,
                    height: 2,
                    metadata: [0; 3],
                    data: vec![
                        90, 140, 210, 255, 90, 140, 210, 255, 90, 140, 210, 255, 90, 140, 210, 255,
                    ],
                }],
            }],
        }
        .to_bytes()
        .expect("serialize txst");
        let untextured_skmd_bytes = make_synthetic_skmd_tag_bytes(&[None, Some(missing_txst_id)]);
        let mixed_skmd_bytes =
            make_synthetic_skmd_tag_bytes(&[None, Some(valid_txst_id), Some(missing_txst_id)]);

        let make_hdr = |group: [u8; 4], id: FourCC, size: usize| GorTagHeader {
            name: id.as_str().into(),
            name_bytes: [0; 32],
            group: FourCC::new(group),
            id,
            reserved: 0,
            version: 1,
            unknown_2c: 0,
            flags: 0,
            offset: 0,
            size: size as u32,
            user_data: 0,
        };
        let archive = TagArchive::from_tfl_tags(
            "test",
            vec![
                (
                    make_hdr(*b"txst", valid_txst_id, txst_bytes.len()),
                    txst_bytes,
                ),
                (
                    make_hdr(*b"skmd", untextured_skmd_id, untextured_skmd_bytes.len()),
                    untextured_skmd_bytes,
                ),
                (
                    make_hdr(*b"skmd", mixed_skmd_id, mixed_skmd_bytes.len()),
                    mixed_skmd_bytes,
                ),
            ],
        );

        let mut cache = TxstBindGroupCache::default();
        assert!(
            load_static_skmd_cached(
                &archive,
                untextured_skmd_id,
                "idle",
                None,
                None,
                &device,
                &queue,
                &renderer,
                &mut cache,
            )
            .is_none(),
            "skmd whose parts all lack a valid txst must be skipped instead of drawing grey placeholders"
        );

        let loaded = load_static_skmd_cached(
            &archive,
            mixed_skmd_id,
            "idle",
            None,
            None,
            &device,
            &queue,
            &renderer,
            &mut cache,
        )
        .expect("mixed skmd keeps valid textured part");
        assert_eq!(loaded.parts.len(), 1);
    }
}
