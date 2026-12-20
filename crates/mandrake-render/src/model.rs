pub(crate) use mandrake_view::model::*;

use crate::billboard::{TextureAtlas, frame_to_rgba_image};
use crate::camera::Mat4;
use crate::pipeline::RenderPipelineConfig;
use crate::vertex::VertexLayout;
use bytemuck::{Pod, Zeroable};
use mandrake_tag::{
    BoundDetailCollection, GeometryTag, ModelPermutation, collection::CollectionTag,
};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use wgpu::util::DeviceExt;

static NEXT_MODEL_MESH_ID: AtomicU64 = AtomicU64::new(1);

fn next_model_mesh_id() -> u64 {
    NEXT_MODEL_MESH_ID.fetch_add(1, Ordering::Relaxed)
}

struct CachedModelEntry {
    model_bg: wgpu::BindGroup,
    mesh_id: u64,
    submesh_bgs: Vec<wgpu::BindGroup>,
}

struct CachedModelBundle {
    color_format: wgpu::TextureFormat,
    scene_bg: wgpu::BindGroup,
    entries: Vec<CachedModelEntry>,
    bundle: wgpu::RenderBundle,
}

fn coalesced_opaque_submesh_runs<'a>(
    mesh: &'a ModelMesh,
    fallback_tex_bg: &'a wgpu::BindGroup,
    mut f: impl FnMut(&'a wgpu::BindGroup, core::ops::Range<u32>),
) {
    if mesh.num_indices == 0 {
        return;
    }
    if mesh.submeshes.is_empty() {
        f(fallback_tex_bg, 0..mesh.num_indices);
        return;
    }
    let mut run_bg: Option<&'a wgpu::BindGroup> = None;
    let mut run_start = 0u32;
    let mut run_end = 0u32;
    for sub in &mesh.submeshes {
        if sub.index_count == 0
            || sub.translucent
            || sub.category2
            || (sub.bitmap_index.is_none()
                && sub.texture_bind_group.is_none()
                && mesh.texture_bind_group.is_none())
        {
            continue;
        }
        let sub_tex_bg = sub.texture_bind_group.as_ref().unwrap_or(fallback_tex_bg);
        let start = sub.index_offset;
        let end = start + sub.index_count;
        if let Some(prev_bg) = run_bg {
            if prev_bg == sub_tex_bg && start == run_end {
                run_end = end;
                continue;
            }
            f(prev_bg, run_start..run_end);
        }
        run_bg = Some(sub_tex_bg);
        run_start = start;
        run_end = end;
    }
    if let Some(prev_bg) = run_bg {
        f(prev_bg, run_start..run_end);
    }
}

pub const MODEL_VERTEX_ATTRIBS: [wgpu::VertexAttribute; 4] = wgpu::vertex_attr_array![
    0 => Float32x3,
    1 => Float32x3,
    2 => Float32x2,
    3 => Float32,
];

impl VertexLayout for ModelVertex {
    fn desc() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: core::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &MODEL_VERTEX_ATTRIBS,
        }
    }
}

pub const MODEL_SLOT0_TINT: [u8; 8] = [0xff, 0, 0, 0, 0, 0, 0, 0];

pub const MODEL_TEXTURE_ANISOTROPY: u16 = 8;

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct ModelUniforms {
    pub model_matrix: [[f32; 4]; 4],
    pub tint: [f32; 4],
    pub shade_kpqr: [f32; 4],
    pub shade_xyz: [f32; 4],
}

impl Default for ModelUniforms {
    fn default() -> Self {
        Self {
            model_matrix: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
            tint: [1.0, 1.0, 1.0, 1.0],
            shade_kpqr: crate::media::tint_factors(MODEL_SLOT0_TINT).0,
            shade_xyz: crate::media::tint_factors(MODEL_SLOT0_TINT).1,
        }
    }
}

impl ModelUniforms {
    pub fn from_matrix(matrix: [[f32; 4]; 4]) -> Self {
        Self {
            model_matrix: matrix,
            ..Default::default()
        }
    }

    pub fn from_translation_and_scale(pos: [f32; 3], scale: [f32; 3]) -> Self {
        Self {
            model_matrix: [
                [scale[0], 0.0, 0.0, 0.0],
                [0.0, scale[1], 0.0, 0.0],
                [0.0, 0.0, scale[2], 0.0],
                [pos[0], pos[1], pos[2], 1.0],
            ],
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone)]
pub struct ModelSubMesh {
    pub index_offset: u32,
    pub index_count: u32,
    pub bitmap_index: Option<usize>,
    pub texture_bind_group: Option<wgpu::BindGroup>,
    pub two_sided: bool,
    pub translucent: bool,
    pub category2: bool,
    pub material: Option<usize>,
}

pub use mandrake_view::model::ModelSubmeshes;

#[derive(Debug, Clone)]
pub struct AnimatedSubmeshFrames {
    pub submesh_index: usize,
    pub material_index: usize,
    pub ticks_per_frame: u32,
    pub frames: Vec<(usize, Option<wgpu::BindGroup>)>,
}

struct OwnedBuffer(wgpu::Buffer);

impl Drop for OwnedBuffer {
    fn drop(&mut self) {
        self.0.destroy();
    }
}

pub struct ModelMesh {
    pub id: u64,
    pub vertex_buffer: wgpu::Buffer,
    pub index_buffer: wgpu::Buffer,
    pub num_indices: u32,
    pub submeshes: Vec<ModelSubMesh>,
    pub texture_bind_group: Option<wgpu::BindGroup>,
    pub translucent_triangles: Vec<TranslucentTriangle>,
    pub engine: Option<crate::model_surfaces::EngineGeometry>,
    pub cpu_vertices: Vec<ModelVertex>,
    pub texture_words: Vec<u32>,
    pub depth_keys: Option<wgpu::Buffer>,
    pub animated_submeshes: Option<std::sync::Arc<Vec<AnimatedSubmeshFrames>>>,
    pub local_bounds: ([f32; 3], f32),
    _vertex_guard: std::sync::Arc<OwnedBuffer>,
    _index_guard: std::sync::Arc<OwnedBuffer>,
    _depth_keys_guard: Option<std::sync::Arc<OwnedBuffer>>,
}

fn compute_local_bounds(vertices: &[ModelVertex]) -> ([f32; 3], f32) {
    if vertices.is_empty() {
        return ([0.0; 3], 0.0);
    }
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for v in vertices {
        for k in 0..3 {
            min[k] = min[k].min(v.position[k]);
            max[k] = max[k].max(v.position[k]);
        }
    }
    let center = [
        (min[0] + max[0]) * 0.5,
        (min[1] + max[1]) * 0.5,
        (min[2] + max[2]) * 0.5,
    ];
    let mut max_r2 = 0.0f32;
    for v in vertices {
        let dx = v.position[0] - center[0];
        let dy = v.position[1] - center[1];
        let dz = v.position[2] - center[2];
        max_r2 = max_r2.max(dx * dx + dy * dy + dz * dz);
    }
    (center, max_r2.sqrt())
}

const DEPTH_KEY_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: core::mem::size_of::<f32>() as wgpu::BufferAddress,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &[wgpu::VertexAttribute {
        offset: 0,
        shader_location: 4,
        format: wgpu::VertexFormat::Float32,
    }],
};

impl ModelMesh {
    pub fn write_vertices(&self, queue: &wgpu::Queue, first: usize, vertices: &[ModelVertex]) {
        queue.write_buffer(
            &self.vertex_buffer,
            (first * core::mem::size_of::<ModelVertex>()) as u64,
            bytemuck::cast_slice(vertices),
        );
    }

    pub fn from_raw(
        device: &wgpu::Device,
        label: &str,
        vertices: &[ModelVertex],
        indices: &[u32],
    ) -> Self {
        Self::from_submeshes(device, label, vertices, indices, Vec::new())
    }

