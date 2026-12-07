use std::sync::Arc;

use mandrake_common::FourCC;
use mandrake_tag::Rect;
use mandrake_tag::font::{self, Bitmap32, FontFamily, RgbColor, TextClip, text_flags};
use mandrake_view::interface_bitmap::{InterfaceArt, copy_bitmap};

use super::list::{fill_rect, frame_rect};
use super::{Click, ControlProc, DrawContext, ItemState};
use crate::resources::Resources;

const INRG: FourCC = FourCC(*b"inrg");
const INMS: (FourCC, FourCC) = (FourCC(*b"stli"), FourCC(*b"inms"));
const SEQ_ART: i32 = 0;
const SEQ_ICONS: i32 = 1;
const SEQ_HIGHLIGHT: i32 = 2;

const ICON_PLAYERS: i32 = 0;
const ICON_GAMES: i32 = 1;
const ICON_ARROW: i32 = 2;
const ICON_TOURNEY: i32 = 3;
const ICON_RANKED: i32 = 4;
const ICON_FILM_STREAM: i32 = 5;

const MAX_ROWS_PER_COLUMN: i32 = 12;
const ROOM_TYPE_RANKED: i16 = 1;
const ROOM_TYPE_TOURNEY: i16 = 2;
const FILM_STREAM_MASK: u16 = 3;

const BLACK: RgbColor = [0; 3];
const WHITE: RgbColor = [0xffff; 3];
const RED: RgbColor = [0xffff, 0, 0];
const HIGHLIGHT: RgbColor = [0xffff, 0xe800, 0x9000];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomPopupEntry {
    pub room_id: i16,
    pub name: Vec<u8>,
    pub player_count: i16,
    pub max_players: u16,
    pub game_count: i16,
    pub room_type: i16,
    pub room_flags: u16,
    pub is_full: bool,
    pub is_locked: bool,
    pub available: bool,
}

impl RoomPopupEntry {
    pub const fn selectable(&self) -> bool {
        self.available && !self.is_full && !self.is_locked
    }

    pub const fn supports_film_stream(&self) -> bool {
        (self.room_flags & FILM_STREAM_MASK) == FILM_STREAM_MASK
    }
}

pub struct RoomPopup {
    art: Option<Arc<InterfaceArt>>,
    family: Option<Arc<FontFamily>>,
    rooms: Vec<RoomPopupEntry>,
    selected_room_id: Option<i16>,
    hot: Option<usize>,
    open: bool,
    closed: Rect,
    open_rect: Rect,
    cell: (i32, i32),
    columns: i32,
    rows: i32,
}

impl RoomPopup {
    pub fn new(item: &ItemState, res: &mut Resources) -> Self {
        let art = res.art_beside(INRG, INMS).or_else(|| res.art(INRG));
        let cell = art.as_ref().and_then(|a| a.bitmap(SEQ_ART, -1, 0)).map_or(
            (item.rect.width().max(1), item.rect.height().max(1)),
            |(b, _)| (b.width.max(1), b.height.max(1)),
        );
        let closed = Rect::new(
            item.rect.top,
            item.rect.left,
            item.rect.top + cell.1,
            item.rect.left + cell.0,
        );
        Self {
            art,
            family: res.font(0).cloned(),
            rooms: Vec::new(),
            selected_room_id: None,
            hot: None,
            open: false,
            closed,
            open_rect: closed,
            cell,
            columns: 1,
            rows: 1,
        }
    }

    pub fn set_rooms(
        &mut self,
        item: &mut ItemState,
        rooms: Vec<RoomPopupEntry>,
        selected_room_id: Option<i16>,
    ) {
        let changed = self.rooms != rooms || self.selected_room_id != selected_room_id;
        if !changed {
            return;
        }
        self.rooms = rooms;
        self.selected_room_id = selected_room_id;
        if self.hot.is_some_and(|i| i >= self.rooms.len()) {
            self.hot = None;
        }
        self.layout();
        if self.open {
            item.rect = self.open_rect;
        } else {
            item.rect = self.closed;
        }
        item.dirty = true;
    }

    pub const fn selected_room_id(&self) -> Option<i16> {
        self.selected_room_id
    }

    pub const fn is_open(&self) -> bool {
        self.open
    }

    pub const fn columns(&self) -> i32 {
        self.columns
    }

