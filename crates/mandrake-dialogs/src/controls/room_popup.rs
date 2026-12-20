use std::sync::Arc;

use mandrake_common::FourCC;
use mandrake_tag::Rect;
use mandrake_tag::font::{self, Bitmap32, FontFamily, RgbColor, TextClip, text_flags};
use mandrake_view::interface_bitmap::{
    InterfaceArt, copy_bitmap, placement, tile_and_bevel_rectangle,
};

use super::list::{fill_rect, frame_rect, inset};
use super::{Click, ControlProc, DrawContext, ItemState};
use crate::resources::{BAIE, Resources};

const INRG: FourCC = FourCC(*b"inrg");
const INMS: (FourCC, FourCC) = (FourCC(*b"stli"), FourCC(*b"inms"));
const SEQ_ART: i32 = 0;
const SEQ_ICONS: i32 = 1;
const SEQ_HIGHLIGHT: i32 = 2;

const ICON_PLAYERS: i32 = 0;
const ICON_GAMES: i32 = 1;
const ICON_ARROW: i32 = 2;
const ICON_RANKED: i32 = 3;
const ICON_TOURNEY: i32 = 4;
const ICON_FILM_STREAM: i32 = 5;

const BOX_SEQUENCE: i32 = 6;
const BOX_ORDER: [i32; 9] = [0, 1, 2, -1, 4, 5, 6, 7, 8];
const BEVEL_INSET: i32 = 2;

const MAX_ROWS_PER_COLUMN: i32 = 12;
const ROOM_TYPE_RANKED: i16 = 1;
const ROOM_TYPE_TOURNEY: i16 = 2;
const FILM_STREAM_MASK: u16 = 3;

