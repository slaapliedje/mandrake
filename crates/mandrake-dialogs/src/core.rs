use std::cell::OnceCell;
use std::sync::Arc;

use mandrake_common::FourCC;
use mandrake_session::{UiEvent, UiKey};
use mandrake_tag::font::Bitmap32;
use mandrake_tag::{DialogDefinition, DialogItem, Rect};
use mandrake_view::interface_bitmap::{
    BACKGROUND_ORDER, InterfaceArt, copy_bitmap, tile_and_bevel_rectangle,
};

use crate::controls::{Behaviour, Click, Control, DrawContext, Key, item_flags};
use crate::resources::{BAIE, Resources};
use crate::slices::{ThreeSlice, draw_three_slice};

pub mod dialog_flags {
    pub const HIDDEN: u16 = 0x02;
    pub const NO_BACKGROUND: u16 = 0x04;
    pub const CENTERED: u16 = 0x10;
    pub const NO_TAB: u16 = 0x20;
    pub const CENTERED_ACROSS: u16 = 0x100;
    pub const CENTERED_DOWN: u16 = 0x200;
    pub const MODAL: u16 = 0x18;
    pub const TRANSPARENT: u16 = 0x8000;
}

const DEFAULT_BACKGROUND: i32 = 5;
const PRESS_TICKS: i32 = 3;
const DOUBLE_CLICK_TICKS: u64 = 15;
const DOUBLE_CLICK_PIXELS: i32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit {
    pub dialog: FourCC,
    pub item: i16,
}

#[derive(Debug, Clone, Copy)]
struct Pending {
    item: i16,
    countdown: i32,
    just_pressed: bool,
}

pub struct Dialog {
    pub id: FourCC,
    flags: u16,
    bounds: Rect,
    items: Vec<Control>,
    focus: i16,
    default_item: i16,
    cancel_item: i16,
    tracking: i16,
    pending: Option<Pending>,
    background: Option<(Arc<InterfaceArt>, i32)>,
    direct_background: bool,
    opacity: u8,
    slices: Option<ThreeSlice>,
    background_drawn: Option<Vec<u32>>,
    background_draws: u32,
    visible: bool,
    dirty: bool,
    bitmap: Bitmap32,
    newest_item_first: bool,
    double_clicked_item: Option<i16>,
}

#[derive(Debug, Clone, Copy)]
struct MouseInput {
    shift: bool,
    double: bool,
    now_tick: u64,
}

#[derive(Debug, Clone, Copy, Default)]
struct Pointer {
    x: i32,
    y: i32,
    held: bool,
}

impl Dialog {
    pub fn new(def: &DialogDefinition, id: FourCC, flags: u16, res: &mut Resources) -> Self {
        let (w, h) = (def.width().max(0), def.height().max(0));
        let background = if flags & dialog_flags::NO_BACKGROUND == 0 {
            res.art(BAIE).map(|a| (a, DEFAULT_BACKGROUND))
        } else {
            None
        };
        let items = def.items.iter().map(|i| Control::new(i, res)).collect();
        let mut dialog = Self {
            id,
            flags,
            bounds: def.rect,
            items,
            focus: -1,
            default_item: -1,
            cancel_item: -1,
            tracking: -1,
            pending: None,
            background,
            direct_background: false,
            opacity: 255,
            slices: None,
            background_drawn: None,
            background_draws: 0,
            visible: flags & dialog_flags::HIDDEN == 0,
            dirty: true,
            bitmap: Bitmap32::new(w, h, 0xff00_0000),
            newest_item_first: false,
            double_clicked_item: None,
        };
        dialog.handle_tab(true);
        dialog
    }

    pub fn add_control(
        &mut self,
        kind: FourCC,
        id: i16,
        rect: Rect,
        name: &[u8],
        res: &mut Resources,
    ) {
        self.items.retain(|c| c.item.id != id);
        let item = DialogItem {
            kind,
            field_04: 0,
            id: id as u32,
            fields_08: [0; 4],
            rect,
            name: name.to_vec(),
        };
        self.items.push(Control::new(&item, res));
        self.dirty = true;
    }

    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    pub fn move_to(&mut self, left: i32, top: i32) {
        let (w, h) = (self.bounds.width(), self.bounds.height());
        self.bounds = Rect::new(top, left, top + h, left + w);
    }

    pub fn bitmap(&self) -> &Bitmap32 {
        &self.bitmap
    }

    pub fn control(&self, id: i16) -> Option<&Control> {
        self.items.iter().find(|c| c.item.id == id)
    }

    pub fn control_mut(&mut self, id: i16) -> Option<&mut Control> {
        self.items.iter_mut().find(|c| c.item.id == id)
    }

    pub fn take_double_clicked_item(&mut self) -> Option<i16> {
        self.double_clicked_item.take()
    }

    pub fn focus(&self) -> i16 {
        self.focus
    }

    pub fn is_tracking(&self) -> bool {
        self.tracking != -1
    }

    pub fn is_press_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn set_background(&mut self, art: Option<Arc<InterfaceArt>>, sequence: i32) {
        self.background = art.map(|a| (a, sequence));
        self.direct_background = false;
        self.slices = None;
        self.background_drawn = None;
        self.dirty = true;
    }

    pub fn set_background_direct(&mut self, art: Option<Arc<InterfaceArt>>, sequence: i32) {
        if let Some(a) = art.as_ref()
            && let Some((bm, _)) = a.bitmap(sequence, 0, 0)
        {
            let new_w = self.bitmap.width.max(bm.width);
            let new_h = self.bitmap.height.max(bm.height);
            if new_w != self.bitmap.width || new_h != self.bitmap.height {
                self.bounds = Rect::new(
                    self.bounds.top,
                    self.bounds.left,
                    self.bounds.top + new_h,
                    self.bounds.left + new_w,
                );
                self.bitmap = Bitmap32::new(new_w, new_h, 0xff00_0000);
            }
        }
        self.background = art.map(|a| (a, sequence));
        self.direct_background = true;
        self.slices = None;
        self.background_drawn = None;
        self.dirty = true;
    }

    pub fn set_opacity(&mut self, opacity: u8) {
        self.opacity = opacity;
    }

    pub const fn opacity(&self) -> u8 {
        self.opacity
    }

    pub fn set_panel_visible(&mut self, visible: bool) {
        if self.visible != visible {
            self.visible = visible;
            self.dirty = true;
        }
    }

    pub const fn is_panel_visible(&self) -> bool {
        self.visible
    }

    pub fn set_background_three_slice(
        &mut self,
        art: Option<Arc<InterfaceArt>>,
        sequence: i32,
        slice: ThreeSlice,
    ) {
        self.set_background(art, sequence);
        self.slices = Some(slice);
    }

