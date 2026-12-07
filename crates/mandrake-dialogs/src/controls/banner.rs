use std::sync::Arc;

use mandrake_tag::font::Bitmap32;
use mandrake_view::interface_bitmap::{InterfaceArt, copy_bitmap};

use super::{Click, ControlProc, DrawContext, ItemState, default_click, item_flags};

const FRAME_INTERVAL_TICKS: u64 = 3;

pub struct Banner {
    art: Option<Arc<InterfaceArt>>,
    sequence: i32,
    frame: i32,
    animated: bool,
    last_tick: u64,
    url: Option<Vec<u8>>,
}

impl Banner {
    pub const fn new() -> Self {
        Self {
            art: None,
            sequence: 0,
            frame: 0,
            animated: false,
            last_tick: 0,
            url: None,
        }
    }

    pub fn set_art(
        &mut self,
        item: &mut ItemState,
        art: Option<Arc<InterfaceArt>>,
        sequence: i32,
        frame: i32,
    ) {
        self.art = art;
        self.sequence = sequence;
        self.frame = frame;
        item.dirty = true;
    }

    pub fn set_frame(&mut self, item: &mut ItemState, frame: i32) {
        if self.frame != frame {
            self.frame = frame;
            item.dirty = true;
        }
    }

    pub fn set_animated(&mut self, item: &mut ItemState, animated: bool) {
        self.animated = animated;
        if animated {
            item.flags |= item_flags::WANTS_IDLE;
        } else {
            item.flags &= !item_flags::WANTS_IDLE;
        }
        item.dirty = true;
    }

    pub fn set_url(&mut self, url: Option<Vec<u8>>) {
        self.url = url;
    }

    pub fn url(&self) -> Option<&[u8]> {
        self.url.as_deref()
    }

    pub const fn sequence(&self) -> i32 {
        self.sequence
    }

    pub const fn frame(&self) -> i32 {
        self.frame
    }

    pub const fn animated(&self) -> bool {
        self.animated
    }
}

impl Default for Banner {
    fn default() -> Self {
        Self::new()
    }
}

impl ControlProc for Banner {
    fn draw(&self, item: &ItemState, _ctx: &DrawContext<'_>, bitmap: &mut Bitmap32) {
        let Some(art) = &self.art else {
            return;
        };
        let Some((src, _)) = art.bitmap(self.sequence, -1, self.frame) else {
            return;
        };
        let r = item.rect;
        let x = r.left + (r.width() - src.width) / 2;
        let y = r.top + (r.height() - src.height) / 2;
        let transparency = if item.enabled() { 0 } else { 0x8000 };
        copy_bitmap(bitmap, src, art.palette(), x, y, r, transparency);
    }

    fn click(&mut self, item: &mut ItemState, click: &Click) -> bool {
        default_click(item, click)
    }

    fn idle(&mut self, item: &mut ItemState, now_tick: u64) -> bool {
        if !self.animated {
            item.flags &= !item_flags::WANTS_IDLE;
            return false;
        }
        let Some(art) = &self.art else {
            return false;
        };
        let total = art.frames(self.sequence) * art.views(self.sequence).max(1);
        if total <= 1 {
            return false;
        }
        if now_tick.saturating_sub(self.last_tick) < FRAME_INTERVAL_TICKS {
            return false;
        }
        self.last_tick = now_tick;
        self.frame = (self.frame + 1) % total;
        item.dirty = true;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_common::FourCC;
    use mandrake_tag::Rect;

    #[test]
    fn animation_toggle_updates_wants_idle_flag() {
        let mut item = ItemState {
            id: 1,
            kind: FourCC(*b"bann"),
            rect: Rect::new(0, 0, 25, 116),
            flags: 0,
            pressed: false,
            dirty: false,
        };
        let mut banner = Banner::new();
        assert!(!banner.animated());
        assert_eq!(item.flags & item_flags::WANTS_IDLE, 0);
        banner.set_animated(&mut item, true);
        assert!(banner.animated());
        assert_ne!(item.flags & item_flags::WANTS_IDLE, 0);
        banner.set_animated(&mut item, false);
        assert!(!banner.animated());
        assert_eq!(item.flags & item_flags::WANTS_IDLE, 0);
    }
}
