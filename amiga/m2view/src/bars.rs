//! The in-game bars on the V4: mandrake-hud draws each bar into a 32-bit bitmap (the code the PC
//! client uses); here it is converted to the screen's RGB565 once each time the bar changes, and
//! copied into every frame.

use m2soft::fast::{Frame16, rgb565};
use mandrake_hud::hud::{BarId, Hud};

struct BarImage {
    revision: u64,
    left: i32,
    top: i32,
    width: usize,
    pixels: Vec<u16>,
}

pub struct Bars {
    pub hud: Hud,
    images: [Option<BarImage>; 2],
    /// Per frame buffer, the revision of each bar it holds: drawing touches only the rows
    /// between the bars, so a buffer keeps its bars until they change.
    held: [[Option<u64>; 2]; 3],
}

impl Bars {
    pub fn new(hud: Hud) -> Self {
        Bars {
            hud,
            images: [None, None],
            held: [[None; 2]; 3],
        }
    }

    /// Converts the bars that changed since the last frame.
    pub fn update(&mut self) {
        for (slot, id) in [BarId::Status, BarId::Control].into_iter().enumerate() {
            let shown = match id {
                BarId::Status => self.hud.status_bar_shown,
                BarId::Control => self.hud.control_bar_shown,
            };
            if !shown {
                self.images[slot] = None;
                continue;
            }
            let revision = self.hud.bar_revision(id);
            if self.images[slot]
                .as_ref()
                .is_some_and(|i| i.revision == revision)
            {
                continue;
            }
            let rect = self.hud.bar(id).rect;
            let bmp = self.hud.draw(id);
            let pixels = bmp
                .pixels
                .iter()
                .map(|&p| rgb565((p >> 16) as u8, (p >> 8) as u8, p as u8))
                .collect();
            self.images[slot] = Some(BarImage {
                revision,
                left: rect.left,
                top: rect.top,
                width: bmp.width.max(0) as usize,
                pixels,
            });
        }
    }

    /// Something else drew over frame buffer `buf` (0..3): the bars go back on it next time.
    pub fn forget(&mut self, buf: usize) {
        self.held[buf] = [None; 2];
    }

    /// The rows between the bars, as the client's world view: (first row, rows).
    pub fn view_rows(&self, height: u32) -> (u32, u32) {
        let status = self.hud.bar(BarId::Status).rect;
        let top = if self.hud.status_bar_shown {
            status.bottom
        } else {
            status.top
        }
        .clamp(0, height as i32) as u32;
        let bottom = if self.hud.control_bar_shown {
            self.hud
                .bar(BarId::Control)
                .rect
                .top
                .clamp(top as i32, height as i32) as u32
        } else {
            height
        };
        (top, bottom - top)
    }

    /// Copies the bars that changed since frame buffer `buf` (0..3) last had them over it
    /// (clipped to it).
    pub fn draw(&mut self, frame: &mut Frame16, buf: usize) {
        let (fw, fh) = (frame.width as i32, frame.screen_height() as i32);
        let dst = frame.screen_pixels_mut();
        for (slot, img) in self.images.iter().enumerate() {
            let Some(img) = img else {
                continue;
            };
            if img.width == 0 || self.held[buf][slot] == Some(img.revision) {
                continue;
            }
            self.held[buf][slot] = Some(img.revision);
            let x0 = img.left.max(0);
            let x1 = (img.left + img.width as i32).min(fw);
            if x0 >= x1 {
                continue;
            }
            for (row, src) in img.pixels.chunks_exact(img.width).enumerate() {
                let y = img.top + row as i32;
                if !(0..fh).contains(&y) {
                    continue;
                }
                let s = (x0 - img.left) as usize;
                let d = (y * fw + x0) as usize;
                let n = (x1 - x0) as usize;
                dst[d..d + n].copy_from_slice(&src[s..s + n]);
            }
        }
    }
}
