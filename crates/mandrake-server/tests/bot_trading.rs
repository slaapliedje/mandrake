use mandrake_net::game_kind::GameKind;
use mandrake_rec::{CommandPacket, CommandPayload, CommandType};
use mandrake_server::bot::{
    BotCommandEncoder, BotDifficulty, BotMatchRoster, BotPlayerInfo, BotWorldView,
    CellTerrainSample, GAME_TYPE_BODY_COUNT, ObjectiveFlagView, ProjectileFlightView, UnitProfile,
    UnitRole, UnitTradeRowView, UnitTradingView, UnitView, encode_unit_adjustment,
    is_valid_dedicated_myth2_command,
};

struct PreGameTradingWorld {
    tick: u32,
    trade_view: UnitTradingView,
    profiles: Vec<UnitProfile>,
}

impl BotWorldView for PreGameTradingWorld {
    fn current_tick(&self) -> u32 {
        self.tick
    }

    fn is_game_over(&self) -> bool {
        false
    }

    fn is_pre_game(&self) -> bool {
        true
    }

    fn game_type(&self) -> i16 {
        GAME_TYPE_BODY_COUNT
    }

    fn game_state(&self) -> i16 {
        0
    }

    fn game_timer(&self) -> i32 {
        600
    }

    fn game_time(&self) -> i32 {
        9_000
    }

    fn resolve_player(&self, net_id: u8) -> Option<BotPlayerInfo> {
        match net_id {
            1 => Some(BotPlayerInfo {
                player_index: 0,
                team: 0,
            }),
            2 => Some(BotPlayerInfo {
                player_index: 1,
                team: 0,
            }),
            _ => None,
        }
    }

    fn team_teammates(&self, bot_player_index: i16, bot_team: i16) -> Vec<i16> {
        if bot_team == 0 {
            [0i16, 1]
                .into_iter()
                .filter(|&p| p != bot_player_index)
                .collect()
        } else {
            Vec::new()
        }
    }

    fn is_team_captain(&self, bot_player_index: i16, bot_team: i16) -> bool {
        bot_team == 0 && bot_player_index == 0
    }

    fn teams_are_allied(&self, a: i16, b: i16) -> bool {
        a == b
    }

    fn map_cells(&self) -> (i32, i32) {
        (32, 32)
    }

    fn has_terrain_cells(&self) -> bool {
        false
    }

    fn has_terrain_heights(&self) -> bool {
        false
    }

    fn sample_cell_terrain(&self, _cx: i32, _cy: i32) -> CellTerrainSample {
        CellTerrainSample::default()
    }

    fn sample_ground_z(&self, _pos: (i32, i32)) -> i32 {
        0
    }

    fn is_point_wet_for_explosives(&self, _pos: (i32, i32)) -> bool {
        false
    }

    fn definition_count(&self) -> usize {
        self.profiles.len()
    }

    fn classify_definition(&self, def_idx: usize) -> UnitProfile {
        self.profiles[def_idx]
    }

    fn unit_count(&self) -> usize {
        0
    }

    fn unit(&self, _slot: usize) -> Option<UnitView> {
        None
    }

    fn flight_count(&self) -> usize {
        0
    }

    fn flight(&self, _index: usize) -> Option<ProjectileFlightView> {
        None
    }

    fn objective_flag_count(&self) -> usize {
        0
    }

    fn objective_flag(&self, _index: usize) -> Option<ObjectiveFlagView> {
        None
    }

    fn unit_trading_view(&self, bot_team: i16) -> Option<UnitTradingView> {
        (bot_team == 0).then(|| self.trade_view.clone())
    }
}

struct Myth2TestEncoder;

impl BotCommandEncoder for Myth2TestEncoder {
    fn encode_movement(
        &self,
        _bot_net_id: u8,
        _unit_ids: &[u16],
        _waypoints: &[(i32, i32)],
        _formation: Option<i16>,
        _facing: Option<u16>,
    ) -> Option<CommandPacket> {
        None
    }

    fn encode_target(
        &self,
        _bot_net_id: u8,
        _flags: u16,
        _attacker_ids: &[u16],
        _target_ids: &[u16],
    ) -> Option<CommandPacket> {
        None
    }

    fn encode_attack_location(
        &self,
        _bot_net_id: u8,
        _point: (i32, i32),
        _special: bool,
        _unit_ids: &[u16],
    ) -> Option<CommandPacket> {
        None
    }

    fn encode_general(
        &self,
        _bot_net_id: u8,
        _action: u16,
        _unit_ids: &[u16],
    ) -> Option<CommandPacket> {
        None
    }

