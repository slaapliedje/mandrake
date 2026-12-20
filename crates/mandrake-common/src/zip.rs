use std::fmt;
#[cfg(not(target_arch = "wasm32"))]
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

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
const UNIX_FILE_TYPE_MASK: u32 = 0o170000;
const UNIX_SYMLINK_TYPE: u32 = 0o120000;

pub const METHOD_STORED: u16 = 0;
pub const METHOD_DEFLATE: u16 = 8;
pub const METHOD_DEFLATE64: u16 = 9;

pub const DEFAULT_MAX_ENTRIES: usize = 256;
pub const DEFAULT_MAX_CENTRAL_DIR_BYTES: u64 = 16 * 1024 * 1024;
pub const DEFAULT_MAX_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
pub const DEFAULT_MAX_TOTAL_BYTES: u64 = 1024 * 1024 * 1024;
pub const DEFAULT_RATIO_GUARD_THRESHOLD_BYTES: u64 = 16 * 1024 * 1024;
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
    SymlinkEntry(String),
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
            Self::SymlinkEntry(name) => {
                write!(f, "Symbolic link ZIP entry `{name}` is not allowed.")
            }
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

#[cfg(not(target_arch = "wasm32"))]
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

            let version_made_by_os = cd_buf[cursor + 5];
            let flags = read_u16_le(&cd_buf, cursor + 8);
            let compression_method = read_u16_le(&cd_buf, cursor + 10);
            let crc32 = read_u32_le(&cd_buf, cursor + 16);
            let comp_size_u32 = read_u32_le(&cd_buf, cursor + 20);
            let uncomp_size_u32 = read_u32_le(&cd_buf, cursor + 24);
            let name_len = usize::from(read_u16_le(&cd_buf, cursor + 28));
            let extra_len = usize::from(read_u16_le(&cd_buf, cursor + 30));
            let comment_len = usize::from(read_u16_le(&cd_buf, cursor + 32));
            let external_attrs = read_u32_le(&cd_buf, cursor + 38);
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

            let is_unix_made = matches!(version_made_by_os, 3 | 19);
            if is_unix_made && ((external_attrs >> 16) & UNIX_FILE_TYPE_MASK) == UNIX_SYMLINK_TYPE {
                return Err(ZipError::SymlinkEntry(
                    String::from_utf8_lossy(name_bytes).into_owned(),
                ));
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
        check_expansion_ratio(
            &entry.normalized_path,
            entry.compressed_size,
            entry.uncompressed_size,
            self.limits,
        )?;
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

        match entry.compression_method {
            METHOD_STORED => stream_stored(limits, entry, limited, writer),
            METHOD_DEFLATE => stream_deflate(limits, entry, limited, writer),
            method => Err(ZipError::UnsupportedCompression {
                name: entry.normalized_path.clone(),
                method,
            }),
        }
    }
}

struct VerifiedSink<'a, W: Write> {
    limits: ZipLimits,
    entry: &'a ZipEntryInfo,
    writer: &'a mut W,
    crc: Crc32,
    actual_size: u64,
}

impl<'a, W: Write> VerifiedSink<'a, W> {
    fn new(limits: ZipLimits, entry: &'a ZipEntryInfo, writer: &'a mut W) -> Self {
        Self {
            limits,
            entry,
            writer,
            crc: Crc32::new(),
            actual_size: 0,
        }
    }

    fn write_chunk(&mut self, bytes: &[u8]) -> Result<(), ZipError> {
        if bytes.is_empty() {
            return Ok(());
        }
        self.actual_size = self
            .actual_size
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| ZipError::EntryTooLarge {
                name: self.entry.normalized_path.clone(),
                size: u64::MAX,
                max: self.limits.max_entry_bytes,
            })?;

