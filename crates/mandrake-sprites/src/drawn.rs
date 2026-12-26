//! The objects a frame draws, as the sim's views describe them: units, scenery, projectiles and
//! effects, with what their sprites need (collection, sequence, frame, view, flags, team row).

use mandrake_common::FourCC;
use mandrake_sim::ProjectileView;
use mandrake_sim::views::ObjectKind;

use crate::media;

#[derive(Clone, Copy, Debug, PartialEq)]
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
    pub colour_row: Option<(FourCC, i16)>,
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
            colour_row: v.colour_row,
            transfer: v.transfer,
            monster: None,
        }
    }
}
