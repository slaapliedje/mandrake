use crate::camera::Mat4;
use crate::model_surfaces::EngineGeometry;
use bytemuck::{Pod, Zeroable};
use mandrake_tag::model::{GEOMETRY_SURFACE_CATEGORY_2, GeometrySurface};
use mandrake_tag::{CollectionTag, GeometryTag, ModelPermutation};

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct ModelVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub alpha: f32,
}

impl ModelVertex {
    pub const fn new(position: [f32; 3], normal: [f32; 3], uv: [f32; 2]) -> Self {
        Self {
            position,
            normal,
            uv,
            alpha: 1.0,
        }
    }

    pub const fn with_alpha(mut self, alpha: f32) -> Self {
        self.alpha = alpha;
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TranslucentRun {
    pub instance: usize,
    pub submesh: usize,
    pub indices: core::ops::Range<u32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TranslucentDrawList {
    pub indices: Vec<u32>,
    pub runs: Vec<TranslucentRun>,
    pub keys: Vec<f32>,
    pub bounds: Vec<Option<[f32; 4]>>,
    pub view_proj: Option<Mat4>,
}

/// How a model's triangles are grouped into runs of one look.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModelSubmeshes {
    /// By texture bitmap (the usual case).
    #[default]
    ByBitmap,
    /// By material, for models whose materials animate.
    ByMaterial,
}

/// A run of a model's triangles that share a bitmap (or material), sidedness, translucency and
/// category: `index_offset..index_offset + index_count` of the index list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelGroup {
    pub index_offset: u32,
    pub index_count: u32,
    pub bitmap_index: Option<usize>,
    pub two_sided: bool,
    pub translucent: bool,
    pub category2: bool,
    pub material: Option<usize>,
}

/// A bitmap's texture-coordinate rectangle (`uv_min`, `uv_max`) in an atlas.
pub type UvRect = ([f32; 2], [f32; 2]);

/// A model's triangles from its `geom` tag, for any renderer: one vertex per surface corner, three
/// indices per surface, the surfaces ordered by category 2, translucency and material, grouped
/// as `grouping` says. `atlas` maps a bitmap to its rectangle when the bitmaps share a texture
/// (`None`: each bitmap is its own texture, coordinates 0..1).
pub fn build_model_geometry(
    geom: &GeometryTag,
    collection: Option<&CollectionTag>,
    permutation: Option<&ModelPermutation>,
    atlas: Option<&dyn Fn(usize) -> Option<UvRect>>,
    grouping: ModelSubmeshes,
) -> (Vec<ModelVertex>, Vec<u32>, Vec<ModelGroup>, EngineGeometry) {
    let mut slots = vec![(0u32, 0u32); geom.surfaces.len()];
    let mut vertices = Vec::with_capacity(geom.surfaces.len() * 3);
    let mut indices = Vec::with_capacity(geom.surfaces.len() * 3);
    let mut groups: Vec<ModelGroup> = Vec::new();

    let is_category2 = |s: &GeometrySurface| s.flags & GEOMETRY_SURFACE_CATEGORY_2 != 0;
    let mut surface_order: Vec<usize> = (0..geom.surfaces.len()).collect();
    surface_order.sort_by_key(|&i| {
        let s = &geom.surfaces[i];
        (is_category2(s), s.is_translucent(), s.material_index)
    });

    for surf_idx in surface_order {
        let surface = &geom.surfaces[surf_idx];
        let n_raw = [
            surface.normal.1 as f32,
            surface.normal.2 as f32,
            surface.normal.0 as f32,
        ];
        let len = (n_raw[0] * n_raw[0] + n_raw[1] * n_raw[1] + n_raw[2] * n_raw[2]).sqrt();
        let normal = if len > 1e-4 {
            [n_raw[0] / len, n_raw[1] / len, n_raw[2] / len]
        } else {
            [0.0, 1.0, 0.0]
        };

        let mat = if surface.material_index >= 0 {
            geom.materials.get(surface.material_index as usize)
        } else {
            None
        };

        let bitmap_index = mat.and_then(|m| {
            if let Some(coll) = collection {
                return geom.material_bitmap_index(
                    surface.material_index as usize,
                    coll,
                    permutation,
                );
            }
            if m.texture_index >= 0 {
                Some(m.texture_index as usize)
            } else {
                None
            }
        });

        let two_sided = mat.map(|m| m.flags != 0).unwrap_or(false)
            || surface.vertices.iter().any(|sv| sv.flags != 0);

        let category2 = is_category2(surface);
        let translucent = surface.is_translucent() && !category2;
        let alpha = surface.opacity();

        let base_vertex = vertices.len() as u32;
        let index_offset = indices.len() as u32;
        let rect = atlas.zip(bitmap_index).and_then(|(f, b)| f(b));

        for sv in &surface.vertices {
            let v = geom
                .vertices
                .get(sv.vertex_index as usize)
                .copied()
                .unwrap_or_default();

            let (vx, vy, vz) = v.to_renderer_space(geom.origin);

            let u_raw = sv.u_f32().clamp(0.0, 1.0);
            let v_raw = sv.v_f32().clamp(0.0, 1.0);

            let uv = match rect {
                Some((min, max)) => [
                    min[0] + u_raw * (max[0] - min[0]),
                    min[1] + v_raw * (max[1] - min[1]),
                ],
                None => [u_raw, v_raw],
            };

            vertices.push(ModelVertex::new([vx, vy, vz], normal, uv).with_alpha(alpha));
        }

        indices.extend_from_slice(&[base_vertex, base_vertex + 1, base_vertex + 2]);

        let material = usize::try_from(surface.material_index).ok();
        let same_group = |last: &ModelGroup| match grouping {
            ModelSubmeshes::ByBitmap => last.bitmap_index == bitmap_index,
            ModelSubmeshes::ByMaterial => last.material == material,
        };
        if let Some(last) = groups.last_mut()
            && same_group(last)
            && last.two_sided == two_sided
            && last.translucent == translucent
            && last.category2 == category2
        {
            last.index_count += 3;
        } else {
            groups.push(ModelGroup {
                index_offset,
                index_count: 3,
                bitmap_index,
                two_sided,
                translucent,
                category2,
                material,
            });
        }
        slots[surf_idx] = (base_vertex, groups.len() as u32 - 1);
    }

    let mut engine = EngineGeometry::new(geom, &slots);
    if let Some(collection) = collection {
        engine.resolve_materials(geom, collection, permutation);
    }
    (vertices, indices, groups, engine)
}
