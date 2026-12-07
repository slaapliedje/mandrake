//! Reproducer: an LSD radix sort over u64 keys (key << 32 | index), digit taken from the high
//! word, runs correctly on the PC but overruns on m68k-unknown-amigaos (GCC backend, rustc
//! 522d96a57, -O3, panic=abort) when the digit closure is inlined: a slot's count passes the
//! length (2,000 elements, count 3512). The same digit as an #[inline(never)] function gives the
//! right values. Found 2026-12-07; m2soft now sorts two u32 arrays instead.
//!
//! Build as a bin crate with `amiga_cargo build --release` and run under volamos:
//!   volamos --cpu 68040 --fpsp-emulate target/m68k-unknown-amigaos/release/<name>
//! Expected on the 68k: "radix overrun: shift 0 x 0xa70427df00000001 digit 223 at 3512".

#[inline(never)]
fn digit(x: u64, shift: u32) -> usize {
    (((x >> 32) as u32 >> shift) & 0xff) as usize
}

fn radix(v: &mut Vec<u64>, tmp: &mut Vec<u64>) -> Result<(), String> {
    tmp.clear();
    tmp.resize(v.len(), 0);
    let d = |x: u64, shift: u32| (((x >> 32) as u32 >> shift) & 0xff) as usize;
    for shift in [0u32, 8, 16, 24] {
        let mut count = [0u32; 257];
        for &x in v.iter() {
            count[d(x, shift) + 1] += 1;
        }
        for i in 1..257 {
            count[i] += count[i - 1];
        }
        for &x in v.iter() {
            let b = d(x, shift);
            if count[b] as usize >= tmp.len() {
                return Err(format!("shift {shift} x {x:#x} digit {b} at {}", count[b]));
            }
            tmp[count[b] as usize] = x;
            count[b] += 1;
        }
        core::mem::swap(v, tmp);
    }
    Ok(())
}

fn main() {
    let mut seed = 12345u32;
    let mut v: Vec<u64> = (0..2000u32)
        .map(|i| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            u64::from(seed) << 32 | u64::from(i)
        })
        .collect();
    for s in [0u32, 8, 16, 24] {
        let x = 0x1234_5678_0000_0001u64;
        println!("digit({x:#x}, {s}) = {:#x} (want {:#x})", digit(x, s), (0x1234_5678u32 >> s) & 0xff);
    }
    let mut want = v.clone();
    want.sort_unstable();
    match radix(&mut v, &mut Vec::new()) {
        Ok(()) => println!("radix ok: {}", v == want),
        Err(e) => println!("radix overrun: {e}"),
    }
}
