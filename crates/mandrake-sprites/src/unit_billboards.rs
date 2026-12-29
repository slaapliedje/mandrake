use crate::corpse;
use crate::interface_state;
use crate::media;
use crate::object_bounds;
use crate::object_sprites::{
    DrawnObject, OUTER_RING_OPACITY, ObjectDraw, ObjectKind, ObjectSprites, drawn_at_point,
    drawn_point, object_draw, object_draw_into, push_kept,
};
use crate::overlays::{
    object_overlay, object_selection_overlays, unit_overlay, unit_selection_overlays,
};
use crate::region::point_in_region;
use crate::region_view::SunCasterSink;
use crate::shadowgen;
use crate::shadows::{ObjectShadow, placed_shadow};
use crate::sprite_manager::SpriteManager;
use crate::unit_anim::{SequenceVisual, UnitAnimator, UnitSpriteVisual};
use crate::world_view::{ClientRules, UnitPose, ViewUnit, WorldView};
use mandrake_tag::{MarkerEntry, MeshTag};
use mandrake_view::projectile::{EngineViewRows, bob_offset, fade_ratio};
use mandrake_view::view_region::ViewRegion;
use mandrake_view::{billboard::BillboardInstance, camera::Camera, selection};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct MonsterShadowKey {
    collection: mandrake_common::FourCC,
    sequence: u8,
    frame: i32,
    view: u8,
    facing: u16,
    scale: i32,
    flags: u32,
    world: [i32; 3],
    top: i16,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ProjectileShadowKey {
    collection: mandrake_common::FourCC,
    sequence: u8,
    frame: i32,
    view: u8,
    facing: u16,
    scale: i32,
    flags: u32,
    world: [i32; 3],
    transfer: (u8, u8, u8),
    bob_height: i32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ShadowCacheContext {
    mesh_id: mandrake_common::FourCC,
    media_ptr: usize,
    media_revision: u64,
    stopped: bool,
}

/// The one sprite of an object at rest, and what it was made from.
struct RestingSprite {
    object: DrawnObject,
    camera_ground: (i32, i32),
    sprite: BillboardInstance,
}

#[derive(Default)]
pub struct UnitShadowCache {
    /// Keep the sprites of objects at rest while the camera stands. Only for a client whose
    /// sprite atlases and media stay as they are for the cache's life.
    pub keep_resting_sprites: bool,
    /// By object index.
    resting: crate::fasthash::FastMap<i32, RestingSprite>,
    last_ground: Option<(i32, i32)>,
    camera_stands: bool,
    context: Option<ShadowCacheContext>,
    prev_monsters: Vec<(MonsterShadowKey, Option<ObjectShadow>)>,
    monster_map: crate::fasthash::FastMap<MonsterShadowKey, Option<ObjectShadow>>,
    prev_objects: Vec<(ProjectileShadowKey, Option<ObjectShadow>)>,
    object_map: crate::fasthash::FastMap<ProjectileShadowKey, Option<ObjectShadow>>,
}

impl UnitShadowCache {
    fn begin_frame(
        &mut self,
        mesh_tag: &MeshTag,
        sprite_mgr: &SpriteManager,
        media_revision: u64,
        stopped: bool,
    ) {
        let ctx = ShadowCacheContext {
            mesh_id: mesh_tag.mesh_id,
            media_ptr: sprite_mgr
                .scenery_objects
                .media
                .as_deref()
                .map_or(0, |m| m as *const _ as usize),
            media_revision,
            stopped,
        };
        if self.context != Some(ctx) {
            self.prev_monsters.clear();
            self.monster_map.clear();
            self.prev_objects.clear();
            self.object_map.clear();
            self.resting.clear();
            self.context = Some(ctx);
        }
        if self.monster_map.len() > 4096 {
            self.monster_map.clear();
        }
        if self.object_map.len() > 8192 {
            self.object_map.clear();
        }
    }

    /// The kept sprite of `o`, if it is still right.
    fn resting_sprite(&self, o: &DrawnObject, ground: (i32, i32)) -> Option<&BillboardInstance> {
        let kept = self.resting.get(&o.object)?;
        (kept.camera_ground == ground && kept.object == *o).then_some(&kept.sprite)
    }

    /// Keeps `sprites` for `o` if it is one sprite that only the object and the camera decide.
    fn keep_resting(
        &mut self,
        o: &DrawnObject,
        frame: &crate::object_sprites::ObjectFrame<'_, SpriteManager>,
        sprites: &[BillboardInstance],
    ) {
        const REFLECTED: u32 = mandrake_view::billboard::BILLBOARD_FLAG_REFLECTION;
        let &[sprite] = sprites else {
            return;
        };
        let media = frame.sprites.scenery_objects.media.as_deref();
        if self.camera_stands
            && o.object >= 0
            && sprite.flags & REFLECTED == 0
            && media.is_none_or(|m| m.cell_is_plain(o.world[0], o.world[1]))
            && drawn_at_point(o, frame)
        {
            if self.resting.len() > 4096 {
                self.resting.clear();
            }
            let kept = RestingSprite {
                object: *o,
                camera_ground: frame.camera_ground,
                sprite,
            };
            self.resting.insert(o.object, kept);
        }
    }

    fn finish_frame(&mut self, monster_count: usize, object_count: usize) {
        self.prev_monsters.truncate(monster_count);
        self.prev_objects.truncate(object_count);
    }

    fn monster_shadow(
        &mut self,
        slot: usize,
        mesh_tag: &MeshTag,
        sprite_mgr: &SpriteManager,
        o: &DrawnObject,
    ) -> Option<ObjectShadow> {
        let m = o.monster.as_ref()?;
        let key = MonsterShadowKey {
            collection: o.collection,
            sequence: o.sequence,
            frame: o.frame,
            view: o.view,
            facing: o.facing,
            scale: o.scale,
            flags: o.flags,
            world: o.world,
            top: m.bounds.top,
        };
        if let Some((prev_key, prev_val)) = self.prev_monsters.get(slot)
            && *prev_key == key
        {
            return prev_val.clone();
        }
        let computed = if let Some(cached) = self.monster_map.get(&key) {
            cached.clone()
        } else {
            let s = unit_contact_shadow(mesh_tag, sprite_mgr, o);
            self.monster_map.insert(key, s.clone());
            s
        };
        if slot < self.prev_monsters.len() {
            self.prev_monsters[slot] = (key, computed.clone());
        } else {
            debug_assert_eq!(slot, self.prev_monsters.len());
            self.prev_monsters.push((key, computed.clone()));
        }
        computed
    }

    fn projectile_shadow(
        &mut self,
        slot: usize,
        mesh_tag: &MeshTag,
        o: &DrawnObject,
        frame: &corpse::ProjectileFrame<'_>,
    ) -> Option<ObjectShadow> {
        const OBJECT_FLAG_NO_OVERLAY: u32 = 0x20_0000;
        let skip = o.flags & (OBJECT_FLAG_NO_OVERLAY | media::OBJECT_FLAG_MEDIA_SURFACE) != 0
            || o.hidden
            || o.sequence == 0xff
            || (frame.stopped && o.kind == ObjectKind::Projectile);
        if skip {
            return None;
        }
        let bob_height = if o.flags & 0x800 == 0 && o.flags & 0x1020 != 0x1020 {
            0
        } else {
            bob_offset(
                o.flags,
                o.object,
                frame.tick,
                &mandrake_math::engine::trig_tables().cosine,
            )
        };
        let key = ProjectileShadowKey {
            collection: o.collection,
            sequence: o.sequence,
            frame: o.frame,
            view: o.view,
            facing: o.facing,
            scale: o.scale,
            flags: o.flags,
            world: o.world,
            transfer: o.transfer,
            bob_height,
        };
        if let Some((prev_key, prev_val)) = self.prev_objects.get(slot)
            && *prev_key == key
        {
            return prev_val.clone();
        }
        let computed = if let Some(cached) = self.object_map.get(&key) {
            cached.clone()
        } else {
            let s = projectile_shadow_uncached(mesh_tag, o, frame, bob_height);
            self.object_map.insert(key, s.clone());
            s
        };
        if slot < self.prev_objects.len() {
            self.prev_objects[slot] = (key, computed.clone());
        } else {
            debug_assert_eq!(slot, self.prev_objects.len());
            self.prev_objects.push((key, computed.clone()));
        }
        computed
    }
}

pub fn drawn_surface_position(
    unit: &(impl UnitPose + ?Sized),
    animator: &UnitAnimator,
) -> [f32; 3] {
    let mut position = animator.drawn_position(unit);
    position[1] += animator.bob_height(unit.id()) as f32 / MarkerEntry::WORLD_ONE;
    position
}

pub fn drawn_unit_bounds(
    unit: &(impl UnitPose + ?Sized),
    visual: &UnitSpriteVisual,
    sequence: &SequenceVisual,
    animator: &UnitAnimator,
) -> selection::ObjectBounds {
    let scale = unit_object_scale(unit, visual) as i16;
    let of = |index: Option<usize>| {
        let s = index
            .and_then(|i| visual.sequences.get(&i))
            .unwrap_or(sequence);
        selection::ObjectBounds::from_sequence(s.object_bounds, scale)
    };
    let (history, live, fraction) = animator.bounds_sequences(unit.id());
    object_bounds::interpolated_bounds(of(history), of(live), fraction)
}

pub fn unit_object_scale(unit: &(impl UnitPose + ?Sized), visual: &UnitSpriteVisual) -> u16 {
    unit.object().map_or_else(
        || {
            visual
                .object
                .map_or(selection::OBJECT_SCALE_ONE as u16, |d| d.scale)
        },
        |o| o.scale,
    )
}

pub fn unit_original_vitality(
    unit: &(impl UnitPose + ?Sized),
    def: &mandrake_tag::ObjectDefinition,
) -> i16 {
    unit.object().map_or(def.vitality as i16, |o| o.vitality)
}

/// Where [`generate_unit_billboards_into`] puts the ground overlays (shadows, glows) it makes.
pub struct ShadowList<'a> {
    pub list: &'a mut Vec<ObjectShadow>,
    /// The monsters' shadows too, not only the other objects' overlays.
    pub monsters: bool,
}

#[allow(clippy::too_many_arguments)]
pub fn generate_unit_billboards_into(
    mesh_tag: &MeshTag,
    view: &WorldView,
    camera: &Camera,
    animator: &UnitAnimator,
    sprite_mgr: &SpriteManager,
    viewport: (u32, u32),
    iface: &interface_state::InterfaceView,
    region: Option<&ViewRegion>,
    fire_enhanced: bool,
    proj_defs: Option<&std::collections::HashMap<i32, mandrake_common::FourCC>>,
    proj_config: Option<&dyn crate::fire_kind::ProjectileGlow>,
    mut shadow_cache: Option<&mut UnitShadowCache>,
    media_revision: u64,
    mut sun_shadow_casters: Option<SunCasterSink<'_>>,
    instances: &mut Vec<BillboardInstance>,
    shadows: Option<ShadowList<'_>>,
) {
    let (mut shadows, monster_shadows) = match shadows {
        Some(s) => (Some(s.list), s.monsters),
        None => (None, false),
    };
    let projectile_frame = projectile_frame(view, camera, sprite_mgr);
    if let Some(cache) = shadow_cache.as_deref_mut() {
        cache.begin_frame(
            mesh_tag,
            sprite_mgr,
            media_revision,
            projectile_frame.stopped,
        );
        let ground = Some(projectile_frame.camera_ground);
        cache.camera_stands = cache.last_ground == ground;
        cache.last_ground = ground;
    }
    let parasites = &view.parasites;
    let object_frame = projectile_frame.objects();
    let view_rows = mandrake_view::projectile::EngineViewRows::from_camera_axes(
        object_frame.axes.0,
        object_frame.axes.1,
        object_frame.axes.2,
    );
    let world_frame =
        mandrake_view::model_surfaces::WorldFrame::new(mesh_tag.cell_width, mesh_tag.cell_height);
    let map_media = sprite_mgr.scenery_objects.media.as_deref();

    let mut monster_slot = 0usize;
    // Without a list, or a list that leaves them out (a client that draws only the objects'
    // glows), the monsters' shadows are not made: this loop's only output is the list.
    let monster_shadows = if monster_shadows {
        &view.monsters[..]
    } else {
        &[]
    };
    for o in monster_shadows {
        let shadow = match shadow_cache.as_deref_mut() {
            Some(cache) if o.monster.is_some() => {
                let s = cache.monster_shadow(monster_slot, mesh_tag, sprite_mgr, o);
                monster_slot += 1;
                s
            }
            _ => object_shadow(mesh_tag, o, &projectile_frame),
        };
        if let (Some(s), Some(list)) = (shadow, shadows.as_deref_mut()) {
            list.push(s);
        }
    }

    let mut draw = ObjectDraw::default();
    for o in &view.monsters {
        if let Some(region) = region
            && let Some(m) = &o.monster
            && !o.hidden
            && o.sequence != 0xff
            && !point_in_region(region, &world_frame, o.position)
            && !sprite_mgr.unit_sequence_has_velocity_aligned(o.collection, o.sequence)
            && (parasites.is_empty() || !parasites.iter().any(|(host, _)| *host == m.id))
        {
            if let Some(map) = map_media {
                let [x, y, z] = o.world;
                let pos = (x, y, z);
                let mut tracked = sprite_mgr.unit_media.borrow_mut();
                if tracked.get(&m.id).is_none_or(|p| p.position != pos) {
                    let top = i32::from(m.bounds.top);
                    let now = map.update_monster_media(
                        tracked.get(&m.id).copied(),
                        pos,
                        top,
                        m.definition_199,
                    );
                    tracked.insert(m.id, now);
                }
            }
            if let Some(sink) = sun_shadow_casters.as_mut()
                && sink.contains_xz(o.position)
                && let Some(draw) = object_draw(o, &object_frame, &view_rows)
                && let Some(mut own) = draw.own
            {
                if m.outer_ring && !draw.whole {
                    own.tint[3] *= OUTER_RING_OPACITY;
                }
                if mandrake_view::billboard::is_sun_shadow_caster_billboard(&own) {
                    sink.out.push(own);
                }
            }
            continue;
        }
        if !object_draw_into(o, &object_frame, &view_rows, &mut draw) {
            continue;
        }
        if let Some(m) = &o.monster {
            let Some(own) = draw.own.as_mut() else {
                continue;
            };
            if m.outer_ring {
                if !draw.whole {
                    own.tint[3] *= OUTER_RING_OPACITY;
                }
                if let Some(r) = draw.reflection.as_mut() {
                    r.tint[3] *= OUTER_RING_OPACITY;
                }
            }
        }
        push_kept(instances, &draw.copy);
        push_kept(instances, &draw.own);
        if let Some(m) = &o.monster
            && let Some(unit) = view.unit(m.id)
        {
            let outer_ring = m.outer_ring;
            if !parasites.is_empty() {
                for (_, p) in parasites.iter().filter(|(host, _)| *host == unit.id) {
                    let start = instances.len();
                    crate::object_sprites::push_object_instances_with_rows(
                        p,
                        &object_frame,
                        &view_rows,
                        instances,
                    );
                    let mut i = start;
                    while i < instances.len() {
                        if instances[i].flags & mandrake_view::billboard::BILLBOARD_FLAG_REFLECTION
                            != 0
                        {
                            instances.remove(i);
                        } else {
                            if outer_ring {
                                instances[i].tint[3] *= OUTER_RING_OPACITY;
                            }
                            i += 1;
                        }
                    }
                }
            }
            if let Some(colors) = &sprite_mgr.interface_colors
                && let Some(visual) = sprite_mgr.unit_visuals.get(&unit.archetype)
                && let Some(overlay) =
                    unit_overlay(&view.game, unit, visual, sprite_mgr, iface, draw.whole)
            {
                instances.extend(unit_selection_overlays(
                    unit,
                    drawn_point(o, &ClientRules::MYTH2, view.tick as i32),
                    visual,
                    m.bounds,
                    colors,
                    camera,
                    viewport,
                    overlay,
                ));
            }
        }
        push_kept(instances, &draw.reflection);
    }

    let mut shadow_slot = 0usize;
    for object in &view.objects {
        let seen = animator.other_object_visibility(
            object.flags,
            object_kind(object),
            (object.world[0], object.world[1]),
        );
        if seen.is_some_and(|v| !v.drawn) {
            continue;
        }
        let obj_shadow = match shadow_cache.as_deref_mut() {
            Some(cache) => {
                const OBJECT_FLAG_NO_OVERLAY: u32 = 0x20_0000;
                let skip =
                    object.flags & (OBJECT_FLAG_NO_OVERLAY | media::OBJECT_FLAG_MEDIA_SURFACE) != 0
                        || object.hidden
                        || object.sequence == 0xff
                        || (projectile_frame.stopped && object.kind == ObjectKind::Projectile);
                if skip {
                    None
                } else {
                    let s =
                        cache.projectile_shadow(shadow_slot, mesh_tag, object, &projectile_frame);
                    shadow_slot += 1;
                    s
                }
            }
            None => object_shadow(mesh_tag, object, &projectile_frame),
        };
        let is_lighten = obj_shadow
            .as_ref()
            .is_some_and(|s| s.overlay().mode == mandrake_view::landscape::OverlayMode::Lighten);
        if let Some(list) = shadows.as_deref_mut() {
            list.extend(obj_shadow);
        }
        if let Some(region) = region
            && !point_in_region(region, &world_frame, object.position)
            && (!sprite_mgr
                .corpse_sprites
                .sequence_has_velocity_aligned(object.collection, object.sequence)
                || drawn_at_point(object, &object_frame))
        {
            if let Some(sink) = sun_shadow_casters.as_mut()
                && object.flags & media::OBJECT_FLAG_MEDIA_SURFACE == 0
                && !seen.is_some_and(|v| !v.full)
                && sink.contains_xz(object.position)
            {
                let start = sink.out.len();
                crate::object_sprites::push_object_instances_with_rows(
                    object,
                    &object_frame,
                    &view_rows,
                    sink.out,
                );
                let mut write = start;
                for read in start..sink.out.len() {
                    let b = sink.out[read];
                    if mandrake_view::billboard::is_sun_shadow_caster_billboard(&b) {
                        if write != read {
                            sink.out[write] = b;
                        }
                        write += 1;
                    }
                }
                sink.out.truncate(write);
            }
            continue;
        }
        let start = instances.len();
        // At rest and not bobbing.
        let resting = shadow_cache.as_deref_mut().filter(|c| {
            c.keep_resting_sprites
                && object.kind == ObjectKind::Dormant
                && object.flags & 0x800 == 0
                && object.flags & 0x1020 != 0x1020
        });
        if let Some(sprite) = resting
            .as_deref()
            .and_then(|c| c.resting_sprite(object, object_frame.camera_ground))
        {
            instances.extend_from_slice(std::slice::from_ref(sprite));
        } else {
            crate::object_sprites::push_object_instances_with_rows(
                object,
                &object_frame,
                &view_rows,
                instances,
            );
            if let Some(cache) = resting {
                cache.keep_resting(object, &object_frame, &instances[start..]);
            }
        }
        if fire_enhanced {
            let proj_def = if object.kind == ObjectKind::Projectile {
                proj_defs.and_then(|m| m.get(&object.object).copied())
            } else {
                None
            };
            let fire_flag = crate::fire_kind::classify_drawn_object_with_glow(
                object.collection,
                object.sequence,
                object.scale,
                object.monster.is_some(),
                is_lighten,
                proj_def,
                proj_config,
            )
            .billboard_flag();
            if fire_flag != 0 {
                let skip_mask = mandrake_view::billboard::BILLBOARD_FLAG_REFLECTION
                    | mandrake_view::billboard::BILLBOARD_FLAG_SUBMERGED
                    | mandrake_view::billboard::BILLBOARD_FLAG_INTERFACE_RECT;
                for instance in &mut instances[start..] {
                    if instance.flags & skip_mask == 0 {
                        instance.flags |= fire_flag;
                    }
                }
            }
        }
        if object.flags & media::OBJECT_FLAG_MEDIA_SURFACE != 0
            && let Some(map) = map_media
        {
            let surface = media::MapMedia::surface_effect_instance(
                &instances[start..],
                media_surface_ripple(map, object, projectile_frame.local_time),
            );
            instances.truncate(start);
            instances.extend(surface);
        }
        if seen.is_some_and(|v| !v.full) {
            for instance in &mut instances[start..] {
                instance.tint[3] *= OUTER_RING_OPACITY;
            }
        }
        let framed = instances.len() > start;
        if framed {
            instances.extend(object_frame_overlays(
                object,
                &projectile_frame,
                &view.game,
                iface,
                camera,
                viewport,
            ));
        }
    }

    if let Some(cache) = shadow_cache {
        cache.finish_frame(monster_slot, shadow_slot);
    }
}

fn object_frame_overlays(
    object: &DrawnObject,
    frame: &corpse::ProjectileFrame<'_>,
    game: &crate::world_view::ViewGame,
    iface: &interface_state::InterfaceView,
    camera: &Camera,
    viewport: (u32, u32),
) -> Vec<BillboardInstance> {
    let sprite_mgr = frame.sprite_mgr;
    let (Some(overlay), Some(colors)) = (
        object_overlay(game, object.object, object.flags, iface),
        sprite_mgr.interface_colors.as_ref(),
    ) else {
        return Vec::new();
    };
    let Some(sequence) = sprite_mgr.sequence(object) else {
        return Vec::new();
    };
    let scale = i16::try_from(object.scale).unwrap_or(selection::OBJECT_SCALE_ONE);
    let bounds = selection::ObjectBounds::from_sequence(sequence.object_bounds, scale);
    object_selection_overlays(
        drawn_point(object, &ClientRules::MYTH2, frame.tick),
        bounds,
        colors,
        camera,
        viewport,
        overlay,
    )
}

fn projectile_frame<'a>(
    view: &WorldView,
    camera: &Camera,
    sprite_mgr: &'a SpriteManager,
) -> corpse::ProjectileFrame<'a> {
    let eye = camera.eye_position();
    corpse::ProjectileFrame {
        sprite_mgr,
        camera_ground: view.ground_point([eye[0], eye[2]]),
        axes: camera.view_axes(),
        tick: view.tick as i32,
        local_time: media::local_time(view.tick),
        stopped: sprite_mgr.projfx_log.is_none() && view.engine_stopped,
    }
}

