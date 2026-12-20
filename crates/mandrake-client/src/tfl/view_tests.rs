#[cfg(feature = "slow-tests")]
use crate::app::view_settings::ViewSettings;
#[cfg(feature = "slow-tests")]
use crate::args::Args;
#[cfg(feature = "slow-tests")]
use crate::headless_render::{Offscreen, headless_device};
#[cfg(feature = "slow-tests")]
use crate::object_history::FRACTION_ONE;
#[cfg(feature = "slow-tests")]
use crate::object_sprites::DrawnObject;
#[cfg(feature = "slow-tests")]
use crate::render_passes::WorldFiltering;
#[cfg(feature = "slow-tests")]
use crate::tfl_game::{FrameTime, TflReplay};
#[cfg(feature = "slow-tests")]
use crate::tfl_hud::{TflHud, TflHudSetup};
#[cfg(feature = "slow-tests")]
use crate::tfl_map::{TflMap, load_tfl_map};
#[cfg(feature = "slow-tests")]
use crate::tfl_objects::TflSprites;
#[cfg(feature = "slow-tests")]
use crate::world_assembly::ObjectRule;
#[cfg(feature = "slow-tests")]
use crate::world_view::ClientRules;
#[cfg(feature = "slow-tests")]
use mandrake_common::LocalRandom;
#[cfg(feature = "slow-tests")]
use mandrake_render::{BillboardRenderer, RenderPipelineConfig};
#[cfg(feature = "slow-tests")]
use mandrake_view::projectile::EngineViewRows;
#[cfg(feature = "slow-tests")]
use mandrake_view::{billboard::BillboardInstance, camera::Camera};

#[cfg(feature = "slow-tests")]
use crate::tfl_local_projectiles::TflLocal;

use super::scene::*;

#[cfg(test)]
mod tests {
    use crate::tfl_objects::render_position;
    use mandrake_tag::mesh::MarkerEntry;

    #[test]
    fn objects_show_by_the_local_team_s_sight() {
        let sight_rule = |f, b| crate::world_view::ClientRules::TFL.sight.rule(f, b);
        assert_eq!(sight_rule(0, 0), None);
        assert_eq!(sight_rule(0, 1), Some(false));
        assert_eq!(sight_rule(0, 3), Some(true));
        assert_eq!(sight_rule(0x1000_0000, 3), Some(false));
        assert_eq!(sight_rule(0x100, 0), Some(true));
        assert_eq!(sight_rule(0x400_0100, 0), None);
        assert_eq!(sight_rule(0x200, 3), None);
    }

    #[test]
    fn the_reflection_shading_is_slot_3_from_the_media() {
        let mut header = vec![0u8; 0x80];
        assert_eq!(
            super::reflection_tint(Some(&header)),
            [255, 0, 0, 0, 0, 0, 0, 0]
        );
        header[0x58..0x5a].copy_from_slice(&0x80u16.to_be_bytes());
        header[0x5e..0x60].copy_from_slice(&0x8000u16.to_be_bytes());
        let tint = super::reflection_tint(Some(&header));
        assert_eq!(tint, super::reflection_tint(None));
        assert_eq!(tint[..4], [127, 0, 0, 63]);
    }

    #[test]
    fn a_marker_is_placed_at_1024_world_units_a_cell() {
        let mut m = MarkerEntry {
            flags: 0,
            marker_type: 3,
            palette_index: 0,
            marker_id: 0,
            difficulty_flags: 0,
            x: 1024 * 10,
            y: 1024 * 20,
            z: 512,
            yaw: 0,
            pitch: 0,
            roll: 0,
            type_data: [0; 32],
        };
        assert_eq!(render_position(&m, (80, 80)), [60.0, 1.0, -40.0]);
        m.x = 0;
        assert_eq!(render_position(&m, (80, 80))[0], 80.0);
    }
}
