use std::borrow::Cow;
use std::sync::Arc;

use mandrake_session::UiKey;
use mandrake_tag::font::{self, Bitmap32, FontFamily, RgbColor, TextClip, TextLocale, text_flags};
use mandrake_tag::{DialogItem, Rect};

use super::list::{fill_rect, frame_rect, inset};
use super::{Click, ControlProc, DrawContext, ItemState, Key, item_flags};
use crate::resources::Resources;

const MAX_LENGTH: usize = 0xff;
const TEXT_FLAGS: u32 = text_flags::MULTILINE | text_flags::SHADOW | text_flags::MIDDLE;
pub mod edit_flags {
    pub const NO_WIDTH_LIMIT: u32 = 0x100;
    pub const NO_WIDTH_LIMIT_TOO: u32 = 0x80;
    pub const PASSWORD: u32 = 0x08;
    pub const FOCUS_RING: u32 = 0x20;
    pub const NO_BOX: u32 = 0x10;
}

const BLINK_TICKS: u64 = 15;
const WHITE: RgbColor = [0xffff; 3];
const BLACK: RgbColor = [0; 3];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LastClick {
    None,
    TookFocus,
    Selecting,
}

pub struct Edit {
    rect: Rect,
    text: Vec<u8>,
    start: usize,
    end: usize,
    scroll: i32,
    anchor: usize,
    last_click: LastClick,
    focused: bool,
    caret_on: bool,
    typed_tick: u64,
    color: RgbColor,
    ring: RgbColor,
    family: Option<Arc<FontFamily>>,
    wants_focus: bool,
    flags: u32,
    multiline: bool,
    max_length: usize,
    placeholder: Option<Vec<u8>>,
}

impl Edit {
    pub fn new(item: &DialogItem, res: &mut Resources) -> Self {
        Self {
            rect: item.rect,
            text: item.name.clone(),
            start: 0,
            end: 0,
            scroll: 0,
            anchor: 0,
            last_click: LastClick::None,
            focused: false,
            caret_on: false,
            typed_tick: 0,
            color: res.dialog_color(1),
            ring: res.edit_ring(),
            family: res.font(0).cloned(),
            wants_focus: false,
            flags: edit_flags::FOCUS_RING,
            multiline: false,
            max_length: MAX_LENGTH,
            placeholder: None,
        }
    }

    pub fn new_password(item: &DialogItem, res: &mut Resources) -> Self {
        let mut edit = Self::new(item, res);
        edit.flags |= edit_flags::PASSWORD;
        edit
    }

    pub fn set_placeholder(&mut self, item: &mut ItemState, text: &[u8]) {
        self.placeholder = Some(text.to_vec());
        item.dirty = true;
    }

    pub fn set_flag(&mut self, item: &mut ItemState, flag: u32, on: bool) {
        if on {
            self.flags |= flag;
        } else {
            self.flags &= !flag;
        }
        item.dirty = true;
    }

    pub fn set_multiline(&mut self, item: &mut ItemState, multiline: bool) {
        if self.multiline != multiline {
            self.multiline = multiline;
            item.dirty = true;
        }
    }

    pub fn set_max_length(&mut self, max: usize) {
        self.max_length = max.min(MAX_LENGTH);
        if self.text.len() > self.max_length {
            self.text.truncate(self.max_length);
            self.start = self.start.min(self.text.len());
            self.end = self.end.min(self.text.len());
        }
    }

    fn follow(&mut self, at: usize) {
        let at = at.min(self.text.len());
        let x = self.measure(&self.text[..at]) + 1;
        if x < self.scroll {
            self.scroll = x;
        } else if self.scroll < x + 3 - self.rect.width() {
            self.scroll = x + 3 - self.rect.width();
        }
    }

    const fn displayed_byte(&self, byte: u8) -> u8 {
        if self.flags & edit_flags::PASSWORD != 0 {
            0xa5
        } else {
            byte
        }
    }

