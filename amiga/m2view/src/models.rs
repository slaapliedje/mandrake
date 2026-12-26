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
    /// Its shadow on the ground, one map a frame (`anim` tag), if it has one.
    shadow: Option<AnimShadow>,
    /// The frame shown, or None when hidden (deleted by the sim).
    shown: Option<usize>,
}

/// An animated model's shadow maps. The tag's maps are shade levels (255 unshaded), which the
/// client keeps where they are darker than the ground's own; once `ground` has seen the ground's
/// levels they are the levels each takes off it, so the units' shadow mask can lay them.
struct AnimShadow {
    x: i32,
    y: i32,
    width: u16,
    frames: Vec<ShadowMap>,
    ready: bool,
}

/// One frame's map: `width` x `height` bytes at map pixel `(x, y)` of the whole one.
struct ShadowMap {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

impl ShadowMap {
    /// Cut down to the part that isn't zero (The Wall's gate uses a ninth of its map).
    fn trim(&mut self) {
        let w = self.width.max(1);
        let used = |i: &usize| self.pixels[*i] != 0;
        let (mut x0, mut x1, mut y0, mut y1) = (w, 0, self.height, 0);
        for i in (0..self.pixels.len()).filter(used) {
            (x0, x1) = (x0.min(i % w), x1.max(i % w + 1));
            (y0, y1) = (y0.min(i / w), y1.max(i / w + 1));
        }
        if x0 >= x1 {
            (x0, x1, y0, y1) = (0, 0, 0, 0);
        } else {
            // A pixel of zeros around it, which its edges fade into.
            (x0, y0) = (x0.saturating_sub(1), y0.saturating_sub(1));
            (x1, y1) = ((x1 + 1).min(w), (y1 + 1).min(self.height));
        }
        self.pixels = self
            .pixels
            .chunks_exact(w)
            .take(y1)
            .skip(y0)
            .flat_map(|r| r[x0..x1].iter().copied())
            .collect();
        (self.x, self.y) = (self.x + x0, self.y + y0);
        (self.width, self.height) = (x1 - x0, y1 - y0);
    }
}

impl AnimShadow {
    fn from_tag(bytes: &[u8], at: [i32; 3]) -> Option<Self> {
        let maps = mandrake_tag::model_anim::ModelAnimationShadowMaps::from_tag_data(bytes)?;
        let (w, h) = (
            usize::try_from(maps.width).ok()?,
            usize::try_from(maps.height).ok()?,
        );
        if w == 0 || h == 0 || w > usize::try_from(maps.row_bytes).ok()? {
            return None;
        }
        let frames: Vec<ShadowMap> = (0..)
            .map_while(|f| maps.frame(f))
            .map(|rows| ShadowMap {
                x: 0,
                y: 0,
                width: w,
                height: h,
                pixels: rows
                    .chunks_exact(maps.row_bytes as usize)
                    .flat_map(|r| r[..w].iter().copied())
                    .collect(),
            })
            .collect();
        (!frames.is_empty()).then(|| Self {
            x: at[0] + i32::from(maps.offset[0]),
            y: at[1] + i32::from(maps.offset[1]),
            width: w as u16,
            frames,
            ready: false,
        })
    }

