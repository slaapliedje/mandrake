//! The bot: follows the map's plan (`plan`), and without one, or once it is done, sends all it
//! commands at the nearest enemy, again and again. It gives only the commands a player's clicks
//! give, so its films are ordinary films.

use std::collections::BTreeMap;

use mandrake_hud::selection_rules::select_all_eligible;
use mandrake_sim::engine_rng::MoveClick;
use mandrake_sim::{AttackTarget, LocalAttackLocation, Simulation};

use crate::plan::{Step, Units};

/// With a plan: ticks between orders, and how near an enemy must be to be fought (world units).
const PLAN_THINK: u32 = 45;
const NEAR: i32 = 7168;
/// Ticks before the same order is given again.
const REPEAT: u32 = 450;
/// An enemy fought for this many ticks is left alone, until so many have gone by since.
const REACH: u32 = 1200;
const FORGET: u32 = 3600;

/// Ticks between orders.
const THINK: u32 = 90;
/// Without an enemy lost for this many ticks, the next target is another one, then a walk.
const PATIENCE: u32 = 1800;

pub struct Player {
    random: u32,
    /// How many targets to pass over, nearest first: grows while nothing happens.
    skip: usize,
    foes: usize,
    since: u32,
    pub orders: u32,
    plan: std::vec::IntoIter<Step>,
    step: Option<Step>,
    step_since: u32,
    /// Where the last walk went, and when it was ordered.
    walk: Option<((i32, i32), u32)>,
    /// Each unit's last target and when it was given: the same order again stops a shot.
    fights: BTreeMap<u32, (u32, u32)>,
    /// The units commanded (`only`; none: all).
    only: Units,
    /// The tick of the last decision: a frame of `m2view` may run several ticks between two.
    thought: Option<u32>,
    /// When each enemy was first fought.
    tried: BTreeMap<u32, u32>,
}

/// What the bot wants done: `m2bot` gives it to the game at once, `m2view --bot` with the mouse and
/// the keys.
#[derive(Debug, Clone, PartialEq)]
pub enum Order {
    Attack {
        units: Vec<u32>,
        foe: u32,
    },
    Walk {
        units: Vec<u32>,
        to: (i32, i32),
    },
    /// Attack the ground, with the special attack or the ordinary one.
    Blast {
        units: Vec<u32>,
        at: (i32, i32),
        special: bool,
    },
}

impl Order {
    pub fn units(&self) -> &[u32] {
        match self {
            Self::Attack { units, .. } | Self::Walk { units, .. } | Self::Blast { units, .. } => {
                units
            }
        }
    }

    /// Gives the order as the game's own click would.
    pub fn give(self, sim: &mut Simulation) {
        match self {
            Self::Attack { units, foe } => {
                sim.order_attack(&units, AttackTarget::Units(vec![foe]));
            }
            Self::Walk { units, to } => {
                let _ = sim.local_move_click(&units, MoveClick::Ground(to.0, to.1), None, false);
            }
            Self::Blast {
                units,
                at: (x, y),
                special,
            } => {
                let (flags, z) = sim.engine.local_attack_location(x, y, special);
                sim.queue_local_attack_location(LocalAttackLocation {
                    flags,
                    point: (x, y, z),
                    unit_ids: units,
                });
            }
        }
    }
}

/// A unit's id and place.
type Foe = (u32, (i32, i32));

/// The units the bot commands, and its living enemies on the map with their places.
fn sides(sim: &Simulation) -> (Vec<u32>, Vec<Foe>) {
    let w = &sim.engine;
    let team = w.local_team();
    let mut own = Vec::new();
    let mut foes = Vec::new();
    for m in &w.monsters {
        let Some(id) = m.unit_key() else { continue };
        // Off the map (not yet come, or gone), or dead.
        if m.flags & 0x4000_0000 != 0 || !sim.units.get(&id).is_some_and(|u| u.is_alive()) {
            continue;
        }
        if select_all_eligible(w, id) {
            own.push(id);
        } else if !w.teams_are_allied(team, m.team)
            && w.monster_definitions[m.definition].field_1b6 != 5
        {
            foes.push((id, m.position));
        }
    }
    (own, foes)
}

/// Where a unit is.
pub fn place(sim: &Simulation, id: u32) -> (i32, i32) {
    let i = sim.engine.monster_index_by_identifier(id as u16);
    i.map_or((0, 0), |i| sim.engine.monsters[i].position)
}

/// Far apart: the longer side plus half the shorter.
fn apart(a: (i32, i32), b: (i32, i32)) -> i32 {
    let (x, y) = ((a.0 - b.0).abs(), (a.1 - b.1).abs());
    x.max(y) + x.min(y) / 2
}

/// How many units the bot commands, and how many enemies are on the map.
pub fn census(sim: &Simulation) -> (usize, usize) {
    let (own, foes) = sides(sim);
    (own.len(), foes.len())
}

