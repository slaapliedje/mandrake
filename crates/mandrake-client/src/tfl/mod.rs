mod dev_console_host;
mod game_scene;
mod headless;
mod input;
pub mod metaserver;
mod replay_theater;
mod scene;
mod shell;

#[cfg(test)]
mod view_tests;
#[cfg(test)]
mod window_tests;

pub(crate) use scene::{tag_blend_table, tfl_landscape_texels, tfl_region, world_frame};
pub(crate) use shell::{run_tfl, run_tfl_net_window};

#[cfg(all(test, feature = "slow-tests"))]
pub(crate) use game_scene::game_start_camera;
