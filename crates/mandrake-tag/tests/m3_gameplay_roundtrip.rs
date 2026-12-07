use mandrake_common::FourCC;
use mandrake_tag::m3::{
    M3_TERRAIN_TILE_SIZE, M3EditableDamage, M3EditableLpgrTag, M3EditableMonsterAttack,
    M3EditableMonsterTag, M3EditableProjectileGroupPart, M3EditableProjectileGroupTag,
    M3EditableProjectileTag, M3EditableSceneryTag, M3EditableUnitTag, TxstFormat, TxstStack,
    TxstTag, TxstTexture, slice_colormap_to_txst, update_terrain_txst_tiles,
};

#[path = "../../mandrake-common/tests/support/require_data.rs"]
mod test_data;

fn fc(bytes: &[u8; 4]) -> FourCC {
    FourCC(*bytes)
}

#[test]
fn unit_mutation_round_trip() {
    let unit = M3EditableUnitTag {
        monster_tag: Some(fc(b"warr")),
        flags: 0x1234_5678,
        txst_slots: [
            Some(fc(b"tx00")),
            Some(fc(b"tx01")),
            Some(fc(b"tx02")),
            Some(fc(b"tx03")),
        ],
        primary_color: [0x1111, 0x2222, 0x3333],
        secondary_color: [0x4444, 0x5555, 0x6666],
        ..Default::default()
    };

    let bytes = unit.to_bytes();
    assert_eq!(bytes.len(), M3EditableUnitTag::SIZE);
    assert_eq!(&bytes[0x00..0x04], b"warr");
    assert_eq!(&bytes[0x08..0x0c], b"tx00");
    assert_eq!(&bytes[0x20..0x24], b"tx01");
    assert_eq!(&bytes[0x38..0x3c], b"tx02");
    assert_eq!(&bytes[0x50..0x54], b"tx03");

    let reparsed = M3EditableUnitTag::from_bytes(&bytes).expect("reparse unit");
    assert_eq!(reparsed.monster_tag, unit.monster_tag);
    assert_eq!(reparsed.flags, unit.flags);
    assert_eq!(reparsed.txst_slots, unit.txst_slots);
    assert_eq!(reparsed.primary_color, unit.primary_color);
    assert_eq!(reparsed.secondary_color, unit.secondary_color);
    assert_eq!(reparsed.to_bytes(), bytes);
}