fn object_kind(object: &DrawnObject) -> u8 {
    match object.kind {
        ObjectKind::Projectile => 3,
        ObjectKind::Dormant => 4,
        ObjectKind::Copy => 5,
    }
}

pub fn drawn_object_sprites(
    view: &WorldView,
    camera: &Camera,
    animator: &UnitAnimator,
    sprite_mgr: &SpriteManager,
) -> Vec<(i32, BillboardInstance)> {
    let frame = projectile_frame(view, camera, sprite_mgr);
    let object_frame = frame.objects();
    let view_rows = mandrake_view::projectile::EngineViewRows::from_camera_axes(
        object_frame.axes.0,
        object_frame.axes.1,
        object_frame.axes.2,
    );
    let mut out = Vec::new();
    let mut scratch = Vec::new();
    for object in &view.objects {
        let seen = animator.other_object_visibility(
            object.flags,
            object_kind(object),
            (object.world[0], object.world[1]),
        );
        if seen.is_some_and(|v| !v.drawn) {
            continue;
        }
        scratch.clear();
        crate::object_sprites::push_object_instances_with_rows(
            object,
            &object_frame,
            &view_rows,
            &mut scratch,
        );
        out.extend(scratch.drain(..).map(|i| (object.object, i)));
    }
    out
}

