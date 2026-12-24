//! Scenery as drawn: per-marker objects (frame, view, scale, team flag) followed from the sim,
//! their visuals and animation, and the tints of cores.

use std::collections::BTreeMap;

use mandrake_common::FourCC;
use mandrake_sim::engine_rng::{self};
use mandrake_tag::{CollectionSequence, MeshTag, view_for_relative_angle};
use mandrake_view::billboard::BillboardInstance;

use crate::media::{CoreRef, CoreTint};
use crate::unit_anim::FrameVisual;

pub fn with_slot0_tint(
    mut sprite: BillboardInstance,
    core: CoreRef,
    global: CoreTint,
) -> BillboardInstance {
    apply_slot0_tint(&mut sprite, core, global);
    sprite
}

pub fn apply_slot0_tint(sprite: &mut BillboardInstance, core: CoreRef, global: CoreTint) {
    let tint = core.resolve(global);
    let shade = mandrake_view::media::slot0_tint(tint.fraction, tint.color);
    if shade != mandrake_view::media::SLOT0_IDENTITY {
        sprite.apply_shade(shade);
    }
}

pub fn with_slot_tint(
    mut sprite: BillboardInstance,
    slot: u8,
    core: CoreRef,
    global: CoreTint,
    slot3: mandrake_view::media::ShadingSlot,
) -> BillboardInstance {
    apply_slot_tint(&mut sprite, slot, core, global, slot3);
    sprite
}