#[test]
fn monster_mutation_round_trip() {
    let mut mons = M3EditableMonsterTag {
        flags: 0xdead_beef,
        skmd_tag: Some(fc(b"sk01")),
        radius: 256,
        ammo_min: 10,
        ammo_delta: 5,
        sight_range: 4096,
        turn_rate: 1024,
        movement_speed: 320,
        left_handed_fraction: 0x4000,
        height: 512,
        object_tag: Some(fc(b"ob01")),
        attack_count: 3,
        carry_class: 7,
        prgr_exploding: Some(fc(b"pgex")),
        max_ammo: 30,
        explode_threshold: 500,
        flinch_threshold: 200,
        prgr_dying: Some(fc(b"pgdy")),
        prgr_melee_death: Some(fc(b"pgmd")),
        stli_refs: [
            Some(fc(b"st00")),
            Some(fc(b"st01")),
            Some(fc(b"st02")),
            Some(fc(b"st03")),
        ],
        monster_class: 2,
        extra_prgr_refs: [
            Some(fc(b"ep00")),
            Some(fc(b"ep01")),
            Some(fc(b"ep02")),
            Some(fc(b"ep03")),
        ],
        proj_ammo: Some(fc(b"ammo")),
        lpgr_tag: Some(fc(b"lp01")),
        max_mana: 1000,
        mana_regen: 12,
        ammo_icon_tag: Some(fc(b"icon")),
        ..Default::default()
    };
    for (i, state) in mons.anim_states.iter_mut().enumerate() {
        *state = (i as i16) - 5;
    }
    for (i, cost) in mons.terrain_costs.iter_mut().enumerate() {
        *cost = (i as i8) - 4;
    }
    for (i, factor) in mons.terrain_speed_factors.iter_mut().enumerate() {
        *factor = (i as u8) * 16;
    }

    for (i, atk) in mons.attacks.iter_mut().enumerate() {
        let k = i as i16;
        *atk = M3EditableMonsterAttack {
            flags: 0x0200 + i as u16,
            miss_fraction: 0x1000 + i as u16,
            projectile_tag: Some(fc(&[b'p', b'r', b'0', b'0' + i as u8])),
            min_range: 100 + k,
            max_range: 2000 + k,
            repetitions: 1 + k,
            velocity_min: 300 + k,
            velocity_delta: 40 + k,
            error: 15 + k,
            recovery_time: 60 + k,
            recovery_exp: -3 - k,
            mana_cost: 25 + k,
            flags_3c: 0x0005 + i as u16,
            ..Default::default()
        };
    }

    for (i, sound) in mons.sound_tags.iter_mut().enumerate() {
        *sound = Some(fc(&[b's', b'n', b'0', b'0' + i as u8]));
    }

    let bytes = mons.to_bytes();
    assert_eq!(bytes.len(), M3EditableMonsterTag::SIZE);
    assert_eq!(&bytes[0x90..0x94], b"pr00");
    assert_eq!(&bytes[0xd0..0xd4], b"pr01");
    assert_eq!(&bytes[0x110..0x114], b"pr02");
    assert_eq!(&bytes[0x150..0x154], b"pr03");
    assert_eq!(&bytes[0x208..0x20c], b"lp01");
    assert_eq!(&bytes[0x20c..0x210], b"st03");
    assert_eq!(&bytes[0x210..0x214], b"ep03");
    assert_eq!(&bytes[0x228..0x22c], b"icon");

    let reparsed = M3EditableMonsterTag::from_bytes(&bytes).expect("reparse mons");
    assert_eq!(reparsed.flags, mons.flags);
    assert_eq!(reparsed.skmd_tag, mons.skmd_tag);
    assert_eq!(reparsed.anim_states, mons.anim_states);
    assert_eq!(reparsed.terrain_costs, mons.terrain_costs);
    assert_eq!(reparsed.radius, mons.radius);
    assert_eq!(reparsed.terrain_speed_factors, mons.terrain_speed_factors);
    assert_eq!(reparsed.ammo_min, mons.ammo_min);
    assert_eq!(reparsed.ammo_delta, mons.ammo_delta);
    assert_eq!(reparsed.sight_range, mons.sight_range);
    assert_eq!(reparsed.turn_rate, mons.turn_rate);
    assert_eq!(reparsed.movement_speed, mons.movement_speed);
    assert_eq!(reparsed.left_handed_fraction, mons.left_handed_fraction);
    assert_eq!(reparsed.height, mons.height);
    assert_eq!(reparsed.object_tag, mons.object_tag);
    assert_eq!(reparsed.attack_count, mons.attack_count);
    assert_eq!(reparsed.clamped_attack_count(), 3);
    assert_eq!(reparsed.carry_class, mons.carry_class);
    for (got, want) in reparsed.attacks.iter().zip(&mons.attacks) {
        assert_eq!(got.flags, want.flags);
        assert_eq!(got.miss_fraction, want.miss_fraction);
        assert_eq!(got.projectile_tag, want.projectile_tag);
        assert_eq!(got.min_range, want.min_range);
        assert_eq!(got.max_range, want.max_range);
        assert_eq!(got.repetitions, want.repetitions);
        assert_eq!(got.velocity_min, want.velocity_min);
        assert_eq!(got.velocity_delta, want.velocity_delta);
        assert_eq!(got.error, want.error);
        assert_eq!(got.recovery_time, want.recovery_time);
        assert_eq!(got.recovery_exp, want.recovery_exp);
        assert_eq!(got.mana_cost, want.mana_cost);
        assert_eq!(got.flags_3c, want.flags_3c);
    }
    assert_eq!(reparsed.prgr_exploding, mons.prgr_exploding);
    assert_eq!(reparsed.max_ammo, mons.max_ammo);
    assert_eq!(reparsed.explode_threshold, mons.explode_threshold);
    assert_eq!(reparsed.flinch_threshold, mons.flinch_threshold);
    assert_eq!(reparsed.prgr_dying, mons.prgr_dying);
    assert_eq!(reparsed.prgr_melee_death, mons.prgr_melee_death);
    assert_eq!(reparsed.stli_refs, mons.stli_refs);
    assert_eq!(reparsed.monster_class, mons.monster_class);
    assert_eq!(reparsed.sound_tags, mons.sound_tags);
    assert_eq!(reparsed.extra_prgr_refs, mons.extra_prgr_refs);
    assert_eq!(reparsed.proj_ammo, mons.proj_ammo);
    assert_eq!(reparsed.lpgr_tag, mons.lpgr_tag);
    assert_eq!(reparsed.max_mana, mons.max_mana);
    assert_eq!(reparsed.mana_regen, mons.mana_regen);
    assert_eq!(reparsed.ammo_icon_tag, mons.ammo_icon_tag);
    assert_eq!(reparsed.to_bytes(), bytes);
}

