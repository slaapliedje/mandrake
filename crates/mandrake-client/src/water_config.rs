use crate::conf::layered::map_key;
use crate::controls::line_of;
use crate::landscape_override::{
    LandscapeSource, PresetOrigin, parse_landscape_tag_fourcc, validate_landscape_rel_path,
};
use mandrake_tag::tfl::Game;
use mandrake_view::water::{WaterColorMode, WaterSettings};
use std::collections::BTreeMap;
use std::path::Path;

pub static DEFAULT_WATER_TOML: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| crate::conf::shipped_table(&["water"]));

#[derive(Clone, Copy, Debug, PartialEq)]
enum WaterEntry {
    ColorMode(WaterColorMode),
    LightFallback(Option<(f32, f32)>),
    Bool(&'static str, bool),
    Triple(&'static str, [f32; 3]),
    Float(&'static str, f32),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct WaterTablePatch {
    entries: Vec<WaterEntry>,
    pub(crate) landscape: Option<LandscapeSource>,
}

impl WaterTablePatch {
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.landscape.is_none()
    }

    pub(crate) fn has_explicit_river_bed(&self) -> bool {
        self.entries
            .iter()
            .any(|e| matches!(e, WaterEntry::Bool("river_bed", _)))
    }

    pub(crate) fn apply(&self, settings: &mut WaterSettings) {
        for &entry in &self.entries {
            match entry {
                WaterEntry::ColorMode(v) => settings.color_mode = v,
                WaterEntry::LightFallback(v) => settings.light_fallback = v,
                WaterEntry::Bool(key, v) => match key {
                    "wet_sand" => settings.wet_sand = v,
                    "river_bed" => settings.river_bed = v,
                    "wind_ripples" => settings.wind_ripples = v,
                    "gusts" => settings.gusts = v,
                    "shelter" => settings.shelter = v,
                    "physical" => settings.physical = v,
                    "refraction" => settings.refraction = v,
                    "ripples" => settings.ripples = v,
                    "scatter_tint" => settings.scatter_tint = v,
                    "caustics" => settings.caustics = v,
                    "ssr" => settings.ssr = v,
                    "foam" => settings.foam = v,
                    "flow" => settings.flow = v,
                    _ => unreachable!("unknown water bool key {key}"),
                },
                WaterEntry::Triple(key, v) => match key {
                    "pure_absorption" => settings.pure_absorption = v,
                    "dissolved_absorption" => settings.dissolved_absorption = v,
                    "water_color" => settings.water_color = v,
                    "absorption" => settings.absorption = v,
                    "light_direction" => {
                        settings.light_direction = Some(v);
                        settings.sun_aligned_light = false;
                    }
                    _ => unreachable!("unknown water triple key {key}"),
                },
                WaterEntry::Float(key, v) => match key {
                    "color_scale" => settings.color_scale = v,
                    "color_radius" => settings.color_radius = v,
                    "surface_opacity" => settings.surface_opacity = v,
                    "shore_fade" => settings.shore_fade = v,
                    "surface_fade" => settings.surface_fade = v,
                    "shallow_tint" => settings.shallow_tint = v,
                    "deep_max" => settings.deep_max = v,
                    "wave_depth" => settings.wave_depth = v,
                    "normal_strength" => settings.normal_strength = v,
                    "swell" => settings.swell = v,
                    "reflection_min" => settings.reflection_min = v,
                    "fresnel_power" => settings.fresnel_power = v,
                    "specular" => settings.specular = v,
                    "shininess" => settings.shininess = v,
                    "sheen_tint" => settings.sheen_tint = v,
                    "light_fit_min_r2" => settings.light_fit_min_r2 = v,
                    "meters_per_cell" => settings.meters_per_cell = v,
                    "turbidity" => settings.turbidity = v,
                    "turbidity_absorption" => settings.turbidity_absorption = v,
                    "backscatter_ratio" => settings.backscatter_ratio = v,
                    "subsurface_scattering" => settings.subsurface_scattering = v,
                    "caustics_strength" => settings.caustics_strength = v,
                    "refraction_strength" => settings.refraction_strength = v,
                    "ripple_strength" => settings.ripple_strength = v,
                    "ripple_damping" => settings.ripple_damping = v,
                    "wet_height" => settings.wet_height = v,
                    "ripple_wind_scale" => settings.ripple_wind_scale = v,
                    "ripple_calm" => settings.ripple_calm = v,
                    "ripple_min_wavelength" => settings.ripple_min_wavelength = v,
                    "ripple_max_wavelength" => settings.ripple_max_wavelength = v,
                    "choppiness" => settings.choppiness = v,
                    "swell_height" => settings.swell_height = v,
                    "swell_wavelength" => settings.swell_wavelength = v,
                    "swell_steepness" => settings.swell_steepness = v,
                    "shore_waves" => settings.shore_waves = v,
                    "gust_scale" => settings.gust_scale = v,
                    "gust_strength" => settings.gust_strength = v,
                    "gust_speed" => settings.gust_speed = v,
                    "glint_sparkle" => settings.glint_sparkle = v,
                    "reflection_strength" => settings.reflection_strength = v,
                    "reflection_distortion" => settings.reflection_distortion = v,
                    "reflection_blur" => settings.reflection_blur = v,
                    "ssr_strength" => settings.ssr_strength = v,
                    "glint_facet" => settings.glint_facet = v,
                    "glint_lifetime" => settings.glint_lifetime = v,
                    "glint_size" => settings.glint_size = v,
                    "bed_blur" => settings.bed_blur = v,
                    "shore_swash" => settings.shore_swash = v,
                    "min_depth" => settings.min_depth = v,
                    "foam_strength" => settings.foam_strength = v,
                    "flow_speed" => settings.flow_speed = v,
                    "wet_darken" => settings.wet_darken = v,
                    "wet_specular" => settings.wet_specular = v,
                    "wet_distance" => settings.wet_distance = v,
                    _ => unreachable!("unknown water float key {key}"),
                },
            }
        }
    }

    pub(crate) fn extend(&mut self, other: &Self) {
        self.entries.extend_from_slice(&other.entries);
        if other.landscape.is_some() {
            self.landscape = other.landscape.clone();
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct WaterPresetLayer {
    pub(crate) default: WaterTablePatch,
    pub(crate) maps: BTreeMap<String, WaterTablePatch>,
}

impl WaterPresetLayer {
    pub(crate) fn is_empty(&self) -> bool {
        self.default.is_empty() && self.maps.is_empty()
    }

    pub(crate) fn has_map(&self, game: Game, mesh: &str) -> bool {
        self.maps.contains_key(&map_key(game, mesh))
    }

    pub(crate) fn apply_for(&self, settings: &mut WaterSettings, game: Game, mesh: Option<&str>) {
        self.default.apply(settings);
        if let Some(mesh) = mesh {
            let key = map_key(game, mesh);
            if let Some(patch) = self.maps.get(&key) {
                patch.apply(settings);
            }
        }
    }
}

fn number(item: &toml_edit::Item) -> Option<f32> {
    crate::conf::layered::number(item)
        .map(|v| v as f32)
        .filter(|v| v.is_finite())
}

fn triple(item: &toml_edit::Item) -> Option<[f32; 3]> {
    let arr = item.as_array()?;
    let v: Vec<f32> = arr
        .iter()
        .filter_map(|v| {
            v.as_float()
                .map(|f| f as f32)
                .or_else(|| v.as_integer().map(|i| i as f32))
                .filter(|f| f.is_finite())
        })
        .collect();
    if arr.len() == 3 {
        match v.as_slice() {
            &[x, y, z] => Some([x, y, z]),
            _ => None,
        }
    } else {
        None
    }
}

fn water_bool_key(key: &str) -> Option<&'static str> {
    match key {
        "physical" => Some("physical"),
        "scatter_tint" => Some("scatter_tint"),
        "refraction" => Some("refraction"),
        "ripples" => Some("ripples"),
        "wet_sand" => Some("wet_sand"),
        "wind_ripples" => Some("wind_ripples"),
        "gusts" => Some("gusts"),
        "shelter" => Some("shelter"),
        "river_bed" => Some("river_bed"),
        "caustics" => Some("caustics"),
        "ssr" => Some("ssr"),
        "foam" => Some("foam"),
        "flow" => Some("flow"),
        _ => None,
    }
}

fn water_triple_key(key: &str) -> Option<&'static str> {
    match key {
        "pure_absorption" => Some("pure_absorption"),
        "dissolved_absorption" => Some("dissolved_absorption"),
        "water_color" => Some("water_color"),
        "absorption" => Some("absorption"),
        "light_direction" => Some("light_direction"),
        _ => None,
    }
}

fn water_float_key(key: &str) -> Option<&'static str> {
    match key {
        "color_scale" => Some("color_scale"),
        "color_radius" => Some("color_radius"),
        "surface_opacity" => Some("surface_opacity"),
        "shore_fade" => Some("shore_fade"),
        "surface_fade" => Some("surface_fade"),
        "shallow_tint" => Some("shallow_tint"),
        "deep_max" => Some("deep_max"),
        "wave_depth" => Some("wave_depth"),
        "normal_strength" => Some("normal_strength"),
        "swell" => Some("swell"),
        "reflection_min" => Some("reflection_min"),
        "fresnel_power" => Some("fresnel_power"),
        "specular" => Some("specular"),
        "shininess" => Some("shininess"),
        "sheen_tint" => Some("sheen_tint"),
        "light_fit_min_r2" => Some("light_fit_min_r2"),
        "meters_per_cell" => Some("meters_per_cell"),
        "turbidity" => Some("turbidity"),
        "turbidity_absorption" => Some("turbidity_absorption"),
        "backscatter_ratio" => Some("backscatter_ratio"),
        "subsurface_scattering" => Some("subsurface_scattering"),
        "caustics_strength" => Some("caustics_strength"),
        "refraction_strength" => Some("refraction_strength"),
        "ripple_strength" => Some("ripple_strength"),
        "ripple_damping" => Some("ripple_damping"),
        "wet_height" => Some("wet_height"),
        "ripple_wind_scale" => Some("ripple_wind_scale"),
        "ripple_calm" => Some("ripple_calm"),
        "ripple_min_wavelength" => Some("ripple_min_wavelength"),
        "ripple_max_wavelength" => Some("ripple_max_wavelength"),
        "choppiness" => Some("choppiness"),
        "swell_height" => Some("swell_height"),
        "swell_wavelength" => Some("swell_wavelength"),
        "swell_steepness" => Some("swell_steepness"),
        "shore_waves" => Some("shore_waves"),
        "gust_scale" => Some("gust_scale"),
        "gust_strength" => Some("gust_strength"),
        "gust_speed" => Some("gust_speed"),
        "glint_sparkle" => Some("glint_sparkle"),
        "reflection_strength" => Some("reflection_strength"),
        "reflection_distortion" => Some("reflection_distortion"),
        "reflection_blur" => Some("reflection_blur"),
        "ssr_strength" => Some("ssr_strength"),
        "glint_facet" => Some("glint_facet"),
        "glint_lifetime" => Some("glint_lifetime"),
        "glint_size" => Some("glint_size"),
        "bed_blur" => Some("bed_blur"),
        "shore_swash" => Some("shore_swash"),
        "min_depth" => Some("min_depth"),
        "foam_strength" => Some("foam_strength"),
        "flow_speed" => Some("flow_speed"),
        "wet_darken" => Some("wet_darken"),
        "wet_specular" => Some("wet_specular"),
        "wet_distance" => Some("wet_distance"),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn parse_water_entry(
    key: &str,
    item: &toml_edit::Item,
    title: &str,
    is_map: bool,
    origin: PresetOrigin<'_>,
    at: Option<usize>,
    patch: &mut WaterTablePatch,
    report: &mut dyn FnMut(Option<usize>, String),
) {
    let prefix = if title.is_empty() {
        String::new()
    } else {
        format!("{title}: ")
    };
    if matches!(key, "landscape_tag" | "landscape_file") {
        if !is_map {
            report(
                at,
                format!("{prefix}`{key}` is only allowed in a [water.map.<mesh tag>] table"),
            );
            return;
        }
        match key {
            "landscape_tag" => match item.as_str() {
                Some(s) => match parse_landscape_tag_fourcc(s) {
                    Ok(tag) => patch.landscape = Some(LandscapeSource::Tag(tag)),
                    Err(msg) => report(at, format!("{prefix}{msg}")),
                },
                None => report(
                    at,
                    format!("{prefix}`landscape_tag` must be a 4-character tag ID string"),
                ),
            },
            "landscape_file" => match origin {
                PresetOrigin::EmbeddedTag => {
                    report(
                        at,
                        format!(
                            "{prefix}landscape_file is not supported in embedded plugin presets; use landscape_tag instead"
                        ),
                    );
                }
                PresetOrigin::Filesystem(base_dir) => match item.as_str() {
                    Some(s) => match validate_landscape_rel_path(s) {
                        Ok(()) => {
                            patch.landscape = Some(LandscapeSource::File {
                                base_dir: base_dir.map(Path::to_path_buf),
                                rel_path: s.to_owned(),
                            });
                        }
                        Err(msg) => report(at, format!("{prefix}{msg}")),
                    },
                    None => report(
                        at,
                        format!("{prefix}`landscape_file` must be a relative path string"),
                    ),
                },
            },
            _ => unreachable!(),
        }
        return;
    }
    let ok = match key {
        "color_mode" => match item.as_str() {
            Some("color") => {
                patch
                    .entries
                    .push(WaterEntry::ColorMode(WaterColorMode::Color));
                true
            }
            Some("map") => {
                patch
                    .entries
                    .push(WaterEntry::ColorMode(WaterColorMode::Map));
                true
            }
            _ => false,
        },
        "light_fallback" => match (item.as_str(), item.as_array()) {
            (Some("off"), _) => {
                patch.entries.push(WaterEntry::LightFallback(None));
                true
            }
            (_, Some(a)) if a.len() == 2 => {
                let v: Vec<f32> = a
                    .iter()
                    .filter_map(|v| {
                        v.as_float()
                            .map(|f| f as f32)
                            .or_else(|| v.as_integer().map(|i| i as f32))
                            .filter(|f| f.is_finite())
                    })
                    .collect();
                if let [e, az] = v[..] {
                    patch.entries.push(WaterEntry::LightFallback(Some((e, az))));
                    true
                } else {
                    false
                }
            }
            _ => false,
        },
        _ => {
            if let Some(k) = water_bool_key(key) {
                match item.as_bool() {
                    Some(v) => {
                        patch.entries.push(WaterEntry::Bool(k, v));
                        true
                    }
                    None => false,
                }
            } else if let Some(k) = water_triple_key(key) {
                match triple(item) {
                    Some(v) => {
                        let valid = match k {
                            "water_color" => v.iter().all(|c| (0.0..=1.0).contains(c)),
                            "pure_absorption" | "dissolved_absorption" | "absorption" => {
                                v.iter().all(|c| *c >= 0.0)
                            }
                            _ => true,
                        };
                        if valid {
                            patch.entries.push(WaterEntry::Triple(k, v));
                            true
                        } else {
                            false
                        }
                    }
                    None => false,
                }
            } else if let Some(k) = water_float_key(key) {
                match number(item) {
                    Some(v) => {
                        let valid = match k {
                            "swell_height" => v >= 0.0,
                            "swell_wavelength" => v >= 2.0,
                            "swell_steepness" | "shore_waves" => (0.0..=1.0).contains(&v),
                            _ => true,
                        };
                        if valid {
                            patch.entries.push(WaterEntry::Float(k, v));
                            true
                        } else {
                            false
                        }
                    }
                    None => false,
                }
            } else {
                report(at, format!("{prefix}unknown key `{key}`, ignored"));
                return;
            }
        }
    };
    if !ok {
        report(at, format!("{prefix}bad value for `{key}`, ignored"));
    }
}

fn parse_water_table_patch(
    table: &dyn toml_edit::TableLike,
    title: &str,
    origin: PresetOrigin<'_>,
    line: &dyn Fn(&dyn toml_edit::TableLike, &str) -> Option<usize>,
    report: &mut dyn FnMut(Option<usize>, String),
) -> WaterTablePatch {
    let mut patch = WaterTablePatch::default();
    let both_landscape =
        table.contains_key("landscape_tag") && table.contains_key("landscape_file");
    for (key, item) in table.iter() {
        let at = line(table, key);
        parse_water_entry(key, item, title, true, origin, at, &mut patch, report);
    }
    if both_landscape {
        let at = line(table, "landscape_file").or_else(|| line(table, "landscape_tag"));
        report(
            at,
            format!(
                "{title}: cannot set both `landscape_tag` and `landscape_file` in the same map table"
            ),
        );
        patch.landscape = None;
    }
    patch
}

fn parse_water_maps(
    maps: &dyn toml_edit::TableLike,
    section: &str,
    game: Game,
    origin: PresetOrigin<'_>,
    out: &mut BTreeMap<String, WaterTablePatch>,
    line: &dyn Fn(&dyn toml_edit::TableLike, &str) -> Option<usize>,
    report: &mut dyn FnMut(Option<usize>, String),
) {
    for (tag, item) in maps.iter() {
        let at = line(maps, tag);
        let title = format!("[{section}.{tag}]");
        let Some(table) = item.as_table_like() else {
            report(at, format!("{title}: not a table, ignored"));
            continue;
        };
        if tag.len() != 4 || !tag.is_ascii() {
            report(
                at,
                format!("{title}: a mesh tag has four characters (ASCII), ignored"),
            );
            continue;
        }
        let patch = parse_water_table_patch(table, &title, origin, line, report);
        out.entry(map_key(game, tag)).or_default().extend(&patch);
    }
}

#[cfg(test)]
pub(crate) fn parse_water_section(
    table: &dyn toml_edit::TableLike,
    prefix: &str,
    default_game: Game,
    line: &dyn Fn(&dyn toml_edit::TableLike, &str) -> Option<usize>,
    report: &mut dyn FnMut(Option<usize>, String),
) -> WaterPresetLayer {
    parse_water_section_with_origin(
        table,
        prefix,
        default_game,
        PresetOrigin::Filesystem(None),
        line,
        report,
    )
}

pub(crate) fn parse_water_section_with_origin(
    table: &dyn toml_edit::TableLike,
    prefix: &str,
    default_game: Game,
    origin: PresetOrigin<'_>,
    line: &dyn Fn(&dyn toml_edit::TableLike, &str) -> Option<usize>,
    report: &mut dyn FnMut(Option<usize>, String),
) -> WaterPresetLayer {
    let mut layer = WaterPresetLayer::default();
    let title = if prefix.is_empty() {
        String::new()
    } else {
        format!("[{prefix}]")
    };
    let sub = |name: &str| {
        if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}.{name}")
        }
    };
    for (key, item) in table.iter() {
        let at = line(table, key);
        match key {
            "map" => {
                let sec = sub("map");
                match item.as_table_like() {
                    Some(maps) => {
                        parse_water_maps(
                            maps,
                            &sec,
                            default_game,
                            origin,
                            &mut layer.maps,
                            line,
                            report,
                        );
                    }
                    None => {
                        report(
                            at,
                            format!(
                                "`{sec}` must be a table of [{sec}.<mesh tag>] tables, ignored"
                            ),
                        );
                    }
                }
            }
            "tfl" => {
                let tfl_sec = sub("tfl");
                match item.as_table_like() {
                    Some(tfl) => {
                        for (tkey, titem) in tfl.iter() {
                            let tat = line(tfl, tkey);
                            match (tkey, titem.as_table_like()) {
                                ("map", Some(maps)) => {
                                    let sec = format!("{tfl_sec}.map");
                                    parse_water_maps(
                                        maps,
                                        &sec,
                                        Game::Tfl,
                                        origin,
                                        &mut layer.maps,
                                        line,
                                        report,
                                    );
                                }
                                ("map", None) => {
                                    report(
                                        tat,
                                        format!(
                                            "`{tfl_sec}.map` must be a table of [{tfl_sec}.map.<mesh tag>] tables, ignored"
                                        ),
                                    );
                                }
                                _ => {
                                    report(
                                        tat,
                                        format!(
                                            "unknown key `{tfl_sec}.{tkey}` (expected [{tfl_sec}.map.<mesh tag>]), ignored"
                                        ),
                                    );
                                }
                            }
                        }
                    }
                    None => {
                        report(
                            at,
                            format!(
                                "`{tfl_sec}` must be a table of [{tfl_sec}.map.<mesh tag>] tables, ignored"
                            ),
                        );
                    }
                }
            }
            _ => parse_water_entry(
                key,
                item,
                &title,
                false,
                origin,
                at,
                &mut layer.default,
                report,
            ),
        }
    }
    layer
}

fn parse_water_text(
    text: &str,
    source: &str,
    origin: PresetOrigin<'_>,
) -> Option<WaterPresetLayer> {
    let doc = match toml_edit::Document::parse(text.to_owned()) {
        Ok(doc) => doc,
        Err(e) => {
            tracing::warn!("{source}: not TOML, ignored: {e}");
            return None;
        }
    };
    let line = |table: &dyn toml_edit::TableLike, key: &str| {
        table
            .get_key_value(key)
            .and_then(|(k, _)| k.span())
            .map(|r| line_of(text, r.start))
    };
    let mut report = |_at: Option<usize>, message: String| {
        tracing::warn!("{source}: {message}");
    };
    Some(parse_water_section_with_origin(
        doc.as_table(),
        "",
        Game::Myth2,
        origin,
        &line,
        &mut report,
    ))
}

#[cfg(test)]
pub(crate) fn merge_in(
    settings: &mut WaterSettings,
    text: &str,
    source: &str,
    game: Game,
    mesh: Option<&str>,
) {
    merge_in_with_origin(
        settings,
        text,
        source,
        PresetOrigin::Filesystem(None),
        game,
        mesh,
    );
}

#[cfg(test)]
fn merge_in_with_origin(
    settings: &mut WaterSettings,
    text: &str,
    source: &str,
    origin: PresetOrigin<'_>,
    game: Game,
    mesh: Option<&str>,
) {
    if let Some(layer) = parse_water_text(text, source, origin) {
        layer.apply_for(settings, game, mesh);
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WaterMapLandscapeInfo {
    pub(crate) landscape: Option<LandscapeSource>,
    pub(crate) explicit_map_river_bed: bool,
}

pub(crate) fn resolve_map_landscape_info(
    conf: Option<&Path>,
    headless: bool,
    game: Game,
    mesh: &str,
    sidecars: &[WaterPresetLayer],
) -> WaterMapLandscapeInfo {
    let key = map_key(game, mesh);
    let mut out = WaterMapLandscapeInfo::default();
    let mut observe_layer = |layer: &WaterPresetLayer| {
        if let Some(patch) = layer.maps.get(&key) {
            if patch.landscape.is_some() {
                out.landscape = patch.landscape.clone();
            }
            if patch.has_explicit_river_bed() {
                out.explicit_map_river_bed = true;
            }
        }
    };
    if let Some(shipped) = parse_water_text(
        &DEFAULT_WATER_TOML,
        "mandrake.default.toml",
        PresetOrigin::Filesystem(None),
    ) {
        observe_layer(&shipped);
    }
    for sidecar in sidecars {
        observe_layer(sidecar);
    }
    if let Some(conf_path) = crate::conf::to_read(conf, headless)
        && let Ok(text) = crate::conf::read_table(&conf_path, &["water"])
        && let Some(user_layer) = parse_water_text(
            &text,
            &conf_path.display().to_string(),
            PresetOrigin::Filesystem(conf_path.parent()),
        )
    {
        observe_layer(&user_layer);
    }
    out
}

pub(crate) fn load_with_presets_and_swap(
    conf: Option<&Path>,
    headless: bool,
    game: Game,
    mesh: &str,
    sidecars: &[WaterPresetLayer],
    water_swapped_landscape: bool,
) -> WaterSettings {
    let mut base = WaterSettings::default();
    let key = map_key(game, mesh);
    let mut explicit_map_river_bed = false;
    if let Some(shipped) = parse_water_text(
        &DEFAULT_WATER_TOML,
        "mandrake.default.toml",
        PresetOrigin::Filesystem(None),
    ) {
        shipped.apply_for(&mut base, game, Some(mesh));
        if shipped
            .maps
            .get(&key)
            .is_some_and(WaterTablePatch::has_explicit_river_bed)
        {
            explicit_map_river_bed = true;
        }
    }
    for sidecar in sidecars {
        sidecar.apply_for(&mut base, game, Some(mesh));
        if sidecar
            .maps
            .get(&key)
            .is_some_and(WaterTablePatch::has_explicit_river_bed)
        {
            explicit_map_river_bed = true;
        }
    }
    let conf_path = crate::conf::to_read(conf, headless);
    let base_dir = conf_path
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf);
    let (mut settings, _, diagnostics) = crate::conf::load_table(
        conf_path,
        &["water"],
        || base,
        |text, source| {
            let mut settings = base;
            if let Some(user_layer) =
                parse_water_text(text, source, PresetOrigin::Filesystem(base_dir.as_deref()))
            {
                if user_layer
                    .maps
                    .get(&key)
                    .is_some_and(WaterTablePatch::has_explicit_river_bed)
                {
                    explicit_map_river_bed = true;
                }
                user_layer.apply_for(&mut settings, game, Some(mesh));
            }
            (settings, Vec::new())
        },
    );
    for d in &diagnostics {
        tracing::warn!("{d}");
    }
    if water_swapped_landscape && !explicit_map_river_bed {
        settings.river_bed = false;
    }
    settings
}

pub(crate) fn align_with_sun(
    settings: &mut WaterSettings,
    sun: Option<crate::lighting::DirectionalSun>,
) {
    if settings.light_direction.is_none() || settings.sun_aligned_light {
        match sun {
            Some(sun) => {
                settings.light_direction = Some(sun.direction());
                settings.sun_aligned_light = true;
            }
            None => {
                settings.light_direction = None;
                settings.sun_aligned_light = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn align_with_sun_fills_default_and_respects_explicit_light_direction() {
        let sun = crate::lighting::DirectionalSun {
            elevation: 14.0,
            azimuth: -134.3,
            color: [1.0, 0.56, 0.24],
            intensity: 0.65,
            shadow_strength: 0.60,
            softness: crate::lighting::DEFAULT_SUN_SOFTNESS,
        };
        let mut s = WaterSettings::default();
        align_with_sun(&mut s, None);
        assert_eq!(s.light_direction, None);
        assert!(!s.sun_aligned_light);

        align_with_sun(&mut s, Some(sun));
        assert_eq!(s.light_direction, Some(sun.direction()));
        assert!(s.sun_aligned_light);

        align_with_sun(&mut s, None);
        assert_eq!(s.light_direction, None);
        assert!(!s.sun_aligned_light);

        let mut explicit = WaterSettings {
            light_direction: Some([0.0, 1.0, 0.0]),
            ..Default::default()
        };
        align_with_sun(&mut explicit, Some(sun));
        assert_eq!(explicit.light_direction, Some([0.0, 1.0, 0.0]));
        assert!(!explicit.sun_aligned_light);
    }

    #[test]
    fn default_water_toml_matches_settings_defaults_and_parses_phase1_keys() {
        let doc = toml_edit::Document::parse(DEFAULT_WATER_TOML.clone()).expect("valid toml");
        let mut diags = Vec::new();
        let line = |_: &dyn toml_edit::TableLike, _: &str| None;
        let layer =
            parse_water_section(doc.as_table(), "water", Game::Myth2, &line, &mut |_, m| {
                diags.push(m);
            });
        assert!(diags.is_empty(), "{diags:?}");

        let mut from_shipped = WaterSettings::default();
        layer.apply_for(&mut from_shipped, Game::Myth2, Some("00tm"));
        assert_eq!(from_shipped, WaterSettings::default());

        let mut custom = WaterSettings::default();
        merge_in(
            &mut custom,
            "caustics = false\ncaustics_strength = 0.85\nsubsurface_scattering = 0.72\nssr = false\nssr_strength = 1.25\nchoppiness = 1.40\nswell_height = 0.32\nswell_wavelength = 15.5\nswell_steepness = 0.62\nshore_waves = 0.35\nfoam = false\nfoam_strength = 1.35\nflow = false\nflow_speed = 0.55\n",
            "test.toml",
            Game::Myth2,
            None,
        );
        assert!(!custom.caustics);
        assert!((custom.caustics_strength - 0.85).abs() < 1e-6);
        assert!((custom.subsurface_scattering - 0.72).abs() < 1e-6);
        assert!(!custom.ssr);
        assert!((custom.ssr_strength - 1.25).abs() < 1e-6);
        assert!((custom.choppiness - 1.40).abs() < 1e-6);
        assert!((custom.swell_height - 0.32).abs() < 1e-6);
        assert!((custom.swell_wavelength - 15.5).abs() < 1e-6);
        assert!((custom.swell_steepness - 0.62).abs() < 1e-6);
        assert!((custom.shore_waves - 0.35).abs() < 1e-6);
        assert!(!custom.foam);
        assert!((custom.foam_strength - 1.35).abs() < 1e-6);
        assert!(!custom.flow);
        assert!((custom.flow_speed - 0.55).abs() < 1e-6);

        let bad_doc = toml_edit::Document::parse(
            "swell_height = -0.1\nswell_wavelength = 1.2\nswell_steepness = 1.4\nshore_waves = -0.2\n".to_owned(),
        )
        .expect("valid toml");
        let mut bad_diags = Vec::new();
        let bad_layer = parse_water_section(
            bad_doc.as_table(),
            "water",
            Game::Myth2,
            &line,
            &mut |_, m| {
                bad_diags.push(m);
            },
        );
        assert_eq!(bad_diags.len(), 4, "{bad_diags:?}");
        let mut unchanged = WaterSettings::default();
        bad_layer.apply_for(&mut unchanged, Game::Myth2, None);
        assert_eq!(unchanged, WaterSettings::default());
    }

    #[test]
    fn water_landscape_keys_validate_layer_and_default_river_bed_off_when_swapped() {
        let parse_with_diags = |src: &str, origin: PresetOrigin<'_>| {
            let doc = toml_edit::Document::parse(src.to_owned()).unwrap();
            let mut diags = Vec::new();
            let line = |_: &dyn toml_edit::TableLike, _: &str| None;
            let layer = parse_water_section_with_origin(
                doc.as_table(),
                "water",
                Game::Myth2,
                origin,
                &line,
                &mut |_, m| diags.push(m),
            );
            (layer, diags)
        };

        let (_, root_err) =
            parse_with_diags("landscape_tag = \"wt01\"\n", PresetOrigin::Filesystem(None));
        assert_eq!(root_err.len(), 1);
        assert!(root_err[0].contains("only allowed in a [water.map.<mesh tag>]"));

        let (_, both_err) = parse_with_diags(
            "[map.01tf]\nlandscape_tag = \"wt01\"\nlandscape_file = \"bed.256\"\n",
            PresetOrigin::Filesystem(None),
        );
        assert_eq!(both_err.len(), 1);
        assert!(both_err[0].contains("cannot set both"));

        let (embedded_layer, emb_diags) = parse_with_diags(
            "[map.01tf]\nlandscape_file = \"bed.256\"\nturbidity = 1.4\n",
            PresetOrigin::EmbeddedTag,
        );
        assert_eq!(emb_diags.len(), 1);
        assert!(emb_diags[0].contains("not supported in embedded plugin presets"));
        assert!(embedded_layer.maps["01tf"].landscape.is_none());
        let mut emb_settings = WaterSettings::default();
        embedded_layer.apply_for(&mut emb_settings, Game::Myth2, Some("01tf"));
        assert!((emb_settings.turbidity - 1.4).abs() < 1e-6);

        let base_dir = Path::new("sidecars");
        let (sidecar_a, diags_a) = parse_with_diags(
            "river_bed = true\n[map.01tf]\nlandscape_tag = \"wt01\"\n[tfl.map.03di]\nlandscape_tag = \"tw03\"\nriver_bed = true\n",
            PresetOrigin::Filesystem(Some(base_dir)),
        );
        assert!(diags_a.is_empty(), "{diags_a:?}");

        let (sidecar_b, diags_b) = parse_with_diags(
            "[map.01tf]\nlandscape_file = \"beds/01tf.256\"\n",
            PresetOrigin::Filesystem(Some(base_dir)),
        );
        assert!(diags_b.is_empty(), "{diags_b:?}");

        let info_m2 = resolve_map_landscape_info(
            None,
            true,
            Game::Myth2,
            "01tf",
            &[sidecar_a.clone(), sidecar_b.clone()],
        );
        assert_eq!(
            info_m2.landscape,
            Some(LandscapeSource::File {
                base_dir: Some(base_dir.to_path_buf()),
                rel_path: "beds/01tf.256".to_owned(),
            })
        );
        assert!(!info_m2.explicit_map_river_bed);

        let swapped_settings = load_with_presets_and_swap(
            None,
            true,
            Game::Myth2,
            "01tf",
            &[sidecar_a.clone(), sidecar_b.clone()],
            true,
        );
        assert!(
            !swapped_settings.river_bed,
            "water-swapped landscape must default river_bed to false when omitted in [water.map.<mesh>]"
        );

        let lighting_only_swap_settings = load_with_presets_and_swap(
            None,
            true,
            Game::Myth2,
            "01tf",
            &[sidecar_a.clone(), sidecar_b],
            false,
        );
        assert!(
            lighting_only_swap_settings.river_bed,
            "lighting-only landscape swap keeps river_bed = true"
        );

        let explicit_river_bed_settings =
            load_with_presets_and_swap(None, true, Game::Tfl, "03di", &[sidecar_a], true);
        assert!(
            explicit_river_bed_settings.river_bed,
            "explicit river_bed = true in [water.tfl.map.<mesh>] must win even when water swapped the landscape"
        );
    }
}

#[cfg(test)]
mod water_measurements {
    fn water_game() -> std::path::PathBuf {
        std::env::var_os("M2_WATER_GAME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(crate::test_data::game_dir)
    }

    #[test]
    #[ignore]
    fn sandy_gimble_fetch() {
        let archive = &water_game().join("tags/small install");
        let map = crate::map_load::load_mesh_and_texture(
            archive,
            None,
            &crate::map_load::MeshQuery::from_arg("85gs"),
            &["Sandy Gimble"],
        )
        .expect("85gs");
        let mesh = &map.mesh_tag;
        let (cw, ch) = (usize::from(mesh.cell_width), usize::from(mesh.cell_height));
        let wet: Vec<bool> = mesh.cells.iter().map(|c| c.flags & 0x1800 != 0).collect();
        let media_flags = map
            .mesh_data
            .get(
                mandrake_view::media::MESH_HEADER_FLAGS
                    ..mandrake_view::media::MESH_HEADER_FLAGS + 4,
            )
            .map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
        let drawn: usize = mesh
            .cells
            .iter()
            .filter(|v| {
                mandrake_view::media::is_media_height_vertex(v.flags, v.model_index, media_flags)
            })
            .count();
        let deep: usize = mesh
            .cells
            .iter()
            .filter(|v| v.media_height > v.physical_height)
            .count();
        eprintln!(
            "MEASURE {cw}x{ch}: 0x1800 cells {}, media-height vertices {drawn}, media above floor {deep}",
            wet.iter().filter(|&&w| w).count()
        );
        let mut seen = vec![false; cw * ch];
        let mut sizes = Vec::new();
        for start in 0..cw * ch {
            if !wet[start] || seen[start] {
                continue;
            }
            let (mut stack, mut n, mut bb) = (vec![start], 0, (usize::MAX, usize::MAX, 0, 0));
            seen[start] = true;
            while let Some(i) = stack.pop() {
                n += 1;
                let (c, r) = (i % cw, i / cw);
                bb = (bb.0.min(c), bb.1.min(r), bb.2.max(c), bb.3.max(r));
                for (dc, dr) in [(1i64, 0i64), (-1, 0), (0, 1), (0, -1)] {
                    let (x, y) = (c as i64 + dc, r as i64 + dr);
                    if x >= 0 && y >= 0 && (x as usize) < cw && (y as usize) < ch {
                        let j = y as usize * cw + x as usize;
                        if wet[j] && !seen[j] {
                            seen[j] = true;
                            stack.push(j);
                        }
                    }
                }
            }
            sizes.push((n, bb));
        }
        sizes.sort_by_key(|s| std::cmp::Reverse(s.0));
        eprintln!(
            "MEASURE {} water bodies, largest {:?}",
            sizes.len(),
            &sizes[..sizes.len().min(8)]
        );
        let info = mandrake_view::water::grid_info_for(mesh, media_flags);
        let (w, h) = (
            u32::from(mesh.cell_width) + 1,
            u32::from(mesh.cell_height) + 1,
        );
        let wet_v = info.iter().filter(|v| v[2] > 0.5 && v[1] > v[0]).count();
        eprintln!("MEASURE drawn water vertices {wet_v}");
        let (wu, hu) = (w as usize, h as usize);
        let (mut deep_edge, mut dry_edge) = (0, 0);
        let mut deepest = 0.0f32;
        for r in 0..hu {
            for c in 0..wu {
                let v = info[r * wu + c];
                if v[2] < 0.5 {
                    continue;
                }
                let edge = [(1i64, 0i64), (-1, 0), (0, 1), (0, -1)]
                    .iter()
                    .any(|&(dc, dr)| {
                        let (x, y) = (c as i64 + dc, r as i64 + dr);
                        x >= 0
                            && y >= 0
                            && (x as usize) < wu
                            && (y as usize) < hu
                            && info[y as usize * wu + x as usize][2] < 0.5
                    });
                if edge {
                    if v[1] > v[0] + 0.0078125 {
                        deep_edge += 1;
                        deepest = deepest.max(v[1] - v[0]);
                    } else {
                        dry_edge += 1;
                    }
                }
            }
        }
        let mut near = Vec::new();
        for r in 113..137usize {
            for c in 119..143usize {
                let v = info[r * wu + c];
                let nb = info[r * wu + c + 1];
                if v[2] > 0.5 && nb[2] < 0.5 {
                    near.push((c, r, v[1] - v[0], nb[1] - nb[0]));
                }
            }
        }
        eprintln!(
            "MEASURE coverage edge vertices: {deep_edge} under the level (deepest {deepest:.3} cells), {dry_edge} at or above it; near the observer (c, r, depth, next vertex's floor below its own level?): {:?}",
            &near[..near.len().min(12)]
        );
        let shelter = mandrake_render::water::ShelterMap::new(&info, (w, h), 1.589);
        for (dir, windy) in [(62f64.to_radians(), 1.0), (0.0, 0.0)] {
            let started = std::time::Instant::now();
            let f = shelter.fetch(dir, windy);
            eprintln!(
                "MEASURE fetch recompute {:.3} ms",
                started.elapsed().as_secs_f64() * 1000.0
            );
            let edges = [1.0f32, 3.0, 10.0, 30.0, 100.0, 300.0];
            let mut hist = [0usize; 6];
            for (i, v) in info.iter().enumerate() {
                if v[2] > 0.5 && v[1] > v[0] {
                    let m = mandrake_render::water::ShelterMap::decode(f[i * 4]);
                    hist[edges.iter().position(|&e| m < e).unwrap_or(5)] += 1;
                }
            }
            eprintln!(
                "MEASURE wind {:.0} deg {windy}: fetch <1,<3,<10,<30,<100,more m {hist:?}",
                dir.to_degrees()
            );
            for (n, bb) in sizes.iter().rev().take(3) {
                let (c, r) = ((bb.0 + bb.2) / 2, (bb.1 + bb.3) / 2);
                let i = r * w as usize + c;
                eprintln!(
                    "MEASURE  body of {n} cells, vertex {:?}: fetch {:.1} m",
                    (c, r),
                    mandrake_render::water::ShelterMap::decode(f[i * 4])
                );
            }
        }
    }
}
