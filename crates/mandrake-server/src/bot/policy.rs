use std::fmt::Write as _;
use std::path::Path;

use mandrake_net::game_kind::GameKind;
use mandrake_rec::WORLD_UNITS_PER_CELL;
use mandrake_sim::Simulation;
use mandrake_sim::engine_move::distance2d;
use mandrake_sim::engine_rng::EngineWorld;
use toml_edit::{DocumentMut, Item, Value};

use crate::bot::commands::{
    FORMATION_LONG_LINE, FORMATION_LOOSE_LINE, FORMATION_SHORT_LINE, FORMATION_STAGGERED_LINE,
};
use crate::bot::myth2::{Myth2EngineWorldView, Myth2WorldView};
use crate::bot::roles::{RoleCache, UnitRole};
use crate::bot::strategy::{
    GAME_TYPE_ASSASSIN, GAME_TYPE_BODY_COUNT, GAME_TYPE_FLAG_RALLY, GAME_TYPE_HUNTING,
    GAME_TYPE_LAST_MAN_ON_THE_HILL, GAME_TYPE_SCAVENGER_HUNT, GAME_TYPE_STEAL_THE_BACON,
    LMOTH_ENDGAME_TICKS, WorldSnapshot,
};
use crate::bot::terrain::{InfluenceGrid, MediaDepth, TerrainGrid};
use crate::bot::world::BotWorldView;

pub const POLICY_Q8_ONE: i32 = 256;
pub const POLICY_FEATURES: usize = 20;
pub const POLICY_HIDDEN: usize = 24;
pub const POLICY_MACRO_ACTIONS: usize = 6;
pub const POLICY_FORMATIONS: usize = 4;
pub const POLICY_TARGET_FEATURES: usize = 8;
pub const MASKED_LOGIT: i32 = i32::MIN / 4;

const RELU_CLAMP_Q8: i32 = 2_048;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MacroAction {
    DirectAdvance = 0,
    FlankMove = 1,
    HoldOrCrestPerch = 2,
    RetreatOrDisengage = 3,
    ContestObjective = 4,
    StageNearObjective = 5,
}

