//! The bot: sends all it commands at the nearest enemy, again and again. It gives only the
//! commands a player's clicks give, so its films are ordinary films.

use mandrake_hud::selection_rules::select_all_eligible;
use mandrake_sim::engine_rng::MoveClick;
use mandrake_sim::{AttackTarget, Simulation};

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

/// How many units the bot commands, and how many enemies are on the map.
pub fn census(sim: &Simulation) -> (usize, usize) {
    let (own, foes) = sides(sim);
    (own.len(), foes.len())
}

impl Player {
    pub fn new(seed: u32) -> Self {
        Self {
            random: seed.wrapping_mul(2_654_435_761) | 1,
            skip: 0,
            foes: usize::MAX,
            since: 0,
            orders: 0,
        }
    }

    /// The bot's own dice: never the sim's.
    fn dice(&mut self, n: usize) -> usize {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 17;
        self.random ^= self.random << 5;
        self.random as usize % n.max(1)
    }

    /// Before each tick.
    pub fn think(&mut self, sim: &mut Simulation) {
        if !sim.current_tick.is_multiple_of(THINK) {
            return;
        }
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
        let at = |id: u32| {
            let i = sim.engine.monster_index_by_identifier(id as u16);
            i.map_or((0, 0), |i| sim.engine.monsters[i].position)
        };
        let (mut x, mut y) = (0i64, 0i64);
        for &id in &own {
            let p = at(id);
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
                let _ = sim.local_move_click(&own, MoveClick::Ground(to.0, to.1), None, false);
            }
            return;
        }
        let target = foes[self.skip.min(foes.len() - 1)].0;
        sim.order_attack(&own, AttackTarget::Units(vec![target]));
    }
}
