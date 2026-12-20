use mandrake_tag::tfl::Game;

use crate::DEFAULT_CONF_TOML;
use crate::toml_patch::{
    key_repr, line_number_at, lines_by_header, remove_keys, sorted_headers, table_at,
};

pub const ALLOWED_PER_MAP_TABLES: [&str; 3] = ["fog", "lighting", "water"];

pub const SHIPPED_DEFAULT_CONF_TOML: &str = DEFAULT_CONF_TOML;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PerMapGame {
    Myth2,
    Tfl,
}

impl PerMapGame {
    pub const ALL: [Self; 2] = [Self::Myth2, Self::Tfl];

    pub const fn for_game(game: Game) -> Self {
        match game {
            Game::Tfl => Self::Tfl,
            Game::Myth2 | Game::Myth3 => Self::Myth2,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Myth2 => "Myth II",
            Self::Tfl => "TFL",
        }
    }

    pub const fn game(self) -> Game {
        match self {
            Self::Myth2 => Game::Myth2,
            Self::Tfl => Game::Tfl,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PerMapBlockKind {
    Fog,
    Lighting,
    Water,
}

impl PerMapBlockKind {
    pub const ALL: [Self; 3] = [Self::Fog, Self::Lighting, Self::Water];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Fog => "Fog",
            Self::Lighting => "Lighting",
            Self::Water => "Water",
        }
    }

    pub fn table_path(self, game: PerMapGame, mesh_id: &str) -> Vec<&str> {
        match (self, game) {
            (Self::Fog, PerMapGame::Myth2) => vec!["fog", "map", mesh_id],
            (Self::Fog, PerMapGame::Tfl) => vec!["fog", "tfl", "map", mesh_id],
            (Self::Lighting, PerMapGame::Myth2) => vec!["lighting", "map", mesh_id],
            (Self::Lighting, PerMapGame::Tfl) => vec!["lighting", "tfl", "map", mesh_id],
            (Self::Water, PerMapGame::Myth2) => vec!["water", "map", mesh_id],
            (Self::Water, PerMapGame::Tfl) => vec!["water", "tfl", "map", mesh_id],
        }
    }

    pub fn table_header(self, game: PerMapGame, mesh_id: &str) -> String {
        let parts: Vec<String> = self
            .table_path(game, mesh_id)
            .into_iter()
            .map(key_repr)
            .collect();
        format!("[{}]", parts.join("."))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapEntry {
    pub mesh_id: String,
    pub name: String,
}

impl MapEntry {
    pub fn display_label(&self) -> String {
        if self.name.is_empty() {
            self.mesh_id.clone()
        } else {
            format!("{} ({})", self.name, self.mesh_id)
        }
    }

    pub fn comment_header(&self, game: PerMapGame) -> String {
        let name = if self.name.is_empty() {
            self.mesh_id.as_str()
        } else {
            self.name.as_str()
        };
        format!("# {}: {name}", game.label())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppendBlockResult {
    Appended(String),
    Duplicate { header: String },
}

pub fn sort_map_entries(entries: &mut [MapEntry]) {
    entries.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| {
                a.mesh_id
                    .to_ascii_lowercase()
                    .cmp(&b.mesh_id.to_ascii_lowercase())
            })
    });
}

pub fn fallback_maps(game: PerMapGame) -> Vec<MapEntry> {
    let pairs: &[(&str, &str)] = match game {
        PerMapGame::Myth2 => &[
            ("11an", "Through the Ermine"),
            ("12mp", "The Stair of Grief"),
            ("13td", "The Deceiver"),
            ("19it", "The Summoner"),
            ("20sc", "A Murder of Crows"),
            ("84fd", "Fen (Dark)"),
            ("85tl", "Last Stand at Tarn"),
            ("85tn", "Tarn"),
            ("89sn", "Dead of Winter"),
            ("cr01", "Salvation"),
            ("sg10", "Culture Shock"),
        ],
        PerMapGame::Tfl => &[
            ("03di", "The Siege of Madrigal"),
            ("2mll", "Across the Gjol"),
            ("3mll", "The Road North"),
            ("balo", "07 Bagrada"),
        ],
    };
    let mut entries: Vec<MapEntry> = pairs
        .iter()
        .map(|&(id, name)| MapEntry {
            mesh_id: id.to_owned(),
            name: name.to_owned(),
        })
        .collect();
    sort_map_entries(&mut entries);
    entries
}

pub fn has_map_block(
    per_map_toml: &str,
    game: PerMapGame,
    kind: PerMapBlockKind,
    mesh_id: &str,
) -> bool {
    let path = kind.table_path(game, mesh_id);
    if let Ok(doc) = toml_edit::Document::parse(per_map_toml.to_owned()) {
        return table_at(&doc, &path).is_some();
    }
    let target_header = kind.table_header(game, mesh_id);
    per_map_toml
        .lines()
        .any(|line| line.trim() == target_header)
}

fn extract_table_kv_lines(
    src: &str,
    doc: &toml_edit::Document<String>,
    path: &[&str],
) -> Option<String> {
    let table = table_at(doc, path)?;
    let mut lines = Vec::new();
    for (k, item) in table.iter() {
        if let Some(val) = item.as_value()
            && let Some(span) = val.span()
            && let Some(raw_val) = src.get(span)
        {
            lines.push(format!("{} = {}", key_repr(k), raw_val.trim()));
        }
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn default_block_body(
    src: &str,
    doc: Option<&toml_edit::Document<String>>,
    kind: PerMapBlockKind,
) -> String {
    match kind {
        PerMapBlockKind::Fog => doc
            .and_then(|d| extract_table_kv_lines(src, d, &["fog", "default"]))
            .unwrap_or_else(|| {
                "opacity = 0.5\n\
falloff = 0.25\n\
base = 0.0\n\
patchiness = 0.7\n\
patch_size = 6.0\n\
speed = 0.35\n\
coverage = 0.5\n\
softness = 0.5"
                    .to_owned()
            }),
        PerMapBlockKind::Lighting => "\
darkness = 0.8
ambient_color = [0.55, 0.65, 0.80]
light_intensity = 0.65
# Optional directional sun & shadows:
# sun_elevation = 35.0
# sun_azimuth = -135.0
# sun_color = [1.0, 0.92, 0.78]
# sun_intensity = 0.65
# sun_shadow_strength = 0.50
# sun_softness = 1.0"
            .to_owned(),
        PerMapBlockKind::Water => "\
color_mode = \"map\"
color_scale = 1.0
turbidity = 1.0
dissolved_absorption = [0.0, 0.0, 0.0]
backscatter_ratio = 0.019"
            .to_owned(),
    }
}

pub fn generate_map_block(game: PerMapGame, kind: PerMapBlockKind, map: &MapEntry) -> String {
    let comment = map.comment_header(game);
    let header = kind.table_header(game, &map.mesh_id);
    let path = kind.table_path(game, &map.mesh_id);
    let doc = toml_edit::Document::parse(SHIPPED_DEFAULT_CONF_TOML.to_owned()).ok();
    let body = doc
        .as_ref()
        .and_then(|d| extract_table_kv_lines(SHIPPED_DEFAULT_CONF_TOML, d, &path))
        .unwrap_or_else(|| default_block_body(SHIPPED_DEFAULT_CONF_TOML, doc.as_ref(), kind));
    format!("{comment}\n{header}\n{body}")
}

pub fn append_map_block(
    existing: &str,
    game: PerMapGame,
    kind: PerMapBlockKind,
    map: &MapEntry,
) -> AppendBlockResult {
    if has_map_block(existing, game, kind, &map.mesh_id) {
        return AppendBlockResult::Duplicate {
            header: kind.table_header(game, &map.mesh_id),
        };
    }
    let block = generate_map_block(game, kind, map);
    let trimmed = existing.trim_end_matches(['\r', '\n']);
    let next = if trimmed.is_empty() {
        block
    } else {
        format!("{trimmed}\n\n{block}")
    };
    AppendBlockResult::Appended(next)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PerMapError {
    pub line: Option<usize>,
    pub message: String,
}

impl std::fmt::Display for PerMapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.line {
            Some(line) => write!(f, "Line {line}: {}", self.message),
            None => write!(f, "{}", self.message),
        }
    }
}

fn is_allowed_root(name: &str) -> bool {
    ALLOWED_PER_MAP_TABLES.contains(&name)
}

fn classify_per_map_lines<'a>(
    full_toml: &'a str,
    doc: &toml_edit::Document<String>,
) -> Vec<(&'a str, bool)> {
    let found = sorted_headers(doc.as_table());
    let raw: Vec<(&str, bool, bool)> = lines_by_header(full_toml, &found)
        .map(|(line, header, own)| {
            let is_pm = header
                .and_then(|h| h.path.first())
                .is_some_and(|root| is_allowed_root(root));
            (line, is_pm, own)
        })
        .collect();
    let mut flags: Vec<bool> = raw.iter().map(|&(_, is_pm, _)| is_pm).collect();
    for i in 0..raw.len() {
        if raw[i].2 {
            let target = flags[i];
            let mut j = i;
            while j > 0 {
                j -= 1;
                if raw[j].2 || !raw[j].0.trim_start().starts_with('#') {
                    break;
                }
                flags[j] = target;
            }
        }
    }
    raw.into_iter()
        .zip(flags)
        .map(|((line, _, _), is_pm)| (line, is_pm))
        .collect()
}

pub fn extract_per_map_toml(full_toml: &str) -> String {
    let Ok(doc) = toml_edit::Document::parse(full_toml.to_owned()) else {
        return String::new();
    };
    let mut out = String::new();
    for (line, is_pm) in classify_per_map_lines(full_toml, &doc) {
        if is_pm {
            out.push_str(line);
            if !line.ends_with('\n') {
                out.push('\n');
            }
        }
    }
    out.trim_matches(['\r', '\n']).to_owned()
}

pub fn validate_per_map_toml(snippet: &str) -> Result<(), PerMapError> {
    if snippet.trim().is_empty() {
        return Ok(());
    }
    let doc = toml_edit::Document::parse(snippet.to_owned()).map_err(|e| PerMapError {
        line: e.span().map(|r| line_number_at(snippet, r.start)),
        message: format!("TOML syntax error: {}", e.message().trim()),
    })?;
    for (key, item) in doc.as_table().iter() {
        let span = doc
            .as_table()
            .get_key_value(key)
            .and_then(|(k, _)| k.span())
            .or_else(|| item.span());
        let line = span.map(|r| line_number_at(snippet, r.start));
        if key == "schema_version" {
            if item.as_integer() != Some(1) {
                return Err(PerMapError {
                    line,
                    message: "`schema_version` must be `1`".to_owned(),
                });
            }
            continue;
        }
        if !is_allowed_root(key) {
            return Err(PerMapError {
                line,
                message: format!(
                    "Only [fog], [lighting], and [water] tables are allowed here (found `{key}`)"
                ),
            });
        }
        if !item.is_table() {
            return Err(PerMapError {
                line,
                message: format!("`{key}` must be a table (e.g. [{key}] or [{key}.map.<tag>])"),
            });
        }
    }
    Ok(())
}

pub fn merge_per_map_toml(full_toml: &str, per_map_snippet: &str) -> Result<String, PerMapError> {
    validate_per_map_toml(per_map_snippet)?;
    let cleaned_snippet = remove_keys(per_map_snippet, &[], &["schema_version"])
        .unwrap_or_else(|_| per_map_snippet.to_owned());
    let doc = toml_edit::Document::parse(full_toml.to_owned()).map_err(|e| PerMapError {
        line: e.span().map(|r| line_number_at(full_toml, r.start)),
        message: format!("Preset file has invalid TOML: {}", e.message().trim()),
    })?;
    let mut rest = String::new();
    for (line, is_pm) in classify_per_map_lines(full_toml, &doc) {
        if !is_pm {
            rest.push_str(line);
        }
    }

    let trimmed_rest = rest.trim_end_matches(['\r', '\n']);
    let trimmed_snippet = cleaned_snippet.trim();
    let merged = match (trimmed_rest.is_empty(), trimmed_snippet.is_empty()) {
        (true, true) => String::new(),
        (false, true) => format!("{trimmed_rest}\n"),
        (true, false) => format!("{trimmed_snippet}\n"),
        (false, false) => format!("{trimmed_rest}\n\n{trimmed_snippet}\n"),
    };

    toml_edit::Document::parse(merged.clone()).map_err(|e| PerMapError {
        line: e.span().map(|r| line_number_at(&merged, r.start)),
        message: format!("Merged TOML is invalid: {}", e.message().trim()),
    })?;
    Ok(merged)
}

pub fn shipped_per_map_defaults() -> String {
    extract_per_map_toml(SHIPPED_DEFAULT_CONF_TOML)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_and_merge_per_map_toml_accept_and_strip_schema_version() {
        let snippet = "# Myth II: Custom Map\n\
                       schema_version = 1\n\n\
                       [lighting.map.\"a.b\"]\n\
                       darkness = 0.70\n\
                       light_intensity = 1.25\n";
        validate_per_map_toml(snippet).expect("schema_version = 1 snippet should validate");

        let bad_schema = "schema_version = 2\n[lighting.map.cr01]\ndarkness = 0.5\n";
        assert!(validate_per_map_toml(bad_schema).is_err());

        let base = "[display]\nsampling = \"sharp\"\n";
        let merged = merge_per_map_toml(base, snippet).expect("merge per-map snippet");
        assert!(merged.contains("[display]"), "{merged}");
        assert!(merged.contains("[lighting.map.\"a.b\"]"), "{merged}");
        assert!(!merged.contains("schema_version"), "{merged}");
    }
}