#[test]
fn projectile_mutation_round_trip() {
    let proj = M3EditableProjectileTag {
        flags: 0x8000_2021,
        visual_tag: Some(fc(b"visu")),
        sequences: [1, 2, -1],
        media_group_type: 2,
        detonation_group: Some(fc(b"detg")),
        contrail_tag: Some(fc(b"ctra")),
        contrail_ticks: 4,
        contrail_count: 12,
        object_tag: Some(fc(b"pobj")),
        speed: 512,
        speed_delta: 64,
        velocity_error: 32,
        carry_class: 3,
        impact_chance: 0x8000,
        collision_chance: 0xffff,
        media_chance: 0x4000,
        group_scale: 256,
        class: 8,
        lightning_tag: Some(fc(b"ltng")),
        sounds: [Some(fc(b"snd0")), Some(fc(b"snd1")), Some(fc(b"snd2"))],
        anim_speed: 256,
        anim_speed_delta: 16,
        lifespan: 120,
        lifespan_delta: 30,
        contrail_fraction: 0x7000,
        contrail_fraction_target: 0x2000,
        contrail_fraction_step: 0x0400,
        turn_rate: 0x0200,
        secondary_projectile: Some(fc(b"secp")),
        secondary_group: Some(fc(b"secg")),
        txst_64: Some(fc(b"tx64")),
        damage: M3EditableDamage {
            damage_type: 5,
            flags: 0x1008,
            damage_min: 128,
            damage_delta: 26,
            radius_min: 512,
            radius_delta: 64,
            rate_of_expansion: 100,
            velocity_scale: 256,
        },
        artifact_tag: Some(fc(b"arti")),
        prgr_7c: Some(fc(b"pg7c")),
        texture_stack: Some(fc(b"tx80")),
        delay: 15,
        delay_delta: 5,
        lpgr_tag: Some(fc(b"lpg1")),
        extra_scale: 384,
        ..Default::default()
    };

    let bytes = proj.to_bytes();
    assert_eq!(bytes.len(), M3EditableProjectileTag::SIZE);
    let reparsed = M3EditableProjectileTag::from_bytes(&bytes).expect("reparse proj");
    assert_eq!(reparsed.flags, proj.flags);
    assert_eq!(reparsed.visual_tag, proj.visual_tag);
    assert_eq!(reparsed.sequences, proj.sequences);
    assert_eq!(reparsed.media_group_type, proj.media_group_type);
    assert_eq!(reparsed.detonation_group, proj.detonation_group);
    assert_eq!(reparsed.contrail_tag, proj.contrail_tag);
    assert_eq!(reparsed.contrail_ticks, proj.contrail_ticks);
    assert_eq!(reparsed.contrail_count, proj.contrail_count);
    assert_eq!(reparsed.object_tag, proj.object_tag);
    assert_eq!(reparsed.speed, proj.speed);
    assert_eq!(reparsed.speed_delta, proj.speed_delta);
    assert_eq!(reparsed.velocity_error, proj.velocity_error);
    assert_eq!(reparsed.carry_class, proj.carry_class);
    assert_eq!(reparsed.impact_chance, proj.impact_chance);
    assert_eq!(reparsed.collision_chance, proj.collision_chance);
    assert_eq!(reparsed.media_chance, proj.media_chance);
    assert_eq!(reparsed.group_scale, proj.group_scale);
    assert_eq!(reparsed.class, proj.class);
    assert_eq!(reparsed.lightning_tag, proj.lightning_tag);
    assert_eq!(reparsed.sounds, proj.sounds);
    assert_eq!(reparsed.anim_speed, proj.anim_speed);
    assert_eq!(reparsed.anim_speed_delta, proj.anim_speed_delta);
    assert_eq!(reparsed.lifespan, proj.lifespan);
    assert_eq!(reparsed.lifespan_delta, proj.lifespan_delta);
    assert_eq!(reparsed.contrail_fraction, proj.contrail_fraction);
    assert_eq!(
        reparsed.contrail_fraction_target,
        proj.contrail_fraction_target
    );
    assert_eq!(reparsed.contrail_fraction_step, proj.contrail_fraction_step);
    assert_eq!(reparsed.turn_rate, proj.turn_rate);
    assert_eq!(reparsed.secondary_projectile, proj.secondary_projectile);
    assert_eq!(reparsed.secondary_group, proj.secondary_group);
    assert_eq!(reparsed.txst_64, proj.txst_64);
    assert_eq!(reparsed.damage, proj.damage);
    assert_eq!(reparsed.artifact_tag, proj.artifact_tag);
    assert_eq!(reparsed.prgr_7c, proj.prgr_7c);
    assert_eq!(reparsed.texture_stack, proj.texture_stack);
    assert_eq!(reparsed.delay, proj.delay);
    assert_eq!(reparsed.delay_delta, proj.delay_delta);
    assert_eq!(reparsed.lpgr_tag, proj.lpgr_tag);
    assert_eq!(reparsed.extra_scale, proj.extra_scale);
    assert_eq!(reparsed.to_bytes(), bytes);
}

