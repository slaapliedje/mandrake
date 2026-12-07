use std::collections::{HashMap, HashSet};

use mandrake_common::FourCC;
use mandrake_m3_render::lpgr::{
    LPGR_FLAG_DECREMENT_TARGET_ON_DEATH, LPGR_FLAG_DIES_WHEN_EMPTY, LPGR_FLAG_FADE_IN_COUNT,
    LPGR_FLAG_FADE_OUT_COUNT, LPGR_FLAG_FADE_OUT_STOP_SPAWN, LPGR_FLAG_HAS_FADE_IN,
    LPGR_FLAG_HAS_FADE_OUT, LPGR_FLAG_HAS_LIFESPAN, LPGR_FLAG_IS_SPRITE, LPGR_FLAG_TRACKS_AGE,
    LpgrDef, SpriAnimDef, SpriLayerDef,
};
use mandrake_m3_render::{
    LpgrGroup, LpgrGroupState, SpriDef, VOLUME_KIND_EXPLOSION, VOLUME_KIND_FIREBALL,
    VOLUME_KIND_FLAME_CROWN, VOLUME_KIND_MAGIC_BLAST, VOLUME_KIND_RIBBON, VOLUME_KIND_SMOKE,
};
use mandrake_m3_sim::M3FireCellSnapshot;
use mandrake_tag::Myth2Cell;

use crate::fire_fx::{add3, dot3, len3, normalize3, smoothstep_f32, sub3};

use super::lpgr::{effective_group_fade, emit_explosion_sparks};
use super::*;

fn test_mesh() -> mandrake_tag::mesh::MeshTag {
    let cells = vec![Myth2Cell::default(); 16];
    mandrake_tag::mesh::MeshTag {
        mesh_id: FourCC(*b"test"),
        landscape_tag: FourCC([0; 4]),
        media_tag: FourCC([0; 4]),
        submesh_w: 1,
        submesh_h: 1,
        cell_width: 4,
        cell_height: 4,
        total_cells: 16,
        mesh_offset: 0,
        mesh_size: 0,
        cells,
        palette_count: 0,
        palette_offset: 0,
        marker_count: 0,
        marker_offset: 0,
        palettes: Vec::new(),
        markers: Vec::new(),
        string_list_tag: None,
        overhead_tag: None,
        pregame_story_tag: None,
        postgame_tag: None,
        next_mesh_id: None,
        landscape_shading: Default::default(),
        reverb: None,
    }
}

fn test_spri(durations: &[i32], flags: u32, loop_count: i32) -> SpriDef {
    let n = durations.len();
    SpriDef {
        layers: vec![SpriLayerDef {
            base_size: [1.0, 1.0],
            anchor: [0.5, 0.5],
            texture_stack: None,
            stack_index: 0,
            texture_index: 0,
        }],
        anims: vec![SpriAnimDef {
            weight: 100,
            loop_count,
            flags,
            layer_indices: vec![0; n],
            durations: durations.to_vec(),
            colors: vec![[1.0, 1.0, 1.0, 1.0]; n],
            rotations_rad: vec![0.0; n],
            scales: vec![1.0; n],
        }],
        total_weight: 100,
    }
}

fn smoke_shader_fade(age: f32, params_w: f32) -> f32 {
    let fade_t = 1.0 - smoothstep_f32(0.42, 0.97, age.clamp(0.0, 1.0));
    params_w * fade_t * fade_t * smoothstep_f32(0.0, 0.08, age.clamp(0.0, 1.0) + 0.04)
}

fn explosion_shader_fade(age: f32, params_w: f32) -> f32 {
    let life_t = 1.0 - smoothstep_f32(0.50, 0.97, age.clamp(0.0, 1.0));
    life_t * life_t * params_w
}

fn magic_blast_shader_fade(age: f32, params_w: f32) -> f32 {
    let life_t = 1.0 - smoothstep_f32(0.56, 0.97, age.clamp(0.0, 1.0));
    life_t * life_t * params_w
}

#[test]
fn smoke_puff_selection_never_pulls_reserves_when_siblings_expire() {
    let mesh = test_mesh();
    let def = LpgrDef {
        flags: LPGR_FLAG_IS_SPRITE
            | LPGR_FLAG_DECREMENT_TARGET_ON_DEATH
            | LPGR_FLAG_HAS_LIFESPAN
            | LPGR_FLAG_TRACKS_AGE
            | LPGR_FLAG_DIES_WHEN_EMPTY,
        sprite_tag: Some(*b"exse"),
        physics_tag: None,
        scale_base: 256,
        scale_delta: 0,
        target_count_base: 14,
        target_count_delta: 0,
        initial_radius_base: 64,
        initial_radius_delta: 64,
        lifespan_base: 12,
        lifespan_delta: 16,
        z_offset: 0,
        fade_in_base: 0,
        fade_in_delta: 0,
        fade_out_base: 0,
        fade_out_delta: 0,
        duration_base: 0,
        duration_delta: 0,
        z_vel: 0,
        z_accel: 0,
        delay_base: 0,
        delay_delta: 0,
        next_lpgr_tag: None,
        local_light_tag: None,
    };
    let mut group = LpgrGroup::new(def, None, None, [1024, 1024, 256], 0, None, 42);
    assert_eq!(group.particles.len(), 14);

    let mut initial_seeds: Option<HashSet<u32>> = None;
    let mut prev_alive_count = group.particles.len();
    let mut saw_partial_death = false;

    for tick in 0..45 {
        let mut ground_cards = Vec::new();
        let mut vols = Vec::new();
        let mut sparks = Vec::new();
        collect_lpgr_enhanced_fire(
            FourCC(*b"exse"),
            &group,
            None,
            &mesh,
            0.0,
            tick as f32 / 30.0,
            99,
            GroundFireMotionState::Landed {
                elapsed_ticks: group.total_ticks as f32,
                just_landed: false,
            },
            None,
            &mut ground_cards,
            &mut vols,
            &mut sparks,
        );
        assert!(
            vols.len() <= 5,
            "explosion smoke must emit at most 5 puffs, got {}",
            vols.len()
        );
        let active_seeds: HashSet<u32> = vols.iter().map(|v| v.lean_seed[3].to_bits()).collect();
        if let Some(ref init) = initial_seeds {
            for s in &active_seeds {
                assert!(
                    init.contains(s),
                    "tick {tick}: reserve particle popped in after siblings died"
                );
            }
        } else {
            assert_eq!(active_seeds.len(), 5);
            initial_seeds = Some(active_seeds);
        }
        if group.particles.len() < prev_alive_count && !group.particles.is_empty() {
            saw_partial_death = true;
        }
        prev_alive_count = group.particles.len();
        group.step_tick(None, |_, _| 0);
        if group.state == LpgrGroupState::Dead {
            break;
        }
    }
    assert!(
        saw_partial_death,
        "test must exercise staggered sibling deaths"
    );
}

#[test]
fn smoke_puffs_fade_monotonically_to_zero_before_death_including_spri_limit() {
    let mesh = test_mesh();
    let spri = test_spri(&[4, 4, 4, 4], 2, 1);
    let def = LpgrDef {
        flags: LPGR_FLAG_IS_SPRITE
            | LPGR_FLAG_DECREMENT_TARGET_ON_DEATH
            | LPGR_FLAG_HAS_LIFESPAN
            | LPGR_FLAG_TRACKS_AGE
            | LPGR_FLAG_DIES_WHEN_EMPTY,
        sprite_tag: Some(*b"exse"),
        physics_tag: None,
        scale_base: 384,
        scale_delta: 128,
        target_count_base: 12,
        target_count_delta: 0,
        initial_radius_base: 64,
        initial_radius_delta: 32,
        lifespan_base: 30,
        lifespan_delta: 10,
        z_offset: 0,
        fade_in_base: 0,
        fade_in_delta: 0,
        fade_out_base: 0,
        fade_out_delta: 0,
        duration_base: 0,
        duration_delta: 0,
        z_vel: 0,
        z_accel: 0,
        delay_base: 0,
        delay_delta: 0,
        next_lpgr_tag: None,
        local_light_tag: None,
    };
    let mut group = LpgrGroup::new(def, None, Some(&spri), [1024, 1024, 256], 0, None, 7);
    let mut last_fade_by_seed: HashMap<u32, f32> = HashMap::new();
    let mut max_age_seen = 0.0f32;

    for tick in 0..35 {
        let mut ground_cards = Vec::new();
        let mut vols = Vec::new();
        let mut sparks = Vec::new();
        collect_lpgr_enhanced_fire(
            FourCC(*b"exse"),
            &group,
            Some(&spri),
            &mesh,
            1.0,
            tick as f32 / 30.0,
            123,
            GroundFireMotionState::Landed {
                elapsed_ticks: group.total_ticks as f32,
                just_landed: false,
            },
            None,
            &mut ground_cards,
            &mut vols,
            &mut sparks,
        );
        let mut seen_this_tick = HashSet::new();
        for v in &vols {
            let key = v.lean_seed[3].to_bits();
            let age = v.extents_age[3];
            max_age_seen = max_age_seen.max(age);
            let eff_fade = smoke_shader_fade(age, v.params[3]);
            seen_this_tick.insert(key);
            if age >= 0.42
                && let Some(&prev) = last_fade_by_seed.get(&key)
            {
                assert!(
                    eff_fade <= prev + 1e-5,
                    "tick {tick}: smoke puff fade increased during tail ({prev} -> {eff_fade})"
                );
            }
            last_fade_by_seed.insert(key, eff_fade);
        }
        for (&seed, &last_fade) in &last_fade_by_seed {
            if !seen_this_tick.contains(&seed) {
                assert!(
                    last_fade < 0.02,
                    "tick {tick}: smoke puff disappeared while still opaque (last_fade={last_fade})"
                );
            }
        }
        group.step_tick(Some(&spri), |_, _| 0);
        if group.state == LpgrGroupState::Dead {
            break;
        }
    }
    assert!(
        max_age_seen > 0.85,
        "puffs must progress into fade-out tail"
    );
    for (&_, &last_fade) in &last_fade_by_seed {
        assert!(
            last_fade < 0.02,
            "every smoke puff must hit near-zero opacity before group death (got {last_fade})"
        );
    }
}

