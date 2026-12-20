use mandrake_common::FourCC;
use mandrake_tag::TagArchive;
use mandrake_tag::m3::M3TextTag;

use crate::balance::escape_toml_string;
use crate::error::{M3InM2Error, Result};
use crate::virtual_plugin::PATCH_SCHEMA_V;

pub const M3M2_MANIFEST_TAG_GROUP: FourCC = FourCC(*b"text");
pub const M3M2_MANIFEST_TAG_ID: FourCC = FourCC(*b"m3m2");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3M2Manifest {
    pub schema: u32,
    pub native_m2_units: bool,
    pub native_m2_unit_meshes: Vec<FourCC>,
    pub requires_m3_base: bool,
    pub redistributable: bool,
    pub name: Option<String>,
}

impl Default for M3M2Manifest {
    fn default() -> Self {
        Self {
            schema: PATCH_SCHEMA_V,
            native_m2_units: false,
            native_m2_unit_meshes: Vec::new(),
            requires_m3_base: true,
            redistributable: true,
            name: None,
        }
    }
}

impl M3M2Manifest {
    pub fn from_toml(text: &str) -> Result<Self> {
        let doc = toml_edit::Document::parse(text.to_owned())
            .map_err(|e| M3InM2Error::ManifestParse(e.message().to_owned()))?;
        let table = doc.as_table();

        let schema = match table.get("schema") {
            Some(item) => {
                let raw = item.as_integer().ok_or_else(|| {
                    M3InM2Error::ManifestParse("`schema` must be an integer".into())
                })?;
                u32::try_from(raw).map_err(|_| {
                    M3InM2Error::ManifestParse(
                        "`schema` must be a non-negative 32-bit integer".into(),
                    )
                })?
            }
            None => PATCH_SCHEMA_V,
        };
        if schema == 0 {
            return Err(M3InM2Error::ManifestParse("`schema` must be >= 1".into()));
        }

        let native_m2_units = read_optional_bool(table, "native_m2_units", false)?;
        let requires_m3_base = read_optional_bool(table, "requires_m3_base", true)?;
        let redistributable = read_optional_bool(table, "redistributable", true)?;

        let name = match table.get("name") {
            Some(item) => {
                let s = item
                    .as_str()
                    .ok_or_else(|| M3InM2Error::ManifestParse("`name` must be a string".into()))?;
                let trimmed = s.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            }
            None => None,
        };

        let mut native_m2_unit_meshes = Vec::new();
        if let Some(item) = table.get("native_m2_unit_meshes") {
            let arr = item.as_array().ok_or_else(|| {
                M3InM2Error::ManifestParse("`native_m2_unit_meshes` must be an array".into())
            })?;
            for value in arr.iter() {
                let s = value.as_str().ok_or_else(|| {
                    M3InM2Error::ManifestParse(
                        "`native_m2_unit_meshes` entries must be 4-byte strings".into(),
                    )
                })?;
                let bytes: [u8; 4] = s.as_bytes().try_into().map_err(|_| {
                    M3InM2Error::ManifestParse(format!(
                        "`native_m2_unit_meshes` entry '{s}' must be 4 bytes"
                    ))
                })?;
                if !bytes.iter().all(|&b| (0x20..=0x7e).contains(&b)) {
                    return Err(M3InM2Error::ManifestParse(format!(
                        "`native_m2_unit_meshes` entry '{s}' must contain printable ASCII characters"
                    )));
                }
                let fcc = FourCC::new(bytes);
                if !native_m2_unit_meshes.contains(&fcc) {
                    native_m2_unit_meshes.push(fcc);
                }
            }
        }

        Ok(Self {
            schema,
            native_m2_units,
            native_m2_unit_meshes,
            requires_m3_base,
            redistributable,
            name,
        })
    }

    pub fn to_toml(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("schema = {}\n", self.schema));
        out.push_str(&format!("native_m2_units = {}\n", self.native_m2_units));
        if !self.native_m2_unit_meshes.is_empty() {
            out.push_str("native_m2_unit_meshes = [");
            for (i, fcc) in self.native_m2_unit_meshes.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push('"');
                out.push_str(&escape_toml_string(fcc.as_str()));
                out.push('"');
            }
            out.push_str("]\n");
        }
        out.push_str(&format!("requires_m3_base = {}\n", self.requires_m3_base));
        out.push_str(&format!("redistributable = {}\n", self.redistributable));
        if let Some(name) = &self.name {
            let escaped = escape_toml_string(name);
            out.push_str(&format!("name = \"{escaped}\"\n"));
        }
        out
    }

    pub fn from_archive(archive: &TagArchive) -> Result<Option<Self>> {
        let Some(entry) = archive.find_tag_by_id(M3M2_MANIFEST_TAG_GROUP, M3M2_MANIFEST_TAG_ID)
        else {
            return Ok(None);
        };
        let raw = archive.get_tag_data(entry)?;
        let decoded = M3TextTag::from_bytes(&raw).text;
        Self::from_toml(&decoded).map(Some)
    }

    pub fn uses_native_m2_units(&self, mesh_id: FourCC) -> bool {
        self.native_m2_units || self.native_m2_unit_meshes.contains(&mesh_id)
    }
}

fn read_optional_bool(table: &toml_edit::Table, key: &str, default: bool) -> Result<bool> {
    match table.get(key) {
        Some(item) => item
            .as_bool()
            .ok_or_else(|| M3InM2Error::ManifestParse(format!("`{key}` must be a boolean"))),
        None => Ok(default),
    }
}
