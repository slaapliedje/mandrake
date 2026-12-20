use std::collections::HashMap;
use std::ops::Range;
use std::sync::Mutex;

use mandrake_common::{FourCC, LocalRandom};
use mandrake_m3_in_m2::M3InM2Map;
use mandrake_m3_render::tree_sway::{SkmdSwayMesh, TreeSwayInstance};
use mandrake_m3_render::{
    M3DetailRenderer, M3GpuStaticPart, M3InstanceBuffer, M3InstancedBatch, M3ModelRenderer,
    M3ModelUniforms, M3WaterRenderer, TxstBindGroupCache, load_m3_mesh_envmap_rgba,
};
use mandrake_render::vertex::VertexLayout;
use mandrake_render::{
    BillboardRenderer, LandscapeTexture, RenderPipelineConfig, TerrainMesh, TerrainRenderer,
};
use mandrake_tag::m3::{M3SceneryTag, SkanTag, SkmdTag, TxstTag};
use mandrake_tag::media::MediaDefinition;
use mandrake_tag::{ObjectDefinition, TagArchive};
use mandrake_view::billboard::{
    BILLBOARD_FLAG_MEDIA_EFFECT, BILLBOARD_FLAG_REFLECTION, BILLBOARD_FLAG_SUBMERGED,
    BillboardInstance, SpritePassOrder, SpriteStep, sprite_category_steps,
};
use mandrake_view::camera::Camera;
use mandrake_view::landscape::{OverlayMode, PixelRect, ShadeOverlay};
use mandrake_view::m3::{
    M3WaterParams, PreparedSkmdPart, build_m3_detail_map, extract_m3_water_textures,
    m3_model_matrix, resolve_skan_state_anim,
};
use mandrake_view::media::{MediaSurface, MediaWobble};
use mandrake_view::model::ModelVertex;
use tracing::info;

use crate::visuals::{M3InM2Visuals, classify_is_small_prop, part_vertical_height};

const MARKER_TYPE_SCENERY: i16 = 1;
const MARKER_FLAG_INVISIBLE: u32 = 0x0001;
const BASE_MODEL_CULL_RADIUS: f32 = 40.0;
const TEXTURE_COPY_OFFSET_ALIGNMENT: usize = 512;

pub struct M3WorldTargets<'v> {
    pub color: &'v wgpu::TextureView,
    pub interface: &'v wgpu::TextureView,
    pub depth: &'v wgpu::TextureView,
    pub color_texture: Option<&'v wgpu::Texture>,
}

#[derive(Clone, Copy)]
pub struct M3StainBitmap<'a> {
    pub width: u16,
    pub height: u16,
    pub key_x: i16,
    pub key_y: i16,
    pub mask: &'a [u8],
    pub color: &'a [u8],
    pub color_table: &'a [[u16; 4]],
}

#[derive(Clone, Copy)]
pub enum M3LandscapeEdit<'a> {
    Bloody {
        point: (i32, i32),
    },
    Stain {
        point: [i32; 2],
        bitmap: Option<M3StainBitmap<'a>>,
    },
    Footstep {
        point: (i32, i32),
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ShadowSignature {
    x: i32,
    y: i32,
    width: i16,
    height: i16,
    row_bytes: i16,
    intensity: u16,
    mode: u8,
    pixels_hash: u64,
}

impl ShadowSignature {
    fn of(ov: &ShadeOverlay<'_>) -> Self {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in ov.pixels {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        Self {
            x: ov.x,
            y: ov.y,
            width: ov.width,
            height: ov.height,
            row_bytes: ov.row_bytes,
            intensity: ov.intensity,
            mode: match ov.mode {
                OverlayMode::Darken => 0,
                OverlayMode::Lighten => 1,
                OverlayMode::Min => 2,
            },
            pixels_hash: h,
        }
    }
}

fn tag_data(archive: &TagArchive, group: &[u8; 4], id: FourCC) -> Option<Vec<u8>> {
    let entry = archive.find_tag_by_id(FourCC::new(*group), id)?;
    archive.get_tag_data(entry).ok()
}

fn object_scale_for(archive: &TagArchive, obj_id: Option<FourCC>) -> f32 {
    let Some(id) = obj_id else { return 1.0 };
    let Some(raw) = tag_data(archive, b"obje", id) else {
        return 1.0;
    };
    ObjectDefinition::from_bytes(id, &raw)
        .ok()
        .map_or(1.0, |o| (f32::from(o.scale) / 256.0).clamp(0.05, 16.0))
}

fn stain_mirror(random: &mut LocalRandom) -> (bool, bool) {
    let x = random.next_u16() & 1 != 0;
    let y = random.next_u16() & 1 != 0;
    (x, y)
}

struct CachedSceneryPart {
    prepared: PreparedSkmdPart,
    sway_mesh: Option<SkmdSwayMesh>,
    gpu: M3GpuStaticPart,
    static_vb: wgpu::Buffer,
    weight: u32,
    local_vertical_height: f32,
    anim_vb: Option<wgpu::Buffer>,
}

struct CachedScenerySkmd {
    parts: Vec<CachedSceneryPart>,
    skan: Option<SkanTag>,
    default_anim: usize,
    anim_frame_count: usize,
}

impl CachedScenerySkmd {
    fn pick_part_index(&self, seq_idx: i16, marker_idx: usize) -> usize {
        if self.parts.is_empty() {
            return 0;
        }
        if seq_idx >= 0 && (seq_idx as usize) < self.parts.len() {
            return seq_idx as usize;
        }
        let total_weight: u32 = self.parts.iter().map(|p| p.weight.max(1)).sum();
        if total_weight == 0 {
            return marker_idx % self.parts.len();
        }
        let mut pick = (marker_idx.wrapping_mul(2654435761) as u32) % total_weight;
        for (i, p) in self.parts.iter().enumerate() {
            let w = p.weight.max(1);
            if pick < w {
                return i;
            }
            pick -= w;
        }
        0
    }
}