#[test]
fn explosion_core_and_lobes_advance_monotonically_and_fade_to_zero_before_death() {
    let mesh = test_mesh();
    for &(tag, durations, fade_in, life) in &[
        (*b"waex", &[6i32, 8, 6][..], 8i16, 20i32),
        (*b"exhd", &[2i32, 2, 2][..], 0i16, 12i32),
    ] {
        let spri = test_spri(durations, 2, 1);
        let flags = LPGR_FLAG_IS_SPRITE
            | LPGR_FLAG_DECREMENT_TARGET_ON_DEATH
            | LPGR_FLAG_HAS_LIFESPAN
            | LPGR_FLAG_TRACKS_AGE
            | LPGR_FLAG_DIES_WHEN_EMPTY
            | if fade_in > 0 {
                LPGR_FLAG_HAS_FADE_IN
                    | LPGR_FLAG_FADE_IN_COUNT
                    | LPGR_FLAG_HAS_FADE_OUT
                    | LPGR_FLAG_FADE_OUT_COUNT
                    | LPGR_FLAG_FADE_OUT_STOP_SPAWN
            } else {
                0
            };
        let def = LpgrDef {
            flags,
            sprite_tag: Some(tag),
            physics_tag: None,
            scale_base: 512,
            scale_delta: 0,
            target_count_base: 12,
            target_count_delta: 0,
            initial_radius_base: 32,
            initial_radius_delta: 32,
            lifespan_base: life,
            lifespan_delta: 0,
            z_offset: 0,
            fade_in_base: fade_in,
            fade_in_delta: 0,
            fade_out_base: 10,
            fade_out_delta: 0,
            duration_base: 0,
            duration_delta: 0,
            z_vel: 0,
            z_accel: 0,
            delay_base: 0,
            delay_delta: 0,
            next_lpgr_tag: None,
            local_light_tag: None,
        };
        let mut group = LpgrGroup::new(def, None, Some(&spri), [1024, 1024, 256], 0, None, 11);
        let mut prev_hero_age = -1.0f32;
        let mut last_max_fade = 0.0f32;
        for tick in 0..60 {
            let mut ground_cards = Vec::new();
            let mut vols = Vec::new();
            let mut sparks = Vec::new();
            collect_lpgr_enhanced_fire(
                FourCC(tag),
                &group,
                Some(&spri),
                &mesh,
                1.0,
                tick as f32 / 30.0,
                77,
                GroundFireMotionState::Landed {
                    elapsed_ticks: group.total_ticks as f32,
                    just_landed: false,
                },
                None,
                &mut ground_cards,
                &mut vols,
                &mut sparks,
            );
            if let Some(hero) = vols.first() {
                let hero_age = hero.extents_age[3];
                assert!(
                    hero_age + 1e-5 >= prev_hero_age,
                    "{:?} tick {tick}: hero core_age jumped backwards ({prev_hero_age} -> {hero_age})",
                    std::str::from_utf8(&tag)
                );
                prev_hero_age = hero_age;
            }
            last_max_fade = vols
                .iter()
                .map(|v| {
                    let kind = v.center_kind[3];
                    if (kind - VOLUME_KIND_MAGIC_BLAST).abs() < 0.25 {
                        magic_blast_shader_fade(v.extents_age[3], v.params[3])
                    } else if (kind - VOLUME_KIND_FLAME_CROWN).abs() < 0.25 {
                        v.params[3]
                    } else {
                        explosion_shader_fade(v.extents_age[3], v.params[3])
                    }
                })
                .fold(0.0f32, f32::max);
            group.step_tick(Some(&spri), |_, _| 0);
            if group.state == LpgrGroupState::Dead {
                break;
            }
        }
        assert!(
            last_max_fade < 0.02,
            "{:?}: explosion core/lobes must dissolve to near-zero before group death (got {last_max_fade})",
            std::str::from_utf8(&tag)
        );
    }
}

#[test]
fn doco_molotov_flame_ribbon_chains_continuously_from_tip_into_smoke() {
    let tip = DocoProjectileTip {
        world_pos: [4.0, 2.0, 0.0],
        world_vel: [12.0, 1.5, 0.0],
        scale: 1.0,
        is_arrow: false,
        is_shard: false,
    };
    let mut points = Vec::new();
    for age in 1..=14u32 {
        let t = age as f32;
        points.push(DocoContrailPoint {
            world_pos: [4.0 - t * 0.40, 2.0 - t * 0.05, 0.0],
            tick: 100 - age,
            age_f: t,
            age_norm: (t / 20.0).clamp(0.0, 1.0),
            scale: 1.0,
            seed: 1000 + age * 37,
        });
    }
    let mut vols = Vec::new();
    let mut scratch = ContrailScratch::default();
    collect_doco_contrail_enhanced(&points, &[tip], &mut scratch, &mut vols);

    let ribbons: Vec<&FireVolumeInstance> = vols
        .iter()
        .filter(|v| (v.center_kind[3] - VOLUME_KIND_RIBBON).abs() < 0.25)
        .collect();
    let smokes: Vec<&FireVolumeInstance> = vols
        .iter()
        .filter(|v| (v.center_kind[3] - VOLUME_KIND_SMOKE).abs() < 0.25)
        .collect();

    assert!(
        ribbons.len() >= 4,
        "flying bottle must emit multi-segment continuous flame ribbon (got {})",
        ribbons.len()
    );
    assert!(
        !smokes.is_empty(),
        "flying bottle must transition into trailing smoke wake"
    );
    assert!(
        ribbons[0].extents_age[3] <= 1e-4,
        "first ribbon segment must anchor at nose u=0 (got {})",
        ribbons[0].extents_age[3]
    );
    assert!(
        (ribbons.last().unwrap().lean_seed[3] - 1.0).abs() < 1e-4,
        "final clipped ribbon segment must reach u=1.0 cleanly (got {})",
        ribbons.last().unwrap().lean_seed[3]
    );
    for pair in ribbons.windows(2) {
        let end_a = add3(
            [
                pair[0].center_kind[0],
                pair[0].center_kind[1],
                pair[0].center_kind[2],
            ],
            [
                pair[0].lean_seed[0],
                pair[0].lean_seed[1],
                pair[0].lean_seed[2],
            ],
        );
        let start_b = sub3(
            [
                pair[1].center_kind[0],
                pair[1].center_kind[1],
                pair[1].center_kind[2],
            ],
            [
                pair[1].lean_seed[0],
                pair[1].lean_seed[1],
                pair[1].lean_seed[2],
            ],
        );
        assert!(
            len3(sub3(end_a, start_b)) < 1e-4,
            "consecutive ribbon segments must share exact endpoints"
        );
        assert!(
            (pair[0].lean_seed[3] - pair[1].extents_age[3]).abs() < 1e-4,
            "consecutive ribbon segments must have continuous u parameter"
        );
    }
}

#[test]
fn doco_detached_ribbon_and_smoke_fade_monotonically_to_zero() {
    let mut prev_ribbon_max = f32::MAX;
    let mut prev_smoke_max = f32::MAX;
    let mut saw_ribbon = false;
    let mut saw_smoke = false;
    let mut last_ribbon_max = 0.0f32;
    let mut last_smoke_max = 0.0f32;

    let mut scratch = ContrailScratch::default();
    for step in 1..=26u32 {
        let mut points = Vec::new();
        for offset in 0..4u32 {
            let age = (step + offset) as f32;
            let age_norm = (age / 22.0).clamp(0.0, 1.0);
            if age <= 22.0 {
                points.push(DocoContrailPoint {
                    world_pos: [-(offset as f32) * 0.35, 1.0, 0.0],
                    tick: 200 - offset,
                    age_f: age,
                    age_norm,
                    scale: 1.0,
                    seed: 500 + offset * 17,
                });
            }
        }
        let mut vols = Vec::new();
        collect_doco_contrail_enhanced(&points, &[], &mut scratch, &mut vols);

        let ribbon_max = vols
            .iter()
            .filter(|v| (v.center_kind[3] - VOLUME_KIND_RIBBON).abs() < 0.25)
            .map(|v| {
                let u = v.extents_age[3];
                let tail_t = 1.0 - smoothstep_f32(0.46, 0.95, u);
                tail_t * tail_t * v.params[3]
            })
            .fold(0.0f32, f32::max);
        if ribbon_max > 0.0 {
            saw_ribbon = true;
        }
        if saw_ribbon {
            assert!(
                ribbon_max <= prev_ribbon_max + 1e-5,
                "step {step}: detached ribbon fade jumped upward ({prev_ribbon_max} -> {ribbon_max})"
            );
            prev_ribbon_max = ribbon_max;
        }
        last_ribbon_max = ribbon_max;

        let smoke_max = vols
            .iter()
            .filter(|v| (v.center_kind[3] - VOLUME_KIND_SMOKE).abs() < 0.25)
            .map(|v| smoke_shader_fade(v.extents_age[3], v.params[3]) * v.params[1])
            .fold(0.0f32, f32::max);
        if step >= 14 && smoke_max > 0.0 {
            saw_smoke = true;
        }
        if saw_smoke {
            assert!(
                smoke_max <= prev_smoke_max + 1e-5,
                "step {step}: detached smoke fade jumped upward ({prev_smoke_max} -> {smoke_max})"
            );
            prev_smoke_max = smoke_max;
        }
        last_smoke_max = smoke_max;
    }
    assert!(saw_ribbon && saw_smoke);
    assert!(last_ribbon_max < 1e-4, "detached ribbon must hit zero");
    assert!(last_smoke_max < 1e-4, "detached smoke must hit zero");
}

