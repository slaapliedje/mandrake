//! The map's 3D models for m2soft: each model marker's `mode`, `geom` and texture collection
//! through the client's shared lookup (`mandrake_sprites::models`), the triangles the client's
//! meshes are built from (`build_model_geometry`), and the marker's placement.
//!
//! Animated model markers (windmills, gates, the sim's moving models) load every frame's model;
//! `Animated::follow` shows the frame the sim's animation is on, as the client's
//! `follow_sim_model_animations`.

use std::collections::BTreeMap;
use std::path::Path;

use m2soft::models::{MeshInput, ModelScene};
use mandrake_common::FourCC;
use mandrake_sprites::models::{
    ModelMeshKey, ModelTagSource, animation_marker, frame_permutation, marker_model_matrix,
    model_marker_position,
};
use mandrake_tag::collection::CollectionTag;
use mandrake_tag::{MeshTag, ModelAnimationPlayback, ModelAnimationTag, TagArchive};
use mandrake_view::model::{ModelGroup, ModelSubmeshes, ModelVertex, build_model_geometry};
use mandrake_view::model_surfaces::EngineGeometry;

struct Built {
    vertices: Vec<ModelVertex>,
    indices: Vec<u32>,
    groups: Vec<ModelGroup>,
    group_images: Vec<Option<u32>>,
    engine: EngineGeometry,
}

/// An animated model marker: its instance in the scene, its marker (index into the mesh's
/// markers, as the sim's animations name it) and each frame's mesh.
pub struct Animated {
    instance: usize,
    marker: usize,
    frames: Vec<Option<u32>>,
}

impl Animated {
    /// Show each animation's current frame, or hide it when the sim has deleted it or it shows
    /// no model. While the game is stopped the last frame stays (the client plays them on).
    pub fn follow(all: &[Animated], scene: &mut ModelScene, sim: &mandrake_sim::Simulation) {
        if sim.engine_stop.is_some() {
            return;
        }
        let anims = &sim.engine.model_animations.animations;
        for a in all {
            let mesh = anims
                .iter()
                .find(|d| d.marker == a.marker)
                .filter(|d| d.model != -1)
                .and_then(|d| a.frames.get(d.playback.frame).copied().flatten());
            scene.set_mesh(a.instance, mesh);
        }
    }
}

/// The meshes built so far, their bitmaps, and which mesh each model key became.
#[derive(Default)]
struct Loader {
    collections: BTreeMap<FourCC, Option<CollectionTag>>,
    image_of: BTreeMap<(FourCC, usize), u32>,
    images: Vec<(u32, u32, Vec<u8>)>,
    mesh_of: BTreeMap<ModelMeshKey, Option<u32>>,
    built: Vec<Built>,
}

impl Loader {
    /// The mesh of `mode` tag `tag` with model permutation `permutation`, built the first time.
    fn mesh(
        &mut self,
        source: &ModelTagSource<'_>,
        tag: FourCC,
        permutation: usize,
    ) -> Option<u32> {
        let (model, key) = source.model_key(tag, permutation);
        if let Some(&index) = self.mesh_of.get(&key) {
            return index;
        }
        let index = self.build(source, model, key, permutation);
        self.mesh_of.insert(key, index);
        index
    }

    fn build(
        &mut self,
        source: &ModelTagSource<'_>,
        model: Option<mandrake_tag::ModelTag>,
        key: ModelMeshKey,
        permutation: usize,
    ) -> Option<u32> {
        let b = source.build(model, key, permutation)?;
        let coll = self
            .collections
            .entry(b.tex_tag)
            .or_insert_with(|| source.collection(b.tex_tag));
        let (vertices, indices, groups, engine) = build_model_geometry(
            &b.geom,
            coll.as_ref(),
            coll.as_ref().and(b.permutation()),
            None,
            ModelSubmeshes::ByBitmap,
        );
        let group_images = groups
            .iter()
            .map(|g| {
                let (c, n) = (coll.as_ref()?, g.bitmap_index?);
                if let Some(&i) = self.image_of.get(&(b.tex_tag, n)) {
                    return Some(i);
                }
                let f = c.frame(n)?;
                let i = self.images.len() as u32;
                self.images.push((
                    u32::from(f.width),
                    u32::from(f.height),
                    f.to_rgba(c.palette()),
                ));
                self.image_of.insert((b.tex_tag, n), i);
                Some(i)
            })
            .collect();
        self.built.push(Built {
            vertices,
            indices,
            groups,
            group_images,
            engine,
        });
        Some(self.built.len() as u32 - 1)
    }
}

