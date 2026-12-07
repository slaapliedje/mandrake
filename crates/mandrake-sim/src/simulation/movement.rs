use crate::*;

impl Simulation {
    pub(crate) fn client_frame(&self) -> (Fixed16, Fixed16, Fixed16) {
        match self.mesh_grid {
            Some(ref g) => (
                Fixed16::from_i32(g.width as i32) / Fixed16::from_i32(2),
                Fixed16::from_i32(g.height as i32) / Fixed16::from_i32(2),
                g.cell_size,
            ),
            None => (Fixed16::ZERO, Fixed16::ZERO, Fixed16::ONE),
        }
    }

    pub fn order_move(&mut self, unit_ids: &[u32], target_world: Vec3Fixed) {
        if self.is_replay() {
            return;
        }
        let point = self.world_to_command_point(target_world);
        for &id in unit_ids {
            let Some(u) = self.units.get_mut(&id).filter(|u| u.is_alive()) else {
                continue;
            };
            let Some(m) = u.engine.as_mut() else {
                self.engine_stop.get_or_insert(engine_rng::Unmodelled::new(
                    draw_site::ORDER_WITHOUT_MOVER,
                    format!("a move order for unit {id}, which has no movement model"),
                ));
                continue;
            };
            let Some(record) = self
                .engine
                .monsters
                .iter_mut()
                .find(|e| u32::from(e.identifier as u16) == id)
            else {
                self.engine_stop.get_or_insert(engine_rng::Unmodelled::new(
                    draw_site::ORDER_WITHOUT_MOVER,
                    format!("a move order for unit {id}, which has no monster"),
                ));
                continue;
            };
            m.order(&[point], 0, record.record_flags());
            if m.is_moving(record.flags) {
                u.state = UnitState::Moving;
            }
        }
    }
}
