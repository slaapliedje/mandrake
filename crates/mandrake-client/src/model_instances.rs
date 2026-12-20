use crate::map_load::MODEL_ARCHIVES;
use crate::media;
use mandrake_common::{FourCC, WorldPoint};
use mandrake_render::{
    ModelMesh, ModelRenderer, ModelSubmeshes, TranslucentBatch, TranslucentTriangle,
    sort_translucent_triangles_on_screen,
};
use mandrake_sim::Simulation;
use mandrake_tag::collection::CollectionTag;
use mandrake_tag::model_anim::ModelAnimationShadowMaps;
use mandrake_tag::{
    BoundDetailCollection, MeshTag, ModelAnimationPlayback, ModelAnimationTag, TagArchive,
};
use mandrake_view::landscape::{OverlayMode, PixelRect, ShadeOverlay};
use mandrake_view::{
    camera::{Camera, Mat4},
    model::ModelVertex,
};
use std::collections::{BTreeMap, HashMap};
use tracing::{debug, info, trace, warn};

pub(crate) use mandrake_sprites::models::{
    ModelBuild, ModelMeshKey, ModelTagSource, animation_marker, frame_permutation,
    marker_model_matrix, marker_placement, model_marker_position,
};

/// The archives searched for models after the map's own (`MODEL_ARCHIVES`).
pub(crate) fn model_archives() -> &'static [TagArchive] {
    MODEL_ARCHIVES.get().map_or(&[], Vec::as_slice)
}

/// The client's GPU meshes and triangles for a shared [`ModelBuild`].
pub(crate) trait ModelBuildGpu: Sized {
    fn with_surface_transparency(self, transparency: &[u16]) -> Self;
    fn mesh(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &ModelRenderer,
        collection: Option<&CollectionTag>,
    ) -> ModelMesh;
    fn mesh_cached(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &ModelRenderer,
        collection: Option<&CollectionTag>,
        uploaded: &mut HashMap<usize, wgpu::BindGroup>,
    ) -> ModelMesh;
    #[allow(clippy::too_many_arguments)]
    fn mesh_cached_detail(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &ModelRenderer,
        collection: Option<&CollectionTag>,
        detail: Option<&BoundDetailCollection>,
        uploaded: &mut HashMap<usize, wgpu::BindGroup>,
    ) -> ModelMesh;
    fn triangles(&self, collection: Option<&CollectionTag>) -> Vec<TranslucentTriangle>;
}

impl ModelBuildGpu for ModelBuild {
    fn with_surface_transparency(mut self, transparency: &[u16]) -> Self {
        crate::model_effects::fade_surfaces(&mut self.geom, transparency);
        self
    }

    fn mesh(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &ModelRenderer,
        collection: Option<&CollectionTag>,
    ) -> ModelMesh {
        let mut uploaded = HashMap::new();
        self.mesh_cached(device, queue, renderer, collection, &mut uploaded)
    }

    fn mesh_cached(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &ModelRenderer,
        collection: Option<&CollectionTag>,
        uploaded: &mut HashMap<usize, wgpu::BindGroup>,
    ) -> ModelMesh {
        self.mesh_cached_detail(device, queue, renderer, collection, None, uploaded)
    }

    fn mesh_cached_detail(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &ModelRenderer,
        collection: Option<&CollectionTag>,
        detail: Option<&BoundDetailCollection>,
        uploaded: &mut HashMap<usize, wgpu::BindGroup>,
    ) -> ModelMesh {
        let label = format!("{}#{}", self.key.geometry, self.key.permutation);
        match collection {
            Some(c) => ModelMesh::from_geometry_with_collection_cached_detail(
                device,
                queue,
                renderer,
                &label,
                &self.geom,
                c,
                detail,
                self.permutation(),
                uploaded,
            ),
            None => ModelMesh::from_geometry(device, &label, &self.geom, None),
        }
    }

    fn triangles(&self, collection: Option<&CollectionTag>) -> Vec<TranslucentTriangle> {
        let grouping = match collection {
            Some(c) if self.geom.has_animated_materials(c, self.permutation()) => {
                ModelSubmeshes::ByMaterial
            }
            _ => ModelSubmeshes::ByBitmap,
        };
        let (vertices, indices, mut submeshes, _) = ModelMesh::build_geometry_buffers_grouped(
            &self.geom,
            collection,
            collection.and(self.permutation()),
            None,
            grouping,
        );
        for s in &mut submeshes {
            s.translucent = true;
        }
        TranslucentTriangle::collect(&vertices, &indices, &submeshes)
    }
}

struct AnimatedInstanceMesh {
    key: ModelMeshKey,
    source_id: u64,
    mesh: ModelMesh,
}

pub(crate) struct ModelInstance {
    pub(crate) mesh_key: ModelMeshKey,
    pub(crate) model_matrix: [[f32; 4]; 4],
    pub(crate) bind_group: wgpu::BindGroup,
    pub(crate) animation: Option<ModelAnimationInstance>,
    core: FourCC,
    reflects: bool,
    reflection_tint: [u8; 8],
    reflection_bind_group: Option<wgpu::BindGroup>,
    pub(crate) marker_placement: ([i32; 3], u16, u16),
    pub(crate) placed: Option<usize>,
    pub(crate) in_region: std::cell::Cell<bool>,
    pub(crate) present: bool,
    pub(crate) mode: Option<FourCC>,
    pub(crate) record: Option<usize>,
    pub(crate) record_linked: bool,
    pub(crate) record_look: Option<crate::model_effects::RecordLook>,
    pub(crate) followed_key: Option<ModelMeshKey>,
    pub(crate) moved: bool,
    pub(crate) shade: [u8; 8],
    pub(crate) effect: Option<crate::model_effects::EffectDraw>,
    pub(crate) record_draws: Option<crate::model_effects::RecordDraws>,
    pub(crate) cells_released: bool,
    animated_meshes: Vec<AnimatedInstanceMesh>,
}