        if self.actual_size > self.limits.max_entry_bytes {
            return Err(ZipError::EntryTooLarge {
                name: self.entry.normalized_path.clone(),
                size: self.actual_size,
                max: self.limits.max_entry_bytes,
            });
        }
        check_expansion_ratio(
            &self.entry.normalized_path,
            self.entry.compressed_size,
            self.actual_size,
            self.limits,
        )?;
        if self.actual_size > self.entry.uncompressed_size {
            return Err(ZipError::SizeMismatch {
                name: self.entry.normalized_path.clone(),
                expected: self.entry.uncompressed_size,
                actual: self.actual_size,
            });
        }
        self.crc.update(bytes);
        self.writer.write_all(bytes)?;
        Ok(())
    }

    fn finish(self) -> Result<u64, ZipError> {
        if self.actual_size != self.entry.uncompressed_size {
            return Err(ZipError::SizeMismatch {
                name: self.entry.normalized_path.clone(),
                expected: self.entry.uncompressed_size,
                actual: self.actual_size,
            });
        }
        let actual_crc = self.crc.finalize();
        if actual_crc != self.entry.crc32 {
            return Err(ZipError::CrcMismatch {
                name: self.entry.normalized_path.clone(),
                expected: self.entry.crc32,
                actual: actual_crc,
            });
        }
        Ok(self.actual_size)
    }
}

fn stream_stored<S: Read, W: Write>(
    limits: ZipLimits,
    entry: &ZipEntryInfo,
    mut source: S,
    writer: &mut W,
) -> Result<u64, ZipError> {
    let mut sink = VerifiedSink::new(limits, entry, writer);
    let mut buf = [0u8; 32 * 1024];
    loop {
        let n = source.read(&mut buf)?;
        if n == 0 {
            break;
        }
        sink.write_chunk(&buf[..n])?;
    }
    sink.finish()
}

