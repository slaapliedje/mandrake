use mandrake_render::overlay::{OverlayDraw, OverlayImage, OverlayLayer, OverlayRenderer};
use mandrake_tag::Rect;
use mandrake_tag::font::{
    Bitmap32, FontFamily, RgbColor, STYLE_PLAIN, TextClip, TextLocale, draw_string, string_width,
    text_flags,
};

use super::{ConsoleEntry, ConsoleSeverity, CvarValue, DevConsole};

const BG_PANEL: [u8; 3] = [14, 17, 22];
const BG_PANEL_ALPHA: u8 = 240;
const BORDER_TINT: [u8; 3] = [112, 134, 162];
const BORDER_ALPHA: u8 = 230;
const DIVIDER_TINT: [u8; 3] = [56, 64, 78];
const DIVIDER_ALPHA: u8 = 240;
const CURSOR_TINT: [u8; 3] = [245, 248, 252];
const CURSOR_ALPHA: u8 = 245;

const OUTER_MARGIN_X: i32 = 10;
const OUTER_MARGIN_Y: i32 = 8;
const PROMPT_H: i32 = 24;
const FOOTER_H: i32 = 22;
const PAD_X: i32 = 12;
const PAD_Y: i32 = 8;
const PROMPT_GAP: i32 = 6;
const PROMPT_PREFIX: &str = "> ";
const FOOTER_HINT_FULL: &str = "? help  -  Tab complete  -  F8 / Esc close";
const FOOTER_HINT_COMPACT: &str = "? help  -  Esc close";

const fn rgb8(r: u8, g: u8, b: u8) -> RgbColor {
    [
        (r as u16) * 0x0101,
        (g as u16) * 0x0101,
        (b as u16) * 0x0101,
    ]
}

const TEXT_INFO: RgbColor = rgb8(226, 232, 240);
const TEXT_ECHO: RgbColor = rgb8(214, 158, 247);
const TEXT_WARN: RgbColor = rgb8(244, 198, 108);
const TEXT_ERROR: RgbColor = rgb8(244, 132, 132);
const TEXT_SUCCESS: RgbColor = rgb8(134, 226, 168);
const TEXT_PROMPT_PREFIX: RgbColor = rgb8(206, 152, 246);
const TEXT_PROMPT: RgbColor = rgb8(242, 245, 250);
const TEXT_FOOTER_HINT: RgbColor = rgb8(138, 148, 164);
const TEXT_FOOTER_STATUS: RgbColor = rgb8(148, 194, 232);

