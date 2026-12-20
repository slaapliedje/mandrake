use mandrake_m3_sim::{DEATH_EXPLODE, DEATH_NORMAL, DEATH_VAPORIZE, M3ProjectileSnapshot};
use mandrake_tag::m3::SkmdBone;

use super::super::test_support::{make_monster, test_map, test_snapshot};
use super::*;

fn synthetic_skmd_part(bone_specs: &[(&str, i16, [f32; 3])]) -> SkmdPart {
    let bone_count = bone_specs.len();
    let max_v = 3usize;
    let tri_cnt = 1usize;
    let qv_cnt = 4usize;
    let wref_cnt = max_v * 2;

    let uv_off = (SkmdPart::HEADER_SIZE + bone_count * SkmdBone::SIZE + 15) & !15;
    let lod_off = (uv_off + max_v * 8 + 15) & !15;
    let tris_off = lod_off + 0x24;
    let wpb_off = tris_off + tri_cnt * 6;
    let ec_off = wpb_off + bone_count * 2 - max_v * 2;
    let mvt_off = ec_off + max_v * 2;
    let wref_off = mvt_off + tri_cnt * 2;
    let vwc_off = wref_off + wref_cnt * 2;
    let qv_off = (vwc_off + max_v + 15) & !15;
    let total_len = qv_off + qv_cnt * 16;

    let mut raw = vec![0u8; total_len];
    let desc = SkmdPart::GROUP_TABLE_OFFSET;
    raw[desc..desc + 2].copy_from_slice(&(max_v as u16).to_be_bytes());
    raw[desc + 2..desc + 4].copy_from_slice(&(max_v as u16).to_be_bytes());
    raw[desc + 4..desc + 8].copy_from_slice(&(lod_off as u32).to_le_bytes());

    raw[lod_off..lod_off + 2].copy_from_slice(&(qv_cnt as u16).to_be_bytes());
    raw[lod_off + 4..lod_off + 6].copy_from_slice(&(tri_cnt as u16).to_be_bytes());
    raw[lod_off + 6..lod_off + 8].copy_from_slice(&(wref_cnt as u16).to_be_bytes());

    raw[tris_off..tris_off + 2].copy_from_slice(&0u16.to_be_bytes());
    raw[tris_off + 2..tris_off + 4].copy_from_slice(&1u16.to_be_bytes());
    raw[tris_off + 4..tris_off + 6].copy_from_slice(&2u16.to_be_bytes());

    // Bone 0 owns 4 quadverts (3 positions + 1 normal).
    raw[wpb_off..wpb_off + 2].copy_from_slice(&(qv_cnt as u16).to_be_bytes());

    for v in 0..max_v {
        raw[vwc_off + v] = 1;
        let base = wref_off + v * 4;
        raw[base..base + 2].copy_from_slice(&(v as u16).to_be_bytes());
        raw[base + 2..base + 4].copy_from_slice(&3u16.to_be_bytes());
    }

    let qvs = [
        [0.0f32, 0.0, 0.0, 1.0],
        [0.2, 0.0, 0.0, 1.0],
        [0.0, 0.0, 0.2, 1.0],
        [0.0, 0.0, -1.0, 0.0],
    ];
    for (i, qv) in qvs.iter().enumerate() {
        let base = qv_off + i * 16;
        for (j, &val) in qv.iter().enumerate() {
            raw[base + j * 4..base + j * 4 + 4].copy_from_slice(&val.to_be_bytes());
        }
    }

    let bones = bone_specs
        .iter()
        .map(|&(name, parent_index, bind_position)| SkmdBone {
            name: name.to_owned(),
            flags: 0,
            parent_index,
            bind_rotation: [0.0, 0.0, 0.0, 1.0],
            bind_position,
            skmd_tag: None,
            loli_tag: None,
            lpgr_tag: None,
        })
        .collect();

    SkmdPart {
        name: "test".to_owned(),
        texture_stack: None,
        flags: 0,
        quad_count: qv_cnt as u16,
        uv_count: max_v as u16,
        vertex_count: max_v as u16,
        group_count: 1,
        bone_count: bone_count as u16,
        scale: 1.0,
        bones,
        groups: Vec::new(),
        raw_data: raw,
    }
}

fn humanoid_part() -> SkmdPart {
    synthetic_skmd_part(&[
        ("pelvis", -1, [0.0, 0.0, 0.90]),
        ("spine", 0, [0.0, 0.0, 0.30]),
        ("head", 1, [0.0, 0.0, 0.30]),
        ("arm_l", 1, [-0.30, 0.0, 0.0]),
        ("arm_r", 1, [0.30, 0.0, 0.0]),
        ("leg_l", 0, [-0.15, 0.0, -0.45]),
        ("leg_r", 0, [0.15, 0.0, -0.45]),
    ])
}

fn make_corpse_proj(
    object_index: usize,
    object_generation: u32,
    skelmodel_id: u64,
    skmd_tag: FourCC,
    x: i32,
    y: i32,
    z: i32,
) -> M3ProjectileSnapshot {
    M3ProjectileSnapshot {
        object_index,
        object_generation,
        skelmodel_id,
        x,
        y,
        z,
        vx: 0,
        vy: 0,
        vz: 0,
        facing: 0,
        pitch: 0,
        roll: 0,
        proj_tag: FourCC(*b"corp"),
        skmd_tag: Some(skmd_tag),
        skan_tag: None,
        anim_index: None,
        frame_index: 0,
        frame_frac: 0.0,
        prev_anim: None,
        prev_frame: 0,
        blend_weight: 0.0,
        anim_clamped: true,
        skmd_part: 0,
        attached_skmd_parts: Default::default(),
        attached_skmds: Default::default(),
        team_index: Some(0),
        unit_tag: Some(FourCC(*b"warr")),
        team_colors: None,
        spri_tag: None,
        scale: 256,
        fade_counter: -1,
    }
}

