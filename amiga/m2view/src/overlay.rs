//! The see-through interface over the world on the V4: the score table and the console lines.
//! mandrake-hud lays them out and draws their text into 32-bit images, as for the PC client; the
//! V4 has no GPU to blend them, so each image is turned into RGB565 with a 5-bit alpha when it
//! changes, and blended over every frame by the CPU (`blend`).

use m2soft::fast::{Frame16, rgb565};
use mandrake_hud::hud::Hud;
use mandrake_hud::{console, scores};
use mandrake_tag::Rect;

/// 0..=32 from the engine's 16-bit transparency (0 opaque), as the client's
/// `transparency_alpha`.
pub(crate) fn alpha5(transparency: u16) -> u32 {
    ((0xffff - u32::from(transparency)) >> 8) * 32 / 255
}

/// `d` moved towards `s` by `a`/32 (0..=32), all three channels at once.
#[inline]
pub(crate) fn blend(d: u16, s: u16, a: u32) -> u16 {
    const M: u32 = 0x07E0_F81F;
    let d = (u32::from(d) | u32::from(d) << 16) & M;
    let s = (u32::from(s) | u32::from(s) << 16) & M;
    let r = (d.wrapping_add(s.wrapping_sub(d).wrapping_mul(a) >> 5)) & M;
    (r | r >> 16) as u16
}

/// A text image: RGB565 and the straight alpha (0..=255) of each pixel.
struct Text {
    left: i32,
    top: i32,
    width: usize,
    colour: Vec<u16>,
    alpha: Vec<u8>,
}

impl Text {
    fn new(left: i32, top: i32, (w, _h, rgba): (u32, u32, Vec<u8>)) -> Self {
        let (colour, alpha) = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| (rgb565(p[0], p[1], p[2]), p[3]))
            .unzip();
        Text {
            left,
            top,
            width: w as usize,
            colour,
            alpha,
        }
    }

    /// Blended over the frame with its alpha scaled by `m`/256.
    fn draw(&self, dst: &mut [u16], (fw, fh): (i32, i32), m: u32) {
        if self.width == 0 || m == 0 {
            return;
        }
        let x0 = self.left.max(0);
        let x1 = (self.left + self.width as i32).min(fw);
        if x0 >= x1 {
            return;
        }
        let rows = self.colour.chunks_exact(self.width);
        for (row, (c, a)) in rows.zip(self.alpha.chunks_exact(self.width)).enumerate() {
            let y = self.top + row as i32;
            if !(0..fh).contains(&y) {
                continue;
            }
            let s = (x0 - self.left) as usize;
            let n = (x1 - x0) as usize;
            let d = &mut dst[(y * fw + x0) as usize..][..n];
            for ((p, &c), &a) in d.iter_mut().zip(&c[s..s + n]).zip(&a[s..s + n]) {
                if a == 0 {
                    continue;
                }
                let a5 = (u32::from(a) * m + 1024) >> 11;
                *p = if a5 >= 32 { c } else { blend(*p, c, a5) };
            }
        }
    }
}

/// A band filled with one colour at a 5-bit alpha.
pub(crate) fn fill(dst: &mut [u16], (fw, fh): (i32, i32), r: Rect, colour: u16, a: u32) {
    if a == 0 {
        return;
    }
    let (x0, x1) = (r.left.max(0), r.right.min(fw));
    let (y0, y1) = (r.top.max(0), r.bottom.min(fh));
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    for y in y0..y1 {
        let row = &mut dst[(y * fw + x0) as usize..(y * fw + x1) as usize];
        if a >= 32 {
            row.fill(colour);
        } else if colour == 0 {
            // Darkening: each channel times (32 - a)/32.
            let k = 32 - a;
            for p in row {
                const M: u32 = 0x07E0_F81F;
                let d = (u32::from(*p) | u32::from(*p) << 16) & M;
                let r = ((d * k) >> 5) & M;
                *p = (r | r >> 16) as u16;
            }
        } else {
            for p in row {
                *p = blend(*p, colour, a);
            }
        }
    }
}

/// 0..=256, the multiplier `Text::draw` takes, from a 16-bit transparency.
fn mult(transparency: u32) -> u32 {
    ((0xffff - transparency.min(0xffff)) >> 8) * 256 / 255
}

fn colour565(c: [u16; 3]) -> u16 {
    rgb565((c[0] >> 8) as u8, (c[1] >> 8) as u8, (c[2] >> 8) as u8)
}

struct ScoreItem {
    band: Rect,
    fill: Option<(u16, u32)>,
    text: Text,
    text_m: u32,
}

/// A chat line's name tag: its fade changes every frame, so it is applied when drawing.
struct ChatTag {
    rect: Rect,
    colour: u16,
    name: Text,
    stamp: i32,
}

