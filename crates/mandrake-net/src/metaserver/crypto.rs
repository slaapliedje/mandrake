use std::fmt;

pub const DH_PRIME: u16 = 32717;
pub const DH_GENERATOR: u16 = 18334;
pub const SESSION_KEY_LEN: usize = 8;
pub const CIPHER_OVERHEAD: usize = 24;
pub const CHALLENGE_SALT_LEN: usize = 16;

const CHECK1: [u8; 8] = [0x17, 0x22, 0xe8, 0x2d, 0x22, 0x35, 0x1c, 0xd6];
const CHECK2: [u8; 8] = [0x28, 0x5c, 0x22, 0xea, 0x04, 0x52, 0x08, 0x2a];
const SAVED_PASSWORD_KEY: [u8; 4] = [0xb8, 0x71, 0x60, 0x81];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CryptoError {
    PayloadTooShort(usize),
    IntegrityCheckFailed,
    UnsupportedAuthType(u16),
}

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CryptoError::PayloadTooShort(n) => {
                write!(f, "encrypted payload length {n} is below {CIPHER_OVERHEAD}")
            }
            CryptoError::IntegrityCheckFailed => {
                write!(f, "decrypted payload failed integrity marker check")
            }
            CryptoError::UnsupportedAuthType(t) => {
                write!(f, "unsupported metaserver auth type {t}")
            }
        }
    }
}

impl std::error::Error for CryptoError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthType {
    Plaintext = 0,
    Legacy = 1,
    Md5 = 2,
}

impl AuthType {
    pub fn from_u16(value: u16) -> Result<Self, CryptoError> {
        match value {
            0 => Ok(AuthType::Plaintext),
            1 => Ok(AuthType::Legacy),
            2 => Ok(AuthType::Md5),
            other => Err(CryptoError::UnsupportedAuthType(other)),
        }
    }
}