fn media_surface_ripple(map: &media::MapMedia, view: &DrawnObject, local_time: i32) -> f32 {
    if view.velocity != [0; 3] {
        return 0.0;
    }
    media::MapMedia::ripple_render(
        map.ripple(view.world[0], view.world[1], local_time),
        u16::try_from(view.scale).unwrap_or(selection::OBJECT_SCALE_ONE as u16),
    )
}

pub fn object_shadow(
    mesh_tag: &MeshTag,
    view: &DrawnObject,
    frame: &corpse::ProjectileFrame<'_>,
) -> Option<ObjectShadow> {
    if view.monster.is_some() {
        return unit_contact_shadow(mesh_tag, frame.sprite_mgr, view);
    }
    const OBJECT_FLAG_NO_OVERLAY: u32 = 0x20_0000;
    if view.flags & (OBJECT_FLAG_NO_OVERLAY | media::OBJECT_FLAG_MEDIA_SURFACE) != 0
        || view.hidden
        || view.sequence == 0xff
        || (frame.stopped && view.kind == ObjectKind::Projectile)
    {
        return None;
    }
    let bob_height = if view.flags & 0x800 == 0 && view.flags & 0x1020 != 0x1020 {
        0
    } else {
        bob_offset(
            view.flags,
            view.object,
            frame.tick,
            &mandrake_math::engine::trig_tables().cosine,
        )
    };
    projectile_shadow_uncached(mesh_tag, view, frame, bob_height)
}

