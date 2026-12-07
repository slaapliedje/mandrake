//! The client's sprites: mandrake_sprites' manager with its atlases uploaded to the GPU, and the
//! world-view cache the frame assembly keeps beside it.

use mandrake_render::TextureAtlas;
use mandrake_render::billboard::create_atlas_from_shared_images;
use mandrake_sim::Simulation;
use mandrake_tag::collection::CollectionTag;
use mandrake_tag::{MeshConnectorList, MeshTag, TagArchive};
use std::sync::Arc;
use tracing::info;

use crate::corpse;
use crate::team_colours;
pub(crate) use mandrake_sprites::decode::*;
pub(crate) use mandrake_sprites::sprite_manager::*;

/// The client's sprites: the shared manager (dereferenced to) and the world-view cache.
pub(crate) struct ClientSpriteManager {
    pub(crate) sprites: SpriteManager,
    pub(crate) drawn_world_cache:
        std::cell::RefCell<Option<crate::world_view::myth2::DrawnWorldCache>>,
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
            drawn_world_cache: std::cell::RefCell::new(None),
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
            drawn_world_cache: std::cell::RefCell::new(None),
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
