//! The client's sprites: mandrake_sprites' manager with its atlases uploaded to the GPU, and the
//! world-view cache the frame assembly keeps beside it.

use mandrake_common::FourCC;
use mandrake_render::TextureAtlas;
use mandrake_render::billboard::create_atlas_from_shared_images;
use mandrake_sim::Simulation;
use mandrake_tag::BoundDetailCollection;
use mandrake_tag::collection::CollectionTag;
use mandrake_tag::{MeshConnectorList, MeshTag, TagArchive};
use std::collections::BTreeMap;
use std::sync::Arc;
use tracing::info;

use crate::corpse;
use crate::team_colours;
pub(crate) use mandrake_sprites::decode::*;
pub(crate) use mandrake_sprites::sprite_manager::*;

/// The client's sprites: the shared manager (dereferenced to) and the world-view cache.
pub(crate) struct ClientSpriteManager {
    pub(crate) sprites: SpriteManager,
}

impl std::ops::Deref for ClientSpriteManager {
    type Target = SpriteManager;
    fn deref(&self) -> &SpriteManager {
        &self.sprites
    }
}

impl std::ops::DerefMut for ClientSpriteManager {
    fn deref_mut(&mut self) -> &mut SpriteManager {
        &mut self.sprites
    }
}

impl ClientSpriteManager {
    pub(crate) fn update_team_cache(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        sim: &Simulation,
    ) {
        let Some(cache_atlas) = self.sprites.set.team_cache_update(sim) else {
            return;
        };
        self.upload_team_cache(device, queue, layout, &cache_atlas);
    }

    fn upload_team_cache(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        cache_atlas: &SpriteAtlasBuilder,
    ) {
        let atlas = cache_atlas.build_atlas(device, queue, layout);
        info!(
            "Team colours: {} rows taken after the map load drawn, {} unique sprite images ({} frames) in a {}x{}x{} px texture",
            self.team_cache.rows.len(),
            cache_atlas.images.len(),
            atlas.frame_count(),
            atlas.width,
            atlas.height,
            atlas.layers
        );
        self.team_cache_atlas = Some(Box::new(atlas));
    }

    /// Upstream streams HD sprites in after the map loads; this branch loads them up front (see
    /// `build_with_hd_sprites_streaming`), so there is never a collection to attach.
    pub(crate) fn attach_hd_detail_collection(
        &mut self,
        _coll_id: FourCC,
        _bound: Arc<BoundDetailCollection>,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _layout: &wgpu::BindGroupLayout,
    ) {
    }

    /// See `attach_hd_detail_collection`: nothing is streamed, so nothing is upgraded.
    pub(crate) fn apply_hd_atlas_batch(&mut self, _upgraded: &BTreeMap<usize, [f32; 2]>) {}

