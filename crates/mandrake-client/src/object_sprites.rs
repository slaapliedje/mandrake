use mandrake_common::FourCC;
use mandrake_sim::ProjectileView;
pub use mandrake_sim::views::ObjectKind;
use mandrake_tag::MarkerEntry;
use mandrake_tag::collection::INSTANCE_FLAG_VELOCITY_ALIGNED;
use mandrake_view::billboard::SpriteFrames;
use mandrake_view::billboard::{BILLBOARD_FLAG_MIRROR_Y, BillboardInstance};
use mandrake_view::projectile::{EngineViewRows, InstanceRect, VelocityQuad, bob_offset};

use crate::corpse::{object_transparency, object_view, reflected_origin};
use crate::media;
use crate::sprite_manager::{ClientSpriteManager, TEAM_CACHE_FLAG, TeamSprite};
use crate::unit_anim::SequenceVisual;
use crate::world_view::ClientRules;

#[derive(Clone, Debug, PartialEq)]
pub struct DrawnObject {
    pub kind: ObjectKind,
    pub object: i32,
    pub world: [i32; 3],
    pub position: [f32; 3],
    pub velocity: [i16; 3],
    pub facing: u16,
    pub collection: FourCC,
    pub sequence: u8,
    pub frame: i32,
    pub view: u8,
    pub scale: i32,
    pub flags: u32,
    pub hidden: bool,
    pub mirror_x: bool,
    pub mirror_y: bool,
    pub permutation: i16,
    pub player: i16,
    pub shading_slot: u8,
    pub core: Option<FourCC>,
    pub transfer: (u8, u8, u8),
    pub monster: Option<MonsterDraw>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MonsterDraw {
    pub id: u32,
    pub bob_height: i32,
    pub colour_row: Option<(FourCC, i16)>,
    pub bounds: mandrake_view::selection::ObjectBounds,
    pub still: bool,
    pub definition_199: u8,
    pub underwater: media::UnderwaterVisibility,
    pub outer_ring: bool,
}

pub fn drawn_point(o: &DrawnObject, rules: &ClientRules, tick: i32) -> [f32; 3] {
    let bob_height = match &o.monster {
        Some(m) => m.bob_height,
        None if rules.sprites_bob => bob_offset(
            o.flags,
            o.object,
            tick,
            &mandrake_math::engine::trig_tables().cosine,
        ),
        None => 0,
    };
    [
        o.position[0],
        o.position[1] + bob_height as f32 / MarkerEntry::WORLD_ONE,
        o.position[2],
    ]
}

pub const OUTER_RING_OPACITY: f32 = (0x7f_u32 as f32) / 255.0;

impl From<&ProjectileView> for DrawnObject {
    fn from(v: &ProjectileView) -> Self {
        Self {
            kind: v.kind,
            object: v.object,
            world: v.world,
            position: [
                v.position.x.to_f32(),
                v.position.y.to_f32(),
                v.position.z.to_f32(),
            ],
            velocity: v.velocity,
            facing: v.facing,
            collection: v.collection,
            sequence: v.sequence,
            frame: i32::from(v.frame),
            view: v.view,
            scale: v.scale,
            flags: v.flags,
            hidden: v.hidden,
            mirror_x: v.mirror_x,
            mirror_y: v.mirror_y,
            permutation: v.permutation,
            player: -1,
            shading_slot: v.shading_slot,
            core: v.core,
            transfer: v.transfer,
            monster: None,
        }
    }
}

pub trait ObjectSprites {
    fn sequence(&self, o: &DrawnObject) -> Option<&SequenceVisual>;
    fn instance_flags(&self, o: &DrawnObject, index: usize) -> u32;
    fn atlas(&self) -> &dyn SpriteFrames;
    fn atlas_index(&self, o: &DrawnObject, base: usize) -> usize;
    fn placed(&self, o: &DrawnObject, base: usize) -> Option<(&dyn SpriteFrames, usize, u32)> {
        Some((self.atlas(), self.atlas_index(o, base), 0))
    }
    fn size_factor(&self, o: &DrawnObject) -> f32 {
        o.scale as f32 / mandrake_view::selection::OBJECT_SCALE_ONE as f32
            * self.rules().sprite_scale
    }
    fn media_object(&self, _o: &DrawnObject, object: media::MediaObject) -> media::MediaObject {
        object
    }
    fn table_core(&self, o: &DrawnObject) -> media::CoreRef;
    fn media(&self) -> Option<&media::MapMedia>;
    fn surface_reflection(&self, _o: &DrawnObject) -> Option<SurfaceReflection> {
        None
    }
    fn rules(&self) -> &'static ClientRules {
        &ClientRules::MYTH2
    }
}

