use super::toml_io::{finite_toml_number, toml_number, toml_rgb, toml_triple};
use super::{MAX_PRESET_FILE_BYTES, PRESET_SCHEMA_VERSION};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresetSeverity {
    Error,
    Warning,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetDiagnostic {
    pub severity: PresetSeverity,
    pub line: Option<usize>,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresetValidationReport {
    pub diagnostics: Vec<PresetDiagnostic>,
}

impl PresetValidationReport {
    pub fn error_count(&self) -> usize {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == PresetSeverity::Error)
            .count()
    }

    pub fn warning_count(&self) -> usize {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == PresetSeverity::Warning)
            .count()
    }

    pub fn is_valid_strict(&self) -> bool {
        self.error_count() == 0 && self.warning_count() == 0
    }
}

pub fn validate_preset_toml_strict(text: &str, _source: &str) -> PresetValidationReport {
    let mut diagnostics = Vec::new();
    let push_err = |out: &mut Vec<PresetDiagnostic>, line: Option<usize>, message: String| {
        out.push(PresetDiagnostic {
            severity: PresetSeverity::Error,
            line,
            message,
        });
    };
    let push_warn = |out: &mut Vec<PresetDiagnostic>, line: Option<usize>, message: String| {
        out.push(PresetDiagnostic {
            severity: PresetSeverity::Warning,
            line,
            message,
        });
    };

    if text.len() > MAX_PRESET_FILE_BYTES {
        push_err(
            &mut diagnostics,
            None,
            format!(
                "preset exceeds maximum size of {MAX_PRESET_FILE_BYTES} bytes ({} bytes)",
                text.len()
            ),
        );
        return PresetValidationReport { diagnostics };
    }

    let doc = match toml_edit::Document::parse(text.to_owned()) {
        Ok(d) => d,
        Err(e) => {
            let line = e.span().map(|r| line_of(text, r.start));
            push_err(
                &mut diagnostics,
                line,
                format!("TOML syntax error: {}", e.message().trim()),
            );
            return PresetValidationReport { diagnostics };
        }
    };

    let root = doc.as_table();
    let key_line = |tbl: &dyn toml_edit::TableLike, key: &str| table_line(tbl, key, text);

    match root.get("schema_version") {
        None => push_err(
            &mut diagnostics,
            None,
            format!("missing required `schema_version = {PRESET_SCHEMA_VERSION}`"),
        ),
        Some(item) => match item.as_integer() {
            Some(v) if v == PRESET_SCHEMA_VERSION => {}
            Some(other) => push_err(
                &mut diagnostics,
                key_line(root, "schema_version"),
                format!(
                    "strict mode requires `schema_version = {PRESET_SCHEMA_VERSION}` (got {other})"
                ),
            ),
            None => push_err(
                &mut diagnostics,
                key_line(root, "schema_version"),
                "`schema_version` must be a positive integer".to_owned(),
            ),
        },
    }

    if let Some(game_item) = root.get("game") {
        match game_item.as_str() {
            Some("myth2") | Some("tfl") => {}
            Some(_) => push_err(
                &mut diagnostics,
                key_line(root, "game"),
                "strict mode requires `game` to be lowercase \"myth2\" or \"tfl\"".to_owned(),
            ),
            None => push_err(
                &mut diagnostics,
                key_line(root, "game"),
                "`game` must be \"myth2\" or \"tfl\"".to_owned(),
            ),
        }
    }

    let mut has_scope_target = false;
    if let Some(item) = root.get("plugin") {
        match item.as_str().map(str::trim) {
            Some(s) if !s.is_empty() => has_scope_target = true,
            _ => push_err(
                &mut diagnostics,
                key_line(root, "plugin"),
                "`plugin` must be a non-empty string".to_owned(),
            ),
        }
    }
    if let Some(item) = root.get("plugins") {
        match item.as_array() {
            Some(arr) if arr.is_empty() => push_err(
                &mut diagnostics,
                key_line(root, "plugins"),
                "strict mode requires `plugins` to be a non-empty array when present".to_owned(),
            ),
            Some(arr) => {
                for v in arr.iter() {
                    if v.as_str().map(str::trim).is_some_and(|s| !s.is_empty()) {
                        has_scope_target = true;
                    } else {
                        push_err(
                            &mut diagnostics,
                            key_line(root, "plugins"),
                            "`plugins` entries must be non-empty strings".to_owned(),
                        );
                    }
                }
            }
            None => push_err(
                &mut diagnostics,
                key_line(root, "plugins"),
                "`plugins` must be an array of strings".to_owned(),
            ),
        }
    }
    if let Some(item) = root.get("checksums") {
        let at = key_line(root, "checksums");
        match item.as_array() {
            Some(arr) if arr.is_empty() => push_err(
                &mut diagnostics,
                at,
                "strict mode requires `checksums` to be a non-empty array when present".to_owned(),
            ),
            Some(arr) => {
                for v in arr.iter() {
                    match v.as_str() {
                        Some(s)
                            if s.strip_prefix("0x").is_some_and(|hex| {
                                hex.len() == 8 && hex.bytes().all(|b| b.is_ascii_hexdigit())
                            }) =>
                        {
                            has_scope_target = true;
                        }
                        _ => push_err(
                            &mut diagnostics,
                            at,
                            "strict mode requires `checksums` entries to be \"0x\" + 8 hex digits"
                                .to_owned(),
                        ),
                    }
                }
            }
            None => push_err(
                &mut diagnostics,
                at,
                "`checksums` must be an array of 32-bit hex strings".to_owned(),
            ),
        }
    }
    if !has_scope_target {
        push_err(
            &mut diagnostics,
            None,
            "strict mode requires at least one valid `plugin`, `plugins`, or `checksums` target"
                .to_owned(),
        );
    }

    match root.get("meta") {
        None => push_err(
            &mut diagnostics,
            None,
            "missing required `[meta]` table with non-empty `author`".to_owned(),
        ),
        Some(item) => match item.as_table_like() {
            None => push_err(
                &mut diagnostics,
                key_line(root, "meta"),
                "`meta` must be a table".to_owned(),
            ),
            Some(meta) => {
                match meta.get("author") {
                    None => push_err(
                        &mut diagnostics,
                        key_line(root, "meta"),
                        "[meta]: missing required non-empty `author`".to_owned(),
                    ),
                    Some(author_item) => match author_item.as_str() {
                        Some(s) if !s.trim().is_empty() => {}
                        _ => push_err(
                            &mut diagnostics,
                            key_line(meta, "author"),
                            "[meta]: `author` must be a non-empty string".to_owned(),
                        ),
                    },
                }
                for (k, v) in meta.iter() {
                    if !matches!(k, "author" | "notes" | "homepage" | "version") {
                        push_warn(
                            &mut diagnostics,
                            key_line(meta, k),
                            format!("[meta]: unknown key `{k}`"),
                        );
                    } else if v.as_str().is_none() {
                        push_err(
                            &mut diagnostics,
                            key_line(meta, k),
                            format!("[meta]: `{k}` must be a string"),
                        );
                    }
                }
            }
        },
    }

    for shorthand in ["map", "proj", "ligh", "tfl"] {
        if root.contains_key(shorthand) {
            push_err(
                &mut diagnostics,
                key_line(root, shorthand),
                format!(
                    "legacy shorthand table `[{shorthand}]` is not allowed in strict mode; use `[lighting.*]` or `[projectile_lighting.*]`"
                ),
            );
        }
    }

    for (key, item) in root.iter() {
        let at = key_line(root, key);
        match key {
            "schema_version" | "game" | "plugin" | "plugins" | "checksums" | "meta" | "map"
            | "proj" | "ligh" | "tfl" => {}
            "lighting" => validate_lighting_section(item, at, text, &mut diagnostics),
            "fog" => validate_fog_section(item, at, text, &mut diagnostics),
            "water" => validate_water_section(item, at, text, &mut diagnostics),
            "projectile_lighting" => {
                validate_projectile_lighting_section(item, at, text, &mut diagnostics);
            }
            other => push_warn(&mut diagnostics, at, format!("unknown key `{other}`")),
        }
    }

    diagnostics.sort_by_key(|d| d.line.unwrap_or(0));
    PresetValidationReport { diagnostics }
}

