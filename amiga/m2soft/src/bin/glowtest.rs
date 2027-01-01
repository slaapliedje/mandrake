//! Lays a fixed set of glows and prints what they touched, to compare the 68k build with the PC.
use m2soft::fast::Frame16;
use m2soft::glow::{Glow, GlowLight, GlowMask};
use mandrake_view::camera::Mat4;

/// `glowtest check`: overlays of random sizes under random views, their rows walked by the 68k's
/// kernel and by the plain code into two masks, which must come out the same.
fn check() {
    let clocks = |c: u32| f64::from(c) / 99_200.0;
    println!("core {}, AMMX {:?}", m2soft::core_number(), m2soft::ammx());
    let (wrong, c) = m2soft::fog::check_add();
    println!(
        "fog add: {wrong} rows wrong, {:.2} ms a 640x480 frame",
        clocks(c)
    );
    #[cfg(target_arch = "m68k")]
    {
        let (wrong, c) = m2soft::glow::check_darken();
        println!(
            "darkening: {wrong} runs wrong, {:.2} ms for 640x420",
            clocks(c)
        );
    }
    let mut seed = 0x1234_5678u32;
    let mut next = |n: u32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) % n
    };
    let (mut fast, mut plain) = (GlowMask::new(640, 420), GlowMask::new(640, 420));
    plain.plain_rows = true;
    let (mut laid, mut wrong, mut shown) = (0, 0, 0);
    for _ in 0..200 {
        // A third of the views square to the map.
        let turn = next(6283) as f32 / 1000.0;
        let (s, c) = match next(6) {
            0 => (0.0, 1.0),
            1 => (1.0, 0.0),
            _ => turn.sin_cos(),
        };
        let (near, tilt) = (1.0 + next(40) as f32 / 10.0, 0.2 + next(70) as f32 / 100.0);
        let vp = Mat4 {
            cols: [
                [c, s * tilt, s * 0.4, s * 0.6],
                [0.0, 0.8, -0.3, -0.6],
                [-s, c * tilt, c * 0.4, c * 0.6],
                [0.0, 0.0, 2.0, near],
            ],
        };
        fast.begin(&vp);
        plain.begin(&vp);
        for _ in 0..20 {
            let (w, h) = (1 + next(24), 1 + next(24));
            let pixels: Vec<u8> = (0..w * h).map(|_| next(256) as u8).collect();
            let g = Glow {
                x: next(4096) as i32 - 2048,
                y: next(4096) as i32 - 2048,
                width: w as u16,
                height: h as u16,
                pixels: &pixels,
                intensity: [0xffff, 0xff00, 0xfeff, 0x8000, 0x0100][next(5) as usize],
            };
            let ground = |x: i32, y: i32| [-(x as f32) / 512.0, 0.0, y as f32 / 512.0];
            let a = fast.add(&vp, &g, &ground);
            let b = plain.add(&vp, &g, &ground);
            laid += u32::from(a.is_some_and(|n| n > 0));
            wrong += u32::from(a.is_some() != b.is_some());
            if shown < 6
                && let Some(i) = fast
                    .contents()
                    .0
                    .iter()
                    .zip(plain.contents().0)
                    .position(|(a, b)| a != b)
            {
                shown += 1;
                let (f, p) = (fast.contents().0, plain.contents().0);
                let row = |v: &[u8]| v[i..(i + 8).min(v.len())].to_vec();
                println!(
                    "{w}x{h} at {:#x}: level {i}, {:?} for {:?}",
                    g.intensity,
                    row(f),
                    row(p)
                );
            }
        }
        wrong += u32::from(fast.contents() != plain.contents());
        let mut frame = Frame16::new(640, 420);
        let light = GlowLight::darken([20, 10, 40], 1.0 / 40.0);
        fast.apply(&mut frame, &light);
        plain.apply(&mut frame, &light);
    }
    println!(
        "check: {laid} overlays laid, {} by the kernel, {wrong} differences, walked {:?} and {:?}",
        fast.kernel, fast.walked, plain.walked
    );
}