/// A unit's number, kind and place.
pub fn describe(sim: &Simulation, id: u32) -> String {
    let w = &sim.engine;
    let kind = w
        .monster_index_by_identifier(id as u16)
        .map(|i| w.monster_definitions[w.monsters[i].definition].tag);
    let (x, y) = place(sim, id);
    kind.map_or(String::new(), |k| format!("{id} {k} at {x},{y}"))
}

/// The place of the unit in the middle of those the bot commands, across and down.
pub fn middle(sim: &Simulation) -> (i32, i32) {
    let places: Vec<_> = own_units(sim).iter().map(|&id| place(sim, id)).collect();
    let mid = |mut v: Vec<i32>| {
        v.sort_unstable();
        v.get(v.len() / 2).copied().unwrap_or(0)
    };
    (
        mid(places.iter().map(|p| p.0).collect()),
        mid(places.iter().map(|p| p.1).collect()),
    )
}

/// The units the bot commands.
pub fn own_units(sim: &Simulation) -> Vec<u32> {
    sides(sim).0
}

impl Player {
    pub fn new(seed: u32, plan: Vec<Step>) -> Self {
        let mut plan = plan.into_iter();
        Self {
            step: plan.next(),
            plan,
            step_since: 0,
            walk: None,
            fights: BTreeMap::new(),
            only: [0; 12],
            thought: None,
            tried: BTreeMap::new(),
            random: seed.wrapping_mul(2_654_435_761) | 1,
            skip: 0,
            foes: usize::MAX,
            since: 0,
            orders: 0,
        }
    }

    /// Whether a multiple of `every` ticks has been reached since the last call that said so.
    fn due(&mut self, tick: u32, every: u32) -> bool {
        let due = self.thought.is_none_or(|t| t / every != tick / every);
        if due {
            self.thought = Some(tick);
        }
        due
    }

    /// The bot's own dice: never the sim's.
    fn dice(&mut self, n: usize) -> usize {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 17;
        self.random ^= self.random << 5;
        self.random as usize % n.max(1)
    }

