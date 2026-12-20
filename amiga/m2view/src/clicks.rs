//! Left clicks that land on the bars or the overhead map, as the client's pointer handling: a
//! bar button is tracked from press to release and gives a `HudEvent`; the map moves the view
//! (click and drag), resizes on Shift and resets its zoom on Shift+Control. Everything else
//! goes on to the selection machine.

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
                    return false;
                };
                if keys.is_down(MythKey::OPTION) {
                    return false;
                }
                if keys.is_down(MythKey::SHIFT) {
                    if keys.is_down(MythKey::CONTROL) || buttons & 2 != 0 {
                        return m.mm.map.reset_zoom_at(mx, my);
                    }
                    self.map_drag = m.mm.map.begin_resize(mx, my);
                    return self.map_drag;
                }
                self.map_drag = true;
                if let Some(p) = m.mm.map.click(mx, my, true) {
                    self.look_at = Some(p);
                }
                true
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
