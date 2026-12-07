use std::fmt::Write as _;

use thiserror::Error;

use super::{ChallengePayload, PowChallenge, ReportKind};

const SHA256_INIT: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

#[derive(Clone)]
pub struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    pub const fn new() -> Self {
        Self {
            state: SHA256_INIT,
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);

        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                compress(&mut self.state, &block);
                self.buf_len = 0;
            }
        }

        while data.len() >= 64 {
            let block: &[u8; 64] = data[..64].try_into().expect("64 bytes");
            compress(&mut self.state, block);
            data = &data[64..];
        }

        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    pub fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;

        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            compress(&mut self.state, &block);
            self.buf_len = 0;
        }

        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        compress(&mut self.state, &block);

        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 64];
    for i in 0..16 {
        w[i] = u32::from_be_bytes([
            block[i * 4],
            block[i * 4 + 1],
            block[i * 4 + 2],
            block[i * 4 + 3],
        ]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;

    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let temp1 = h
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(SHA256_K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(maj);

        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }

    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize()
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex_encode(&sha256(data))
}

pub fn sha256_prefix(data: &[u8]) -> String {
    let digest = sha256(data);
    hex_encode(&digest[..8])
}

pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut key_block = [0u8; 64];
    if key.len() > 64 {
        let digest = sha256(key);
        key_block[..32].copy_from_slice(&digest);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }

    let mut inner = Sha256::new();
    inner.update(&ipad);
    inner.update(msg);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(&opad);
    outer.update(&inner_digest);
    outer.finalize()
}

pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HexDecodeError {
    #[error("hex string has odd length ({0})")]
    OddLength(usize),
    #[error("invalid hex byte 0x{0:02x}")]
    InvalidByte(u8),
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(TABLE[(b >> 4) as usize] as char);
        out.push(TABLE[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn hex_decode(input: &str) -> Result<Vec<u8>, HexDecodeError> {
    let bytes = input.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return Err(HexDecodeError::OddLength(bytes.len()));
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_chunks::<2>().0 {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8, HexDecodeError> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(HexDecodeError::InvalidByte(b)),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Base64DecodeError {
    #[error("base64 length {0} is not a multiple of 4")]
    InvalidLength(usize),
    #[error("invalid base64 byte 0x{0:02x}")]
    InvalidByte(u8),
    #[error("invalid base64 padding")]
    InvalidPadding,
    #[error("decoded size {decoded} exceeds limit {limit}")]
    ExceedsLimit { decoded: usize, limit: usize },
}

const B64_ENCODE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let (chunks, remainder) = input.as_chunks::<3>();
    for chunk in chunks {
        let n = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | (chunk[2] as u32);
        out.push(B64_ENCODE[((n >> 18) & 0x3f) as usize] as char);
        out.push(B64_ENCODE[((n >> 12) & 0x3f) as usize] as char);
        out.push(B64_ENCODE[((n >> 6) & 0x3f) as usize] as char);
        out.push(B64_ENCODE[(n & 0x3f) as usize] as char);
    }
    match remainder {
        [a] => {
            let n = (*a as u32) << 16;
            out.push(B64_ENCODE[((n >> 18) & 0x3f) as usize] as char);
            out.push(B64_ENCODE[((n >> 12) & 0x3f) as usize] as char);
            out.push('=');
            out.push('=');
        }
        [a, b] => {
            let n = ((*a as u32) << 16) | ((*b as u32) << 8);
            out.push(B64_ENCODE[((n >> 18) & 0x3f) as usize] as char);
            out.push(B64_ENCODE[((n >> 12) & 0x3f) as usize] as char);
            out.push(B64_ENCODE[((n >> 6) & 0x3f) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

pub fn base64_decode(input: &str) -> Result<Vec<u8>, Base64DecodeError> {
    base64_decode_bounded(input, usize::MAX)
}

pub fn base64_decode_bounded(
    input: &str,
    max_decoded: usize,
) -> Result<Vec<u8>, Base64DecodeError> {
    let bytes = input.as_bytes();
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    if !bytes.len().is_multiple_of(4) {
        return Err(Base64DecodeError::InvalidLength(bytes.len()));
    }
    let pad = if bytes.ends_with(b"==") {
        2
    } else if bytes.ends_with(b"=") {
        1
    } else {
        0
    };
    let decoded_len = (bytes.len() / 4) * 3 - pad;
    if decoded_len > max_decoded {
        return Err(Base64DecodeError::ExceedsLimit {
            decoded: decoded_len,
            limit: max_decoded,
        });
    }

    let mut out = Vec::with_capacity(decoded_len);
    let last_idx = bytes.len() / 4 - 1;
    for (idx, quad) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let is_last = idx == last_idx;
        if is_last && pad == 2 {
            if quad[2] != b'=' || quad[3] != b'=' {
                return Err(Base64DecodeError::InvalidPadding);
            }
            let a = b64_val(quad[0])?;
            let b = b64_val(quad[1])?;
            if (b & 0x0f) != 0 {
                return Err(Base64DecodeError::InvalidPadding);
            }
            out.push((a << 2) | (b >> 4));
        } else if is_last && pad == 1 {
            if quad[3] != b'=' {
                return Err(Base64DecodeError::InvalidPadding);
            }
            let a = b64_val(quad[0])?;
            let b = b64_val(quad[1])?;
            let c = b64_val(quad[2])?;
            if (c & 0x03) != 0 {
                return Err(Base64DecodeError::InvalidPadding);
            }
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
        } else {
            let a = b64_val(quad[0])?;
            let b = b64_val(quad[1])?;
            let c = b64_val(quad[2])?;
            let d = b64_val(quad[3])?;
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
            out.push((c << 6) | d);
        }
    }
    Ok(out)
}

fn b64_val(b: u8) -> Result<u8, Base64DecodeError> {
    match b {
        b'A'..=b'Z' => Ok(b - b'A'),
        b'a'..=b'z' => Ok(b - b'a' + 26),
        b'0'..=b'9' => Ok(b - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        b'=' => Err(Base64DecodeError::InvalidPadding),
        _ => Err(Base64DecodeError::InvalidByte(b)),
    }
}

pub fn sign_challenge(secret: &[u8], nonce: &str, issued_at: u64, difficulty: u8) -> String {
    let msg = format!("{nonce}:{issued_at}:{difficulty}");
    hex_encode(&hmac_sha256(secret, msg.as_bytes()))
}

pub fn verify_challenge_mac(
    secret: &[u8],
    nonce: &str,
    issued_at: u64,
    difficulty: u8,
    mac_hex: &str,
) -> bool {
    let Ok(provided) = hex_decode(mac_hex) else {
        return false;
    };
    if provided.len() != 32 {
        return false;
    }
    let msg = format!("{nonce}:{issued_at}:{difficulty}");
    let expected = hmac_sha256(secret, msg.as_bytes());
    ct_eq(&expected, &provided)
}

pub fn has_leading_zero_bits(digest: &[u8; 32], bits: u8) -> bool {
    let full_bytes = (bits / 8) as usize;
    let rem_bits = bits % 8;
    if !digest[..full_bytes].iter().all(|&b| b == 0) {
        return false;
    }
    if rem_bits == 0 {
        return true;
    }
    (digest[full_bytes] >> (8 - rem_bits)) == 0
}

fn format_u64_stack(mut n: u64, buf: &mut [u8; 20]) -> &[u8] {
    if n == 0 {
        buf[19] = b'0';
        return &buf[19..];
    }
    let mut pos = 20;
    while n > 0 {
        pos -= 1;
        buf[pos] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    &buf[pos..]
}

pub fn verify_pow_solution(nonce: &str, solution: u64, difficulty: u8) -> bool {
    let mut hasher = Sha256::new();
    hasher.update(nonce.as_bytes());
    hasher.update(b":");
    let mut num = [0u8; 20];
    hasher.update(format_u64_stack(solution, &mut num));
    has_leading_zero_bits(&hasher.finalize(), difficulty)
}

pub const MAX_CLIENT_POW_DIFFICULTY: u8 = 24;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PowSolveError {
    #[error("proof-of-work difficulty {difficulty} exceeds client limit {max}")]
    DifficultyTooHigh { difficulty: u8, max: u8 },
    #[error("proof-of-work search exceeded {max_iterations} iterations")]
    IterationLimitExceeded { max_iterations: u64 },
    #[error("proof-of-work search was cancelled")]
    Cancelled,
}

pub const fn default_pow_max_iterations(difficulty: u8) -> u64 {
    if difficulty == 0 {
        1
    } else if difficulty >= 60 {
        u64::MAX
    } else {
        let base = (1u64 << difficulty).saturating_mul(16);
        if base < 65_536 { 65_536 } else { base }
    }
}

pub fn solve_pow_bounded<F>(
    nonce: &str,
    difficulty: u8,
    max_difficulty: u8,
    max_iterations: u64,
    mut is_cancelled: F,
) -> Result<u64, PowSolveError>
where
    F: FnMut() -> bool,
{
    if difficulty > max_difficulty {
        return Err(PowSolveError::DifficultyTooHigh {
            difficulty,
            max: max_difficulty,
        });
    }
    if difficulty == 0 {
        return Ok(0);
    }
    let mut base = Sha256::new();
    base.update(nonce.as_bytes());
    base.update(b":");
    let mut num = [0u8; 20];
    for solution in 0..max_iterations {
        if solution & 0x3ff == 0 && is_cancelled() {
            return Err(PowSolveError::Cancelled);
        }
        let mut hasher = base.clone();
        hasher.update(format_u64_stack(solution, &mut num));
        if has_leading_zero_bits(&hasher.finalize(), difficulty) {
            return Ok(solution);
        }
    }
    Err(PowSolveError::IterationLimitExceeded { max_iterations })
}

pub fn solve_pow_checked(nonce: &str, difficulty: u8) -> Result<u64, PowSolveError> {
    solve_pow_bounded(
        nonce,
        difficulty,
        MAX_CLIENT_POW_DIFFICULTY,
        default_pow_max_iterations(difficulty.min(MAX_CLIENT_POW_DIFFICULTY)),
        || false,
    )
}

pub fn solve_pow(nonce: &str, difficulty: u8) -> u64 {
    solve_pow_checked(nonce, difficulty).expect("pow challenge difficulty within client bounds")
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ChallengeError {
    #[error("challenge difficulty {actual} below required {required}")]
    DifficultyTooLow { actual: u8, required: u8 },
    #[error("challenge MAC verification failed")]
    InvalidMac,
    #[error("challenge expired or not yet valid")]
    Expired,
    #[error("invalid proof-of-work solution")]
    InvalidSolution,
}

pub fn verify_challenge_payload(
    secret: &[u8],
    payload: &ChallengePayload,
    now_unix: u64,
    ttl_secs: u64,
    required_difficulty: u8,
) -> Result<(), ChallengeError> {
    if payload.difficulty < required_difficulty {
        return Err(ChallengeError::DifficultyTooLow {
            actual: payload.difficulty,
            required: required_difficulty,
        });
    }
    if !verify_challenge_mac(
        secret,
        &payload.nonce,
        payload.issued_at,
        payload.difficulty,
        &payload.mac,
    ) {
        return Err(ChallengeError::InvalidMac);
    }
    if now_unix < payload.issued_at || now_unix - payload.issued_at > ttl_secs {
        return Err(ChallengeError::Expired);
    }
    if !verify_pow_solution(&payload.nonce, payload.solution, payload.difficulty) {
        return Err(ChallengeError::InvalidSolution);
    }
    Ok(())
}

impl PowChallenge {
    pub fn solve(&self) -> ChallengePayload {
        self.solve_checked()
            .expect("pow challenge difficulty within client bounds")
    }

    pub fn solve_checked(&self) -> Result<ChallengePayload, PowSolveError> {
        self.solve_bounded(
            MAX_CLIENT_POW_DIFFICULTY,
            default_pow_max_iterations(self.difficulty.min(MAX_CLIENT_POW_DIFFICULTY)),
            || false,
        )
    }

    pub fn solve_bounded<F>(
        &self,
        max_difficulty: u8,
        max_iterations: u64,
        is_cancelled: F,
    ) -> Result<ChallengePayload, PowSolveError>
    where
        F: FnMut() -> bool,
    {
        let solution = solve_pow_bounded(
            &self.nonce,
            self.difficulty,
            max_difficulty,
            max_iterations,
            is_cancelled,
        )?;
        Ok(ChallengePayload {
            nonce: self.nonce.clone(),
            issued_at: self.issued_at,
            difficulty: self.difficulty,
            mac: self.mac.clone(),
            solution,
        })
    }
}

impl ChallengePayload {
    pub fn challenge(&self) -> PowChallenge {
        PowChallenge {
            nonce: self.nonce.clone(),
            issued_at: self.issued_at,
            difficulty: self.difficulty,
            mac: self.mac.clone(),
        }
    }
}

pub fn compute_signature(
    kind: ReportKind,
    game: Option<&str>,
    location: Option<&str>,
    message: Option<&str>,
) -> String {
    let norm_game = game
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown")
        .to_ascii_lowercase();
    let norm_loc = location.map(normalize_location).unwrap_or_default();
    let norm_msg = message.map(normalize_message).unwrap_or_default();

    let mut input = String::with_capacity(
        kind.as_str().len() + norm_game.len() + norm_loc.len() + norm_msg.len() + 3,
    );
    let _ = write!(
        input,
        "{}|{}|{}|{}",
        kind.as_str(),
        norm_game,
        norm_loc,
        norm_msg
    );
    sha256_prefix(input.as_bytes())
}

fn normalize_location(loc: &str) -> String {
    let slashed = loc.trim().replace('\\', "/");
    for marker in ["crates/", "src/", "tools/"] {
        if let Some(idx) = slashed.find(marker) {
            return slashed[idx..].to_owned();
        }
    }
    slashed
}

fn normalize_message(msg: &str) -> String {
    let mut out = String::with_capacity(msg.len());
    let bytes = msg.as_bytes();
    let mut i = 0;
    let mut prev_space = true;

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
            i += 1;
            continue;
        }
        prev_space = false;

        if b == b'0' && i + 2 < bytes.len() && (bytes[i + 1] == b'x' || bytes[i + 1] == b'X') {
            let start = i + 2;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_hexdigit() {
                end += 1;
            }
            if end > start {
                out.push_str("<HEX>");
                i = end;
                continue;
            }
        }

        if b.is_ascii_digit() {
            let prev_ident = i > 0 && (bytes[i - 1].is_ascii_alphabetic() || bytes[i - 1] == b'_');
            let mut end = i;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            let next_ident =
                end < bytes.len() && (bytes[end].is_ascii_alphabetic() || bytes[end] == b'_');
            if !prev_ident && !next_ident {
                out.push_str("<N>");
                i = end;
                continue;
            }
            out.push_str(&msg[i..end]);
            i = end;
            continue;
        }

        let ch = msg[i..].chars().next().expect("char");
        out.push(ch);
        i += ch.len_utf8();
    }

    if out.ends_with(' ') {
        out.pop();
    }
    out
}