fn make_death_event(
    tick: u32,
    object_index: usize,
    object_generation: u32,
    monster_index: usize,
    skelmodel_id: u64,
    death_kind: u32,
    is_gibbed: bool,
) -> M3DeathVisualEvent {
    M3DeathVisualEvent {
        tick,
        object_index,
        object_generation,
        monster_index,
        monster_tag: FourCC(*b"warr"),
        skelmodel_id,
        death_kind,
        is_gibbed,
        impact_origin: [0, 0, 0],
        impact_speed: 64,
        from_behind: false,
    }
}

#[test]
fn spawn_on_death_skips_vaporize_and_gibbed_and_settles_normal() {
    let map = test_map();
    let skmd_id = FourCC(*b"warr");
    let part = humanoid_part();
    let prepared = PreparedSkmdPart::from_part(&part).expect("prepare humanoid");
    let mut mgr = M3RagdollManager::new();
    mgr.insert_test_skmd(skmd_id, &[part], None);

    mgr.push_death_events(&[
        make_death_event(1, 1, 1, 0, 101, DEATH_VAPORIZE, false),
        make_death_event(1, 2, 1, 1, 102, DEATH_EXPLODE, true),
        make_death_event(1, 3, 1, 2, 103, DEATH_NORMAL, false),
    ]);

    let mut snap = test_snapshot(Vec::new());
    snap.tick = 1;
    snap.projectiles = vec![
        make_corpse_proj(10, 1, 101, skmd_id, 256, 256, 0),
        make_corpse_proj(11, 1, 102, skmd_id, 256, 256, 0),
        make_corpse_proj(12, 1, 103, skmd_id, 256, 256, 0),
    ];

    mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 60.0);
    assert_eq!(mgr.entry_count(), 1);
    let mut bones = Vec::new();
    assert!(
        matches!(
            mgr.resolve_projectile_bones((10, 1), skmd_id, 0, &prepared, &mut bones),
            RagdollResolve::Unmanaged
        ),
        "DEATH_VAPORIZE must not spawn a ragdoll"
    );
    assert!(
        matches!(
            mgr.resolve_projectile_bones((11, 1), skmd_id, 0, &prepared, &mut bones),
            RagdollResolve::Unmanaged
        ),
        "is_gibbed death must not spawn a ragdoll"
    );
    assert!(
        matches!(
            mgr.resolve_projectile_bones((12, 1), skmd_id, 0, &prepared, &mut bones),
            RagdollResolve::Pose {
                matrix_override: Some(_),
                suppress_attachments: true
            }
        ),
        "DEATH_NORMAL must spawn a ragdoll"
    );

    for t in 2..=260 {
        snap.tick = t;
        mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 60.0);
        if mgr.last_stats().sleeping_count == 1 {
            break;
        }
    }
    assert_eq!(mgr.last_stats().sleeping_count, 1);
    assert_eq!(mgr.last_stats().active_count, 0);
    assert_eq!(mgr.sleeping_grid_len(), 1);
    snap.tick = 261;
    mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 60.0);
    assert_eq!(
        mgr.last_stats().step_ms,
        0.0,
        "sleeping ragdolls must cost 0 ms"
    );
}

#[test]
fn generation_safe_keying_blocks_recycled_slot_and_migrates_dud_respawn() {
    let map = test_map();
    let skmd_id = FourCC(*b"warr");
    let part = humanoid_part();
    let prepared = PreparedSkmdPart::from_part(&part).expect("prepare humanoid");
    let mut mgr = M3RagdollManager::new();
    mgr.insert_test_skmd(skmd_id, &[part], None);

    mgr.push_death_events(&[make_death_event(1, 3, 1, 0, 500, DEATH_NORMAL, false)]);
    let mut snap = test_snapshot(Vec::new());
    snap.tick = 1;
    snap.projectiles = vec![make_corpse_proj(10, 1, 500, skmd_id, 256, 256, 0)];
    for t in 1..=260 {
        snap.tick = t;
        mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 60.0);
    }
    assert_eq!(mgr.sleeping_grid_len(), 1);
    let mut settled_bones = Vec::new();
    assert!(matches!(
        mgr.resolve_projectile_bones((10, 1), skmd_id, 0, &prepared, &mut settled_bones),
        RagdollResolve::Pose {
            matrix_override: Some(_),
            ..
        }
    ));

    // Same skelmodel_id rotating into a new slot (Myth III dud respawn) keeps the ragdoll.
    snap.tick = 261;
    snap.projectiles = vec![make_corpse_proj(25, 4, 500, skmd_id, 256, 256, 0)];
    mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 60.0);
    assert_eq!(mgr.entry_count(), 1);
    assert_eq!(mgr.sleeping_grid_len(), 1);
    let mut migrated_bones = Vec::new();
    assert!(matches!(
        mgr.resolve_projectile_bones((25, 4), skmd_id, 0, &prepared, &mut migrated_bones),
        RagdollResolve::Pose {
            matrix_override: Some(_),
            ..
        }
    ));
    assert_eq!(settled_bones, migrated_bones);

    // Slot 25 recycled with a new generation and different skelmodel_id must not inherit it.
    snap.tick = 262;
    snap.projectiles = vec![make_corpse_proj(25, 5, 999, skmd_id, 256, 256, 0)];
    mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 60.0);
    assert_eq!(mgr.entry_count(), 0);
    assert_eq!(mgr.sleeping_grid_len(), 0);
    let mut recycled_bones = Vec::new();
    assert!(matches!(
        mgr.resolve_projectile_bones((25, 5), skmd_id, 0, &prepared, &mut recycled_bones),
        RagdollResolve::Unmanaged
    ));
}

