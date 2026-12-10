//! 3D models' tags and placement, shared by the renderers: a model marker's `mode` tag, its
//! `geom` geometry and texture collection (`ModelTagSource`, `ModelBuild`), and where the marker
//! puts it (`model_marker_position`, `marker_model_matrix`). The client's GPU meshes and the V4's
//! software ones are both built from these.

use mandrake_common::FourCC;
use mandrake_tag::collection::CollectionTag;
use mandrake_tag::{GeometryTag, MarkerEntry, MeshTag, ModelAnimationTag, ModelTag, TagArchive};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModelMeshKey {
    pub geometry: FourCC,
    pub permutation: usize,
}

#[derive(Clone, Copy)]
pub struct ModelTagSource<'a> {
    pub small: &'a TagArchive,
    /// Archives searched after `small` (the client's international small install and model
    /// archives).
    pub extra: &'a [TagArchive],
    pub large: Option<&'a TagArchive>,
}

pub struct ModelBuild {
    pub key: ModelMeshKey,
    pub model: Option<ModelTag>,
    pub marker_permutation: usize,
    pub geom: GeometryTag,
    pub tex_tag: FourCC,
}

impl ModelBuild {
    /// The model's permutation for its marker (its colour table and bitmaps).
    pub fn permutation(&self) -> Option<&mandrake_tag::ModelPermutation> {
        self.model.as_ref()?.permutation(self.marker_permutation)
    }
}

impl ModelTagSource<'_> {
    pub fn find(&self, group: &[u8; 4], id: FourCC) -> Option<Vec<u8>> {
        std::iter::once(self.small)
            .chain(self.extra)
            .chain(self.large)
            .find_map(|a| {
                a.find_tag_by_id(FourCC::new(*group), id)
                    .and_then(|e| a.get_tag_data(e).ok())
            })
    }

    pub fn collection(&self, tex_tag: FourCC) -> Option<CollectionTag> {
        self.large
            .and_then(|la| {
                la.find_tag_by_id(FourCC::new(*b".256"), tex_tag)
                    .and_then(|e| la.get_tag_data(e).ok())
            })
            .or_else(|| {
                self.small
                    .find_tag_by_id(FourCC::new(*b".256"), tex_tag)
                    .and_then(|e| self.small.get_tag_data(e).ok())
            })
            .and_then(|d| CollectionTag::from_bytes(&d).ok())
    }

    pub fn model_key(
        &self,
        model_id: FourCC,
        marker_permutation: usize,
    ) -> (Option<ModelTag>, ModelMeshKey) {
        let model = self
            .find(b"mode", model_id)
            .and_then(|d| ModelTag::from_bytes(&d).ok());
        let key = ModelMeshKey {
            geometry: model.as_ref().map_or(model_id, |m| m.geometry_tag),
            permutation: model
                .as_ref()
                .map_or(0, |m| m.permutation_index(marker_permutation)),
        };
        (model, key)
    }

    pub fn build(
        &self,
        model: Option<ModelTag>,
        key: ModelMeshKey,
        marker_permutation: usize,
    ) -> Option<ModelBuild> {
        let geom = GeometryTag::from_bytes(&self.find(b"geom", key.geometry)?).ok()?;
        let tex_tag = match self.large {
            Some(large)
                if self
                    .small
                    .find_tag_by_id(FourCC::new(*b"core"), geom.texture_tag)
                    .is_none() =>
            {
                geom.resolve_texture_tag(large)
            }
            _ => geom.resolve_texture_tag(self.small),
        };
        Some(ModelBuild {
            key,
            model,
            marker_permutation,
            geom,
            tex_tag,
        })
    }
}

pub fn model_marker_position(mesh_tag: &MeshTag, marker: &MarkerEntry) -> (f32, f32, f32) {
    let (wx, _, wz) = mesh_tag.marker_world_position(marker, 1.0);
    (wx, marker.z as f32 / MarkerEntry::WORLD_ONE, wz)
}

pub fn marker_model_matrix(marker: &MarkerEntry, position: [f32; 3]) -> [[f32; 4]; 4] {
    let m = mandrake_tag::model_hit::model_world_matrix(marker.yaw as u16, marker.pitch as u16);
    mandrake_view::rotation::port_model_matrix(&m, position)
}

pub fn marker_placement(marker: &MarkerEntry) -> ([i32; 3], u16, u16) {
    (
        [marker.x, marker.y, marker.z],
        marker.yaw as u16,
        marker.pitch as u16,
    )
}

/// An animated model marker as it is placed: the frames' models are not turned by the marker.
pub fn animation_marker(marker: &MarkerEntry) -> MarkerEntry {
    MarkerEntry {
        yaw: 0,
        ..marker.clone()
    }
}

/// The model permutation of frame `frame` of an `anim` tag (its raw bytes).
pub fn frame_permutation(anim: &[u8], frame: usize) -> usize {
    let o = 0x12 + ModelAnimationTag::FRAME_SIZE * frame;
    anim.get(o..o + 2)
        .map_or(0, |b| i16::from_be_bytes([b[0], b[1]]).max(0) as usize)
}