    fn encode_inventory(
        &self,
        _bot_net_id: u8,
        _projectile_definition: i16,
        _slot: i16,
        _unit_ids: &[u16],
    ) -> Option<CommandPacket> {
        None
    }

    fn encode_unit_adjustment(&self, bot_net_id: u8, counts: &[i16]) -> Option<CommandPacket> {
        encode_unit_adjustment(bot_net_id, counts)
    }
}

fn make_profile(role: UnitRole, weight: i32) -> UnitProfile {
    UnitProfile {
        role,
        min_range: 0,
        max_range: 512,
        blast_radius: 0,
        projectile_speed: 256,
        unit_weight: weight,
        base_speed: 12,
        attack_recovery_ticks: 15,
        duds_in_water: false,
        flat_trajectory_explosive: false,
        self_detonation_untargeted: false,
        heal_untargeted: false,
        is_undead: false,
        can_throw_carried: false,
        primary_damage_mod_mask: 0,
    }
}

fn sample_world() -> PreGameTradingWorld {
    PreGameTradingWorld {
        tick: 1,
        profiles: vec![
            make_profile(UnitRole::MeleeVanguard, 200),
            make_profile(UnitRole::ExplosiveArtillery, 500),
            make_profile(UnitRole::HealerSupport, 380),
        ],
        trade_view: UnitTradingView {
            available_points: 0,
            already_applied: false,
            rows: vec![
                UnitTradeRowView {
                    monster_def_index: 0,
                    cost: 2,
                    initial_count: 10,
                    min_count: 2,
                    max_count: 12,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 1,
                    cost: 6,
                    initial_count: 0,
                    min_count: 0,
                    max_count: 3,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 2,
                    cost: 4,
                    initial_count: 0,
                    min_count: 0,
                    max_count: 2,
                    tradable: true,
                },
            ],
        },
    }
}

#[test]
fn teamed_bots_only_captain_submits_pre_game_unit_trade_once() {
    let mut world = sample_world();
    let mut roster =
        BotMatchRoster::with_game_difficulty(99, &[1, 2], GameKind::Myth2, BotDifficulty::Hard);
    let cmds = roster.tick_view(&world, &Myth2TestEncoder);
    assert_eq!(cmds.len(), 1, "only the team captain should emit a trade");
    assert_eq!(cmds[0].bot_net_id, 1);
    assert_eq!(cmds[0].kind(), CommandType::UnitAdjustment.to_u8());
    assert!(is_valid_dedicated_myth2_command(
        cmds[0].kind(),
        cmds[0].wire_payload(),
        2
    ));

    let raw = cmds[0].wire_payload();
    assert_eq!(raw.len(), 4 + 3 * 2);
    assert_eq!(i16::from_be_bytes([raw[0], raw[1]]), 0);
    assert_eq!(i16::from_be_bytes([raw[2], raw[3]]), 3);
    let counts: Vec<i16> = (0..3)
        .map(|i| i16::from_be_bytes([raw[4 + 2 * i], raw[5 + 2 * i]]))
        .collect();
    assert!(counts[0] < 10, "captain should trade some melee");
    assert!(counts[1] >= 1, "captain should buy artillery");
    assert!(counts[2] >= 1, "captain should buy healer");
    assert!(matches!(
        cmds[0].packet.payload,
        CommandPayload::UnitAdjustment(_)
    ));

    world.tick = 2;
    let second = roster.tick_view(&world, &Myth2TestEncoder);
    assert!(
        second.is_empty(),
        "captain must not re-submit unit adjustment on later pre-game ticks"
    );
}

#[test]
fn easy_bot_skips_pre_game_unit_trading() {
    let world = sample_world();
    let mut roster =
        BotMatchRoster::with_game_difficulty(99, &[1], GameKind::Myth2, BotDifficulty::Easy);
    let cmds = roster.tick_view(&world, &Myth2TestEncoder);
    assert!(
        cmds.is_empty(),
        "easy difficulty bot should keep default army without trading"
    );
}

fn decode_trade_counts(world: &PreGameTradingWorld, seed: u32, diff: BotDifficulty) -> Vec<i16> {
    let mut roster = BotMatchRoster::with_game_difficulty(seed, &[1], GameKind::Myth2, diff);
    let cmds = roster.tick_view(world, &Myth2TestEncoder);
    assert_eq!(cmds.len(), 1, "expected one unit adjustment command");
    let raw = cmds[0].wire_payload();
    let n = i16::from_be_bytes([raw[2], raw[3]]) as usize;
    (0..n)
        .map(|i| i16::from_be_bytes([raw[4 + 2 * i], raw[5 + 2 * i]]))
        .collect()
}

