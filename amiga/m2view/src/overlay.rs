//! The see-through interface over the world on the V4: the score table and the console lines.
//! mandrake-hud lays them out and draws their text into 32-bit images, as for the PC client; the
//! V4 has no GPU to blend them, so each image is turned into RGB565 with a 5-bit alpha when it
//! changes, and blended over every frame by the CPU (`blend`).

use m2soft::fast::{Frame16, rgb565};
use mandrake_conf::controls::Controls;
use mandrake_hud::command_bar::{self, PromptTags};
use mandrake_hud::console_menu::{self, MenuRow};
use mandrake_hud::hud::{ConsoleRow, Hud};
use mandrake_hud::{console, key_bindings, scores};
use mandrake_tag::{Rect, font};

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

const SPREAD: u32 = 0x07E0_F81F;
/// Half of 1/32 in each spread channel: added before a shift by 5 to round to nearest.
const HALF: u32 = 16 << 21 | 16 << 11 | 16;

fn spread(c: u16) -> u32 {
    (u32::from(c) | u32::from(c) << 16) & SPREAD
}

/// A band and the text over it as one layer. Each pixel's result is `dst * k / 32 + c`, the
/// channels spread as in `blend` and `c` premultiplied, so drawing it is one multiply and one add
/// a pixel instead of a pass for the band and one for the text. (Within a step of each channel of
/// blending the two in turn.)
struct Layer {
    rect: Rect,
    width: usize,
    k: Vec<u8>,
    c: Vec<u32>,
}

impl Layer {
    /// `band` filled with `fill`, then the text image `rgba` (at `left`, `top`) over it with its
    /// alpha scaled by `m`/256.
    fn new(
        band: Rect,
        fill: Option<(u16, u32)>,
        (left, top, (tw, _th, rgba)): (i32, i32, &(u32, u32, Vec<u8>)),
        m: u32,
    ) -> Self {
        let width = (band.right - band.left).max(0) as usize;
        let height = (band.bottom - band.top).max(0) as usize;
        // Over what is there: result * (32 - a) / 32 + s * a / 32.
        let over = |(k, c): (u32, u32), s: u16, a: u32| {
            let a = a.min(32);
            (
                (k * (32 - a) + 16) >> 5,
                ((c * (32 - a) + spread(s) * a + HALF) >> 5) & SPREAD,
            )
        };
        // `draw` adds floor(dst * k / 32) to c: cap each channel of c at max * (32 - k) / 32 so
        // the sum stays inside its channel (the rounding above can overshoot by one).
        let cap = |(k, c): (u32, u32)| {
            let cap = |v: u32, max: u32| v.min((max * (32 - k)) >> 5);
            let (r, g, b) = ((c >> 11) & 31, (c >> 21) & 63, c & 31);
            (k as u8, cap(g, 63) << 21 | cap(r, 31) << 11 | cap(b, 31))
        };
        // Every pixel starts as the band's fill; only the text's pixels differ.
        let base = match fill {
            Some((colour, a)) if a > 0 => over((32, 0), colour, a),
            _ => (32, 0),
        };
        let (k0, c0) = cap(base);
        let mut k = vec![k0; width * height];
        let mut c = vec![c0; width * height];
        let tw = *tw as usize;
        if tw > 0 && m > 0 {
            for (row, line) in rgba.chunks_exact(tw * 4).enumerate() {
                let y = top + row as i32 - band.top;
                if !(0..height as i32).contains(&y) {
                    continue;
                }
                for (x, p) in line.as_chunks::<4>().0.iter().enumerate() {
                    let bx = left + x as i32 - band.left;
                    if p[3] == 0 || !(0..width as i32).contains(&bx) {
                        continue;
                    }
                    let a5 = (u32::from(p[3]) * m + 1024) >> 11;
                    let i = y as usize * width + bx as usize;
                    (k[i], c[i]) = cap(over(base, rgb565(p[0], p[1], p[2]), a5));
                }
            }
        }
        Layer {
            rect: band,
            width,
            k,
            c,
        }
    }