    pub const fn rows(&self) -> i32 {
        self.rows
    }

    pub fn rooms(&self) -> &[RoomPopupEntry] {
        &self.rooms
    }

    pub(crate) fn close(&mut self, item: &mut ItemState) {
        if self.open {
            self.open = false;
            self.hot = None;
            item.rect = self.closed;
            item.dirty = true;
        }
    }

    pub fn open_for_display(&mut self, item: &mut ItemState) {
        if !self.rooms.is_empty() {
            self.open = true;
            self.layout();
            item.rect = self.open_rect;
            item.dirty = true;
        }
    }

    fn layout(&mut self) {
        let count = self.rooms.len().max(1) as i32;
        if count <= MAX_ROWS_PER_COLUMN {
            self.columns = 1;
            self.rows = count;
        } else if count <= MAX_ROWS_PER_COLUMN * 2 {
            self.columns = 2;
            self.rows = (count + 1) / 2;
        } else {
            self.rows = MAX_ROWS_PER_COLUMN;
            self.columns = (count + MAX_ROWS_PER_COLUMN - 1) / MAX_ROWS_PER_COLUMN;
        }
        let (w, h) = self.cell;
        self.open_rect = Rect::new(
            self.closed.top,
            self.closed.left,
            self.closed.top + self.rows * h,
            self.closed.left + self.columns * w,
        );
    }

    pub fn cell_rect(&self, index: usize) -> Rect {
        let (w, h) = self.cell;
        let idx = index as i32;
        let rows = self.rows.max(1);
        let col = idx / rows;
        let row = idx % rows;
        let left = self.closed.left + col * w;
        let top = self.closed.top + row * h;
        Rect::new(top, left, top + h, left + w)
    }

    fn draw_icon(
        bitmap: &mut Bitmap32,
        art: &InterfaceArt,
        frame: i32,
        x: i32,
        y: i32,
        clip: Rect,
        transparency: u32,
    ) -> i32 {
        let count = art.frames(SEQ_ICONS) * art.views(SEQ_ICONS).max(1);
        if frame < 0 || frame >= count {
            return 0;
        }
        if let Some((src, _)) = art.bitmap(SEQ_ICONS, -1, frame) {
            copy_bitmap(bitmap, src, art.palette(), x, y, clip, transparency);
            return src.width;
        }
        0
    }

