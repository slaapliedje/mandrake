//! Myth II's in-game interface, drawn in software: the status and control bars, the console
//! lines, the score table and the prompts. The wgpu client uploads the bitmaps; the Apollo V4 port
//! copies them into its frame.

pub mod attack_click;
pub mod bar_action;
pub mod camera_control;
pub mod carnage_report;
pub mod command_bar;
pub mod console;
pub mod console_menu;
pub mod game_speed;
pub mod hud;
pub mod key_bindings;
pub mod local_input;
pub mod map_sound;
pub mod menu_sound;
pub mod minimap;
pub mod net_lines;
pub mod observer_input;
pub mod pick_sim;
pub mod picking;
pub mod scores;
pub mod selection;
pub mod selection_input;
pub mod selection_rules;
pub mod snapshot;
pub mod unit_info;
