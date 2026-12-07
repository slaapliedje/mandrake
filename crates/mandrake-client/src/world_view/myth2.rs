use mandrake_math::Fixed16;
use mandrake_sim::Simulation;

use super::WorldView;
use crate::map_load::LOCAL_PLAYER_TEAM;
use crate::media;
use crate::projfx_log::ProjfxLog;
use crate::sprite_manager::ClientSpriteManager;
use crate::unit_anim;

pub(crate) use mandrake_sprites::drawn_world::*;

impl super::pick::PickSim for Simulation {
    fn could_pick_up(&self, selection: &[u32], object: i32) -> Option<i16> {
        Simulation::could_pick_up(self, selection, object)
    }
}

impl super::pick::Myth2PickSim for Simulation {
    fn drawn_units(
        &self,
        animator: &unit_anim::UnitAnimator,
        sprite_mgr: &ClientSpriteManager,
    ) -> WorldView {
        drawn_units(self, animator, sprite_mgr)
    }

    fn drawn_objects(&self, fraction: i32, trace: Option<&ProjfxLog>) -> WorldView {
        world_view(self, fraction, trace)
    }

    fn monster_pick(&self, id: u32, selected: bool) -> crate::selection_input::MonsterPick {
        use crate::selection_rules;
        (selection_rules::monster_pick(&self.engine, id, selected)).unwrap_or_else(|| {
            let own = self
                .units
                .get(&id)
                .is_some_and(|u| i16::from(u.team) == LOCAL_PLAYER_TEAM);
            selection_rules::fallback_pick(id, own, selected)
        })
    }

    fn under_media(&self, id: u32, margin: i32) -> Option<bool> {
        let w = &self.engine;
        let i = w.monster_index_by_identifier(id as u16)?;
        Some(crate::selection_rules::under_media(w, i, margin))
    }

    fn band_eligible(&self, id: u32) -> bool {
        crate::selection_rules::band_eligible(&self.engine, id)
    }

    fn same_type_flood(&self, base: u32) -> Vec<u32> {
        crate::selection_rules::engine_same_type_flood(&self.engine, base)
    }

    fn all_controlled(&self, selection: &[u32]) -> bool {
        crate::selection_rules::all_controlled(&self.engine, selection)
    }

    fn special_against_friendlies(&self, selection: &[u32]) -> Vec<u32> {
        let w = &self.engine;
        selection
            .iter()
            .copied()
            .filter(|&id| {
                w.monster_index_by_identifier(id as u16).is_some_and(|i| {
                    crate::command_bar::special_against_friendlies(w, i).unwrap_or(false)
                })
            })
            .collect()
    }

    fn unit_location(&self, id: u32) -> Option<(i32, i32)> {
        if let Some(i) = self.engine.monster_index_by_identifier(id as u16) {
            return Some(self.engine.monsters[i].position);
        }
        let u = self.units.get(&id)?;
        Some(self.world_to_command_point(u.position))
    }

    fn command_point(&self, [x, y, z]: [f32; 3]) -> (i32, i32) {
        self.world_to_command_point(mandrake_math::Vec3Fixed::new(
            Fixed16::from_f32(x),
            Fixed16::from_f32(y),
            Fixed16::from_f32(z),
        ))
    }

    fn drawn_models<'a>(
        &'a self,
        region: &mandrake_view::view_region::ViewRegion,
        map: &'a media::MapMedia,
        _mesh_tag: &mandrake_tag::MeshTag,
    ) -> Vec<(
        &'a mandrake_view::model_surfaces::EngineGeometry,
        &'a mandrake_tag::model_hit::ModelPlacement,
    )> {
        let w = &self.engine;
        let frames = w.model_animations.frames();
        let width = w.cells.width;
        let mut seen = vec![false; w.models.len()];
        let mut drawn = Vec::new();
        for row in region.first_row..region.last_row {
            let Some((first, last)) = region.span(row) else {
                continue;
            };
            for col in i32::from(first)..i32::from(last) {
                let Some(&m) = w.cells.models.get((row * width + col) as usize) else {
                    continue;
                };
                let Some(record) = usize::try_from(m).ok().and_then(|i| w.models.get(i)) else {
                    continue;
                };
                if std::mem::replace(&mut seen[m as usize], true) {
                    continue;
                }
                let geometry = match frames.iter().find(|f| f.model == m) {
                    Some(f) => map.animation_frame_geometry(f.marker, f.frame),
                    None => map.placed_model_geometry(&record.placement),
                };
                if let Some(geometry) = geometry {
                    drawn.push((geometry, &record.placement));
                }
            }
        }
        drawn
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_common::FourCC;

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
