use std::sync::Arc;

use mandrake_tag::Rect;
use mandrake_tag::font::{self, Bitmap32, FontFamily, RgbColor, TextClip, TextLocale, text_flags};
use mandrake_view::interface_bitmap::{InterfaceArt, copy_bitmap};

use super::list::fill_rect;

pub const DEFAULT_ROW_HEIGHT: i32 = 40;
const SEQ_SCORING_ICON: i32 = 0;
const SEQ_HIGHLIGHT: i32 = 1;

const BLACK: RgbColor = [0; 3];
const WHITE: RgbColor = [0xffff; 3];
const SUBTITLE: RgbColor = [0xd800, 0xd800, 0xc800];
const RED: RgbColor = [0xffff, 0x2000, 0x2000];
const DARK_RED: RgbColor = [0xa800, 0x0800, 0x0800];
const INCOMPATIBLE: RgbColor = [0xc800, 0x5000, 0x5000];
const JOINABLE_IN_PROGRESS: RgbColor = [0x6000, 0xf000, 0xffff];
const SELECTED_IN_PROGRESS: RgbColor = [0x0000, 0x5000, 0x6000];
const DIMMED_CLOSED: RgbColor = [0x9000, 0x9000, 0x9000];
const SELECTED_DETAIL: RgbColor = [0x2800, 0x2800, 0x2800];
const SELECTED_FALLBACK: RgbColor = [0x4000, 0x5800, 0x8000];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameRow {
    pub game_id: u32,
    pub name: Vec<u8>,
    pub map_name: Vec<u8>,
    pub scoring_type: u8,
    pub scoring_name: Vec<u8>,
    pub player_count: u8,
    pub max_players: u8,
    pub has_password: bool,
    pub in_progress: bool,
    pub allows_midgame: bool,
    pub is_closed: bool,
    pub seconds_remaining: i32,
    pub time_limit_minutes: i32,
    pub version_text: Vec<u8>,
    pub incompatible_reason: Option<Vec<u8>>,
    pub options_summary: Vec<u8>,
}

impl GameRow {
    pub fn is_incompatible(&self) -> bool {
        self.incompatible_reason.is_some()
    }

    pub fn is_joinable_in_progress(&self) -> bool {
        self.in_progress && self.allows_midgame && !self.is_closed && !self.is_incompatible()
    }

    pub fn tick_second(&mut self, elapsed: i32) -> bool {
        if self.in_progress && self.seconds_remaining > 0 && elapsed > 0 {
            let next = (self.seconds_remaining - elapsed).max(0);
            if next != self.seconds_remaining {
                self.seconds_remaining = next;
                return true;
            }
        }
        false
    }

    pub fn formatted_timer(&self) -> Vec<u8> {
        if self.in_progress {
            if self.seconds_remaining > 0 {
                let mins = self.seconds_remaining / 60;
                let secs = self.seconds_remaining % 60;
                format!("{mins}:{secs:02}").into_bytes()
            } else {
                b"In Progress".to_vec()
            }
        } else if self.time_limit_minutes > 0 {
            format!("{} min", self.time_limit_minutes).into_bytes()
        } else {
            Vec::new()
        }
    }
}

pub struct GameRowArt<'a> {
    pub family: &'a FontFamily,
    pub locale: &'a TextLocale,
    pub negi: Option<&'a Arc<InterfaceArt>>,
}

pub fn row_height(negi: Option<&Arc<InterfaceArt>>) -> i32 {
    negi.and_then(|a| a.bitmap(SEQ_HIGHLIGHT, -1, 0))
        .map_or(DEFAULT_ROW_HEIGHT, |(b, _)| b.height.max(1))
}

pub fn row_height_for_font(negi: Option<&Arc<InterfaceArt>>, font_line_height: i32) -> i32 {
    row_height(negi).max(font_line_height.saturating_mul(2) + 8)
}

fn clip_to(a: Rect, b: Rect) -> Rect {
    Rect::new(
        a.top.max(b.top),
        a.left.max(b.left),
        a.bottom.min(b.bottom),
        a.right.min(b.right),
    )
}

