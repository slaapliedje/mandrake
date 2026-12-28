//! `--bot`: the bot's hands. What `m2bot`'s player decides is done here as a person would: the
//! view goes to the place with a click on the overhead map, units are selected with clicks (Shift
//! adds) or the Select All key, and the order is a click on the enemy or the ground. Everything
//! goes out as raw screen events, so it passes through the same code as the real mouse and keys.

use std::collections::VecDeque;

use m2bot::player::{Order, Player, own_units, place};
use mandrake_conf::controls::{ControlAction, Controls, HeldKeys};
use mandrake_hud::minimap::OverheadMap;
use mandrake_hud::picking::Myth2World;
use mandrake_hud::selection_input::{PressTarget, SelectionWorld};
use mandrake_sim::Simulation;
use mandrake_sprites::media;
use mandrake_tag::Rect;

use crate::input::{BUTTON_DOWN, BUTTON_UP, Event, KEY_DOWN, KEY_UP, MOVED, amiga_key};
use crate::play::Scene;

const SHIFT: u8 = 0x60;
/// Looks at the same unit or place before the bot gives up on it.
const LOOKS: u32 = 4;
/// Ticks an order may take from the first click to the last.
const PATIENCE: u32 = 450;

/// What the bot sees.
pub struct Eyes<'a> {
    pub sim: &'a Simulation,
    pub scene: Scene<'a>,
    pub selected: &'a [u32],
    /// A left click picks the target of an order.
    pub targeting: bool,
    /// The view's place on the screen, where the overhead map's pixels start.
    pub frame: Rect,
    pub map: Option<&'a OverheadMap>,
    pub controls: &'a Controls,
}

pub struct Hands {
    bot: Player,
    /// The orders to give, and the one being given.
    orders: VecDeque<Order>,
    order: Option<Order>,
    since: u32,
    /// The events of the next ticks, a group a tick.
    moves: VecDeque<Vec<Event>>,
    /// The units that could not be clicked, for this order.
    hopeless: Vec<u32>,
    looks: u32,
    tried_all: bool,
    last_tick: Option<u32>,
    /// Ticks to wait before the first order.
    idle: u32,
    map_key: u32,
    /// Orders given, and those that came to nothing (the enemy died first, say).
    pub given: u32,
    pub dropped: u32,
}

fn mouse(kind: u8, (x, y): (i32, i32)) -> Event {
    Event {
        kind,
        code: 0,
        x: x as i16,
        y: y as i16,
    }
}

fn key(kind: u8, code: u8) -> Event {
    Event {
        kind,
        code,
        x: 0,
        y: 0,
    }
}

/// The key that does `action` by itself.
fn key_of(controls: &Controls, action: ControlAction) -> Option<u8> {
    let none = HeldKeys::default();
    (0..0x68).find(|&code| {
        amiga_key(code).is_some_and(|k| controls.actions_for_press(k, &none).contains(&action))
    })
}

