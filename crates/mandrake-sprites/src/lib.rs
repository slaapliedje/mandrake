//! Myth II's world sprites without a GPU: the parts of the client's sprite pipeline that the wgpu
//! client and the Apollo V4 port share. See docs/rendering.md ("Sprites").

pub mod decode;
pub mod drawn;
pub mod media;
pub mod move_marker;
pub mod object_bounds;
pub mod object_history;
pub mod particles;
pub mod projfx_log;
pub mod scenery;
pub mod shadowgen;
pub mod team_colours;
pub mod unit_anim;
pub mod views;
pub mod visibility;
