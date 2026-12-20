mod complete;
mod exec;
mod preset_dump;

use std::path::PathBuf;

use mandrake_tag::tfl::Game;

use super::cvar::CvarValue;

pub use complete::complete_input;
pub use exec::{BUILTIN_COMMANDS, execute_line, tokenize};
pub use preset_dump::format_preset_dump;

#[derive(Clone, Debug, Default)]
pub struct ConsoleStats {
    pub game: &'static str,
    pub map_id: String,
    pub map_name: String,
    pub tick: u32,
    pub game_speed: String,
    pub fps: f32,
    pub frame_ms: f32,
    pub resolution: (u32, u32),
    pub scene_resolution: (u32, u32),
    pub frame_budget_enabled: bool,
    pub frame_budget_detail: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginInfo {
    pub name: String,
    pub checksum: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncHealth {
    Ok { tick: u32 },
    OutOfSync { tick: u32 },
    NotApplicable,
}

#[derive(Clone, Debug)]
pub struct PresetDumpData {
    pub game: Game,
    pub mesh_id: String,
    pub lighting: Option<crate::lighting::MapLighting>,
    pub fog: Option<crate::fog_config::FogSettings>,
    pub fog_enabled: bool,
    pub water_enhanced: bool,
    pub water: Option<mandrake_view::water::WaterSettings>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConsoleStreamStats {
    pub enabled: bool,
    pub budget_mb: f32,
    pub stats: mandrake_render::upload_budget::StreamingStats,
}

impl Default for ConsoleStreamStats {
    fn default() -> Self {
        Self {
            enabled: true,
            budget_mb: crate::args::DEFAULT_STREAM_BUDGET_MB,
            stats: mandrake_render::upload_budget::StreamingStats::default(),
        }
    }
}

pub trait DevConsoleHost {
    fn apply_cvar(&mut self, name: &str, value: &CvarValue) -> Result<Option<String>, String>;
    fn stats(&self) -> ConsoleStats;
    fn stream_stats(&self) -> ConsoleStreamStats {
        ConsoleStreamStats::default()
    }
    fn plugins(&self) -> Vec<PluginInfo>;
    fn sync_status(&self) -> SyncHealth;
    fn preset_dump_data(&self) -> PresetDumpData;
    fn save_path(&self) -> Option<PathBuf>;

    fn on_preset_dumped(&mut self, snippet: &str) {
        #[cfg(not(target_arch = "wasm32"))]
        println!("{snippet}");
        #[cfg(target_arch = "wasm32")]
        let _ = snippet;
    }

    fn reload_plugins(&mut self) -> Result<String, String> {
        Err("plugins.reload is not supported in this view".to_owned())
    }

    fn plugin_registry_command(&mut self, _args: &[String]) -> Result<String, String> {
        Err("plugins.registry is not supported in this view".to_owned())
    }

    fn plugin_peer_uploads_command(&mut self, _args: &[String]) -> Result<String, String> {
        Err("plugins.peer_uploads is not supported in this view".to_owned())
    }

    fn invite_join(&mut self, target: &mandrake_conf::InviteTarget) -> Result<String, String> {
        Ok(format!(
            "validated invite target ({}); run 'mandrake --open-url {}' or join from the main menu",
            target.display_summary(),
            target.to_mandrake_url(),
        ))
    }
}