#[test]
fn pause_freezes_and_speed_scales_ragdoll_simulation() {
    let map = test_map();
    let skmd_id = FourCC(*b"warr");
    let part = humanoid_part();
    let prepared = PreparedSkmdPart::from_part(&part).expect("prepare humanoid");

    let setup = || {
        let mut mgr = M3RagdollManager::new();
        mgr.insert_test_skmd(skmd_id, std::slice::from_ref(&part), None);
        mgr.push_death_events(&[make_death_event(1, 3, 1, 0, 700, DEATH_NORMAL, false)]);
        let mut snap = test_snapshot(Vec::new());
        snap.tick = 1;
        snap.projectiles = vec![make_corpse_proj(10, 1, 700, skmd_id, 256, 256, 0)];
        mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 0.0);
        (mgr, snap)
    };

    let (mut paused_mgr, mut snap_p) = setup();
    let (mut half_mgr, mut snap_h) = setup();
    let (mut fast_mgr, mut snap_f) = setup();

    let mut initial_bones = Vec::new();
    paused_mgr.resolve_projectile_bones((10, 1), skmd_id, 0, &prepared, &mut initial_bones);

    for frame in 2..=12 {
        snap_p.tick = frame;
        snap_h.tick = frame;
        snap_f.tick = frame;
        paused_mgr.sync_and_step(&map.archive, &map.mesh, &snap_p, None, 1.0, 0.0);
        half_mgr.sync_and_step(
            &map.archive,
            &map.mesh,
            &snap_h,
            None,
            1.0,
            (1.0 / 60.0) * 0.5,
        );
        fast_mgr.sync_and_step(
            &map.archive,
            &map.mesh,
            &snap_f,
            None,
            1.0,
            (1.0 / 60.0) * 2.0,
        );
    }

    let mut paused_bones = Vec::new();
    let mut half_bones = Vec::new();
    let mut fast_bones = Vec::new();
    paused_mgr.resolve_projectile_bones((10, 1), skmd_id, 0, &prepared, &mut paused_bones);
    half_mgr.resolve_projectile_bones((10, 1), skmd_id, 0, &prepared, &mut half_bones);
    fast_mgr.resolve_projectile_bones((10, 1), skmd_id, 0, &prepared, &mut fast_bones);

    assert_eq!(
        initial_bones, paused_bones,
        "paused sim_dt = 0 must freeze ragdoll bones completely"
    );
    // Pelvis Z (height in Z-up) should drop further at 2x speed than at 0.5x speed.
    assert!(
        fast_bones[0][3][2] < half_bones[0][3][2] - 0.05,
        "2x speed should fall further than 0.5x speed (fast={}, half={})",
        fast_bones[0][3][2],
        half_bones[0][3][2]
    );
}

#[test]
fn multi_part_bone_remap_shares_one_ragdoll_across_secondary_part() {
    let map = test_map();
    let skmd_id = FourCC(*b"warr");
    let primary = humanoid_part();
    let secondary = synthetic_skmd_part(&[
        ("spine", -1, [0.0, 0.0, 1.20]),
        ("head", 0, [0.0, 0.0, 0.30]),
        ("cloak_tip", 0, [0.0, -0.25, -0.10]),
    ]);
    let primary_prep = PreparedSkmdPart::from_part(&primary).expect("primary prep");
    let secondary_prep = PreparedSkmdPart::from_part(&secondary).expect("secondary prep");

    let mut mgr = M3RagdollManager::new();
    mgr.insert_test_skmd(skmd_id, &[primary, secondary], None);
    mgr.push_death_events(&[make_death_event(1, 3, 1, 0, 800, DEATH_NORMAL, false)]);

    let mut snap = test_snapshot(Vec::new());
    snap.tick = 1;
    snap.projectiles = vec![make_corpse_proj(10, 1, 800, skmd_id, 256, 256, 0)];
    for t in 1..=30 {
        snap.tick = t;
        mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 60.0);
    }

    let mut primary_bones = Vec::new();
    let mut secondary_bones = Vec::new();
    assert!(matches!(
        mgr.resolve_projectile_bones((10, 1), skmd_id, 0, &primary_prep, &mut primary_bones),
        RagdollResolve::Pose {
            matrix_override: Some(_),
            ..
        }
    ));
    assert!(matches!(
        mgr.resolve_projectile_bones((10, 1), skmd_id, 1, &secondary_prep, &mut secondary_bones),
        RagdollResolve::Pose {
            matrix_override: Some(_),
            ..
        }
    ));
    assert_eq!(secondary_bones.len(), 3);
    assert_eq!(
        secondary_bones[0], primary_bones[1],
        "secondary 'spine' must copy primary bone 1"
    );
    assert_eq!(
        secondary_bones[1], primary_bones[2],
        "secondary 'head' must copy primary bone 2"
    );
    assert!(
        secondary_bones[2].iter().flatten().all(|v| v.is_finite()),
        "unmapped secondary child bone must be computed rigidly from its remapped parent"
    );
}

