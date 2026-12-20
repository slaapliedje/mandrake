use std::collections::BTreeMap;

use mandrake_common::FourCC;
use mandrake_tag::{TagArchive, myth_crc32};

use crate::error::{M3InM2Error, Result};

pub const BALANCE_SCHEMA_V: u32 = 1;
pub const M3_BALANCE_EXT: &str = ".m3m2.toml";

pub fn is_balance_overlay_filename(file_name: &str) -> bool {
    file_name.to_ascii_lowercase().ends_with(M3_BALANCE_EXT)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3BalanceOverlay {
    pub schema: u32,
    pub name: String,
    pub target: String,
    pub global_unit_map: BTreeMap<FourCC, FourCC>,
    pub maps: BTreeMap<FourCC, MapBalanceOverride>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MapBalanceOverride {
    pub allow_trading: Option<bool>,
    pub allow_veterans: Option<bool>,
    pub game_types_mask: Option<u16>,
    pub unit_map: BTreeMap<FourCC, FourCC>,
    pub palettes: Vec<PaletteBalanceRule>,
}

impl MapBalanceOverride {
    pub fn is_empty(&self) -> bool {
        self.allow_trading.is_none()
            && self.allow_veterans.is_none()
            && self.game_types_mask.is_none()
            && self.unit_map.is_empty()
            && self.palettes.is_empty()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaletteBalanceRule {
    pub team: Option<i16>,
    pub palette_index: Option<usize>,
    pub match_unit: Option<FourCC>,
    pub unit: Option<FourCC>,
    pub max_count: Option<usize>,
    pub disable: bool,
    pub trade_only: bool,
}

impl PaletteBalanceRule {
    pub fn matches(&self, team: i16, unit_palette_index: usize, original_unit: FourCC) -> bool {
        self.team.is_none_or(|t| t == team)
            && self
                .palette_index
                .is_none_or(|idx| idx == unit_palette_index)
            && self.match_unit.is_none_or(|u| u == original_unit)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BalanceDiagnostic {
    pub context: String,
    pub unit_tag: FourCC,
    pub message: String,
}

impl M3BalanceOverlay {
    pub fn from_toml(text: &str) -> Result<Self> {
        let doc = toml_edit::Document::parse(text.to_owned())
            .map_err(|e| M3InM2Error::BalanceParse(e.message().to_owned()))?;
        let root = doc.as_table();

        reject_unknown_keys(
            root,
            &["schema", "name", "target", "global", "maps"],
            "top-level",
        )?;

        let schema_raw = root
            .get("schema")
            .ok_or_else(|| M3InM2Error::BalanceParse("missing required key `schema`".into()))?
            .as_integer()
            .ok_or_else(|| M3InM2Error::BalanceParse("`schema` must be an integer".into()))?;
        let schema = u32::try_from(schema_raw).map_err(|_| {
            M3InM2Error::BalanceParse("`schema` must be a non-negative 32-bit integer".into())
        })?;
        if schema != BALANCE_SCHEMA_V {
            return Err(M3InM2Error::BalanceParse(format!(
                "unsupported balance schema version {schema} (expected {BALANCE_SCHEMA_V})"
            )));
        }

        let name = read_required_non_empty_string(root, "name")?;
        let target = read_required_non_empty_string(root, "target")?;

        let mut global_unit_map = BTreeMap::new();
        if let Some(global_item) = root.get("global") {
            let global_table = global_item
                .as_table()
                .ok_or_else(|| M3InM2Error::BalanceParse("`global` must be a table".into()))?;
            reject_unknown_keys(global_table, &["unit_map"], "[global]")?;
            if let Some(unit_map_item) = global_table.get("unit_map") {
                let unit_map_table = unit_map_item.as_table().ok_or_else(|| {
                    M3InM2Error::BalanceParse("`global.unit_map` must be a table".into())
                })?;
                global_unit_map = parse_unit_map_table(unit_map_table, "[global.unit_map]")?;
            }
        }

        let mut maps = BTreeMap::new();
        if let Some(maps_item) = root.get("maps") {
            let maps_table = maps_item
                .as_table()
                .ok_or_else(|| M3InM2Error::BalanceParse("`maps` must be a table".into()))?;
            for (mesh_key, mesh_item) in maps_table.iter() {
                let mesh_id = parse_fourcc(mesh_key, &format!("[maps.{mesh_key}]"))?;
                let mesh_table = mesh_item.as_table().ok_or_else(|| {
                    M3InM2Error::BalanceParse(format!("`maps.{mesh_key}` must be a table"))
                })?;
                let section = format!("[maps.{mesh_key}]");
                reject_unknown_keys(
                    mesh_table,
                    &[
                        "allow_trading",
                        "allow_veterans",
                        "game_types_mask",
                        "unit_map",
                        "palettes",
                    ],
                    &section,
                )?;

                let allow_trading = read_optional_bool(mesh_table, "allow_trading", &section)?;
                let allow_veterans = read_optional_bool(mesh_table, "allow_veterans", &section)?;
                let game_types_mask = read_optional_u16(mesh_table, "game_types_mask", &section)?;

                let unit_map = if let Some(um_item) = mesh_table.get("unit_map") {
                    let um_table = um_item.as_table().ok_or_else(|| {
                        M3InM2Error::BalanceParse(format!("{section}.unit_map must be a table"))
                    })?;
                    parse_unit_map_table(um_table, &format!("{section}.unit_map"))?
                } else {
                    BTreeMap::new()
                };

                let mut palettes = Vec::new();
                if let Some(pal_item) = mesh_table.get("palettes") {
                    let arr = pal_item.as_array_of_tables().ok_or_else(|| {
                        M3InM2Error::BalanceParse(format!(
                            "`maps.{mesh_key}.palettes` must be an array of tables"
                        ))
                    })?;
                    for (idx, pal_table) in arr.iter().enumerate() {
                        let pal_ctx = format!("maps.{mesh_key}.palettes[{idx}]");
                        palettes.push(parse_palette_rule(pal_table, &pal_ctx)?);
                    }
                }

                let map_override = MapBalanceOverride {
                    allow_trading,
                    allow_veterans,
                    game_types_mask,
                    unit_map,
                    palettes,
                };
                if !map_override.is_empty() {
                    maps.insert(mesh_id, map_override);
                }
            }
        }

        Ok(Self {
            schema,
            name,
            target,
            global_unit_map,
            maps,
        })
    }

    pub fn to_canonical_toml(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("schema = {}\n", self.schema));
        out.push_str(&format!("name = \"{}\"\n", escape_toml_string(&self.name)));
        out.push_str(&format!(
            "target = \"{}\"\n",
            escape_toml_string(&self.target)
        ));

        if !self.global_unit_map.is_empty() {
            out.push_str("\n[global.unit_map]\n");
            for (src, dst) in &self.global_unit_map {
                out.push_str(&format!(
                    "{} = \"{}\"\n",
                    format_toml_key(src.as_str()),
                    escape_toml_string(dst.as_str())
                ));
            }
        }

        for (mesh_id, map_ov) in &self.maps {
            if map_ov.is_empty() {
                continue;
            }
            let mesh_key = format_toml_key(mesh_id.as_str());
            if map_ov.allow_trading.is_some()
                || map_ov.allow_veterans.is_some()
                || map_ov.game_types_mask.is_some()
            {
                out.push_str(&format!("\n[maps.{mesh_key}]\n"));
                if let Some(allow_trading) = map_ov.allow_trading {
                    out.push_str(&format!("allow_trading = {allow_trading}\n"));
                }
                if let Some(allow_veterans) = map_ov.allow_veterans {
                    out.push_str(&format!("allow_veterans = {allow_veterans}\n"));
                }
                if let Some(mask) = map_ov.game_types_mask {
                    out.push_str(&format!("game_types_mask = 0x{mask:04x}\n"));
                }
            }
            if !map_ov.unit_map.is_empty() {
                out.push_str(&format!("\n[maps.{mesh_key}.unit_map]\n"));
                for (src, dst) in &map_ov.unit_map {
                    out.push_str(&format!(
                        "{} = \"{}\"\n",
                        format_toml_key(src.as_str()),
                        escape_toml_string(dst.as_str())
                    ));
                }
            }
            for rule in &map_ov.palettes {
                out.push_str(&format!("\n[[maps.{mesh_key}.palettes]]\n"));
                if let Some(team) = rule.team {
                    out.push_str(&format!("team = {team}\n"));
                }
                if let Some(palette_index) = rule.palette_index {
                    out.push_str(&format!("palette_index = {palette_index}\n"));
                }
                if let Some(match_unit) = rule.match_unit {
                    out.push_str(&format!(
                        "match_unit = \"{}\"\n",
                        escape_toml_string(match_unit.as_str())
                    ));
                }
                if let Some(unit) = rule.unit {
                    out.push_str(&format!(
                        "unit = \"{}\"\n",
                        escape_toml_string(unit.as_str())
                    ));
                }
                if let Some(max_count) = rule.max_count {
                    out.push_str(&format!("max_count = {max_count}\n"));
                }
                if rule.disable {
                    out.push_str("disable = true\n");
                }
                if rule.trade_only {
                    out.push_str("trade_only = true\n");
                }
            }
        }

        out
    }

    pub fn canonical_bytes(&self) -> Vec<u8> {
        self.to_canonical_toml().into_bytes()
    }

    pub fn canonical_crc32(&self) -> u32 {
        myth_crc32(&self.canonical_bytes())
    }

    pub fn validate_against_m2_archive(&self, m2_archive: &TagArchive) -> Vec<BalanceDiagnostic> {
        let mut diagnostics = Vec::new();
        let unit_group = FourCC(*b"unit");

        for (src, &dst) in &self.global_unit_map {
            if m2_archive.find_tag_by_id(unit_group, dst).is_none() {
                diagnostics.push(BalanceDiagnostic {
                    context: format!("global.unit_map.{src}"),
                    unit_tag: dst,
                    message: format!(
                        "global.unit_map.{src}: Myth II unit tag '{dst}' not found in Myth II archive"
                    ),
                });
            }
        }

        for (mesh_id, map_ov) in &self.maps {
            for (src, &dst) in &map_ov.unit_map {
                if m2_archive.find_tag_by_id(unit_group, dst).is_none() {
                    diagnostics.push(BalanceDiagnostic {
                        context: format!("maps.{mesh_id}.unit_map.{src}"),
                        unit_tag: dst,
                        message: format!(
                            "maps.{mesh_id}.unit_map.{src}: Myth II unit tag '{dst}' not found in Myth II archive"
                        ),
                    });
                }
            }
            for (idx, rule) in map_ov.palettes.iter().enumerate() {
                if let Some(dst) = rule.unit
                    && m2_archive.find_tag_by_id(unit_group, dst).is_none()
                {
                    diagnostics.push(BalanceDiagnostic {
                        context: format!("maps.{mesh_id}.palettes[{idx}].unit"),
                        unit_tag: dst,
                        message: format!(
                            "maps.{mesh_id}.palettes[{idx}].unit: Myth II unit tag '{dst}' not found in Myth II archive"
                        ),
                    });
                }
            }
        }

        diagnostics
    }

    pub fn require_valid_m2_units(&self, m2_archive: &TagArchive) -> Result<()> {
        let diagnostics = self.validate_against_m2_archive(m2_archive);
        if diagnostics.is_empty() {
            return Ok(());
        }
        let summary = diagnostics
            .iter()
            .map(|d| d.message.as_str())
            .collect::<Vec<_>>()
            .join("; ");
        Err(M3InM2Error::BalanceParse(summary))
    }

    pub fn targets_base(&self) -> bool {
        self.target.eq_ignore_ascii_case("base")
    }
}

fn reject_unknown_keys(table: &toml_edit::Table, allowed: &[&str], context: &str) -> Result<()> {
    for (key, _) in table.iter() {
        if !allowed.contains(&key) {
            return Err(M3InM2Error::BalanceParse(format!(
                "unknown key `{key}` in {context}"
            )));
        }
    }
    Ok(())
}

fn read_required_non_empty_string(table: &toml_edit::Table, key: &str) -> Result<String> {
    let raw = table
        .get(key)
        .ok_or_else(|| M3InM2Error::BalanceParse(format!("missing required key `{key}`")))?
        .as_str()
        .ok_or_else(|| M3InM2Error::BalanceParse(format!("`{key}` must be a string")))?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(M3InM2Error::BalanceParse(format!(
            "`{key}` must not be empty"
        )));
    }
    Ok(trimmed.to_owned())
}

fn read_optional_bool(table: &toml_edit::Table, key: &str, context: &str) -> Result<Option<bool>> {
    match table.get(key) {
        Some(item) => item
            .as_bool()
            .map(Some)
            .ok_or_else(|| M3InM2Error::BalanceParse(format!("{context}: `{key}` must be a bool"))),
        None => Ok(None),
    }
}

fn read_optional_u16(table: &toml_edit::Table, key: &str, context: &str) -> Result<Option<u16>> {
    match table.get(key) {
        Some(item) => {
            let v = item.as_integer().ok_or_else(|| {
                M3InM2Error::BalanceParse(format!("{context}: `{key}` must be an integer"))
            })?;
            u16::try_from(v).map(Some).map_err(|_| {
                M3InM2Error::BalanceParse(format!(
                    "{context}: `{key}` value {v} out of u16 range (0..=65535)"
                ))
            })
        }
        None => Ok(None),
    }
}

fn read_optional_i16(table: &toml_edit::Table, key: &str, context: &str) -> Result<Option<i16>> {
    match table.get(key) {
        Some(item) => {
            let v = item.as_integer().ok_or_else(|| {
                M3InM2Error::BalanceParse(format!("{context}: `{key}` must be an integer"))
            })?;
            i16::try_from(v).map(Some).map_err(|_| {
                M3InM2Error::BalanceParse(format!("{context}: `{key}` value {v} out of i16 range"))
            })
        }
        None => Ok(None),
    }
}

fn read_optional_usize(
    table: &toml_edit::Table,
    key: &str,
    context: &str,
) -> Result<Option<usize>> {
    match table.get(key) {
        Some(item) => {
            let v = item.as_integer().ok_or_else(|| {
                M3InM2Error::BalanceParse(format!("{context}: `{key}` must be an integer"))
            })?;
            usize::try_from(v).map(Some).map_err(|_| {
                M3InM2Error::BalanceParse(format!(
                    "{context}: `{key}` must be a non-negative integer"
                ))
            })
        }
        None => Ok(None),
    }
}

fn parse_fourcc(raw: &str, context: &str) -> Result<FourCC> {
    let bytes: [u8; 4] = raw.as_bytes().try_into().map_err(|_| {
        M3InM2Error::BalanceParse(format!(
            "{context}: FourCC '{raw}' must be exactly 4 ASCII characters"
        ))
    })?;
    if !bytes.iter().all(|&b| (0x20..=0x7e).contains(&b)) {
        return Err(M3InM2Error::BalanceParse(format!(
            "{context}: FourCC '{raw}' must contain printable ASCII characters"
        )));
    }
    Ok(FourCC::new(bytes))
}

fn parse_unit_map_table(
    table: &toml_edit::Table,
    context: &str,
) -> Result<BTreeMap<FourCC, FourCC>> {
    let mut map = BTreeMap::new();
    for (src_key, dst_item) in table.iter() {
        let src = parse_fourcc(src_key, &format!("{context}.{src_key}"))?;
        let dst_str = dst_item.as_str().ok_or_else(|| {
            M3InM2Error::BalanceParse(format!(
                "{context}.{src_key}: value must be a 4-char string"
            ))
        })?;
        let dst = parse_fourcc(dst_str, &format!("{context}.{src_key}"))?;
        map.insert(src, dst);
    }
    Ok(map)
}

fn parse_palette_rule(table: &toml_edit::Table, context: &str) -> Result<PaletteBalanceRule> {
    reject_unknown_keys(
        table,
        &[
            "team",
            "palette_index",
            "match_unit",
            "unit",
            "max_count",
            "disable",
            "trade_only",
        ],
        context,
    )?;

    let team = read_optional_i16(table, "team", context)?;
    let palette_index = read_optional_usize(table, "palette_index", context)?;
    let match_unit = match table.get("match_unit") {
        Some(item) => {
            let s = item.as_str().ok_or_else(|| {
                M3InM2Error::BalanceParse(format!("{context}: `match_unit` must be a string"))
            })?;
            Some(parse_fourcc(s, &format!("{context}.match_unit"))?)
        }
        None => None,
    };
    let unit = match table.get("unit") {
        Some(item) => {
            let s = item.as_str().ok_or_else(|| {
                M3InM2Error::BalanceParse(format!("{context}: `unit` must be a string"))
            })?;
            Some(parse_fourcc(s, &format!("{context}.unit"))?)
        }
        None => None,
    };
    let max_count = read_optional_usize(table, "max_count", context)?;
    let disable = read_optional_bool(table, "disable", context)?.unwrap_or(false);
    let trade_only = read_optional_bool(table, "trade_only", context)?.unwrap_or(false);

    if disable && trade_only {
        return Err(M3InM2Error::BalanceParse(format!(
            "{context}: cannot set both `disable = true` and `trade_only = true`"
        )));
    }

    Ok(PaletteBalanceRule {
        team,
        palette_index,
        match_unit,
        unit,
        max_count,
        disable,
        trade_only,
    })
}

pub(crate) fn escape_toml_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn format_toml_key(key: &str) -> String {
    let is_bare = !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if is_bare {
        key.to_owned()
    } else {
        format!("\"{}\"", escape_toml_string(key))
    }
}