fn projectile_shadow_uncached(
    mesh_tag: &MeshTag,
    view: &DrawnObject,
    frame: &corpse::ProjectileFrame<'_>,
    bob_height: i32,
) -> Option<ObjectShadow> {
    let sprite_mgr = frame.sprite_mgr;
    let sequence = sprite_mgr
        .corpse_sprites
        .sequences
        .get(&(view.collection, view.sequence))?;
    let frames = sequence.frames.len();
    let visual = sequence
        .frames
        .get(usize::try_from(view.frame).unwrap_or(0) % frames.max(1))?;
    let [x, y, z] = view.world;
    if let Some(surface) = sprite_mgr
        .scenery_objects
        .media
        .as_deref()
        .and_then(|m| m.submerged_surface(x, y))
        && z <= i32::from(surface)
    {
        return None;
    }
    let scale = u16::try_from(view.scale).unwrap_or(selection::OBJECT_SCALE_ONE as u16);
    let shadow = shadowgen::drawn_shadow(
        &sequence.sequence,
        visual,
        &shadowgen::ShadowObject {
            facing: view.facing,
            stored_view: view.view.into(),
            scale,
            flags: view.flags,
        },
    )?;
    let (mode, count, period) = view.transfer;
    let phase = fade_ratio(count, period).unwrap_or(0) as i16;
    placed_shadow(
        mesh_tag,
        &shadow,
        (x, y, z + bob_height),
        (mode as i8, phase),
    )
}