impl ModelInstance {
    fn new(
        mesh_key: ModelMeshKey,
        model_matrix: [[f32; 4]; 4],
        bind_group: wgpu::BindGroup,
    ) -> Self {
        Self {
            mesh_key,
            model_matrix,
            bind_group,
            animation: None,
            core: FourCC::new([0; 4]),
            reflects: false,
            reflection_tint: mandrake_render::model::MODEL_SLOT0_TINT,
            reflection_bind_group: None,
            marker_placement: ([0; 3], 0, 0),
            placed: None,
            in_region: std::cell::Cell::new(true),
            present: true,
            mode: None,
            record: None,
            record_linked: false,
            record_look: None,
            followed_key: None,
            moved: false,
            shade: mandrake_view::media::SLOT0_IDENTITY,
            effect: None,
            record_draws: None,
            cells_released: false,
            animated_meshes: Vec::new(),
        }
    }

    pub(crate) fn draws(&self) -> impl Iterator<Item = (ModelMeshKey, u16)> + '_ {
        let (first, second) = match &self.record_draws {
            Some(d) => (d.first, d.second),
            None => ((self.mesh_key, 0), None),
        };
        std::iter::once(first).chain(second)
    }

    pub(crate) fn set_matrix(
        &mut self,
        renderer: &ModelRenderer,
        device: &wgpu::Device,
        matrix: [[f32; 4]; 4],
    ) {
        self.model_matrix = matrix;
        let (_buffer, bind_group) = renderer.create_shaded_bind_group(device, &matrix, self.shade);
        self.bind_group = bind_group;
    }

    pub(crate) fn opaque_mesh_key(&self) -> Option<ModelMeshKey> {
        match &self.effect {
            Some(e) if e.first.is_some() => None,
            _ => Some(self.mesh_key),
        }
    }

    fn model_index(&self, fallback_index: usize) -> usize {
        self.animation
            .as_ref()
            .and_then(|a| usize::try_from(a.sim_model).ok())
            .or(self.record)
            .unwrap_or(fallback_index)
    }

    pub(crate) fn mesh_for<'a>(
        &'a self,
        key: ModelMeshKey,
        meshes: &'a BTreeMap<ModelMeshKey, ModelMesh>,
    ) -> Option<&'a ModelMesh> {
        if let Some(entry) = self.animated_meshes.iter().find(|e| e.key == key) {
            return Some(&entry.mesh);
        }
        meshes.get(&key)
    }
}

pub(crate) fn update_animated_model_materials(
    instances: &mut [ModelInstance],
    meshes: &BTreeMap<ModelMeshKey, ModelMesh>,
    local_time: i32,
) {
    if !meshes.values().any(ModelMesh::has_animated_materials) {
        return;
    }
    for (fallback_index, inst) in instances.iter_mut().enumerate() {
        let model_index = inst.model_index(fallback_index);
        let mut active_keys = [None; 4];
        let mut count = 0usize;
        let mut push_key = |k: ModelMeshKey| {
            if !active_keys[..count].contains(&Some(k)) && count < active_keys.len() {
                active_keys[count] = Some(k);
                count += 1;
            }
        };
        push_key(inst.mesh_key);
        if let Some(d) = inst.record_draws {
            push_key(d.first.0);
            if let Some((k, _)) = d.second {
                push_key(k);
            }
        }
        if let Some(e) = &inst.effect {
            if let Some(l) = &e.first {
                push_key(l.key);
            }
            if let Some(l) = &e.second {
                push_key(l.key);
            }
        }
        for key in active_keys[..count].iter().flatten().copied() {
            let Some(base) = meshes.get(&key) else {
                continue;
            };
            if !base.has_animated_materials() {
                continue;
            }
            let entry = if let Some(pos) = inst.animated_meshes.iter().position(|e| e.key == key) {
                let e = &mut inst.animated_meshes[pos];
                if e.source_id != base.id {
                    e.source_id = base.id;
                    e.mesh = base.clone_for_instance();
                }
                e
            } else {
                inst.animated_meshes.push(AnimatedInstanceMesh {
                    key,
                    source_id: base.id,
                    mesh: base.clone_for_instance(),
                });
                inst.animated_meshes.last_mut().expect("pushed")
            };
            entry
                .mesh
                .update_animated_materials(local_time, model_index);
        }
        inst.animated_meshes.retain(|e| {
            meshes
                .get(&e.key)
                .is_some_and(ModelMesh::has_animated_materials)
        });
    }
}

#[cfg(all(test, feature = "slow-tests"))]
pub(crate) fn opaque_model_draws<'a>(
    instances: &'a [ModelInstance],
    meshes: &'a BTreeMap<ModelMeshKey, ModelMesh>,
) -> Vec<(&'a wgpu::BindGroup, &'a ModelMesh)> {
    instances
        .iter()
        .filter(|i| i.in_region.get())
        .filter_map(|i| Some((&i.bind_group, i.mesh_for(i.opaque_mesh_key()?, meshes)?)))
        .collect()
}

pub(crate) fn opaque_model_draws_with_bounds<'a>(
    instances: &'a [ModelInstance],
    meshes: &'a BTreeMap<ModelMeshKey, ModelMesh>,
) -> (
    Vec<crate::render_passes::ModelDraw<'a>>,
    Vec<crate::render_passes::ModelBoundSphere>,
) {
    let mut draws = Vec::new();
    let mut bounds = Vec::new();
    for inst in instances.iter().filter(|i| i.in_region.get()) {
        let Some(key) = inst.opaque_mesh_key() else {
            continue;
        };
        let Some(mesh) = inst.mesh_for(key, meshes) else {
            continue;
        };
        bounds.push(mesh.world_bounding_sphere(&inst.model_matrix));
        draws.push((&inst.bind_group, mesh));
    }
    (draws, bounds)
}

