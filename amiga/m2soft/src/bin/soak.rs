//! Looks for memory or results that change by themselves: repeats the same work and compares.
//! Uses no screen and no Maggie.
//!
//! soak DATA_DIR MESH SECONDS [PARTS]: PARTS any of m (memory), c (compute), d (load the map),
//! b (build the landscape), f (read the map's tags), s (colour the map from tags in memory),
//! r (hold values in the CPU's and FPU's registers).

#![cfg_attr(target_arch = "m68k", feature(asm_experimental_arch))]

use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use m2soft::Landscape;
use m2soft::fast::{FastLandscape, Simple};
use mandrake_common::{FourCC, NativeVfs};
use mandrake_tag::{MeshTag, TagArchive, engine_tag_files};

/// Prints where `now` differs from `was`, looking again after reading other memory.
fn compare(what: &str, was: &[u32], now: &[u32], other: &[u32]) -> u32 {
    if was == now {
        return 0;
    }
    let diffs = || {
        was.iter()
            .zip(now)
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(i, (&a, &b))| (i, a, b))
            .collect::<Vec<_>>()
    };
    let first = diffs();
    let sum = other.iter().fold(0u32, |a, &b| a.wrapping_add(b));
    let second = diffs();
    println!(
        "DIFFERS {what}: lengths {} {}, at {:p}/{:p}; {} words, then {} (other memory {sum:x})",
        was.len(),
        now.len(),
        was.as_ptr(),
        now.as_ptr(),
        first.len(),
        second.len()
    );
    for (i, a, b) in first.iter().take(12) {
        println!("  word {i:#x}: was {a:08x}, now {b:08x}");
    }
    1
}

/// Holds values in d2-d7, a2-a4 and fp2-fp7 for a while, over any interrupts and task switches, and
/// gives them back. The FPU's hold all 53 bits of a double.
#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".text",
    ".globl soak_hold",
    "soak_hold:", // (ints: *mut [u32; 9], doubles: *mut [f64; 6], count)
    "    movem.l %d2-%d7/%a2-%a4,-(%sp)",
    "    fmovem.x %fp2-%fp7,-(%sp)",
    "    move.l 112(%sp),%a0",
    "    move.l 116(%sp),%a1",
    "    move.l 120(%sp),%d0",
    "    movem.l (%a0),%d2-%d7/%a2-%a4",
    "    fmove.d (%a1),%fp2",
    "    fmove.d 8(%a1),%fp3",
    "    fmove.d 16(%a1),%fp4",
    "    fmove.d 24(%a1),%fp5",
    "    fmove.d 32(%a1),%fp6",
    "    fmove.d 40(%a1),%fp7",
    "1:  subq.l #1,%d0",
    "    bne.s 1b",
    "    movem.l %d2-%d7/%a2-%a4,(%a0)",
    "    fmove.d %fp2,(%a1)",
    "    fmove.d %fp3,8(%a1)",
    "    fmove.d %fp4,16(%a1)",
    "    fmove.d %fp5,24(%a1)",
    "    fmove.d %fp6,32(%a1)",
    "    fmove.d %fp7,40(%a1)",
    "    fmovem.x (%sp)+,%fp2-%fp7",
    "    movem.l (%sp)+,%d2-%d7/%a2-%a4",
    "    rts",
);

#[cfg(target_arch = "m68k")]
fn hold(ints: &mut [u32; 9], doubles: &mut [f64; 6]) {
    unsafe extern "C" {
        fn soak_hold(ints: *mut u32, doubles: *mut f64, count: u32);
    }
    // SAFETY: reads and writes the two arrays only, and keeps the registers C callers keep.
    unsafe { soak_hold(ints.as_mut_ptr(), doubles.as_mut_ptr(), 20_000) };
}
#[cfg(not(target_arch = "m68k"))]
fn hold(_: &mut [u32; 9], _: &mut [f64; 6]) {}

/// The check that failed in the game: a call for every corner.
#[inline(never)]
fn below(v: &u32, n: &usize) -> bool {
    (*v as usize) < *n
}