#[test]
fn healer_support_is_capped_at_one_even_with_large_budget() {
    let world = PreGameTradingWorld {
        tick: 1,
        profiles: vec![
            UnitProfile {
                role: UnitRole::MeleeVanguard,
                unit_weight: 300,
                base_speed: 48,
                attack_recovery_ticks: 22,
                ..make_profile(UnitRole::MeleeVanguard, 300)
            },
            UnitProfile {
                role: UnitRole::RangedDirect,
                max_range: 16 * 512,
                unit_weight: 200,
                base_speed: 42,
                attack_recovery_ticks: 30,
                ..make_profile(UnitRole::RangedDirect, 200)
            },
            UnitProfile {
                role: UnitRole::ExplosiveArtillery,
                max_range: 10 * 512,
                blast_radius: 2 * 512,
                unit_weight: 500,
                base_speed: 36,
                attack_recovery_ticks: 40,
                ..make_profile(UnitRole::ExplosiveArtillery, 500)
            },
            UnitProfile {
                role: UnitRole::HealerSupport,
                unit_weight: 400,
                base_speed: 44,
                ..make_profile(UnitRole::HealerSupport, 400)
            },
        ],
        trade_view: UnitTradingView {
            available_points: 20,
            already_applied: false,
            rows: vec![
                UnitTradeRowView {
                    monster_def_index: 0,
                    cost: 3,
                    initial_count: 10,
                    min_count: 0,
                    max_count: 16,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 1,
                    cost: 2,
                    initial_count: 4,
                    min_count: 0,
                    max_count: 12,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 2,
                    cost: 5,
                    initial_count: 1,
                    min_count: 0,
                    max_count: 4,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 3,
                    cost: 4,
                    initial_count: 2,
                    min_count: 0,
                    max_count: 3,
                    tradable: true,
                },
            ],
        },
    };

    for seed in 1..=20 {
        for diff in [BotDifficulty::Normal, BotDifficulty::Hard] {
            let counts = decode_trade_counts(&world, seed, diff);
            assert_eq!(
                counts[3], 1,
                "healer count must be capped at 1 (seed={seed}, diff={diff:?}, counts={counts:?})"
            );
        }
    }
}

#[test]
fn long_range_archers_are_not_displaced_by_short_range_carry_throwers() {
    let world = PreGameTradingWorld {
        tick: 1,
        profiles: vec![
            UnitProfile {
                role: UnitRole::MeleeVanguard,
                unit_weight: 300,
                base_speed: 48,
                attack_recovery_ticks: 22,
                ..make_profile(UnitRole::MeleeVanguard, 300)
            },
            UnitProfile {
                role: UnitRole::RangedDirect,
                max_range: 16 * 512,
                unit_weight: 200,
                base_speed: 42,
                attack_recovery_ticks: 30,
                can_throw_carried: false,
                ..make_profile(UnitRole::RangedDirect, 200)
            },
            UnitProfile {
                role: UnitRole::RangedDirect,
                max_range: 6 * 512,
                unit_weight: 200,
                base_speed: 60,
                attack_recovery_ticks: 24,
                can_throw_carried: true,
                ..make_profile(UnitRole::RangedDirect, 200)
            },
            UnitProfile {
                role: UnitRole::HealerSupport,
                unit_weight: 400,
                base_speed: 44,
                ..make_profile(UnitRole::HealerSupport, 400)
            },
        ],
        trade_view: UnitTradingView {
            available_points: 0,
            already_applied: false,
            rows: vec![
                UnitTradeRowView {
                    monster_def_index: 0,
                    cost: 3,
                    initial_count: 10,
                    min_count: 0,
                    max_count: 12,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 1,
                    cost: 2,
                    initial_count: 4,
                    min_count: 0,
                    max_count: 10,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 2,
                    cost: 2,
                    initial_count: 4,
                    min_count: 0,
                    max_count: 10,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 3,
                    cost: 4,
                    initial_count: 1,
                    min_count: 0,
                    max_count: 2,
                    tradable: true,
                },
            ],
        },
    };

    for seed in 1..=25 {
        for diff in [BotDifficulty::Normal, BotDifficulty::Hard] {
            let counts = decode_trade_counts(&world, seed, diff);
            assert!(
                counts[1] >= 4,
                "bot must keep a healthy long-range archer core (seed={seed}, diff={diff:?}, counts={counts:?})"
            );
            assert!(
                counts[2] <= 2,
                "short-range carry-thrower must be capped and not displace archers (seed={seed}, diff={diff:?}, counts={counts:?})"
            );
            assert!(
                counts[1] > counts[2],
                "archers must outnumber short-range carry-throwers (seed={seed}, diff={diff:?}, counts={counts:?})"
            );
        }
    }
}

