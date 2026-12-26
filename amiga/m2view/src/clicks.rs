//! Left clicks that land on the bars or the overhead map, as the client's pointer handling: a
//! bar button is tracked from press to release and gives a `HudEvent`; the map moves the view
//! (click and drag), resizes on Shift and resets its zoom on Shift+Control. Everything else
//! goes on to the selection machine. An order can be given on the map too: a click while a target
//! is asked for, a right click or an Option click goes on, with the map's point as its ground.

use mandrake_conf::controls::{HeldKeys, MythKey};
use mandrake_hud::hud::{Hud, HudEvent};

use crate::input::{BUTTON_DOWN, BUTTON_UP, Event, MOVED};
use crate::map::Map;

#[derive(Default)]
pub struct Clicks {
    map_drag: bool,
    /// The bar buttons released this frame.
    pub events: Vec<HudEvent>,
    /// Where the map was clicked or dragged to: the view's new centre.
    pub look_at: Option<(i32, i32)>,
    /// The ground under a press on the map that gives an order, for the selection's next tick (the
    /// client's `minimap_click_location`).
    pub order_at: Option<(i32, i32)>,
}

/// What decides whether a press on the bars or the map goes on as an order.
#[derive(Clone, Copy, Default)]
pub struct Orders {
    /// A left click picks the order's target (attack ground, special ability) for a selection.
    pub targeting: bool,
    /// The controls' `right_click_through_ui`.
    pub right_through_ui: bool,
}

impl Clicks {
    /// Whether `e` was taken here (and must not reach the selection machine). `buttons` are the
    /// buttons the selection machine holds now.
    pub fn route(
        &mut self,
        e: &Event,
        hud: Option<&mut Hud>,
        map: Option<&mut Map>,
        keys: &HeldKeys,
        buttons: u8,
        orders: Orders,
    ) -> bool {
        let (x, y) = (i32::from(e.x), i32::from(e.y));
        // The map is drawn from the view frame's corner, below the status bar.
        let (mx, my) = hud.as_deref().map_or((x, y), |h| {
            let vf = h.view_frame();
            (x - vf.left, y - vf.top)
        });
        match e.kind {
            MOVED => {
                if let Some(h) = hud {
                    h.moved(x, y);
                }
                if self.map_drag
                    && let Some(m) = map
                {
                    if m.mm.map.is_resizing() {
                        m.mm.map.resize_drag(my);
                    } else if let Some(p) = m.mm.map.click(mx, my, false) {
                        self.look_at = Some(p);
                    }
                }
                false
            }
            BUTTON_DOWN if e.code == 0 => {
                if buttons & 1 != 0 {
                    return false;
                }
                if let Some(h) = hud
                    && h.press(x, y)
                {
                    return true;
                }
                let Some(m) = map.filter(|m| m.mm.map.takes(mx, my)) else {
                    self.order_at = None;
                    return false;
                };
                if keys.is_down(MythKey::OPTION) {
                    self.order_at = m.mm.map.order_point(mx, my);
                    return self.order_at.is_none();
                }
                if keys.is_down(MythKey::SHIFT) {
                    if keys.is_down(MythKey::CONTROL) || buttons & 2 != 0 {
                        return m.mm.map.reset_zoom_at(mx, my);
                    }
                    self.map_drag = m.mm.map.begin_resize(mx, my);
                    return self.map_drag;
                }
                if orders.targeting {
                    self.order_at = m.mm.map.order_point(mx, my);
                    return self.order_at.is_none();
                }
                self.map_drag = true;
                if let Some(p) = m.mm.map.click(mx, my, true) {
                    self.look_at = Some(p);
                }
                true
            }
            BUTTON_DOWN if e.code == 1 => {
                let on_map = map.filter(|m| m.mm.map.takes(mx, my));
                let blocked = match on_map {
                    Some(m) => {
                        self.order_at = m.mm.map.order_point(mx, my);
                        self.order_at.is_none()
                    }
                    None => {
                        self.order_at = None;
                        hud.is_some_and(|h| h.bar_at(x, y).is_some())
                    }
                };
                blocked && !orders.right_through_ui
            }
            BUTTON_UP if e.code == 0 => {
                if let Some(h) = hud
                    && h.tracking()
                {
                    if let Some(ev) = h.release(x, y) {
                        self.events.push(ev);
                    }
                    return true;
                }
                if let Some(m) = map {
                    m.mm.map.release();
                }
                std::mem::take(&mut self.map_drag)
            }
            _ => false,
        }
    }
}
