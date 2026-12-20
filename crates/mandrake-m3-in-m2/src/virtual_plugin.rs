use mandrake_common::FourCC;
use mandrake_tag::{MarkerPaletteEntry, MeshTag, TagArchive, myth_crc32, myth_crc32_update};

pub const PATCH_SCHEMA_V: u32 = 3;
pub const M3_VIRTUAL_URL_PREFIX: &str = "mandrake://myth3/";
pub const STOCK_MAPSET_NAME: &str = "Myth III: The Wolf Age";
pub const COMPACT_BASE_ARCHIVE_NAME: &str = "myth3_mp_base.tag";
pub const MAX_PLUGIN_NAME_BYTES: usize = 31;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VirtualPluginKind {
    Base,
    Plugin,
    Pack,
    Balance,
}

impl VirtualPluginKind {
    pub const fn url_segment(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Plugin => "plug",
            Self::Pack => "pack",
            Self::Balance => "bal",
        }
    }

    pub fn url(self, schema_v: u32) -> String {
        format!("{M3_VIRTUAL_URL_PREFIX}{}/v{schema_v}", self.url_segment())
    }

    pub fn current_url(self) -> String {
        self.url(PATCH_SCHEMA_V)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ParsedVirtualUrl {
    pub kind: VirtualPluginKind,
    pub schema_v: u32,
}

pub fn is_m3_virtual_url(url: &str) -> bool {
    url.starts_with(M3_VIRTUAL_URL_PREFIX)
}

pub fn parse_m3_virtual_url(url: &str) -> Option<ParsedVirtualUrl> {
    let rest = url.strip_prefix(M3_VIRTUAL_URL_PREFIX)?;
    let (kind_str, ver_str) = rest.split_once('/')?;
    if ver_str.contains('/') {
        return None;
    }
    let kind = match kind_str {
        "base" => VirtualPluginKind::Base,
        "plug" => VirtualPluginKind::Plugin,
        "pack" => VirtualPluginKind::Pack,
        "bal" => VirtualPluginKind::Balance,
        _ => return None,
    };
    let digits = ver_str.strip_prefix('v')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let schema_v = digits.parse::<u32>().ok()?;
    Some(ParsedVirtualUrl { kind, schema_v })
}

pub fn format_virtual_plugin_name(kind: VirtualPluginKind, raw_name: &str) -> String {
    let full = match kind {
        VirtualPluginKind::Base => STOCK_MAPSET_NAME.to_owned(),
        VirtualPluginKind::Plugin | VirtualPluginKind::Pack | VirtualPluginKind::Balance => {
            format!("M3: {}", raw_name.trim())
        }
    };
    truncate_utf8_bytes(&full, MAX_PLUGIN_NAME_BYTES).to_owned()
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualPluginDescriptor {
    pub kind: VirtualPluginKind,
    pub name: String,
    pub url: String,
    pub checksum: u32,
    pub schema_v: u32,
    pub content_crc: u32,
    pub requires_m3_base: bool,
}

impl VirtualPluginDescriptor {
    pub fn new(
        kind: VirtualPluginKind,
        raw_name: &str,
        content_crc: u32,
        requires_m3_base: bool,
    ) -> Self {
        Self {
            kind,
            name: format_virtual_plugin_name(kind, raw_name),
            url: kind.current_url(),
            checksum: derive_virtual_checksum(PATCH_SCHEMA_V, content_crc),
            schema_v: PATCH_SCHEMA_V,
            content_crc,
            requires_m3_base,
        }
    }
}

pub fn derive_virtual_checksum(schema_v: u32, content_crc: u32) -> u32 {
    let mut buf = [0u8; 12];
    buf[0..4].copy_from_slice(b"M3M2");
    buf[4..8].copy_from_slice(&schema_v.to_be_bytes());
    buf[8..12].copy_from_slice(&content_crc.to_be_bytes());
    myth_crc32(&buf)
}

pub fn is_solid_m3_scenery_flags(flags: u32) -> bool {
    if (flags & 0x0008) != 0 {
        return false;
    }
    (flags & 0x0001) != 0 || (flags & 0x1880) == 0x1880
}

pub(crate) fn extract_scenery_palette_ids(raw_mesh: &[u8]) -> Vec<FourCC> {
    if raw_mesh.len() < MeshTag::HEADER_SIZE {
        return Vec::new();
    }
    let pal_count =
        u32::from_be_bytes([raw_mesh[36], raw_mesh[37], raw_mesh[38], raw_mesh[39]]) as usize;
    let pal_off =
        u32::from_be_bytes([raw_mesh[40], raw_mesh[41], raw_mesh[42], raw_mesh[43]]) as usize;
    let Some(pal_base) = MeshTag::HEADER_SIZE.checked_add(pal_off) else {
        return Vec::new();
    };

    let mut ids = Vec::new();
    for i in 0..pal_count {
        let Some(off) = pal_base.checked_add(i.saturating_mul(MarkerPaletteEntry::SIZE)) else {
            break;
        };
        if off + 8 > raw_mesh.len() {
            break;
        }
        let mtype = i16::from_be_bytes([raw_mesh[off], raw_mesh[off + 1]]);
        if mtype != MarkerPaletteEntry::TYPE_SCENERY {
            continue;
        }
        let raw_id = [
            raw_mesh[off + 4],
            raw_mesh[off + 5],
            raw_mesh[off + 6],
            raw_mesh[off + 7],
        ];
        if raw_id != [0; 4] && raw_id != [0xff; 4] {
            ids.push(FourCC::new(raw_id));
        }
    }
    ids.sort_by_key(|id| id.0);
    ids.dedup();
    ids
}

fn solid_scenery_flags_crc(archive: &TagArchive, raw_mesh: &[u8]) -> u32 {
    let scen_group = FourCC(*b"scen");
    let mut crc = 0xffff_ffffu32;
    for scen_id in extract_scenery_palette_ids(raw_mesh) {
        let Some(entry) = archive.find_tag_by_id(scen_group, scen_id) else {
            continue;
        };
        let Ok(prefix) = archive.read_tag_prefix(entry, 4) else {
            continue;
        };
        if prefix.len() < 4 {
            continue;
        }
        let flags = u32::from_be_bytes([prefix[0], prefix[1], prefix[2], prefix[3]]);
        let solid = u8::from(is_solid_m3_scenery_flags(flags));
        crc = myth_crc32_update(crc, &scen_id.0);
        crc = myth_crc32_update(crc, &flags.to_be_bytes());
        crc = myth_crc32_update(crc, &[solid]);
    }
    crc
}

pub fn compute_mp_content_crc(archive: &TagArchive, mesh_ids: &[FourCC]) -> u32 {
    let mut sorted: Vec<FourCC> = mesh_ids.to_vec();
    sorted.sort_by_key(|id| id.0);
    sorted.dedup();

    let mesh_group = FourCC(*b"mesh");
    let mut crc = 0xffff_ffffu32;
    for mesh_id in sorted {
        let Some(entry) = archive.find_tag_by_id(mesh_group, mesh_id) else {
            continue;
        };
        let Ok(raw_mesh) = archive.get_tag_data(entry) else {
            continue;
        };
        let mesh_crc = myth_crc32(&raw_mesh);
        let scen_crc = solid_scenery_flags_crc(archive, &raw_mesh);
        crc = myth_crc32_update(crc, &mesh_id.0);
        crc = myth_crc32_update(crc, &mesh_crc.to_be_bytes());
        crc = myth_crc32_update(crc, &scen_crc.to_be_bytes());
    }
    crc
}