    fn ground(&mut self, shade: &[u8], tex_w: u32) {
        let (px, py) = (self.x >> 6, self.y >> 6);
        let (w, tex_w) = (usize::from(self.width), tex_w as usize);
        for f in &mut self.frames {
            for (i, v) in f.pixels.iter_mut().enumerate() {
                let (c, r) = (px + (i % w) as i32, py + (i / w) as i32);
                let g = usize::try_from(c)
                    .ok()
                    .filter(|&c| c < tex_w)
                    .zip(usize::try_from(r).ok())
                    .and_then(|(c, r)| shade.get(r * tex_w + c))
                    .copied()
                    .unwrap_or(255);
                *v = g.saturating_sub(*v);
            }
            f.trim();
        }
        self.ready = true;
    }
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
            let datum = anims.iter().find(|d| d.marker == a.marker);
            let mesh = datum
                .filter(|d| d.model != -1)
                .and_then(|d| a.frames.get(d.playback.frame).copied().flatten());
            scene.set_mesh(a.instance, mesh);
        }
    }

    /// Turn the shadow maps into what they take off the ground (`Landscape::from_tags_with_shade`).
    pub fn ground(all: &mut [Animated], shade: &[u8], tex_w: u32) {
        for s in all.iter_mut().filter_map(|a| a.shadow.as_mut()) {
            s.ground(shade, tex_w);
        }
    }

    /// Remember each animation's frame for its shadow: as the client's, the shadow follows the
    /// sim's frame whenever the sim has the animation, model or not.
    pub fn follow_shadows(all: &mut [Animated], sim: &mandrake_sim::Simulation) {
        let anims = &sim.engine.model_animations.animations;
        for a in all.iter_mut().filter(|a| a.shadow.is_some()) {
            a.shown = anims
                .iter()
                .find(|d| d.marker == a.marker)
                .map(|d| d.playback.frame);
        }
    }

    /// The shadows to lay this frame, as the units' (`ObjectShadow`-like) ground overlays:
    /// position (world units), size (map pixels, 64 world units each) and darkening amounts.
    pub fn shadows(all: &[Animated]) -> impl Iterator<Item = (i32, i32, u16, u16, &[u8])> {
        all.iter().filter_map(|a| {
            let s = a.shadow.as_ref().filter(|s| s.ready)?;
            let f = s.frames.get(a.shown?)?;
            let at = |origin: i32, offset: usize| origin + 64 * offset as i32;
            let (w, h) = (f.width as u16, f.height as u16);
            Some((at(s.x, f.x), at(s.y, f.y), w, h, f.pixels.as_slice()))
        })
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
        let shadow = AnimShadow::from_tag(&bytes, [marker.x, marker.y, marker.z]);
        animated.push(Animated {
            shadow,
            shown: Some(start),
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
        "{} placed, {} meshes ({triangles} triangles), {} bitmaps in {} pages, {} animated \
         shadows{}{}",
        scene.instance_count(),
        built.len(),
        images.len(),
        scene.page_count(),
        animated.iter().filter(|a| a.shadow.is_some()).count(),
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

#[cfg(test)]
mod anim_shadow_tests {
    use super::{AnimShadow, ShadowMap};

    #[test]
    fn shadow_takes_off_only_what_is_darker_than_the_ground() {
        // A 2x1 map at texel (1, 1) of a 4-wide ground: the first pixel darker than the ground,
        // the second lighter.
        let mut s = AnimShadow {
            x: 64,
            y: 64,
            width: 2,
            frames: vec![ShadowMap {
                x: 0,
                y: 0,
                width: 2,
                height: 1,
                pixels: vec![100, 250],
            }],
            ready: false,
        };
        let mut ground = vec![255u8; 16];
        ground[5] = 180;
        ground[6] = 200;
        s.ground(&ground, 4);
        assert!(s.ready);
        assert_eq!(s.frames[0].pixels, [80, 0]);
    }

    #[test]
    fn a_shadow_map_is_cut_to_its_used_part_and_a_border() {
        let mut pixels = vec![0u8; 6 * 4];
        pixels[6 + 3] = 7;
        pixels[6 + 4] = 8;
        let mut m = ShadowMap {
            x: 0,
            y: 0,
            width: 6,
            height: 4,
            pixels,
        };
        m.trim();
        assert_eq!((m.x, m.y, m.width, m.height), (2, 0, 4, 3));
        assert_eq!(m.pixels, [0, 0, 0, 0, 0, 7, 8, 0, 0, 0, 0, 0]);
        // Nothing left: nothing to lay.
        m.pixels.fill(0);
        m.trim();
        assert_eq!((m.width, m.height, m.pixels.len()), (0, 0, 0));
    }
}
