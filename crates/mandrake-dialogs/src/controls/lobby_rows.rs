use std::sync::Arc;

use mandrake_tag::Rect;
use mandrake_tag::font::{self, Bitmap32, FontFamily, RgbColor, TextClip, TextLocale, text_flags};
use mandrake_view::interface_bitmap::{
    InterfaceArt, copy_bitmap, draw_bitmap_from_sequence_shaded,
};

use super::list::fill_rect;

const WHITE: RgbColor = [0xffff; 3];
pub(super) const ICON_HEIGHT: i32 = 0x11;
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
    pub dimmed: bool,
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
    pub name_padding: i32,
}

fn padded_rect(r: Rect, pad: i32) -> Rect {
    if pad <= 0 {
        return r;
    }
    let top = r.top + pad;
    let left = r.left + pad;
    Rect::new(
        top,
        left,
        (r.bottom - pad).max(top),
        (r.right - pad).max(left),
    )
}

fn chat_layout(family: &FontFamily) -> (i32, i32, i32) {
    let lh = family.font(font::STYLE_PLAIN).line_height();
    if lh <= 16 {
        return (TAG_WIDTH, CHAT_TEXT_LEFT, CHAT_WRAP_MARGIN);
    }
    let tag_width = (TAG_WIDTH * lh + 7) / 15;
    let tip_offset = (tag_width - 1) + (lh + 2) / 2;
    let text_left = tip_offset + 6;
    let wrap_margin = text_left + (CHAT_WRAP_MARGIN - CHAT_TEXT_LEFT);
    (tag_width, text_left, wrap_margin)
}

pub fn chat_wrap_margin(family: &FontFamily) -> i32 {
    chat_layout(family).2
}

fn clip_to(r: Rect, clip: Rect) -> Rect {
    Rect::new(
        r.top.max(clip.top),
        r.left.max(clip.left),
        r.bottom.min(clip.bottom),
        r.right.min(clip.right),
    )
}

fn rank_badge_pos(bar: Rect, width: i32, height: i32, origin: (i16, i16)) -> (i32, i32) {
    let x = bar.right - width - 2 + (width / 2 - i32::from(origin.0));
    let y = bar.top + (bar.bottom - bar.top) / 2 - height / 2 + (height / 2 - i32::from(origin.1));
    (x, y)
}

fn rank_badge_frame(rank: u16, count: i32) -> Option<i32> {
    if (rank as i16) < 0 || count <= 0 {
        return None;
    }
    if rank == SPECIAL_MAX_RANK {
        Some(count - 1)
    } else {
        Some(i32::from(rank) % count)
    }
}

