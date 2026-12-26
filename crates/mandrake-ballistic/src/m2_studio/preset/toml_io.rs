use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{Context, Result};
use mandrake_common::FourCC;
use mandrake_common::desktop::write_replacing;
use mandrake_view::water::{WaterColorMode, WaterSettings};

use super::{
    M2PresetFogMode, M2PresetState, PRESET_SCHEMA_VERSION, PresetValidationReport,
    validate_preset_toml_strict,
};

pub fn toml_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn key_repr(key: &str) -> String {
    let bare = !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if bare {
        key.to_owned()
    } else {
        toml_string(key)
    }
}

impl M2PresetState {
    pub fn to_preset_toml(&self) -> String {
        if let Some(base_src) = &self.preserved_base_doc
            && let Some(patched) = self.patch_preserved_toml(base_src)
        {
            return patched;
        }
        self.serialize_canonical_toml()
    }

    pub fn serialize_canonical_toml(&self) -> String {
        let mut out = String::from(
            "# Mandrake preset sidecar (exported by Mandrake Ballistic)\n\
             # Compatible with `mandrake --check-preset --strict`\n\n",
        );
        self.write_root_and_meta(&mut out);
        self.write_map_sections(&mut out);
        out
    }

    fn normalized_game(&self) -> &'static str {
        match self.game.trim().to_ascii_lowercase().as_str() {
            "tfl" => "tfl",
            _ => "myth2",
        }
    }

    fn collected_plugins(&self) -> Vec<String> {
        let mut plugins_list = Vec::new();
        let mut seen = BTreeSet::new();
        if !self.plugin.trim().is_empty() && seen.insert(self.plugin.trim().to_owned()) {
            plugins_list.push(self.plugin.trim().to_owned());
        }
        for p in &self.extra_plugins {
            let trimmed = p.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
                plugins_list.push(trimmed.to_owned());
            }
        }
        plugins_list
    }

    fn write_root_and_meta(&self, out: &mut String) {
        let game = self.normalized_game();
        out.push_str(&format!("schema_version = {PRESET_SCHEMA_VERSION}\n"));
        out.push_str(&format!("game = {}\n", toml_string(game)));

        let plugins_list = self.collected_plugins();
        if plugins_list.len() == 1 {
            out.push_str(&format!("plugin = {}\n", toml_string(&plugins_list[0])));
        } else if plugins_list.len() > 1 {
            let elems: Vec<String> = plugins_list.iter().map(|p| toml_string(p)).collect();
            out.push_str(&format!("plugins = [{}]\n", elems.join(", ")));
        }

        if !self.checksums.is_empty() {
            let elems: Vec<String> = self
                .checksums
                .iter()
                .map(|ck| format!("\"0x{ck:08x}\""))
                .collect();
            out.push_str(&format!("checksums = [{}]\n", elems.join(", ")));
        }

        out.push_str("\n[meta]\n");
        out.push_str(&format!("author = {}\n", toml_string(self.author.trim())));
        if !self.version.trim().is_empty() {
            out.push_str(&format!("version = {}\n", toml_string(self.version.trim())));
        }
        if !self.notes.trim().is_empty() {
            out.push_str(&format!("notes = {}\n", toml_string(self.notes.trim())));
        }
        if !self.homepage.trim().is_empty() {
            out.push_str(&format!(
                "homepage = {}\n",
                toml_string(self.homepage.trim())
            ));
        }
    }

    pub(crate) fn write_map_sections(&self, out: &mut String) {
        let lighting_key = key_repr(&self.normalized_mesh_key());
        let exact_key = key_repr(&self.exact_mesh_key());
        let map_sec = if self.normalized_game() == "tfl" {
            "tfl.map"
        } else {
            "map"
        };

        let has_lighting_landscape =
            self.lighting_landscape_tag.is_some() || self.lighting_landscape_file.is_some();
        let wants_lighting = self.lighting_enabled
            || self.sun_enabled
            || self.has_light_intensity_override
            || self.preserve_zero_darkness
            || has_lighting_landscape
            || self.neutral_landscape_shading.is_some();
        if wants_lighting {
            out.push_str(&format!("\n[lighting.{map_sec}.{lighting_key}]\n"));
            if let Some(tag) = self.lighting_landscape_tag.as_deref() {
                out.push_str(&format!("landscape_tag = {}\n", toml_string(tag)));
            } else if let Some(file) = self.lighting_landscape_file.as_deref() {
                out.push_str(&format!("landscape_file = {}\n", toml_string(file)));
            }
            if let Some(neutral) = self.neutral_landscape_shading {
                out.push_str(&format!("neutral_landscape_shading = {neutral}\n"));
            }
            if self.lighting_enabled {
                out.push_str(&format!(
                    "darkness = {}\n",
                    fmt4(self.darkness.clamp(0.0, 1.0))
                ));
                out.push_str(&format!(
                    "ambient_color = {}\n",
                    fmt_rgb(self.ambient_color)
                ));
                out.push_str(&format!(
                    "light_intensity = {}\n",
                    fmt4(self.light_intensity.clamp(0.0, 20.0))
                ));
            } else {
                if self.preserve_zero_darkness {
                    out.push_str(&format!("darkness = {}\n", fmt4(0.0)));
                }
                if self.has_light_intensity_override {
                    out.push_str(&format!(
                        "light_intensity = {}\n",
                        fmt4(self.light_intensity.clamp(0.0, 20.0))
                    ));
                }
            }
            if self.sun_enabled {
                out.push_str(&format!(
                    "sun_elevation = {}\n",
                    fmt3(self.sun_elevation.clamp(3.0, 89.0))
                ));
                out.push_str(&format!(
                    "sun_azimuth = {}\n",
                    fmt3(self.sun_azimuth.clamp(-360.0, 360.0))
                ));
                out.push_str(&format!("sun_color = {}\n", fmt_rgb(self.sun_color)));
                out.push_str(&format!(
                    "sun_intensity = {}\n",
                    fmt3(self.sun_intensity.clamp(0.0, 3.0))
                ));
                out.push_str(&format!(
                    "sun_shadow_strength = {}\n",
                    fmt3(self.sun_shadow_strength.clamp(0.0, 1.0))
                ));
                if let Some(softness) = self.sun_softness {
                    out.push_str(&format!(
                        "sun_softness = {}\n",
                        fmt3(softness.clamp(0.0, 3.0))
                    ));
                }
            }
        }

        if self.has_fog_override && self.fog_mode == M2PresetFogMode::HeightFog {
            out.push_str(&format!("\n[fog.{map_sec}.{exact_key}]\n"));
            out.push_str(&format!(
                "opacity = {}\n",
                fmt4(self.fog_opacity.clamp(0.0, 0.999))
            ));
            out.push_str(&format!("falloff = {}\n", fmt4(self.fog_falloff.max(0.01))));
            out.push_str(&format!("base = {}\n", fmt4(self.fog_base)));
            if self.fog_use_custom_color {
                out.push_str(&format!("color = {}\n", fmt_rgb(self.fog_color)));
            }
            out.push_str(&format!(
                "patchiness = {}\n",
                fmt4(self.fog_patchiness.clamp(0.0, 1.0))
            ));
            out.push_str(&format!(
                "patch_size = {}\n",
                fmt3(self.fog_patch_size.max(0.1))
            ));
            out.push_str(&format!("speed = {}\n", fmt3(self.fog_speed)));
            out.push_str(&format!(
                "coverage = {}\n",
                fmt4(self.fog_coverage.clamp(0.0, 1.0))
            ));
            out.push_str(&format!(
                "softness = {}\n",
                fmt4(self.fog_softness.clamp(0.01, 1.0))
            ));
        }

        let has_water_landscape =
            self.water_landscape_tag.is_some() || self.water_landscape_file.is_some();
        if self.water_enabled || has_water_landscape {
            out.push_str(&format!("\n[water.{map_sec}.{exact_key}]\n"));
            if let Some(tag) = self.water_landscape_tag.as_deref() {
                out.push_str(&format!("landscape_tag = {}\n", toml_string(tag)));
            } else if let Some(file) = self.water_landscape_file.as_deref() {
                out.push_str(&format!("landscape_file = {}\n", toml_string(file)));
            }
            if self.water_enabled {
                for (k, repr) in water_fields_for_new_table(&self.water) {
                    out.push_str(&format!("{k} = {repr}\n"));
                }
            }
        }
    }

    fn patch_preserved_toml(&self, base_src: &str) -> Option<String> {
        let doc = super::toml_patch::parse_doc(base_src)?;
        let game = self.normalized_game();

        let mut root_sets: Vec<(&str, String)> =
            vec![("schema_version", PRESET_SCHEMA_VERSION.to_string())];
        let mut root_removes: Vec<&str> = Vec::new();
        if doc.as_table().contains_key("game") || game != "myth2" {
            root_sets.push(("game", toml_string(game)));
        }

        let plugins_list = self.collected_plugins();
        if plugins_list.is_empty() {
            root_removes.push("plugin");
            root_removes.push("plugins");
        } else if plugins_list.len() == 1 {
            if doc.as_table().contains_key("plugins") && !doc.as_table().contains_key("plugin") {
                root_sets.push(("plugins", format!("[{}]", toml_string(&plugins_list[0]))));
            } else {
                root_removes.push("plugins");
                root_sets.push(("plugin", toml_string(&plugins_list[0])));
            }
        } else {
            root_removes.push("plugin");
            let elems: Vec<String> = plugins_list.iter().map(|p| toml_string(p)).collect();
            root_sets.push(("plugins", format!("[{}]", elems.join(", "))));
        }

        if self.checksums.is_empty() {
            root_removes.push("checksums");
        } else {
            let elems: Vec<String> = self
                .checksums
                .iter()
                .map(|ck| format!("\"0x{ck:08x}\""))
                .collect();
            root_sets.push(("checksums", format!("[{}]", elems.join(", "))));
        }

        let mut text = super::toml_patch::patch_table(base_src, &[], &root_sets, &root_removes)?;

        let mut meta_sets: Vec<(&str, String)> = vec![("author", toml_string(self.author.trim()))];
        let mut meta_removes: Vec<&str> = Vec::new();
        for (k, val) in [
            ("version", self.version.trim()),
            ("notes", self.notes.trim()),
            ("homepage", self.homepage.trim()),
        ] {
            if val.is_empty() {
                meta_removes.push(k);
            } else {
                meta_sets.push((k, toml_string(val)));
            }
        }
        text = super::toml_patch::patch_table(&text, &["meta"], &meta_sets, &meta_removes)?;

        self.patch_map_sections_into_text(&text)
    }

    pub(crate) fn patch_map_sections_into_text(&self, input: &str) -> Option<String> {
        let lighting_key = self.normalized_mesh_key();
        let exact_key = self.exact_mesh_key();
        let is_tfl = self.normalized_game() == "tfl";

        let mut text = if is_tfl {
            super::toml_patch::remove_table(input, &["tfl", "map", &lighting_key], true)?
        } else {
            super::toml_patch::remove_table(input, &["map", &lighting_key], true)?
        };

        let lighting_prefix: &[&str] = if is_tfl {
            &["lighting", "tfl", "map"]
        } else {
            &["lighting", "map"]
        };
        let mut lighting_path: Vec<&str> = lighting_prefix.to_vec();
        lighting_path.push(&lighting_key);

        let has_lighting_landscape =
            self.lighting_landscape_tag.is_some() || self.lighting_landscape_file.is_some();
        let wants_lighting = self.lighting_enabled
            || self.sun_enabled
            || self.has_light_intensity_override
            || self.preserve_zero_darkness
            || has_lighting_landscape
            || self.neutral_landscape_shading.is_some();
        if wants_lighting {
            text = super::toml_patch::rename_header_ci(&text, lighting_prefix, &lighting_key)?;
            let mut l_sets: Vec<(&str, String)> = Vec::new();
            let mut l_removes: Vec<&str> = Vec::new();
            if let Some(tag) = self.lighting_landscape_tag.as_deref() {
                l_sets.push(("landscape_tag", toml_string(tag)));
                l_removes.push("landscape_file");
            } else if let Some(file) = self.lighting_landscape_file.as_deref() {
                l_sets.push(("landscape_file", toml_string(file)));
                l_removes.push("landscape_tag");
            } else {
                l_removes.extend(["landscape_tag", "landscape_file"]);
            }
            if let Some(neutral) = self.neutral_landscape_shading {
                l_sets.push(("neutral_landscape_shading", neutral.to_string()));
            } else {
                l_removes.push("neutral_landscape_shading");
            }
            if self.lighting_enabled {
                l_sets.push(("darkness", fmt4(self.darkness.clamp(0.0, 1.0))));
                l_sets.push(("ambient_color", fmt_rgb(self.ambient_color)));
                l_sets.push((
                    "light_intensity",
                    fmt4(self.light_intensity.clamp(0.0, 20.0)),
                ));
            } else {
                if self.preserve_zero_darkness {
                    l_sets.push(("darkness", fmt4(0.0)));
                } else {
                    l_removes.push("darkness");
                }
                l_removes.push("ambient_color");
                if self.has_light_intensity_override {
                    l_sets.push((
                        "light_intensity",
                        fmt4(self.light_intensity.clamp(0.0, 20.0)),
                    ));
                } else {
                    l_removes.push("light_intensity");
                }
            }
            if self.sun_enabled {
                l_sets.push(("sun_elevation", fmt3(self.sun_elevation.clamp(3.0, 89.0))));
                l_sets.push(("sun_azimuth", fmt3(self.sun_azimuth.clamp(-360.0, 360.0))));
                l_sets.push(("sun_color", fmt_rgb(self.sun_color)));
                l_sets.push(("sun_intensity", fmt3(self.sun_intensity.clamp(0.0, 3.0))));
                l_sets.push((
                    "sun_shadow_strength",
                    fmt3(self.sun_shadow_strength.clamp(0.0, 1.0)),
                ));
                if let Some(softness) = self.sun_softness {
                    l_sets.push(("sun_softness", fmt3(softness.clamp(0.0, 3.0))));
                } else {
                    l_removes.push("sun_softness");
                }
            } else {
                l_removes.extend([
                    "sun_elevation",
                    "sun_azimuth",
                    "sun_color",
                    "sun_intensity",
                    "sun_shadow_strength",
                    "sun_softness",
                ]);
            }
            text = super::toml_patch::patch_table(&text, &lighting_path, &l_sets, &l_removes)?;
        } else {
            text = super::toml_patch::remove_table(&text, &lighting_path, true)?;
        }

        let fog_path: Vec<&str> = if is_tfl {
            vec!["fog", "tfl", "map", &exact_key]
        } else {
            vec!["fog", "map", &exact_key]
        };
        if self.has_fog_override && self.fog_mode == M2PresetFogMode::HeightFog {
            let mut f_sets: Vec<(&str, String)> = vec![
                ("opacity", fmt4(self.fog_opacity.clamp(0.0, 0.999))),
                ("falloff", fmt4(self.fog_falloff.max(0.01))),
                ("base", fmt4(self.fog_base)),
            ];
            let mut f_removes: Vec<&str> = Vec::new();
            if self.fog_use_custom_color {
                f_sets.push(("color", fmt_rgb(self.fog_color)));
            } else {
                f_removes.push("color");
            }
            f_sets.extend([
                ("patchiness", fmt4(self.fog_patchiness.clamp(0.0, 1.0))),
                ("patch_size", fmt3(self.fog_patch_size.max(0.1))),
                ("speed", fmt3(self.fog_speed)),
                ("coverage", fmt4(self.fog_coverage.clamp(0.0, 1.0))),
                ("softness", fmt4(self.fog_softness.clamp(0.01, 1.0))),
            ]);
            text = super::toml_patch::patch_table(&text, &fog_path, &f_sets, &f_removes)?;
        } else {
            text = super::toml_patch::remove_table(&text, &fog_path, false)?;
        }

        let water_path: Vec<&str> = if is_tfl {
            vec!["water", "tfl", "map", &exact_key]
        } else {
            vec!["water", "map", &exact_key]
        };
        let has_water_landscape =
            self.water_landscape_tag.is_some() || self.water_landscape_file.is_some();
        if self.water_enabled || has_water_landscape {
            let cur_doc = super::toml_patch::parse_doc(&text)?;
            let existing_keys = super::toml_patch::table_keys(&cur_doc, &water_path);
            let (mut w_sets, mut w_removes) = if self.water_enabled {
                water_patch_entries(&self.water, existing_keys.as_deref())
            } else {
                (Vec::new(), ALL_WATER_KEYS.to_vec())
            };
            if let Some(tag) = self.water_landscape_tag.as_deref() {
                w_sets.push(("landscape_tag", toml_string(tag)));
                w_removes.push("landscape_file");
            } else if let Some(file) = self.water_landscape_file.as_deref() {
                w_sets.push(("landscape_file", toml_string(file)));
                w_removes.push("landscape_tag");
            } else {
                w_removes.extend(["landscape_tag", "landscape_file"]);
            }
            text = super::toml_patch::patch_table(&text, &water_path, &w_sets, &w_removes)?;
        } else {
            text = super::toml_patch::remove_table(&text, &water_path, false)?;
        }

        Some(text)
    }

    pub fn save_to_path(&mut self, path: &Path) -> Result<PresetValidationReport> {
        let toml = self.to_preset_toml();
        let report = validate_preset_toml_strict(&toml, &path.display().to_string());
        write_replacing(path, toml.as_bytes())
            .with_context(|| format!("Failed writing preset {}", path.display()))?;
        self.loaded_path = Some(path.to_path_buf());
        self.dirty = false;
        Ok(report)
    }

    pub fn load_from_path(
        path: &Path,
        focus_mesh: Option<FourCC>,
    ) -> Result<(Self, PresetValidationReport)> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("Failed reading preset {}", path.display()))?;
        let source = path.display().to_string();
        let (mut state, report) = Self::from_preset_toml(&text, &source, focus_mesh)?;
        state.loaded_path = Some(path.to_path_buf());
        state.dirty = false;
        Ok((state, report))
    }

    pub fn from_preset_toml(
        text: &str,
        source: &str,
        focus_mesh: Option<FourCC>,
    ) -> Result<(Self, PresetValidationReport)> {
        let report = validate_preset_toml_strict(text, source);
        let doc = toml_edit::Document::parse(text.to_owned())
            .map_err(|e| anyhow::anyhow!("Preset TOML syntax error: {}", e.message()))?;
        let root = doc.as_table();

        let target_mesh =
            focus_mesh.unwrap_or_else(|| first_map_tag_in_doc(root).unwrap_or(FourCC(*b"00tm")));
        let exact_key = mandrake_common::mac_roman::decode(&target_mesh.0);
        let lighting_key = exact_key.to_ascii_lowercase();

        let mut state = Self::new_for_map(target_mesh, "");
        state.plugin.clear();
        state.has_fog_override = false;
        state.fog_mode = M2PresetFogMode::Engine;
        state.has_light_intensity_override = false;
        state.preserve_zero_darkness = false;

        if let Some(g) = root.get("game").and_then(|i| i.as_str()) {
            state.game = g.trim().to_ascii_lowercase();
        }
        if let Some(p) = root.get("plugin").and_then(|i| i.as_str()) {
            state.plugin = p.trim().to_owned();
        }
        if let Some(arr) = root.get("plugins").and_then(|i| i.as_array()) {
            let names: Vec<String> = arr
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_owned()))
                .filter(|s| !s.is_empty())
                .collect();
            if let Some((first, rest)) = names.split_first() {
                if state.plugin.is_empty() {
                    state.plugin = first.clone();
                    state.extra_plugins = rest.to_vec();
                } else {
                    state.extra_plugins = names;
                }
            }
        }
        if let Some(arr) = root.get("checksums").and_then(|i| i.as_array()) {
            for v in arr.iter() {
                if let Some(ck) = v.as_str().and_then(parse_hex_checksum) {
                    state.checksums.push(ck);
                }
            }
        }
        if state.plugin.is_empty() && state.checksums.is_empty() {
            state.plugin = "Custom Plugin".to_owned();
        }
        if let Some(meta) = root.get("meta").and_then(|i| i.as_table_like()) {
            if let Some(v) = meta.get("author").and_then(|i| i.as_str()) {
                state.author = v.to_owned();
            }
            if let Some(v) = meta.get("version").and_then(|i| i.as_str()) {
                state.version = v.to_owned();
            }
            if let Some(v) = meta.get("notes").and_then(|i| i.as_str()) {
                state.notes = v.to_owned();
            }
            if let Some(v) = meta.get("homepage").and_then(|i| i.as_str()) {
                state.homepage = v.to_owned();
            }
        }

        let mut any_ambient = false;
        let mut map_has_darkness = false;
        let mut map_has_ambient_color = false;
        let mut map_has_light_intensity = false;

        let apply_lighting_tbl = |state: &mut Self,
                                  tbl: &dyn toml_edit::TableLike,
                                  is_map: bool,
                                  any_amb: &mut bool,
                                  map_dark: &mut bool,
                                  map_amb_col: &mut bool,
                                  map_li: &mut bool| {
            if let Some(v) = tbl.get("darkness").and_then(finite_toml_number) {
                state.darkness = (v as f32).clamp(0.0, 1.0);
                *any_amb = true;
                if is_map {
                    *map_dark = true;
                }
            }
            if let Some(c) = tbl.get("ambient_color").and_then(toml_rgb) {
                state.ambient_color = c;
                *any_amb = true;
                if is_map {
                    *map_amb_col = true;
                }
            }
            if let Some(v) = tbl.get("light_intensity").and_then(finite_toml_number) {
                state.light_intensity = (v as f32).clamp(0.0, 20.0);
                if is_map {
                    *map_li = true;
                }
            }
            if let Some(v) = tbl.get("sun_elevation").and_then(finite_toml_number) {
                state.sun_elevation = (v as f32).clamp(3.0, 89.0);
            }
            if let Some(v) = tbl.get("sun_azimuth").and_then(finite_toml_number) {
                state.sun_azimuth = (v as f32).clamp(-360.0, 360.0);
            }
            if let Some(c) = tbl.get("sun_color").and_then(toml_rgb) {
                state.sun_color = c;
            }
            if let Some(v) = tbl.get("sun_intensity").and_then(finite_toml_number) {
                state.sun_intensity = (v as f32).clamp(0.0, 3.0);
                if state.sun_intensity > 0.0 {
                    state.sun_enabled = true;
                }
            }
            if let Some(v) = tbl.get("sun_shadow_strength").and_then(finite_toml_number) {
                state.sun_shadow_strength = (v as f32).clamp(0.0, 1.0);
                if state.sun_shadow_strength > 0.0 {
                    state.sun_enabled = true;
                }
            }
            if let Some(v) = tbl.get("sun_softness").and_then(finite_toml_number) {
                let clamped = (v as f32).clamp(0.0, 3.0);
                if is_map {
                    state.sun_softness = Some(clamped);
                } else {
                    state.default_sun_softness = Some(clamped);
                }
            }
            if let Some(b) = tbl
                .get("neutral_landscape_shading")
                .and_then(|i| i.as_bool())
            {
                if is_map {
                    state.neutral_landscape_shading = Some(b);
                } else {
                    state.default_neutral_landscape_shading = Some(b);
                }
            }
            if is_map {
                if let Some(s) = tbl.get("landscape_tag").and_then(|i| i.as_str()) {
                    state.lighting_landscape_tag = Some(s.to_owned());
                    state.lighting_landscape_file = None;
                }
                if let Some(s) = tbl.get("landscape_file").and_then(|i| i.as_str()) {
                    state.lighting_landscape_file = Some(s.to_owned());
                    state.lighting_landscape_tag = None;
                }
            }
        };

        let is_tfl = state.normalized_game() == "tfl";
        let shorthand_maps = if is_tfl {
            root.get("tfl")
                .and_then(|i| i.as_table_like())
                .and_then(|t| t.get("map"))
        } else {
            root.get("map")
        };
        if let Some(tbl) = lookup_map_case_insensitive(shorthand_maps, &lighting_key) {
            apply_lighting_tbl(
                &mut state,
                tbl,
                true,
                &mut any_ambient,
                &mut map_has_darkness,
                &mut map_has_ambient_color,
                &mut map_has_light_intensity,
            );
        }
        if let Some(lighting) = root.get("lighting").and_then(|i| i.as_table_like()) {
            apply_lighting_tbl(
                &mut state,
                lighting,
                false,
                &mut any_ambient,
                &mut map_has_darkness,
                &mut map_has_ambient_color,
                &mut map_has_light_intensity,
            );
            if let Some(def) = lighting.get("default").and_then(|i| i.as_table_like()) {
                apply_lighting_tbl(
                    &mut state,
                    def,
                    false,
                    &mut any_ambient,
                    &mut map_has_darkness,
                    &mut map_has_ambient_color,
                    &mut map_has_light_intensity,
                );
            }
            let lighting_maps = if is_tfl {
                lighting
                    .get("tfl")
                    .and_then(|i| i.as_table_like())
                    .and_then(|t| t.get("map"))
            } else {
                lighting.get("map")
            };
            if let Some(tbl) = lookup_map_case_insensitive(lighting_maps, &lighting_key) {
                apply_lighting_tbl(
                    &mut state,
                    tbl,
                    true,
                    &mut any_ambient,
                    &mut map_has_darkness,
                    &mut map_has_ambient_color,
                    &mut map_has_light_intensity,
                );
            }
        }
        state.has_light_intensity_override = map_has_light_intensity;
        if any_ambient {
            if state.darkness == 0.0 && !map_has_ambient_color {
                state.lighting_enabled = false;
                state.preserve_zero_darkness = map_has_darkness;
            } else {
                state.lighting_enabled = true;
            }
        }

        let mut apply_fog_tbl = |tbl: &dyn toml_edit::TableLike| {
            let mut had_any = false;
            if let Some(v) = tbl.get("opacity").and_then(finite_toml_number) {
                state.fog_opacity = (v as f32).clamp(0.0, 0.999);
                had_any = true;
            }
            if let Some(v) = tbl.get("falloff").and_then(finite_toml_number) {
                state.fog_falloff = (v as f32).max(0.01);
                had_any = true;
            }
            if let Some(v) = tbl.get("base").and_then(finite_toml_number) {
                state.fog_base = v as f32;
                had_any = true;
            }
            if let Some(c) = tbl.get("color").and_then(toml_rgb) {
                state.fog_use_custom_color = true;
                state.fog_color = c;
                had_any = true;
            }
            if let Some(v) = tbl.get("patchiness").and_then(finite_toml_number) {
                state.fog_patchiness = (v as f32).clamp(0.0, 1.0);
                had_any = true;
            }
            if let Some(v) = tbl.get("patch_size").and_then(finite_toml_number) {
                state.fog_patch_size = (v as f32).max(0.1);
                had_any = true;
            }
            if let Some(v) = tbl.get("speed").and_then(finite_toml_number) {
                state.fog_speed = v as f32;
                had_any = true;
            }
            if let Some(v) = tbl.get("coverage").and_then(finite_toml_number) {
                state.fog_coverage = (v as f32).clamp(0.0, 1.0);
                had_any = true;
            }
            if let Some(v) = tbl.get("softness").and_then(finite_toml_number) {
                state.fog_softness = (v as f32).clamp(0.01, 1.0);
                had_any = true;
            }
            if had_any {
                state.fog_mode = M2PresetFogMode::HeightFog;
            }
        };
        if let Some(fog) = root.get("fog").and_then(|i| i.as_table_like()) {
            apply_fog_tbl(fog);
            if let Some(def) = fog.get("default").and_then(|i| i.as_table_like()) {
                apply_fog_tbl(def);
            }
            let fog_maps = if is_tfl {
                fog.get("tfl")
                    .and_then(|i| i.as_table_like())
                    .and_then(|t| t.get("map"))
            } else {
                fog.get("map")
            };
            if let Some(tbl) = lookup_map_exact(fog_maps, &exact_key) {
                apply_fog_tbl(tbl);
                state.fog_mode = M2PresetFogMode::HeightFog;
                state.has_fog_override = true;
            }
        }

        if let Some(water) = root.get("water").and_then(|i| i.as_table_like()) {
            apply_water_table_into(&mut state.water, water);
            let water_maps = if is_tfl {
                water
                    .get("tfl")
                    .and_then(|i| i.as_table_like())
                    .and_then(|t| t.get("map"))
            } else {
                water.get("map")
            };
            if let Some(map_tbl) = lookup_map_exact(water_maps, &exact_key) {
                apply_water_table_into(&mut state.water, map_tbl);
                if let Some(s) = map_tbl.get("landscape_tag").and_then(|i| i.as_str()) {
                    state.water_landscape_tag = Some(s.to_owned());
                    state.water_landscape_file = None;
                }
                if let Some(s) = map_tbl.get("landscape_file").and_then(|i| i.as_str()) {
                    state.water_landscape_file = Some(s.to_owned());
                    state.water_landscape_tag = None;
                }
                state.water_enabled = true;
            }
        }

        state.preserved_base_doc = Some(text.to_owned());
        Ok((state, report))
    }
}

