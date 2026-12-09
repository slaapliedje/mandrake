//! What picking asks of the simulation (units and objects as drawn, selection rules, models in
//! view), and Myth II's answers: shared by the client and the Apollo V4 port.

use mandrake_math::Fixed16;
use mandrake_sim::Simulation;
use mandrake_sprites::drawn_world::{drawn_units, world_view};
use mandrake_sprites::interface_state::LOCAL_PLAYER_TEAM;
use mandrake_tag::MeshTag;
use mandrake_tag::model_hit::ModelPlacement;
use mandrake_view::model_surfaces::EngineGeometry;
use mandrake_view::view_region::ViewRegion;

use crate::selection_input::MonsterPick;
use mandrake_sprites::media::{self, MapMedia};
use mandrake_sprites::projfx_log::ProjfxLog;
use mandrake_sprites::sprite_manager::SpriteManager;
use mandrake_sprites::unit_anim::UnitAnimator;
use mandrake_sprites::world_view::WorldView;

pub trait Myth2PickSim {
    fn could_pick_up(&self, selection: &[u32], object: i32) -> Option<i16>;
    fn drawn_units(&self, animator: &UnitAnimator, sprite_mgr: &SpriteManager) -> WorldView;
    fn drawn_objects(&self, fraction: i32, trace: Option<&ProjfxLog>) -> WorldView;
    fn monster_pick(&self, id: u32, selected: bool) -> MonsterPick;
    fn under_media(&self, id: u32, margin: i32) -> Option<bool>;
    fn band_eligible(&self, id: u32) -> bool;
    fn same_type_flood(&self, base: u32) -> Vec<u32>;
    fn all_controlled(&self, selection: &[u32]) -> bool;
    fn special_against_friendlies(&self, selection: &[u32]) -> Vec<u32>;
    fn unit_location(&self, id: u32) -> Option<(i32, i32)>;
    fn command_point(&self, p: [f32; 3]) -> (i32, i32);
    fn drawn_models<'a>(
        &'a self,
        region: &ViewRegion,
        map: &'a MapMedia,
        mesh_tag: &MeshTag,
    ) -> Vec<(&'a EngineGeometry, &'a ModelPlacement)>;
}

impl Myth2PickSim for Simulation {
    fn could_pick_up(&self, selection: &[u32], object: i32) -> Option<i16> {
        Simulation::could_pick_up(self, selection, object)
    }

    fn drawn_units(&self, animator: &UnitAnimator, sprite_mgr: &SpriteManager) -> WorldView {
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
