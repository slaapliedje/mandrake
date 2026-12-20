use super::*;
use crate::data::SkmdSummary;
use crate::physics::distance_3d;

fn synthetic_data_for_spawn() -> M3Data {
    let mut raw_mesh = vec![0u8; mandrake_tag::m3::M3MeshTag::HEADER_SIZE + 32 * 32 * 32];
    raw_mesh[0x08..0x0a].copy_from_slice(&1u16.to_be_bytes());
    raw_mesh[0x0a..0x0c].copy_from_slice(&1u16.to_be_bytes());
    raw_mesh[0x18..0x1c]
        .copy_from_slice(&(mandrake_tag::m3::M3MeshTag::HEADER_SIZE as u32).to_be_bytes());
    raw_mesh[0x1c..0x20].copy_from_slice(&((32 * 32 * 32) as u32).to_be_bytes());
    raw_mesh[0x54..0x58].copy_from_slice(&2i32.to_be_bytes());
    let mesh_id = FourCC::new(*b"test");
    let archive = mandrake_tag::TagArchive::from_monolith_tags(
        "synthetic",
        vec![mandrake_tag::archive_writer::MonolithTag {
            header: mandrake_tag::header::SBTagHeader {
                identifier: 0,
                flags: 0,
                tag_type_idx: 0,
                name: mandrake_tag::header::encode_c_string("test mesh"),
                tag_type: FourCC::new(*b"mesh"),
                tag_id: mesh_id,
                tag_data_offset: 0,
                tag_data_size: 0,
                user_data: 0,
                version: 1,
                destination: 0,
                owner_index: 0,
                signature: mandrake_tag::header::SBTagHeader::SIGNATURE,
            },
            data: raw_mesh,
        }],
    )
    .expect("synthetic archive");
    let film = mandrake_rec::m3::M3Recording {
        header: mandrake_rec::m3::M3RecordingHeader {
            name: String::new(),
            tag_type: mandrake_rec::m3::M3RecordingHeader::TAG_TYPE,
            tag_id: mesh_id,
            version: 3,
            sub_version: 0,
            commands_offset: mandrake_rec::m3::M3RecordingHeader::FIXED_HEADER_SIZE as u32,
            end_tick: 100,
            mode: 2,
            game_type: 0,
            game_options_flags: 0,
            time_limit: 0,
            mesh_tag_id: mesh_id,
            difficulty: 2,
            max_players: 16,
            team_size: -1,
            initial_seed: 1,
            planning_time: 0,
            local_player: 0,
            timestamp: String::new(),
            active_plugins: Vec::new(),
            players: crate::data::default_solo_players(),
            thumbnail: None,
            monster_initializers: Vec::new(),
        },
        tick_commands: Vec::new(),
    };
    M3Data::load_from_archive(&archive, film).expect("load synthetic m3 data")
}

fn synthetic_skmd(skan_tag: Option<FourCC>, attached: Vec<FourCC>) -> SkmdSummary {
    let attached_bones = (0..attached.len() as u16).collect();
    SkmdSummary {
        skan_tag,
        part_weights: vec![1],
        part_txst_tags: vec![None],
        part_attached_skmds: vec![attached],
        part_attached_skmd_bones: vec![attached_bones],
        part_bone_skan_indices: vec![Vec::new()],
        part_bounds: vec![(64, 0, 128)],
        part_motion_scale: vec![(1, 0)],
        part_scales: vec![1.0],
        part_collision: vec![None],
    }
}

fn synthetic_proj_def(id: FourCC, skmd_tag: FourCC, anim_state: i16) -> crate::data::ProjectileDef {
    let mut raw = vec![0u8; mandrake_tag::m3::M3ProjectileTag::SIZE];
    raw[0x08..0x0a].copy_from_slice(&anim_state.to_be_bytes());
    crate::data::ProjectileDef {
        tag: mandrake_tag::m3::M3ProjectileTag {
            id,
            flags: 0,
            skmd_tag: Some(skmd_tag),
            detonation_group: None,
            contrail_or_sprite_tag: None,
            object_tag: None,
            lightning_tag: None,
            flight_sound: None,
            rebound_sound: None,
            secondary_projectile: None,
            secondary_group: None,
            texture_stack: None,
            local_proj_group: None,
        },
        raw,
    }
}

