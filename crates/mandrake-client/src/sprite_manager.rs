use crate::corpse;
use crate::effects::{
    ambient_local_sources, fire_local_groups, local_projectile_tags, marker_local_groups,
    particle_tags,
};
use crate::interface_state;
use crate::lightning_draw;
use crate::media;
use crate::move_marker;
use crate::object_bounds;
use crate::particles;
use crate::projectile_local;
use crate::projfx_log;
use crate::scenery;
use crate::shadowgen;
use crate::team_colours;
use crate::unit_anim::{FrameVisual, SequenceVisual, ShadowSprite, UnitSpriteVisual, ViewSprite};
use mandrake_common::FourCC;
use mandrake_render::TextureAtlas;
use mandrake_render::billboard::{AtlasFrameRef, create_atlas_from_shared_images};
use mandrake_sim::Simulation;
use mandrake_tag::collection::{CollectionTag, CorePermutations};
use mandrake_tag::{
    BoundDetailCollection, ConnectorTag, DetailCollection, InterfaceColorTable, MeshConnectorList,
    MeshTag, MonsterSequenceSlot, TagArchive,
};
use mandrake_view::{
    billboard::{AtlasFrame, BillboardInstance, SpriteFrames},
    selection,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use tracing::{debug, info, warn};

#[derive(Clone, Debug)]
pub(crate) struct ConnectorVisual {
    pub(crate) definition: ConnectorTag,
    pub(crate) rect: (i16, i16),
    pub(crate) frame_index: usize,
}

/// The client's sprites: the GPU-free `SpriteSet` and its uploaded atlases. Dereferences to the
/// set.
pub(crate) struct ClientSpriteManager {
    pub(crate) set: SpriteSet,
    pub(crate) atlas: TextureAtlas,
    /// The team-colour rows first drawn after the map load (`update_team_cache`), uploaded.
    pub(crate) team_cache_atlas: Option<TextureAtlas>,
}

impl std::ops::Deref for ClientSpriteManager {
    type Target = SpriteSet;
    fn deref(&self) -> &SpriteSet {
        &self.set
    }
}

impl std::ops::DerefMut for ClientSpriteManager {
    fn deref_mut(&mut self) -> &mut SpriteSet {
        &mut self.set
    }
}

/// What the sprite path knows about a map's sprites, without the GPU: visuals per scenery and
/// unit, frame indices for permutations, team colours and flags, and the effect sprites. Frame
/// indices are into the frame table its build returns (`SpriteAtlasBuilder::frame_refs`).
pub(crate) struct SpriteSet {
    pub(crate) scenery_visuals: BTreeMap<FourCC, scenery::SceneryVisual>,
    pub(crate) scenery_objects: scenery::SceneryObjects,
    pub(crate) dynamic_scenery: std::cell::RefCell<Option<(u64, Vec<usize>)>>,
    pub(crate) drawn_world_cache:
        std::cell::RefCell<Option<crate::world_view::myth2::DrawnWorldCache>>,
    pub(crate) unit_visuals: BTreeMap<FourCC, UnitSpriteVisual>,
    pub(crate) velocity_aligned_unit_sequences: std::collections::HashSet<(FourCC, u8)>,
    pub(crate) connector_visual: Option<ConnectorVisual>,
    pub(crate) interface_colors: Option<InterfaceColorTable>,
    pub(crate) scenery_cores: HashMap<FourCC, media::CoreRef>,
    pub(crate) unit_cores: HashMap<FourCC, media::CoreRef>,
    pub(crate) unit_media: std::cell::RefCell<HashMap<u32, media::MonsterMediaFlags>>,
    pub(crate) placed_monster_flags: BTreeMap<u32, (i16, u32)>,
    permuted_atlas: HashMap<(FourCC, usize, usize), usize>,
    permuted_cores: HashSet<FourCC>,
    team_atlas: HashMap<(FourCC, i16, usize), usize>,
    team_rows: HashSet<(FourCC, i16)>,
    flag_atlas: HashMap<(usize, i16), usize>,
    flag_core: Option<FourCC>,
    flag_scenery: HashSet<FourCC>,
    pub(crate) team_cache: TeamSpriteCache,
    pub(crate) scenery_core_ids: HashMap<FourCC, FourCC>,
    pub(crate) unit_core_ids: HashMap<FourCC, FourCC>,
    pub(crate) collection_cores: HashMap<FourCC, FourCC>,
    pub(crate) core_tints: HashMap<FourCC, media::CoreRef>,
    pub(crate) corpse_sprites: corpse::CorpseSprites,
    pub(crate) particle_sprites: Option<particles::ParticleSprites>,
    pub(crate) local_projectile_sprites: projectile_local::LocalSprites,
    pub(crate) lightning: lightning_draw::LightningDraw,
    pub(crate) mesh_effect_sprites: crate::mesh_effect_sprites::MeshEffectSprites,
    pub(crate) projfx_log: Option<projfx_log::ProjfxLog>,
    marker_sprites: BTreeMap<i16, move_marker::MarkerSprite>,
}

impl SpriteSet {
    pub(crate) fn unit_sequence_has_velocity_aligned(
        &self,
        collection: FourCC,
        sequence: u8,
    ) -> bool {
        !self.velocity_aligned_unit_sequences.is_empty()
            && self
                .velocity_aligned_unit_sequences
                .contains(&(collection, sequence))
    }

    pub(crate) fn permuted(&self, core: Option<&FourCC>, base: usize, permutation: i16) -> usize {
        if self.permuted_cores.is_empty() {
            return base;
        }
        core.filter(|c| self.permuted_cores.contains(c))
            .zip(usize::try_from(permutation).ok())
            .and_then(|(c, p)| self.permuted_atlas.get(&(*c, base, p)))
            .copied()
            .unwrap_or(base)
    }

    pub(crate) fn flag_sprite(&self, scenery: FourCC, base: usize, team: i16) -> Option<usize> {
        if !self.flag_scenery.contains(&scenery) {
            return None;
        }
        Some(
            self.flag_atlas
                .get(&(base, team))
                .copied()
                .unwrap_or_else(|| self.permuted(self.flag_core.as_ref(), base, 0)),
        )
    }

    pub(crate) fn team_sprite(
        &self,
        row: Option<(FourCC, i16)>,
        base: usize,
    ) -> Option<TeamSprite> {
        let (unit, player) = self.scenery_objects.team_colours.known_row(row?)?;
        if self.team_rows.contains(&(unit, player)) {
            return Some(TeamSprite::Atlas(
                self.team_atlas
                    .get(&(unit, player, base))
                    .copied()
                    .unwrap_or(base),
            ));
        }
        if !self.team_cache.rows.contains(&(unit, player)) {
            return None;
        }
        Some(match self.team_cache.index.get(&(unit, player, base)) {
            Some(&i) => TeamSprite::Cache(i),
            None => TeamSprite::Atlas(base),
        })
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
        let set = &mut self.set;
        let world = &sim.engine;
        let team = &set.scenery_objects.team_colours;
        let cache = &mut set.team_cache;
        let missing = team.any_drawn_row(world, |r| {
            !set.team_rows.contains(&r)
                && cache.sources.contains_key(&r.0)
                && !cache.rows.contains(&r)
        });
        if !missing {
            return;
        }
        let drawn: std::collections::BTreeSet<(FourCC, i16)> = team
            .drawn_rows(world)
            .into_iter()
            .filter(|r| !set.team_rows.contains(r) && cache.sources.contains_key(&r.0))
            .collect();
        cache.rows = drawn;
        let mut cache_atlas = SpriteAtlasBuilder::default();
        cache.index = decode_team_rows(
            team,
            &cache.sources,
            cache.rows.iter().copied(),
            &mut cache_atlas,
        );
        let atlas = cache_atlas.build_atlas(device, queue, layout);
        info!(
            "Team colours: {} rows taken after the map load drawn, {} unique sprite images ({} frames) in a {}x{}x{} px texture",
            cache.rows.len(),
            cache_atlas.images.len(),
            atlas.frame_count(),
            atlas.width,
            atlas.height,
            atlas.layers
        );
        self.team_cache_atlas = Some(atlas);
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
            set,
            atlas,
            team_cache_atlas: None,
        }
    }
}

