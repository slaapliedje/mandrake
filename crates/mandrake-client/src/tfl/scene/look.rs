use clap::Parser;
use tracing::info;

use crate::app::view_settings::ViewSettings;
use crate::args::Args;
use crate::render_passes::{SceneLighting, WorldFiltering, WorldLook};
use crate::tfl_map::TflMap;

pub(super) fn resolve_tfl_enhancement_packs(
    tfl_dir: &std::path::Path,
    myth2_archive: &std::path::Path,
    config_dir: Option<&std::path::Path>,
    plugin_args: &[String],
    selection: &crate::args::EnhancementPackSelection,
) -> Vec<(String, std::path::PathBuf)> {
    if matches!(selection, crate::args::EnhancementPackSelection::None) {
        return Vec::new();
    }
    let mut plugin_dirs = Vec::new();
    if let Some(cfg) = config_dir {
        plugin_dirs.push(crate::conf::presets::resolve_ci_subdir(cfg, "enhancements"));
    }
    let tfl_plugins = tfl_dir.join("plugins");
    plugin_dirs.push(tfl_plugins.clone());
    if let Some(myth2_plugins) = myth2_archive
        .parent()
        .and_then(std::path::Path::parent)
        .map(|g| g.join("plugins"))
        && myth2_plugins != tfl_plugins
    {
        plugin_dirs.push(myth2_plugins);
    }

    match selection {
        crate::args::EnhancementPackSelection::None => Vec::new(),
        crate::args::EnhancementPackSelection::Explicit(enhancement_pack_args) => {
            let mut explicit_names = enhancement_pack_args.clone();
            for plugin in plugin_args {
                let trimmed = plugin.trim();
                if !explicit_names
                    .iter()
                    .any(|existing| existing.trim().eq_ignore_ascii_case(trimmed))
                {
                    explicit_names.push(plugin.clone());
                }
            }
            let explicit_packs = crate::map_load::enhancement_packs_in_dirs(
                &plugin_dirs,
                &explicit_names,
                &[],
                false,
            );
            for wanted in enhancement_pack_args {
                let trimmed = wanted.trim();
                if !explicit_packs
                    .iter()
                    .any(|(found, _)| found.trim().eq_ignore_ascii_case(trimmed))
                {
                    tracing::warn!("Enhancement pack {wanted:?} was not found in plugins/");
                }
            }
            explicit_packs
        }
        crate::args::EnhancementPackSelection::Auto => {
            let from_plugins =
                crate::map_load::enhancement_packs_in_dirs(&plugin_dirs, plugin_args, &[], false);
            if !from_plugins.is_empty() {
                from_plugins
            } else {
                crate::map_load::enhancement_packs_in_dirs(&plugin_dirs, &[], &[], true)
            }
        }
    }
}

fn open_tfl_detail_packs(
    args: &Args,
    config_dir: Option<&std::path::Path>,
) -> Vec<std::sync::Arc<mandrake_tag::TagArchive>> {
    let vfs = mandrake_common::game_vfs();
    let tfl_dir = args
        .tfl_data
        .clone()
        .unwrap_or_else(crate::tfl_map::default_tfl_dir);
    let selection = args.enhancement_pack_selection();
    resolve_tfl_enhancement_packs(
        &tfl_dir,
        &args.archive,
        config_dir,
        &args.plugin,
        &selection,
    )
    .iter()
    .filter_map(|(_, p)| {
        mandrake_tag::TagArchive::open(vfs, &p.to_string_lossy())
            .ok()
            .map(std::sync::Arc::new)
    })
    .collect()
}

pub(super) fn tfl_landscape_detail_with_packs(
    packs: &[std::sync::Arc<mandrake_tag::TagArchive>],
    map: &TflMap,
) -> Option<std::sync::Arc<mandrake_render::detail::LandscapeDetail>> {
    let search: Vec<&mandrake_tag::TagArchive> = packs
        .iter()
        .map(|a| a.as_ref())
        .chain(std::iter::once(&map.archive))
        .collect();
    crate::map_load::load_landscape_detail(&search, &map.mesh)
}

