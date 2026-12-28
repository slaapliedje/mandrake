//! The still camera's picture: while the camera stands and nothing on the ground changes, the
//! landscape with the models over it is copied back each frame instead of drawn again.
//!
//! The units' shadows and the fires' glows change every frame and lie between the two: they go
//! over the copy, and the models' pixels (where the models left a depth) are put back over them.

use crate::fast::Frame16;
use crate::glow::GlowMask;
use crate::models::ModelScene;
use mandrake_view::camera::Mat4;

/// What to do for this frame's landscape and models.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Draw them; the camera moved, or the view changes too often to be worth keeping.
    Draw,
    /// Draw them (the models straight after the landscape) and keep the picture.
    Keep,
    /// Draw the landscape, put the kept picture's models over it (`models_over`) and keep that.
    Ground,
    /// The kept picture is this frame's.
    Restore,
}

type Key = ([u32; 16], [u32; 3], (u32, u32));

#[derive(Default)]
pub struct StillView {
    key: Option<Key>,
    /// `pixels` is `key`'s picture.
    kept: bool,
    /// The kept picture has been used.
    used: bool,
    pixels: Vec<u32>,
    /// The shadows' touched rows this frame: row, first column, end column.
    touched: Vec<(u32, u32, u32)>,
    /// Statistics: frames by plan, in `Plan`'s order.
    pub count: [u32; 4],
}

impl StillView {
    fn key(vp: &Mat4, eye: [f32; 3], size: (u32, u32)) -> Key {
        let c = &vp.cols;
        (
            core::array::from_fn(|i| c[i / 4][i % 4].to_bits()),
            eye.map(f32::to_bits),
            size,
        )
    }

    /// Whether the last frame's view was this one.
    pub fn stands(&self, vp: &Mat4, eye: [f32; 3], size: (u32, u32)) -> bool {
        self.key == Some(Self::key(vp, eye, size))
    }

    /// The plan for a frame of `size` seen by `vp` from `eye`; `ground` and `models` when
    /// anything of the landscape or of the models in view is not as it was last frame.
    pub fn plan(
        &mut self,
        vp: &Mat4,
        eye: [f32; 3],
        size: (u32, u32),
        (ground, models): (bool, bool),
    ) -> Plan {
        let key = Self::key(vp, eye, size);
        let plan = if self.key != Some(key) {
            self.key = Some(key);
            Plan::Draw
        } else if !models {
            match (self.kept, ground) {
                (true, true) => Plan::Ground,
                (true, false) => Plan::Restore,
                (false, _) => Plan::Keep,
            }
        } else if self.kept && self.used {
            Plan::Keep
        } else {
            // The last picture was of no use: the models change every frame.
            Plan::Draw
        };
        match plan {
            Plan::Draw => self.kept = false,
            Plan::Keep => (self.kept, self.used) = (true, false),
            Plan::Ground | Plan::Restore => self.used = true,
        }
        self.count[plan as usize] += 1;
        plan
    }

    /// Keeps `frame`'s view (Maggie's last span landed).
    pub fn save(&mut self, frame: &Frame16) {
        let from = frame.pairs();
        if self.pixels.len() == from.len() {
            self.pixels.copy_from_slice(from);
        } else {
            self.pixels = from.to_vec();
        }
    }

    /// Puts the kept picture in `frame`.
    pub fn restore(&self, frame: &mut Frame16) {
        frame.pairs_mut().copy_from_slice(&self.pixels);
    }

    /// Notes where `mask` is about to change the frame (before `GlowMask::apply`).
    pub fn note(&mut self, mask: &GlowMask, frame: &Frame16) {
        mask.touched(frame.width, frame.height, |y, x0, x1| {
            self.touched.push((y, x0, x1));
        });
    }

    /// Puts the kept picture's models over `frame`'s new landscape.
    pub fn models_over(&self, frame: &mut Frame16, models: Option<&ModelScene>) {
        let Some(models) = models else {
            return;
        };
        let half = frame.width as usize / 2;
        let height = frame.height;
        let pairs = frame.pairs_mut();
        for y in 0..height {
            let Some((at, depth)) = models.drawn_pairs(y) else {
                continue;
            };
            let at = y as usize * half + at;
            let row = pairs[at..].iter_mut().zip(&self.pixels[at..]);
            for ((p, &k), z) in row.zip(depth) {
                // Both pixels are the ground's, or both a model's, nearly always.
                let (a, b) = (z[0] != u16::MAX, z[1] != u16::MAX);
                if a && b {
                    *p = k;
                } else if a || b {
                    // The first pixel of the pair in memory.
                    let first = u32::from_ne_bytes([0xff, 0xff, 0, 0]);
                    let m = if a { first } else { !first };
                    *p = (*p & !m) | (k & m);
                }
            }
        }
    }

    /// Puts the models' pixels back over the noted places.
    pub fn uncover(&mut self, frame: &mut Frame16, models: Option<&ModelScene>) {
        let width = frame.width as usize;
        let kept = Frame16::halves(&self.pixels);
        let pixels = frame.pixels_mut();
        for (y, x0, x1) in self.touched.drain(..) {
            let Some((at, depth)) = models.and_then(|m| m.drawn(y, x0, x1)) else {
                continue;
            };
            let at = y as usize * width + at as usize;
            let row = pixels[at..].iter_mut().zip(&kept[at..]);
            for ((p, k), &z) in row.zip(depth) {
                if z != u16::MAX {
                    *p = *k;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32) -> Mat4 {
        let mut m = Mat4 {
            cols: [[0.0; 4]; 4],
        };
        m.cols[3][0] = x;
        m
    }

    #[test]
    fn keeps_a_view_that_stands_and_draws_one_that_changes() {
        let mut s = StillView::default();
        let mut go = |x: f32, changes| s.plan(&at(x), [0.0; 3], (8, 4), changes);
        let (same, ground, models) = ((false, false), (true, false), (false, true));
        assert_eq!(go(1.0, same), Plan::Draw);
        assert_eq!(go(2.0, same), Plan::Draw, "the camera moved");
        assert_eq!(go(2.0, same), Plan::Keep);
        assert_eq!(go(2.0, same), Plan::Restore);
        assert_eq!(go(2.0, ground), Plan::Ground);
        assert_eq!(go(2.0, ground), Plan::Ground, "moving water");
        assert_eq!(go(2.0, same), Plan::Restore);
        assert_eq!(go(2.0, models), Plan::Keep, "a model changed once");
        assert_eq!(go(2.0, models), Plan::Draw, "and again: not worth keeping");
        assert_eq!(go(2.0, models), Plan::Draw);
        assert_eq!(go(2.0, ground), Plan::Keep);
        assert_eq!(go(2.0, same), Plan::Restore);
        assert_eq!(go(3.0, same), Plan::Draw);
    }

    #[test]
    fn a_kept_picture_comes_back() {
        let (mut a, mut b) = (Frame16::new(8, 4), Frame16::new(8, 4));
        for (i, p) in a.pixels_mut().iter_mut().enumerate() {
            *p = i as u16;
        }
        let mut s = StillView::default();
        s.save(&a);
        s.restore(&mut b);
        assert_eq!(a.pixels(), b.pixels());
    }
}
