//! Myth II's world sprites without a GPU: the parts of the client's sprite pipeline that the wgpu
//! client and the Apollo V4 port share. See docs/rendering.md ("Sprites").

pub mod clock;
pub mod corpse;
pub mod decode;
pub mod drawn;
pub mod drawn_world;
pub mod effects;
pub mod fasthash;
pub mod fire_kind;
pub mod frame;
pub mod idmap;
pub mod interface_state;
pub mod lightning_draw;
pub mod media;
pub mod mesh_effect_sprites;
pub mod move_marker;
pub mod object_bounds;
pub mod object_history;
pub mod object_sprites;
pub mod overlays;
pub mod particles;
pub mod projectile_local;
pub mod projfx_log;
pub mod region;
pub mod rules;
pub mod scenery;
pub mod seqmap;
pub mod shadowgen;
pub mod shadows;
pub mod sprite_manager;
pub mod team_colours;
pub mod unit_anim;
pub mod unit_billboards;
pub mod views;
pub mod visibility;
pub mod world_view;
