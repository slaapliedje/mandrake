use crate::corpse;
use crate::effects::{
    ambient_local_sources, fire_local_groups, local_projectile_tags, marker_local_groups,
    particle_tags,
};
use crate::lightning_draw;
use crate::media;
use crate::move_marker;
use crate::object_bounds;
use crate::particles;
use crate::projectile_local;
use crate::projfx_log;
use crate::scenery;
use crate::team_colours;
use crate::unit_anim::{SequenceVisual, UnitSpriteVisual};
use mandrake_common::FourCC;
use mandrake_render::TextureAtlas;
use mandrake_render::billboard::create_atlas_from_shared_images;
use mandrake_sim::Simulation;
use mandrake_tag::collection::CollectionTag;
use mandrake_tag::{
    ConnectorTag, InterfaceColorTable, MeshConnectorList, MeshTag, MonsterSequenceSlot, TagArchive,
};
use mandrake_view::billboard::SpriteAtlas;
use mandrake_view::{billboard::BillboardInstance, selection};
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
    pub(crate) atlas: Box<dyn SpriteAtlas>,
    /// The team-colour rows first drawn after the map load (`update_team_cache`), uploaded.
    pub(crate) team_cache_atlas: Option<Box<dyn SpriteAtlas>>,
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
            set,
            atlas: Box::new(atlas),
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
            collect_unit_archetypes_and_morphs(mesh_tag, engine_groups.map(|g| g.catalog()));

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
            atlas: Box::new(atlas),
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

pub(crate) use mandrake_sprites::decode::*;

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