    fn draw(&self, dst: &mut [u16], (fw, fh): (i32, i32)) {
        let r = self.rect;
        let (x0, x1) = (r.left.max(0), r.right.min(fw));
        let (y0, y1) = (r.top.max(0), r.bottom.min(fh));
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let (s, n) = ((x0 - r.left) as usize, (x1 - x0) as usize);
        for y in y0..y1 {
            let at = (y - r.top) as usize * self.width + s;
            let d = &mut dst[(y * fw + x0) as usize..][..n];
            layer_row(d, &self.k[at..at + n], &self.c[at..at + n]);
        }
    }
}

/// One row of a layer over `d` (all three the same length).
#[cfg(not(target_arch = "m68k"))]
fn layer_row(d: &mut [u16], k: &[u8], c: &[u32]) {
    for ((p, &k), &c) in d.iter_mut().zip(k).zip(c) {
        if k == 32 {
            continue;
        }
        let v = (((spread(*p) * u32::from(k)) >> 5) & SPREAD) + c;
        *p = (v | v >> 16) as u16;
    }
}

#[cfg(target_arch = "m68k")]
fn layer_row(d: &mut [u16], k: &[u8], c: &[u32]) {
    let n = d.len().min(k.len()).min(c.len());
    if n > 0 {
        // SAFETY: the kernel reads n of `k` and `c` and rewrites n of `d`.
        unsafe { m2view_layer_row(d.as_mut_ptr(), k.as_ptr(), c.as_ptr(), n as u32) };
    }
}

#[cfg(target_arch = "m68k")]
unsafe extern "C" {
    fn m2view_layer_row(d: *mut u16, k: *const u8, c: *const u32, n: u32);
}

// The compiler kept this loop's values on the stack (about 350 ns a pixel on the V4).
#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".text",
    ".even",
    ".globl m2view_layer_row",
    "m2view_layer_row:",
    "    movem.l %d2-%d6/%a2,-(%sp)",
    "    move.l 28(%sp),%a0",
    "    move.l 32(%sp),%a1",
    "    move.l 36(%sp),%a2",
    "    move.l 40(%sp),%d6",
    "    move.l #0x07E0F81F,%d5",
    "    moveq #0,%d1",
    "    moveq #0,%d0",
    "1:",
    "    move.b (%a1)+,%d1",
    "    move.l (%a2)+,%d2",
    "    cmp.b #32,%d1",
    "    beq.s 2f",
    "    move.w (%a0),%d0",
    "    move.l %d0,%d3",
    "    swap %d3",
    "    move.w %d0,%d3",
    "    and.l %d5,%d3",
    "    mulu.l %d1,%d3",
    "    lsr.l #5,%d3",
    "    and.l %d5,%d3",
    "    add.l %d2,%d3",
    "    move.l %d3,%d4",
    "    swap %d4",
    "    or.w %d4,%d3",
    "    move.w %d3,(%a0)",
    "2:",
    "    addq.l #2,%a0",
    "    subq.l #1,%d6",
    "    bne.s 1b",
    "    movem.l (%sp)+,%d2-%d6/%a2",
    "    rts",
);

/// 0..=256, the multiplier `Text::draw` takes, from a 16-bit transparency.
fn mult(transparency: u32) -> u32 {
    ((0xffff - transparency.min(0xffff)) >> 8) * 256 / 255
}

fn colour565(c: [u16; 3]) -> u16 {
    rgb565((c[0] >> 8) as u8, (c[1] >> 8) as u8, (c[2] >> 8) as u8)
}

struct ScoreItem {
    layer: Layer,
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
    layer: Layer,
    tag: Option<ChatTag>,
}

fn shifted(r: Rect, dx: i32, dy: i32) -> Rect {
    Rect {
        left: r.left + dx,
        top: r.top + dy,
        right: r.right + dx,
        bottom: r.bottom + dy,
    }
}