#[test]
fn reanimation_blends_out_over_300ms_and_wakes_overlapping_corpse() {
    let map = test_map();
    let skmd_id = FourCC(*b"warr");
    let part = humanoid_part();
    let prepared = PreparedSkmdPart::from_part(&part).expect("prepare humanoid");
    let mut mgr = M3RagdollManager::new();
    mgr.insert_test_skmd(skmd_id, &[part], None);

    let p_bottom = make_corpse_proj(10, 1, 901, skmd_id, 256, 256, 0);
    let p_top = make_corpse_proj(11, 1, 902, skmd_id, 256, 256, 640);

    mgr.push_death_events(&[make_death_event(1, 10, 1, 0, 901, DEATH_NORMAL, false)]);
    let mut snap = test_snapshot(Vec::new());
    snap.projectiles.push(p_bottom);
    snap.tick = 1;
    for t in 1..=260 {
        snap.tick = t;
        mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 60.0);
    }
    assert_eq!(mgr.sleeping_grid_len(), 1);

    // Drop second corpse onto the sleeping first corpse and let it sleep on top.
    mgr.push_death_events(&[make_death_event(261, 11, 1, 1, 902, DEATH_NORMAL, false)]);
    snap.projectiles.push(p_top);
    for t in 261..=540 {
        snap.tick = t;
        mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 60.0);
    }
    assert_eq!(mgr.sleeping_grid_len(), 2);
    assert_eq!(mgr.last_stats().sleeping_count, 2);

    // Reanimate the bottom monster!
    snap.projectiles.remove(0);
    let mut m_reanim = make_monster(0, 256, 256, 0, true, *b"warr");
    m_reanim.monster_index = 0;
    m_reanim.object_index = 10;
    m_reanim.skelmodel_id = 901;
    m_reanim.skmd_tag = Some(skmd_id);
    m_reanim.alive = true;
    m_reanim.active = true;
    m_reanim.action = 1;
    snap.monsters.push(m_reanim);
    snap.tick = 541;
    mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 0.15);

    assert_eq!(mgr.last_stats().reanimating_count, 1);
    assert_eq!(
        mgr.sleeping_grid_len(),
        0,
        "reanimating bottom corpse must remove its spheres and wake overlapping top corpse"
    );
    assert_eq!(mgr.last_stats().active_count, 1);

    let live_bones = prepared.bind_world().to_vec();
    let mut blended = Vec::new();
    let res = mgr.resolve_monster_bones(
        0,
        901,
        skmd_id,
        0,
        &prepared,
        |out| out.extend_from_slice(&live_bones),
        &mut blended,
    );
    assert!(
        matches!(
            res,
            RagdollResolve::Pose {
                matrix_override: None,
                suppress_attachments: false
            }
        ),
        "reanimation blend must keep the live monster's model matrix"
    );
    assert_eq!(blended.len(), live_bones.len());
    assert!(
        (blended[0][3][2] - live_bones[0][3][2]).abs() > 0.05,
        "at 0.15s halfway blend, pelvis should still be halfway between resting ragdoll and standing pose"
    );

    // Advance past 0.30s -> reanimation finishes and entry drops cleanly.
    snap.tick = 542;
    mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 0.16);
    assert_eq!(mgr.last_stats().reanimating_count, 0);
    let mut after = Vec::new();
    assert!(matches!(
        mgr.resolve_monster_bones(
            0,
            901,
            skmd_id,
            0,
            &prepared,
            |out| out.extend_from_slice(&live_bones),
            &mut after,
        ),
        RagdollResolve::Unmanaged
    ));
}

