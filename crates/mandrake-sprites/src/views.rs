//! Which of a sequence's stored views an object shows, from the camera's angle to it.

use mandrake_tag::view_for_relative_angle;

use crate::unit_anim::SequenceVisual;

/// The sequence flag for objects whose view is stored, not taken from the camera.
pub const SEQUENCE_FLAG_STORED_VIEW: u32 = 4;

pub fn camera_relative_angle(object: (i32, i32), facing: u16, camera: (i32, i32)) -> u16 {
    mandrake_math::engine::arctangent(
        camera.0.wrapping_sub(object.0),
        camera.1.wrapping_sub(object.1),
    )
    .wrapping_sub(facing)
}

pub fn object_view(
    sequence: &SequenceVisual,
    stored_view: u8,
    relative: u16,
    mirrored: bool,
) -> (usize, bool) {
    let seq = &sequence.sequence;
    let nv = usize::from(seq.num_views).max(1);
    let view = if seq.flags & SEQUENCE_FLAG_STORED_VIEW != 0 {
        usize::from(stored_view) % nv
    } else {
        view_for_relative_angle(relative, nv, mirrored)
    };
    seq.resolve_view(view)
}