const BLACK: RgbColor = [0; 3];
const WHITE: RgbColor = [0xffff; 3];
const RED: RgbColor = [0xffff, 0, 0];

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
    baie: Option<Arc<InterfaceArt>>,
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
        let baie = res.art(BAIE);
        let art = res.art_beside(INRG, INMS).or_else(|| res.art(INRG));
        let cell = art
            .as_ref()
            .and_then(|a| {
                a.bitmap(SEQ_HIGHLIGHT, -1, 0)
                    .or_else(|| a.bitmap(SEQ_ART, -1, 0))
            })
            .map_or(
                (
                    (item.rect.width() - BEVEL_INSET * 2).max(1),
                    (item.rect.height() - BEVEL_INSET * 2).max(1),
                ),
                |(b, _)| (b.width.max(1), b.height.max(1)),
            );
        let mut closed = item.rect;
        if closed.width() < cell.0 + BEVEL_INSET * 2 || closed.height() < cell.1 + BEVEL_INSET * 2 {
            closed.right = closed.left + cell.0 + BEVEL_INSET * 2;
            closed.bottom = closed.top + cell.1 + BEVEL_INSET * 2;
        }
        Self {
            baie,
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
            self.hot = Some(0);
            self.layout();
            item.rect = self.open_rect;
            item.dirty = true;
        }
    }

    fn selected_index(&self) -> usize {
        self.selected_room_id
            .and_then(|id| self.rooms.iter().position(|r| r.room_id == id))
            .unwrap_or(0)
    }

    fn room_index_at_slot(&self, slot: usize) -> usize {
        let sel = self.selected_index();
        if slot == 0 {
            sel
        } else if slot == sel {
            0
        } else {
            slot
        }
    }

    pub fn room_at_slot(&self, slot: usize) -> Option<&RoomPopupEntry> {
        self.rooms.get(self.room_index_at_slot(slot))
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
            self.closed.top + self.rows * h + BEVEL_INSET * 2,
            self.closed.left + self.columns * w + BEVEL_INSET * 2,
        );
    }

    pub fn cell_rect(&self, slot: usize) -> Rect {
        let base = if self.open {
            self.open_rect
        } else {
            self.closed
        };
        let area = inset(base, BEVEL_INSET, BEVEL_INSET);
        let (w, h) = self.cell;
        let idx = slot as i32;
        let rows = self.rows.max(1);
        let col = idx / rows;
        let row = idx % rows;
        let left = area.left + col * w;
        let top = area.top + row * h;
        Rect::new(top, left, top + h, left + w)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_icon_placed(
        bitmap: &mut Bitmap32,
        art: &InterfaceArt,
        frame: i32,
        rect: Rect,
        clip: Rect,
        flags: u32,
        offset: i32,
        transparency: u32,
    ) {
        let count = art.frames(SEQ_ICONS) * art.views(SEQ_ICONS).max(1);
        if frame < 0 || frame >= count {
            return;
        }
        let Some((src, inst)) = art.bitmap(SEQ_ICONS, -1, frame) else {
            return;
        };
        let (w, h) = (src.width, src.height);
        let mut x = if flags & placement::RIGHT != 0 {
            rect.right - w - offset
        } else if flags & placement::LEFT != 0 {
            rect.left + offset
        } else {
            rect.left + (rect.right - rect.left) / 2 - w / 2
        };
        let mut y = if flags & placement::TOP != 0 {
            rect.top + offset
        } else if flags & placement::BOTTOM != 0 {
            rect.bottom - h - offset
        } else {
            rect.top + (rect.bottom - rect.top) / 2 - h / 2
        };
        if flags & placement::REGISTRATION != 0 {
            x += w / 2 - i32::from(inst.origin.0);
            y += h / 2 - i32::from(inst.origin.1);
        }
        copy_bitmap(bitmap, src, art.palette(), x, y, clip, transparency);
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
        let is_current = self.selected_room_id == Some(entry.room_id);
        let unavailable = !closed_header && !is_current && !entry.selectable();
        let cell_trans = if !enabled || unavailable || (hot && !closed_header) {
            0x8000
        } else {
            0
        };
        let mut has_baked_art = false;
        if let Some(art) = &self.art {
            let frames = art.frames(SEQ_ART) * art.views(SEQ_ART).max(1);
            if frames > 0 {
                let raw_id = i32::from(entry.room_id.max(0));
                let frame = raw_id % frames;
                if let Some((src, _)) = art.bitmap(SEQ_ART, -1, frame) {
                    copy_bitmap(
                        bitmap,
                        src,
                        art.palette(),
                        cell.left,
                        cell.top,
                        cell,
                        cell_trans,
                    );
                    has_baked_art = true;
                }
            }
        } else {
            fill_rect(bitmap, [0x2200, 0x2200, 0x2200], cell, cell_trans);
        }

        frame_rect(bitmap, BLACK, cell, 0);

        if !has_baked_art && let Some(family) = &self.family {
            let left_margin = if closed_header { 18 } else { 6 };
            let name_rect = Rect::new(
                cell.top + 2,
                cell.left + left_margin,
                cell.bottom - 2,
                (cell.right - 70).max(cell.left + left_margin),
            );
            font::draw_string(
                bitmap,
                name_rect,
                TextClip::SameAsRect,
                family,
                font::STYLE_PLAIN,
                &entry.name,
                WHITE,
                text_flags::SHADOW | text_flags::MIDDLE,
                cell_trans,
                ctx.res.locale(),
            );
        }

        if let Some(art) = &self.art {
            let type_badge = match entry.room_type {
                ROOM_TYPE_RANKED => Some(ICON_RANKED),
                ROOM_TYPE_TOURNEY => Some(ICON_TOURNEY),
                _ => None,
            };
            if let Some(frame) = type_badge {
                Self::draw_icon_placed(
                    bitmap,
                    art,
                    frame,
                    cell,
                    cell,
                    placement::RIGHT | placement::BOTTOM,
                    0,
                    0,
                );
            }
            if entry.supports_film_stream() {
                Self::draw_icon_placed(
                    bitmap,
                    art,
                    ICON_FILM_STREAM,
                    cell,
                    cell,
                    placement::RIGHT | placement::TOP,
                    0,
                    0,
                );
            }
        }

        let players_text = entry.player_count.to_string();
        let extra_digits = (players_text.len() as i32 - 2).max(0);
        let icon_left = cell.right - 0x23 - 31 - extra_digits * 8;
        let icon_right = cell.right - 31;
        let players_icon_rect = Rect::new(cell.top + 2, icon_left, cell.top + 0x10, icon_right);
        let players_text_rect =
            Rect::new(cell.top + 2, icon_left + 15, cell.top + 0x10, icon_right);

        if let Some(art) = &self.art {
            Self::draw_icon_placed(
                bitmap,
                art,
                ICON_PLAYERS,
                players_icon_rect,
                cell,
                placement::LEFT | placement::REGISTRATION,
                0,
                cell_trans,
            );
        }

        if let Some(family) = &self.family {
            let player_color = if entry.is_full { RED } else { WHITE };
            font::draw_string(
                bitmap,
                players_text_rect,
                TextClip::Rect(cell),
                family,
                font::STYLE_PLAIN,
                players_text.as_bytes(),
                player_color,
                text_flags::SHADOW | text_flags::MIDDLE,
                cell_trans,
                ctx.res.locale(),
            );
        }

        let games_icon_rect = Rect::new(
            players_icon_rect.top + 15,
            players_icon_rect.left,
            players_icon_rect.bottom + 15,
            players_icon_rect.right,
        );
        let games_text_rect = Rect::new(
            players_text_rect.top + 15,
            players_text_rect.left,
            players_text_rect.bottom + 15,
            players_text_rect.right,
        );

        if let Some(art) = &self.art {
            Self::draw_icon_placed(
                bitmap,
                art,
                ICON_GAMES,
                games_icon_rect,
                cell,
                placement::LEFT | placement::REGISTRATION,
                0,
                cell_trans,
            );
        }

        if let Some(family) = &self.family {
            let games_text = entry.game_count.to_string();
            font::draw_string(
                bitmap,
                games_text_rect,
                TextClip::Rect(cell),
                family,
                font::STYLE_PLAIN,
                games_text.as_bytes(),
                WHITE,
                text_flags::SHADOW | text_flags::MIDDLE,
                cell_trans,
                ctx.res.locale(),
            );
        }

        if closed_header && let Some(art) = &self.art {
            let arrow_rect = Rect::new(cell.top, cell.left + 2, cell.bottom, cell.right - 10);
            Self::draw_icon_placed(
                bitmap,
                art,
                ICON_ARROW,
                arrow_rect,
                cell,
                placement::LEFT,
                0,
                0,
            );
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
        let outer = if self.open {
            self.open_rect
        } else {
            self.closed
        };
        if let Some(baie) = &self.baie {
            tile_and_bevel_rectangle(
                bitmap,
                baie,
                BOX_SEQUENCE,
                -1,
                outer,
                None,
                Some(&BOX_ORDER),
            );
        } else {
            fill_rect(bitmap, BLACK, outer, 0x5555);
            frame_rect(bitmap, BLACK, outer, 0);
        }
        if self.open {
            for slot in 0..self.rooms.len() {
                let entry = &self.rooms[self.room_index_at_slot(slot)];
                let cell = self.cell_rect(slot);
                let is_hot = self.hot == Some(slot);
                let is_current = self.selected_room_id == Some(entry.room_id);
                if is_hot && enabled && (is_current || entry.selectable()) {
                    if let Some(art) = &self.art {
                        if let Some((src, _)) = art.bitmap(SEQ_HIGHLIGHT, -1, 0) {
                            copy_bitmap(bitmap, src, art.palette(), cell.left, cell.top, cell, 0);
                        } else {
                            fill_rect(bitmap, WHITE, cell, 0);
                        }
                    } else {
                        fill_rect(bitmap, WHITE, cell, 0);
                    }
                }
                self.draw_cell(entry, cell, false, is_hot, enabled, ctx, bitmap);
            }
        } else if let Some(entry) = self.selected_entry() {
            self.draw_cell(entry, self.cell_rect(0), true, false, enabled, ctx, bitmap);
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
                (0..self.rooms.len()).find(|&slot| {
                    if !self.cell_rect(slot).contains(click.point.0, click.point.1) {
                        return false;
                    }
                    slot == 0 || self.rooms[self.room_index_at_slot(slot)].selectable()
                })
            } else {
                None
            };
            if hot != self.hot {
                self.hot = hot;
                item.dirty = true;
            }
        } else if self.open {
            if let Some(slot) = self.hot
                && slot != 0
                && let Some(entry) = self.rooms.get(self.room_index_at_slot(slot))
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

    fn make_item() -> ItemState {
        ItemState {
            id: 2,
            kind: FourCC(*b"room"),
            rect: Rect::new(11, 16, 48, 238),
            flags: 0,
            pressed: false,
            dirty: false,
        }
    }

    #[test]
    fn small_room_counts_stack_vertically_in_one_column_and_spill_above_twelve() {
        let mut res = Resources::from_source(|_, _| None);
        let mut item = make_item();
        let mut popup = RoomPopup::new(&item, &mut res);
        let rooms: Vec<_> = (0..4).map(|i| sample_room(i, false, false)).collect();
        popup.set_rooms(&mut item, rooms, Some(0));
        assert_eq!(popup.columns(), 1);
        assert_eq!(popup.rows(), 4);

        popup.open_for_display(&mut item);
        let c0 = popup.cell_rect(0);
        let c1 = popup.cell_rect(1);
        let c2 = popup.cell_rect(2);
        let c3 = popup.cell_rect(3);
        assert_eq!(c0.left, c1.left);
        assert_eq!(c1.left, c2.left);
        assert_eq!(c2.left, c3.left);
        assert!(c0.top < c1.top && c1.top < c2.top && c2.top < c3.top);

        assert_eq!(popup.room_at_slot(0).unwrap().room_id, 0);
        assert_eq!(popup.room_at_slot(1).unwrap().room_id, 1);
        assert_eq!(popup.room_at_slot(2).unwrap().room_id, 2);
        assert_eq!(popup.room_at_slot(3).unwrap().room_id, 3);

        for (count, want_cols, want_rows) in [
            (1, 1, 1),
            (4, 1, 4),
            (5, 1, 5),
            (12, 1, 12),
            (13, 2, 7),
            (24, 2, 12),
            (25, 3, 12),
        ] {
            let rooms: Vec<_> = (0..count).map(|i| sample_room(i, false, false)).collect();
            popup.set_rooms(&mut item, rooms, Some(0));
            assert_eq!(
                (popup.columns(), popup.rows()),
                (want_cols, want_rows),
                "count={count}"
            );
        }
    }

    #[test]
    fn active_room_swaps_into_slot_zero_and_skips_full_rooms() {
        let mut res = Resources::from_source(|_, _| None);
        let mut item = make_item();
        let mut popup = RoomPopup::new(&item, &mut res);
        let mut rooms: Vec<_> = (0..15).map(|i| sample_room(i, i == 3, i == 4)).collect();
        rooms[5].available = false;
        popup.set_rooms(&mut item, rooms, Some(2));
        assert_eq!(popup.columns(), 2);
        assert_eq!(popup.rows(), 8);
        assert_eq!(popup.room_at_slot(0).unwrap().room_id, 2);
        assert_eq!(popup.room_at_slot(2).unwrap().room_id, 0);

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

        // Hover full room (slot 3 -> room 3) and release: selection must not change.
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
        assert_eq!(popup.selected_room_id(), Some(2));
        assert!(!popup.is_open());

        // Re-open, hover selectable room at slot 10 (room 10) and release.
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

        // Re-open and pick slot 0 (already selected room 10): no change.
        popup.click(
            &mut item,
            &Click {
                point: (30, 20),
                held: true,
                shift: false,
                double: false,
                now_tick: 6,
            },
        );
        assert!(!popup.click(
            &mut item,
            &Click {
                point: (30, 20),
                held: false,
                shift: false,
                double: false,
                now_tick: 7,
            },
        ));
        assert_eq!(popup.selected_room_id(), Some(10));
    }

    fn synthetic_font() -> Arc<FontFamily> {
        use mandrake_tag::font::{FONT_DEFINITION_SIZE, FontTag};

        let mut data = Vec::new();
        let chars: &[u8] = b"Room 0123456789";
        for &c in chars {
            let (adv, w, h): (i16, i16, i16) = if c == b' ' { (4, 0, 0) } else { (6, 4, 6) };
            for v in [i16::from(c), adv, w, h, 0, h, 0, 0] {
                data.extend_from_slice(&v.to_be_bytes());
            }
            let n = (w * h) as usize;
            data.extend(std::iter::repeat_n(0u8, n));
            if n & 1 == 1 {
                data.push(0);
            }
        }
        let mut raw = vec![0u8; FONT_DEFINITION_SIZE];
        raw[4..6].copy_from_slice(&8i16.to_be_bytes());
        raw[6..8].copy_from_slice(&2i16.to_be_bytes());
        raw[0x0c..0x10].copy_from_slice(&(chars.len() as u32).to_be_bytes());
        raw[0x10..0x14].copy_from_slice(&(FONT_DEFINITION_SIZE as u32).to_be_bytes());
        raw[0x14..0x18].copy_from_slice(&(data.len() as u32).to_be_bytes());
        raw[0x18..0x28].fill(0xff);
        raw.extend(data);
        Arc::new(FontFamily::from_font(
            FourCC(*b"test"),
            FontTag::from_bytes(&raw).unwrap(),
        ))
    }

    fn synthetic_inrg_art(frame_count: usize, width: i32, height: i32) -> Arc<InterfaceArt> {
        use mandrake_tag::{CollectionSequence, CollectionTag, SequenceBounds};
        use mandrake_view::interface_bitmap::StoredBitmap;

        let h = CollectionTag::HEADER_SIZE;
        let inst_off: i32 = 0x300;
        let seq_off: i32 = 0x100;
        let mut raw = vec![0u8; h + inst_off as usize + frame_count * 0x40];
        raw[0x60..0x64].copy_from_slice(&(frame_count as i32).to_be_bytes());
        raw[0x70..0x74].copy_from_slice(&(frame_count as i32).to_be_bytes());
        raw[0x74..0x78].copy_from_slice(&inst_off.to_be_bytes());
        raw[0x80..0x84].copy_from_slice(&1i32.to_be_bytes());
        raw[0x84..0x88].copy_from_slice(&0i32.to_be_bytes());
        raw[h + 0x40..h + 0x44].copy_from_slice(&seq_off.to_be_bytes());
        let seq = h + seq_off as usize;
        raw[seq + 0x08..seq + 0x0a].copy_from_slice(&1i16.to_be_bytes());
        raw[seq + 0x0a..seq + 0x0c].copy_from_slice(&(frame_count as i16).to_be_bytes());
        let stride = 2 + 0x2e;
        for f in 0..frame_count {
            let slot = f as i16;
            let o = seq + 0x6e + f * stride;
            raw[o..o + 2].copy_from_slice(&slot.to_be_bytes());
            let base = h + inst_off as usize + f * 0x40;
            raw[base + 0x1c..base + 0x1e].copy_from_slice(&slot.to_be_bytes());
        }

        let palette = vec![
            [0x00, 0x00, 0x00, 0xff],
            [0x20, 0x40, 0x80, 0xff],
            [0x20, 0x80, 0x40, 0xff],
        ];
        let bitmaps: Vec<_> = (0..frame_count)
            .map(|f| {
                let idx = ((f % 2) + 1) as u8;
                Some(StoredBitmap {
                    width,
                    height,
                    pixels: vec![Some((idx, 0)); (width * height) as usize],
                    eight_bit: true,
                })
            })
            .collect();
        let coll = CollectionTag {
            bitmap_count: frame_count,
            pixels_to_world: 0,
            palette,
            frames: Vec::new(),
            sequences: vec![CollectionSequence {
                index: 0,
                name: String::new(),
                flags: 0,
                pixels_to_world: 0,
                num_views: 1,
                frames_per_view: frame_count as u16,
                ticks_per_frame: 1,
                key_frame: 0,
                loop_frame: 0,
                bitmap_indices: (0..frame_count).collect(),
                shadow_indices: Vec::new(),
                bounds: SequenceBounds::default(),
            }],
            shadow_descriptors: Vec::new(),
            color_table: Vec::new(),
            hue_changes: Vec::new(),
            sequence_instance_flags: Vec::new(),
            sequence_missing_bitmaps: Vec::new(),
        };
        Arc::new(InterfaceArt::with_bitmaps(raw, coll, bitmaps))
    }

    #[test]
    fn wrapped_room_id_does_not_overlay_fallback_name_on_baked_banner() {
        let res = Resources::from_source(|_, _| None);
        let ctx = DrawContext {
            res: &res,
            now_tick: 0,
            focused: false,
        };
        let family = synthetic_font();
        let art = synthetic_inrg_art(2, 218, 33);
        let item = make_item();

        let render = |art: Option<Arc<InterfaceArt>>, room_id: i16| -> Bitmap32 {
            let mut item = item.clone();
            let mut popup = RoomPopup {
                baie: None,
                art,
                family: Some(Arc::clone(&family)),
                rooms: Vec::new(),
                selected_room_id: None,
                hot: None,
                open: false,
                closed: item.rect,
                open_rect: item.rect,
                cell: (218, 33),
                columns: 1,
                rows: 1,
            };
            let entry = RoomPopupEntry {
                room_id,
                name: format!("Room {room_id}").into_bytes(),
                player_count: 12,
                max_players: 100,
                game_count: 3,
                room_type: 0,
                room_flags: 0,
                is_full: false,
                is_locked: false,
                available: true,
            };
            popup.set_rooms(&mut item, vec![entry], Some(room_id));
            let mut bmp = Bitmap32::new(260, 64, 0xff00_0000);
            popup.draw(&item, &ctx, &mut bmp);
            bmp
        };

        let in_range = render(Some(Arc::clone(&art)), 0);
        let wrapped = render(Some(Arc::clone(&art)), 2);
        assert_eq!(in_range.pixels, wrapped.pixels);
        assert_eq!(wrapped.get(40, 25), 0xff20_4080);

        let no_art = render(None, 2);
        let name_area_white = (22..44).any(|y| (36..120).any(|x| no_art.get(x, y) == 0xffff_ffff));
        assert!(name_area_white);
    }
}