    fn measure(&self, text: &[u8]) -> i32 {
        self.family.as_ref().map_or(0, |family| {
            text.iter()
                .filter_map(|&c| family.glyph(font::STYLE_PLAIN, u16::from(self.displayed_byte(c))))
                .map(|g| i32::from(g.advance))
                .sum::<i32>()
        })
    }

    pub fn text(&self) -> &[u8] {
        &self.text
    }

    pub fn set_text(&mut self, item: &mut ItemState, text: &[u8]) {
        self.text = text[..text.len().min(self.max_length)].to_vec();
        self.start = 0;
        self.end = 0;
        self.scroll = 0;
        item.dirty = true;
    }

    pub fn set_font(&mut self, item: &mut ItemState, family: Option<Arc<FontFamily>>) {
        if family.is_some() {
            self.family = family;
            item.dirty = true;
        }
    }

    pub fn set_color(&mut self, item: &mut ItemState, color: RgbColor) {
        if self.color != color {
            self.color = color;
            item.dirty = true;
        }
    }

    pub const fn prepare(item: &mut ItemState) {
        item.flags |= item_flags::WANTS_IDLE;
    }

    fn width(&self, style: i16, text: &[u8], res: &Resources) -> i32 {
        self.family
            .as_ref()
            .map_or(0, |f| font::string_width(f, style, text, res.locale()))
    }

    pub fn select_range(&mut self, item: &mut ItemState, from: usize, to: usize) {
        self.select(from, to);
        item.dirty = true;
    }

    fn select(&mut self, from: usize, to: usize) {
        let to = to.min(self.text.len());
        self.end = to;
        self.start = from.min(to);
    }

    fn delete_selection(&mut self) {
        self.text.drain(self.start..self.end);
        self.end = self.start;
    }

    fn click_point(&self, x: i32) -> usize {
        let Some(family) = &self.family else { return 0 };
        let x = x + 1 - self.rect.left;
        let mut width = 0;
        for (i, &byte) in self.text.iter().enumerate() {
            let advance = family
                .glyph(font::STYLE_PLAIN, u16::from(self.displayed_byte(byte)))
                .map_or(0, |g| i32::from(g.advance));
            if x < width + advance / 2 {
                return i;
            }
            width += advance;
        }
        self.text.len()
    }

    const fn restart_blink(&mut self, tick: u64) {
        self.typed_tick = tick;
        self.caret_on = true;
    }
}

impl ControlProc for Edit {
    fn click(&mut self, item: &mut ItemState, click: &Click) -> bool {
        if !click.held {
            self.last_click = LastClick::None;
            return false;
        }
        match self.last_click {
            LastClick::None => {
                if !self.focused {
                    self.wants_focus = true;
                    self.last_click = LastClick::TookFocus;
                    return false;
                }
                let at = self.click_point(click.point.0);
                if click.shift {
                    let (from, to) = (self.start.min(at), self.end.max(at));
                    self.select(from, to);
                } else {
                    self.anchor = at;
                    self.select(at, at);
                    self.last_click = LastClick::Selecting;
                    self.restart_blink(click.now_tick);
                }
            }
            LastClick::Selecting => {
                let at = self.click_point(click.point.0);
                let (from, to) = (self.anchor.min(at), self.anchor.max(at));
                self.select(from, to);
            }
            LastClick::TookFocus => return false,
        }
        item.dirty = true;
        false
    }