impl LineItem {
    /// The same line drawn at `band` (of the same size).
    fn move_to(&mut self, band: Rect) {
        let (dx, dy) = (band.left - self.band.left, band.top - self.band.top);
        self.band = band;
        self.layer.rect = shifted(self.layer.rect, dx, dy);
        if let Some(t) = &mut self.tag {
            t.rect = shifted(t.rect, dx, dy);
            t.name.left += dx;
            t.name.top += dy;
        }
    }
}

type LinesKey = (u64, bool, Rect, bool, Option<Vec<u8>>);

/// Each item is kept with the line it was made from, and made again only when that line changes:
/// drawing a line's text takes milliseconds on the V4, and a score table of a dozen lines used to
/// be redrawn whole whenever one score changed.
#[derive(Default)]
pub struct Overlays {
    /// The lines, width and frame the score items were made for, and whether all were made.
    scores_key: Option<(Vec<scores::ScoreLine>, i32, Rect, bool)>,
    scores: Vec<(scores::ScoreLine, ScoreItem)>,
    lines_key: Option<LinesKey>,
    lines: Vec<(Option<ConsoleRow>, LineItem)>,
    builds: Builds,
    /// The console's prompts (formation mode, presets...): the revision and band they were made
    /// for, and their band and text, as the client's `update_prompts`.
    prompt_key: Option<(u64, Rect)>,
    prompt: Option<Layer>,
    /// The console's menu (teammates, alliances, inventory): the rows and frame its images were
    /// made for, each row's rectangle, fill and text, and the band's and text's transparency now.
    menu_key: Option<(Vec<MenuRow>, Rect)>,
    menu: Vec<(Rect, Option<u16>, Text)>,
    menu_shown: Option<(u16, u16)>,
    /// The game speed's and the preset groups' popup: the revision and frame it was made for,
    /// its band and text (the client's `update_speed_popup` images).
    popup_key: Option<(u64, Rect)>,
    popup: Option<(Rect, Text)>,
    /// The frame rate: the text and frame it was made for, and its image.
    fps_key: Option<(Vec<u8>, Rect)>,
    fps: Option<Text>,
    /// The key table (F8), kept once made: its frame and picture. Making it takes a while.
    keys: Option<(Rect, Option<Layer>)>,
}

/// Columns of a text image made per step: about 1-2 ms of a long line on the V4.
const STRIP: i32 = 32;

#[derive(Clone, PartialEq, Eq)]
struct TextKey {
    text: Vec<u8>,
    rect: Rect,
    flags: u32,
}

/// Console texts being made, kept from frame to frame until they are finished and used: a long
/// line takes over 20 ms on the V4, so it is made a strip at a time within the frame's budget and
/// shown once it is whole.
#[derive(Default)]
struct Builds {
    live: Vec<(TextKey, console::TextBuild, bool)>,
}

impl Builds {
    /// Makes more of the text for `key` while the budget lasts; true once it is finished.
    /// `left` crops a left-aligned line's image to the text's width.
    fn ready(&mut self, tags: &PromptTags, key: &TextKey, left: bool, budget: &mut Budget) -> bool {
        let at = match self.live.iter().position(|(k, _, _)| k == key) {
            Some(at) => at,
            None => {
                let rect = if left {
                    left_text_rect(tags, &key.text, key.rect)
                } else {
                    key.rect
                };
                let build = console::TextBuild::new(&key.text, rect, key.flags);
                self.live.push((key.clone(), build, false));
                self.live.len() - 1
            }
        };
        let (_, build, wanted) = &mut self.live[at];
        *wanted = true;
        loop {
            if build.done() {
                return true;
            }
            if !budget.allow() {
                return false;
            }
            if build.step(tags, STRIP) {
                return true;
            }
        }
    }

    /// The finished image for `key` (after `ready` said so).
    fn take(&mut self, key: &TextKey) -> (u32, u32, Vec<u8>) {
        let at = self.live.iter().position(|(k, _, _)| k == key).unwrap();
        self.live.swap_remove(at).1.finish()
    }

    /// Drops texts no line asked for since the last call (the line went or changed).
    fn sweep(&mut self) {
        self.live
            .retain_mut(|(_, _, wanted)| std::mem::take(wanted));
    }
}

