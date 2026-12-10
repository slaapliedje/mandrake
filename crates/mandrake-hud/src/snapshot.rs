//! A saved game's snapshot (the picture the saved-games dialog shows) and its header: shared by
//! the PC client and the Apollo V4 (m2view).

use mandrake_rec::saved_game::{
    CONSOLE_LINES, ConsoleLine, SNAPSHOT_FORMAT_32_BIT, SNAPSHOT_HEIGHT, SNAPSHOT_WIDTH,
    SavedGameHeader, Snapshot,
};

use crate::camera_control::ObserverState;

/// A saved game's header: where the observer is, and the console's cached lines.
pub fn saved_game_header(
    observer: &ObserverState,
    cached: &[crate::console::ConsoleLine],
) -> SavedGameHeader {
    let location = observer.location();
    let mut console: Vec<ConsoleLine> = cached
        .iter()
        .map(|l| ConsoleLine {
            kind: l.player,
            text: l.text.clone(),
        })
        .collect();
    console.resize(
        CONSOLE_LINES,
        ConsoleLine {
            kind: 0,
            text: Vec::new(),
        },
    );
    SavedGameHeader {
        snapshot_width: SNAPSHOT_WIDTH as i16,
        snapshot_height: SNAPSHOT_HEIGHT as i16,
        snapshot_format: SNAPSHOT_FORMAT_32_BIT,
        observer_x: location.point.0,
        observer_y: location.point.1,
        observer_facing: location.facing as i16,
        observer_zoom: observer.zoom_factor(),
        console,
        console_count: cached.len() as i16,
    }
}

/// A saved game's snapshot from the frame's view `rect` (left, top, width, height) of a `size`
/// RGBA frame: its middle 4:3, averaged down to the snapshot's 160x120.
pub fn snapshot_of_frame(size: (u32, u32), rgba: &[u8], rect: (u32, u32, u32, u32)) -> Snapshot {
    let (left, top, width, height) = rect;
    let (left, width) = if u64::from(width) * 3 > u64::from(height) * 4 {
        let cut = height * 4 / 3;
        (left + (width - cut) / 2, cut)
    } else {
        (left, width)
    };
    let (sw, sh) = (SNAPSHOT_WIDTH, SNAPSHOT_HEIGHT);
    let mut out = Vec::with_capacity((sw * sh * 4) as usize);
    for y in 0..sh {
        let y0 = top + y * height / sh;
        let y1 = (top + (y + 1) * height / sh).max(y0 + 1).min(size.1);
        for x in 0..sw {
            let x0 = left + x * width / sw;
            let x1 = (left + (x + 1) * width / sw).max(x0 + 1).min(size.0);
            let mut sum = [0u64; 3];
            let mut n = 0u64;
            for py in y0..y1 {
                for px in x0..x1 {
                    let p = &rgba[((py * size.0 + px) * 4) as usize..][..3];
                    for (s, &c) in sum.iter_mut().zip(p) {
                        *s += u64::from(c);
                    }
                    n += 1;
                }
            }
            let n = n.max(1);
            out.extend(sum.iter().map(|&s| ((s + n / 2) / n) as u8));
            out.push(0xff);
        }
    }
    Snapshot {
        width: sw,
        height: sh,
        rgba: out,
    }
}

/// An all-black snapshot, for a save made with no frame to take one from.
pub fn black() -> Snapshot {
    Snapshot {
        width: SNAPSHOT_WIDTH,
        height: SNAPSHOT_HEIGHT,
        rgba: [0, 0, 0, 0xff].repeat((SNAPSHOT_WIDTH * SNAPSHOT_HEIGHT) as usize),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_snapshot_is_the_views_middle_four_by_three() {
        let (w, h) = (1280u32, 720u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let p = ((y * w + x) * 4) as usize;
                let c = if x < 160 {
                    [255, 0, 0]
                } else if x < 1120 {
                    [0, 255, 0]
                } else {
                    [0, 0, 255]
                };
                rgba[p..p + 3].copy_from_slice(&c);
                rgba[p + 3] = 255;
            }
        }
        let s = snapshot_of_frame((w, h), &rgba, (0, 0, w, h));
        assert_eq!((s.width, s.height), (160, 120));
        assert!(s.rgba.chunks(4).all(|p| p == [0, 255, 0, 255]));
        let (top, height) = (40, 640);
        let s = snapshot_of_frame((w, h), &rgba, (0, top, w, height));
        assert!(s.rgba.chunks(4).all(|p| p == [0, 255, 0, 255]));
    }

    #[test]
    fn a_black_snapshot_is_whole() {
        let b = black();
        assert_eq!(b.rgba.len(), 160 * 120 * 4);
        assert_eq!(b.to_bytes()[..4], [0xff, 0, 0, 0]);
    }
}
