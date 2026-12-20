pub use mandrake_common::zip::*;

#[cfg(test)]
pub(crate) mod test_zip_builder {
    use flate2::write::DeflateEncoder;
    use flate2::{Compression, Crc};
    use std::io::Write;

    use super::{METHOD_DEFLATE, METHOD_STORED};

    pub(super) const EOCD_SIGNATURE: u32 = 0x0605_4b50;
    const CD_HEADER_SIGNATURE: u32 = 0x0201_4b50;
    const LOCAL_HEADER_SIGNATURE: u32 = 0x0403_4b50;

    pub struct ZipSpecEntry<'a> {
        pub name: &'a str,
        pub data: &'a [u8],
        pub method: u16,
        pub flags: u16,
        pub version_made_by_os: u8,
        pub external_attrs: u32,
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
                version_made_by_os: 0,
                external_attrs: 0,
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
                version_made_by_os: 0,
                external_attrs: 0,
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

            let version_made = u16::from(entry.version_made_by_os) << 8 | 20u16;
            cd.extend_from_slice(&CD_HEADER_SIGNATURE.to_le_bytes());
            cd.extend_from_slice(&version_made.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&entry.flags.to_le_bytes());
            cd.extend_from_slice(&entry.method.to_le_bytes());
            out.len();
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
            cd.extend_from_slice(&entry.external_attrs.to_le_bytes());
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
    use std::io::{self, Cursor, Read, Seek, SeekFrom};

    use super::test_zip_builder::{EOCD_SIGNATURE, ZipSpecEntry, build_zip};
    use super::*;

    const EOCD_MIN_SIZE: usize = 22;
    const FLAG_ENCRYPTED: u16 = 0x0001;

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
    fn dynamic_and_stored_deflate_blocks_round_trip() {
        let mut mixed = Vec::new();
        for i in 0..4096usize {
            mixed.push(((i * 37) ^ (i >> 3)) as u8);
        }
        mixed.extend_from_slice(&[0xaa; 512]);
        let bytes = build_zip(&[ZipSpecEntry::deflated("dynamic.bin", &mixed)]);
        let mut reader = ZipArchiveReader::from_reader(Cursor::new(bytes)).expect("open zip");
        assert_eq!(reader.extract_to_vec(0).unwrap(), mixed);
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
            "ctrl\nname",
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
    fn rejects_symlink_entries() {
        let mut entry = ZipSpecEntry::stored("evil-link", b"/etc/passwd");
        entry.version_made_by_os = 3;
        entry.external_attrs = 0o120777 << 16;
        let bytes = build_zip(&[entry]);
        let err = ZipArchiveReader::from_reader(Cursor::new(bytes))
            .err()
            .expect("symlink must fail");
        assert!(matches!(err, ZipError::SymlinkEntry(_)));
    }

    #[test]
    fn rejects_zip_bomb_ratio_and_size_and_entry_limits() {
        let zeros = vec![0u8; 128 * 1024];
        let ratio_limits = ZipLimits {
            ratio_threshold_bytes: 64 * 1024,
            ..ZipLimits::default()
        };
        let mixed_doc_and_mod = build_zip(&[
            ZipSpecEntry::deflated("readme_banner.bmp", &zeros),
            ZipSpecEntry::stored("plugin.tag", b"valid monolith payload"),
        ]);
        let mut mixed_reader =
            ZipArchiveReader::from_reader_with_limits(Cursor::new(mixed_doc_and_mod), ratio_limits)
                .expect("high-ratio non-extracted entry must not fail central directory parse");
        assert_eq!(
            mixed_reader.extract_to_vec(1).unwrap(),
            b"valid monolith payload"
        );
        assert!(matches!(
            mixed_reader.extract_to_vec(0),
            Err(ZipError::SuspiciousRatio { .. })
        ));

        let bomb = build_zip(&[ZipSpecEntry::deflated("bomb.bin", &zeros)]);
        let mut bomb_reader =
            ZipArchiveReader::from_reader_with_limits(Cursor::new(bomb), ratio_limits)
                .expect("central directory parse succeeds before extraction");
        let err = bomb_reader
            .extract_to_vec(0)
            .expect_err("high ratio must be rejected during extraction");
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