    /// The plan's orders. False when there is no plan (left).
    fn follow_plan(&mut self, sim: &Simulation, orders: &mut Vec<Order>) -> bool {
        let Some(step) = self.step else { return false };
        if !self.due(sim.current_tick, PLAN_THINK) {
            return true;
        }
        let (mut own, foes) = sides(sim);
        if let Step::Only(units) = step {
            self.only = units;
        } else if self.only != [0; 12] {
            own.retain(|id| self.only.contains(id));
        }
        let own: Vec<Foe> = own.into_iter().map(|id| (id, place(sim, id))).collect();
        if own.is_empty() {
            // Those commanded are dead: the rest take over.
            self.only = [0; 12];
            return true;
        }
        let n = own.len() as i64;
        let sum = own.iter().fold((0, 0), |s, (_, p)| {
            (s.0 + i64::from(p.0), s.1 + i64::from(p.1))
        });
        let centre = ((sum.0 / n) as i32, (sum.1 / n) as i32);
        let alive = |id: u32| sim.units.get(&id).is_some_and(|u| u.is_alive());
        // The units to kill that are left: enemies or not.
        let marked: Vec<Foe> = match step {
            Step::Kill(ids) => ids
                .into_iter()
                .filter(|&id| id != 0 && alive(id))
                .map(|id| (id, place(sim, id)))
                .collect(),
            _ => Vec::new(),
        };
        let (to, done) = match step {
            Step::Go(at, r) | Step::March(at, r) => (at, apart(centre, at) <= r),
            Step::Clear(at, r) => (
                at,
                apart(centre, at) <= r && !foes.iter().any(|&(_, p)| apart(p, at) <= r),
            ),
            Step::Guard(id, _) if !alive(id) => (centre, true),
            Step::Guard(id, until) => {
                let at = place(sim, id);
                (at, until.is_some_and(|(to, r)| apart(at, to) <= r))
            }
            Step::Only(_) => (centre, true),
            Step::Hunt | Step::Join(_) => {
                let nearest = foes
                    .iter()
                    .filter(|(id, _)| {
                        let tried = self.tried.get(id);
                        tried.is_none_or(|&since| sim.current_tick < since + REACH)
                    })
                    .min_by_key(|&&(id, p)| (apart(centre, p), id));
                let done = match step {
                    Step::Join(id) => own.iter().any(|o| o.0 == id),
                    _ => foes.is_empty(),
                };
                (nearest.map_or(centre, |f| f.1), done)
            }
            Step::Kill(_) => {
                let nearest = marked.iter().min_by_key(|&&(id, p)| (apart(centre, p), id));
                (nearest.map_or(centre, |f| f.1), marked.is_empty())
            }
            Step::Hold(ticks) | Step::Blast(_, ticks) => {
                (centre, sim.current_tick >= self.step_since + ticks)
            }
        };
        if done {
            println!("tick {}: done {step:?}, at {centre:?}", sim.current_tick);
            (self.step, self.step_since) = (self.plan.next(), sim.current_tick);
            self.walk = None;
            return true;
        }
        // Each unit against the enemy nearest to it, if any is near the party or its charge.
        let now = sim.current_tick;
        if let Step::Blast((x, y), _) = step {
            // Ten seconds to lay the charges, then a throw every three.
            let since = now - self.step_since;
            let special = since < 300;
            if since < PLAN_THINK || !special && since % 90 < PLAN_THINK {
                self.orders += 1;
                orders.push(Order::Blast {
                    units: own.iter().map(|o| o.0).collect(),
                    at: (x, y),
                    special,
                });
            }
            return true;
        }
        // Fought for long and still there: out of reach. Leave it for a while.
        self.tried.retain(|_, &mut since| now < since + FORGET);
        let mut close = match step {
            Step::Kill(_) => marked,
            Step::March(..) => Vec::new(),
            _ => foes,
        };
        close.retain(|(id, _)| self.tried.get(id).is_none_or(|&since| now < since + REACH));
        let close: Vec<Foe> = close
            .into_iter()
            .filter(|&(_, p)| {
                own.iter().any(|&(_, o)| apart(o, p) <= NEAR)
                    || matches!(step, Step::Guard(..)) && apart(to, p) <= NEAR
            })
            .collect();
        if !close.is_empty() {
            let mut teams = BTreeMap::<u32, Vec<u32>>::new();
            for &(id, p) in &own {
                if let Some(&(foe, _)) = close.iter().min_by_key(|&&(f, q)| (apart(p, q), f)) {
                    if self
                        .fights
                        .get(&id)
                        .is_some_and(|&(f, since)| f == foe && now < since + REPEAT)
                    {
                        continue;
                    }
                    self.fights.insert(id, (foe, now));
                    self.tried.entry(foe).or_insert(now);
                    teams.entry(foe).or_default().push(id);
                }
            }
            for (foe, units) in teams {
                self.orders += 1;
                orders.push(Order::Attack { units, foe });
            }
            self.walk = None;
            return true;
        }
        self.fights.clear();
        // Not the same walk again, and no fidgeting round a charge that stands still.
        let far = own.iter().any(|&(_, p)| apart(p, to) > 2048);
        if far
            && self
                .walk
                .is_none_or(|(w, since)| apart(w, to) > 1024 || now >= since + REPEAT)
        {
            self.orders += 1;
            let units = own.iter().map(|o| o.0).collect();
            orders.push(Order::Walk { units, to });
            self.walk = Some((to, now));
        }
        true
    }

    /// The orders to give before this tick.
    pub fn think(&mut self, sim: &Simulation) -> Vec<Order> {
        let mut orders = Vec::new();
        if !self.follow_plan(sim, &mut orders) && self.due(sim.current_tick, THINK) {
            self.improvise(sim, &mut orders);
        }
        orders
    }

    /// Without a plan: all at the nearest enemy.
    fn improvise(&mut self, sim: &Simulation, orders: &mut Vec<Order>) {
        let (own, mut foes) = sides(sim);
        if own.is_empty() {
            return;
        }
        if foes.len() < self.foes {
            (self.skip, self.since) = (0, sim.current_tick);
        } else if sim.current_tick >= self.since + PATIENCE {
            self.skip += 1;
            self.since = sim.current_tick;
        }
        self.foes = foes.len();
        let (mut x, mut y) = (0i64, 0i64);
        for &id in &own {
            let p = place(sim, id);
            (x, y) = (x + i64::from(p.0), y + i64::from(p.1));
        }
        let n = own.len() as i64;
        let centre = (x / n, y / n);
        foes.sort_by_key(|&(id, p)| {
            let (dx, dy) = (i64::from(p.0) - centre.0, i64::from(p.1) - centre.1);
            (dx * dx + dy * dy, id)
        });
        self.orders += 1;
        // Every few targets passed over in vain, a walk across the map: a trigger may lie there.
        if foes.is_empty() || self.skip % 4 == 3 {
            let cells = (sim.engine.cells.width, sim.engine.cells.height);
            let to = (
                (self.dice(cells.0.max(1) as usize) as i32) << 9,
                (self.dice(cells.1.max(1) as usize) as i32) << 9,
            );
            // One walk a while, not a new place each time.
            if sim.current_tick == self.since || self.dice(8) == 0 {
                orders.push(Order::Walk { units: own, to });
            }
            return;
        }
        let target = foes[self.skip.min(foes.len() - 1)].0;
        orders.push(Order::Attack {
            units: own,
            foe: target,
        });
    }
}
