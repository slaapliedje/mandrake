use std::fmt;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use flate2::Crc;
use flate2::read::DeflateDecoder;

const EOCD_SIGNATURE: u32 = 0x0605_4b50;
const CD_HEADER_SIGNATURE: u32 = 0x0201_4b50;
const LOCAL_HEADER_SIGNATURE: u32 = 0x0403_4b50;
const ZIP64_EOCD_LOCATOR_SIGNATURE: u32 = 0x0706_4b50;

const EOCD_MIN_SIZE: usize = 22;
const EOCD_MAX_COMMENT: usize = 65_535;
const ZIP64_LOCATOR_SIZE: u64 = 20;
const CD_HEADER_MIN_SIZE: usize = 46;
const LOCAL_HEADER_MIN_SIZE: usize = 30;

const FLAG_ENCRYPTED: u16 = 0x0001;

pub const METHOD_STORED: u16 = 0;
pub const METHOD_DEFLATE: u16 = 8;
pub const METHOD_DEFLATE64: u16 = 9;

pub const DEFAULT_MAX_ENTRIES: usize = 256;
pub const DEFAULT_MAX_CENTRAL_DIR_BYTES: u64 = 16 * 1024 * 1024;
pub const DEFAULT_MAX_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
pub const DEFAULT_MAX_TOTAL_BYTES: u64 = 1024 * 1024 * 1024;
pub const DEFAULT_RATIO_GUARD_THRESHOLD_BYTES: u64 = 64 * 1024;
pub const DEFAULT_MAX_EXPANSION_RATIO: u64 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ZipLimits {
    pub max_entries: usize,
    pub max_central_dir_bytes: u64,
    pub max_entry_bytes: u64,
    pub max_total_bytes: u64,
    pub ratio_threshold_bytes: u64,
    pub max_expansion_ratio: u64,
}

impl Default for ZipLimits {
    fn default() -> Self {
        Self {
            max_entries: DEFAULT_MAX_ENTRIES,
            max_central_dir_bytes: DEFAULT_MAX_CENTRAL_DIR_BYTES,
            max_entry_bytes: DEFAULT_MAX_ENTRY_BYTES,
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
            ratio_threshold_bytes: DEFAULT_RATIO_GUARD_THRESHOLD_BYTES,
            max_expansion_ratio: DEFAULT_MAX_EXPANSION_RATIO,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ZipError {
    Io(String),
    InvalidArchive(String),
    Zip64Unsupported,
    EncryptedEntry(String),
    UnsupportedCompression {
        name: String,
        method: u16,
    },
    UnsafePath(String),
    TooManyEntries {
        count: usize,
        max: usize,
    },
    EntryTooLarge {
        name: String,
        size: u64,
        max: u64,
    },
    TotalTooLarge {
        total: u64,
        max: u64,
    },
    SuspiciousRatio {
        name: String,
        compressed: u64,
        uncompressed: u64,
    },
    CrcMismatch {
        name: String,
        expected: u32,
        actual: u32,
    },
    SizeMismatch {
        name: String,
        expected: u64,
        actual: u64,
    },
}

impl fmt::Display for ZipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "I/O error reading ZIP archive: {msg}"),
            Self::InvalidArchive(msg) => write!(f, "Invalid ZIP archive: {msg}"),
            Self::Zip64Unsupported => write!(
                f,
                "ZIP64 archives are not supported. Re-pack as a standard ZIP or extract manually."
            ),
            Self::EncryptedEntry(name) => write!(
                f,
                "Encrypted ZIP entry `{name}` is not supported. Extract the archive manually first."
            ),
            Self::UnsupportedCompression { name, method } => {
                if *method == METHOD_DEFLATE64 {
                    write!(
                        f,
                        "ZIP entry `{name}` uses Deflate64 compression, which is not supported. Re-pack with standard Deflate or Store."
                    )
                } else {
                    write!(
                        f,
                        "ZIP entry `{name}` uses unsupported compression method {method} (only Store and Deflate are supported)."
                    )
                }
            }
            Self::UnsafePath(path) => write!(f, "Refused unsafe archive entry path `{path}`"),
            Self::TooManyEntries { count, max } => write!(
                f,
                "ZIP archive contains too many entries ({count}; maximum is {max})"
            ),
            Self::EntryTooLarge { name, size, max } => write!(
                f,
                "ZIP entry `{name}` exceeds maximum allowed size ({size} bytes > {max} bytes)"
            ),
            Self::TotalTooLarge { total, max } => write!(
                f,
                "ZIP archive uncompressed total exceeds limit ({total} bytes > {max} bytes)"
            ),
            Self::SuspiciousRatio {
                name,
                compressed,
                uncompressed,
            } => write!(
                f,
                "ZIP entry `{name}` rejected due to excessive compression ratio ({uncompressed} bytes from {compressed} compressed bytes)"
            ),
            Self::CrcMismatch {
                name,
                expected,
                actual,
            } => write!(
                f,
                "CRC-32 mismatch for ZIP entry `{name}` (expected 0x{expected:08x}, got 0x{actual:08x})"
            ),
            Self::SizeMismatch {
                name,
                expected,
                actual,
            } => write!(
                f,
                "Uncompressed size mismatch for ZIP entry `{name}` (expected {expected} bytes, got {actual} bytes)"
            ),
        }
    }
}