const ALL_WATER_KEYS: &[&str] = &[
    "physical",
    "color_mode",
    "water_color",
    "color_scale",
    "color_radius",
    "pure_absorption",
    "dissolved_absorption",
    "turbidity",
    "turbidity_absorption",
    "backscatter_ratio",
    "scatter_tint",
    "subsurface_scattering",
    "caustics",
    "caustics_strength",
    "absorption",
    "shallow_tint",
    "deep_max",
    "surface_opacity",
    "shore_fade",
    "surface_fade",
    "reflection_min",
    "fresnel_power",
    "wave_depth",
    "normal_strength",
    "swell",
    "specular",
    "shininess",
    "sheen_tint",
    "light_direction",
    "light_fallback",
    "light_fit_min_r2",
    "meters_per_cell",
    "refraction",
    "refraction_strength",
    "ripples",
    "ripple_strength",
    "ripple_damping",
    "wind_ripples",
    "ripple_wind_scale",
    "ripple_calm",
    "ripple_min_wavelength",
    "ripple_max_wavelength",
    "choppiness",
    "swell_height",
    "swell_wavelength",
    "swell_steepness",
    "shore_waves",
    "gusts",
    "gust_scale",
    "gust_strength",
    "gust_speed",
    "shelter",
    "flow",
    "flow_speed",
    "river_bed",
    "bed_blur",
    "reflection_strength",
    "reflection_distortion",
    "reflection_blur",
    "ssr",
    "ssr_strength",
    "glint_sparkle",
    "glint_facet",
    "glint_lifetime",
    "glint_size",
    "shore_swash",
    "min_depth",
    "foam",
    "foam_strength",
    "wet_sand",
    "wet_height",
    "wet_darken",
    "wet_specular",
    "wet_distance",
];