#[test]
fn dwarf_explosion_sparks_have_half_radius_of_warlock_and_unscaled_embers() {
    let mesh = test_mesh();
    let spri = test_spri(&[4, 4, 4, 4], 2, 1);
    let make_core = |tag: [u8; 4]| {
        let def = LpgrDef {
            flags: LPGR_FLAG_IS_SPRITE
                | LPGR_FLAG_DECREMENT_TARGET_ON_DEATH
                | LPGR_FLAG_HAS_LIFESPAN
                | LPGR_FLAG_TRACKS_AGE
                | LPGR_FLAG_DIES_WHEN_EMPTY,
            sprite_tag: Some(tag),
            physics_tag: None,
            scale_base: 512,
            scale_delta: 0,
            target_count_base: 8,
            target_count_delta: 0,
            initial_radius_base: 16,
            initial_radius_delta: 0,
            lifespan_base: 16,
            lifespan_delta: 0,
            z_offset: 0,
            fade_in_base: 0,
            fade_in_delta: 0,
            fade_out_base: 0,
            fade_out_delta: 0,
            duration_base: 0,
            duration_delta: 0,
            z_vel: 0,
            z_accel: 0,
            delay_base: 0,
            delay_delta: 0,
            next_lpgr_tag: None,
            local_light_tag: None,
        };
        let mut g = LpgrGroup::new(def, None, Some(&spri), [1024, 1024, 256], 0, None, 21);
        for _ in 0..6 {
            g.step_tick(Some(&spri), |_, _| 0);
        }
        g
    };

    let origin = m3_fixed_f32_to_world(&mesh, 1024.0, 1024.0, 256.0);
    let max_horiz_dist = |sparks: &[FireSparkInstance]| -> f32 {
        sparks
            .iter()
            .map(|s| (s.pos_size[0] - origin[0]).hypot(s.pos_size[2] - origin[2]))
            .fold(0.0f32, f32::max)
    };

    let spar_group = make_core(*b"spar");
    let exhd_group = make_core(*b"exhd");

    let mut ground_cards = Vec::new();
    let mut spar_vols = Vec::new();
    let mut spar_sparks = Vec::new();
    collect_lpgr_enhanced_fire(
        FourCC(*b"spar"),
        &spar_group,
        Some(&spri),
        &mesh,
        0.5,
        0.2,
        55,
        GroundFireMotionState::Landed {
            elapsed_ticks: 6.5,
            just_landed: false,
        },
        None,
        &mut ground_cards,
        &mut spar_vols,
        &mut spar_sparks,
    );
    let mut exhd_vols = Vec::new();
    let mut exhd_sparks = Vec::new();
    collect_lpgr_enhanced_fire(
        FourCC(*b"exhd"),
        &exhd_group,
        Some(&spri),
        &mesh,
        0.5,
        0.2,
        55,
        GroundFireMotionState::Landed {
            elapsed_ticks: 6.5,
            just_landed: false,
        },
        None,
        &mut ground_cards,
        &mut exhd_vols,
        &mut exhd_sparks,
    );

    assert!(
        !spar_vols.is_empty()
            && spar_vols
                .iter()
                .all(|v| (v.center_kind[3] - VOLUME_KIND_EXPLOSION).abs() < 0.25),
        "dwarf 'spar' blast must keep VOLUME_KIND_EXPLOSION"
    );
    assert!(
        !exhd_vols.is_empty()
            && exhd_vols
                .iter()
                .all(|v| (v.center_kind[3] - VOLUME_KIND_EXPLOSION).abs() < 0.25),
        "dwarf 'exhd' blast must keep VOLUME_KIND_EXPLOSION"
    );
    assert!(
        spar_sparks.iter().all(|s| s.alpha_stretch[3] == 0.0)
            && exhd_sparks.iter().all(|s| s.alpha_stretch[3] == 0.0),
        "dwarf blasts must emit standard sparks (kind == 0.0)"
    );

    let mut unscaled_sparks = Vec::new();
    let spar_age = spar_group.group_life_progress(Some(&spri), 0.5);
    let spar_fade = effective_group_fade(&spar_group, 0.5);
    let scale_factor = (f32::from(spar_group.def.scale_base.max(32)) / 256.0).clamp(0.2, 8.0);
    let spar_blast_r = (0.62 + scale_factor * 0.25).clamp(0.70, 1.25);
    emit_explosion_sparks(
        origin,
        spar_blast_r * 1.35,
        1.0,
        spar_age,
        32,
        55,
        spar_fade,
        &mut unscaled_sparks,
    );

    let unscaled_r = max_horiz_dist(&unscaled_sparks);
    let spar_r = max_horiz_dist(&spar_sparks);
    let exhd_r = max_horiz_dist(&exhd_sparks);
    assert!(
        unscaled_r > 1.0,
        "unscaled spark radius should be substantial"
    );
    let spar_ratio = spar_r / unscaled_r;
    assert!(
        (spar_ratio - 0.5).abs() < 0.02,
        "dwarf ExplosionCore ('spar') spark radius must be ~50% of unscaled blast, got ratio={spar_ratio:.3} ({spar_r:.3} vs {unscaled_r:.3})"
    );
    assert!(
        exhd_r < unscaled_r * 0.62,
        "dwarf ExplosionCore ('exhd') spark radius must be reduced by ~50% ({exhd_r:.3} vs unscaled {unscaled_r:.3})"
    );

    let mut vols = Vec::new();
    let mut ember_group = make_core(*b"exsd");
    for (i, p) in ember_group.particles.iter_mut().enumerate() {
        let offset = 600 + (i as i32) * 150;
        p.offset_fixed = [offset, 200, 300];
        p.prev_world_fixed = [1024 + offset - 60, 1024 + 180, 256 + 270];
    }
    let mut exsd_sparks = Vec::new();
    collect_lpgr_enhanced_fire(
        FourCC(*b"exsd"),
        &ember_group,
        Some(&spri),
        &mesh,
        1.0,
        0.2,
        88,
        GroundFireMotionState::Landed {
            elapsed_ticks: 6.0,
            just_landed: false,
        },
        None,
        &mut ground_cards,
        &mut vols,
        &mut exsd_sparks,
    );
    let mut exsc_sparks = Vec::new();
    collect_lpgr_enhanced_fire(
        FourCC(*b"exsc"),
        &ember_group,
        Some(&spri),
        &mesh,
        1.0,
        0.2,
        88,
        GroundFireMotionState::Landed {
            elapsed_ticks: 6.0,
            just_landed: false,
        },
        None,
        &mut ground_cards,
        &mut vols,
        &mut exsc_sparks,
    );
    let exsd_r = max_horiz_dist(&exsd_sparks);
    let exsc_r = max_horiz_dist(&exsc_sparks);
    assert!(exsc_r > 1.5, "unscaled ember radius should be substantial");
    let ember_ratio = exsd_r / exsc_r;
    assert!(
        (ember_ratio - 0.5).abs() < 0.02,
        "dwarf 'exsd' sparks must be 50% of unscaled 'exsc' radius, got ratio={ember_ratio:.3} ({exsd_r:.3} vs {exsc_r:.3})"
    );
}

#[test]
fn ground_fire_cells_grow_monotonically_from_zero_and_die_down_smoothly() {
    let mesh = test_mesh();
    let cell = M3FireCellSnapshot {
        cx: 2,
        cy: 2,
        timer: 120,
    };
    let mut birth: HashMap<(i16, i16), GroundFireBirth> = HashMap::new();
    let mut stamp = 0u64;
    let mut last_t: Option<f32> = None;

    let mut cards = Vec::new();
    let mut sparks = Vec::new();
    collect_ground_fire_cells(
        &mesh,
        &[cell],
        [0.0, 0.0, 0.0],
        100.0,
        300,
        10.0,
        &mut birth,
        &mut stamp,
        &mut last_t,
        &mut cards,
        &mut sparks,
    );
    assert!(
        cards.is_empty() && sparks.is_empty(),
        "newly ignited cell at dt=0 must start at 0% scale/fade (got {} cards, {} sparks)",
        cards.len(),
        sparks.len()
    );

    let mut prev_max_h = 0.0f32;
    let mut prev_max_fade = 0.0f32;
    for &dt in &[0.05f32, 0.25, 0.55, 0.95, 1.45] {
        cards.clear();
        sparks.clear();
        collect_ground_fire_cells(
            &mesh,
            &[cell],
            [0.0, 0.0, 0.0],
            100.0,
            300 + (dt * 30.0) as u32,
            10.0 + dt,
            &mut birth,
            &mut stamp,
            &mut last_t,
            &mut cards,
            &mut sparks,
        );
        let max_h = cards
            .iter()
            .map(|c| c.height_lean_seed[0])
            .fold(0.0f32, f32::max);
        let max_fade = cards
            .iter()
            .map(|c| c.layer_flip_int_fade[3])
            .fold(0.0f32, f32::max);
        assert!(
            max_h >= prev_max_h - 1e-5 && max_fade >= prev_max_fade - 1e-5,
            "dt={dt}: ground fire must grow monotonically (h {prev_max_h} -> {max_h}, fade {prev_max_fade} -> {max_fade})"
        );
        if dt <= 0.06 {
            assert!(
                max_fade < 0.15 && sparks.is_empty(),
                "dt={dt}: just-ignited flame must be tiny with no embers yet (fade={max_fade}, sparks={})",
                sparks.len()
            );
        }
        prev_max_h = max_h;
        prev_max_fade = max_fade;
    }
    assert!(
        prev_max_fade >= 0.99 && cards.len() == 4 && !sparks.is_empty(),
        "at +1.45s all 4 sub-cards and embers must reach 100% (cards={}, sparks={}, fade={prev_max_fade})",
        cards.len(),
        sparks.len()
    );

    let mut dying_prev_h = prev_max_h;
    let mut dying_prev_fade = prev_max_fade;
    for &timer in &[20i16, 12, 4] {
        cards.clear();
        sparks.clear();
        collect_ground_fire_cells(
            &mesh,
            &[M3FireCellSnapshot {
                cx: 2,
                cy: 2,
                timer,
            }],
            [0.0, 0.0, 0.0],
            100.0,
            400,
            13.0,
            &mut birth,
            &mut stamp,
            &mut last_t,
            &mut cards,
            &mut sparks,
        );
        let max_h = cards
            .iter()
            .map(|c| c.height_lean_seed[0])
            .fold(0.0f32, f32::max);
        let max_fade = cards
            .iter()
            .map(|c| c.layer_flip_int_fade[3])
            .fold(0.0f32, f32::max);
        assert!(
            max_h < dying_prev_h && max_fade < dying_prev_fade,
            "timer={timer}: dying ground fire must shrink and fade smoothly"
        );
        dying_prev_h = max_h;
        dying_prev_fade = max_fade;
    }

    cards.clear();
    sparks.clear();
    collect_ground_fire_cells(
        &mesh,
        &[cell],
        [0.0, 0.0, 0.0],
        100.0,
        0,
        0.0,
        &mut birth,
        &mut stamp,
        &mut last_t,
        &mut cards,
        &mut sparks,
    );
    assert_eq!(
        cards.len(),
        4,
        "tick-0 pre-existing fire must start fully lit"
    );
    assert!(
        cards.iter().all(|c| c.layer_flip_int_fade[3] >= 0.99),
        "tick-0 pre-existing fire must start at 100% fade"
    );
}