pub fn dh_power_mod(base: u16, exponent: u16, modulus: u16) -> u16 {
    if modulus <= 1 {
        return 0;
    }
    let m = u32::from(modulus);
    let mut result = 1u32;
    let mut b = u32::from(base) % m;
    let mut e = exponent;
    while e > 0 {
        if e & 1 != 0 {
            result = (result * b) % m;
        }
        b = (b * b) % m;
        e >>= 1;
    }
    result as u16
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DhKeyPair {
    pub private_key: [u8; SESSION_KEY_LEN],
    pub public_key: [u8; SESSION_KEY_LEN],
}

impl DhKeyPair {
    pub fn from_private_lanes(lanes: [u16; 4]) -> Self {
        let mut private_key = [0u8; SESSION_KEY_LEN];
        let mut public_key = [0u8; SESSION_KEY_LEN];
        for (i, lane) in lanes.into_iter().enumerate() {
            let priv_lane = lane % (DH_PRIME - 1);
            let pub_lane = dh_power_mod(DH_GENERATOR, priv_lane, DH_PRIME);
            private_key[i * 2..i * 2 + 2].copy_from_slice(&priv_lane.to_le_bytes());
            public_key[i * 2..i * 2 + 2].copy_from_slice(&pub_lane.to_le_bytes());
        }
        Self {
            private_key,
            public_key,
        }
    }

    pub fn generate() -> Self {
        let r = random_u64();
        let lanes = [
            (r & 0xffff) as u16,
            ((r >> 16) & 0xffff) as u16,
            ((r >> 32) & 0xffff) as u16,
            ((r >> 48) & 0xffff) as u16,
        ];
        Self::from_private_lanes(lanes)
    }

    pub fn derive_session_key(
        &self,
        peer_public_key: &[u8; SESSION_KEY_LEN],
    ) -> [u8; SESSION_KEY_LEN] {
        dh_derive_session_key(&self.private_key, peer_public_key)
    }
}

pub fn dh_derive_session_key(
    private_key: &[u8; SESSION_KEY_LEN],
    peer_public_key: &[u8; SESSION_KEY_LEN],
) -> [u8; SESSION_KEY_LEN] {
    let mut session = [0u8; SESSION_KEY_LEN];
    for i in 0..4 {
        let priv_lane = u16::from_le_bytes([private_key[i * 2], private_key[i * 2 + 1]]);
        let peer_lane = u16::from_le_bytes([peer_public_key[i * 2], peer_public_key[i * 2 + 1]]);
        let shared = dh_power_mod(peer_lane, priv_lane, DH_PRIME);
        session[i * 2..i * 2 + 2].copy_from_slice(&shared.to_le_bytes());
    }
    session
}

pub fn encode_payload(plain: &[u8], session_key: &[u8; SESSION_KEY_LEN]) -> Vec<u8> {
    let r = random_u64();
    let head_nonce = (r as u32).to_le_bytes();
    let tail_nonce = ((r >> 32) as u32).to_le_bytes();
    encode_payload_with_nonce(plain, session_key, head_nonce, tail_nonce)
}

pub fn encode_payload_with_nonce(
    plain: &[u8],
    session_key: &[u8; SESSION_KEY_LEN],
    head_nonce: [u8; 4],
    tail_nonce: [u8; 4],
) -> Vec<u8> {
    let n = plain.len() + CIPHER_OVERHEAD;
    let mut buf = Vec::with_capacity(n);
    buf.extend_from_slice(&head_nonce);
    buf.extend_from_slice(&CHECK1);
    buf.extend_from_slice(plain);
    buf.extend_from_slice(&CHECK2);
    buf.extend_from_slice(&tail_nonce);

    for i in 0..n {
        let next = buf[(i + 1) % n];
        buf[i] ^= next;
        let updated = buf[i];
        buf[(i + 2) % n] ^= updated;
    }

    for i in (0..n).rev() {
        let prev = buf[(i + n - 1) % n];
        buf[i] ^= prev;
        let updated = buf[i];
        buf[(i + n - 3) % n] ^= updated;
    }

    for (i, byte) in buf.iter_mut().enumerate() {
        *byte ^= session_key[i & 7];
    }

    buf
}

pub fn decode_payload(
    cipher: &[u8],
    session_key: &[u8; SESSION_KEY_LEN],
) -> Result<Vec<u8>, CryptoError> {
    let n = cipher.len();
    if n < CIPHER_OVERHEAD {
        return Err(CryptoError::PayloadTooShort(n));
    }

    let mut buf = cipher.to_vec();

    for (i, byte) in buf.iter_mut().enumerate() {
        *byte ^= session_key[i & 7];
    }

    for i in 0..n {
        let cur = buf[i];
        buf[(i + n - 3) % n] ^= cur;
        let prev = buf[(i + n - 1) % n];
        buf[i] ^= prev;
    }

    for i in (0..n).rev() {
        let cur = buf[i];
        buf[(i + 2) % n] ^= cur;
        let next = buf[(i + 1) % n];
        buf[i] ^= next;
    }

    if buf[4..12] != CHECK1 || buf[n - 12..n - 4] != CHECK2 {
        return Err(CryptoError::IntegrityCheckFailed);
    }

    Ok(buf[12..n - 12].to_vec())
}

pub fn md5_digest(input: &[u8]) -> [u8; 16] {
    const SHIFTS: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76a_a478,
        0xe8c7_b756,
        0x2420_70db,
        0xc1bd_ceee,
        0xf57c_0faf,
        0x4787_c62a,
        0xa830_4613,
        0xfd46_9501,
        0x6980_98d8,
        0x8b44_f7af,
        0xffff_5bb1,
        0x895c_d7be,
        0x6b90_1122,
        0xfd98_7193,
        0xa679_438e,
        0x49b4_0821,
        0xf61e_2562,
        0xc040_b340,
        0x265e_5a51,
        0xe9b6_c7aa,
        0xd62f_105d,
        0x0244_1453,
        0xd8a1_e681,
        0xe7d3_fbc8,
        0x21e1_cde6,
        0xc337_07d6,
        0xf4d5_0d87,
        0x455a_14ed,
        0xa9e3_e905,
        0xfcef_a3f8,
        0x676f_02d9,
        0x8d2a_4c8a,
        0xfffa_3942,
        0x8771_f681,
        0x6d9d_6122,
        0xfde5_380c,
        0xa4be_ea44,
        0x4bde_cfa9,
        0xf6bb_4b60,
        0xbebf_bc70,
        0x289b_7ec6,
        0xeaa1_27fa,
        0xd4ef_3085,
        0x0488_1d05,
        0xd9d4_d039,
        0xe6db_99e5,
        0x1fa2_7cf8,
        0xc4ac_5665,
        0xf429_2244,
        0x432a_ff97,
        0xab94_23a7,
        0xfc93_a039,
        0x655b_59c3,
        0x8f0c_cc92,
        0xffef_f47d,
        0x8584_5dd1,
        0x6fa8_7e4f,
        0xfe2c_e6e0,
        0xa301_4314,
        0x4e08_11a1,
        0xf753_7e82,
        0xbd3a_f235,
        0x2ad7_d2bb,
        0xeb86_d391,
    ];

    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((input.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(input);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_le_bytes());

    let mut a0: u32 = 0x6745_2301;
    let mut b0: u32 = 0xefcd_ab89;
    let mut c0: u32 = 0x98ba_dcfe;
    let mut d0: u32 = 0x1032_5476;

    for chunk in padded.as_chunks::<64>().0 {
        let mut m = [0u32; 16];
        for (i, word) in m.iter_mut().enumerate() {
            let at = i * 4;
            *word = u32::from_le_bytes([chunk[at], chunk[at + 1], chunk[at + 2], chunk[at + 3]]);
        }

        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | ((!b) & d), i),
                16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | (!d)), (7 * i) % 16),
            };
            let temp = a
                .wrapping_add(f)
                .wrapping_add(K[i])
                .wrapping_add(m[g])
                .rotate_left(SHIFTS[i])
                .wrapping_add(b);
            a = d;
            d = c;
            c = b;
            b = temp;
        }

        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    out
}