pub(crate) fn opaque_shadow_model_draws_with_bounds<'a>(
    instances: &'a [ModelInstance],
    meshes: &'a BTreeMap<ModelMeshKey, ModelMesh>,
    frustum: &mandrake_render::SunShadowFrustum,
) -> (
    Vec<crate::render_passes::ModelDraw<'a>>,
    Vec<crate::render_passes::ModelBoundSphere>,
) {
    let mut draws = Vec::new();
    let mut bounds = Vec::new();
    for inst in instances.iter().filter(|i| i.present) {
        let Some(key) = inst.opaque_mesh_key() else {
            continue;
        };
        let Some(mesh) = inst.mesh_for(key, meshes) else {
            continue;
        };
        let bound = mesh.world_bounding_sphere(&inst.model_matrix);
        if !frustum.intersects_sphere(bound.0, bound.1) {
            continue;
        }
        bounds.push(bound);
        draws.push((&inst.bind_group, mesh));
    }
    (draws, bounds)
}

pub(crate) fn attach_model_media(
    device: &wgpu::Device,
    renderer: &ModelRenderer,
    instances: &mut [ModelInstance],
    meshes: &BTreeMap<ModelMeshKey, ModelMesh>,
    archives: &[&TagArchive],
    map_media: &mut Option<std::sync::Arc<media::MapMedia>>,
) {
    let Some(arc) = map_media.as_mut() else {
        return;
    };
    for inst in instances.iter_mut() {
        let core = media::CoreRef::of_core(archives, inst.core).unwrap_or_default();
        let tint = core.resolve(arc.global_tint);
        let shade = mandrake_view::media::slot0_tint(tint.fraction, tint.color);
        inst.shade = shade;
        if shade != mandrake_view::media::SLOT0_IDENTITY {
            let (_buffer, bind_group) =
                renderer.create_shaded_bind_group(device, &inst.model_matrix, shade);
            inst.bind_group = bind_group;
        }
    }
    let mut placed_models = Vec::new();
    let mut placed = Vec::new();
    for (i, inst) in instances.iter().enumerate() {
        let Some(engine) = meshes.get(&inst.mesh_key).and_then(|m| m.engine.as_ref()) else {
            continue;
        };
        let (position, yaw, pitch) = inst.marker_placement;
        let mut model = media::PlacedModel::new(engine.clone(), position, yaw, pitch);
        if let Some(a) = &inst.animation {
            let frame = |k: &Option<ModelMeshKey>| {
                let engine = meshes.get(k.as_ref()?)?.engine.clone()?;
                Some(std::sync::Arc::new(engine))
            };
            model = model.with_animation(a.marker, a.frame_meshes.iter().map(frame).collect());
        }
        placed_models.push(model);
        placed.push(i);
    }
    let map = std::sync::Arc::make_mut(arc);
    let mut frame_cells_of: Vec<Vec<FrameCells>> = placed
        .iter()
        .map(|&i| frame_cells(&instances[i], meshes, map))
        .collect();
    let (reflects, overlapping) = map.claim_model_cells(placed_models);
    if overlapping > 0 {
        warn!(
            "{overlapping} models meet an earlier model's cells (the engine's new_model deletes them)"
        );
    }
    for (k, &i) in placed.iter().enumerate() {
        let inst = &mut instances[i];
        inst.placed = Some(k);
        inst.reflects = reflects[k];
        if let Some(a) = inst.animation.as_mut() {
            a.frame_cells = std::mem::take(&mut frame_cells_of[k]);
        }
        let core = media::CoreRef::of_core(archives, inst.core).unwrap_or_default();
        inst.reflection_tint = map.reflection_tint(core);
        let can_reflect = inst.reflects
            || inst
                .animation
                .as_ref()
                .is_some_and(|a| a.frame_cells.iter().any(|f| f.reflects));
        if can_reflect {
            let (_buffer, bind_group) = renderer.create_shaded_bind_group(
                device,
                &Mat4::IDENTITY.cols,
                inst.reflection_tint,
            );
            inst.reflection_bind_group = Some(bind_group);
        }
    }
    for inst in instances.iter().filter(|m| m.reflects) {
        debug!(
            "Model media: '{}' at {:?} reflects",
            inst.mesh_key.geometry, inst.marker_placement.0
        );
    }
    info!(
        "Model media: {} of {} models reflect",
        instances.iter().filter(|m| m.reflects).count(),
        instances.len()
    );
}

#[derive(Clone, Copy, Debug, Default)]
struct FrameCells {
    reflects: bool,
    bounds: [[i32; 3]; 2],
}

impl FrameCells {
    fn cells(&self) -> [[i32; 2]; 2] {
        mandrake_view::model_surfaces::bounds_cells(self.bounds.map(|c| c.map(|v| v as f32)))
    }
}

fn frame_cells(
    inst: &ModelInstance,
    meshes: &BTreeMap<ModelMeshKey, ModelMesh>,
    map: &media::MapMedia,
) -> Vec<FrameCells> {
    let Some(a) = inst.animation.as_ref() else {
        return Vec::new();
    };
    let (position, yaw, pitch) = inst.marker_placement;
    let (w, h) = (i32::from(map.cell_width), i32::from(map.cell_height));
    let flags = |col: i32, row: i32| {
        let i = (row.clamp(0, h - 1) * w + col.clamp(0, w - 1)) as usize;
        map.cells.get(i).map_or(0, |c| c.flags)
    };
    a.frame_meshes
        .iter()
        .map(|k| {
            let Some(engine) = k.and_then(|k| meshes.get(&k)?.engine.clone()) else {
                return FrameCells::default();
            };
            let placed = media::PlacedModel::new(engine, position, yaw, pitch);
            let bounds = placed.bounds();
            let rect =
                mandrake_view::model_surfaces::bounds_cells(bounds.map(|c| c.map(|v| v as f32)));
            FrameCells {
                reflects: mandrake_view::model_surfaces::model_reflects(
                    rect,
                    &flags,
                    &placed.geometry,
                ),
                bounds,
            }
        })
        .collect()
}

