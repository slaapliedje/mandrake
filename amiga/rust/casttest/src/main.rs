//! Checks float to integer `as` casts against integer arithmetic on the floats' bits, for a
//! compiler that relies on the 68k's own saturation (see ../cg-gcc/README.md). Prints the number
//! of casts checked and of wrong ones.
use std::hint::black_box;

/// The value `mantissa * 2^exponent` (of `bits` significant bits) truncated and clamped.
fn exact(negative: bool, mantissa: u64, exponent: i32, min: i128, max: i128) -> i128 {
    let magnitude: u128 = if exponent >= 0 {
        if mantissa == 0 {
            0
        } else if exponent > 60 {
            1 << 100
        } else {
            u128::from(mantissa) << exponent
        }
    } else if exponent <= -64 {
        0
    } else {
        u128::from(mantissa >> -exponent)
    };
    let magnitude = magnitude as i128;
    (if negative { -magnitude } else { magnitude }).clamp(min, max)
}

fn want32(x: f32, min: i128, max: i128) -> i128 {
    let b = x.to_bits();
    let (e, m) = ((b >> 23) & 0xff, b & 0x7f_ffff);
    match (e, m) {
        (0xff, 0) => exact(b >> 31 != 0, 1, 99, min, max),
        (0xff, _) => 0,
        (0, _) => 0,
        _ => exact(
            b >> 31 != 0,
            u64::from(m | 0x80_0000),
            e as i32 - 150,
            min,
            max,
        ),
    }
}

fn want64(x: f64, min: i128, max: i128) -> i128 {
    let b = x.to_bits();
    let (e, m) = ((b >> 52) & 0x7ff, b & 0xf_ffff_ffff_ffff);
    match (e, m) {
        (0x7ff, 0) => exact(b >> 63 != 0, 1, 99, min, max),
        (0x7ff, _) => 0,
        (0, _) => 0,
        _ => exact(b >> 63 != 0, m | 1 << 52, e as i32 - 1075, min, max),
    }
}

struct Tally {
    checked: u32,
    wrong: u32,
}

impl Tally {
    fn note(&mut self, name: &str, bits: u64, got: i128, want: i128) {
        self.checked += 1;
        if got != want {
            self.wrong += 1;
            if self.wrong <= 20 {
                println!("{name} of {bits:#x}: {got}, not {want}");
            }
        }
    }
}

macro_rules! check {
    ($t:expr, $x:expr, $want:ident, $($ty:ty),*) => {$(
        let x = black_box($x);
        $t.note(stringify!($ty), x.to_bits().into(), (x as $ty) as i128,
            $want(x, <$ty>::MIN as i128, <$ty>::MAX as i128));
    )*};
}

fn main() {
    let mut t = Tally {
        checked: 0,
        wrong: 0,
    };
    let edges = [
        0.0,
        0.4,
        0.5,
        0.9999999,
        1.0,
        1.5,
        126.9,
        127.0,
        127.5,
        128.0,
        254.9,
        255.0,
        255.9,
        256.0,
        32766.5,
        32767.0,
        32767.9,
        32768.0,
        65534.5,
        65535.0,
        65535.9,
        65536.0,
        8388607.5,
        16777216.0,
        2147483520.0,
        2147483646.0,
        2147483647.0,
        2147483647.5,
        2147483648.0,
        2147483649.0,
        3e9,
        4294967040.0,
        4294967295.0,
        4294967295.5,
        4294967296.0,
        1e10,
        1e18,
        1e30,
        1e300,
        f64::INFINITY,
        f64::NAN,
        f64::MIN_POSITIVE,
    ];
    let mut f32s: Vec<f32> = Vec::new();
    let mut f64s: Vec<f64> = Vec::new();
    for e in edges {
        f64s.extend([e, -e]);
        f32s.extend([e as f32, -e as f32]);
    }
    let mut s = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    for i in 0..12_500 {
        let r = next();
        // Any bits, and values about the integers' ranges.
        f32s.push(f32::from_bits(r as u32));
        f32s.push(f32::from_bits(
            (r as u32 & 0x807f_ffff) | (120 + i % 42) << 23,
        ));
        f64s.push(f64::from_bits(r));
        f64s.push(f64::from_bits(
            (r & 0x800f_ffff_ffff_ffff) | u64::from(1016 + i % 42) << 52,
        ));
    }
    for &x in &f32s {
        check!(t, x, want32, i8, u8, i16, u16, i32, u32, isize, usize);
    }
    for &x in &f64s {
        check!(t, x, want64, i8, u8, i16, u16, i32, u32, isize, usize);
    }
    println!("casttest: {} casts checked, {} wrong", t.checked, t.wrong);
}