fn run() -> Result<u32, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [data, id, secs, rest @ ..] = &args[..] else {
        return Err("usage: soak DATA_DIR MESH SECONDS [PARTS]".into());
    };
    let id: [u8; 4] = id.as_bytes().try_into().map_err(|_| "MESH: 4 characters")?;
    let secs: u64 = secs.parse().map_err(|_| "SECONDS")?;
    let parts = rest.first().map_or("mcdb", String::as_str);

    let files = engine_tag_files(Path::new(data), &[]);
    let read = || -> Result<(Vec<u8>, Vec<u8>), String> {
        let vfs = NativeVfs::default_cwd();
        let archives: Vec<TagArchive> = files
            .paths
            .iter()
            .filter_map(|p| TagArchive::open(&vfs, &p.to_string_lossy()).ok())
            .collect();
        let tags = |g: [u8; 4], id: FourCC| {
            archives.iter().rev().find_map(|a| {
                a.find_tag_by_id(FourCC::new(g), id)
                    .and_then(|e| a.get_tag_data(e).ok())
            })
        };
        let mesh_data = tags(*b"mesh", FourCC::new(id)).ok_or("mesh tag not found")?;
        let mesh = MeshTag::from_bytes(&mesh_data).map_err(|e| format!("mesh: {e}"))?;
        let tex = tags(*b".256", mesh.landscape_tag).ok_or("no landscape texture")?;
        Ok((mesh_data, tex))
    };
    let colour = |(mesh_data, tex): &(Vec<u8>, Vec<u8>)| -> Result<(MeshTag, Landscape), String> {
        let mesh = MeshTag::from_bytes(mesh_data).map_err(|e| format!("mesh: {e}"))?;
        let land = Landscape::from_tags(mesh_data, &mesh, tex, &[])?;
        Ok((mesh, land))
    };
    let load = || colour(&read()?);
    // Where two byte runs differ, as words (cut to whole ones).
    let bytes = |what: &str, was: &[u8], now: &[u8], other: &[u32]| {
        if was == now {
            return 0;
        }
        let words = |v: &[u8]| -> Vec<u32> {
            v.as_chunks::<4>()
                .0
                .iter()
                .map(|c| u32::from_be_bytes(*c))
                .collect()
        };
        println!("bytes of {what} at {:p}/{:p}", was.as_ptr(), now.as_ptr());
        compare(what, &words(was), &words(now), other).max(1)
    };
    let raw = read()?;
    let (mesh, land) = colour(&raw)?;
    let build = |land: &Landscape| {
        let (c, r) = (mesh.cell_width.into(), mesh.cell_height.into());
        let simple = Simple {
            texture_cells: m2soft::maggie::cells_per_tile(land, c),
            error: 0.25,
            submerged: &[],
            cache: None,
        };
        FastLandscape::simplified(land, c, r, &simple)
    };
    let first = build(&land);
    let other: Vec<u32> = (0..1u32 << 18).collect();
    let pattern = |i: u32| i.wrapping_mul(0x9e37_79b1) ^ (i >> 7);
    let mut block: Vec<u32> = (0..4u32 << 20).map(pattern).collect();
    let copy = block.clone();
    let corners: Vec<u32> = land.triangles.iter().flatten().copied().collect();
    let points = land.points.len();
    println!("{} triangles, {points} points", land.triangles.len());

    let start = Instant::now();
    let (mut faults, mut round, mut fpu) = (0, 0u32, 0u32);
    let mut spent = [0u128; 4];
    let mut report = Instant::now();
    while start.elapsed().as_secs() < secs {
        round += 1;
        let t = Instant::now();
        if parts.contains('m') {
            faults += compare("memory at rest", &copy, &block, &other);
            block.copy_from_slice(&copy);
            faults += compare("memory just copied", &copy, &block, &other);
        }
        if parts.contains('r') {
            for k in 0..500u32 {
                let ints = core::array::from_fn(|i| pattern(round * 4096 + k * 9 + i as u32));
                let one = |i: u32| 1.0 + f64::from(pattern(k * 6 + i) | 1) / (1u64 << 52) as f64;
                let doubles: [f64; 6] = core::array::from_fn(|i| one(i as u32));
                let (mut a, mut b) = (ints, doubles);
                hold(&mut a, &mut b);
                if a != ints {
                    faults += 1;
                    println!("DIFFERS cpu registers: {ints:x?} now {a:x?}");
                }
                if b != doubles {
                    fpu += 1;
                    if fpu < 4 {
                        let hex = |v: [f64; 6]| v.map(f64::to_bits);
                        println!("fpu registers: {:x?} now {:x?}", hex(doubles), hex(b));
                    }
                }
            }
        }
        if parts.contains('f') {
            let now = read()?;
            faults += bytes("mesh tag", &raw.0, &now.0, &other);
            faults += bytes("texture tag", &raw.1, &now.1, &other);
        }
        if parts.contains('s') {
            let now = colour(&raw)?.1;
            faults += bytes("texels from memory", &land.texels, &now.texels, &other);
            faults += u32::from(now.triangles != land.triangles);
        }
        spent[0] += t.elapsed().as_millis();
        let t = Instant::now();
        if parts.contains('c') {
            for _ in 0..20 {
                let n = corners.iter().filter(|v| !below(v, &points)).count();
                if n != 0 {
                    faults += 1;
                    let again = corners.iter().filter(|v| !below(v, &points)).count();
                    println!("DIFFERS compute: {n} corners past the end, then {again}");
                }
            }
        }
        spent[1] += t.elapsed().as_millis();
        let t = Instant::now();
        let fresh = if parts.contains('d') {
            Some(load()?.1)
        } else {
            None
        };
        if let Some(l) = &fresh
            && (l.texels != land.texels || l.triangles != land.triangles)
        {
            faults += 1;
            bytes("texels loaded", &land.texels, &l.texels, &other);
        }
        spent[2] += t.elapsed().as_millis();
        let t = Instant::now();
        if parts.contains('b') {
            let now = build(fresh.as_ref().unwrap_or(&land));
            for ((name, a), (_, b)) in first.tables().into_iter().zip(now.tables()) {
                faults += compare(name, a, b, &other);
            }
        }
        spent[3] += t.elapsed().as_millis();
        if report.elapsed().as_secs() >= 60 {
            report = Instant::now();
            println!(
                "{} s: {round} rounds, {faults} faults; ms m/c/d/b {spent:?}",
                start.elapsed().as_secs()
            );
        }
    }
    println!("finished: {round} rounds, {faults} faults, {fpu} fpu changes; ms m/c/d/b {spent:?}");
    Ok(faults)
}

fn main() -> ExitCode {
    match run() {
        Ok(0) => ExitCode::SUCCESS,
        Ok(_) => ExitCode::from(5),
        Err(e) => {
            eprintln!("soak: {e}");
            ExitCode::FAILURE
        }
    }
}