#[test]
fn ground_flame_lpgr_grows_monotonically_for_dynamic_and_starts_full_for_static() {
    let mesh = test_mesh();
    let spri = test_spri(&[6, 6, 6, 6], 2, 0);
    let def = LpgrDef {
        flags: LPGR_FLAG_IS_SPRITE | LPGR_FLAG_HAS_FADE_IN | LPGR_FLAG_FADE_IN_COUNT,
        sprite_tag: Some(*b"grfi"),
        physics_tag: None,
        scale_base: 256,
        scale_delta: 0,
        target_count_base: 10,
        target_count_delta: 0,
        initial_radius_base: 128,
        initial_radius_delta: 0,
        lifespan_base: 0,
        lifespan_delta: 0,
        z_offset: 0,
        fade_in_base: 45,
        fade_in_delta: 0,
        fade_out_base: 30,
        fade_out_delta: 0,
        duration_base: 0,
        duration_delta: 0,
        z_vel: 0,
        z_accel: 0,
        delay_base: 0,
        delay_delta: 0,
        next_lpgr_tag: None,
        local_light_tag: None,
    };
    let mut group = LpgrGroup::new(def, None, Some(&spri), [1024, 1024, 256], 0, None, 13);
    group.prewarm(Some(&spri), |_, _| 0, 10);

    let mut static_cards = Vec::new();
    let mut static_vols = Vec::new();
    let mut static_sparks = Vec::new();
    collect_lpgr_enhanced_fire(
        FourCC(*b"grfi"),
        &group,
        Some(&spri),
        &mesh,
        0.0,
        0.0,
        42,
        GroundFireMotionState::Static,
        None,
        &mut static_cards,
        &mut static_vols,
        &mut static_sparks,
    );
    assert_eq!(static_cards.len(), 4);
    assert!(
        static_vols.is_empty(),
        "GroundFlame must emit textured ground cards rather than opaque 3D raymarch boxes"
    );
    assert!(
        static_cards
            .iter()
            .all(|c| c.layer_flip_int_fade[3] >= 0.99),
        "static map GroundFlame must start fully grown"
    );
    let full_h = static_cards[0].height_lean_seed[0];

    let mut prev_h = 0.0f32;
    let mut prev_fade = 0.0f32;
    for &elapsed in &[0.0f32, 2.0, 10.0, 22.0, 35.0, 46.0] {
        let mut cards = Vec::new();
        let mut vols = Vec::new();
        let mut sparks = Vec::new();
        collect_lpgr_enhanced_fire(
            FourCC(*b"grfi"),
            &group,
            Some(&spri),
            &mesh,
            0.0,
            elapsed / 30.0,
            42,
            GroundFireMotionState::Landed {
                elapsed_ticks: elapsed,
                just_landed: false,
            },
            None,
            &mut cards,
            &mut vols,
            &mut sparks,
        );
        let max_h = cards
            .iter()
            .map(|c| c.height_lean_seed[0])
            .fold(0.0f32, f32::max);
        let max_fade = cards
            .iter()
            .map(|c| c.layer_flip_int_fade[3])
            .fold(0.0f32, f32::max);
        if elapsed == 0.0 {
            assert!(
                cards.is_empty() && sparks.is_empty(),
                "dynamic GroundFlame at elapsed=0 must start at 0%"
            );
        } else {
            assert!(
                max_h >= prev_h - 1e-5 && max_fade >= prev_fade - 1e-5,
                "elapsed={elapsed}: GroundFlame must grow monotonically (h {prev_h} -> {max_h}, fade {prev_fade} -> {max_fade})"
            );
        }
        prev_h = max_h;
        prev_fade = max_fade;
    }
    assert!(
        (prev_h - full_h).abs() < 1e-4 && prev_fade >= 0.99,
        "at elapsed=46 dynamic GroundFlame must reach 100% height ({prev_h} vs {full_h}) and fade ({prev_fade})"
    );
}

#[test]
fn airborne_ground_flame_emits_flying_spark_brand_and_zero_ground_cards_or_smoke() {
    let mesh = test_mesh();
    let spri = test_spri(&[6, 6, 6, 6], 2, 0);
    let def = LpgrDef {
        flags: LPGR_FLAG_IS_SPRITE | LPGR_FLAG_HAS_FADE_IN | LPGR_FLAG_FADE_IN_COUNT,
        sprite_tag: Some(*b"grfi"),
        physics_tag: None,
        scale_base: 256,
        scale_delta: 0,
        target_count_base: 10,
        target_count_delta: 0,
        initial_radius_base: 128,
        initial_radius_delta: 0,
        lifespan_base: 0,
        lifespan_delta: 0,
        z_offset: 0,
        fade_in_base: 24,
        fade_in_delta: 0,
        fade_out_base: 24,
        fade_out_delta: 0,
        duration_base: 0,
        duration_delta: 0,
        z_vel: 0,
        z_accel: 0,
        delay_base: 0,
        delay_delta: 0,
        next_lpgr_tag: None,
        local_light_tag: None,
    };
    let mut group = LpgrGroup::new(def, None, Some(&spri), [1024, 1024, 768], 0, None, 17);
    group.prewarm(Some(&spri), |_, _| 0, 10);

    let brand = AirborneFireBrand {
        world_pos: [0.0, 1.5, 0.0],
        world_vel: [6.0, 2.5, -4.0],
        speed: (6.0f32 * 6.0 + 2.5 * 2.5 + 4.0 * 4.0).sqrt(),
    };
    let mut cards = Vec::new();
    let mut vols = Vec::new();
    let mut sparks = Vec::new();
    collect_lpgr_enhanced_fire(
        FourCC(*b"grfi"),
        &group,
        Some(&spri),
        &mesh,
        0.5,
        1.0,
        42,
        GroundFireMotionState::Airborne(brand),
        None,
        &mut cards,
        &mut vols,
        &mut sparks,
    );
    assert!(
        cards.is_empty(),
        "airborne GroundFlame must emit 0 ground fire cards (got {})",
        cards.len()
    );
    assert!(
        sparks.len() >= 3,
        "airborne GroundFlame must emit prominent flying spark head + trailing flecks (got {})",
        sparks.len()
    );
    assert!(
        sparks[0].vel_temp[3] >= 0.92,
        "airborne flying spark head must be incandescent (got temp={})",
        sparks[0].vel_temp[3]
    );
    assert_eq!(
        vols.len(),
        1,
        "airborne GroundFlame must emit a sleek tiny ribbon tail"
    );
    assert!(
        (vols[0].center_kind[3] - VOLUME_KIND_RIBBON).abs() < 0.1 && vols[0].params[1] <= 0.05,
        "airborne tail must be a slim VOLUME_KIND_RIBBON (kind={}, radius={})",
        vols[0].center_kind[3],
        vols[0].params[1]
    );

    let mut smoke_cards = Vec::new();
    let mut smoke_vols = Vec::new();
    let mut smoke_sparks = Vec::new();
    collect_lpgr_enhanced_fire(
        FourCC(*b"grfs"),
        &group,
        Some(&spri),
        &mesh,
        0.5,
        1.0,
        42,
        GroundFireMotionState::Airborne(brand),
        None,
        &mut smoke_cards,
        &mut smoke_vols,
        &mut smoke_sparks,
    );
    assert!(
        smoke_vols.is_empty() && smoke_cards.is_empty(),
        "airborne grfs smoke must be suppressed until landing"
    );

    let mut land_cards = Vec::new();
    let mut land_vols = Vec::new();
    let mut land_sparks = Vec::new();
    collect_lpgr_enhanced_fire(
        FourCC(*b"grfi"),
        &group,
        Some(&spri),
        &mesh,
        0.0,
        1.2,
        42,
        GroundFireMotionState::Landed {
            elapsed_ticks: 2.0,
            just_landed: true,
        },
        None,
        &mut land_cards,
        &mut land_vols,
        &mut land_sparks,
    );
    assert!(
        land_sparks.len() >= 4,
        "just-landed GroundFlame must emit landing scatter pop sparks (got {})",
        land_sparks.len()
    );
    assert!(
        !land_cards.is_empty(),
        "just-landed GroundFlame must begin growing ground fire cards"
    );
}

#[test]
fn ground_fire_spread_cell_emits_hopping_arc_sparks_before_target_ignition() {
    let mesh = test_mesh();
    let src_cell = M3FireCellSnapshot {
        cx: 1,
        cy: 2,
        timer: 120,
    };
    let dst_cell = M3FireCellSnapshot {
        cx: 2,
        cy: 2,
        timer: 120,
    };
    let mut birth: HashMap<(i16, i16), GroundFireBirth> = HashMap::new();
    let mut stamp = 0u64;
    let mut last_t: Option<f32> = None;

    let mut cards = Vec::new();
    let mut sparks = Vec::new();
    collect_ground_fire_cells(
        &mesh,
        &[src_cell],
        [0.0, 0.0, 0.0],
        100.0,
        30,
        1.0,
        &mut birth,
        &mut stamp,
        &mut last_t,
        &mut cards,
        &mut sparks,
    );
    assert_eq!(birth.get(&(1, 2)).unwrap().spread_from, None);

    cards.clear();
    sparks.clear();
    collect_ground_fire_cells(
        &mesh,
        &[src_cell, dst_cell],
        [0.0, 0.0, 0.0],
        100.0,
        75,
        2.5,
        &mut birth,
        &mut stamp,
        &mut last_t,
        &mut cards,
        &mut sparks,
    );
    assert_eq!(
        birth.get(&(2, 2)).unwrap().spread_from,
        Some((1, 2)),
        "new cell next to burning cell must record spread source"
    );

    let mut src_only_cards = Vec::new();
    let mut src_only_sparks = Vec::new();
    let mut birth_src = birth.clone();
    let mut stamp_src = stamp;
    let mut last_t_src = last_t;
    collect_ground_fire_cells(
        &mesh,
        &[src_cell],
        [0.0, 0.0, 0.0],
        100.0,
        78,
        2.60,
        &mut birth_src,
        &mut stamp_src,
        &mut last_t_src,
        &mut src_only_cards,
        &mut src_only_sparks,
    );

    cards.clear();
    sparks.clear();
    collect_ground_fire_cells(
        &mesh,
        &[src_cell, dst_cell],
        [0.0, 0.0, 0.0],
        100.0,
        78,
        2.60,
        &mut birth,
        &mut stamp,
        &mut last_t,
        &mut cards,
        &mut sparks,
    );
    assert_eq!(
        cards.len(),
        src_only_cards.len(),
        "target spread cell must wait for hopping sparks to touch down (~0.18s) before growing cards"
    );
    assert!(
        sparks.len() >= src_only_sparks.len() + 2,
        "mid-hop (+0.10s) must emit hopping arc sparks from source to target (total={}, src_only={})",
        sparks.len(),
        src_only_sparks.len()
    );
    let hop_sparks = &sparks[src_only_sparks.len()..];
    assert!(
        hop_sparks
            .iter()
            .any(|s| s.pos_size[1] > 0.30 && s.vel_temp[0] < -1.0),
        "hopping sparks must arc above ground while traveling from source wx=+0.5 toward target wx=-0.5"
    );

    cards.clear();
    sparks.clear();
    collect_ground_fire_cells(
        &mesh,
        &[src_cell, dst_cell],
        [0.0, 0.0, 0.0],
        100.0,
        86,
        2.85,
        &mut birth,
        &mut stamp,
        &mut last_t,
        &mut cards,
        &mut sparks,
    );
    assert!(
        cards.len() > src_only_cards.len(),
        "after hopping sparks land (+0.35s), target cell must ignite and grow ground fire cards"
    );
}

