use mandrake_tag::tfl::Game;

use super::{DevConsoleHost, PresetDumpData};
use crate::dev_console::{ConsoleSeverity, DevConsole};

pub(super) fn cmd_preset_dump(console: &mut DevConsole, host: &mut dyn DevConsoleHost) {
    let data = host.preset_dump_data();
    if data.game == Game::Myth3 {
        console.log(
            ConsoleSeverity::Info,
            "preset.dump: Myth III maps use built-in map lighting tags and do not use [lighting.map.*], [fog.map.*], or [water.map.*] overrides"
                .to_owned(),
        );
        return;
    }
    if data.mesh_id.is_empty() || data.mesh_id == "none" {
        console.log(
            ConsoleSeverity::Info,
            "preset.dump: load a Myth II or The Fallen Lords map first to dump per-map [lighting], [fog], and [water] settings"
                .to_owned(),
        );
        return;
    }
    let snippet = format_preset_dump(&data);
    host.on_preset_dumped(&snippet);
    console.log(
        ConsoleSeverity::Success,
        format!(
            "preset snippet for {} (also printed to stdout):",
            data.mesh_id
        ),
    );
    for line in snippet.lines() {
        console.log(ConsoleSeverity::Info, line.to_owned());
    }
}

pub fn format_preset_dump(data: &PresetDumpData) -> String {
    let mut out = String::new();
    let mesh_key = mandrake_conf::key_repr(&data.mesh_id);
    let (lighting_table, fog_table, water_table) = match data.game {
        Game::Tfl => (
            format!("lighting.tfl.map.{mesh_key}"),
            format!("fog.tfl.map.{mesh_key}"),
            format!("water.tfl.map.{mesh_key}"),
        ),
        Game::Myth2 | Game::Myth3 => (
            format!("lighting.map.{mesh_key}"),
            format!("fog.map.{mesh_key}"),
            format!("water.map.{mesh_key}"),
        ),
    };

    out.push_str("schema_version = 1\n");

    if let Some(lighting) = data.lighting {
        out.push('\n');
        out.push_str(&format!("[{lighting_table}]\n"));
        if lighting.enabled {
            let tint = lighting.base_ambient_tint;
            let peak = tint[0].max(tint[1]).max(tint[2]);
            let (darkness, ambient) = if peak > 1e-4 {
                (
                    peak.clamp(0.0, 1.0),
                    [tint[0] / peak, tint[1] / peak, tint[2] / peak],
                )
            } else {
                (0.0, [1.0, 1.0, 1.0])
            };
            out.push_str(&format!("darkness = {darkness:.3}\n"));
            out.push_str(&format!(
                "ambient_color = [{:.3}, {:.3}, {:.3}]\n",
                ambient[0], ambient[1], ambient[2]
            ));
            out.push_str(&format!(
                "light_intensity = {:.3}\n",
                lighting.light_intensity
            ));
        }
        if let Some(sun) = lighting.sun {
            out.push_str(&format!("sun_elevation = {:.2}\n", sun.elevation));
            out.push_str(&format!("sun_azimuth = {:.2}\n", sun.azimuth));
            out.push_str(&format!(
                "sun_color = [{:.3}, {:.3}, {:.3}]\n",
                sun.color[0], sun.color[1], sun.color[2]
            ));
            out.push_str(&format!("sun_intensity = {:.3}\n", sun.intensity));
            out.push_str(&format!(
                "sun_shadow_strength = {:.3}\n",
                sun.shadow_strength
            ));
            out.push_str(&format!("sun_softness = {:.3}\n", sun.softness));
        }
    }

    if data.fog_enabled
        && let Some(fog) = data.fog
    {
        out.push('\n');
        out.push_str(&format!("[{fog_table}]\n"));
        out.push_str(&format!("opacity = {:.3}\n", fog.opacity));
        out.push_str(&format!("falloff = {:.3}\n", fog.falloff));
        out.push_str(&format!("base = {:.3}\n", fog.base));
        if let Some(color) = fog.color {
            out.push_str(&format!(
                "color = [{:.3}, {:.3}, {:.3}]\n",
                color[0], color[1], color[2]
            ));
        }
        out.push_str(&format!("patchiness = {:.3}\n", fog.patchiness));
        out.push_str(&format!("patch_size = {:.3}\n", fog.patch_size));
        out.push_str(&format!("speed = {:.3}\n", fog.speed));
        out.push_str(&format!("coverage = {:.3}\n", fog.coverage));
        out.push_str(&format!("softness = {:.3}\n", fog.softness));
    }

    if data.water_enhanced
        && let Some(water) = data.water
    {
        out.push('\n');
        out.push_str(&format!("[{water_table}]\n"));
        out.push_str(&format!("turbidity = {:.3}\n", water.turbidity));
        out.push_str(&format!(
            "subsurface_scattering = {:.3}\n",
            water.subsurface_scattering
        ));
        out.push_str(&format!("caustics = {}\n", water.caustics));
        out.push_str(&format!(
            "caustics_strength = {:.3}\n",
            water.caustics_strength
        ));
        out.push_str(&format!(
            "reflection_strength = {:.3}\n",
            water.reflection_strength
        ));
        out.push_str(&format!("ssr = {}\n", water.ssr));
        out.push_str(&format!("ssr_strength = {:.3}\n", water.ssr_strength));
        out.push_str(&format!("choppiness = {:.3}\n", water.choppiness));
        out.push_str(&format!("swell_height = {:.3}\n", water.swell_height));
        out.push_str(&format!(
            "swell_wavelength = {:.3}\n",
            water.swell_wavelength
        ));
        out.push_str(&format!("swell_steepness = {:.3}\n", water.swell_steepness));
        out.push_str(&format!("shore_waves = {:.3}\n", water.shore_waves));
        out.push_str(&format!("specular = {:.3}\n", water.specular));
        out.push_str(&format!("shore_swash = {:.3}\n", water.shore_swash));
        out.push_str(&format!("foam = {}\n", water.foam));
        out.push_str(&format!("foam_strength = {:.3}\n", water.foam_strength));
        out.push_str(&format!("flow = {}\n", water.flow));
        out.push_str(&format!("flow_speed = {:.3}\n", water.flow_speed));
    }

    out
}
