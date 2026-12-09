//! Myth II's in-game interface, drawn in software: the status and control bars, the console
//! lines, the score table and the prompts. The wgpu client uploads the bitmaps; the Apollo V4 port
//! copies them into its frame.

pub mod camera_control;
pub mod command_bar;
pub mod console;
pub mod game_speed;
pub mod hud;
pub mod key_bindings;
pub mod minimap;
pub mod observer_input;
pub mod scores;
pub mod selection;
pub mod unit_info;