#[test]
fn warlock_magic_blast_emits_magic_volumes_flame_crown_and_chunky_globs() {
    let mesh = test_mesh();
    let spri = test_spri(&[5, 15, 10, 5, 5], 2, 1);
    let make_waex = |scale_base: i16| {
        let def = LpgrDef {
            flags: LPGR_FLAG_IS_SPRITE
                | LPGR_FLAG_DECREMENT_TARGET_ON_DEATH
                | LPGR_FLAG_HAS_LIFESPAN
                | LPGR_FLAG_TRACKS_AGE
                | LPGR_FLAG_HAS_FADE_IN
                | LPGR_FLAG_FADE_IN_COUNT
                | LPGR_FLAG_HAS_FADE_OUT
                | LPGR_FLAG_FADE_OUT_COUNT
                | LPGR_FLAG_FADE_OUT_STOP_SPAWN
                | LPGR_FLAG_DIES_WHEN_EMPTY,
            sprite_tag: Some(*b"waex"),
            physics_tag: None,
            scale_base,
            scale_delta: 0,
            target_count_base: 20,
            target_count_delta: 0,
            initial_radius_base: 0,
            initial_radius_delta: 52,
            lifespan_base: 40,
            lifespan_delta: 0,
            z_offset: 0,
            fade_in_base: 15,
            fade_in_delta: 0,
            fade_out_base: 25,
            fade_out_delta: 0,
            duration_base: 0,
            duration_delta: 0,
            z_vel: 0,
            z_accel: 0,
            delay_base: 0,
            delay_delta: 0,
            next_lpgr_tag: None,
            local_light_tag: None,
        };
        LpgrGroup::new(def, None, Some(&spri), [1024, 1024, 256], 0, None, 31)
    };

    let origin = m3_fixed_f32_to_world(&mesh, 1024.0, 1024.0, 256.0);
    let mut full = make_waex(1792);
    let mut saw_crown = false;
    let mut prev_crown_r = 0.0f32;
    let mut max_glob_r = 0.0f32;
    let mut saw_globs = false;
    let mut saw_trailing_embers = false;
    let mut last_blast_fade = 1.0f32;

    for tick in 0..32 {
        full.step_tick(Some(&spri), |_, _| 0);
        let mut cards = Vec::new();
        let mut vols = Vec::new();
        let mut sparks = Vec::new();
        collect_lpgr_enhanced_fire(
            FourCC(*b"waex"),
            &full,
            Some(&spri),
            &mesh,
            1.0,
            tick as f32 / 30.0,
            77,
            GroundFireMotionState::Landed {
                elapsed_ticks: full.total_ticks as f32,
                just_landed: false,
            },
            None,
            &mut cards,
            &mut vols,
            &mut sparks,
        );

        assert!(
            vols.iter()
                .all(|v| (v.center_kind[3] - VOLUME_KIND_EXPLOSION).abs() > 0.25),
            "waex must never emit muddy VOLUME_KIND_EXPLOSION"
        );

        if tick == 9 {
            let magic_count = vols
                .iter()
                .filter(|v| (v.center_kind[3] - VOLUME_KIND_MAGIC_BLAST).abs() < 0.25)
                .count();
            assert!(
                magic_count >= 7,
                "full waie at det+9 must emit hero + rising fire plumes (got {magic_count})"
            );
        }

        if let Some(crown) = vols
            .iter()
            .find(|v| (v.center_kind[3] - VOLUME_KIND_FLAME_CROWN).abs() < 0.25)
        {
            saw_crown = true;
            let ring_r = crown.lean_seed[0];
            assert!(
                ring_r >= prev_crown_r - 1e-4,
                "flame crown radius must expand monotonically ({prev_crown_r} -> {ring_r})"
            );
            prev_crown_r = ring_r;
        }

        for s in &sparks {
            if s.alpha_stretch[3] > 0.5 {
                saw_globs = true;
                let r = (s.pos_size[0] - origin[0]).hypot(s.pos_size[2] - origin[2]);
                max_glob_r = max_glob_r.max(r);
            } else {
                saw_trailing_embers = true;
            }
        }

        last_blast_fade = vols
            .iter()
            .map(|v| {
                if (v.center_kind[3] - VOLUME_KIND_MAGIC_BLAST).abs() < 0.25 {
                    magic_blast_shader_fade(v.extents_age[3], v.params[3])
                } else {
                    v.params[3]
                }
            })
            .fold(0.0f32, f32::max);
    }

    assert!(saw_crown, "full waie must emit VOLUME_KIND_FLAME_CROWN");
    assert!(
        prev_crown_r >= 1.9,
        "flame crown must expand out near ~2.15 WU (got {prev_crown_r:.2})"
    );
    assert!(
        saw_globs && saw_trailing_embers,
        "full waie must emit both chunky fire globs and trailing golden embers"
    );
    assert!(
        (2.0..=3.6).contains(&max_glob_r),
        "warlock fire globs must arc across 2.0..3.2 WU blast radius (got {max_glob_r:.2})"
    );
    assert!(
        last_blast_fade < 0.01,
        "full waie must burn off cleanly to zero within ~26 ticks (got {last_blast_fade})"
    );

    let mut mini = make_waex(256);
    for _ in 0..6 {
        mini.step_tick(Some(&spri), |_, _| 0);
    }
    let mut mini_cards = Vec::new();
    let mut mini_vols = Vec::new();
    let mut mini_sparks = Vec::new();
    collect_lpgr_enhanced_fire(
        FourCC(*b"waex"),
        &mini,
        Some(&spri),
        &mesh,
        1.0,
        0.2,
        77,
        GroundFireMotionState::Landed {
            elapsed_ticks: 6.0,
            just_landed: false,
        },
        None,
        &mut mini_cards,
        &mut mini_vols,
        &mut mini_sparks,
    );
    assert!(
        mini_vols
            .iter()
            .all(|v| (v.center_kind[3] - VOLUME_KIND_FLAME_CROWN).abs() > 0.25),
        "mini wain must not emit a full-size flame crown"
    );
    assert!(
        mini_vols
            .iter()
            .any(|v| (v.center_kind[3] - VOLUME_KIND_MAGIC_BLAST).abs() < 0.25),
        "mini wain must still emit VOLUME_KIND_MAGIC_BLAST"
    );
    assert!(
        mini_sparks.iter().any(|s| s.alpha_stretch[3] > 0.5),
        "mini wain must emit scaled chunky fire globs"
    );
}

#[test]
fn waf2_fireball_core_extinguishes_rapidly_in_fade_out() {
    let mesh = test_mesh();
    let spri = test_spri(&[10, 15, 15, 15], 2, 1);
    let def = LpgrDef {
        flags: LPGR_FLAG_IS_SPRITE
            | LPGR_FLAG_HAS_LIFESPAN
            | LPGR_FLAG_TRACKS_AGE
            | LPGR_FLAG_HAS_FADE_OUT
            | LPGR_FLAG_FADE_OUT_STOP_SPAWN,
        sprite_tag: Some(*b"waf2"),
        physics_tag: None,
        scale_base: 256,
        scale_delta: 0,
        target_count_base: 10,
        target_count_delta: 0,
        initial_radius_base: 0,
        initial_radius_delta: 32,
        lifespan_base: 60,
        lifespan_delta: 0,
        z_offset: 0,
        fade_in_base: 0,
        fade_in_delta: 0,
        fade_out_base: 20,
        fade_out_delta: 0,
        duration_base: 0,
        duration_delta: 0,
        z_vel: 0,
        z_accel: 0,
        delay_base: 0,
        delay_delta: 0,
        next_lpgr_tag: None,
        local_light_tag: None,
    };
    let mut group = LpgrGroup::new(def, None, Some(&spri), [1024, 1024, 256], 0, None, 19);
    group.step_tick(Some(&spri), |_, _| 0);

    let mut cards = Vec::new();
    let mut active_vols = Vec::new();
    let mut active_sparks = Vec::new();
    collect_lpgr_enhanced_fire(
        FourCC(*b"waf2"),
        &group,
        Some(&spri),
        &mesh,
        1.0,
        0.1,
        19,
        GroundFireMotionState::Static,
        None,
        &mut cards,
        &mut active_vols,
        &mut active_sparks,
    );
    assert!(
        !active_vols.is_empty() && active_vols[0].params[3] >= 0.95,
        "active waf2 in flight must emit full-brightness VOLUME_KIND_FIREBALL"
    );

    group.begin_fade_out();
    group.step_tick(Some(&spri), |_, _| 0);
    let mut t1_vols = Vec::new();
    let mut t1_sparks = Vec::new();
    collect_lpgr_enhanced_fire(
        FourCC(*b"waf2"),
        &group,
        Some(&spri),
        &mesh,
        1.0,
        0.13,
        19,
        GroundFireMotionState::Static,
        None,
        &mut cards,
        &mut t1_vols,
        &mut t1_sparks,
    );
    assert!(
        t1_vols.is_empty() || t1_vols[0].params[3] < 0.2,
        "waf2 at FadeOut tick 1 must already be steeply attenuated"
    );

    group.step_tick(Some(&spri), |_, _| 0);
    group.step_tick(Some(&spri), |_, _| 0);
    let mut t3_vols = Vec::new();
    let mut t3_sparks = Vec::new();
    collect_lpgr_enhanced_fire(
        FourCC(*b"waf2"),
        &group,
        Some(&spri),
        &mesh,
        1.0,
        0.20,
        19,
        GroundFireMotionState::Static,
        None,
        &mut cards,
        &mut t3_vols,
        &mut t3_sparks,
    );
    assert!(
        t3_vols.is_empty() && t3_sparks.is_empty(),
        "waf2 in FadeOut must be completely extinguished by tick 3 (got {} vols, {} sparks)",
        t3_vols.len(),
        t3_sparks.len()
    );
}

