mod dev_console_host;
mod effects;
mod enhanced_fire;
mod game_scene;
mod headless;
mod hud_sync;
mod input;
pub(crate) mod map;
pub mod metaserver;
pub mod net;
mod picking;
mod ragdoll;
mod recording;
mod replay_theater;
mod scene;
mod shell;
mod skmd;
mod textures;
#[cfg(test)]
mod window_tests;

pub(crate) use shell::run_m3;

#[cfg(test)]
mod test_support {
    use std::path::PathBuf;

    use mandrake_common::FourCC;
    use mandrake_m3_sim::{M3MonsterSnapshot, M3SimSnapshot};
    use mandrake_tag::TagArchive;
    use mandrake_tag::m3::M3MeshTag;

    use mandrake_view::m3::M3GlobalLight;

    use super::map::M3Map;

    pub(super) fn test_map() -> M3Map {
        let mut raw = vec![0u8; M3MeshTag::HEADER_SIZE + 1024 * 32];
        raw[0x08..0x0a].copy_from_slice(&1u16.to_be_bytes());
        raw[0x0a..0x0c].copy_from_slice(&1u16.to_be_bytes());
        raw[0x18..0x1c].copy_from_slice(&(M3MeshTag::HEADER_SIZE as u32).to_be_bytes());
        raw[0x1c..0x20].copy_from_slice(&((1024 * 32) as u32).to_be_bytes());
        let mut mesh = M3MeshTag::from_bytes(&raw).expect("valid minimal M3 mesh");
        mesh.mesh.mesh_id = FourCC::new(*b"01yu");
        M3Map {
            archive: TagArchive::from_tfl_tags("test", Vec::new()),
            mesh,
            mesh_name: "Test Map".to_owned(),
            light: M3GlobalLight::default(),
            film: None,
            game_dir: PathBuf::new(),
        }
    }

    pub(super) fn make_monster(
        id: i16,
        x: i32,
        y: i32,
        team: i16,
        controllable: bool,
        unit_tag: [u8; 4],
    ) -> M3MonsterSnapshot {
        M3MonsterSnapshot {
            monster_index: id as usize,
            monster_id: id,
            object_index: id as usize,
            skelmodel_id: 0,
            x,
            y,
            z: 0,
            facing: 0,
            team_index: team,
            controllable,
            is_ambient: false,
            alive: true,
            active: true,
            submerged: false,
            floats: false,
            vitality: 100,
            max_vitality: 100,
            mana_fraction: None,
            unit_tag: FourCC::new(unit_tag),
            team_colors: None,
            mons_tag: FourCC::new(unit_tag),
            skmd_tag: None,
            skmd_part: 0,
            attached_skmd_parts: Default::default(),
            attached_skmds: Default::default(),
            skan_tag: None,
            anim_index: None,
            frame_index: 0,
            frame_frac: 0.0,
            prev_anim: None,
            prev_frame: 0,
            blend_weight: 0.0,
            scale: 256,
            action: 1,
            ammo_remaining: 0,
            kills: 0,
            experience: 0,
            levels_survived: 0,
            damage_dealt: 0,
            damage_taken: 0,
        }
    }

    pub(super) fn test_snapshot(monsters: Vec<M3MonsterSnapshot>) -> M3SimSnapshot {
        M3SimSnapshot {
            tick: 1,
            game_over: None,
            monsters,
            minimap_hidden_mons_tags: Vec::new(),
            projectiles: Vec::new(),
            scenery: Default::default(),
            explosions: Vec::new(),
            lightning: Vec::new(),
            mesh_effects: Vec::new(),
            mesh_height_epoch: 0,
            mesh_cell_heights: Vec::new(),
            tain_pos: None,
            wind_velocity: [0, 0, 0],
            particle_clock_density: None,
            particle_density_mult: 0x100,
            local_lights: Vec::new(),
            blood_marks: Vec::new(),
            ground_stains: Vec::new(),
            sprite_contrails: Vec::new(),
            lpgr_spawns: Vec::new(),
            fire_cells: Vec::new(),
            subtitle: None,
            fade: None,
            camera_hint: None,
            camera_actions: Vec::new(),
            narration_events: Vec::new(),
            sound_events: Vec::new(),
        }
    }
}