fn stream_deflate<S: Read, W: Write>(
    limits: ZipLimits,
    entry: &ZipEntryInfo,
    source: S,
    writer: &mut W,
) -> Result<u64, ZipError> {
    let mut sink = VerifiedSink::new(limits, entry, writer);
    inflate_deflate(source, &mut sink)?;
    sink.finish()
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

pub fn normalize_windows_name(name: &str) -> &str {
    name.trim_end_matches(['.', ' '])
}

pub fn is_windows_reserved_name(name: &str) -> bool {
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
    if raw.iter().any(|&b| b < 0x20 || b == 0x7f) {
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

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xedb8_8320;
            } else {
                crc >>= 1;
            }
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

struct Crc32(u32);

impl Crc32 {
    const fn new() -> Self {
        Self(0xffff_ffff)
    }

    fn update(&mut self, data: &[u8]) {
        for &byte in data {
            let idx = ((self.0 ^ u32::from(byte)) & 0xff) as usize;
            self.0 = (self.0 >> 8) ^ CRC32_TABLE[idx];
        }
    }

    const fn finalize(self) -> u32 {
        !self.0
    }
}

pub fn crc32(data: &[u8]) -> u32 {
    let mut c = Crc32::new();
    c.update(data);
    c.finalize()
}

const DEFLATE_WINDOW_SIZE: usize = 32_768;
const MAX_HUFFMAN_BITS: usize = 15;
const CODE_LENGTH_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];
const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

struct BitReader<R: Read> {
    reader: R,
    buf: [u8; 4096],
    pos: usize,
    len: usize,
    bits: u64,
    bit_count: u8,
}

impl<R: Read> BitReader<R> {
    fn new(reader: R) -> Self {
        Self {
            reader,
            buf: [0u8; 4096],
            pos: 0,
            len: 0,
            bits: 0,
            bit_count: 0,
        }
    }

    fn read_byte(&mut self) -> Result<Option<u8>, ZipError> {
        if self.pos >= self.len {
            self.len = self.reader.read(&mut self.buf)?;
            self.pos = 0;
            if self.len == 0 {
                return Ok(None);
            }
        }
        let b = self.buf[self.pos];
        self.pos += 1;
        Ok(Some(b))
    }

    fn ensure_bits(&mut self, n: u8) -> Result<(), ZipError> {
        while self.bit_count < n {
            let Some(b) = self.read_byte()? else {
                return Err(ZipError::InvalidArchive(
                    "unexpected end of deflate stream".to_owned(),
                ));
            };
            self.bits |= u64::from(b) << self.bit_count;
            self.bit_count += 8;
        }
        Ok(())
    }

    fn read_bits(&mut self, n: u8) -> Result<u32, ZipError> {
        if n == 0 {
            return Ok(0);
        }
        self.ensure_bits(n)?;
        let mask = (1u64 << n) - 1;
        let val = (self.bits & mask) as u32;
        self.bits >>= n;
        self.bit_count -= n;
        Ok(val)
    }

    fn align_to_byte(&mut self) {
        let discard = self.bit_count % 8;
        self.bits >>= discard;
        self.bit_count -= discard;
    }

    fn read_exact_aligned(&mut self, dst: &mut [u8]) -> Result<(), ZipError> {
        let mut idx = 0;
        while idx < dst.len() && self.bit_count >= 8 {
            dst[idx] = (self.bits & 0xff) as u8;
            self.bits >>= 8;
            self.bit_count -= 8;
            idx += 1;
        }
        while idx < dst.len() {
            let buffered = self.len - self.pos;
            if buffered > 0 {
                let take = buffered.min(dst.len() - idx);
                dst[idx..idx + take].copy_from_slice(&self.buf[self.pos..self.pos + take]);
                self.pos += take;
                idx += take;
            } else {
                self.len = self.reader.read(&mut self.buf)?;
                self.pos = 0;
                if self.len == 0 {
                    return Err(ZipError::InvalidArchive(
                        "unexpected end of stored deflate block".to_owned(),
                    ));
                }
            }
        }
        Ok(())
    }
}

struct HuffmanTree {
    counts: [u16; MAX_HUFFMAN_BITS + 1],
    symbols: Vec<u16>,
    min_len: usize,
    max_len: usize,
}

impl HuffmanTree {
    fn from_lengths(lengths: &[u8]) -> Result<Self, ZipError> {
        let mut counts = [0u16; MAX_HUFFMAN_BITS + 1];
        let mut max_len = 0usize;
        let mut min_len = MAX_HUFFMAN_BITS + 1;
        for &len in lengths {
            let l = usize::from(len);
            if l > MAX_HUFFMAN_BITS {
                return Err(ZipError::InvalidArchive(
                    "invalid deflate Huffman code length".to_owned(),
                ));
            }
            if l > 0 {
                counts[l] += 1;
                max_len = max_len.max(l);
                min_len = min_len.min(l);
            }
        }
        if max_len == 0 {
            return Ok(Self {
                counts,
                symbols: Vec::new(),
                min_len: 0,
                max_len: 0,
            });
        }

        let mut left = 1i32;
        for &c in &counts[1..=max_len] {
            left <<= 1;
            left -= i32::from(c);
            if left < 0 {
                return Err(ZipError::InvalidArchive(
                    "oversubscribed deflate Huffman tree".to_owned(),
                ));
            }
        }

        let mut offsets = [0u16; MAX_HUFFMAN_BITS + 1];
        for bits in 1..MAX_HUFFMAN_BITS {
            offsets[bits + 1] = offsets[bits] + counts[bits];
        }
        let total: usize = counts.iter().map(|&c| usize::from(c)).sum();
        let mut symbols = vec![0u16; total];
        for (sym, &len) in lengths.iter().enumerate() {
            let l = usize::from(len);
            if l != 0 {
                let slot = usize::from(offsets[l]);
                symbols[slot] = sym as u16;
                offsets[l] += 1;
            }
        }

        Ok(Self {
            counts,
            symbols,
            min_len,
            max_len,
        })
    }

    fn decode<R: Read>(&self, br: &mut BitReader<R>) -> Result<u16, ZipError> {
        if self.max_len == 0 {
            return Err(ZipError::InvalidArchive(
                "attempted decode on empty deflate Huffman tree".to_owned(),
            ));
        }
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0i32;
        for len in 1..=self.max_len {
            let bit = br.read_bits(1)? as i32;
            code = (code << 1) | bit;
            let count = i32::from(self.counts[len]);
            if len >= self.min_len && code - count < first {
                return Ok(self.symbols[(index + (code - first)) as usize]);
            }
            index += count;
            first = (first + count) << 1;
        }
        Err(ZipError::InvalidArchive(
            "invalid deflate Huffman code".to_owned(),
        ))
    }
}

fn fixed_trees() -> (HuffmanTree, HuffmanTree) {
    let mut lit_lengths = [0u8; 288];
    lit_lengths[0..=143].fill(8);
    lit_lengths[144..=255].fill(9);
    lit_lengths[256..=279].fill(7);
    lit_lengths[280..=287].fill(8);
    let dist_lengths = [5u8; 32];
    (
        HuffmanTree::from_lengths(&lit_lengths).expect("fixed lit tree"),
        HuffmanTree::from_lengths(&dist_lengths).expect("fixed dist tree"),
    )
}

fn dynamic_trees<R: Read>(br: &mut BitReader<R>) -> Result<(HuffmanTree, HuffmanTree), ZipError> {
    let hlit = br.read_bits(5)? as usize + 257;
    let hdist = br.read_bits(5)? as usize + 1;
    let hclen = br.read_bits(4)? as usize + 4;
    if hlit > 286 || hdist > 30 {
        return Err(ZipError::InvalidArchive(
            "deflate dynamic table sizes out of range".to_owned(),
        ));
    }

    let mut code_lengths = [0u8; 19];
    for &idx in &CODE_LENGTH_ORDER[..hclen] {
        code_lengths[idx] = br.read_bits(3)? as u8;
    }
    let code_tree = HuffmanTree::from_lengths(&code_lengths)?;

    let total = hlit + hdist;
    let mut lengths = vec![0u8; total];
    let mut idx = 0usize;
    while idx < total {
        let sym = code_tree.decode(br)?;
        match sym {
            0..=15 => {
                lengths[idx] = sym as u8;
                idx += 1;
            }
            16 => {
                if idx == 0 {
                    return Err(ZipError::InvalidArchive(
                        "invalid deflate code length repeat".to_owned(),
                    ));
                }
                let prev = lengths[idx - 1];
                let repeat = br.read_bits(2)? as usize + 3;
                if idx + repeat > total {
                    return Err(ZipError::InvalidArchive(
                        "deflate code lengths overflow table".to_owned(),
                    ));
                }
                lengths[idx..idx + repeat].fill(prev);
                idx += repeat;
            }
            17 => {
                let repeat = br.read_bits(3)? as usize + 3;
                if idx + repeat > total {
                    return Err(ZipError::InvalidArchive(
                        "deflate code lengths overflow table".to_owned(),
                    ));
                }
                lengths[idx..idx + repeat].fill(0);
                idx += repeat;
            }
            18 => {
                let repeat = br.read_bits(7)? as usize + 11;
                if idx + repeat > total {
                    return Err(ZipError::InvalidArchive(
                        "deflate code lengths overflow table".to_owned(),
                    ));
                }
                lengths[idx..idx + repeat].fill(0);
                idx += repeat;
            }
            _ => {
                return Err(ZipError::InvalidArchive(
                    "invalid deflate code length symbol".to_owned(),
                ));
            }
        }
    }

    let lit_tree = HuffmanTree::from_lengths(&lengths[..hlit])?;
    let dist_tree = HuffmanTree::from_lengths(&lengths[hlit..])?;
    Ok((lit_tree, dist_tree))
}

struct WindowFlusher<'a, 'b, W: Write> {
    window: [u8; DEFLATE_WINDOW_SIZE],
    cursor: usize,
    total_written: usize,
    pending: Vec<u8>,
    sink: &'a mut VerifiedSink<'b, W>,
}

impl<'a, 'b, W: Write> WindowFlusher<'a, 'b, W> {
    fn new(sink: &'a mut VerifiedSink<'b, W>) -> Self {
        Self {
            window: [0u8; DEFLATE_WINDOW_SIZE],
            cursor: 0,
            total_written: 0,
            pending: Vec::with_capacity(8192),
            sink,
        }
    }

    fn push_byte(&mut self, b: u8) -> Result<(), ZipError> {
        self.window[self.cursor] = b;
        self.cursor = (self.cursor + 1) & (DEFLATE_WINDOW_SIZE - 1);
        self.total_written = self.total_written.saturating_add(1);
        self.pending.push(b);
        if self.pending.len() >= 8192 {
            self.flush()?;
        }
        Ok(())
    }

    fn push_slice(&mut self, bytes: &[u8]) -> Result<(), ZipError> {
        for &b in bytes {
            self.push_byte(b)?;
        }
        Ok(())
    }

    fn copy_back(&mut self, distance: usize, length: usize) -> Result<(), ZipError> {
        if distance == 0 || distance > DEFLATE_WINDOW_SIZE || distance > self.total_written {
            return Err(ZipError::InvalidArchive(
                "deflate back-reference distance out of range".to_owned(),
            ));
        }
        for _ in 0..length {
            let src_idx =
                (self.cursor + DEFLATE_WINDOW_SIZE - distance) & (DEFLATE_WINDOW_SIZE - 1);
            let b = self.window[src_idx];
            self.push_byte(b)?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), ZipError> {
        if !self.pending.is_empty() {
            self.sink.write_chunk(&self.pending)?;
            self.pending.clear();
        }
        Ok(())
    }
}

fn inflate_deflate<R: Read, W: Write>(
    reader: R,
    sink: &mut VerifiedSink<'_, W>,
) -> Result<(), ZipError> {
    let mut br = BitReader::new(reader);
    let mut out = WindowFlusher::new(sink);

    loop {
        let bfinal = br.read_bits(1)?;
        let btype = br.read_bits(2)?;
        match btype {
            0 => {
                br.align_to_byte();
                let mut hdr = [0u8; 4];
                br.read_exact_aligned(&mut hdr)?;
                let len = u16::from_le_bytes([hdr[0], hdr[1]]);
                let nlen = u16::from_le_bytes([hdr[2], hdr[3]]);
                if len != !nlen {
                    return Err(ZipError::InvalidArchive(
                        "deflate stored block length complement mismatch".to_owned(),
                    ));
                }
                let mut block = vec![0u8; usize::from(len)];
                br.read_exact_aligned(&mut block)?;
                out.push_slice(&block)?;
            }
            1 | 2 => {
                let (lit_tree, dist_tree) = if btype == 1 {
                    fixed_trees()
                } else {
                    dynamic_trees(&mut br)?
                };
                loop {
                    let sym = lit_tree.decode(&mut br)?;
                    match sym {
                        0..=255 => out.push_byte(sym as u8)?,
                        256 => break,
                        257..=285 => {
                            let len_idx = usize::from(sym - 257);
                            let length = usize::from(LENGTH_BASE[len_idx])
                                + br.read_bits(LENGTH_EXTRA[len_idx])? as usize;
                            let dist_sym = dist_tree.decode(&mut br)? as usize;
                            if dist_sym >= DIST_BASE.len() {
                                return Err(ZipError::InvalidArchive(
                                    "invalid deflate distance code".to_owned(),
                                ));
                            }
                            let distance = usize::from(DIST_BASE[dist_sym])
                                + br.read_bits(DIST_EXTRA[dist_sym])? as usize;
                            out.copy_back(distance, length)?;
                        }
                        _ => {
                            return Err(ZipError::InvalidArchive(
                                "invalid deflate literal/length code".to_owned(),
                            ));
                        }
                    }
                }
            }
            _ => {
                return Err(ZipError::InvalidArchive(
                    "invalid deflate block type".to_owned(),
                ));
            }
        }
        out.flush()?;
        if bfinal != 0 {
            break;
        }
    }
    Ok(())
}
