//! Finishing a frame's sprite list: the original's draw order, and each sprite placed as the
//! engine's view places it.

use mandrake_view::billboard::{
    BillboardInstance, SpritePassOrder, SpritePassScratch, order_for_sprite_pass_into,
    place_sprites_in_engine_view,
};

pub fn finish_sprites_into(
    billboards: &mut Vec<BillboardInstance>,
    camera: &mandrake_view::camera::Camera,
    scratch: &mut SpritePassScratch,
    order: &mut SpritePassOrder,
) {
    order_for_sprite_pass_into(
        billboards,
        camera.eye_position(),
        camera.view_axes().2,
        scratch,
        order,
    );
    place_sprites_in_engine_view(billboards, camera);
}