struct PlacedSceneryModel {
    skmd_idx: usize,
    part_idx: usize,
    world_pos: [f32; 3],
    uniforms: M3ModelUniforms,
    sway: Option<(TreeSwayInstance, wgpu::Buffer)>,
    occludes_sprites: bool,
    is_small_prop: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Category4Ranges {
    pub(crate) reflections: Vec<Range<u32>>,
    pub(crate) submerged: Vec<Range<u32>>,
    pub(crate) media_effects: Vec<Range<u32>>,
}

impl Category4Ranges {
    pub(crate) fn clear(&mut self) {
        self.reflections.clear();
        self.submerged.clear();
        self.media_effects.clear();
    }
}

fn push_index_range(ranges: &mut Vec<Range<u32>>, index: u32) {
    match ranges.last_mut() {
        Some(last) if last.end == index => last.end = index + 1,
        _ => ranges.push(index..index + 1),
    }
}

pub(crate) fn partition_category4_ranges_into(
    billboards: &[BillboardInstance],
    order: &SpritePassOrder,
    out: &mut Category4Ranges,
) {
    out.clear();
    let end = order.reflections.end.min(billboards.len() as u32);
    let start = order.reflections.start.min(end);
    for idx in start..end {
        let flags = billboards[idx as usize].flags;
        if (flags & BILLBOARD_FLAG_REFLECTION) != 0 {
            push_index_range(&mut out.reflections, idx);
        } else if (flags & BILLBOARD_FLAG_SUBMERGED) != 0 {
            push_index_range(&mut out.submerged, idx);
        } else if (flags & BILLBOARD_FLAG_MEDIA_EFFECT) != 0 {
            push_index_range(&mut out.media_effects, idx);
        }
    }
}

#[cfg(test)]
pub(crate) fn partition_category4_ranges(
    billboards: &[BillboardInstance],
    order: &SpritePassOrder,
) -> Category4Ranges {
    let mut out = Category4Ranges::default();
    partition_category4_ranges_into(billboards, order, &mut out);
    out
}

const M3_WATER_REFLECTION_SHADER_APPEND: &str = r#"
@vertex
fn vs_m3_water_reflection(
    @builtin(vertex_index) vertex_idx: u32,
    instance: InstanceInput,
) -> VertexOutput {
    if ((instance.flags & 4u) != 0u) {
        return culled_vertex(instance);
    }
    var out = billboard_vertex(vertex_idx, instance);
    if ((instance.flags & 37376u) == 4608u
        && out.clip_position.w > 0.0
        && out.clip_position.z >= 0.0)
    {
        let cs = scene.view_proj * vec4<f32>(out.world_pos, 1.0);
        if (cs.w > 0.0) {
            out.clip_position.z = (cs.z / cs.w) * out.clip_position.w;
        }
    }
    return out;
}
"#;

fn create_water_reflection_pipeline(
    device: &wgpu::Device,
    uniform_bind_group_layout: &wgpu::BindGroupLayout,
    interface_format: wgpu::TextureFormat,
    depth_format: Option<wgpu::TextureFormat>,
) -> wgpu::RenderPipeline {
    let texture_bind_group_layout =
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("M3 Water Reflection Texture Bind Group Layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("M3 Water Reflection Pipeline Layout"),
        bind_group_layouts: &[
            Some(uniform_bind_group_layout),
            Some(&texture_bind_group_layout),
        ],
        immediate_size: 0,
    });
    let shader_src = format!(
        "{}{}",
        BillboardRenderer::BILLBOARD_SHADER_SRC,
        M3_WATER_REFLECTION_SHADER_APPEND
    );
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("M3 Water Reflection WGSL Shader"),
        source: wgpu::ShaderSource::Wgsl(shader_src.into()),
    });
    let frag_entry = if interface_format.is_srgb() {
        "fs_main_srgb"
    } else {
        "fs_main"
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("M3 Water Reflection Pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_m3_water_reflection"),
            buffers: &[Some(BillboardInstance::desc())],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some(frag_entry),
            targets: &[Some(wgpu::ColorTargetState {
                format: interface_format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: depth_format.map(|format| wgpu::DepthStencilState {
            format,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

struct M3WaterGpu {
    renderer: M3WaterRenderer,
    lowered_terrain_vb: wgpu::Buffer,
    reflection_pipeline: wgpu::RenderPipeline,
}

struct BatchSpec {
    skmd_idx: usize,
    part_idx: usize,
    sway_placed_idx: Option<usize>,
    instances: Range<u32>,
}

struct ShadowBounds {
    idx: usize,
    m2_x0: i32,
    m2_y0: i32,
    sx0: i32,
    sy0: i32,
    sx1: i32,
    sy1: i32,
    strength: f32,
}

struct LandscapeCpuState {
    width: u32,
    height: u32,
    base_rgba: Vec<u8>,
    rgba: Vec<u8>,
    edits_applied: usize,
    stain_random: LocalRandom,
}

impl LandscapeCpuState {
    fn new(width: u32, height: u32, rgba: Vec<u8>) -> Self {
        let base_rgba = rgba.clone();
        Self {
            width,
            height,
            base_rgba,
            rgba,
            edits_applied: 0,
            stain_random: LocalRandom::new(0),
        }
    }

    fn apply_edits<'a>(
        &mut self,
        cell_width: u16,
        cell_height: u16,
        edits_total: usize,
        mut resolve_edit: impl FnMut(usize) -> M3LandscapeEdit<'a>,
        is_media: impl Fn(i32, i32) -> bool,
        dirty_rects: &mut Vec<PixelRect>,
    ) {
        let tex_w = self.width;
        let tex_h = self.height;
        let tex_w_i = tex_w as i32;
        let tex_h_i = tex_h as i32;
        let map_world_w = i32::from(cell_width) * 512;
        let map_world_h = i32::from(cell_height) * 512;
        if map_world_w <= 0 || map_world_h <= 0 {
            self.edits_applied = edits_total;
            return;
        }
        let m2_map_w = f32::from(cell_width) * 8.0;
        let m2_map_h = f32::from(cell_height) * 8.0;
        let scale_x = tex_w as f32 / m2_map_w;
        let scale_y = tex_h as f32 / m2_map_h;

        let mut rewound = false;
        if edits_total < self.edits_applied {
            self.rgba.copy_from_slice(&self.base_rgba);
            self.edits_applied = 0;
            self.stain_random = LocalRandom::new(0);
            rewound = true;
            if tex_w > 0 && tex_h > 0 {
                dirty_rects.push(PixelRect {
                    x: 0,
                    y: 0,
                    width: tex_w,
                    height: tex_h,
                });
            }
        }

        if edits_total > self.edits_applied {
            let mut min_x = tex_w_i;
            let mut min_y = tex_h_i;
            let mut max_x = -1i32;
            let mut max_y = -1i32;
            let mut mark_dirty = |x: i32, y: i32| {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            };

            let rgba = &mut self.rgba;
            for edit_idx in self.edits_applied..edits_total {
                match resolve_edit(edit_idx) {
                    M3LandscapeEdit::Bloody { point: (wx, wy) } => {
                        let m2_px = wx >> 6;
                        let m2_py = wy >> 6;
                        if is_media(m2_px, m2_py) {
                            continue;
                        }
                        let px0 = ((m2_px as f32) * scale_x).floor() as i32;
                        let py0 = ((m2_py as f32) * scale_y).floor() as i32;
                        let px1 = (((m2_px + 1) as f32) * scale_x).ceil() as i32;
                        let py1 = (((m2_py + 1) as f32) * scale_y).ceil() as i32;
                        let shade_drop = 0.88 - (self.stain_random.next_u16() & 7) as f32 * 0.008;
                        for py in py0.max(0)..py1.min(tex_h_i) {
                            for px in px0.max(0)..px1.min(tex_w_i) {
                                let idx = ((py as u32 * tex_w + px as u32) * 4) as usize;
                                let r = f32::from(rgba[idx]);
                                let g = f32::from(rgba[idx + 1]);
                                let b = f32::from(rgba[idx + 2]);
                                let nr = (r * 0.72 + 78.0 * 0.28).min(96.0).max(r * 0.65);
                                let ng = (g * 0.62 * shade_drop).max(8.0);
                                let nb = (b * 0.60 * shade_drop).max(6.0);
                                rgba[idx] = nr as u8;
                                rgba[idx + 1] = ng as u8;
                                rgba[idx + 2] = nb as u8;
                                mark_dirty(px, py);
                            }
                        }
                    }
                    M3LandscapeEdit::Stain { point, bitmap } => {
                        let mirror = stain_mirror(&mut self.stain_random);
                        let Some(bitmap) = bitmap else {
                            continue;
                        };
                        let m2_x0 = (point[0] >> 6) - i32::from(bitmap.key_x);
                        let m2_y0 = (point[1] >> 6) - i32::from(bitmap.key_y);
                        let bw = i32::from(bitmap.width);
                        let bh = i32::from(bitmap.height);
                        let px0 = ((m2_x0 as f32) * scale_x).floor() as i32;
                        let py0 = ((m2_y0 as f32) * scale_y).floor() as i32;
                        let px1 = (((m2_x0 + bw) as f32) * scale_x).ceil() as i32;
                        let py1 = (((m2_y0 + bh) as f32) * scale_y).ceil() as i32;
                        for py in py0.max(0)..py1.min(tex_h_i) {
                            let m2_py = (py as f32 / scale_y).floor() as i32;
                            let row = m2_py - m2_y0;
                            if row < 0 || row >= bh {
                                continue;
                            }
                            let sy = if mirror.1 { bh - 1 - row } else { row };
                            for px in px0.max(0)..px1.min(tex_w_i) {
                                let m2_px = (px as f32 / scale_x).floor() as i32;
                                if is_media(m2_px, m2_py) {
                                    continue;
                                }
                                let col = m2_px - m2_x0;
                                if col < 0 || col >= bw {
                                    continue;
                                }
                                let sx = if mirror.0 { bw - 1 - col } else { col };
                                let si = (sy * bw + sx) as usize;
                                let mask = bitmap.mask.get(si).copied().unwrap_or(0);
                                let cidx = bitmap.color.get(si).copied().unwrap_or(0);
                                if mask == 0 && cidx == 0 {
                                    continue;
                                }
                                let idx = ((py as u32 * tex_w + px as u32) * 4) as usize;
                                if mask > 0 {
                                    let keep = (255 - u32::from(mask)) as f32 / 255.0;
                                    rgba[idx] = (f32::from(rgba[idx]) * keep) as u8;
                                    rgba[idx + 1] = (f32::from(rgba[idx + 1]) * keep) as u8;
                                    rgba[idx + 2] = (f32::from(rgba[idx + 2]) * keep) as u8;
                                }
                                if cidx != 0
                                    && let Some(c) = bitmap.color_table.get(usize::from(cidx))
                                {
                                    let sr = (c[0] >> 8) as f32;
                                    let sg = (c[1] >> 8) as f32;
                                    let sb = (c[2] >> 8) as f32;
                                    rgba[idx] = ((f32::from(rgba[idx]) + sr) * 0.5) as u8;
                                    rgba[idx + 1] = ((f32::from(rgba[idx + 1]) + sg) * 0.5) as u8;
                                    rgba[idx + 2] = ((f32::from(rgba[idx + 2]) + sb) * 0.5) as u8;
                                }
                                mark_dirty(px, py);
                            }
                        }
                    }
                    M3LandscapeEdit::Footstep { point: (wx, wy) } => {
                        if is_media(wx >> 6, wy >> 6) {
                            continue;
                        }
                        let px = ((wx as i64 * i64::from(tex_w_i)) / i64::from(map_world_w)) as i32;
                        let py = ((wy as i64 * i64::from(tex_h_i)) / i64::from(map_world_h)) as i32;
                        if px >= 0 && px < tex_w_i && py >= 0 && py < tex_h_i {
                            let idx = ((py as u32 * tex_w + px as u32) * 4) as usize;
                            rgba[idx] = (f32::from(rgba[idx]) * 0.92) as u8;
                            rgba[idx + 1] = (f32::from(rgba[idx + 1]) * 0.92) as u8;
                            rgba[idx + 2] = (f32::from(rgba[idx + 2]) * 0.92) as u8;
                            mark_dirty(px, py);
                        }
                    }
                }
            }

            self.edits_applied = edits_total;
            if !rewound && max_x >= min_x && max_y >= min_y {
                dirty_rects.push(PixelRect {
                    x: min_x as u32,
                    y: min_y as u32,
                    width: (max_x - min_x + 1) as u32,
                    height: (max_y - min_y + 1) as u32,
                });
            }
        }
    }
}

fn take_reused_batch_vec<'a>(
    slot: &Mutex<Vec<M3InstancedBatch<'static>>>,
) -> Vec<M3InstancedBatch<'a>> {
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    let mut empty = std::mem::take(&mut *guard);
    empty.clear();
    empty
        .into_iter()
        .map(|_| -> M3InstancedBatch<'a> { unreachable!() })
        .collect()
}

fn return_reused_batch_vec<'a>(
    slot: &Mutex<Vec<M3InstancedBatch<'static>>>,
    mut buf: Vec<M3InstancedBatch<'a>>,
) {
    buf.clear();
    let empty: Vec<M3InstancedBatch<'static>> = buf
        .into_iter()
        .map(|_| -> M3InstancedBatch<'static> { unreachable!() })
        .collect();
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    if empty.capacity() >= guard.capacity() {
        *guard = empty;
    }
}

fn load_scenery_skmd(
    archive: &TagArchive,
    skmd_id: FourCC,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &M3ModelRenderer,
    txst_cache: &mut TxstBindGroupCache,
) -> Option<CachedScenerySkmd> {
    let raw = tag_data(archive, b"skmd", skmd_id)?;
    let skmd = SkmdTag::from_bytes(&raw).ok()?;
    let skan = skmd
        .skan_tag
        .and_then(|id| tag_data(archive, b"skan", id))
        .and_then(|d| SkanTag::from_bytes(&d).ok());

    let default_anim = skan
        .as_ref()
        .and_then(|s| resolve_skan_state_anim(s, "idle"))
        .unwrap_or(0);
    let anim_frame_count = skan
        .as_ref()
        .and_then(|s| s.animations.get(default_anim))
        .map_or(0, |a| a.frames.len());

    let mut parts = Vec::new();
    for part in &skmd.parts {
        let Some(prepared) = PreparedSkmdPart::from_part(part) else {
            continue;
        };
        let Some((tex_bg, alpha_tested)) = txst_cache.get_or_load(
            archive,
            part.texture_stack,
            None,
            None,
            device,
            queue,
            renderer,
        ) else {
            continue;
        };
        let (verts, _bones) = prepared.skin_frame_with_bones(skan.as_ref(), default_anim, 0);
        let local_vertical_height = part_vertical_height(&verts);
        let gpu = renderer.upload_static_part_with_alpha(
            device,
            prepared.indices(),
            tex_bg,
            alpha_tested,
        );
        let static_vb = renderer.upload_vertices(device, &verts);
        let sway_mesh = SkmdSwayMesh::from_part(part);
        let anim_vb = (sway_mesh.is_none() && anim_frame_count > 1).then(|| {
            let cap = prepared.vertex_count() * std::mem::size_of::<ModelVertex>();
            renderer.create_dynamic_vertex_buffer(device, cap)
        });
        parts.push(CachedSceneryPart {
            prepared,
            sway_mesh,
            gpu,
            static_vb,
            weight: part.permutation_weight(),
            local_vertical_height,
            anim_vb,
        });
    }
    if parts.is_empty() {
        return None;
    }
    Some(CachedScenerySkmd {
        parts,
        skan,
        default_anim,
        anim_frame_count,
    })
}

pub struct M3InM2Gpu {
    terrain_mesh: TerrainMesh,
    landscape_tex: Option<LandscapeTexture>,
    landscape_cpu: Option<LandscapeCpuState>,
    prev_shadow_sigs: Vec<ShadowSignature>,
    cur_shadow_sigs_scratch: Vec<ShadowSignature>,
    prev_shadow_rects: Vec<PixelRect>,
    new_shadow_rects_scratch: Vec<PixelRect>,
    dirty_rects_scratch: Vec<PixelRect>,
    merged_rects_scratch: Vec<PixelRect>,
    active_shadows_scratch: Vec<ShadowBounds>,
    copies_scratch: Vec<(PixelRect, u64, u32)>,
    upload_bytes_scratch: Vec<u8>,
    upload_staging_buf: Option<(wgpu::Buffer, usize)>,
    m3_detail: M3DetailRenderer,
    m3_model_renderer: M3ModelRenderer,
    water: Option<M3WaterGpu>,
    cell_width: u16,
    cell_height: u16,
    skmd_cache: Vec<CachedScenerySkmd>,
    placed_scenery: Vec<PlacedSceneryModel>,
    visible_scenery: Vec<usize>,
    static_groups_scratch: HashMap<(usize, usize), Vec<usize>>,
    sway_indices_scratch: Vec<usize>,
    sorted_keys_scratch: Vec<(usize, usize)>,
    scenery_instances: M3InstanceBuffer,
    occluder_instances: M3InstanceBuffer,
    scenery_instance_data: Vec<M3ModelUniforms>,
    occluder_instance_data: Vec<M3ModelUniforms>,
    draw_batches: Vec<BatchSpec>,
    occluder_batches: Vec<BatchSpec>,
    batch_list_scratch: Mutex<Vec<M3InstancedBatch<'static>>>,
    cat4_scratch: Mutex<Category4Ranges>,
    clear_color: wgpu::Color,
    last_anim_tick: Option<u32>,
    sway_bones_scratch: Vec<[[f32; 4]; 4]>,
    sway_verts_scratch: Vec<ModelVertex>,
    sway_qv_scratch: Vec<[f32; 4]>,
}

impl M3InM2Gpu {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        terrain_renderer: &TerrainRenderer,
        config: &RenderPipelineConfig,
        interface_format: wgpu::TextureFormat,
        map: &M3InM2Map,
        visuals: &M3InM2Visuals,
    ) -> Self {
        let mut m3_model_renderer = M3ModelRenderer::new(
            device,
            queue,
            &terrain_renderer.uniform_bind_group_layout,
            config,
        );
        m3_model_renderer.update_light(queue, &visuals.light);
        if let Some((ew, eh, ergba)) = load_m3_mesh_envmap_rgba(&map.m3_archive, map.mesh_id) {
            m3_model_renderer.set_envmap(device, queue, ew, eh, &ergba);
        }

        let medi_def = map.m3_mesh.media_tag.and_then(|id| {
            let raw = tag_data(&map.m3_archive, b"medi", id)?;
            let def = MediaDefinition::from_bytes(id, &raw).ok()?;
            let surface = MediaSurface {
                mesh_flags: 0,
                wobble: MediaWobble::from_media_bytes(&raw),
            };
            let water_params = M3WaterParams::from_medi_bytes(&raw).unwrap_or_default();
            Some((def, surface, water_params))
        });

        let terrain_mesh = TerrainMesh::from_mesh_tag(
            device,
            &map.m3_mesh.mesh,
            1.0,
            medi_def.as_ref().map(|(_, s, _)| *s),
            None,
        );

        let water = if terrain_mesh.num_media_indices > 0 {
            medi_def
                .as_ref()
                .and_then(|(def, _, water_params)| {
                    let txst_id = def.collection_reference?;
                    let data = tag_data(&map.m3_archive, b"txst", txst_id)?;
                    let txst = TxstTag::from_bytes(&data).ok()?;
                    let textures = extract_m3_water_textures(&txst);
                    textures[0].as_ref()?;
                    Some((*water_params, textures))
                })
                .map(|(water_params, textures)| {
                    let renderer = M3WaterRenderer::new(
                        device,
                        queue,
                        &terrain_renderer.uniform_bind_group_layout,
                        &RenderPipelineConfig {
                            target_format: interface_format,
                            ..config.clone()
                        },
                        &map.m3_mesh.mesh,
                        &visuals.light,
                        &water_params,
                        &textures,
                    );
                    let lowered_terrain_vb = M3WaterRenderer::create_lowered_terrain_buffer(
                        device,
                        &terrain_mesh,
                        &map.m3_mesh.mesh,
                    );
                    let reflection_pipeline = create_water_reflection_pipeline(
                        device,
                        &terrain_renderer.uniform_bind_group_layout,
                        interface_format,
                        config.depth_format,
                    );
                    info!(
                        "M3-in-M2: water surface enabled ({} indices)",
                        renderer.num_indices
                    );
                    M3WaterGpu {
                        renderer,
                        lowered_terrain_vb,
                        reflection_pipeline,
                    }
                })
        } else {
            None
        };

        let terrain_txst = map
            .m3_mesh
            .terrain_txst
            .and_then(|id| tag_data(&map.m3_archive, b"txst", id))
            .and_then(|d| TxstTag::from_bytes(&d).ok());

        let landscape_tex = visuals.landscape_rgba.as_ref().map(|(w, h, rgba)| {
            terrain_renderer.create_landscape_texture(device, queue, *w, *h, rgba)
        });

        let detail_map = terrain_txst.as_ref().and_then(|t_txst| {
            let detail_id = map.m3_mesh.detail_txst?;
            let d_bytes = tag_data(&map.m3_archive, b"txst", detail_id)?;
            let d_txst = TxstTag::from_bytes(&d_bytes).ok()?;
            build_m3_detail_map(&map.m3_mesh.mesh, t_txst, &d_txst)
        });
        let m3_detail = M3DetailRenderer::new(
            device,
            queue,
            terrain_renderer,
            detail_map.as_ref(),
            (
                visuals.lightmap.width,
                visuals.lightmap.height,
                &visuals.lightmap.rgba,
            ),
        );

        let mut skmd_indices: HashMap<FourCC, Option<usize>> = HashMap::new();
        let mut skmd_cache: Vec<CachedScenerySkmd> = Vec::new();
        let mut txst_cache = TxstBindGroupCache::default();
        let mut scen_info: HashMap<FourCC, Option<(FourCC, f32, i16)>> = HashMap::new();
        let mut placed_scenery: Vec<PlacedSceneryModel> = Vec::new();

        let half_w = f32::from(map.m3_mesh.mesh.cell_width) * 0.5;
        let half_d = f32::from(map.m3_mesh.mesh.cell_height) * 0.5;

        for (marker_idx, marker) in map.m3_mesh.mesh.markers.iter().enumerate() {
            if marker.marker_type != MARKER_TYPE_SCENERY
                || (marker.flags & MARKER_FLAG_INVISIBLE) != 0
            {
                continue;
            }
            let Some(pal) = map
                .m3_mesh
                .mesh
                .palettes
                .iter()
                .filter(|p| p.marker_type == MARKER_TYPE_SCENERY)
                .nth(marker.palette_index as usize)
            else {
                continue;
            };
            if map.m2_kept_scenery_tags.contains(&pal.tag_id) {
                continue;
            }
            let Some((skmd_id, obj_scale, seq_idx)) =
                *scen_info.entry(pal.tag_id).or_insert_with(|| {
                    let raw = tag_data(&map.m3_archive, b"scen", pal.tag_id)?;
                    let scen = M3SceneryTag::from_bytes(&raw).ok()?;
                    let skmd_id = scen.intact_skmd?;
                    let scale = object_scale_for(&map.m3_archive, scen.object_tag);
                    Some((skmd_id, scale, scen.sequence_index))
                })
            else {
                continue;
            };

            let Some(skmd_idx) = *skmd_indices.entry(skmd_id).or_insert_with(|| {
                let loaded = load_scenery_skmd(
                    &map.m3_archive,
                    skmd_id,
                    device,
                    queue,
                    &m3_model_renderer,
                    &mut txst_cache,
                )?;
                let idx = skmd_cache.len();
                skmd_cache.push(loaded);
                Some(idx)
            }) else {
                continue;
            };

            let col = marker.x as f32 / 512.0;
            let row = marker.y as f32 / 512.0;
            let x = half_w - col;
            let z = row - half_d;
            let y = marker.z as f32 / 512.0;
            let matrix = m3_model_matrix([x, y, z], marker.yaw as u16, obj_scale);
            let uniforms = M3ModelUniforms::from_matrix(matrix);

            let part_idx = skmd_cache[skmd_idx].pick_part_index(seq_idx, marker_idx);
            let part = &skmd_cache[skmd_idx].parts[part_idx];
            let sway = part.sway_mesh.as_ref().map(|sm| {
                let inst =
                    TreeSwayInstance::new(sm, marker.x, marker.y, marker.z, marker.yaw as u16);
                let capacity_bytes =
                    part.prepared.vertex_count() * std::mem::size_of::<ModelVertex>();
                let vb = m3_model_renderer.create_dynamic_vertex_buffer(device, capacity_bytes);
                (inst, vb)
            });

            let is_small_prop = classify_is_small_prop(part.local_vertical_height, obj_scale);
            let occludes_sprites = !is_small_prop;
            placed_scenery.push(PlacedSceneryModel {
                skmd_idx,
                part_idx,
                world_pos: [x, y, z],
                uniforms,
                sway,
                occludes_sprites,
                is_small_prop,
            });
        }

        let small_count = placed_scenery.iter().filter(|p| p.is_small_prop).count();
        info!(
            "M3-in-M2: prepared {} 3D scenery instances ({} unique skmd, {} small props)",
            placed_scenery.len(),
            skmd_cache.len(),
            small_count,
        );

        let fog = map.m3_mesh.mesh.landscape_shading.fog;
        let clear_color = wgpu::Color {
            r: f64::from(fog.color[0]),
            g: f64::from(fog.color[1]),
            b: f64::from(fog.color[2]),
            a: 1.0,
        };
        let initial_cap = placed_scenery.len().max(64);
        let scenery_instances =
            M3InstanceBuffer::new(device, initial_cap, "M3-in-M2 Scenery Instances");
        let occluder_instances =
            M3InstanceBuffer::new(device, initial_cap, "M3-in-M2 Occluder Instances");

        Self {
            terrain_mesh,
            landscape_tex,
            landscape_cpu: visuals
                .landscape_rgba
                .as_ref()
                .map(|(w, h, rgba)| LandscapeCpuState::new(*w, *h, rgba.clone())),
            prev_shadow_sigs: Vec::new(),
            cur_shadow_sigs_scratch: Vec::new(),
            prev_shadow_rects: Vec::new(),
            new_shadow_rects_scratch: Vec::new(),
            dirty_rects_scratch: Vec::new(),
            merged_rects_scratch: Vec::new(),
            active_shadows_scratch: Vec::new(),
            copies_scratch: Vec::new(),
            upload_bytes_scratch: Vec::new(),
            upload_staging_buf: None,
            m3_detail,
            m3_model_renderer,
            water,
            cell_width: map.m3_mesh.mesh.cell_width,
            cell_height: map.m3_mesh.mesh.cell_height,
            skmd_cache,
            placed_scenery,
            visible_scenery: Vec::new(),
            static_groups_scratch: HashMap::new(),
            sway_indices_scratch: Vec::new(),
            sorted_keys_scratch: Vec::new(),
            scenery_instances,
            occluder_instances,
            scenery_instance_data: Vec::new(),
            occluder_instance_data: Vec::new(),
            draw_batches: Vec::new(),
            occluder_batches: Vec::new(),
            batch_list_scratch: Mutex::new(Vec::new()),
            cat4_scratch: Mutex::new(Category4Ranges::default()),
            clear_color,
            last_anim_tick: None,
            sway_bones_scratch: Vec::new(),
            sway_verts_scratch: Vec::new(),
            sway_qv_scratch: Vec::new(),
        }
    }

    pub fn placed_scenery_count(&self) -> usize {
        self.placed_scenery.len()
    }

    pub fn small_prop_count(&self) -> usize {
        self.placed_scenery
            .iter()
            .filter(|p| p.is_small_prop)
            .count()
    }

    pub fn has_water(&self) -> bool {
        self.water.is_some()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_landscape_edits_and_shadows<'a, 'b>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        edits_total: usize,
        resolve_edit: impl FnMut(usize) -> M3LandscapeEdit<'a>,
        shadow_count: usize,
        mut resolve_shadow: impl FnMut(usize) -> ShadeOverlay<'b>,
        is_media: impl Fn(i32, i32) -> bool,
    ) {
        let (Some(tex), Some(landscape)) =
            (self.landscape_tex.as_ref(), self.landscape_cpu.as_mut())
        else {
            return;
        };

        self.cur_shadow_sigs_scratch.clear();
        for idx in 0..shadow_count {
            let ov = resolve_shadow(idx);
            self.cur_shadow_sigs_scratch.push(ShadowSignature::of(&ov));
        }

        let edits_changed = edits_total != landscape.edits_applied;
        let shadows_changed = self.prev_shadow_sigs != self.cur_shadow_sigs_scratch;
        if !edits_changed && !shadows_changed {
            return;
        }
        std::mem::swap(
            &mut self.prev_shadow_sigs,
            &mut self.cur_shadow_sigs_scratch,
        );

        let tex_w = landscape.width;
        let tex_h = landscape.height;
        let tex_w_i = tex_w as i32;
        let tex_h_i = tex_h as i32;
        let map_world_w = i32::from(self.cell_width) * 512;
        let map_world_h = i32::from(self.cell_height) * 512;
        if map_world_w <= 0 || map_world_h <= 0 {
            landscape.edits_applied = edits_total;
            return;
        }
        let m2_map_w = f32::from(self.cell_width) * 8.0;
        let m2_map_h = f32::from(self.cell_height) * 8.0;
        let scale_x = tex_w as f32 / m2_map_w;
        let scale_y = tex_h as f32 / m2_map_h;

        self.dirty_rects_scratch.clear();
        landscape.apply_edits(
            self.cell_width,
            self.cell_height,
            edits_total,
            resolve_edit,
            is_media,
            &mut self.dirty_rects_scratch,
        );

        let inv_scale_x = 1.0 / scale_x;
        let inv_scale_y = 1.0 / scale_y;
        self.active_shadows_scratch.clear();
        self.new_shadow_rects_scratch.clear();
        for idx in 0..shadow_count {
            let ov = resolve_shadow(idx);
            if ov.width <= 0 || ov.height <= 0 {
                continue;
            }
            if ov.mode != OverlayMode::Min && ov.intensity == 0 {
                continue;
            }
            let m2_x0 = ov.x >> 6;
            let m2_y0 = ov.y >> 6;
            let sx0 = ((m2_x0 as f32) * scale_x).floor().max(0.0) as i32;
            let sy0 = ((m2_y0 as f32) * scale_y).floor().max(0.0) as i32;
            let sx1 = (((m2_x0 + i32::from(ov.width)) as f32) * scale_x)
                .ceil()
                .min(tex_w_i as f32) as i32;
            let sy1 = (((m2_y0 + i32::from(ov.height)) as f32) * scale_y)
                .ceil()
                .min(tex_h_i as f32) as i32;
            if sx1 > sx0 && sy1 > sy0 {
                self.new_shadow_rects_scratch.push(PixelRect {
                    x: sx0 as u32,
                    y: sy0 as u32,
                    width: (sx1 - sx0) as u32,
                    height: (sy1 - sy0) as u32,
                });
                self.active_shadows_scratch.push(ShadowBounds {
                    idx,
                    m2_x0,
                    m2_y0,
                    sx0,
                    sy0,
                    sx1,
                    sy1,
                    strength: (f32::from(ov.intensity) / 65535.0).clamp(0.0, 1.0),
                });
            }
        }

        self.dirty_rects_scratch
            .extend(self.prev_shadow_rects.iter().copied());
        self.dirty_rects_scratch
            .extend(self.new_shadow_rects_scratch.iter().copied());
        std::mem::swap(
            &mut self.prev_shadow_rects,
            &mut self.new_shadow_rects_scratch,
        );

        self.merged_rects_scratch.clear();
        for &r in &self.dirty_rects_scratch {
            let rx1 = r.x + r.width;
            let ry1 = r.y + r.height;
            let mut combined = false;
            for m in &mut self.merged_rects_scratch {
                let mx1 = m.x + m.width;
                let my1 = m.y + m.height;
                if r.x <= mx1 + 2 && rx1 + 2 >= m.x && r.y <= my1 + 2 && ry1 + 2 >= m.y {
                    let nx0 = m.x.min(r.x);
                    let ny0 = m.y.min(r.y);
                    let nx1 = mx1.max(rx1);
                    let ny1 = my1.max(ry1);
                    m.x = nx0;
                    m.y = ny0;
                    m.width = nx1 - nx0;
                    m.height = ny1 - ny0;
                    combined = true;
                    break;
                }
            }
            if !combined {
                self.merged_rects_scratch.push(r);
            }
        }

        if self.merged_rects_scratch.is_empty() {
            return;
        }

        let rgba = &landscape.rgba;
        self.upload_bytes_scratch.clear();
        self.copies_scratch.clear();

        for rect in &self.merged_rects_scratch {
            let row_bytes_raw = rect.width as usize * 4;
            let padded_row =
                row_bytes_raw.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
            let patch_start = self
                .upload_bytes_scratch
                .len()
                .next_multiple_of(TEXTURE_COPY_OFFSET_ALIGNMENT);
            let buf_offset = patch_start as u64;
            self.upload_bytes_scratch
                .resize(patch_start + padded_row * rect.height as usize, 0);
            let patch = &mut self.upload_bytes_scratch[patch_start..];
            for y in 0..rect.height {
                let src_start = (((rect.y + y) * tex_w + rect.x) * 4) as usize;
                let dst_start = y as usize * padded_row;
                patch[dst_start..dst_start + row_bytes_raw]
                    .copy_from_slice(&rgba[src_start..src_start + row_bytes_raw]);
            }

            let rx0 = rect.x as i32;
            let ry0 = rect.y as i32;
            let rx1 = (rect.x + rect.width) as i32;
            let ry1 = (rect.y + rect.height) as i32;

            for sb in &self.active_shadows_scratch {
                let ix0 = rx0.max(sb.sx0);
                let iy0 = ry0.max(sb.sy0);
                let ix1 = rx1.min(sb.sx1);
                let iy1 = ry1.min(sb.sy1);
                if ix1 <= ix0 || iy1 <= iy0 {
                    continue;
                }
                let ov = resolve_shadow(sb.idx);
                let row_bytes = ov.row_bytes as usize;
                for py in iy0..iy1 {
                    let row = (py as f32 * inv_scale_y).floor() as i32 - sb.m2_y0;
                    if row < 0 || row >= i32::from(ov.height) {
                        continue;
                    }
                    let dst_row = (py - ry0) as usize * padded_row;
                    let src_row = row as usize * row_bytes;
                    for px in ix0..ix1 {
                        let col = (px as f32 * inv_scale_x).floor() as i32 - sb.m2_x0;
                        if col < 0 || col >= i32::from(ov.width) {
                            continue;
                        }
                        let src = ov.pixels.get(src_row + col as usize).copied().unwrap_or(
                            match ov.mode {
                                OverlayMode::Min => 255,
                                _ => 0,
                            },
                        );
                        let p_idx = dst_row + (px - rx0) as usize * 4;
                        match ov.mode {
                            OverlayMode::Min => {
                                if src >= 254 {
                                    continue;
                                }
                                let keep = (f32::from(src) * (1.0 / 255.0)).clamp(0.30, 1.0);
                                patch[p_idx] = (f32::from(patch[p_idx]) * keep) as u8;
                                patch[p_idx + 1] = (f32::from(patch[p_idx + 1]) * keep) as u8;
                                patch[p_idx + 2] = (f32::from(patch[p_idx + 2]) * keep) as u8;
                            }
                            OverlayMode::Darken => {
                                if src == 0 {
                                    continue;
                                }
                                let m = (f32::from(src) * (1.0 / 255.0)) * sb.strength;
                                let keep = (1.0 - m * 0.72).clamp(0.28, 1.0);
                                patch[p_idx] = (f32::from(patch[p_idx]) * keep) as u8;
                                patch[p_idx + 1] = (f32::from(patch[p_idx + 1]) * keep) as u8;
                                patch[p_idx + 2] = (f32::from(patch[p_idx + 2]) * keep) as u8;
                            }
                            OverlayMode::Lighten => {
                                if src == 0 {
                                    continue;
                                }
                                let add = f32::from(src) * sb.strength;
                                patch[p_idx] = (f32::from(patch[p_idx]) + add).min(255.0) as u8;
                                patch[p_idx + 1] =
                                    (f32::from(patch[p_idx + 1]) + add).min(255.0) as u8;
                                patch[p_idx + 2] =
                                    (f32::from(patch[p_idx + 2]) + add).min(255.0) as u8;
                            }
                        }
                    }
                }
            }
            self.copies_scratch
                .push((*rect, buf_offset, padded_row as u32));
        }

        if !self.copies_scratch.is_empty() && !self.upload_bytes_scratch.is_empty() {
            let needed = self.upload_bytes_scratch.len();
            let needs_realloc = self
                .upload_staging_buf
                .as_ref()
                .is_none_or(|(_, cap)| *cap < needed);
            if needs_realloc {
                let cap = needed.next_power_of_two().max(65536);
                let buf = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("M3-in-M2 Landscape Updates"),
                    size: cap as u64,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                });
                self.upload_staging_buf = Some((buf, cap));
            }
            if let Some((staging, _)) = &self.upload_staging_buf {
                queue.write_buffer(staging, 0, &self.upload_bytes_scratch);
                for &(rect, offset, bytes_per_row) in &self.copies_scratch {
                    encoder.copy_buffer_to_texture(
                        wgpu::TexelCopyBufferInfo {
                            buffer: staging,
                            layout: wgpu::TexelCopyBufferLayout {
                                offset,
                                bytes_per_row: Some(bytes_per_row),
                                rows_per_image: Some(rect.height),
                            },
                        },
                        wgpu::TexelCopyTextureInfo {
                            texture: &tex.texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d {
                                x: rect.x,
                                y: rect.y,
                                z: 0,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::Extent3d {
                            width: rect.width,
                            height: rect.height,
                            depth_or_array_layers: 1,
                        },
                    );
                }
            }
        }
    }

    pub fn prepare_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        camera: &Camera,
        sim_tick: u32,
        water_time: f32,
    ) {
        if let Some(water) = self.water.as_mut() {
            water.renderer.update_time(queue, water_time);
        }

        let cam_target = camera.target;
        let cull_radius = BASE_MODEL_CULL_RADIUS.max(camera.distance * 2.5);
        let cull_radius_sq = cull_radius * cull_radius;
        let small_prop_radius = (camera.distance * 1.4).max(20.0);
        let small_prop_radius_sq = small_prop_radius * small_prop_radius;

        let step_anim = self.last_anim_tick != Some(sim_tick);
        if step_anim {
            self.last_anim_tick = Some(sim_tick);
            for skmd in &self.skmd_cache {
                if skmd.anim_frame_count > 1 {
                    let frame = (sim_tick as usize) % skmd.anim_frame_count;
                    for part in &skmd.parts {
                        if let Some(anim_vb) = part.anim_vb.as_ref() {
                            let (verts, _) = part.prepared.skin_frame_with_bones(
                                skmd.skan.as_ref(),
                                skmd.default_anim,
                                frame,
                            );
                            self.m3_model_renderer
                                .update_dynamic_vertices(queue, anim_vb, &verts);
                        }
                    }
                }
            }
        }

        self.visible_scenery.clear();
        for (idx, p) in self.placed_scenery.iter_mut().enumerate() {
            let dx = p.world_pos[0] - cam_target[0];
            let dz = p.world_pos[2] - cam_target[2];
            let dist_sq = dx * dx + dz * dz;
            let limit_sq = if p.is_small_prop {
                small_prop_radius_sq
            } else {
                cull_radius_sq
            };
            if dist_sq > limit_sq {
                continue;
            }
            if step_anim
                && let Some((sway_inst, sway_vb)) = p.sway.as_mut()
                && let Some(sm) = self.skmd_cache[p.skmd_idx].parts[p.part_idx]
                    .sway_mesh
                    .as_ref()
            {
                sway_inst.step(sm, sim_tick, [0, 0, 0]);
                self.sway_bones_scratch.clear();
                self.sway_bones_scratch
                    .extend_from_slice(sway_inst.current_bones());
                self.sway_verts_scratch.clear();
                sm.skin_with_bones(
                    &self.sway_bones_scratch,
                    &mut self.sway_verts_scratch,
                    &mut self.sway_qv_scratch,
                );
                self.m3_model_renderer.update_dynamic_vertices(
                    queue,
                    sway_vb,
                    &self.sway_verts_scratch,
                );
            }
            self.visible_scenery.push(idx);
        }

        self.scenery_instance_data.clear();
        self.occluder_instance_data.clear();
        self.draw_batches.clear();
        self.occluder_batches.clear();

        for group in self.static_groups_scratch.values_mut() {
            group.clear();
        }
        self.sway_indices_scratch.clear();
        self.sorted_keys_scratch.clear();
        for &idx in &self.visible_scenery {
            let p = &self.placed_scenery[idx];
            if p.sway.is_some() {
                self.sway_indices_scratch.push(idx);
            } else {
                let group = self
                    .static_groups_scratch
                    .entry((p.skmd_idx, p.part_idx))
                    .or_default();
                if group.is_empty() {
                    self.sorted_keys_scratch.push((p.skmd_idx, p.part_idx));
                }
                group.push(idx);
            }
        }
        self.sorted_keys_scratch
            .sort_by_key(|&(s, p)| (self.skmd_cache[s].parts[p].gpu.alpha_tested, s, p));

        for &(skmd_idx, part_idx) in &self.sorted_keys_scratch {
            let indices = &self.static_groups_scratch[&(skmd_idx, part_idx)];
            let start = self.scenery_instance_data.len() as u32;
            let occ_start = self.occluder_instance_data.len() as u32;
            for &idx in indices {
                let p = &self.placed_scenery[idx];
                self.scenery_instance_data.push(p.uniforms);
                if p.occludes_sprites {
                    self.occluder_instance_data.push(p.uniforms);
                }
            }
            let end = self.scenery_instance_data.len() as u32;
            if end > start {
                self.draw_batches.push(BatchSpec {
                    skmd_idx,
                    part_idx,
                    sway_placed_idx: None,
                    instances: start..end,
                });
            }
            let occ_end = self.occluder_instance_data.len() as u32;
            if occ_end > occ_start {
                self.occluder_batches.push(BatchSpec {
                    skmd_idx,
                    part_idx,
                    sway_placed_idx: None,
                    instances: occ_start..occ_end,
                });
            }
        }

        for &idx in &self.sway_indices_scratch {
            let p = &self.placed_scenery[idx];
            let start = self.scenery_instance_data.len() as u32;
            self.scenery_instance_data.push(p.uniforms);
            self.draw_batches.push(BatchSpec {
                skmd_idx: p.skmd_idx,
                part_idx: p.part_idx,
                sway_placed_idx: Some(idx),
                instances: start..start + 1,
            });
            if p.occludes_sprites {
                let occ_start = self.occluder_instance_data.len() as u32;
                self.occluder_instance_data.push(p.uniforms);
                self.occluder_batches.push(BatchSpec {
                    skmd_idx: p.skmd_idx,
                    part_idx: p.part_idx,
                    sway_placed_idx: Some(idx),
                    instances: occ_start..occ_start + 1,
                });
            }
        }

        if !self.scenery_instance_data.is_empty() {
            self.scenery_instances
                .upload(device, queue, &self.scenery_instance_data);
        }
        if !self.occluder_instance_data.is_empty() {
            self.occluder_instances
                .upload(device, queue, &self.occluder_instance_data);
        }
    }

    fn resolve_batches_into<'a>(
        &'a self,
        specs: &[BatchSpec],
        out: &mut Vec<M3InstancedBatch<'a>>,
    ) {
        out.clear();
        for b in specs {
            let part = &self.skmd_cache[b.skmd_idx].parts[b.part_idx];
            let vb = match b.sway_placed_idx {
                Some(idx) => self.placed_scenery[idx]
                    .sway
                    .as_ref()
                    .map_or(&part.static_vb, |(_, sway_vb)| sway_vb),
                None => part.anim_vb.as_ref().unwrap_or(&part.static_vb),
            };
            out.push(M3InstancedBatch {
                part: &part.gpu,
                vertex_buffer: vb,
                vertex_offset: 0,
                instances: b.instances.clone(),
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn encode_world<'a>(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        targets: &M3WorldTargets<'_>,
        terrain_renderer: &TerrainRenderer,
        billboard_renderer: &BillboardRenderer,
        billboard_buf: &wgpu::Buffer,
        billboards: &[BillboardInstance],
        sprite_order: &SpritePassOrder,
        fire: Option<&mandrake_render::fire::FireShading>,
        gtao: Option<&mandrake_render::GtaoPass>,
        mut for_each_atlas_run: impl FnMut(
            Range<u32>,
            bool,
            &mut dyn FnMut(&'a wgpu::BindGroup, Range<u32>),
        ),
    ) {
        let terrain_vb = self
            .water
            .as_ref()
            .map_or(&self.terrain_mesh.vertex_buffer, |w| &w.lowered_terrain_vb);
        let landscape_bg = self.landscape_tex.as_ref().map(|t| &t.bind_group);

        {
            let draw_list = if self.draw_batches.is_empty() {
                Vec::new()
            } else {
                let mut list = take_reused_batch_vec(&self.batch_list_scratch);
                self.resolve_batches_into(&self.draw_batches, &mut list);
                list
            };
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("M3-in-M2 Main Pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: targets.color,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(self.clear_color),
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: targets.depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });

                self.m3_detail.render_terrain(
                    &mut pass,
                    terrain_renderer,
                    &self.terrain_mesh,
                    landscape_bg,
                    terrain_vb,
                );

                if !draw_list.is_empty() {
                    self.m3_model_renderer.draw_instanced(
                        &mut pass,
                        &terrain_renderer.uniform_bind_group,
                        self.scenery_instances.buffer(),
                        &draw_list,
                    );
                }
            }
            if draw_list.capacity() > 0 {
                return_reused_batch_vec(&self.batch_list_scratch, draw_list);
            }
        }

        if let Some(gtao) = gtao
            && gtao.is_active()
        {
            gtao.encode(encoder, targets.color);
        }

        if let Some(water) = &self.water {
            let mut cat4 = self.cat4_scratch.lock().unwrap_or_else(|e| e.into_inner());
            partition_category4_ranges_into(billboards, sprite_order, &mut cat4);
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("M3-in-M2 Water Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: targets.interface,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: targets.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            for range in &cat4.submerged {
                let mut draw_run = |atlas_bg: &'a wgpu::BindGroup, run: Range<u32>| {
                    billboard_renderer.render_range(
                        &mut pass,
                        Some(&terrain_renderer.uniform_bind_group),
                        Some(atlas_bg),
                        billboard_buf,
                        run,
                    );
                };
                for_each_atlas_run(range.clone(), false, &mut draw_run);
            }
            water
                .renderer
                .draw(&mut pass, &terrain_renderer.uniform_bind_group);
            if !cat4.reflections.is_empty() {
                // Evaluate reflections at their water-plane depth so Pass 1 dry banks, hills,
                // and 3D bridges clip them cleanly at the exact shoreline contour.
                pass.set_pipeline(&water.reflection_pipeline);
                pass.set_bind_group(0, &terrain_renderer.uniform_bind_group, &[]);
                pass.set_vertex_buffer(0, billboard_buf.slice(..));
                for range in &cat4.reflections {
                    let mut draw_run = |atlas_bg: &'a wgpu::BindGroup, run: Range<u32>| {
                        if !run.is_empty() {
                            pass.set_bind_group(1, atlas_bg, &[]);
                            pass.draw(0..6, run);
                        }
                    };
                    for_each_atlas_run(range.clone(), false, &mut draw_run);
                }
            }
            for range in &cat4.media_effects {
                let mut draw_run = |atlas_bg: &'a wgpu::BindGroup, run: Range<u32>| {
                    billboard_renderer.render_range(
                        &mut pass,
                        Some(&terrain_renderer.uniform_bind_group),
                        Some(atlas_bg),
                        billboard_buf,
                        run,
                    );
                };
                for_each_atlas_run(range.clone(), false, &mut draw_run);
            }
        }

        // Depth-only biased terrain occluders prevent sprite feet and ground markers from
        // clipping into sloped terrain while exact 3D scenery depth occludes sprites behind
        // trees, walls, bridges, and buildings.
        {
            let occluder_list = if self.occluder_batches.is_empty() {
                Vec::new()
            } else {
                let mut list = take_reused_batch_vec(&self.batch_list_scratch);
                self.resolve_batches_into(&self.occluder_batches, &mut list);
                list
            };
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("M3-in-M2 Sprite Occluder Pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: targets.color,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: targets.depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                if !occluder_list.is_empty() {
                    self.m3_model_renderer.draw_instanced_depth_only(
                        &mut pass,
                        &terrain_renderer.uniform_bind_group,
                        self.occluder_instances.buffer(),
                        &occluder_list,
                    );
                }
                terrain_renderer.render_terrain_occluders(&mut pass, &self.terrain_mesh);
            }
            if occluder_list.capacity() > 0 {
                return_reused_batch_vec(&self.batch_list_scratch, occluder_list);
            }
        }

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("M3-in-M2 Sprites Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: targets.interface,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: targets.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            let exclude_fire = fire.is_some();
            for step in sprite_category_steps(billboards, sprite_order, &[]) {
                match step {
                    SpriteStep::Billboards(range) if !range.is_empty() => {
                        let mut draw_run = |atlas_bg: &'a wgpu::BindGroup, run: Range<u32>| {
                            billboard_renderer.render_range(
                                &mut pass,
                                Some(&terrain_renderer.uniform_bind_group),
                                Some(atlas_bg),
                                billboard_buf,
                                run,
                            );
                        };
                        for_each_atlas_run(range, exclude_fire, &mut draw_run);
                    }
                    SpriteStep::Interface(range) if !range.is_empty() => {
                        billboard_renderer.render_interface_range(
                            &mut pass,
                            Some(&terrain_renderer.uniform_bind_group),
                            billboard_buf,
                            range,
                        );
                    }
                    _ => {}
                }
            }
        }

        if let Some(fire) = fire {
            fire.encode(
                device,
                encoder,
                targets.color,
                targets.color_texture,
                targets.depth,
                &terrain_renderer.uniform_bind_group,
                billboard_buf,
                billboards,
                sprite_order,
                |range, f| {
                    for_each_atlas_run(range, false, f);
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_view::billboard::{
        BILLBOARD_FLAG_MEDIA_CLIP, BILLBOARD_FLAG_SCREEN_OVERLAY, order_for_sprite_pass,
    };

    #[test]
    fn partition_category4_ranges_empty_without_reflections() {
        let mut instances = vec![
            BillboardInstance::new([0.0, 0.0, -5.0], [1.0; 2], [0.0; 2], [1.0; 2]),
            BillboardInstance {
                flags: BILLBOARD_FLAG_SCREEN_OVERLAY,
                ..BillboardInstance::new([0.0, 0.0, -2.0], [1.0; 2], [0.0; 2], [1.0; 2])
            },
        ];
        let order = order_for_sprite_pass(&mut instances, [0.0; 3], [0.0, 0.0, -1.0]);
        assert!(order.reflections.is_empty());
        assert_eq!(
            partition_category4_ranges(&instances, &order),
            Category4Ranges::default()
        );
    }

    #[test]
    fn partition_category4_ranges_splits_and_coalesces_in_depth_order() {
        let make = |z: f32, flags: u32, id: f32| {
            let mut b = BillboardInstance::new([0.0, 0.0, z], [1.0; 2], [0.0; 2], [1.0; 2]);
            b.flags = flags;
            b.tint[0] = id;
            b
        };
        let mut instances = vec![
            make(-4.0, 0, 1.0),
            make(-10.0, BILLBOARD_FLAG_REFLECTION, 2.0),
            make(
                -9.0,
                BILLBOARD_FLAG_REFLECTION | BILLBOARD_FLAG_MEDIA_EFFECT,
                3.0,
            ),
            make(
                -8.0,
                BILLBOARD_FLAG_MEDIA_CLIP | BILLBOARD_FLAG_SUBMERGED,
                4.0,
            ),
            make(-7.0, BILLBOARD_FLAG_MEDIA_EFFECT, 5.0),
            make(-6.0, BILLBOARD_FLAG_MEDIA_EFFECT, 6.0),
            make(
                -5.0,
                BILLBOARD_FLAG_MEDIA_CLIP | BILLBOARD_FLAG_SUBMERGED,
                7.0,
            ),
            make(-3.0, BILLBOARD_FLAG_REFLECTION, 8.0),
        ];
        let order = order_for_sprite_pass(&mut instances, [0.0; 3], [0.0, 0.0, -1.0]);
        assert_eq!(order.sorted, 0..1);
        assert_eq!(order.reflections, 1..8);

        let ranges = partition_category4_ranges(&instances, &order);
        assert_eq!(ranges.reflections, vec![1..3, 7..8]);
        assert_eq!(ranges.submerged, vec![3..4, 6..7]);
        assert_eq!(ranges.media_effects, vec![4..6]);

        let ids = |rs: &[Range<u32>]| -> Vec<f32> {
            rs.iter()
                .flat_map(|r| r.clone())
                .map(|i| instances[i as usize].tint[0])
                .collect()
        };
        assert_eq!(ids(&ranges.reflections), vec![2.0, 3.0, 8.0]);
        assert_eq!(ids(&ranges.submerged), vec![4.0, 7.0]);
        assert_eq!(ids(&ranges.media_effects), vec![5.0, 6.0]);

        let clamped_order = SpritePassOrder {
            reflections: 6..99,
            ..SpritePassOrder::default()
        };
        let clamped = partition_category4_ranges(&instances, &clamped_order);
        assert_eq!(clamped.submerged, vec![6..7]);
        assert_eq!(clamped.reflections, vec![7..8]);
        assert!(clamped.media_effects.is_empty());

        let mut scratch = Category4Ranges::default();
        partition_category4_ranges_into(&instances, &order, &mut scratch);
        let refl_cap = scratch.reflections.capacity();
        partition_category4_ranges_into(&instances, &clamped_order, &mut scratch);
        assert_eq!(scratch, clamped);
        assert!(scratch.reflections.capacity() >= refl_cap);
    }

    #[test]
    fn landscape_cpu_rewind_restores_base_without_double_staining() {
        let width = 16u32;
        let height = 16u32;
        let base_rgba: Vec<u8> = [180u8, 140, 100, 255]
            .into_iter()
            .cycle()
            .take((width * height * 4) as usize)
            .collect();

        let mask = [200u8; 4];
        let color = [1u8; 4];
        let color_table = [[0u16; 4], [40u16 << 8, 20u16 << 8, 10u16 << 8, 255u16 << 8]];
        let edits = [
            M3LandscapeEdit::Bloody { point: (256, 256) },
            M3LandscapeEdit::Stain {
                point: [512, 512],
                bitmap: Some(M3StainBitmap {
                    width: 2,
                    height: 2,
                    key_x: 0,
                    key_y: 0,
                    mask: &mask,
                    color: &color,
                    color_table: &color_table,
                }),
            },
            M3LandscapeEdit::Footstep { point: (768, 768) },
        ];

        let mut fresh_after_1 = LandscapeCpuState::new(width, height, base_rgba.clone());
        let mut fresh_dirty = Vec::new();
        fresh_after_1.apply_edits(2, 2, 1, |i| edits[i], |_, _| false, &mut fresh_dirty);
        assert_ne!(fresh_after_1.rgba, base_rgba);

        let mut fresh_after_2 = LandscapeCpuState::new(width, height, base_rgba.clone());
        fresh_dirty.clear();
        fresh_after_2.apply_edits(2, 2, 2, |i| edits[i], |_, _| false, &mut fresh_dirty);
        assert_ne!(fresh_after_2.rgba, fresh_after_1.rgba);

        let mut state = LandscapeCpuState::new(width, height, base_rgba.clone());
        let mut dirty = Vec::new();
        state.apply_edits(2, 2, 3, |i| edits[i], |_, _| false, &mut dirty);
        assert_eq!(state.edits_applied, 3);
        assert_ne!(state.rgba, fresh_after_2.rgba);

        dirty.clear();
        state.apply_edits(2, 2, 2, |i| edits[i], |_, _| false, &mut dirty);
        assert_eq!(state.edits_applied, 2);
        assert_eq!(
            dirty,
            vec![PixelRect {
                x: 0,
                y: 0,
                width,
                height,
            }]
        );
        assert_eq!(state.rgba, fresh_after_2.rgba);

        dirty.clear();
        state.apply_edits(2, 2, 1, |i| edits[i], |_, _| false, &mut dirty);
        assert_eq!(state.edits_applied, 1);
        assert_eq!(
            dirty,
            vec![PixelRect {
                x: 0,
                y: 0,
                width,
                height,
            }]
        );
        assert_eq!(state.rgba, fresh_after_1.rgba);

        dirty.clear();
        state.apply_edits(2, 2, 0, |i| edits[i], |_, _| false, &mut dirty);
        assert_eq!(state.edits_applied, 0);
        assert_eq!(
            dirty,
            vec![PixelRect {
                x: 0,
                y: 0,
                width,
                height,
            }]
        );
        assert_eq!(state.rgba, base_rgba);
    }

    #[test]
    fn reused_batch_vec_preserves_allocation_across_frames() {
        let initial: Vec<M3InstancedBatch<'static>> = Vec::with_capacity(16);
        let orig_ptr = initial.as_ptr();
        let orig_cap = initial.capacity();
        let slot = Mutex::new(initial);

        let taken = take_reused_batch_vec(&slot);
        assert_eq!(taken.as_ptr(), orig_ptr);
        assert_eq!(taken.capacity(), orig_cap);

        return_reused_batch_vec(&slot, taken);
        let guard = slot.lock().unwrap();
        assert_eq!(guard.as_ptr(), orig_ptr);
        assert_eq!(guard.capacity(), orig_cap);
    }

    #[test]
    fn scenery_skmd_loader_skips_untextured_missing_txst_parts_and_keeps_textured_parts() {
        use mandrake_tag::m3::{SkmdBone, SkmdPart, TxstFormat, TxstStack, TxstTexture};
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
        let config = RenderPipelineConfig {
            width: 32,
            height: 32,
            target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };
        let terrain = TerrainRenderer::new(&device, &queue, &config);
        let renderer =
            M3ModelRenderer::new(&device, &queue, &terrain.uniform_bind_group_layout, &config);

        let make_part = |txst_id: Option<FourCC>| -> Vec<u8> {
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
            raw
        };
        let make_skmd = |part_txsts: &[Option<FourCC>]| -> Vec<u8> {
            let mut raw = vec![0u8; SkmdTag::HEADER_SIZE];
            raw[0..4].fill(0xff);
            raw[8..10].copy_from_slice(&(part_txsts.len() as u16).to_be_bytes());
            for (i, &txst) in part_txsts.iter().enumerate() {
                let part_bytes = make_part(txst);
                let off = raw.len();
                let sz = part_bytes.len();
                let desc = 0x0c + i * 16;
                raw[desc..desc + 4].copy_from_slice(&(off as u32).to_be_bytes());
                raw[desc + 4..desc + 8].copy_from_slice(&(sz as u32).to_be_bytes());
                raw[desc + 8..desc + 12].copy_from_slice(&1u32.to_be_bytes());
                raw.extend_from_slice(&part_bytes);
            }
            raw
        };

        let ok_txst = FourCC::new(*b"txok");
        let missing_txst = FourCC::new(*b"txms");
        let skmd_none = FourCC::new(*b"skno");
        let skmd_mix = FourCC::new(*b"skmx");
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
                        70, 180, 90, 255, 70, 180, 90, 255, 70, 180, 90, 255, 70, 180, 90, 255,
                    ],
                }],
            }],
        }
        .to_bytes()
        .expect("txst bytes");
        let skmd_none_bytes = make_skmd(&[None, Some(missing_txst)]);
        let skmd_mix_bytes = make_skmd(&[Some(missing_txst), Some(ok_txst)]);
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
                (make_hdr(*b"txst", ok_txst, txst_bytes.len()), txst_bytes),
                (
                    make_hdr(*b"skmd", skmd_none, skmd_none_bytes.len()),
                    skmd_none_bytes,
                ),
                (
                    make_hdr(*b"skmd", skmd_mix, skmd_mix_bytes.len()),
                    skmd_mix_bytes,
                ),
            ],
        );

        let mut cache = TxstBindGroupCache::default();
        assert!(
            load_scenery_skmd(&archive, skmd_none, &device, &queue, &renderer, &mut cache)
                .is_none()
        );
        let loaded = load_scenery_skmd(&archive, skmd_mix, &device, &queue, &renderer, &mut cache)
            .expect("textured part loads");
        assert_eq!(loaded.parts.len(), 1);
    }
}