#[test]
fn projectile_group_mutation_and_part_cap_round_trip() {
    let mut prgr = M3EditableProjectileGroupTag {
        flags: 0x0000_0007,
        mesh_effect: Some(fc(b"meef")),
        sound: Some(fc(b"sndg")),
        local_group: Some(fc(b"lpgr")),
        ..Default::default()
    };

    for i in 0..16 {
        let part = M3EditableProjectileGroupPart {
            projectile_tag: Some(fc(&[
                b'p',
                b'0',
                b'0' + (i / 10) as u8,
                b'0' + (i % 10) as u8,
            ])),
            flags: 1 + i as u32,
            count_min: 2 + i as i16,
            count_delta: i as i16,
            height_min: 128 + i as i16,
            height_delta: 16 + i as i16,
            threshold: 0x8000 + i as u16,
            alt_projectile_tag: Some(fc(&[
                b'a',
                b'0',
                b'0' + (i / 10) as u8,
                b'0' + (i % 10) as u8,
            ])),
            ..Default::default()
        };
        prgr.parts.push(part);
    }

    assert_eq!(prgr.part_count(), M3EditableProjectileGroupTag::MAX_PARTS);
    let bytes = prgr.to_bytes();
    assert_eq!(bytes.len(), M3EditableProjectileGroupTag::SIZE);

    let reparsed = M3EditableProjectileGroupTag::from_bytes(&bytes).expect("reparse prgr");
    assert_eq!(reparsed.flags, prgr.flags);
    assert_eq!(reparsed.mesh_effect, prgr.mesh_effect);
    assert_eq!(reparsed.sound, prgr.sound);
    assert_eq!(reparsed.local_group, prgr.local_group);
    assert_eq!(
        reparsed.parts.len(),
        M3EditableProjectileGroupTag::MAX_PARTS
    );
    for (got, want) in reparsed.parts.iter().zip(prgr.parts.iter().take(15)) {
        assert_eq!(got.projectile_tag, want.projectile_tag);
        assert_eq!(got.flags, want.flags);
        assert_eq!(got.count_min, want.count_min);
        assert_eq!(got.count_delta, want.count_delta);
        assert_eq!(got.height_min, want.height_min);
        assert_eq!(got.height_delta, want.height_delta);
        assert_eq!(got.threshold, want.threshold);
        assert_eq!(got.alt_projectile_tag, want.alt_projectile_tag);
    }
    assert_eq!(reparsed.to_bytes(), bytes);
}