pub(crate) fn log_region_culled_surfaces(
    instances: &[ModelInstance],
    meshes: &BTreeMap<ModelMeshKey, ModelMesh>,
    camera: &Camera,
    aspect: f32,
    mesh_tag: &MeshTag,
    region: &mandrake_view::view_region::ViewRegion,
) {
    use mandrake_view::model_surfaces::{SurfaceInstance, SurfaceRegion, WorldFrame};
    let surfaces: Vec<SurfaceInstance<'_>> = instances
        .iter()
        .filter(|i| i.in_region.get())
        .filter_map(|i| {
            let m = i.mesh_for(i.mesh_key, meshes)?;
            Some(SurfaceInstance {
                model_matrix: i.model_matrix,
                geometry: m.engine.as_ref()?,
                texture_words: &m.texture_words,
            })
        })
        .collect();
    let region = SurfaceRegion {
        region,
        frame: WorldFrame::new(mesh_tag.cell_width, mesh_tag.cell_height),
    };
    let (culled, on_screen) = mandrake_view::model_surfaces::region_culled_surfaces(
        &surfaces,
        &camera.view_matrix(),
        &camera.view_proj_matrix(aspect),
        &region,
    );
    info!(
        "Model surfaces outside the view region (render_geometry): {culled} on {} drawn \
         models, {on_screen} of them can reach the screen",
        surfaces.len()
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_model_media<'a>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    _renderer: &ModelRenderer,
    category2: &mut TranslucentBatch,
    reflections: &mut mandrake_render::ReflectionBatch,
    instances: &'a [ModelInstance],
    meshes: &'a BTreeMap<ModelMeshKey, ModelMesh>,
    camera: &Camera,
    map_media: Option<&media::MapMedia>,
    mesh_tag: &MeshTag,
    local_time: i32,
    region: Option<&mandrake_view::view_region::ViewRegion>,
) -> ModelMediaDraws<'a> {
    use mandrake_view::model_surfaces::{
        ReflectionMedia, SurfaceInstance, SurfaceRegion, WorldFrame, category2_draw_list,
        reflection_triangles,
    };
    let view = camera.view_matrix();
    let surface_region = region.map(|region| SurfaceRegion {
        region,
        frame: WorldFrame::new(mesh_tag.cell_width, mesh_tag.cell_height),
    });
    let with_mesh: Vec<(&ModelInstance, &ModelMesh, u16)> = instances
        .iter()
        .filter(|i| i.in_region.get())
        .flat_map(|i| {
            i.draws()
                .filter_map(move |(key, t)| i.mesh_for(key, meshes).map(|m| (i, m, t)))
        })
        .collect();
    let c2: Vec<(&ModelInstance, &ModelMesh)> = with_mesh
        .iter()
        .map(|&(i, m, _)| (i, m))
        .filter(|(_, m)| m.engine.as_ref().is_some_and(|e| e.has_category2()))
        .collect();
    let c2_instances: Vec<SurfaceInstance<'_>> = c2
        .iter()
        .map(|(i, m)| SurfaceInstance {
            model_matrix: i.model_matrix,
            geometry: m.engine.as_ref().expect("filtered"),
            texture_words: &m.texture_words,
        })
        .collect();
    category2.prepare(
        device,
        queue,
        category2_draw_list(&c2_instances, &view, surface_region.as_ref()),
    );
    let category2_draws = c2.iter().map(|(i, m)| (&i.bind_group, *m)).collect();

    let mut reflection_draws = Vec::new();
    let mut triangles = Vec::new();
    if let Some(map) = map_media.filter(|m| !m.no_reflections) {
        let refl: Vec<(&ModelInstance, &ModelMesh, u16, &wgpu::BindGroup)> = with_mesh
            .iter()
            .copied()
            .filter_map(|(i, m, t)| {
                (i.reflects && m.engine.is_some())
                    .then(|| i.reflection_bind_group.as_ref().map(|bg| (i, m, t, bg)))
                    .flatten()
            })
            .collect();
        let height = |x: i32, y: i32| map.cell_media_height(x, y);
        let media = ReflectionMedia {
            media_height: &height,
            wobble: map.surface.wobble,
            local_time,
            sine: &mandrake_math::engine::trig_tables().sine,
            transparency: map.reflection_transparency,
            frame: WorldFrame::new(mesh_tag.cell_width, mesh_tag.cell_height),
        };
        let inputs: Vec<(SurfaceInstance<'_>, &[ModelVertex], u16)> = refl
            .iter()
            .map(|&(i, m, t, _)| {
                (
                    SurfaceInstance {
                        model_matrix: i.model_matrix,
                        geometry: m.engine.as_ref().expect("filtered"),
                        texture_words: &m.texture_words,
                    },
                    m.cpu_vertices.as_slice(),
                    t,
                )
            })
            .collect();
        triangles = reflection_triangles(
            &inputs,
            &view,
            camera.eye_position(),
            &media,
            surface_region.as_ref(),
        );
        reflection_draws = refl.iter().map(|&(_, m, _, bg)| (bg, m)).collect();
    }
    reflections.prepare(device, queue, &triangles);
    debug!(
        "Model media: {} category-2 surfaces, {} reflected surfaces",
        category2.keys().len(),
        triangles.len()
    );
    if tracing::enabled!(tracing::Level::TRACE) {
        let mut by_instance: std::collections::BTreeMap<usize, Vec<u16>> = Default::default();
        for t in &triangles {
            by_instance.entry(t.instance).or_default().push(t.surface);
        }
        for (i, mut surfaces) in by_instance {
            surfaces.sort_unstable();
            trace!("Model reflection instance {i}: surfaces {surfaces:?}");
        }
    }
    ModelMediaDraws {
        category2: category2_draws,
        reflections: reflection_draws,
    }
}

pub(crate) struct ModelMediaDraws<'a> {
    pub(crate) category2: Vec<(&'a wgpu::BindGroup, &'a ModelMesh)>,
    reflections: Vec<(&'a wgpu::BindGroup, &'a ModelMesh)>,
}

impl<'a> ModelMediaDraws<'a> {
    pub(crate) fn reflection_instances(&self) -> &[(&'a wgpu::BindGroup, &'a ModelMesh)] {
        &self.reflections
    }
}

pub(crate) struct TranslucentModel<'a> {
    matrix: [[f32; 4]; 4],
    triangles: &'a [TranslucentTriangle],
    bind_group: &'a wgpu::BindGroup,
    mesh: &'a ModelMesh,
}

