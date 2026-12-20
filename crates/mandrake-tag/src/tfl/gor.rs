use std::io::{Read, Seek, SeekFrom};

use mandrake_common::{FourCC, M2Error};

use crate::header::decode_c_string;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GorHeader {
    pub r#type: i16,
    pub version: u16,
    pub name: String,
    pub checksum: u32,
    pub directory_offset: u32,
    pub tag_count: u16,
    pub entry_size: u16,
    pub flags: u16,
}

impl GorHeader {
    pub const SIZE: usize = 0x40;
    pub const DATA_START: u32 = 0x80;

    pub fn parse(b: &[u8]) -> Result<Self, M2Error> {
        if b.len() < Self::SIZE {
            return Err(M2Error::TagParse(format!(
                ".gor header needs {} bytes, got {}",
                Self::SIZE,
                b.len()
            )));
        }
        let u16_at = |o: usize| u16::from_be_bytes([b[o], b[o + 1]]);
        let u32_at = |o: usize| u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        Ok(Self {
            r#type: u16_at(0) as i16,
            version: u16_at(2),
            name: decode_c_string(&b[0x04..0x24]),
            checksum: u32_at(0x24),
            directory_offset: u32_at(0x28),
            tag_count: u16_at(0x2c),
            entry_size: u16_at(0x2e),
            flags: u16_at(0x30),
        })
    }

    pub fn matches_length(&self, len: u64) -> bool {
        self.entry_size as usize == GorTagHeader::SIZE
            && self.directory_offset as u64 >= Self::SIZE as u64
            && self.directory_offset as u64 + self.tag_count as u64 * GorTagHeader::SIZE as u64
                == len
    }

    pub fn holds_its_data(&self, tags: &[GorTagHeader]) -> bool {
        tags.iter().all(|t| {
            t.offset >= Self::DATA_START
                && t.offset as u64 + t.size as u64 <= self.directory_offset as u64
        })
    }