fn main() {
    if std::env::args().any(|a| a == "plain") {
        m2soft::set_ammx(m2soft::Ammx::None);
    }
    if std::env::args().nth(1).as_deref() == Some("check") {
        return check();
    }
    // A tilted view over the ground (the renderer's y up, z away).
    let vp = Mat4 {
        cols: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 0.8, -0.3, -0.6],
            [0.0, 0.6, 0.4, 0.8],
            [0.0, 0.0, 2.0, 4.0],
        ],
    };
    let ground = |x: i32, y: i32| [-(x as f32) / 512.0, 0.0, y as f32 / 512.0];
    let pixels: Vec<u8> = (0..16u8)
        .map(|i| {
            if [0, 3, 12, 15].contains(&i) {
                0
            } else {
                40 + i * 10
            }
        })
        .collect();
    let mut mask = GlowMask::new(640, 420);
    mask.begin(&vp);
    let (mut laid, mut touched) = (0, 0u32);
    for (k, gy) in (-2048..2048).step_by(300).enumerate() {
        for gx in (-2048..2048).step_by(300) {
            let g = Glow {
                x: gx,
                y: gy,
                width: 4,
                height: 4,
                pixels: &pixels,
                intensity: 0xc000,
            };
            let before = mask.sums();
            if let Some(n) = mask.add(&vp, &g, &ground) {
                if std::env::args().any(|a| a == "-v") {
                    let after = mask.sums();
                    println!("{gx},{gy}: {n} {}", after.0 - before.0);
                }
                laid += 1;
                touched += n;
                if k == 7 && gx == -248 {
                    println!("glow at {gx},{gy}: {n} pixels");
                }
            }
        }
    }
    println!("mask sums {:?}", mask.sums());
    let mut frame = Frame16::new(640, 420);
    frame.clear();
    mask.apply(&mut frame, &GlowLight::new([255, 161, 0], 0.2, 16));
    let sum: u64 = frame.pixels().iter().map(|&p| u64::from(p)).sum();
    let lit = frame.pixels().iter().filter(|&&p| p != 0).count();
    println!("{laid} glows laid, {touched} mask pixels, {lit} lit, checksum {sum}");

    // Shadows: unit-sized images (18 x 16, levels from a hash) mixed toward a dark colour over
    // a patterned frame, through the darkening pass.
    let shadow: Vec<u8> = (0..18u32 * 16)
        .map(|i| {
            let h = i.wrapping_mul(2_654_435_761) >> 24;
            if h < 96 { 0 } else { h as u8 }
        })
        .collect();
    let mut mask = GlowMask::new(640, 420);
    mask.begin(&vp);
    let (mut laid, mut touched) = (0, 0);
    // `glowtest time`: the cost of laying them, from the 68080's cycle counter (an instruction
    // the emulator's 68040 does not have; it reads 0 off the 68k).
    let arg = std::env::args().nth(1).unwrap_or_default();
    let timed = arg.starts_with("time");
    let faded = arg != "time-full";
    let clock = || if timed { m2soft::cycle_count() } else { 0 };
    let t0 = clock();
    for gy in (-2048..2048).step_by(350) {
        for gx in (-2048..2048).step_by(350) {
            let g = Glow {
                x: gx,
                y: gy,
                width: 18,
                height: 16,
                pixels: &shadow,
                intensity: if faded { 0xe000 } else { 0xffff },
            };
            if let Some(n) = mask.add(&vp, &g, &ground) {
                laid += 1;
                touched += n;
            }
        }
    }
    let t1 = clock();
    let mut frame = Frame16::new(640, 420);
    for (i, p) in frame.pixels_mut().iter_mut().enumerate() {
        *p = ((i as u32).wrapping_mul(2_654_435_761) >> 16) as u16;
    }
    let t2 = clock();
    mask.apply(&mut frame, &GlowLight::darken([20, 10, 40], 1.0 / 40.0));
    let t3 = clock();
    let sum: u64 = frame
        .pixels()
        .iter()
        .enumerate()
        .map(|(i, &p)| u64::from(p) * (i as u64 % 7 + 1))
        .sum();
    println!("{laid} shadows laid, {touched} mask pixels, checksum {sum}");
    let us = |c: u32| f64::from(c) / 99.2;
    if !timed {
        return;
    }
    println!(
        "us in all: cull, image, corners, stamp {:?}; rows, pixels, triangle ones {:?}",
        mask.parts.map(|c| (c as f64 / 99.2) as u32),
        mask.walked
    );
    println!(
        "laying {:.1} us a shadow, darkening {:.1} us in all",
        us(t1.wrapping_sub(t0)) / f64::from(laid.max(1)),
        us(t3.wrapping_sub(t2))
    );
}