    fn icon_size(art: &InterfaceArt, frame: i32) -> Option<(i32, i32)> {
        let count = art.frames(SEQ_ICONS) * art.views(SEQ_ICONS).max(1);
        if frame < 0 || frame >= count {
            return None;
        }
        art.bitmap(SEQ_ICONS, -1, frame)
            .map(|(src, _)| (src.width, src.height))
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_cell(
        &self,
        entry: &RoomPopupEntry,
        cell: Rect,
        closed_header: bool,
        hot: bool,
        enabled: bool,
        ctx: &DrawContext<'_>,
        bitmap: &mut Bitmap32,
    ) {
        let dimmed = !enabled || (!closed_header && !entry.selectable());
        let text_trans = if dimmed { 0x8000 } else { 0 };
        let mut has_baked_art = false;
        if let Some(art) = &self.art {
            let frames = art.frames(SEQ_ART) * art.views(SEQ_ART).max(1);
            if frames > 0 {
                let raw_id = i32::from(entry.room_id.max(0));
                let frame = raw_id % frames;
                if let Some((src, _)) = art.bitmap(SEQ_ART, -1, frame) {
                    copy_bitmap(bitmap, src, art.palette(), cell.left, cell.top, cell, 0);
                    has_baked_art = raw_id < frames;
                }
            }
            if hot && !dimmed {
                if let Some((src, _)) = art.bitmap(SEQ_HIGHLIGHT, -1, 0) {
                    copy_bitmap(
                        bitmap,
                        src,
                        art.palette(),
                        cell.left,
                        cell.top,
                        cell,
                        0xa000,
                    );
                } else {
                    fill_rect(bitmap, HIGHLIGHT, cell, 0xc000);
                }
                frame_rect(
                    bitmap,
                    HIGHLIGHT,
                    Rect::new(cell.top + 1, cell.left + 1, cell.bottom - 1, cell.right - 1),
                    0,
                );
            }
        } else {
            fill_rect(bitmap, [0x2200, 0x2200, 0x2200], cell, 0);
            if hot && !dimmed {
                fill_rect(bitmap, HIGHLIGHT, cell, 0xc000);
            }
        }

        if dimmed {
            fill_rect(bitmap, BLACK, cell, 0x8000);
        }

        frame_rect(bitmap, BLACK, cell, 0);

        let right_margin = if closed_header { 20 } else { 4 };
        if !has_baked_art && let Some(family) = &self.family {
            let name_rect = Rect::new(
                cell.top + 2,
                cell.left + 6,
                cell.top + 17,
                (cell.right - right_margin).max(cell.left + 6),
            );
            font::draw_string(
                bitmap,
                name_rect,
                TextClip::SameAsRect,
                family,
                font::STYLE_PLAIN,
                &entry.name,
                WHITE,
                text_flags::SHADOW,
                text_trans,
                ctx.res.locale(),
            );
        }

        let icon_y = cell.bottom - 15;
        let mut players_x = cell.left + 6;
        let mut games_x = cell.left + 58;
        if let Some(art) = &self.art {
            let pw = Self::draw_icon(
                bitmap,
                art,
                ICON_PLAYERS,
                players_x,
                icon_y,
                cell,
                text_trans,
            );
            players_x += pw.max(14) + 2;
            let gw = Self::draw_icon(bitmap, art, ICON_GAMES, games_x, icon_y, cell, text_trans);
            games_x += gw.max(14) + 2;
        }

        if let Some(family) = &self.family {
            let players_text = entry.player_count.to_string();
            let player_color = if entry.is_full { RED } else { WHITE };
            let players_rect = Rect::new(icon_y, players_x, cell.bottom - 1, cell.left + 56);
            font::draw_string(
                bitmap,
                players_rect,
                TextClip::SameAsRect,
                family,
                font::STYLE_PLAIN,
                players_text.as_bytes(),
                player_color,
                text_flags::SHADOW | text_flags::MIDDLE,
                text_trans,
                ctx.res.locale(),
            );

            let games_text = entry.game_count.to_string();
            let games_rect = Rect::new(icon_y, games_x, cell.bottom - 1, cell.left + 114);
            font::draw_string(
                bitmap,
                games_rect,
                TextClip::SameAsRect,
                family,
                font::STYLE_PLAIN,
                games_text.as_bytes(),
                WHITE,
                text_flags::SHADOW | text_flags::MIDDLE,
                text_trans,
                ctx.res.locale(),
            );
        }

        if let Some(art) = &self.art {
            if closed_header && let Some((aw, _ah)) = Self::icon_size(art, ICON_ARROW) {
                Self::draw_icon(
                    bitmap,
                    art,
                    ICON_ARROW,
                    cell.right - aw - 2,
                    cell.top + 2,
                    cell,
                    text_trans,
                );
            }
            let mut badge_right = cell.right - 2;
            for (show, frame) in [
                (entry.supports_film_stream(), ICON_FILM_STREAM),
                (entry.room_type == ROOM_TYPE_TOURNEY, ICON_TOURNEY),
                (entry.room_type == ROOM_TYPE_RANKED, ICON_RANKED),
            ] {
                if show && let Some((bw, bh)) = Self::icon_size(art, frame) {
                    let bx = (badge_right - bw).max(cell.left + 2);
                    let by = (cell.bottom - bh - 1).max(cell.top + 1);
                    Self::draw_icon(bitmap, art, frame, bx, by, cell, text_trans);
                    badge_right = bx - 2;
                }
            }
        }
    }

    fn selected_entry(&self) -> Option<&RoomPopupEntry> {
        self.selected_room_id
            .and_then(|id| self.rooms.iter().find(|r| r.room_id == id))
            .or_else(|| self.rooms.first())
    }
}

impl ControlProc for RoomPopup {
    fn draw(&self, item: &ItemState, ctx: &DrawContext<'_>, bitmap: &mut Bitmap32) {
        let enabled = item.enabled();
        if self.open {
            for (idx, entry) in self.rooms.iter().enumerate() {
                let cell = self.cell_rect(idx);
                let is_hot = self.hot == Some(idx)
                    || (self.hot.is_none() && self.selected_room_id == Some(entry.room_id));
                self.draw_cell(entry, cell, false, is_hot, enabled, ctx, bitmap);
            }
            frame_rect(bitmap, BLACK, self.open_rect, 0);
        } else if let Some(entry) = self.selected_entry() {
            self.draw_cell(entry, self.closed, true, false, enabled, ctx, bitmap);
        } else {
            fill_rect(bitmap, BLACK, self.closed, 0x5555);
            frame_rect(bitmap, BLACK, self.closed, 0);
        }
    }