#[derive(Clone, Copy, Debug)]
struct TflActivePulse {
    birth_tick: f32,
    darkness: f32,
    color: [f32; 3],
    lifetime: f32,
}

#[derive(Clone, Debug, Default)]
pub(super) struct TflAmbientPulseState {
    tracked_projectiles: Vec<(usize, i16, mandrake_common::FourCC)>,
    detonating_seen: Vec<(usize, i16)>,
    pulses: Vec<TflActivePulse>,
    last_tick: Option<u32>,
    current: Option<crate::fire_fx::AmbientPulse>,
}

impl TflAmbientPulseState {
    pub(super) fn clear(&mut self) {
        self.tracked_projectiles.clear();
        self.detonating_seen.clear();
        self.pulses.clear();
        self.last_tick = None;
        self.current = None;
    }

    pub(super) fn update_from_sim(
        &mut self,
        sim: &mandrake_tfl_sim::TflSim,
        tick: u32,
        fraction: i32,
        config: &crate::lighting::ProjectileLightingConfig,
    ) {
        self.update_from_projectiles(
            sim.projectiles
                .iter()
                .map(|(slot, p)| (slot, p.identifier, p.definition, p.flags)),
            tick,
            fraction,
            config,
        );
    }

    pub(super) fn update_from_projectiles(
        &mut self,
        projectiles: impl Iterator<Item = (usize, i16, Option<mandrake_common::FourCC>, u16)>,
        tick: u32,
        fraction: i32,
        config: &crate::lighting::ProjectileLightingConfig,
    ) {
        if self.last_tick.is_some_and(|prev| tick < prev) {
            self.clear();
        }
        let mut live: Vec<(usize, i16, mandrake_common::FourCC, bool)> = Vec::new();
        for (slot, id, definition, flags) in projectiles {
            let Some(def) = definition else {
                continue;
            };
            if let crate::lighting::projectiles::BlastLightResolution::Configured(spec) =
                config.resolve_blast(mandrake_tag::tfl::Game::Tfl, def)
                && spec.ambient_darkness > 0.0
            {
                live.push((slot, id, def, flags & 1 != 0));
            }
        }
        if self.last_tick.is_some_and(|prev| tick == prev + 1) {
            for &(slot, id, def) in &self.tracked_projectiles {
                let still_live = live.iter().any(|&(s, i, _, _)| s == slot && i == id);
                if !still_live
                    && let crate::lighting::projectiles::BlastLightResolution::Configured(spec) =
                        config.resolve_blast(mandrake_tag::tfl::Game::Tfl, def)
                    && spec.ambient_darkness > 0.0
                {
                    self.pulses.push(TflActivePulse {
                        birth_tick: tick as f32,
                        darkness: spec.ambient_darkness,
                        color: spec.ambient_color,
                        lifetime: spec.ambient_lifetime,
                    });
                }
            }
        }
        for &(slot, id, def, detonating) in &live {
            if detonating
                && !self.detonating_seen.contains(&(slot, id))
                && let crate::lighting::projectiles::BlastLightResolution::Configured(spec) =
                    config.resolve_blast(mandrake_tag::tfl::Game::Tfl, def)
                && spec.ambient_darkness > 0.0
            {
                self.detonating_seen.push((slot, id));
                self.pulses.push(TflActivePulse {
                    birth_tick: tick as f32,
                    darkness: spec.ambient_darkness,
                    color: spec.ambient_color,
                    lifetime: spec.ambient_lifetime,
                });
            }
        }
        self.detonating_seen
            .retain(|&(slot, id)| live.iter().any(|&(s, i, _, _)| s == slot && i == id));
        self.tracked_projectiles.clear();
        for &(slot, id, def, detonating) in &live {
            if !detonating {
                self.tracked_projectiles.push((slot, id, def));
            }
        }
        let frac = (fraction as f32 / 65536.0).clamp(0.0, 1.0);
        let sim_tick_f = if tick == 0 {
            0.0
        } else {
            (tick - 1) as f32 + frac
        };
        self.pulses.retain(|p| {
            let age = (sim_tick_f - p.birth_tick) / 30.0;
            (-0.04..p.lifetime).contains(&age)
        });
        self.current = crate::fire_fx::combine_ambient_pulses(self.pulses.iter().filter_map(|p| {
            let age = (sim_tick_f - p.birth_tick) / 30.0;
            let env = crate::fire_fx::blast_ambient_envelope(age, p.lifetime);
            (env > 0.0).then_some((p.darkness * env, p.color))
        }));
        self.last_tick = Some(tick);
    }