#[test]
fn detached_gear_explosion_wake_gib_reanimation_and_fifo_cap() {
    let map = test_map();
    let skmd_id = FourCC(*b"warr");
    let sword_id = FourCC(*b"wars");
    let gib_id = FourCC(*b"wgib");
    let burst_lpgr = FourCC(*b"blod");
    let stain_txst = FourCC(*b"bstn");
    let part = humanoid_part();
    let prepared = PreparedSkmdPart::from_part(&part).expect("prepare humanoid");

    let mut mgr = M3RagdollManager::new();
    mgr.insert_test_skmd(skmd_id, std::slice::from_ref(&part), None);
    mgr.insert_test_skmd(sword_id, std::slice::from_ref(&part), None);
    mgr.insert_test_gib_profile(
        FourCC(*b"warr"),
        gib_id,
        Some(burst_lpgr),
        Some([180, 12, 12, 200]),
        Some(stain_txst),
    );

    let mut p_inner = make_corpse_proj(10, 1, 1001, skmd_id, 1024, 1024, 0);
    p_inner.attached_skmds = vec![M3AttachedSkmdSnapshot {
        bone_slot: 4,
        skmd_tag: sword_id,
        skmd_part: 0,
    }]
    .into();
    let p_top = make_corpse_proj(11, 1, 1002, skmd_id, 1024, 1024, 512);
    let p_outer = make_corpse_proj(12, 1, 1003, skmd_id, 1024 + 512 * 3, 1024, 0);

    mgr.push_death_events(&[
        make_death_event(1, 10, 1, 0, 1001, DEATH_NORMAL, false),
        make_death_event(1, 12, 1, 2, 1003, DEATH_NORMAL, false),
    ]);
    let mut snap = test_snapshot(Vec::new());
    snap.projectiles = vec![p_inner, p_outer];
    snap.tick = 1;
    for t in 1..=260 {
        snap.tick = t;
        mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 60.0);
    }
    assert_eq!(
        mgr.visual_prop_count(),
        1,
        "detached sword must spawn as an independent visual prop"
    );
    assert_eq!(mgr.sleeping_grid_len(), 2);

    mgr.push_death_events(&[make_death_event(261, 11, 1, 1, 1002, DEATH_NORMAL, false)]);
    snap.projectiles.insert(1, p_top);
    for t in 261..=540 {
        snap.tick = t;
        mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 60.0);
    }
    assert_eq!(mgr.sleeping_grid_len(), 3);

    mgr.push_explosion_events(&[M3ExplosionVisualEvent {
        tick: 541,
        origin: [1024, 1024, 0],
        max_radius: 512 * 4,
        strength: EXPLOSION_GIB_MIN_STRENGTH - 1,
        velocity_scale: 512,
        damage_type: 0,
    }]);
    snap.tick = 541;
    mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 60.0);
    assert_eq!(mgr.last_stats().visually_gibbed_count, 0);
    assert!(mgr.last_stats().active_count >= 2);

    for t in 542..=820 {
        snap.tick = t;
        mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 60.0);
    }
    assert_eq!(mgr.last_stats().sleeping_count, 3);

    mgr.push_explosion_events(&[M3ExplosionVisualEvent {
        tick: 821,
        origin: [1024, 1024, 0],
        max_radius: 512 * 4,
        strength: 900,
        velocity_scale: 1024,
        damage_type: 0,
    }]);
    snap.tick = 821;
    mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 60.0);

    assert!(
        mgr.last_stats().visually_gibbed_count >= 1,
        "close-range strong blast must visually gib inner corpse(s)"
    );
    assert!(
        mgr.last_stats().active_count >= 1,
        "outer corpse in blast radius must wake and launch"
    );
    assert!(
        mgr.visual_prop_count() >= 4,
        "visual gibbing must spawn tumbling gib props alongside detached sword"
    );
    assert!(
        !mgr.drain_pending_lpgrs().is_empty(),
        "visual gibbing must emit blood burst lpgr"
    );
    assert!(
        !mgr.drain_pending_blood_marks().is_empty(),
        "visual gibbing must emit terrain blood marks"
    );
    assert!(
        !mgr.drain_pending_ground_stains().is_empty(),
        "visual gibbing must emit ground stains"
    );

    let mut bones = Vec::new();
    assert!(
        matches!(
            mgr.resolve_projectile_bones((10, 1), skmd_id, 0, &prepared, &mut bones),
            RagdollResolve::Hidden
        ),
        "visually gibbed corpse must hide its intact ragdoll mesh"
    );

    snap.projectiles.retain(|p| p.skelmodel_id != 1001);
    let mut m_reanim = make_monster(0, 1024, 1024, 0, true, *b"warr");
    m_reanim.monster_index = 0;
    m_reanim.object_index = 10;
    m_reanim.skelmodel_id = 1001;
    m_reanim.skmd_tag = Some(skmd_id);
    m_reanim.alive = true;
    m_reanim.active = true;
    m_reanim.action = 1;
    snap.monsters.push(m_reanim);
    snap.tick = 822;
    mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 60.0);
    assert!(
        matches!(
            mgr.resolve_monster_bones(0, 1001, skmd_id, 0, &prepared, |_| {}, &mut bones),
            RagdollResolve::Unmanaged
        ),
        "reanimated visually gibbed monster must immediately un-hide"
    );

    for i in 0..(MAX_VISUAL_PROPS + 30) {
        let mut prop = DetachedProp::spawn(
            [0.0, 0.2, 0.0],
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, 0.0],
            0.1,
            1.0,
        );
        if i < 20 {
            let terrain = M3TerrainQuery::new(&map.mesh.mesh);
            for _ in 0..60 {
                prop.step_fixed(&terrain, &RagdollConfig::default());
            }
        }
        mgr.push_visual_prop(VisualPropSpawn {
            skmd_id: gib_id,
            req_part: -1,
            unit_tag: None,
            team_colors: None,
            prop,
            contrail_lpgr: None,
            blood_mark: None,
            stain_txst: None,
        });
    }
    assert_eq!(mgr.visual_prop_count(), MAX_VISUAL_PROPS);
}

