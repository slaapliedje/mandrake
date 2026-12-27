//! Marks on the ground (blood, scorch marks, footprints) while a game runs: the landscape's texels as
//! the client keeps them, and the changed parts encoded into Maggie's tiles, a limited number of texels
//! a frame, so a battle's marks do not hold a frame up.

use crate::maggie::MaggieLandscape;
pub use mandrake_view::landscape::PixelRect;
use mandrake_view::landscape::{LandscapeTexels, ShadeOverlay};
use std::collections::VecDeque;

/// Texels a side of the squares changes are gathered in.
const SQUARE: u32 = 32;

pub struct GroundMarks<'a> {
    pub texels: LandscapeTexels,
    /// The scenery's shadows, painted over whatever changes under them: those that meet each square,
    /// by rows, in their own order.
    overlays: Vec<Vec<ShadeOverlay<'a>>>,
    size: (u32, u32),
    /// The changed part of each square that has one, in whole blocks, oldest first.
    pending: VecDeque<PixelRect>,
    batch: Vec<PixelRect>,
}

impl<'a> GroundMarks<'a> {
    pub fn new(texels: LandscapeTexels, overlays: Vec<ShadeOverlay<'a>>, size: (u32, u32)) -> Self {
        let across = size.0.div_ceil(SQUARE);
        let mut squares = vec![Vec::new(); (across * size.1.div_ceil(SQUARE)) as usize];
        for o in overlays {
            let Some(r) = o.pixel_rect(size.0, size.1) else {
                continue;
            };
            for y in r.y / SQUARE..(r.y + r.height).div_ceil(SQUARE) {
                for x in r.x / SQUARE..(r.x + r.width).div_ceil(SQUARE) {
                    squares[(y * across + x) as usize].push(o);
                }
            }
        }
        Self {
            texels,
            overlays: squares,
            size,
            pending: Default::default(),
            batch: Vec::new(),
        }
    }

    /// `rect` of the texels has changed.
    pub fn changed(&mut self, rect: PixelRect) {
        gather(&mut self.pending, rect, self.size);
    }

    /// Encodes changes into the tiles, the oldest first, until `budget` texels are done; those that
    /// are not in `view` wait. Returns how many were. Not while Maggie draws the landscape.
    pub fn encode(
        &mut self,
        tiles: &mut MaggieLandscape,
        budget: u32,
        view: &dyn Fn(PixelRect) -> bool,
    ) -> u32 {
        let across = self.size.0.div_ceil(SQUARE);
        let (mut done, mut at) = (0, 0);
        while done < budget
            && let Some(&r) = self.pending.get(at)
        {
            if !view(r) {
                at += 1;
                continue;
            }
            self.pending.remove(at);
            done += r.width * r.height;
            let square = r.y / SQUARE * across + r.x / SQUARE;
            self.batch.clear();
            self.batch.push(r);
            self.texels.rebuild_regions(
                &mut self.batch,
                &self.overlays[square as usize],
                |rect, rgba| tiles.patch(rect, rgba),
            );
        }
        done
    }
}

/// Adds `rect`, grown to whole blocks, to the parts waiting in each square it meets.
fn gather(pending: &mut VecDeque<PixelRect>, rect: PixelRect, size: (u32, u32)) {
    let (x1, y1) = (
        (rect.x + rect.width).next_multiple_of(4).min(size.0),
        (rect.y + rect.height).next_multiple_of(4).min(size.1),
    );
    let (x0, y0) = (rect.x & !3, rect.y & !3);
    for sy in y0 / SQUARE..y1.div_ceil(SQUARE) {
        for sx in x0 / SQUARE..x1.div_ceil(SQUARE) {
            let (l, t) = (x0.max(sx * SQUARE), y0.max(sy * SQUARE));
            let (r, b) = (x1.min((sx + 1) * SQUARE), y1.min((sy + 1) * SQUARE));
            let same = |p: &&mut PixelRect| p.x / SQUARE == sx && p.y / SQUARE == sy;
            if let Some(p) = pending.iter_mut().find(same) {
                let (r, b) = (r.max(p.x + p.width), b.max(p.y + p.height));
                (p.x, p.y) = (p.x.min(l), p.y.min(t));
                (p.width, p.height) = (r - p.x, b - p.y);
            } else {
                pending.push_back(PixelRect {
                    x: l,
                    y: t,
                    width: r - l,
                    height: b - t,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: u32, y: u32, width: u32, height: u32) -> PixelRect {
        PixelRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn changes_gather_by_square_in_whole_blocks() {
        let mut pending = VecDeque::new();
        let mut changed = |r| {
            gather(&mut pending, r, (64, 64));
            pending.iter().copied().collect::<Vec<_>>()
        };
        changed(at(5, 6, 1, 1));
        assert_eq!(changed(at(13, 2, 1, 1)), [at(4, 0, 12, 8)]);
        // Over two squares, one of them already waiting.
        assert_eq!(changed(at(30, 1, 4, 2)), [at(4, 0, 28, 8), at(32, 0, 4, 4)]);
        // At the landscape's edge.
        assert_eq!(changed(at(63, 63, 1, 1))[2], at(60, 60, 4, 4));
    }

    /// Patched tiles are the ones the changed landscape would have been given.
    #[test]
    fn a_patch_gives_the_changed_landscapes_tiles() {
        let mut seed = 5u32;
        let mut dice = |n: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) % n
        };
        let (tw, th) = (512u32, 256u32);
        let land = |texels: Vec<u8>| crate::Landscape {
            points: Vec::new(),
            triangles: Vec::new(),
            texels,
            tex_w: tw,
            tex_h: th,
            bare: None,
        };
        let mut texels: Vec<u8> = (0..tw * th * 4).map(|_| dice(256) as u8).collect();
        let tiles = |t: &Vec<u8>| MaggieLandscape::new(&land(t.clone()), tw / 8, th / 8, &[]);
        let mut patched = tiles(&texels);
        // Corners, edges, across the tiles' borders, and anywhere.
        let mut rects = vec![at(0, 0, 4, 4), at(508, 252, 4, 4), at(232, 100, 20, 8)];
        for _ in 0..40 {
            rects.push(at(dice(120) * 4, dice(56) * 4, 32, 32));
        }
        for r in rects {
            let (w, h) = (r.width.min(tw - r.x), r.height.min(th - r.y));
            let mut rgba = Vec::new();
            for y in r.y..r.y + h {
                for x in r.x..r.x + w {
                    let i = ((y * tw + x) * 4) as usize;
                    texels[i..i + 3].fill_with(|| dice(256) as u8);
                    rgba.extend_from_slice(&texels[i..i + 4]);
                }
            }
            patched.patch(at(r.x, r.y, w, h), &rgba);
        }
        let whole = tiles(&texels);
        for tile in 0..patched.tile_count() {
            assert!(
                patched.top_level(tile) == whole.top_level(tile),
                "tile {tile}"
            );
        }
    }
}