#[test]
fn fast_durable_melee_outweighs_slow_cheap_melee_and_excessive_heavy_artillery() {
    let world = PreGameTradingWorld {
        tick: 1,
        profiles: vec![
            UnitProfile {
                role: UnitRole::MeleeVanguard,
                unit_weight: 100,
                base_speed: 25,
                attack_recovery_ticks: 45,
                is_undead: true,
                ..make_profile(UnitRole::MeleeVanguard, 100)
            },
            UnitProfile {
                role: UnitRole::MeleeVanguard,
                unit_weight: 300,
                base_speed: 52,
                attack_recovery_ticks: 22,
                is_undead: true,
                ..make_profile(UnitRole::MeleeVanguard, 300)
            },
            UnitProfile {
                role: UnitRole::RangedDirect,
                max_range: 16 * 512,
                unit_weight: 200,
                base_speed: 42,
                attack_recovery_ticks: 30,
                ..make_profile(UnitRole::RangedDirect, 200)
            },
            UnitProfile {
                role: UnitRole::ExplosiveArtillery,
                min_range: 5 * 512,
                max_range: 18 * 512,
                blast_radius: 3 * 512,
                unit_weight: 400,
                base_speed: 30,
                attack_recovery_ticks: 100,
                ..make_profile(UnitRole::ExplosiveArtillery, 400)
            },
        ],
        trade_view: UnitTradingView {
            available_points: 0,
            already_applied: false,
            rows: vec![
                UnitTradeRowView {
                    monster_def_index: 0,
                    cost: 1,
                    initial_count: 16,
                    min_count: 0,
                    max_count: 24,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 1,
                    cost: 3,
                    initial_count: 4,
                    min_count: 0,
                    max_count: 12,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 2,
                    cost: 2,
                    initial_count: 4,
                    min_count: 0,
                    max_count: 10,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 3,
                    cost: 4,
                    initial_count: 3,
                    min_count: 0,
                    max_count: 6,
                    tradable: true,
                },
            ],
        },
    };

    for seed in 1..=25 {
        for diff in [BotDifficulty::Normal, BotDifficulty::Hard] {
            let counts = decode_trade_counts(&world, seed, diff);
            let slow_spend = i32::from(counts[0]);
            let fast_spend = i32::from(counts[1]) * 3;
            assert!(
                fast_spend > slow_spend * 2,
                "fast durable melee must dominate melee budget over slow cheap melee (seed={seed}, diff={diff:?}, counts={counts:?})"
            );
            assert!(
                counts[3] <= 2,
                "slow heavy artillery must be capped at 2 (seed={seed}, diff={diff:?}, counts={counts:?})"
            );
        }
    }
}