pub(crate) fn translucent_model_instances<'a>(
    instances: &'a [ModelInstance],
    meshes: &'a BTreeMap<ModelMeshKey, ModelMesh>,
) -> Vec<TranslucentModel<'a>> {
    let mut out = Vec::new();
    for inst in instances.iter().filter(|inst| inst.in_region.get()) {
        let layer = |l: &'a crate::model_effects::EffectLayer| {
            inst.mesh_for(l.key, meshes).map(|mesh| TranslucentModel {
                matrix: inst.model_matrix,
                triangles: l.triangles.as_slice(),
                bind_group: &l.bind_group,
                mesh,
            })
        };
        let effect = inst.effect.as_ref();
        match effect.and_then(|e| e.first.as_ref()) {
            Some(first) => out.extend(layer(first)),
            None => out.extend(
                inst.mesh_for(inst.mesh_key, meshes)
                    .filter(|m| !m.translucent_triangles.is_empty())
                    .map(|mesh| TranslucentModel {
                        matrix: inst.model_matrix,
                        triangles: mesh.translucent_triangles.as_slice(),
                        bind_group: &inst.bind_group,
                        mesh,
                    }),
            ),
        }
        if let Some(second) = effect.and_then(|e| e.second.as_ref()) {
            out.extend(layer(second));
        }
    }
    out
}

pub(crate) fn prepare_translucent_models<'a>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    batch: &mut TranslucentBatch,
    models: &[TranslucentModel<'a>],
    camera: &Camera,
    aspect_ratio: f32,
) -> Vec<(&'a wgpu::BindGroup, &'a ModelMesh)> {
    let list = sort_translucent_triangles_on_screen(
        models.iter().map(|m| (m.matrix, m.triangles)),
        &camera.view_matrix(),
        &camera.view_proj_matrix(aspect_ratio),
    );
    batch.prepare(device, queue, list);
    models.iter().map(|m| (m.bind_group, m.mesh)).collect()
}

pub(crate) struct ModelAnimationInstance {
    pub(crate) definition: ModelAnimationTag,
    pub(crate) location: WorldPoint,
    marker: usize,
    pub(crate) frame_meshes: Vec<Option<ModelMeshKey>>,
    frame_cells: Vec<FrameCells>,
    claimed_frame: Option<usize>,
    pub(crate) playback: ModelAnimationPlayback,
    pub(crate) sim_model: i16,
    pub(crate) in_sim: bool,
    shadow_maps: Option<ModelAnimationShadowMaps>,
    deleted: bool,
    shown_shadow: std::cell::Cell<Option<Option<usize>>>,
}

impl ModelAnimationInstance {
    fn shadow_overlay(&self, position: [i32; 3], frame: usize) -> Option<ShadeOverlay<'_>> {
        let maps = self.shadow_maps.as_ref()?;
        (maps.width <= maps.row_bytes).then_some(())?;
        Some(ShadeOverlay {
            x: position[0] + i32::from(maps.offset[0]),
            y: position[1] + i32::from(maps.offset[1]),
            pixels: maps.frame(frame)?,
            width: maps.width,
            height: maps.height,
            row_bytes: maps.row_bytes,
            intensity: 0xffff,
            mode: OverlayMode::Min,
        })
    }
}

impl ModelInstance {
    fn show_frame(&mut self, has_model: bool) {
        let Some(anim) = self.animation.as_ref() else {
            return;
        };
        let frame = anim.playback.frame;
        let key = anim.frame_meshes.get(frame).copied().flatten();
        if let Some(key) = key {
            self.mesh_key = key;
        }
        self.present = has_model && key.is_some();
        if let Some(f) = anim.frame_cells.get(frame) {
            self.reflects = f.reflects;
        }
    }

    fn tick_animation(&mut self) -> Option<(FourCC, WorldPoint)> {
        let anim = self.animation.as_mut()?;
        let sound = anim.playback.tick(&anim.definition);
        let location = anim.location;
        self.show_frame(true);
        sound.map(|s| (s, location))
    }

    fn follow_datum(&mut self, datum: Option<&mandrake_sim::model_animations::ModelAnimation>) {
        let Some(anim) = self.animation.as_mut() else {
            return;
        };
        anim.in_sim = datum.is_some();
        anim.deleted = datum.is_none();
        anim.sim_model = datum.map_or(-1, |d| d.model);
        if let Some(d) = datum {
            anim.playback = d.playback;
        }
        self.show_frame(datum.is_some_and(|d| d.model != -1));
    }
}

pub(crate) fn animating_shadow_overlays(instances: &[ModelInstance]) -> Vec<ShadeOverlay<'_>> {
    instances
        .iter()
        .filter_map(|inst| {
            let a = inst.animation.as_ref().filter(|a| !a.deleted)?;
            a.shadow_overlay(inst.marker_placement.0, a.playback.frame)
        })
        .collect()
}

pub(crate) fn changed_animating_shadow_rects(
    instances: &[ModelInstance],
    map_w: u32,
    map_h: u32,
) -> Vec<PixelRect> {
    instances
        .iter()
        .filter_map(|inst| {
            let a = inst.animation.as_ref()?;
            let now = (!a.deleted).then_some(a.playback.frame);
            (a.shown_shadow.replace(Some(now)) != Some(now))
                .then(|| a.shadow_overlay(inst.marker_placement.0, 0))
                .flatten()
                .and_then(|o| o.pixel_rect(map_w, map_h))
        })
        .collect()
}

pub(crate) fn tick_model_animations(instances: &mut [ModelInstance]) -> Vec<(FourCC, WorldPoint)> {
    instances
        .iter_mut()
        .filter_map(ModelInstance::tick_animation)
        .collect()
}

