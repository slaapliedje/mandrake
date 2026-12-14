//! `m2view DATA_DIR --smoke-test BACKGROUND.ppm OUT_PREFIX`: draws the game's smoke (the effects
//! collection's sequences 11 and 12) over a frame of the game with each way of faking blending
//! (`m2soft::blend`), writes one picture per way and times each.

use std::path::Path;
use std::time::Instant;

use m2soft::blend::{Method, SoftImage, draw};
use m2soft::fast::Frame16;
use mandrake_common::FourCC;
use mandrake_tag::{CollectionTag, TagArchive};

const COLLECTIONS: [&[u8; 4]; 2] = [b"effe", b"inme"];
const SEQUENCES: [usize; 2] = [11, 12];

fn read_ppm(path: &str) -> Result<Frame16, String> {
    let d = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let mut fields = Vec::new();
    let mut i = 0;
    while fields.len() < 4 {
        while d.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        let s = i;
        while d.get(i).is_some_and(|c| !c.is_ascii_whitespace()) {
            i += 1;
        }
        fields.push(String::from_utf8_lossy(&d[s..i]).into_owned());
    }
    i += 1;
    let num = |k: usize| {
        fields[k]
            .parse::<u32>()
            .map_err(|_| format!("{path}: bad PPM"))
    };
    let (w, h) = (num(1)?, num(2)?);
    let mut f = Frame16::new(w, h);
    for (p, c) in f.pixels_mut().iter_mut().zip(d[i..].as_chunks::<3>().0) {
        *p = m2soft::fast::rgb565(c[0], c[1], c[2]);
    }
    Ok(f)
}

fn smoke_images(data: &Path) -> Vec<SoftImage> {
    let vfs = mandrake_common::NativeVfs::default_cwd();
    let mut archives = Vec::new();
    if let Ok(dir) = std::fs::read_dir(data.join("tags")) {
        for e in dir.flatten() {
            if let Ok(a) = TagArchive::open(&vfs, &e.path().to_string_lossy()) {
                archives.push(a);
            }
        }
    }
    let mut out = Vec::new();
    for id in COLLECTIONS {
        let Some(coll) = archives.iter().find_map(|a| {
            let e = a.find_tag_by_id(FourCC::new(*b".256"), FourCC::new(*id))?;
            CollectionTag::from_bytes(&a.get_tag_data(e).ok()?).ok()
        }) else {
            println!("collection {}: not found", String::from_utf8_lossy(id));
            continue;
        };
        for seq in SEQUENCES {
            for frame in 0..64 {
                let Some(f) = coll.sequence_frame(seq, 0, frame) else {
                    break;
                };
                let mut rgba =
                    mandrake_sprites::decode::sprite_texels(f, coll.palette(), &coll.color_table);
                // The collection's default palette is not the one the game gives smoke (it
                // comes out cyan): keep each texel's brightness, as grey.
                for p in rgba.as_chunks_mut::<4>().0 {
                    let l = (u32::from(p[0]) * 3 + u32::from(p[1]) * 6 + u32::from(p[2])) / 10;
                    p[..3].fill(l as u8);
                }
                let (w, h) = (u32::from(f.width.max(1)), u32::from(f.height.max(1)));
                if rgba.len() == (w * h * 4) as usize {
                    out.push(SoftImage::from_premul_rgba(w, h, &rgba));
                }
            }
            println!(
                "collection {} sequence {seq}: {} images so far",
                String::from_utf8_lossy(id),
                out.len()
            );
        }
        if !out.is_empty() {
            break;
        }
    }
    out
}

/// The puffs: image, place, scale and opacity (32nds), spread over the frame.
fn layout(n: usize, (w, h): (u32, u32)) -> Vec<(usize, (i32, i32), f32, u32)> {
    let mut s = 0x2468_ace1u32;
    let mut rnd = |m: u32| {
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        s % m
    };
    (0..24)
        .map(|_| {
            let scale = [1.0, 1.5, 2.0, 3.0][rnd(4) as usize];
            let opacity = [32, 32, 20, 12][rnd(4) as usize];
            (
                rnd(n as u32) as usize,
                (rnd(w) as i32 - 40, rnd(h) as i32 - 40),
                scale,
                opacity,
            )
        })
        .collect()
}

pub fn run(data: &str, background: &str, prefix: &str) -> Result<(), String> {
    let bg = read_ppm(background)?;
    let imgs = smoke_images(Path::new(data));
    if imgs.is_empty() {
        return Err("no smoke images found".into());
    }
    let sizes: Vec<String> = imgs
        .iter()
        .take(6)
        .map(|i| format!("{}x{}", i.w, i.h))
        .collect();
    println!(
        "{} smoke images, first sizes {}",
        imgs.len(),
        sizes.join(" ")
    );
    let puffs = layout(imgs.len(), (bg.width, bg.height));
    for (name, m) in [
        ("cut", Method::Cut),
        ("blend", Method::Blend),
        ("dither", Method::Dither4),
        ("checker", Method::Checker),
    ] {
        let mut f = Frame16::new(bg.width, bg.height);
        let mut pixels = 0u64;
        let reps = 20;
        let t = Instant::now();
        for _ in 0..reps {
            f.pixels_mut().copy_from_slice(bg.pixels());
            pixels = 0;
            for &(i, at, scale, opacity) in &puffs {
                pixels += u64::from(draw(&mut f, &imgs[i], at, scale, opacity, m));
            }
        }
        let total = t.elapsed().as_secs_f64() * 1e3 / f64::from(reps);
        // The background copy alone, to take off.
        let t = Instant::now();
        for _ in 0..reps {
            f.pixels_mut().copy_from_slice(bg.pixels());
        }
        let copy = t.elapsed().as_secs_f64() * 1e3 / f64::from(reps);
        f.pixels_mut().copy_from_slice(bg.pixels());
        for &(i, at, scale, opacity) in &puffs {
            draw(&mut f, &imgs[i], at, scale, opacity, m);
        }
        let ms = total - copy;
        println!(
            "{name:8} {ms:6.2} ms for {} puffs, {pixels} pixels: {:.1} ns a pixel",
            puffs.len(),
            ms * 1e6 / pixels.max(1) as f64
        );
        let out = format!("{prefix}{name}.ppm");
        std::fs::write(&out, f.ppm()).map_err(|e| format!("{out}: {e}"))?;
    }
    Ok(())
}