fn validate_tfl_map_subsection<F>(
    item: &toml_edit::Item,
    section: &str,
    at: Option<usize>,
    text: &str,
    out: &mut Vec<PresetDiagnostic>,
    mut check_map: F,
) where
    F: FnMut(&dyn toml_edit::TableLike, &str, &mut Vec<PresetDiagnostic>),
{
    let Some(tfl) = item.as_table_like() else {
        out.push(PresetDiagnostic {
            severity: PresetSeverity::Error,
            line: at,
            message: format!("`{section}.tfl` must be a table"),
        });
        return;
    };
    for (tkey, titem) in tfl.iter() {
        let tat = table_line(tfl, tkey, text);
        match tkey {
            "map" => validate_map_collection(
                titem,
                &format!("{section}.tfl.map"),
                tat,
                text,
                out,
                &mut check_map,
            ),
            other => out.push(PresetDiagnostic {
                severity: PresetSeverity::Warning,
                line: tat,
                message: format!(
                    "unknown key `{section}.tfl.{other}` (expected [{section}.tfl.map.<mesh tag>])"
                ),
            }),
        }
    }
}

fn validate_lighting_section(
    item: &toml_edit::Item,
    at: Option<usize>,
    text: &str,
    out: &mut Vec<PresetDiagnostic>,
) {
    let Some(tbl) = item.as_table_like() else {
        out.push(PresetDiagnostic {
            severity: PresetSeverity::Error,
            line: at,
            message: "`lighting` must be a table".to_owned(),
        });
        return;
    };
    for (k, v) in tbl.iter() {
        let kat = table_line(tbl, k, text);
        match k {
            "default" => {
                if let Some(sub) = v.as_table_like() {
                    validate_lighting_fields(sub, "[lighting.default]", false, text, out);
                } else {
                    out.push(PresetDiagnostic {
                        severity: PresetSeverity::Error,
                        line: kat,
                        message: "`lighting.default` must be a table".to_owned(),
                    });
                }
            }
            "map" => {
                validate_map_collection(v, "lighting.map", kat, text, out, |sub, title, out| {
                    validate_lighting_fields(sub, title, true, text, out);
                })
            }
            "tfl" => {
                validate_tfl_map_subsection(v, "lighting", kat, text, out, |sub, title, out| {
                    validate_lighting_fields(sub, title, true, text, out);
                });
            }
            _ => validate_single_lighting_field(k, v, "[lighting]", false, kat, out),
        }
    }
}