#[test]
fn same_blast_intact_explode_death_stays_whole_and_flies_while_old_point_blank_corpse_gibs() {
    let map = test_map();
    let skmd_id = FourCC(*b"warr");
    let gib_id = FourCC(*b"wgib");
    let part = humanoid_part();
    let prepared = PreparedSkmdPart::from_part(&part).expect("prepare humanoid");

    let mut mgr = M3RagdollManager::new();
    mgr.insert_test_skmd(skmd_id, std::slice::from_ref(&part), None);
    mgr.insert_test_gib_profile(FourCC(*b"warr"), gib_id, None, None, None);

    let p_fresh = make_corpse_proj(20, 1, 2001, skmd_id, 1024, 1024, 0);

    mgr.push_death_events(&[make_death_event(100, 20, 1, 0, 2001, DEATH_EXPLODE, false)]);
    mgr.push_explosion_events(&[M3ExplosionVisualEvent {
        tick: 100,
        origin: [1024, 1024, 0],
        max_radius: 512 * 4,
        strength: 900,
        velocity_scale: 1024,
        damage_type: 0,
    }]);
    let mut snap = test_snapshot(Vec::new());
    snap.projectiles.push(p_fresh);
    snap.tick = 100;
    mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 60.0);

    assert_eq!(
        mgr.last_stats().visually_gibbed_count,
        0,
        "intact DEATH_EXPLODE kill must not be immediately visually gibbed by its own blast"
    );
    assert_eq!(mgr.last_stats().active_count, 1);
    let mut bones = Vec::new();
    assert!(matches!(
        mgr.resolve_projectile_bones((20, 1), skmd_id, 0, &prepared, &mut bones),
        RagdollResolve::Pose { .. }
    ));

    for t in 101..=360 {
        snap.tick = t;
        mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 60.0);
    }
    assert_eq!(mgr.last_stats().sleeping_count, 1);

    let root_world = mgr
        .entries
        .values()
        .next()
        .and_then(|e| match &e.phase {
            RagdollPhase::Simulating { instance } => Some(instance.root_pos_world()),
            _ => None,
        })
        .expect("settled ragdoll");
    let half_w = f32::from(map.mesh.mesh.cell_width) * 0.5;
    let half_d = f32::from(map.mesh.mesh.cell_height) * 0.5;
    let rx = ((half_w - root_world[0]) * 512.0).round() as i32;
    let ry = ((root_world[2] + half_d) * 512.0).round() as i32;

    // Later explosion outside guaranteed gib ring (0.35..1.0) at 0.70 * R launches whole corpse.
    mgr.push_explosion_events(&[M3ExplosionVisualEvent {
        tick: 361,
        origin: [rx + (512.0 * 2.8) as i32, ry, 0],
        max_radius: 512 * 4,
        strength: 900,
        velocity_scale: 1024,
        damage_type: 0,
    }]);
    snap.tick = 361;
    mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 60.0);
    assert_eq!(mgr.last_stats().visually_gibbed_count, 0);
    assert_eq!(mgr.last_stats().active_count, 1);

    // Later point-blank explosion (< 0.35 * R) visually gibs the already-dead corpse.
    let root_now = mgr
        .entries
        .values()
        .next()
        .and_then(|e| match &e.phase {
            RagdollPhase::Simulating { instance } => Some(instance.root_pos_world()),
            _ => None,
        })
        .expect("active ragdoll");
    let rx2 = ((half_w - root_now[0]) * 512.0).round() as i32;
    let ry2 = ((root_now[2] + half_d) * 512.0).round() as i32;
    mgr.push_explosion_events(&[M3ExplosionVisualEvent {
        tick: 362,
        origin: [rx2, ry2, 0],
        max_radius: 512 * 4,
        strength: 900,
        velocity_scale: 1024,
        damage_type: 0,
    }]);
    snap.tick = 362;
    mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 60.0);
    assert_eq!(mgr.last_stats().visually_gibbed_count, 1);
}

#[test]
fn sim_gib_death_launches_horizontally_and_damps_resting_and_splashes_water() {
    let mut map = test_map();
    for cell in &mut map.mesh.mesh.cells {
        cell.flags = 0x0800;
        cell.physical_height = 0;
        cell.media_height = 512;
    }
    let skmd_id = FourCC(*b"wgib");
    let mut mgr = M3RagdollManager::new();
    mgr.insert_test_gib_profile(FourCC(*b"thrl"), skmd_id, None, None, None);
    mgr.set_test_water_splash_lpgr(FourCC(*b"warm"));

    let mut death_ev = make_death_event(10, 50, 1, 0, 0, DEATH_NORMAL, true);
    death_ev.monster_tag = FourCC(*b"thrl");
    mgr.push_death_events(&[death_ev]);
    let mut gib_proj = make_corpse_proj(60, 1, 0, skmd_id, 1024, 1024, 768);
    gib_proj.proj_tag = skmd_id;
    let mut m = make_monster(0, 1024, 1024, 0, false, *b"thrl");
    m.object_index = 50;
    let mut snap = test_snapshot(vec![m]);
    snap.tick = 10;
    snap.projectiles = vec![gib_proj.clone()];

    mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 60.0);
    let (p0, _) =
        mgr.resolve_sim_projectile_matrix(&map.archive, &map.mesh, None, &gib_proj, 1.0, 1.0);
    for t in 11..=70 {
        snap.tick = t;
        mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 60.0);
    }
    let (p1, _) =
        mgr.resolve_sim_projectile_matrix(&map.archive, &map.mesh, None, &gib_proj, 1.0, 1.0);
    let horiz_dist = ((p1[0] - p0[0]).powi(2) + (p1[2] - p0[2]).powi(2)).sqrt();
    assert!(
        horiz_dist > 0.35,
        "is_gibbed sim gib must scatter horizontally instead of dropping straight down (dist={horiz_dist:.3})"
    );
    assert!(
        !mgr.drain_pending_lpgrs().is_empty(),
        "gib crossing water surface must trigger water-entry splash lpgr"
    );

    let mut resting = make_corpse_proj(70, 1, 0, FourCC(*b"arrw"), 1024, 1024, 50);
    resting.proj_tag = FourCC(*b"arrw");
    resting.pitch = 8000;
    resting.roll = -6000;
    let x0 = mgr.smooth_sim_projectile_transform(&map.archive, &map.mesh, None, &resting, 1.0);
    mgr.last_frame_dt = 0.25;
    let x1 =
        mgr.smooth_sim_projectile_transform(&map.archive, &map.mesh, Some(&resting), &resting, 1.0);
    assert!(
        x1.pitch.abs() < x0.pitch.abs() * 0.5 && x1.roll.abs() < x0.roll.abs() * 0.5,
        "resting projectile pitch/roll must damp smoothly toward level (before=({}, {}), after=({}, {}))",
        x0.pitch,
        x0.roll,
        x1.pitch,
        x1.roll
    );
}