pub(crate) fn follow_sim_model_animations(
    instances: &mut [ModelInstance],
    sim: &Simulation,
    map: &mut Option<std::sync::Arc<media::MapMedia>>,
) -> bool {
    let world = &sim.engine;
    let running = sim.engine_stop.is_none();
    for inst in instances.iter_mut() {
        let Some(marker) = inst.animation.as_ref().map(|a| a.marker) else {
            continue;
        };
        let datum = world
            .model_animations
            .animations
            .iter()
            .find(|d| d.marker == marker);
        if running || datum.is_some() {
            inst.follow_datum(datum);
        }
    }
    sync_map_cells(instances, world, map)
}

fn sync_map_cells(
    instances: &mut [ModelInstance],
    world: &mandrake_sim::engine_rng::EngineWorld,
    map: &mut Option<std::sync::Arc<media::MapMedia>>,
) -> bool {
    let mut changed = false;
    let Some(arc) = map.as_mut() else {
        return false;
    };
    let (w, h) = (world.cells.width, world.cells.height);
    let model_cells_count =
        arc.surface.mesh_flags & mandrake_view::media::MESH_FLAG_MODEL_CELLS_NOT_MEDIA != 0;
    for inst in instances.iter_mut() {
        let (Some(a), Some(placed)) = (inst.animation.as_mut(), inst.placed) else {
            continue;
        };
        let frame = a.playback.frame;
        if a.claimed_frame == Some(frame) || !a.in_sim {
            continue;
        }
        let tag_frame = |f: usize| a.definition.frames.get(f).map(|f| f.model_tag);
        let swapped = a
            .claimed_frame
            .is_none_or(|old| tag_frame(old) != tag_frame(frame));
        let old = a.claimed_frame.unwrap_or(0);
        a.claimed_frame = Some(frame);
        if !swapped {
            continue;
        }
        let sim_model = a.sim_model;
        for f in [old, frame] {
            let Some(rect) = a.frame_cells.get(f).map(FrameCells::cells) else {
                continue;
            };
            for row in rect[0][1].max(0)..=rect[1][1].min(h - 1) {
                for col in rect[0][0].max(0)..=rect[1][0].min(w - 1) {
                    let i = (row * w + col) as usize;
                    let want = match world.cells.models.get(i) {
                        Some(-1) | None => -1,
                        Some(&m) if m == sim_model => placed as i16,
                        Some(_) => continue,
                    };
                    let was = arc.cell_models.get(i).copied().unwrap_or(want);
                    if was != want {
                        std::sync::Arc::make_mut(arc).cell_models[i] = want;
                        changed |= model_cells_count && (was == -1) != (want == -1);
                    }
                }
            }
        }
        if sim_model == -1 {
            continue;
        }
        let Some(bounds) = a.frame_cells.get(frame).map(|f| f.bounds) else {
            continue;
        };
        let blocks = |axis: usize| {
            let (lo, hi) = (
                bounds[0][axis].min(bounds[1][axis]),
                bounds[0][axis].max(bounds[1][axis]),
            );
            (lo >> 10)..=((hi >> 10) + 1)
        };
        let cell_drawn = |col: i32, row: i32, bit: u16| {
            let i = (row.clamp(0, h - 1) * w + col.clamp(0, w - 1)) as usize;
            if world.cells.flags.get(i).copied().unwrap_or(0)
                & mandrake_sim::passability::CELL_KILLED
                == 0
            {
                bit
            } else {
                0
            }
        };
        for by in blocks(1) {
            for bx in blocks(0) {
                let (c, r) = (bx * 2, by * 2);
                let drawn = cell_drawn(c, r, 0x10)
                    | cell_drawn(c + 1, r, 0x20)
                    | cell_drawn(c + 1, r + 1, 0x40)
                    | cell_drawn(c, r + 1, 0x80);
                let Some(lod) = arc.lod.as_ref() else {
                    continue;
                };
                if bx < 0 || bx >= lod.block_width as i32 || by < 0 || by >= lod.block_height as i32
                {
                    continue;
                }
                let k = by as usize * lod.block_width + bx as usize;
                let word = (lod.words[k] & 0xff0f) | drawn;
                if word != lod.words[k] {
                    let lod = std::sync::Arc::make_mut(arc).lod.as_mut().expect("checked");
                    lod.words[k] = word;
                    changed = true;
                }
            }
        }
    }
    changed
}

pub(crate) struct ModelAnimationUpdate {
    pub(crate) sounds: Vec<(FourCC, WorldPoint)>,
    pub(crate) landscape_changed: bool,
}

pub(crate) fn update_model_animations(
    instances: &mut [ModelInstance],
    sim: &mut Simulation,
    map: &mut Option<std::sync::Arc<media::MapMedia>>,
) -> ModelAnimationUpdate {
    let mut sounds: Vec<(FourCC, WorldPoint)> = sim
        .take_model_animation_sounds()
        .into_iter()
        .map(|s| {
            let (x, y, z) = s.position;
            (s.sound, WorldPoint::new(x, y, z))
        })
        .collect();
    let mut landscape_changed = false;
    if sim.engine_stop.is_none() {
        landscape_changed = follow_sim_model_animations(instances, sim, map);
    } else {
        sounds.extend(tick_model_animations(instances));
    }
    ModelAnimationUpdate {
        sounds,
        landscape_changed,
    }
}