fn water_field_repr(w: &WaterSettings, key: &str) -> Option<String> {
    match key {
        "physical" => Some(w.physical.to_string()),
        "color_mode" => Some(match w.color_mode {
            WaterColorMode::Map => "\"map\"".to_owned(),
            WaterColorMode::Color => "\"color\"".to_owned(),
        }),
        "water_color" => Some(fmt_rgb(w.water_color)),
        "color_scale" => Some(fmt3(w.color_scale)),
        "color_radius" => Some(fmt3(w.color_radius)),
        "pure_absorption" => Some(fmt_nonneg_float3(w.pure_absorption)),
        "dissolved_absorption" => Some(fmt_nonneg_float3(w.dissolved_absorption)),
        "turbidity" => Some(fmt3(w.turbidity.max(0.0))),
        "turbidity_absorption" => Some(fmt3(w.turbidity_absorption.max(0.0))),
        "backscatter_ratio" => Some(fmt4(w.backscatter_ratio.clamp(0.0, 0.25))),
        "scatter_tint" => Some(w.scatter_tint.to_string()),
        "subsurface_scattering" => Some(fmt3(w.subsurface_scattering.max(0.0))),
        "caustics" => Some(w.caustics.to_string()),
        "caustics_strength" => Some(fmt3(w.caustics_strength.max(0.0))),
        "absorption" => Some(fmt_nonneg_float3(w.absorption)),
        "shallow_tint" => Some(fmt3(w.shallow_tint.clamp(0.0, 1.0))),
        "deep_max" => Some(fmt3(w.deep_max.clamp(0.0, 1.0))),
        "surface_opacity" => Some(fmt3(w.surface_opacity.clamp(0.0, 1.0))),
        "shore_fade" => Some(fmt3(w.shore_fade)),
        "surface_fade" => Some(fmt3(w.surface_fade)),
        "reflection_min" => Some(fmt3(w.reflection_min.clamp(0.0, 1.0))),
        "fresnel_power" => Some(fmt3(w.fresnel_power.max(0.1))),
        "wave_depth" => Some(fmt3(w.wave_depth)),
        "normal_strength" => Some(fmt3(w.normal_strength)),
        "swell" => Some(fmt3(w.swell)),
        "specular" => Some(fmt3(w.specular.max(0.0))),
        "shininess" => Some(fmt3(w.shininess.max(1.0))),
        "sheen_tint" => Some(fmt3(w.sheen_tint)),
        "light_direction" => w.light_direction.map(fmt_float3),
        "light_fallback" => Some(match w.light_fallback {
            Some((elev, azim)) => format!("[{}, {}]", fmt3(elev), fmt3(azim)),
            None => "\"off\"".to_owned(),
        }),
        "light_fit_min_r2" => Some(fmt4(w.light_fit_min_r2)),
        "meters_per_cell" => Some(fmt3(w.meters_per_cell)),
        "refraction" => Some(w.refraction.to_string()),
        "refraction_strength" => Some(fmt3(w.refraction_strength.max(0.0))),
        "ripples" => Some(w.ripples.to_string()),
        "ripple_strength" => Some(fmt3(w.ripple_strength.max(0.0))),
        "ripple_damping" => Some(fmt4(w.ripple_damping)),
        "wind_ripples" => Some(w.wind_ripples.to_string()),
        "ripple_wind_scale" => Some(fmt3(w.ripple_wind_scale)),
        "ripple_calm" => Some(fmt3(w.ripple_calm)),
        "ripple_min_wavelength" => Some(fmt4(w.ripple_min_wavelength)),
        "ripple_max_wavelength" => Some(fmt4(w.ripple_max_wavelength)),
        "choppiness" => Some(fmt3(w.choppiness.max(0.0))),
        "swell_height" => Some(fmt3(w.swell_height.max(0.0))),
        "swell_wavelength" => Some(fmt3(w.swell_wavelength.max(2.0))),
        "swell_steepness" => Some(fmt3(w.swell_steepness.clamp(0.0, 1.0))),
        "shore_waves" => Some(fmt3(w.shore_waves.clamp(0.0, 1.0))),
        "gusts" => Some(w.gusts.to_string()),
        "gust_scale" => Some(fmt3(w.gust_scale)),
        "gust_strength" => Some(fmt3(w.gust_strength.clamp(0.0, 1.5))),
        "gust_speed" => Some(fmt3(w.gust_speed)),
        "shelter" => Some(w.shelter.to_string()),
        "flow" => Some(w.flow.to_string()),
        "flow_speed" => Some(fmt3(w.flow_speed.max(0.0))),
        "river_bed" => Some(w.river_bed.to_string()),
        "bed_blur" => Some(fmt3(w.bed_blur)),
        "reflection_strength" => Some(fmt3(w.reflection_strength.max(0.0))),
        "reflection_distortion" => Some(fmt3(w.reflection_distortion)),
        "reflection_blur" => Some(fmt3(w.reflection_blur)),
        "ssr" => Some(w.ssr.to_string()),
        "ssr_strength" => Some(fmt3(w.ssr_strength.max(0.0))),
        "glint_sparkle" => Some(fmt3(w.glint_sparkle.max(0.0))),
        "glint_facet" => Some(fmt4(w.glint_facet)),
        "glint_lifetime" => Some(fmt3(w.glint_lifetime)),
        "glint_size" => Some(fmt3(w.glint_size)),
        "shore_swash" => Some(fmt3(w.shore_swash.max(0.0))),
        "min_depth" => Some(fmt4(w.min_depth)),
        "foam" => Some(w.foam.to_string()),
        "foam_strength" => Some(fmt3(w.foam_strength.max(0.0))),
        "wet_sand" => Some(w.wet_sand.to_string()),
        "wet_height" => Some(fmt3(w.wet_height)),
        "wet_darken" => Some(fmt3(w.wet_darken.clamp(0.0, 1.0))),
        "wet_specular" => Some(fmt3(w.wet_specular)),
        "wet_distance" => Some(fmt3(w.wet_distance)),
        _ => None,
    }
}