    pub fn is_valid_external_plugin(&self, file_len: u64) -> bool {
        (0..=1).contains(&self.r#type)
            && self.tag_count > 0
            && self.entry_size as usize == GorTagHeader::SIZE
            && self.directory_offset >= Self::DATA_START
            && (self.directory_offset as u64) < file_len
            && self.matches_length(file_len)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GorTagHeader {
    pub name: String,
    pub name_bytes: [u8; 32],
    pub group: FourCC,
    pub id: FourCC,
    pub reserved: u16,
    pub version: u16,
    pub unknown_2c: u16,
    pub flags: u16,
    pub offset: u32,
    pub size: u32,
    pub user_data: u32,
}

impl GorTagHeader {
    pub const SIZE: usize = 64;
    pub const SIGNATURE: FourCC = FourCC(*b"myth");

    pub fn parse(b: &[u8]) -> Result<Self, M2Error> {
        if b.len() < Self::SIZE {
            return Err(M2Error::TagParse(format!(
                "TFL tag header needs 64 bytes, got {}",
                b.len()
            )));
        }
        if b[0x3c..0x40] != Self::SIGNATURE.0 {
            return Err(M2Error::InvalidMagic {
                expected: "myth".to_string(),
                found: String::from_utf8_lossy(&b[0x3c..0x40]).into_owned(),
            });
        }
        let u16_at = |o: usize| u16::from_be_bytes([b[o], b[o + 1]]);
        let u32_at = |o: usize| u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        let four = |o: usize| FourCC([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        Ok(Self {
            name: decode_c_string(&b[..0x20]),
            name_bytes: b[..0x20].try_into().expect("32 bytes"),
            group: four(0x20),
            id: four(0x24),
            reserved: u16_at(0x28),
            version: u16_at(0x2a),
            unknown_2c: u16_at(0x2c),
            flags: u16_at(0x2e),
            offset: u32_at(0x30),
            size: u32_at(0x34),
            user_data: u32_at(0x38),
        })
    }
}

pub fn read_gor_header<R: Read + Seek>(
    reader: &mut R,
) -> Result<Option<(GorHeader, u64)>, M2Error> {
    let len = reader.seek(SeekFrom::End(0))?;
    if len < GorHeader::SIZE as u64 {
        return Ok(None);
    }
    reader.seek(SeekFrom::Start(0))?;
    let mut head = [0u8; GorHeader::SIZE];
    reader.read_exact(&mut head)?;
    let header = GorHeader::parse(&head)?;
    if !header.matches_length(len) {
        return Ok(None);
    }
    Ok(Some((header, len)))
}

fn encode_mac_roman_c_string<const N: usize>(s: &str) -> [u8; N] {
    let mut arr = [0u8; N];
    let encoded = mandrake_common::mac_roman::encode(s);
    let copy_len = encoded.len().min(N.saturating_sub(1));
    arr[..copy_len].copy_from_slice(&encoded[..copy_len]);
    arr
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GorTagEntry {
    pub name: String,
    pub name_bytes: Option<[u8; 32]>,
    pub group: FourCC,
    pub id: FourCC,
    pub reserved: u16,
    pub version: u16,
    pub unknown_2c: u16,
    pub flags: u16,
    pub user_data: u32,
    pub data: Vec<u8>,
}

impl GorTagEntry {
    pub fn new(
        name: impl Into<String>,
        group: FourCC,
        id: FourCC,
        version: u16,
        data: Vec<u8>,
    ) -> Self {
        Self {
            name: name.into(),
            name_bytes: None,
            group,
            id,
            reserved: 0,
            version,
            unknown_2c: 0,
            flags: 0,
            user_data: 0,
            data,
        }
    }

    pub fn from_header(header: &GorTagHeader, data: Vec<u8>) -> Self {
        Self {
            name: header.name.clone(),
            name_bytes: Some(header.name_bytes),
            group: header.group,
            id: header.id,
            reserved: header.reserved,
            version: header.version,
            unknown_2c: header.unknown_2c,
            flags: header.flags,
            user_data: header.user_data,
            data,
        }
    }

    pub fn encoded_name_bytes(&self) -> [u8; 32] {
        self.name_bytes
            .unwrap_or_else(|| encode_mac_roman_c_string::<32>(&self.name))
    }
}

pub fn write_gor(
    name: &str,
    flags: u16,
    checksum_override: Option<u32>,
    entries: &[GorTagEntry],
) -> Result<Vec<u8>, M2Error> {
    let tag_count = u16::try_from(entries.len())
        .map_err(|_| M2Error::TagParse(format!("too many .gor tags: {}", entries.len())))?;
    let overflow = || M2Error::TagParse(".gor archive size overflow".into());
    let data_start = GorHeader::DATA_START as usize;
    let dir_offset = entries
        .iter()
        .try_fold(data_start, |acc, e| acc.checked_add(e.data.len()))
        .ok_or_else(overflow)?;
    let dir_bytes = entries
        .len()
        .checked_mul(GorTagHeader::SIZE)
        .ok_or_else(overflow)?;
    let total_len = dir_offset.checked_add(dir_bytes).ok_or_else(overflow)?;
    if dir_offset > i32::MAX as usize || u32::try_from(total_len).is_err() {
        return Err(M2Error::TagParse(format!(
            ".gor archive too large: {total_len} bytes"
        )));
    }
    let dir_offset_u32 = dir_offset as u32;

    let mut out = Vec::with_capacity(total_len);
    out.resize(data_start, 0);
    let mut dir = Vec::with_capacity(dir_bytes);
    for entry in entries {
        let offset = out.len() as u32;
        let size = u32::try_from(entry.data.len()).map_err(|_| overflow())?;
        out.extend_from_slice(&entry.data);

        let mut th = [0u8; GorTagHeader::SIZE];
        th[0x00..0x20].copy_from_slice(&entry.encoded_name_bytes());
        th[0x20..0x24].copy_from_slice(&entry.group.0);
        th[0x24..0x28].copy_from_slice(&entry.id.0);
        th[0x28..0x2a].copy_from_slice(&entry.reserved.to_be_bytes());
        th[0x2a..0x2c].copy_from_slice(&entry.version.to_be_bytes());
        th[0x2c..0x2e].copy_from_slice(&entry.unknown_2c.to_be_bytes());
        th[0x2e..0x30].copy_from_slice(&entry.flags.to_be_bytes());
        th[0x30..0x34].copy_from_slice(&offset.to_be_bytes());
        th[0x34..0x38].copy_from_slice(&size.to_be_bytes());
        th[0x38..0x3c].copy_from_slice(&entry.user_data.to_be_bytes());
        th[0x3c..0x40].copy_from_slice(&GorTagHeader::SIGNATURE.0);
        dir.extend_from_slice(&th);
    }
    debug_assert_eq!(out.len(), dir_offset);
    out.extend_from_slice(&dir);
    debug_assert_eq!(out.len(), total_len);

    let checksum = match checksum_override {
        Some(c) => c,
        None => {
            let crc = crate::crc::myth_crc32(&out[data_start..]);
            if crc == u32::MAX { 1 } else { crc }
        }
    };

    out[0x00..0x02].copy_from_slice(&1i16.to_be_bytes());
    out[0x02..0x04].copy_from_slice(&1u16.to_be_bytes());
    out[0x04..0x24].copy_from_slice(&encode_mac_roman_c_string::<32>(name));
    out[0x24..0x28].copy_from_slice(&checksum.to_be_bytes());
    out[0x28..0x2c].copy_from_slice(&dir_offset_u32.to_be_bytes());
    out[0x2c..0x2e].copy_from_slice(&tag_count.to_be_bytes());
    out[0x2e..0x30].copy_from_slice(&(GorTagHeader::SIZE as u16).to_be_bytes());
    out[0x30..0x32].copy_from_slice(&flags.to_be_bytes());
    Ok(out)
}

pub fn read_gor_directory<R: Read + Seek>(
    reader: &mut R,
) -> Result<Option<(GorHeader, Vec<GorTagHeader>)>, M2Error> {
    let Some((header, _)) = read_gor_header(reader)? else {
        return Ok(None);
    };
    reader.seek(SeekFrom::Start(header.directory_offset as u64))?;
    let mut dir = vec![0u8; header.tag_count as usize * GorTagHeader::SIZE];
    reader.read_exact(&mut dir)?;
    let tags = dir
        .as_chunks::<{ GorTagHeader::SIZE }>()
        .0
        .iter()
        .map(|e| GorTagHeader::parse(e))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Some((header, tags)))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Cursor;

    pub(crate) fn gor(tags: &[(&[u8; 4], &[u8; 4], &[u8])]) -> Vec<u8> {
        let mut out = vec![0u8; GorHeader::DATA_START as usize];
        let mut dir = Vec::new();
        for (group, id, data) in tags {
            let mut e = [0u8; 64];
            e[..4].copy_from_slice(&id[..]);
            e[0x20..0x24].copy_from_slice(&group[..]);
            e[0x24..0x28].copy_from_slice(&id[..]);
            e[0x2a..0x2c].copy_from_slice(&7u16.to_be_bytes());
            e[0x30..0x34].copy_from_slice(&(out.len() as u32).to_be_bytes());
            e[0x34..0x38].copy_from_slice(&(data.len() as u32).to_be_bytes());
            e[0x3c..0x40].copy_from_slice(b"myth");
            out.extend_from_slice(data);
            dir.extend_from_slice(&e);
        }
        let dir_off = out.len() as u32;
        out[0..2].copy_from_slice(&1u16.to_be_bytes());
        out[2..4].copy_from_slice(&1u16.to_be_bytes());
        out[4..14].copy_from_slice(b"public.gor");
        out[0x28..0x2c].copy_from_slice(&dir_off.to_be_bytes());
        out[0x2c..0x2e].copy_from_slice(&(tags.len() as u16).to_be_bytes());
        out[0x2e..0x30].copy_from_slice(&64u16.to_be_bytes());
        out.extend_from_slice(&dir);
        out
    }

    #[test]
    fn a_synthetic_gor_reads_back() {
        let bytes = gor(&[(b"mesh", b"00tm", b"cells"), (b"soun", b"0801", b"pcm")]);
        let (h, tags) = read_gor_directory(&mut Cursor::new(&bytes))
            .unwrap()
            .unwrap();
        assert_eq!(h.name, "public.gor");
        assert_eq!(h.tag_count, 2);
        assert!(h.holds_its_data(&tags));
        assert_eq!(tags[0].group, FourCC(*b"mesh"));
        assert_eq!(tags[0].version, 7);
        assert_eq!(tags[1].offset, 0x80 + 5);
    }

    #[test]
    fn a_short_or_untiled_file_is_not_a_gor() {
        let mut bytes = gor(&[(b"mesh", b"00tm", b"cells")]);
        bytes.push(0);
        assert!(
            read_gor_directory(&mut Cursor::new(&bytes))
                .unwrap()
                .is_none()
        );
        assert!(
            read_gor_directory(&mut Cursor::new(&[0u8; 8]))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn write_gor_round_trips_through_directory_plugin_check_and_tag_archive() {
        let text_payload = crate::tfl::menus::pack_tfl_text_tag(b"Line one\r\nLine two\nLine 3");
        let entries = vec![
            GorTagEntry {
                name: "01 level mesh".to_string(),
                name_bytes: None,
                group: FourCC(*b"mesh"),
                id: FourCC(*b"01me"),
                reserved: 0,
                version: 7,
                unknown_2c: 2,
                flags: 3,
                user_data: 0x1122_3344,
                data: vec![0xaa; 64],
            },
            GorTagEntry::new(
                "01 prologue text",
                FourCC(*b"text"),
                FourCC(*b"01tx"),
                1,
                text_payload.clone(),
            ),
        ];
        let bytes = write_gor("custom_plugin.gor", 0x0004, None, &entries).unwrap();
        let file_len = bytes.len() as u64;

        let (header, tags) = read_gor_directory(&mut Cursor::new(&bytes))
            .unwrap()
            .expect("valid .gor directory");
        assert_eq!(header.r#type, 1);
        assert_eq!(header.version, 1);
        assert_eq!(header.name, "custom_plugin.gor");
        assert_eq!(header.flags, 0x0004);
        assert_ne!(header.checksum, u32::MAX);
        assert!(header.is_valid_external_plugin(file_len));
        assert!(header.holds_its_data(&tags));
        assert_eq!(tags.len(), 2);
        assert_eq!(tags[0].offset, GorHeader::DATA_START);
        assert_eq!(tags[0].size, 64);
        assert_eq!(tags[0].version, 7);
        assert_eq!(tags[0].unknown_2c, 2);
        assert_eq!(tags[0].flags, 3);
        assert_eq!(tags[0].user_data, 0x1122_3344);
        assert_eq!(tags[1].offset, GorHeader::DATA_START + 64);
        assert_eq!(tags[1].size, text_payload.len() as u32);

        let vfs = mandrake_common::MemoryVfs::new();
        vfs.insert("tags/plugins/custom_plugin.gor", bytes.clone());
        let archive =
            crate::TagArchive::open(&vfs, "tags/plugins/custom_plugin.gor").expect("TagArchive");
        assert_eq!(archive.format(), crate::ArchiveFormat::TflGor);
        assert_eq!(archive.tag_count(), 2);
        let mesh_entry = archive
            .find_tag_by_id(FourCC(*b"mesh"), FourCC(*b"01me"))
            .expect("mesh tag");
        assert_eq!(archive.get_tag_data(mesh_entry).unwrap(), vec![0xaa; 64]);
        let text_entry = archive
            .find_tag_by_id(FourCC(*b"text"), FourCC(*b"01tx"))
            .expect("text tag");
        let raw_text = archive.get_tag_data(text_entry).unwrap();
        assert_eq!(
            crate::tfl::menus::tfl_text(
                FourCC(*b"01tx"),
                text_entry.header.version as u16,
                &raw_text
            )
            .unwrap(),
            b"Line one\rLine two\rLine 3"
        );

        let overridden = write_gor("custom_plugin.gor", 0, Some(0x1234_5678), &entries).unwrap();
        let (h2, _) = read_gor_directory(&mut Cursor::new(&overridden))
            .unwrap()
            .unwrap();
        assert_eq!(h2.checksum, 0x1234_5678);

        let empty = write_gor("empty.gor", 0, None, &[]).unwrap();
        let (he, te) = read_gor_directory(&mut Cursor::new(&empty))
            .unwrap()
            .unwrap();
        assert_eq!(te.len(), 0);
        assert_ne!(he.checksum, u32::MAX);
    }
}