    pub fn from_submeshes(
        device: &wgpu::Device,
        label: &str,
        vertices: &[ModelVertex],
        indices: &[u32],
        submeshes: Vec<ModelSubMesh>,
    ) -> Self {
        let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(&format!("{} Vertex Buffer", label)),
            contents: bytemuck::cast_slice(vertices),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        });

        let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(&format!("{} Index Buffer", label)),
            contents: bytemuck::cast_slice(indices),
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        });

        let translucent_triangles = TranslucentTriangle::collect(vertices, indices, &submeshes);
        let local_bounds = compute_local_bounds(vertices);
        #[allow(clippy::arc_with_non_send_sync)]
        let _vertex_guard = std::sync::Arc::new(OwnedBuffer(vertex_buffer.clone()));
        #[allow(clippy::arc_with_non_send_sync)]
        let _index_guard = std::sync::Arc::new(OwnedBuffer(index_buffer.clone()));

        Self {
            id: next_model_mesh_id(),
            vertex_buffer,
            index_buffer,
            num_indices: indices.len() as u32,
            submeshes,
            texture_bind_group: None,
            translucent_triangles,
            engine: None,
            cpu_vertices: vertices.to_vec(),
            texture_words: Vec::new(),
            depth_keys: None,
            animated_submeshes: None,
            local_bounds,
            _vertex_guard,
            _index_guard,
            _depth_keys_guard: None,
        }
    }

    pub fn world_bounding_sphere(&self, model_matrix: &[[f32; 4]; 4]) -> ([f32; 3], f32) {
        let (c, r) = self.local_bounds;
        let cx = model_matrix[0][0] * c[0]
            + model_matrix[1][0] * c[1]
            + model_matrix[2][0] * c[2]
            + model_matrix[3][0];
        let cy = model_matrix[0][1] * c[0]
            + model_matrix[1][1] * c[1]
            + model_matrix[2][1] * c[2]
            + model_matrix[3][1];
        let cz = model_matrix[0][2] * c[0]
            + model_matrix[1][2] * c[1]
            + model_matrix[2][2] * c[2]
            + model_matrix[3][2];
        let sx2 = model_matrix[0][0] * model_matrix[0][0]
            + model_matrix[0][1] * model_matrix[0][1]
            + model_matrix[0][2] * model_matrix[0][2];
        let sy2 = model_matrix[1][0] * model_matrix[1][0]
            + model_matrix[1][1] * model_matrix[1][1]
            + model_matrix[1][2] * model_matrix[1][2];
        let sz2 = model_matrix[2][0] * model_matrix[2][0]
            + model_matrix[2][1] * model_matrix[2][1]
            + model_matrix[2][2] * model_matrix[2][2];
        let max_scale = sx2.max(sy2).max(sz2).sqrt();
        ([cx, cy, cz], r * max_scale)
    }

    pub fn with_depth_keys(mut self, device: &wgpu::Device) -> Self {
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Model Depth Keys"),
            size: (self.cpu_vertices.len().max(1) * core::mem::size_of::<f32>())
                as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        #[allow(clippy::arc_with_non_send_sync)]
        let guard = std::sync::Arc::new(OwnedBuffer(buf.clone()));
        self._depth_keys_guard = Some(guard);
        self.depth_keys = Some(buf);
        self
    }

    pub fn write_depth_keys(&self, queue: &wgpu::Queue, keys: &[f32]) {
        if let Some(buffer) = &self.depth_keys {
            queue.write_buffer(buffer, 0, bytemuck::cast_slice(keys));
        }
    }

    pub fn with_engine_geometry(
        mut self,
        engine: crate::model_surfaces::EngineGeometry,
        texture_words: Vec<u32>,
    ) -> Self {
        self.engine = Some(engine);
        self.texture_words = texture_words;
        self
    }

    pub fn with_texture_bind_group(mut self, bind_group: wgpu::BindGroup) -> Self {
        self.texture_bind_group = Some(bind_group);
        self
    }

    pub fn with_submeshes(mut self, submeshes: Vec<ModelSubMesh>) -> Self {
        self.submeshes = submeshes;
        self
    }

    pub fn build_geometry_buffers(
        geom: &GeometryTag,
        atlas: Option<&TextureAtlas>,
    ) -> (Vec<ModelVertex>, Vec<u32>, Vec<ModelSubMesh>) {
        let frames_meta: Option<(u32, u32, &[crate::billboard::AtlasFrame])> =
            atlas.map(|a| (a.width, a.height, a.frames.as_slice()));
        Self::build_geometry_buffers_with_frames(geom, frames_meta)
    }

    pub fn build_geometry_buffers_full(
        geom: &GeometryTag,
        collection: Option<&CollectionTag>,
        atlas_frames: Option<(u32, u32, &[crate::billboard::AtlasFrame])>,
    ) -> (Vec<ModelVertex>, Vec<u32>, Vec<ModelSubMesh>) {
        Self::build_geometry_buffers_permuted(geom, collection, None, atlas_frames)
    }

    pub fn build_geometry_buffers_permuted(
        geom: &GeometryTag,
        collection: Option<&CollectionTag>,
        permutation: Option<&ModelPermutation>,
        atlas_frames: Option<(u32, u32, &[crate::billboard::AtlasFrame])>,
    ) -> (Vec<ModelVertex>, Vec<u32>, Vec<ModelSubMesh>) {
        let (v, i, s, _) =
            Self::build_geometry_buffers_engine(geom, collection, permutation, atlas_frames);
        (v, i, s)
    }

    pub fn build_geometry_buffers_engine(
        geom: &GeometryTag,
        collection: Option<&CollectionTag>,
        permutation: Option<&ModelPermutation>,
        atlas_frames: Option<(u32, u32, &[crate::billboard::AtlasFrame])>,
    ) -> (
        Vec<ModelVertex>,
        Vec<u32>,
        Vec<ModelSubMesh>,
        crate::model_surfaces::EngineGeometry,
    ) {
        Self::build_geometry_buffers_grouped(
            geom,
            collection,
            permutation,
            atlas_frames,
            ModelSubmeshes::ByBitmap,
        )
    }

    pub fn build_geometry_buffers_grouped(
        geom: &GeometryTag,
        collection: Option<&CollectionTag>,
        permutation: Option<&ModelPermutation>,
        atlas_frames: Option<(u32, u32, &[crate::billboard::AtlasFrame])>,
        grouping: ModelSubmeshes,
    ) -> (
        Vec<ModelVertex>,
        Vec<u32>,
        Vec<ModelSubMesh>,
        crate::model_surfaces::EngineGeometry,
    ) {
        let rect = |b: usize| {
            let frames = atlas_frames?.2;
            frames.get(b).map(|f| (f.uv_min, f.uv_max))
        };
        let (vertices, indices, groups, engine) = mandrake_view::model::build_model_geometry(
            geom,
            collection,
            permutation,
            atlas_frames
                .is_some()
                .then_some(&rect as &dyn Fn(usize) -> _),
            grouping,
        );
        let submeshes = groups
            .into_iter()
            .map(|g| ModelSubMesh {
                index_offset: g.index_offset,
                index_count: g.index_count,
                bitmap_index: g.bitmap_index,
                texture_bind_group: None,
                two_sided: g.two_sided,
                translucent: g.translucent,
                category2: g.category2,
                material: g.material,
            })
            .collect();
        (vertices, indices, submeshes, engine)
    }

    pub fn build_geometry_buffers_with_frames(
        geom: &GeometryTag,
        atlas_frames: Option<(u32, u32, &[crate::billboard::AtlasFrame])>,
    ) -> (Vec<ModelVertex>, Vec<u32>, Vec<ModelSubMesh>) {
        Self::build_geometry_buffers_full(geom, None, atlas_frames)
    }

    pub fn from_geometry(
        device: &wgpu::Device,
        label: &str,
        geom: &GeometryTag,
        atlas: Option<&TextureAtlas>,
    ) -> Self {
        let frames_meta: Option<(u32, u32, &[crate::billboard::AtlasFrame])> =
            atlas.map(|a| (a.width, a.height, a.frames.as_slice()));
        let (vertices, indices, submeshes, engine) =
            Self::build_geometry_buffers_engine(geom, None, None, frames_meta);
        let texture_words = submeshes
            .iter()
            .map(|s| crate::model_surfaces::category2_texture_word(0, s.bitmap_index, 0))
            .collect();
        Self::from_submeshes(device, label, &vertices, &indices, submeshes)
            .with_engine_geometry(engine, texture_words)
    }

    pub fn from_geometry_with_collection(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &ModelRenderer,
        label: &str,
        geom: &GeometryTag,
        collection: &CollectionTag,
        permutation: Option<&ModelPermutation>,
    ) -> Self {
        let mut uploaded = std::collections::HashMap::new();
        Self::from_geometry_with_collection_cached(
            device,
            queue,
            renderer,
            label,
            geom,
            collection,
            permutation,
            &mut uploaded,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn from_geometry_with_collection_cached(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &ModelRenderer,
        label: &str,
        geom: &GeometryTag,
        collection: &CollectionTag,
        permutation: Option<&ModelPermutation>,
        uploaded: &mut std::collections::HashMap<usize, wgpu::BindGroup>,
    ) -> Self {
        Self::from_geometry_with_collection_cached_detail(
            device,
            queue,
            renderer,
            label,
            geom,
            collection,
            None,
            permutation,
            uploaded,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn from_geometry_with_collection_cached_detail(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &ModelRenderer,
        label: &str,
        geom: &GeometryTag,
        collection: &CollectionTag,
        detail: Option<&BoundDetailCollection>,
        permutation: Option<&ModelPermutation>,
        uploaded: &mut std::collections::HashMap<usize, wgpu::BindGroup>,
    ) -> Self {
        let animated = geom.has_animated_materials(collection, permutation);
        let grouping = if animated {
            ModelSubmeshes::ByMaterial
        } else {
            ModelSubmeshes::ByBitmap
        };
        let (vertices, indices, mut submeshes, engine) = Self::build_geometry_buffers_grouped(
            geom,
            Some(collection),
            permutation,
            None,
            grouping,
        );
        let color_table = permutation.map_or(0, |p| p.color_table);
        let texture_words = submeshes
            .iter()
            .map(|s| crate::model_surfaces::category2_texture_word(0, s.bitmap_index, color_table))
            .collect();

        let mut upload_bitmap = |b_idx: usize| -> Option<wgpu::BindGroup> {
            if let Some(bg) = uploaded.get(&b_idx) {
                return Some(bg.clone());
            }
            let rgba_img = decode_model_bitmap(collection, detail, b_idx)?;
            let bg_label = format!("{} Material Bitmap #{}", label, b_idx);
            let bg = renderer.create_texture_bind_group(device, queue, &rgba_img, Some(&bg_label));
            uploaded.insert(b_idx, bg.clone());
            Some(bg)
        };

        let mut animated_submeshes = Vec::new();
        for (submesh_index, sub) in submeshes.iter_mut().enumerate() {
            if let Some(b_idx) = sub.bitmap_index {
                sub.texture_bind_group = upload_bitmap(b_idx);
            }
            if animated
                && let Some(material_index) = sub.material
                && let Some(mat_anim) =
                    geom.material_animation(material_index, collection, permutation)
            {
                let frames: Vec<(usize, Option<wgpu::BindGroup>)> = mat_anim
                    .frames
                    .iter()
                    .map(|&b_idx| (b_idx, upload_bitmap(b_idx)))
                    .collect();
                animated_submeshes.push(AnimatedSubmeshFrames {
                    submesh_index,
                    material_index,
                    ticks_per_frame: mat_anim.ticks_per_frame,
                    frames,
                });
            }
        }

        let mut mesh = Self::from_submeshes(device, label, &vertices, &indices, submeshes)
            .with_engine_geometry(engine, texture_words);
        if !animated_submeshes.is_empty() {
            mesh.animated_submeshes = Some(std::sync::Arc::new(animated_submeshes));
        }
        mesh
    }

    pub fn has_animated_materials(&self) -> bool {
        self.animated_submeshes
            .as_ref()
            .is_some_and(|a| !a.is_empty())
    }

    pub fn clone_for_instance(&self) -> Self {
        Self {
            id: next_model_mesh_id(),
            vertex_buffer: self.vertex_buffer.clone(),
            index_buffer: self.index_buffer.clone(),
            num_indices: self.num_indices,
            submeshes: self.submeshes.clone(),
            texture_bind_group: self.texture_bind_group.clone(),
            translucent_triangles: self.translucent_triangles.clone(),
            engine: self.engine.clone(),
            cpu_vertices: self.cpu_vertices.clone(),
            texture_words: self.texture_words.clone(),
            depth_keys: self.depth_keys.clone(),
            animated_submeshes: self.animated_submeshes.clone(),
            local_bounds: self.local_bounds,
            _vertex_guard: self._vertex_guard.clone(),
            _index_guard: self._index_guard.clone(),
            _depth_keys_guard: self._depth_keys_guard.clone(),
        }
    }

    pub fn update_animated_materials(&mut self, local_time: i32, model_index: usize) -> bool {
        let Some(animated) = self.animated_submeshes.as_ref() else {
            return false;
        };
        let mut changed = false;
        for anim in animated.iter() {
            if anim.frames.is_empty() {
                continue;
            }
            let frame_idx = mandrake_tag::model::material_animation_frame(
                local_time,
                model_index,
                anim.material_index,
                anim.ticks_per_frame,
                anim.frames.len(),
            );
            let (bitmap_index, ref bg) = anim.frames[frame_idx];
            if let Some(sub) = self.submeshes.get_mut(anim.submesh_index)
                && (sub.bitmap_index != Some(bitmap_index)
                    || (sub.texture_bind_group.is_none() && bg.is_some()))
            {
                sub.bitmap_index = Some(bitmap_index);
                sub.texture_bind_group = bg.clone();
                if let Some(word) = self.texture_words.get_mut(anim.submesh_index) {
                    *word = (*word & !(0x3fff << 8)) | (((bitmap_index as u32) & 0x3fff) << 8);
                }
                changed = true;
            }
        }
        changed
    }

    pub fn has_translucent(&self) -> bool {
        self.submeshes
            .iter()
            .any(|s| s.translucent && s.index_count > 0)
    }

    pub fn draw<'a>(&'a self, render_pass: &mut wgpu::RenderPass<'a>) {
        if self.num_indices == 0 {
            return;
        }
        render_pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
        render_pass.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        render_pass.draw_indexed(0..self.num_indices, 0, 0..1);
    }
}

pub fn decode_model_bitmap(
    collection: &CollectionTag,
    detail: Option<&BoundDetailCollection>,
    b_idx: usize,
) -> Option<image::RgbaImage> {
    if let Some(bound) = detail
        && let Some(db) = bound.decode_for_bitmap(b_idx, &collection.hue_changes, None)
        && let Some(img) =
            image::RgbaImage::from_raw(u32::from(db.width), u32::from(db.height), db.rgba)
    {
        return Some(img);
    }
    let frame = collection.frame(b_idx)?;
    Some(frame_to_rgba_image(frame, collection.palette()))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TranslucentTriangle {
    pub submesh: u32,
    pub indices: [u32; 3],
    pub positions: [[f32; 3]; 3],
}

impl TranslucentTriangle {
    pub fn collect(
        vertices: &[ModelVertex],
        indices: &[u32],
        submeshes: &[ModelSubMesh],
    ) -> Vec<Self> {
        let mut out = Vec::new();
        for (s, sub) in submeshes.iter().enumerate() {
            if !sub.translucent {
                continue;
            }
            let start = sub.index_offset as usize;
            let end = (start + sub.index_count as usize).min(indices.len());
            for &idx in indices[start.min(end)..end].as_chunks::<3>().0 {
                let pos = |i: u32| {
                    vertices
                        .get(i as usize)
                        .map_or([0.0; 3], |v: &ModelVertex| v.position)
                };
                out.push(Self {
                    submesh: s as u32,
                    indices: idx,
                    positions: [pos(idx[0]), pos(idx[1]), pos(idx[2])],
                });
            }
        }
        out
    }
}

pub fn sort_translucent_triangles<'a>(
    instances: impl IntoIterator<Item = ([[f32; 4]; 4], &'a [TranslucentTriangle])>,
    view: &Mat4,
) -> TranslucentDrawList {
    sort_triangles(instances, view, None)
}

pub fn sort_translucent_triangles_on_screen<'a>(
    instances: impl IntoIterator<Item = ([[f32; 4]; 4], &'a [TranslucentTriangle])>,
    view: &Mat4,
    view_proj: &Mat4,
) -> TranslucentDrawList {
    sort_triangles(instances, view, Some(view_proj))
}

#[derive(Clone, Copy)]
struct KeyedTriangle {
    key: f32,
    instance: usize,
    submesh: u32,
    indices: [u32; 3],
    bounds: Option<[f32; 4]>,
}

#[allow(clippy::too_many_arguments)]
fn sort_triangles_into<'a>(
    instances: impl IntoIterator<Item = ([[f32; 4]; 4], &'a [TranslucentTriangle])>,
    view: &Mat4,
    view_proj: Option<&Mat4>,
    keyed: &mut Vec<KeyedTriangle>,
    order: &mut Vec<u64>,
    indices: &mut Vec<u32>,
    runs: &mut Vec<TranslucentRun>,
    keys: &mut Vec<f32>,
    bounds: &mut Vec<Option<[f32; 4]>>,
) {
    keyed.clear();
    for (i, (model_matrix, tris)) in instances.into_iter().enumerate() {
        if tris.is_empty() {
            continue;
        }
        let model = Mat4 { cols: model_matrix };
        let model_view = view.mul_mat4(&model);
        let model_view_proj = view_proj.map(|vp| vp.mul_mat4(&model));
        let c = model_view.cols;
        let distance = |p: [f32; 3]| -(c[0][2] * p[0] + c[1][2] * p[1] + c[2][2] * p[2] + c[3][2]);
        for tri in tris {
            let key = tri
                .positions
                .iter()
                .map(|&p| distance(p))
                .fold(f32::NEG_INFINITY, f32::max);
            let tri_bounds = model_view_proj
                .as_ref()
                .and_then(|mvp| crate::billboard::ndc_rect(mvp, tri.positions));
            keyed.push(KeyedTriangle {
                key,
                instance: i,
                submesh: tri.submesh,
                indices: tri.indices,
                bounds: tri_bounds,
            });
        }
    }
    order.clear();
    order.reserve(keyed.len());
    for (n, k) in keyed.iter().enumerate() {
        let bits = k.key.to_bits();
        let ascending = if bits >> 31 == 1 {
            !bits
        } else {
            bits | 1 << 31
        };
        order.push((u64::from(!ascending) << 32) | n as u64);
    }
    order.sort_unstable();

    indices.clear();
    indices.reserve(keyed.len() * 3);
    runs.clear();
    keys.clear();
    keys.reserve(keyed.len());
    bounds.clear();
    if view_proj.is_some() {
        bounds.reserve(keyed.len());
    }
    for &n in order.iter() {
        let entry = keyed[(n & 0xffff_ffff) as usize];
        keys.push(entry.key);
        if view_proj.is_some() {
            bounds.push(entry.bounds);
        }
        let start = indices.len() as u32;
        indices.extend_from_slice(&entry.indices);
        let submesh = entry.submesh as usize;
        match runs.last_mut() {
            Some(run) if run.instance == entry.instance && run.submesh == submesh => {
                run.indices.end = start + 3;
            }
            _ => runs.push(TranslucentRun {
                instance: entry.instance,
                submesh,
                indices: start..start + 3,
            }),
        }
    }
}

fn sort_triangles<'a>(
    instances: impl IntoIterator<Item = ([[f32; 4]; 4], &'a [TranslucentTriangle])>,
    view: &Mat4,
    view_proj: Option<&Mat4>,
) -> TranslucentDrawList {
    let mut keyed = Vec::new();
    let mut order = Vec::new();
    let mut list = TranslucentDrawList {
        indices: Vec::new(),
        runs: Vec::new(),
        keys: Vec::new(),
        bounds: Vec::new(),
        view_proj: view_proj.copied(),
    };
    sort_triangles_into(
        instances,
        view,
        view_proj,
        &mut keyed,
        &mut order,
        &mut list.indices,
        &mut list.runs,
        &mut list.keys,
        &mut list.bounds,
    );
    list
}

pub struct TranslucentBatch {
    index_buffer: crate::gpu_buf::GrowableGpuBuffer<u32>,
    runs: Vec<TranslucentRun>,
    keys: Vec<f32>,
    bounds: Vec<Option<[f32; 4]>>,
    view_proj: Option<Mat4>,
    keyed_scratch: Vec<KeyedTriangle>,
    order_scratch: Vec<u64>,
    indices_scratch: Vec<u32>,
}

impl TranslucentBatch {
    const INITIAL_CAPACITY: usize = 1024;

    pub fn new(device: &wgpu::Device) -> Self {
        Self {
            index_buffer: crate::gpu_buf::GrowableGpuBuffer::with_capacity(
                device,
                Self::INITIAL_CAPACITY,
                Self::INITIAL_CAPACITY,
                wgpu::BufferUsages::INDEX,
                "Translucent Model Index Buffer",
            ),
            runs: Vec::new(),
            keys: Vec::new(),
            bounds: Vec::new(),
            view_proj: None,
            keyed_scratch: Vec::new(),
            order_scratch: Vec::new(),
            indices_scratch: Vec::new(),
        }
    }

    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        list: TranslucentDrawList,
    ) {
        self.index_buffer.upload(device, queue, &list.indices);
        self.runs = list.runs;
        self.keys = list.keys;
        self.bounds = list.bounds;
        self.view_proj = list.view_proj;
    }

    pub fn prepare_sorted<'a>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        instances: impl IntoIterator<Item = ([[f32; 4]; 4], &'a [TranslucentTriangle])>,
        view: &Mat4,
    ) {
        self.prepare_sorted_inner(device, queue, instances, view, None);
    }

    pub fn prepare_sorted_on_screen<'a>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        instances: impl IntoIterator<Item = ([[f32; 4]; 4], &'a [TranslucentTriangle])>,
        view: &Mat4,
        view_proj: &Mat4,
    ) {
        self.prepare_sorted_inner(device, queue, instances, view, Some(view_proj));
    }

    fn prepare_sorted_inner<'a>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        instances: impl IntoIterator<Item = ([[f32; 4]; 4], &'a [TranslucentTriangle])>,
        view: &Mat4,
        view_proj: Option<&Mat4>,
    ) {
        sort_triangles_into(
            instances,
            view,
            view_proj,
            &mut self.keyed_scratch,
            &mut self.order_scratch,
            &mut self.indices_scratch,
            &mut self.runs,
            &mut self.keys,
            &mut self.bounds,
        );
        self.view_proj = view_proj.copied();
        self.index_buffer
            .upload(device, queue, &self.indices_scratch);
    }

    pub fn keys(&self) -> &[f32] {
        &self.keys
    }

    pub fn view_proj(&self) -> Option<&Mat4> {
        self.view_proj.as_ref()
    }

    pub fn screen_bounds(&self, triangles: core::ops::Range<u32>) -> Option<[f32; 4]> {
        let rects = self
            .bounds
            .get(triangles.start as usize..triangles.end as usize)?;
        let mut out = [
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        ];
        for r in rects {
            let r = (*r)?;
            out = [
                out[0].min(r[0]),
                out[1].min(r[1]),
                out[2].max(r[2]),
                out[3].max(r[3]),
            ];
        }
        Some(out)
    }

    pub fn runs(&self) -> &[TranslucentRun] {
        &self.runs
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReflectionRun {
    pub instance: usize,
    pub submesh: usize,
    pub vertices: core::ops::Range<u32>,
}

pub struct ReflectionBatch {
    vertex_buffer: crate::gpu_buf::GrowableGpuBuffer<ModelVertex>,
    vertices: Vec<ModelVertex>,
    runs: Vec<ReflectionRun>,
    keys: Vec<f32>,
}

impl ReflectionBatch {
    const INITIAL_CAPACITY: usize = 768;

    pub fn new(device: &wgpu::Device) -> Self {
        Self {
            vertex_buffer: crate::gpu_buf::GrowableGpuBuffer::with_capacity(
                device,
                Self::INITIAL_CAPACITY,
                Self::INITIAL_CAPACITY,
                wgpu::BufferUsages::VERTEX,
                "Model Reflection Vertex Buffer",
            ),
            vertices: Vec::new(),
            runs: Vec::new(),
            keys: Vec::new(),
        }
    }

    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        triangles: &[crate::model_surfaces::ReflectionTriangle],
    ) {
        self.vertices.clear();
        self.vertices.reserve(triangles.len() * 3);
        self.runs.clear();
        self.keys.clear();
        self.keys.reserve(triangles.len());
        for (k, t) in triangles.iter().enumerate() {
            self.vertices.extend_from_slice(&t.vertices);
            self.keys.push(t.key);
            let start = 3 * k as u32;
            match self.runs.last_mut() {
                Some(r) if r.instance == t.instance && r.submesh == t.submesh as usize => {
                    r.vertices.end = start + 3;
                }
                _ => self.runs.push(ReflectionRun {
                    instance: t.instance,
                    submesh: t.submesh as usize,
                    vertices: start..start + 3,
                }),
            }
        }
        self.vertex_buffer.upload(device, queue, &self.vertices);
    }

    pub fn keys(&self) -> &[f32] {
        &self.keys
    }
}