fn validate_lighting_fields(
    tbl: &dyn toml_edit::TableLike,
    title: &str,
    is_map: bool,
    text: &str,
    out: &mut Vec<PresetDiagnostic>,
) {
    for (k, v) in tbl.iter() {
        validate_single_lighting_field(k, v, title, is_map, table_line(tbl, k, text), out);
    }
    if is_map && tbl.contains_key("landscape_tag") && tbl.contains_key("landscape_file") {
        let at = table_line(tbl, "landscape_file", text)
            .or_else(|| table_line(tbl, "landscape_tag", text));
        out.push(PresetDiagnostic {
            severity: PresetSeverity::Error,
            line: at,
            message: format!(
                "{title}: cannot set both `landscape_tag` and `landscape_file` in the same map table"
            ),
        });
    }
}

fn validate_single_lighting_field(
    k: &str,
    v: &toml_edit::Item,
    title: &str,
    is_map: bool,
    at: Option<usize>,
    out: &mut Vec<PresetDiagnostic>,
) {
    let err = match k {
        "darkness" => check_number_range(v, 0.0, 1.0, k, "from 0 to 1"),
        "light_intensity" => check_number_range(v, 0.0, 20.0, k, "from 0 to 20"),
        "sun_elevation" => check_number_range(v, 3.0, 89.0, k, "from 3 to 89"),
        "sun_azimuth" => check_number_range(v, -360.0, 360.0, k, "from -360 to 360"),
        "sun_intensity" => check_number_range(v, 0.0, 3.0, k, "from 0 to 3"),
        "sun_shadow_strength" => check_number_range(v, 0.0, 1.0, k, "from 0 to 1"),
        "sun_softness" => check_number_range(v, 0.0, 3.0, k, "from 0 to 3"),
        "neutral_landscape_shading" => {
            if v.as_bool().is_some() {
                None
            } else {
                Some("`neutral_landscape_shading` must be a boolean".to_owned())
            }
        }
        "landscape_tag" if !is_map => {
            Some("`landscape_tag` is only allowed in a [map.<mesh tag>] table".to_owned())
        }
        "landscape_tag" => match v.as_str() {
            Some(s) => validate_landscape_tag_str(s).err(),
            None => Some("`landscape_tag` must be a 4-character tag ID string".to_owned()),
        },
        "landscape_file" if !is_map => {
            Some("`landscape_file` is only allowed in a [map.<mesh tag>] table".to_owned())
        }
        "landscape_file" => match v.as_str() {
            Some(s) => validate_landscape_rel_path(s).err(),
            None => Some("`landscape_file` must be a relative path string".to_owned()),
        },
        "ambient_color" | "sun_color" => {
            if toml_rgb(v).is_some() {
                None
            } else {
                Some(format!("`{k}` must be [r, g, b] in 0..=1"))
            }
        }
        other => {
            out.push(PresetDiagnostic {
                severity: PresetSeverity::Warning,
                line: at,
                message: format!("{title}: unknown key `{other}`"),
            });
            None
        }
    };
    if let Some(msg) = err {
        out.push(PresetDiagnostic {
            severity: PresetSeverity::Error,
            line: at,
            message: format!("{title}: {msg}"),
        });
    }
}