pub fn draw_game(
    row: &GameRow,
    rect: Rect,
    clip: Rect,
    selected: bool,
    enabled: bool,
    art: &GameRowArt<'_>,
    bitmap: &mut Bitmap32,
) {
    let visible = clip_to(rect, clip);
    if visible.width() <= 0 || visible.height() <= 0 {
        return;
    }

    if selected {
        if let Some(negi) = art.negi
            && let Some((src, _)) = negi.bitmap(SEQ_HIGHLIGHT, -1, 0)
            && src.width > 0
            && src.height > 0
        {
            if rect.height() <= src.height {
                let mut x = rect.left;
                while x < rect.right {
                    copy_bitmap(bitmap, src, negi.palette(), x, rect.top, visible, 0);
                    x += src.width;
                }
            } else {
                let mid = rect.top + rect.height() / 2;
                let top_clip = clip_to(Rect::new(rect.top, rect.left, mid, rect.right), visible);
                let bot_clip = clip_to(Rect::new(mid, rect.left, rect.bottom, rect.right), visible);
                let bot_y = rect.bottom - src.height;
                let mut x = rect.left;
                while x < rect.right {
                    copy_bitmap(bitmap, src, negi.palette(), x, rect.top, top_clip, 0);
                    copy_bitmap(bitmap, src, negi.palette(), x, bot_y, bot_clip, 0);
                    x += src.width;
                }
            }
        } else {
            fill_rect(bitmap, SELECTED_FALLBACK, visible, 0x4000);
        }
    }

    let dimmed_row = !enabled
        || row.is_incompatible()
        || row.is_closed
        || (row.in_progress && !row.allows_midgame);
    let icon_trans = if dimmed_row { 0x8000 } else { 0 };

    let mut text_left = rect.left + 6;
    if let Some(negi) = art.negi {
        let frames = negi.frames(SEQ_SCORING_ICON) * negi.views(SEQ_SCORING_ICON).max(1);
        if frames > 0 {
            let frame = i32::from(row.scoring_type).min(frames - 1);
            if let Some((src, _)) = negi.bitmap(SEQ_SCORING_ICON, -1, frame) {
                let icon_x = rect.left + 3;
                let icon_y = rect.top + (rect.height() - src.height) / 2;
                copy_bitmap(
                    bitmap,
                    src,
                    negi.palette(),
                    icon_x,
                    icon_y,
                    visible,
                    icon_trans,
                );
                text_left = rect.left + src.width + 8;
            }
        }
    }

    let (title_color, detail_color, shadow) = if selected {
        if row.is_incompatible() {
            (DARK_RED, DARK_RED, 0)
        } else if row.is_joinable_in_progress() {
            (SELECTED_IN_PROGRESS, SELECTED_IN_PROGRESS, 0)
        } else {
            (BLACK, SELECTED_DETAIL, 0)
        }
    } else if row.is_incompatible() {
        (INCOMPATIBLE, INCOMPATIBLE, text_flags::SHADOW)
    } else if row.is_joinable_in_progress() {
        (
            JOINABLE_IN_PROGRESS,
            JOINABLE_IN_PROGRESS,
            text_flags::SHADOW,
        )
    } else if row.is_closed || (row.in_progress && !row.allows_midgame) {
        (DIMMED_CLOSED, DIMMED_CLOSED, text_flags::SHADOW)
    } else {
        (WHITE, SUBTITLE, text_flags::SHADOW)
    };
    let text_trans = if enabled { 0 } else { 0x8000 };

    let right_edge = (rect.right - 4).max(text_left);
    let mid_y = rect.top + rect.height() / 2;
    let line1 = Rect::new(rect.top + 2, text_left, mid_y, right_edge);
    let line2 = Rect::new(mid_y, text_left, rect.bottom - 2, right_edge);

    let mut line1_title_right = right_edge;
    if !row.version_text.is_empty() {
        let ver_color = if row.is_incompatible() {
            if selected { DARK_RED } else { RED }
        } else {
            detail_color
        };
        let ver_w =
            font::string_width(art.family, font::STYLE_PLAIN, &row.version_text, art.locale);
        font::draw_string(
            bitmap,
            line1,
            TextClip::Rect(visible),
            art.family,
            font::STYLE_PLAIN,
            &row.version_text,
            ver_color,
            text_flags::RIGHT | text_flags::MIDDLE | shadow,
            text_trans,
            art.locale,
        );
        line1_title_right = (right_edge - ver_w - 8).max(text_left);
    }

    let players_str = format!("{}/{}", row.player_count, row.max_players);
    let players_w = font::string_width(
        art.family,
        font::STYLE_PLAIN,
        players_str.as_bytes(),
        art.locale,
    );
    let players_rect = Rect::new(line1.top, text_left, line1.bottom, line1_title_right);
    font::draw_string(
        bitmap,
        players_rect,
        TextClip::Rect(visible),
        art.family,
        font::STYLE_PLAIN,
        players_str.as_bytes(),
        title_color,
        text_flags::RIGHT | text_flags::MIDDLE | shadow,
        text_trans,
        art.locale,
    );
    line1_title_right = (line1_title_right - players_w - 8).max(text_left);

    let mut title = row.name.clone();
    if row.has_password {
        title.extend_from_slice(b" [Password]");
    }
    let title_rect = Rect::new(line1.top, text_left, line1.bottom, line1_title_right);
    font::draw_string(
        bitmap,
        title_rect,
        TextClip::Rect(clip_to(title_rect, visible)),
        art.family,
        font::STYLE_BOLD,
        &title,
        title_color,
        text_flags::MIDDLE | shadow | text_flags::COLOR_CODES,
        text_trans,
        art.locale,
    );

    let timer = row.formatted_timer();
    let mut line2_detail_right = right_edge;
    if !timer.is_empty() {
        let timer_w = font::string_width(art.family, font::STYLE_PLAIN, &timer, art.locale);
        font::draw_string(
            bitmap,
            line2,
            TextClip::Rect(visible),
            art.family,
            font::STYLE_PLAIN,
            &timer,
            detail_color,
            text_flags::RIGHT | text_flags::MIDDLE | shadow,
            text_trans,
            art.locale,
        );
        line2_detail_right = (right_edge - timer_w - 8).max(text_left);
    }

    let mut subtitle = Vec::new();
    if !row.scoring_name.is_empty() {
        subtitle.extend_from_slice(&row.scoring_name);
        if !row.map_name.is_empty() {
            subtitle.extend_from_slice(b" on ");
            subtitle.extend_from_slice(&row.map_name);
        }
    } else {
        subtitle.extend_from_slice(&row.map_name);
    }
    if let Some(reason) = &row.incompatible_reason {
        if !subtitle.is_empty() {
            subtitle.extend_from_slice(b" - ");
        }
        subtitle.extend_from_slice(reason);
    } else if !row.options_summary.is_empty() {
        if !subtitle.is_empty() {
            subtitle.extend_from_slice(b"  ");
        }
        subtitle.extend_from_slice(&row.options_summary);
    }

    let detail_rect = Rect::new(line2.top, text_left, line2.bottom, line2_detail_right);
    font::draw_string(
        bitmap,
        detail_rect,
        TextClip::Rect(clip_to(detail_rect, visible)),
        art.family,
        font::STYLE_PLAIN,
        &subtitle,
        detail_color,
        text_flags::MIDDLE | shadow | text_flags::COLOR_CODES,
        text_trans,
        art.locale,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countdown_ticks_down_and_formats_timer() {
        let mut row = GameRow {
            game_id: 1,
            name: b"Test".to_vec(),
            map_name: b"Gimbl".to_vec(),
            scoring_type: 0,
            scoring_name: b"Body Count".to_vec(),
            player_count: 4,
            max_players: 16,
            has_password: true,
            in_progress: true,
            allows_midgame: true,
            is_closed: false,
            seconds_remaining: 65,
            time_limit_minutes: 10,
            version_text: b"1.8.5".to_vec(),
            incompatible_reason: None,
            options_summary: Vec::new(),
        };
        assert_eq!(row.formatted_timer(), b"1:05");
        assert!(row.tick_second(5));
        assert_eq!(row.formatted_timer(), b"1:00");
        assert!(row.tick_second(100));
        assert_eq!(row.seconds_remaining, 0);
        assert_eq!(row.formatted_timer(), b"In Progress");
        assert!(!row.tick_second(1));
    }

    #[test]
    fn row_height_for_font_preserves_default_and_expands_for_larger_fonts() {
        assert_eq!(row_height_for_font(None, 12), DEFAULT_ROW_HEIGHT);
        assert_eq!(row_height_for_font(None, 16), DEFAULT_ROW_HEIGHT);
        assert_eq!(row_height_for_font(None, 22), 52);
    }
}