impl MacroAction {
    pub const ALL: [Self; POLICY_MACRO_ACTIONS] = [
        Self::DirectAdvance,
        Self::FlankMove,
        Self::HoldOrCrestPerch,
        Self::RetreatOrDisengage,
        Self::ContestObjective,
        Self::StageNearObjective,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(Self::DirectAdvance),
            1 => Some(Self::FlankMove),
            2 => Some(Self::HoldOrCrestPerch),
            3 => Some(Self::RetreatOrDisengage),
            4 => Some(Self::ContestObjective),
            5 => Some(Self::StageNearObjective),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DirectAdvance => "direct_advance",
            Self::FlankMove => "flank_move",
            Self::HoldOrCrestPerch => "hold_or_crest_perch",
            Self::RetreatOrDisengage => "retreat_or_disengage",
            Self::ContestObjective => "contest_objective",
            Self::StageNearObjective => "stage_near_objective",
        }
    }

    pub const fn is_objective_action(self) -> bool {
        matches!(self, Self::ContestObjective | Self::StageNearObjective)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FormationChoice {
    ShortLine = 0,
    LongLine = 1,
    LooseLine = 2,
    StaggeredLine = 3,
}

impl FormationChoice {
    pub const ALL: [Self; POLICY_FORMATIONS] = [
        Self::ShortLine,
        Self::LongLine,
        Self::LooseLine,
        Self::StaggeredLine,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(Self::ShortLine),
            1 => Some(Self::LongLine),
            2 => Some(Self::LooseLine),
            3 => Some(Self::StaggeredLine),
            _ => None,
        }
    }

    pub const fn from_formation_id(formation_id: i16) -> Option<Self> {
        match formation_id {
            FORMATION_SHORT_LINE => Some(Self::ShortLine),
            FORMATION_LONG_LINE => Some(Self::LongLine),
            FORMATION_LOOSE_LINE => Some(Self::LooseLine),
            FORMATION_STAGGERED_LINE => Some(Self::StaggeredLine),
            _ => None,
        }
    }

    pub const fn to_formation_id(self) -> i16 {
        match self {
            Self::ShortLine => FORMATION_SHORT_LINE,
            Self::LongLine => FORMATION_LONG_LINE,
            Self::LooseLine => FORMATION_LOOSE_LINE,
            Self::StaggeredLine => FORMATION_STAGGERED_LINE,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ShortLine => "short_line",
            Self::LongLine => "long_line",
            Self::LooseLine => "loose_line",
            Self::StaggeredLine => "staggered_line",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PolicyEvaluation {
    pub hidden: [i32; POLICY_HIDDEN],
    pub macro_logits: [i32; POLICY_MACRO_ACTIONS],
    pub formation_logits: [i32; POLICY_FORMATIONS],
    pub best_macro: MacroAction,
    pub best_formation: FormationChoice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TacticalPolicyNet {
    pub w1: [[i16; POLICY_FEATURES]; POLICY_HIDDEN],
    pub b1: [i32; POLICY_HIDDEN],
    pub macro_w: [[i16; POLICY_HIDDEN]; POLICY_MACRO_ACTIONS],
    pub macro_b: [i32; POLICY_MACRO_ACTIONS],
    pub form_w: [[i16; POLICY_HIDDEN]; POLICY_FORMATIONS],
    pub form_b: [i32; POLICY_FORMATIONS],
    pub target_w: [i16; POLICY_TARGET_FEATURES],
}

impl Default for TacticalPolicyNet {
    fn default() -> Self {
        Self::TRAINED_V3
    }
}

impl TacticalPolicyNet {
    pub const ZERO: Self = Self {
        w1: [[0; POLICY_FEATURES]; POLICY_HIDDEN],
        b1: [0; POLICY_HIDDEN],
        macro_w: [[0; POLICY_HIDDEN]; POLICY_MACRO_ACTIONS],
        macro_b: [0; POLICY_MACRO_ACTIONS],
        form_w: [[0; POLICY_HIDDEN]; POLICY_FORMATIONS],
        form_b: [0; POLICY_FORMATIONS],
        target_w: [0; POLICY_TARGET_FEATURES],
    };

    pub const TRAINED_V3: Self = Self {
        w1: [
            [
                133, 91, 34, -101, 6, 170, -35, -43, -123, 20, -57, -33, -144, -283, -498, 105, -6,
                -188, 136, -2396,
            ],
            [
                134, 72, 101, 53, 135, 205, 43, -501, 50, 146, -65, 46, -226, -134, 56, -15, -53,
                -436, -44, -440,
            ],
            [
                -242, -331, 104, -266, 28, 354, -50, 1, -20, -42, -11, -32, -48, -271, -50, -497,
                106, -333, -50, -29,
            ],
            [
                211, -38, 324, -178, 142, 4, 48, -203, 125, 94, 83, -5, 42, -134, -839, 696, -9,
                -41, 6, -130,
            ],
            [
                548, 66, -385, 339, -641, 79, -95, 35, -118, 53, -19, 48, -221, 86, 48, 384, -167,
                -43, -207, 53,
            ],
            [
                -96, -44, -43, -51, -77, -156, 75, 46, -24, -21, -43, -24, -380, 25, -63, -444,
                -160, 175, -502, -1,
            ],
            [
                179, -33, -139, 4, 15, -7, -57, 18, 125, -52, 19, -10, -331, -110, 446, -197, -158,
                110, 286, 20,
            ],
            [
                -210, -19, 141, 178, 29, -157, -158, -196, -21, 120, -30, 34, 76, -272, 63, 130,
                -134, -84, -253, -8,
            ],
            [
                -336, 47, 207, -28, 232, -204, 100, 2, -111, -94, 80, 24, -292, -47, 102, 701, 25,
                158, -7, 34,
            ],
            [
                394, 94, -3, -203, 35, 30, -7, 17, -12, 9, 7, -52, -213, 42, -386, 271, -66, 41,
                196, 20,
            ],
            [
                209, 5, -303, -48, 137, -221, -92, -178, 21, -8, 53, 86, 24, -475, -411, -319, 2,
                -128, -75, -328,
            ],
            [
                114, 3, -32, 66, 23, 215, -10, -9, -10, 5, -6, -21, -41, -36, -1621, 76, 37, -2,
                -15, -3964,
            ],
            [
                448, -393, 16, 136, -95, -33, 81, 76, 0, -19, -37, 7, 15, -571, -493, 34, -6, -205,
                39, 112,
            ],
            [
                563, 14, 25, 13, 109, -12, -36, -67, -51, -120, -16, -46, -23, -438, 339, 97, -99,
                137, -79, -154,
            ],
            [
                -59, 98, 207, -101, 186, 76, -30, -186, 19, 13, -17, 17, 7, -85, 38, 91, -181, 115,
                -374, -93,
            ],
            [
                142, 130, 202, -657, -447, -207, 230, -361, -45, 99, 110, 77, -79, -143, 82, -174,
                -37, -90, -107, -593,
            ],
            [
                57, -44, -55, -320, 33, 15, 54, -126, -337, -142, -195, 141, -177, -352, -242, 123,
                -222, -185, -120, -553,
            ],
            [
                -64, -34, 88, -18, 124, -222, 4, -4, -43, 6, -18, -5, -46, -379, 709, -883, 2,
                -282, -25, 277,
            ],
            [
                119, 149, -98, 127, -17, -107, -4, -46, 81, 14, 6, -8, 41, 519, -245, -430, -30,
                -224, -35, 67,
            ],
            [
                -12, 117, -15, 124, 103, -163, 19, -129, -16, -39, 7, -15, -61, -208, -477, -5,
                115, 344, 112, 45,
            ],
            [
                -24, 65, 56, -202, -170, 60, 170, 128, -64, -56, 22, -58, -41, 144, -998, -640, -3,
                -13, -98, 44,
            ],
            [
                -41, -45, -62, -297, -332, 117, 103, -244, -37, -60, 211, -56, -176, -71, -94,
                -315, -216, -137, -44, -71,
            ],
            [
                -747, 72, 267, 4, -356, -113, -65, -89, 66, -66, 45, 6, 156, -335, -109, -217, 28,
                -155, -46, 12,
            ],
            [
                -912, -166, 69, -93, 25, 190, -38, -91, 86, 10, 54, 29, -11, -298, -543, -621, -92,
                162, -27, -173,
            ],
        ],
        b1: [
            -34668, -51307, 4968, -14193, -21806, 4025, -29702, -12748, -35682, -3637, -3986,
            -3007, -56517, -13349, -43045, -59594, -41677, -26868, -36451, -18682, -42974, -47586,
            -10467, -30297,
        ],
        macro_w: [
            [
                -50, 142, 76, 23, 46, 38, 75, -19, 1, 84, -36, 376, 42, 30, 12, -187, -41, -81,
                -73, 38, -53, -38, -83, -48,
            ],
            [
                14, 106, 70, 32, -42, 48, 89, -47, 10, 32, 7, 189, 22, -42, 19, -85, 29, -54, -73,
                32, -94, -121, -20, -29,
            ],
            [
                -129, -13, 66, 52, -18, 40, 17, -19, -15, 105, -106, -26, 82, -70, 24, -38, -215,
                -121, -17, 29, 46, 39, -45, -51,
            ],
            [
                -51, -94, 92, 23, -67, 83, 88, 31, 3, 3, -90, -1185, 26, -129, 27, 15, -159, -65,
                -41, 11, -44, 10, -14, -22,
            ],
            [
                262, -209, -200, -46, 191, -408, -125, -249, -135, -112, -34, 278, -375, 152, -122,
                80, 253, 208, 120, -165, 3, 74, 32, 268,
            ],
            [
                280, -250, -213, -6, 92, -183, -66, -164, -12, -51, -86, 123, -220, 110, 67, 132,
                -41, 96, 148, -224, -26, 2, 25, 126,
            ],
        ],
        macro_b: [7401, -5542, 24684, 35079, -70819, -30960],
        form_w: [
            [
                82, 1, -36, 87, -48, -46, -28, 7, 155, 0, 96, 339, -5, 11, -26, -44, -20, -16, -88,
                -48, -22, 31, 84, 68,
            ],
            [
                24, 89, -98, 57, 190, 9, 99, 31, 141, -2, -125, -72, -29, -1, 49, 0, -201, 3, 11,
                -98, -23, -221, 20, 14,
            ],
            [
                -73, -106, 2, -214, -30, 23, -103, -61, -149, -10, 178, -148, 147, -32, 153, -247,
                -24, -35, 111, 6, -80, 159, -41, 19,
            ],
            [
                -67, -114, -1, -27, -77, 21, -1, -40, -223, 32, -74, -239, -79, -92, -111, 164, -8,
                -51, 60, -7, -39, -57, -32, -135,
            ],
        ],
        form_b: [40615, -30706, 5967, -29785],
        target_w: [71, 606, 87, 223, 135, 1156, 12, -30],
    };

    pub const TFL_TRAINED_V3: Self = Self::TRAINED_V3;
    pub const M3_TRAINED_V3: Self = Self::TRAINED_V3;

    pub const fn default_for(game: GameKind) -> Self {
        match game {
            GameKind::Myth2 => Self::TRAINED_V3,
            GameKind::Tfl => Self::TFL_TRAINED_V3,
            GameKind::Myth3 => Self::M3_TRAINED_V3,
        }
    }

    pub fn evaluate(
        &self,
        features: &[i16; POLICY_FEATURES],
        has_objective_flag: bool,
    ) -> PolicyEvaluation {
        let mut hidden = [0i32; POLICY_HIDDEN];
        for h in 0..POLICY_HIDDEN {
            let mut acc = self.b1[h];
            for j in 0..POLICY_FEATURES {
                acc = acc.saturating_add(i32::from(self.w1[h][j]) * i32::from(features[j]));
            }
            hidden[h] = (acc >> 8).clamp(0, RELU_CLAMP_Q8);
        }

        let mut macro_logits = [0i32; POLICY_MACRO_ACTIONS];
        for a in 0..POLICY_MACRO_ACTIONS {
            let mut acc = self.macro_b[a];
            for (h, &hv) in hidden.iter().enumerate() {
                acc = acc.saturating_add(i32::from(self.macro_w[a][h]) * hv);
            }
            macro_logits[a] = acc >> 8;
        }
        if !has_objective_flag {
            macro_logits[MacroAction::ContestObjective.index()] = MASKED_LOGIT;
            macro_logits[MacroAction::StageNearObjective.index()] = MASKED_LOGIT;
        }

        let mut best_macro = MacroAction::DirectAdvance;
        let mut best_macro_score = macro_logits[0];
        for action in MacroAction::ALL.into_iter().skip(1) {
            let score = macro_logits[action.index()];
            if score > best_macro_score {
                best_macro_score = score;
                best_macro = action;
            }
        }

        let mut formation_logits = [0i32; POLICY_FORMATIONS];
        for f in 0..POLICY_FORMATIONS {
            let mut acc = self.form_b[f];
            for (h, &hv) in hidden.iter().enumerate() {
                acc = acc.saturating_add(i32::from(self.form_w[f][h]) * hv);
            }
            formation_logits[f] = acc >> 8;
        }

        let mut best_formation = FormationChoice::ShortLine;
        let mut best_form_score = formation_logits[0];
        for form in FormationChoice::ALL.into_iter().skip(1) {
            let score = formation_logits[form.index()];
            if score > best_form_score {
                best_form_score = score;
                best_formation = form;
            }
        }

        PolicyEvaluation {
            hidden,
            macro_logits,
            formation_logits,
            best_macro,
            best_formation,
        }
    }

    pub fn score_target(&self, target_features: &[i16; POLICY_TARGET_FEATURES]) -> i32 {
        let mut acc = 0i32;
        for k in 0..POLICY_TARGET_FEATURES {
            acc = acc.saturating_add(i32::from(self.target_w[k]) * i32::from(target_features[k]));
        }
        acc >> 8
    }

    pub fn to_toml_string(&self) -> String {
        let mut out = String::with_capacity(6_144);
        out.push_str("version = 3\n");
        write_i16_matrix_toml(&mut out, "w1", &self.w1);
        write_i32_slice_toml(&mut out, "b1", &self.b1);
        write_i16_matrix_toml(&mut out, "macro_w", &self.macro_w);
        write_i32_slice_toml(&mut out, "macro_b", &self.macro_b);
        write_i16_matrix_toml(&mut out, "form_w", &self.form_w);
        write_i32_slice_toml(&mut out, "form_b", &self.form_b);
        write_i16_slice_toml(&mut out, "target_w", &self.target_w);
        out
    }

    pub fn from_toml_str(raw: &str) -> Result<Self, String> {
        let doc = raw
            .parse::<DocumentMut>()
            .map_err(|e| format!("invalid tactical policy TOML: {e}"))?;
        let mut net = Self::ZERO;
        let mut seen_w1 = false;
        let mut seen_b1 = false;
        let mut seen_macro_w = false;
        let mut seen_macro_b = false;
        let mut seen_form_w = false;
        let mut seen_form_b = false;
        let mut seen_target_w = false;

        for (key, item) in doc.iter() {
            match key {
                "version" => {
                    let v = parse_toml_i32(key, item)?;
                    if v != 3 {
                        return Err(format!("unsupported policy version {v} (expected 3)"));
                    }
                }
                "w1" => {
                    net.w1 = parse_i16_matrix(key, item)?;
                    seen_w1 = true;
                }
                "b1" => {
                    net.b1 = parse_i32_array(key, item)?;
                    seen_b1 = true;
                }
                "macro_w" => {
                    net.macro_w = parse_i16_matrix(key, item)?;
                    seen_macro_w = true;
                }
                "macro_b" => {
                    net.macro_b = parse_i32_array(key, item)?;
                    seen_macro_b = true;
                }
                "form_w" => {
                    net.form_w = parse_i16_matrix(key, item)?;
                    seen_form_w = true;
                }
                "form_b" => {
                    net.form_b = parse_i32_array(key, item)?;
                    seen_form_b = true;
                }
                "target_w" => {
                    net.target_w = parse_i16_array(key, item)?;
                    seen_target_w = true;
                }
                _ => return Err(format!("unknown tactical policy key {key:?}")),
            }
        }

        if !(seen_w1
            && seen_b1
            && seen_macro_w
            && seen_macro_b
            && seen_form_w
            && seen_form_b
            && seen_target_w)
        {
            return Err(String::from(
                "incomplete tactical policy TOML (missing one or more weight tables)",
            ));
        }

        Ok(net)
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
        let mut out = String::with_capacity(6_144);
        let _ = writeln!(out, "    pub const {const_name}: Self = Self {{");
        write_i16_matrix_rust(&mut out, "w1", &self.w1);
        write_i32_slice_rust(&mut out, "b1", &self.b1);
        write_i16_matrix_rust(&mut out, "macro_w", &self.macro_w);
        write_i32_slice_rust(&mut out, "macro_b", &self.macro_b);
        write_i16_matrix_rust(&mut out, "form_w", &self.form_w);
        write_i32_slice_rust(&mut out, "form_b", &self.form_b);
        write_i16_slice_rust(&mut out, "target_w", &self.target_w);
        out.push_str("    };");
        out
    }
}

pub fn effective_game_type(sim: &Simulation) -> i16 {
    Myth2WorldView::new(sim).game_type()
}

pub fn select_primary_objective_flag_view<W: BotWorldView + ?Sized>(
    world: &W,
    bot_team: i16,
    army_center: (i32, i32),
) -> Option<((i32, i32), i16)> {
    let game_type = world.game_type();
    if matches!(
        game_type,
        GAME_TYPE_BODY_COUNT | GAME_TYPE_HUNTING | GAME_TYPE_ASSASSIN
    ) {
        return None;
    }
    let is_rally = matches!(game_type, GAME_TYPE_SCAVENGER_HUNT | GAME_TYPE_FLAG_RALLY);
    let mut best: Option<(i64, (i32, i32), i16)> = None;
    for idx in 0..world.objective_flag_count() {
        let Some(flag) = world.objective_flag(idx) else {
            continue;
        };
        if is_rally && flag.touched_by_team(bot_team) {
            continue;
        }
        let d = distance2d(
            flag.position.0 - army_center.0,
            flag.position.1 - army_center.1,
        );
        let held_bonus = if flag.holder_team == bot_team {
            1_500i64
        } else {
            0
        };
        let score = held_bonus - i64::from(d);
        if best.is_none_or(|(b, _, _)| score > b) {
            best = Some((score, flag.position, flag.holder_team));
        }
    }
    best.map(|(_, pos, holder)| (pos, holder))
}

pub fn select_primary_objective_flag(
    sim: &Simulation,
    bot_team: i16,
    army_center: (i32, i32),
) -> Option<((i32, i32), i16)> {
    select_primary_objective_flag_view(&Myth2WorldView::new(sim), bot_team, army_center)
}

pub fn has_active_objective_flag_view<W: BotWorldView + ?Sized>(
    world: &W,
    bot_team: i16,
    army_center: (i32, i32),
) -> bool {
    select_primary_objective_flag_view(world, bot_team, army_center).is_some()
}

pub fn has_active_objective_flag(sim: &Simulation, bot_team: i16, army_center: (i32, i32)) -> bool {
    has_active_objective_flag_view(&Myth2WorldView::new(sim), bot_team, army_center)
}

pub fn is_lmoth_endgame_override_view<W: BotWorldView + ?Sized>(
    world: &W,
    bot_team: i16,
    army_center: (i32, i32),
) -> bool {
    if world.game_type() != GAME_TYPE_LAST_MAN_ON_THE_HILL {
        return false;
    }
    if select_primary_objective_flag_view(world, bot_team, army_center).is_none() {
        return false;
    }
    match world.game_state() {
        2 => world.game_timer() <= LMOTH_ENDGAME_TICKS,
        1 | 3 | 4 => true,
        _ => false,
    }
}

pub fn is_lmoth_endgame_override(sim: &Simulation, bot_team: i16, army_center: (i32, i32)) -> bool {
    is_lmoth_endgame_override_view(&Myth2WorldView::new(sim), bot_team, army_center)
}

pub fn extract_policy_features(
    sim: &Simulation,
    bot_team: i16,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    roles: &mut RoleCache,
) -> [i16; POLICY_FEATURES] {
    extract_policy_features_view(
        &Myth2WorldView::new(sim),
        bot_team,
        snapshot,
        terrain,
        influence,
        roles,
    )
}

pub fn extract_policy_features_view<W: BotWorldView + ?Sized>(
    world: &W,
    bot_team: i16,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    roles: &mut RoleCache,
) -> [i16; POLICY_FEATURES] {
    let army_center = snapshot.army_center;
    let our = snapshot.our_value;
    let total_enemy: i32 = snapshot.enemy_by_team.values().copied().sum();

    let f0_global_ratio = ratio_q8(our, total_enemy);

    let local_rad = 14 * WORLD_UNITS_PER_CELL;
    let mut our_local: i32 = snapshot
        .friendly_points
        .iter()
        .filter(|&&(p, _)| distance2d(p.0 - army_center.0, p.1 - army_center.1) <= local_rad)
        .map(|&(_, v)| v)
        .sum();
    let mut enemy_local: i32 = snapshot
        .enemy_points
        .iter()
        .filter(|&&(p, _)| distance2d(p.0 - army_center.0, p.1 - army_center.1) <= local_rad)
        .map(|&(_, v)| v)
        .sum();
    if our_local == 0 && enemy_local == 0 {
        let tile_idx = terrain.tile_index_at_world(army_center.0, army_center.1);
        our_local = influence
            .friendly_presence
            .get(tile_idx)
            .copied()
            .unwrap_or(0);
        enemy_local = influence.enemy_threat.get(tile_idx).copied().unwrap_or(0);
    }
    let f1_local_ratio = ratio_q8(our_local, enemy_local);

    let f2_ranged_ratio = ratio_q8(snapshot.our_ranged_value, snapshot.enemy_ranged_value);

    let mut enemy_art_14c = 0i32;
    let mut enemy_det_12c = 0i32;
    let det_rad = 12 * WORLD_UNITS_PER_CELL;
    for idx in 0..world.unit_count() {
        let Some(u) = world.unit(idx) else {
            continue;
        };
        if !u.is_enemy_perceivable(world, bot_team) {
            continue;
        }
        let d = distance2d(u.position.0 - army_center.0, u.position.1 - army_center.1);
        if d > local_rad {
            continue;
        }
        let profile = roles.unit_profile(world, idx);
        match profile.role {
            UnitRole::ExplosiveArtillery => {
                enemy_art_14c = enemy_art_14c.saturating_add(u.combat_value(&profile));
            }
            UnitRole::Detonator if d <= det_rad => {
                enemy_det_12c = enemy_det_12c.saturating_add(u.combat_value(&profile));
            }
            _ => {}
        }
    }
    let f3_enemy_art = ((enemy_art_14c * POLICY_Q8_ONE) / 1_200).clamp(0, POLICY_Q8_ONE) as i16;
    let f4_enemy_det = ((enemy_det_12c * POLICY_Q8_ONE) / 900).clamp(0, POLICY_Q8_ONE) as i16;

    let max_dist_wu = 32 * WORLD_UNITS_PER_CELL;
    let nearest_cluster = snapshot
        .enemy_clusters
        .iter()
        .map(|c| {
            (
                distance2d(c.center.0 - army_center.0, c.center.1 - army_center.1),
                c.center,
            )
        })
        .min_by_key(|&(d, _)| d);
    let (nearest_dist_wu, threat_pos_opt) = match nearest_cluster {
        Some((d, pos)) => (d, Some(pos)),
        None => {
            let fallback = snapshot
                .enemy_points
                .iter()
                .map(|&(p, _)| (distance2d(p.0 - army_center.0, p.1 - army_center.1), p))
                .min_by_key(|&(d, _)| d);
            match fallback {
                Some((d, pos)) => (d, Some(pos)),
                None => (max_dist_wu, None),
            }
        }
    };
    let f5_nearest_dist = distance_to_signed_q8(nearest_dist_wu, max_dist_wu);

    let fallback_center = world.map_center();
    let threat_pos = threat_pos_opt.unwrap_or(fallback_center);
    let our_tile = terrain.tile_at_world(army_center.0, army_center.1);
    let threat_tile = terrain.tile_at_world(threat_pos.0, threat_pos.1);
    let has_heights = world.has_terrain_heights();
    let our_z = if !has_heights {
        our_tile.mean_z
    } else {
        world.sample_ground_z(army_center)
    };
    let threat_z = if threat_pos_opt.is_none() {
        our_z
    } else if !has_heights {
        threat_tile.mean_z
    } else {
        world.sample_ground_z(threat_pos)
    };
    let f6_elev_delta =
        (((our_z - threat_z) * POLICY_Q8_ONE) / 768).clamp(-POLICY_Q8_ONE, POLICY_Q8_ONE) as i16;

    let mut best_dry_z = our_tile.mean_z;
    let search_8c = 8 * WORLD_UNITS_PER_CELL;
    let (gw, gh) = terrain.grid_dimensions();
    let tx0 = (our_tile.tile_x - 3).max(0) as usize;
    let tx1 = ((our_tile.tile_x + 3).max(0) as usize).min(gw.saturating_sub(1));
    let ty0 = (our_tile.tile_y - 3).max(0) as usize;
    let ty1 = ((our_tile.tile_y + 3).max(0) as usize).min(gh.saturating_sub(1));
    for ty in ty0..=ty1 {
        for tx in tx0..=tx1 {
            if let Some(tile) = terrain.tile(tx, ty)
                && tile.is_walkable()
                && tile.media == MediaDepth::Dry
                && distance2d(tile.center.0 - army_center.0, tile.center.1 - army_center.1)
                    <= search_8c
            {
                best_dry_z = best_dry_z.max(tile.mean_z);
            }
        }
    }
    let f7_high_ground_opp = (((best_dry_z - our_tile.mean_z).max(0) * POLICY_Q8_ONE)
        / WORLD_UNITS_PER_CELL)
        .clamp(0, POLICY_Q8_ONE) as i16;

    let (_, min_passable) = terrain.corridor_approach_penalty(army_center, threat_pos);
    let f8_corridor_width = (((i32::from(min_passable).clamp(0, 1_000) * 512) / 1_000)
        - POLICY_Q8_ONE)
        .clamp(-POLICY_Q8_ONE, POLICY_Q8_ONE) as i16;

    let f9_our_media = media_to_q8(our_tile.media);
    let f10_threat_media = if threat_pos_opt.is_some() {
        media_to_q8(threat_tile.media)
    } else {
        -POLICY_Q8_ONE as i16
    };

    let f11_los = if threat_pos_opt.is_none()
        || world.has_clear_ballistic_los(army_center, our_z, threat_pos, threat_z, false)
    {
        POLICY_Q8_ONE as i16
    } else {
        -POLICY_Q8_ONE as i16
    };

    let total_friendly = snapshot.friendly_vanguard.len()
        + snapshot.friendly_ranged.len()
        + snapshot.friendly_artillery.len()
        + snapshot.friendly_healers.len()
        + snapshot.friendly_detonators.len()
        + snapshot.friendly_vips.len();
    let (f12_melee_frac, f13_ranged_frac, f14_wounded_frac) = if total_friendly > 0 {
        let denom = total_friendly as i32;
        let melee = ((snapshot.friendly_vanguard.len() as i32 * POLICY_Q8_ONE) / denom)
            .clamp(0, POLICY_Q8_ONE) as i16;
        let ranged = (((snapshot.friendly_ranged.len() + snapshot.friendly_artillery.len()) as i32
            * POLICY_Q8_ONE)
            / denom)
            .clamp(0, POLICY_Q8_ONE) as i16;
        let wounded_count = snapshot
            .friendly_vanguard
            .iter()
            .chain(snapshot.friendly_ranged.iter())
            .chain(snapshot.friendly_artillery.iter())
            .chain(snapshot.friendly_healers.iter())
            .chain(snapshot.friendly_detonators.iter())
            .chain(snapshot.friendly_vips.iter())
            .filter(|&&idx| world.unit(idx).is_some_and(|u| u.hp_percent() < 60))
            .count() as i32;
        let wounded = ((wounded_count * POLICY_Q8_ONE) / denom).clamp(0, POLICY_Q8_ONE) as i16;
        (melee, ranged, wounded)
    } else {
        (0, 0, 0)
    };

    let f15_enemy_teams: i16 = match snapshot.enemy_by_team.len() {
        0 | 1 => 0,
        2 => 128,
        _ => 256,
    };

    let primary_flag = select_primary_objective_flag_view(world, bot_team, army_center);
    let (f16_has_obj, f17_obj_dist, f18_obj_owner) = match primary_flag {
        Some((flag_pos, holder_team)) => {
            let d = distance2d(flag_pos.0 - army_center.0, flag_pos.1 - army_center.1);
            let owner_q8 = if holder_team == bot_team
                || (holder_team >= 0 && world.teams_are_allied(bot_team, holder_team))
            {
                POLICY_Q8_ONE as i16
            } else if holder_team >= 0 {
                -POLICY_Q8_ONE as i16
            } else {
                0
            };
            (
                POLICY_Q8_ONE as i16,
                distance_to_signed_q8(d, max_dist_wu),
                owner_q8,
            )
        }
        None => (-POLICY_Q8_ONE as i16, 0, 0),
    };

    let f19_urgency = compute_endgame_urgency_q8(world);

    [
        f0_global_ratio,
        f1_local_ratio,
        f2_ranged_ratio,
        f3_enemy_art,
        f4_enemy_det,
        f5_nearest_dist,
        f6_elev_delta,
        f7_high_ground_opp,
        f8_corridor_width,
        f9_our_media,
        f10_threat_media,
        f11_los,
        f12_melee_frac,
        f13_ranged_frac,
        f14_wounded_frac,
        f15_enemy_teams,
        f16_has_obj,
        f17_obj_dist,
        f18_obj_owner,
        f19_urgency,
    ]
}

pub fn extract_target_features(
    world: &EngineWorld,
    roles: &mut RoleCache,
    shooter_center: (i32, i32),
    shooter_z: i32,
    max_range_wu: i32,
    high_arc: bool,
    enemy_idx: usize,
) -> [i16; POLICY_TARGET_FEATURES] {
    extract_target_features_view(
        &Myth2EngineWorldView::new(world),
        roles,
        shooter_center,
        shooter_z,
        max_range_wu,
        high_arc,
        enemy_idx,
    )
}

pub fn extract_target_features_view<W: BotWorldView + ?Sized>(
    world: &W,
    roles: &mut RoleCache,
    shooter_center: (i32, i32),
    shooter_z: i32,
    max_range_wu: i32,
    high_arc: bool,
    enemy_idx: usize,
) -> [i16; POLICY_TARGET_FEATURES] {
    let Some(enemy) = world.unit(enemy_idx) else {
        return [0; POLICY_TARGET_FEATURES];
    };
    let profile = roles.unit_profile(world, enemy_idx);
    let is_detonator = if profile.role == UnitRole::Detonator {
        POLICY_Q8_ONE as i16
    } else {
        0
    };
    let is_artillery = if profile.role == UnitRole::ExplosiveArtillery {
        POLICY_Q8_ONE as i16
    } else {
        0
    };
    let is_healer = if profile.role == UnitRole::HealerSupport {
        POLICY_Q8_ONE as i16
    } else {
        0
    };
    let is_ranged = if profile.role == UnitRole::RangedDirect {
        POLICY_Q8_ONE as i16
    } else {
        0
    };
    let missing_hp_norm = (((100 - enemy.hp_percent()).clamp(0, 100) * POLICY_Q8_ONE) / 100) as i16;

    let eff_range = max_range_wu.max(2 * WORLD_UNITS_PER_CELL);
    let dist = distance2d(
        enemy.position.0 - shooter_center.0,
        enemy.position.1 - shooter_center.1,
    );
    let in_immediate_range = if dist <= eff_range {
        (128 + ((i64::from(eff_range - dist) * 128) / i64::from(eff_range)))
            .clamp(128, i64::from(POLICY_Q8_ONE)) as i16
    } else {
        let slack = 4 * WORLD_UNITS_PER_CELL;
        (((i64::from((eff_range + slack - dist).max(0)) * 96) / i64::from(slack)).clamp(0, 96))
            as i16
    };

    let enemy_z = enemy.z.max(world.sample_ground_z(enemy.position));
    let has_clear_los = if world.has_clear_ballistic_los(
        shooter_center,
        shooter_z,
        enemy.position,
        enemy_z,
        high_arc,
    ) {
        POLICY_Q8_ONE as i16
    } else {
        0
    };

    let on_dry_ground = if !world.is_point_wet_for_explosives(enemy.position) {
        POLICY_Q8_ONE as i16
    } else {
        0
    };

    [
        is_detonator,
        is_artillery,
        is_healer,
        is_ranged,
        missing_hp_norm,
        in_immediate_range,
        has_clear_los,
        on_dry_ground,
    ]
}

fn ratio_q8(a: i32, b: i32) -> i16 {
    let denom = a.saturating_add(b);
    if denom <= 0 {
        return 0;
    }
    (((i64::from(a) - i64::from(b)) * i64::from(POLICY_Q8_ONE)) / i64::from(denom.max(1)))
        .clamp(-i64::from(POLICY_Q8_ONE), i64::from(POLICY_Q8_ONE)) as i16
}

fn distance_to_signed_q8(dist_wu: i32, max_wu: i32) -> i16 {
    let clamped = dist_wu.clamp(0, max_wu);
    (((i64::from(clamped) * 512) / i64::from(max_wu.max(1))) - i64::from(POLICY_Q8_ONE))
        .clamp(-i64::from(POLICY_Q8_ONE), i64::from(POLICY_Q8_ONE)) as i16
}

const fn media_to_q8(media: MediaDepth) -> i16 {
    match media {
        MediaDepth::Dry => -256,
        MediaDepth::Shallow => 0,
        MediaDepth::Deep => 256,
    }
}

fn compute_endgame_urgency_q8<W: BotWorldView + ?Sized>(world: &W) -> i16 {
    let game_type = world.game_type();
    match world.game_state() {
        3 | 4 => POLICY_Q8_ONE as i16,
        1 => {
            if matches!(
                game_type,
                GAME_TYPE_LAST_MAN_ON_THE_HILL | GAME_TYPE_STEAL_THE_BACON
            ) {
                POLICY_Q8_ONE as i16
            } else {
                0
            }
        }
        2 => {
            let timer = world.game_timer().max(0);
            let game_time = world.game_time();
            if matches!(
                game_type,
                GAME_TYPE_LAST_MAN_ON_THE_HILL | GAME_TYPE_STEAL_THE_BACON
            ) {
                if timer <= LMOTH_ENDGAME_TICKS {
                    POLICY_Q8_ONE as i16
                } else if timer <= 3 * LMOTH_ENDGAME_TICKS {
                    let span = (2 * LMOTH_ENDGAME_TICKS).max(1);
                    let rem = 3 * LMOTH_ENDGAME_TICKS - timer;
                    (64 + ((rem * 192) / span)).clamp(64, POLICY_Q8_ONE) as i16
                } else {
                    let total = game_time.max(timer).max(1);
                    (((total - timer).max(0) * 64) / total).clamp(0, 64) as i16
                }
            } else {
                let ramp_window = 3_600;
                if timer <= ramp_window {
                    (64 + (((ramp_window - timer) * 192) / ramp_window)).clamp(64, POLICY_Q8_ONE)
                        as i16
                } else {
                    let total = game_time.max(timer).max(1);
                    (((total - timer).max(0) * 64) / total).clamp(0, 64) as i16
                }
            }
        }
        _ => 0,
    }
}

fn write_i16_matrix_toml<const R: usize, const C: usize>(
    out: &mut String,
    name: &str,
    mat: &[[i16; C]; R],
) {
    let _ = writeln!(out, "{name} = [");
    for row in mat {
        out.push_str("  [");
        for (idx, val) in row.iter().enumerate() {
            if idx > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "{val}");
        }
        out.push_str("],\n");
    }
    out.push_str("]\n");
}

fn write_i16_slice_toml(out: &mut String, name: &str, vals: &[i16]) {
    let _ = write!(out, "{name} = [");
    for (idx, val) in vals.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "{val}");
    }
    out.push_str("]\n");
}

fn write_i32_slice_toml(out: &mut String, name: &str, vals: &[i32]) {
    let _ = write!(out, "{name} = [");
    for (idx, val) in vals.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "{val}");
    }
    out.push_str("]\n");
}