#[test]
fn bezier_curve_hits_endpoints_and_midpoint() {
    let p0 = [0, 0, 0];
    let p1 = [256, 512, 128];
    let p2 = [768, 512, 128];
    let p3 = [1024, 0, 0];
    assert_eq!(evaluate_bezier_curve(0, p0, p1, p2, p3), p0);
    assert_eq!(evaluate_bezier_curve(256, p0, p1, p2, p3), p3);
    let mid = evaluate_bezier_curve(128, p0, p1, p2, p3);
    assert_eq!(mid[0], 512);
    assert!(mid[1] > 350 && mid[1] <= 400);
    assert!(mid[2] > 80 && mid[2] <= 100);
}

#[test]
fn distance_3d_matches_pythagorean_triple() {
    assert_eq!(distance_3d([0, 0, 0], [300, 400, 0]), 500);
    assert_eq!(distance_3d([100, 200, 300], [100, 200, 300]), 0);
}

#[test]
fn corpse_with_different_skmd_and_same_skan_inherits_death_anim_and_keeps_own_attachments() {
    let mut data = synthetic_data_for_spawn();
    let shared_skan = FourCC::new(*b"arch");
    let mons_skmd = FourCC::new(*b"arhe");
    let corpse_skmd = FourCC::new(*b"arch");
    let blood_skmd = FourCC::new(*b"bldu");
    let quiver_skmd = FourCC::new(*b"arqu");
    let helm_skmd = FourCC::new(*b"arbh");
    let bow_skmd = FourCC::new(*b"arbo");

    data.skmd_defs.insert(
        mons_skmd,
        synthetic_skmd(Some(shared_skan), vec![quiver_skmd, helm_skmd]),
    );
    data.skmd_defs.insert(
        corpse_skmd,
        synthetic_skmd(Some(shared_skan), vec![quiver_skmd, bow_skmd]),
    );
    data.skmd_defs
        .insert(blood_skmd, synthetic_skmd(None, Vec::new()));
    data.skmd_defs
        .insert(quiver_skmd, synthetic_skmd(None, Vec::new()));
    data.skmd_defs
        .insert(helm_skmd, synthetic_skmd(None, Vec::new()));
    data.skmd_defs
        .insert(bow_skmd, synthetic_skmd(None, Vec::new()));

    let blood_proj = FourCC::new(*b"gubl");
    let corpse_proj = FourCC::new(*b"bodb");
    let rest_proj = FourCC::new(*b"bodc");
    data.proj_defs
        .insert(blood_proj, synthetic_proj_def(blood_proj, blood_skmd, 0));
    data.proj_defs.insert(
        corpse_proj,
        synthetic_proj_def(corpse_proj, corpse_skmd, -1),
    );
    data.proj_defs
        .insert(rest_proj, synthetic_proj_def(rest_proj, corpse_skmd, -1));

    let dying_obj = M3Object {
        object_tag: None,
        skmd_tag: Some(mons_skmd),
        is_skeletal: true,
        x: 256,
        y: 256,
        z: 0,
        vx: 0,
        vy: 0,
        vz: 0,
        height_above_mesh: 0,
        facing: 0,
        pitch: 0,
        roll: 0,
        scale: 0x100,
        radius: 64,
        vitality: 0,
        max_vitality: 816,
        col_radius: 64,
        min_z: 0,
        max_z: 128,
        hover_height: 0,
        fade_counter: -1,
        owner_object: None,
        attached_object: None,
        identifier: 0,
        owner_type: 2,
        owner_index: Some(0),
        dormant_proj_tag: None,
        dormant_visual_owner: None,
        active_proj_tag: None,
        scenery_tag: None,
        scenery_impassable: false,
        animating_scenery: false,
        sway: false,
        skmd_part: 0,
        attached_skmd_parts: Default::default(),
        attached_skmds: vec![
            crate::setup::AttachedSkmd {
                bone_slot: 0,
                skmd_tag: quiver_skmd,
                skmd_part: 0,
            },
            crate::setup::AttachedSkmd {
                bone_slot: 1,
                skmd_tag: helm_skmd,
                skmd_part: 0,
            },
        ],
        txst_perm: 0,
        flags: 0,
        activation_flags: 0,
        current_state: -1,
        current_anim: Some(11),
        current_frame: 3,
        prev_anim: Some(9),
        prev_frame: 1,
        anim_speed: 0x10000,
        anim_accum: 17,
        blend_weight: 0.75,
        blend_duration: 0.5,
        anim_just_changed: true,
        anim_finished: false,
        anim_origin: [256, 256, 0],
        anim_prev_facing: 0,
        cell_order: 0,
        generation: 1,
        skelmodel_id: 680,
        artifact_charges: -1,
    };

    let spawn = ProjectileSpawn {
        x: 256,
        y: 256,
        z: 0,
        facing: 0,
        vx: 0,
        vy: 0,
        vz: 0,
    };

    let mut rng = M3Rng::new(0x1234_5678);
    let mut objects = vec![dying_obj];
    let mut projectiles = Vec::new();
    let mut inherited = InheritedSkmd::from_object(&data, &objects[0]);

    let blood_idx = spawn_projectile_with_inherited_skmd(
        &data,
        &mut rng,
        &mut objects,
        &mut projectiles,
        blood_proj,
        spawn,
        inherited.as_mut(),
        None,
        None,
    )
    .expect("spawn blood");
    let blood_obj = &objects[projectiles[blood_idx].object_index];
    assert_eq!(blood_obj.current_anim, None);
    assert_ne!(blood_obj.skelmodel_id, 680);

    let corpse_idx = spawn_projectile_with_inherited_skmd(
        &data,
        &mut rng,
        &mut objects,
        &mut projectiles,
        corpse_proj,
        spawn,
        inherited.as_mut(),
        None,
        None,
    )
    .expect("spawn corpse");
    let corpse_obj = &objects[projectiles[corpse_idx].object_index];
    assert_eq!(corpse_obj.skmd_tag, Some(corpse_skmd));
    assert_eq!(corpse_obj.skelmodel_id, 680);
    assert_eq!(corpse_obj.current_state, -1);
    assert_eq!(corpse_obj.current_anim, Some(11));
    assert_eq!(corpse_obj.current_frame, 3);
    assert_eq!(corpse_obj.prev_anim, Some(9));
    assert_eq!(corpse_obj.prev_frame, 1);
    assert_eq!(corpse_obj.anim_speed, 0x10000);
    assert_eq!(corpse_obj.anim_accum, 17);
    assert_eq!(corpse_obj.blend_weight, 0.75);
    assert_eq!(corpse_obj.blend_duration, 0.5);
    let corpse_atts: Vec<FourCC> = corpse_obj
        .attached_skmds
        .iter()
        .map(|a| a.skmd_tag)
        .collect();
    assert_eq!(corpse_atts, vec![bow_skmd, quiver_skmd]);

    let mut corpse_inherited = InheritedSkmd::from_object(&data, corpse_obj);
    let rest_idx = spawn_projectile_with_inherited_skmd(
        &data,
        &mut rng,
        &mut objects,
        &mut projectiles,
        rest_proj,
        spawn,
        corpse_inherited.as_mut(),
        None,
        None,
    )
    .expect("spawn resting corpse");
    let rest_obj = &objects[projectiles[rest_idx].object_index];
    assert_eq!(rest_obj.skmd_tag, Some(corpse_skmd));
    assert_eq!(rest_obj.skelmodel_id, 680);
    assert_eq!(rest_obj.current_anim, Some(11));
    assert_eq!(rest_obj.current_frame, 3);
    let rest_atts: Vec<FourCC> = rest_obj.attached_skmds.iter().map(|a| a.skmd_tag).collect();
    assert_eq!(rest_atts, vec![bow_skmd, quiver_skmd]);
}