pub fn apply_slot_tint(
    sprite: &mut BillboardInstance,
    slot: u8,
    core: CoreRef,
    global: CoreTint,
    slot3: mandrake_view::media::ShadingSlot,
) {
    if slot == 0 {
        return apply_slot0_tint(sprite, core, global);
    }
    let tint = core.resolve(global);
    sprite.apply_shade(mandrake_view::media::slot_tint(
        slot,
        tint.fraction,
        tint.color,
        slot3,
    ));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SceneryObject {
    pub scale: u16,
    pub frame: usize,
    pub view: usize,
    pub tick: i8,
    pub permutation: i16,
    pub sequence: u8,
    pub kind: u8,
    pub flag_team: Option<i16>,
}

#[derive(Clone, Debug, Default)]
pub struct SceneryObjects {
    /// Each scenery marker's object, indexed by marker (`None` for other markers and deleted
    /// scenery). An array, not a map: `follow` visits every scenery object each tick.
    pub objects: Option<Vec<Option<SceneryObject>>>,
    pub media: Option<std::sync::Arc<crate::media::MapMedia>>,
    pub history: BTreeMap<usize, SceneryObject>,
    pub team_colours: std::sync::Arc<crate::team_colours::TeamColours>,
    pub generation: u64,
    /// What `follow_world` last scanned in full, to skip the scan while nothing changed.
    pub follow_cache: FollowCache,
    /// Markers whose drawn state changed since the static scenery was last rebuilt (may repeat).
    pub dirty_markers: Vec<usize>,
}

/// The world `follow_world` last compared in full (its scenery change count, length and
/// address) and the scenery it still has to look at every tick: flags, whose team comes
/// from the flag data rather than the object.
#[derive(Clone, Debug, Default)]
pub struct FollowCache {
    seen: Option<(u32, usize, usize)>,
    flags: Vec<usize>,
}

impl SceneryObjects {
    pub fn object(&self, marker: usize, base_scale: u16) -> Option<SceneryObject> {
        match &self.objects {
            Some(objects) => objects.get(marker).copied().flatten(),
            None => Some(SceneryObject {
                permutation: 0,
                flag_team: None,
                scale: base_scale,
                frame: 0,
                view: 0,
                tick: 0,
                sequence: 0xff,
                kind: 1,
            }),
        }
    }

    pub fn drawn(
        &self,
        marker: usize,
        base_scale: u16,
        history_shape: bool,
    ) -> Option<SceneryObject> {
        let live = self.object(marker, base_scale)?;
        Some(match self.history.get(&marker) {
            Some(h) if history_shape => SceneryObject {
                sequence: h.sequence,
                frame: h.frame,
                tick: h.tick,
                view: h.view,
                ..live
            },
            _ => live,
        })
    }

    pub fn follow(&mut self, scenery: impl IntoIterator<Item = ViewScenery>) -> bool {
        let Some(objects) = self.objects.as_mut() else {
            return false;
        };
        let mut changed = !self.history.is_empty();
        self.dirty_markers.extend(self.history.keys().copied());
        self.history.clear();
        for s in scenery {
            let Some(slot) = objects.get_mut(s.marker) else {
                continue;
            };
            let mut marker_changed = false;
            if s.deleted {
                marker_changed = slot.take().is_some();
            } else if let Some(object) = slot {
                let now = s.object;
                if now.flag_team != object.flag_team {
                    object.flag_team = now.flag_team;
                    marker_changed = true;
                }
                if *object != now {
                    self.history.insert(s.marker, *object);
                    *object = now;
                    marker_changed = true;
                }
            }
            if marker_changed {
                self.dirty_markers.push(s.marker);
                changed = true;
            }
        }
        if changed {
            self.generation = self.generation.wrapping_add(1);
        }
        changed
    }
}

impl SceneryObjects {
    pub fn has_dirty_markers(&self) -> bool {
        !self.dirty_markers.is_empty()
    }

    pub fn clear_dirty_markers(&mut self) {
        self.dirty_markers.clear();
    }

    pub fn take_dirty_markers_sorted(&mut self, out: &mut Vec<usize>) {
        out.clear();
        out.append(&mut self.dirty_markers);
        out.sort_unstable();
        out.dedup();
    }
}

impl SceneryObjects {
    /// `follow` over the engine's scenery, comparing its fields in place and building a
    /// `SceneryObject` only for one that changed or is a flag (the same result as `follow` of
    /// `scenery_view`). While the world's `scenery_changes` has not moved it looks only at the
    /// flags; debug builds check that nothing else changed.
    pub fn follow_world(&mut self, world: &mandrake_sim::engine_rng::EngineWorld) -> bool {
        let Some(objects) = self.objects.as_mut() else {
            return false;
        };
        let mut changed = !self.history.is_empty();
        self.dirty_markers.extend(self.history.keys().copied());
        self.history.clear();
        let key = (
            world.scenery_changes,
            world.scenery.len(),
            world.scenery.as_ptr() as usize,
        );
        let cache = &mut self.follow_cache;
        if cache.seen == Some(key) {
            #[cfg(debug_assertions)]
            for s in &world.scenery {
                if let Some(Some(object)) = objects.get(s.marker) {
                    debug_assert!(
                        !s.deleted
                            && (s.object.kind == mandrake_sim::flags::OBJECT_KIND_FLAG
                                || object.flag_team.is_some()
                                || follows_unchanged(object, s)),
                        "scenery {} changed without scenery_changes moving",
                        s.marker
                    );
                }
            }
            for &i in &cache.flags {
                changed |= follow_one(
                    objects,
                    &mut self.history,
                    &mut self.dirty_markers,
                    &world.scenery[i],
                    world,
                );
            }
        } else {
            cache.seen = Some(key);
            cache.flags.clear();
            for (i, s) in world.scenery.iter().enumerate() {
                changed |= follow_one(
                    objects,
                    &mut self.history,
                    &mut self.dirty_markers,
                    s,
                    world,
                );
                if !s.deleted
                    && let Some(Some(object)) = objects.get(s.marker)
                    && (s.object.kind == mandrake_sim::flags::OBJECT_KIND_FLAG
                        || object.flag_team.is_some())
                {
                    cache.flags.push(i);
                }
            }
        }
        if changed {
            self.generation = self.generation.wrapping_add(1);
        }
        changed
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewScenery {
    pub marker: usize,
    pub deleted: bool,
    pub object: SceneryObject,
}

/// Whether `follow_world` may skip this object: no field it draws from has changed.
fn follows_unchanged(object: &SceneryObject, s: &mandrake_sim::engine_rng::EngineScenery) -> bool {
    let o = &s.object;
    o.kind != mandrake_sim::flags::OBJECT_KIND_FLAG
        && object.flag_team.is_none()
        && object.scale == o.scale.clamp(0, i32::from(u16::MAX)) as u16
        && object.frame == o.frame.max(0) as usize
        && object.view == usize::from(o.view)
        && object.tick == o.tick
        && object.permutation == o.permutation
        && object.sequence == o.sequence
        && object.kind == o.kind
}

/// Brings one scenery object up to date; true when its drawn state changed.
fn follow_one(
    objects: &mut [Option<SceneryObject>],
    history: &mut BTreeMap<usize, SceneryObject>,
    dirty: &mut Vec<usize>,
    s: &mandrake_sim::engine_rng::EngineScenery,
    world: &mandrake_sim::engine_rng::EngineWorld,
) -> bool {
    let Some(slot) = objects.get_mut(s.marker) else {
        return false;
    };
    if s.deleted {
        let gone = slot.take().is_some();
        if gone {
            dirty.push(s.marker);
        }
        return gone;
    }
    let Some(object) = slot else {
        return false;
    };
    if follows_unchanged(object, s) {
        return false;
    }
    let now = scenery_object(s, &world.flag_data);
    let mut changed = false;
    if now.flag_team != object.flag_team {
        object.flag_team = now.flag_team;
        changed = true;
    }
    if *object != now {
        history.insert(s.marker, *object);
        *object = now;
        changed = true;
    }
    if changed {
        dirty.push(s.marker);
    }
    changed
}

pub fn scenery_object(
    s: &mandrake_sim::engine_rng::EngineScenery,
    flags: &mandrake_sim::flags::FlagData,
) -> SceneryObject {
    SceneryObject {
        flag_team: (s.object.kind == mandrake_sim::flags::OBJECT_KIND_FLAG)
            .then(|| flags.flag(s.object.owner))
            .flatten()
            .map(|f| f.team),
        scale: s.object.scale.clamp(0, i32::from(u16::MAX)) as u16,
        frame: s.object.frame.max(0) as usize,
        view: usize::from(s.object.view),
        tick: s.object.tick,
        permutation: s.object.permutation,
        sequence: s.object.sequence,
        kind: s.object.kind,
    }
}

pub fn scenery_objects(
    scenery: &[engine_rng::EngineScenery],
    flags: &mandrake_sim::flags::FlagData,
) -> SceneryObjects {
    SceneryObjects {
        media: None,
        history: BTreeMap::new(),
        team_colours: Default::default(),
        generation: 0,
        dirty_markers: Vec::new(),
        follow_cache: FollowCache::default(),
        objects: Some({
            let len = scenery.iter().map(|s| s.marker + 1).max().unwrap_or(0);
            let mut objects = vec![None; len];
            for s in scenery.iter().filter(|s| !s.deleted) {
                objects[s.marker] = Some(scenery_object(s, flags));
            }
            objects
        }),
    }
}

pub fn unit_scale_factor(scale: u16, base_scale: u16) -> f32 {
    if base_scale == 0 {
        1.0
    } else {
        f32::from(scale) / f32::from(base_scale)
    }
}

pub const SCEN_FLAG_ANIMATING: u32 = 0x40;

#[derive(Clone, Debug)]
pub struct SceneryVisual {
    pub sequence: CollectionSequence,
    pub frames: Vec<FrameVisual>,
    pub object_bounds: mandrake_tag::SequenceWorldBounds,
    pub base_scale: u16,
    pub scen_flags: u32,
    pub sequence_index: i16,
    pub remains: Option<Box<SceneryVisual>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScenerySprite {
    pub atlas_index: usize,
    pub world_size: [f32; 2],
    pub flip_x: bool,
}

pub use crate::views::camera_relative_angle;

pub fn engine_ground_point(mesh: &MeshTag, render_xz: [f32; 2]) -> (i32, i32) {
    engine_ground_point_in(mesh.cell_width, mesh.cell_height, render_xz)
}

fn engine_ground_point_in(cell_width: u16, cell_height: u16, render_xz: [f32; 2]) -> (i32, i32) {
    let half_w = f32::from(cell_width) * 0.5;
    let half_d = f32::from(cell_height) * 0.5;
    (
        ((half_w - render_xz[0]) * mandrake_tag::MarkerEntry::WORLD_ONE).round() as i32,
        ((render_xz[1] + half_d) * mandrake_tag::MarkerEntry::WORLD_ONE).round() as i32,
    )
}

impl SceneryVisual {
    pub fn shape(&self, object: &SceneryObject) -> Option<&SceneryVisual> {
        let sequence = i16::from(object.sequence);
        if object.sequence == 0xff || sequence == self.sequence_index {
            return Some(self);
        }
        self.remains
            .as_deref()
            .filter(|r| r.sequence_index == sequence)
    }

    pub fn is_dynamic(&self, object: &SceneryObject) -> bool {
        (object.kind == 1 && self.animates()) || self.view_follows_camera()
    }

    pub fn animates(&self) -> bool {
        self.scen_flags & SCEN_FLAG_ANIMATING != 0
    }

    pub fn view_follows_camera(&self) -> bool {
        self.sequence.flags & 4 == 0 && self.sequence.num_views > 1
    }

    pub fn frame(&self, frame: usize) -> Option<&FrameVisual> {
        self.frames.get(frame % self.frames.len().max(1))
    }

    pub fn view(&self, object: &SceneryObject, relative: u16) -> usize {
        if self.sequence.flags & 4 != 0 {
            object.view
        } else {
            view_for_relative_angle(relative, usize::from(self.sequence.num_views), false)
        }
    }

    pub fn sprite(
        &self,
        object: &SceneryObject,
        frame: usize,
        view: usize,
    ) -> Option<ScenerySprite> {
        let (stored, flip_x) = self.sequence.resolve_view(view);
        let sprite = self.frame(frame)?.views.get(stored)?.as_ref()?;
        let k = f32::from(object.scale) / 256.0;
        Some(ScenerySprite {
            atlas_index: sprite.atlas_index,
            world_size: [sprite.world_size[0] * k, sprite.world_size[1] * k],
            flip_x,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnimatingScenery {
    pub frame: i8,
    pub tick: i8,
    pub ticks_per_frame: i8,
    pub reverse: bool,
}

impl AnimatingScenery {
    pub fn new(object: &SceneryObject, sequence: &CollectionSequence) -> Self {
        let tpf = ((i32::from(sequence.ticks_per_frame) * 0x100) >> 8) as i8;
        Self {
            frame: object.frame as i8,
            tick: object.tick,
            ticks_per_frame: if tpf <= 0 { 1 } else { tpf },
            reverse: false,
        }
    }

    pub fn tick(&mut self, sequence: &CollectionSequence) {
        let tpf = i32::from(self.ticks_per_frame);
        if tpf <= 0 {
            return;
        }
        let tick = i32::from(self.tick);
        if tpf > tick {
            self.tick = (tick + 1) as i8;
            return;
        }
        let frames = i32::from(sequence.frames_per_view as i16);
        let frame = i32::from(self.frame);
        self.frame = if self.reverse {
            if frame - 1 < 0 {
                (frames - 1) as i8
            } else {
                (frame - 1) as i8
            }
        } else if frame + 1 < frames {
            (frame + 1) as i8
        } else {
            effective_loop_frame(sequence) as i8
        };
        self.tick = 0;
    }
}

fn effective_loop_frame(sequence: &CollectionSequence) -> i16 {
    let frames = sequence.frames_per_view as i16;
    if sequence.loop_frame < 0 || sequence.loop_frame >= frames {
        0
    } else {
        sequence.loop_frame
    }
}

#[derive(Clone, Debug, Default)]
pub struct SceneryAnimator {
    records: BTreeMap<usize, (FourCC, AnimatingScenery)>,
    generation: u64,
}

impl SceneryAnimator {
    pub fn new(
        mesh: &MeshTag,
        objects: &SceneryObjects,
        visuals: &BTreeMap<FourCC, SceneryVisual>,
    ) -> Self {
        let mut records = BTreeMap::new();
        for index in scenery_marker_indices(mesh) {
            let Some(tag) = mesh.palette_tag_for_marker(&mesh.markers[index]) else {
                continue;
            };
            let Some(visual) = visuals.get(&tag).filter(|v| v.animates()) else {
                continue;
            };
            if let Some(object) = objects.object(index, visual.base_scale) {
                records.insert(
                    index,
                    (tag, AnimatingScenery::new(&object, &visual.sequence)),
                );
            }
        }
        Self {
            records,
            generation: 0,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn tick(&mut self, visuals: &BTreeMap<FourCC, SceneryVisual>) {
        let mut frame_changed = false;
        for (tag, record) in self.records.values_mut() {
            if let Some(visual) = visuals.get(tag) {
                let prev_frame = record.frame;
                record.tick(&visual.sequence);
                if record.frame != prev_frame {
                    frame_changed = true;
                }
            }
        }
        if frame_changed {
            self.generation = self.generation.wrapping_add(1);
        }
    }

    pub fn record(&self, index: usize) -> Option<&AnimatingScenery> {
        self.records.get(&index).map(|(_, r)| r)
    }

    pub fn frame(&self, index: usize, object: &SceneryObject) -> usize {
        match self.record(index) {
            Some(r) if object.kind == 1 => r.frame.max(0) as usize,
            _ => object.frame,
        }
    }

    pub fn count(&self) -> usize {
        self.records.len()
    }
}

pub fn scenery_marker_indices(mesh: &MeshTag) -> impl Iterator<Item = usize> + '_ {
    mesh.markers
        .iter()
        .enumerate()
        .filter(|(_, m)| m.marker_type == mandrake_tag::MarkerPaletteEntry::TYPE_SCENERY)
        .map(|(i, _)| i)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::unit_anim::{ShadowSprite, ViewSprite};
    use mandrake_tag::SequenceBounds;

    fn object_list<const N: usize>(
        entries: [(usize, SceneryObject); N],
    ) -> Vec<Option<SceneryObject>> {
        let mut out = vec![None; entries.iter().map(|e| e.0 + 1).max().unwrap_or(0)];
        for (marker, object) in entries {
            out[marker] = Some(object);
        }
        out
    }

    #[test]
    fn slot0_tint_of_a_sprite() {
        use mandrake_view::billboard::BILLBOARD_FLAG_SHADE;
        let sprite = BillboardInstance::default();
        let fesp = CoreRef {
            tint: CoreTint {
                fraction: 0xd9,
                color: [10093, 21654, 22937],
            },
            global: false,
        };
        let global = CoreTint {
            fraction: 0x65,
            color: [0x322c, 0x3d70, 0x3126],
        };
        let own = with_slot0_tint(sprite, fesp, global);
        assert_ne!(own.flags & BILLBOARD_FLAG_SHADE, 0);
        assert_eq!(own.shade_kpqr[0], f32::from(0x26u8) / 255.0);
        assert_eq!(own.shade_xyz[2], f32::from(0x4bu8) / 255.0);

        let taken = CoreRef {
            global: true,
            ..fesp
        };
        assert_eq!(
            with_slot0_tint(sprite, taken, global).shade_kpqr[0],
            f32::from(0x9au8) / 255.0
        );
        assert_eq!(with_slot0_tint(sprite, taken, CoreTint::default()), sprite);
        assert_eq!(with_slot0_tint(sprite, CoreRef::default(), global), sprite);
    }

    fn visual(flags: u32, views: u16) -> SceneryVisual {
        let frames = (0..3)
            .map(|f| FrameVisual {
                views: (0..views as usize)
                    .map(|v| {
                        Some(ViewSprite {
                            atlas_index: f * 10 + v,
                            world_size: [1.0, 2.0],
                        })
                    })
                    .collect(),
                shadow: Some(ShadowSprite {
                    flags: 0,
                    offset_x: 0,
                    offset_y: 0,
                    width: 1,
                    height: 1,
                    pixels: vec![f as u8].into(),
                }),
                shadow_sources: Vec::new(),
            })
            .collect();
        SceneryVisual {
            sequence: CollectionSequence {
                index: 0,
                name: "s".into(),
                flags,
                pixels_to_world: 1,
                num_views: views,
                frames_per_view: 3,
                ticks_per_frame: 4,
                key_frame: 0,
                loop_frame: 0,
                bitmap_indices: vec![0; 3 * views as usize],
                shadow_indices: vec![0; 3],
                bounds: SequenceBounds::default(),
            },
            frames,
            object_bounds: Default::default(),
            base_scale: 0xe5,
            scen_flags: 0,
            sequence_index: 0,
            remains: None,
        }
    }

    #[test]
    fn sprite_takes_the_engine_frame_and_scale() {
        let v = visual(2, 1);
        let object = SceneryObject {
            permutation: 0,
            flag_team: None,
            sequence: 0xff,
            kind: 1,
            scale: 0x180,
            frame: 2,
            view: 0,
            tick: 0,
        };
        let s = v.sprite(&object, object.frame, 0).expect("sprite");
        assert_eq!(s.atlas_index, 20);
        assert_eq!(s.world_size, [1.5, 3.0]);
        assert!(!s.flip_x);
        assert_eq!(
            v.frame(object.frame)
                .and_then(|f| f.shadow.clone())
                .map(|s| s.pixels[0]),
            Some(2)
        );
    }

    #[test]
    fn stored_view_only_for_sequence_flag_4() {
        let object = SceneryObject {
            permutation: 0,
            flag_team: None,
            sequence: 0xff,
            kind: 1,
            scale: 0x100,
            frame: 1,
            view: 3,
            tick: 0,
        };
        let v = visual(6, 8);
        assert_eq!(v.view(&object, 0x4000), 3);
        assert_eq!(v.sprite(&object, 1, 3).map(|s| s.atlas_index), Some(13));
        let v = visual(2, 8);
        assert!(v.view_follows_camera());
        assert_eq!(v.view(&object, 0), 0);
        assert_eq!(v.view(&object, 0x4000), 2);
        assert!(!visual(2, 1).view_follows_camera());
        assert!(!visual(6, 8).view_follows_camera());
    }

    #[test]
    fn camera_angle_view_matches_the_engine_rule() {
        let v = visual(2, 8);
        let object = SceneryObject {
            permutation: 0,
            flag_team: None,
            sequence: 0xff,
            kind: 1,
            scale: 0x100,
            frame: 0,
            view: 5,
            tick: 0,
        };
        assert_eq!(camera_relative_angle((1000, 1000), 0, (5000, 1000)), 0);
        assert_eq!(camera_relative_angle((1000, 1000), 0, (1000, 5000)), 0x4000);
        assert_eq!(
            camera_relative_angle((1000, 1000), 0, (-3000, 1000)),
            0x8000
        );
        assert_eq!(
            camera_relative_angle((1000, 1000), 0, (1000, -3000)),
            0xc000
        );
        assert_eq!(camera_relative_angle((1000, 1000), 0x4000, (1000, 5000)), 0);
        let views: Vec<usize> = (0..16u32)
            .map(|k| v.view(&object, (k * 0x1000) as u16))
            .collect();
        assert_eq!(views, [0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 0]);
        assert_eq!(v.view(&object, 0xefff), 7);
        assert_eq!(v.view(&object, 0xf000), 0);
    }

    #[test]
    fn engine_ground_point_inverts_the_marker_placement() {
        let (x, z) = (48.0 - 24512.0 / 512.0, 18140.0 / 512.0 - 48.0);
        assert_eq!(engine_ground_point_in(96, 96, [x, z]), (24512, 18140));
    }

    #[test]
    fn animating_scenery_steps_every_ticks_per_frame_plus_one() {
        let mut v = visual(2, 1);
        v.sequence.frames_per_view = 5;
        v.sequence.ticks_per_frame = 3;
        v.sequence.loop_frame = 2;
        v.frames = (0..5).map(|_| v.frames[0].clone()).collect();
        let object = SceneryObject {
            permutation: 0,
            flag_team: None,
            sequence: 0xff,
            kind: 1,
            scale: 0x100,
            frame: 3,
            view: 0,
            tick: 1,
        };
        let mut r = AnimatingScenery::new(&object, &v.sequence);
        assert_eq!(
            (r.frame, r.tick, r.ticks_per_frame, r.reverse),
            (3, 1, 3, false)
        );
        let mut frames = Vec::new();
        for _ in 0..20 {
            r.tick(&v.sequence);
            frames.push(r.frame);
        }
        let expect = |n: usize| -> i8 { [3i8, 4, 2][((1 + n) / 4) % 3] };
        let closed: Vec<i8> = (1..=20).map(expect).collect();
        assert_eq!(frames, closed);
        assert_eq!(&frames[..8], &[3, 3, 4, 4, 4, 4, 2, 2]);
    }

    #[test]
    fn animating_scenery_backwards_wraps_to_the_last_frame() {
        let mut v = visual(2, 1);
        v.sequence.frames_per_view = 3;
        v.sequence.ticks_per_frame = 0;
        let mut r = AnimatingScenery::new(
            &SceneryObject {
                permutation: 0,
                flag_team: None,
                sequence: 0xff,
                kind: 1,
                scale: 0x100,
                frame: 0,
                view: 0,
                tick: 0,
            },
            &v.sequence,
        );
        assert_eq!(r.ticks_per_frame, 1);
        r.reverse = true;
        let frames: Vec<i8> = (0..6)
            .map(|_| {
                r.tick(&v.sequence);
                r.frame
            })
            .collect();
        assert_eq!(frames, [0, 2, 2, 1, 1, 0]);
    }

    #[test]
    fn unit_scale_factor_is_relative_to_the_decoded_scale() {
        assert_eq!(unit_scale_factor(0x100, 0x100), 1.0);
        assert_eq!(unit_scale_factor(0x180, 0x100), 1.5);
        assert_eq!(unit_scale_factor(0x180, 0), 1.0);
    }

    #[test]
    fn without_a_model_every_marker_gets_the_base_values() {
        let none = SceneryObjects::default();
        assert_eq!(
            none.object(7, 0xe5),
            Some(SceneryObject {
                permutation: 0,
                flag_team: None,
                sequence: 0xff,
                kind: 1,
                scale: 0xe5,
                frame: 0,
                view: 0,
                tick: 0,
            })
        );
        let some = SceneryObjects {
            follow_cache: Default::default(),
            dirty_markers: Vec::new(),
            media: None,
            history: BTreeMap::new(),
            team_colours: Default::default(),
            generation: 0,
            objects: Some(object_list([(
                3,
                SceneryObject {
                    permutation: 0,
                    flag_team: None,
                    sequence: 0xff,
                    kind: 1,
                    scale: 0x111,
                    frame: 4,
                    view: 0,
                    tick: 0,
                },
            )])),
        };
        assert_eq!(some.object(7, 0xe5), None);
        assert_eq!(some.object(3, 0xe5).map(|o| o.frame), Some(4));
    }

    #[test]
    fn remains_are_drawn_from_their_own_sequence_after_half_a_tick() {
        let intact = SceneryObject {
            scale: 0x100,
            frame: 1,
            view: 0,
            tick: 0,
            permutation: 0,
            flag_team: None,
            sequence: 0,
            kind: 1,
        };
        let remains = SceneryObject {
            frame: 2,
            sequence: 22,
            kind: 0,
            ..intact
        };
        let mut v = visual(2, 1);
        v.scen_flags = SCEN_FLAG_ANIMATING;
        assert!(v.shape(&remains).is_none(), "no remains decoded");
        let mut r = visual(6, 1);
        r.sequence_index = 22;
        v.remains = Some(Box::new(r));
        assert_eq!(v.shape(&intact).unwrap().sequence_index, 0);
        assert_eq!(v.shape(&remains).unwrap().sequence_index, 22);
        assert_eq!(
            v.shape(&SceneryObject {
                sequence: 0xff,
                ..intact
            })
            .unwrap()
            .sequence_index,
            0
        );
        assert!(
            v.shape(&SceneryObject {
                sequence: 3,
                ..intact
            })
            .is_none()
        );
        assert!(v.is_dynamic(&intact));
        assert!(!v.is_dynamic(&remains));
        let mut animator = SceneryAnimator::default();
        animator.records.insert(
            7,
            (
                FourCC::new(*b"test"),
                AnimatingScenery {
                    frame: 0,
                    tick: 0,
                    ticks_per_frame: 1,
                    reverse: false,
                },
            ),
        );
        assert_eq!(animator.frame(7, &intact), 0);
        assert_eq!(animator.frame(7, &remains), 2);

        let objects = SceneryObjects {
            follow_cache: Default::default(),
            dirty_markers: Vec::new(),
            media: None,
            objects: Some(object_list([(7, remains)])),
            history: BTreeMap::from([(7, intact)]),
            team_colours: Default::default(),
            generation: 0,
        };
        let drawn = objects.drawn(7, 0x100, true).unwrap();
        assert_eq!((drawn.sequence, drawn.frame, drawn.kind), (0, 1, 0));
        assert_eq!(objects.drawn(7, 0x100, false), Some(remains));
        assert_eq!(objects.drawn(8, 0x100, true), None);
    }

    #[test]
    fn scenery_animator_generation_bumps_only_when_frame_advances() {
        let tag = FourCC::new(*b"anim");
        let seq = CollectionSequence {
            index: 0,
            name: String::new(),
            flags: 0,
            pixels_to_world: 1,
            num_views: 1,
            frames_per_view: 3,
            ticks_per_frame: 2,
            key_frame: 0,
            loop_frame: 0,
            bitmap_indices: vec![0, 0, 0],
            shadow_indices: vec![-1, -1, -1],
            bounds: SequenceBounds::default(),
        };
        let visual = SceneryVisual {
            sequence: seq.clone(),
            sequence_index: 0,
            frames: Vec::new(),
            base_scale: 0x100,
            object_bounds: seq.bounds.world(),
            scen_flags: SCEN_FLAG_ANIMATING,
            remains: None,
        };
        let mut visuals = BTreeMap::new();
        visuals.insert(tag, visual);

        let mut anim = SceneryAnimator {
            records: BTreeMap::from([(
                0usize,
                (
                    tag,
                    AnimatingScenery {
                        frame: 0,
                        tick: 0,
                        ticks_per_frame: 2,
                        reverse: false,
                    },
                ),
            )]),
            generation: 0,
        };
        anim.tick(&visuals);
        assert_eq!(anim.generation(), 0);
        anim.tick(&visuals);
        assert_eq!(anim.generation(), 0);
        anim.tick(&visuals);
        assert_eq!(anim.generation(), 1);
    }
}
