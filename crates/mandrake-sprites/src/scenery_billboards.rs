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
        let in_history = sprite_mgr.scenery_objects.history.contains_key(&index);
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
                shadows.push(s);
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
                instances.push(inst);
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
            instances.extend(copy);
            instances.extend(own);
            if let Some(r) = reflection {
                ripples.push(ReflectionRipple {
                    index: instances.len(),
                    x,
                    y,
                    scale: object.scale,
                });
                instances.push(r);
            }
        }
    };

    if part == SceneryPart::Dynamic {
        let generation = sprite_mgr.scenery_objects.generation;
        let rebuild = sprite_mgr
            .dynamic_scenery
            .borrow()
            .as_ref()
            .is_none_or(|(g, _)| *g != generation);
        if rebuild {
            let mut indices = Vec::new();
            for index in scenery::scenery_marker_indices(mesh_tag) {
                let in_history = sprite_mgr.scenery_objects.history.contains_key(&index);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn object_shadow_origin_recovers_world_position() {
        let shadow = ShadowSprite {
            flags: 1,
            offset_x: 32 << 16,
            offset_y: -18 << 16,
            width: 64,
            height: 64,
            pixels: Arc::from([0u8; 4]),
        };
        let placed = ObjectShadow::at((12_345, 67_890), 0x8000, &shadow);
        assert_ne!((placed.x, placed.y), (12_345, 67_890));
        assert_eq!(placed.origin(), (12_345, 67_890));
    }
}