#[test]
fn doctrine_aware_trading_shifts_melee_and_ranged_while_preserving_safety_caps() {
    use mandrake_server::bot::{
        BotRng, GameDoctrine, RoleCache, plan_unit_trade_with_doctrine, verify_trade_invariants,
    };

    let world = PreGameTradingWorld {
        tick: 1,
        profiles: vec![
            UnitProfile {
                role: UnitRole::MeleeVanguard,
                unit_weight: 300,
                base_speed: 48,
                attack_recovery_ticks: 22,
                ..make_profile(UnitRole::MeleeVanguard, 300)
            },
            UnitProfile {
                role: UnitRole::RangedDirect,
                max_range: 16 * 512,
                unit_weight: 200,
                base_speed: 42,
                attack_recovery_ticks: 30,
                can_throw_carried: false,
                ..make_profile(UnitRole::RangedDirect, 200)
            },
            UnitProfile {
                role: UnitRole::RangedDirect,
                max_range: 6 * 512,
                unit_weight: 200,
                base_speed: 60,
                attack_recovery_ticks: 24,
                can_throw_carried: true,
                ..make_profile(UnitRole::RangedDirect, 200)
            },
            UnitProfile {
                role: UnitRole::ExplosiveArtillery,
                max_range: 10 * 512,
                blast_radius: 2 * 512,
                unit_weight: 480,
                base_speed: 36,
                attack_recovery_ticks: 40,
                ..make_profile(UnitRole::ExplosiveArtillery, 480)
            },
            UnitProfile {
                role: UnitRole::HealerSupport,
                unit_weight: 400,
                base_speed: 44,
                ..make_profile(UnitRole::HealerSupport, 400)
            },
        ],
        trade_view: UnitTradingView {
            available_points: 10,
            already_applied: false,
            rows: vec![
                UnitTradeRowView {
                    monster_def_index: 0,
                    cost: 3,
                    initial_count: 10,
                    min_count: 0,
                    max_count: 20,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 1,
                    cost: 2,
                    initial_count: 4,
                    min_count: 0,
                    max_count: 16,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 2,
                    cost: 2,
                    initial_count: 4,
                    min_count: 0,
                    max_count: 10,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 3,
                    cost: 5,
                    initial_count: 1,
                    min_count: 0,
                    max_count: 4,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 4,
                    cost: 4,
                    initial_count: 2,
                    min_count: 0,
                    max_count: 3,
                    tradable: true,
                },
            ],
        },
    };

    let total_budget = 10 * 3 + 4 * 2 + 4 * 2 + 5 + 2 * 4 + 10;
    let mut hg_melee_sum = 0i32;
    let mut hg_ranged_sum = 0i32;
    let mut tempo_melee_sum = 0i32;
    let mut tempo_ranged_sum = 0i32;

    for seed in 1..=20u32 {
        let mut roles = RoleCache::default();
        let mut rng_hg = BotRng::new(seed, 1);
        let hg = plan_unit_trade_with_doctrine(
            &world,
            &mut roles,
            &world.trade_view,
            BotDifficulty::Hard,
            Some(GameDoctrine::HighGroundAnchor),
            &mut rng_hg,
        )
        .expect("HighGroundAnchor trade");

        let mut rng_tp = BotRng::new(seed, 1);
        let tp = plan_unit_trade_with_doctrine(
            &world,
            &mut roles,
            &world.trade_view,
            BotDifficulty::Hard,
            Some(GameDoctrine::TempoPush),
            &mut rng_tp,
        )
        .expect("TempoPush trade");

        for counts in [&hg, &tp] {
            assert!(verify_trade_invariants(
                &world.trade_view,
                counts,
                total_budget
            ));
            assert_eq!(counts[4], 1, "healer count must remain capped at 1");
            assert!(counts[2] <= 2, "carry-throwers must remain capped at 2");
            assert!(
                counts[1] > counts[2],
                "long-range archers must outnumber carry-throwers: {counts:?}"
            );
            assert!(counts[3] <= 3, "total artillery must remain capped at 3");
        }

        hg_melee_sum += i32::from(hg[0]);
        hg_ranged_sum += i32::from(hg[1]);
        tempo_melee_sum += i32::from(tp[0]);
        tempo_ranged_sum += i32::from(tp[1]);
    }

    assert!(
        tempo_melee_sum > hg_melee_sum,
        "TempoPush should buy more melee than HighGroundAnchor: tempo={tempo_melee_sum} hg={hg_melee_sum}"
    );
    assert!(
        hg_ranged_sum > tempo_ranged_sum,
        "HighGroundAnchor should buy more ranged than TempoPush: hg={hg_ranged_sum} tempo={tempo_ranged_sum}"
    );
}

#[test]
fn high_cost_super_unit_is_preserved_and_bought_over_cheap_melee() {
    use mandrake_server::bot::verify_trade_invariants;

    let profiles = vec![
        UnitProfile {
            role: UnitRole::MeleeVanguard,
            unit_weight: 1200,
            base_speed: 36,
            attack_recovery_ticks: 80,
            ..make_profile(UnitRole::MeleeVanguard, 1200)
        },
        UnitProfile {
            role: UnitRole::MeleeVanguard,
            unit_weight: 200,
            base_speed: 48,
            attack_recovery_ticks: 22,
            ..make_profile(UnitRole::MeleeVanguard, 200)
        },
        UnitProfile {
            role: UnitRole::RangedDirect,
            max_range: 16 * 512,
            unit_weight: 200,
            base_speed: 42,
            attack_recovery_ticks: 30,
            ..make_profile(UnitRole::RangedDirect, 200)
        },
        UnitProfile {
            role: UnitRole::HealerSupport,
            unit_weight: 400,
            base_speed: 44,
            ..make_profile(UnitRole::HealerSupport, 400)
        },
    ];

    let preserve_world = PreGameTradingWorld {
        tick: 1,
        profiles: profiles.clone(),
        trade_view: UnitTradingView {
            available_points: 0,
            already_applied: false,
            rows: vec![
                UnitTradeRowView {
                    monster_def_index: 0,
                    cost: 12,
                    initial_count: 1,
                    min_count: 0,
                    max_count: 2,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 1,
                    cost: 2,
                    initial_count: 12,
                    min_count: 0,
                    max_count: 20,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 2,
                    cost: 2,
                    initial_count: 4,
                    min_count: 0,
                    max_count: 10,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 3,
                    cost: 4,
                    initial_count: 0,
                    min_count: 0,
                    max_count: 3,
                    tradable: true,
                },
            ],
        },
    };

    let buy_world = PreGameTradingWorld {
        tick: 1,
        profiles,
        trade_view: UnitTradingView {
            available_points: 0,
            already_applied: false,
            rows: vec![
                UnitTradeRowView {
                    monster_def_index: 0,
                    cost: 12,
                    initial_count: 0,
                    min_count: 0,
                    max_count: 2,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 1,
                    cost: 2,
                    initial_count: 18,
                    min_count: 0,
                    max_count: 24,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 2,
                    cost: 2,
                    initial_count: 4,
                    min_count: 0,
                    max_count: 10,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 3,
                    cost: 4,
                    initial_count: 0,
                    min_count: 0,
                    max_count: 3,
                    tradable: true,
                },
            ],
        },
    };

    let total_budget = 44;
    for seed in 1..=25 {
        for diff in [BotDifficulty::Normal, BotDifficulty::Hard] {
            let preserved = decode_trade_counts(&preserve_world, seed, diff);
            assert!(verify_trade_invariants(
                &preserve_world.trade_view,
                &preserved,
                total_budget
            ));
            assert!(
                preserved[0] >= 1,
                "super-unit must be preserved rather than sold for cheap melee (seed={seed}, diff={diff:?}, counts={preserved:?})"
            );

            let bought = decode_trade_counts(&buy_world, seed, diff);
            assert!(verify_trade_invariants(
                &buy_world.trade_view,
                &bought,
                total_budget
            ));
            assert!(
                bought[0] >= 1,
                "super-unit must be purchased over cheap melee (seed={seed}, diff={diff:?}, counts={bought:?})"
            );
        }
    }
}