fn water_field_differs_from_default(w: &WaterSettings, d: &WaterSettings, key: &str) -> bool {
    let fdiff = |a: f32, b: f32| (a - b).abs() > 1e-4;
    let f3diff =
        |a: [f32; 3], b: [f32; 3]| fdiff(a[0], b[0]) || fdiff(a[1], b[1]) || fdiff(a[2], b[2]);
    match key {
        "physical" => w.physical != d.physical,
        "color_mode" => w.color_mode != d.color_mode,
        "water_color" => f3diff(w.water_color, d.water_color),
        "color_scale" => fdiff(w.color_scale, d.color_scale),
        "color_radius" => fdiff(w.color_radius, d.color_radius),
        "pure_absorption" => f3diff(w.pure_absorption, d.pure_absorption),
        "dissolved_absorption" => f3diff(w.dissolved_absorption, d.dissolved_absorption),
        "turbidity" => fdiff(w.turbidity, d.turbidity),
        "turbidity_absorption" => fdiff(w.turbidity_absorption, d.turbidity_absorption),
        "backscatter_ratio" => fdiff(w.backscatter_ratio, d.backscatter_ratio),
        "scatter_tint" => w.scatter_tint != d.scatter_tint,
        "subsurface_scattering" => fdiff(w.subsurface_scattering, d.subsurface_scattering),
        "caustics" => w.caustics != d.caustics,
        "caustics_strength" => fdiff(w.caustics_strength, d.caustics_strength),
        "absorption" => f3diff(w.absorption, d.absorption),
        "shallow_tint" => fdiff(w.shallow_tint, d.shallow_tint),
        "deep_max" => fdiff(w.deep_max, d.deep_max),
        "surface_opacity" => fdiff(w.surface_opacity, d.surface_opacity),
        "shore_fade" => fdiff(w.shore_fade, d.shore_fade),
        "surface_fade" => fdiff(w.surface_fade, d.surface_fade),
        "reflection_min" => fdiff(w.reflection_min, d.reflection_min),
        "fresnel_power" => fdiff(w.fresnel_power, d.fresnel_power),
        "wave_depth" => fdiff(w.wave_depth, d.wave_depth),
        "normal_strength" => fdiff(w.normal_strength, d.normal_strength),
        "swell" => fdiff(w.swell, d.swell),
        "specular" => fdiff(w.specular, d.specular),
        "shininess" => fdiff(w.shininess, d.shininess),
        "sheen_tint" => fdiff(w.sheen_tint, d.sheen_tint),
        "light_direction" => match (w.light_direction, d.light_direction) {
            (Some(a), Some(b)) => f3diff(a, b),
            (None, None) => false,
            _ => true,
        },
        "light_fallback" => match (w.light_fallback, d.light_fallback) {
            (Some((e1, a1)), Some((e2, a2))) => fdiff(e1, e2) || fdiff(a1, a2),
            (None, None) => false,
            _ => true,
        },
        "light_fit_min_r2" => fdiff(w.light_fit_min_r2, d.light_fit_min_r2),
        "meters_per_cell" => fdiff(w.meters_per_cell, d.meters_per_cell),
        "refraction" => w.refraction != d.refraction,
        "refraction_strength" => fdiff(w.refraction_strength, d.refraction_strength),
        "ripples" => w.ripples != d.ripples,
        "ripple_strength" => fdiff(w.ripple_strength, d.ripple_strength),
        "ripple_damping" => fdiff(w.ripple_damping, d.ripple_damping),
        "wind_ripples" => w.wind_ripples != d.wind_ripples,
        "ripple_wind_scale" => fdiff(w.ripple_wind_scale, d.ripple_wind_scale),
        "ripple_calm" => fdiff(w.ripple_calm, d.ripple_calm),
        "ripple_min_wavelength" => fdiff(w.ripple_min_wavelength, d.ripple_min_wavelength),
        "ripple_max_wavelength" => fdiff(w.ripple_max_wavelength, d.ripple_max_wavelength),
        "choppiness" => fdiff(w.choppiness, d.choppiness),
        "swell_height" => fdiff(w.swell_height, d.swell_height),
        "swell_wavelength" => fdiff(w.swell_wavelength, d.swell_wavelength),
        "swell_steepness" => fdiff(w.swell_steepness, d.swell_steepness),
        "shore_waves" => fdiff(w.shore_waves, d.shore_waves),
        "gusts" => w.gusts != d.gusts,
        "gust_scale" => fdiff(w.gust_scale, d.gust_scale),
        "gust_strength" => fdiff(w.gust_strength, d.gust_strength),
        "gust_speed" => fdiff(w.gust_speed, d.gust_speed),
        "shelter" => w.shelter != d.shelter,
        "flow" => w.flow != d.flow,
        "flow_speed" => fdiff(w.flow_speed, d.flow_speed),
        "river_bed" => w.river_bed != d.river_bed,
        "bed_blur" => fdiff(w.bed_blur, d.bed_blur),
        "reflection_strength" => fdiff(w.reflection_strength, d.reflection_strength),
        "reflection_distortion" => fdiff(w.reflection_distortion, d.reflection_distortion),
        "reflection_blur" => fdiff(w.reflection_blur, d.reflection_blur),
        "ssr" => w.ssr != d.ssr,
        "ssr_strength" => fdiff(w.ssr_strength, d.ssr_strength),
        "glint_sparkle" => fdiff(w.glint_sparkle, d.glint_sparkle),
        "glint_facet" => fdiff(w.glint_facet, d.glint_facet),
        "glint_lifetime" => fdiff(w.glint_lifetime, d.glint_lifetime),
        "glint_size" => fdiff(w.glint_size, d.glint_size),
        "shore_swash" => fdiff(w.shore_swash, d.shore_swash),
        "min_depth" => fdiff(w.min_depth, d.min_depth),
        "foam" => w.foam != d.foam,
        "foam_strength" => fdiff(w.foam_strength, d.foam_strength),
        "wet_sand" => w.wet_sand != d.wet_sand,
        "wet_height" => fdiff(w.wet_height, d.wet_height),
        "wet_darken" => fdiff(w.wet_darken, d.wet_darken),
        "wet_specular" => fdiff(w.wet_specular, d.wet_specular),
        "wet_distance" => fdiff(w.wet_distance, d.wet_distance),
        _ => false,
    }
}