fn write_i16_matrix_rust<const R: usize, const C: usize>(
    out: &mut String,
    name: &str,
    mat: &[[i16; C]; R],
) {
    let _ = writeln!(out, "        {name}: [");
    for row in mat {
        out.push_str("            [");
        for (idx, val) in row.iter().enumerate() {
            if idx > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "{val}");
        }
        out.push_str("],\n");
    }
    out.push_str("        ],\n");
}

fn write_i16_slice_rust(out: &mut String, name: &str, vals: &[i16]) {
    let _ = write!(out, "        {name}: [");
    for (idx, val) in vals.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "{val}");
    }
    out.push_str("],\n");
}

fn write_i32_slice_rust(out: &mut String, name: &str, vals: &[i32]) {
    let _ = write!(out, "        {name}: [");
    for (idx, val) in vals.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "{val}");
    }
    out.push_str("],\n");
}

fn parse_toml_i32(key: &str, item: &Item) -> Result<i32, String> {
    let Some(Value::Integer(int)) = item.as_value() else {
        return Err(format!("expected integer for {key:?}"));
    };
    i32::try_from(*int.value()).map_err(|_| format!("integer out of i32 range for {key:?}"))
}

fn parse_value_i16(key: &str, val: &Value) -> Result<i16, String> {
    let Value::Integer(int) = val else {
        return Err(format!("expected i16 integer inside {key:?}"));
    };
    i16::try_from(*int.value()).map_err(|_| format!("integer out of i16 range inside {key:?}"))
}