fn validate_fog_section(
    item: &toml_edit::Item,
    at: Option<usize>,
    text: &str,
    out: &mut Vec<PresetDiagnostic>,
) {
    let Some(tbl) = item.as_table_like() else {
        out.push(PresetDiagnostic {
            severity: PresetSeverity::Error,
            line: at,
            message: "`fog` must be a table".to_owned(),
        });
        return;
    };
    for (k, v) in tbl.iter() {
        let kat = table_line(tbl, k, text);
        match k {
            "default" => {
                if let Some(sub) = v.as_table_like() {
                    validate_fog_fields(sub, "[fog.default]", false, text, out);
                } else {
                    out.push(PresetDiagnostic {
                        severity: PresetSeverity::Error,
                        line: kat,
                        message: "`fog.default` must be a table".to_owned(),
                    });
                }
            }
            "map" => validate_map_collection(v, "fog.map", kat, text, out, |sub, title, out| {
                validate_fog_fields(sub, title, true, text, out);
            }),
            "tfl" => {
                validate_tfl_map_subsection(v, "fog", kat, text, out, |sub, title, out| {
                    validate_fog_fields(sub, title, true, text, out);
                });
            }
            _ => validate_single_fog_field(k, v, "[fog]", false, kat, out),
        }
    }
}

fn validate_fog_fields(
    tbl: &dyn toml_edit::TableLike,
    title: &str,
    is_map: bool,
    text: &str,
    out: &mut Vec<PresetDiagnostic>,
) {
    for (k, v) in tbl.iter() {
        validate_single_fog_field(k, v, title, is_map, table_line(tbl, k, text), out);
    }
}

fn validate_single_fog_field(
    k: &str,
    v: &toml_edit::Item,
    title: &str,
    is_map: bool,
    at: Option<usize>,
    out: &mut Vec<PresetDiagnostic>,
) {
    let err = match k {
        "opacity" => match finite_toml_number(v) {
            Some(n) if (0.0..1.0).contains(&n) => None,
            _ => Some("`opacity` must be in 0..1 (strictly less than 1)".to_owned()),
        },
        "falloff" | "patch_size" => match finite_toml_number(v) {
            Some(n) if n > 0.0 => None,
            _ => Some(format!("`{k}` must be > 0")),
        },
        "base" | "speed" => match finite_toml_number(v) {
            Some(_) => None,
            None => Some(format!("`{k}` must be a finite number")),
        },
        "patchiness" | "coverage" => check_number_range(v, 0.0, 1.0, k, "from 0 to 1"),
        "softness" => match finite_toml_number(v) {
            Some(n) if n > 0.0 && n <= 1.0 => None,
            _ => Some("`softness` must be > 0 and <= 1".to_owned()),
        },
        "color" if !is_map => {
            Some("`color` is only allowed in a [map.<mesh tag>] table".to_owned())
        }
        "color" => {
            if toml_rgb(v).is_some() {
                None
            } else {
                Some("`color` must be [r, g, b] in 0..=1".to_owned())
            }
        }
        other => {
            out.push(PresetDiagnostic {
                severity: PresetSeverity::Warning,
                line: at,
                message: format!("{title}: unknown key `{other}`"),
            });
            None
        }
    };
    if let Some(msg) = err {
        out.push(PresetDiagnostic {
            severity: PresetSeverity::Error,
            line: at,
            message: format!("{title}: {msg}"),
        });
    }
}