    fn key(&mut self, item: &mut ItemState, key: &Key) -> bool {
        match key.key {
            UiKey::Backspace => {
                if self.start != self.end {
                    self.delete_selection();
                } else if self.start > 0 {
                    self.start -= 1;
                    self.end = self.start;
                    self.text.remove(self.start);
                } else {
                    return false;
                }
                self.follow(self.start);
            }
            UiKey::Delete => {
                if self.start != self.end {
                    self.delete_selection();
                } else if self.start < self.text.len() {
                    self.text.remove(self.start);
                } else {
                    return false;
                }
                self.follow(self.start);
            }
            UiKey::Up | UiKey::Home => {
                self.start = 0;
                if !key.shift {
                    self.end = 0;
                }
                self.follow(self.start);
            }
            UiKey::Down | UiKey::End => {
                self.end = self.text.len();
                if !key.shift {
                    self.start = self.end;
                }
                self.follow(self.end);
            }
            UiKey::Left => {
                self.start = self.start.saturating_sub(1);
                if !key.shift {
                    self.end = self.start;
                }
                self.follow(self.start);
            }
            UiKey::Right => {
                self.end = (self.end + 1).min(self.text.len());
                if !key.shift {
                    self.start = self.end;
                }
                self.follow(self.end);
            }
            _ => return false,
        }
        self.restart_blink(key.now_tick);
        item.dirty = true;
        true
    }

    fn text(&mut self, item: &mut ItemState, ch: char) -> bool {
        if !ch.is_ascii() || self.start > self.end {
            return false;
        }
        let selected = self.end - self.start;
        if self.text.len() + 1 - selected > self.max_length {
            return false;
        }
        let byte = ch as u8;
        let unlimited = self.multiline
            || self.flags & (edit_flags::NO_WIDTH_LIMIT | edit_flags::NO_WIDTH_LIMIT_TOO) != 0;
        if self.family.is_some() && !unlimited {
            let grown = self.measure(&self.text) + self.measure(&[byte]);
            let cut = self.measure(&self.text[self.start..self.end]);
            if grown - cut >= self.rect.width() - 2 {
                return false;
            }
        }
        self.delete_selection();
        self.text.insert(self.start, byte);
        self.start += 1;
        self.end = self.start;
        self.follow(self.start);
        item.dirty = true;
        true
    }

    fn can_focus(&self, item: &ItemState) -> bool {
        item.live()
    }

    fn focus(&mut self, item: &mut ItemState, focused: bool) -> bool {
        if focused {
            if !item.live() {
                return false;
            }
            self.focused = true;
            self.select(0, usize::MAX);
        } else {
            self.focused = false;
            self.caret_on = false;
            self.select(usize::MAX, usize::MAX);
            self.start = self.end;
        }
        item.dirty = true;
        true
    }

    fn take_focus_request(&mut self) -> bool {
        std::mem::take(&mut self.wants_focus)
    }

    fn idle(&mut self, _item: &mut ItemState, now_tick: u64) -> bool {
        if !self.focused || self.start != self.end {
            return false;
        }
        let on = (now_tick.saturating_sub(self.typed_tick)) % (BLINK_TICKS * 2) < BLINK_TICKS;
        let changed = on != self.caret_on;
        self.caret_on = on;
        changed
    }

