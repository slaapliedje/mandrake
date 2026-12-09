pub(crate) use mandrake_hud::pick_sim::*;
use mandrake_sim::Simulation;

pub(crate) trait PickSim {
    fn could_pick_up(&self, selection: &[u32], object: i32) -> Option<i16>;
}

impl PickSim for Simulation {
    fn could_pick_up(&self, selection: &[u32], object: i32) -> Option<i16> {
        Simulation::could_pick_up(self, selection, object)
    }
}