    pub(super) fn active_pulse(&self) -> Option<crate::fire_fx::AmbientPulse> {
        self.current
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct TflReloadResult {
    pub(super) any_changed: bool,
    pub(super) water_light_changed: Option<Option<[f32; 3]>>,
}

pub(crate) struct TflLook {
    pub(in crate::tfl) view: ViewSettings,
    pub(in crate::tfl) fog: Option<crate::fog::MapFog>,
    pub(in crate::tfl) lighting: Option<crate::lighting::MapLighting>,
    pub(super) projectile_lighting: std::sync::Arc<crate::lighting::ProjectileLightingConfig>,
    pub(super) projectile_lighting_gen: u64,
    pub(super) fog_reload: Option<crate::fog::FogReload>,
    pub(super) lighting_reload: Option<crate::lighting::LightingReload>,
    pub(super) detail: Option<std::sync::Arc<mandrake_render::detail::LandscapeDetail>>,
    pub(super) deferred_detail_packs: Vec<std::sync::Arc<mandrake_tag::TagArchive>>,
    pub(super) hd_sprite_packs: Vec<std::sync::Arc<mandrake_tag::TagArchive>>,
    pub(in crate::tfl) water: Option<mandrake_view::water::WaterSettings>,
    pub(in crate::tfl) water_settings_dirty: bool,
    pub(super) water_explicit_light: bool,
    pub(super) fog_seconds_override: Option<f32>,
    pub(in crate::tfl) point_shadows: bool,
    pub(super) ambient_pulse: TflAmbientPulseState,
}

pub(super) fn tfl_fire_enhanced_warning(fire: crate::args::Fire) -> Option<&'static str> {
    (fire == crate::args::Fire::Enhanced)
        .then_some("--fire enhanced is not supported in TFL and is ignored")
}

pub(super) fn tfl_point_shadows_enabled(
    args: &Args,
    extras: crate::args::TflExtras,
    headless: bool,
) -> bool {
    if headless {
        extras.lighting && args.lighting == Some(crate::args::Lighting::On)
    } else {
        extras.lighting
    }
}

impl TflLook {
    pub(crate) fn new(args: &Args, map: &mut TflMap, view: &ViewSettings, headless: bool) -> Self {
        if let Some(warning) = tfl_fire_enhanced_warning(view.fire) {
            tracing::warn!("{warning}");
            eprintln!("tfl: {warning}");
        }
        let extras = view.extras;
        let plugins_dir = crate::conf::presets::tfl_plugins_dir(args);
        let conf_path = crate::conf::to_read(args.conf.as_deref(), headless);
        let config_dir = crate::conf::presets::sidecar_config_dir(
            args.conf.as_deref(),
            conf_path.as_deref(),
            headless,
        );
        let mut active_plugins =
            crate::conf::presets::resolve_active_plugins(&args.plugin, Some(&plugins_dir));
        if let Some(loaded) = &map.active_plugin {
            let already_listed = active_plugins.iter().any(|existing| {
                (loaded.checksum.is_some() && existing.checksum == loaded.checksum)
                    || crate::conf::presets::plugin_name_matches(&existing.name, &loaded.name)
            });
            if !already_listed {
                active_plugins.push(loaded.clone());
            }
        }
        let presets = crate::conf::presets::discover_presets(
            mandrake_tag::tfl::Game::Tfl,
            Some(&plugins_dir),
            config_dir.as_deref(),
            &active_plugins,
        );
        presets.log_diagnostics();
        let fog = extras
            .fog
            .then(|| {
                if headless {
                    crate::fog::MapFog::at_map_load_headless_with_presets(
                        mandrake_tag::tfl::Game::Tfl,
                        args,
                        &map.mesh,
                        &presets,
                    )
                } else {
                    crate::fog::MapFog::at_map_load_with_presets(
                        mandrake_tag::tfl::Game::Tfl,
                        args,
                        &map.mesh,
                        &presets,
                    )
                }
            })
            .filter(crate::fog::MapFog::has_height_fog);
        let mut lighting_landscape = None;
        let lighting = extras.lighting.then(|| {
            let (config, _, diagnostics) =
                crate::lighting::load_native_with_presets(args.conf.as_deref(), headless, &presets);
            for d in &diagnostics {
                eprintln!("lighting: {d}");
            }
            let flags = crate::lighting::flag_layer(args);
            let layer = config.resolved_map_layer_in(
                mandrake_tag::tfl::Game::Tfl,
                map.mesh.mesh_id.as_str(),
                &map.mesh_name,
                &flags,
            );
            if layer.neutral_landscape_shading == Some(true) {
                crate::landscape_override::neutralize_landscape_shading(
                    &mut map.mesh.landscape_shading,
                );
            }
            lighting_landscape = layer.landscape;
            let mut resolved = crate::lighting::resolve_lighting_in(
                mandrake_tag::tfl::Game::Tfl,
                crate::args::Lighting::On,
                &config,
                &flags,
                map.mesh.mesh_id.as_str(),
            );
            resolved
                .set_night_brightness(crate::lighting::initial_night_brightness(args, headless));
            resolved
        });
        info!(
            "TFL look: detail shadows {}, fog {}, lighting {:?}, reflections' soft edge {}",
            extras.detail_shadows,
            fog.is_some(),
            lighting.filter(|l| l.enabled),
            view.reflection_soft_edge,
        );
        let lighting_reload = lighting.filter(|_| !headless).and_then(|_| {
            crate::lighting::LightingReload::for_tfl_with_active_plugins(
                args,
                map.mesh.mesh_id.as_str(),
                plugins_dir.clone(),
                active_plugins.clone(),
            )
        });
        let fog_reload = fog.as_ref().filter(|_| !headless).and_then(|f| {
            crate::fog::FogReload::at_map_load_with_active_plugins(
                mandrake_tag::tfl::Game::Tfl,
                args,
                &map.mesh,
                f,
                Some(plugins_dir),
                active_plugins.clone(),
            )
        });
        let mesh_id = map.mesh.mesh_id.as_str().to_owned();
        let water_active =
            view.water_on_with_presets(mandrake_tag::tfl::Game::Tfl, &mesh_id, &presets.water);
        let water_info = crate::water_config::resolve_map_landscape_info(
            args.conf.as_deref(),
            headless,
            mandrake_tag::tfl::Game::Tfl,
            &mesh_id,
            &presets.water,
        );
        let water_candidate = water_active.then_some(water_info.landscape).flatten();
        let wants_tag_override = matches!(
            water_candidate,
            Some(crate::landscape_override::LandscapeSource::Tag(_))
        ) || matches!(
            lighting_landscape,
            Some(crate::landscape_override::LandscapeSource::Tag(_))
        );
        let opened_packs = if view.detail_textures || view.hd_sprites || wants_tag_override {
            open_tfl_detail_packs(args, config_dir.as_deref())
        } else {
            Vec::new()
        };
        let mut water_landscape_swapped = false;
        if water_candidate.is_some() || lighting_landscape.is_some() {
            let search: Vec<&mandrake_tag::TagArchive> = opened_packs
                .iter()
                .map(|a| a.as_ref())
                .chain(std::iter::once(&map.archive))
                .collect();
            let resolved = crate::landscape_override::resolve_effective_landscape(
                &map.mesh_name,
                map.tfl_mesh.submesh_w,
                map.tfl_mesh.submesh_h,
                map.texture.take(),
                water_candidate.as_ref(),
                lighting_landscape.as_ref(),
                &search,
            );
            map.texture = resolved.texture;
            map.water_color_texture = resolved.water_color_texture;
            if let Some(payload) = resolved.swapped_payload.as_deref() {
                map.landscape_blend_table = crate::tfl::scene::tag_blend_table(payload);
            }
            water_landscape_swapped = resolved.water_swapped;
        }
        let defer_detail = view.detail_textures && view.async_streaming && !headless;
        let (detail, deferred_detail_packs) = if view.detail_textures && !defer_detail {
            (
                tfl_landscape_detail_with_packs(&opened_packs, map),
                Vec::new(),
            )
        } else if defer_detail {
            (None, opened_packs.clone())
        } else {
            (None, Vec::new())
        };
        let hd_sprite_packs = if view.hd_sprites {
            opened_packs
        } else {
            Vec::new()
        };
        let mut water_explicit_light = false;
        let water = water_active.then(|| {
            let mut settings = crate::water_config::load_with_presets_and_swap(
                args.conf.as_deref(),
                headless,
                mandrake_tag::tfl::Game::Tfl,
                &mesh_id,
                &presets.water,
                water_landscape_swapped,
            );
            if let Some(shore_waves) = view.water_shore_waves {
                settings.shore_waves = shore_waves;
            }
            water_explicit_light = settings.light_direction.is_some();
            crate::water_config::align_with_sun(
                &mut settings,
                lighting.as_ref().and_then(|l| l.sun),
            );
            if view.water == Some(crate::args::Water::Low) {
                settings.apply_low_quality();
            }
            settings
        });
        let projectile_lighting = if extras.lighting
            || view.fire == crate::args::Fire::Enhanced
            || args.conf.is_some()
        {
            let (cfg, _, diags) =
                crate::lighting::ProjectileLightingConfig::load_native_with_presets(
                    args.conf.as_deref(),
                    headless,
                    &presets,
                    &active_plugins,
                );
            for d in &diags {
                eprintln!("projectile_lighting: {d}");
            }
            std::sync::Arc::new(cfg)
        } else {
            std::sync::Arc::clone(&crate::lighting::projectiles::DEFAULT_PROJECTILE_LIGHTING_CONFIG)
        };
        let point_shadows = tfl_point_shadows_enabled(args, extras, headless);
        let mut effective_view = view.clone();
        if headless {
            effective_view.async_streaming = false;
        }
        Self {
            view: effective_view,
            fog,
            lighting,
            projectile_lighting,
            projectile_lighting_gen: 0,
            fog_reload,
            lighting_reload,
            detail,
            deferred_detail_packs,
            hd_sprite_packs,
            water,
            water_settings_dirty: false,
            water_explicit_light,
            fog_seconds_override: None,
            point_shadows,
            ambient_pulse: TflAmbientPulseState::default(),
        }
    }