fn validate_water_section(
    item: &toml_edit::Item,
    at: Option<usize>,
    text: &str,
    out: &mut Vec<PresetDiagnostic>,
) {
    let Some(tbl) = item.as_table_like() else {
        out.push(PresetDiagnostic {
            severity: PresetSeverity::Error,
            line: at,
            message: "`water` must be a table".to_owned(),
        });
        return;
    };
    for (k, v) in tbl.iter() {
        let kat = table_line(tbl, k, text);
        match k {
            "map" => validate_map_collection(v, "water.map", kat, text, out, |sub, title, out| {
                validate_water_fields(sub, title, text, out);
            }),
            "tfl" => {
                validate_tfl_map_subsection(v, "water", kat, text, out, |sub, title, out| {
                    validate_water_fields(sub, title, text, out);
                });
            }
            _ => validate_water_key(k, v, "[water]", false, kat, out),
        }
    }
}

fn validate_water_fields(
    sub: &dyn toml_edit::TableLike,
    title: &str,
    text: &str,
    out: &mut Vec<PresetDiagnostic>,
) {
    for (fk, fv) in sub.iter() {
        validate_water_key(fk, fv, title, true, table_line(sub, fk, text), out);
    }
    if sub.contains_key("landscape_tag") && sub.contains_key("landscape_file") {
        let at = table_line(sub, "landscape_file", text)
            .or_else(|| table_line(sub, "landscape_tag", text));
        out.push(PresetDiagnostic {
            severity: PresetSeverity::Error,
            line: at,
            message: format!(
                "{title}: cannot set both `landscape_tag` and `landscape_file` in the same map table"
            ),
        });
    }
}

fn validate_water_key(
    k: &str,
    v: &toml_edit::Item,
    title: &str,
    is_map: bool,
    at: Option<usize>,
    out: &mut Vec<PresetDiagnostic>,
) {
    if matches!(k, "landscape_tag" | "landscape_file") {
        let err = if !is_map {
            Some(format!(
                "`{k}` is only allowed in a [water.map.<mesh tag>] table"
            ))
        } else if k == "landscape_tag" {
            match v.as_str() {
                Some(s) => validate_landscape_tag_str(s).err(),
                None => Some("`landscape_tag` must be a 4-character tag ID string".to_owned()),
            }
        } else {
            match v.as_str() {
                Some(s) => validate_landscape_rel_path(s).err(),
                None => Some("`landscape_file` must be a relative path string".to_owned()),
            }
        };
        if let Some(msg) = err {
            out.push(PresetDiagnostic {
                severity: PresetSeverity::Error,
                line: at,
                message: format!("{title}: {msg}"),
            });
        }
        return;
    }
    let ok = match k {
        "color_mode" => matches!(v.as_str(), Some("color") | Some("map")),
        "light_fallback" => {
            v.as_str() == Some("off")
                || v.as_array().is_some_and(|a| {
                    a.len() == 2
                        && a.iter().all(|e| {
                            e.as_float()
                                .or_else(|| e.as_integer().map(|i| i as f64))
                                .is_some_and(|n| n.is_finite() && (n as f32).is_finite())
                        })
                })
        }
        "physical" | "scatter_tint" | "refraction" | "ripples" | "wet_sand" | "wind_ripples"
        | "gusts" | "shelter" | "river_bed" | "caustics" | "ssr" | "foam" | "flow" => {
            v.as_bool().is_some()
        }
        "water_color" => toml_rgb(v).is_some(),
        "pure_absorption" | "dissolved_absorption" | "absorption" => {
            toml_triple(v).is_some_and(|arr| arr.iter().all(|c| *c >= 0.0))
        }
        "light_direction" => toml_triple(v).is_some(),
        "swell_height" => finite_toml_number(v).is_some_and(|n| n >= 0.0),
        "swell_wavelength" => finite_toml_number(v).is_some_and(|n| n >= 2.0),
        "swell_steepness" | "shore_waves" => {
            finite_toml_number(v).is_some_and(|n| (0.0..=1.0).contains(&n))
        }
        k if is_known_water_float_key(k) => finite_toml_number(v).is_some(),
        other => {
            out.push(PresetDiagnostic {
                severity: PresetSeverity::Warning,
                line: at,
                message: format!("{title}: unknown key `{other}`"),
            });
            return;
        }
    };
    if !ok {
        out.push(PresetDiagnostic {
            severity: PresetSeverity::Error,
            line: at,
            message: format!("{title}: bad value for `{k}`"),
        });
    }
}

