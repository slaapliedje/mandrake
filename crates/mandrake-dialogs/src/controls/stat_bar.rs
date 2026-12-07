use mandrake_tag::Rect;
use mandrake_tag::font::{Bitmap32, RgbColor};

use super::list::{fill_rect, frame_rect, inset};
use super::{Click, ControlProc, DrawContext, ItemState};
use crate::resources::Resources;

const MAX_FRACTION: i16 = 256;
const BLACK: RgbColor = [0; 3];
const MARKER_COLOR: RgbColor = [0xffff, 0xffff, 0xcccc];
const FILL_TRANSPARENCY: u32 = 0x4000;
const TRACK_TRANSPARENCY: u32 = 0x5555;
const MARKER_WIDTH: i32 = 2;

pub struct StatBar {
    fraction: i16,
    average_point: i16,
    color: RgbColor,
    marker_color: RgbColor,
}

impl StatBar {
    pub fn new(res: &mut Resources) -> Self {
        Self {
            fraction: 0,
            average_point: -1,
            color: res.dialog_color(8),
            marker_color: MARKER_COLOR,
        }
    }

    pub fn set_fraction(&mut self, item: &mut ItemState, fraction: i16) {
        let clamped = fraction.clamp(0, MAX_FRACTION);
        if self.fraction != clamped {
            self.fraction = clamped;
            item.dirty = true;
        }
    }

    pub fn set_average_point(&mut self, item: &mut ItemState, average_point: i16) {
        let clamped = if average_point < 0 {
            -1
        } else {
            average_point.min(MAX_FRACTION)
        };
        if self.average_point != clamped {
            self.average_point = clamped;
            item.dirty = true;
        }
    }

    pub fn set_values(&mut self, item: &mut ItemState, fraction: i16, average_point: i16) {
        self.set_fraction(item, fraction);
        self.set_average_point(item, average_point);
    }

    pub fn set_color(&mut self, item: &mut ItemState, color: RgbColor) {
        if self.color != color {
            self.color = color;
            item.dirty = true;
        }
    }

    pub const fn fraction(&self) -> i16 {
        self.fraction
    }

    pub const fn average_point(&self) -> i16 {
        self.average_point
    }
}

impl ControlProc for StatBar {
    fn draw(&self, item: &ItemState, _ctx: &DrawContext<'_>, bitmap: &mut Bitmap32) {
        let r = item.rect;
        if r.width() <= 0 || r.height() <= 0 {
            return;
        }
        frame_rect(bitmap, BLACK, r, 0x8000);
        let inner = inset(r, 1, 1);
        if inner.width() <= 0 || inner.height() <= 0 {
            return;
        }
        fill_rect(bitmap, BLACK, inner, TRACK_TRANSPARENCY);
        let filled = (inner.width() * i32::from(self.fraction)) / i32::from(MAX_FRACTION);
        if filled > 0 {
            let bar = Rect::new(inner.top, inner.left, inner.bottom, inner.left + filled);
            fill_rect(bitmap, self.color, bar, FILL_TRANSPARENCY);
        }
        if self.average_point >= 0 {
            let offset = (inner.width() * i32::from(self.average_point)) / i32::from(MAX_FRACTION);
            let max_left = (inner.right - MARKER_WIDTH).max(inner.left);
            let x = (inner.left + offset).clamp(inner.left, max_left);
            let marker = Rect::new(r.top, x, r.bottom, (x + MARKER_WIDTH).min(r.right));
            fill_rect(bitmap, self.marker_color, marker, 0);
        }
    }

    fn click(&mut self, _item: &mut ItemState, _click: &Click) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_common::FourCC;

    #[test]
    fn draws_bar_and_two_pixel_average_marker() {
        let mut res = Resources::from_source(|_, _| None);
        let mut item = ItemState {
            id: 18,
            kind: FourCC(*b"sacc"),
            rect: Rect::new(2, 10, 15, 112),
            flags: 0,
            pressed: false,
            dirty: false,
        };
        let mut bar = StatBar::new(&mut res);
        bar.set_color(&mut item, [0x2000, 0xc000, 0x4000]);
        bar.set_values(&mut item, 128, 192);
        assert_eq!(bar.fraction(), 128);
        assert_eq!(bar.average_point(), 192);

        let mut bmp = Bitmap32::new(140, 20, 0xff00_0000);
        let ctx = DrawContext {
            res: &res,
            now_tick: 0,
            focused: false,
        };
        bar.draw(&item, &ctx, &mut bmp);

        // Average marker is at inner.left (11) + 100 * 192 / 256 = 86, spanning 2 px.
        let marker_px = bmp.get(86, 8);
        let marker_px2 = bmp.get(87, 8);
        assert_eq!(marker_px, 0xffff_ffcc);
        assert_eq!(marker_px2, 0xffff_ffcc);
        // Filled portion at x=20 has green channel boosted compared to unfilled x=70.
        let filled_g = (bmp.get(20, 8) >> 8) & 0xff;
        let unfilled_g = (bmp.get(70, 8) >> 8) & 0xff;
        assert!(filled_g > unfilled_g);
    }
}