#[test]
fn resolve_sim_projectile_matrix_opt_fast_paths_stationary_unmanaged() {
    let map = test_map();
    let mut mgr = M3RagdollManager::new();
    let stationary = make_corpse_proj(42, 3, 0, FourCC(*b"arrw"), 1024, 1024, 50);
    let base =
        interpolate_projectile_transform(&map.mesh.mesh, Some(&stationary), &stationary, 0.375);

    assert!(
        mgr.resolve_sim_projectile_matrix_opt(
            &map.archive,
            &map.mesh,
            Some(&stationary),
            &stationary,
            &base,
            0.375,
            1.0,
        )
        .is_none(),
        "stationary unmanaged projectile with empty tracks must take fast path"
    );
    assert!(
        mgr.sim_gib_tracks.is_empty(),
        "fast path must not insert stationary unmanaged projectile into sim_gib_tracks"
    );

    let mut other_moving = make_corpse_proj(99, 1, 0, FourCC(*b"arrw"), 2048, 2048, 512);
    other_moving.vx = 32;
    let other_base = interpolate_projectile_transform(&map.mesh.mesh, None, &other_moving, 0.5);
    mgr.resolve_sim_projectile_matrix_opt(
        &map.archive,
        &map.mesh,
        None,
        &other_moving,
        &other_base,
        0.5,
        1.0,
    );
    assert_eq!(mgr.sim_gib_tracks.len(), 1);

    assert!(
        mgr.resolve_sim_projectile_matrix_opt(
            &map.archive,
            &map.mesh,
            Some(&stationary),
            &stationary,
            &base,
            0.375,
            1.0,
        )
        .is_none(),
        "stationary untracked projectile must still take fast path when other tracks exist"
    );
    assert_eq!(
        mgr.sim_gib_tracks.len(),
        1,
        "fast path must not insert untracked stationary projectile when tracks are non-empty"
    );
}