    pub(super) fn poll_reloads(&mut self) -> TflReloadResult {
        let mut out = TflReloadResult::default();
        if let (Some(reload), Some(fog)) = (self.fog_reload.as_mut(), self.fog.as_mut())
            && reload.poll(fog)
        {
            out.any_changed = true;
        }
        if let (Some(reload), Some(lighting)) =
            (self.lighting_reload.as_mut(), self.lighting.as_mut())
        {
            let prev_lighting = *lighting;
            let proj_changed =
                reload.poll_with_projectiles(lighting, &mut self.projectile_lighting);
            if proj_changed {
                self.projectile_lighting_gen = self.projectile_lighting_gen.wrapping_add(1);
                out.any_changed = true;
            }
            if *lighting != prev_lighting {
                out.any_changed = true;
                if lighting.sun != prev_lighting.sun
                    && !self.water_explicit_light
                    && let Some(settings) = self.water.as_mut()
                {
                    settings.light_direction = None;
                    crate::water_config::align_with_sun(settings, lighting.sun);
                    out.water_light_changed = Some(settings.light_direction);
                }
            }
        }
        out
    }

    pub(super) fn lit(&self) -> Option<&crate::lighting::MapLighting> {
        self.lighting.as_ref().filter(|l| l.enabled)
    }

