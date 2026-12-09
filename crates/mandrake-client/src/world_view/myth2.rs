pub(crate) use mandrake_sprites::drawn_world::*;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media;
    use mandrake_common::FourCC;
    use mandrake_sim::Simulation;

    #[test]
    fn observer_underwater_game_passes_minus_one_local_team() {
        let mut sim = Simulation::command_line_game(1);
        sim.engine.mode = 1;
        sim.engine.local_player = -1;
        let ug = underwater_game(&sim);
        assert_eq!(ug.mode, 1);
        assert_eq!(ug.local_team, -1);
        assert_eq!(ug.monster(2, 0), media::UnderwaterVisibility::Visible);
    }

    #[test]
    fn morphed_unit_view_uses_morphed_archetype_colour_row_and_permutation() {
        let mut sim = Simulation::command_line_game(1);
        let orig = FourCC(*b"m&7v");
        let morphed = FourCC(*b"m&7u");
        let id = sim.spawn_unit_with_id(10001, orig, 0, mandrake_math::Vec3Fixed::ZERO);
        let mut obj = mandrake_sim::engine_rng::EngineObject::new(0, FourCC(*b"MMCr"));
        obj.permutation = 0;
        let mut mon = mandrake_sim::engine_rng::EngineMonster {
            index: 0,
            identifier: 10001,
            first_draw: 0,
            definition: 0,
            object: obj,
            mode: 1,
            anim_state: 0x1a,
            speed: 19,
            position: (0, 0),
            flags: 0,
            flags_8: 0x1000_0000,
            neighbours: 0,
            impassable: 0,
            ambient: None,
            unmodelled: None,
            mirrored: false,
            team: 0,
            owner: 0,
            facing: 0,
            formation: Default::default(),
            cell_link: 0,
            flying_height: 0,
        };
        mon.object.permutation = 0;
        sim.engine.monsters.push(mon);
        sim.engine.combat_mut(0).unit = (u32::from_be_bytes(orig.0), 0);
        sim.engine.morphed_units.insert(
            0,
            mandrake_sim::engine_rng::MorphedUnitState {
                unit: morphed,
                original_core: Some(FourCC(*b"m&7e")),
                original_collection: FourCC(*b"MMSw"),
                original_permutation: 2,
            },
        );
        if let Some(u) = sim.units.get_mut(&id) {
            u.engine_object = Some(mandrake_sim::EngineUnitObject {
                scale: 0x100,
                vitality: 100,
                permutation: 2,
            });
        }
        let view = unit_view(&sim, &sim.units[&id]);
        assert_eq!(view.archetype, morphed);
        assert_eq!(view.colour_row, Some((morphed, 0)));
        assert_eq!(view.object.unwrap().permutation, 0);
    }
}