impl std::error::Error for ZipError {}

impl From<io::Error> for ZipError {
    fn from(err: io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZipEntryInfo {
    pub normalized_path: String,
    pub file_name: String,
    pub compression_method: u16,
    pub crc32: u32,
    pub compressed_size: u64,
    pub uncompressed_size: u64,
    pub local_header_offset: u64,
    pub flags: u16,
}

pub struct ZipArchiveReader<R: Read + Seek> {
    reader: R,
    file_len: u64,
    limits: ZipLimits,
    entries: Vec<ZipEntryInfo>,
}

impl ZipArchiveReader<File> {
    pub fn open(path: &Path) -> Result<Self, ZipError> {
        Self::open_with_limits(path, ZipLimits::default())
    }

    pub fn open_with_limits(path: &Path, limits: ZipLimits) -> Result<Self, ZipError> {
        let file = File::open(path)?;
        Self::from_reader_with_limits(file, limits)
    }
}

impl<R: Read + Seek> ZipArchiveReader<R> {
    pub fn from_reader(reader: R) -> Result<Self, ZipError> {
        Self::from_reader_with_limits(reader, ZipLimits::default())
    }

    pub fn from_reader_with_limits(mut reader: R, limits: ZipLimits) -> Result<Self, ZipError> {
        let file_len = reader.seek(SeekFrom::End(0))?;
        if file_len < EOCD_MIN_SIZE as u64 {
            return Err(ZipError::InvalidArchive(
                "file is shorter than a ZIP end-of-central-directory record".to_owned(),
            ));
        }

        let eocd = locate_eocd(&mut reader, file_len)?;
        if eocd.disk_num == u16::MAX
            || eocd.cd_disk == u16::MAX
            || eocd.disk_entries == u16::MAX
            || eocd.total_entries == u16::MAX
            || eocd.cd_size == u32::MAX
            || eocd.cd_offset == u32::MAX
        {
            return Err(ZipError::Zip64Unsupported);
        }

        if has_zip64_locator(&mut reader, eocd.offset)? {
            return Err(ZipError::Zip64Unsupported);
        }

        if eocd.disk_num != 0 || eocd.cd_disk != 0 || eocd.disk_entries != eocd.total_entries {
            return Err(ZipError::InvalidArchive(
                "multi-disk ZIP archives are not supported".to_owned(),
            ));
        }

        let cd_offset = u64::from(eocd.cd_offset);
        let cd_size = u64::from(eocd.cd_size);
        if cd_offset
            .checked_add(cd_size)
            .is_none_or(|end| end > eocd.offset)
        {
            return Err(ZipError::InvalidArchive(
                "central directory extends beyond end-of-central-directory record".to_owned(),
            ));
        }

        let raw_cap = limits.max_entries.saturating_mul(4).max(1024);
        if usize::from(eocd.total_entries) > raw_cap {
            return Err(ZipError::TooManyEntries {
                count: usize::from(eocd.total_entries),
                max: limits.max_entries,
            });
        }

        if cd_size > limits.max_central_dir_bytes {
            return Err(ZipError::InvalidArchive(format!(
                "central directory size ({cd_size} bytes) exceeds limit ({} bytes)",
                limits.max_central_dir_bytes
            )));
        }

        reader.seek(SeekFrom::Start(cd_offset))?;
        let mut cd_buf = vec![0u8; cd_size as usize];
        reader.read_exact(&mut cd_buf)?;

        let mut cursor = 0usize;
        let mut entries = Vec::new();
        let mut total_uncompressed: u64 = 0;

        for _ in 0..eocd.total_entries {
            if cursor + CD_HEADER_MIN_SIZE > cd_buf.len() {
                return Err(ZipError::InvalidArchive(
                    "truncated central directory entry".to_owned(),
                ));
            }
            let sig = read_u32_le(&cd_buf, cursor);
            if sig != CD_HEADER_SIGNATURE {
                return Err(ZipError::InvalidArchive(
                    "invalid central directory header signature".to_owned(),
                ));
            }

            let flags = read_u16_le(&cd_buf, cursor + 8);
            let compression_method = read_u16_le(&cd_buf, cursor + 10);
            let crc32 = read_u32_le(&cd_buf, cursor + 16);
            let comp_size_u32 = read_u32_le(&cd_buf, cursor + 20);
            let uncomp_size_u32 = read_u32_le(&cd_buf, cursor + 24);
            let name_len = usize::from(read_u16_le(&cd_buf, cursor + 28));
            let extra_len = usize::from(read_u16_le(&cd_buf, cursor + 30));
            let comment_len = usize::from(read_u16_le(&cd_buf, cursor + 32));
            let local_header_offset_u32 = read_u32_le(&cd_buf, cursor + 42);

            let var_end = cursor + CD_HEADER_MIN_SIZE + name_len + extra_len + comment_len;
            if var_end > cd_buf.len() {
                return Err(ZipError::InvalidArchive(
                    "central directory entry variable fields exceed directory bounds".to_owned(),
                ));
            }

            let name_bytes =
                &cd_buf[cursor + CD_HEADER_MIN_SIZE..cursor + CD_HEADER_MIN_SIZE + name_len];
            cursor = var_end;

            if comp_size_u32 == u32::MAX
                || uncomp_size_u32 == u32::MAX
                || local_header_offset_u32 == u32::MAX
            {
                return Err(ZipError::Zip64Unsupported);
            }

            let Some((normalized_path, file_name)) = sanitize_zip_entry_path(name_bytes)? else {
                continue;
            };

            if entries.len() >= limits.max_entries {
                return Err(ZipError::TooManyEntries {
                    count: entries.len() + 1,
                    max: limits.max_entries,
                });
            }

            if (flags & FLAG_ENCRYPTED) != 0 {
                return Err(ZipError::EncryptedEntry(normalized_path));
            }

            if compression_method != METHOD_STORED && compression_method != METHOD_DEFLATE {
                return Err(ZipError::UnsupportedCompression {
                    name: normalized_path,
                    method: compression_method,
                });
            }

            let compressed_size = u64::from(comp_size_u32);
            let uncompressed_size = u64::from(uncomp_size_u32);
            let local_header_offset = u64::from(local_header_offset_u32);

            if compression_method == METHOD_STORED && compressed_size != uncompressed_size {
                return Err(ZipError::InvalidArchive(format!(
                    "stored entry `{normalized_path}` has mismatched compressed/uncompressed sizes"
                )));
            }

            if uncompressed_size > limits.max_entry_bytes {
                return Err(ZipError::EntryTooLarge {
                    name: normalized_path,
                    size: uncompressed_size,
                    max: limits.max_entry_bytes,
                });
            }

            total_uncompressed = total_uncompressed.checked_add(uncompressed_size).ok_or(
                ZipError::TotalTooLarge {
                    total: u64::MAX,
                    max: limits.max_total_bytes,
                },
            )?;
            if total_uncompressed > limits.max_total_bytes {
                return Err(ZipError::TotalTooLarge {
                    total: total_uncompressed,
                    max: limits.max_total_bytes,
                });
            }

            check_expansion_ratio(&normalized_path, compressed_size, uncompressed_size, limits)?;

            if local_header_offset >= cd_offset {
                return Err(ZipError::InvalidArchive(format!(
                    "local file header offset for `{normalized_path}` is out of bounds"
                )));
            }

            entries.push(ZipEntryInfo {
                normalized_path,
                file_name,
                compression_method,
                crc32,
                compressed_size,
                uncompressed_size,
                local_header_offset,
                flags,
            });
        }

        Ok(Self {
            reader,
            file_len,
            limits,
            entries,
        })
    }

    pub fn entries(&self) -> &[ZipEntryInfo] {
        &self.entries
    }

    pub fn extract_to_vec(&mut self, index: usize) -> Result<Vec<u8>, ZipError> {
        let entry = self
            .entries
            .get(index)
            .ok_or_else(|| ZipError::InvalidArchive(format!("entry index {index} out of range")))?
            .clone();
        let cap = usize::try_from(entry.uncompressed_size).unwrap_or(0);
        let mut out = Vec::with_capacity(cap.min(16 * 1024 * 1024));
        self.extract_entry_to_writer(&entry, &mut out)?;
        Ok(out)
    }

    pub fn extract_to_writer<W: Write>(
        &mut self,
        index: usize,
        writer: &mut W,
    ) -> Result<u64, ZipError> {
        let entry = self
            .entries
            .get(index)
            .ok_or_else(|| ZipError::InvalidArchive(format!("entry index {index} out of range")))?
            .clone();
        self.extract_entry_to_writer(&entry, writer)
    }

    fn extract_entry_to_writer<W: Write>(
        &mut self,
        entry: &ZipEntryInfo,
        writer: &mut W,
    ) -> Result<u64, ZipError> {
        self.reader
            .seek(SeekFrom::Start(entry.local_header_offset))?;
        let mut lh = [0u8; LOCAL_HEADER_MIN_SIZE];
        self.reader.read_exact(&mut lh)?;
        if read_u32_le(&lh, 0) != LOCAL_HEADER_SIGNATURE {
            return Err(ZipError::InvalidArchive(format!(
                "invalid local file header signature for `{}`",
                entry.normalized_path
            )));
        }

        let lh_flags = read_u16_le(&lh, 6);
        let lh_method = read_u16_le(&lh, 8);
        let lh_name_len = u64::from(read_u16_le(&lh, 26));
        let lh_extra_len = u64::from(read_u16_le(&lh, 28));

        if (lh_flags & FLAG_ENCRYPTED) != 0 {
            return Err(ZipError::EncryptedEntry(entry.normalized_path.clone()));
        }
        if lh_method != entry.compression_method {
            return Err(ZipError::InvalidArchive(format!(
                "local header compression method mismatch for `{}`",
                entry.normalized_path
            )));
        }

        let data_start = entry
            .local_header_offset
            .checked_add(LOCAL_HEADER_MIN_SIZE as u64)
            .and_then(|v| v.checked_add(lh_name_len))
            .and_then(|v| v.checked_add(lh_extra_len))
            .ok_or_else(|| ZipError::InvalidArchive("local header offset overflow".to_owned()))?;
        let data_end = data_start
            .checked_add(entry.compressed_size)
            .ok_or_else(|| ZipError::InvalidArchive("entry data offset overflow".to_owned()))?;
        if data_end > self.file_len {
            return Err(ZipError::InvalidArchive(format!(
                "compressed payload for `{}` extends beyond archive end",
                entry.normalized_path
            )));
        }

        self.reader.seek(SeekFrom::Start(data_start))?;
        let limits = self.limits;
        let limited = self.reader.by_ref().take(entry.compressed_size);

        let written = match entry.compression_method {
            METHOD_STORED => stream_verified(limits, entry, limited, writer)?,
            METHOD_DEFLATE => {
                let decoder = DeflateDecoder::new(limited);
                stream_verified(limits, entry, decoder, writer)?
            }
            method => {
                return Err(ZipError::UnsupportedCompression {
                    name: entry.normalized_path.clone(),
                    method,
                });
            }
        };

        Ok(written)
    }
}

fn stream_verified<S: Read, W: Write>(
    limits: ZipLimits,
    entry: &ZipEntryInfo,
    mut source: S,
    writer: &mut W,
) -> Result<u64, ZipError> {
    let mut buf = [0u8; 32 * 1024];
    let mut crc = Crc::new();
    let mut actual_size: u64 = 0;

    loop {
        let n = source.read(&mut buf)?;
        if n == 0 {
            break;
        }
        actual_size = actual_size
            .checked_add(n as u64)
            .ok_or_else(|| ZipError::EntryTooLarge {
                name: entry.normalized_path.clone(),
                size: u64::MAX,
                max: limits.max_entry_bytes,
            })?;

        if actual_size > limits.max_entry_bytes {
            return Err(ZipError::EntryTooLarge {
                name: entry.normalized_path.clone(),
                size: actual_size,
                max: limits.max_entry_bytes,
            });
        }
        // Abort early if the inflated stream exceeds the declared size or expansion ratio.
        check_expansion_ratio(
            &entry.normalized_path,
            entry.compressed_size,
            actual_size,
            limits,
        )?;
        if actual_size > entry.uncompressed_size {
            return Err(ZipError::SizeMismatch {
                name: entry.normalized_path.clone(),
                expected: entry.uncompressed_size,
                actual: actual_size,
            });
        }

        crc.update(&buf[..n]);
        writer.write_all(&buf[..n])?;
    }

    if actual_size != entry.uncompressed_size {
        return Err(ZipError::SizeMismatch {
            name: entry.normalized_path.clone(),
            expected: entry.uncompressed_size,
            actual: actual_size,
        });
    }

    let actual_crc = crc.sum();
    if actual_crc != entry.crc32 {
        return Err(ZipError::CrcMismatch {
            name: entry.normalized_path.clone(),
            expected: entry.crc32,
            actual: actual_crc,
        });
    }

    Ok(actual_size)
}

struct EocdRecord {
    offset: u64,
    disk_num: u16,
    cd_disk: u16,
    disk_entries: u16,
    total_entries: u16,
    cd_size: u32,
    cd_offset: u32,
}

fn locate_eocd<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<EocdRecord, ZipError> {
    let tail_len = file_len.min((EOCD_MIN_SIZE + EOCD_MAX_COMMENT) as u64) as usize;
    let tail_start = file_len - tail_len as u64;
    reader.seek(SeekFrom::Start(tail_start))?;
    let mut tail = vec![0u8; tail_len];
    reader.read_exact(&mut tail)?;

    let mut pos = tail_len - EOCD_MIN_SIZE;
    loop {
        if read_u32_le(&tail, pos) == EOCD_SIGNATURE {
            let comment_len = usize::from(read_u16_le(&tail, pos + 20));
            if pos + EOCD_MIN_SIZE + comment_len == tail_len {
                return Ok(EocdRecord {
                    offset: tail_start + pos as u64,
                    disk_num: read_u16_le(&tail, pos + 4),
                    cd_disk: read_u16_le(&tail, pos + 6),
                    disk_entries: read_u16_le(&tail, pos + 8),
                    total_entries: read_u16_le(&tail, pos + 10),
                    cd_size: read_u32_le(&tail, pos + 12),
                    cd_offset: read_u32_le(&tail, pos + 16),
                });
            }
        }
        if pos == 0 {
            break;
        }
        pos -= 1;
    }

    Err(ZipError::InvalidArchive(
        "could not locate ZIP end-of-central-directory record".to_owned(),
    ))
}

fn has_zip64_locator<R: Read + Seek>(reader: &mut R, eocd_offset: u64) -> Result<bool, ZipError> {
    if eocd_offset < ZIP64_LOCATOR_SIZE {
        return Ok(false);
    }
    reader.seek(SeekFrom::Start(eocd_offset - ZIP64_LOCATOR_SIZE))?;
    let mut sig = [0u8; 4];
    reader.read_exact(&mut sig)?;
    Ok(u32::from_le_bytes(sig) == ZIP64_EOCD_LOCATOR_SIGNATURE)
}

fn check_expansion_ratio(
    name: &str,
    compressed_size: u64,
    uncompressed_size: u64,
    limits: ZipLimits,
) -> Result<(), ZipError> {
    if uncompressed_size > limits.ratio_threshold_bytes {
        let max_for_compressed = compressed_size.saturating_mul(limits.max_expansion_ratio);
        if compressed_size == 0 || uncompressed_size > max_for_compressed {
            return Err(ZipError::SuspiciousRatio {
                name: name.to_owned(),
                compressed: compressed_size,
                uncompressed: uncompressed_size,
            });
        }
    }
    Ok(())
}

pub(crate) fn normalize_windows_name(name: &str) -> &str {
    name.trim_end_matches(['.', ' '])
}

pub(crate) fn is_windows_reserved_name(name: &str) -> bool {
    let trimmed = normalize_windows_name(name);
    if trimmed.is_empty() {
        return true;
    }
    let stem = trimmed
        .split('.')
        .next()
        .unwrap_or(trimmed)
        .trim_end_matches(' ');
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub fn sanitize_zip_entry_path(raw: &[u8]) -> Result<Option<(String, String)>, ZipError> {
    if raw.contains(&0) {
        return Err(ZipError::UnsafePath(
            String::from_utf8_lossy(raw).into_owned(),
        ));
    }

    let decoded = String::from_utf8_lossy(raw);
    let normalized = decoded.replace('\\', "/");
    if normalized.is_empty() {
        return Err(ZipError::UnsafePath(String::new()));
    }
    if normalized.starts_with('/') {
        return Err(ZipError::UnsafePath(normalized));
    }
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(ZipError::UnsafePath(normalized));
    }

    let is_dir = normalized.ends_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for segment in normalized.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        let win_norm = normalize_windows_name(segment);
        if segment == ".."
            || segment.contains(':')
            || win_norm.is_empty()
            || win_norm == "."
            || win_norm == ".."
            || is_windows_reserved_name(segment)
        {
            return Err(ZipError::UnsafePath(normalized));
        }
        parts.push(segment);
    }

    if is_dir || parts.is_empty() {
        return Ok(None);
    }

    if parts.contains(&"__MACOSX") {
        return Ok(None);
    }
    let file_name = *parts.last().expect("non-empty parts");
    if file_name == ".DS_Store" || file_name.starts_with("._") {
        return Ok(None);
    }

    Ok(Some((parts.join("/"), file_name.to_owned())))
}

pub fn is_zip_magic(header: &[u8]) -> bool {
    header.len() >= 4 && matches!(&header[..4], b"PK\x03\x04" | b"PK\x05\x06" | b"PK\x07\x08")
}

fn read_u16_le(buf: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([buf[offset], buf[offset + 1]])
}

fn read_u32_le(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

#[cfg(test)]
pub(crate) mod test_zip_builder {
    use flate2::write::DeflateEncoder;
    use flate2::{Compression, Crc};
    use std::io::Write;

    use super::{
        CD_HEADER_SIGNATURE, EOCD_SIGNATURE, LOCAL_HEADER_SIGNATURE, METHOD_DEFLATE, METHOD_STORED,
    };

    pub struct ZipSpecEntry<'a> {
        pub name: &'a str,
        pub data: &'a [u8],
        pub method: u16,
        pub flags: u16,
        pub corrupt_crc: bool,
        pub override_uncompressed: Option<u32>,
    }

    impl<'a> ZipSpecEntry<'a> {
        pub fn stored(name: &'a str, data: &'a [u8]) -> Self {
            Self {
                name,
                data,
                method: METHOD_STORED,
                flags: 0,
                corrupt_crc: false,
                override_uncompressed: None,
            }
        }

        pub fn deflated(name: &'a str, data: &'a [u8]) -> Self {
            Self {
                name,
                data,
                method: METHOD_DEFLATE,
                flags: 0,
                corrupt_crc: false,
                override_uncompressed: None,
            }
        }
    }

    pub fn build_zip(entries: &[ZipSpecEntry<'_>]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();

        for entry in entries {
            let local_offset = out.len() as u32;
            let mut crc = Crc::new();
            crc.update(entry.data);
            let mut crc_sum = crc.sum();
            if entry.corrupt_crc {
                crc_sum ^= 0xFFFF_FFFF;
            }

            let compressed = match entry.method {
                METHOD_DEFLATE => {
                    let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
                    enc.write_all(entry.data).unwrap();
                    enc.finish().unwrap()
                }
                _ => entry.data.to_vec(),
            };
            let uncomp_len = entry
                .override_uncompressed
                .unwrap_or(entry.data.len() as u32);
            let comp_len = compressed.len() as u32;
            let name_bytes = entry.name.as_bytes();

            out.extend_from_slice(&LOCAL_HEADER_SIGNATURE.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&entry.flags.to_le_bytes());
            out.extend_from_slice(&entry.method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc_sum.to_le_bytes());
            out.extend_from_slice(&comp_len.to_le_bytes());
            out.extend_from_slice(&uncomp_len.to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(&compressed);

            cd.extend_from_slice(&CD_HEADER_SIGNATURE.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&entry.flags.to_le_bytes());
            cd.extend_from_slice(&entry.method.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&crc_sum.to_le_bytes());
            cd.extend_from_slice(&comp_len.to_le_bytes());
            cd.extend_from_slice(&uncomp_len.to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&local_offset.to_le_bytes());
            cd.extend_from_slice(name_bytes);
        }

        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        out.extend_from_slice(&cd);

        let count = entries.len() as u16;
        out.extend_from_slice(&EOCD_SIGNATURE.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::test_zip_builder::{ZipSpecEntry, build_zip};
    use super::*;

    #[test]
    fn stored_and_deflate_round_trip_and_macos_metadata_skipped() {
        let payload_a = b"Hello Myth II Stored Plugin Payload";
        let payload_b = b"Repeated data for deflate compression! ".repeat(64);
        let bytes = build_zip(&[
            ZipSpecEntry::stored("__MACOSX/._MyMod", b"appledouble"),
            ZipSpecEntry::stored("MyMod/.DS_Store", b"dsstore"),
            ZipSpecEntry::stored("MyMod/._Shadow", b"resourcefork"),
            ZipSpecEntry::stored("MyMod/nested\\stored.bin", payload_a),
            ZipSpecEntry::deflated("MyMod/nested/deflated.bin", &payload_b),
        ]);

        let mut reader = ZipArchiveReader::from_reader(Cursor::new(bytes)).expect("open zip");
        assert_eq!(reader.entries().len(), 2);
        assert_eq!(
            reader.entries()[0].normalized_path,
            "MyMod/nested/stored.bin"
        );
        assert_eq!(reader.entries()[0].file_name, "stored.bin");
        assert_eq!(
            reader.entries()[1].normalized_path,
            "MyMod/nested/deflated.bin"
        );
        assert_eq!(reader.extract_to_vec(0).unwrap(), payload_a);
        assert_eq!(reader.extract_to_vec(1).unwrap(), payload_b);
    }

    #[test]
    fn rejects_crc_mismatch() {
        let mut entry = ZipSpecEntry::deflated("plugin.bin", b"some plugin bytes");
        entry.corrupt_crc = true;
        let bytes = build_zip(&[entry]);
        let mut reader = ZipArchiveReader::from_reader(Cursor::new(bytes)).expect("open zip");
        let err = reader.extract_to_vec(0).unwrap_err();
        assert!(matches!(err, ZipError::CrcMismatch { .. }));
    }

    #[test]
    fn rejects_zip_slip_traversal_absolute_drive_and_nul() {
        for bad_path in [
            "../evil",
            "ok/../../evil",
            "/etc/passwd",
            "\\windows\\system32\\cmd.exe",
            "C:\\evil\\mod",
            "D:evil",
            "bad\0name",
        ] {
            let bytes = build_zip(&[ZipSpecEntry::stored(bad_path, b"x")]);
            let err = ZipArchiveReader::from_reader(Cursor::new(bytes))
                .err()
                .expect("unsafe path must fail");
            assert!(
                matches!(err, ZipError::UnsafePath(_)),
                "expected UnsafePath for {bad_path:?}, got {err:?}"
            );
        }
    }

    #[test]
    fn rejects_zip_bomb_ratio_and_size_and_entry_limits() {
        let zeros = vec![0u8; 128 * 1024];
        let bomb = build_zip(&[ZipSpecEntry::deflated("bomb.bin", &zeros)]);
        let err = ZipArchiveReader::from_reader(Cursor::new(bomb))
            .err()
            .expect("high ratio must be rejected");
        assert!(matches!(err, ZipError::SuspiciousRatio { .. }));

        let small_limits = ZipLimits {
            max_entries: 2,
            max_central_dir_bytes: DEFAULT_MAX_CENTRAL_DIR_BYTES,
            max_entry_bytes: 100,
            max_total_bytes: 150,
            ratio_threshold_bytes: 64 * 1024,
            max_expansion_ratio: 100,
        };
        let too_big = build_zip(&[ZipSpecEntry::stored("big.bin", &[1u8; 101])]);
        assert!(matches!(
            ZipArchiveReader::from_reader_with_limits(Cursor::new(too_big), small_limits),
            Err(ZipError::EntryTooLarge { .. })
        ));

        let too_many_total = build_zip(&[
            ZipSpecEntry::stored("a.bin", &[1u8; 80]),
            ZipSpecEntry::stored("b.bin", &[2u8; 80]),
        ]);
        assert!(matches!(
            ZipArchiveReader::from_reader_with_limits(Cursor::new(too_many_total), small_limits),
            Err(ZipError::TotalTooLarge { .. })
        ));

        let too_many_entries = build_zip(&[
            ZipSpecEntry::stored("a.bin", b"1"),
            ZipSpecEntry::stored("b.bin", b"2"),
            ZipSpecEntry::stored("c.bin", b"3"),
        ]);
        assert!(matches!(
            ZipArchiveReader::from_reader_with_limits(Cursor::new(too_many_entries), small_limits),
            Err(ZipError::TooManyEntries { .. })
        ));
    }

    #[test]
    fn rejects_encrypted_deflate64_and_zip64() {
        let mut encrypted = ZipSpecEntry::stored("secret.bin", b"hidden");
        encrypted.flags = FLAG_ENCRYPTED;
        let enc_zip = build_zip(&[encrypted]);
        assert!(matches!(
            ZipArchiveReader::from_reader(Cursor::new(enc_zip)),
            Err(ZipError::EncryptedEntry(_))
        ));

        let mut deflate64 = ZipSpecEntry::stored("d64.bin", b"data");
        deflate64.method = METHOD_DEFLATE64;
        let d64_zip = build_zip(&[deflate64]);
        let err = ZipArchiveReader::from_reader(Cursor::new(d64_zip))
            .err()
            .expect("deflate64 must fail");
        assert!(matches!(
            err,
            ZipError::UnsupportedCompression {
                method: METHOD_DEFLATE64,
                ..
            }
        ));
        assert!(err.to_string().contains("Deflate64"));

        let mut zip64_eocd = vec![0u8; 22];
        zip64_eocd[0..4].copy_from_slice(&EOCD_SIGNATURE.to_le_bytes());
        zip64_eocd[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
        zip64_eocd[10..12].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(matches!(
            ZipArchiveReader::from_reader(Cursor::new(zip64_eocd)),
            Err(ZipError::Zip64Unsupported)
        ));
    }

    #[test]
    fn rejects_windows_reserved_device_names_and_dot_space_segments() {
        for bad_path in [
            "CON",
            "con.txt",
            "NUL.tag",
            "aux.",
            "PRN ",
            "COM1",
            "com9.gor",
            "LPT1.bin",
            "lpt9 .tag",
            "Bundle/CON.tag",
            "CON/mod.tag",
            "Bundle/...",
            "Bundle/.. ",
            "Bundle/ . ",
        ] {
            let bytes = build_zip(&[ZipSpecEntry::stored(bad_path, b"x")]);
            let err = ZipArchiveReader::from_reader(Cursor::new(bytes))
                .err()
                .expect("reserved or dot/space path must fail");
            assert!(
                matches!(err, ZipError::UnsafePath(_)),
                "expected UnsafePath for {bad_path:?}, got {err:?}"
            );
        }
    }

    #[test]
    fn rejects_oversized_central_directory_before_allocation() {
        struct SparseTailReader {
            len: u64,
            pos: u64,
            tail_start: u64,
            tail: Vec<u8>,
        }

        impl Read for SparseTailReader {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.pos >= self.len {
                    return Ok(0);
                }
                let avail = (self.len - self.pos).min(buf.len() as u64) as usize;
                for (i, slot) in buf[..avail].iter_mut().enumerate() {
                    let abs = self.pos + i as u64;
                    *slot = if abs >= self.tail_start {
                        self.tail[(abs - self.tail_start) as usize]
                    } else {
                        0
                    };
                }
                self.pos += avail as u64;
                Ok(avail)
            }
        }

        impl Seek for SparseTailReader {
            fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
                let next = match style {
                    SeekFrom::Start(n) => n as i64,
                    SeekFrom::End(n) => self.len as i64 + n,
                    SeekFrom::Current(n) => self.pos as i64 + n,
                };
                if next < 0 {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, "negative seek"));
                }
                self.pos = next as u64;
                Ok(self.pos)
            }
        }

        let huge_cd_size = DEFAULT_MAX_CENTRAL_DIR_BYTES as u32 + 64;
        let mut eocd = vec![0u8; EOCD_MIN_SIZE];
        eocd[0..4].copy_from_slice(&EOCD_SIGNATURE.to_le_bytes());
        eocd[8..10].copy_from_slice(&1u16.to_le_bytes());
        eocd[10..12].copy_from_slice(&1u16.to_le_bytes());
        eocd[12..16].copy_from_slice(&huge_cd_size.to_le_bytes());
        eocd[16..20].copy_from_slice(&0u32.to_le_bytes());

        let reader = SparseTailReader {
            len: u64::from(huge_cd_size) + EOCD_MIN_SIZE as u64,
            pos: 0,
            tail_start: u64::from(huge_cd_size),
            tail: eocd,
        };
        let err = ZipArchiveReader::from_reader(reader)
            .err()
            .expect("oversized central directory must fail");
        assert!(
            matches!(err, ZipError::InvalidArchive(ref msg) if msg.contains("central directory size")),
            "unexpected error: {err:?}"
        );
    }
}