impl ObjectSprites for ClientSpriteManager {
    fn sequence(&self, o: &DrawnObject) -> Option<&SequenceVisual> {
        if o.monster.is_some() {
            return self
                .unit_visuals
                .get(&o.collection)?
                .sequences
                .get(&usize::from(o.sequence));
        }
        self.corpse_sprites
            .sequences
            .get(&(o.collection, o.sequence))
    }

    fn instance_flags(&self, o: &DrawnObject, index: usize) -> u32 {
        if o.monster.is_some() {
            return self
                .unit_visuals
                .get(&o.collection)
                .and_then(|v| v.instance_flags.get(&usize::from(o.sequence)))
                .and_then(|f| f.get(index))
                .copied()
                .unwrap_or(0);
        }
        self.corpse_sprites
            .instance_flags
            .get(&(o.collection, o.sequence))
            .and_then(|f| f.get(index))
            .copied()
            .unwrap_or(0)
    }

    fn atlas(&self) -> &dyn SpriteFrames {
        &self.atlas
    }

    fn atlas_index(&self, o: &DrawnObject, base: usize) -> usize {
        self.permuted(o.core.as_ref(), base, o.permutation)
    }

    fn table_core(&self, o: &DrawnObject) -> media::CoreRef {
        if o.monster.is_some() {
            return self
                .unit_cores
                .get(&o.collection)
                .copied()
                .unwrap_or_default();
        }
        o.core
            .and_then(|core_id| self.core_tints.get(&core_id).copied())
            .unwrap_or_default()
    }

    fn media(&self) -> Option<&media::MapMedia> {
        self.scenery_objects.media.as_deref()
    }

    fn placed(&self, o: &DrawnObject, base: usize) -> Option<(&dyn SpriteFrames, usize, u32)> {
        let Some(m) = &o.monster else {
            return Some((self.atlas(), self.atlas_index(o, base), 0));
        };
        Some(match self.team_sprite(m.colour_row, base) {
            Some(TeamSprite::Cache(index)) => {
                (self.team_cache_atlas.as_ref()?, index, TEAM_CACHE_FLAG)
            }
            Some(TeamSprite::Atlas(index)) => (&self.atlas, index, 0),
            None => (&self.atlas, self.atlas_index(o, base), 0),
        })
    }

    fn size_factor(&self, o: &DrawnObject) -> f32 {
        if o.monster.is_none() {
            return o.scale as f32 / mandrake_view::selection::OBJECT_SCALE_ONE as f32
                * self.rules().sprite_scale;
        }
        crate::scenery::unit_scale_factor(
            u16::try_from(o.scale).unwrap_or(mandrake_view::selection::OBJECT_SCALE_ONE as u16),
            self.unit_visuals
                .get(&o.collection)
                .and_then(|v| v.object)
                .map_or(mandrake_view::selection::OBJECT_SCALE_ONE as u16, |d| {
                    d.scale
                }),
        )
    }