impl SpriteSet {
    /// Decode every sprite the map needs (`mesh_tag`, its connectors, the interface's
    /// collection) and work out the visuals that index them. The images and frames come back in
    /// the builder: the client uploads them as its atlas, the V4 keeps them as they are.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build(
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
    ) -> (Self, SpriteAtlasBuilder) {
        let bounds_tags = |group: [u8; 4], id: FourCC| {
            let from = |a: &TagArchive| {
                a.find_tag_by_id(FourCC::new(group), id)
                    .and_then(|e| a.get_tag_data(e).ok())
            };
            large_archive
                .filter(|_| &group == b".256")
                .and_then(from)
                .or_else(|| from(small_archive))
        };
        let mut object_bounds =
            object_bounds::SequenceBoundsTable::new(mesh_tag, &bounds_tags, mons_postprocess);
        let mut atlas_builder = SpriteAtlasBuilder::default();
        let mut unit_visuals: BTreeMap<FourCC, UnitSpriteVisual> = BTreeMap::new();
        let mut coll_cache: BTreeMap<FourCC, Option<std::sync::Arc<CollectionTag>>> =
            BTreeMap::new();

        let mut get_collection = |coll_tag: FourCC| -> Option<std::sync::Arc<CollectionTag>> {
            if let Some(cached) = coll_cache.get(&coll_tag) {
                return cached.clone();
            }
            let coll = crate::map_load::find_tag_data(
                small_archive,
                large_archive,
                *b".256",
                coll_tag,
                true,
            )
            .and_then(|d| match CollectionTag::from_bytes(&d) {
                Ok(c) => Some(c),
                Err(e) => {
                    warn!("Collection '{coll_tag}' failed to parse: {e}");
                    None
                }
            })
            .map(std::sync::Arc::new);
            coll_cache.insert(coll_tag, coll.clone());
            coll
        };

        let mut scenery_visuals: BTreeMap<FourCC, scenery::SceneryVisual> = BTreeMap::new();
        let mut scenery_cores: BTreeMap<FourCC, media::CoreRef> = BTreeMap::new();
        let mut unit_cores: BTreeMap<FourCC, media::CoreRef> = BTreeMap::new();
        let mut scenery_core_ids: BTreeMap<FourCC, FourCC> = BTreeMap::new();
        let mut scenery_collections: BTreeMap<FourCC, FourCC> = BTreeMap::new();
        let mut unit_core_ids: BTreeMap<FourCC, FourCC> = BTreeMap::new();
        let mut unit_collections: BTreeMap<FourCC, (FourCC, FourCC)> = BTreeMap::new();
        let mut permutation_sources: Vec<(FourCC, FourCC)> = Vec::new();
        let mut collection_cores: BTreeMap<FourCC, FourCC> = BTreeMap::new();
        let mut death_group_roots: Vec<FourCC> = Vec::new();
        let core_archives: Vec<&TagArchive> = large_archive
            .into_iter()
            .chain(std::iter::once(small_archive))
            .collect();
        let mut core_tints: BTreeMap<FourCC, media::CoreRef> = BTreeMap::new();
        for arch in &core_archives {
            for entry in arch.list_tags() {
                if entry.tag_type == FourCC::new(*b"core")
                    && let Some(core) = media::CoreRef::of_core(&core_archives, entry.tag_id)
                {
                    core_tints.entry(entry.tag_id).or_insert(core);
                }
            }
        }
        for marker in mesh_tag.scenery_markers() {
            let Some(tag_id) = mesh_tag.palette_tag_for_marker(marker) else {
                continue;
            };
            if scenery_visuals.contains_key(&tag_id) {
                continue;
            }
            let Some(scen) = small_archive
                .find_tag_by_id(FourCC::new(*b"scen"), tag_id)
                .and_then(|e| small_archive.get_tag_data(e).ok())
                .and_then(|d| mandrake_tag::SceneryTag::from_bytes(&d).ok())
            else {
                continue;
            };
            let coll_id = scen.resolve_collection_tag(small_archive);
            let Some(coll) = get_collection(coll_id) else {
                continue;
            };
            if let Some(core) = media::CoreRef::of_core(&core_archives, scen.collection_tag) {
                scenery_cores.insert(tag_id, core);
                core_tints.entry(scen.collection_tag).or_insert(core);
            }
            if engine_groups.is_none() {
                collection_cores
                    .entry(coll_id)
                    .or_insert(scen.collection_tag);
            }
            scenery_core_ids.insert(tag_id, scen.collection_tag);
            scenery_collections.insert(tag_id, coll_id);
            permutation_sources.push((scen.collection_tag, coll_id));
            let seq_idx = scen.sequence_index.max(0) as usize;
            let Some(seq) = coll.sequence(seq_idx).cloned() else {
                warn!("Scenery '{tag_id}': sequence {seq_idx} not in collection '{coll_id}'");
                continue;
            };
            let object = scen.object_definition_tag().and_then(|id| {
                let entry = small_archive.find_tag_by_id(FourCC::new(*b"obje"), id)?;
                let data = small_archive.get_tag_data(entry).ok()?;
                mandrake_tag::ObjectDefinition::from_bytes(id, &data).ok()
            });
            if object.is_none() {
                warn!(
                    "Scenery '{}': obje '{:?}' not found; using object scale 1.0",
                    tag_id,
                    scen.object_definition_tag()
                );
            }
            let frames = sequence_frame_visuals_into(
                coll_id,
                &coll,
                &seq,
                selection::OBJECT_SCALE_ONE as u16,
                &mut atlas_builder,
            );
            if let Some(f) = seq.bitmap_index(0, 0).and_then(|b| coll.frame(b)) {
                let [w, h] = object_bitmap_world_size(
                    f,
                    &seq,
                    coll.pixels_to_world,
                    selection::OBJECT_SCALE_ONE as u16,
                );
                debug!(
                    "Scenery '{}' ({}, seq {}: {} frames x {} views, flags {:#x}): obje {:?} scale \
                     {:#x}+{:#x}, frame 0 {}x{} px -> {:.3}x{:.3} cells at scale 1.0",
                    tag_id,
                    coll_id,
                    seq_idx,
                    seq.frames_per_view,
                    seq.num_views,
                    seq.flags,
                    object.map(|d| d.tag_id),
                    object.map_or(0, |d| d.scale),
                    object.map_or(0, |d| d.scale_delta),
                    f.width,
                    f.height,
                    w,
                    h,
                );
            }
            let base_scale = object.map_or(selection::OBJECT_SCALE_ONE as u16, |d| d.scale);
            let remains = usize::try_from(scen.destroyed_sequence_index)
                .ok()
                .and_then(|index| {
                    let Some(seq) = coll.sequence(index).cloned() else {
                        warn!("Scenery '{tag_id}': remains {index} not in collection '{coll_id}'");
                        return None;
                    };
                    let frames = sequence_frame_visuals_into(
                        coll_id,
                        &coll,
                        &seq,
                        selection::OBJECT_SCALE_ONE as u16,
                        &mut atlas_builder,
                    );
                    Some(Box::new(scenery::SceneryVisual {
                        object_bounds: object_bounds.world_bounds(
                            coll_id,
                            index,
                            seq.bounds.world(),
                        ),
                        sequence: seq,
                        frames,
                        base_scale,
                        scen_flags: scen.flags,
                        sequence_index: index as i16,
                        remains: None,
                    }))
                });
            scenery_visuals.insert(
                tag_id,
                scenery::SceneryVisual {
                    object_bounds: object_bounds.world_bounds(coll_id, seq_idx, seq.bounds.world()),
                    sequence: seq,
                    frames,
                    base_scale,
                    scen_flags: scen.flags,
                    sequence_index: seq_idx as i16,
                    remains,
                },
            );
        }

        let (unit_archetypes, morph_mons_targets, artifact_attack_sequences) =
            collect_unit_archetypes_and_morphs(mesh_tag, engine_groups);

        for arch in unit_archetypes {
            if unit_visuals.contains_key(&arch) {
                continue;
            }

            let unit = small_archive
                .find_tag_by_id(FourCC::new(*b"unit"), arch)
                .or_else(|| small_archive.find_tag(FourCC::new(*b"unit"), arch.as_str()))
                .and_then(|e| mandrake_tag::UnitTag::from_archive(small_archive, e).ok());

            let Some(unit) = unit else {
                continue;
            };
            if let Some(core) = media::CoreRef::of_core(&core_archives, unit.collection_ref_tag) {
                unit_cores.insert(arch, core);
            }
            let Some(coll) = get_collection(unit.animation_collection) else {
                continue;
            };
            unit_core_ids.insert(arch, unit.collection_ref_tag);
            unit_collections.insert(arch, (unit.collection_ref_tag, unit.animation_collection));
            permutation_sources.push((unit.collection_ref_tag, unit.animation_collection));
            let mons = small_archive
                .find_tag_by_id(FourCC::new(*b"mons"), unit.monster_tag_id)
                .and_then(|e| small_archive.get_tag_data(e).ok());
            let mut visual = UnitSpriteVisual {
                object: unit.object_tag.and_then(|id| {
                    let entry = small_archive.find_tag_by_id(FourCC::new(*b"obje"), id)?;
                    let data = small_archive.get_tag_data(entry).ok()?;
                    mandrake_tag::ObjectDefinition::from_bytes(id, &data).ok()
                }),
                definition: mons.as_deref().map_or((0, 0), mons_flags_and_class),
                ..Default::default()
            };
            let object_scale = visual
                .object
                .map_or(selection::OBJECT_SCALE_ONE as u16, |d| d.scale);
            let mut morph_sequences: Vec<usize> = Vec::new();
            let own_mons_coll = mons.as_deref().and_then(|d| raw_tag_ref(d, 4));
            let mons_collection = |mons_id: FourCC| {
                small_archive
                    .find_tag_by_id(FourCC::new(*b"mons"), mons_id)
                    .and_then(|e| small_archive.get_tag_data(e).ok())
                    .and_then(|d| raw_tag_ref(&d, 4))
            };
            let mut matching_mons: Vec<(FourCC, Option<FourCC>)> =
                vec![(unit.monster_tag_id, own_mons_coll)];
            for m in &morph_mons_targets {
                if !artifact_carrier_matches(
                    m.carrier,
                    m.same_collection,
                    unit.monster_tag_id,
                    own_mons_coll,
                    &mons_collection,
                ) {
                    continue;
                }
                let Some(morphed_bytes) = small_archive
                    .find_tag_by_id(FourCC::new(*b"mons"), m.target)
                    .and_then(|e| small_archive.get_tag_data(e).ok())
                else {
                    continue;
                };
                matching_mons.push((m.target, raw_tag_ref(&morphed_bytes, 4)));
                let Ok(morphed) = mandrake_tag::UnitTag::from_mons_bytes(&morphed_bytes) else {
                    continue;
                };
                for slot in (0..mandrake_tag::MONSTER_SEQUENCE_SLOTS).map(MonsterSequenceSlot) {
                    morph_sequences.extend(morphed.sequence_for(slot));
                }
                morph_sequences.extend(morphed.attack_sequences());
                death_group_roots.extend(morphed.death_groups.iter().flatten().copied());
            }
            let artifact_sequences = matching_artifact_attack_sequences(
                &artifact_attack_sequences,
                &matching_mons,
                &mons_collection,
            );
            let slot_sequences = (0..mandrake_tag::MONSTER_SEQUENCE_SLOTS)
                .map(MonsterSequenceSlot)
                .map(|slot| (Some(slot), unit.sequence_for(slot)))
                .chain(unit.attack_sequences().into_iter().map(|i| (None, Some(i))))
                .chain(morph_sequences.into_iter().map(|i| (None, Some(i))))
                .chain(artifact_sequences.into_iter().map(|i| (None, Some(i))));
            for (slot, seq_idx) in slot_sequences {
                let Some(seq_idx) = seq_idx.filter(|&i| coll.sequence(i).is_some()) else {
                    continue;
                };
                if let Some(slot) = slot {
                    visual.slots[slot.0] = Some(seq_idx);
                }
                if visual.sequences.contains_key(&seq_idx) {
                    continue;
                }
                let seq = coll.sequence(seq_idx).expect("checked above").clone();
                let frames = sequence_frame_visuals_into(
                    unit.animation_collection,
                    &coll,
                    &seq,
                    object_scale,
                    &mut atlas_builder,
                );
                visual
                    .instance_flags
                    .insert(seq_idx, sequence_instance_flags(&coll, seq_idx, &seq));
                visual.sequences.insert(
                    seq_idx,
                    SequenceVisual {
                        object_bounds: object_bounds.world_bounds(
                            unit.animation_collection,
                            seq_idx,
                            seq.bounds.world(),
                        ),
                        sequence: seq,
                        frames,
                    },
                );
            }
            if engine_groups.is_none() {
                collection_cores
                    .entry(unit.animation_collection)
                    .or_insert(unit.collection_ref_tag);
            }
            if let Some(core) = media::CoreRef::of_core(&core_archives, unit.collection_ref_tag) {
                core_tints.entry(unit.collection_ref_tag).or_insert(core);
            }
            death_group_roots.extend(unit.death_groups.iter().flatten().copied());
            if visual.is_empty() {
                warn!(
                    "Unit '{}' has no loadable standing/moving sequence in collection '{}'",
                    arch, unit.animation_collection
                );
            } else {
                unit_visuals.insert(arch, visual);
            }
        }

        let mut corpse_sprites = corpse::load_corpse_sprites(
            small_archive,
            &death_group_roots,
            engine_groups,
            &mut object_bounds,
            &mut get_collection,
            &mut atlas_builder,
        );
        for (arch, visual) in &unit_visuals {
            let Some(&(_, coll_id)) = unit_collections.get(arch) else {
                continue;
            };
            let Some(coll) = get_collection(coll_id) else {
                continue;
            };
            for &index in visual.sequences.keys() {
                let Ok(sequence) = u8::try_from(index) else {
                    continue;
                };
                corpse_sprites.insert_sequence(
                    coll_id,
                    &coll,
                    sequence,
                    &mut object_bounds,
                    &mut atlas_builder,
                );
            }
        }

        let mut connector_visual = None;
        if let Some(conn_id) = connectors.connector_tag
            && !connectors.connectors.is_empty()
        {
            let definition = small_archive
                .find_tag_by_id(FourCC::new(*b"conn"), conn_id)
                .and_then(|e| small_archive.get_tag_data(e).ok())
                .and_then(|d| ConnectorTag::from_bytes(&d).ok());
            match definition {
                Some(definition) => {
                    let coll_id = definition.resolve_collection_tag(small_archive);
                    let seq_idx = definition.sequence_index.max(0) as usize;
                    let frame = get_collection(coll_id).and_then(|coll| {
                        let f = coll.sequence_frame(seq_idx, 0, 0)?;
                        let img = image::RgbaImage::from_raw(
                            f.width.max(1) as u32,
                            f.height.max(1) as u32,
                            sprite_texels(f, coll.palette(), &coll.color_table),
                        )?;
                        let scale = coll.sequence(seq_idx)?.bounds.world_units_per_pixel_fixed();
                        let rect = mandrake_view::connector::instance_rect_vertical(
                            f.offset_y, f.height, scale,
                        );
                        Some((img, (f.offset_x, f.offset_y), rect))
                    });
                    if let Some((img, offset, rect)) = frame {
                        let frame_index = atlas_builder.push_unique_frame(img, offset);
                        connector_visual = Some(ConnectorVisual {
                            definition,
                            rect,
                            frame_index,
                        });
                    } else {
                        warn!(
                            "Connector '{}' collection '{}' sequence {} not found; wires not rendered",
                            conn_id, coll_id, seq_idx
                        );
                    }
                }
                None => warn!("Connector tag '{}' not found in archive", conn_id),
            }
        }

        let mut marker_sprites = BTreeMap::new();
        if let Some(coll) = interface_collection {
            for seq_idx in move_marker::MARKER_SEQUENCES {
                let Some(seq) = coll.sequence(seq_idx as usize) else {
                    warn!("Interface collection: no marker sequence {seq_idx}");
                    continue;
                };
                let Some(f) = seq.bitmap_index(0, 0).and_then(|b| coll.frame(b)) else {
                    continue;
                };
                let rgba = sprite_texels(f, coll.palette(), &coll.color_table);
                let Some(img) =
                    image::RgbaImage::from_raw(f.width.max(1) as u32, f.height.max(1) as u32, rgba)
                else {
                    continue;
                };
                let atlas_index = atlas_builder.push_unique_frame(img, (f.offset_x, f.offset_y));
                marker_sprites.insert(
                    seq_idx,
                    move_marker::MarkerSprite {
                        atlas_index,
                        world_size: object_bitmap_world_size(
                            f,
                            seq,
                            coll.pixels_to_world,
                            selection::OBJECT_SCALE_ONE as u16,
                        ),
                    },
                );
            }
        } else {
            warn!("Interface collection not loaded; no move markers");
        }

        let mut particle_visual = particle_tags(small_archive, large_archive, mesh_tag).and_then(
            |(definition, collection)| {
                let coll = get_collection(collection)?;
                let index = usize::try_from(definition.sequence).ok()?;
                let seq = coll.sequence(index)?.clone();
                let frames = sequence_frame_visuals_into(
                    collection,
                    &coll,
                    &seq,
                    mandrake_view::selection::OBJECT_SCALE_ONE as u16,
                    &mut atlas_builder,
                );
                let flags = sequence_instance_flags(&coll, index, &seq);
                let bounds = seq.bounds.world();
                Some((
                    SequenceVisual {
                        sequence: seq,
                        frames,
                        object_bounds: bounds,
                    },
                    flags,
                    definition.scale,
                    media::CoreRef::of_core(&core_archives, definition.collection_reference)
                        .unwrap_or_default(),
                ))
            },
        );

        let mut local_visuals = Vec::new();
        let mut lightning = lightning_draw::LightningDraw::default();
        let mut mesh_effect_sprites = crate::mesh_effect_sprites::MeshEffectSprites::default();
        let mut non_scenery_only_cores: HashSet<FourCC> = unit_core_ids.values().copied().collect();
        if let Some(groups) = engine_groups {
            let tag = local_projectile_tags(small_archive, large_archive);
            let (media_effect, splashes) =
                ambient_local_sources(small_archive, large_archive, mesh_tag);
            let ambient: Vec<FourCC> = media_effect
                .map(|(s, _)| s)
                .into_iter()
                .chain(splashes)
                .map(|s| s.group)
                .chain(fire_local_groups(&tag, mesh_tag))
                .chain(marker_local_groups(mesh_tag))
                .collect();
            let (_, sources) =
                projectile_local::LocalProjectiles::for_map(groups.catalog(), &ambient, &tag, 0);
            let (draw, lightning_sources) =
                lightning_draw::LightningDraw::for_catalog(groups.catalog(), &tag);
            lightning = draw;
            let (rings, ring_sources) =
                crate::mesh_effect_sprites::MeshEffectSprites::for_catalog(groups.catalog(), &tag);
            mesh_effect_sprites = rings;
            for source in sources
                .into_iter()
                .chain(lightning_sources)
                .chain(ring_sources)
            {
                let Some(coll) = get_collection(source.collection) else {
                    continue;
                };
                non_scenery_only_cores.insert(source.reference);
                permutation_sources.push((source.reference, source.collection));
                if let Some(stain) =
                    corpse::StainSequence::from_collection(&coll, source.stain_sequence as usize)
                        .filter(|_| source.stain_sequence >= 0)
                {
                    corpse_sprites
                        .stains
                        .insert((source.collection, source.stain_sequence), stain);
                }
                let index = usize::from(source.sequence);
                let Some(seq) = coll.sequence(index).cloned() else {
                    continue;
                };
                mesh_effect_sprites.set_timing(
                    (source.reference, source.sequence),
                    seq.frames_per_view,
                    seq.ticks_per_frame,
                );
                let frames = sequence_frame_visuals_into(
                    source.collection,
                    &coll,
                    &seq,
                    mandrake_view::selection::OBJECT_SCALE_ONE as u16,
                    &mut atlas_builder,
                );
                let flags = sequence_instance_flags(&coll, index, &seq);
                let bounds = seq.bounds.world();
                local_visuals.push((
                    source,
                    SequenceVisual {
                        sequence: seq,
                        frames,
                        object_bounds: bounds,
                    },
                    flags,
                ));
            }
            for (&coll_id, &owner) in &groups.catalog().collection_table0 {
                if let mandrake_sim::projectile_groups::CollectionTable0::Core(core_id) = owner {
                    collection_cores.insert(coll_id, core_id);
                    permutation_sources.push((core_id, coll_id));
                }
            }
        }

        let (detail_of, hd_size_ratios) = if hd_sprites {
            substitute_hd_sprites(
                small_archive,
                large_archive,
                hd_sprite_packs,
                &mut get_collection,
                &mut atlas_builder,
            )
        } else {
            (BTreeMap::new(), BTreeMap::new())
        };
        if !hd_size_ratios.is_empty() {
            for visual in scenery_visuals.values_mut() {
                apply_hd_size_ratios(&mut visual.frames, &hd_size_ratios);
                if let Some(remains) = visual.remains.as_deref_mut() {
                    apply_hd_size_ratios(&mut remains.frames, &hd_size_ratios);
                }
            }
            for visual in unit_visuals.values_mut() {
                for seq in visual.sequences.values_mut() {
                    apply_hd_size_ratios(&mut seq.frames, &hd_size_ratios);
                }
            }
            for seq in corpse_sprites.sequences.values_mut() {
                apply_hd_size_ratios(&mut seq.frames, &hd_size_ratios);
            }
            if let Some((visual, _, _, _)) = &mut particle_visual {
                apply_hd_size_ratios(&mut visual.frames, &hd_size_ratios);
            }
            for (_, visual, _) in &mut local_visuals {
                apply_hd_size_ratios(&mut visual.frames, &hd_size_ratios);
            }
        }

        let flag_source = team_colours.flags.as_ref().and_then(|f| {
            let core = *scenery_core_ids.get(&f.scenery)?;
            let coll = *scenery_collections.get(&f.scenery)?;
            Some((f, core, coll))
        });
        let flag_scenery: std::collections::BTreeSet<FourCC> = flag_source
            .map(|(_, _, coll)| {
                scenery_collections
                    .iter()
                    .filter(|&(_, &c)| c == coll)
                    .map(|(&scen, _)| scen)
                    .collect()
            })
            .unwrap_or_default();
        if let Some((_, core, _)) = flag_source {
            non_scenery_only_cores.insert(core);
        }
        for scen in &flag_scenery {
            if let Some(&core) = scenery_core_ids.get(scen) {
                non_scenery_only_cores.insert(core);
            }
        }

        let table0_cores: HashSet<FourCC> = collection_cores.values().copied().collect();
        let drawn_permutations: BTreeMap<FourCC, &std::collections::BTreeSet<usize>> = team_colours
            .base_permutations
            .iter()
            .filter_map(|(unit, set)| Some((*unit_core_ids.get(unit)?, set)))
            .collect();
        let scenery_permutations = engine_groups
            .map(|g| {
                scenery_only_core_permutations(
                    g.scenery(),
                    |marker_idx| {
                        mesh_tag
                            .markers
                            .get(marker_idx)
                            .and_then(|m| mesh_tag.palette_tag_for_marker(m))
                    },
                    &scenery_core_ids,
                    &non_scenery_only_cores,
                )
            })
            .unwrap_or_default();
        let permuted_atlas = decode_permuted_sprites_into(
            &permutation_sources,
            &|core, p| {
                (p == 0 && table0_cores.contains(&core))
                    || drawn_permutations
                        .get(&core)
                        .map(|s| s.contains(&p))
                        .or_else(|| scenery_permutations.get(&core).map(|s| s.contains(&p)))
                        .unwrap_or(true)
            },
            &core_archives,
            &mut get_collection,
            &detail_of,
            &mut atlas_builder,
        );

        let flag_atlas = flag_source
            .map(|(tables, core, coll)| {
                decode_flag_tables(
                    tables,
                    core,
                    coll,
                    &core_archives,
                    &mut get_collection,
                    &detail_of,
                    &mut atlas_builder,
                )
            })
            .unwrap_or_default();

        let unit_sprites: BTreeMap<FourCC, std::collections::BTreeSet<usize>> = unit_visuals
            .iter()
            .map(|(&arch, v)| {
                let sprites = v
                    .sequences
                    .values()
                    .flat_map(|s| &s.frames)
                    .flat_map(|f| f.views.iter().flatten())
                    .map(|view| view.atlas_index)
                    .collect();
                (arch, sprites)
            })
            .collect();
        let team_sources = team_unit_sprites(
            team_colours,
            &unit_collections,
            &unit_sprites,
            &core_archives,
            &mut get_collection,
            &detail_of,
            &atlas_builder.atlas_of,
        );
        let team_rows: std::collections::BTreeSet<(FourCC, i16)> =
            team_colours.monsters.values().copied().collect();
        let images_before = atlas_builder.images.len();
        let team_atlas = decode_team_rows(
            team_colours,
            &team_sources,
            team_rows.iter().copied(),
            &mut atlas_builder,
        );
        info!(
            "Team colours: {} unique sprite images for {} (unit, player, base) draws of {} rows",
            atlas_builder.images.len() - images_before,
            team_atlas.len(),
            team_colours.rows.len()
        );

        // Anchors depend only on each frame's image size and offset, which the upload keeps.
        let frame_table = atlas_builder.frame_table();
        let mut local_projectile_sprites = projectile_local::LocalSprites::default();
        for (source, visual, flags) in &local_visuals {
            let frames = visual.frames.len().max(1);
            local_projectile_sprites.add(
                (source.reference, source.sequence),
                visual,
                source.core,
                frame_flags(flags, frames),
                |index| atlas_anchor(&frame_table, index),
            );
        }
        let particle_sprites = particle_visual.map(|(visual, flags, scale, core)| {
            let frames = visual.frames.len().max(1);
            particles::ParticleSprites::new(
                &visual,
                frame_flags(&flags, frames),
                scale,
                core,
                |index| atlas_anchor(&frame_table, index),
            )
        });
        let velocity_aligned_unit_sequences =
            collect_velocity_aligned_unit_sequences(&unit_visuals);
        let permuted_cores: HashSet<FourCC> = permuted_atlas.keys().map(|&(c, _, _)| c).collect();

        let set = Self {
            scenery_visuals,
            scenery_objects: scenery::SceneryObjects::default(),
            dynamic_scenery: std::cell::RefCell::new(None),
            drawn_world_cache: std::cell::RefCell::new(None),
            unit_visuals,
            velocity_aligned_unit_sequences,
            connector_visual,
            interface_colors: None,
            scenery_cores: scenery_cores.into_iter().collect(),
            unit_cores: unit_cores.into_iter().collect(),
            unit_media: Default::default(),
            placed_monster_flags: placed_monster_flags(mesh_tag),
            permuted_atlas: permuted_atlas.into_iter().collect(),
            permuted_cores,
            team_atlas: team_atlas.into_iter().collect(),
            team_rows: team_rows.into_iter().collect(),
            flag_atlas: flag_atlas.into_iter().collect(),
            flag_core: flag_source.map(|(_, core, _)| core),
            flag_scenery: flag_scenery.into_iter().collect(),
            team_cache: TeamSpriteCache {
                sources: team_sources,
                ..Default::default()
            },
            scenery_core_ids: scenery_core_ids.into_iter().collect(),
            unit_core_ids: unit_core_ids.into_iter().collect(),
            collection_cores: collection_cores.into_iter().collect(),
            core_tints: core_tints.into_iter().collect(),
            corpse_sprites,
            particle_sprites,
            local_projectile_sprites,
            lightning,
            mesh_effect_sprites,
            projfx_log: None,
            marker_sprites,
        };
        (set, atlas_builder)
    }
}