impl Eyes<'_> {
    fn world(&self) -> Myth2World<'_> {
        let s = &self.scene;
        Myth2World::new(
            self.sim,
            s.mesh,
            s.camera,
            (s.window.1, s.window.2),
            Some((s.sprites, s.animator)),
            self.selected.to_vec(),
            s.sprites.set.scenery_objects.media.as_deref(),
            ((0, 0), media::local_time(self.sim.current_tick)),
        )
    }

    /// Where a place on the ground is in the view, and how many pixels a cell is there.
    fn in_view(&self, (x, y): (i32, i32)) -> Option<((i32, i32), f32)> {
        let s = &self.scene;
        let (col, row) = (x as f32 / 512.0, y as f32 / 512.0);
        let point = [
            f32::from(s.mesh.cell_width) * 0.5 - col,
            s.mesh.terrain_height_at(col, row),
            row - f32::from(s.mesh.cell_height) * 0.5,
        ];
        let p = s.camera.frame_projection(point, s.window.1, s.window.2)?;
        let cell = p.pixels_per_unit * 512.0;
        Some(((p.origin[0] as i32, p.origin[1] as i32), cell))
    }

    /// Whether a click at a pixel of the view is one on the world: not on the overhead map, and
    /// not at the very edge.
    fn open(&self, (x, y): (i32, i32)) -> bool {
        let (top, w, h) = self.scene.window;
        let on_map = self
            .map
            .is_some_and(|m| m.takes(x - self.frame.left, y + top as i32 - self.frame.top));
        x >= 8 && y >= 8 && x < w as i32 - 8 && y < h as i32 - 8 && !on_map
    }

    /// The pixel of the view where a click hits the unit.
    fn unit_pixel(&self, world: &mut Myth2World, id: u32) -> Option<(i32, i32)> {
        let ((x, y), cell) = self.in_view(place(self.sim, id))?;
        [(0.0, 0.5), (0.0, 0.2), (0.0, 0.9), (-0.2, 0.4), (0.2, 0.4)]
            .into_iter()
            .map(|(across, up)| (x + (cell * across) as i32, y - (cell * up) as i32))
            .filter(|&p| self.open(p))
            .find(|&(x, y)| {
                matches!(world.press_target((x as i16, y as i16)),
                    PressTarget::Unit(u) if u.id == id)
            })
    }

    /// The screen pixel of the overhead map for a place, or for the nearest one toward `from`
    /// that the map takes a click on (it may be unexplored, or scrolled out).
    fn map_pixel(&self, to: (i32, i32), from: (i32, i32)) -> Option<(i32, i32)> {
        let map = self.map?;
        (0..=16).find_map(|k| {
            let at = |a: i32, b: i32| a + (b - a) * k / 16;
            let (x, y) = map.frame_point((at(to.0, from.0), at(to.1, from.1)));
            map.order_point(x, y)?;
            Some((x + self.frame.left, y + self.frame.top))
        })
    }
}

impl Hands {
    pub fn new(bot: Player) -> Self {
        // A saved game played again goes the same way, unless the bot starts at another moment.
        let clock = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        Self {
            idle: clock.map_or(0, |t| t.subsec_millis() % 90),
            bot,
            orders: VecDeque::new(),
            order: None,
            since: 0,
            moves: VecDeque::new(),
            hopeless: Vec::new(),
            looks: 0,
            tried_all: false,
            last_tick: None,
            map_key: 0,
            given: 0,
            dropped: 0,
        }
    }

    /// A click at a screen pixel: pressed this tick, released the next, and a tick for the game
    /// (and the camera) to follow.
    fn click(&mut self, at: (i32, i32), shift: bool) {
        let mut press = vec![mouse(MOVED, at), mouse(BUTTON_DOWN, at)];
        let mut release = vec![mouse(BUTTON_UP, at)];
        if shift {
            press.insert(0, key(KEY_DOWN, SHIFT));
            release.push(key(KEY_UP, SHIFT));
        }
        self.moves.extend([press, release, Vec::new()]);
    }

    /// A box dragged from one screen pixel to another.
    fn drag(&mut self, from: (i32, i32), to: (i32, i32), shift: bool) {
        self.click(to, shift);
        let last = self.moves.len();
        // The press belongs to the other corner; two moves make it a drag.
        for e in &mut self.moves[last - 3] {
            if e.kind != KEY_DOWN {
                (e.x, e.y) = (from.0 as i16, from.1 as i16);
            }
        }
        let middle = ((from.0 + to.0) / 2, (from.1 + to.1) / 2);
        self.moves.insert(last - 2, vec![mouse(MOVED, middle)]);
        self.moves.insert(last - 1, vec![mouse(MOVED, to)]);
    }

    fn tap(&mut self, code: Option<u8>) {
        if let Some(c) = code {
            let press = vec![key(KEY_DOWN, c)];
            self.moves.extend([press, vec![key(KEY_UP, c)], Vec::new()]);
        }
    }