    pub fn set_background_rgba(&mut self, width: u32, height: u32, rgba: &[u8]) {
        self.background = None;
        self.slices = None;
        let (dw, dh) = (
            self.bitmap.width.max(0) as usize,
            self.bitmap.height.max(0) as usize,
        );
        let mut drawn = vec![0xff00_0000u32; dw * dh];
        let (sw, sh) = (width as usize, height as usize);
        if dw > 0 && dh > 0 && sw > 0 && sh > 0 && rgba.len() >= sw * sh * 4 {
            let pack = |r: u8, g: u8, b: u8, a: u8| -> u32 {
                if a == 255 {
                    0xff00_0000 | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)
                } else {
                    let a = u32::from(a);
                    let r = (u32::from(r) * a + 127) / 255;
                    let g = (u32::from(g) * a + 127) / 255;
                    let b = (u32::from(b) * a + 127) / 255;
                    0xff00_0000 | (r << 16) | (g << 8) | b
                }
            };
            if sw == dw && sh == dh {
                let (chunks, _) = rgba.as_chunks::<4>();
                for (dst, px) in drawn.iter_mut().zip(chunks) {
                    *dst = pack(px[0], px[1], px[2], px[3]);
                }
            } else {
                for dy in 0..dh {
                    let sy = ((dy as f32 + 0.5) * sh as f32 / dh as f32 - 0.5)
                        .clamp(0.0, (sh - 1) as f32);
                    let y0 = sy.floor() as usize;
                    let y1 = (y0 + 1).min(sh - 1);
                    let fy = sy - y0 as f32;
                    for dx in 0..dw {
                        let sx = ((dx as f32 + 0.5) * sw as f32 / dw as f32 - 0.5)
                            .clamp(0.0, (sw - 1) as f32);
                        let x0 = sx.floor() as usize;
                        let x1 = (x0 + 1).min(sw - 1);
                        let fx = sx - x0 as f32;
                        let sample = |x: usize, y: usize| -> [f32; 4] {
                            let o = (y * sw + x) * 4;
                            [
                                f32::from(rgba[o]),
                                f32::from(rgba[o + 1]),
                                f32::from(rgba[o + 2]),
                                f32::from(rgba[o + 3]),
                            ]
                        };
                        let c00 = sample(x0, y0);
                        let c10 = sample(x1, y0);
                        let c01 = sample(x0, y1);
                        let c11 = sample(x1, y1);
                        let lerp = |i: usize| -> u8 {
                            let top = c00[i] + (c10[i] - c00[i]) * fx;
                            let bot = c01[i] + (c11[i] - c01[i]) * fx;
                            (top + (bot - top) * fy).round().clamp(0.0, 255.0) as u8
                        };
                        drawn[dy * dw + dx] = pack(lerp(0), lerp(1), lerp(2), lerp(3));
                    }
                }
            }
        }
        self.background_drawn = Some(drawn);
        self.background_draws += 1;
        self.dirty = true;
    }

    pub fn background_draws(&self) -> u32 {
        self.background_draws
    }

    pub fn set_default_item(&mut self, id: i16) {
        if self.default_item == id {
            return;
        }
        if self.default_item != -1
            && let Some(c) = self.control_mut(id)
        {
            c.keyboard = None;
        }
        self.default_item = id;
        self.dirty = true;
    }

    pub fn set_cancel_item(&mut self, id: i16) {
        if self.cancel_item == id {
            return;
        }
        self.cancel_item = id;
        self.dirty = true;
    }

    pub fn set_keyboard_equivalent(&mut self, id: i16, ch: char, alt: bool) {
        if let Some(c) = self.control_mut(id) {
            c.keyboard = Some((ch.to_ascii_uppercase(), alt));
        }
    }

    pub fn set_enabled(&mut self, id: i16, enabled: bool) {
        self.set_item_flag(id, item_flags::DISABLED, !enabled);
    }

    pub fn set_visible(&mut self, id: i16, visible: bool) {
        if self.set_item_flag(id, item_flags::HIDDEN, !visible) {
            self.dirty = true;
        }
    }

    fn set_item_flag(&mut self, id: i16, flag: u16, on: bool) -> bool {
        let tracked = self.tracking == id;
        let pending = self.pending.is_some_and(|p| p.item == id);
        let Some(c) = self.control_mut(id) else {
            return false;
        };
        if (c.item.flags & flag != 0) == on {
            return false;
        }
        if on {
            c.item.flags |= flag;
            if tracked || pending {
                c.item.set_pressed(false);
            }
            if let Some((item, popup)) = c.icon_popup_mut() {
                popup.close(item);
            }
            if let Some((item, popup)) = c.room_popup_mut() {
                popup.close(item);
            }
        } else {
            c.item.flags &= !flag;
        }
        c.item.dirty = true;
        if on {
            if tracked {
                self.tracking = -1;
            }
            if pending {
                self.pending = None;
            }
        }
        true
    }

    pub fn edit_text_slice(&self, id: i16) -> &[u8] {
        self.control(id)
            .and_then(Control::edit)
            .map_or(&[], crate::controls::edit::Edit::text)
    }

    pub fn set_edit_text(&mut self, id: i16, text: &[u8]) {
        if let Some((item, e)) = self.control_mut(id).and_then(Control::edit_mut) {
            e.set_text(item, text);
        }
    }

    pub fn set_static_text(&mut self, id: i16, text: &[u8]) {
        if let Some((item, t)) = self.control_mut(id).and_then(Control::static_text_mut) {
            t.set_text(item, text);
        }
    }

    pub fn set_button_caption(&mut self, id: i16, name: &[u8]) {
        if let Some((item, b)) = self.control_mut(id).and_then(Control::button_mut) {
            b.set_caption(item, name);
        }
    }

    pub fn set_button_caption_if_changed(&mut self, id: i16, name: &[u8]) {
        if let Some((item, b)) = self.control_mut(id).and_then(Control::button_mut)
            && b.caption() != name
        {
            b.set_caption(item, name);
        }
    }

    pub fn is_checked(&self, id: i16) -> bool {
        self.control(id)
            .and_then(Control::button)
            .is_some_and(|b| b.state() != 0)
    }

    pub fn set_checked(&mut self, id: i16, on: bool) {
        if let Some((item, b)) = self.control_mut(id).and_then(Control::button_mut) {
            b.set_state(item, i32::from(on));
        }
    }

    pub fn is_enabled(&self, id: i16) -> bool {
        self.control(id).is_some_and(|c| c.item.enabled())
    }

    pub fn set_enabled_if(&mut self, id: i16, enabled: bool) {
        if self
            .control(id)
            .is_some_and(|c| c.item.enabled() != enabled)
        {
            self.set_enabled(id, enabled);
        }
    }

    pub fn set_visible_if(&mut self, id: i16, visible: bool) {
        if self
            .control(id)
            .is_some_and(|c| c.item.visible() != visible)
        {
            self.set_visible(id, visible);
        }
    }

    pub fn list_mut(&mut self, id: i16) -> Option<&mut crate::controls::list::List> {
        self.control_mut(id)?.list_mut()
    }

    pub fn selected_list_value(&self, id: i16) -> Option<i32> {
        self.control(id)
            .and_then(Control::list)
            .and_then(crate::controls::list::List::selected_value)
    }

    pub fn arrow_value(&self, id: i16) -> i32 {
        self.control(id)
            .and_then(Control::double_arrow)
            .map_or(0, crate::controls::numb::DoubleArrow::value)
    }

    pub fn set_arrows(&mut self, id: i16, min: i32, max: i32, value: i32) {
        if let Some((item, a)) = self.control_mut(id).and_then(Control::double_arrow_mut) {
            a.set_value(item, min, max, value);
        }
    }

    pub fn set_list_unfocusable(&mut self, id: i16) {
        if let Some(list) = self.control_mut(id).and_then(Control::list_mut) {
            list.set_flag(crate::controls::list::list_flags::FOCUSABLE, false);
        }
        if self.focus == id {
            self.set_focus(-1);
        }
    }

    pub fn set_focus(&mut self, id: i16) {
        if self.focus == id {
            return;
        }
        let old = self.focus;
        if let Some(c) = self.control_mut(old) {
            c.focus(false);
        }
        self.focus = id;
        if let Some(c) = self.control_mut(id) {
            c.focus(true);
        }
        self.dirty = true;
    }

    pub fn handle_tab(&mut self, forward: bool) -> bool {
        let count = self.items.len() as i32;
        if count == 0 {
            return false;
        }
        let focus = self.focus;
        let at = |i: i32| (count - 1 - i) as usize;
        let current = (0..count).find(|&i| self.items[at(i)].item.id == focus);
        let (mut i, step) = match current {
            Some(i) => (i, if forward { -1 } else { 1 }),
            None => (-1, 1),
        };
        for _ in 0..count {
            i = (i + step + count) % count;
            let c = &self.items[at(i)];
            if c.can_focus() && c.item.id != -1 {
                let id = c.item.id;
                self.set_focus(id);
                return true;
            }
        }
        false
    }

    fn hit_test(&self, x: i32, y: i32) -> Option<i16> {
        let under = |c: &&Control| c.item.live() && c.item.rect.contains(x, y);
        let found = if self.newest_item_first {
            self.items.iter().rev().find(under)
        } else {
            self.items.iter().find(under)
        };
        found.map(|c| c.item.id)
    }

    fn press(&mut self, id: i16, click: &Click) {
        let Some(c) = self.control_mut(id) else {
            return;
        };
        let whole = c.click(click);
        let wants_focus = c.take_focus_request();
        let presses = c.take_press_request();
        if wants_focus {
            self.set_focus(id);
        }
        if click.double {
            self.double_clicked_item = Some(id);
        }
        if let Some(other) = presses
            && self.control(other).is_some_and(|c| c.item.live())
        {
            self.press_item(other, click.shift);
            return;
        }
        if !whole {
            return;
        }
        if let Some(p) = self.pending
            && let Some(old) = self.control_mut(p.item)
        {
            old.item.set_pressed(false);
        }
        let Some(c) = self.control_mut(id) else {
            return;
        };
        if c.item.live() {
            let single = c.item.flags & item_flags::SINGLE_STATE != 0;
            c.item.set_pressed(single);
            c.item.dirty = true;
            self.pending = Some(Pending {
                item: id,
                countdown: if single { PRESS_TICKS } else { 0 },
                just_pressed: true,
            });
        }
    }

    pub fn press_item(&mut self, id: i16, shift: bool) {
        let Some(c) = self.control(id) else { return };
        let r = c.item.rect;
        let click = Click {
            point: (r.left + r.width() / 2, r.top + r.height() / 2),
            held: false,
            shift,
            double: false,
            now_tick: 0,
        };
        self.press(id, &click);
    }

    fn run_press(&mut self, ticks: i32, hits: &mut Vec<Hit>) {
        let Some(mut p) = self.pending else { return };
        let dialog = self.id;
        let Some(c) = self.control_mut(p.item) else {
            self.pending = None;
            return;
        };
        if !c.item.live() {
            c.item.set_pressed(false);
            self.pending = None;
            return;
        }
        let flags = c.item.flags;
        let report_now = p.just_pressed && flags & item_flags::REPORT_AT_PRESS != 0;
        p.just_pressed = false;
        let mut report = report_now;
        let mut ended = false;
        if flags & (item_flags::REPORT_AT_PRESS | item_flags::HOLD_PRESS)
            == item_flags::REPORT_AT_PRESS
        {
            c.item.set_pressed(false);
            ended = true;
        } else {
            p.countdown -= ticks;
            if p.countdown >= 2 {
                c.item.set_pressed(true);
            } else if p.countdown == 1 {
                c.item.set_pressed(false);
            } else {
                ended = true;
                if flags & item_flags::REPORT_AT_PRESS == 0 {
                    c.item.set_pressed(false);
                    report = true;
                }
            }
        }
        self.pending = if ended { None } else { Some(p) };
        if report {
            hits.push(Hit {
                dialog,
                item: p.item,
            });
        }
    }

    fn press_by_key(&mut self, key: &Key) -> bool {
        let is_return = key.key == UiKey::Return;
        let is_escape = key.key == UiKey::Escape;
        let ch = key_char(key.key).map(|c| c.to_ascii_uppercase());
        let cancel_chord = ch == Some('.') && key.alt;
        for i in (0..self.items.len()).rev() {
            let c = &self.items[i];
            if !c.item.live() {
                continue;
            }
            let id = c.item.id;
            let by_equivalent = c
                .keyboard
                .is_some_and(|(k, alt)| ch == Some(k) && (!alt || key.alt));
            let by_default = id == self.default_item && is_return;
            let by_cancel = id == self.cancel_item && (cancel_chord || is_escape);
            if by_default || by_cancel || by_equivalent {
                self.press_item(id, key.shift);
                return true;
            }
        }
        false
    }

    fn key_down(&mut self, key: &Key, hits: &mut Vec<Hit>) {
        if !key.repeat && self.press_by_key(key) {
            return;
        }
        if key.key == UiKey::Tab && self.flags & dialog_flags::NO_TAB == 0 {
            self.handle_tab(!key.shift);
            return;
        }
        let (focus, dialog) = (self.focus, self.id);
        if let Some(c) = self.control_mut(focus)
            && c.item.live()
            && c.key(key)
        {
            c.item.dirty = true;
            hits.push(Hit {
                dialog,
                item: focus,
            });
        }
    }

    fn text(&mut self, ch: char, hits: &mut Vec<Hit>) {
        let (focus, dialog) = (self.focus, self.id);
        if let Some(c) = self.control_mut(focus)
            && c.item.live()
            && c.text(ch)
        {
            c.item.dirty = true;
            hits.push(Hit {
                dialog,
                item: focus,
            });
        }
    }

    fn wheel(&mut self, delta: i32, x: i32, y: i32) {
        if !self.bounds_local().contains(x, y) {
            return;
        }
        let taken = self
            .hit_test(x, y)
            .and_then(|under| self.control_mut(under))
            .is_some_and(|c| c.wheel(delta));
        if !taken {
            let focus = self.focus;
            if let Some(c) = self.control_mut(focus)
                && c.item.live()
            {
                c.wheel(delta);
            }
        }
    }

    fn mouse(&mut self, x: i32, y: i32, press: bool, held: bool, input: MouseInput) {
        if press {
            self.tracking = if self.bounds_local().contains(x, y) {
                self.hit_test(x, y).unwrap_or(-1)
            } else {
                -1
            };
        }
        if self.tracking != -1 {
            let id = self.tracking;
            let click = Click {
                point: (x, y),
                held,
                shift: input.shift,
                double: press && input.double,
                now_tick: input.now_tick,
            };
            self.press(id, &click);
            if !held {
                self.tracking = -1;
            }
        }
    }

    const fn bounds_local(&self) -> Rect {
        Rect::new(0, 0, self.bounds.height(), self.bounds.width())
    }

    fn tick(&mut self, ticks: i32, now_tick: u64, hits: &mut Vec<Hit>) {
        self.run_press(ticks, hits);
        for c in &mut self.items {
            if c.item.flags & item_flags::WANTS_IDLE != 0 && c.idle(now_tick) {
                c.item.dirty = true;
            }
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty || self.items.iter().any(|c| c.item.dirty)
    }

    pub fn redraw(&mut self, res: &Resources, now_tick: u64) {
        let _ = self.redraw_static(res, now_tick);
    }

    pub(crate) fn redraw_static(&mut self, res: &Resources, now_tick: u64) -> bool {
        let static_dirty = self.dirty
            || self
                .items
                .iter()
                .any(|c| c.item.dirty && c.prologue().is_none());
        if static_dirty {
            let (w, h) = (self.bitmap.width, self.bitmap.height);
            if let Some(drawn) = &self.background_drawn {
                self.bitmap.pixels.copy_from_slice(drawn);
            } else {
                let clear = if self.flags & dialog_flags::TRANSPARENT != 0 {
                    0x0000_0000
                } else {
                    0xff00_0000
                };
                self.bitmap.pixels.fill(clear);
                if let (Some((art, sequence)), Some(slice)) = (&self.background, &self.slices) {
                    draw_three_slice(&mut self.bitmap, art, *sequence, slice);
                } else if self.direct_background {
                    if let Some((art, sequence)) = &self.background
                        && let Some((bm, _)) = art.bitmap(*sequence, 0, 0)
                    {
                        copy_bitmap(
                            &mut self.bitmap,
                            bm,
                            art.palette(),
                            0,
                            0,
                            Rect::new(0, 0, h, w),
                            0,
                        );
                    }
                } else if let Some((art, sequence)) = &self.background {
                    tile_and_bevel_rectangle(
                        &mut self.bitmap,
                        art,
                        *sequence,
                        -1,
                        Rect::new(0, 0, h, w),
                        None,
                        Some(&BACKGROUND_ORDER),
                    );
                }
                self.background_drawn = Some(self.bitmap.pixels.clone());
                self.background_draws += 1;
            }
            let focus = self.focus;
            let ctx = |focused| DrawContext {
                res,
                now_tick,
                focused,
            };
            for c in self.items.iter().rev() {
                if c.item.visible() && c.item.id != focus && c.prologue().is_none() {
                    c.draw(&ctx(false), &mut self.bitmap);
                }
            }
            if let Some(c) = self
                .items
                .iter()
                .find(|c| c.item.id == focus && c.item.visible() && c.prologue().is_none())
            {
                c.draw(&ctx(true), &mut self.bitmap);
            }
        }
        for c in &mut self.items {
            c.item.dirty = false;
        }
        self.dirty = false;
        static_dirty
    }

    pub fn draw_prologues(&self, res: &Resources, now_tick: u64, canvas: &mut Bitmap32) {
        let focus = self.focus;
        for c in self.items.iter().rev() {
            if c.item.visible()
                && let Behaviour::Prologue(prol) = &c.behaviour
            {
                let mut item = c.item.clone();
                item.rect = Rect::new(
                    item.rect.top + self.bounds.top,
                    item.rect.left + self.bounds.left,
                    item.rect.bottom + self.bounds.top,
                    item.rect.right + self.bounds.left,
                );
                let ctx = DrawContext {
                    res,
                    now_tick,
                    focused: c.item.id == focus,
                };
                use crate::controls::ControlProc;
                prol.draw(&item, &ctx, canvas);
            }
        }
    }

    pub fn gpu_prologue(&self) -> Option<(Rect, crate::controls::prol::PrologueGpuLayer<'_>)> {
        for c in self.items.iter().rev() {
            if c.item.visible()
                && let Some(prol) = c.prologue()
                && let Some(layer) = prol.gpu_layer()
            {
                let rect = Rect::new(
                    c.item.rect.top + self.bounds.top,
                    c.item.rect.left + self.bounds.left,
                    c.item.rect.bottom + self.bounds.top,
                    c.item.rect.right + self.bounds.left,
                );
                return Some((rect, layer));
            }
        }
        None
    }

    fn place(&mut self, size: (i32, i32)) {
        let (w, h) = (self.bounds.width(), self.bounds.height());
        let centre = |screen: i32, own: i32| (screen / 2 - own / 2).max(0);
        let (across, down) = match self.flags & 0x310 {
            0 => return,
            0x100 => (true, false),
            0x200 => (false, true),
            _ => (true, true),
        };
        let (mut left, mut top) = (self.bounds.left, self.bounds.top);
        if across {
            left = centre(size.0, w);
        }
        if down {
            top = centre(size.1, h);
        }
        self.bounds = Rect::new(top, left, top + h, left + w);
    }
}