#[test]
fn waf2_in_flight_locks_tail_direction_emits_ribbon_wake_and_stable_sparks() {
    let mesh = test_mesh();
    let spri = test_spri(&[8, 8, 8, 8], 2, 1);
    let def = LpgrDef {
        flags: LPGR_FLAG_IS_SPRITE | LPGR_FLAG_HAS_LIFESPAN | LPGR_FLAG_TRACKS_AGE,
        sprite_tag: Some(*b"waf2"),
        physics_tag: None,
        scale_base: 256,
        scale_delta: 0,
        target_count_base: 14,
        target_count_delta: 0,
        initial_radius_base: 0,
        initial_radius_delta: 64,
        lifespan_base: 24,
        lifespan_delta: 0,
        z_offset: 0,
        fade_in_base: 0,
        fade_in_delta: 0,
        fade_out_base: 10,
        fade_out_delta: 0,
        duration_base: 0,
        duration_delta: 0,
        z_vel: 0,
        z_accel: 0,
        delay_base: 0,
        delay_delta: 0,
        next_lpgr_tag: None,
        local_light_tag: None,
    };
    let mut group = LpgrGroup::new(def, None, Some(&spri), [1024, 1024, 512], 0, None, 29);
    for _ in 0..8 {
        group.step_tick(Some(&spri), |_, _| 0);
    }

    let travel_dir = normalize3([0.8, 0.15, -0.58], [1.0, 0.0, 0.0]);
    let expected_tail = [-travel_dir[0], -travel_dir[1], -travel_dir[2]];
    let head_pos = [1.25, 1.85, -0.75];
    let fm = FireballMotion {
        head_pos,
        travel_dir,
        speed: 12.0,
    };

    let scatter_patterns: [[i32; 3]; 3] = [[420, -310, 180], [-510, 290, -240], [90, 480, 310]];
    let mut prev_tail: Option<[f32; 3]> = None;

    for (step, &bias) in scatter_patterns.iter().enumerate() {
        for (i, p) in group.particles.iter_mut().enumerate() {
            let s = ((i as i32) * 137 + (step as i32) * 311) % 256 - 128;
            p.offset_fixed = [bias[0] + s, bias[1] - s, bias[2] + (s / 2)];
            p.prev_world_fixed = p.world_fixed();
        }
        let mut cards = Vec::new();
        let mut vols = Vec::new();
        let mut sparks = Vec::new();
        collect_lpgr_enhanced_fire(
            FourCC(*b"waf2"),
            &group,
            Some(&spri),
            &mesh,
            0.5,
            step as f32 * 0.033,
            29,
            GroundFireMotionState::Static,
            Some(fm),
            &mut cards,
            &mut vols,
            &mut sparks,
        );
        let heads: Vec<_> = vols
            .iter()
            .filter(|v| (v.center_kind[3] - VOLUME_KIND_FIREBALL).abs() < 0.25)
            .collect();
        assert_eq!(
            heads.len(),
            1,
            "in-flight waf2 must emit exactly 1 fireball head and 0 teleporting wake spheres (got {})",
            heads.len()
        );
        let head = heads[0];
        for k in 0..3 {
            assert!(
                (head.center_kind[k] - head_pos[k]).abs() < 1e-4,
                "fireball head must anchor strictly at interpolated head_pos"
            );
        }
        let tail = [head.lean_seed[0], head.lean_seed[1], head.lean_seed[2]];
        let align = dot3(tail, expected_tail);
        assert!(
            align > 0.9995,
            "step {step}: fireball tail must lock strictly opposite travel_dir (dot={align})"
        );
        if let Some(pt) = prev_tail {
            assert!(
                dot3(tail, pt) > 0.9999,
                "fireball tail must not wobble across ticks"
            );
        }
        prev_tail = Some(tail);

        let ribbons: Vec<_> = vols
            .iter()
            .filter(|v| (v.center_kind[3] - VOLUME_KIND_RIBBON).abs() < 0.25)
            .collect();
        assert_eq!(
            ribbons.len(),
            3,
            "in-flight waf2 must emit 3 chained continuous VOLUME_KIND_RIBBON wake segments"
        );
        for seg in &ribbons {
            let seg_dir = normalize3(
                [seg.lean_seed[0], seg.lean_seed[1], seg.lean_seed[2]],
                [0.0, 1.0, 0.0],
            );
            assert!(
                dot3(seg_dir, expected_tail) > 0.9995,
                "ribbon wake segment must align strictly along -travel_dir"
            );
        }
    }

    let mut cards_a = Vec::new();
    let mut vols_a = Vec::new();
    let mut sparks_a = Vec::new();
    collect_lpgr_enhanced_fire(
        FourCC(*b"waf2"),
        &group,
        Some(&spri),
        &mesh,
        0.5,
        0.2,
        29,
        GroundFireMotionState::Static,
        Some(fm),
        &mut cards_a,
        &mut vols_a,
        &mut sparks_a,
    );
    assert!(sparks_a.len() >= 4, "expected trailing sparks");
    let kept_before: HashMap<u32, [f32; 3]> = sparks_a
        .iter()
        .map(|s| {
            (
                s.alpha_stretch[2].to_bits(),
                [s.pos_size[0], s.pos_size[1], s.pos_size[2]],
            )
        })
        .collect();
    group.particles.remove(0);
    let mut cards_b = Vec::new();
    let mut vols_b = Vec::new();
    let mut sparks_b = Vec::new();
    collect_lpgr_enhanced_fire(
        FourCC(*b"waf2"),
        &group,
        Some(&spri),
        &mesh,
        0.5,
        0.2,
        29,
        GroundFireMotionState::Static,
        Some(fm),
        &mut cards_b,
        &mut vols_b,
        &mut sparks_b,
    );
    assert!(!sparks_b.is_empty());
    for s in &sparks_b {
        let key = s.alpha_stretch[2].to_bits();
        let prev_pos = kept_before
            .get(&key)
            .expect("surviving spark must remain selected with identical seed");
        let dp = len3(sub3(
            [s.pos_size[0], s.pos_size[1], s.pos_size[2]],
            *prev_pos,
        ));
        assert!(
            dp < 1e-5,
            "surviving spark must not teleport when earlier particles expire (dp={dp})"
        );
    }
}

#[test]
fn wacs_contrail_smoke_emits_dense_plume_and_fades_cleanly_to_zero() {
    let mesh = test_mesh();
    let spri = test_spri(&[6, 6, 6, 6, 6], 2, 1);
    let def = LpgrDef {
        flags: LPGR_FLAG_IS_SPRITE
            | LPGR_FLAG_HAS_LIFESPAN
            | LPGR_FLAG_TRACKS_AGE
            | LPGR_FLAG_HAS_FADE_OUT
            | LPGR_FLAG_FADE_OUT_STOP_SPAWN
            | LPGR_FLAG_DIES_WHEN_EMPTY,
        sprite_tag: Some(*b"wacs"),
        physics_tag: None,
        scale_base: 256,
        scale_delta: 32,
        target_count_base: 44,
        target_count_delta: 0,
        initial_radius_base: 16,
        initial_radius_delta: 24,
        lifespan_base: 28,
        lifespan_delta: 6,
        z_offset: 0,
        fade_in_base: 0,
        fade_in_delta: 0,
        fade_out_base: 32,
        fade_out_delta: 0,
        duration_base: 0,
        duration_delta: 0,
        z_vel: 8,
        z_accel: 0,
        delay_base: 0,
        delay_delta: 0,
        next_lpgr_tag: None,
        local_light_tag: None,
    };
    let mut group = LpgrGroup::new(def, None, Some(&spri), [1024, 1024, 512], 0, None, 61);
    let mut peak_puffs = 0usize;
    let mut saw_young_ember_glow = false;
    let mut last_fade_by_seed: HashMap<u32, f32> = HashMap::new();

    for tick in 0..70u32 {
        if tick < 22 {
            group.move_origin([1024 + (tick as i32) * 180, 1024, 512], 0);
        } else if tick == 22 {
            group.begin_fade_out();
        }
        group.step_tick(Some(&spri), |_, _| 0);

        let mut cards = Vec::new();
        let mut vols = Vec::new();
        let mut sparks = Vec::new();
        collect_lpgr_enhanced_fire(
            FourCC(*b"wacs"),
            &group,
            Some(&spri),
            &mesh,
            1.0,
            tick as f32 / 30.0,
            61,
            GroundFireMotionState::Static,
            None,
            &mut cards,
            &mut vols,
            &mut sparks,
        );
        peak_puffs = peak_puffs.max(vols.len());
        assert!(
            vols.len() <= 22,
            "wacs contrail smoke must stay within 22-puff cap (got {})",
            vols.len()
        );
        let mut seen_this_tick = HashSet::new();
        for v in &vols {
            assert!((v.center_kind[3] - VOLUME_KIND_SMOKE).abs() < 0.25);
            if v.params[2] > 1.05 {
                saw_young_ember_glow = true;
            }
            let key = v.lean_seed[3].to_bits();
            let eff_fade = smoke_shader_fade(v.extents_age[3], v.params[3]);
            seen_this_tick.insert(key);
            last_fade_by_seed.insert(key, eff_fade);
        }
        for (&seed, &last_fade) in &last_fade_by_seed {
            if !seen_this_tick.contains(&seed) {
                assert!(
                    last_fade < 0.02,
                    "tick {tick}: wacs smoke puff disappeared before fading out (last_fade={last_fade})"
                );
            }
        }
        if group.state == LpgrGroupState::Dead {
            break;
        }
    }

    assert!(
        peak_puffs >= 10,
        "44-particle wacs contrail must emit a rich smoke plume (>= 10 puffs, got {peak_puffs})"
    );
    assert!(
        saw_young_ember_glow,
        "young wacs smoke near the fireball wake must carry warm ember illumination"
    );
}