#[test]
fn resolve_sim_projectile_matrix_opt_preserves_tumblers_hermite_splash_and_settling() {
    let mut map = test_map();
    for cell in &mut map.mesh.mesh.cells {
        cell.flags = 0x0800;
        cell.physical_height = 0;
        cell.media_height = 512;
    }
    let mut mgr = M3RagdollManager::new();
    mgr.set_test_water_splash_lpgr(FourCC(*b"warm"));

    let skmd_id = FourCC(*b"wgib");
    mgr.insert_test_gib_profile(FourCC(*b"thrl"), skmd_id, None, None, None);
    let mut death_ev = make_death_event(10, 50, 1, 0, 0, DEATH_NORMAL, true);
    death_ev.monster_tag = FourCC(*b"thrl");
    mgr.push_death_events(&[death_ev]);
    let mut gib_proj = make_corpse_proj(60, 1, 0, skmd_id, 1024, 1024, 768);
    gib_proj.proj_tag = skmd_id;
    let mut m = make_monster(0, 1024, 1024, 0, false, *b"thrl");
    m.object_index = 50;
    let mut snap = test_snapshot(vec![m]);
    snap.tick = 10;
    snap.projectiles = vec![gib_proj.clone()];
    mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 60.0);

    let gib_base =
        interpolate_projectile_transform(&map.mesh.mesh, Some(&gib_proj), &gib_proj, 0.5);
    let (tumbler_pos, tumbler_mat) = mgr
        .resolve_sim_projectile_matrix_opt(
            &map.archive,
            &map.mesh,
            Some(&gib_proj),
            &gib_proj,
            &gib_base,
            0.5,
            1.5,
        )
        .expect("tracked gib tumbler must never be skipped even when sim proj is stationary");
    let expected_tumbler = mgr
        .sim_gib_tracks
        .get(&(60, 1))
        .and_then(|t| t.tumbler.as_ref())
        .expect("tumbler present");
    assert_eq!(tumbler_pos, expected_tumbler.pos);
    assert_eq!(tumbler_mat, scaled_tumbler_matrix(expected_tumbler, 1.5));

    let mut p_prev = make_corpse_proj(71, 2, 0, FourCC(*b"arrw"), 1024, 1024, 900);
    p_prev.vx = 128;
    p_prev.vz = -120;
    let mut p_cur = make_corpse_proj(71, 2, 0, FourCC(*b"arrw"), 1152, 1024, 780);
    p_cur.vx = 64;
    p_cur.vz = -200;
    let base_mid = interpolate_projectile_transform(&map.mesh.mesh, Some(&p_prev), &p_cur, 0.5);
    let mut reference_mgr = M3RagdollManager::new();
    let expected_xform = reference_mgr.smooth_sim_projectile_transform(
        &map.archive,
        &map.mesh,
        Some(&p_prev),
        &p_cur,
        0.5,
    );
    let (opt_pos, opt_mat) = mgr
        .resolve_sim_projectile_matrix_opt(
            &map.archive,
            &map.mesh,
            Some(&p_prev),
            &p_cur,
            &base_mid,
            0.5,
            1.0,
        )
        .expect("moving projectile must apply Hermite smoothing");
    assert_eq!(opt_pos, expected_xform.pos);
    assert_eq!(
        opt_mat,
        m3_model_matrix_ypr(
            expected_xform.pos,
            expected_xform.yaw,
            expected_xform.pitch,
            expected_xform.roll,
            1.0,
        )
    );

    let mut p_splash = p_cur.clone();
    p_splash.z = 256;
    p_splash.vz = -256;
    let base_splash =
        interpolate_projectile_transform(&map.mesh.mesh, Some(&p_cur), &p_splash, 1.0);
    mgr.last_frame_dt = 1.0 / 30.0;
    let _ = mgr.resolve_sim_projectile_matrix_opt(
        &map.archive,
        &map.mesh,
        Some(&p_cur),
        &p_splash,
        &base_splash,
        1.0,
        1.0,
    );
    assert!(
        !mgr.drain_pending_lpgrs().is_empty(),
        "moving projectile crossing water surface must emit water-entry splash lpgr"
    );

    let mut tilted_rest = make_corpse_proj(71, 2, 0, FourCC(*b"arrw"), 1152, 1024, 16);
    tilted_rest.pitch = 6000;
    tilted_rest.roll = -4000;
    let tilted_base =
        interpolate_projectile_transform(&map.mesh.mesh, Some(&tilted_rest), &tilted_rest, 1.0);
    mgr.last_frame_dt = 0.25;
    let mut last_settled = None;
    for _ in 0..12 {
        last_settled = mgr.resolve_sim_projectile_matrix_opt(
            &map.archive,
            &map.mesh,
            Some(&tilted_rest),
            &tilted_rest,
            &tilted_base,
            1.0,
            1.0,
        );
    }
    let settled_mat = last_settled.expect("tilted resting projectile keeps leveled matrix");
    assert!(
        mgr.sim_gib_tracks
            .get(&(71, 2))
            .is_some_and(|t| t.settled.is_some()),
        "damped tilted projectile must cache settled matrix"
    );
    let cached_mat = mgr
        .resolve_sim_projectile_matrix_opt(
            &map.archive,
            &map.mesh,
            Some(&tilted_rest),
            &tilted_rest,
            &tilted_base,
            0.5,
            1.0,
        )
        .expect("settled projectile returns cached matrix");
    assert_eq!(cached_mat, settled_mat);

    let mut disturbed = tilted_rest.clone();
    disturbed.x += 64;
    disturbed.vx = 64;
    let dist_base =
        interpolate_projectile_transform(&map.mesh.mesh, Some(&tilted_rest), &disturbed, 0.5);
    let _ = mgr.resolve_sim_projectile_matrix_opt(
        &map.archive,
        &map.mesh,
        Some(&tilted_rest),
        &disturbed,
        &dist_base,
        0.5,
        1.0,
    );
    assert!(
        mgr.sim_gib_tracks
            .get(&(71, 2))
            .is_some_and(|t| t.settled.is_none()),
        "moving disturbed projectile must invalidate settled cache"
    );

    let mut flat_proj = make_corpse_proj(72, 1, 0, FourCC(*b"arrw"), 1024, 1024, 64);
    flat_proj.vx = 20;
    let flat_move_base = interpolate_projectile_transform(&map.mesh.mesh, None, &flat_proj, 1.0);
    mgr.resolve_sim_projectile_matrix_opt(
        &map.archive,
        &map.mesh,
        None,
        &flat_proj,
        &flat_move_base,
        1.0,
        1.0,
    );
    assert!(mgr.sim_gib_tracks.contains_key(&(72, 1)));
    flat_proj.vx = 0;
    let flat_rest_base =
        interpolate_projectile_transform(&map.mesh.mesh, Some(&flat_proj), &flat_proj, 1.0);
    let settled_flat = mgr.resolve_sim_projectile_matrix_opt(
        &map.archive,
        &map.mesh,
        Some(&flat_proj),
        &flat_proj,
        &flat_rest_base,
        1.0,
        1.0,
    );
    assert!(
        settled_flat.is_none(),
        "flat resting projectile matching base transform must return None once settled"
    );
    assert!(
        !mgr.sim_gib_tracks.contains_key(&(72, 1)),
        "flat settled projectile must be removed from sim_gib_tracks"
    );
}

#[test]
fn sync_and_step_skips_reconciliation_on_unchanged_tick_and_swaps_seen_projectiles() {
    let map = test_map();
    let skmd_id = FourCC(*b"test");
    let part = humanoid_part();
    let mut mgr = M3RagdollManager::new();
    mgr.insert_test_skmd(skmd_id, std::slice::from_ref(&part), None);

    let mut snap = super::super::test_support::test_snapshot(Vec::new());
    snap.tick = 10;
    snap.projectiles
        .push(make_corpse_proj(42, 1, 777, skmd_id, 0, 0, 512));
    mgr.push_death_events(&[make_death_event(
        10,
        42,
        1,
        0,
        777,
        mandrake_m3_sim::DEATH_NORMAL,
        false,
    )]);

    mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 240.0);
    assert_eq!(mgr.reconcile_count(), 1);
    assert_eq!(mgr.entry_count(), 1);
    assert!(mgr.seen_sim_projectiles.contains(&(42, 1)));

    for _ in 0..7 {
        mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 240.0);
    }
    assert_eq!(
        mgr.reconcile_count(),
        1,
        "same tick with empty pending queues must skip table reconciliation"
    );
    assert_eq!(mgr.entry_count(), 1);

    snap.tick = 11;
    snap.projectiles.clear();
    mgr.sync_and_step(&map.archive, &map.mesh, &snap, None, 1.0, 1.0 / 240.0);
    assert_eq!(mgr.reconcile_count(), 2);
    assert_eq!(mgr.entry_count(), 0);
    assert!(!mgr.seen_sim_projectiles.contains(&(42, 1)));
}