const fn key_char(key: UiKey) -> Option<char> {
    match key {
        UiKey::Char(c) => Some(c),
        UiKey::Space => Some(' '),
        UiKey::Return => Some('\r'),
        UiKey::Tab => Some('\t'),
        UiKey::Escape => Some('\u{1b}'),
        _ => None,
    }
}

#[derive(Default)]
pub struct DialogStack {
    dialogs: Vec<Dialog>,
    pointer: Pointer,
    screen: (i32, i32),
    shift_held: bool,
    now_tick: u64,
    last_press: Option<(u64, i32, i32)>,
    double_clicked: bool,
    newest_item_first: bool,
    multi_panel: bool,
}

impl DialogStack {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn tfl() -> Self {
        Self {
            newest_item_first: true,
            ..Self::default()
        }
    }

    pub const fn is_tfl(&self) -> bool {
        self.newest_item_first
    }

    pub fn m3() -> Self {
        Self {
            multi_panel: true,
            ..Self::default()
        }
    }

    pub fn push(&mut self, mut dialog: Dialog) {
        dialog.newest_item_first = self.newest_item_first;
        dialog.place(self.screen);
        self.dialogs.push(dialog);
    }

    pub fn pop(&mut self) -> Option<Dialog> {
        self.dialogs.pop()
    }