    fn draw(&self, _item: &ItemState, ctx: &DrawContext<'_>, bitmap: &mut Bitmap32) {
        if ctx.focused && self.flags & edit_flags::FOCUS_RING != 0 {
            let ring = inset(self.rect, -4, -4);
            frame_rect(bitmap, self.ring, ring, 0x8000);
            frame_rect(bitmap, self.ring, inset(ring, 1, 1), 0);
        }
        if self.flags & edit_flags::NO_BOX == 0 {
            frame_rect(bitmap, BLACK, self.rect, 0x8000);
            fill_rect(bitmap, BLACK, inset(self.rect, 1, 1), 0x5555);
        }
        let inner = inset(self.rect, 1, 1);
        let Some(family) = &self.family else { return };
        let locale = ctx.res.locale();
        let (shown, transparency): (Cow<'_, [u8]>, u32) = match &self.placeholder {
            Some(p) if self.text.is_empty() => (Cow::Borrowed(p.as_slice()), 0x8000),
            _ if self.flags & edit_flags::PASSWORD != 0 => {
                (Cow::Owned(vec![0xa5; self.text.len()]), 0)
            }
            _ => (Cow::Borrowed(self.text.as_slice()), 0),
        };
        let text: &[u8] = &shown;
        if self.multiline {
            let padded = inset(inner, 2, 2);
            let wrap_flags = text_flags::WRAP | text_flags::SHADOW;
            font::draw_string(
                bitmap,
                padded,
                TextClip::SameAsRect,
                family,
                font::STYLE_PLAIN,
                text,
                self.color,
                wrap_flags,
                transparency,
                locale,
            );
            if ctx.focused && self.start == self.end && self.caret_on {
                let caret_pos = self.start.min(text.len());
                let pitch = family.font(font::STYLE_PLAIN).line_pitch().max(1);
                let line_h = family.font(font::STYLE_PLAIN).line_height().max(pitch);
                let width = padded.width().max(1);
                let mut at = 0;
                let mut line_idx = 0;
                let mut line_style = font::STYLE_PLAIN;
                let caret_x;
                loop {
                    let rest = &text[at.min(text.len())..];
                    let wrapped =
                        font::wrap_string(family, line_style, rest, width, font::TEXT_WRAP, locale);
                    let count = wrapped.count.min(rest.len());
                    if caret_pos <= at + count || wrapped.end == font::LineEnd::End || count == 0 {
                        let slice_end = caret_pos.min(at + count).max(at);
                        caret_x = padded.left
                            + font::string_width(family, line_style, &text[at..slice_end], locale);
                        break;
                    }
                    at += count;
                    if wrapped.end == font::LineEnd::Line && text.get(at) == Some(&b'\r') {
                        at += 1;
                    }
                    line_style = wrapped.style;
                    line_idx += 1;
                }
                let top = padded.top + line_idx * pitch;
                let caret = Rect::new(
                    top.max(padded.top),
                    caret_x.min(padded.right - 1),
                    (top + line_h).min(padded.bottom),
                    (caret_x + 1).min(padded.right),
                );
                if caret.width() > 0 && caret.height() > 0 {
                    fill_rect(bitmap, self.color, caret, 0);
                }
            }
            return;
        }
        let draw = |bitmap: &mut Bitmap32, pen, style, text: &[u8], color, flags| {
            font::draw_string_at(
                bitmap,
                pen,
                inner,
                TextClip::None,
                family,
                style,
                text,
                color,
                flags,
                transparency,
                locale,
            )
        };
        let (start, end) = (self.start.min(text.len()), self.end.min(text.len()));
        let mut pen = (-self.scroll, 0);
        let style_at_start = style_after(font::STYLE_PLAIN, &text[..start], locale);
        pen = draw(
            bitmap,
            pen,
            font::STYLE_PLAIN,
            &text[..start],
            self.color,
            TEXT_FLAGS,
        );
        if ctx.focused && start == end && self.caret_on {
            let x = inner.left + pen.0 + 1;
            let height = family.font(font::STYLE_PLAIN).line_height();
            let top = inner.top + (inner.height() - height) / 2;
            let caret = Rect::new(top, x, top + height, x + 1);
            let caret = Rect::new(
                caret.top.max(inner.top),
                caret.left,
                caret.bottom.min(inner.bottom),
                caret.right.min(inner.right),
            );
            fill_rect(bitmap, self.color, caret, 0);
        }
        let style_at_end = if start != end {
            let x = inner.left + pen.0 + 1;
            let right = if end < text.len() {
                (x + self.width(style_at_start, &text[start..end], ctx.res)).min(inner.right)
            } else {
                inner.right
            };
            let height = family.font(font::STYLE_PLAIN).line_height();
            let top = inner.top + (inner.height() - height) / 2;
            let bar = Rect::new(
                top.max(inner.top),
                x.max(inner.left),
                (top + height).min(inner.bottom),
                right,
            );
            fill_rect(bitmap, WHITE, bar, 0x4000);
            let flags = TEXT_FLAGS & !(text_flags::WRAP | text_flags::SHADOW);
            pen = draw(bitmap, pen, style_at_start, &text[start..end], BLACK, flags);
            style_after(style_at_start, &text[start..end], locale)
        } else {
            style_at_start
        };
        if end < text.len() {
            draw(
                bitmap,
                pen,
                style_at_end,
                &text[end..],
                self.color,
                TEXT_FLAGS,
            );
        }
    }
}

