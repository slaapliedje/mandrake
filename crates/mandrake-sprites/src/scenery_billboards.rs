//! The map's scenery as billboards (the static scenery built once, the dynamic each frame) and the
//! connectors' strips between scenery objects: shared by the PC client and the Apollo V4 (m2view).

use crate::media;
use crate::object_history;
use crate::scenery;
pub use crate::shadows::{ObjectShadow, object_shadow};
use crate::sprite_manager::SpriteManager;
use crate::unit_anim::ShadowSprite;
use mandrake_tag::{ConnectorTag, MarkerEntry, MeshConnectorList, MeshTag};
use mandrake_view::landscape::OverlayMode;
use mandrake_view::{
    billboard::{BILLBOARD_FLAG_SCREEN_ALIGNED, BillboardInstance},
    connector::{ConnectorStrip, connector_chain_spans, connector_span_instances},
};
use tracing::{debug, info, trace};

#[derive(Clone, Copy)]
pub struct SceneryView<'a> {
    pub camera: (i32, i32),
    pub animator: &'a scenery::SceneryAnimator,
    pub history_shape: bool,
}

impl<'a> SceneryView<'a> {
    pub fn new(
        mesh_tag: &MeshTag,
        camera_eye: [f32; 3],
        animator: &'a scenery::SceneryAnimator,
        fraction: i32,
    ) -> Self {
        Self {
            camera: scenery::engine_ground_point(mesh_tag, [camera_eye[0], camera_eye[2]]),
            animator,
            history_shape: object_history::shows_history_shape(fraction),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneryPart {
    All,
    Static,
    Dynamic,
}

impl SceneryPart {
    fn includes(self, dynamic: bool) -> bool {
        match self {
            Self::All => true,
            Self::Static => !dynamic,
            Self::Dynamic => dynamic,
        }
    }
}

fn scenery_object_shape<'a>(
    mesh_tag: &'a MeshTag,
    sprite_mgr: &'a SpriteManager,
    index: usize,
    history_shape: bool,
) -> Option<(
    &'a MarkerEntry,
    &'a scenery::SceneryVisual,
    scenery::SceneryObject,
)> {
    let marker = mesh_tag.markers.get(index)?;
    let visual = sprite_mgr
        .scenery_visuals
        .get(&mesh_tag.palette_tag_for_marker(marker)?)?;
    let object = sprite_mgr
        .scenery_objects
        .drawn(index, visual.base_scale, history_shape)?;
    Some((marker, visual.shape(&object)?, object))
}

#[allow(clippy::too_many_arguments)]
fn scenery_instance_from(
    mesh_tag: &MeshTag,
    sprite_mgr: &SpriteManager,
    index: usize,
    marker: &MarkerEntry,
    visual: &scenery::SceneryVisual,
    object: scenery::SceneryObject,
    view: SceneryView<'_>,
    compute_shadow: bool,
) -> Option<(
    Option<scenery::ScenerySprite>,
    Option<ShadowSprite>,
    bool,
    scenery::SceneryObject,
)> {
    let frame = view.animator.frame(index, &object);
    let relative =
        scenery::camera_relative_angle((marker.x, marker.y), marker.yaw as u16, view.camera);
    let drawn_view = visual.view(&object, relative);
    let frame_visual = visual.frame(frame);
    let is_lighten = frame_visual
        .and_then(|f| f.shadow.as_ref())
        .is_some_and(|s| OverlayMode::from_descriptor_flags(s.flags) == OverlayMode::Lighten);
    let shadow = if compute_shadow {
        frame_visual.and_then(|f| {
            crate::shadowgen::drawn_shadow(
                &visual.sequence,
                f,
                &crate::shadowgen::ShadowObject {
                    facing: marker.yaw as u16,
                    stored_view: object.view,
                    scale: object.scale,
                    flags: 0,
                },
            )
        })
    } else {
        None
    };
    let scen = mesh_tag.palette_tag_for_marker(marker)?;
    let core = sprite_mgr.scenery_core_ids.get(&scen);
    let sprite = visual.sprite(&object, frame, drawn_view).map(|mut s| {
        s.atlas_index = object
            .flag_team
            .and_then(|team| sprite_mgr.flag_sprite(scen, s.atlas_index, team))
            .unwrap_or_else(|| sprite_mgr.permuted(core, s.atlas_index, object.permutation));
        s
    });
    Some((sprite, shadow, is_lighten, object))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReflectionRipple {
    index: usize,
    x: i32,
    y: i32,
    scale: u16,
}

pub fn apply_reflection_ripples(
    instances: &mut [BillboardInstance],
    ripples: &[ReflectionRipple],
    media: &media::MapMedia,
    local_time: i32,
) {
    for r in ripples {
        if let Some(inst) = instances.get_mut(r.index) {
            inst.media[2] =
                media::MapMedia::ripple_render(media.ripple(r.x, r.y, local_time), r.scale);
        }
    }
}

pub fn generate_scenery_billboards_with_fire(
    mesh_tag: &MeshTag,
    sprite_mgr: &SpriteManager,
    local_time: i32,
    view: SceneryView<'_>,
    part: SceneryPart,
    fire_enhanced: bool,
) -> (
    Vec<BillboardInstance>,
    Vec<ReflectionRipple>,
    Vec<ObjectShadow>,
) {
    generate_scenery_billboards_with_options(
        mesh_tag,
        sprite_mgr,
        local_time,
        view,
        part,
        fire_enhanced,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn emit_scenery_marker(
    mesh_tag: &MeshTag,
    sprite_mgr: &SpriteManager,
    map_media: Option<&media::MapMedia>,
    local_time: i32,
    view: SceneryView<'_>,
    part: SceneryPart,
    filter_part: bool,
    fire_enhanced: bool,
    compute_shadows: bool,
    index: usize,
    on_shadow: impl FnOnce(ObjectShadow),
    mut on_billboard: impl FnMut(BillboardInstance, Option<(i32, i32, u16)>),
) {
    let in_history = !sprite_mgr.scenery_objects.history.is_empty()
        && sprite_mgr.scenery_objects.history.contains_key(&index);
    let Some((marker, visual, object)) =
        scenery_object_shape(mesh_tag, sprite_mgr, index, view.history_shape)
            .filter(|(_, v, o)| !filter_part || part.includes(in_history || v.is_dynamic(o)))
    else {
        return;
    };
    let Some((sprite, shadow, is_lighten, object)) = scenery_instance_from(
        mesh_tag,
        sprite_mgr,
        index,
        marker,
        visual,
        object,
        view,
        compute_shadows,
    ) else {
        return;
    };
    let (wx, wy, wz) = mesh_tag.marker_world_position(marker, 1.0);
    if compute_shadows {
        let top = media::object_top(visual.object_bounds, object.scale);
        if let Some(s) = shadow.and_then(|s| {
            object_shadow(mesh_tag, map_media, &s, (marker.x, marker.y, marker.z), top)
        }) {
            on_shadow(s);
        }
    }

    if let Some(sprite) = sprite
        && let Some(mut inst) = sprite_mgr.atlas.create_instance_with_world_size(
            sprite.atlas_index,
            [wx, wy, wz],
            sprite.world_size,
            sprite.flip_x,
        )
    {
        let tag = mesh_tag.palette_tag_for_marker(marker);
        let fire_flag = if fire_enhanced {
            crate::fire_kind::classify_scenery(tag, is_lighten).billboard_flag()
        } else {
            0
        };
        debug_assert!(inst.flags & BILLBOARD_FLAG_SCREEN_ALIGNED != 0);
        trace!(
            "Scenery marker {} ({:?}): scale {:#x} frame {} view {} at ({wx:.2}, {wy:.2}, {wz:.2})",
            marker.marker_id, tag, object.scale, object.frame, object.view
        );
        let Some(map_media) = map_media else {
            inst.flags |= fire_flag;
            on_billboard(inst, None);
            return;
        };
        let (x, y, z) = (
            marker.x,
            marker.y,
            (wy * MarkerEntry::WORLD_ONE).round() as i32,
        );
        let obj = media::MediaObject {
            x,
            y,
            z,
            height: media::object_height(visual.object_bounds, object.scale),
            kind: if object.kind == 0 {
                media::ObjectKind::Remains
            } else {
                media::ObjectKind::Scenery
            },
            still: true,
            scale: object.scale,
        };
        let draws = map_media.object_draws(&obj, local_time);
        let core = tag
            .and_then(|t| sprite_mgr.scenery_cores.get(&t))
            .copied()
            .unwrap_or_default();
        let media::MediaInstances {
            copy,
            mut own,
            reflection,
        } = map_media.instances(
            scenery::with_slot0_tint(inst, core, map_media.global_tint),
            &draws,
            object.scale,
            || map_media.reflection_tint(core),
        );
        if fire_flag != 0
            && let Some(o) = own.as_mut()
        {
            o.flags |= fire_flag;
        }
        if let Some(c) = copy {
            on_billboard(c, None);
        }
        if let Some(o) = own {
            on_billboard(o, None);
        }
        if let Some(r) = reflection {
            on_billboard(r, Some((x, y, object.scale)));
        }
    }
}

pub fn generate_scenery_billboards_with_options(
    mesh_tag: &MeshTag,
    sprite_mgr: &SpriteManager,
    local_time: i32,
    view: SceneryView<'_>,
    part: SceneryPart,
    fire_enhanced: bool,
    compute_shadows: bool,
) -> (
    Vec<BillboardInstance>,
    Vec<ReflectionRipple>,
    Vec<ObjectShadow>,
) {
    let mut instances = Vec::new();
    let mut ripples = Vec::new();
    let mut shadows = Vec::new();
    let map_media = sprite_mgr.scenery_objects.media.as_deref();

    let mut emit = |index: usize, filter_part: bool| {
        emit_scenery_marker(
            mesh_tag,
            sprite_mgr,
            map_media,
            local_time,
            view,
            part,
            filter_part,
            fire_enhanced,
            compute_shadows,
            index,
            |s| shadows.push(s),
            |b, refl| {
                if let Some((x, y, scale)) = refl {
                    ripples.push(ReflectionRipple {
                        index: instances.len(),
                        x,
                        y,
                        scale,
                    });
                }
                instances.push(b);
            },
        );
    };

    if part == SceneryPart::Dynamic {
        let generation = sprite_mgr.scenery_objects.generation;
        let rebuild = sprite_mgr
            .dynamic_scenery
            .borrow()
            .as_ref()
            .is_none_or(|(g, _)| *g != generation);
        if rebuild {
            let has_history = !sprite_mgr.scenery_objects.history.is_empty();
            let mut indices = Vec::new();
            for index in scenery::scenery_marker_indices(mesh_tag) {
                let in_history =
                    has_history && sprite_mgr.scenery_objects.history.contains_key(&index);
                if in_history
                    || scenery_object_shape(mesh_tag, sprite_mgr, index, false)
                        .is_some_and(|(_, v, o)| v.is_dynamic(&o))
                {
                    indices.push(index);
                }
            }
            *sprite_mgr.dynamic_scenery.borrow_mut() = Some((generation, indices));
        }
        let cache = sprite_mgr.dynamic_scenery.borrow();
        if let Some((_, indices)) = cache.as_ref() {
            for &index in indices {
                emit(index, false);
            }
        }
    } else {
        for index in scenery::scenery_marker_indices(mesh_tag) {
            emit(index, true);
        }
    }

    if part != SceneryPart::Dynamic {
        debug!(
            "Constructed {} {part:?} scenery billboard instances from original tags ({} reflections)",
            instances.len(),
            ripples.len()
        );
    }
    (instances, ripples, shadows)
}

#[derive(Clone, Copy, Default)]
struct MarkerBillboards {
    items: [BillboardInstance; 3],
    len: u8,
}

impl MarkerBillboards {
    fn push(&mut self, inst: BillboardInstance) {
        let idx = usize::from(self.len);
        self.items[idx] = inst;
        self.len += 1;
    }

    fn as_slice(&self) -> &[BillboardInstance] {
        &self.items[..usize::from(self.len)]
    }
}

impl PartialEq for MarkerBillboards {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MarkerRipple {
    local_index: u8,
    x: i32,
    y: i32,
    scale: u16,
}

#[derive(Clone, Default)]
struct StaticMarkerSlot {
    billboards: MarkerBillboards,
    ripple: Option<MarkerRipple>,
    shadow: Option<ObjectShadow>,
}

fn opt_same_shadow(a: &Option<ObjectShadow>, b: &Option<ObjectShadow>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => x.same_shadow(y),
        _ => false,
    }
}

fn opt_has_lighten(s: &Option<ObjectShadow>) -> bool {
    s.as_ref().is_some_and(ObjectShadow::is_lighten)
}

fn build_static_marker_slot(
    mesh_tag: &MeshTag,
    sprite_mgr: &SpriteManager,
    map_media: Option<&media::MapMedia>,
    view: SceneryView<'_>,
    fire_enhanced: bool,
    compute_shadows: bool,
    index: usize,
) -> StaticMarkerSlot {
    let mut slot = StaticMarkerSlot::default();
    emit_scenery_marker(
        mesh_tag,
        sprite_mgr,
        map_media,
        0,
        view,
        SceneryPart::Static,
        true,
        fire_enhanced,
        compute_shadows,
        index,
        |s| slot.shadow = Some(s),
        |b, refl| {
            if let Some((x, y, scale)) = refl {
                slot.ripple = Some(MarkerRipple {
                    local_index: slot.billboards.len,
                    x,
                    y,
                    scale,
                });
            }
            slot.billboards.push(b);
        },
    );
    slot
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct StaticSceneryConfigKey {
    mesh_id: mandrake_common::FourCC,
    marker_count: usize,
    fire_enhanced: bool,
    media_ptr: usize,
    media_revision: u64,
}

impl StaticSceneryConfigKey {
    fn of(
        mesh_tag: &MeshTag,
        sprite_mgr: &SpriteManager,
        fire_enhanced: bool,
        media_revision: u64,
    ) -> Self {
        let media_ptr = sprite_mgr
            .scenery_objects
            .media
            .as_deref()
            .map_or(0, |m| m as *const _ as usize);
        Self {
            mesh_id: mesh_tag.mesh_id,
            marker_count: mesh_tag.markers.len(),
            fire_enhanced,
            media_ptr,
            media_revision,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StaticSceneryRefreshOutcome {
    pub billboards_changed: bool,
    pub ripples_updated: bool,
    pub shadows_changed: bool,
    pub lighten_shadows_changed: bool,
}

pub struct StaticSceneryRefreshInput<'a> {
    pub mesh_tag: &'a MeshTag,
    pub connectors: &'a MeshConnectorList,
    pub sprite_mgr: &'a mut SpriteManager,
    pub animator: &'a scenery::SceneryAnimator,
    pub local_time: i32,
    pub camera_eye: [f32; 3],
    pub fire_enhanced: bool,
    pub media_revision: u64,
    pub landscape_size: Option<(u32, u32)>,
}

#[derive(Default)]
pub struct StaticSceneryCache {
    config: Option<StaticSceneryConfigKey>,
    marker_to_slot: Vec<u32>,
    scenery_markers: Vec<usize>,
    slots: Vec<StaticMarkerSlot>,
    connector_markers: crate::fast_hash::FxHashSet<usize>,
    connector_billboards: Vec<BillboardInstance>,
    dirty_scratch: Vec<usize>,
}

impl StaticSceneryCache {
    pub fn invalidate(&mut self) {
        self.config = None;
    }

    fn collect_connector_markers(
        mesh_tag: &MeshTag,
        connectors: &MeshConnectorList,
    ) -> crate::fast_hash::FxHashSet<usize> {
        let mut out = crate::fast_hash::FxHashSet::default();
        if connectors.connectors.is_empty() {
            return out;
        }
        let mut wanted_ids = crate::fast_hash::FxHashSet::default();
        for chain in &connectors.connectors {
            for &id in &chain.marker_identifiers {
                if id != -1 {
                    wanted_ids.insert(id);
                }
            }
        }
        if wanted_ids.is_empty() {
            return out;
        }
        for index in scenery::scenery_marker_indices(mesh_tag) {
            if wanted_ids.contains(&mesh_tag.markers[index].marker_id) {
                out.insert(index);
            }
        }
        out
    }

    fn build_marker_index_tables(mesh_tag: &MeshTag) -> (Vec<u32>, Vec<usize>) {
        let mut marker_to_slot = vec![u32::MAX; mesh_tag.markers.len()];
        let scenery_markers: Vec<usize> = scenery::scenery_marker_indices(mesh_tag).collect();
        for (slot_idx, &marker_idx) in scenery_markers.iter().enumerate() {
            marker_to_slot[marker_idx] = slot_idx as u32;
        }
        (marker_to_slot, scenery_markers)
    }

    fn assemble_billboards_and_ripples(
        &self,
        billboards: &mut Vec<BillboardInstance>,
        ripples: &mut Vec<ReflectionRipple>,
        map_media: Option<&media::MapMedia>,
        local_time: i32,
    ) {
        billboards.clear();
        ripples.clear();
        for slot in &self.slots {
            let base = billboards.len();
            if let Some(r) = slot.ripple {
                ripples.push(ReflectionRipple {
                    index: base + usize::from(r.local_index),
                    x: r.x,
                    y: r.y,
                    scale: r.scale,
                });
            }
            billboards.extend_from_slice(slot.billboards.as_slice());
        }
        billboards.extend_from_slice(&self.connector_billboards);
        if !ripples.is_empty()
            && let Some(media) = map_media
        {
            apply_reflection_ripples(billboards, ripples, media, local_time);
        }
    }

    fn assemble_shadows(&self, shadows: &mut Vec<ObjectShadow>) {
        shadows.clear();
        for slot in &self.slots {
            if let Some(s) = &slot.shadow {
                shadows.push(s.clone());
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn build_initial(
        mesh_tag: &MeshTag,
        connectors: &MeshConnectorList,
        sprite_mgr: &mut SpriteManager,
        animator: &scenery::SceneryAnimator,
        local_time: i32,
        camera_eye: [f32; 3],
        fire_enhanced: bool,
        media_revision: u64,
    ) -> (
        Self,
        Vec<BillboardInstance>,
        Vec<ReflectionRipple>,
        Vec<ObjectShadow>,
    ) {
        sprite_mgr.scenery_objects.clear_dirty_markers();
        let config =
            StaticSceneryConfigKey::of(mesh_tag, sprite_mgr, fire_enhanced, media_revision);
        let (marker_to_slot, scenery_markers) = Self::build_marker_index_tables(mesh_tag);
        let view = SceneryView::new(mesh_tag, camera_eye, animator, 0);
        let map_media = sprite_mgr.scenery_objects.media.as_deref();
        let slots: Vec<StaticMarkerSlot> = scenery_markers
            .iter()
            .map(|&index| {
                build_static_marker_slot(
                    mesh_tag,
                    sprite_mgr,
                    map_media,
                    view,
                    fire_enhanced,
                    true,
                    index,
                )
            })
            .collect();
        let connector_markers = Self::collect_connector_markers(mesh_tag, connectors);
        let connector_billboards = generate_connector_billboards(mesh_tag, connectors, sprite_mgr);
        let cache = Self {
            config: Some(config),
            marker_to_slot,
            scenery_markers,
            slots,
            connector_markers,
            connector_billboards,
            dirty_scratch: Vec::new(),
        };
        let mut billboards = Vec::new();
        let mut ripples = Vec::new();
        let mut shadows = Vec::new();
        cache.assemble_billboards_and_ripples(&mut billboards, &mut ripples, map_media, local_time);
        cache.assemble_shadows(&mut shadows);
        debug!(
            "Constructed {} Static scenery billboard instances from original tags ({} reflections)",
            billboards
                .len()
                .saturating_sub(cache.connector_billboards.len()),
            ripples.len()
        );
        (cache, billboards, ripples, shadows)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rebuild_billboards_for_hd_upgrade(
        &mut self,
        mesh_tag: &MeshTag,
        connectors: &MeshConnectorList,
        sprite_mgr: &SpriteManager,
        animator: &scenery::SceneryAnimator,
        local_time: i32,
        camera_eye: [f32; 3],
        fire_enhanced: bool,
        media_revision: u64,
        billboards: &mut Vec<BillboardInstance>,
        ripples: &mut Vec<ReflectionRipple>,
    ) {
        let view = SceneryView::new(mesh_tag, camera_eye, animator, 0);
        let map_media = sprite_mgr.scenery_objects.media.as_deref();
        if self.config.is_some()
            && self.marker_to_slot.len() == mesh_tag.markers.len()
            && self.slots.len() == self.scenery_markers.len()
        {
            for (&index, slot) in self.scenery_markers.iter().zip(self.slots.iter_mut()) {
                let updated = build_static_marker_slot(
                    mesh_tag,
                    sprite_mgr,
                    map_media,
                    view,
                    fire_enhanced,
                    false,
                    index,
                );
                slot.billboards = updated.billboards;
                slot.ripple = updated.ripple;
            }
            self.connector_markers = Self::collect_connector_markers(mesh_tag, connectors);
            self.connector_billboards =
                generate_connector_billboards(mesh_tag, connectors, sprite_mgr);
            self.config = Some(StaticSceneryConfigKey::of(
                mesh_tag,
                sprite_mgr,
                fire_enhanced,
                media_revision,
            ));
            self.assemble_billboards_and_ripples(billboards, ripples, map_media, local_time);
        } else {
            let (mut built_billboards, built_ripples, _) = generate_scenery_billboards_with_options(
                mesh_tag,
                sprite_mgr,
                local_time,
                view,
                SceneryPart::Static,
                fire_enhanced,
                false,
            );
            built_billboards.extend(generate_connector_billboards(
                mesh_tag, connectors, sprite_mgr,
            ));
            *billboards = built_billboards;
            *ripples = built_ripples;
        }
    }

    pub fn refresh(
        &mut self,
        input: StaticSceneryRefreshInput<'_>,
        scenery_billboards: &mut Vec<BillboardInstance>,
        scenery_ripples: &mut Vec<ReflectionRipple>,
        static_shadows: &mut Vec<ObjectShadow>,
        scenery_shadow_rects: &mut Vec<mandrake_view::landscape::PixelRect>,
    ) -> StaticSceneryRefreshOutcome {
        let desired = StaticSceneryConfigKey::of(
            input.mesh_tag,
            input.sprite_mgr,
            input.fire_enhanced,
            input.media_revision,
        );
        let view = SceneryView::new(input.mesh_tag, input.camera_eye, input.animator, 0);

        if self.config != Some(desired) {
            input.sprite_mgr.scenery_objects.clear_dirty_markers();
            let map_media = input.sprite_mgr.scenery_objects.media.as_deref();
            let (marker_to_slot, scenery_markers) = Self::build_marker_index_tables(input.mesh_tag);
            let new_slots: Vec<StaticMarkerSlot> = scenery_markers
                .iter()
                .map(|&index| {
                    build_static_marker_slot(
                        input.mesh_tag,
                        input.sprite_mgr,
                        map_media,
                        view,
                        input.fire_enhanced,
                        true,
                        index,
                    )
                })
                .collect();

            let mut shadows_changed = false;
            let mut lighten_shadows_changed = false;
            if self.slots.len() == new_slots.len() && self.scenery_markers == scenery_markers {
                let mut gone_rects = Vec::new();
                let mut came_rects = Vec::new();
                for (old_slot, new_slot) in self.slots.iter().zip(&new_slots) {
                    if !opt_same_shadow(&old_slot.shadow, &new_slot.shadow) {
                        shadows_changed = true;
                        lighten_shadows_changed |=
                            opt_has_lighten(&old_slot.shadow) || opt_has_lighten(&new_slot.shadow);
                        if let Some((w, h)) = input.landscape_size {
                            if let Some(r) = old_slot
                                .shadow
                                .as_ref()
                                .and_then(|s| s.overlay().pixel_rect(w, h))
                            {
                                gone_rects.push(r);
                            }
                            if let Some(r) = new_slot
                                .shadow
                                .as_ref()
                                .and_then(|s| s.overlay().pixel_rect(w, h))
                            {
                                came_rects.push(r);
                            }
                        }
                    }
                }
                scenery_shadow_rects.extend(gone_rects);
                scenery_shadow_rects.extend(came_rects);
            } else {
                let new_shadows: Vec<ObjectShadow> =
                    new_slots.iter().filter_map(|s| s.shadow.clone()).collect();
                let same_all = static_shadows.len() == new_shadows.len()
                    && static_shadows
                        .iter()
                        .zip(&new_shadows)
                        .all(|(a, b)| a.same_shadow(b));
                if !same_all {
                    shadows_changed = true;
                    lighten_shadows_changed = true;
                    if let Some((w, h)) = input.landscape_size {
                        scenery_shadow_rects.extend(changed_shadow_rects(
                            static_shadows,
                            &new_shadows,
                            (w, h),
                        ));
                    }
                }
            }

            self.marker_to_slot = marker_to_slot;
            self.scenery_markers = scenery_markers;
            self.slots = new_slots;
            self.connector_markers =
                Self::collect_connector_markers(input.mesh_tag, input.connectors);
            self.connector_billboards =
                generate_connector_billboards(input.mesh_tag, input.connectors, input.sprite_mgr);
            self.config = Some(desired);
            self.assemble_billboards_and_ripples(
                scenery_billboards,
                scenery_ripples,
                map_media,
                input.local_time,
            );
            if shadows_changed {
                self.assemble_shadows(static_shadows);
            }
            return StaticSceneryRefreshOutcome {
                billboards_changed: true,
                ripples_updated: true,
                shadows_changed,
                lighten_shadows_changed,
            };
        }

        let mut dirty = std::mem::take(&mut self.dirty_scratch);
        input
            .sprite_mgr
            .scenery_objects
            .take_dirty_markers_sorted(&mut dirty);
        let map_media = input.sprite_mgr.scenery_objects.media.as_deref();

        let mut billboards_changed = false;
        let mut ripples_changed = false;
        let mut shadows_changed = false;
        let mut lighten_shadows_changed = false;
        let mut connectors_dirty = false;
        let mut gone_rects = Vec::new();
        let mut came_rects = Vec::new();

        for &marker_index in &dirty {
            let Some(&slot_idx) = self
                .marker_to_slot
                .get(marker_index)
                .filter(|&&s| s != u32::MAX)
            else {
                continue;
            };
            if !self.connector_markers.is_empty() && self.connector_markers.contains(&marker_index)
            {
                connectors_dirty = true;
            }
            let new_slot = build_static_marker_slot(
                input.mesh_tag,
                input.sprite_mgr,
                map_media,
                view,
                input.fire_enhanced,
                true,
                marker_index,
            );
            let old_slot = &self.slots[slot_idx as usize];
            if !opt_same_shadow(&old_slot.shadow, &new_slot.shadow) {
                shadows_changed = true;
                lighten_shadows_changed |=
                    opt_has_lighten(&old_slot.shadow) || opt_has_lighten(&new_slot.shadow);
                if let Some((w, h)) = input.landscape_size {
                    if let Some(r) = old_slot
                        .shadow
                        .as_ref()
                        .and_then(|s| s.overlay().pixel_rect(w, h))
                    {
                        gone_rects.push(r);
                    }
                    if let Some(r) = new_slot
                        .shadow
                        .as_ref()
                        .and_then(|s| s.overlay().pixel_rect(w, h))
                    {
                        came_rects.push(r);
                    }
                }
            }
            if old_slot.ripple != new_slot.ripple
                || old_slot.billboards.len != new_slot.billboards.len
            {
                ripples_changed = true;
            }
            if old_slot.billboards != new_slot.billboards {
                billboards_changed = true;
            }
            self.slots[slot_idx as usize] = new_slot;
        }
        self.dirty_scratch = dirty;

        if connectors_dirty {
            let new_connectors =
                generate_connector_billboards(input.mesh_tag, input.connectors, input.sprite_mgr);
            if new_connectors != self.connector_billboards {
                self.connector_billboards = new_connectors;
                billboards_changed = true;
            }
        }

        let rebuild_billboards = billboards_changed || ripples_changed;
        let mut ripples_updated = false;
        if rebuild_billboards {
            self.assemble_billboards_and_ripples(
                scenery_billboards,
                scenery_ripples,
                map_media,
                input.local_time,
            );
            ripples_updated = true;
        } else if !scenery_ripples.is_empty()
            && let Some(media) = map_media
        {
            apply_reflection_ripples(scenery_billboards, scenery_ripples, media, input.local_time);
            ripples_updated = true;
        }

        if shadows_changed {
            scenery_shadow_rects.extend(gone_rects);
            scenery_shadow_rects.extend(came_rects);
            self.assemble_shadows(static_shadows);
        }

        StaticSceneryRefreshOutcome {
            billboards_changed: rebuild_billboards,
            ripples_updated,
            shadows_changed,
            lighten_shadows_changed,
        }
    }
}

type ShadowBucketKey = (i32, i32, u16, u16, u16, u32);
type ShadowBucketMap<'a> = crate::fast_hash::FxHashMap<ShadowBucketKey, Vec<&'a ObjectShadow>>;

fn shadow_bucket_key(s: &ObjectShadow) -> ShadowBucketKey {
    (
        s.x,
        s.y,
        s.intensity,
        s.shadow.width,
        s.shadow.height,
        s.shadow.flags,
    )
}

pub fn changed_shadow_rects(
    old: &[ObjectShadow],
    new: &[ObjectShadow],
    (map_w, map_h): (u32, u32),
) -> Vec<mandrake_view::landscape::PixelRect> {
    let mut old_by_key = ShadowBucketMap::default();
    for s in old {
        old_by_key.entry(shadow_bucket_key(s)).or_default().push(s);
    }
    let mut new_by_key = ShadowBucketMap::default();
    for s in new {
        new_by_key.entry(shadow_bucket_key(s)).or_default().push(s);
    }
    let contains = |map: &ShadowBucketMap<'_>, target: &ObjectShadow| {
        map.get(&shadow_bucket_key(target))
            .is_some_and(|list| list.iter().any(|s| s.same_shadow(target)))
    };
    let gone = old.iter().filter(|s| !contains(&new_by_key, s));
    let came = new.iter().filter(|s| !contains(&old_by_key, s));
    gone.chain(came)
        .filter_map(|s| s.overlay().pixel_rect(map_w, map_h))
        .collect()
}

fn connector_attach_point(
    mesh_tag: &MeshTag,
    sprite_mgr: &SpriteManager,
    definition: &ConnectorTag,
    marker_identifier: i16,
) -> Option<[f32; 3]> {
    if marker_identifier == -1 {
        return None;
    }
    let index = scenery::scenery_marker_indices(mesh_tag)
        .find(|&i| mesh_tag.markers[i].marker_id == marker_identifier)?;
    let (marker, visual, object) = scenery_object_shape(mesh_tag, sprite_mgr, index, false)?;
    let scaled = |bound: i16| ((i32::from(bound) * i32::from(object.scale)) >> 8) as i16;
    let bounds = visual.object_bounds;
    let sum = i32::from(scaled(bounds.bottom)) + i32::from(scaled(bounds.top));
    let height = (sum * i32::from(definition.height_fraction)) >> 8;

    let (wx, _my, wz) = mesh_tag.marker_world_position(marker, 1.0);
    let wy = (marker.z + height) as f32 / MarkerEntry::WORLD_ONE;
    Some([wx, wy, wz])
}

pub fn generate_connector_billboards(
    mesh_tag: &MeshTag,
    connectors: &MeshConnectorList,
    sprite_mgr: &SpriteManager,
) -> Vec<BillboardInstance> {
    let mut instances = Vec::new();
    let Some(visual) = &sprite_mgr.connector_visual else {
        return instances;
    };
    let Some(frame) = sprite_mgr.atlas.frame(visual.frame_index) else {
        return instances;
    };

    let mut span_count = 0usize;
    for chain in &connectors.connectors {
        let points: Vec<Option<[f32; 3]>> = chain
            .marker_identifiers
            .iter()
            .map(|&id| connector_attach_point(mesh_tag, sprite_mgr, &visual.definition, id))
            .collect();

        for (i, j) in connector_chain_spans(&points) {
            let (Some(p0), Some(p1)) = (points[i], points[j]) else {
                continue;
            };
            let strip =
                ConnectorStrip::from_atlas_frame(frame, visual.rect, MarkerEntry::WORLD_ONE);
            let d = ((p1[0] - p0[0]).powi(2) + (p1[1] - p0[1]).powi(2) + (p1[2] - p0[2]).powi(2))
                .sqrt();
            let segments = visual.definition.segment_count(d);
            instances.extend(connector_span_instances(p0, p1, segments, &strip));
            span_count += 1;
        }
    }

    info!(
        "Constructed {} connector wire spans ({} strip quads) from {} mesh connector chains",
        span_count,
        instances.len(),
        connectors.connectors.len()
    );
    instances
}