/// Searched after the map's own archive, as the client's `open_model_archives`.
const MODEL_ARCHIVE_NAMES: [&str; 2] = ["international small install", "medium install"];

/// The scene, its animated models, and a line describing it.
pub fn load(
    data: &Path,
    small: &TagArchive,
    large: Option<&TagArchive>,
    mesh: &MeshTag,
    (width, height): (u32, u32),
    cache: Option<&Path>,
) -> (ModelScene, Vec<Animated>, String) {
    let vfs = mandrake_common::NativeVfs::default_cwd();
    let extra: Vec<TagArchive> = MODEL_ARCHIVE_NAMES
        .iter()
        .map(|n| data.join("tags").join(n))
        .filter_map(|p| TagArchive::open(&vfs, &p.to_string_lossy()).ok())
        .collect();
    crate::trace("models: archives open");
    let source = ModelTagSource {
        small,
        extra: &extra,
        large,
    };
    let mut loader = Loader::default();
    let mut instances = Vec::new();
    let mut missing = 0;
    for marker in mesh.model_markers() {
        let Some(tag) = mesh.palette_tag_for_marker(marker) else {
            continue;
        };
        let Some(index) = loader.mesh(&source, tag, marker.model_permutation()) else {
            missing += 1;
            continue;
        };
        let (x, y, z) = model_marker_position(mesh, marker);
        instances.push((index, marker_model_matrix(marker, [x, y, z])));
    }
    let mut animated = Vec::new();
    for marker in mesh.model_anim_markers() {
        let Some(tag) = mesh.palette_tag_for_marker(marker) else {
            continue;
        };
        let Some(bytes) = source.find(&ModelAnimationTag::TAG_TYPE, tag) else {
            missing += 1;
            continue;
        };
        let Ok(definition) = ModelAnimationTag::from_bytes(&bytes) else {
            missing += 1;
            continue;
        };
        let frames: Vec<Option<u32>> = definition
            .frames
            .iter()
            .enumerate()
            .map(|(i, f)| loader.mesh(&source, f.model_tag, frame_permutation(&bytes, i)))
            .collect();
        let start = ModelAnimationPlayback::new(&definition, 0).frame;
        let Some(first) = frames
            .get(start)
            .copied()
            .flatten()
            .or_else(|| frames.iter().copied().flatten().next())
        else {
            missing += 1;
            continue;
        };
        let placed = animation_marker(marker);
        let (x, y, z) = model_marker_position(mesh, &placed);
        animated.push(Animated {
            instance: instances.len(),
            marker: mesh
                .markers
                .iter()
                .position(|m| std::ptr::eq(m, marker))
                .unwrap_or(usize::MAX),
            frames,
        });
        instances.push((first, marker_model_matrix(&placed, [x, y, z])));
    }
    let Loader { images, built, .. } = loader;
    let inputs: Vec<MeshInput<'_>> = built
        .iter()
        .map(|b| MeshInput {
            vertices: &b.vertices,
            indices: &b.indices,
            groups: &b.groups,
            group_images: &b.group_images,
            engine: &b.engine,
        })
        .collect();
    let refs: Vec<(u32, u32, &[u8])> = images
        .iter()
        .map(|(w, h, p)| (*w, *h, p.as_slice()))
        .collect();
    crate::trace("models: scene");
    let scene = ModelScene::new(&refs, &inputs, &instances, width, height, cache);
    crate::trace("models: scene built");
    let triangles: usize = built.iter().map(|b| b.indices.len() / 3).sum();
    let line = format!(
        "{} placed, {} meshes ({triangles} triangles), {} bitmaps in {} pages{}{}",
        scene.instance_count(),
        built.len(),
        images.len(),
        scene.page_count(),
        if scene.pages_from_cache() {
            " (cached)"
        } else {
            ""
        },
        if missing > 0 {
            format!(", {missing} missing")
        } else {
            String::new()
        }
    );
    (scene, animated, line)
}