pub fn draw_player(
    row: &PlayerRow,
    rect: Rect,
    clip: Rect,
    enabled: bool,
    art: &RowArt<'_>,
    bitmap: &mut Bitmap32,
) {
    let area_bottom = (rect.bottom - 2).max(rect.top + 2 + ICON_HEIGHT);
    let area = Rect::new(rect.top + 2, rect.left + 2, area_bottom, rect.right - 2);
    let pad = art.name_padding.max(0);
    if row.heading {
        let c = row.colors[0];
        fill_rect(bitmap, [c[0], c[1], c[2]], clip_to(area, clip), 0x4000);
        let heading_rect = padded_rect(area, pad);
        let heading_clip = if pad > 0 {
            clip_to(heading_rect, clip)
        } else {
            clip
        };
        font::draw_string(
            bitmap,
            heading_rect,
            TextClip::Rect(heading_clip),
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
    let icon_top = area.top + (area.height() - ICON_HEIGHT) / 2;
    let icon = Rect::new(
        icon_top,
        area.left + indent,
        icon_top + ICON_HEIGHT,
        area.left + indent + ICON_WIDTH,
    );
    let bar = Rect::new(area.top, icon.right + 2, area.bottom, area.right);
    let effective_enabled = enabled && !row.dimmed;
    let (bar_transparency, text_transparency) = if effective_enabled {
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
    let rank_draw = if let (Some(rank), Some(nepi)) = (row.rank_icon, art.nepi) {
        let count = nepi.frames(RANK_SEQUENCE) * nepi.views(RANK_SEQUENCE).max(1);
        rank_badge_frame(rank, count)
            .and_then(|frame| nepi.bitmap(RANK_SEQUENCE, -1, frame))
            .map(|(badge, inst)| {
                let (x, y) = rank_badge_pos(bar, badge.width, badge.height, inst.origin);
                (nepi, badge, x, y)
            })
    } else {
        None
    };
    let mut right_edge = bar.right;
    if let Some((_, _, x, _)) = rank_draw {
        right_edge = (x - 2).min(right_edge).max(bar.left);
    }
    if row.right_under_bar && !row.right.is_empty() {
        let under_rect = padded_rect(Rect::new(bar.top, bar.left, bar.bottom, right_edge), pad);
        font::draw_string(
            bitmap,
            under_rect,
            TextClip::Rect(clip_to(under_rect, clip)),
            art.family,
            font::STYLE_PLAIN,
            &row.right,
            WHITE,
            RIGHT_FLAGS,
            text_transparency,
            art.locale,
        );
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
        let bar_clip = clip_to(bar, clip);
        let lh = art.family.font(font::STYLE_PLAIN).line_height();
        let step = if lh <= ICON_HEIGHT { 10 } else { lh.max(10) };
        let count = if lh <= ICON_HEIGHT {
            3
        } else {
            ((bar.height() + step - 1) / step).clamp(1, 3)
        };
        for i in 0..count {
            let pen = (if i == 1 { 20 } else { 0 }, i * step - 3);
            font::draw_string_at(
                bitmap,
                pen,
                bar,
                TextClip::Rect(bar_clip),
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
                (right_edge - 18).max(bar.left),
                bar.bottom,
                right_edge,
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
            right_edge = buddy_box.left;
        }
    }
    let name_trans = if row.is_gagged {
        0x8000
    } else {
        text_transparency
    };
    let name_right = if !row.right_under_bar && !row.right.is_empty() {
        let right_w = font::string_width(art.family, font::STYLE_PLAIN, &row.right, art.locale);
        (right_edge - right_w - 6).max(bar.left)
    } else {
        right_edge
    };
    let name_rect = padded_rect(Rect::new(bar.top, bar.left, bar.bottom, name_right), pad);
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
    if let Some((nepi, badge, x, y)) = rank_draw {
        copy_bitmap(
            bitmap,
            badge,
            nepi.palette(),
            x,
            y,
            clip_to(bar, clip),
            text_transparency,
        );
    }
    if !row.right_under_bar && !row.right.is_empty() {
        let right_rect = padded_rect(Rect::new(bar.top, bar.left, bar.bottom, right_edge), pad);
        font::draw_string(
            bitmap,
            right_rect,
            TextClip::Rect(clip_to(right_rect, clip)),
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

fn fill_tag(bitmap: &mut Bitmap32, r: Rect, tag_width: i32, color: RgbColor, clip: Rect) {
    let (top, bottom, left) = (r.top, r.bottom, r.left);
    let box_right = left + tag_width;
    let mid = (top + bottom) / 2;
    let tip = left + (tag_width - 1) + (bottom - top) / 2;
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
    let (tag_width, text_left, _) = chat_layout(art.family);
    fill_tag(bitmap, r, tag_width, row.color, clip_to(r, clip));
    let name_inset = if tag_width > TAG_WIDTH { 4 } else { 0 };
    let name = Rect::new(r.top, r.left + name_inset, r.bottom, r.left + tag_width);
    let name_clip = if tag_width > TAG_WIDTH {
        clip_to(name, clip)
    } else {
        clip_to(r, clip)
    };
    font::draw_string(
        bitmap,
        name,
        TextClip::Rect(name_clip),
        art.family,
        font::STYLE_PLAIN,
        &row.name,
        WHITE,
        NAME_FLAGS,
        0,
        art.locale,
    );
    let text = Rect::new(r.top, r.left + text_left, r.bottom, r.right);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rank_badge_frame_handles_unranked_special_and_wrapping() {
        assert_eq!(rank_badge_frame(0xffff, 16), None);
        assert_eq!(rank_badge_frame(0x8000, 16), None);
        assert_eq!(rank_badge_frame(0, 0), None);
        assert_eq!(rank_badge_frame(0, 16), Some(0));
        assert_eq!(rank_badge_frame(5, 16), Some(5));
        assert_eq!(rank_badge_frame(SPECIAL_MAX_RANK, 16), Some(15));
        assert_eq!(rank_badge_frame(16, 16), Some(0));
        assert_eq!(rank_badge_frame(19, 16), Some(3));
        assert_eq!(rank_badge_frame(799, 16), Some(799 % 16));
    }

    #[test]
    fn rank_badge_is_right_aligned_inside_bar() {
        let bar = Rect::new(10, 30, 27, 200);
        let (x, y) = rank_badge_pos(bar, 14, 15, (7, 7));
        assert_eq!(x, 200 - 14 - 2);
        assert_eq!(y, 10 + 17 / 2 - 7);
        assert!(x > (bar.left + bar.right) / 2);
    }

    fn make_solid_font_family(ascent: i16, descent: i16) -> FontFamily {
        let mut data = Vec::new();
        let glyph_h = (ascent + descent).max(4);
        for c in *b"ABC" {
            for v in [i16::from(c), 8, 6, glyph_h, 0, ascent, 0, 0] {
                data.extend_from_slice(&v.to_be_bytes());
            }
            let n = (6 * glyph_h) as usize;
            data.extend(std::iter::repeat_n(0x00u8, n));
            if n & 1 == 1 {
                data.push(0);
            }
        }
        let mut header = vec![0u8; 64];
        header[4..6].copy_from_slice(&ascent.to_be_bytes());
        header[6..8].copy_from_slice(&descent.to_be_bytes());
        header[8..10].copy_from_slice(&0i16.to_be_bytes());
        header[0x0c..0x10].copy_from_slice(&3i32.to_be_bytes());
        header[0x10..0x14].copy_from_slice(&64u32.to_be_bytes());
        header[0x14..0x18].copy_from_slice(&(data.len() as u32).to_be_bytes());
        header.extend_from_slice(&data);
        let base = font::FontTag::from_bytes(&header).expect("synthetic font");
        FontFamily {
            id: mandrake_common::FourCC(*b"test"),
            base,
            styles: [None, None, None, None],
        }
    }

    #[test]
    fn draw_player_insets_name_by_name_padding() {
        let family = make_solid_font_family(16, 4);
        let locale = TextLocale::from_stli_bytes(&[]);
        let row = PlayerRow {
            id: 1,
            name: b"ABC".to_vec(),
            colors: [[0x8000, 0, 0, 0], [0; 4]],
            ..PlayerRow::default()
        };
        let rect = Rect::new(0, 0, 32, 160);
        let clip = rect;
        let art = RowArt {
            family: &family,
            locale: &locale,
            nepi: None,
            name_padding: 4,
        };
        let mut bitmap = Bitmap32::new(160, 32, 0xff00_0000);
        draw_player(&row, rect, clip, true, &art, &mut bitmap);

        let bar_left = rect.left + 2 + ICON_WIDTH + 2;
        let bar_top = rect.top + 2;
        let bar_bottom = rect.bottom - 2;
        let is_white = |px: u32| (px & 0x00ff_ffff) == 0x00ff_ffff;

        for y in bar_top..bar_bottom {
            for x in bar_left..bar_left + 4 {
                assert!(
                    !is_white(bitmap.get(x, y)),
                    "found name pixel inside left 4px padding at ({x}, {y})"
                );
            }
        }
        for y in bar_top..bar_top + 4 {
            for x in bar_left..rect.right - 2 {
                assert!(
                    !is_white(bitmap.get(x, y)),
                    "found name pixel inside top 4px padding at ({x}, {y})"
                );
            }
        }
        for y in bar_bottom - 4..bar_bottom {
            for x in bar_left..rect.right - 2 {
                assert!(
                    !is_white(bitmap.get(x, y)),
                    "found name pixel inside bottom 4px padding at ({x}, {y})"
                );
            }
        }
        let has_white_inside = (bar_top + 4..bar_bottom - 4)
            .any(|y| (bar_left + 4..rect.right - 6).any(|x| is_white(bitmap.get(x, y))));
        assert!(
            has_white_inside,
            "expected player name pixels inside padded region"
        );
    }

    #[test]
    fn chat_layout_preserves_default_and_scales_for_large_fonts() {
        let small = make_solid_font_family(10, 3);
        assert_eq!(
            chat_layout(&small),
            (TAG_WIDTH, CHAT_TEXT_LEFT, CHAT_WRAP_MARGIN)
        );
        let large = make_solid_font_family(20, 6);
        let (tag_w, text_left, wrap_margin) = chat_layout(&large);
        assert!(tag_w > TAG_WIDTH);
        let tip = (tag_w - 1) + (26 + 2) / 2;
        assert!(text_left > tip);
        assert_eq!(wrap_margin, text_left + (CHAT_WRAP_MARGIN - CHAT_TEXT_LEFT));
    }

    #[test]
    fn draw_player_separates_name_from_right_label_and_clips_to_bar() {
        let family = make_solid_font_family(16, 4);
        let locale = TextLocale::from_stli_bytes(&[]);
        let rect = Rect::new(0, 0, 32, 160);
        let clip = rect;
        let art = RowArt {
            family: &family,
            locale: &locale,
            nepi: None,
            name_padding: 4,
        };
        let bar_left = rect.left + 2 + ICON_WIDTH + 2;
        let right_edge = rect.right - 2;
        let is_white = |px: u32| (px & 0x00ff_ffff) == 0x00ff_ffff;

        let row = PlayerRow {
            id: 1,
            name: b"AAAAAAAAAAAAAAAA".to_vec(),
            right: b"BBBB".to_vec(),
            colors: [[0x4000, 0, 0, 0], [0; 4]],
            ..PlayerRow::default()
        };
        let mut bitmap = Bitmap32::new(160, 32, 0xff00_0000);
        draw_player(&row, rect, clip, true, &art, &mut bitmap);

        let right_w = font::string_width(&family, font::STYLE_PLAIN, &row.right, &locale);
        let name_clip_right = (right_edge - right_w - 6 - 4).max(bar_left + 4);
        let right_text_left = right_edge - 4 - family.base.margin() - right_w;
        assert!(name_clip_right < right_text_left);
        for y in 0..32 {
            for x in name_clip_right..right_text_left {
                assert!(
                    !is_white(bitmap.get(x, y)),
                    "name overlapped gap before right label at ({x}, {y})"
                );
            }
        }

        for under in [false, true] {
            let overflow_row = PlayerRow {
                id: 2,
                name: Vec::new(),
                right: b"BBBBBBBBBBBBBBBBBBBBBBBB".to_vec(),
                right_under_bar: under,
                colors: [[0x4000, 0, 0, 0], [0; 4]],
                ..PlayerRow::default()
            };
            let mut overflow_bmp = Bitmap32::new(160, 32, 0xff00_0000);
            draw_player(&overflow_row, rect, clip, true, &art, &mut overflow_bmp);
            for y in 0..32 {
                for x in 0..(bar_left + 4) {
                    assert!(
                        !is_white(overflow_bmp.get(x, y)),
                        "right label (under={under}) overflowed left of padded bar at ({x}, {y})"
                    );
                }
            }
        }
    }
}
