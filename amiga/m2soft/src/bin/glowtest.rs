//! Lays a fixed set of glows and prints what they touched, to compare the 68k build with the PC.
use m2soft::fast::Frame16;
use m2soft::glow::{Glow, GlowLight, GlowMask};
use mandrake_view::camera::Mat4;

fn main() {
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
    let timed = std::env::args().nth(1).as_deref() == Some("time");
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
                intensity: 0xe000,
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
        "laying {:.1} us a shadow, darkening {:.1} us in all",
        us(t1.wrapping_sub(t0)) / f64::from(laid.max(1)),
        us(t3.wrapping_sub(t2))
    );
}