    pub fn clear(&mut self) {
        self.dialogs.clear();
        self.double_clicked = false;
    }

    pub const fn take_double_click(&mut self) -> bool {
        let double = self.double_clicked;
        self.double_clicked = false;
        double
    }

    pub fn is_empty(&self) -> bool {
        self.dialogs.is_empty()
    }

    pub fn bottom(&self) -> Option<&Dialog> {
        self.dialogs.first()
    }

    pub fn top(&self) -> Option<&Dialog> {
        self.dialogs.last()
    }

    pub fn top_mut(&mut self) -> Option<&mut Dialog> {
        self.dialogs.last_mut()
    }

    pub fn find(&self, id: FourCC) -> Option<&Dialog> {
        self.dialogs.iter().rev().find(|d| d.id == id)
    }

    pub fn find_mut(&mut self, id: FourCC) -> Option<&mut Dialog> {
        self.dialogs.iter_mut().rev().find(|d| d.id == id)
    }

    fn active_floor(&self) -> usize {
        if !self.multi_panel {
            return self.dialogs.len().saturating_sub(1);
        }
        self.dialogs
            .iter()
            .rposition(|d| d.visible && d.flags & dialog_flags::MODAL != 0)
            .unwrap_or(0)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Dialog> {
        self.dialogs.iter().filter(|d| d.visible)
    }

    pub fn place(&mut self, size: (i32, i32)) {
        self.screen = size;
        for d in &mut self.dialogs {
            d.place(size);
        }
    }

    pub fn set_shift_held(&mut self, shift: bool) {
        self.shift_held = shift;
    }

    pub const fn shift_held(&self) -> bool {
        self.shift_held
    }

    pub fn event(&mut self, event: &UiEvent, hits: &mut Vec<Hit>) {
        let pointer = &mut self.pointer;
        let mut press = false;
        let mut mouse = false;
        let mut double = false;
        match *event {
            UiEvent::PointerMoved { x, y } => {
                pointer.x = x;
                pointer.y = y;
                mouse = true;
            }
            UiEvent::Button {
                left: true,
                pressed,
            } => {
                press = pressed;
                pointer.held = pressed;
                mouse = true;
                if pressed {
                    let (now, x, y) = (self.now_tick, pointer.x, pointer.y);
                    double = self.last_press.is_some_and(|(t, px, py)| {
                        now <= t + DOUBLE_CLICK_TICKS
                            && (x - px).abs() <= DOUBLE_CLICK_PIXELS
                            && (y - py).abs() <= DOUBLE_CLICK_PIXELS
                    });
                    self.last_press = (!double).then_some((now, x, y));
                    self.double_clicked |= double;
                }
            }
            _ => {}
        }
        let pointer = *pointer;
        if !self.multi_panel {
            let Some(d) = self.dialogs.last_mut().filter(|d| d.visible) else {
                return;
            };
            if d.pending.is_some() {
                return;
            }
            let (x, y) = (pointer.x - d.bounds.left, pointer.y - d.bounds.top);
            match *event {
                UiEvent::Key {
                    key,
                    pressed: true,
                    repeat,
                    shift,
                    alt,
                } => d.key_down(
                    &Key {
                        key,
                        repeat,
                        shift,
                        alt,
                        now_tick: self.now_tick,
                    },
                    hits,
                ),
                UiEvent::Text(ch) => d.text(ch, hits),
                UiEvent::Wheel(delta) => d.wheel(delta, x, y),
                _ if mouse => {
                    let input = MouseInput {
                        shift: self.shift_held,
                        double,
                        now_tick: self.now_tick,
                    };
                    d.mouse(x, y, press, pointer.held, input);
                }
                _ => {}
            }
            return;
        }
        let floor = self.active_floor();
        if self.dialogs[floor..]
            .iter()
            .any(|d| d.visible && d.pending.is_some())
        {
            return;
        }
        match *event {
            UiEvent::Key {
                key,
                pressed: true,
                repeat,
                shift,
                alt,
            } => {
                let k = Key {
                    key,
                    repeat,
                    shift,
                    alt,
                    now_tick: self.now_tick,
                };
                if !repeat {
                    for d in self.dialogs[floor..].iter_mut().rev() {
                        if d.visible && d.press_by_key(&k) {
                            return;
                        }
                    }
                }
                let target = self.dialogs[floor..]
                    .iter()
                    .rposition(|d| d.visible && d.focus != -1)
                    .map(|rel| floor + rel)
                    .or_else(|| {
                        self.dialogs[floor..]
                            .iter()
                            .rposition(|d| d.visible)
                            .map(|rel| floor + rel)
                    });
                if let Some(idx) = target {
                    self.dialogs[idx].key_down(&k, hits);
                }
            }
            UiEvent::Text(ch) => {
                let target = self.dialogs[floor..]
                    .iter()
                    .rposition(|d| d.visible && d.focus != -1)
                    .map(|rel| floor + rel)
                    .or_else(|| {
                        self.dialogs[floor..]
                            .iter()
                            .rposition(|d| d.visible)
                            .map(|rel| floor + rel)
                    });
                if let Some(idx) = target {
                    self.dialogs[idx].text(ch, hits);
                }
            }
            UiEvent::Wheel(delta) => {
                let under = self.dialogs[floor..]
                    .iter()
                    .rposition(|d| {
                        d.visible
                            && d.bounds.contains(pointer.x, pointer.y)
                            && d.hit_test(pointer.x - d.bounds.left, pointer.y - d.bounds.top)
                                .is_some()
                    })
                    .map(|rel| floor + rel)
                    .or_else(|| {
                        self.dialogs[floor..]
                            .iter()
                            .rposition(|d| d.visible && d.focus != -1)
                            .map(|rel| floor + rel)
                    });
                if let Some(idx) = under {
                    let d = &mut self.dialogs[idx];
                    let (x, y) = (pointer.x - d.bounds.left, pointer.y - d.bounds.top);
                    d.wheel(delta, x, y);
                }
            }
            _ if mouse => {
                let tracking_idx = self.dialogs[floor..]
                    .iter()
                    .rposition(|d| d.visible && d.tracking != -1)
                    .map(|rel| floor + rel);
                let target_idx = if let Some(idx) = tracking_idx {
                    Some(idx)
                } else if press {
                    self.dialogs[floor..]
                        .iter()
                        .rposition(|d| {
                            d.visible
                                && d.bounds.contains(pointer.x, pointer.y)
                                && d.hit_test(pointer.x - d.bounds.left, pointer.y - d.bounds.top)
                                    .is_some()
                        })
                        .map(|rel| floor + rel)
                        .or_else(|| {
                            self.dialogs[floor..]
                                .iter()
                                .rposition(|d| d.visible && d.bounds.contains(pointer.x, pointer.y))
                                .map(|rel| floor + rel)
                        })
                } else {
                    None
                };
                if let Some(idx) = target_idx {
                    let input = MouseInput {
                        shift: self.shift_held,
                        double,
                        now_tick: self.now_tick,
                    };
                    let d = &mut self.dialogs[idx];
                    let (x, y) = (pointer.x - d.bounds.left, pointer.y - d.bounds.top);
                    d.mouse(x, y, press, pointer.held, input);
                }
            }
            _ => {}
        }
    }

    pub fn tick(&mut self, ticks: i32, now_tick: u64, hits: &mut Vec<Hit>) {
        self.now_tick = now_tick;
        if ticks <= 0 {
            return;
        }
        for d in self.dialogs.iter_mut().rev() {
            d.tick(ticks, now_tick, hits);
        }
        let (pointer, shift) = (self.pointer, self.shift_held);
        let floor = self.active_floor();
        if self.multi_panel {
            if let Some(d) = self.dialogs[floor..]
                .iter_mut()
                .rev()
                .find(|d| d.visible && d.pending.is_none() && d.tracking != -1)
            {
                let (x, y) = (pointer.x - d.bounds.left, pointer.y - d.bounds.top);
                let input = MouseInput {
                    shift,
                    double: false,
                    now_tick,
                };
                d.mouse(x, y, false, pointer.held, input);
            }
        } else if let Some(d) = self.dialogs.last_mut().filter(|d| d.visible)
            && d.pending.is_none()
            && d.tracking != -1
        {
            let (x, y) = (pointer.x - d.bounds.left, pointer.y - d.bounds.top);
            let input = MouseInput {
                shift,
                double: false,
                now_tick,
            };
            d.mouse(x, y, false, pointer.held, input);
        }
    }

    pub fn redraw_with_static(&mut self, res: &Resources, now_tick: u64) -> (bool, bool) {
        let mut any = false;
        let mut static_any = false;
        for d in &mut self.dialogs {
            if d.is_dirty() {
                static_any |= d.redraw_static(res, now_tick);
                any = true;
            }
        }
        (any, static_any)
    }

    pub fn redraw(&mut self, res: &Resources, now_tick: u64) -> bool {
        self.redraw_with_static(res, now_tick).0
    }
}

pub(crate) const TICKS_PER_SECOND: u64 = 30;
pub(crate) const CANVAS_BLACK: u32 = 0xff00_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BlitBlend {
    OpaqueDest,
    StraightAlpha,
}

pub(crate) struct DialogCanvasHost {
    canvas_size: (u32, u32),
    canvas: OnceCell<Bitmap32>,
    static_canvas: Bitmap32,
    window: (u32, u32),
    tick: Option<u64>,
    revision: u64,
    static_revision: u64,
    static_composed: Option<(u64, (u32, u32))>,
}

impl DialogCanvasHost {
    pub(crate) fn new(canvas_size: (u32, u32)) -> Self {
        Self {
            canvas_size,
            canvas: OnceCell::new(),
            static_canvas: Bitmap32::new(canvas_size.0 as i32, canvas_size.1 as i32, CANVAS_BLACK),
            window: canvas_size,
            tick: None,
            revision: 0,
            static_revision: 0,
            static_composed: None,
        }
    }