#[derive(Default)]
pub struct TrianglePassState {
    scene_bound: bool,
    index_bound: bool,
    model: Option<usize>,
}

impl TrianglePassState {
    pub fn scene_to_bind<'a>(&mut self, scene: &'a wgpu::BindGroup) -> Option<&'a wgpu::BindGroup> {
        (!core::mem::replace(&mut self.scene_bound, true)).then_some(scene)
    }
}

struct ModelPipelines {
    pipeline: wgpu::RenderPipeline,
    tfl_opaque_pipeline: wgpu::RenderPipeline,
    translucent_pipeline: wgpu::RenderPipeline,
    keyed_pipeline: wgpu::RenderPipeline,
    depth_only_pipeline: wgpu::RenderPipeline,
    keyed_depth_only_pipeline: wgpu::RenderPipeline,
    interface_depth_only_pipeline: Option<wgpu::RenderPipeline>,
    interface_keyed_depth_only_pipeline: Option<wgpu::RenderPipeline>,
    category2_pipeline: wgpu::RenderPipeline,
    reflection_pipeline: wgpu::RenderPipeline,
    soft_reflection_pipeline: wgpu::RenderPipeline,
    target_format: wgpu::TextureFormat,
    depth_format: Option<wgpu::TextureFormat>,
    reflection_format: wgpu::TextureFormat,
    uniform_bind_group_layout: wgpu::BindGroupLayout,
    texture_bind_group_layout: wgpu::BindGroupLayout,
    model_bind_group_layout: wgpu::BindGroupLayout,
    default_texture_bind_group: wgpu::BindGroup,
    surface_sampler: wgpu::Sampler,
}

pub struct ModelRenderer {
    pub pipeline: wgpu::RenderPipeline,
    pub tfl_opaque_pipeline: wgpu::RenderPipeline,
    pub translucent_pipeline: wgpu::RenderPipeline,
    pub keyed_pipeline: wgpu::RenderPipeline,
    pub depth_only_pipeline: wgpu::RenderPipeline,
    pub keyed_depth_only_pipeline: wgpu::RenderPipeline,
    interface_depth_only_pipeline: Option<wgpu::RenderPipeline>,
    interface_keyed_depth_only_pipeline: Option<wgpu::RenderPipeline>,
    pub category2_pipeline: wgpu::RenderPipeline,
    pub reflection_pipeline: wgpu::RenderPipeline,
    pub soft_reflection_pipeline: wgpu::RenderPipeline,
    target_format: wgpu::TextureFormat,
    depth_format: Option<wgpu::TextureFormat>,
    pub reflection_format: wgpu::TextureFormat,
    pub uniform_bind_group_layout: wgpu::BindGroupLayout,
    pub texture_bind_group_layout: wgpu::BindGroupLayout,
    pub model_bind_group_layout: wgpu::BindGroupLayout,
    pub default_texture_bind_group: wgpu::BindGroup,
    surface_sampler: wgpu::Sampler,
    pub default_model_bind_group: wgpu::BindGroup,
    pub default_model_buffer: wgpu::Buffer,
    opaque_bundle: Mutex<Option<CachedModelBundle>>,
    depth_only_bundle: Mutex<Option<CachedModelBundle>>,
    owned_textures: Mutex<Vec<wgpu::Texture>>,
}