fn is_core_water_field(w: &WaterSettings, key: &str) -> bool {
    match key {
        "physical"
        | "color_mode"
        | "refraction"
        | "refraction_strength"
        | "ripples"
        | "ripple_strength"
        | "wind_ripples"
        | "gusts"
        | "reflection_strength"
        | "specular"
        | "shininess"
        | "glint_sparkle"
        | "shore_swash"
        | "foam"
        | "flow"
        | "wet_sand" => true,
        "foam_strength" => w.foam,
        "flow_speed" => w.flow,
        "water_color" => w.color_mode == WaterColorMode::Color,
        "turbidity"
        | "backscatter_ratio"
        | "scatter_tint"
        | "subsurface_scattering"
        | "caustics"
        | "ssr" => w.physical,
        "caustics_strength" => w.physical && w.caustics,
        "ssr_strength" => w.physical && w.ssr,
        "choppiness" | "swell_height" | "swell_wavelength" | "swell_steepness" | "shore_waves" => {
            w.wind_ripples
        }
        "absorption" | "shallow_tint" | "deep_max" | "surface_opacity" | "reflection_min"
        | "fresnel_power" => !w.physical,
        "gust_strength" => w.gusts,
        "wet_darken" => w.wet_sand,
        _ => false,
    }
}

fn water_fields_for_new_table(w: &WaterSettings) -> Vec<(&'static str, String)> {
    let d = WaterSettings::default();
    let mut out = Vec::new();
    for &key in ALL_WATER_KEYS {
        if (is_core_water_field(w, key) || water_field_differs_from_default(w, &d, key))
            && let Some(repr) = water_field_repr(w, key)
        {
            out.push((key, repr));
        }
    }
    out
}