#[test]
fn lpgr_mutation_round_trip() {
    let lpgr = M3EditableLpgrTag {
        flags: 0x4003_10c8,
        sprite_tag: Some(fc(b"sp01")),
        physics_tag: Some(fc(b"ph01")),
        scale_base: 256,
        scale_delta: 32,
        target_count_base: 24,
        target_count_delta: 8,
        initial_radius_base: 1024,
        initial_radius_delta: 512,
        lifespan_base: 90,
        lifespan_delta: 30,
        z_offset: -64,
        fade_in_base: 15,
        fade_in_delta: 5,
        fade_out_base: 20,
        fade_out_delta: 10,
        duration_base: 300,
        duration_delta: 60,
        z_vel: 12,
        z_accel: -2,
        delay_base: 6,
        delay_delta: 3,
        next_lpgr_tag: Some(fc(b"lp02")),
        local_light_tag: Some(fc(b"ll01")),
        ..Default::default()
    };

    let bytes = lpgr.to_bytes();
    assert_eq!(bytes.len(), M3EditableLpgrTag::SIZE);

    let reparsed = M3EditableLpgrTag::from_bytes(&bytes).expect("reparse lpgr");
    assert_eq!(reparsed.flags, lpgr.flags);
    assert_eq!(reparsed.sprite_tag, lpgr.sprite_tag);
    assert_eq!(reparsed.physics_tag, lpgr.physics_tag);
    assert_eq!(reparsed.scale_base, lpgr.scale_base);
    assert_eq!(reparsed.scale_delta, lpgr.scale_delta);
    assert_eq!(reparsed.target_count_base, lpgr.target_count_base);
    assert_eq!(reparsed.target_count_delta, lpgr.target_count_delta);
    assert_eq!(reparsed.initial_radius_base, lpgr.initial_radius_base);
    assert_eq!(reparsed.initial_radius_delta, lpgr.initial_radius_delta);
    assert_eq!(reparsed.lifespan_base, lpgr.lifespan_base);
    assert_eq!(reparsed.lifespan_delta, lpgr.lifespan_delta);
    assert_eq!(reparsed.z_offset, lpgr.z_offset);
    assert_eq!(reparsed.fade_in_base, lpgr.fade_in_base);
    assert_eq!(reparsed.fade_in_delta, lpgr.fade_in_delta);
    assert_eq!(reparsed.fade_out_base, lpgr.fade_out_base);
    assert_eq!(reparsed.fade_out_delta, lpgr.fade_out_delta);
    assert_eq!(reparsed.duration_base, lpgr.duration_base);
    assert_eq!(reparsed.duration_delta, lpgr.duration_delta);
    assert_eq!(reparsed.z_vel, lpgr.z_vel);
    assert_eq!(reparsed.z_accel, lpgr.z_accel);
    assert_eq!(reparsed.delay_base, lpgr.delay_base);
    assert_eq!(reparsed.delay_delta, lpgr.delay_delta);
    assert_eq!(reparsed.next_lpgr_tag, lpgr.next_lpgr_tag);
    assert_eq!(reparsed.local_light_tag, lpgr.local_light_tag);
    assert_eq!(reparsed.to_bytes(), bytes);
}

#[test]
fn scenery_mutation_round_trip() {
    let scen = M3EditableSceneryTag {
        flags: 0x0000_1234,
        sound_or_core_tag: Some(fc(b"core")),
        object_tag: Some(fc(b"sobj")),
        projectile_tag: Some(fc(b"sprj")),
        prgr_tags: [
            Some(fc(b"pg00")),
            Some(fc(b"pg01")),
            Some(fc(b"pg02")),
            Some(fc(b"pg03")),
        ],
        sequence_index: 2,
        destroyed_sequence_index: 4,
        skmd_tags: [Some(fc(b"sk00")), Some(fc(b"sk01")), Some(fc(b"sk02"))],
        ..Default::default()
    };

    let bytes = scen.to_bytes();
    assert_eq!(bytes.len(), M3EditableSceneryTag::SIZE);

    let reparsed = M3EditableSceneryTag::from_bytes(&bytes).expect("reparse scen");
    assert_eq!(reparsed.flags, scen.flags);
    assert_eq!(reparsed.sound_or_core_tag, scen.sound_or_core_tag);
    assert_eq!(reparsed.object_tag, scen.object_tag);
    assert_eq!(reparsed.projectile_tag, scen.projectile_tag);
    assert_eq!(reparsed.prgr_tags, scen.prgr_tags);
    assert_eq!(reparsed.sequence_index, scen.sequence_index);
    assert_eq!(
        reparsed.destroyed_sequence_index,
        scen.destroyed_sequence_index
    );
    assert_eq!(reparsed.skmd_tags, scen.skmd_tags);
    assert_eq!(reparsed.to_bytes(), bytes);
}

