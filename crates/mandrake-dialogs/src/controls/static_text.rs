use std::sync::Arc;

use mandrake_tag::Rect;
use mandrake_tag::font::{
    self, Bitmap32, CharClass, FontFamily, LineEnd, RgbColor, TextClip, TextCursor, TextLocale,
    text_flags,
};

use super::{Click, ControlProc, DrawContext, ItemState, default_click};
use crate::resources::Resources;

const DEFAULT_FLAGS: u32 = text_flags::WRAP | text_flags::SHADOW | text_flags::COLOR_CODES;

pub struct StaticText {
    text: Vec<u8>,
    flags: u32,
    color: RgbColor,
    family: Option<Arc<FontFamily>>,
    locale: Arc<TextLocale>,
    style: i16,
    clicked_link: Option<Vec<u8>>,
}

impl StaticText {
    pub fn new(name: &[u8], res: &mut Resources) -> Self {
        Self {
            text: name.to_vec(),
            flags: DEFAULT_FLAGS,
            color: res.dialog_color(0),
            family: res.font(0).cloned(),
            locale: Arc::new(res.locale().clone()),
            style: font::STYLE_PLAIN,
            clicked_link: None,
        }
    }

    pub fn text(&self) -> &[u8] {
        &self.text
    }

    pub fn set_text(&mut self, item: &mut ItemState, text: &[u8]) {
        if self.text != text {
            self.text = text.to_vec();
            self.clicked_link = None;
            item.dirty = true;
        }
    }

    pub fn set_appearance(
        &mut self,
        item: &mut ItemState,
        family: Option<Arc<FontFamily>>,
        style: i16,
        color: Option<RgbColor>,
        flags: Option<u32>,
    ) {
        if family.is_some() {
            self.family = family;
        }
        if let Some(color) = color {
            self.color = color;
        }
        if let Some(flags) = flags {
            self.flags = flags;
        }
        self.style = style;
        item.dirty = true;
    }

    pub fn links(&self) -> Vec<Vec<u8>> {
        extract_links(&self.text)
    }

    pub fn take_clicked_link(&mut self) -> Option<Vec<u8>> {
        self.clicked_link.take()
    }

    pub fn link_at(&self, rect: Rect, point: (i32, i32)) -> Option<Vec<u8>> {
        if !rect.contains(point.0, point.1) {
            return None;
        }
        let family = self.family.as_ref()?;
        let base_font = family.font(self.style);
        let pitch = base_font.line_pitch().max(1);
        let line_h = base_font.line_height().max(pitch);
        let wrap_flags = if self.flags & text_flags::WRAP != 0 {
            font::TEXT_WRAP
        } else {
            0
        };
        let mut lines: Vec<(usize, usize, i16)> = Vec::new();
        let mut at = 0;
        let mut style = self.style;
        loop {
            let rest = &self.text[at.min(self.text.len())..];
            let wrapped = font::wrap_string(
                family,
                style,
                rest,
                rect.width().max(1),
                wrap_flags,
                &self.locale,
            );
            let count = wrapped.count.min(rest.len());
            lines.push((at, at + count, style));
            if wrapped.end == LineEnd::End || count == 0 {
                break;
            }
            style = wrapped.style;
            at += count;
            if wrapped.end == LineEnd::Line && self.text.get(at) == Some(&b'\r') {
                at += 1;
            }
            if at >= self.text.len() {
                break;
            }
        }
        let total_h = (lines.len() as i32) * pitch;
        let start_y = if self.flags & text_flags::MIDDLE != 0 {
            rect.top + (rect.height() - total_h) / 2
        } else {
            rect.top
        };

        let mut active_link: Option<Vec<u8>> = None;
        for (line_idx, &(from, to, line_style)) in lines.iter().enumerate() {
            let y0 = start_y + (line_idx as i32) * pitch;
            let y1 = y0 + line_h;
            let slice = &self.text[from..to];
            let line_w = font::string_width(family, line_style, slice, &self.locale);
            let mut x = match self.flags & (text_flags::CENTER | text_flags::RIGHT) {
                f if f == text_flags::CENTER => rect.left + (rect.width() - line_w) / 2,
                f if f == text_flags::RIGHT => rect.right - line_w,
                _ => rect.left,
            };
            let mut cur = TextCursor::new(slice, line_style);
            let mut span_start_x: Option<i32> = None;
            let mut span_text = Vec::new();
            while cur.index < slice.len() {
                let prev_link = cur.link;
                let class = cur.advance(&self.locale);
                if matches!(class, CharClass::End | CharClass::Return) {
                    break;
                }
                if cur.link >= 0 {
                    if prev_link != cur.link {
                        span_start_x = Some(x);
                        span_text.clear();
                    }
                    if let Ok(b) = u8::try_from(cur.ch) {
                        span_text.push(b);
                    }
                } else if let Some(sx) = span_start_x.take() {
                    let link_rect = Rect::new(y0, sx, y1, x);
                    if link_rect.contains(point.0, point.1) && !span_text.is_empty() {
                        return Some(span_text);
                    }
                    span_text.clear();
                }
                let adv = family
                    .glyph(cur.style, cur.ch)
                    .map_or(0, |g| i32::from(g.advance));
                x += adv;
                if cur.link >= 0 {
                    active_link = Some(span_text.clone());
                }
            }
            if let Some(sx) = span_start_x {
                let link_rect = Rect::new(y0, sx, y1, x);
                if link_rect.contains(point.0, point.1) && !span_text.is_empty() {
                    return Some(span_text);
                }
            }
        }
        let _ = active_link;
        None
    }
}

pub fn extract_links(text: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < text.len() {
        if text[i] == b'|' && text[i + 1] == b'l' {
            i += 2;
            let mut link = Vec::new();
            while i < text.len() {
                if text[i] == b'|' && i + 1 < text.len() {
                    if text[i + 1] == b'p' {
                        i += 2;
                        break;
                    }
                    if text[i + 1] == b'|' {
                        link.push(b'|');
                        i += 2;
                        continue;
                    }
                    i += 2;
                    continue;
                }
                link.push(text[i]);
                i += 1;
            }
            if !link.is_empty() {
                out.push(link);
            }
        } else {
            i += 1;
        }
    }
    out
}

impl ControlProc for StaticText {
    fn click(&mut self, item: &mut ItemState, click: &Click) -> bool {
        let hit = default_click(item, click);
        if hit {
            self.clicked_link = self.link_at(item.rect, click.point);
        }
        hit
    }

    fn draw(&self, item: &ItemState, ctx: &DrawContext<'_>, bitmap: &mut Bitmap32) {
        let Some(family) = &self.family else { return };
        font::draw_string(
            bitmap,
            item.rect,
            TextClip::SameAsRect,
            family,
            self.style,
            &self.text,
            self.color,
            self.flags,
            if item.enabled() { 0 } else { 0x8000 },
            ctx.res.locale(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_inline_links_between_markers() {
        let text = b"Visit |lbagrada.net|p to get your login and password.";
        assert_eq!(extract_links(text), vec![b"bagrada.net".to_vec()]);
        let multi = b"See |lhttps://example.com|p or |lmyth.org|p.";
        assert_eq!(
            extract_links(multi),
            vec![b"https://example.com".to_vec(), b"myth.org".to_vec()]
        );
    }
}
