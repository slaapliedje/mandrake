use crate::args::{self, Args, TflExtras};
use crate::ui_scale::{Sampling, UiFilter};
use crate::water_config::WaterPresetLayer;
use mandrake_tag::tfl::Game;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ViewSettings {
    pub(crate) sampling: Sampling,
    pub(crate) sprite_filter: Option<UiFilter>,
    pub(crate) ui_filter: Option<UiFilter>,
    pub(crate) reflection_soft_edge: bool,
    pub(crate) extras: TflExtras,
    pub(crate) water: Option<args::Water>,
    pub(crate) water_maps: Vec<String>,
    pub(crate) water_shore_waves: Option<f32>,
    pub(crate) fire: args::Fire,
    pub(crate) ao_config: mandrake_render::GtaoConfig,
    pub(crate) detail_textures: bool,
    pub(crate) hd_sprites: bool,
    pub(crate) async_streaming: bool,
    pub(crate) stream_budget_mb: f32,
    pub(crate) translucent_bars: bool,
    pub(crate) smoothing: bool,
    pub(crate) sprite_interpolation: bool,
    pub(crate) hover_frames: bool,
    pub(crate) sound_rules: crate::tfl_sound::TflSoundRules,
    pub(crate) tfl_selection_boxes: bool,
    pub(crate) resolution_scale: f32,
}

fn tfl_switch(
    load: fn(&std::path::Path) -> Result<Option<bool>, String>,
    fallback: &str,
) -> Option<bool> {
    crate::settings::user_settings_path().and_then(|path| {
        load(&path).unwrap_or_else(|e| {
            tracing::warn!("settings: {e}; {fallback}");
            None
        })
    })
}

impl ViewSettings {
    pub(crate) fn of(a: &Args) -> Self {
        Self {
            sampling: a.sampling,
            sprite_filter: a.sprite_filter,
            ui_filter: a.ui_filter,
            reflection_soft_edge: args::reflection_soft_edge_enabled(
                a.reflection_soft_edge,
                a.sampling,
            ),
            extras: TflExtras::of(a),
            water: a.water,
            water_maps: a.water_maps.clone(),
            water_shore_waves: a.water_shore_waves,
            fire: a.fire.unwrap_or_default(),
            ao_config: mandrake_render::GtaoConfig::with_quality(a.ao_quality()),
            detail_textures: crate::startup::detail_textures_wanted(a),
            hd_sprites: crate::startup::hd_sprites_wanted(a),
            async_streaming: a.async_streaming_enabled(),
            stream_budget_mb: a.stream_budget_mb_value(),
            translucent_bars: a.translucent_bars,
            smoothing: tfl_switch(crate::settings::load_tfl_smoothing, "TFL is drawn smoothed")
                .unwrap_or(true),
            sprite_interpolation: crate::sprite_interp::start_state(
                tfl_switch(
                    crate::settings::load_tfl_sprite_interpolation,
                    "TFL's in-betweens are drawn",
                ),
                true,
            ),
            hover_frames: tfl_switch(
                crate::settings::load_tfl_hover_frames,
                "TFL frames the monster under the pointer",
            )
            .unwrap_or(true),
            sound_rules: crate::settings::user_settings_path()
                .and_then(|path| {
                    crate::settings::load_tfl_sound_rules(&path).unwrap_or_else(|e| {
                        tracing::warn!("settings: {e}; TFL's sound mixes by Myth II's rules");
                        None
                    })
                })
                .unwrap_or_default(),
            tfl_selection_boxes: a.tfl_selection_boxes,
            resolution_scale: a.resolution_scale,
        }
    }

    pub(crate) fn ao_config(&self) -> mandrake_render::GtaoConfig {
        self.ao_config
    }

    #[cfg(test)]
    pub(crate) fn water_on(&self, mesh: &str) -> bool {
        self.water_on_with_presets(Game::Myth2, mesh, &[])
    }

    pub(crate) fn water_on_with_presets(
        &self,
        game: Game,
        mesh: &str,
        water_presets: &[WaterPresetLayer],
    ) -> bool {
        let preset_has_map = water_presets.iter().any(|layer| layer.has_map(game, mesh));
        args::water_on_with_preset(self.water, &self.water_maps, mesh, preset_has_map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn of_follows_the_flags() {
        let a = Args::parse_from(["mandrake"]);
        let v = ViewSettings::of(&a);
        assert!(v.reflection_soft_edge, "on by default");
        assert!(v.extras.fog && v.extras.lighting && v.extras.detail_shadows);
        let a = Args::parse_from(["mandrake", "--sampling", "linear"]);
        let v = ViewSettings::of(&a);
        assert!(!v.reflection_soft_edge, "linear is the engine's picture");
        let a = Args::parse_from([
            "mandrake",
            "--water",
            "enhanced",
            "--water-maps",
            "01bd",
            "--water-shore-waves",
            "0.25",
            "--reflection-soft-edge",
            "off",
        ]);
        let v = ViewSettings::of(&a);
        assert!(!v.reflection_soft_edge);
        assert!(v.water_on("01bd"));
        assert!(!v.water_on("le3e"));
        assert_eq!(v.water_shore_waves, Some(0.25));
        let a = Args::parse_from(["mandrake", "--water", "enhanced"]);
        assert!(
            ViewSettings::of(&a).water_on("le3e"),
            "every map without --water-maps"
        );
    }
}
