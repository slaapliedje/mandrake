use std::sync::Arc;

use mandrake_tag::Rect;
use mandrake_tag::font::{self, Bitmap32, FontFamily, RgbColor, TextClip, TextLocale, text_flags};
use mandrake_view::interface_bitmap::{
    InterfaceArt, copy_bitmap, draw_bitmap_from_sequence_shaded,
};

use super::list::fill_rect;

const WHITE: RgbColor = [0xffff; 3];
const ICON_HEIGHT: i32 = 0x11;
const ICON_WIDTH: i32 = 0x16;
const TEAM_INDENT: i32 = 8;
const ICON_SEQUENCE: i32 = 0;
const RANK_SEQUENCE: i32 = 2;
const READY_SEQUENCE: i32 = 4;
const ADMIN_WATERMARK_TEXT: &[u8] = b"myth  myth  myth  myth  myth  myth  myth";
const SPECIAL_MAX_RANK: u16 = 800;
const BUDDY_FRAME: i32 = 2;
const GAG_FRAME: i32 = 3;
const CENTRED: u32 = 0x10;
const NAME_FLAGS: u32 = text_flags::MIDDLE | text_flags::SHADOW;
const RIGHT_FLAGS: u32 =
    text_flags::RIGHT | text_flags::MIDDLE | text_flags::SHADOW | text_flags::COLOR_CODES;
const TAG_WIDTH: i32 = 0x5a;
const CHAT_TEXT_LEFT: i32 = 0x60;
const CHAT_TEXT_FLAGS: u32 = text_flags::MIDDLE | text_flags::SHADOW | text_flags::COLOR_CODES;
const NOTICE_TRANSPARENCY: u32 = 0x8000;
pub const CHAT_WRAP_MARGIN: i32 = 0x7a;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlayerRow {
    pub id: i32,
    pub icon: i16,
    pub name: Vec<u8>,
    pub colors: [[u16; 4]; 2],
    pub ready: bool,
    pub host: bool,
    pub in_team: bool,
    pub heading: bool,
    pub right: Vec<u8>,
    pub right_under_bar: bool,
    pub rank_icon: Option<u16>,
    pub is_buddy: bool,
    pub is_gagged: bool,
    pub is_admin_watermark: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatRow {
    pub kind: i16,
    pub name: Vec<u8>,
    pub color: RgbColor,
    pub text: Vec<u8>,
}

pub struct RowArt<'a> {
    pub family: &'a FontFamily,
    pub locale: &'a TextLocale,
    pub nepi: Option<&'a Arc<InterfaceArt>>,
}

fn clip_to(r: Rect, clip: Rect) -> Rect {
    Rect::new(
        r.top.max(clip.top),
        r.left.max(clip.left),
        r.bottom.min(clip.bottom),
        r.right.min(clip.right),
    )
}

