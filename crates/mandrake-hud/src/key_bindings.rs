//! The key-binding table (F8): its rows and its picture, drawn with the game's font.

use mandrake_tag::Rect;
use mandrake_tag::font::{
    Bitmap32, FontFamily, RgbColor, TextClip, TextLocale, draw_string, string_width, text_flags,
};

pub const ROW_WIDTH: i32 = 0x136;
pub const ROW_HEIGHT: i32 = 0x19;
pub const COLUMN_GAP: i32 = 10;
pub const MARGIN: i32 = 3;
pub const BAND_TRANSPARENCY: u32 = 0x8000;
pub const FONT: usize = 1;
pub const PRIORITY: i16 = -500;
pub const ACTION_NAMES_ID: [u8; 4] = *b"inan";
pub const KEY_NAMES_ID: [u8; 4] = *b"inkn";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyNames {
    pub actions: Vec<Vec<u8>>,
    pub keys: Vec<Vec<u8>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct KeyBindingRow {
    pub action: Vec<u8>,
    pub key: Vec<u8>,
}

pub fn rows_per_column(count: usize, (width, height): (i32, i32)) -> i32 {
    let n = count as i32;
    let half = (n + 1) >> 1;
    let fit = ((height - MARGIN) / ROW_HEIGHT).max(1);
    let per_column = half.min(fit).max(1);
    let columns_fit = ((width - MARGIN + COLUMN_GAP) / (ROW_WIDTH + COLUMN_GAP)).max(2);
    if (n + per_column - 1) / per_column <= columns_fit {
        per_column
    } else {
        ((n + columns_fit - 1) / columns_fit).max(per_column)
    }
}

pub fn row_rect(index: usize, per_column: i32) -> Rect {
    let (column, row) = (index as i32 / per_column, index as i32 % per_column);
    let left = MARGIN + column * (ROW_WIDTH + COLUMN_GAP);
    let top = MARGIN + row * ROW_HEIGHT;
    Rect::new(top, left, top + ROW_HEIGHT, left + ROW_WIDTH)
}

pub struct KeyBindingsStyle<'a> {
    pub family: &'a FontFamily,
    pub locale: &'a TextLocale,
    pub color: RgbColor,
}

pub fn image(
    rows: &[KeyBindingRow],
    frame: Rect,
    style: &KeyBindingsStyle<'_>,
) -> Option<(Rect, Bitmap32)> {
    if rows.is_empty() {
        return None;
    }
    let per_column = rows_per_column(rows.len(), (frame.width(), frame.height()));
    let rects: Vec<Rect> = (0..rows.len())
        .map(|i| row_rect(i, per_column).offset(frame.left, frame.top))
        .collect();
    let bounds = rects.iter().fold(rects[0], |a, b| {
        Rect::new(
            a.top.min(b.top),
            a.left.min(b.left),
            a.bottom.max(b.bottom),
            a.right.max(b.right),
        )
    });
    let text = |background: u32| {
        let mut bmp = Bitmap32::new(bounds.width(), bounds.height(), background);
        for (row, r) in rows.iter().zip(&rects) {
            let mut rect = Rect::new(
                r.top - bounds.top,
                r.left - bounds.left,
                r.bottom - bounds.top,
                r.right - bounds.left,
            );
            let mut draw = |rect: Rect, s: &[u8], flags: u32| {
                draw_string(
                    &mut bmp,
                    rect,
                    TextClip::None,
                    style.family,
                    -1,
                    s,
                    style.color,
                    flags,
                    0,
                    style.locale,
                );
            };
            draw(rect, &row.key, text_flags::MIDDLE | text_flags::RIGHT);
            rect.right -= string_width(style.family, -1, &row.key, style.locale);
            draw(rect, &row.action, text_flags::MIDDLE);
        }
        bmp
    };
    let (black, white) = (text(0xff00_0000), text(0xffff_ffff));
    let coverage = crate::command_bar::coverage_rgba(&black, &white);
    let band_alpha = 0xffff - BAND_TRANSPARENCY;
    let w = bounds.width();
    let h = bounds.height();
    let mut banded = vec![false; (w * h) as usize];
    for r in &rects {
        let y0 = (r.top - bounds.top).clamp(0, h);
        let y1 = (r.bottom - bounds.top).clamp(0, h);
        let x0 = (r.left - bounds.left).clamp(0, w);
        let x1 = (r.right - bounds.left).clamp(0, w);
        for y in y0..y1 {
            let row = (y * w) as usize;
            banded[row + x0 as usize..row + x1 as usize].fill(true);
        }
    }
    let mut out = Bitmap32::new(w, h, 0);
    for (i, px) in coverage.as_chunks::<4>().0.iter().enumerate() {
        let cov = u32::from(px[3]) * 0x101;
        let under = if banded[i] { band_alpha } else { 0 };
        let a = cov + (0xffff - cov) * under / 0xffff;
        let ch = |t: u8| {
            (u32::from(t) * cov)
                .checked_div(a)
                .map_or(0, |v| v.min(255))
        };
        out.pixels[i] = (a >> 8) << 24 | ch(px[0]) << 16 | ch(px[1]) << 8 | ch(px[2]);
    }
    let (full_w, full_h) = (
        bounds.right - frame.left + MARGIN,
        bounds.bottom - frame.top + MARGIN,
    );
    let scale = f64::min(
        f64::from(frame.width()) / f64::from(full_w),
        f64::from(frame.height()) / f64::from(full_h),
    );
    if scale < 1.0 {
        let w = ((f64::from(out.width) * scale).floor() as i32).max(1);
        let h = ((f64::from(out.height) * scale).floor() as i32).max(1);
        let left = frame.left + (f64::from(MARGIN) * scale).round() as i32;
        let top = frame.top + (f64::from(MARGIN) * scale).round() as i32;
        return Some((Rect::new(top, left, top + h, left + w), shrink(&out, w, h)));
    }
    Some((bounds, out))
}

fn shrink(src: &Bitmap32, w: i32, h: i32) -> Bitmap32 {
    let mut out = Bitmap32::new(w, h, 0);
    let (sx, sy) = (
        f64::from(src.width) / f64::from(w),
        f64::from(src.height) / f64::from(h),
    );
    for y in 0..h {
        let (y0, y1) = (
            (f64::from(y) * sy) as i32,
            ((f64::from(y + 1) * sy).ceil() as i32),
        );
        for x in 0..w {
            let (x0, x1) = (
                (f64::from(x) * sx) as i32,
                ((f64::from(x + 1) * sx).ceil() as i32),
            );
            let mut acc = [0u64; 4];
            let mut n = 0u64;
            for v in y0..y1.min(src.height) {
                for u in x0..x1.min(src.width) {
                    let p = src.get(u, v);
                    let a = u64::from(p >> 24);
                    acc[0] += a;
                    acc[1] += a * u64::from(p >> 16 & 0xff);
                    acc[2] += a * u64::from(p >> 8 & 0xff);
                    acc[3] += a * u64::from(p & 0xff);
                    n += 1;
                }
            }
            if n == 0 || acc[0] == 0 {
                continue;
            }
            let a = (acc[0] / n) as u32;
            let c = |k: usize| (acc[k] / acc[0]) as u32;
            out.set(x, y, a << 24 | c(1) << 16 | c(2) << 8 | c(3));
        }
    }
    out
}

pub fn rgba(bmp: &Bitmap32) -> Vec<u8> {
    bmp.pixels
        .iter()
        .flat_map(|&p| [(p >> 16) as u8, (p >> 8) as u8, p as u8, (p >> 24) as u8])
        .collect()
}
