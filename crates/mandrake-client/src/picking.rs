use crate::selection_input::{self, SelectionWorld};
use crate::tfl_input::TflPicks;
pub(crate) use mandrake_hud::picking::*;
use mandrake_view::selection;

pub(crate) enum PickWorld<'a> {
    Myth2(Myth2World<'a>),
    Tfl(PickScene<'a>, TflPicks<'a>),
}

impl<'a> PickWorld<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn myth2(
        sim: &'a dyn mandrake_hud::pick_sim::Myth2PickSim,
        mesh_tag: &'a mandrake_tag::MeshTag,
        camera: &'a mandrake_view::camera::Camera,
        viewport: (u32, u32),
        sprites: Option<(
            &'a mandrake_sprites::sprite_manager::SpriteManager,
            &'a crate::unit_anim::UnitAnimator,
        )>,
        selection: Vec<u32>,
        map_media: Option<&'a crate::media::MapMedia>,
        bars_time: ((i32, i32), i32),
    ) -> Self {
        Self::Myth2(Myth2World::new(
            sim, mesh_tag, camera, viewport, sprites, selection, map_media, bars_time,
        ))
    }
}

impl<'a> PickWorld<'a> {
    pub(crate) fn with_overhead_map_click(
        self,
        point: Option<(i32, i32)>,
    ) -> selection_input::OverheadMapClick<Self> {
        selection_input::OverheadMapClick { world: self, point }
    }
}

impl SelectionWorld for PickWorld<'_> {
    fn press_target(&mut self, cursor: (i16, i16)) -> selection_input::PressTarget {
        match self {
            PickWorld::Myth2(w) => w.press_target(cursor),
            PickWorld::Tfl(scene, g) => g.press_target(scene, cursor),
        }
    }

    fn pick_up_target(&mut self, cursor: (i16, i16), selection: &[u32]) -> Option<(i16, i16)> {
        match self {
            PickWorld::Myth2(w) => w.pick_up_target(cursor, selection),
            PickWorld::Tfl(scene, g) => g.pick_up_target(scene, cursor, selection),
        }
    }

    fn polygon_target(&mut self, cursor: (i16, i16)) -> selection_input::PressTarget {
        match self {
            PickWorld::Myth2(w) => w.polygon_target(cursor),
            PickWorld::Tfl(scene, g) => g.surface(scene, cursor),
        }
    }

    fn monster_visible(&mut self, id: u32) -> bool {
        match self {
            PickWorld::Myth2(w) => w.monster_visible(id),
            PickWorld::Tfl(..) => true,
        }
    }

    fn special_against_friendlies(&mut self, selection: &[u32]) -> Vec<u32> {
        match self {
            PickWorld::Myth2(w) => w.special_against_friendlies(selection),
            PickWorld::Tfl(..) => selection.to_vec(),
        }
    }

    fn band_units(&mut self, rect: selection::PixelRect) -> Vec<u32> {
        match self {
            PickWorld::Myth2(w) => w.band_units(rect),
            PickWorld::Tfl(scene, g) => g.band_units(scene, rect),
        }
    }

    fn gesture_point(&mut self, cursor: (i16, i16)) -> Option<(i32, i32)> {
        match self {
            PickWorld::Myth2(w) => w.gesture_point(cursor),
            PickWorld::Tfl(scene, g) => g.gesture_point(scene, cursor),
        }
    }

    fn gesture_facing(&mut self, from: (i16, i16), to: (i16, i16)) -> u16 {
        match self {
            PickWorld::Myth2(w) => w.gesture_facing(from, to),
            PickWorld::Tfl(scene, g) => g.gesture_facing(scene, from, to),
        }
    }

    fn unit_location(&mut self, id: u32) -> Option<(i32, i32)> {
        match self {
            PickWorld::Myth2(w) => w.unit_location(id),
            PickWorld::Tfl(_, g) => g.unit_location(id),
        }
    }

    fn same_type_flood(&mut self, base: u32) -> Vec<u32> {
        match self {
            PickWorld::Myth2(w) => w.same_type_flood(base),
            PickWorld::Tfl(scene, g) => g.same_type_flood(scene, base),
        }
    }

    fn all_controlled(&mut self, selection: &[u32]) -> bool {
        match self {
            PickWorld::Myth2(w) => w.all_controlled(selection),
            PickWorld::Tfl(..) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_tag::MeshTag;
    use mandrake_view::camera::Camera;

    #[test]
    fn overhead_map_click_overrides_world_picks() {
        use selection_input::SelectionWorld;

        let mut raw = vec![0u8; MeshTag::HEADER_SIZE + 32 * 32 * MeshTag::CELL_SIZE];
        raw[8..10].copy_from_slice(&1u16.to_be_bytes());
        raw[10..12].copy_from_slice(&1u16.to_be_bytes());
        raw[16..20].copy_from_slice(&((32 * 32 * MeshTag::CELL_SIZE) as u32).to_be_bytes());
        let mesh = MeshTag::from_bytes(&raw).expect("synthetic mesh");
        let sim = mandrake_sim::Simulation::new(0);
        let camera = Camera::default();
        let point = (12345, 67890);

        let mut world = PickWorld::myth2(
            &sim,
            &mesh,
            &camera,
            (1280, 720),
            None,
            vec![1],
            None,
            ((0, 0), 0),
        )
        .with_overhead_map_click(Some(point));

        assert_eq!(
            world.press_target((10, 10)),
            selection_input::PressTarget::Ground { point }
        );
        assert_eq!(
            world.polygon_target((10, 10)),
            selection_input::PressTarget::Ground { point }
        );
        assert_eq!(world.gesture_point((10, 10)), Some(point));
        assert_eq!(world.pick_up_target((10, 10), &[1]), None);
    }
}
