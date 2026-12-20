mod model;
mod ui;

use anyhow::Result;
use mandrake_common::FourCC;
use mandrake_tag::map_action::MeshMapActions;
use mandrake_tag::media::MediaDefinition;
use mandrake_tag::mesh::MeshTag;
use mandrake_tag::stli::StringListTag;
use mandrake_tag::{CollectionTag, GeometryTag, ModelTag, SoundTag};

use crate::tag_editors::gameplay_editors::TagEditUndo;

pub use model::{
    M2EditableMesh, M2EditableMonster, M2EditableObject, M2EditableProjectile, M2EditableScenery,
    M2EditableUnit,
};
pub use ui::{
    M2TagEditorUiOutcome, decode_fourcc_mac_roman, encode_fourcc_mac_roman,
    encode_opt_fourcc_mac_roman, render_m2_tag_editor_ui,
};

#[derive(Clone, Debug, PartialEq)]
pub enum M2TagEditorKind {
    Mesh(M2EditableMesh),
    Monster(M2EditableMonster),
    Unit(M2EditableUnit),
    Projectile(M2EditableProjectile),
    Object(M2EditableObject),
    Scenery(M2EditableScenery),
}

pub struct M2TagEditorSession {
    pub state: M2TagEditorKind,
    pub undo: TagEditUndo<M2TagEditorKind>,
    pub dirty: bool,
    pub selected_marker: Option<usize>,
}

impl M2TagEditorSession {
    pub fn supports_group(group: FourCC) -> bool {
        matches!(
            &group.0,
            b"mesh" | b"mons" | b"unit" | b"proj" | b"obje" | b"scen"
        )
    }

    pub fn from_bytes(group: FourCC, id: FourCC, bytes: &[u8]) -> Result<Option<Self>> {
        let state = match &group.0 {
            b"mesh" => M2TagEditorKind::Mesh(M2EditableMesh::from_bytes(id, bytes)?),
            b"mons" => M2TagEditorKind::Monster(M2EditableMonster::from_bytes(id, bytes)?),
            b"unit" => M2TagEditorKind::Unit(M2EditableUnit::from_bytes(id, bytes)?),
            b"proj" => M2TagEditorKind::Projectile(M2EditableProjectile::from_bytes(id, bytes)?),
            b"obje" => M2TagEditorKind::Object(M2EditableObject::from_bytes(id, bytes)?),
            b"scen" => M2TagEditorKind::Scenery(M2EditableScenery::from_bytes(id, bytes)?),
            _ => return Ok(None),
        };
        Ok(Some(Self {
            state,
            undo: TagEditUndo::default(),
            dirty: false,
            selected_marker: None,
        }))
    }

    pub fn commit(&mut self, before: M2TagEditorKind) {
        if before != self.state {
            self.undo.record(before, &self.state);
            self.dirty = true;
        }
    }

    pub fn can_undo(&self) -> bool {
        self.undo.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.undo.can_redo()
    }