    fn click(&mut self, item: &mut ItemState, click: &Click) -> bool {
        if self.rooms.is_empty() {
            return false;
        }
        let before = self.selected_room_id;
        if click.held {
            if !self.open {
                self.open = true;
                self.layout();
                item.rect = self.open_rect;
                item.dirty = true;
            }
            let hot = if self.open_rect.contains(click.point.0, click.point.1) {
                (0..self.rooms.len())
                    .find(|&idx| self.cell_rect(idx).contains(click.point.0, click.point.1))
            } else {
                None
            };
            if hot != self.hot {
                self.hot = hot;
                item.dirty = true;
            }
        } else if self.open {
            if let Some(idx) = self.hot
                && let Some(entry) = self.rooms.get(idx)
                && entry.selectable()
            {
                self.selected_room_id = Some(entry.room_id);
            }
            self.hot = None;
            self.open = false;
            item.rect = self.closed;
            item.dirty = true;
        }
        self.selected_room_id != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_room(id: i16, full: bool, locked: bool) -> RoomPopupEntry {
        RoomPopupEntry {
            room_id: id,
            name: format!("Room {id}").into_bytes(),
            player_count: if full { 100 } else { 12 },
            max_players: 100,
            game_count: 3,
            room_type: if id == 1 { 1 } else { 0 },
            room_flags: if id == 2 { 3 } else { 0 },
            is_full: full,
            is_locked: locked,
            available: true,
        }
    }

    #[test]
    fn switches_to_two_columns_above_twelve_rooms_and_skips_full_rooms() {
        let mut res = Resources::from_source(|_, _| None);
        let mut item = ItemState {
            id: 2,
            kind: FourCC(*b"room"),
            rect: Rect::new(11, 16, 44, 234),
            flags: 0,
            pressed: false,
            dirty: false,
        };
        let mut popup = RoomPopup::new(&item, &mut res);
        let mut rooms: Vec<_> = (0..15).map(|i| sample_room(i, i == 3, i == 4)).collect();
        rooms[5].available = false;
        popup.set_rooms(&mut item, rooms, Some(0));
        assert_eq!(popup.columns(), 2);
        assert_eq!(popup.rows(), 8);

        // Press to open.
        assert!(!popup.click(
            &mut item,
            &Click {
                point: (30, 20),
                held: true,
                shift: false,
                double: false,
                now_tick: 0,
            },
        ));
        assert!(popup.is_open());

        // Hover full room (idx 3) and release: selection must not change.
        let full_rect = popup.cell_rect(3);
        let full_pt = (
            (full_rect.left + full_rect.right) / 2,
            (full_rect.top + full_rect.bottom) / 2,
        );
        popup.click(
            &mut item,
            &Click {
                point: full_pt,
                held: true,
                shift: false,
                double: false,
                now_tick: 1,
            },
        );
        assert!(!popup.click(
            &mut item,
            &Click {
                point: full_pt,
                held: false,
                shift: false,
                double: false,
                now_tick: 2,
            },
        ));
        assert_eq!(popup.selected_room_id(), Some(0));
        assert!(!popup.is_open());

        // Re-open, hover selectable room in second column (idx 10) and release.
        popup.click(
            &mut item,
            &Click {
                point: (30, 20),
                held: true,
                shift: false,
                double: false,
                now_tick: 3,
            },
        );
        let target = popup.cell_rect(10);
        let pt = (
            (target.left + target.right) / 2,
            (target.top + target.bottom) / 2,
        );
        popup.click(
            &mut item,
            &Click {
                point: pt,
                held: true,
                shift: false,
                double: false,
                now_tick: 4,
            },
        );
        assert!(popup.click(
            &mut item,
            &Click {
                point: pt,
                held: false,
                shift: false,
                double: false,
                now_tick: 5,
            },
        ));
        assert_eq!(popup.selected_room_id(), Some(10));
    }
}
