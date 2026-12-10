//! The map's 3D models for m2soft: each model marker's `mode`, `geom` and texture collection
//! through the client's shared lookup (`mandrake_sprites::models`), the triangles the client's
//! meshes are built from (`build_model_geometry`), and the marker's placement.
//!
//! Not yet: animated model markers and the sim's moving models.

use std::collections::BTreeMap;
use std::path::Path;

use m2soft::models::{MeshInput, ModelScene};
use mandrake_common::FourCC;
use mandrake_sprites::models::{
    ModelMeshKey, ModelTagSource, marker_model_matrix, model_marker_position,
};
use mandrake_tag::collection::CollectionTag;
use mandrake_tag::{MeshTag, TagArchive};
use mandrake_view::model::{ModelGroup, ModelSubmeshes, ModelVertex, build_model_geometry};
use mandrake_view::model_surfaces::EngineGeometry;

struct Built {
    vertices: Vec<ModelVertex>,
    indices: Vec<u32>,
    groups: Vec<ModelGroup>,
    group_images: Vec<Option<u32>>,
    engine: EngineGeometry,
}

/// Searched after the map's own archive, as the client's `open_model_archives`.
const MODEL_ARCHIVE_NAMES: [&str; 2] = ["international small install", "medium install"];

/// The scene, and a line describing it.
pub fn load(
    data: &Path,
    small: &TagArchive,
    large: Option<&TagArchive>,
    mesh: &MeshTag,
    (width, height): (u32, u32),
    cache: Option<&Path>,
) -> (ModelScene, String) {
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
    let mut collections: BTreeMap<FourCC, Option<CollectionTag>> = BTreeMap::new();
    let mut image_of: BTreeMap<(FourCC, usize), u32> = BTreeMap::new();
    let mut images: Vec<(u32, u32, Vec<u8>)> = Vec::new();
    let mut mesh_of: BTreeMap<ModelMeshKey, Option<u32>> = BTreeMap::new();
    let mut built: Vec<Built> = Vec::new();
    let mut instances = Vec::new();
    let mut missing = 0;
    for marker in mesh.model_markers() {
        let Some(tag) = mesh.palette_tag_for_marker(marker) else {
            continue;
        };
        let (model, key) = source.model_key(tag, marker.model_permutation());
        let index = *mesh_of.entry(key).or_insert_with(|| {
            let b = source.build(model, key, marker.model_permutation())?;
            let coll = collections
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
                    if let Some(&i) = image_of.get(&(b.tex_tag, n)) {
                        return Some(i);
                    }
                    let f = c.frame(n)?;
                    let i = images.len() as u32;
                    images.push((
                        u32::from(f.width),
                        u32::from(f.height),
                        f.to_rgba(c.palette()),
                    ));
                    image_of.insert((b.tex_tag, n), i);
                    Some(i)
                })
                .collect();
            built.push(Built {
                vertices,
                indices,
                groups,
                group_images,
                engine,
            });
            Some(built.len() as u32 - 1)
        });
        let Some(index) = index else {
            missing += 1;
            continue;
        };
        let (x, y, z) = model_marker_position(mesh, marker);
        instances.push((index, marker_model_matrix(marker, [x, y, z])));
    }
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
    (scene, line)
}