impl ClientSpriteManager {
    pub(crate) fn marker_billboards(
        &self,
        sprites: &move_marker::LocalSprites,
        now: i32,
        sim: &Simulation,
    ) -> Vec<BillboardInstance> {
        move_marker::marker_billboards(
            sprites,
            now,
            sim,
            |seq| self.marker_sprites.get(&seq).copied(),
            |v, position| {
                self.atlas.create_instance_with_world_size(
                    v.atlas_index,
                    position,
                    v.world_size,
                    false,
                )
            },
        )
    }
    #[cfg(test)]
    pub(crate) fn for_unit_test(
        atlas: TextureAtlas,
        unit_visuals: BTreeMap<FourCC, UnitSpriteVisual>,
    ) -> Self {
        let velocity_aligned_unit_sequences =
            collect_velocity_aligned_unit_sequences(&unit_visuals);
        let set = SpriteSet {
            scenery_visuals: BTreeMap::new(),
            scenery_objects: scenery::SceneryObjects::default(),
            dynamic_scenery: std::cell::RefCell::new(None),
            drawn_world_cache: std::cell::RefCell::new(None),
            unit_visuals,
            velocity_aligned_unit_sequences,
            connector_visual: None,
            interface_colors: None,
            scenery_cores: HashMap::new(),
            unit_cores: HashMap::new(),
            unit_media: Default::default(),
            placed_monster_flags: BTreeMap::new(),
            permuted_atlas: HashMap::new(),
            permuted_cores: HashSet::new(),
            team_atlas: HashMap::new(),
            team_rows: HashSet::new(),
            flag_atlas: HashMap::new(),
            flag_core: None,
            flag_scenery: HashSet::new(),
            team_cache: TeamSpriteCache::default(),
            scenery_core_ids: HashMap::new(),
            unit_core_ids: HashMap::new(),
            collection_cores: HashMap::new(),
            core_tints: HashMap::new(),
            corpse_sprites: corpse::CorpseSprites::default(),
            particle_sprites: None,
            local_projectile_sprites: projectile_local::LocalSprites::default(),
            lightning: lightning_draw::LightningDraw::default(),
            mesh_effect_sprites: crate::mesh_effect_sprites::MeshEffectSprites::default(),
            projfx_log: None,
            marker_sprites: BTreeMap::new(),
        };
        Self {
            set,
            atlas,
            team_cache_atlas: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn insert_test_permutation(
        &mut self,
        core: FourCC,
        base: usize,
        permutation: usize,
        target: usize,
    ) {
        self.permuted_atlas
            .insert((core, base, permutation), target);
        self.permuted_cores.insert(core);
    }
}

fn collect_velocity_aligned_unit_sequences(
    unit_visuals: &BTreeMap<FourCC, UnitSpriteVisual>,
) -> std::collections::HashSet<(FourCC, u8)> {
    let mut set = std::collections::HashSet::new();
    for (&arch, visual) in unit_visuals {
        for (&seq, flags) in &visual.instance_flags {
            if let Ok(seq_u8) = u8::try_from(seq)
                && flags
                    .iter()
                    .any(|&f| f & mandrake_tag::collection::INSTANCE_FLAG_VELOCITY_ALIGNED != 0)
            {
                set.insert((arch, seq_u8));
            }
        }
    }
    set
}

pub(crate) fn sequence_instance_flags(
    coll: &CollectionTag,
    sequence_index: usize,
    seq: &mandrake_tag::CollectionSequence,
) -> Vec<u32> {
    (0..usize::from(seq.num_views))
        .flat_map(|v| (0..usize::from(seq.frames_per_view)).map(move |f| (v, f)))
        .map(|(v, f)| coll.instance_flags(sequence_index, v, f))
        .collect()
}

pub(crate) fn atlas_anchor(atlas: &dyn SpriteFrames, index: usize) -> [f32; 2] {
    atlas
        .create_instance_with_world_size(index, [0.0; 3], [1.0; 2], false)
        .map_or([0.0; 2], |i| i.anchor)
}

pub(crate) fn frame_flags(flags: &[u32], frames: usize) -> impl Fn(usize, usize) -> u32 + '_ {
    move |view, frame| flags.get(view * frames + frame).copied().unwrap_or(0)
}

fn hd_registration_offset(
    bound: &BoundDetailCollection,
    bitmap_idx: usize,
    f: &mandrake_tag::BitmapFrame,
    hd_w: u16,
    hd_h: u16,
) -> (i16, i16) {
    if let Some(bref) = bound.bitmap_ref(bitmap_idx) {
        return bref.hd_registration_point(f.offset_x, f.offset_y, f.width, f.height, hd_w, hd_h);
    }
    let ox = (f64::from(f.offset_x) * f64::from(hd_w) / f64::from(f.width.max(1))).round() as i16;
    let oy = (f64::from(f.offset_y) * f64::from(hd_h) / f64::from(f.height.max(1))).round() as i16;
    (ox, oy)
}

fn apply_hd_size_ratios(frames: &mut [FrameVisual], ratios: &BTreeMap<usize, [f32; 2]>) {
    for frame in frames {
        for view in frame.views.iter_mut().flatten() {
            if let Some(&[rx, ry]) = ratios.get(&view.atlas_index) {
                view.world_size[0] *= rx;
                view.world_size[1] *= ry;
            }
        }
    }
}

fn find_detail_collection(
    small_archive: &TagArchive,
    large_archive: Option<&TagArchive>,
    hd_sprite_packs: &[Arc<TagArchive>],
    coll_id: FourCC,
    coll: &CollectionTag,
) -> Option<Arc<BoundDetailCollection>> {
    let d256 = FourCC::new(*b"d256");
    let mut candidates = Vec::new();
    for archive in hd_sprite_packs
        .iter()
        .map(Arc::as_ref)
        .chain(std::iter::once(small_archive))
        .chain(large_archive)
    {
        for entry in archive.find_tags_by_subgroup(d256, coll_id) {
            if let Ok(bytes) = archive.get_tag_data(entry)
                && let Ok(detail) = DetailCollection::from_bytes(&bytes)
            {
                candidates.push(detail);
            }
        }
    }
    if candidates.is_empty() {
        return None;
    }
    let c_bytes =
        crate::map_load::find_tag_data(small_archive, large_archive, *b".256", coll_id, true)?;
    BoundDetailCollection::bind_many(&candidates, coll, &c_bytes).map(Arc::new)
}

#[derive(Clone, Debug)]
struct ArcSliceKey<T>(Arc<[T]>);

impl<T> PartialEq for ArcSliceKey<T> {
    fn eq(&self, other: &Self) -> bool {
        if self.0.is_empty() && other.0.is_empty() {
            true
        } else {
            Arc::ptr_eq(&self.0, &other.0)
        }
    }
}

impl<T> Eq for ArcSliceKey<T> {}

impl<T> std::hash::Hash for ArcSliceKey<T> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        if self.0.is_empty() {
            0usize.hash(state);
        } else {
            (self.0.as_ptr() as usize).hash(state);
            self.0.len().hash(state);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct BitmapPixelKey {
    coll_id: FourCC,
    pixels: ArcSliceKey<u8>,
    wide_pixels: ArcSliceKey<u16>,
    width: u16,
    height: u16,
    flags: u16,
}

impl BitmapPixelKey {
    fn of(coll_id: FourCC, f: &mandrake_tag::BitmapFrame) -> Self {
        Self {
            coll_id,
            pixels: ArcSliceKey(Arc::clone(&f.pixels)),
            wide_pixels: ArcSliceKey(Arc::clone(&f.wide_pixels)),
            width: f.width,
            height: f.height,
            flags: f.flags,
        }
    }
}

type PaletteMask = [u64; 4];

fn used_palette_mask(f: &mandrake_tag::BitmapFrame) -> PaletteMask {
    let mut mask = [0u64; 4];
    let total = usize::from(f.width) * usize::from(f.height);
    for &px in f.pixels.iter().take(total) {
        if px != 0 {
            mask[usize::from(px >> 6)] |= 1u64 << (px & 63);
        }
    }
    mask
}

fn palette_entry(palette: &[[u8; 4]], idx: usize) -> [u8; 4] {
    let b = idx as u8;
    palette.get(idx).copied().unwrap_or([b, b, b, 255])
}

fn palette_diff_mask(a: &[[u8; 4]], b: &[[u8; 4]]) -> PaletteMask {
    let mut mask = [0u64; 4];
    for i in 1..256 {
        if palette_entry(a, i) != palette_entry(b, i) {
            mask[i >> 6] |= 1u64 << (i & 63);
        }
    }
    mask
}

fn masks_disjoint(a: PaletteMask, b: PaletteMask) -> bool {
    (a[0] & b[0]) | (a[1] & b[1]) | (a[2] & b[2]) | (a[3] & b[3]) == 0
}

fn effective_palette_colors(palette: &[[u8; 4]], mask: PaletteMask) -> Box<[[u8; 4]]> {
    let count: usize = mask.iter().map(|w| w.count_ones() as usize).sum();
    let mut colors = Vec::with_capacity(count);
    for (chunk, &word) in mask.iter().enumerate() {
        let mut w = word;
        let base = chunk << 6;
        while w != 0 {
            let bit = w.trailing_zeros() as usize;
            colors.push(palette_entry(palette, base + bit));
            w &= w - 1;
        }
    }
    colors.into_boxed_slice()
}

fn scenery_only_core_permutations(
    scenery: &[mandrake_sim::engine_rng::EngineScenery],
    marker_scen_tag: impl Fn(usize) -> Option<FourCC>,
    scenery_core_ids: &BTreeMap<FourCC, FourCC>,
    non_scenery_only_cores: &HashSet<FourCC>,
) -> BTreeMap<FourCC, std::collections::BTreeSet<usize>> {
    if scenery.is_empty() {
        return BTreeMap::new();
    }
    let mut allowed: BTreeMap<FourCC, std::collections::BTreeSet<usize>> = scenery_core_ids
        .values()
        .copied()
        .filter(|core| !non_scenery_only_cores.contains(core))
        .map(|core| (core, std::collections::BTreeSet::new()))
        .collect();
    if allowed.is_empty() {
        return allowed;
    }
    for s in scenery {
        if s.deleted {
            continue;
        }
        let Some(scen_tag) = marker_scen_tag(s.marker) else {
            continue;
        };
        let Some(&core_id) = scenery_core_ids.get(&scen_tag) else {
            continue;
        };
        if let Some(set) = allowed.get_mut(&core_id)
            && let Ok(p) = usize::try_from(s.object.permutation)
        {
            set.insert(p);
        }
    }
    allowed
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum PaletteImageKey {
    Indexed {
        pixel: BitmapPixelKey,
        colors: Box<[[u8; 4]]>,
    },
    Wide {
        pixel: BitmapPixelKey,
        palette: Arc<[[u8; 4]]>,
    },
    Hd {
        coll_id: FourCC,
        bitmap: usize,
        palette: Arc<[[u8; 4]]>,
    },
}

#[derive(Default)]
pub(crate) struct SpriteAtlasBuilder {
    pub(crate) images: Vec<image::RgbaImage>,
    pub(crate) frame_refs: Vec<AtlasFrameRef>,
    base_pixel_images: HashMap<BitmapPixelKey, usize>,
    pixel_used_masks: HashMap<BitmapPixelKey, PaletteMask>,
    palette_images: HashMap<PaletteImageKey, usize>,
    frame_by_image_offset: HashMap<(usize, i16, i16), usize>,
    pub(crate) atlas_of: BTreeMap<(FourCC, usize), usize>,
}

impl SpriteAtlasBuilder {
    fn used_mask_for(
        &mut self,
        pixel_key: &BitmapPixelKey,
        f: &mandrake_tag::BitmapFrame,
    ) -> PaletteMask {
        if let Some(&mask) = self.pixel_used_masks.get(pixel_key) {
            return mask;
        }
        let mask = used_palette_mask(f);
        self.pixel_used_masks.insert(pixel_key.clone(), mask);
        mask
    }

    fn intern_frame(&mut self, image_index: usize, offset_x: i16, offset_y: i16) -> usize {
        if let Some(&frame_idx) = self
            .frame_by_image_offset
            .get(&(image_index, offset_x, offset_y))
        {
            return frame_idx;
        }
        let frame_idx = self.frame_refs.len();
        self.frame_refs.push(AtlasFrameRef {
            image_index,
            offset_x,
            offset_y,
        });
        self.frame_by_image_offset
            .insert((image_index, offset_x, offset_y), frame_idx);
        frame_idx
    }

    pub(crate) fn push_unique_frame(&mut self, img: image::RgbaImage, offset: (i16, i16)) -> usize {
        let image_index = self.images.len();
        self.images.push(img);
        let frame_idx = self.frame_refs.len();
        self.frame_refs.push(AtlasFrameRef {
            image_index,
            offset_x: offset.0,
            offset_y: offset.1,
        });
        frame_idx
    }

    fn upload_base(
        &mut self,
        coll_id: FourCC,
        coll: &CollectionTag,
        bitmap_idx: usize,
        f: &mandrake_tag::BitmapFrame,
    ) -> Option<usize> {
        if let Some(&atlas_idx) = self.atlas_of.get(&(coll_id, bitmap_idx)) {
            return Some(atlas_idx);
        }
        let pixel_key = BitmapPixelKey::of(coll_id, f);
        let image_index = match self.base_pixel_images.get(&pixel_key) {
            Some(&img_idx) => img_idx,
            None => {
                let rgba = sprite_texels(f, coll.palette(), &coll.color_table);
                let img = image::RgbaImage::from_raw(
                    f.width.max(1) as u32,
                    f.height.max(1) as u32,
                    rgba,
                )?;
                let img_idx = self.images.len();
                self.images.push(img);
                self.base_pixel_images.insert(pixel_key, img_idx);
                img_idx
            }
        };
        let atlas_idx = self.intern_frame(image_index, f.offset_x, f.offset_y);
        self.atlas_of.insert((coll_id, bitmap_idx), atlas_idx);
        Some(atlas_idx)
    }

    fn decode_paletted(
        &mut self,
        coll_id: FourCC,
        coll: &CollectionTag,
        detail: Option<&BoundDetailCollection>,
        bitmaps: &[(usize, usize)],
        palette: &[[u8; 4]],
        target_colors: &[[u16; 4]],
    ) -> Vec<(usize, usize)> {
        let has_active_hue = target_colors.iter().any(|c| c[3] & 4 == 0);
        if palette == coll.palette.as_slice() && !(detail.is_some() && has_active_hue) {
            return Vec::new();
        }
        let base_diff = palette_diff_mask(palette, coll.palette());
        let palette_key: Arc<[[u8; 4]]> = Arc::from(palette);
        let mut out = Vec::with_capacity(bitmaps.len());
        for &(bitmap, base) in bitmaps {
            let Some(f) = coll
                .frame(bitmap)
                .filter(|f| f.flags & mandrake_tag::BITMAP_FLAG_RAW_COLOR_TABLE == 0)
            else {
                continue;
            };
            let hd_detail = detail.filter(|d| d.has_bitmap(bitmap));
            let (image_index, offset) = if let Some(d) = hd_detail {
                let key = PaletteImageKey::Hd {
                    coll_id,
                    bitmap,
                    palette: Arc::clone(&palette_key),
                };
                if let Some(&img_idx) = self.palette_images.get(&key) {
                    let img = &self.images[img_idx];
                    let off = hd_registration_offset(
                        d,
                        bitmap,
                        f,
                        img.width() as u16,
                        img.height() as u16,
                    );
                    (img_idx, off)
                } else if let Some(hd) =
                    d.decode_for_bitmap(bitmap, &coll.hue_changes, Some(target_colors))
                {
                    let Some(img) = image::RgbaImage::from_raw(
                        u32::from(hd.width),
                        u32::from(hd.height),
                        hd.rgba,
                    ) else {
                        continue;
                    };
                    let off = hd_registration_offset(d, bitmap, f, hd.width, hd.height);
                    let img_idx = self.images.len();
                    self.images.push(img);
                    self.palette_images.insert(key, img_idx);
                    (img_idx, off)
                } else {
                    let Some(img_idx) = self.decode_standard_paletted_image(
                        coll_id,
                        coll,
                        f,
                        palette,
                        &palette_key,
                        base_diff,
                    ) else {
                        continue;
                    };
                    (img_idx, (f.offset_x, f.offset_y))
                }
            } else {
                let Some(img_idx) = self.decode_standard_paletted_image(
                    coll_id,
                    coll,
                    f,
                    palette,
                    &palette_key,
                    base_diff,
                ) else {
                    continue;
                };
                (img_idx, (f.offset_x, f.offset_y))
            };
            let frame_idx = self.intern_frame(image_index, offset.0, offset.1);
            out.push((base, frame_idx));
        }
        out
    }

    fn decode_standard_paletted_image(
        &mut self,
        coll_id: FourCC,
        coll: &CollectionTag,
        f: &mandrake_tag::BitmapFrame,
        palette: &[[u8; 4]],
        palette_key: &Arc<[[u8; 4]]>,
        base_diff: PaletteMask,
    ) -> Option<usize> {
        let pixel_key = BitmapPixelKey::of(coll_id, f);
        if !f.wide_pixels.is_empty() {
            let key = PaletteImageKey::Wide {
                pixel: pixel_key,
                palette: Arc::clone(palette_key),
            };
            if let Some(&img_idx) = self.palette_images.get(&key) {
                return Some(img_idx);
            }
            let img = image::RgbaImage::from_raw(
                f.width.max(1) as u32,
                f.height.max(1) as u32,
                sprite_texels(f, palette, &coll.color_table),
            )?;
            let img_idx = self.images.len();
            self.images.push(img);
            self.palette_images.insert(key, img_idx);
            return Some(img_idx);
        }

        let used_mask = self.used_mask_for(&pixel_key, f);
        if masks_disjoint(used_mask, base_diff) {
            return self.base_pixel_images.get(&pixel_key).copied();
        }

        let key = PaletteImageKey::Indexed {
            pixel: pixel_key,
            colors: effective_palette_colors(palette, used_mask),
        };
        if let Some(&img_idx) = self.palette_images.get(&key) {
            return Some(img_idx);
        }
        let img = image::RgbaImage::from_raw(
            f.width.max(1) as u32,
            f.height.max(1) as u32,
            sprite_texels(f, palette, &coll.color_table),
        )?;
        let img_idx = self.images.len();
        self.images.push(img);
        self.palette_images.insert(key, img_idx);
        Some(img_idx)
    }

    /// Every frame as the atlas will hold it, without texture coordinates: each frame's `layer` is
    /// its own index and its coordinates span the whole of its image.
    pub(crate) fn frame_table(&self) -> Vec<AtlasFrame> {
        self.frame_refs
            .iter()
            .enumerate()
            .map(|(index, f)| {
                let img = &self.images[f.image_index];
                AtlasFrame {
                    index,
                    uv_min: [0.0; 2],
                    uv_max: [1.0; 2],
                    width: img.width().max(1),
                    height: img.height().max(1),
                    offset_x: f.offset_x,
                    offset_y: f.offset_y,
                    layer: index as u32,
                    shard: 0,
                }
            })
            .collect()
    }

    pub(crate) fn build_atlas(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
    ) -> TextureAtlas {
        create_atlas_from_shared_images(device, queue, layout, &self.images, &self.frame_refs)
    }

    pub(crate) fn build_atlas_with_progress(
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

fn substitute_hd_sprites(
    small_archive: &TagArchive,
    large_archive: Option<&TagArchive>,
    hd_sprite_packs: &[Arc<TagArchive>],
    get_collection: &mut dyn FnMut(FourCC) -> Option<Arc<CollectionTag>>,
    atlas: &mut SpriteAtlasBuilder,
) -> (
    BTreeMap<FourCC, Arc<BoundDetailCollection>>,
    BTreeMap<usize, [f32; 2]>,
) {
    let coll_ids: std::collections::BTreeSet<FourCC> =
        atlas.atlas_of.keys().map(|&(coll_id, _)| coll_id).collect();
    let mut detail_of = BTreeMap::new();
    for coll_id in coll_ids {
        let Some(coll) = get_collection(coll_id) else {
            continue;
        };
        if let Some(bound) = find_detail_collection(
            small_archive,
            large_archive,
            hd_sprite_packs,
            coll_id,
            &coll,
        ) {
            detail_of.insert(coll_id, bound);
        }
    }
    let mut ref_counts = vec![0u32; atlas.images.len()];
    for fref in &atlas.frame_refs {
        ref_counts[fref.image_index] += 1;
    }
    let mut replaced = 0usize;
    let mut per_coll: BTreeMap<FourCC, usize> = BTreeMap::new();
    let mut size_ratios: BTreeMap<usize, [f32; 2]> = BTreeMap::new();
    let entries: Vec<((FourCC, usize), usize)> =
        atlas.atlas_of.iter().map(|(&k, &v)| (k, v)).collect();
    for ((coll_id, bitmap_idx), atlas_idx) in entries {
        let Some(bound) = detail_of.get(&coll_id) else {
            continue;
        };
        let Some(coll) = get_collection(coll_id) else {
            continue;
        };
        let Some(f) = coll.frame(bitmap_idx) else {
            continue;
        };
        let Some(hd) = bound.decode_for_bitmap(bitmap_idx, &coll.hue_changes, None) else {
            continue;
        };
        if let Some(img) =
            image::RgbaImage::from_raw(u32::from(hd.width), u32::from(hd.height), hd.rgba)
        {
            let old_img_idx = atlas.frame_refs[atlas_idx].image_index;
            let (ox, oy) = hd_registration_offset(bound, bitmap_idx, f, hd.width, hd.height);
            if ref_counts[old_img_idx] == 1 {
                atlas.images[old_img_idx] = img;
                atlas
                    .base_pixel_images
                    .remove(&BitmapPixelKey::of(coll_id, f));
            } else {
                ref_counts[old_img_idx] -= 1;
                let new_img_idx = atlas.images.len();
                atlas.images.push(img);
                ref_counts.push(1);
                atlas.frame_refs[atlas_idx].image_index = new_img_idx;
            }
            atlas.frame_refs[atlas_idx].offset_x = ox;
            atlas.frame_refs[atlas_idx].offset_y = oy;
            if let Some(bref) = bound.bitmap_ref(bitmap_idx) {
                let ratio = bref.world_size_ratio(f.width, f.height, hd.width, hd.height);
                if ratio != [1.0, 1.0] {
                    size_ratios.insert(atlas_idx, ratio);
                }
            }
            replaced += 1;
            *per_coll.entry(coll_id).or_default() += 1;
        }
    }
    let summary: Vec<String> = per_coll.iter().map(|(id, n)| format!("{id}:{n}")).collect();
    info!(
        "HD sprites: substituted {} bitmaps across {} collections ({})",
        replaced,
        detail_of.len(),
        summary.join(", ")
    );
    (detail_of, size_ratios)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn decode_permuted_sprites_into(
    sources: &[(FourCC, FourCC)],
    drawn: &dyn Fn(FourCC, usize) -> bool,
    core_archives: &[&TagArchive],
    get_collection: &mut dyn FnMut(FourCC) -> Option<std::sync::Arc<CollectionTag>>,
    detail_of: &BTreeMap<FourCC, Arc<BoundDetailCollection>>,
    atlas: &mut SpriteAtlasBuilder,
) -> BTreeMap<(FourCC, usize, usize), usize> {
    let mut sources = sources.to_vec();
    sources.sort_unstable();
    sources.dedup();
    let mut permuted = BTreeMap::new();
    let images_before = atlas.images.len();
    let mut bitmaps_of: BTreeMap<FourCC, Vec<(usize, usize)>> = BTreeMap::new();
    for (&(coll, bitmap), &index) in &atlas.atlas_of {
        bitmaps_of.entry(coll).or_default().push((bitmap, index));
    }
    for list in bitmaps_of.values_mut() {
        list.sort_unstable();
    }
    for (core_id, coll_id) in sources {
        let Some(core) = core_archives.iter().rev().find_map(|a| {
            let e = a.find_tag_by_id(FourCC::new(*b"core"), core_id)?;
            CorePermutations::from_bytes(&a.get_tag_data(e).ok()?).ok()
        }) else {
            continue;
        };
        let Some(coll) = get_collection(coll_id).filter(|c| c.has_hue_changes()) else {
            continue;
        };
        let Some(bitmaps) = bitmaps_of.get(&coll_id) else {
            continue;
        };
        let detail = detail_of.get(&coll_id).map(Arc::as_ref);
        for p in (0..core.len()).filter(|&p| drawn(core_id, p)) {
            let colors = core.colors(p, coll.hue_changes.len());
            let palette = coll.palette_of_colors(&colors);
            for (base, index) in
                atlas.decode_paletted(coll_id, &coll, detail, bitmaps, &palette, &colors)
            {
                if index != base {
                    permuted.insert((core_id, base, p), index);
                }
            }
        }
    }
    info!(
        "Colour permutations: {} unique sprite images for {} (core, base, permutation) draws",
        atlas.images.len() - images_before,
        permuted.len()
    );
    permuted
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn decode_flag_tables(
    tables: &team_colours::FlagTables,
    core_id: FourCC,
    coll_id: FourCC,
    core_archives: &[&TagArchive],
    get_collection: &mut dyn FnMut(FourCC) -> Option<std::sync::Arc<CollectionTag>>,
    detail_of: &BTreeMap<FourCC, Arc<BoundDetailCollection>>,
    atlas: &mut SpriteAtlasBuilder,
) -> BTreeMap<(usize, i16), usize> {
    let mut out = BTreeMap::new();
    let Some(core) = core_archives.iter().rev().find_map(|a| {
        let e = a.find_tag_by_id(FourCC::new(*b"core"), core_id)?;
        CorePermutations::from_bytes(&a.get_tag_data(e).ok()?).ok()
    }) else {
        return out;
    };
    let Some(coll) = get_collection(coll_id).filter(|c| c.has_hue_changes()) else {
        return out;
    };
    let bitmaps: Vec<(usize, usize)> = atlas
        .atlas_of
        .range((coll_id, 0)..=(coll_id, usize::MAX))
        .map(|(&(_, bitmap), &index)| (bitmap, index))
        .collect();
    let base = core.colors(0, coll.hue_changes.len());
    let detail = detail_of.get(&coll_id).map(Arc::as_ref);
    let images_before = atlas.images.len();
    for (team, colours) in tables.teams.iter().enumerate() {
        let Some((primary, secondary)) = *colours else {
            continue;
        };
        let colors = coll.team_colors(&base, primary, secondary);
        let palette = coll.palette_of_colors(&colors);
        for (b, index) in atlas.decode_paletted(coll_id, &coll, detail, &bitmaps, &palette, &colors)
        {
            out.insert((b, team as i16), index);
        }
    }
    info!(
        "Flag tables: {} unique sprite images for {} teams of collection '{coll_id}'",
        atlas.images.len() - images_before,
        tables.teams.len()
    );
    out
}

#[derive(Clone, Debug)]
pub(crate) struct TeamUnitSprites {
    coll_id: FourCC,
    coll: std::sync::Arc<CollectionTag>,
    detail: Option<Arc<BoundDetailCollection>>,
    core: CorePermutations,
    bitmaps: Vec<(usize, usize)>,
}

pub(crate) fn team_unit_sprites(
    team: &team_colours::TeamColours,
    units: &BTreeMap<FourCC, (FourCC, FourCC)>,
    unit_sprites: &BTreeMap<FourCC, std::collections::BTreeSet<usize>>,
    core_archives: &[&TagArchive],
    get_collection: &mut dyn FnMut(FourCC) -> Option<std::sync::Arc<CollectionTag>>,
    detail_of: &BTreeMap<FourCC, Arc<BoundDetailCollection>>,
    atlas_of: &BTreeMap<(FourCC, usize), usize>,
) -> BTreeMap<FourCC, TeamUnitSprites> {
    let tags: std::collections::BTreeSet<FourCC> =
        team.rows.keys().map(|&(unit, _)| unit).collect();
    let mut out = BTreeMap::new();
    for unit in tags {
        let Some(&(core_id, coll_id)) = units.get(&unit) else {
            continue;
        };
        let Some(core) = core_archives.iter().rev().find_map(|a| {
            let e = a.find_tag_by_id(FourCC::new(*b"core"), core_id)?;
            CorePermutations::from_bytes(&a.get_tag_data(e).ok()?).ok()
        }) else {
            continue;
        };
        let Some(coll) = get_collection(coll_id).filter(|c| c.has_hue_changes()) else {
            continue;
        };
        let Some(drawn) = unit_sprites.get(&unit) else {
            continue;
        };
        let mut bitmaps: Vec<(usize, usize)> = atlas_of
            .range((coll_id, 0)..=(coll_id, usize::MAX))
            .map(|(&(_, bitmap), &index)| (bitmap, index))
            .filter(|(_, index)| drawn.contains(index))
            .collect();
        bitmaps.sort_unstable();
        out.insert(
            unit,
            TeamUnitSprites {
                coll_id,
                coll,
                detail: detail_of.get(&coll_id).cloned(),
                core,
                bitmaps,
            },
        );
    }
    out
}

pub(crate) fn decode_team_rows(
    team: &team_colours::TeamColours,
    sources: &BTreeMap<FourCC, TeamUnitSprites>,
    rows: impl IntoIterator<Item = (FourCC, i16)>,
    atlas: &mut SpriteAtlasBuilder,
) -> BTreeMap<(FourCC, i16, usize), usize> {
    let mut out = BTreeMap::new();
    for (unit, player) in rows {
        let (Some(row), Some(src)) = (team.rows.get(&(unit, player)), sources.get(&unit)) else {
            continue;
        };
        let base = src.core.colors(row.base, src.coll.hue_changes.len());
        let colors = src.coll.team_colors(&base, row.primary, row.secondary);
        let palette = src.coll.palette_of_colors(&colors);
        for (base, index) in atlas.decode_paletted(
            src.coll_id,
            &src.coll,
            src.detail.as_deref(),
            &src.bitmaps,
            &palette,
            &colors,
        ) {
            out.insert((unit, player, base), index);
        }
    }
    out
}

#[derive(Default)]
pub(crate) struct TeamSpriteCache {
    sources: BTreeMap<FourCC, TeamUnitSprites>,
    rows: std::collections::BTreeSet<(FourCC, i16)>,
    index: BTreeMap<(FourCC, i16, usize), usize>,
}

pub(crate) const TEAM_CACHE_FLAG: u32 = 1 << 31;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TeamSprite {
    Atlas(usize),
    Cache(usize),
}

fn placed_monster_flags(mesh_tag: &MeshTag) -> BTreeMap<u32, (i16, u32)> {
    mesh_tag
        .unit_markers()
        .filter_map(|marker| {
            let id = u32::try_from(marker.marker_id).ok()?;
            let palette = mesh_tag.palette_for_marker(marker)?;
            Some((id, (palette.flags, marker.flags)))
        })
        .collect()
}

fn mons_flags_and_class(mons: &[u8]) -> (u32, i16) {
    let flags = mons
        .get(0..4)
        .map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let at = interface_state::MONS_CLASS_OFFSET;
    let class = mons
        .get(at..at + 2)
        .map_or(0, |b| i16::from_be_bytes([b[0], b[1]]));
    (flags, class)
}

const BITMAP_FLAG_RLE: u16 = 0x04;
const BITMAP_FLAG_KEYED_OR_RLE: u16 = 0x06;

pub(crate) fn keeps_color_alpha(f: &mandrake_tag::BitmapFrame) -> bool {
    let tiled =
        f.flags & BITMAP_FLAG_RLE == 0 && f.width.is_power_of_two() && f.height.is_power_of_two();
    f.flags & mandrake_tag::collection::BITMAP_FLAG_COLOR_ALPHA != 0 && !tiled
}

pub(crate) fn sprite_texels(
    f: &mandrake_tag::BitmapFrame,
    palette: &[[u8; 4]],
    color_table: &[[u16; 4]],
) -> Vec<u8> {
    if !keeps_color_alpha(f) {
        if !f.wide_pixels.is_empty() {
            return f.to_rgba_wide(palette);
        }
        let mut rgba = f.to_rgba(palette);
        if f.flags & BITMAP_FLAG_KEYED_OR_RLE == 0 {
            for (px, &i) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(f.pixels.iter()) {
                if i == 0 {
                    *px = [0; 4];
                }
            }
        }
        return rgba;
    }
    let mut rgba = f.to_rgba_color_alpha(palette, color_table);
    for px in rgba.as_chunks_mut::<4>().0 {
        let scale = px[3] as u32 + 1;
        for c in &mut px[..3] {
            *c = ((*c as u32 * scale) >> 8) as u8;
        }
    }
    rgba
}

pub(crate) fn sequence_frame_visuals_into(
    coll_id: FourCC,
    coll: &CollectionTag,
    seq: &mandrake_tag::CollectionSequence,
    object_scale: u16,
    atlas: &mut SpriteAtlasBuilder,
) -> Vec<FrameVisual> {
    build_sequence_frame_visuals(coll_id, coll, seq, object_scale, &mut |b, f| {
        atlas.upload_base(coll_id, coll, b, f)
    })
}

pub(crate) fn sequence_frame_visuals(
    coll_id: FourCC,
    coll: &CollectionTag,
    seq: &mandrake_tag::CollectionSequence,
    object_scale: u16,
    images: &mut Vec<image::RgbaImage>,
    offsets: &mut Vec<(i16, i16)>,
    atlas_of: &mut BTreeMap<(FourCC, usize), usize>,
) -> Vec<FrameVisual> {
    build_sequence_frame_visuals(coll_id, coll, seq, object_scale, &mut |b, f| {
        if let Some(&i) = atlas_of.get(&(coll_id, b)) {
            return Some(i);
        }
        let rgba = sprite_texels(f, coll.palette(), &coll.color_table);
        let img = image::RgbaImage::from_raw(f.width.max(1) as u32, f.height.max(1) as u32, rgba)?;
        let i = images.len();
        images.push(img);
        offsets.push((f.offset_x, f.offset_y));
        atlas_of.insert((coll_id, b), i);
        Some(i)
    })
}

fn build_sequence_frame_visuals(
    coll_id: FourCC,
    coll: &CollectionTag,
    seq: &mandrake_tag::CollectionSequence,
    object_scale: u16,
    upload: &mut dyn FnMut(usize, &mandrake_tag::BitmapFrame) -> Option<usize>,
) -> Vec<FrameVisual> {
    let nv = (seq.num_views as usize).max(1);
    let mut frames = Vec::new();
    let mut coverage_of: HashMap<BitmapPixelKey, Arc<[u8]>> = HashMap::new();
    for frame in 0..seq.frames_per_view as usize {
        let mut fv = FrameVisual::default();
        for view in 0..nv {
            if seq.resolve_view(view) != (view, false) {
                fv.views.push(None);
                continue;
            }
            fv.views.push(
                seq.bitmap_index(view, frame)
                    .filter(|_| coll.has_bitmap(seq.index, view, frame))
                    .and_then(|b| coll.frame(b).map(|f| (b, f)))
                    .and_then(|(b, f)| {
                        Some(ViewSprite {
                            atlas_index: upload(b, f)?,
                            world_size: object_bitmap_world_size(
                                f,
                                seq,
                                coll.pixels_to_world,
                                object_scale,
                            ),
                        })
                    }),
            );
        }
        fv.shadow = seq
            .shadow_descriptor_index(frame)
            .and_then(|d| coll.shadow_descriptors().get(d))
            .and_then(|d| {
                let f = coll.frame(usize::try_from(d.shadow_bitmap_index).ok()?)?;
                Some(ShadowSprite {
                    flags: d.flags,
                    offset_x: d.offset_x,
                    offset_y: d.offset_y,
                    width: f.width,
                    height: f.height,
                    pixels: Arc::clone(&f.pixels),
                })
            });
        if fv.shadow.as_ref().is_some_and(|s| s.flags & 1 == 0) {
            fv.shadow_sources = (0..nv)
                .map(|view| {
                    let (stored, mirrored) = seq.resolve_view(view);
                    let b = seq
                        .bitmap_index(stored, frame)
                        .filter(|_| coll.has_bitmap(seq.index, stored, frame))?;
                    let f = coll.frame(b)?;
                    let alpha = coverage_of
                        .entry(BitmapPixelKey::of(coll_id, f))
                        .or_insert_with(|| shadowgen::coverage(f))
                        .clone();
                    let flags = coll.instance_flags(seq.index, stored, frame);
                    shadowgen::source_for_view(seq, f, alpha, flags, mirrored).map(Arc::new)
                })
                .collect();
        }
        frames.push(fv);
    }
    frames
}

pub(crate) fn object_bitmap_world_size(
    frame: &mandrake_tag::BitmapFrame,
    seq: &mandrake_tag::CollectionSequence,
    collection_pixels_to_world: i16,
    object_scale: u16,
) -> [f32; 2] {
    let units_per_px = seq.bounds.world_units_per_pixel_fixed();
    if units_per_px <= 0 {
        let (w, h) = frame.world_size(collection_pixels_to_world);
        return [w, h];
    }
    let per_px = units_per_px as f32 / 65536.0 * (object_scale as f32 / 256.0)
        / selection::WORLD_UNITS_PER_CELL;
    [frame.width as f32 * per_px, frame.height as f32 * per_px]
}

fn raw_tag_ref(d: &[u8], o: usize) -> Option<FourCC> {
    let b: [u8; 4] = d.get(o..o + 4)?.try_into().ok()?;
    let v = u32::from_be_bytes(b);
    (v != 0 && v != u32::MAX).then_some(FourCC::new(b))
}

struct MorphMonsTarget {
    carrier: Option<FourCC>,
    same_collection: bool,
    target: FourCC,
}

struct ArtifactAttackSequences {
    carrier: Option<FourCC>,
    same_collection: bool,
    sequences: Vec<usize>,
}

fn artifact_carrier_matches(
    carrier: Option<FourCC>,
    same_collection: bool,
    mons_id: FourCC,
    mons_coll: Option<FourCC>,
    mons_collection: &impl Fn(FourCC) -> Option<FourCC>,
) -> bool {
    match carrier {
        None => true,
        Some(c) if c == mons_id => true,
        Some(c) if same_collection => mons_collection(c).is_some_and(|mc| Some(mc) == mons_coll),
        Some(_) => false,
    }
}

fn matching_artifact_attack_sequences(
    artifacts: &[ArtifactAttackSequences],
    matching_mons: &[(FourCC, Option<FourCC>)],
    mons_collection: &impl Fn(FourCC) -> Option<FourCC>,
) -> Vec<usize> {
    let mut out = Vec::new();
    for arti in artifacts {
        if matching_mons.iter().any(|&(mons_id, mons_coll)| {
            artifact_carrier_matches(
                arti.carrier,
                arti.same_collection,
                mons_id,
                mons_coll,
                mons_collection,
            )
        }) {
            out.extend_from_slice(&arti.sequences);
        }
    }
    out
}

fn extract_artifact_attack_sequences(arti: &[u8]) -> Option<ArtifactAttackSequences> {
    if arti.len() < 0x94 {
        return None;
    }
    let flags = u32::from_be_bytes([arti[0], arti[1], arti[2], arti[3]]);
    if flags & 1 == 0 {
        return None;
    }
    let mut sequences = Vec::new();
    for j in 0..4 {
        let off = 0x54 + 0x0e + 8 * j;
        let s = i16::from_be_bytes([arti[off], arti[off + 1]]);
        if let Ok(idx) = usize::try_from(s)
            && !sequences.contains(&idx)
        {
            sequences.push(idx);
        }
    }
    (!sequences.is_empty()).then(|| ArtifactAttackSequences {
        carrier: raw_tag_ref(arti, 0x04),
        same_collection: flags & 0x100 != 0,
        sequences,
    })
}

fn collect_unit_archetypes_and_morphs(
    mesh_tag: &MeshTag,
    engine_groups: Option<&corpse::EngineDeathGroups<'_>>,
) -> (
    Vec<FourCC>,
    Vec<MorphMonsTarget>,
    Vec<ArtifactAttackSequences>,
) {
    let mut unit_archetypes: Vec<FourCC> = Vec::new();
    let mut push_unit_arch = |arch: FourCC| {
        if !unit_archetypes.contains(&arch) {
            unit_archetypes.push(arch);
        }
    };
    for placement in mesh_tag.unit_placements(1.0) {
        push_unit_arch(placement.unit_tag);
    }
    for palette in mesh_tag.palettes.iter().filter(|p| p.marker_type == 3) {
        push_unit_arch(palette.tag_id);
    }
    let mut morph_mons_targets: Vec<MorphMonsTarget> = Vec::new();
    let mut artifact_attack_sequences: Vec<ArtifactAttackSequences> = Vec::new();
    if let Some(eg) = engine_groups {
        let catalog = eg.catalog();
        for proj in catalog.projectiles.values() {
            if let Some(unit_id) = raw_tag_ref(&proj.raw, 0x90) {
                push_unit_arch(unit_id);
            }
        }
        for (_, arti) in &catalog.artifacts {
            if let Some(attack) = extract_artifact_attack_sequences(arti) {
                artifact_attack_sequences.push(attack);
            }
            if arti.len() < 0x9c {
                continue;
            }
            let flags = u32::from_be_bytes([arti[0], arti[1], arti[2], arti[3]]);
            if flags & 4 == 0 {
                continue;
            }
            let Some(target) = raw_tag_ref(arti, 0x98) else {
                continue;
            };
            if flags & 0x8_0000 != 0 {
                push_unit_arch(target);
            } else {
                morph_mons_targets.push(MorphMonsTarget {
                    carrier: raw_tag_ref(arti, 0x04),
                    same_collection: flags & 0x100 != 0,
                    target,
                });
            }
        }
    }
    (
        unit_archetypes,
        morph_mons_targets,
        artifact_attack_sequences,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artifact_special_ability_attack_sequences_extract_and_match_carriers() {
        let make_arti = |flags: u32, carrier: Option<FourCC>, seqs: [i16; 4]| {
            let mut raw = vec![0u8; 0x9c];
            raw[0..4].copy_from_slice(&flags.to_be_bytes());
            match carrier {
                Some(c) => raw[4..8].copy_from_slice(&c.0),
                None => raw[4..8].copy_from_slice(&u32::MAX.to_be_bytes()),
            }
            for (j, s) in seqs.iter().enumerate() {
                let off = 0x54 + 0x0e + 8 * j;
                raw[off..off + 2].copy_from_slice(&s.to_be_bytes());
            }
            raw
        };

        let zealot = FourCC(*b"zeal");
        let zealot_variant = FourCC(*b"zea2");
        let morph_target = FourCC(*b"mrph");
        let other = FourCC(*b"othr");
        let coll_a = FourCC(*b"colA");
        let coll_b = FourCC(*b"colB");
        let mons_collection = |m: FourCC| match m {
            m if m == zealot || m == zealot_variant => Some(coll_a),
            m if m == morph_target || m == other => Some(coll_b),
            _ => None,
        };

        assert!(extract_artifact_attack_sequences(&[0u8; 0x93]).is_none());
        assert!(
            extract_artifact_attack_sequences(&make_arti(0x4, Some(zealot), [14, -1, -1, -1]))
                .is_none()
        );

        let exact = extract_artifact_attack_sequences(&make_arti(
            0x0020_000b,
            Some(zealot),
            [14, -1, 14, 15],
        ))
        .expect("special-ability artifact with flags & 1 != 0 and flags & 4 == 0");
        assert_eq!(exact.carrier, Some(zealot));
        assert!(!exact.same_collection);
        assert_eq!(exact.sequences, vec![14, 15]);

        let same_coll =
            extract_artifact_attack_sequences(&make_arti(0x0101, Some(zealot), [21, -1, -1, -1]))
                .expect("same-collection special-ability artifact");
        assert!(same_coll.same_collection);

        let any_monster =
            extract_artifact_attack_sequences(&make_arti(0x0001, None, [30, -1, -1, -1]))
                .expect("any-monster special-ability artifact");
        assert_eq!(any_monster.carrier, None);

        let morph_only = extract_artifact_attack_sequences(&make_arti(
            0x0001,
            Some(morph_target),
            [42, -1, -1, -1],
        ))
        .expect("morph-target special-ability artifact");

        let all = vec![exact, same_coll, any_monster, morph_only];

        let zealot_seqs =
            matching_artifact_attack_sequences(&all, &[(zealot, Some(coll_a))], &mons_collection);
        assert_eq!(zealot_seqs, vec![14, 15, 21, 30]);

        let variant_seqs = matching_artifact_attack_sequences(
            &all,
            &[(zealot_variant, Some(coll_a))],
            &mons_collection,
        );
        assert_eq!(variant_seqs, vec![21, 30]);

        let other_seqs =
            matching_artifact_attack_sequences(&all, &[(other, Some(coll_b))], &mons_collection);
        assert_eq!(other_seqs, vec![30]);

        let morphed_seqs = matching_artifact_attack_sequences(
            &all,
            &[(zealot_variant, Some(coll_a)), (morph_target, Some(coll_b))],
            &mons_collection,
        );
        assert_eq!(morphed_seqs, vec![21, 30, 42]);
    }

    #[test]
    fn registration_point_clones_share_base_and_permuted_rgba_with_distinct_offsets() {
        let shared_pixels: Arc<[u8]> = Arc::from([1u8, 2, 1, 2, 0, 1, 2, 0, 1, 1, 2, 2]);
        let distinct_pixels: Arc<[u8]> = Arc::from([2u8, 2, 2, 2, 0, 2, 2, 0, 2, 2, 2, 2]);
        let make_frame =
            |index: usize, offset_x: i16, offset_y: i16, flags: u16, pixels: Arc<[u8]>| {
                mandrake_tag::BitmapFrame {
                    index,
                    name: format!("f{index}"),
                    width: 4,
                    height: 3,
                    offset_x,
                    offset_y,
                    flags,
                    pixel_data_offset: 0,
                    pixel_data_size: pixels.len(),
                    pixels,
                    wide_pixels: Arc::default(),
                }
            };

        let mut palette = vec![[0u8, 0, 0, 0]; 256];
        palette[1] = [200, 40, 40, 255];
        palette[2] = [40, 200, 40, 255];
        let mut color_table = vec![[0u16; 4]; 256];
        color_table[1] = [0xc800, 0x2800, 0x2800, 0];
        color_table[2] = [0x2800, 0xc800, 0x2800, 0];
        let mut mask = [0u8; 32];
        mask[0] = 0b0000_0010;
        let coll = CollectionTag {
            bitmap_count: 4,
            pixels_to_world: 10,
            palette,
            color_table,
            hue_changes: vec![mandrake_tag::collection::HueChange {
                name: "hc0".into(),
                hue_range: (0, 0),
                mask,
                min_saturation: 0,
                base_hue: 0,
                flags: 0,
            }],
            frames: vec![
                make_frame(0, 1, 2, 0x0002, Arc::clone(&shared_pixels)),
                make_frame(1, 3, 4, 0x0002, Arc::clone(&shared_pixels)),
                make_frame(2, 1, 2, 0x0002, Arc::clone(&distinct_pixels)),
                make_frame(3, 5, 6, 0x0802, Arc::clone(&shared_pixels)),
            ],
            sequences: vec![mandrake_tag::CollectionSequence {
                index: 0,
                name: "s0".into(),
                flags: 0,
                pixels_to_world: 10,
                num_views: 1,
                frames_per_view: 4,
                ticks_per_frame: 1,
                loop_frame: 0,
                bitmap_indices: vec![0, 1, 2, 3],
                shadow_indices: Vec::new(),
                bounds: mandrake_tag::collection::SequenceBounds::default(),
                key_frame: -1,
            }],
            shadow_descriptors: Vec::new(),
            sequence_instance_flags: Vec::new(),
            sequence_missing_bitmaps: Vec::new(),
        };

        let coll_id = FourCC(*b"tcls");
        let mut builder = SpriteAtlasBuilder::default();
        let visuals = sequence_frame_visuals_into(
            coll_id,
            &coll,
            &coll.sequences[0],
            selection::OBJECT_SCALE_ONE as u16,
            &mut builder,
        );
        assert_eq!(visuals.len(), 4);
        let idx0 = visuals[0].views[0].as_ref().unwrap().atlas_index;
        let idx1 = visuals[1].views[0].as_ref().unwrap().atlas_index;
        let idx2 = visuals[2].views[0].as_ref().unwrap().atlas_index;
        let idx3 = visuals[3].views[0].as_ref().unwrap().atlas_index;

        assert_eq!(builder.images.len(), 3);
        assert_eq!(builder.frame_refs.len(), 4);
        assert_ne!(idx0, idx1);
        assert_eq!(
            builder.frame_refs[idx0].image_index,
            builder.frame_refs[idx1].image_index
        );
        assert_eq!(
            (
                builder.frame_refs[idx0].offset_x,
                builder.frame_refs[idx0].offset_y
            ),
            (1, 2)
        );
        assert_eq!(
            (
                builder.frame_refs[idx1].offset_x,
                builder.frame_refs[idx1].offset_y
            ),
            (3, 4)
        );
        assert_ne!(
            builder.frame_refs[idx0].image_index,
            builder.frame_refs[idx2].image_index
        );
        assert_ne!(
            builder.frame_refs[idx0].image_index,
            builder.frame_refs[idx3].image_index
        );

        let target_colors = [[0x2000u16, 0x2000, 0xe000, 0]];
        let perm_palette = coll.palette_of_colors(&target_colors);
        let bitmaps: Vec<(usize, usize)> = builder
            .atlas_of
            .iter()
            .map(|(&(_, b), &a)| (b, a))
            .collect();
        let images_before = builder.images.len();
        let mapped: BTreeMap<usize, usize> = builder
            .decode_paletted(
                coll_id,
                &coll,
                None,
                &bitmaps,
                &perm_palette,
                &target_colors,
            )
            .into_iter()
            .collect();
        assert_eq!(builder.images.len() - images_before, 2);
        assert_eq!(mapped[&idx2], idx2);
        let p0 = mapped[&idx0];
        let p1 = mapped[&idx1];
        assert_ne!(p0, p1);
        assert_eq!(
            builder.frame_refs[p0].image_index,
            builder.frame_refs[p1].image_index
        );
        assert_eq!(
            (
                builder.frame_refs[p0].offset_x,
                builder.frame_refs[p0].offset_y
            ),
            (1, 2)
        );
        assert_eq!(
            (
                builder.frame_refs[p1].offset_x,
                builder.frame_refs[p1].offset_y
            ),
            (3, 4)
        );

        let images_after_first = builder.images.len();
        let frames_after_first = builder.frame_refs.len();
        let mapped_again: BTreeMap<usize, usize> = builder
            .decode_paletted(
                coll_id,
                &coll,
                None,
                &bitmaps,
                &perm_palette,
                &target_colors,
            )
            .into_iter()
            .collect();
        assert_eq!(builder.images.len(), images_after_first);
        assert_eq!(builder.frame_refs.len(), frames_after_first);
        assert_eq!(mapped_again, mapped);
    }

    fn make_test_hue_collection(frames: Vec<mandrake_tag::BitmapFrame>) -> CollectionTag {
        let mut palette = vec![[0u8, 0, 0, 0]; 256];
        palette[1] = [200, 40, 40, 255];
        palette[2] = [40, 200, 40, 255];
        palette[3] = [40, 40, 200, 255];
        let mut color_table = vec![[0u16; 4]; 256];
        color_table[1] = [0xc800, 0x2800, 0x2800, 0];
        color_table[2] = [0x2800, 0xc800, 0x2800, 0];
        color_table[3] = [0x2800, 0x2800, 0xc800, 0];
        let mut mask0 = [0u8; 32];
        mask0[0] = 0b0000_0010;
        let mut mask1 = [0u8; 32];
        mask1[0] = 0b0000_0100;
        let bitmap_indices: Vec<usize> = (0..frames.len()).collect();
        CollectionTag {
            bitmap_count: frames.len(),
            pixels_to_world: 10,
            palette,
            color_table,
            hue_changes: vec![
                mandrake_tag::collection::HueChange {
                    name: "hc0".into(),
                    hue_range: (0, 0),
                    mask: mask0,
                    min_saturation: 0,
                    base_hue: 0,
                    flags: 0,
                },
                mandrake_tag::collection::HueChange {
                    name: "hc1".into(),
                    hue_range: (0, 0),
                    mask: mask1,
                    min_saturation: 0,
                    base_hue: 0,
                    flags: 0,
                },
            ],
            frames,
            sequences: vec![mandrake_tag::CollectionSequence {
                index: 0,
                name: "s0".into(),
                flags: 0,
                pixels_to_world: 10,
                num_views: 1,
                frames_per_view: bitmap_indices.len() as u16,
                ticks_per_frame: 1,
                loop_frame: 0,
                bitmap_indices,
                shadow_indices: Vec::new(),
                bounds: mandrake_tag::collection::SequenceBounds::default(),
                key_frame: -1,
            }],
            shadow_descriptors: Vec::new(),
            sequence_instance_flags: Vec::new(),
            sequence_missing_bitmaps: Vec::new(),
        }
    }

    #[test]
    fn unaffected_and_matching_effective_palettes_deduplicate_without_breaking_affected_recolors() {
        let make_frame = |index: usize, pixels: &[u8]| mandrake_tag::BitmapFrame {
            index,
            name: format!("f{index}"),
            width: 2,
            height: 2,
            offset_x: index as i16,
            offset_y: 0,
            flags: 0x0002,
            pixel_data_offset: 0,
            pixel_data_size: pixels.len(),
            pixels: Arc::from(pixels),
            wide_pixels: Arc::default(),
        };
        let coll = make_test_hue_collection(vec![
            make_frame(0, &[0, 3, 3, 0]),
            make_frame(1, &[0, 1, 3, 0]),
            make_frame(2, &[0, 1, 2, 0]),
        ]);
        let coll_id = FourCC(*b"thue");
        let mut builder = SpriteAtlasBuilder::default();
        let visuals = sequence_frame_visuals_into(
            coll_id,
            &coll,
            &coll.sequences[0],
            selection::OBJECT_SCALE_ONE as u16,
            &mut builder,
        );
        let idx_unaffected = visuals[0].views[0].as_ref().unwrap().atlas_index;
        let idx_hc0_only = visuals[1].views[0].as_ref().unwrap().atlas_index;
        let idx_both = visuals[2].views[0].as_ref().unwrap().atlas_index;
        assert_eq!(builder.images.len(), 3);

        let bitmaps: Vec<(usize, usize)> = builder
            .atlas_of
            .iter()
            .map(|(&(_, b), &a)| (b, a))
            .collect();

        let p1_colors = [[0x2000u16, 0xe000, 0x2000, 0], [0xe000, 0x2000, 0x2000, 0]];
        let p1_palette = coll.palette_of_colors(&p1_colors);
        let p1_map: BTreeMap<usize, usize> = builder
            .decode_paletted(coll_id, &coll, None, &bitmaps, &p1_palette, &p1_colors)
            .into_iter()
            .collect();
        assert_eq!(p1_map[&idx_unaffected], idx_unaffected);
        assert_ne!(p1_map[&idx_hc0_only], idx_hc0_only);
        assert_ne!(p1_map[&idx_both], idx_both);
        assert_eq!(builder.images.len(), 5);

        let p1_hc0_img = &builder.images[builder.frame_refs[p1_map[&idx_hc0_only]].image_index];
        assert_eq!(
            p1_hc0_img.as_raw(),
            &sprite_texels(&coll.frames[1], &p1_palette, &coll.color_table)
        );

        let p2_colors = [[0x2000u16, 0xe000, 0x2000, 0], [0x2000, 0x2000, 0xe000, 0]];
        let p2_palette = coll.palette_of_colors(&p2_colors);
        assert_ne!(p1_palette, p2_palette);
        let p2_map: BTreeMap<usize, usize> = builder
            .decode_paletted(coll_id, &coll, None, &bitmaps, &p2_palette, &p2_colors)
            .into_iter()
            .collect();
        assert_eq!(p2_map[&idx_unaffected], idx_unaffected);
        assert_eq!(p2_map[&idx_hc0_only], p1_map[&idx_hc0_only]);
        assert_ne!(p2_map[&idx_both], p1_map[&idx_both]);
        assert_eq!(builder.images.len(), 6);

        let mut team_cache_builder = SpriteAtlasBuilder::default();
        let cache_map: BTreeMap<usize, usize> = team_cache_builder
            .decode_paletted(coll_id, &coll, None, &bitmaps, &p1_palette, &p1_colors)
            .into_iter()
            .collect();
        assert!(!cache_map.contains_key(&idx_unaffected));
        assert!(cache_map.contains_key(&idx_hc0_only));
        assert!(cache_map.contains_key(&idx_both));
        assert_eq!(team_cache_builder.images.len(), 2);
    }

    #[test]
    fn scenery_only_core_prunes_unused_permutations_while_lpgr_and_table0_keep_theirs() {
        let scen_tree = FourCC(*b"sttr");
        let scen_bush = FourCC(*b"stbu");
        let scen_debris = FourCC(*b"stdb");
        let scen_flag = FourCC(*b"stfl");
        let core_tree = FourCC(*b"cttr");
        let core_bush = FourCC(*b"ctbu");
        let core_lpgr = FourCC(*b"ctdb");
        let core_flag = FourCC(*b"ctfl");

        let scenery_core_ids = BTreeMap::from([
            (scen_tree, core_tree),
            (scen_bush, core_bush),
            (scen_debris, core_lpgr),
            (scen_flag, core_flag),
        ]);
        let non_scenery_only_cores = HashSet::from([core_lpgr, core_flag]);
        let table0_cores = HashSet::from([core_bush]);

        let make_scenery = |marker: usize, permutation: i16, deleted: bool| {
            let mut obj =
                mandrake_sim::engine_rng::EngineObject::new(marker as i32, FourCC(*b"test"));
            obj.permutation = permutation;
            mandrake_sim::engine_rng::EngineScenery {
                marker,
                identifier: marker as i16,
                first_draw: 0,
                object: obj,
                position: (0, 0),
                facing: 0,
                scenery_flags: 0,
                projectile: None,
                cell_link: 0,
                deleted,
            }
        };

        let markers = [scen_tree, scen_tree, scen_bush, scen_debris, scen_flag];
        let placed = vec![
            make_scenery(0, 1, false),
            make_scenery(1, 3, true),
            make_scenery(2, 2, false),
            make_scenery(3, 0, false),
            make_scenery(4, 0, false),
        ];

        let pruned = scenery_only_core_permutations(
            &placed,
            |idx| markers.get(idx).copied(),
            &scenery_core_ids,
            &non_scenery_only_cores,
        );
        let is_drawn = |core: FourCC, p: usize| {
            (p == 0 && table0_cores.contains(&core))
                || pruned.get(&core).is_none_or(|s| s.contains(&p))
        };

        assert!(!is_drawn(core_tree, 0));
        assert!(is_drawn(core_tree, 1));
        assert!(!is_drawn(core_tree, 2));
        assert!(!is_drawn(core_tree, 3));

        assert!(is_drawn(core_bush, 0));
        assert!(!is_drawn(core_bush, 1));
        assert!(is_drawn(core_bush, 2));

        for p in 0..5 {
            assert!(is_drawn(core_lpgr, p));
            assert!(is_drawn(core_flag, p));
        }

        let fallback = scenery_only_core_permutations(
            &[],
            |idx| markers.get(idx).copied(),
            &scenery_core_ids,
            &non_scenery_only_cores,
        );
        assert!(fallback.is_empty());
    }
}
