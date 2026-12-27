const CRC32_POLYNOMIAL: u32 = 0xedb8_8320;

const fn build_crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ CRC32_POLYNOMIAL;
            } else {
                crc >>= 1;
            }
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

static CRC32_TABLE: [u32; 256] = build_crc32_table();

pub fn myth_crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for &b in data {
        let idx = ((crc ^ u32::from(b)) & 0xff) as usize;
        crc = (crc >> 8) ^ CRC32_TABLE[idx];
    }
    crc
}

pub fn myth_crc32(data: &[u8]) -> u32 {
    // Myth archive and bitmap checksums use reflected CRC-32 seeded with 0xFFFFFFFF without final inversion.
    myth_crc32_update(0xffff_ffff, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bitwise_myth_crc32(data: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        crc
    }

    #[test]
    fn lut_crc32_matches_bitwise_and_incremental_update() {
        let samples: &[&[u8]] = &[
            b"",
            b"123456789",
            &[0u8; 64],
            &[0xffu8; 64],
            b"The quick brown fox jumps over the lazy dog",
        ];
        for sample in samples {
            assert_eq!(myth_crc32(sample), bitwise_myth_crc32(sample));
        }
        assert_eq!(myth_crc32(b"123456789"), !0xcbf4_3926u32);

        let split = myth_crc32_update(myth_crc32_update(0xffff_ffff, b"1234"), b"56789");
        assert_eq!(split, myth_crc32(b"123456789"));
    }
}
