use std::fmt;
use std::path::Path;
use std::str::FromStr;

use mandrake_net::game_kind::GameKind;
use mandrake_rec::WORLD_UNITS_PER_CELL;
use toml_edit::{DocumentMut, Item, Value};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BotDifficulty {
    Easy,
    #[default]
    Normal,
    Hard,
}

impl BotDifficulty {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Easy => "easy",
            Self::Normal => "normal",
            Self::Hard => "hard",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let cleaned = raw.trim_matches(|c: char| {
            c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | '<' | '>' | ',' | '.')
        });
        if cleaned.eq_ignore_ascii_case("easy") || cleaned.eq_ignore_ascii_case("e") {
            Some(Self::Easy)
        } else if cleaned.eq_ignore_ascii_case("normal")
            || cleaned.eq_ignore_ascii_case("norm")
            || cleaned.eq_ignore_ascii_case("medium")
            || cleaned.eq_ignore_ascii_case("med")
            || cleaned.eq_ignore_ascii_case("n")
            || cleaned.eq_ignore_ascii_case("m")
        {
            Some(Self::Normal)
        } else if cleaned.eq_ignore_ascii_case("hard")
            || cleaned.eq_ignore_ascii_case("veteran")
            || cleaned.eq_ignore_ascii_case("vet")
            || cleaned.eq_ignore_ascii_case("h")
        {
            Some(Self::Hard)
        } else {
            None
        }
    }

    pub fn params(&self) -> BotParams {
        self.params_for(GameKind::Myth2)
    }

    pub fn params_for(&self, game: GameKind) -> BotParams {
        BotParams::for_game(game, *self)
    }
}