/// How long one frame may spend making new text. A score line takes 4-5 ms on the V4 and the
/// table brings a dozen at once, and a long console line over 20 ms: past the budget the rest
/// waits for the next frames (score lines whole, console lines a strip at a time), so text fills
/// in over a few frames instead of stopping one for 50 ms.
const BUILD_BUDGET: std::time::Duration = std::time::Duration::from_millis(4);

struct Budget {
    start: std::time::Instant,
    built: bool,
    short: bool,
}

impl Budget {
    /// Whether one more item may be made this frame; the first always may.
    fn allow(&mut self) -> bool {
        if self.built && self.start.elapsed() > BUILD_BUDGET {
            self.short = true;
            return false;
        }
        self.built = true;
        true
    }
}

/// The part of `rect` a left-aligned line needs: the text's width and a line height of slack
/// for overhangs and the shadow. The text image used to cover the whole band, and making and
/// converting its empty part took 4-5 ms of a short line's 7 ms on the V4.
fn left_text_rect(tags: &PromptTags, text: &[u8], rect: Rect) -> Rect {
    let font = &tags.family.base;
    let need = font.margin()
        + font::string_width(&tags.family, font::STYLE_PLAIN, text, &tags.locale)
        + font.line_height();
    let mut r = rect;
    if need < rect.right - rect.left {
        r.right = rect.left + need;
    }
    r
}

fn line_key(text: &[u8], rect: Rect) -> TextKey {
    TextKey {
        text: text.to_vec(),
        rect,
        flags: console::LINE_TEXT_FLAGS,
    }
}

/// The item made from `key` before, if any, taken out of `old`.
fn reuse<K: PartialEq, T>(old: &mut Vec<(K, T)>, key: &K) -> Option<T> {
    let at = old.iter().position(|(k, _)| k == key)?;
    Some(old.swap_remove(at).1)
}