fn parse_value_i32(key: &str, val: &Value) -> Result<i32, String> {
    let Value::Integer(int) = val else {
        return Err(format!("expected i32 integer inside {key:?}"));
    };
    i32::try_from(*int.value()).map_err(|_| format!("integer out of i32 range inside {key:?}"))
}

fn parse_i16_array<const N: usize>(key: &str, item: &Item) -> Result<[i16; N], String> {
    let Some(Value::Array(arr)) = item.as_value() else {
        return Err(format!("expected array of length {N} for {key:?}"));
    };
    if arr.len() != N {
        return Err(format!(
            "expected length {N} for {key:?}, found {}",
            arr.len()
        ));
    }
    let mut out = [0i16; N];
    for (idx, v) in arr.iter().enumerate() {
        out[idx] = parse_value_i16(key, v)?;
    }
    Ok(out)
}

fn parse_i32_array<const N: usize>(key: &str, item: &Item) -> Result<[i32; N], String> {
    let Some(Value::Array(arr)) = item.as_value() else {
        return Err(format!("expected array of length {N} for {key:?}"));
    };
    if arr.len() != N {
        return Err(format!(
            "expected length {N} for {key:?}, found {}",
            arr.len()
        ));
    }
    let mut out = [0i32; N];
    for (idx, v) in arr.iter().enumerate() {
        out[idx] = parse_value_i32(key, v)?;
    }
    Ok(out)
}