pub fn draw_player(
    row: &PlayerRow,
    rect: Rect,
    clip: Rect,
    enabled: bool,
    art: &RowArt<'_>,
    bitmap: &mut Bitmap32,
) {
    let area = Rect::new(
        rect.top + 2,
        rect.left + 2,
        rect.top + 2 + ICON_HEIGHT,
        rect.right - 2,
    );
    if row.heading {
        let c = row.colors[0];
        fill_rect(bitmap, [c[0], c[1], c[2]], clip_to(area, clip), 0x4000);
        font::draw_string(
            bitmap,
            area,
            TextClip::Rect(clip),
            art.family,
            font::STYLE_ITALIC,
            &row.name,
            WHITE,
            NAME_FLAGS,
            if enabled { 0 } else { 0x8000 },
            art.locale,
        );
        return;
    }
    let indent = if row.in_team { TEAM_INDENT } else { 0 };
    let icon = Rect::new(
        area.top,
        area.left + indent,
        area.top + ICON_HEIGHT,
        area.left + indent + ICON_WIDTH,
    );
    let bar = Rect::new(area.top, icon.right + 2, area.bottom, area.right);
    let (bar_transparency, text_transparency) = if enabled {
        (0x4000, 0)
    } else {
        (0xc000, 0x8000)
    };
    let palette = art
        .nepi
        .map(|nepi| nepi.coll.palette_of_colors(&row.colors));
    if let (Some(nepi), Some(palette)) = (art.nepi, &palette) {
        draw_bitmap_from_sequence_shaded(
            bitmap,
            nepi,
            palette,
            ICON_SEQUENCE,
            -1,
            i32::from(row.icon),
            icon,
            CENTRED,
            0,
            text_transparency,
        );
    }
    let text = |bitmap: &mut Bitmap32, s: &[u8], flags: u32| {
        font::draw_string(
            bitmap,
            bar,
            TextClip::Rect(clip),
            art.family,
            font::STYLE_PLAIN,
            s,
            WHITE,
            flags,
            text_transparency,
            art.locale,
        );
    };
    if row.right_under_bar && !row.right.is_empty() {
        text(bitmap, &row.right, RIGHT_FLAGS);
    }
    let fill = if row.in_team {
        row.colors[1]
    } else {
        row.colors[0]
    };
    fill_rect(
        bitmap,
        [fill[0], fill[1], fill[2]],
        clip_to(bar, clip),
        bar_transparency,
    );
    if row.is_admin_watermark {
        for i in 0..3 {
            let pen = (if i == 1 { 20 } else { 0 }, i * 10 - 3);
            font::draw_string_at(
                bitmap,
                pen,
                bar,
                TextClip::Rect(clip),
                art.family,
                font::STYLE_PLAIN,
                ADMIN_WATERMARK_TEXT,
                WHITE,
                0,
                bar_transparency,
                art.locale,
            );
        }
    }
    if (row.ready || row.host)
        && let (Some(nepi), Some(palette)) = (art.nepi, &palette)
    {
        draw_bitmap_from_sequence_shaded(
            bitmap,
            nepi,
            palette,
            READY_SEQUENCE,
            -1,
            i32::from(!row.host),
            icon,
            CENTRED,
            0,
            text_transparency,
        );
    }
    let mut name_left = bar.left;
    let mut name_right = bar.right;
    if let (Some(rank), Some(nepi)) = (row.rank_icon, art.nepi) {
        let count = nepi.frames(RANK_SEQUENCE) * nepi.views(RANK_SEQUENCE).max(1);
        if count > 0 {
            let frame = if rank == SPECIAL_MAX_RANK {
                count - 1
            } else {
                i32::from(rank).min(count - 1)
            };
            if let Some((badge, _)) = nepi.bitmap(RANK_SEQUENCE, -1, frame) {
                let bx = bar.left + 2;
                let by = bar.top + (bar.height() - badge.height) / 2;
                copy_bitmap(
                    bitmap,
                    badge,
                    nepi.palette(),
                    bx,
                    by,
                    clip_to(bar, clip),
                    text_transparency,
                );
                name_left = bar.left + badge.width + 4;
            }
        }
    }
    if let (Some(nepi), Some(palette)) = (art.nepi, &palette) {
        let badge_count = nepi.frames(READY_SEQUENCE) * nepi.views(READY_SEQUENCE).max(1);
        if row.is_gagged && GAG_FRAME < badge_count {
            draw_bitmap_from_sequence_shaded(
                bitmap,
                nepi,
                palette,
                READY_SEQUENCE,
                -1,
                GAG_FRAME,
                icon,
                CENTRED,
                0,
                text_transparency,
            );
        }
        if row.is_buddy && BUDDY_FRAME < badge_count {
            let buddy_box = Rect::new(
                bar.top,
                (name_right - 18).max(name_left),
                bar.bottom,
                name_right,
            );
            draw_bitmap_from_sequence_shaded(
                bitmap,
                nepi,
                palette,
                READY_SEQUENCE,
                -1,
                BUDDY_FRAME,
                buddy_box,
                CENTRED,
                0,
                text_transparency,
            );
            name_right = buddy_box.left;
        }
    }
    let name_trans = if row.is_gagged {
        0x8000
    } else {
        text_transparency
    };
    let name_rect = Rect::new(bar.top, name_left, bar.bottom, name_right);
    font::draw_string(
        bitmap,
        name_rect,
        TextClip::Rect(clip_to(name_rect, clip)),
        art.family,
        font::STYLE_PLAIN,
        &row.name,
        WHITE,
        NAME_FLAGS,
        name_trans,
        art.locale,
    );
    if !row.right_under_bar && !row.right.is_empty() {
        let right_rect = Rect::new(bar.top, name_left, bar.bottom, name_right);
        font::draw_string(
            bitmap,
            right_rect,
            TextClip::Rect(clip),
            art.family,
            font::STYLE_PLAIN,
            &row.right,
            WHITE,
            RIGHT_FLAGS,
            name_trans,
            art.locale,
        );
    }
}