    pub(crate) fn canvas_size(&self) -> (u32, u32) {
        self.canvas_size
    }

    pub(crate) fn window(&self) -> (u32, u32) {
        self.window
    }

    pub(crate) fn set_window(&mut self, size: (u32, u32)) {
        self.window = size;
    }

    pub(crate) fn set_window_invalidating(&mut self, size: (u32, u32)) {
        if self.window != size {
            self.window = size;
            self.canvas.take();
        }
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn static_revision(&self) -> u64 {
        self.static_revision
    }

    pub(crate) fn static_canvas(&self) -> &Bitmap32 {
        &self.static_canvas
    }

    pub(crate) fn now_tick(&self) -> u64 {
        self.tick.unwrap_or(0)
    }

    pub(crate) fn advance_tick(&mut self, now_ms: u64) -> (u64, i32) {
        let now_tick = now_ms * TICKS_PER_SECOND / 1000;
        let ticks = now_tick.saturating_sub(self.tick.unwrap_or(now_tick)) as i32;
        self.tick = Some(now_tick);
        (now_tick, ticks)
    }

    pub(crate) fn mark_dirty(&mut self, any_dirty: bool, static_dirty: bool) {
        if any_dirty {
            self.revision += 1;
            self.canvas.take();
        }
        if static_dirty {
            self.static_revision = self.revision;
        }
    }

    pub(crate) fn invalidate_canvas(&mut self) {
        self.canvas.take();
    }

    pub(crate) fn reset(&mut self) {
        self.tick = None;
        self.revision += 1;
        self.static_revision = self.revision;
        self.canvas.take();
        self.static_composed = None;
    }

    pub(crate) fn canvas_or_init(&self, render: impl FnOnce() -> Bitmap32) -> &Bitmap32 {
        self.canvas.get_or_init(render)
    }

    #[cfg(test)]
    pub(crate) fn has_cached_canvas(&self) -> bool {
        self.canvas.get().is_some()
    }

    pub(crate) fn compose_static_with(
        &mut self,
        size: (u32, u32),
        clear: u32,
        draw: impl FnOnce(&mut Bitmap32),
    ) {
        if self.static_composed == Some((self.static_revision, size)) {
            return;
        }
        if self.static_canvas.width != size.0 as i32 || self.static_canvas.height != size.1 as i32 {
            self.static_canvas = Bitmap32::new(size.0 as i32, size.1 as i32, clear);
        } else {
            self.static_canvas.pixels.fill(clear);
        }
        draw(&mut self.static_canvas);
        self.static_composed = Some((self.static_revision, size));
    }

    pub(crate) fn compose_static(&mut self, size: (u32, u32), stack: &DialogStack) {
        self.compose_static_with(size, CANVAS_BLACK, |canvas| {
            for d in stack.iter() {
                blit(canvas, d.bounds(), d.bitmap());
            }
        });
    }

    pub(crate) fn compose_static_blended(
        &mut self,
        size: (u32, u32),
        stack: &DialogStack,
        clear: u32,
        blend: BlitBlend,
    ) {
        self.compose_static_with(size, clear, |canvas| {
            for d in stack.iter() {
                blit_blended(canvas, d.bounds(), d.bitmap(), d.opacity(), blend);
            }
        });
    }

    pub(crate) fn clone_or_compose_static(
        &self,
        size: (u32, u32),
        clear: u32,
        draw: impl FnOnce(&mut Bitmap32),
    ) -> Bitmap32 {
        if self.static_composed == Some((self.static_revision, size)) {
            self.static_canvas.clone()
        } else {
            let mut b = Bitmap32::new(size.0 as i32, size.1 as i32, clear);
            draw(&mut b);
            b
        }
    }

    pub(crate) fn prologue_scroll(stack: &DialogStack) -> Option<(Rect, f32, i32, bool)> {
        stack.iter().find_map(|d| {
            d.gpu_prologue()
                .map(|(rect, p)| (rect, p.scroll, p.strength, p.is_in_view(rect.height())))
        })
    }
}

struct BlitSpan {
    src_x: usize,
    dst_x: usize,
    width: usize,
    src_y0: usize,
    src_y1: usize,
    dst_y0: usize,
    src_stride: usize,
    dst_stride: usize,
}

fn blit_span(canvas: &Bitmap32, at: Rect, src: &Bitmap32) -> Option<BlitSpan> {
    if src.width <= 0 || src.height <= 0 || canvas.width <= 0 || canvas.height <= 0 {
        return None;
    }
    let src_stride = src.width as usize;
    let dst_stride = canvas.width as usize;
    let src_len = src_stride.checked_mul(src.height as usize)?;
    let dst_len = dst_stride.checked_mul(canvas.height as usize)?;
    if src.pixels.len() < src_len || canvas.pixels.len() < dst_len {
        return None;
    }
    let left = i64::from(at.left);
    let top = i64::from(at.top);
    let sw = i64::from(src.width);
    let sh = i64::from(src.height);
    let dw = i64::from(canvas.width);
    let dh = i64::from(canvas.height);

    let x0 = left.max(0);
    let x1 = (left + sw).min(dw);
    if x1 <= x0 {
        return None;
    }
    let y0 = (-top).max(0);
    let y1 = sh.min(dh - top);
    if y1 <= y0 {
        return None;
    }
    Some(BlitSpan {
        src_x: (x0 - left) as usize,
        dst_x: x0 as usize,
        width: (x1 - x0) as usize,
        src_y0: y0 as usize,
        src_y1: y1 as usize,
        dst_y0: (y0 + top) as usize,
        src_stride,
        dst_stride,
    })
}

pub(crate) fn blit(canvas: &mut Bitmap32, at: Rect, src: &Bitmap32) {
    let Some(span) = blit_span(canvas, at, src) else {
        return;
    };
    for (row_offset, y) in (span.src_y0..span.src_y1).enumerate() {
        let cy = span.dst_y0 + row_offset;
        let from = y * span.src_stride + span.src_x;
        let to = cy * span.dst_stride + span.dst_x;
        canvas.pixels[to..to + span.width].copy_from_slice(&src.pixels[from..from + span.width]);
    }
}

pub(crate) fn blit_blended(
    canvas: &mut Bitmap32,
    at: Rect,
    src: &Bitmap32,
    opacity: u8,
    blend: BlitBlend,
) {
    if opacity == 0 {
        return;
    }
    let Some(span) = blit_span(canvas, at, src) else {
        return;
    };
    let op = u32::from(opacity);
    for (row_offset, y) in (span.src_y0..span.src_y1).enumerate() {
        let cy = span.dst_y0 + row_offset;
        let from = y * span.src_stride + span.src_x;
        let to = cy * span.dst_stride + span.dst_x;
        let dst_row = &mut canvas.pixels[to..to + span.width];
        let src_row = &src.pixels[from..from + span.width];
        for (dst, &px) in dst_row.iter_mut().zip(src_row) {
            let pa = px >> 24;
            if pa == 0 {
                continue;
            }
            let sa = if op == 255 { pa } else { (pa * op + 127) / 255 };
            if sa == 0 {
                continue;
            }
            match blend {
                BlitBlend::OpaqueDest => {
                    if sa == 0xff {
                        *dst = px;
                    } else {
                        let inv = 255 - sa;
                        let dr = (*dst >> 16) & 0xff;
                        let dg = (*dst >> 8) & 0xff;
                        let db = *dst & 0xff;
                        let sr = (px >> 16) & 0xff;
                        let sg = (px >> 8) & 0xff;
                        let sb = px & 0xff;
                        let r = (sr * sa + dr * inv + 127) / 255;
                        let g = (sg * sa + dg * inv + 127) / 255;
                        let b = (sb * sa + db * inv + 127) / 255;
                        *dst = 0xff00_0000 | (r << 16) | (g << 8) | b;
                    }
                }
                BlitBlend::StraightAlpha => {
                    let da = *dst >> 24;
                    if sa == 255 || da == 0 {
                        *dst = (sa << 24) | (px & 0x00ff_ffff);
                    } else if da == 255 {
                        let inv = 255 - sa;
                        let dr = (*dst >> 16) & 0xff;
                        let dg = (*dst >> 8) & 0xff;
                        let db = *dst & 0xff;
                        let sr = (px >> 16) & 0xff;
                        let sg = (px >> 8) & 0xff;
                        let sb = px & 0xff;
                        let r = (sr * sa + dr * inv + 127) / 255;
                        let g = (sg * sa + dg * inv + 127) / 255;
                        let b = (sb * sa + db * inv + 127) / 255;
                        *dst = 0xff00_0000 | (r << 16) | (g << 8) | b;
                    } else {
                        let inv = 255 - sa;
                        let da_inv = da * inv;
                        let out_a = (sa + (da_inv + 127) / 255).min(255);
                        let denom = out_a * 255;
                        let half = denom / 2;
                        let dr = (*dst >> 16) & 0xff;
                        let dg = (*dst >> 8) & 0xff;
                        let db = *dst & 0xff;
                        let sr = (px >> 16) & 0xff;
                        let sg = (px >> 8) & 0xff;
                        let sb = px & 0xff;
                        let r = ((sr * sa * 255 + dr * da_inv + half) / denom).min(255);
                        let g = ((sg * sa * 255 + dg * da_inv + half) / denom).min(255);
                        let b = ((sb * sa * 255 + db * da_inv + half) / denom).min(255);
                        *dst = (out_a << 24) | (r << 16) | (g << 8) | b;
                    }
                }
            }
        }
    }
}

pub(crate) fn blit_alpha_opacity(canvas: &mut Bitmap32, at: Rect, src: &Bitmap32, opacity: u8) {
    blit_blended(canvas, at, src, opacity, BlitBlend::OpaqueDest);
}

#[cfg(test)]
pub(crate) fn blit_straight_alpha_opacity(
    canvas: &mut Bitmap32,
    at: Rect,
    src: &Bitmap32,
    opacity: u8,
) {
    blit_blended(canvas, at, src, opacity, BlitBlend::StraightAlpha);
}

pub(crate) fn format_one(format: &[u8], arg: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(format.len() + arg.len());
    let mut i = 0;
    let mut used = false;
    while i < format.len() {
        if format[i] == b'%' && i + 1 < format.len() {
            match format[i + 1] {
                b'%' => {
                    out.push(b'%');
                    i += 2;
                    continue;
                }
                b's' | b'd' if !used => {
                    out.extend_from_slice(arg);
                    used = true;
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        out.push(format[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod hit_tests {
    use super::*;
    use mandrake_tag::TagLookup;

    fn item(kind: &[u8; 4], id: u32, rect: Rect) -> DialogItem {
        DialogItem {
            kind: FourCC(*kind),
            field_04: 0,
            id,
            fields_08: [0; 4],
            rect,
            name: Vec::new(),
        }
    }

    #[test]
    fn in_tfl_a_later_item_takes_a_click_over_an_earlier_one_it_overlaps() {
        let mut res = Resources::new(TagLookup::empty());
        let def = DialogDefinition {
            version: 1,
            rect: Rect::new(0, 0, 480, 640),
            items: vec![
                item(b"bitm", 1, Rect::new(0, 0, 480, 640)),
                item(b"butt", 3, Rect::new(280, 160, 300, 380)),
            ],
        };
        let click = |mut stack: DialogStack, res: &mut Resources| {
            stack.push(Dialog::new(&def, FourCC(*b"main"), 0, res));
            let mut hits = Vec::new();
            for event in [
                UiEvent::PointerMoved { x: 256, y: 288 },
                UiEvent::Button {
                    left: true,
                    pressed: true,
                },
                UiEvent::Button {
                    left: true,
                    pressed: false,
                },
            ] {
                stack.event(&event, &mut hits);
            }
            for t in 1..=10 {
                stack.tick(1, t, &mut hits);
            }
            hits.iter().map(|h| h.item).collect::<Vec<i16>>()
        };
        assert_eq!(
            click(DialogStack::tfl(), &mut res),
            [3],
            "TFL: the button, not the background under it"
        );
        assert_eq!(click(DialogStack::new(), &mut res), [1], "Myth II");
    }

    #[test]
    fn blit_clips_negative_and_overflowing_rects() {
        let mut dst = Bitmap32::new(4, 4, 0);
        let src = Bitmap32::new(4, 4, 0xffff_0000);
        blit(&mut dst, Rect::new(-2, -2, 2, 2), &src);
        assert_eq!(dst.get(0, 0), 0xffff_0000);
        assert_eq!(dst.get(1, 1), 0xffff_0000);
        assert_eq!(dst.get(2, 2), 0);
        let mut dst2 = Bitmap32::new(4, 4, 0);
        blit(&mut dst2, Rect::new(3, 3, 7, 7), &src);
        assert_eq!(dst2.get(3, 3), 0xffff_0000);
        assert_eq!(dst2.get(2, 2), 0);
        blit(&mut dst2, Rect::new(10, 10, 14, 14), &src);
        blit(&mut dst2, Rect::new(-10, -10, -6, -6), &src);
    }

    #[test]
    fn disabling_item_clears_pending_press_and_blocks_focused_input() {
        let mut res = Resources::new(TagLookup::empty());
        let def = DialogDefinition {
            version: 1,
            rect: Rect::new(0, 0, 200, 200),
            items: vec![
                item(b"butt", 1, Rect::new(10, 10, 30, 80)),
                item(b"edit", 2, Rect::new(40, 10, 60, 120)),
            ],
        };
        let mut dialog = Dialog::new(&def, FourCC(*b"test"), 0, &mut res);
        dialog.control_mut(1).unwrap().item.flags |= item_flags::SINGLE_STATE;
        dialog.press_item(1, false);
        assert!(dialog.is_press_pending());
        dialog.set_enabled(1, false);
        assert!(!dialog.is_press_pending());
        let mut hits = Vec::new();
        for t in 1..=5 {
            dialog.tick(1, t, &mut hits);
        }
        assert!(hits.is_empty());

        dialog.set_focus(2);
        dialog.set_enabled(2, false);
        dialog.text('a', &mut hits);
        dialog.key_down(
            &Key {
                key: UiKey::Backspace,
                repeat: false,
                shift: false,
                alt: false,
                now_tick: 1,
            },
            &mut hits,
        );
        assert!(dialog.edit_text_slice(2).is_empty());
        assert!(hits.is_empty());
    }

    #[test]
    fn unchanged_default_cancel_and_visibility_do_not_dirty_dialog() {
        let mut res = Resources::new(TagLookup::empty());
        let def = DialogDefinition {
            version: 1,
            rect: Rect::new(0, 0, 100, 100),
            items: vec![
                item(b"butt", 1, Rect::new(10, 10, 30, 80)),
                item(b"butt", 2, Rect::new(40, 10, 60, 80)),
            ],
        };
        let mut dialog = Dialog::new(&def, FourCC(*b"test"), 0, &mut res);
        dialog.set_default_item(1);
        dialog.set_cancel_item(2);
        dialog.redraw(&res, 0);
        assert!(!dialog.is_dirty());
        dialog.set_default_item(1);
        dialog.set_cancel_item(2);
        dialog.set_visible(1, true);
        assert!(!dialog.is_dirty());
    }

    #[test]
    fn wheel_over_dialog_background_falls_back_to_focus() {
        let mut res = Resources::new(TagLookup::empty());
        let def = DialogDefinition {
            version: 1,
            rect: Rect::new(0, 0, 200, 200),
            items: vec![item(b"list", 1, Rect::new(10, 10, 50, 100))],
        };
        let mut dialog = Dialog::new(&def, FourCC(*b"test"), 0, &mut res);
        if let Some(list) = dialog.list_mut(1) {
            for i in 0..20 {
                list.add_row(b"row", i, true);
            }
        }
        dialog.set_focus(1);
        dialog.redraw(&res, 0);
        assert!(!dialog.is_dirty());
        dialog.wheel(-1, 150, 150);
        assert!(dialog.is_dirty());
    }

    #[test]
    fn set_background_rgba_draws_exact_and_scaled_and_blends_alpha() {
        let mut res = Resources::new(TagLookup::empty());
        let def = DialogDefinition {
            version: 1,
            rect: Rect::new(0, 0, 2, 2),
            items: Vec::new(),
        };
        let mut dialog = Dialog::new(
            &def,
            FourCC(*b"insu"),
            dialog_flags::NO_BACKGROUND,
            &mut res,
        );
        let rgba_2x2 = [
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 200, 100, 50, 128,
        ];
        dialog.set_background_rgba(2, 2, &rgba_2x2);
        assert_eq!(dialog.background_draws(), 1);
        dialog.redraw(&res, 0);
        assert_eq!(dialog.bitmap().get(0, 0), 0xffff_0000);
        assert_eq!(dialog.bitmap().get(1, 0), 0xff00_ff00);
        assert_eq!(dialog.bitmap().get(0, 1), 0xff00_00ff);
        let blended = dialog.bitmap().get(1, 1);
        assert_eq!(blended >> 24, 0xff);
        assert!(((blended >> 16) & 0xff) >= 99 && ((blended >> 16) & 0xff) <= 101);

        let rgba_1x1 = [0x12, 0x34, 0x56, 255];
        dialog.set_background_rgba(1, 1, &rgba_1x1);
        assert_eq!(dialog.background_draws(), 2);
        dialog.redraw(&res, 0);
        for y in 0..2 {
            for x in 0..2 {
                assert_eq!(dialog.bitmap().get(x, y), 0xff12_3456);
            }
        }
    }

    #[test]
    fn blitters_guard_extreme_coords_overflows_and_truncated_buffers() {
        let mut canvas = Bitmap32::new(4, 4, 0xff10_2030);
        let src = Bitmap32::new(2, 2, 0x80ff_0000);

        let extreme_rects = [
            Rect::new(i32::MIN, i32::MIN, i32::MIN, i32::MIN),
            Rect::new(i32::MAX, i32::MAX, i32::MAX, i32::MAX),
            Rect::new(i32::MIN, 0, 0, 2),
            Rect::new(0, i32::MIN, 2, 0),
            Rect::new(i32::MAX - 1, i32::MAX - 1, i32::MAX, i32::MAX),
            Rect::new(-100, -100, -98, -98),
            Rect::new(4, 0, 6, 2),
            Rect::new(0, 4, 2, 6),
        ];
        for rect in extreme_rects {
            blit(&mut canvas, rect, &src);
            blit_alpha_opacity(&mut canvas, rect, &src, 200);
            blit_straight_alpha_opacity(&mut canvas, rect, &src, 200);
        }
        assert!(canvas.pixels.iter().all(|&p| p == 0xff10_2030));

        let truncated_src = Bitmap32 {
            width: 4,
            height: 4,
            pixels: vec![0xffff_ffff; 3],
        };
        let overflow_src = Bitmap32 {
            width: i32::MAX,
            height: i32::MAX,
            pixels: vec![0xffff_ffff; 1],
        };
        let zero_src = Bitmap32 {
            width: 0,
            height: 2,
            pixels: Vec::new(),
        };
        let neg_src = Bitmap32 {
            width: -2,
            height: 2,
            pixels: vec![0xffff_ffff; 4],
        };
        for bad in [&truncated_src, &overflow_src, &zero_src, &neg_src] {
            blit(&mut canvas, Rect::new(0, 0, 4, 4), bad);
            blit_alpha_opacity(&mut canvas, Rect::new(0, 0, 4, 4), bad, 255);
            blit_straight_alpha_opacity(&mut canvas, Rect::new(0, 0, 4, 4), bad, 255);
        }
        assert!(canvas.pixels.iter().all(|&p| p == 0xff10_2030));

        let mut truncated_dst = Bitmap32 {
            width: 4,
            height: 4,
            pixels: vec![0xff00_0000; 2],
        };
        blit(&mut truncated_dst, Rect::new(0, 0, 2, 2), &src);
        blit_alpha_opacity(&mut truncated_dst, Rect::new(0, 0, 2, 2), &src, 255);
        blit_straight_alpha_opacity(&mut truncated_dst, Rect::new(0, 0, 2, 2), &src, 255);
        assert_eq!(truncated_dst.pixels, [0xff00_0000; 2]);
    }

    #[test]
    fn blit_blended_matches_opaque_and_straight_alpha_math() {
        let src = Bitmap32::new(2, 2, 0x80c8_6432);

        let mut opaque_dst = Bitmap32::new(2, 2, 0xff00_0000);
        blit_alpha_opacity(&mut opaque_dst, Rect::new(0, 0, 2, 2), &src, 0);
        assert!(opaque_dst.pixels.iter().all(|&p| p == 0xff00_0000));
        blit_alpha_opacity(&mut opaque_dst, Rect::new(0, 0, 2, 2), &src, 255);
        for &px in &opaque_dst.pixels {
            assert_eq!(px >> 24, 0xff);
            assert_eq!((px >> 16) & 0xff, (0xc8 * 0x80 + 127) / 255);
            assert_eq!((px >> 8) & 0xff, (0x64 * 0x80 + 127) / 255);
            assert_eq!(px & 0xff, (0x32 * 0x80 + 127) / 255);
        }

        let mut straight_dst = Bitmap32::new(2, 2, 0x0000_0000);
        blit_straight_alpha_opacity(&mut straight_dst, Rect::new(0, 0, 2, 2), &src, 255);
        assert!(straight_dst.pixels.iter().all(|&p| p == 0x80c8_6432));

        let overlay = Bitmap32::new(2, 2, 0x8000_ff00);
        blit_straight_alpha_opacity(&mut straight_dst, Rect::new(0, 0, 2, 2), &overlay, 255);
        for &px in &straight_dst.pixels {
            let out_a = px >> 24;
            assert!(out_a > 0x80 && out_a < 0xff, "unexpected alpha {out_a:#x}");
            assert!(((px >> 8) & 0xff) > 0x64);
        }
    }

    #[test]
    fn dialog_canvas_host_tracks_revisions_ticks_and_static_cache() {
        let mut host = DialogCanvasHost::new((8, 6));
        assert_eq!(host.canvas_size(), (8, 6));
        assert_eq!(host.window(), (8, 6));
        assert_eq!(host.revision(), 0);
        assert_eq!(host.static_revision(), 0);
        assert_eq!(host.advance_tick(100), (3, 0));
        assert_eq!(host.advance_tick(200), (6, 3));
        assert_eq!(host.now_tick(), 6);

        let _ = host.canvas_or_init(|| Bitmap32::new(8, 6, 0xff11_2233));
        assert!(host.has_cached_canvas());
        host.set_window_invalidating((16, 12));
        assert!(!host.has_cached_canvas());
        assert_eq!(host.window(), (16, 12));

        let mut draws = 0;
        host.compose_static_with((8, 6), CANVAS_BLACK, |_| draws += 1);
        host.compose_static_with((8, 6), CANVAS_BLACK, |_| draws += 1);
        assert_eq!(draws, 1);

        host.mark_dirty(true, false);
        assert_eq!(host.revision(), 1);
        assert_eq!(host.static_revision(), 0);
        host.compose_static_with((8, 6), CANVAS_BLACK, |_| draws += 1);
        assert_eq!(draws, 1);

        host.mark_dirty(true, true);
        assert_eq!(host.revision(), 2);
        assert_eq!(host.static_revision(), 2);
        host.compose_static_with((10, 8), CANVAS_BLACK, |_| draws += 1);
        assert_eq!(draws, 2);
        assert_eq!(
            (host.static_canvas().width, host.static_canvas().height),
            (10, 8)
        );

        let _ = host.canvas_or_init(|| Bitmap32::new(10, 8, 0xff22_3344));
        assert!(host.has_cached_canvas());
        let rev_before_reset = host.revision();
        let static_rev_before_reset = host.static_revision();
        host.reset();
        assert_eq!(host.now_tick(), 0);
        assert!(!host.has_cached_canvas());
        assert!(host.revision() > rev_before_reset);
        assert_eq!(host.static_revision(), host.revision());
        assert!(host.static_revision() > static_rev_before_reset);
        host.compose_static_with((10, 8), CANVAS_BLACK, |_| draws += 1);
        assert_eq!(draws, 3);
    }
}