impl Overlays {
    /// Rebuilds what changed since the last frame.
    pub fn update(&mut self, hud: &Hud) {
        self.update_prompt(hud);
        self.update_popup(hud);
        self.update_fps(hud);
        self.update_keys(hud);
        let frame = hud.view_frame();
        let Some(tags) = hud.prompt_tags() else {
            self.scores.clear();
            self.lines.clear();
            self.scores_key = None;
            self.lines_key = None;
            self.builds = Builds::default();
            return;
        };
        let mut budget = Budget {
            start: std::time::Instant::now(),
            built: false,
            short: false,
        };
        if !self.scores_key.as_ref().is_some_and(|(l, w, f, all)| {
            *all && *w == hud.score_width
                && *f == frame
                && l.as_slice() == hud.score_lines.as_slice()
        }) {
            let same_layout = self
                .scores_key
                .as_ref()
                .is_some_and(|(_, w, f, _)| *w == hud.score_width && *f == frame);
            let mut old = std::mem::take(&mut self.scores);
            if !same_layout {
                old.clear();
            }
            self.scores = hud
                .score_lines
                .iter()
                .filter_map(|line| {
                    if let Some(item) = reuse(&mut old, line) {
                        return Some((line.clone(), item));
                    }
                    if !budget.allow() {
                        return None;
                    }
                    let band = scores::line_rect(frame, line, hud.score_width);
                    let (fill_t, text_t) = if line.active {
                        (scores::FILL_TRANSPARENCY, 0)
                    } else {
                        (
                            scores::FADED_FILL_TRANSPARENCY,
                            scores::FADED_TEXT_TRANSPARENCY,
                        )
                    };
                    let text = scores::line_rgba(tags, line, hud.score_width);
                    let item = ScoreItem {
                        layer: Layer::new(
                            band,
                            line.fill.map(|c| (colour565(c), alpha5(fill_t))),
                            (band.left, band.top, &text),
                            mult(u32::from(text_t)),
                        ),
                    };
                    Some((line.clone(), item))
                })
                .collect();
            self.scores_key = Some((
                hud.score_lines.clone(),
                hud.score_width,
                frame,
                !budget.short,
            ));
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
        let mut old = std::mem::take(&mut self.lines);
        let rows = hud.console_rows();
        let k = rows.len();
        for row in rows {
            let band = row.band;
            if band.right <= band.left || band.bottom <= band.top {
                continue;
            }
            // Keyed by the band's size, not its place: a new line moves the others.
            let mut key = row.clone();
            key.band = Rect {
                left: 0,
                top: 0,
                right: band.right - band.left,
                bottom: band.bottom - band.top,
            };
            let key = Some(key);
            if let Some(mut item) = reuse(&mut old, &key) {
                item.move_to(band);
                self.lines.push((key, item));
                continue;
            }
            let Some((name, colour, _)) = row.chat.clone() else {
                let tk = line_key(&row.row.text, band);
                if !self.builds.ready(tags, &tk, true, &mut budget) {
                    continue;
                }
                let text = self.builds.take(&tk);
                let item = LineItem {
                    band,
                    layer: Layer::new(
                        band,
                        Some((0, alpha5(console::LINE_BAND_TRANSPARENCY))),
                        (band.left, band.top, &text),
                        256,
                    ),
                    tag: None,
                };
                self.lines.push((key, item));
                continue;
            };
            let (tag, rest) = console::chat_rects(band);
            let tk = line_key(&row.row.text, rest);
            let nk = TextKey {
                text: name,
                rect: tag,
                flags: console::CHAT_NAME_FLAGS,
            };
            // Both parts are made before the line is shown.
            let text_ready = self.builds.ready(tags, &tk, true, &mut budget);
            if !(text_ready && self.builds.ready(tags, &nk, false, &mut budget)) {
                continue;
            }
            let text = self.builds.take(&tk);
            let name = self.builds.take(&nk);
            let band_a = alpha5(if row.row.team {
                console::TEAM_LINE_BAND_TRANSPARENCY
            } else {
                console::LINE_BAND_TRANSPARENCY
            });
            let item = LineItem {
                band,
                layer: Layer::new(band, Some((0, band_a)), (rest.left, rest.top, &text), 256),
                tag: Some(ChatTag {
                    rect: tag,
                    colour: colour565(colour),
                    name: Text::new(tag.left, tag.top, name),
                    stamp: row.row.stamp,
                }),
            };
            self.lines.push((key, item));
        }
        if let Some(text) = &hud.stop_line {
            let band = console::line_band(frame, k, shown);
            let tk = line_key(text, band);
            if band.right > band.left
                && band.bottom > band.top
                && self.builds.ready(tags, &tk, true, &mut budget)
            {
                let text = self.builds.take(&tk);
                let item = LineItem {
                    band,
                    layer: Layer::new(
                        band,
                        Some((0, alpha5(console::LINE_BAND_TRANSPARENCY))),
                        (band.left, band.top, &text),
                        256,
                    ),
                    tag: None,
                };
                self.lines.push((None, item));
            }
        }
        self.builds.sweep();
        // Lines left for later frames: no key, so the next frame comes back for them.
        if !budget.short {
            self.lines_key = Some(key);
        }
    }

    /// The console's menu to show this frame (`Play::menu_rows`), as the client's `MenuImages`:
    /// its row images are made again only when the rows change.
    pub fn set_menu(&mut self, hud: &Hud, menu: Option<(Vec<MenuRow>, u16, u16)>) {
        let Some(((rows, band, text), tags)) = menu.zip(hud.prompt_tags()) else {
            self.menu_shown = None;
            return;
        };
        self.menu_shown = Some((band, text));
        let key = (rows, hud.view_frame());
        if self.menu_key.as_ref() == Some(&key) {
            return;
        }
        self.menu = key
            .0
            .iter()
            .map(|row| {
                let r = console_menu::row_rect(key.1, row);
                (
                    r,
                    row.fill.map(colour565),
                    Text::new(r.left, r.top, console_menu::row_rgba(tags, row)),
                )
            })
            .collect();
        self.menu_key = Some(key);
    }

    fn update_fps(&mut self, hud: &Hud) {
        let key = hud.fps.text().map(|t| (t, hud.view_frame()));
        if self.fps_key == key {
            return;
        }
        self.fps = key.as_ref().and_then(|_| {
            let (band, black, white) = hud.fps_image()?;
            let rgba = command_bar::coverage_rgba(&black, &white);
            let size = (black.width as u32, black.height as u32);
            Some(Text::new(band.left, band.top, (size.0, size.1, rgba)))
        });
        self.fps_key = key;
    }

    /// Makes the key table while the level loads: at the first F8 it stopped the game.
    pub fn prepare_keys(&mut self, hud: &mut Hud, controls: &Controls) {
        key_bindings::set_myth2_rows(hud, Some(controls));
        self.update_keys(hud);
        hud.set_key_rows(None);
    }

    fn update_keys(&mut self, hud: &Hud) {
        let frame = hud.view_frame();
        let Some(rows) = hud.key_rows() else {
            return;
        };
        if self.keys.as_ref().is_some_and(|(f, _)| *f == frame) {
            return;
        }
        let picture = hud
            .key_bindings_style()
            .and_then(|style| key_bindings::image(rows, frame, &style));
        let layer = picture.map(|(band, bmp)| {
            let image = (
                bmp.width as u32,
                bmp.height as u32,
                key_bindings::rgba(&bmp),
            );
            Layer::new(band, None, (band.left, band.top, &image), 256)
        });
        self.keys = Some((frame, layer));
    }

    fn update_popup(&mut self, hud: &Hud) {
        let key = (hud.speed_popup_revision, hud.screen_frame());
        if self.popup_key == Some(key) {
            return;
        }
        self.popup_key = Some(key);
        self.popup = None;
        let (Some(popup), Some(tags)) = (&hud.speed_popup, hud.prompt_tags()) else {
            return;
        };
        let band = popup.band(tags, key.1);
        self.popup = Some((band, Text::new(band.left, band.top, popup.rgba(tags, band))));
    }

    fn update_prompt(&mut self, hud: &Hud) {
        let band = hud.prompt_band();
        let key = (hud.console.revision(), band);
        if self.prompt_key == Some(key) {
            return;
        }
        self.prompt_key = Some(key);
        self.prompt = None;
        let Some(tags) = hud.prompt_tags().filter(|_| hud.console.shown()) else {
            return;
        };
        if band.right <= band.left || band.bottom <= band.top {
            return;
        }
        let text = command_bar::prompt_rgba(tags, &hud.console, band);
        self.prompt = Some(Layer::new(
            band,
            Some((0, alpha5(command_bar::PROMPT_BAND_TRANSPARENCY))),
            (band.left, band.top, &text),
            256,
        ));
    }

    /// Blends the score table and the console lines over the frame, in the client's order.
    pub fn draw(&self, hud: &Hud, frame: &mut Frame16) {
        let size = (frame.width as i32, frame.screen_height() as i32);
        let dst = frame.screen_pixels_mut();
        for (_, s) in &self.scores {
            s.layer.draw(dst, size);
        }
        // Each line's band and text, then its chat tag over the band (the text is beside the tag,
        // so this is the client's order: band, tag, name, text).
        for (_, l) in &self.lines {
            l.layer.draw(dst, size);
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
        }
        if let (Some((band, text)), Some((band_t, text_t))) = (&self.popup, hud.speed_popup_fade) {
            fill(dst, size, *band, 0, alpha5(band_t));
            text.draw(dst, size, mult(u32::from(text_t)));
        }
        if let Some(p) = &self.prompt {
            p.draw(dst, size);
        }
        if let Some((band, text)) = self.menu_shown {
            for (r, colour, t) in &self.menu {
                if let Some(c) = colour {
                    fill(dst, size, *r, *c, alpha5(band));
                }
                t.draw(dst, size, mult(u32::from(text)));
            }
        }
        if let Some(f) = &self.fps {
            f.draw(dst, size, 256);
        }
        if hud.key_rows().is_some()
            && let Some((_, Some(k))) = &self.keys
        {
            k.draw(dst, size);
        }
    }
}