impl Drop for ModelRenderer {
    fn drop(&mut self) {
        self.default_model_buffer.destroy();
        if let Ok(mut textures) = self.owned_textures.lock() {
            for tex in textures.drain(..) {
                tex.destroy();
            }
        }
    }
}

impl ModelRenderer {
    pub const MODEL_SHADER_SRC: &'static str = concat!(
        include_str!("../shaders/scene_uniforms.wgsl"),
        include_str!("../shaders/filter_helpers.wgsl"),
        include_str!("../shaders/model.wgsl"),
        include_str!("../shaders/reflection_edge_fade.wgsl"),
        include_str!("../shaders/fog.wgsl")
    );

    fn create_pipeline(
        device: &wgpu::Device,
        config: &RenderPipelineConfig,
        layout: &wgpu::PipelineLayout,
        shader: &wgpu::ShaderModule,
        label: &str,
        (blend, write_mask): (wgpu::BlendState, wgpu::ColorWrites),
        depth_write_enabled: bool,
    ) -> wgpu::RenderPipeline {
        Self::create_pipeline_with(
            device,
            config,
            layout,
            shader,
            label,
            (blend, write_mask),
            (depth_write_enabled, wgpu::CompareFunction::Less),
            ("vs_main", "fs_main"),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn create_pipeline_with(
        device: &wgpu::Device,
        config: &RenderPipelineConfig,
        layout: &wgpu::PipelineLayout,
        shader: &wgpu::ShaderModule,
        label: &str,
        (blend, write_mask): (wgpu::BlendState, wgpu::ColorWrites),
        (depth_write_enabled, depth_compare): (bool, wgpu::CompareFunction),
        (vertex_entry, fragment_entry): (&str, &str),
    ) -> wgpu::RenderPipeline {
        let depth_stencil = config.depth_format.map(|format| wgpu::DepthStencilState {
            format,
            depth_write_enabled: Some(depth_write_enabled),
            depth_compare: Some(depth_compare),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        });
        let keyed_buffers = [Some(ModelVertex::desc()), Some(DEPTH_KEY_LAYOUT)];
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some(vertex_entry),
                buffers: if vertex_entry == "vs_keyed" {
                    &keyed_buffers
                } else {
                    &keyed_buffers[..1]
                },
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some(fragment_entry),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.target_format,
                    blend: Some(blend),
                    write_mask,
                })],
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: crate::scene_constants(config.target_format),
                    ..Default::default()
                },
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
            depth_stencil,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, config: &RenderPipelineConfig) -> Self {
        Self::with_reflection_format(
            device,
            queue,
            config,
            config.target_format.remove_srgb_suffix(),
        )
    }

    pub(crate) fn create_model_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Model Uniform Bind Group Layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        })
    }

    pub fn with_reflection_format(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        config: &RenderPipelineConfig,
        reflection_format: wgpu::TextureFormat,
    ) -> Self {
        let uniform_bind_group_layout =
            crate::point_shadow::scene_uniform_bind_group_layout(device);

        let texture_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Model Texture Bind Group Layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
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

        let model_bind_group_layout = Self::create_model_bind_group_layout(device);

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Model Pipeline Layout"),
            bind_group_layouts: &[
                Some(&uniform_bind_group_layout),
                Some(&texture_bind_group_layout),
                Some(&model_bind_group_layout),
            ],
            immediate_size: 0,
        });

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Model WGSL Shader"),
            source: wgpu::ShaderSource::Wgsl(Self::MODEL_SHADER_SRC.into()),
        });

        let pipeline = Self::create_pipeline(
            device,
            config,
            &pipeline_layout,
            &shader,
            "Model Render Pipeline",
            (wgpu::BlendState::REPLACE, wgpu::ColorWrites::ALL),
            true,
        );
        let tfl_opaque_pipeline = Self::create_pipeline_with(
            device,
            config,
            &pipeline_layout,
            &shader,
            "Model TFL Opaque Render Pipeline",
            (wgpu::BlendState::ALPHA_BLENDING, wgpu::ColorWrites::ALL),
            (true, wgpu::CompareFunction::LessEqual),
            ("vs_main", "fs_main"),
        );
        let translucent_pipeline = Self::create_pipeline_with(
            device,
            &RenderPipelineConfig {
                target_format: reflection_format,
                ..*config
            },
            &pipeline_layout,
            &shader,
            "Model Translucent Render Pipeline",
            (wgpu::BlendState::ALPHA_BLENDING, wgpu::ColorWrites::ALL),
            (false, wgpu::CompareFunction::LessEqual),
            (
                "vs_main",
                if reflection_format.is_srgb() {
                    "fs_main"
                } else {
                    "fs_media_display"
                },
            ),
        );
        let keyed_pipeline = Self::create_pipeline_with(
            device,
            &RenderPipelineConfig {
                target_format: reflection_format,
                ..*config
            },
            &pipeline_layout,
            &shader,
            "Model Keyed Translucent Render Pipeline",
            (wgpu::BlendState::ALPHA_BLENDING, wgpu::ColorWrites::ALL),
            (false, wgpu::CompareFunction::LessEqual),
            (
                "vs_keyed",
                if reflection_format.is_srgb() {
                    "fs_main"
                } else {
                    "fs_media_display"
                },
            ),
        );
        let depth_only_pipeline = Self::create_pipeline(
            device,
            config,
            &pipeline_layout,
            &shader,
            "Model Depth-Only Pipeline",
            (wgpu::BlendState::REPLACE, wgpu::ColorWrites::empty()),
            true,
        );
        let keyed_depth_only_pipeline = Self::create_pipeline_with(
            device,
            config,
            &pipeline_layout,
            &shader,
            "Model Keyed Depth-Only Pipeline",
            (wgpu::BlendState::REPLACE, wgpu::ColorWrites::empty()),
            (true, wgpu::CompareFunction::LessEqual),
            ("vs_keyed", "fs_main"),
        );
        let (interface_depth_only_pipeline, interface_keyed_depth_only_pipeline) =
            if reflection_format != config.target_format {
                let interface_config = RenderPipelineConfig {
                    target_format: reflection_format,
                    ..*config
                };
                (
                    Some(Self::create_pipeline(
                        device,
                        &interface_config,
                        &pipeline_layout,
                        &shader,
                        "Model Interface Depth-Only Pipeline",
                        (wgpu::BlendState::REPLACE, wgpu::ColorWrites::empty()),
                        true,
                    )),
                    Some(Self::create_pipeline_with(
                        device,
                        &interface_config,
                        &pipeline_layout,
                        &shader,
                        "Model Interface Keyed Depth-Only Pipeline",
                        (wgpu::BlendState::REPLACE, wgpu::ColorWrites::empty()),
                        (true, wgpu::CompareFunction::LessEqual),
                        ("vs_keyed", "fs_main"),
                    )),
                )
            } else {
                (None, None)
            };
        let category2_pipeline = Self::create_pipeline(
            device,
            config,
            &pipeline_layout,
            &shader,
            "Model Category 2 Pipeline",
            (wgpu::BlendState::REPLACE, wgpu::ColorWrites::ALL),
            false,
        );
        let reflection_pipeline = Self::create_pipeline_with(
            device,
            &RenderPipelineConfig {
                target_format: reflection_format,
                ..*config
            },
            &pipeline_layout,
            &shader,
            "Model Reflection Pipeline",
            (wgpu::BlendState::ALPHA_BLENDING, wgpu::ColorWrites::ALL),
            (false, wgpu::CompareFunction::Always),
            (
                "vs_reflection",
                if reflection_format.is_srgb() {
                    "fs_main"
                } else {
                    "fs_media_display"
                },
            ),
        );
        let soft_reflection_pipeline = Self::create_pipeline_with(
            device,
            &RenderPipelineConfig {
                target_format: reflection_format,
                ..*config
            },
            &device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Model Soft Reflection Pipeline Layout"),
                bind_group_layouts: &[
                    Some(&uniform_bind_group_layout),
                    Some(&texture_bind_group_layout),
                    Some(&model_bind_group_layout),
                    Some(&crate::reflection_edge::ReflectionEdge::bind_group_layout(
                        device,
                    )),
                ],
                immediate_size: 0,
            }),
            &shader,
            "Model Soft Reflection Pipeline",
            (wgpu::BlendState::ALPHA_BLENDING, wgpu::ColorWrites::ALL),
            (false, wgpu::CompareFunction::Always),
            (
                "vs_reflection",
                if reflection_format.is_srgb() {
                    "fs_main_soft"
                } else {
                    "fs_media_display_soft"
                },
            ),
        );

        let default_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Default Model Texture"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &default_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[255, 255, 255, 255],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let default_view = default_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let default_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Model Default Sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let default_texture_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Model Default Texture Bind Group"),
            layout: &texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&default_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&default_sampler),
                },
            ],
        });
        let surface_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Model Surface Sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: MODEL_TEXTURE_ANISOTROPY,
            ..Default::default()
        });

        Self::with_pipelines(
            device,
            ModelPipelines {
                pipeline,
                tfl_opaque_pipeline,
                translucent_pipeline,
                keyed_pipeline,
                depth_only_pipeline,
                keyed_depth_only_pipeline,
                interface_depth_only_pipeline,
                interface_keyed_depth_only_pipeline,
                category2_pipeline,
                reflection_pipeline,
                soft_reflection_pipeline,
                target_format: config.target_format,
                depth_format: config.depth_format,
                reflection_format,
                uniform_bind_group_layout,
                texture_bind_group_layout,
                model_bind_group_layout,
                default_texture_bind_group,
                surface_sampler,
            },
        )
    }

    pub fn sharing_pipelines(&self, device: &wgpu::Device, _queue: &wgpu::Queue) -> Self {
        Self::with_pipelines(
            device,
            ModelPipelines {
                pipeline: self.pipeline.clone(),
                tfl_opaque_pipeline: self.tfl_opaque_pipeline.clone(),
                translucent_pipeline: self.translucent_pipeline.clone(),
                keyed_pipeline: self.keyed_pipeline.clone(),
                depth_only_pipeline: self.depth_only_pipeline.clone(),
                keyed_depth_only_pipeline: self.keyed_depth_only_pipeline.clone(),
                interface_depth_only_pipeline: self.interface_depth_only_pipeline.clone(),
                interface_keyed_depth_only_pipeline: self
                    .interface_keyed_depth_only_pipeline
                    .clone(),
                category2_pipeline: self.category2_pipeline.clone(),
                reflection_pipeline: self.reflection_pipeline.clone(),
                soft_reflection_pipeline: self.soft_reflection_pipeline.clone(),
                target_format: self.target_format,
                depth_format: self.depth_format,
                reflection_format: self.reflection_format,
                uniform_bind_group_layout: self.uniform_bind_group_layout.clone(),
                texture_bind_group_layout: self.texture_bind_group_layout.clone(),
                model_bind_group_layout: self.model_bind_group_layout.clone(),
                default_texture_bind_group: self.default_texture_bind_group.clone(),
                surface_sampler: self.surface_sampler.clone(),
            },
        )
    }

    fn with_pipelines(device: &wgpu::Device, pipelines: ModelPipelines) -> Self {
        let ModelPipelines {
            pipeline,
            tfl_opaque_pipeline,
            translucent_pipeline,
            keyed_pipeline,
            depth_only_pipeline,
            keyed_depth_only_pipeline,
            interface_depth_only_pipeline,
            interface_keyed_depth_only_pipeline,
            category2_pipeline,
            reflection_pipeline,
            soft_reflection_pipeline,
            target_format,
            depth_format,
            reflection_format,
            uniform_bind_group_layout,
            texture_bind_group_layout,
            model_bind_group_layout,
            default_texture_bind_group,
            surface_sampler,
        } = pipelines;

        let default_uniforms = ModelUniforms::default();
        let default_model_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Default Model Uniform Buffer"),
            contents: bytemuck::bytes_of(&default_uniforms),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let default_model_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Default Model Uniform Bind Group"),
            layout: &model_bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: default_model_buffer.as_entire_binding(),
            }],
        });

        Self {
            pipeline,
            tfl_opaque_pipeline,
            translucent_pipeline,
            keyed_pipeline,
            depth_only_pipeline,
            keyed_depth_only_pipeline,
            interface_depth_only_pipeline,
            interface_keyed_depth_only_pipeline,
            category2_pipeline,
            reflection_pipeline,
            soft_reflection_pipeline,
            target_format,
            depth_format,
            reflection_format,
            uniform_bind_group_layout,
            texture_bind_group_layout,
            model_bind_group_layout,
            default_texture_bind_group,
            surface_sampler,
            default_model_bind_group,
            default_model_buffer,
            opaque_bundle: Mutex::new(None),
            depth_only_bundle: Mutex::new(None),
            owned_textures: Mutex::new(Vec::new()),
        }
    }

    pub fn create_texture_bind_group(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        img: &image::RgbaImage,
        label: Option<&str>,
    ) -> wgpu::BindGroup {
        let max_dim = device.limits().max_texture_dimension_2d.max(1);
        let fitted = crate::gpu_buf::clamp_rgba_image_to_limit(img, max_dim);
        if fitted.width() != img.width() || fitted.height() != img.height() {
            tracing::warn!(
                "Clamping model surface texture '{}' from {}x{} to {}x{} to fit max_texture_dimension_2d={}",
                label.unwrap_or("Model Surface Texture"),
                img.width(),
                img.height(),
                fitted.width(),
                fitted.height(),
                max_dim,
            );
        }
        let non_empty = fitted.width() > 0 && fitted.height() > 0;
        let chain = non_empty.then(|| crate::billboard::sprite_mip_chain(&fitted));
        let width = fitted.width().max(1);
        let height = fitted.height().max(1);
        let mip_level_count = chain.as_ref().map_or(1, |c| c.len() as u32);

        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: label.or(Some("Model Surface Texture")),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        if let Some(chain) = chain {
            for (level, data) in chain.iter().enumerate() {
                let (w, h) = (data.width(), data.height());
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: level as u32,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    data.as_raw(),
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(w * 4),
                        rows_per_image: Some(h),
                    },
                    wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }

        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        if let Ok(mut textures) = self.owned_textures.lock() {
            textures.push(texture);
        }

        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Model Surface Texture Bind Group"),
            layout: &self.texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.surface_sampler),
                },
            ],
        })
    }

    pub fn create_model_bind_group(
        &self,
        device: &wgpu::Device,
        model_matrix: &[[f32; 4]; 4],
        tint: &[f32; 4],
    ) -> (wgpu::Buffer, wgpu::BindGroup) {
        let uniforms = ModelUniforms {
            model_matrix: *model_matrix,
            tint: *tint,
            ..Default::default()
        };

        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Model Instance Uniform Buffer"),
            contents: bytemuck::bytes_of(&uniforms),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Model Instance Bind Group"),
            layout: &self.model_bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });

        (buffer, bind_group)
    }

    pub fn update_model_uniforms(
        &self,
        queue: &wgpu::Queue,
        buffer: &wgpu::Buffer,
        model_matrix: &[[f32; 4]; 4],
        tint: &[f32; 4],
    ) {
        let uniforms = ModelUniforms {
            model_matrix: *model_matrix,
            tint: *tint,
            ..Default::default()
        };
        queue.write_buffer(buffer, 0, bytemuck::bytes_of(&uniforms));
    }

    pub fn render_translucent<'a>(
        &'a self,
        render_pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        texture_bind_group: Option<&'a wgpu::BindGroup>,
        model_bind_group: Option<&'a wgpu::BindGroup>,
        mesh: &'a ModelMesh,
    ) {
        if !mesh.has_translucent() {
            return;
        }
        render_pass.set_pipeline(&self.translucent_pipeline);
        render_pass.set_bind_group(0, scene_bind_group, &[]);
        render_pass.set_bind_group(
            2,
            model_bind_group.unwrap_or(&self.default_model_bind_group),
            &[],
        );
        let fallback_tex_bg = texture_bind_group
            .or(mesh.texture_bind_group.as_ref())
            .unwrap_or(&self.default_texture_bind_group);
        render_pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
        render_pass.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        for sub in mesh
            .submeshes
            .iter()
            .filter(|s| s.translucent && s.index_count > 0)
        {
            let sub_tex_bg = sub.texture_bind_group.as_ref().unwrap_or(fallback_tex_bg);
            render_pass.set_bind_group(1, sub_tex_bg, &[]);
            render_pass.draw_indexed(
                sub.index_offset..(sub.index_offset + sub.index_count),
                0,
                0..1,
            );
        }
    }

    pub fn render_translucent_sorted<'a>(
        &'a self,
        render_pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        batch: &'a TranslucentBatch,
        instances: &[(&'a wgpu::BindGroup, &'a ModelMesh)],
    ) {
        let count = batch.keys.len() as u32;
        self.render_translucent_triangles(
            render_pass,
            scene_bind_group,
            batch,
            instances,
            0..count,
        );
    }

    pub fn render_translucent_triangles<'a>(
        &'a self,
        render_pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        batch: &'a TranslucentBatch,
        instances: &[(&'a wgpu::BindGroup, &'a ModelMesh)],
        triangles: core::ops::Range<u32>,
    ) {
        self.render_batch_triangles(
            &self.translucent_pipeline,
            render_pass,
            scene_bind_group,
            batch,
            instances,
            triangles,
            &mut TrianglePassState::default(),
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_sprite_triangles<'a>(
        &'a self,
        render_pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        batch: &'a TranslucentBatch,
        instances: &[(&'a wgpu::BindGroup, &'a ModelMesh)],
        triangles: core::ops::Range<u32>,
        state: &mut TrianglePassState,
    ) {
        self.render_sprite_triangles_filtered(
            render_pass,
            scene_bind_group,
            batch,
            instances,
            triangles,
            state,
            false,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_sprite_triangles_filtered<'a>(
        &'a self,
        render_pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        batch: &'a TranslucentBatch,
        instances: &[(&'a wgpu::BindGroup, &'a ModelMesh)],
        triangles: core::ops::Range<u32>,
        state: &mut TrianglePassState,
        only_translucent: bool,
    ) {
        self.render_batch_triangles_filtered(
            &self.translucent_pipeline,
            Some(&self.keyed_pipeline),
            render_pass,
            scene_bind_group,
            batch,
            instances,
            triangles,
            state,
            |sub| !only_translucent || sub.translucent,
        );
    }

    pub fn render_category2<'a>(
        &'a self,
        render_pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        batch: &'a TranslucentBatch,
        instances: &[(&'a wgpu::BindGroup, &'a ModelMesh)],
    ) {
        let count = batch.keys.len() as u32;
        self.render_batch_triangles(
            &self.category2_pipeline,
            render_pass,
            scene_bind_group,
            batch,
            instances,
            0..count,
            &mut TrianglePassState::default(),
        );
    }

    pub fn render_category2_depth<'a>(
        &'a self,
        render_pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        batch: &'a TranslucentBatch,
        instances: &[(&'a wgpu::BindGroup, &'a ModelMesh)],
    ) {
        let count = batch.keys.len() as u32;
        self.render_batch_triangles_filtered(
            &self.depth_only_pipeline,
            None,
            render_pass,
            scene_bind_group,
            batch,
            instances,
            0..count,
            &mut TrianglePassState::default(),
            |_| true,
        );
    }

    fn batch_has_opaque_runs(
        batch: &TranslucentBatch,
        instances: &[(&wgpu::BindGroup, &ModelMesh)],
    ) -> bool {
        batch.runs.iter().any(|run| {
            !run.indices.is_empty()
                && instances
                    .get(run.instance)
                    .and_then(|(_, mesh)| mesh.submeshes.get(run.submesh))
                    .is_some_and(|sub| !sub.translucent && !sub.category2)
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_tfl_opaque_triangles<'a>(
        &'a self,
        device: Option<&wgpu::Device>,
        render_pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        batch: &'a TranslucentBatch,
        instances: &[(&'a wgpu::BindGroup, &'a ModelMesh)],
        opaque_fallback: &[(&'a wgpu::BindGroup, &'a ModelMesh)],
    ) {
        if Self::batch_has_opaque_runs(batch, instances) {
            let count = batch.keys.len() as u32;
            self.render_batch_triangles_filtered(
                &self.tfl_opaque_pipeline,
                None,
                render_pass,
                scene_bind_group,
                batch,
                instances,
                0..count,
                &mut TrianglePassState::default(),
                |sub| !sub.translucent && !sub.category2,
            );
        } else {
            self.render_opaque_batch(device, render_pass, scene_bind_group, opaque_fallback);
        }
    }

    pub fn supports_depth_only_format(&self, format: wgpu::TextureFormat) -> bool {
        format == self.target_format
            || (format == self.reflection_format && self.interface_depth_only_pipeline.is_some())
    }

    fn depth_only_pipelines_for_format(
        &self,
        format: wgpu::TextureFormat,
    ) -> Option<(&wgpu::RenderPipeline, &wgpu::RenderPipeline)> {
        if format == self.target_format {
            Some((&self.depth_only_pipeline, &self.keyed_depth_only_pipeline))
        } else if format == self.reflection_format {
            Some((
                self.interface_depth_only_pipeline.as_ref()?,
                self.interface_keyed_depth_only_pipeline.as_ref()?,
            ))
        } else {
            None
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_tfl_opaque_keyed_depth<'a>(
        &'a self,
        device: Option<&wgpu::Device>,
        render_pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        batch: &'a TranslucentBatch,
        instances: &[(&'a wgpu::BindGroup, &'a ModelMesh)],
        opaque_fallback: &[(&'a wgpu::BindGroup, &'a ModelMesh)],
    ) {
        self.render_tfl_opaque_keyed_depth_for_format(
            device,
            render_pass,
            scene_bind_group,
            batch,
            instances,
            opaque_fallback,
            self.target_format,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_tfl_opaque_keyed_depth_for_format<'a>(
        &'a self,
        device: Option<&wgpu::Device>,
        render_pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        batch: &'a TranslucentBatch,
        instances: &[(&'a wgpu::BindGroup, &'a ModelMesh)],
        opaque_fallback: &[(&'a wgpu::BindGroup, &'a ModelMesh)],
        target_format: wgpu::TextureFormat,
    ) {
        if Self::batch_has_opaque_runs(batch, instances) {
            let (depth_only, keyed_depth_only) = self
                .depth_only_pipelines_for_format(target_format)
                .unwrap_or((&self.depth_only_pipeline, &self.keyed_depth_only_pipeline));
            let count = batch.keys.len() as u32;
            self.render_batch_triangles_filtered(
                depth_only,
                Some(keyed_depth_only),
                render_pass,
                scene_bind_group,
                batch,
                instances,
                0..count,
                &mut TrianglePassState::default(),
                |sub| !sub.translucent && !sub.category2,
            );
        } else {
            self.render_depth_only_batch_for_format(
                device,
                render_pass,
                scene_bind_group,
                opaque_fallback,
                target_format,
            );
        }
    }

    pub fn render_reflection_triangles<'a>(
        &'a self,
        render_pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        batch: &'a ReflectionBatch,
        instances: &[(&'a wgpu::BindGroup, &'a ModelMesh)],
        triangles: core::ops::Range<u32>,
        soft_edge: Option<&'a wgpu::BindGroup>,
    ) {
        let (lo, hi) = (triangles.start * 3, triangles.end * 3);
        if batch.runs.is_empty() || lo >= hi {
            return;
        }
        match soft_edge {
            Some(edge) => {
                render_pass.set_pipeline(&self.soft_reflection_pipeline);
                render_pass.set_bind_group(3, edge, &[]);
            }
            None => render_pass.set_pipeline(&self.reflection_pipeline),
        }
        let Some(vb) = batch.vertex_buffer.buffer() else {
            return;
        };
        render_pass.set_bind_group(0, scene_bind_group, &[]);
        render_pass.set_vertex_buffer(0, vb.slice(..));
        let mut bound_instance = None;
        for run in &batch.runs {
            let vertices = run.vertices.start.max(lo)..run.vertices.end.min(hi);
            if vertices.is_empty() {
                continue;
            }
            let Some(&(bind_group, mesh)) = instances.get(run.instance) else {
                continue;
            };
            if bound_instance != Some(run.instance) {
                render_pass.set_bind_group(2, bind_group, &[]);
                bound_instance = Some(run.instance);
            }
            let tex_bg = mesh
                .submeshes
                .get(run.submesh)
                .and_then(|s| s.texture_bind_group.as_ref())
                .or(mesh.texture_bind_group.as_ref())
                .unwrap_or(&self.default_texture_bind_group);
            render_pass.set_bind_group(1, tex_bg, &[]);
            render_pass.draw(vertices, 0..1);
        }
    }

    pub fn create_shaded_bind_group(
        &self,
        device: &wgpu::Device,
        model_matrix: &[[f32; 4]; 4],
        shade: [u8; 8],
    ) -> (wgpu::Buffer, wgpu::BindGroup) {
        self.create_faded_bind_group(device, model_matrix, shade, 1.0)
    }

    pub fn create_faded_bind_group(
        &self,
        device: &wgpu::Device,
        model_matrix: &[[f32; 4]; 4],
        shade: [u8; 8],
        opacity: f32,
    ) -> (wgpu::Buffer, wgpu::BindGroup) {
        let (kpqr, xyz) = crate::media::tint_factors(shade);
        let uniforms = ModelUniforms {
            model_matrix: *model_matrix,
            tint: [1.0, 1.0, 1.0, opacity],
            shade_kpqr: kpqr,
            shade_xyz: xyz,
        };
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Model Shaded Uniform Buffer"),
            contents: bytemuck::bytes_of(&uniforms),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Model Shaded Bind Group"),
            layout: &self.model_bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        (buffer, bind_group)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_batch_triangles<'a>(
        &'a self,
        pipeline: &'a wgpu::RenderPipeline,
        render_pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        batch: &'a TranslucentBatch,
        instances: &[(&'a wgpu::BindGroup, &'a ModelMesh)],
        triangles: core::ops::Range<u32>,
        state: &mut TrianglePassState,
    ) {
        let keyed =
            core::ptr::eq(pipeline, &self.translucent_pipeline).then_some(&self.keyed_pipeline);
        self.render_batch_triangles_filtered(
            pipeline,
            keyed,
            render_pass,
            scene_bind_group,
            batch,
            instances,
            triangles,
            state,
            |_| true,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn render_batch_triangles_filtered<'a>(
        &'a self,
        pipeline: &'a wgpu::RenderPipeline,
        keyed_override: Option<&'a wgpu::RenderPipeline>,
        render_pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        batch: &'a TranslucentBatch,
        instances: &[(&'a wgpu::BindGroup, &'a ModelMesh)],
        triangles: core::ops::Range<u32>,
        state: &mut TrianglePassState,
        mut filter: impl FnMut(&ModelSubMesh) -> bool,
    ) {
        let (lo, hi) = (triangles.start * 3, triangles.end * 3);
        if batch.runs.is_empty() || lo >= hi {
            return;
        }
        let mut bound_pipeline: Option<&wgpu::RenderPipeline> = None;
        let mut bound_vertices: Option<&wgpu::Buffer> = None;
        let mut bound_texture: Option<&wgpu::BindGroup> = None;
        let first = batch.runs.partition_point(|run| run.indices.end <= lo);
        for run in batch.runs[first..]
            .iter()
            .take_while(|run| run.indices.start < hi)
        {
            let indices = run.indices.start.max(lo)..run.indices.end.min(hi);
            if indices.is_empty() {
                continue;
            }
            let Some(&(model_bind_group, mesh)) = instances.get(run.instance) else {
                continue;
            };
            let Some(sub) = mesh.submeshes.get(run.submesh) else {
                continue;
            };
            if !filter(sub) {
                continue;
            }
            if !state.scene_bound {
                render_pass.set_bind_group(0, scene_bind_group, &[]);
                state.scene_bound = true;
            }
            if !state.index_bound {
                let Some(ib) = batch.index_buffer.buffer() else {
                    return;
                };
                render_pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                state.index_bound = true;
            }
            let (want, keys) = match (keyed_override, &mesh.depth_keys) {
                (Some(keyed), Some(keys)) => (keyed, Some(keys)),
                _ => (pipeline, None),
            };
            if !bound_pipeline.is_some_and(|p| core::ptr::eq(p, want)) {
                render_pass.set_pipeline(want);
                bound_pipeline = Some(want);
            }
            if state.model != Some(run.instance) {
                render_pass.set_bind_group(2, model_bind_group, &[]);
                state.model = Some(run.instance);
            }
            if !bound_vertices.is_some_and(|b| core::ptr::eq(b, &mesh.vertex_buffer)) {
                render_pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
                if let Some(keys) = keys {
                    render_pass.set_vertex_buffer(1, keys.slice(..));
                }
                bound_vertices = Some(&mesh.vertex_buffer);
            }
            let tex_bg = sub
                .texture_bind_group
                .as_ref()
                .or(mesh.texture_bind_group.as_ref())
                .unwrap_or(&self.default_texture_bind_group);
            if !bound_texture.is_some_and(|b| core::ptr::eq(b, tex_bg)) {
                render_pass.set_bind_group(1, tex_bg, &[]);
                bound_texture = Some(tex_bg);
            }
            render_pass.draw_indexed(indices, 0, 0..1);
        }
    }

    pub fn render<'a>(
        &'a self,
        render_pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        texture_bind_group: Option<&'a wgpu::BindGroup>,
        model_bind_group: Option<&'a wgpu::BindGroup>,
        mesh: &'a ModelMesh,
    ) {
        self.render_opaque_with(
            &self.pipeline,
            render_pass,
            scene_bind_group,
            texture_bind_group,
            model_bind_group,
            mesh,
        );
    }

    pub fn render_depth_only<'a>(
        &'a self,
        render_pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        texture_bind_group: Option<&'a wgpu::BindGroup>,
        model_bind_group: Option<&'a wgpu::BindGroup>,
        mesh: &'a ModelMesh,
    ) {
        self.render_opaque_with(
            &self.depth_only_pipeline,
            render_pass,
            scene_bind_group,
            texture_bind_group,
            model_bind_group,
            mesh,
        );
    }

    pub fn render_opaque_batch(
        &self,
        device: Option<&wgpu::Device>,
        render_pass: &mut wgpu::RenderPass<'_>,
        scene_bind_group: &wgpu::BindGroup,
        models: &[(&wgpu::BindGroup, &ModelMesh)],
    ) {
        self.render_batch_with(
            device,
            &self.pipeline,
            self.target_format,
            &self.opaque_bundle,
            "Opaque Models Bundle",
            render_pass,
            scene_bind_group,
            models,
        );
    }

    pub fn render_depth_only_batch(
        &self,
        device: Option<&wgpu::Device>,
        render_pass: &mut wgpu::RenderPass<'_>,
        scene_bind_group: &wgpu::BindGroup,
        models: &[(&wgpu::BindGroup, &ModelMesh)],
    ) {
        self.render_depth_only_batch_for_format(
            device,
            render_pass,
            scene_bind_group,
            models,
            self.target_format,
        );
    }

    pub fn render_depth_only_batch_for_format(
        &self,
        device: Option<&wgpu::Device>,
        render_pass: &mut wgpu::RenderPass<'_>,
        scene_bind_group: &wgpu::BindGroup,
        models: &[(&wgpu::BindGroup, &ModelMesh)],
        target_format: wgpu::TextureFormat,
    ) {
        let (pipeline, color_format) = match self.depth_only_pipelines_for_format(target_format) {
            Some((pipeline, _)) => (pipeline, target_format),
            None => (&self.depth_only_pipeline, self.target_format),
        };
        self.render_batch_with(
            device,
            pipeline,
            color_format,
            &self.depth_only_bundle,
            "Depth-Only Models Bundle",
            render_pass,
            scene_bind_group,
            models,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn render_batch_with(
        &self,
        device: Option<&wgpu::Device>,
        pipeline: &wgpu::RenderPipeline,
        color_format: wgpu::TextureFormat,
        cache_slot: &Mutex<Option<CachedModelBundle>>,
        label: &str,
        render_pass: &mut wgpu::RenderPass<'_>,
        scene_bind_group: &wgpu::BindGroup,
        models: &[(&wgpu::BindGroup, &ModelMesh)],
    ) {
        if models.is_empty() {
            return;
        }
        if let Some(device) = device {
            let mut guard = cache_slot.lock().unwrap_or_else(|e| e.into_inner());
            let matches = guard.as_ref().is_some_and(|cached| {
                if cached.color_format != color_format
                    || cached.scene_bg != *scene_bind_group
                    || cached.entries.len() != models.len()
                {
                    return false;
                }
                cached
                    .entries
                    .iter()
                    .zip(models.iter())
                    .all(|(entry, &(bg, mesh))| {
                        if entry.model_bg != *bg || entry.mesh_id != mesh.id {
                            return false;
                        }
                        let fallback_tex_bg = mesh
                            .texture_bind_group
                            .as_ref()
                            .unwrap_or(&self.default_texture_bind_group);
                        let mut idx = 0usize;
                        let mut ok = true;
                        coalesced_opaque_submesh_runs(mesh, fallback_tex_bg, |tex_bg, _| {
                            if entry.submesh_bgs.get(idx) != Some(tex_bg) {
                                ok = false;
                            }
                            idx += 1;
                        });
                        ok && idx == entry.submesh_bgs.len()
                    })
            });
            if !matches {
                let mut bundle_encoder =
                    device.create_render_bundle_encoder(&wgpu::RenderBundleEncoderDescriptor {
                        label: Some(label),
                        color_formats: &[Some(color_format)],
                        depth_stencil: self.depth_format.map(|format| {
                            wgpu::RenderBundleDepthStencil {
                                format,
                                depth_read_only: false,
                                stencil_read_only: true,
                            }
                        }),
                        sample_count: 1,
                        multiview: None,
                    });
                bundle_encoder.set_pipeline(pipeline);
                bundle_encoder.set_bind_group(0, scene_bind_group, &[]);
                let mut entries = Vec::with_capacity(models.len());
                let mut bound_mesh_id: Option<u64> = None;
                let mut bound_tex_bg: Option<&wgpu::BindGroup> = None;
                let mut bound_model_bg: Option<&wgpu::BindGroup> = None;
                for &(model_bg, mesh) in models {
                    let fallback_tex_bg = mesh
                        .texture_bind_group
                        .as_ref()
                        .unwrap_or(&self.default_texture_bind_group);
                    let mut submesh_bgs = Vec::new();
                    if mesh.num_indices > 0 {
                        if bound_model_bg != Some(model_bg) {
                            bundle_encoder.set_bind_group(2, model_bg, &[]);
                            bound_model_bg = Some(model_bg);
                        }
                        if bound_mesh_id != Some(mesh.id) {
                            bundle_encoder.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
                            bundle_encoder.set_index_buffer(
                                mesh.index_buffer.slice(..),
                                wgpu::IndexFormat::Uint32,
                            );
                            bound_mesh_id = Some(mesh.id);
                        }
                        coalesced_opaque_submesh_runs(mesh, fallback_tex_bg, |tex_bg, range| {
                            if bound_tex_bg != Some(tex_bg) {
                                bundle_encoder.set_bind_group(1, tex_bg, &[]);
                                bound_tex_bg = Some(tex_bg);
                            }
                            bundle_encoder.draw_indexed(range, 0, 0..1);
                            submesh_bgs.push(tex_bg.clone());
                        });
                    }
                    entries.push(CachedModelEntry {
                        model_bg: model_bg.clone(),
                        mesh_id: mesh.id,
                        submesh_bgs,
                    });
                }
                let bundle =
                    bundle_encoder.finish(&wgpu::RenderBundleDescriptor { label: Some(label) });
                *guard = Some(CachedModelBundle {
                    color_format,
                    scene_bg: scene_bind_group.clone(),
                    entries,
                    bundle,
                });
            }
            if let Some(cached) = guard.as_ref() {
                render_pass.execute_bundles(core::iter::once(&cached.bundle));
            }
            return;
        }
        render_pass.set_pipeline(pipeline);
        render_pass.set_bind_group(0, scene_bind_group, &[]);
        let mut bound_mesh_id: Option<u64> = None;
        let mut bound_tex_bg: Option<&wgpu::BindGroup> = None;
        let mut bound_model_bg: Option<&wgpu::BindGroup> = None;
        for &(model_bg, mesh) in models {
            if mesh.num_indices == 0 {
                continue;
            }
            if bound_model_bg != Some(model_bg) {
                render_pass.set_bind_group(2, model_bg, &[]);
                bound_model_bg = Some(model_bg);
            }
            if bound_mesh_id != Some(mesh.id) {
                render_pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
                render_pass
                    .set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                bound_mesh_id = Some(mesh.id);
            }
            let fallback_tex_bg = mesh
                .texture_bind_group
                .as_ref()
                .unwrap_or(&self.default_texture_bind_group);
            coalesced_opaque_submesh_runs(mesh, fallback_tex_bg, |tex_bg, range| {
                if bound_tex_bg != Some(tex_bg) {
                    render_pass.set_bind_group(1, tex_bg, &[]);
                    bound_tex_bg = Some(tex_bg);
                }
                render_pass.draw_indexed(range, 0, 0..1);
            });
        }
    }

    fn render_opaque_with<'a>(
        &'a self,
        pipeline: &'a wgpu::RenderPipeline,
        render_pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        texture_bind_group: Option<&'a wgpu::BindGroup>,
        model_bind_group: Option<&'a wgpu::BindGroup>,
        mesh: &'a ModelMesh,
    ) {
        if mesh.num_indices == 0 {
            return;
        }

        render_pass.set_pipeline(pipeline);
        render_pass.set_bind_group(0, scene_bind_group, &[]);
        let model_bg = model_bind_group.unwrap_or(&self.default_model_bind_group);
        render_pass.set_bind_group(2, model_bg, &[]);

        let fallback_tex_bg = texture_bind_group
            .or(mesh.texture_bind_group.as_ref())
            .unwrap_or(&self.default_texture_bind_group);

        if mesh.submeshes.is_empty() {
            render_pass.set_bind_group(1, fallback_tex_bg, &[]);
            mesh.draw(render_pass);
        } else {
            render_pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
            render_pass.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            coalesced_opaque_submesh_runs(mesh, fallback_tex_bg, |tex_bg, range| {
                render_pass.set_bind_group(1, tex_bg, &[]);
                render_pass.draw_indexed(range, 0, 0..1);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::billboard::AtlasFrame;
    use mandrake_common::FourCC;
    use mandrake_tag::model::{GeometryMaterial, GeometrySurface, GeometryVertex, SurfaceVertex};

    #[test]
    fn test_model_vertex_layout_stride_and_offsets() {
        assert_eq!(core::mem::size_of::<ModelVertex>(), 36);
        let desc = ModelVertex::desc();
        assert_eq!(desc.array_stride, 36);
        assert_eq!(desc.attributes.len(), 4);
        assert_eq!(desc.attributes[0].offset, 0);
        assert_eq!(desc.attributes[1].offset, 12);
        assert_eq!(desc.attributes[2].offset, 24);
        assert_eq!(desc.attributes[3].offset, 32);
        assert_eq!(ModelVertex::new([0.0; 3], [0.0; 3], [0.0; 2]).alpha, 1.0);
    }

    #[test]
    fn test_build_geometry_buffers_translucent_surfaces() {
        let sv = |u, v, i| SurfaceVertex {
            u,
            v,
            vertex_index: i,
            flags: 0,
        };
        let surface = |transparency| GeometrySurface {
            flags: 0,
            normal: (0, 0, 512),
            distance: 0,
            transparency,
            material_index: 0,
            vertices: [sv(0, 0, 0), sv(65535, 0, 1), sv(0, 65535, 2)],
            draw_after_list: -1,
        };
        let geom = GeometryTag {
            flags: 0,
            texture_tag: FourCC::new(*b"wite"),
            origin: (0, 0, 0),
            material_count: 1,
            vertex_count: 3,
            surface_count: 3,
            materials: vec![GeometryMaterial {
                name: "blade".into(),
                texture_index: 0,
                flags: 0,
            }],
            vertices: vec![
                GeometryVertex { x: 0, y: 0, z: 0 },
                GeometryVertex { x: 512, y: 0, z: 0 },
                GeometryVertex { x: 0, y: 512, z: 0 },
            ],
            surfaces: vec![surface(0x6665), surface(0), surface(0x6665)],
            draw_after_lists: Vec::new(),
            bounds: [[0; 3]; 2],
        };
        let (verts, _indices, submeshes) =
            ModelMesh::build_geometry_buffers_with_frames(&geom, None);
        assert_eq!(submeshes.len(), 2);
        assert!(!submeshes[0].translucent);
        assert_eq!(submeshes[0].index_count, 3);
        assert!(submeshes[1].translucent);
        assert_eq!(submeshes[1].index_count, 6);
        assert_eq!(verts[0].alpha, 1.0);
        for v in &verts[3..] {
            assert!((v.alpha - 153.0 / 255.0).abs() < 1e-6);
        }

        let (verts, indices, submeshes) =
            ModelMesh::build_geometry_buffers_with_frames(&geom, None);
        let tris = TranslucentTriangle::collect(&verts, &indices, &submeshes);
        assert_eq!(tris.len(), 2);
        assert!(tris.iter().all(|t| t.submesh == 1));
        assert_eq!(tris[0].indices, [3, 4, 5]);
        assert_eq!(tris[1].indices, [6, 7, 8]);
        assert_eq!(
            tris[0].positions,
            [verts[3].position, verts[4].position, verts[5].position]
        );
    }

    fn tri_at(submesh: u32, base: u32, d: f32) -> TranslucentTriangle {
        TranslucentTriangle {
            submesh,
            indices: [base, base + 1, base + 2],
            positions: [[0.0, 0.0, -d], [1.0, 0.0, -d], [0.0, 1.0, -d]],
        }
    }

    const IDENTITY: [[f32; 4]; 4] = Mat4::IDENTITY.cols;

    #[test]
    fn test_sort_translucent_triangles_interleaves_instances() {
        let a = [tri_at(0, 0, 10.0), tri_at(0, 3, 2.0)];
        let b = [tri_at(1, 0, 5.0)];
        let list =
            sort_translucent_triangles([(IDENTITY, &a[..]), (IDENTITY, &b[..])], &Mat4::IDENTITY);
        assert_eq!(list.indices, [0, 1, 2, 0, 1, 2, 3, 4, 5]);
        assert_eq!(list.keys, [10.0, 5.0, 2.0]);
        assert_eq!(
            list.runs,
            [
                TranslucentRun {
                    instance: 0,
                    submesh: 0,
                    indices: 0..3
                },
                TranslucentRun {
                    instance: 1,
                    submesh: 1,
                    indices: 3..6
                },
                TranslucentRun {
                    instance: 0,
                    submesh: 0,
                    indices: 6..9
                },
            ]
        );
    }

    #[test]
    fn test_sort_translucent_triangles_on_screen_gives_each_triangle_its_rectangle() {
        let near = [tri_at(0, 0, 2.0)];
        let behind = [tri_at(0, 0, -2.0)];
        let mut shifted = IDENTITY;
        shifted[3] = [1.0, 0.0, -2.0, 1.0];
        let vp = Mat4::perspective_rh_zo(1.0, 1.0, 0.1, 100.0);
        let list = sort_translucent_triangles_on_screen(
            [
                (IDENTITY, &near[..]),
                (shifted, &near[..]),
                (IDENTITY, &behind[..]),
            ],
            &Mat4::IDENTITY,
            &vp,
        );
        assert_eq!(list.keys, [4.0, 2.0, -2.0]);
        assert_eq!(list.view_proj, Some(vp));
        let ndc = |p: [f32; 3]| {
            let r = crate::billboard::ndc_rect(&vp, [p]).unwrap();
            [r[0], r[1]]
        };
        let rect = |pts: [[f32; 3]; 3]| {
            let p = pts.map(ndc);
            Some([
                p.iter().map(|q| q[0]).fold(f32::INFINITY, f32::min),
                p.iter().map(|q| q[1]).fold(f32::INFINITY, f32::min),
                p.iter().map(|q| q[0]).fold(f32::NEG_INFINITY, f32::max),
                p.iter().map(|q| q[1]).fold(f32::NEG_INFINITY, f32::max),
            ])
        };
        let moved = near[0].positions.map(|[x, y, z]| [x + 1.0, y, z - 2.0]);
        assert_eq!(list.bounds.len(), 3);
        assert_eq!(list.bounds[2], None);
        for (got, want) in list
            .bounds
            .iter()
            .zip([rect(moved), rect(near[0].positions)])
        {
            let (got, want) = (got.unwrap(), want.unwrap());
            assert!(
                got.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-5),
                "{got:?} {want:?}"
            );
        }
        assert!(
            sort_translucent_triangles([(IDENTITY, &near[..])], &Mat4::IDENTITY)
                .bounds
                .is_empty()
        );
    }

    #[test]
    fn test_sort_translucent_triangles_farthest_vertex_and_transforms() {
        let slanted = TranslucentTriangle {
            submesh: 0,
            indices: [0, 1, 2],
            positions: [[0.0, 0.0, -1.0], [1.0, 0.0, -1.0], [0.0, 1.0, -9.0]],
        };
        let flat = [tri_at(0, 3, 6.0)];
        let list = sort_translucent_triangles(
            [(IDENTITY, &[slanted][..]), (IDENTITY, &flat[..])],
            &Mat4::IDENTITY,
        );
        assert_eq!(list.runs[0].instance, 0);
        assert_eq!(list.runs[1].instance, 1);

        let tri = [tri_at(0, 0, 1.0)];
        let mut far = IDENTITY;
        far[3] = [0.0, 0.0, -20.0, 1.0];
        let list =
            sort_translucent_triangles([(IDENTITY, &tri[..]), (far, &tri[..])], &Mat4::IDENTITY);
        assert_eq!(list.runs.len(), 2);
        assert_eq!(list.runs[0].instance, 1);

        let view = Mat4::look_at_rh([0.0, 0.0, -50.0], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        let list = sort_translucent_triangles([(IDENTITY, &tri[..]), (far, &tri[..])], &view);
        assert_eq!(list.runs[0].instance, 0);

        let list = sort_translucent_triangles(
            [
                (IDENTITY, &[][..]),
                (IDENTITY, &tri[..]),
                (IDENTITY, &tri[..]),
            ],
            &Mat4::IDENTITY,
        );
        let order: Vec<usize> = list.runs.iter().map(|r| r.instance).collect();
        assert_eq!(order, [1, 2]);
    }

    #[test]
    fn test_model_uniforms_size_and_alignment() {
        assert_eq!(core::mem::size_of::<ModelUniforms>(), 112);
        let def = ModelUniforms::default();
        let bytes = bytemuck::bytes_of(&def);
        assert_eq!(bytes.len(), 112);
    }

    #[test]
    fn test_model_wgsl_syntax_validation() {
        let src = ModelRenderer::MODEL_SHADER_SRC;
        let module = naga::front::wgsl::parse_str(src);
        assert!(
            module.is_ok(),
            "Model WGSL syntax validation failed: {:?}",
            module.err()
        );
    }

    #[test]
    fn test_model_uniforms_constructors() {
        let u = ModelUniforms::from_translation_and_scale([10.0, 5.0, -20.0], [2.0, 3.0, 4.0]);
        assert_eq!(u.model_matrix[0][0], 2.0);
        assert_eq!(u.model_matrix[1][1], 3.0);
        assert_eq!(u.model_matrix[2][2], 4.0);
        assert_eq!(u.model_matrix[3][0], 10.0);
        assert_eq!(u.model_matrix[3][1], 5.0);
        assert_eq!(u.model_matrix[3][2], -20.0);
        assert_eq!(u.model_matrix[3][3], 1.0);
        assert_eq!(u.tint, [1.0, 1.0, 1.0, 1.0]);
    }

    #[test]
    fn model_slot0_tint_is_identity() {
        let u = ModelUniforms::default();
        assert_eq!(u.shade_kpqr, [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(u.shade_xyz, [0.0; 4]);
        let slot0 = crate::media::ShadingSlot::default();
        assert_eq!(
            crate::media::build_tinting_shader(slot0, 0, [0; 3], slot0),
            MODEL_SLOT0_TINT
        );
        let shade = |c: [f32; 3], a: f32| -> [f32; 3] {
            let (k, x) = (u.shade_kpqr, u.shade_xyz);
            let l = 0.4 * c[0] + 0.6 * c[1] + 0.2 * c[2];
            [0, 1, 2].map(|i| c[i] * k[0] + a * k[i + 1] + l * x[i])
        };
        assert_eq!(shade([0.25, 0.5, 0.75], 0.6), [0.25, 0.5, 0.75]);
    }

    #[test]
    fn test_build_geometry_buffers_uv_remapping_and_submeshes() {
        let geom = GeometryTag {
            flags: 0,
            texture_tag: FourCC::new(*b"wite"),
            origin: (0, 0, 0),
            material_count: 2,
            vertex_count: 3,
            surface_count: 2,
            materials: vec![
                GeometryMaterial {
                    name: "walls".into(),
                    texture_index: 0,
                    flags: 0,
                },
                GeometryMaterial {
                    name: "sails".into(),
                    texture_index: 1,
                    flags: 1,
                },
            ],
            vertices: vec![
                GeometryVertex { x: 0, y: 0, z: 0 },
                GeometryVertex { x: 512, y: 0, z: 0 },
                GeometryVertex { x: 0, y: 512, z: 0 },
            ],
            surfaces: vec![
                GeometrySurface {
                    flags: 0,
                    normal: (0, 0, 512),
                    distance: 0,
                    transparency: 0,
                    material_index: 1,
                    vertices: [
                        SurfaceVertex {
                            u: 0,
                            v: 0,
                            vertex_index: 0,
                            flags: 0,
                        },
                        SurfaceVertex {
                            u: 65535,
                            v: 0,
                            vertex_index: 1,
                            flags: 0,
                        },
                        SurfaceVertex {
                            u: 0,
                            v: 65535,
                            vertex_index: 2,
                            flags: 0,
                        },
                    ],
                    draw_after_list: -1,
                },
                GeometrySurface {
                    flags: 0,
                    normal: (0, 0, 512),
                    distance: 0,
                    transparency: 0,
                    material_index: 0,
                    vertices: [
                        SurfaceVertex {
                            u: 0,
                            v: 0,
                            vertex_index: 0,
                            flags: 0,
                        },
                        SurfaceVertex {
                            u: 65535,
                            v: 65535,
                            vertex_index: 1,
                            flags: 0,
                        },
                        SurfaceVertex {
                            u: 0,
                            v: 65535,
                            vertex_index: 2,
                            flags: 0,
                        },
                    ],
                    draw_after_list: -1,
                },
            ],
            draw_after_lists: Vec::new(),
            bounds: [[0; 3]; 2],
        };

        let frames = [
            AtlasFrame {
                index: 0,
                uv_min: [0.0, 0.0],
                uv_max: [0.5, 0.5],
                width: 64,
                height: 64,
                offset_x: 0,
                offset_y: 0,
                layer: 0,
                shard: 0,
            },
            AtlasFrame {
                index: 1,
                uv_min: [0.5, 0.5],
                uv_max: [1.0, 1.0],
                width: 64,
                height: 64,
                offset_x: 0,
                offset_y: 0,
                layer: 0,
                shard: 0,
            },
        ];

        let (verts, indices, submeshes) =
            ModelMesh::build_geometry_buffers_with_frames(&geom, Some((128, 128, &frames)));

        assert_eq!(verts.len(), 6);
        assert_eq!(indices.len(), 6);
        assert_eq!(submeshes.len(), 2);

        assert_eq!(submeshes[0].bitmap_index, Some(0));
        assert!(!submeshes[0].two_sided);
        assert_eq!(submeshes[0].index_offset, 0);
        assert_eq!(submeshes[0].index_count, 3);
        assert!((verts[1].uv[0] - 0.5).abs() < 1e-4);
        assert!((verts[1].uv[1] - 0.5).abs() < 1e-4);

        assert_eq!(submeshes[1].bitmap_index, Some(1));
        assert!(submeshes[1].two_sided);
        assert_eq!(submeshes[1].index_offset, 3);
        assert_eq!(submeshes[1].index_count, 3);
        assert!((verts[3].uv[0] - 0.5).abs() < 1e-4);
        assert!((verts[4].uv[0] - 1.0).abs() < 1e-4);

        assert_eq!(verts[1].position, [0.0, 0.0, 1.0]);
        assert_eq!(verts[0].normal, [0.0, 1.0, 0.0]);
    }

    #[test]
    fn coalesced_opaque_submesh_runs_skips_untextured_collision_submeshes() {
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
        let renderer = ModelRenderer::new(
            &device,
            &queue,
            &RenderPipelineConfig {
                width: 32,
                height: 32,
                target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
                depth_format: Some(wgpu::TextureFormat::Depth32Float),
            },
        );
        let verts = vec![
            ModelVertex::new([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0]),
            ModelVertex::new([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 0.0]),
            ModelVertex::new([0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [0.0, 1.0]),
        ];
        let indices = vec![0, 1, 2, 0, 1, 2];
        let mesh = ModelMesh::from_submeshes(
            &device,
            "Test Untextured Skip",
            &verts,
            &indices,
            vec![
                ModelSubMesh {
                    index_offset: 0,
                    index_count: 3,
                    bitmap_index: None,
                    texture_bind_group: None,
                    two_sided: false,
                    translucent: false,
                    category2: false,
                    material: None,
                },
                ModelSubMesh {
                    index_offset: 3,
                    index_count: 3,
                    bitmap_index: Some(0),
                    texture_bind_group: None,
                    two_sided: false,
                    translucent: false,
                    category2: false,
                    material: Some(0),
                },
            ],
        );
        let mut ranges = Vec::new();
        coalesced_opaque_submesh_runs(&mesh, &renderer.default_texture_bind_group, |_, r| {
            ranges.push(r);
        });
        assert_eq!(ranges, vec![3..6]);
    }

    fn synthetic_collection_256(bitmaps: &[(i16, i16, &[u8])]) -> Vec<u8> {
        let mut buf = vec![0u8; 0x140];
        let bcount = bitmaps.len() as i32;
        let refs_size = (bitmaps.len() * 0x80) as i32;
        buf[0x60..0x64].copy_from_slice(&bcount.to_be_bytes());
        buf[0x64..0x68].copy_from_slice(&0i32.to_be_bytes());
        buf[0x68..0x6c].copy_from_slice(&refs_size.to_be_bytes());

        let mut data_block = Vec::new();
        let base_data_off = bitmaps.len() * 0x80;
        for &(w, h, pixels) in bitmaps {
            let boff = (base_data_off + data_block.len()) as i32;
            let bsize = (0x34 + pixels.len()) as i32;
            let orig_dims = ((w as u32) << 16) | (h as u32);

            let mut bref = vec![0u8; 0x80];
            bref[0x40..0x44].copy_from_slice(&boff.to_be_bytes());
            bref[0x44..0x48].copy_from_slice(&bsize.to_be_bytes());
            bref[0x4c..0x50].copy_from_slice(&orig_dims.to_be_bytes());
            buf.extend_from_slice(&bref);

            let mut bm = vec![0u8; 0x34];
            bm[0x00..0x02].copy_from_slice(&w.to_be_bytes());
            bm[0x02..0x04].copy_from_slice(&h.to_be_bytes());
            bm[0x06..0x08].copy_from_slice(&0x0020u16.to_be_bytes());
            data_block.extend_from_slice(&bm);
            data_block.extend_from_slice(pixels);
        }
        buf.extend_from_slice(&data_block);
        buf
    }

    fn synthetic_d256(orig_crc: u32, orig_dims: u32, w: i16, h: i16, rgb: &[u8]) -> Vec<u8> {
        let mut buf = vec![0u8; 0x40];
        buf[0x08..0x0c].copy_from_slice(&1i32.to_be_bytes());
        buf[0x0c..0x10].copy_from_slice(&0i32.to_be_bytes());
        buf[0x10..0x14].copy_from_slice(&0x80i32.to_be_bytes());

        let bmp_off = 0x80u32;
        let bmp_size = (0x34 + rgb.len()) as u32;
        let mut bref = vec![0u8; 0x80];
        bref[0x40..0x44].copy_from_slice(&bmp_off.to_be_bytes());
        bref[0x44..0x48].copy_from_slice(&bmp_size.to_be_bytes());
        bref[0x54..0x58].copy_from_slice(&orig_crc.to_be_bytes());
        bref[0x64..0x68].copy_from_slice(&orig_dims.to_be_bytes());
        buf.extend_from_slice(&bref);

        let mut bm = vec![0u8; 0x34];
        bm[0x00..0x02].copy_from_slice(&w.to_be_bytes());
        bm[0x02..0x04].copy_from_slice(&h.to_be_bytes());
        bm[0x06..0x08].copy_from_slice(&0x4020u16.to_be_bytes());
        bm[0x10..0x12].copy_from_slice(&3u16.to_be_bytes());
        buf.extend_from_slice(&bm);
        buf.extend_from_slice(rgb);
        buf
    }

    #[test]
    fn decode_model_bitmap_prefers_d256_and_falls_back_to_collection() {
        let coll_bytes = synthetic_collection_256(&[(1, 1, &[1]), (1, 1, &[2])]);
        let coll = CollectionTag::from_bytes(&coll_bytes).unwrap();
        let ids = mandrake_tag::detail_collection::collection_bitmap_identities(&coll_bytes);
        let (orig_crc, orig_dims) = ids[0];

        let hd_rgb = [10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120];
        let d256_bytes = synthetic_d256(orig_crc, orig_dims, 2, 2, &hd_rgb);
        let detail = mandrake_tag::DetailCollection::from_bytes(&d256_bytes).unwrap();
        let bound = BoundDetailCollection::bind_many(&[detail], &coll, &coll_bytes).unwrap();

        let base = decode_model_bitmap(&coll, None, 0).unwrap();
        assert_eq!(base.dimensions(), (1, 1));

        let hd = decode_model_bitmap(&coll, Some(&bound), 0).unwrap();
        assert_eq!(hd.dimensions(), (2, 2));
        assert_eq!(hd.get_pixel(0, 0).0, [10, 20, 30, 255]);
        assert_eq!(hd.get_pixel(1, 1).0, [100, 110, 120, 255]);

        let fallback = decode_model_bitmap(&coll, Some(&bound), 1).unwrap();
        assert_eq!(fallback.dimensions(), (1, 1));
    }
}