fn validate_projectile_lighting_section(
    item: &toml_edit::Item,
    at: Option<usize>,
    text: &str,
    out: &mut Vec<PresetDiagnostic>,
) {
    let Some(tbl) = item.as_table_like() else {
        out.push(PresetDiagnostic {
            severity: PresetSeverity::Error,
            line: at,
            message: "`projectile_lighting` must be a table".to_owned(),
        });
        return;
    };
    for (k, v) in tbl.iter() {
        let kat = table_line(tbl, k, text);
        match k {
            "proj" => validate_proj_tag_collection(v, "projectile_lighting.proj", kat, text, out),
            "ligh" => validate_proj_tag_collection(v, "projectile_lighting.ligh", kat, text, out),
            "tfl" => {
                let Some(tfl) = v.as_table_like() else {
                    out.push(PresetDiagnostic {
                        severity: PresetSeverity::Error,
                        line: kat,
                        message: "`projectile_lighting.tfl` must be a table".to_owned(),
                    });
                    continue;
                };
                for (tk, tv) in tfl.iter() {
                    let tat = table_line(tfl, tk, text);
                    match tk {
                        "proj" => validate_proj_tag_collection(
                            tv,
                            "projectile_lighting.tfl.proj",
                            tat,
                            text,
                            out,
                        ),
                        "ligh" => validate_proj_tag_collection(
                            tv,
                            "projectile_lighting.tfl.ligh",
                            tat,
                            text,
                            out,
                        ),
                        other => out.push(PresetDiagnostic {
                            severity: PresetSeverity::Warning,
                            line: tat,
                            message: format!(
                                "unknown key `projectile_lighting.tfl.{other}` (expected [projectile_lighting.tfl.proj.<tag>] or [projectile_lighting.tfl.ligh.<tag>])"
                            ),
                        }),
                    }
                }
            }
            other => out.push(PresetDiagnostic {
                severity: PresetSeverity::Warning,
                line: kat,
                message: format!(
                    "unknown key `projectile_lighting.{other}` (expected proj, ligh or tfl)"
                ),
            }),
        }
    }
}

fn validate_proj_tag_collection(
    item: &toml_edit::Item,
    section: &str,
    at: Option<usize>,
    text: &str,
    out: &mut Vec<PresetDiagnostic>,
) {
    let Some(tags) = item.as_table_like() else {
        out.push(PresetDiagnostic {
            severity: PresetSeverity::Error,
            line: at,
            message: format!("`{section}` must be a table"),
        });
        return;
    };
    for (tag, sub_item) in tags.iter() {
        let tat = table_line(tags, tag, text);
        let Some(sub) = sub_item.as_table_like() else {
            out.push(PresetDiagnostic {
                severity: PresetSeverity::Error,
                line: tat,
                message: format!("`{section}.{tag}` must be a table"),
            });
            continue;
        };
        if tag.len() != 4 || !tag.is_ascii() {
            out.push(PresetDiagnostic {
                severity: PresetSeverity::Error,
                line: tat,
                message: format!("[{section}.{tag}]: tag ID must be exactly four ASCII characters"),
            });
            continue;
        }
        let title = format!("[{section}.{tag}]");
        for (fk, fv) in sub.iter() {
            validate_projectile_lighting_field(fk, fv, &title, table_line(sub, fk, text), out);
        }
    }
}