    /// The view to a place, through the overhead map.
    fn look(&mut self, eyes: &Eyes, to: (i32, i32), from: (i32, i32)) {
        self.looks += 1;
        if let Some(at) = eyes.map_pixel(to, from) {
            self.click(at, false);
        }
    }

    /// The view toward a place with the camera's keys, for ground the overhead map doesn't show.
    fn scroll(&mut self, eyes: &Eyes, to: (i32, i32)) {
        let (_, w, h) = eyes.scene.window;
        let action = match eyes.in_view(to) {
            None => ControlAction::MoveBackward,
            Some(((x, _), _)) if x < 40 => ControlAction::MoveLeft,
            Some(((x, _), _)) if x > w as i32 - 40 => ControlAction::MoveRight,
            Some(((_, y), _)) if y > h as i32 / 2 => ControlAction::MoveBackward,
            _ => ControlAction::MoveForward,
        };
        if let Some(c) = key_of(eyes.controls, action) {
            let held = std::iter::repeat_n(Vec::new(), 3);
            self.moves.push_back(vec![key(KEY_DOWN, c)]);
            self.moves.extend(held);
            self.moves.push_back(vec![key(KEY_UP, c)]);
        }
    }

    fn next_order(&mut self, tick: u32) {
        self.order = self.orders.pop_front();
        self.since = tick;
        self.hopeless.clear();
        (self.looks, self.tried_all) = (0, false);
    }

    fn give_up(&mut self, tick: u32) {
        self.dropped += 1;
        self.next_order(tick);
    }

    /// The events for this frame: none until the game has moved on a tick.
    pub fn act(&mut self, eyes: &Eyes) -> Vec<Event> {
        let tick = eyes.sim.current_tick;
        if self.last_tick == Some(tick) {
            return Vec::new();
        }
        self.last_tick = Some(tick);
        if self.idle > 0 {
            self.idle -= 1;
            return Vec::new();
        }
        for new in self.bot.think(eyes.sim) {
            // An order not yet given to the same units is out of date.
            self.orders
                .retain(|old| !old.units().iter().any(|u| new.units().contains(u)));
            self.orders.push_back(new);
        }
        // The larger groups first.
        self.orders
            .make_contiguous()
            .sort_by_key(|o| std::cmp::Reverse(o.units().len()));
        if self.moves.is_empty() {
            self.plan_moves(eyes, tick);
        }
        self.moves.pop_front().unwrap_or_default()
    }