fn unit_contact_shadow(
    mesh_tag: &MeshTag,
    sprite_mgr: &crate::sprite_manager::SpriteManager,
    o: &DrawnObject,
) -> Option<ObjectShadow> {
    let m = o.monster.as_ref()?;
    let sequence = ObjectSprites::sequence(sprite_mgr, o)?;
    let frame = sequence
        .frames
        .get(usize::try_from(o.frame).unwrap_or(0) % sequence.frames.len().max(1))?;
    let shadow = shadowgen::drawn_shadow(
        &sequence.sequence,
        frame,
        &shadowgen::ShadowObject {
            facing: o.facing,
            stored_view: o.view.into(),
            scale: u16::try_from(o.scale).unwrap_or(selection::OBJECT_SCALE_ONE as u16),
            flags: o.flags,
        },
    )?;
    let [x, y, z] = o.world;
    crate::shadows::object_shadow(
        mesh_tag,
        sprite_mgr.scenery_objects.media.as_deref(),
        &shadow,
        (x, y, z),
        i32::from(m.bounds.top),
    )
}

pub fn drawn_unit_sprite(
    unit: &ViewUnit,
    view: &WorldView,
    camera: &Camera,
    animator: &UnitAnimator,
    sprite_mgr: &SpriteManager,
) -> Option<BillboardInstance> {
    let o = unit_object(unit, &view.game, animator, sprite_mgr)?;
    drawn_monster_sprite(&o, view, camera, sprite_mgr)
}