    fn media_object(&self, o: &DrawnObject, object: media::MediaObject) -> media::MediaObject {
        let (Some(m), Some(map)) = (&o.monster, self.media()) else {
            return object;
        };
        let [x, y, z] = o.world;
        let top = i32::from(m.bounds.top);
        let flags = {
            let mut tracked = self.unit_media.borrow_mut();
            let now = map.update_monster_media(
                tracked.get(&m.id).copied(),
                (x, y, z),
                top,
                m.definition_199,
            );
            tracked.insert(m.id, now);
            now.flags
        };
        tracing::debug!(
            "Unit {} media: world ({x}, {y}, {z}) top {top} flags {flags:#x}",
            m.id
        );
        media::MediaObject {
            height: i32::from(m.bounds.bottom.max(m.bounds.top)),
            kind: media::ObjectKind::Monster {
                below: flags & media::OBJECT_FLAG_BELOW_MEDIA != 0,
                visibility: m.underwater,
            },
            still: m.still,
            ..object
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceReflection {
    pub surface: i16,
    pub clip: bool,
    pub tint: [u8; 8],
    pub ripple: i32,
}

pub struct ObjectFrame<'a, S: ?Sized> {
    pub sprites: &'a S,
    pub camera_ground: (i32, i32),
    pub axes: ([f32; 3], [f32; 3], [f32; 3]),
    pub tick: i32,
    pub local_time: i32,
    pub stopped: bool,
}

fn object_core<S: ObjectSprites + ?Sized>(sprites: &S, o: &DrawnObject) -> media::CoreRef {
    if o.shading_slot != 0 && o.monster.is_none() {
        return media::CoreRef::default();
    }
    sprites.table_core(o)
}

#[derive(Clone, Debug, Default)]
pub struct ObjectDraw {
    pub copy: Option<BillboardInstance>,
    pub own: Option<BillboardInstance>,
    pub reflection: Option<BillboardInstance>,
    pub whole: bool,
}

#[cfg(all(test, feature = "slow-tests"))]
pub fn object_instances<S: ObjectSprites + ?Sized>(
    objects: &[DrawnObject],
    frame: &ObjectFrame<'_, S>,
    out: &mut Vec<BillboardInstance>,
) {
    object_instances_with(objects, frame, |_, _, _, _| {}, out);
}

pub fn push_object_instances_with_rows<S: ObjectSprites + ?Sized>(
    v: &DrawnObject,
    frame: &ObjectFrame<'_, S>,
    rows: &EngineViewRows,
    out: &mut Vec<BillboardInstance>,
) {
    let Some(mut draw) = object_draw(v, frame, rows) else {
        return;
    };
    if let Some(m) = &v.monster {
        let Some(own) = draw.own.as_mut() else {
            return;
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
    out.extend(draw.copy);
    out.extend(draw.own);
    out.extend(draw.reflection);
}

#[cfg(all(test, feature = "slow-tests"))]
pub fn object_instances_with<S: ObjectSprites + ?Sized>(
    objects: &[DrawnObject],
    frame: &ObjectFrame<'_, S>,
    mut between: impl FnMut(usize, &DrawnObject, bool, &mut Vec<BillboardInstance>),
    out: &mut Vec<BillboardInstance>,
) {
    let rows = EngineViewRows::from_camera_axes(frame.axes.0, frame.axes.1, frame.axes.2);
    for (index, v) in objects.iter().enumerate() {
        let Some(mut draw) = object_draw(v, frame, &rows) else {
            continue;
        };
        if let Some(m) = &v.monster {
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
        out.extend(draw.copy);
        out.extend(draw.own);
        between(index, v, draw.whole, out);
        out.extend(draw.reflection);
    }
}

struct SpriteChoice<'s> {
    sequence: &'s SequenceVisual,
    sprite: &'s crate::unit_anim::ViewSprite,
    flip: bool,
    instance_flags: u32,
}

fn sprite_choice<'s, S: ObjectSprites + ?Sized>(
    v: &DrawnObject,
    frame: &ObjectFrame<'s, S>,
) -> Option<SpriteChoice<'s>> {
    let sprites = frame.sprites;
    let sequence = sprites.sequence(v)?;
    let (stored, flip) = object_view(
        sequence,
        v.view,
        crate::scenery::camera_relative_angle(
            (v.world[0], v.world[1]),
            v.facing,
            frame.camera_ground,
        ),
        v.mirror_x,
    );
    let frames = sequence.frames.len();
    let frame_index = usize::try_from(v.frame).unwrap_or(0) % frames.max(1);
    let sprite = sequence
        .frames
        .get(frame_index)
        .and_then(|f| f.views.get(stored))
        .and_then(Option::as_ref)?;
    let instance_flags = sprites.instance_flags(v, stored * frames + frame_index);
    Some(SpriteChoice {
        sequence,
        sprite,
        flip,
        instance_flags,
    })
}

pub fn drawn_at_point<S: ObjectSprites + ?Sized>(
    v: &DrawnObject,
    frame: &ObjectFrame<'_, S>,
) -> bool {
    sprite_choice(v, frame).is_none_or(|c| c.instance_flags & INSTANCE_FLAG_VELOCITY_ALIGNED == 0)
}

pub fn object_draw<S: ObjectSprites + ?Sized>(
    v: &DrawnObject,
    frame: &ObjectFrame<'_, S>,
    rows: &EngineViewRows,
) -> Option<ObjectDraw> {
    let sprites = frame.sprites;
    if v.hidden || v.sequence == 0xff || (frame.stopped && v.kind == ObjectKind::Projectile) {
        return None;
    }
    let SpriteChoice {
        sequence,
        sprite,
        flip,
        instance_flags,
    } = sprite_choice(v, frame)?;
    let position = drawn_point(v, sprites.rules(), frame.tick);
    let flip_x = flip ^ v.mirror_x ^ (instance_flags & 1 != 0);
    let mirror_y = v.mirror_y ^ (instance_flags & 2 != 0);
    let scale = u16::try_from(v.scale).unwrap_or(mandrake_view::selection::OBJECT_SCALE_ONE as u16);
    let media = sprites.media();
    let draws = || {
        media.map(|m| {
            let bounds = sequence.object_bounds;
            let object = media::MediaObject {
                x: v.world[0],
                y: v.world[1],
                z: v.world[2],
                height: media::object_height(bounds, scale),
                kind: if v.kind == ObjectKind::Copy {
                    media::ObjectKind::Copy
                } else {
                    media::ObjectKind::Projectile {
                        top: media::object_top(bounds, scale),
                        flag_400000: v.flags & 0x40_0000 != 0,
                    }
                },
                still: v.velocity == [0; 3],
                scale,
            };
            (
                m,
                m.object_draws(&sprites.media_object(v, object), frame.local_time),
            )
        })
    };
    let core = object_core(sprites, v);
    let tint = |m: &media::MapMedia| m.reflection_tint(core);
    let own_tint = |sprite: BillboardInstance| match media {
        _ if v.shading_slot != 0 => crate::scenery::with_slot_tint(
            sprite,
            v.shading_slot,
            sprites.table_core(v),
            media.map_or_else(Default::default, |m| m.global_tint),
            media.map_or_else(Default::default, |m| m.reflection_slot),
        ),
        Some(m) => crate::scenery::with_slot0_tint(sprite, core, m.global_tint),
        None => sprite,
    };
    let (atlas, atlas_index, atlas_flags) = sprites.placed(v, sprite.atlas_index)?;

    if instance_flags & INSTANCE_FLAG_VELOCITY_ALIGNED != 0 {
        let draws = draws();
        let world_size = sprite.world_size.map(|w| w * sprites.rules().sprite_scale);
        let base =
            atlas.create_instance_with_world_size(atlas_index, position, world_size, false)?;
        let base = own_tint(base);
        let rect = InstanceRect::from_sprite(world_size, base.anchor);
        let quad = |reflection| VelocityQuad::new(rows, v.velocity, rect, v.scale, reflection);
        let mut draw = ObjectDraw::default();
        if draws
            .as_ref()
            .is_none_or(|(_, d)| d.draw != media::MediaDraw::Hidden)
        {
            draw.own = Some(quad(false).instance(base, false));
        }
        let surface = match &draws {
            Some((m, d)) => d.reflection.map(|(surface, _, _)| (surface, tint(m))),
            None => sprites.surface_reflection(v).map(|r| (r.surface, r.tint)),
        };
        if let Some((surface, tint)) = surface {
            draw.reflection = Some(
                quad(true)
                    .instance(reflected_origin(base, surface, frame.axes.1), true)
                    .with_shade(tint),
            );
        }
        return Some(draw);
    }

    let k = sprites.size_factor(v);
    let mut inst = atlas.create_instance_with_world_size(
        atlas_index,
        position,
        [sprite.world_size[0] * k, sprite.world_size[1] * k],
        flip_x,
    )?;
    if instance_flags & 1 != 0 {
        inst.anchor[0] = 1.0 - inst.anchor[0];
    }
    if instance_flags & 2 != 0 {
        inst.anchor[1] = 1.0 - inst.anchor[1];
    }
    inst.flags |= atlas_flags;
    if mirror_y {
        inst.flags |= BILLBOARD_FLAG_MIRROR_Y;
    }
    let transparency = object_transparency(v.transfer);
    if transparency != 0 {
        inst.tint[3] *= mandrake_view::media::surface_opacity(transparency);
    }
    let inst = own_tint(inst);
    Some(match draws() {
        Some((m, d)) => {
            let i = m.instances(inst, &d, scale, tint(m));
            ObjectDraw {
                copy: i.copy,
                own: i.own,
                reflection: i.reflection,
                whole: d.draw == media::MediaDraw::Whole,
            }
        }
        None => ObjectDraw {
            reflection: sprites.surface_reflection(v).map(|r| {
                inst.reflection(
                    f32::from(r.surface) / MarkerEntry::WORLD_ONE,
                    media::MapMedia::ripple_render(r.ripple, scale),
                    r.clip,
                    r.tint,
                )
            }),
            own: Some(inst),
            ..ObjectDraw::default()
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unit_anim::{FrameVisual, UnitSpriteVisual, ViewSprite};
    use mandrake_render::{
        BillboardRenderer, RenderPipelineConfig, create_atlas_from_images_with_offsets,
    };
    use mandrake_tag::{CollectionSequence, SequenceBounds};
    use mandrake_view::billboard::BILLBOARD_FLAG_FLIP_X;
    use std::collections::BTreeMap;

    fn test_sequence(
        index: usize,
        flags: u32,
        num_views: u16,
        frames_per_view: u16,
    ) -> SequenceVisual {
        let mut frames = Vec::with_capacity(usize::from(frames_per_view));
        for _ in 0..frames_per_view {
            let mut views = Vec::with_capacity(usize::from(num_views));
            for v in 0..usize::from(num_views) {
                let is_stored =
                    flags & 1 == 0 || v < mandrake_tag::displayed_views(usize::from(num_views));
                views.push(is_stored.then_some(ViewSprite {
                    atlas_index: 0,
                    world_size: [2.0, 2.0],
                }));
            }
            frames.push(FrameVisual {
                views,
                ..Default::default()
            });
        }
        let seq = CollectionSequence {
            index,
            name: String::new(),
            flags,
            pixels_to_world: 1,
            num_views,
            frames_per_view,
            ticks_per_frame: 1,
            key_frame: 0,
            loop_frame: 0,
            bitmap_indices: vec![0; usize::from(num_views) * usize::from(frames_per_view)],
            shadow_indices: vec![-1; usize::from(frames_per_view)],
            bounds: SequenceBounds::default(),
        };
        SequenceVisual {
            object_bounds: seq.bounds.world(),
            sequence: seq,
            frames,
        }
    }

    fn monster_object(
        archetype: FourCC,
        sequence: u8,
        frame: i32,
        facing: u16,
        mirror_x: bool,
        mirror_y: bool,
    ) -> DrawnObject {
        DrawnObject {
            kind: ObjectKind::Dormant,
            object: 1,
            world: [0, 512, 0],
            position: [0.0, 0.0, 0.0],
            velocity: [0; 3],
            facing,
            collection: archetype,
            sequence,
            frame,
            view: 0,
            scale: i32::from(mandrake_view::selection::OBJECT_SCALE_ONE),
            flags: 0,
            hidden: false,
            mirror_x,
            mirror_y,
            permutation: 0,
            player: -1,
            shading_slot: 0,
            core: None,
            transfer: (0, 0, 0),
            monster: Some(MonsterDraw {
                id: 1,
                bob_height: 0,
                colour_row: None,
                bounds: mandrake_view::selection::ObjectBounds {
                    half_width: 0,
                    bottom: 0,
                    top: 0,
                },
                still: true,
                definition_199: 0,
                underwater: media::UnderwaterVisibility::Visible,
                outer_ring: false,
            }),
        }
    }

    #[test]
    fn monster_instance_flags_flip_uvs_and_preserve_registration_bounds() {
        let Some((device, queue)) = crate::tests::test_gpu() else {
            return;
        };
        let config = RenderPipelineConfig {
            width: 16,
            height: 16,
            target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };
        let renderer = BillboardRenderer::new(&device, &queue, &config);

        let arch = FourCC(*b"test");
        let seq_plain = test_sequence(0, 0x2, 8, 2);
        let seq_mirrored = test_sequence(1, 0x3, 8, 2);
        let ax = 17.0_f32 / 41.0;
        let ay = 30.0_f32 / 40.0;
        let rows =
            EngineViewRows::from_camera_axes([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]);

        let facing_for_view = |seq: &SequenceVisual, target_view: usize, mirror_x: bool| {
            (0..8u16)
                .map(|step| step << 13)
                .find(|&facing| {
                    let rel = crate::scenery::camera_relative_angle((0, 512), facing, (0, 0));
                    let view = mandrake_tag::view_for_relative_angle(rel, 8, mirror_x);
                    let _ = seq;
                    view == target_view
                })
                .expect("facing for target view")
        };

        for mirrored_view in [false, true] {
            let (seq_id, seq, target_view) = if mirrored_view {
                (1u8, &seq_mirrored, 6usize)
            } else {
                (0u8, &seq_plain, 2usize)
            };
            let (stored, expected_flip) = seq.sequence.resolve_view(target_view);
            assert_eq!(expected_flip, mirrored_view);

            for object_mirror_x in [false, true] {
                for inst_mirror_x in [false, true] {
                    let mut flags = vec![0u32; 8 * 2];
                    let frame_idx = 1usize;
                    flags[stored * 2 + frame_idx] = u32::from(inst_mirror_x);

                    let mut visual = UnitSpriteVisual::default();
                    visual.sequences.insert(usize::from(seq_id), seq.clone());
                    visual.instance_flags.insert(usize::from(seq_id), flags);
                    let mut unit_visuals = BTreeMap::new();
                    unit_visuals.insert(arch, visual);

                    let atlas_clone = create_atlas_from_images_with_offsets(
                        &device,
                        &queue,
                        &renderer.texture_bind_group_layout,
                        &[image::RgbaImage::from_pixel(
                            41,
                            40,
                            image::Rgba([255, 255, 255, 255]),
                        )],
                        &[(17, 30)],
                    );
                    let mgr = ClientSpriteManager::for_unit_test(atlas_clone, unit_visuals);
                    let facing = facing_for_view(seq, target_view, object_mirror_x);
                    let obj = monster_object(
                        arch,
                        seq_id,
                        frame_idx as i32,
                        facing,
                        object_mirror_x,
                        false,
                    );
                    let frame = ObjectFrame {
                        sprites: &mgr,
                        camera_ground: (0, 0),
                        axes: ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]),
                        tick: 0,
                        local_time: 0,
                        stopped: false,
                    };

                    assert_eq!(
                        mgr.instance_flags(&obj, stored * 2 + frame_idx),
                        u32::from(inst_mirror_x)
                    );
                    let inst = object_draw(&obj, &frame, &rows).unwrap().own.unwrap();
                    let expect_uv_flip = mirrored_view ^ object_mirror_x ^ inst_mirror_x;
                    assert_eq!(
                        inst.flags & BILLBOARD_FLAG_FLIP_X != 0,
                        expect_uv_flip,
                        "mirrored_view={mirrored_view} object_mirror_x={object_mirror_x} inst_mirror_x={inst_mirror_x}"
                    );
                    let ([x0, x1], _) = inst.effective_quad_bounds();
                    let expect_ax = if mirrored_view ^ object_mirror_x {
                        1.0 - ax
                    } else {
                        ax
                    };
                    assert!(
                        (x0 - (-expect_ax * 2.0)).abs() < 1e-5
                            && (x1 - (1.0 - expect_ax) * 2.0).abs() < 1e-5,
                        "mirrored_view={mirrored_view} object_mirror_x={object_mirror_x} inst_mirror_x={inst_mirror_x}: got [{x0}, {x1}]"
                    );
                }
            }
        }

        for object_mirror_y in [false, true] {
            for inst_mirror_y in [false, true] {
                let mut flags = vec![0u32; 8 * 2];
                flags[0] = if inst_mirror_y { 2 } else { 0 };
                let mut visual = UnitSpriteVisual::default();
                visual.sequences.insert(0, seq_plain.clone());
                visual.instance_flags.insert(0, flags);
                let mut unit_visuals = BTreeMap::new();
                unit_visuals.insert(arch, visual);

                let atlas_y = create_atlas_from_images_with_offsets(
                    &device,
                    &queue,
                    &renderer.texture_bind_group_layout,
                    &[image::RgbaImage::from_pixel(
                        41,
                        40,
                        image::Rgba([255, 255, 255, 255]),
                    )],
                    &[(17, 30)],
                );
                let mgr = ClientSpriteManager::for_unit_test(atlas_y, unit_visuals);
                let facing = facing_for_view(&seq_plain, 0, false);
                let obj = monster_object(arch, 0, 0, facing, false, object_mirror_y);
                let frame = ObjectFrame {
                    sprites: &mgr,
                    camera_ground: (0, 0),
                    axes: ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]),
                    tick: 0,
                    local_time: 0,
                    stopped: false,
                };
                let inst = object_draw(&obj, &frame, &rows).unwrap().own.unwrap();
                let expect_uv_mirror_y = object_mirror_y ^ inst_mirror_y;
                assert_eq!(
                    inst.flags & BILLBOARD_FLAG_MIRROR_Y != 0,
                    expect_uv_mirror_y,
                    "object_mirror_y={object_mirror_y} inst_mirror_y={inst_mirror_y}"
                );
                let (_, [raw_lo, raw_hi]) = inst.effective_quad_bounds();
                let [lo, hi] = if inst.flags & BILLBOARD_FLAG_MIRROR_Y != 0 {
                    [-raw_hi, -raw_lo]
                } else {
                    [raw_lo, raw_hi]
                };
                let [expect_lo, expect_hi] = if object_mirror_y {
                    [-ay * 2.0, (1.0 - ay) * 2.0]
                } else {
                    [-(1.0 - ay) * 2.0, ay * 2.0]
                };
                assert!(
                    (lo - expect_lo).abs() < 1e-5 && (hi - expect_hi).abs() < 1e-5,
                    "object_mirror_y={object_mirror_y} inst_mirror_y={inst_mirror_y}: got [{lo}, {hi}], expected [{expect_lo}, {expect_hi}]"
                );
            }
        }
    }

    #[test]
    fn raw_table0_object_does_not_fallback_to_collection_cores() {
        let Some((device, queue)) = crate::tests::test_gpu() else {
            return;
        };
        let config = RenderPipelineConfig {
            width: 16,
            height: 16,
            target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };
        let renderer = BillboardRenderer::new(&device, &queue, &config);
        let atlas = create_atlas_from_images_with_offsets(
            &device,
            &queue,
            &renderer.texture_bind_group_layout,
            &[
                image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 211, 0, 255])),
                image::RgbaImage::from_pixel(4, 4, image::Rgba([107, 75, 39, 255])),
            ],
            &[(0, 0), (0, 0)],
        );
        let mut mgr = ClientSpriteManager::for_unit_test(atlas, BTreeMap::new());
        let coll = FourCC::new(*b"ouks");
        let core = FourCC::new(*b"ouks");
        mgr.collection_cores.insert(coll, core);
        mgr.insert_test_permutation(core, 0, 0, 1);
        mgr.core_tints.insert(
            core,
            media::CoreRef {
                tint: media::CoreTint {
                    fraction: 128,
                    color: [65535, 0, 0],
                },
                global: false,
            },
        );

        let raw_obj = DrawnObject {
            kind: ObjectKind::Dormant,
            object: 1,
            world: [0; 3],
            position: [0.0; 3],
            velocity: [0; 3],
            facing: 0,
            collection: coll,
            sequence: 0,
            frame: 0,
            view: 0,
            scale: i32::from(mandrake_view::selection::OBJECT_SCALE_ONE),
            flags: 0,
            hidden: false,
            mirror_x: false,
            mirror_y: false,
            permutation: 0,
            player: -1,
            shading_slot: 0,
            core: None,
            transfer: (0, 0, 0),
            monster: None,
        };
        assert_eq!(mgr.atlas_index(&raw_obj, 0), 0);
        assert_eq!(mgr.table_core(&raw_obj).tint.fraction, 0);

        let mut core_obj = raw_obj;
        core_obj.core = Some(core);
        assert_eq!(mgr.atlas_index(&core_obj, 0), 1);
        assert_eq!(mgr.table_core(&core_obj).tint.fraction, 128);
    }
}