fn water_patch_entries(
    w: &WaterSettings,
    existing_keys: Option<&[String]>,
) -> (Vec<(&'static str, String)>, Vec<&'static str>) {
    let Some(existing) = existing_keys else {
        return (water_fields_for_new_table(w), Vec::new());
    };
    let d = WaterSettings::default();
    let mut sets = Vec::new();
    let mut removes = Vec::new();
    for &key in ALL_WATER_KEYS {
        let was_present = existing.iter().any(|k| k == key);
        if was_present {
            if let Some(repr) = water_field_repr(w, key) {
                sets.push((key, repr));
            } else {
                removes.push(key);
            }
        } else if water_field_differs_from_default(w, &d, key)
            && let Some(repr) = water_field_repr(w, key)
        {
            sets.push((key, repr));
        }
    }
    (sets, removes)
}

fn fmt3(v: f32) -> String {
    let safe = if v.is_finite() { f64::from(v) } else { 0.0 };
    let r = (safe * 1000.0).round() / 1000.0;
    format!("{r:.3}")
}

fn fmt4(v: f32) -> String {
    let safe = if v.is_finite() { f64::from(v) } else { 0.0 };
    let r = (safe * 10000.0).round() / 10000.0;
    format!("{r:.4}")
}

fn fmt_float3(vals: [f32; 3]) -> String {
    format!("[{}, {}, {}]", fmt4(vals[0]), fmt4(vals[1]), fmt4(vals[2]))
}

fn fmt_nonneg_float3(vals: [f32; 3]) -> String {
    fmt_float3(vals.map(|c| if c.is_finite() { c.max(0.0) } else { 0.0 }))
}

fn fmt_rgb(rgb: [f32; 3]) -> String {
    fmt_float3(rgb.map(|c| {
        if c.is_finite() {
            c.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }))
}

fn apply_water_table_into(w: &mut WaterSettings, tbl: &dyn toml_edit::TableLike) {
    if let Some(s) = tbl.get("color_mode").and_then(|i| i.as_str()) {
        match s {
            "color" => w.color_mode = WaterColorMode::Color,
            "map" => w.color_mode = WaterColorMode::Map,
            _ => {}
        }
    }
    if let Some(item) = tbl.get("light_fallback") {
        if item.as_str() == Some("off") {
            w.light_fallback = None;
        } else if let Some(arr) = item.as_array()
            && arr.len() == 2
        {
            let vals: Vec<f32> = arr
                .iter()
                .filter_map(|v| {
                    v.as_float()
                        .map(|f| f as f32)
                        .or_else(|| v.as_integer().map(|i| i as f32))
                        .filter(|f| f.is_finite())
                })
                .collect();
            if let [e, az] = vals[..] {
                w.light_fallback = Some((e, az));
            }
        }
    }
    if let Some(b) = tbl.get("physical").and_then(|i| i.as_bool()) {
        w.physical = b;
    }
    if let Some(b) = tbl.get("scatter_tint").and_then(|i| i.as_bool()) {
        w.scatter_tint = b;
    }
    if let Some(b) = tbl.get("refraction").and_then(|i| i.as_bool()) {
        w.refraction = b;
    }
    if let Some(b) = tbl.get("ripples").and_then(|i| i.as_bool()) {
        w.ripples = b;
    }
    if let Some(b) = tbl.get("wet_sand").and_then(|i| i.as_bool()) {
        w.wet_sand = b;
    }
    if let Some(b) = tbl.get("wind_ripples").and_then(|i| i.as_bool()) {
        w.wind_ripples = b;
    }
    if let Some(b) = tbl.get("gusts").and_then(|i| i.as_bool()) {
        w.gusts = b;
    }
    if let Some(b) = tbl.get("shelter").and_then(|i| i.as_bool()) {
        w.shelter = b;
    }
    if let Some(b) = tbl.get("river_bed").and_then(|i| i.as_bool()) {
        w.river_bed = b;
    }
    if let Some(b) = tbl.get("caustics").and_then(|i| i.as_bool()) {
        w.caustics = b;
    }
    if let Some(b) = tbl.get("ssr").and_then(|i| i.as_bool()) {
        w.ssr = b;
    }
    if let Some(b) = tbl.get("foam").and_then(|i| i.as_bool()) {
        w.foam = b;
    }
    if let Some(b) = tbl.get("flow").and_then(|i| i.as_bool()) {
        w.flow = b;
    }
    if let Some(c) = tbl.get("water_color").and_then(toml_rgb) {
        w.water_color = c;
    }
    if let Some(c) = tbl.get("pure_absorption").and_then(toml_triple) {
        w.pure_absorption = c;
    }
    if let Some(c) = tbl.get("dissolved_absorption").and_then(toml_triple) {
        w.dissolved_absorption = c;
    }
    if let Some(c) = tbl.get("absorption").and_then(toml_triple) {
        w.absorption = c;
    }
    if let Some(c) = tbl.get("light_direction").and_then(toml_triple) {
        w.light_direction = Some(c);
        w.sun_aligned_light = false;
    }
    macro_rules! f32_field {
        ($key:literal, $slot:ident) => {
            if let Some(v) = tbl.get($key).and_then(finite_toml_number) {
                w.$slot = v as f32;
            }
        };
    }
    f32_field!("color_scale", color_scale);
    f32_field!("color_radius", color_radius);
    f32_field!("surface_opacity", surface_opacity);
    f32_field!("shore_fade", shore_fade);
    f32_field!("surface_fade", surface_fade);
    f32_field!("shallow_tint", shallow_tint);
    f32_field!("deep_max", deep_max);
    f32_field!("wave_depth", wave_depth);
    f32_field!("normal_strength", normal_strength);
    f32_field!("swell", swell);
    f32_field!("reflection_min", reflection_min);
    f32_field!("fresnel_power", fresnel_power);
    f32_field!("specular", specular);
    f32_field!("shininess", shininess);
    f32_field!("sheen_tint", sheen_tint);
    f32_field!("light_fit_min_r2", light_fit_min_r2);
    f32_field!("meters_per_cell", meters_per_cell);
    f32_field!("turbidity", turbidity);
    f32_field!("turbidity_absorption", turbidity_absorption);
    f32_field!("backscatter_ratio", backscatter_ratio);
    f32_field!("subsurface_scattering", subsurface_scattering);
    f32_field!("caustics_strength", caustics_strength);
    f32_field!("refraction_strength", refraction_strength);
    f32_field!("ripple_strength", ripple_strength);
    f32_field!("ripple_damping", ripple_damping);
    f32_field!("wet_height", wet_height);
    f32_field!("ripple_wind_scale", ripple_wind_scale);
    f32_field!("ripple_calm", ripple_calm);
    f32_field!("ripple_min_wavelength", ripple_min_wavelength);
    f32_field!("ripple_max_wavelength", ripple_max_wavelength);
    f32_field!("choppiness", choppiness);
    if let Some(v) = tbl.get("swell_height").and_then(finite_toml_number)
        && v >= 0.0
    {
        w.swell_height = v as f32;
    }
    if let Some(v) = tbl.get("swell_wavelength").and_then(finite_toml_number)
        && v >= 2.0
    {
        w.swell_wavelength = v as f32;
    }
    if let Some(v) = tbl.get("swell_steepness").and_then(finite_toml_number)
        && (0.0..=1.0).contains(&v)
    {
        w.swell_steepness = v as f32;
    }
    if let Some(v) = tbl.get("shore_waves").and_then(finite_toml_number)
        && (0.0..=1.0).contains(&v)
    {
        w.shore_waves = v as f32;
    }
    f32_field!("gust_scale", gust_scale);
    f32_field!("gust_strength", gust_strength);
    f32_field!("gust_speed", gust_speed);
    f32_field!("glint_sparkle", glint_sparkle);
    f32_field!("reflection_strength", reflection_strength);
    f32_field!("reflection_distortion", reflection_distortion);
    f32_field!("reflection_blur", reflection_blur);
    f32_field!("ssr_strength", ssr_strength);
    f32_field!("glint_facet", glint_facet);
    f32_field!("glint_lifetime", glint_lifetime);
    f32_field!("glint_size", glint_size);
    f32_field!("bed_blur", bed_blur);
    f32_field!("shore_swash", shore_swash);
    f32_field!("min_depth", min_depth);
    f32_field!("foam_strength", foam_strength);
    f32_field!("flow_speed", flow_speed);
    f32_field!("wet_darken", wet_darken);
    f32_field!("wet_specular", wet_specular);
    f32_field!("wet_distance", wet_distance);
}

fn lookup_map_exact<'a>(
    map_item: Option<&'a toml_edit::Item>,
    exact_key: &str,
) -> Option<&'a dyn toml_edit::TableLike> {
    let maps = map_item?.as_table_like()?;
    maps.get(exact_key)?.as_table_like()
}