fn parse_i16_matrix<const R: usize, const C: usize>(
    key: &str,
    item: &Item,
) -> Result<[[i16; C]; R], String> {
    let Some(Value::Array(rows)) = item.as_value() else {
        return Err(format!("expected {R}x{C} matrix for {key:?}"));
    };
    if rows.len() != R {
        return Err(format!(
            "expected {R} rows for {key:?}, found {}",
            rows.len()
        ));
    }
    let mut out = [[0i16; C]; R];
    for (r_idx, row_val) in rows.iter().enumerate() {
        let Value::Array(cols) = row_val else {
            return Err(format!("expected array row {r_idx} in {key:?}"));
        };
        if cols.len() != C {
            return Err(format!(
                "expected {C} cols in {key:?}[{r_idx}], found {}",
                cols.len()
            ));
        }
        for (c_idx, v) in cols.iter().enumerate() {
            out[r_idx][c_idx] = parse_value_i16(key, v)?;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn q8_forward_determinism_body_count_masking_and_toml_roundtrip() {
        let net = TacticalPolicyNet::TRAINED_V3;
        let encoded = net.to_toml_string();
        let decoded = TacticalPolicyNet::from_toml_str(&encoded).expect("valid policy TOML");
        assert_eq!(decoded, net);

        let mut bc_feats = [0i16; POLICY_FEATURES];
        bc_feats[0] = 160;
        bc_feats[1] = 140;
        bc_feats[8] = 200;
        bc_feats[11] = 256;
        bc_feats[12] = 220;
        bc_feats[16] = -256;

        let eval_a = net.evaluate(&bc_feats, false);
        let eval_b = decoded.evaluate(&bc_feats, false);
        assert_eq!(eval_a, eval_b);
        assert_eq!(
            eval_a.macro_logits[MacroAction::ContestObjective.index()],
            MASKED_LOGIT
        );
        assert_eq!(
            eval_a.macro_logits[MacroAction::StageNearObjective.index()],
            MASKED_LOGIT
        );
        assert!(!eval_a.best_macro.is_objective_action());

        let mut obj_feats = bc_feats;
        obj_feats[16] = 256;
        obj_feats[18] = -256;
        obj_feats[19] = 256;
        let obj_eval = net.evaluate(&obj_feats, true);
        assert_ne!(
            obj_eval.macro_logits[MacroAction::ContestObjective.index()],
            MASKED_LOGIT
        );

        let det_target = [256, 0, 0, 0, 80, 220, 256, 256];
        let melee_target = [0, 0, 0, 0, 0, 180, 256, 256];
        assert!(net.score_target(&det_target) > net.score_target(&melee_target));
    }
}