impl fmt::Display for BotDifficulty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for BotDifficulty {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
            .ok_or_else(|| format!("unknown bot difficulty {s:?} (expected easy, normal, or hard)"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotParams {
    pub max_commands_per_second: i32,
    pub reaction_delay_ticks: i32,
    pub attention_radius_wu: i32,
    pub juke_chance_pct: i32,
    pub enable_focus_fire: bool,
    pub enable_melee_pounce: bool,
    pub enable_kiting: bool,
    pub enable_wet_dud_gate: bool,
    pub enable_ballistic_los: bool,
    pub enable_flanking: bool,
    pub enable_scout_decoy: bool,
    pub enable_poke_and_screen: bool,
    pub use_learned_policy: bool,
    pub policy_weight_pct: i32,
    pub ffa_hold_value_ratio_pct: i32,
    pub trade_ranged_advantage_weight: i32,
    pub trade_uphill_penalty_per_100z: i32,
    pub trade_wet_crossing_penalty: i32,
    pub trade_choke_aoe_penalty: i32,
    pub poke_standoff_margin_wu: i32,
    pub support_standoff_wu: i32,
    pub perch_elevation_weight: i32,
    pub lmoth_early_push_ratio_pct: i32,
    pub cluster_distance_weight: i32,
    pub flank_min_vanguard: i32,
    pub flank_wing_pct: i32,
    pub flank_lateral_offset_wu: i32,
    pub scout_lead_offset_wu: i32,
    pub aoe_loose_formation_radius_wu: i32,
    pub move_hysteresis_wu: i32,
    pub ff_ally_weight_pct: i32,
    pub ff_margin_wu: i32,
    pub wet_dud_penalty: i32,
    pub kite_trigger_wu: i32,
    pub kite_step_wu: i32,
    pub kite_cooldown_ticks: i32,
    pub juke_step_wu: i32,
    pub heal_hp_threshold_pct: i32,
    pub detonator_worth_ratio_pct: i32,
}

impl Default for BotParams {
    fn default() -> Self {
        Self::NORMAL
    }
}

pub struct ParamSpec {
    pub name: &'static str,
    pub min: i32,
    pub max: i32,
    pub train_min: i32,
    pub train_max: i32,
    pub get: fn(&BotParams) -> i32,
    pub set: fn(&mut BotParams, i32),
}

pub const TUNABLE_I32_PARAMS: &[ParamSpec] = &[
    ParamSpec {
        name: "reaction_delay_ticks",
        min: 9,
        max: 90,
        train_min: 9,
        train_max: 24,
        get: |p| p.reaction_delay_ticks,
        set: |p, v| p.reaction_delay_ticks = v,
    },
    ParamSpec {
        name: "attention_radius_wu",
        min: 6 * WORLD_UNITS_PER_CELL,
        max: 32 * WORLD_UNITS_PER_CELL,
        train_min: 12 * WORLD_UNITS_PER_CELL,
        train_max: 20 * WORLD_UNITS_PER_CELL,
        get: |p| p.attention_radius_wu,
        set: |p, v| p.attention_radius_wu = v,
    },
    ParamSpec {
        name: "juke_chance_pct",
        min: 0,
        max: 100,
        train_min: 60,
        train_max: 90,
        get: |p| p.juke_chance_pct,
        set: |p, v| p.juke_chance_pct = v,
    },
    ParamSpec {
        name: "ffa_hold_value_ratio_pct",
        min: 40,
        max: 120,
        train_min: 55,
        train_max: 105,
        get: |p| p.ffa_hold_value_ratio_pct,
        set: |p, v| p.ffa_hold_value_ratio_pct = v,
    },
    ParamSpec {
        name: "trade_ranged_advantage_weight",
        min: 0,
        max: 400,
        train_min: 40,
        train_max: 320,
        get: |p| p.trade_ranged_advantage_weight,
        set: |p, v| p.trade_ranged_advantage_weight = v,
    },
    ParamSpec {
        name: "trade_uphill_penalty_per_100z",
        min: 0,
        max: 500,
        train_min: 50,
        train_max: 360,
        get: |p| p.trade_uphill_penalty_per_100z,
        set: |p, v| p.trade_uphill_penalty_per_100z = v,
    },
    ParamSpec {
        name: "trade_wet_crossing_penalty",
        min: 0,
        max: 1200,
        train_min: 150,
        train_max: 950,
        get: |p| p.trade_wet_crossing_penalty,
        set: |p, v| p.trade_wet_crossing_penalty = v,
    },
    ParamSpec {
        name: "trade_choke_aoe_penalty",
        min: 0,
        max: 1200,
        train_min: 150,
        train_max: 950,
        get: |p| p.trade_choke_aoe_penalty,
        set: |p, v| p.trade_choke_aoe_penalty = v,
    },
    ParamSpec {
        name: "poke_standoff_margin_wu",
        min: 2 * WORLD_UNITS_PER_CELL,
        max: 10 * WORLD_UNITS_PER_CELL,
        train_min: 2 * WORLD_UNITS_PER_CELL,
        train_max: 8 * WORLD_UNITS_PER_CELL,
        get: |p| p.poke_standoff_margin_wu,
        set: |p, v| p.poke_standoff_margin_wu = v,
    },
    ParamSpec {
        name: "support_standoff_wu",
        min: 3 * WORLD_UNITS_PER_CELL,
        max: 9 * WORLD_UNITS_PER_CELL,
        train_min: 3 * WORLD_UNITS_PER_CELL,
        train_max: 8 * WORLD_UNITS_PER_CELL,
        get: |p| p.support_standoff_wu,
        set: |p, v| p.support_standoff_wu = v,
    },
    ParamSpec {
        name: "perch_elevation_weight",
        min: 1,
        max: 16,
        train_min: 2,
        train_max: 12,
        get: |p| p.perch_elevation_weight,
        set: |p, v| p.perch_elevation_weight = v,
    },
    ParamSpec {
        name: "lmoth_early_push_ratio_pct",
        min: 40,
        max: 100,
        train_min: 50,
        train_max: 90,
        get: |p| p.lmoth_early_push_ratio_pct,
        set: |p, v| p.lmoth_early_push_ratio_pct = v,
    },
    ParamSpec {
        name: "cluster_distance_weight",
        min: 1,
        max: 8,
        train_min: 1,
        train_max: 6,
        get: |p| p.cluster_distance_weight,
        set: |p, v| p.cluster_distance_weight = v,
    },
    ParamSpec {
        name: "flank_min_vanguard",
        min: 3,
        max: 12,
        train_min: 3,
        train_max: 7,
        get: |p| p.flank_min_vanguard,
        set: |p, v| p.flank_min_vanguard = v,
    },
    ParamSpec {
        name: "flank_wing_pct",
        min: 20,
        max: 50,
        train_min: 25,
        train_max: 45,
        get: |p| p.flank_wing_pct,
        set: |p, v| p.flank_wing_pct = v,
    },
    ParamSpec {
        name: "flank_lateral_offset_wu",
        min: 3 * WORLD_UNITS_PER_CELL,
        max: 10 * WORLD_UNITS_PER_CELL,
        train_min: 3 * WORLD_UNITS_PER_CELL,
        train_max: 8 * WORLD_UNITS_PER_CELL,
        get: |p| p.flank_lateral_offset_wu,
        set: |p, v| p.flank_lateral_offset_wu = v,
    },
    ParamSpec {
        name: "scout_lead_offset_wu",
        min: 3 * WORLD_UNITS_PER_CELL,
        max: 8 * WORLD_UNITS_PER_CELL,
        train_min: 3 * WORLD_UNITS_PER_CELL,
        train_max: 7 * WORLD_UNITS_PER_CELL,
        get: |p| p.scout_lead_offset_wu,
        set: |p, v| p.scout_lead_offset_wu = v,
    },
    ParamSpec {
        name: "aoe_loose_formation_radius_wu",
        min: 6 * WORLD_UNITS_PER_CELL,
        max: 22 * WORLD_UNITS_PER_CELL,
        train_min: 10 * WORLD_UNITS_PER_CELL,
        train_max: 20 * WORLD_UNITS_PER_CELL,
        get: |p| p.aoe_loose_formation_radius_wu,
        set: |p, v| p.aoe_loose_formation_radius_wu = v,
    },
    ParamSpec {
        name: "move_hysteresis_wu",
        min: WORLD_UNITS_PER_CELL,
        max: 4 * WORLD_UNITS_PER_CELL,
        train_min: WORLD_UNITS_PER_CELL,
        train_max: 3 * WORLD_UNITS_PER_CELL,
        get: |p| p.move_hysteresis_wu,
        set: |p, v| p.move_hysteresis_wu = v,
    },
    ParamSpec {
        name: "ff_ally_weight_pct",
        min: 100,
        max: 400,
        train_min: 140,
        train_max: 300,
        get: |p| p.ff_ally_weight_pct,
        set: |p, v| p.ff_ally_weight_pct = v,
    },
    ParamSpec {
        name: "ff_margin_wu",
        min: 256,
        max: 3 * WORLD_UNITS_PER_CELL,
        train_min: 384,
        train_max: 2 * WORLD_UNITS_PER_CELL + 256,
        get: |p| p.ff_margin_wu,
        set: |p, v| p.ff_margin_wu = v,
    },
    ParamSpec {
        name: "wet_dud_penalty",
        min: 500,
        max: 5000,
        train_min: 2000,
        train_max: 4500,
        get: |p| p.wet_dud_penalty,
        set: |p, v| p.wet_dud_penalty = v,
    },
    ParamSpec {
        name: "kite_trigger_wu",
        min: 2 * WORLD_UNITS_PER_CELL,
        max: 7 * WORLD_UNITS_PER_CELL,
        train_min: 3 * WORLD_UNITS_PER_CELL,
        train_max: 6 * WORLD_UNITS_PER_CELL,
        get: |p| p.kite_trigger_wu,
        set: |p, v| p.kite_trigger_wu = v,
    },
    ParamSpec {
        name: "kite_step_wu",
        min: 2 * WORLD_UNITS_PER_CELL,
        max: 6 * WORLD_UNITS_PER_CELL,
        train_min: 2 * WORLD_UNITS_PER_CELL + 256,
        train_max: 5 * WORLD_UNITS_PER_CELL,
        get: |p| p.kite_step_wu,
        set: |p, v| p.kite_step_wu = v,
    },
    ParamSpec {
        name: "kite_cooldown_ticks",
        min: 15,
        max: 90,
        train_min: 24,
        train_max: 60,
        get: |p| p.kite_cooldown_ticks,
        set: |p, v| p.kite_cooldown_ticks = v,
    },
    ParamSpec {
        name: "juke_step_wu",
        min: 2 * WORLD_UNITS_PER_CELL,
        max: 6 * WORLD_UNITS_PER_CELL,
        train_min: 2 * WORLD_UNITS_PER_CELL + 256,
        train_max: 5 * WORLD_UNITS_PER_CELL,
        get: |p| p.juke_step_wu,
        set: |p, v| p.juke_step_wu = v,
    },
    ParamSpec {
        name: "heal_hp_threshold_pct",
        min: 30,
        max: 85,
        train_min: 45,
        train_max: 75,
        get: |p| p.heal_hp_threshold_pct,
        set: |p, v| p.heal_hp_threshold_pct = v,
    },
    ParamSpec {
        name: "detonator_worth_ratio_pct",
        min: 80,
        max: 300,
        train_min: 110,
        train_max: 230,
        get: |p| p.detonator_worth_ratio_pct,
        set: |p, v| p.detonator_worth_ratio_pct = v,
    },
    ParamSpec {
        name: "policy_weight_pct",
        min: 0,
        max: 100,
        train_min: 40,
        train_max: 100,
        get: |p| p.policy_weight_pct,
        set: |p, v| p.policy_weight_pct = v,
    },
];

impl BotParams {
    pub const EASY: Self = Self {
        max_commands_per_second: 1,
        reaction_delay_ticks: 60,
        attention_radius_wu: 8 * WORLD_UNITS_PER_CELL,
        juke_chance_pct: 0,
        enable_focus_fire: false,
        enable_melee_pounce: false,
        enable_kiting: false,
        enable_wet_dud_gate: false,
        enable_ballistic_los: true,
        enable_flanking: false,
        enable_scout_decoy: false,
        enable_poke_and_screen: false,
        use_learned_policy: false,
        policy_weight_pct: 0,
        ffa_hold_value_ratio_pct: 85,
        trade_ranged_advantage_weight: 60,
        trade_uphill_penalty_per_100z: 60,
        trade_wet_crossing_penalty: 100,
        trade_choke_aoe_penalty: 100,
        poke_standoff_margin_wu: 3 * WORLD_UNITS_PER_CELL,
        support_standoff_wu: 5 * WORLD_UNITS_PER_CELL,
        perch_elevation_weight: 3,
        lmoth_early_push_ratio_pct: 70,
        cluster_distance_weight: 2,
        flank_min_vanguard: 8,
        flank_wing_pct: 35,
        flank_lateral_offset_wu: 4 * WORLD_UNITS_PER_CELL,
        scout_lead_offset_wu: 4 * WORLD_UNITS_PER_CELL,
        aoe_loose_formation_radius_wu: 8 * WORLD_UNITS_PER_CELL,
        move_hysteresis_wu: 2 * WORLD_UNITS_PER_CELL + 256,
        ff_ally_weight_pct: 170,
        ff_margin_wu: 512,
        wet_dud_penalty: 500,
        kite_trigger_wu: 3 * WORLD_UNITS_PER_CELL,
        kite_step_wu: 3 * WORLD_UNITS_PER_CELL,
        kite_cooldown_ticks: 45,
        juke_step_wu: 3 * WORLD_UNITS_PER_CELL,
        heal_hp_threshold_pct: 55,
        detonator_worth_ratio_pct: 150,
    };

    pub const NORMAL: Self = Self {
        max_commands_per_second: 2,
        reaction_delay_ticks: 21,
        attention_radius_wu: 10 * WORLD_UNITS_PER_CELL,
        juke_chance_pct: 35,
        enable_focus_fire: true,
        enable_melee_pounce: false,
        enable_kiting: false,
        enable_wet_dud_gate: true,
        enable_ballistic_los: true,
        enable_flanking: true,
        enable_scout_decoy: false,
        enable_poke_and_screen: false,
        use_learned_policy: true,
        policy_weight_pct: 65,
        ffa_hold_value_ratio_pct: 85,
        trade_ranged_advantage_weight: 130,
        trade_uphill_penalty_per_100z: 150,
        trade_wet_crossing_penalty: 400,
        trade_choke_aoe_penalty: 450,
        poke_standoff_margin_wu: 4 * WORLD_UNITS_PER_CELL,
        support_standoff_wu: 5 * WORLD_UNITS_PER_CELL,
        perch_elevation_weight: 4,
        lmoth_early_push_ratio_pct: 70,
        cluster_distance_weight: 2,
        flank_min_vanguard: 4,
        flank_wing_pct: 40,
        flank_lateral_offset_wu: 5 * WORLD_UNITS_PER_CELL,
        scout_lead_offset_wu: 5 * WORLD_UNITS_PER_CELL,
        aoe_loose_formation_radius_wu: 14 * WORLD_UNITS_PER_CELL,
        move_hysteresis_wu: 2 * WORLD_UNITS_PER_CELL,
        ff_ally_weight_pct: 200,
        ff_margin_wu: 768,
        wet_dud_penalty: 3000,
        kite_trigger_wu: 4 * WORLD_UNITS_PER_CELL,
        kite_step_wu: 3 * WORLD_UNITS_PER_CELL + 256,
        kite_cooldown_ticks: 40,
        juke_step_wu: 3 * WORLD_UNITS_PER_CELL + 256,
        heal_hp_threshold_pct: 60,
        detonator_worth_ratio_pct: 150,
    };

    pub const HARD: Self = Self {
        max_commands_per_second: 3,
        reaction_delay_ticks: 9,
        attention_radius_wu: 16 * WORLD_UNITS_PER_CELL,
        juke_chance_pct: 85,
        enable_focus_fire: true,
        enable_melee_pounce: true,
        enable_kiting: true,
        enable_wet_dud_gate: true,
        enable_ballistic_los: true,
        enable_flanking: true,
        enable_scout_decoy: true,
        enable_poke_and_screen: true,
        use_learned_policy: true,
        policy_weight_pct: 85,
        ffa_hold_value_ratio_pct: 84,
        trade_ranged_advantage_weight: 155,
        trade_uphill_penalty_per_100z: 167,
        trade_wet_crossing_penalty: 501,
        trade_choke_aoe_penalty: 552,
        poke_standoff_margin_wu: 1516,
        support_standoff_wu: 1784,
        perch_elevation_weight: 8,
        lmoth_early_push_ratio_pct: 74,
        cluster_distance_weight: 3,
        flank_min_vanguard: 4,
        flank_wing_pct: 42,
        flank_lateral_offset_wu: 2378,
        scout_lead_offset_wu: 2513,
        aoe_loose_formation_radius_wu: 6234,
        move_hysteresis_wu: 1167,
        ff_ally_weight_pct: 192,
        ff_margin_wu: 892,
        wet_dud_penalty: 2872,
        kite_trigger_wu: 1601,
        kite_step_wu: 1520,
        kite_cooldown_ticks: 25,
        juke_step_wu: 1860,
        heal_hp_threshold_pct: 55,
        detonator_worth_ratio_pct: 162,
    };

    pub const TFL_EASY: Self = Self::EASY;
    pub const TFL_NORMAL: Self = Self::NORMAL;
    pub const TFL_HARD: Self = Self {
        max_commands_per_second: 3,
        reaction_delay_ticks: 9,
        attention_radius_wu: 8624,
        juke_chance_pct: 80,
        enable_focus_fire: true,
        enable_melee_pounce: true,
        enable_kiting: true,
        enable_wet_dud_gate: true,
        enable_ballistic_los: true,
        enable_flanking: true,
        enable_scout_decoy: true,
        enable_poke_and_screen: true,
        use_learned_policy: true,
        policy_weight_pct: 92,
        ffa_hold_value_ratio_pct: 80,
        trade_ranged_advantage_weight: 247,
        trade_uphill_penalty_per_100z: 50,
        trade_wet_crossing_penalty: 492,
        trade_choke_aoe_penalty: 635,
        poke_standoff_margin_wu: 1494,
        support_standoff_wu: 1536,
        perch_elevation_weight: 6,
        lmoth_early_push_ratio_pct: 50,
        cluster_distance_weight: 3,
        flank_min_vanguard: 5,
        flank_wing_pct: 41,
        flank_lateral_offset_wu: 1857,
        scout_lead_offset_wu: 2823,
        aoe_loose_formation_radius_wu: 7049,
        move_hysteresis_wu: 1365,
        ff_ally_weight_pct: 191,
        ff_margin_wu: 954,
        wet_dud_penalty: 2036,
        kite_trigger_wu: 1750,
        kite_step_wu: 1318,
        kite_cooldown_ticks: 24,
        juke_step_wu: 1331,
        heal_hp_threshold_pct: 59,
        detonator_worth_ratio_pct: 179,
    };

    pub const M3_EASY: Self = Self::EASY;
    pub const M3_NORMAL: Self = Self::NORMAL;
    pub const M3_HARD: Self = Self {
        max_commands_per_second: 3,
        reaction_delay_ticks: 9,
        attention_radius_wu: 7485,
        juke_chance_pct: 85,
        enable_focus_fire: true,
        enable_melee_pounce: true,
        enable_kiting: true,
        enable_wet_dud_gate: true,
        enable_ballistic_los: true,
        enable_flanking: true,
        enable_scout_decoy: true,
        enable_poke_and_screen: true,
        use_learned_policy: true,
        policy_weight_pct: 82,
        ffa_hold_value_ratio_pct: 104,
        trade_ranged_advantage_weight: 185,
        trade_uphill_penalty_per_100z: 289,
        trade_wet_crossing_penalty: 207,
        trade_choke_aoe_penalty: 546,
        poke_standoff_margin_wu: 1222,
        support_standoff_wu: 2462,
        perch_elevation_weight: 8,
        lmoth_early_push_ratio_pct: 64,
        cluster_distance_weight: 2,
        flank_min_vanguard: 5,
        flank_wing_pct: 45,
        flank_lateral_offset_wu: 2693,
        scout_lead_offset_wu: 2313,
        aoe_loose_formation_radius_wu: 5805,
        move_hysteresis_wu: 1340,
        ff_ally_weight_pct: 192,
        ff_margin_wu: 902,
        wet_dud_penalty: 2321,
        kite_trigger_wu: 1578,
        kite_step_wu: 1280,
        kite_cooldown_ticks: 24,
        juke_step_wu: 1951,
        heal_hp_threshold_pct: 46,
        detonator_worth_ratio_pct: 197,
    };

    pub const fn for_game(game: GameKind, difficulty: BotDifficulty) -> Self {
        match (game, difficulty) {
            (GameKind::Myth2, BotDifficulty::Easy) => Self::EASY,
            (GameKind::Myth2, BotDifficulty::Normal) => Self::NORMAL,
            (GameKind::Myth2, BotDifficulty::Hard) => Self::HARD,
            (GameKind::Tfl, BotDifficulty::Easy) => Self::TFL_EASY,
            (GameKind::Tfl, BotDifficulty::Normal) => Self::TFL_NORMAL,
            (GameKind::Tfl, BotDifficulty::Hard) => Self::TFL_HARD,
            (GameKind::Myth3, BotDifficulty::Easy) => Self::M3_EASY,
            (GameKind::Myth3, BotDifficulty::Normal) => Self::M3_NORMAL,
            (GameKind::Myth3, BotDifficulty::Hard) => Self::M3_HARD,
        }
    }

    pub fn clamped(mut self) -> Self {
        self.max_commands_per_second = self.max_commands_per_second.clamp(1, 3);
        for spec in TUNABLE_I32_PARAMS {
            let v = (spec.get)(&self).clamp(spec.min, spec.max);
            (spec.set)(&mut self, v);
        }
        self
    }

    pub fn clamped_for_hard_training(mut self) -> Self {
        self.max_commands_per_second = self.max_commands_per_second.clamp(1, 3);
        self.enable_focus_fire = true;
        self.enable_melee_pounce = true;
        self.enable_kiting = true;
        self.enable_wet_dud_gate = true;
        self.enable_ballistic_los = true;
        self.enable_flanking = true;
        self.enable_scout_decoy = true;
        self.enable_poke_and_screen = true;
        self.use_learned_policy = true;
        for spec in TUNABLE_I32_PARAMS {
            let v = (spec.get)(&self).clamp(spec.train_min, spec.train_max);
            (spec.set)(&mut self, v);
        }
        self
    }

    pub fn to_unit_vector(&self) -> Vec<f64> {
        TUNABLE_I32_PARAMS
            .iter()
            .map(|spec| {
                let v = (spec.get)(self).clamp(spec.train_min, spec.train_max);
                let span = f64::from((spec.train_max - spec.train_min).max(1));
                f64::from(v - spec.train_min) / span
            })
            .collect()
    }

    pub fn from_unit_vector(base: Self, unit: &[f64]) -> Self {
        let mut out = base;
        for (spec, &u) in TUNABLE_I32_PARAMS.iter().zip(unit.iter()) {
            let clamped_u = u.clamp(0.0, 1.0);
            let span = f64::from(spec.train_max - spec.train_min);
            let raw = f64::from(spec.train_min) + (clamped_u * span).round();
            let val = (raw as i32).clamp(spec.train_min, spec.train_max);
            (spec.set)(&mut out, val);
        }
        out.clamped_for_hard_training()
    }

    pub fn to_toml_string(&self) -> String {
        let mut out = String::with_capacity(1024);
        out.push_str(&format!(
            "max_commands_per_second = {}\n\
             reaction_delay_ticks = {}\n\
             attention_radius_wu = {}\n\
             juke_chance_pct = {}\n\
             enable_focus_fire = {}\n\
             enable_melee_pounce = {}\n\
             enable_kiting = {}\n\
             enable_wet_dud_gate = {}\n\
             enable_ballistic_los = {}\n\
             enable_flanking = {}\n\
             enable_scout_decoy = {}\n\
             enable_poke_and_screen = {}\n\
             use_learned_policy = {}\n",
            self.max_commands_per_second,
            self.reaction_delay_ticks,
            self.attention_radius_wu,
            self.juke_chance_pct,
            self.enable_focus_fire,
            self.enable_melee_pounce,
            self.enable_kiting,
            self.enable_wet_dud_gate,
            self.enable_ballistic_los,
            self.enable_flanking,
            self.enable_scout_decoy,
            self.enable_poke_and_screen,
            self.use_learned_policy,
        ));
        for spec in &TUNABLE_I32_PARAMS[3..] {
            out.push_str(&format!("{} = {}\n", spec.name, (spec.get)(self)));
        }
        out
    }

    pub fn from_toml_str(raw: &str) -> Result<Self, String> {
        let doc = raw
            .parse::<DocumentMut>()
            .map_err(|e| format!("invalid bot params TOML: {e}"))?;
        let mut out = Self::NORMAL;

        for (key, item) in doc.iter() {
            match key {
                "max_commands_per_second" => {
                    out.max_commands_per_second = parse_toml_i32(key, item)?;
                }
                "enable_focus_fire" => out.enable_focus_fire = parse_toml_bool(key, item)?,
                "enable_melee_pounce" => out.enable_melee_pounce = parse_toml_bool(key, item)?,
                "enable_kiting" => out.enable_kiting = parse_toml_bool(key, item)?,
                "enable_wet_dud_gate" => out.enable_wet_dud_gate = parse_toml_bool(key, item)?,
                "enable_ballistic_los" => out.enable_ballistic_los = parse_toml_bool(key, item)?,
                "enable_flanking" => out.enable_flanking = parse_toml_bool(key, item)?,
                "enable_scout_decoy" => out.enable_scout_decoy = parse_toml_bool(key, item)?,
                "enable_poke_and_screen" => {
                    out.enable_poke_and_screen = parse_toml_bool(key, item)?;
                }
                "use_learned_policy" => {
                    out.use_learned_policy = parse_toml_bool(key, item)?;
                }
                _ => {
                    let Some(spec) = TUNABLE_I32_PARAMS.iter().find(|s| s.name == key) else {
                        return Err(format!("unknown bot param key {key:?}"));
                    };
                    (spec.set)(&mut out, parse_toml_i32(key, item)?);
                }
            }
        }

        Ok(out.clamped())
    }

    pub fn load_toml(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("failed reading {}: {e}", path.display()))?;
        Self::from_toml_str(&text)
    }

    pub fn save_toml(&self, path: &Path) -> Result<(), String> {
        std::fs::write(path, self.to_toml_string())
            .map_err(|e| format!("failed writing {}: {e}", path.display()))
    }

    pub fn to_rust_const(&self, const_name: &str) -> String {
        format!(
            "    pub const {const_name}: Self = Self {{\n\
             \x20       max_commands_per_second: {},\n\
             \x20       reaction_delay_ticks: {},\n\
             \x20       attention_radius_wu: {},\n\
             \x20       juke_chance_pct: {},\n\
             \x20       enable_focus_fire: {},\n\
             \x20       enable_melee_pounce: {},\n\
             \x20       enable_kiting: {},\n\
             \x20       enable_wet_dud_gate: {},\n\
             \x20       enable_ballistic_los: {},\n\
             \x20       enable_flanking: {},\n\
             \x20       enable_scout_decoy: {},\n\
             \x20       enable_poke_and_screen: {},\n\
             \x20       use_learned_policy: {},\n\
             \x20       policy_weight_pct: {},\n\
             \x20       ffa_hold_value_ratio_pct: {},\n\
             \x20       trade_ranged_advantage_weight: {},\n\
             \x20       trade_uphill_penalty_per_100z: {},\n\
             \x20       trade_wet_crossing_penalty: {},\n\
             \x20       trade_choke_aoe_penalty: {},\n\
             \x20       poke_standoff_margin_wu: {},\n\
             \x20       support_standoff_wu: {},\n\
             \x20       perch_elevation_weight: {},\n\
             \x20       lmoth_early_push_ratio_pct: {},\n\
             \x20       cluster_distance_weight: {},\n\
             \x20       flank_min_vanguard: {},\n\
             \x20       flank_wing_pct: {},\n\
             \x20       flank_lateral_offset_wu: {},\n\
             \x20       scout_lead_offset_wu: {},\n\
             \x20       aoe_loose_formation_radius_wu: {},\n\
             \x20       move_hysteresis_wu: {},\n\
             \x20       ff_ally_weight_pct: {},\n\
             \x20       ff_margin_wu: {},\n\
             \x20       wet_dud_penalty: {},\n\
             \x20       kite_trigger_wu: {},\n\
             \x20       kite_step_wu: {},\n\
             \x20       kite_cooldown_ticks: {},\n\
             \x20       juke_step_wu: {},\n\
             \x20       heal_hp_threshold_pct: {},\n\
             \x20       detonator_worth_ratio_pct: {},\n\
             \x20   }};",
            self.max_commands_per_second,
            self.reaction_delay_ticks,
            self.attention_radius_wu,
            self.juke_chance_pct,
            self.enable_focus_fire,
            self.enable_melee_pounce,
            self.enable_kiting,
            self.enable_wet_dud_gate,
            self.enable_ballistic_los,
            self.enable_flanking,
            self.enable_scout_decoy,
            self.enable_poke_and_screen,
            self.use_learned_policy,
            self.policy_weight_pct,
            self.ffa_hold_value_ratio_pct,
            self.trade_ranged_advantage_weight,
            self.trade_uphill_penalty_per_100z,
            self.trade_wet_crossing_penalty,
            self.trade_choke_aoe_penalty,
            self.poke_standoff_margin_wu,
            self.support_standoff_wu,
            self.perch_elevation_weight,
            self.lmoth_early_push_ratio_pct,
            self.cluster_distance_weight,
            self.flank_min_vanguard,
            self.flank_wing_pct,
            self.flank_lateral_offset_wu,
            self.scout_lead_offset_wu,
            self.aoe_loose_formation_radius_wu,
            self.move_hysteresis_wu,
            self.ff_ally_weight_pct,
            self.ff_margin_wu,
            self.wet_dud_penalty,
            self.kite_trigger_wu,
            self.kite_step_wu,
            self.kite_cooldown_ticks,
            self.juke_step_wu,
            self.heal_hp_threshold_pct,
            self.detonator_worth_ratio_pct,
        )
    }
}

fn parse_toml_i32(key: &str, item: &Item) -> Result<i32, String> {
    let Some(Value::Integer(int)) = item.as_value() else {
        return Err(format!("expected integer for {key:?}"));
    };
    i32::try_from(*int.value()).map_err(|_| format!("integer out of i32 range for {key:?}"))
}

fn parse_toml_bool(key: &str, item: &Item) -> Result<bool, String> {
    let Some(Value::Boolean(b)) = item.as_value() else {
        return Err(format!("expected boolean for {key:?}"));
    };
    Ok(*b.value())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn difficulty_parsing_is_case_insensitive_with_aliases_and_brackets() {
        for raw in ["easy", "EASY", "e", "E", "(easy)", "[e]", "<easy>,"] {
            assert_eq!(
                BotDifficulty::parse(raw),
                Some(BotDifficulty::Easy),
                "{raw}"
            );
        }
        for raw in [
            "normal", "NORMAL", "norm", "medium", "MEDIUM", "med", "n", "m", "(medium)", "[norm]",
            "<med>.",
        ] {
            assert_eq!(
                BotDifficulty::parse(raw),
                Some(BotDifficulty::Normal),
                "{raw}"
            );
        }
        for raw in [
            "hard", "Hard", "veteran", "VETERAN", "vet", "h", "H", "(hard)", "[vet]", "<H>,",
        ] {
            assert_eq!(
                BotDifficulty::parse(raw),
                Some(BotDifficulty::Hard),
                "{raw}"
            );
        }
        for raw in [
            "",
            "()",
            "<>",
            "insane",
            "nightmare",
            "easy/normal/hard",
            "2",
        ] {
            assert_eq!(BotDifficulty::parse(raw), None, "{raw}");
        }
        assert_eq!(BotDifficulty::default(), BotDifficulty::Normal);
    }

    #[test]
    fn toml_round_trip_and_clamps_preserve_params() {
        for tier in [
            BotParams::EASY,
            BotParams::NORMAL,
            BotParams::HARD,
            BotParams::TFL_HARD,
            BotParams::M3_HARD,
        ] {
            let encoded = tier.to_toml_string();
            let decoded = BotParams::from_toml_str(&encoded).expect("round-trip TOML");
            assert_eq!(decoded, tier);
        }

        assert_eq!(
            BotParams::TFL_HARD.clamped_for_hard_training(),
            BotParams::TFL_HARD
        );
        assert_ne!(BotParams::TFL_HARD, BotParams::HARD);

        assert_eq!(
            BotParams::M3_HARD.clamped_for_hard_training(),
            BotParams::M3_HARD
        );
        assert_ne!(BotParams::M3_HARD, BotParams::HARD);

        let out_of_range = BotParams {
            max_commands_per_second: 99,
            reaction_delay_ticks: 0,
            juke_chance_pct: 250,
            ..BotParams::HARD
        };
        let clamped = out_of_range.clamped_for_hard_training();
        assert_eq!(clamped.max_commands_per_second, 3);
        assert!(clamped.reaction_delay_ticks >= 9);
        assert!(clamped.juke_chance_pct <= 90);

        assert!(BotParams::from_toml_str("unknown_field = 1\n").is_err());
    }
}