fn stitch_txst_rgba(txst: &TxstTag, tiles_x: usize, tiles_y: usize) -> Vec<u8> {
    let out_w = tiles_x * M3_TERRAIN_TILE_SIZE;
    let out_h = tiles_y * M3_TERRAIN_TILE_SIZE;
    let mut stitched = vec![0u8; out_w * out_h * 4];
    for ty in 0..tiles_y {
        for tx in 0..tiles_x {
            let stack_idx = ty * tiles_x + (tiles_x - 1 - tx);
            let tile_px = txst.stacks[stack_idx].textures[0]
                .decode_rgba()
                .expect("decode base tile");
            for y in 0..M3_TERRAIN_TILE_SIZE {
                for x in 0..M3_TERRAIN_TILE_SIZE {
                    let src = (y * M3_TERRAIN_TILE_SIZE + x) * 4;
                    let dst = ((ty * M3_TERRAIN_TILE_SIZE + y) * out_w
                        + tx * M3_TERRAIN_TILE_SIZE
                        + (M3_TERRAIN_TILE_SIZE - 1 - x))
                        * 4;
                    stitched[dst..dst + 4].copy_from_slice(&tile_px[src..src + 4]);
                }
            }
        }
    }
    stitched
}

#[test]
fn update_terrain_txst_tiles_preserves_untouched_tiles_flags_and_detail_masks() {
    let submesh_w = 2usize;
    let submesh_h = 2usize;
    let tiles_x = submesh_w * 2;
    let tiles_y = submesh_h * 2;
    let full_w = tiles_x * M3_TERRAIN_TILE_SIZE;
    let full_h = tiles_y * M3_TERRAIN_TILE_SIZE;

    let mut stitched = vec![0u8; full_w * full_h * 4];
    for px in stitched.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&[90, 110, 130, 255]);
    }

    let mut txst = slice_colormap_to_txst(
        &stitched,
        full_w as u32,
        full_h as u32,
        submesh_w as u16,
        submesh_h as u16,
        90,
    )
    .expect("initial slice");

    for (idx, stack) in txst.stacks.iter_mut().enumerate() {
        stack.flags = (0x100 + idx) as u16;
        stack.textures[0].flags = (0x20 + idx) as u16;
        stack.textures[0].metadata = [idx as u32, idx as u32 + 1, idx as u32 + 2];
        stack.textures.push(TxstTexture {
            format: TxstFormat::Raw8,
            flags: 0x0100 | (idx as u16 & 0x0f),
            width: 16,
            height: 16,
            metadata: [11, 22, 33],
            data: vec![(idx as u8).wrapping_mul(13); 16 * 16],
        });
        stack.textures.push(TxstTexture {
            format: TxstFormat::Raw8,
            flags: 0x0101,
            width: 8,
            height: 8,
            metadata: [44, 55, 66],
            data: vec![(idx as u8).wrapping_add(7); 8 * 8],
        });
    }
    let original = txst.clone();

    let paint_asymmetric_tile = |buf: &mut [u8], tx: usize, ty: usize| {
        for yy in 0..M3_TERRAIN_TILE_SIZE {
            for xx in 0..M3_TERRAIN_TILE_SIZE {
                let color = match (xx < 64, yy < 64) {
                    (true, true) => [230, 25, 25, 255],
                    (false, true) => [25, 230, 25, 255],
                    (true, false) => [25, 25, 230, 255],
                    (false, false) => [230, 230, 25, 255],
                };
                let gx = tx * M3_TERRAIN_TILE_SIZE + xx;
                let gy = ty * M3_TERRAIN_TILE_SIZE + yy;
                let off = (gy * full_w + gx) * 4;
                buf[off..off + 4].copy_from_slice(&color);
            }
        }
    };
    paint_asymmetric_tile(&mut stitched, 1, 0);
    paint_asymmetric_tile(&mut stitched, 3, 2);

    update_terrain_txst_tiles(
        &mut txst,
        submesh_w,
        submesh_h,
        &stitched,
        &[(1, 0), (3, 2), (1, 0)],
        95,
    )
    .expect("update dirty tiles");

    let stack_index = |tx: usize, ty: usize| ty * tiles_x + (tiles_x - 1 - tx);
    let dirty_stack_a = stack_index(1, 0);
    let dirty_stack_b = stack_index(3, 2);

    for (idx, (got, orig)) in txst.stacks.iter().zip(&original.stacks).enumerate() {
        assert_eq!(got.flags, orig.flags, "stack {idx} flags must be preserved");
        assert_eq!(
            got.textures[1..],
            orig.textures[1..],
            "stack {idx} detail masks must be preserved verbatim"
        );
        if idx == dirty_stack_a || idx == dirty_stack_b {
            assert_eq!(got.textures[0].flags, orig.textures[0].flags);
            assert_eq!(got.textures[0].metadata, orig.textures[0].metadata);
            assert_ne!(
                got.textures[0].data, orig.textures[0].data,
                "dirty stack {idx} base texture should be re-encoded"
            );
        } else {
            assert_eq!(got, orig, "untouched stack {idx} must be byte-identical");
        }
    }

    let decoded = stitch_txst_rgba(&txst, tiles_x, tiles_y);
    let sample = |x: usize, y: usize| -> [u8; 3] {
        let off = (y * full_w + x) * 4;
        [decoded[off], decoded[off + 1], decoded[off + 2]]
    };

    for (tx, ty) in [(1usize, 0usize), (3usize, 2usize)] {
        let ox = tx * M3_TERRAIN_TILE_SIZE;
        let oy = ty * M3_TERRAIN_TILE_SIZE;
        let tl = sample(ox + 20, oy + 20);
        let tr = sample(ox + 108, oy + 20);
        let bl = sample(ox + 20, oy + 108);
        let br = sample(ox + 108, oy + 108);
        assert!(
            tl[0] > 190 && tl[1] < 60 && tl[2] < 60,
            "({tx},{ty}) tl={tl:?}"
        );
        assert!(
            tr[0] < 60 && tr[1] > 190 && tr[2] < 60,
            "({tx},{ty}) tr={tr:?}"
        );
        assert!(
            bl[0] < 60 && bl[1] < 60 && bl[2] > 190,
            "({tx},{ty}) bl={bl:?}"
        );
        assert!(
            br[0] > 190 && br[1] > 190 && br[2] < 60,
            "({tx},{ty}) br={br:?}"
        );
    }

    let untouched = sample(20, 20);
    assert!(
        (untouched[0] as i16 - 90).abs() < 12
            && (untouched[1] as i16 - 110).abs() < 12
            && (untouched[2] as i16 - 130).abs() < 12,
        "untouched tile shifted: {untouched:?}"
    );

    let before_err = txst.clone();
    assert!(
        update_terrain_txst_tiles(
            &mut txst,
            submesh_w,
            submesh_h,
            &stitched,
            &[(0, 0), (4, 0)],
            90
        )
        .is_err()
    );
    assert_eq!(txst, before_err, "failed update must leave txst untouched");
    assert!(update_terrain_txst_tiles(&mut txst, 0, submesh_h, &stitched, &[], 90).is_err());
    assert!(
        update_terrain_txst_tiles(&mut txst, submesh_w, submesh_h, &[], &[(0, 0)], 90).is_err()
    );
    assert!(update_terrain_txst_tiles(&mut txst, submesh_w, submesh_h, &stitched, &[], 90).is_ok());
    assert_eq!(txst, before_err);

    let empty_stack_txst = TxstTag {
        stacks: vec![TxstStack {
            flags: 7,
            textures: Vec::new(),
        }],
    };
    let mut small_txst = TxstTag {
        stacks: vec![empty_stack_txst.stacks[0].clone(); 4],
    };
    let small_rgba = vec![200u8; 256 * 256 * 4];
    update_terrain_txst_tiles(&mut small_txst, 1, 1, &small_rgba, &[(0, 0)], 90)
        .expect("populate empty stack base texture");
    assert_eq!(small_txst.stacks[1].flags, 7);
    assert_eq!(small_txst.stacks[1].textures.len(), 1);
    assert!(small_txst.stacks[0].textures.is_empty());
}