fn fill_tag(bitmap: &mut Bitmap32, r: Rect, color: RgbColor, clip: Rect) {
    let (top, bottom, left) = (r.top, r.bottom, r.left);
    let box_right = left + TAG_WIDTH;
    let mid = (top + bottom) / 2;
    let tip = left + 0x59 + (bottom - top) / 2;
    for y in top..bottom {
        let right = if y < mid - 1 {
            let span = (mid - 1 - top).max(1);
            box_right + (tip - box_right) * (y - top) / span
        } else if y <= mid + 1 {
            tip
        } else {
            let span = (bottom - (mid + 1)).max(1);
            tip - (tip - box_right) * (y - (mid + 1)) / span
        };
        fill_rect(
            bitmap,
            color,
            clip_to(Rect::new(y, left, y + 1, right), clip),
            0,
        );
    }
}

pub fn draw_chat(row: &ChatRow, rect: Rect, clip: Rect, art: &RowArt<'_>, bitmap: &mut Bitmap32) {
    let mut r = Rect::new(rect.top, rect.left + 3, rect.bottom, rect.right - 3);
    r.top += 1;
    let bar = match row.kind {
        1 => Some([0xffff, 0, 0]),
        2 => Some([0, 0, 0xffff]),
        4 => Some([0, 0xffff, 0]),
        _ => None,
    };
    if let Some(bar) = bar {
        fill_rect(bitmap, bar, clip_to(r, clip), NOTICE_TRANSPARENCY);
    }
    if !(0..2).contains(&row.kind) && row.kind != 4 {
        font::draw_string(
            bitmap,
            r,
            TextClip::Rect(clip),
            art.family,
            font::STYLE_PLAIN,
            &row.text,
            WHITE,
            CHAT_TEXT_FLAGS,
            0,
            art.locale,
        );
        return;
    }
    fill_tag(bitmap, r, row.color, clip_to(r, clip));
    let name = Rect::new(r.top, r.left, r.bottom, r.left + TAG_WIDTH);
    font::draw_string(
        bitmap,
        name,
        TextClip::Rect(clip_to(r, clip)),
        art.family,
        font::STYLE_PLAIN,
        &row.name,
        WHITE,
        NAME_FLAGS,
        0,
        art.locale,
    );
    let text = Rect::new(r.top, r.left + CHAT_TEXT_LEFT, r.bottom, r.right);
    font::draw_string(
        bitmap,
        text,
        TextClip::Rect(clip),
        art.family,
        font::STYLE_PLAIN,
        &row.text,
        WHITE,
        CHAT_TEXT_FLAGS,
        0,
        art.locale,
    );
}

pub fn wrap_chat(
    family: &FontFamily,
    locale: &TextLocale,
    text: &[u8],
    width: i32,
) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut at = 0;
    let mut style = font::STYLE_PLAIN;
    loop {
        let rest = &text[at.min(text.len())..];
        let line = font::wrap_string(family, style, rest, width, font::TEXT_WRAP, locale);
        let count = if line.count == 0 {
            rest.len()
        } else {
            line.count.min(rest.len())
        };
        let mut piece = Vec::new();
        if !out.is_empty() {
            piece.extend_from_slice(match style {
                font::STYLE_BOLD => b"|b",
                font::STYLE_ITALIC => b"|i",
                _ => b"",
            });
        }
        piece.extend_from_slice(&rest[..count]);
        out.push(piece);
        if line.end == font::LineEnd::End || count >= rest.len() {
            break;
        }
        style = line.style;
        at += count;
        while text.get(at) == Some(&b' ') {
            at += 1;
        }
        if at >= text.len() {
            break;
        }
    }
    out
}