pub fn md5_hex(input: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = md5_digest(input);
    let mut out = String::with_capacity(32);
    for b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn password_challenge_response(
    password: &[u8],
    salt: &[u8; CHALLENGE_SALT_LEN],
    auth_type: AuthType,
) -> Vec<u8> {
    let pwd = crate::player_data::until_nul(password);
    match auth_type {
        AuthType::Plaintext => {
            let mut out = vec![0u8; 16];
            let n = pwd.len().min(15);
            out[..n].copy_from_slice(&pwd[..n]);
            out
        }
        AuthType::Legacy => {
            let mut buf = [b'#'; 16];
            let n = pwd.len().min(15);
            buf[..n].copy_from_slice(&pwd[..n]);
            buf[n] = 0;

            let mut out = [0u8; 16];
            for i in 0..16 {
                out[i] = buf[i] ^ salt[i];
            }
            for i in 1..16 {
                out[i] ^= out[i - 1];
            }
            for i in 1..16 {
                out[i] = !(out[i].wrapping_mul(out[i - 1]));
            }
            out.to_vec()
        }
        AuthType::Md5 => {
            // The original client XORs up to 16 password bytes with the salt and hashes the
            // resulting C-string up to its first NUL byte.
            let mut xored = pwd.to_vec();
            for i in 0..xored.len().min(CHALLENGE_SALT_LEN) {
                xored[i] ^= salt[i];
            }
            let cstr_len = xored.iter().position(|&b| b == 0).unwrap_or(xored.len());
            let hex = md5_hex(&xored[..cstr_len]);
            let mut out = vec![0u8; 64];
            out[..32].copy_from_slice(hex.as_bytes());
            out
        }
    }
}

pub fn encode_saved_password(password: &[u8]) -> Vec<u8> {
    let pwd = crate::player_data::until_nul(password);
    let mut out = Vec::with_capacity(pwd.len());
    for (i, &b) in pwd.iter().enumerate() {
        let mut sum = u16::from(b) + u16::from(SAVED_PASSWORD_KEY[i & 3]);
        if sum > 0xff {
            sum += 1;
        }
        out.push((sum & 0xff) as u8);
    }
    out
}

pub fn decode_saved_password(encoded: &[u8]) -> Vec<u8> {
    let enc = crate::player_data::until_nul(encoded);
    let mut out = Vec::with_capacity(enc.len());
    for (i, &b) in enc.iter().enumerate() {
        let mut diff = i32::from(b) - i32::from(SAVED_PASSWORD_KEY[i & 3]);
        if diff <= 0 {
            diff -= 1;
        }
        out.push((diff & 0xff) as u8);
    }
    out
}

pub fn fill_random_bytes(buf: &mut [u8]) {
    if buf.is_empty() {
        return;
    }
    fill_os_random(buf);
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    fill_random_bytes(&mut out);
    out
}

#[cfg(unix)]
fn fill_os_random(buf: &mut [u8]) {
    use std::cell::RefCell;
    use std::fs::File;
    use std::io::Read;

    thread_local! {
        static URANDOM: RefCell<Option<File>> = const { RefCell::new(None) };
    }

    URANDOM.with(|slot| {
        let mut guard = slot.borrow_mut();
        let file = guard.get_or_insert_with(|| {
            File::open("/dev/urandom").expect("failed to open /dev/urandom for CSPRNG")
        });
        file.read_exact(buf)
            .expect("failed to read OS random bytes from /dev/urandom");
    });
}

#[cfg(windows)]
fn fill_os_random(buf: &mut [u8]) {
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;

    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(
            h_algorithm: *mut std::ffi::c_void,
            pb_buffer: *mut u8,
            cb_buffer: u32,
            dw_flags: u32,
        ) -> i32;
    }

    for chunk in buf.chunks_mut(u32::MAX as usize) {
        let status = unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                chunk.as_mut_ptr(),
                chunk.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        assert!(
            status >= 0,
            "BCryptGenRandom failed with NTSTATUS {status:#x}"
        );
    }
}

#[cfg(not(any(unix, windows)))]
fn fill_os_random(buf: &mut [u8]) {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let mut at = 0;
    while at < buf.len() {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
        let word = hasher.finish().to_le_bytes();
        let take = (buf.len() - at).min(8);
        buf[at..at + take].copy_from_slice(&word[..take]);
        at += take;
    }
}

fn random_u64() -> u64 {
    u64::from_le_bytes(random_bytes::<8>())
}