fn validate_projectile_lighting_field(
    k: &str,
    v: &toml_edit::Item,
    title: &str,
    at: Option<usize>,
    out: &mut Vec<PresetDiagnostic>,
) {
    let is_valid_glow = |s: &str| {
        matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "none" | "fire" | "magic" | "lightning"
        )
    };
    let is_valid_spark = |s: &str| {
        matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "none" | "fire" | "electric" | "arcane"
        )
    };
    let err = match k {
        "enabled" | "blast_sparks" | "blast_shockwave" => {
            if v.as_bool().is_some() {
                None
            } else {
                Some(format!("`{k}` must be a boolean"))
            }
        }
        "color" | "blast_color" | "blast_ambient_color" => {
            if toml_rgb(v).is_some() {
                None
            } else {
                Some(format!(
                    "`{k}` must be three numbers from 0 to 1, as [1.0, 0.55, 0.15]"
                ))
            }
        }
        "radius" | "blast_radius" | "shockwave_radius" => {
            check_number_range(v, 0.0, 256.0, k, "from 0 to 256")
        }
        "intensity" | "daytime_intensity" | "blast_intensity" => {
            check_number_range(v, -50.0, 50.0, k, "from -50 to 50")
        }
        "flicker" | "blast_ambient_darkness" => check_number_range(v, 0.0, 1.0, k, "from 0 to 1"),
        "blast_lifetime" | "blast_ambient_lifetime" => match finite_toml_number(v) {
            Some(n) if n > 0.0 => None,
            _ => Some(format!("`{k}` must be a finite number above 0")),
        },
        "shockwave_strength" => match finite_toml_number(v) {
            Some(n) if n >= 0.0 => None,
            _ => Some("`shockwave_strength` must be a finite number >= 0".to_owned()),
        },
        "glow" => {
            if v.as_str().is_some_and(is_valid_glow) {
                None
            } else {
                Some("`glow` must be \"none\", \"fire\", \"magic\", or \"lightning\"".to_owned())
            }
        }
        "spark_style" | "blast_spark_style" => {
            if v.as_str().is_some_and(is_valid_spark) {
                None
            } else {
                Some(format!(
                    "`{k}` must be \"none\", \"fire\", \"electric\", or \"arcane\""
                ))
            }
        }
        other => {
            out.push(PresetDiagnostic {
                severity: PresetSeverity::Warning,
                line: at,
                message: format!("{title}: unknown key `{other}`"),
            });
            None
        }
    };
    if let Some(msg) = err {
        out.push(PresetDiagnostic {
            severity: PresetSeverity::Error,
            line: at,
            message: format!("{title}: {msg}"),
        });
    }
}

fn validate_map_collection<F>(
    item: &toml_edit::Item,
    section: &str,
    at: Option<usize>,
    text: &str,
    out: &mut Vec<PresetDiagnostic>,
    mut check: F,
) where
    F: FnMut(&dyn toml_edit::TableLike, &str, &mut Vec<PresetDiagnostic>),
{
    let Some(maps) = item.as_table_like() else {
        out.push(PresetDiagnostic {
            severity: PresetSeverity::Error,
            line: at,
            message: format!("`{section}` must be a table"),
        });
        return;
    };
    for (tag, sub_item) in maps.iter() {
        let tat = table_line(maps, tag, text);
        let Some(sub) = sub_item.as_table_like() else {
            out.push(PresetDiagnostic {
                severity: PresetSeverity::Error,
                line: tat,
                message: format!("`{section}.{tag}` must be a table"),
            });
            continue;
        };
        if tag.len() != 4 || !tag.is_ascii() {
            out.push(PresetDiagnostic {
                severity: PresetSeverity::Error,
                line: tat,
                message: format!("[{section}.{tag}]: mesh tag must be 4 ASCII characters"),
            });
            continue;
        }
        check(sub, &format!("[{section}.{tag}]"), out);
    }
}

fn is_known_water_float_key(key: &str) -> bool {
    matches!(
        key,
        "color_scale"
            | "color_radius"
            | "surface_opacity"
            | "shore_fade"
            | "surface_fade"
            | "shallow_tint"
            | "deep_max"
            | "wave_depth"
            | "normal_strength"
            | "swell"
            | "reflection_min"
            | "fresnel_power"
            | "specular"
            | "shininess"
            | "sheen_tint"
            | "light_fit_min_r2"
            | "meters_per_cell"
            | "turbidity"
            | "turbidity_absorption"
            | "backscatter_ratio"
            | "subsurface_scattering"
            | "caustics_strength"
            | "refraction_strength"
            | "ripple_strength"
            | "ripple_damping"
            | "wet_height"
            | "ripple_wind_scale"
            | "ripple_calm"
            | "ripple_min_wavelength"
            | "ripple_max_wavelength"
            | "choppiness"
            | "swell_height"
            | "swell_wavelength"
            | "swell_steepness"
            | "shore_waves"
            | "gust_scale"
            | "gust_strength"
            | "gust_speed"
            | "glint_sparkle"
            | "reflection_strength"
            | "reflection_distortion"
            | "reflection_blur"
            | "ssr_strength"
            | "glint_facet"
            | "glint_lifetime"
            | "glint_size"
            | "bed_blur"
            | "shore_swash"
            | "min_depth"
            | "foam_strength"
            | "flow_speed"
            | "wet_darken"
            | "wet_specular"
            | "wet_distance"
    )
}