#[test]
fn doco_contrail_sliding_window_matches_quadratic_reference_bit_identically_and_reuses_scratch() {
    use crate::fire_fx::{hash_f32, lerp3, scale3};
    use std::f32::consts::TAU;

    fn volume_bits(v: &FireVolumeInstance) -> ([u32; 4], [u32; 4], [u32; 4], [u32; 4]) {
        (
            v.center_kind.map(f32::to_bits),
            v.extents_age.map(f32::to_bits),
            v.lean_seed.map(f32::to_bits),
            v.params.map(f32::to_bits),
        )
    }

    fn collect_doco_quadratic_reference(
        points: &[DocoContrailPoint],
        tips: &[DocoProjectileTip],
        volumes: &mut Vec<FireVolumeInstance>,
    ) {
        let n_pts = points.len();
        let mut order: Vec<usize> = (0..n_pts).collect();
        order.sort_by(|&a, &b| {
            points[b]
                .tick
                .cmp(&points[a].tick)
                .then_with(|| points[a].age_f.total_cmp(&points[b].age_f))
                .then_with(|| points[a].seed.cmp(&points[b].seed))
        });

        let mut next_older: Vec<Option<usize>> = vec![None; n_pts];
        let mut has_younger: Vec<bool> = vec![false; n_pts];
        let mut pt_tip_idx: Vec<Option<usize>> = vec![None; n_pts];
        let mut incoming_dir: Vec<Option<[f32; 3]>> = vec![None; n_pts];
        let mut tip_first_pt: Vec<Option<usize>> = vec![None; tips.len()];

        let tip_tail_dirs: Vec<([f32; 3], f32)> = tips
            .iter()
            .map(|tip| {
                let speed = len3(tip.world_vel);
                let tail_dir = if speed > 0.30 {
                    let buoyancy = if tip.is_shard {
                        (0.55 / (speed + 0.4)).clamp(0.16, 0.72)
                    } else {
                        0.14
                    };
                    normalize3(
                        [
                            -tip.world_vel[0] / speed,
                            -tip.world_vel[1] / speed + buoyancy,
                            -tip.world_vel[2] / speed,
                        ],
                        [0.0, 1.0, 0.0],
                    )
                } else {
                    [0.0, 1.0, 0.0]
                };
                (tail_dir, speed)
            })
            .collect();

        for (ti, tip) in tips.iter().enumerate() {
            let (tail_dir, speed) = tip_tail_dirs[ti];
            let max_d = (speed * 0.14).clamp(0.45, 1.45);
            let mut best_idx = None;
            let mut best_score = f32::MAX;
            for &pi in &order {
                if has_younger[pi] || points[pi].age_f > 3.5 {
                    continue;
                }
                let d = sub3(points[pi].world_pos, tip.world_pos);
                let dist = len3(d);
                if dist > max_d {
                    continue;
                }
                let mut align_pen = 0.0;
                if speed > 0.6 && dist > 0.06 {
                    let align = dot3(scale3(d, dist.recip()), tail_dir);
                    if align < -0.25 {
                        continue;
                    }
                    align_pen = (1.0 - align) * 0.42;
                }
                let score = dist + points[pi].age_f * 0.18 + align_pen;
                if score < best_score {
                    best_score = score;
                    best_idx = Some(pi);
                }
            }
            if let Some(pi) = best_idx {
                tip_first_pt[ti] = Some(pi);
                has_younger[pi] = true;
                pt_tip_idx[pi] = Some(ti);
                incoming_dir[pi] = Some(tail_dir);
            }
        }

        for &i in &order {
            let pt_i = &points[i];
            let in_dir = incoming_dir[i];
            let mut best_j = None;
            let mut best_score = f32::MAX;
            for &j in &order {
                if j == i || has_younger[j] {
                    continue;
                }
                if points[j].tick >= pt_i.tick {
                    continue;
                }
                let tick_diff = pt_i.tick - points[j].tick;
                if tick_diff > 3 {
                    continue;
                }
                let d = sub3(points[j].world_pos, pt_i.world_pos);
                let dist = len3(d);
                let max_step = 0.95 * (tick_diff as f32);
                if dist > max_step {
                    continue;
                }
                let mut align_pen = 0.0;
                if let Some(dir_in) = in_dir
                    && dist > 0.04
                {
                    let align = dot3(scale3(d, dist.recip()), dir_in);
                    if align < -0.10 {
                        continue;
                    }
                    align_pen = (1.0 - align) * 0.48;
                }
                let score = dist + (tick_diff as f32 - 1.0) * 0.35 + align_pen;
                if score < best_score {
                    best_score = score;
                    best_j = Some(j);
                }
            }
            if let Some(j) = best_j {
                next_older[i] = Some(j);
                has_younger[j] = true;
                pt_tip_idx[j] = pt_tip_idx[i];
                let d = sub3(points[j].world_pos, pt_i.world_pos);
                let dist = len3(d);
                incoming_dir[j] = if dist > 0.03 {
                    Some(scale3(d, dist.recip()))
                } else {
                    in_dir
                };
            }
        }

        let ribbon_pos = |pt: &DocoContrailPoint| -> [f32; 3] {
            let age_sec = pt.age_f / 30.0;
            [
                pt.world_pos[0],
                pt.world_pos[1] + age_sec * 0.22,
                pt.world_pos[2],
            ]
        };
        let style_for = |tip: Option<&DocoProjectileTip>, scale: f32| {
            if let Some(t) = tip {
                if t.is_arrow {
                    (
                        0.38,
                        0.074 * scale,
                        2.15,
                        1.06,
                        0.26 * scale,
                        0.16,
                        0.80,
                        0.90,
                    )
                } else if t.is_shard {
                    (
                        0.44,
                        0.105 * scale,
                        2.15,
                        1.05,
                        0.35 * scale,
                        0.18,
                        0.92,
                        0.96,
                    )
                } else {
                    (
                        0.48,
                        0.105 * scale,
                        2.20,
                        1.06,
                        0.38 * scale,
                        0.16,
                        1.08,
                        1.35,
                    )
                }
            } else {
                (
                    0.46,
                    0.100 * scale,
                    2.05,
                    1.04,
                    0.28 * scale,
                    0.16,
                    1.02,
                    1.22,
                )
            }
        };

        let mut emitted_chain_start: Vec<bool> = vec![false; n_pts];
        for (ti, tip) in tips.iter().enumerate() {
            let (tail_dir, _speed) = tip_tail_dirs[ti];
            let scale = tip.scale.clamp(0.55, 1.5);
            let (flame_max_age, radius_base, intensity, heat_scale, min_nose_len, _, _, _) =
                style_for(Some(tip), scale);
            let nose_back = if tip.is_shard {
                0.0
            } else if tip.is_arrow {
                radius_base * 0.45
            } else {
                0.115 * scale
            };
            let nose_start = [
                tip.world_pos[0] + tail_dir[0] * nose_back,
                tip.world_pos[1] + tail_dir[1] * nose_back + 0.018,
                tip.world_pos[2] + tail_dir[2] * nose_back,
            ];
            let mut cur_pos = nose_start;
            let mut cur_age = 0.0f32;
            let mut cur_pt = tip_first_pt[ti];
            let mut total_emitted_len = 0.0f32;
            while let Some(pi) = cur_pt {
                emitted_chain_start[pi] = true;
                let pt = &points[pi];
                let p_pos = ribbon_pos(pt);
                let p_age = pt.age_norm;
                let step = sub3(p_pos, cur_pos);
                let step_len = len3(step);
                if cur_age <= 1e-4 && (step_len < 0.045 || dot3(step, tail_dir) < 0.02) {
                    cur_pt = next_older[pi];
                    continue;
                }
                if p_age >= flame_max_age {
                    if cur_age < flame_max_age {
                        let frac = ((flame_max_age - cur_age) / (p_age - cur_age).max(1e-4))
                            .clamp(0.0, 1.0);
                        let clip_pos = lerp3(cur_pos, p_pos, frac);
                        let u0 = (cur_age / flame_max_age).clamp(0.0, 1.0);
                        super::contrail::push_flame_ribbon_segment(
                            cur_pos,
                            clip_pos,
                            u0,
                            1.0,
                            radius_base,
                            intensity,
                            heat_scale,
                            1.0,
                            volumes,
                        );
                        total_emitted_len += len3(sub3(clip_pos, cur_pos));
                    }
                    break;
                }
                if step_len >= 0.025 {
                    let u0 = (cur_age / flame_max_age).clamp(0.0, 1.0);
                    let u1 = (p_age / flame_max_age).clamp(u0, 1.0);
                    super::contrail::push_flame_ribbon_segment(
                        cur_pos,
                        p_pos,
                        u0,
                        u1,
                        radius_base,
                        intensity,
                        heat_scale,
                        1.0,
                        volumes,
                    );
                    total_emitted_len += step_len;
                    cur_pos = p_pos;
                    cur_age = p_age;
                }
                cur_pt = next_older[pi];
            }
            if total_emitted_len < min_nose_len && cur_age < flame_max_age {
                let rem = (min_nose_len - total_emitted_len).max(0.14 * scale);
                let end_pos = add3(cur_pos, scale3(tail_dir, rem));
                let u0 = (cur_age / flame_max_age).clamp(0.0, 1.0);
                super::contrail::push_flame_ribbon_segment(
                    cur_pos,
                    end_pos,
                    u0,
                    1.0,
                    radius_base,
                    intensity,
                    heat_scale,
                    1.0,
                    volumes,
                );
            }
        }

        for &start_i in &order {
            if has_younger[start_i] || emitted_chain_start[start_i] {
                continue;
            }
            let scale = points[start_i].scale.clamp(0.55, 1.45);
            let (flame_max_age, radius_base, intensity, heat_scale, _, _, _, _) =
                style_for(None, scale);
            if points[start_i].age_norm >= flame_max_age {
                continue;
            }
            let mut cur_i = start_i;
            let mut emitted_any = false;
            while let Some(next_i) = next_older[cur_i] {
                let a_pt = &points[cur_i];
                let b_pt = &points[next_i];
                if a_pt.age_norm >= flame_max_age {
                    break;
                }
                let pos_a = ribbon_pos(a_pt);
                let pos_b = ribbon_pos(b_pt);
                let u0 = (a_pt.age_norm / flame_max_age).clamp(0.0, 1.0);
                let fade = 1.0 - smoothstep_f32(0.72, 0.99, u0);
                if b_pt.age_norm >= flame_max_age {
                    let frac = ((flame_max_age - a_pt.age_norm)
                        / (b_pt.age_norm - a_pt.age_norm).max(1e-4))
                    .clamp(0.0, 1.0);
                    let clip_b = lerp3(pos_a, pos_b, frac);
                    super::contrail::push_flame_ribbon_segment(
                        pos_a,
                        clip_b,
                        u0.max(0.01),
                        1.0,
                        radius_base,
                        intensity,
                        heat_scale,
                        fade,
                        volumes,
                    );
                    emitted_any = true;
                    break;
                }
                let u1 = (b_pt.age_norm / flame_max_age).clamp(u0, 1.0);
                if len3(sub3(pos_b, pos_a)) >= 0.025 {
                    super::contrail::push_flame_ribbon_segment(
                        pos_a,
                        pos_b,
                        u0.max(0.01),
                        u1,
                        radius_base,
                        intensity,
                        heat_scale,
                        fade,
                        volumes,
                    );
                    emitted_any = true;
                }
                cur_i = next_i;
            }
            if !emitted_any {
                let pt = &points[start_i];
                let u0 = (pt.age_norm / flame_max_age).clamp(0.01, 1.0);
                let fade = 1.0 - smoothstep_f32(0.70, 0.99, u0);
                let pos_a = ribbon_pos(pt);
                let dir = incoming_dir[start_i].unwrap_or([0.0, 1.0, 0.0]);
                let pos_b = add3(pos_a, scale3(dir, 0.18 * scale));
                super::contrail::push_flame_ribbon_segment(
                    pos_a,
                    pos_b,
                    u0,
                    1.0,
                    radius_base * 0.90,
                    intensity,
                    heat_scale,
                    fade,
                    volumes,
                );
            }
        }

        for (idx, pt) in points.iter().enumerate() {
            let tip_ref = pt_tip_idx[idx].map(|ti| &tips[ti]);
            let scale = pt.scale.clamp(0.55, 1.45);
            let (_, _, _, _, _, smoke_start, smoke_radius_mult, smoke_opacity_mult) =
                style_for(tip_ref, scale);
            if pt.age_norm < smoke_start {
                continue;
            }
            let smoke_t = ((pt.age_norm - smoke_start) / (0.95 - smoke_start)).clamp(0.0, 1.0);
            if smoke_t >= 0.98 {
                continue;
            }
            let best_tail = if let Some(next_i) = next_older[idx] {
                normalize3(
                    sub3(points[next_i].world_pos, pt.world_pos),
                    incoming_dir[idx].unwrap_or([0.0, 1.0, 0.0]),
                )
            } else {
                incoming_dir[idx].unwrap_or([0.0, 1.0, 0.0])
            };
            let ps = pt.seed;
            let age_sec = pt.age_f / 30.0;
            let drift_ang = hash_f32(ps ^ 0x1111_2222) * TAU;
            let lat_mag = (0.016 + smoke_t * 0.14) * (0.35 + 0.65 * hash_f32(ps ^ 0x2222_3333));
            let rise_y = age_sec * (0.28 + hash_f32(ps ^ 0x3333_4444) * 0.28);
            let p_world = [
                pt.world_pos[0] + drift_ang.cos() * lat_mag,
                pt.world_pos[1] + rise_y,
                pt.world_pos[2] + drift_ang.sin() * lat_mag,
            ];
            let fade_in = smoothstep_f32(0.0, 0.20, smoke_t);
            let u_sz = hash_f32(ps ^ 0x6666_7777);
            let size_var = 0.68 + u_sz * u_sz * 0.72;
            let smoke_r = (0.115 + smoke_t * 0.22) * size_var * scale * smoke_radius_mult;
            let aspect_y = 0.86 + hash_f32(ps ^ 0x7777_8888) * 0.42 + smoke_t * 0.22;
            let ex = smoke_r * (0.94 + 0.62 * best_tail[0].abs());
            let ey = smoke_r * (aspect_y + 0.40 * best_tail[1].abs());
            let ez = smoke_r * (0.94 + 0.62 * best_tail[2].abs());
            let shear_x = best_tail[0] * 0.42 + (hash_f32(ps ^ 0x8888_9999) - 0.5) * 0.42;
            let shear_z = best_tail[2] * 0.42 + (hash_f32(ps ^ 0x9999_aaaa) - 0.5) * 0.42;
            let soot_shade = 0.86 + hash_f32(ps ^ 0xaaaa_bbbb) * 0.36;
            let opacity = (0.42 + hash_f32(ps ^ 0xbbbb_cccc) * 0.18) * fade_in * smoke_opacity_mult;
            let under_heat = (1.0 - smoke_t * 3.4).clamp(0.0, 1.0) * 0.95;
            volumes.push(FireVolumeInstance {
                center_kind: [p_world[0], p_world[1], p_world[2], VOLUME_KIND_SMOKE],
                extents_age: [ex, ey, ez, smoke_t],
                lean_seed: [shear_x, 0.0, shear_z, hash_f32(ps ^ 0xcccc_dddd)],
                params: [soot_shade, opacity, under_heat, 1.0],
            });
        }
    }

    let tips = vec![
        DocoProjectileTip {
            world_pos: [6.0, 2.4, 0.0],
            world_vel: [11.0, 1.2, 0.5],
            scale: 1.0,
            is_arrow: false,
            is_shard: false,
        },
        DocoProjectileTip {
            world_pos: [5.5, 2.2, 1.2],
            world_vel: [14.0, 0.4, -2.0],
            scale: 0.85,
            is_arrow: true,
            is_shard: false,
        },
        DocoProjectileTip {
            world_pos: [1.0, 0.9, -2.0],
            world_vel: [3.2, 2.1, 1.5],
            scale: 0.75,
            is_arrow: false,
            is_shard: true,
        },
    ];

    let mut points = Vec::new();
    for step in 1..=20u32 {
        let t = step as f32;
        points.push(DocoContrailPoint {
            world_pos: [6.0 - t * 0.36, 2.4 - t * 0.04, -t * 0.02],
            tick: 120 - step,
            age_f: t,
            age_norm: (t / 24.0).clamp(0.0, 1.0),
            scale: 1.0,
            seed: 100 + step * 31,
        });
        if step % 2 == 1 {
            points.push(DocoContrailPoint {
                world_pos: [5.5 - t * 0.44, 2.2 - t * 0.02, 1.2 + t * 0.07],
                tick: 120 - step,
                age_f: t + 0.25,
                age_norm: ((t + 0.25) / 22.0).clamp(0.0, 1.0),
                scale: 0.85,
                seed: 2000 + step * 53,
            });
        }
        if step <= 8 {
            points.push(DocoContrailPoint {
                world_pos: [1.0 - t * 0.14, 0.9 - t * 0.05, -2.0 - t * 0.06],
                tick: 120 - step * 2,
                age_f: t * 1.5,
                age_norm: ((t * 1.5) / 18.0).clamp(0.0, 1.0),
                scale: 0.75,
                seed: 4000 + step * 71,
            });
        }
    }
    for low_tick in 0..=4u32 {
        points.push(DocoContrailPoint {
            world_pos: [-8.0 + (low_tick as f32) * 0.30, 1.2, 4.0],
            tick: low_tick,
            age_f: (6 - low_tick) as f32,
            age_norm: ((6 - low_tick) as f32 / 22.0).clamp(0.0, 1.0),
            scale: 1.0,
            seed: 9000 + low_tick * 19,
        });
    }
    points.reverse();

    let mut expected_vols = Vec::new();
    collect_doco_quadratic_reference(&points, &tips, &mut expected_vols);
    assert!(
        expected_vols.len() >= 25,
        "test dataset must produce substantial ribbons and smoke"
    );

    let mut scratch = ContrailScratch::default();
    let mut actual_vols = Vec::new();
    collect_doco_contrail_enhanced(&points, &tips, &mut scratch, &mut actual_vols);

    let expected_bits: Vec<_> = expected_vols.iter().map(volume_bits).collect();
    let actual_bits: Vec<_> = actual_vols.iter().map(volume_bits).collect();
    assert_eq!(
        actual_bits, expected_bits,
        "sliding-window contrail output must be bit-identical to quadratic reference"
    );

    let ptrs_after_first = scratch.buffer_ptrs();
    actual_vols.clear();
    collect_doco_contrail_enhanced(&points, &tips, &mut scratch, &mut actual_vols);
    assert_eq!(
        scratch.buffer_ptrs(),
        ptrs_after_first,
        "reusing ContrailScratch on same-sized input must perform zero heap reallocations"
    );
    let actual_bits_2: Vec<_> = actual_vols.iter().map(volume_bits).collect();
    assert_eq!(actual_bits_2, expected_bits);
}