#[test]
fn healer_cap_scales_with_high_cost_super_units_and_budget() {
    use mandrake_server::bot::verify_trade_invariants;

    let super_profiles = vec![
        UnitProfile {
            role: UnitRole::MeleeVanguard,
            unit_weight: 1200,
            base_speed: 42,
            attack_recovery_ticks: 75,
            ..make_profile(UnitRole::MeleeVanguard, 1200)
        },
        UnitProfile {
            role: UnitRole::MeleeVanguard,
            unit_weight: 300,
            base_speed: 48,
            attack_recovery_ticks: 22,
            ..make_profile(UnitRole::MeleeVanguard, 300)
        },
        UnitProfile {
            role: UnitRole::RangedDirect,
            max_range: 16 * 512,
            unit_weight: 200,
            base_speed: 42,
            attack_recovery_ticks: 30,
            ..make_profile(UnitRole::RangedDirect, 200)
        },
        UnitProfile {
            role: UnitRole::ExplosiveArtillery,
            max_range: 10 * 512,
            blast_radius: 2 * 512,
            unit_weight: 500,
            base_speed: 36,
            attack_recovery_ticks: 40,
            ..make_profile(UnitRole::ExplosiveArtillery, 500)
        },
        UnitProfile {
            role: UnitRole::HealerSupport,
            unit_weight: 400,
            base_speed: 44,
            ..make_profile(UnitRole::HealerSupport, 400)
        },
    ];

    let medium_super_world = PreGameTradingWorld {
        tick: 1,
        profiles: super_profiles.clone(),
        trade_view: UnitTradingView {
            available_points: 10,
            already_applied: false,
            rows: vec![
                UnitTradeRowView {
                    monster_def_index: 0,
                    cost: 12,
                    initial_count: 1,
                    min_count: 0,
                    max_count: 2,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 1,
                    cost: 3,
                    initial_count: 8,
                    min_count: 0,
                    max_count: 16,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 2,
                    cost: 2,
                    initial_count: 4,
                    min_count: 0,
                    max_count: 12,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 3,
                    cost: 5,
                    initial_count: 1,
                    min_count: 0,
                    max_count: 3,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 4,
                    cost: 4,
                    initial_count: 0,
                    min_count: 0,
                    max_count: 4,
                    tradable: true,
                },
            ],
        },
    };

    let large_super_world = PreGameTradingWorld {
        tick: 1,
        profiles: super_profiles,
        trade_view: UnitTradingView {
            available_points: 20,
            already_applied: false,
            rows: vec![
                UnitTradeRowView {
                    monster_def_index: 0,
                    cost: 12,
                    initial_count: 2,
                    min_count: 0,
                    max_count: 3,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 1,
                    cost: 3,
                    initial_count: 12,
                    min_count: 0,
                    max_count: 20,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 2,
                    cost: 2,
                    initial_count: 6,
                    min_count: 0,
                    max_count: 16,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 3,
                    cost: 5,
                    initial_count: 1,
                    min_count: 0,
                    max_count: 3,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 4,
                    cost: 4,
                    initial_count: 0,
                    min_count: 0,
                    max_count: 4,
                    tradable: true,
                },
            ],
        },
    };

    let standard_large_world = PreGameTradingWorld {
        tick: 1,
        profiles: vec![
            UnitProfile {
                role: UnitRole::MeleeVanguard,
                unit_weight: 300,
                base_speed: 48,
                attack_recovery_ticks: 22,
                ..make_profile(UnitRole::MeleeVanguard, 300)
            },
            UnitProfile {
                role: UnitRole::RangedDirect,
                max_range: 16 * 512,
                unit_weight: 200,
                base_speed: 42,
                attack_recovery_ticks: 30,
                ..make_profile(UnitRole::RangedDirect, 200)
            },
            UnitProfile {
                role: UnitRole::ExplosiveArtillery,
                max_range: 10 * 512,
                blast_radius: 2 * 512,
                unit_weight: 500,
                base_speed: 36,
                attack_recovery_ticks: 40,
                ..make_profile(UnitRole::ExplosiveArtillery, 500)
            },
            UnitProfile {
                role: UnitRole::HealerSupport,
                unit_weight: 400,
                base_speed: 44,
                ..make_profile(UnitRole::HealerSupport, 400)
            },
        ],
        trade_view: UnitTradingView {
            available_points: 20,
            already_applied: false,
            rows: vec![
                UnitTradeRowView {
                    monster_def_index: 0,
                    cost: 3,
                    initial_count: 16,
                    min_count: 0,
                    max_count: 24,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 1,
                    cost: 2,
                    initial_count: 8,
                    min_count: 0,
                    max_count: 16,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 2,
                    cost: 5,
                    initial_count: 2,
                    min_count: 0,
                    max_count: 4,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 3,
                    cost: 4,
                    initial_count: 0,
                    min_count: 0,
                    max_count: 4,
                    tradable: true,
                },
            ],
        },
    };

    for seed in 1..=20 {
        for diff in [BotDifficulty::Normal, BotDifficulty::Hard] {
            let med = decode_trade_counts(&medium_super_world, seed, diff);
            assert!(verify_trade_invariants(
                &medium_super_world.trade_view,
                &med,
                59
            ));
            assert!(med[0] >= 1, "expected super-unit in medium army: {med:?}");
            assert_eq!(
                med[4], 2,
                "medium super-unit army should allow and buy 2 healers (seed={seed}, diff={diff:?}, counts={med:?})"
            );

            let large = decode_trade_counts(&large_super_world, seed, diff);
            assert!(verify_trade_invariants(
                &large_super_world.trade_view,
                &large,
                97
            ));
            assert!(
                large[0] >= 1,
                "expected super-unit in large army: {large:?}"
            );
            assert_eq!(
                large[4], 3,
                "large super-unit army (budget >= 80) should scale healer cap to 3 (seed={seed}, diff={diff:?}, counts={large:?})"
            );

            let std_large = decode_trade_counts(&standard_large_world, seed, diff);
            assert!(verify_trade_invariants(
                &standard_large_world.trade_view,
                &std_large,
                94
            ));
            assert_eq!(
                std_large[3], 1,
                "standard army without super-units must remain capped at 1 healer (seed={seed}, diff={diff:?}, counts={std_large:?})"
            );
        }
    }
}