    #[allow(clippy::too_many_arguments)]
    pub fn build(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        small_archive: &TagArchive,
        large_archive: Option<&TagArchive>,
        mesh_tag: &MeshTag,
        connectors: &MeshConnectorList,
        interface_collection: Option<&CollectionTag>,
        engine_groups: Option<&corpse::EngineDeathGroups<'_>>,
        mons_postprocess: mandrake_sim::mons_postprocess::MonsPostprocess,
        team_colours: &team_colours::TeamColours,
    ) -> Self {
        Self::build_with_hd_sprites(
            device,
            queue,
            layout,
            small_archive,
            large_archive,
            mesh_tag,
            connectors,
            interface_collection,
            engine_groups,
            mons_postprocess,
            team_colours,
            false,
            &[],
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn build_with_hd_sprites(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        small_archive: &TagArchive,
        large_archive: Option<&TagArchive>,
        mesh_tag: &MeshTag,
        connectors: &MeshConnectorList,
        interface_collection: Option<&CollectionTag>,
        engine_groups: Option<&corpse::EngineDeathGroups<'_>>,
        mons_postprocess: mandrake_sim::mons_postprocess::MonsPostprocess,
        team_colours: &team_colours::TeamColours,
        hd_sprites: bool,
        hd_sprite_packs: &[Arc<TagArchive>],
    ) -> Self {
        Self::build_with_hd_sprites_and_progress(
            device,
            queue,
            layout,
            small_archive,
            large_archive,
            mesh_tag,
            connectors,
            interface_collection,
            engine_groups,
            mons_postprocess,
            team_colours,
            hd_sprites,
            hd_sprite_packs,
            None,
        )
    }

    /// Upstream's entry point with deferred HD streaming. Not ported to the split sprite set:
    /// HD sprites (when asked for) are decoded with the rest, and no streaming plan is made.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_with_hd_sprites_streaming(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        small_archive: &TagArchive,
        large_archive: Option<&TagArchive>,
        mesh_tag: &MeshTag,
        connectors: &MeshConnectorList,
        interface_collection: Option<&CollectionTag>,
        engine_groups: Option<&corpse::EngineDeathGroups<'_>>,
        mons_postprocess: mandrake_sim::mons_postprocess::MonsPostprocess,
        team_colours: &team_colours::TeamColours,
        hd_sprites: bool,
        hd_sprite_packs: &[Arc<TagArchive>],
        progress: Option<&crate::startup::LoadProgress>,
        _defer_hd_sprites: bool,
    ) -> (Self, Option<DeferredHdSpritesPlan>) {
        let mgr = Self::build_with_hd_sprites_and_progress(
            device,
            queue,
            layout,
            small_archive,
            large_archive,
            mesh_tag,
            connectors,
            interface_collection,
            engine_groups,
            mons_postprocess,
            team_colours,
            hd_sprites,
            hd_sprite_packs,
            progress,
        );
        (mgr, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_with_hd_sprites_and_progress(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        small_archive: &TagArchive,
        large_archive: Option<&TagArchive>,
        mesh_tag: &MeshTag,
        connectors: &MeshConnectorList,
        interface_collection: Option<&CollectionTag>,
        engine_groups: Option<&corpse::EngineDeathGroups<'_>>,
        mons_postprocess: mandrake_sim::mons_postprocess::MonsPostprocess,
        team_colours: &team_colours::TeamColours,
        hd_sprites: bool,
        hd_sprite_packs: &[Arc<TagArchive>],
        progress: Option<&crate::startup::LoadProgress>,
    ) -> Self {
        let report = |fraction: u16| {
            if let Some(progress) = progress {
                progress.set_fraction(fraction);
            }
        };
        let (set, atlas_builder) = SpriteSet::build(
            SpriteAtlasBuilder::default(),
            small_archive,
            large_archive,
            mesh_tag,
            connectors,
            interface_collection,
            engine_groups,
            mons_postprocess,
            team_colours,
            hd_sprites,
            hd_sprite_packs,
        );
        report(76);
        let unique_image_count = atlas_builder.images.len();
        let atlas =
            atlas_builder.build_atlas_with_progress(device, queue, layout, &mut |done, total| {
                let frac = if total == 0 {
                    244
                } else {
                    76 + ((done as u64 * (244 - 76)) / total as u64) as u16
                };
                report(frac);
            });
        info!(
            "Loaded real game sprite atlas: {}x{}x{} px, {} unique images, {} frames ({} scenery archetypes, {} unit archetypes)",
            atlas.width,
            atlas.height,
            atlas.layers,
            unique_image_count,
            atlas.frame_count(),
            set.scenery_visuals.len(),
            set.unit_visuals.len()
        );
        Self {
            sprites: SpriteManager {
                set,
                atlas: Box::new(atlas),
                team_cache_atlas: None,
            },
        }
    }
}

impl ClientSpriteManager {
    #[cfg(test)]
    pub(crate) fn for_unit_test(
        atlas: TextureAtlas,
        unit_visuals: std::collections::BTreeMap<
            mandrake_common::FourCC,
            crate::unit_anim::UnitSpriteVisual,
        >,
    ) -> Self {
        Self {
            sprites: SpriteManager::for_tests(Box::new(atlas), unit_visuals),
        }
    }
}

/// Uploading a decoded sprite set's images to the GPU.
pub(crate) trait AtlasUpload {
    fn build_atlas(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
    ) -> TextureAtlas;
    fn build_atlas_with_progress(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        on_progress: &mut dyn FnMut(usize, usize),
    ) -> TextureAtlas;
}

impl AtlasUpload for SpriteAtlasBuilder {
    fn build_atlas(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
    ) -> TextureAtlas {
        create_atlas_from_shared_images(device, queue, layout, &self.images, &self.frame_refs)
    }

    fn build_atlas_with_progress(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        on_progress: &mut dyn FnMut(usize, usize),
    ) -> TextureAtlas {
        mandrake_render::billboard::create_atlas_from_shared_images_with_progress(
            device,
            queue,
            layout,
            &self.images,
            &self.frame_refs,
            on_progress,
        )
    }
}

/// Upstream's deferred HD sprite jobs; this branch never makes any.
pub(crate) struct DeferredHdSpritesPlan {
    pub(crate) jobs: Vec<(
        mandrake_render::upload_budget::UploadPriority,
        crate::asset_stream::HdCollectionBindJob,
    )>,
}