    fn plan_moves(&mut self, eyes: &Eyes, tick: u32) {
        // The overhead map is how the bot looks around.
        if eyes.map.is_none_or(|m| !m.drawn()) && tick >= self.map_key {
            self.map_key = tick + 300;
            self.tap(key_of(eyes.controls, ControlAction::OverheadMap));
            return;
        }
        if self.order.is_none() {
            self.next_order(tick);
        }
        let Some(order) = self.order.clone() else {
            return;
        };
        let alive = |id: u32| eyes.sim.units.get(&id).is_some_and(|u| u.is_alive());
        let own = own_units(eyes.sim);
        let units: Vec<u32> = (order.units().iter().copied())
            .filter(|id| own.contains(id) && !self.hopeless.contains(id))
            .collect();
        let gone = matches!(order, Order::Attack { foe, .. } if !alive(foe));
        if tick > self.since + PATIENCE {
            println!("bot: gave up on {order:?}");
        }
        if units.is_empty() || gone || tick > self.since + PATIENCE {
            self.give_up(tick);
            return;
        }
        let extra = eyes.selected.iter().any(|id| !units.contains(id));
        let missing: Vec<u32> = (units.iter().copied())
            .filter(|id| !eyes.selected.contains(id))
            .collect();
        let mut world = eyes.world();
        if !missing.is_empty() || extra {
            // All of them with one key, where all are meant.
            let wanted = if extra { &units } else { &missing };
            let seen = wanted
                .iter()
                .find_map(|&id| eyes.unit_pixel(&mut world, id));
            // (The key takes the units in view.)
            if seen.is_some() && units.len() > 3 && !self.tried_all && units.len() == own.len() {
                self.tried_all = true;
                self.tap(key_of(eyes.controls, ControlAction::SelectAll));
                return;
            }
            if let Some((x, y)) = seen {
                // One of them alone first, then the others with Shift.
                self.looks = 0;
                let add = !extra && !eyes.selected.is_empty();
                self.click((x, y + eyes.scene.window.0 as i32), add);
                return;
            }
            let first = wanted[0];
            let at = place(eyes.sim, first);
            if self.looks < 2 {
                self.look(eyes, at, at);
            } else if self.looks < LOOKS
                && let Some(((x, y), cell)) = eyes.in_view(at)
                && eyes.open((x - 12, y - cell as i32))
                && eyes.open((x + 12, y + 8))
            {
                // Behind something: a click doesn't reach it, a box round it does.
                self.looks += 1;
                let add = !extra && !eyes.selected.is_empty();
                let top = eyes.scene.window.0 as i32;
                self.drag((x - 12, y - cell as i32 + top), (x + 12, y + 8 + top), add);
            } else if self.looks < 4 * LOOKS && eyes.in_view(at).is_none_or(|p| !eyes.open(p.0)) {
                // Under the overhead map, or beyond the view.
                self.looks += 1;
                self.scroll(eyes, at);
            } else {
                self.looks = 0;
                self.hopeless.push(first);
            }
            return;
        }
        // They are selected: the order itself.
        let from = place(eyes.sim, units[0]);
        let top = eyes.scene.window.0 as i32;
        match order {
            Order::Attack { foe, .. } => {
                if let Some((x, y)) = eyes.unit_pixel(&mut world, foe) {
                    self.click((x, y + top), false);
                } else if self.looks < LOOKS && world.monster_visible(foe) {
                    self.look(eyes, place(eyes.sim, foe), from);
                    return;
                } else {
                    // Not to be seen, or behind something: go there.
                    self.order = Some(Order::Walk {
                        units,
                        to: place(eyes.sim, foe),
                    });
                    self.looks = 0;
                    return;
                }
            }
            Order::Walk { to, .. } | Order::Blast { at: to, .. } => {
                let blast = match order {
                    Order::Blast { special, .. } => Some(special),
                    _ => None,
                };
                let spot = eyes.in_view(to).and_then(|((x, y), cell)| {
                    // A unit standing there would get the click.
                    let far = if blast.is_some() { 1.0 } else { 3.0 } * cell;
                    let near = far / 2.0;
                    [0.0, near, far]
                        .into_iter()
                        .flat_map(|d| [(d, 0.0), (-d, 0.0), (0.0, d), (0.0, -d)])
                        .map(|(dx, dy)| (x + dx as i32, y + dy as i32))
                        .find(|&(x, y)| {
                            eyes.open((x, y))
                                && match world.press_target((x as i16, y as i16)) {
                                    PressTarget::Ground { .. } => true,
                                    // A bridge.
                                    PressTarget::Model { .. } => blast.is_some(),
                                    _ => false,
                                }
                        })
                });
                let Some((x, y)) = spot else {
                    if self.looks < 2 {
                        self.look(eyes, to, from);
                    } else {
                        self.scroll(eyes, to);
                    }
                    return;
                };
                if let Some(special) = blast
                    && !eyes.targeting
                {
                    if special {
                        self.looks += 1;
                        if self.looks > 2 * LOOKS {
                            self.give_up(tick);
                        } else {
                            self.tap(key_of(eyes.controls, ControlAction::SpecialAbility));
                        }
                        return;
                    }
                    // Its key is held while clicking.
                    if let Some(c) = key_of(eyes.controls, ControlAction::AttackGround) {
                        self.moves.push_back(vec![key(KEY_DOWN, c)]);
                        self.click((x, y + top), false);
                        self.moves.push_back(vec![key(KEY_UP, c)]);
                    }
                } else {
                    self.click((x, y + top), false);
                }
            }
        }
        self.given += 1;
        self.next_order(tick);
    }
}