#[test]
fn low_weight_high_cost_super_units_are_drafted_and_scale_healers() {
    use mandrake_server::bot::verify_trade_invariants;

    let world = PreGameTradingWorld {
        tick: 1,
        profiles: vec![
            UnitProfile {
                role: UnitRole::MeleeVanguard,
                unit_weight: 400,
                base_speed: 44,
                attack_recovery_ticks: 40,
                ..make_profile(UnitRole::MeleeVanguard, 400)
            },
            UnitProfile {
                role: UnitRole::MeleeVanguard,
                unit_weight: 400,
                base_speed: 38,
                attack_recovery_ticks: 75,
                ..make_profile(UnitRole::MeleeVanguard, 400)
            },
            UnitProfile {
                role: UnitRole::MeleeVanguard,
                unit_weight: 200,
                base_speed: 48,
                attack_recovery_ticks: 22,
                ..make_profile(UnitRole::MeleeVanguard, 200)
            },
            UnitProfile {
                role: UnitRole::MeleeVanguard,
                unit_weight: 300,
                base_speed: 46,
                attack_recovery_ticks: 28,
                ..make_profile(UnitRole::MeleeVanguard, 300)
            },
            UnitProfile {
                role: UnitRole::HealerSupport,
                unit_weight: 400,
                base_speed: 44,
                ..make_profile(UnitRole::HealerSupport, 400)
            },
            UnitProfile {
                role: UnitRole::ExplosiveArtillery,
                min_range: 5 * 512,
                max_range: 18 * 512,
                blast_radius: 3 * 512,
                unit_weight: 500,
                base_speed: 30,
                attack_recovery_ticks: 90,
                ..make_profile(UnitRole::ExplosiveArtillery, 500)
            },
            UnitProfile {
                role: UnitRole::Detonator,
                unit_weight: 350,
                base_speed: 36,
                ..make_profile(UnitRole::Detonator, 350)
            },
        ],
        trade_view: UnitTradingView {
            available_points: 0,
            already_applied: false,
            rows: vec![
                UnitTradeRowView {
                    monster_def_index: 0,
                    cost: 12,
                    initial_count: 0,
                    min_count: 0,
                    max_count: 2,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 1,
                    cost: 16,
                    initial_count: 0,
                    min_count: 0,
                    max_count: 1,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 2,
                    cost: 2,
                    initial_count: 18,
                    min_count: 0,
                    max_count: 24,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 3,
                    cost: 3,
                    initial_count: 12,
                    min_count: 0,
                    max_count: 16,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 4,
                    cost: 4,
                    initial_count: 1,
                    min_count: 0,
                    max_count: 4,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 5,
                    cost: 6,
                    initial_count: 2,
                    min_count: 0,
                    max_count: 4,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 6,
                    cost: 4,
                    initial_count: 1,
                    min_count: 0,
                    max_count: 3,
                    tradable: true,
                },
            ],
        },
    };

    let total_budget = 18 * 2 + 12 * 3 + 4 + 2 * 6 + 4;
    for seed in 1..=25 {
        for diff in [BotDifficulty::Normal, BotDifficulty::Hard] {
            let counts = decode_trade_counts(&world, seed, diff);
            assert!(verify_trade_invariants(
                &world.trade_view,
                &counts,
                total_budget
            ));
            assert!(
                counts[0] + counts[1] >= 1,
                "bot must draft at least one zero-initial high-cost super-unit (seed={seed}, diff={diff:?}, counts={counts:?})"
            );
            assert!(
                (2..=3).contains(&counts[4]),
                "healers must scale to 2-3 once super-units are drafted (seed={seed}, diff={diff:?}, counts={counts:?})"
            );
        }
    }
}