fn lookup_map_case_insensitive<'a>(
    map_item: Option<&'a toml_edit::Item>,
    map_key: &str,
) -> Option<&'a dyn toml_edit::TableLike> {
    let maps = map_item?.as_table_like()?;
    maps.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(map_key))
        .and_then(|(_, v)| v.as_table_like())
}

fn first_map_tag_in_doc(root: &dyn toml_edit::TableLike) -> Option<FourCC> {
    let parse_tag = |tag: &str| {
        (tag.len() == 4 && tag.is_ascii()).then(|| {
            let mut b = [0u8; 4];
            b.copy_from_slice(tag.as_bytes());
            FourCC(b)
        })
    };
    for section in ["fog", "water", "lighting"] {
        if let Some(sec) = root.get(section).and_then(|i| i.as_table_like()) {
            if let Some(maps) = sec.get("map").and_then(|i| i.as_table_like())
                && let Some((tag, _)) = maps.iter().next()
                && let Some(id) = parse_tag(tag)
            {
                return Some(id);
            }
            if let Some(tfl) = sec.get("tfl").and_then(|i| i.as_table_like())
                && let Some(maps) = tfl.get("map").and_then(|i| i.as_table_like())
                && let Some((tag, _)) = maps.iter().next()
                && let Some(id) = parse_tag(tag)
            {
                return Some(id);
            }
        }
    }
    if let Some(maps) = root.get("map").and_then(|i| i.as_table_like())
        && let Some((tag, _)) = maps.iter().next()
        && let Some(id) = parse_tag(tag)
    {
        return Some(id);
    }
    if let Some(tfl) = root.get("tfl").and_then(|i| i.as_table_like())
        && let Some(maps) = tfl.get("map").and_then(|i| i.as_table_like())
        && let Some((tag, _)) = maps.iter().next()
        && let Some(id) = parse_tag(tag)
    {
        return Some(id);
    }
    None
}