fn style_after(style: i16, text: &[u8], locale: &TextLocale) -> i16 {
    let mut cursor = font::TextCursor::new(text, style);
    while cursor.advance(locale) != font::CharClass::End {}
    cursor.style
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_common::FourCC;

    #[test]
    fn password_mode_maps_all_bytes_to_bullet_for_metrics() {
        let mut res = Resources::from_source(|_, _| None);
        let def = DialogItem {
            kind: FourCC(*b"pass"),
            field_04: 0,
            id: 1,
            fields_08: [0; 4],
            rect: Rect::new(0, 0, 20, 100),
            name: b"abc".to_vec(),
        };
        let edit = Edit::new_password(&def, &mut res);
        assert_eq!(edit.displayed_byte(b'i'), 0xa5);
        assert_eq!(edit.displayed_byte(b'W'), 0xa5);
        let plain = Edit::new(&def, &mut res);
        assert_eq!(plain.displayed_byte(b'i'), b'i');
    }

    #[test]
    fn backspace_and_delete_follow_caret_when_scrolled() {
        let mut res = Resources::from_source(|_, _| None);
        let def = DialogItem {
            kind: FourCC(*b"edit"),
            field_04: 0,
            id: 1,
            fields_08: [0; 4],
            rect: Rect::new(0, 0, 20, 40),
            name: b"abcdef".to_vec(),
        };
        let mut item = ItemState {
            id: 1,
            kind: FourCC(*b"edit"),
            rect: def.rect,
            flags: 0,
            pressed: false,
            dirty: false,
        };
        let mut edit = Edit::new(&def, &mut res);
        edit.select(3, 3);
        edit.scroll = 50;
        assert!(edit.key(
            &mut item,
            &Key {
                key: UiKey::Backspace,
                repeat: false,
                shift: false,
                alt: false,
                now_tick: 1,
            }
        ));
        assert!(edit.scroll <= 1);
        edit.scroll = 50;
        assert!(edit.key(
            &mut item,
            &Key {
                key: UiKey::Delete,
                repeat: false,
                shift: false,
                alt: false,
                now_tick: 2,
            }
        ));
        assert!(edit.scroll <= 1);
    }

    fn make_font_tag(glyphs: &[(u8, i16, i16, i16, i16, i16, u8)]) -> Vec<u8> {
        let mut data = Vec::new();
        for &(c, adv, w, h, ox, oy, fill) in glyphs {
            for v in [i16::from(c), adv, w, h, ox, oy, 0, 0] {
                data.extend_from_slice(&v.to_be_bytes());
            }
            let n = (w * h) as usize;
            data.extend(std::iter::repeat_n(fill, n));
            if n & 1 == 1 {
                data.push(0);
            }
        }
        let mut header = vec![0u8; 64];
        header[4..6].copy_from_slice(&8i16.to_be_bytes());
        header[6..8].copy_from_slice(&2i16.to_be_bytes());
        header[8..10].copy_from_slice(&0i16.to_be_bytes());
        header[0x0c..0x10].copy_from_slice(&(glyphs.len() as i32).to_be_bytes());
        header[0x10..0x14].copy_from_slice(&64u32.to_be_bytes());
        header[0x14..0x18].copy_from_slice(&(data.len() as u32).to_be_bytes());
        header.extend_from_slice(&data);
        header
    }

    #[test]
    fn italic_style_carries_across_caret_and_selection_splits() {
        let plain_bytes = make_font_tag(&[
            (b'A', 6, 4, 6, 0, 6, 0x00),
            (b'B', 6, 4, 6, 0, 6, 0x00),
            (b'C', 6, 4, 6, 0, 6, 0x00),
        ]);
        let italic_bytes = make_font_tag(&[
            (b'A', 9, 7, 6, 0, 6, 0x00),
            (b'B', 9, 7, 6, 0, 6, 0x00),
            (b'C', 9, 7, 6, 0, 6, 0x00),
        ]);
        let base = mandrake_tag::font::FontTag::from_bytes(&plain_bytes).expect("plain font");
        let italic = mandrake_tag::font::FontTag::from_bytes(&italic_bytes).expect("italic font");
        let family = Arc::new(FontFamily {
            id: FourCC(*b"test"),
            base,
            styles: [Some(italic), None, None, None],
        });

        let mut res = Resources::from_source(|_, _| None);
        let def = DialogItem {
            kind: FourCC(*b"edit"),
            field_04: 0,
            id: 1,
            fields_08: [0; 4],
            rect: Rect::new(0, 0, 20, 80),
            name: b"|iABC".to_vec(),
        };
        let mut item = ItemState {
            id: 1,
            kind: FourCC(*b"edit"),
            rect: def.rect,
            flags: 0,
            pressed: false,
            dirty: false,
        };
        let mut edit = Edit::new(&def, &mut res);
        edit.set_font(&mut item, Some(family));
        edit.set_color(&mut item, WHITE);

        let mut plain_edit = Edit::new(
            &DialogItem {
                name: b"ABC".to_vec(),
                ..def.clone()
            },
            &mut res,
        );
        plain_edit.set_font(&mut item, edit.family.clone());
        plain_edit.set_color(&mut item, WHITE);
        plain_edit.select(3, 3);

        let ctx = DrawContext {
            res: &res,
            now_tick: 0,
            focused: false,
        };

        edit.select(5, 5);
        let mut whole = Bitmap32::new(80, 20, 0xff00_0000);
        edit.draw(&item, &ctx, &mut whole);

        let mut plain_bmp = Bitmap32::new(80, 20, 0xff00_0000);
        plain_edit.draw(&item, &ctx, &mut plain_bmp);
        assert_ne!(whole.pixels, plain_bmp.pixels);

        edit.select(2, 2);
        let mut after_tag = Bitmap32::new(80, 20, 0xff00_0000);
        edit.draw(&item, &ctx, &mut after_tag);
        assert_eq!(after_tag.pixels, whole.pixels);

        edit.select(3, 3);
        let mut mid_word = Bitmap32::new(80, 20, 0xff00_0000);
        edit.draw(&item, &ctx, &mut mid_word);
        assert_eq!(mid_word.pixels, whole.pixels);

        edit.select(3, 4);
        let mut selected = Bitmap32::new(80, 20, 0xff00_0000);
        edit.draw(&item, &ctx, &mut selected);
        for y in 0..20 {
            for x in 20..80 {
                let idx = (y * 80 + x) as usize;
                assert_eq!(
                    selected.pixels[idx], whole.pixels[idx],
                    "suffix pixel ({x},{y}) after selection must stay italic"
                );
            }
        }

        let locale = res.locale();
        assert_eq!(
            style_after(font::STYLE_PLAIN, b"|iA", locale),
            font::STYLE_ITALIC
        );
        assert_eq!(
            style_after(font::STYLE_PLAIN, b"|iA|pB", locale),
            font::STYLE_PLAIN
        );
        assert_eq!(
            style_after(font::STYLE_PLAIN, b"|bA", locale),
            font::STYLE_BOLD
        );
        assert_eq!(
            style_after(font::STYLE_ITALIC, b"BC", locale),
            font::STYLE_ITALIC
        );
    }
}