pub(super) fn validate_landscape_tag_str(s: &str) -> Result<mandrake_common::FourCC, String> {
    let enc = mandrake_common::mac_roman::encode(s);
    if s.chars().count() == 4
        && enc.len() == 4
        && mandrake_common::mac_roman::decode(&enc) == s
        && !s.trim().is_empty()
        && !enc.iter().any(u8::is_ascii_control)
    {
        Ok(mandrake_common::FourCC([enc[0], enc[1], enc[2], enc[3]]))
    } else {
        Err("`landscape_tag` must be a 4-character non-whitespace Mac Roman tag ID".to_owned())
    }
}

fn is_windows_reserved_device(stem: &str) -> bool {
    if stem.eq_ignore_ascii_case("CON")
        || stem.eq_ignore_ascii_case("PRN")
        || stem.eq_ignore_ascii_case("AUX")
        || stem.eq_ignore_ascii_case("NUL")
    {
        return true;
    }
    let bytes = stem.as_bytes();
    if bytes.len() == 4 && matches!(bytes[3], b'1'..=b'9') {
        let prefix = &stem[..3];
        if prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT") {
            return true;
        }
    }
    false
}

pub(super) fn validate_landscape_rel_path(s: &str) -> Result<(), String> {
    if s.is_empty() {
        return Err("`landscape_file` must be a non-empty relative path".to_owned());
    }
    if s.trim() != s || s.starts_with(char::is_whitespace) || s.ends_with(char::is_whitespace) {
        return Err("`landscape_file` must not have leading or trailing whitespace".to_owned());
    }
    if s.bytes().any(|b| b <= 0x1f || b == 0x7f) {
        return Err("`landscape_file` must not contain control characters".to_owned());
    }
    if s.contains('\\') || s.contains(':') || s.starts_with('/') {
        return Err(
            "`landscape_file` must be a relative `/` path without `\\`, `:`, or leading `/`"
                .to_owned(),
        );
    }
    for seg in s.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(
                "`landscape_file` must not contain empty, `.`, or `..` path segments".to_owned(),
            );
        }
        let stem = seg.split('.').next().unwrap_or(seg).trim();
        if is_windows_reserved_device(stem) {
            return Err(format!(
                "`landscape_file` segment `{seg}` uses a reserved Windows device name"
            ));
        }
    }
    Ok(())
}

fn check_number_range(
    v: &toml_edit::Item,
    min: f64,
    max: f64,
    key: &str,
    range_msg: &str,
) -> Option<String> {
    match toml_number(v) {
        Some(n) if n.is_finite() && (n as f32).is_finite() && (min..=max).contains(&n) => None,
        Some(n) if n.is_finite() => Some(format!("`{key}` is {n}, and must be {range_msg}")),
        _ => Some(format!("`{key}` must be a finite number, {range_msg}")),
    }
}

fn item_span_start(item: &toml_edit::Item) -> Option<usize> {
    if let Some(span) = item.span() {
        return Some(span.start);
    }
    if let Some(tbl) = item.as_table_like() {
        let mut best: Option<usize> = None;
        for (k, v) in tbl.iter() {
            let candidate = tbl
                .get_key_value(k)
                .and_then(|(key, _)| key.span())
                .map(|r| r.start)
                .or_else(|| item_span_start(v));
            if let Some(pos) = candidate {
                best = Some(best.map_or(pos, |cur| cur.min(pos)));
            }
        }
        return best;
    }
    None
}

fn line_of(text: &str, byte_offset: usize) -> usize {
    text.as_bytes()
        .get(..byte_offset.min(text.len()))
        .map_or(1, |slice| slice.iter().filter(|&&b| b == b'\n').count() + 1)
}

fn table_line(table: &dyn toml_edit::TableLike, key: &str, text: &str) -> Option<usize> {
    let (k, v) = table.get_key_value(key)?;
    k.span()
        .map(|r| r.start)
        .or_else(|| item_span_start(v))
        .map(|pos| line_of(text, pos))
}