fn parse_hex_checksum(raw: &str) -> Option<u32> {
    let s = raw.trim();
    let hex = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))?;
    if hex.len() != 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

pub(super) fn toml_number(item: &toml_edit::Item) -> Option<f64> {
    item.as_float()
        .or_else(|| item.as_integer().map(|v| v as f64))
}

pub(super) fn finite_toml_number(item: &toml_edit::Item) -> Option<f64> {
    toml_number(item).filter(|&v| v.is_finite() && (v as f32).is_finite())
}

pub(super) fn toml_triple(item: &toml_edit::Item) -> Option<[f32; 3]> {
    let arr = item.as_array()?;
    if arr.len() != 3 {
        return None;
    }
    let vals: Vec<f32> = arr
        .iter()
        .filter_map(|v| {
            v.as_float()
                .map(|f| f as f32)
                .or_else(|| v.as_integer().map(|i| i as f32))
                .filter(|f| f.is_finite())
        })
        .collect();
    if vals.len() == 3 {
        Some([vals[0], vals[1], vals[2]])
    } else {
        None
    }
}

pub(super) fn toml_rgb(item: &toml_edit::Item) -> Option<[f32; 3]> {
    let c = toml_triple(item)?;
    c.iter().all(|v| (0.0..=1.0).contains(v)).then_some(c)
}