fn severity_color(severity: ConsoleSeverity) -> RgbColor {
    match severity {
        ConsoleSeverity::Info => TEXT_INFO,
        ConsoleSeverity::Echo => TEXT_ECHO,
        ConsoleSeverity::Warn => TEXT_WARN,
        ConsoleSeverity::Error => TEXT_ERROR,
        ConsoleSeverity::Success => TEXT_SUCCESS,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsoleStatus<'a> {
    pub game: &'static str,
    pub map_id: &'a str,
}

impl<'a> ConsoleStatus<'a> {
    pub const fn new(game: &'static str, map_id: &'a str) -> Self {
        Self { game, map_id }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsoleLayout {
    pub panel_x: i32,
    pub panel_y: i32,
    pub panel_w: i32,
    pub panel_h: i32,
    pub prompt_y: i32,
    pub prompt_h: i32,
    pub footer_y: i32,
    pub footer_h: i32,
    pub log_top: i32,
    pub log_bottom: i32,
    pub line_h: i32,
    pub visible_rows: usize,
}

impl ConsoleLayout {
    pub fn compute(viewport_w: i32, viewport_h: i32, font_pitch: i32, top_bar_height: i32) -> Self {
        let vw = viewport_w.max(1);
        let vh = viewport_h.max(1);
        let panel_x = OUTER_MARGIN_X.min((vw - 1) / 2);
        let panel_w = (vw - panel_x * 2).max(1);

        let min_usable_h = 100.min(vh);
        let raw_top = top_bar_height.max(0) + OUTER_MARGIN_Y;
        let panel_y = raw_top.min((vh - min_usable_h).max(0));
        let max_h = (vh - panel_y - OUTER_MARGIN_Y)
            .max(min_usable_h)
            .min(vh - panel_y)
            .max(1);
        let min_h = 160.min(max_h);
        let panel_h = (vh * 45 / 100).clamp(min_h, max_h);

        let footer_h = FOOTER_H
            .min((panel_h / 5).max(14))
            .min((panel_h - 2).max(1));
        let footer_y = (panel_h - 1 - footer_h).max(1);
        let prompt_h = PROMPT_H
            .min((panel_h / 4).max(14))
            .min((footer_y - 2).max(1));
        let prompt_y = (footer_y - 1 - prompt_h).max(2);

        let log_top = (1 + PAD_Y).min(prompt_y - 1);
        let log_bottom = (prompt_y - 1 - PROMPT_GAP).max(log_top);
        let line_h = font_pitch.clamp(14, 22);
        let visible_rows = ((log_bottom - log_top) / line_h).max(1) as usize;

        Self {
            panel_x,
            panel_y,
            panel_w,
            panel_h,
            prompt_y,
            prompt_h,
            footer_y,
            footer_h,
            log_top,
            log_bottom,
            line_h,
            visible_rows,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CachedKey {
    pub(crate) viewport: (i32, i32),
    pub(crate) top_bar_height: i32,
    pub(crate) revision: u64,
    pub(crate) registry_revision: u64,
    pub(crate) game: &'static str,
    pub(crate) map_id: String,
}

#[derive(Default)]
pub struct DevConsoleRenderer {
    white: Option<OverlayImage>,
    cached_key: Option<CachedKey>,
    text_image: Option<OverlayImage>,
    cursor_x: i32,
    layout: Option<ConsoleLayout>,
}

impl DevConsoleRenderer {
    pub fn new() -> Self {
        Self::default()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        renderer: &OverlayRenderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        viewport_w: i32,
        viewport_h: i32,
        top_bar_height: i32,
        console: &DevConsole,
        status: ConsoleStatus<'_>,
        font: Option<&FontFamily>,
        locale: Option<&TextLocale>,
    ) {
        if !console.is_open() {
            return;
        }
        if self.white.is_none() {
            self.white = Some(renderer.create_image(device, queue, 1, 1, &[0xff; 4]));
        }
        let pitch = font.map_or(16, |f| f.font(STYLE_PLAIN).line_pitch().max(14));
        let layout = ConsoleLayout::compute(viewport_w, viewport_h, pitch, top_bar_height);
        self.layout = Some(layout);

        let cache_hit = self.cached_key.as_ref().is_some_and(|k| {
            k.viewport == (viewport_w, viewport_h)
                && k.top_bar_height == top_bar_height
                && k.revision == console.revision()
                && k.registry_revision == console.registry.revision()
                && k.game == status.game
                && k.map_id == status.map_id
        });
        if cache_hit {
            return;
        }

        let new_key = CachedKey {
            viewport: (viewport_w, viewport_h),
            top_bar_height,
            revision: console.revision(),
            registry_revision: console.registry.revision(),
            game: status.game,
            map_id: status.map_id.to_owned(),
        };

        let Some(font) = font else {
            self.text_image = None;
            self.cached_key = Some(new_key);
            self.cursor_x = PAD_X + 12;
            return;
        };

        let default_locale = TextLocale::from_stli_bytes(&[]);
        let locale = locale.unwrap_or(&default_locale);

        let (bmp, cursor_x) = rasterize_console(&layout, console, status, font, locale);
        let img = renderer.create_image(
            device,
            queue,
            bmp.width as u32,
            bmp.height as u32,
            &bitmap_to_rgba(&bmp),
        );
        self.text_image = Some(img);
        self.cursor_x = cursor_x;
        self.cached_key = Some(new_key);
    }

    pub fn draws<'a>(&'a self, console: &DevConsole, cursor_visible: bool) -> Vec<OverlayDraw<'a>> {
        if !console.is_open() {
            return Vec::new();
        }
        let (Some(white), Some(layout)) = (self.white.as_ref(), self.layout) else {
            return Vec::new();
        };

        let layer = OverlayLayer::Dialog;
        let (px, py, pw, ph) = (
            layout.panel_x,
            layout.panel_y,
            layout.panel_w,
            layout.panel_h,
        );
        let inner_w = (pw - 2).max(1);
        let inner_h = (ph - 2).max(1);
        let mut draws = Vec::with_capacity(10);

        draws.push(OverlayDraw::fill(
            layer,
            white,
            [px + 1, py + 1, inner_w, inner_h],
            BG_PANEL,
            BG_PANEL_ALPHA,
        ));
        // 1px outer frame with 1px corner inset so corner pixels never double-blend.
        draws.push(OverlayDraw::fill(
            layer,
            white,
            [px + 1, py, inner_w, 1],
            BORDER_TINT,
            BORDER_ALPHA,
        ));
        draws.push(OverlayDraw::fill(
            layer,
            white,
            [px + 1, py + ph - 1, inner_w, 1],
            BORDER_TINT,
            BORDER_ALPHA,
        ));
        draws.push(OverlayDraw::fill(
            layer,
            white,
            [px, py + 1, 1, inner_h],
            BORDER_TINT,
            BORDER_ALPHA,
        ));
        draws.push(OverlayDraw::fill(
            layer,
            white,
            [px + pw - 1, py + 1, 1, inner_h],
            BORDER_TINT,
            BORDER_ALPHA,
        ));

        draws.push(OverlayDraw::fill(
            layer,
            white,
            [px + 1, py + layout.prompt_y - 1, inner_w, 1],
            DIVIDER_TINT,
            DIVIDER_ALPHA,
        ));
        draws.push(OverlayDraw::fill(
            layer,
            white,
            [px + 1, py + layout.prompt_y + layout.prompt_h, inner_w, 1],
            DIVIDER_TINT,
            DIVIDER_ALPHA,
        ));

        if let Some(text_img) = self.text_image.as_ref() {
            draws.push(OverlayDraw::at(layer, text_img, px, py, 255));
        }

        if cursor_visible {
            let cursor_w = (layout.line_h / 2).clamp(7, 9);
            let cursor_h = (layout.line_h - 2).clamp(8, (layout.prompt_h - 4).max(8));
            let cx = px
                + self
                    .cursor_x
                    .clamp(PAD_X, (pw - PAD_X - cursor_w).max(PAD_X));
            let cy = py + layout.prompt_y + (layout.prompt_h - cursor_h) / 2;
            draws.push(OverlayDraw::fill(
                layer,
                white,
                [cx, cy, cursor_w, cursor_h],
                CURSOR_TINT,
                CURSOR_ALPHA,
            ));
        }

        draws
    }
}

pub(super) fn format_footer_status(status: ConsoleStatus<'_>, console: &DevConsole) -> String {
    let ao = console
        .registry
        .value("render.ao")
        .and_then(CvarValue::as_str)
        .unwrap_or("low");
    let hrtf = if console
        .registry
        .value("audio.hrtf")
        .and_then(CvarValue::as_bool)
        .unwrap_or(false)
    {
        "on"
    } else {
        "off"
    };

    let mut parts: Vec<String> = Vec::with_capacity(5);
    if console.scroll_offset() > 0 {
        parts.push(format!("[scroll +{}]", console.scroll_offset()));
    }
    if !status.game.is_empty() {
        parts.push(status.game.to_owned());
    }
    if !status.map_id.is_empty() {
        parts.push(status.map_id.to_owned());
    }
    parts.push(format!("ao:{ao}"));
    parts.push(format!("hrtf:{hrtf}"));
    parts.join("  -  ")
}

fn rasterize_console(
    layout: &ConsoleLayout,
    console: &DevConsole,
    status: ConsoleStatus<'_>,
    font: &FontFamily,
    locale: &TextLocale,
) -> (Bitmap32, i32) {
    let w = layout.panel_w.max(1);
    let h = layout.panel_h.max(1);
    let mut bmp = Bitmap32::new(w, h, 0);

    let left_mid = text_flags::MIDDLE | text_flags::SHADOW;
    let right_mid = text_flags::RIGHT | text_flags::MIDDLE | text_flags::SHADOW;
    let content_w = (w - PAD_X * 2).max(16);
    let margin = font.base.margin();

    let entries = console.visible_entries(layout.visible_rows);
    let start_y = layout.log_bottom - (entries.len() as i32 * layout.line_h);
    let base_y = start_y.max(layout.log_top);
    for (idx, entry) in entries.iter().enumerate() {
        let y = base_y + idx as i32 * layout.line_h;
        if y + layout.line_h > layout.log_bottom + 2 {
            break;
        }
        draw_entry(
            &mut bmp,
            PAD_X,
            y,
            content_w,
            layout.line_h,
            entry,
            font,
            left_mid,
            locale,
        );
    }

    let prefix_bytes = to_ascii_bytes(PROMPT_PREFIX);
    let prefix_w = string_width(font, STYLE_PLAIN, &prefix_bytes, locale);
    draw_line_bytes(
        &mut bmp,
        PAD_X,
        layout.prompt_y,
        content_w,
        layout.prompt_h,
        &prefix_bytes,
        font,
        TEXT_PROMPT_PREFIX,
        left_mid,
        locale,
    );

    let input_bytes = to_ascii_bytes(console.input_text());
    draw_line_bytes(
        &mut bmp,
        PAD_X + prefix_w,
        layout.prompt_y,
        (content_w - prefix_w).max(1),
        layout.prompt_h,
        &input_bytes,
        font,
        TEXT_PROMPT,
        left_mid,
        locale,
    );

    let cursor_byte = console.cursor_pos().min(console.input_text().len());
    let before_bytes = to_ascii_bytes(&console.input_text()[..cursor_byte]);
    let before_w = string_width(font, STYLE_PLAIN, &before_bytes, locale);
    let gap = if cursor_byte == console.input_text().len() {
        1
    } else {
        0
    };
    let cursor_x = PAD_X + margin + prefix_w + before_w + gap;

    draw_footer(
        &mut bmp, layout, console, status, font, locale, left_mid, right_mid,
    );

    (bmp, cursor_x)
}

#[allow(clippy::too_many_arguments)]
fn draw_footer(
    bmp: &mut Bitmap32,
    layout: &ConsoleLayout,
    console: &DevConsole,
    status: ConsoleStatus<'_>,
    font: &FontFamily,
    locale: &TextLocale,
    left_mid: u32,
    right_mid: u32,
) {
    let content_w = (layout.panel_w - PAD_X * 2).max(16);
    let avail_w = (content_w - font.base.margin() * 2).max(0);
    let status_text = format_footer_status(status, console);
    let status_bytes = to_ascii_bytes(&status_text);
    let status_w = string_width(font, STYLE_PLAIN, &status_bytes, locale);

    let full_hint_bytes = to_ascii_bytes(FOOTER_HINT_FULL);
    let full_hint_w = string_width(font, STYLE_PLAIN, &full_hint_bytes, locale);
    let compact_hint_bytes = to_ascii_bytes(FOOTER_HINT_COMPACT);
    let compact_hint_w = string_width(font, STYLE_PLAIN, &compact_hint_bytes, locale);

    let hint_bytes = if full_hint_w + status_w + 16 <= avail_w {
        Some(full_hint_bytes.as_slice())
    } else if compact_hint_w + status_w + 16 <= avail_w {
        Some(compact_hint_bytes.as_slice())
    } else {
        None
    };

    if let Some(hint) = hint_bytes {
        draw_line_bytes(
            bmp,
            PAD_X,
            layout.footer_y,
            content_w,
            layout.footer_h,
            hint,
            font,
            TEXT_FOOTER_HINT,
            left_mid,
            locale,
        );
    }

    if status_w <= avail_w {
        draw_line_bytes(
            bmp,
            PAD_X,
            layout.footer_y,
            content_w,
            layout.footer_h,
            &status_bytes,
            font,
            TEXT_FOOTER_STATUS,
            right_mid,
            locale,
        );
    } else if hint_bytes.is_none() && compact_hint_w <= avail_w {
        draw_line_bytes(
            bmp,
            PAD_X,
            layout.footer_y,
            content_w,
            layout.footer_h,
            &compact_hint_bytes,
            font,
            TEXT_FOOTER_HINT,
            left_mid,
            locale,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_entry(
    bmp: &mut Bitmap32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    entry: &ConsoleEntry,
    font: &FontFamily,
    flags: u32,
    locale: &TextLocale,
) {
    let bytes = to_ascii_bytes(&entry.text);
    draw_line_bytes(
        bmp,
        x,
        y,
        w,
        h,
        &bytes,
        font,
        severity_color(entry.severity),
        flags,
        locale,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_line_bytes(
    bmp: &mut Bitmap32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    bytes: &[u8],
    font: &FontFamily,
    color: RgbColor,
    flags: u32,
    locale: &TextLocale,
) {
    let rect = Rect::new(y, x, y + h, x + w);
    draw_string(
        bmp,
        rect,
        TextClip::SameAsRect,
        font,
        STYLE_PLAIN,
        bytes,
        color,
        flags,
        0,
        locale,
    );
}

pub(super) fn to_ascii_bytes(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for ch in text.chars() {
        // Myth's font renderer treats '|' as an inline style/colour escape; double it for a literal pipe.
        if ch == '|' {
            out.push(b'|');
            out.push(b'|');
        } else if ch.is_ascii() && !ch.is_ascii_control() {
            out.push(ch as u8);
        } else if matches!(ch, '—' | '–' | '·' | '•') {
            out.push(b'-');
        } else {
            out.push(b'?');
        }
    }
    out
}

fn bitmap_to_rgba(bmp: &Bitmap32) -> Vec<u8> {
    bmp.pixels
        .iter()
        .flat_map(|&p| [(p >> 16) as u8, (p >> 8) as u8, p as u8, (p >> 24) as u8])
        .collect()
}