pub(crate) fn load_model_instances(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &ModelRenderer,
    small_archive: &TagArchive,
    large_archive: Option<&TagArchive>,
    mesh_tag: &MeshTag,
) -> (BTreeMap<ModelMeshKey, ModelMesh>, Vec<ModelInstance>) {
    load_model_instances_with_hd_sprites(
        device,
        queue,
        renderer,
        small_archive,
        large_archive,
        mesh_tag,
        false,
        &[],
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn load_model_instances_with_hd_sprites(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &ModelRenderer,
    small_archive: &TagArchive,
    large_archive: Option<&TagArchive>,
    mesh_tag: &MeshTag,
    hd_sprites: bool,
    hd_sprite_packs: &[std::sync::Arc<TagArchive>],
) -> (BTreeMap<ModelMeshKey, ModelMesh>, Vec<ModelInstance>) {
    let mut meshes = BTreeMap::new();
    let mut instances = Vec::new();
    let source = ModelTagSource {
        small: small_archive,
        extra: model_archives(),
        large: large_archive,
    };
    let mut coll_cache: BTreeMap<FourCC, Option<CollectionTag>> = BTreeMap::new();
    let mut detail_cache: BTreeMap<FourCC, Option<std::sync::Arc<BoundDetailCollection>>> =
        BTreeMap::new();
    let mut tex_cache: BTreeMap<FourCC, HashMap<usize, wgpu::BindGroup>> = BTreeMap::new();
    let find_tag = |group: &[u8; 4], id: FourCC| source.find(group, id);
    let mut cores: BTreeMap<ModelMeshKey, FourCC> = BTreeMap::new();

    let mut ensure_model = |model_id: FourCC,
                            marker_permutation: usize,
                            meshes: &mut BTreeMap<ModelMeshKey, ModelMesh>|
     -> Option<ModelMeshKey> {
        let (model, key) = source.model_key(model_id, marker_permutation);
        if meshes.contains_key(&key) {
            return Some(key);
        }
        let built = source.build(model, key, marker_permutation)?;
        cores.insert(key, built.geom.texture_tag);
        let coll = coll_cache
            .entry(built.tex_tag)
            .or_insert_with(|| source.collection(built.tex_tag))
            .clone();
        let detail = if hd_sprites {
            coll.as_ref().and_then(|c| {
                detail_cache
                    .entry(built.tex_tag)
                    .or_insert_with(|| {
                        crate::sprite_manager::find_detail_collection(
                            small_archive,
                            large_archive,
                            hd_sprite_packs,
                            built.tex_tag,
                            c,
                        )
                    })
                    .as_deref()
            })
        } else {
            None
        };
        let uploaded = tex_cache.entry(built.tex_tag).or_default();
        let mesh =
            built.mesh_cached_detail(device, queue, renderer, coll.as_ref(), detail, uploaded);
        info!(
            "Loaded textured 3D polygonal model '{}' (mode '{}', permutation {}, tex: '{}', {} vertices, {} surfaces, {} submeshes)",
            key.geometry,
            model_id,
            key.permutation,
            built.tex_tag,
            built.geom.vertices.len(),
            built.geom.surfaces.len(),
            mesh.submeshes.len()
        );
        meshes.insert(key, mesh);
        Some(key)
    };

    for marker in mesh_tag.model_markers() {
        let Some(tag_id) = mesh_tag.palette_tag_for_marker(marker) else {
            continue;
        };

        if let Some(mesh_key) = ensure_model(tag_id, marker.model_permutation(), &mut meshes) {
            let (wx, wy, wz) = model_marker_position(mesh_tag, marker);
            let model_matrix = marker_model_matrix(marker, [wx, wy, wz]);
            let tint = [1.0, 1.0, 1.0, 1.0];
            let (_buf, bind_group) = renderer.create_model_bind_group(device, &model_matrix, &tint);

            instances.push(ModelInstance {
                marker_placement: marker_placement(marker),
                mode: Some(tag_id),
                ..ModelInstance::new(mesh_key, model_matrix, bind_group)
            });
        }
    }

    for marker in mesh_tag.model_anim_markers() {
        let Some(tag_id) = mesh_tag.palette_tag_for_marker(marker) else {
            continue;
        };

        let bytes = find_tag(&ModelAnimationTag::TAG_TYPE, tag_id);
        let definition = bytes
            .as_deref()
            .and_then(|d| match ModelAnimationTag::from_bytes(d) {
                Ok(anim) => Some(anim),
                Err(e) => {
                    warn!("Failed to parse model animation '{}': {}", tag_id, e);
                    None
                }
            });
        let (Some(definition), Some(bytes)) = (definition, bytes) else {
            warn!(
                "Model animation marker references missing anim tag '{}'",
                tag_id
            );
            continue;
        };

        let frame_meshes: Vec<Option<ModelMeshKey>> = definition
            .frames
            .iter()
            .enumerate()
            .map(|(i, f)| ensure_model(f.model_tag, frame_permutation(&bytes, i), &mut meshes))
            .collect();

        let playback = ModelAnimationPlayback::new(&definition, 0);
        let start = frame_meshes.get(playback.frame).copied().flatten();
        let Some(mesh_key) = start.or_else(|| frame_meshes.iter().copied().flatten().next()) else {
            warn!(
                "Model animation '{}' has no loadable frame geometry",
                tag_id
            );
            continue;
        };

        let placed = animation_marker(marker);
        let (wx, wy, wz) = model_marker_position(mesh_tag, &placed);
        let model_matrix = marker_model_matrix(&placed, [wx, wy, wz]);
        let tint = [1.0, 1.0, 1.0, 1.0];
        let (_buf, bind_group) = renderer.create_model_bind_group(device, &model_matrix, &tint);

        info!(
            "Placed model animation '{}' at ({:.2}, {:.2}, {:.2}): {} frames, {} ticks/frame, flags {:#x}",
            tag_id,
            wx,
            wy,
            wz,
            definition.frame_count(),
            definition.ticks_per_displayed_frame(),
            definition.flags
        );

        instances.push(ModelInstance {
            marker_placement: marker_placement(&placed),
            present: start.is_some(),
            animation: Some(ModelAnimationInstance {
                marker: mesh_tag
                    .markers
                    .iter()
                    .position(|m| std::ptr::eq(m, marker))
                    .unwrap_or(usize::MAX),
                definition,
                location: marker.world_point(),
                frame_meshes,
                frame_cells: Vec::new(),
                claimed_frame: None,
                playback,
                sim_model: -1,
                in_sim: false,
                shadow_maps: ModelAnimationShadowMaps::from_tag_data(&bytes),
                deleted: false,
                shown_shadow: std::cell::Cell::new(None),
            }),
            ..ModelInstance::new(mesh_key, model_matrix, bind_group)
        });
    }

    for inst in &mut instances {
        inst.core = cores.get(&inst.mesh_key).copied().unwrap_or(inst.core);
    }
    info!(
        "Loaded {} distinct 3D model meshes, placed {} instances across map",
        meshes.len(),
        instances.len()
    );
    (meshes, instances)
}

#[cfg(test)]
mod animating_shadow_tests {
    use super::*;

    fn animation(maps: ModelAnimationShadowMaps) -> ModelAnimationInstance {
        let definition = ModelAnimationTag {
            flags: 0,
            ticks_per_frame: 0,
            frames: Vec::new(),
            sounds: [None; 2],
        };
        ModelAnimationInstance {
            playback: ModelAnimationPlayback::new(&definition, 0),
            definition,
            location: WorldPoint::new(0, 0, 0),
            marker: 0,
            frame_meshes: Vec::new(),
            frame_cells: Vec::new(),
            claimed_frame: None,
            sim_model: -1,
            in_sim: true,
            shadow_maps: Some(maps),
            deleted: false,
            shown_shadow: std::cell::Cell::new(None),
        }
    }

    fn maps(width: i16, row_bytes: i16) -> ModelAnimationShadowMaps {
        ModelAnimationShadowMaps {
            width,
            height: 2,
            row_bytes,
            offset: [565, -64],
            pixels: (0..16).collect(),
        }
    }

    #[test]
    fn a_frame_is_one_mode_2_overlay_at_the_tag_offset() {
        let a = animation(maps(3, 4));
        let o = a.shadow_overlay([1000, 2000, 7], 1).expect("overlay");
        assert_eq!((o.x, o.y), (1565, 1936));
        assert_eq!(o.pixels, &[8, 9, 10, 11, 12, 13, 14, 15]);
        assert_eq!((o.width, o.height, o.row_bytes), (3, 2, 4));
        assert_eq!(o.mode, OverlayMode::Min);
        assert_eq!(a.shadow_overlay([0; 3], 2), None);
    }

    #[test]
    fn a_bitmap_wider_than_its_rows_has_no_overlay() {
        assert_eq!(animation(maps(5, 4)).shadow_overlay([0; 3], 0), None);
    }

    #[cfg(feature = "slow-tests")]
    #[test]
    fn animated_model_materials_advance_per_instance_and_tick() {
        let Some((device, queue)) = crate::tests::test_gpu() else {
            return;
        };
        let renderer = ModelRenderer::new(
            &device,
            &queue,
            &mandrake_render::RenderPipelineConfig::default(),
        );
        let dummy_vert = [
            ModelVertex::new([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0]),
            ModelVertex::new([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 0.0]),
            ModelVertex::new([0.0, 1.0, 0.0], [0.0, 1.0, 0.0], [0.0, 1.0]),
        ];
        let dummy_idx = [0u32, 1, 2];

        let animated_key = ModelMeshKey {
            geometry: FourCC::new(*b"10wm"),
            permutation: 0,
        };
        let static_key = ModelMeshKey {
            geometry: FourCC::new(*b"stat"),
            permutation: 0,
        };

        let mut anim_mesh = ModelMesh::from_submeshes(
            &device,
            "anim",
            &dummy_vert,
            &dummy_idx,
            vec![mandrake_render::ModelSubMesh {
                index_offset: 0,
                index_count: 3,
                bitmap_index: Some(10),
                texture_bind_group: None,
                two_sided: false,
                translucent: false,
                category2: false,
                material: Some(0),
            }],
        );
        anim_mesh.texture_words = vec![0];
        anim_mesh.animated_submeshes = Some(std::sync::Arc::new(vec![
            mandrake_render::model::AnimatedSubmeshFrames {
                submesh_index: 0,
                material_index: 0,
                ticks_per_frame: 2,
                frames: vec![(10, None), (11, None), (12, None), (13, None)],
            },
        ]));

        let static_mesh = ModelMesh::from_raw(&device, "static", &dummy_vert, &dummy_idx);
        let mut meshes = BTreeMap::new();
        meshes.insert(animated_key, anim_mesh);
        meshes.insert(static_key, static_mesh);

        let identity = Mat4::IDENTITY.cols;
        let mk = |key: ModelMeshKey, record: usize| {
            let (_buf, bg) = renderer.create_model_bind_group(&device, &identity, &[1.0; 4]);
            let mut inst = ModelInstance::new(key, identity, bg);
            inst.record = Some(record);
            inst
        };
        let mut instances = vec![mk(animated_key, 0), mk(animated_key, 2), mk(static_key, 5)];

        update_animated_model_materials(&mut instances, &meshes, 0);
        assert!(instances[2].animated_meshes.is_empty());
        assert_eq!(
            instances[0]
                .mesh_for(animated_key, &meshes)
                .unwrap()
                .submeshes[0]
                .bitmap_index,
            Some(10)
        );
        assert_eq!(
            instances[1]
                .mesh_for(animated_key, &meshes)
                .unwrap()
                .submeshes[0]
                .bitmap_index,
            Some(11)
        );

        update_animated_model_materials(&mut instances, &meshes, 2);
        assert_eq!(
            instances[0]
                .mesh_for(animated_key, &meshes)
                .unwrap()
                .submeshes[0]
                .bitmap_index,
            Some(11)
        );
        assert_eq!(
            instances[1]
                .mesh_for(animated_key, &meshes)
                .unwrap()
                .submeshes[0]
                .bitmap_index,
            Some(12)
        );

        update_animated_model_materials(&mut instances, &meshes, 8);
        assert_eq!(
            instances[0]
                .mesh_for(animated_key, &meshes)
                .unwrap()
                .submeshes[0]
                .bitmap_index,
            Some(10)
        );
        assert_eq!(
            instances[1]
                .mesh_for(animated_key, &meshes)
                .unwrap()
                .submeshes[0]
                .bitmap_index,
            Some(11)
        );

        let draws = opaque_model_draws(&instances, &meshes);
        assert_eq!(draws.len(), 3);
        assert_eq!(draws[0].1.submeshes[0].bitmap_index, Some(10));
        assert_eq!(draws[1].1.submeshes[0].bitmap_index, Some(11));
        assert_ne!(draws[0].1.id, draws[1].1.id);
    }
}