pub fn drawn_monster_sprite(
    o: &DrawnObject,
    view: &WorldView,
    camera: &Camera,
    sprite_mgr: &SpriteManager,
) -> Option<BillboardInstance> {
    let frame = projectile_frame(view, camera, sprite_mgr);
    let frame = frame.objects();
    let rows = EngineViewRows::from_camera_axes(frame.axes.0, frame.axes.1, frame.axes.2);
    object_draw(o, &frame, &rows)?.own
}

pub fn unit_object(
    unit: &ViewUnit,
    game: &crate::world_view::ViewGame,
    animator: &UnitAnimator,
    sprite_mgr: &SpriteManager,
) -> Option<DrawnObject> {
    let visual = sprite_mgr.unit_visuals.get(&unit.archetype)?;
    let drawn = animator.drawn(unit);
    if drawn.hidden {
        return None;
    }
    let index = drawn
        .shape
        .map(|s| s.sequence)
        .filter(|i| visual.sequences.contains_key(i))
        .or_else(|| {
            visual
                .slot_index(unit.state_slot)
                .filter(|i| visual.sequences.contains_key(i))
        })?;
    let sequence = visual.sequences.get(&index)?;
    let scale = unit_object_scale(unit, visual);
    let (hist_seq, live_seq, fraction) = drawn.bounds_sequences;
    let bounds = if hist_seq == live_seq {
        let s = live_seq
            .and_then(|i| visual.sequences.get(&i))
            .unwrap_or(sequence);
        mandrake_view::selection::ObjectBounds::from_sequence(s.object_bounds, scale as i16)
    } else {
        let of = |seq_idx: Option<usize>| {
            let s = seq_idx
                .and_then(|i| visual.sequences.get(&i))
                .unwrap_or(sequence);
            mandrake_view::selection::ObjectBounds::from_sequence(s.object_bounds, scale as i16)
        };
        crate::object_bounds::interpolated_bounds(of(hist_seq), of(live_seq), fraction)
    };
    let team = unit.monster.map_or(i16::from(unit.team), |m| m.team);
    let flags_8 = unit.monster.map_or(0, |m| m.flags_8);
    Some(DrawnObject {
        kind: ObjectKind::Dormant,
        object: unit.id as i32,
        world: drawn.world,
        position: drawn.position,
        velocity: drawn.motion.map_or([0; 3], |m| m.velocity),
        facing: drawn.facing,
        collection: unit.archetype,
        sequence: u8::try_from(index).ok().filter(|&s| s != 0xff)?,
        frame: drawn.shape.map_or(0, |s| s.frame as i32),
        view: drawn.shape.map_or(0, |s| s.view),
        scale: i32::from(scale),
        flags: drawn.flags,
        hidden: false,
        mirror_x: drawn.mirrored,
        mirror_y: false,
        permutation: unit.object.map_or(0, |o| o.permutation),
        player: -1,
        shading_slot: drawn.shape.map_or(0, |s| s.shading_slot),
        core: sprite_mgr.unit_core_ids.get(&unit.archetype).copied(),
        colour_row: unit.colour_row,
        transfer: (0, 0, 0),
        monster: Some(crate::drawn::MonsterDraw {
            id: unit.id,
            bob_height: drawn.bob_height,
            bounds,
            still: drawn.motion.map_or(unit.still, |m| m.velocity == [0; 3]),
            definition_199: unit.monster.map_or(0, |m| m.definition_199),
            underwater: game.underwater.monster(team, flags_8),
            outer_ring: drawn.visibility.is_some_and(|v| !v.full),
        }),
    })
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    use mandrake_common::FourCC;

    #[test]
    fn shadow_cache_keys_invalidate_on_movement_turn_scale_and_context_change() {
        let base = MonsterShadowKey {
            collection: FourCC::new(*b"unit"),
            sequence: 1,
            frame: 0,
            view: 0,
            facing: 0x1000,
            scale: 0x100,
            flags: 0,
            world: [1000, 2000, 0],
            top: 256,
        };
        assert_ne!(
            base,
            MonsterShadowKey {
                world: [1024, 2000, 0],
                ..base
            }
        );
        assert_ne!(
            base,
            MonsterShadowKey {
                facing: 0x2000,
                ..base
            }
        );
        assert_ne!(base, MonsterShadowKey { frame: 1, ..base });

        let mut cache = UnitShadowCache::default();
        cache.prev_monsters.push((base, None));
        cache.prev_monsters.push((base, None));
        cache.finish_frame(1, 0);
        assert_eq!(cache.prev_monsters.len(), 1);
    }
}