#[test]
fn rare_high_cost_artillery_elite_qualifies_as_super_unit() {
    use mandrake_server::bot::verify_trade_invariants;

    let world = PreGameTradingWorld {
        tick: 1,
        profiles: vec![
            UnitProfile {
                role: UnitRole::ExplosiveArtillery,
                min_range: 4 * 512,
                max_range: 14 * 512,
                blast_radius: 2 * 512,
                unit_weight: 400,
                base_speed: 38,
                attack_recovery_ticks: 80,
                ..make_profile(UnitRole::ExplosiveArtillery, 400)
            },
            UnitProfile {
                role: UnitRole::MeleeVanguard,
                unit_weight: 200,
                base_speed: 48,
                attack_recovery_ticks: 22,
                ..make_profile(UnitRole::MeleeVanguard, 200)
            },
            UnitProfile {
                role: UnitRole::ExplosiveArtillery,
                max_range: 10 * 512,
                blast_radius: 2 * 512,
                unit_weight: 500,
                base_speed: 36,
                attack_recovery_ticks: 40,
                ..make_profile(UnitRole::ExplosiveArtillery, 500)
            },
            UnitProfile {
                role: UnitRole::HealerSupport,
                unit_weight: 400,
                base_speed: 44,
                ..make_profile(UnitRole::HealerSupport, 400)
            },
        ],
        trade_view: UnitTradingView {
            available_points: 0,
            already_applied: false,
            rows: vec![
                UnitTradeRowView {
                    monster_def_index: 0,
                    cost: 12,
                    initial_count: 0,
                    min_count: 0,
                    max_count: 2,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 1,
                    cost: 2,
                    initial_count: 20,
                    min_count: 0,
                    max_count: 24,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 2,
                    cost: 5,
                    initial_count: 2,
                    min_count: 0,
                    max_count: 4,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 3,
                    cost: 4,
                    initial_count: 1,
                    min_count: 0,
                    max_count: 4,
                    tradable: true,
                },
            ],
        },
    };

    let total_budget = 20 * 2 + 2 * 5 + 4;
    for seed in 1..=25 {
        for diff in [BotDifficulty::Normal, BotDifficulty::Hard] {
            let counts = decode_trade_counts(&world, seed, diff);
            assert!(verify_trade_invariants(
                &world.trade_view,
                &counts,
                total_budget
            ));
            assert!(
                counts[0] >= 1,
                "rare high-cost artillery elite must be drafted as a super-unit (seed={seed}, diff={diff:?}, counts={counts:?})"
            );
            assert!(
                counts[3] >= 2,
                "rare high-cost artillery elite must trigger healer scaling (seed={seed}, diff={diff:?}, counts={counts:?})"
            );
        }
    }
}