#[test]
fn ground_fire_stamp_evicts_extinguished_cells_before_spread_lookup() {
    let mesh = test_mesh();
    let mut birth: HashMap<(i16, i16), GroundFireBirth> = HashMap::new();
    let mut stamp = 0u64;
    let mut last_t: Option<f32> = None;
    let mut cards = Vec::new();
    let mut sparks = Vec::new();

    let cell_a = M3FireCellSnapshot {
        cx: 1,
        cy: 1,
        timer: 90,
    };
    let cell_b = M3FireCellSnapshot {
        cx: 2,
        cy: 1,
        timer: 90,
    };
    let cell_c = M3FireCellSnapshot {
        cx: 3,
        cy: 1,
        timer: 90,
    };

    collect_ground_fire_cells(
        &mesh,
        &[cell_a],
        [0.0, 0.0, 0.0],
        100.0,
        30,
        1.0,
        &mut birth,
        &mut stamp,
        &mut last_t,
        &mut cards,
        &mut sparks,
    );
    assert_eq!(birth.len(), 1);
    assert!(birth.contains_key(&(1, 1)));

    cards.clear();
    sparks.clear();
    collect_ground_fire_cells(
        &mesh,
        &[cell_b],
        [0.0, 0.0, 0.0],
        100.0,
        60,
        2.0,
        &mut birth,
        &mut stamp,
        &mut last_t,
        &mut cards,
        &mut sparks,
    );
    assert!(
        !birth.contains_key(&(1, 1)),
        "extinguished cell (1,1) must be evicted by last_seen_stamp"
    );
    assert_eq!(
        birth.get(&(2, 1)).unwrap().spread_from,
        None,
        "evicted neighbor must not be used as a spread source for a newly lit cell"
    );

    cards.clear();
    sparks.clear();
    collect_ground_fire_cells(
        &mesh,
        &[cell_c, cell_b],
        [0.0, 0.0, 0.0],
        100.0,
        90,
        3.0,
        &mut birth,
        &mut stamp,
        &mut last_t,
        &mut cards,
        &mut sparks,
    );
    assert_eq!(birth.len(), 2);
    assert_eq!(
        birth.get(&(3, 1)).unwrap().spread_from,
        Some((2, 1)),
        "burning neighbor listed later in fire_cells must still be retained and detected as spread source"
    );
}

#[test]
fn interp_particle_world_matches_endpoints_and_midpoint() {
    let mesh = test_mesh();
    let def = LpgrDef {
        flags: LPGR_FLAG_IS_SPRITE,
        sprite_tag: Some(*b"flam"),
        physics_tag: None,
        scale_base: 256,
        scale_delta: 0,
        target_count_base: 1,
        target_count_delta: 0,
        initial_radius_base: 0,
        initial_radius_delta: 0,
        lifespan_base: 30,
        lifespan_delta: 0,
        z_offset: 0,
        fade_in_base: 0,
        fade_in_delta: 0,
        fade_out_base: 0,
        fade_out_delta: 0,
        duration_base: 0,
        duration_delta: 0,
        z_vel: 0,
        z_accel: 0,
        delay_base: 0,
        delay_delta: 0,
        next_lpgr_tag: None,
        local_light_tag: None,
    };
    let mut group = LpgrGroup::new(def, None, None, [512, 512, 256], 0, None, 1);
    let p = &mut group.particles[0];
    p.prev_world_fixed = [512, 512, 256];
    p.offset_fixed = [512, 1024, 512];

    let cur = p.world_fixed();
    let w0 = interp_particle_world(&mesh, p, 0.0);
    let w1 = interp_particle_world(&mesh, p, 1.0);
    let wm = interp_particle_world(&mesh, p, 0.5);
    let exp0 = m3_fixed_f32_to_world(&mesh, 512.0, 512.0, 256.0);
    let exp1 = m3_fixed_f32_to_world(&mesh, cur[0] as f32, cur[1] as f32, cur[2] as f32);
    for k in 0..3 {
        assert!((w0[k] - exp0[k]).abs() < 1e-5);
        assert!((w1[k] - exp1[k]).abs() < 1e-5);
        assert!((wm[k] - 0.5 * (exp0[k] + exp1[k])).abs() < 1e-5);
    }
}