    pub(super) fn daytime_bounce_enabled(&self) -> bool {
        self.lit().is_none()
            && (self.view.extras.lighting || self.view.fire == crate::args::Fire::Enhanced)
    }

    pub(super) fn update_ambient_pulse(
        &mut self,
        replay: Option<&crate::tfl_game::TflReplay>,
        fraction: i32,
    ) {
        if self.lit().is_none() && !self.daytime_bounce_enabled() {
            self.ambient_pulse.clear();
            return;
        }
        let Some(r) = replay else {
            self.ambient_pulse.clear();
            return;
        };
        let Some(sim) = r.sim() else {
            return;
        };
        self.ambient_pulse
            .update_from_sim(sim, r.tick(), fraction, &self.projectile_lighting);
    }

    pub(super) fn active_ambient_pulse(&self) -> Option<crate::fire_fx::AmbientPulse> {
        self.ambient_pulse.active_pulse()
    }

    pub(crate) fn night_brightness(&self) -> Option<i16> {
        self.lighting.as_ref().map(|l| l.night_brightness)
    }

    pub(crate) fn set_night_brightness(&mut self, pct: i16) -> bool {
        if let Some(lighting) = self.lighting.as_mut() {
            lighting.set_night_brightness(pct);
            lighting.enabled
        } else {
            false
        }
    }