    pub fn undo(&mut self) -> bool {
        if self.undo.undo(&mut self.state) {
            self.dirty = true;
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        if self.undo.redo(&mut self.state) {
            self.dirty = true;
            true
        } else {
            false
        }
    }

    pub fn serialize_bytes(&self) -> Result<Vec<u8>> {
        match &self.state {
            M2TagEditorKind::Mesh(m) => m.to_bytes(),
            M2TagEditorKind::Monster(m) => m.to_bytes(),
            M2TagEditorKind::Unit(u) => u.to_bytes(),
            M2TagEditorKind::Projectile(p) => p.to_bytes(),
            M2TagEditorKind::Object(o) => o.to_bytes(),
            M2TagEditorKind::Scenery(s) => s.to_bytes(),
        }
    }
}

pub fn inspect_m2_summary(group: FourCC, id: FourCC, data: &[u8]) -> Vec<(&'static str, String)> {
    let mut rows = Vec::new();
    rows.push(("Tag", format!("{group}:{id}")));
    rows.push(("Bytes", format!("{} B", data.len())));
    match &group.0 {
        b"mesh" => {
            if let Ok(m) = MeshTag::from_bytes(data) {
                rows.push(("Landscape (.256)", decode_fourcc_mac_roman(m.landscape_tag)));
                rows.push(("Media (medi)", decode_fourcc_mac_roman(m.media_tag)));
                rows.push(("Cells", format!("{} x {}", m.cell_width, m.cell_height)));
                rows.push((
                    "Palettes / Markers",
                    format!("{} / {}", m.palettes.len(), m.markers.len()),
                ));
                if let Ok(ma) = MeshMapActions::from_mesh_bytes(data) {
                    rows.push(("Map Actions", ma.actions.len().to_string()));
                }
            }
        }
        b".256" => {
            if let Ok(c) = CollectionTag::from_bytes(data) {
                rows.push(("Bitmaps", c.bitmap_count.to_string()));
                rows.push(("Sequences", c.sequences.len().to_string()));
                rows.push(("Color Tables", c.color_table.len().to_string()));
            }
        }
        b"mode" => {
            if let Ok(m) = ModelTag::from_bytes(data) {
                rows.push(("Geometry (geom)", decode_fourcc_mac_roman(m.geometry_tag)));
                rows.push(("Permutations", m.permutations.len().to_string()));
            }
        }
        b"geom" => {
            if let Ok(g) = GeometryTag::from_bytes(data) {
                rows.push(("Texture", decode_fourcc_mac_roman(g.texture_tag)));
                rows.push(("Vertices", g.vertices.len().to_string()));
                rows.push(("Surfaces", g.surfaces.len().to_string()));
            }
        }
        b"medi" => {
            if let Ok(med) = MediaDefinition::from_bytes(id, data) {
                if let Some(c) = med.collection_reference {
                    rows.push(("Collection Ref", decode_fourcc_mac_roman(c)));
                }
                rows.push(("Wobble Amp", format!("{:?}", med.wobble_amplitude)));
                rows.push(("Wobble Freq", format!("{:?}", med.wobble_frequency)));
            }
        }
        b"soun" => {
            if let Ok(s) = SoundTag::from_bytes(data) {
                rows.push(("Permutations", s.permutations.len().to_string()));
            }
        }
        b"stli" => {
            if let Ok(st) = StringListTag::from_bytes(data) {
                rows.push(("Strings", st.strings.len().to_string()));
                for (i, line) in st.strings.iter().take(6).enumerate() {
                    rows.push(("Line", format!("[{i}] {line}")));
                }
            }
        }
        b"core" | b"coll" if data.len() >= 4 => {
            let target = FourCC([data[0], data[1], data[2], data[3]]);
            rows.push(("Target .256", decode_fourcc_mac_roman(target)));
        }
        _ => {}
    }
    rows
}

pub(crate) fn read_opt_fourcc(data: &[u8], off: usize) -> Option<FourCC> {
    let bytes: [u8; 4] = data.get(off..off + 4)?.try_into().ok()?;
    (bytes != [0, 0, 0, 0] && bytes != [0xff, 0xff, 0xff, 0xff]).then_some(FourCC(bytes))
}

pub(crate) fn read_be_u16(buf: &[u8], off: usize) -> u16 {
    buf.get(off..off + 2)
        .map_or(0, |b| u16::from_be_bytes([b[0], b[1]]))
}

pub(crate) fn read_be_i16(buf: &[u8], off: usize) -> i16 {
    buf.get(off..off + 2)
        .map_or(0, |b| i16::from_be_bytes([b[0], b[1]]))
}

pub(crate) fn read_be_u32(buf: &[u8], off: usize) -> u32 {
    buf.get(off..off + 4)
        .map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

pub(crate) fn write_be_u16(buf: &mut [u8], off: usize, v: u16) {
    if let Some(dst) = buf.get_mut(off..off + 2) {
        dst.copy_from_slice(&v.to_be_bytes());
    }
}

pub(crate) fn write_be_i16(buf: &mut [u8], off: usize, v: i16) {
    if let Some(dst) = buf.get_mut(off..off + 2) {
        dst.copy_from_slice(&v.to_be_bytes());
    }
}

pub(crate) fn write_be_u32(buf: &mut [u8], off: usize, v: u32) {
    if let Some(dst) = buf.get_mut(off..off + 4) {
        dst.copy_from_slice(&v.to_be_bytes());
    }
}

pub(crate) fn write_be_i32(buf: &mut [u8], off: usize, v: i32) {
    if let Some(dst) = buf.get_mut(off..off + 4) {
        dst.copy_from_slice(&v.to_be_bytes());
    }
}

pub(crate) fn write_opt_fourcc(buf: &mut [u8], off: usize, id: Option<FourCC>) {
    if let Some(dst) = buf.get_mut(off..off + 4) {
        match id {
            Some(cc) => dst.copy_from_slice(&cc.0),
            None => {
                let already_unset = dst == [0, 0, 0, 0] || dst == [0xff, 0xff, 0xff, 0xff];
                if !already_unset {
                    dst.fill(0xff);
                }
            }
        }
    }
}