struct LineItem {
    band: Rect,
    band_a: u32,
    text: Text,
    tag: Option<ChatTag>,
}

type LinesKey = (u64, bool, Rect, bool, Option<Vec<u8>>);

#[derive(Default)]
pub struct Overlays {
    scores_key: Option<(Vec<scores::ScoreLine>, i32, Rect)>,
    scores: Vec<ScoreItem>,
    lines_key: Option<LinesKey>,
    lines: Vec<LineItem>,
}

impl Overlays {
    /// Rebuilds what changed since the last frame.
    pub fn update(&mut self, hud: &Hud) {
        let frame = hud.view_frame();
        let Some(tags) = hud.prompt_tags() else {
            self.scores.clear();
            self.lines.clear();
            return;
        };
        if !self.scores_key.as_ref().is_some_and(|(l, w, f)| {
            *w == hud.score_width && *f == frame && l.as_slice() == hud.score_lines.as_slice()
        }) {
            self.scores_key = Some((hud.score_lines.clone(), hud.score_width, frame));
            self.scores = hud
                .score_lines
                .iter()
                .map(|line| {
                    let band = scores::line_rect(frame, line, hud.score_width);
                    let (fill_t, text_t) = if line.active {
                        (scores::FILL_TRANSPARENCY, 0)
                    } else {
                        (
                            scores::FADED_FILL_TRANSPARENCY,
                            scores::FADED_TEXT_TRANSPARENCY,
                        )
                    };
                    ScoreItem {
                        band,
                        fill: line.fill.map(|c| (colour565(c), alpha5(fill_t))),
                        text: Text::new(
                            band.left,
                            band.top,
                            scores::line_rgba(tags, line, hud.score_width),
                        ),
                        text_m: mult(u32::from(text_t)),
                    }
                })
                .collect();
        }

        let shown = hud.console.shown();
        let key = (
            hud.console_lines.revision(),
            hud.back_log,
            frame,
            shown,
            hud.stop_line.clone(),
        );
        if self.lines_key.as_ref() == Some(&key) {
            return;
        }
        self.lines_key = Some(key);
        self.lines.clear();
        let rows = hud.console_rows();
        let k = rows.len();
        for row in rows {
            let band = row.band;
            if band.right <= band.left || band.bottom <= band.top {
                continue;
            }
            let Some((name, colour, _)) = row.chat else {
                self.lines.push(LineItem {
                    band,
                    band_a: alpha5(console::LINE_BAND_TRANSPARENCY),
                    text: Text::new(
                        band.left,
                        band.top,
                        console::line_rgba(tags, &row.row.text, band),
                    ),
                    tag: None,
                });
                continue;
            };
            let (tag, rest) = console::chat_rects(band);
            let text = console::text_rgba(tags, &row.row.text, rest, console::LINE_TEXT_FLAGS);
            let name = console::text_rgba(tags, &name, tag, console::CHAT_NAME_FLAGS);
            self.lines.push(LineItem {
                band,
                band_a: alpha5(if row.row.team {
                    console::TEAM_LINE_BAND_TRANSPARENCY
                } else {
                    console::LINE_BAND_TRANSPARENCY
                }),
                text: Text::new(rest.left, rest.top, text),
                tag: Some(ChatTag {
                    rect: tag,
                    colour: colour565(colour),
                    name: Text::new(tag.left, tag.top, name),
                    stamp: row.row.stamp,
                }),
            });
        }
        if let Some(text) = &hud.stop_line {
            let band = console::line_band(frame, k, shown);
            if band.right > band.left && band.bottom > band.top {
                self.lines.push(LineItem {
                    band,
                    band_a: alpha5(console::LINE_BAND_TRANSPARENCY),
                    text: Text::new(band.left, band.top, console::line_rgba(tags, text, band)),
                    tag: None,
                });
            }
        }
    }

    /// Blends the score table and the console lines over the frame, in the client's order.
    pub fn draw(&self, hud: &Hud, frame: &mut Frame16) {
        let size = (frame.width as i32, frame.screen_height() as i32);
        let dst = frame.screen_pixels_mut();
        for s in &self.scores {
            if let Some((c, a)) = s.fill {
                fill(dst, size, s.band, c, a);
            }
            s.text.draw(dst, size, s.text_m);
        }
        for l in &self.lines {
            fill(dst, size, l.band, 0, l.band_a);
            if let Some(t) = &l.tag {
                let fade = if hud.back_log {
                    0
                } else {
                    console::chat_fade_stamp(t.stamp, hud.console_lines.life, hud.console_now)
                };
                let tag_t = console::chat_tag_transparency(fade);
                fill(dst, size, t.rect, t.colour, alpha5(tag_t));
                t.name.draw(dst, size, mult(fade));
            }
            l.text.draw(dst, size, 256);
        }
    }
}