    pub(crate) fn tfl_1_5() -> Self {
        let mut view = ViewSettings::of(&Args::parse_from(["mandrake"]));
        view.reflection_soft_edge = false;
        view.ao_config = mandrake_render::GtaoConfig::default();
        view.extras = crate::args::TflExtras {
            detail_shadows: false,
            fog: false,
            lighting: false,
        };
        Self {
            view,
            fog: None,
            lighting: None,
            projectile_lighting: std::sync::Arc::clone(
                &crate::lighting::projectiles::DEFAULT_PROJECTILE_LIGHTING_CONFIG,
            ),
            projectile_lighting_gen: 0,
            fog_reload: None,
            lighting_reload: None,
            detail: None,
            deferred_detail_packs: Vec::new(),
            hd_sprite_packs: Vec::new(),
            water: None,
            water_settings_dirty: false,
            water_explicit_light: false,
            fog_seconds_override: None,
            point_shadows: false,
            ambient_pulse: TflAmbientPulseState::default(),
        }
    }

    #[cfg(all(test, feature = "slow-tests"))]
    pub(crate) fn view(&self) -> &ViewSettings {
        &self.view
    }

    pub(crate) fn detail_shadows(&self) -> bool {
        self.view.extras.detail_shadows
    }

    pub(in crate::tfl) fn world_look<'a>(
        &'a self,
        lights: &'a [mandrake_render::PointLight],
    ) -> WorldLook<'a> {
        let pulse = self.ambient_pulse.active_pulse();
        let (lighting, fire_lights) = match self.lit() {
            Some(l) => {
                let resolved = crate::lighting::apply_ambient_pulse(l.ambient_tint, true, pulse);
                (
                    Some(SceneLighting {
                        ambient_tint: resolved.ambient_tint,
                        ambient_blend: resolved.ambient_blend,
                        lights,
                    }),
                    &[][..],
                )
            }
            None if self.daytime_bounce_enabled() => match pulse {
                Some(p) => {
                    let resolved =
                        crate::lighting::apply_ambient_pulse([1.0, 1.0, 1.0], false, Some(p));
                    (
                        Some(SceneLighting {
                            ambient_tint: resolved.ambient_tint,
                            ambient_blend: resolved.ambient_blend,
                            lights: &[][..],
                        }),
                        lights,
                    )
                }
                None => (None, lights),
            },
            None => (None, &[][..]),
        };
        WorldLook {
            filtering: WorldFiltering::tfl(self.view.sampling, self.view.sprite_filter),
            fog: self.fog.as_ref().map(|f| {
                (
                    f,
                    self.fog_seconds_override.unwrap_or_else(|| f.seconds_now()),
                )
            }),
            lighting,
            fire_lights,
            point_shadows_enabled: self.point_shadows,
            sun: self.lighting.as_ref().and_then(|l| l.sun),
        }
    }
}
