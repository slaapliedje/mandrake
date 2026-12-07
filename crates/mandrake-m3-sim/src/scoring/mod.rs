mod modes;
mod ranking;
mod team_setup;
pub(crate) mod unit_trading;

use std::collections::{HashMap, HashSet};

use mandrake_common::{FourCC, game_options};

pub use unit_trading::UNIT_TRADE_GRACE_TICKS;

pub const M3_HOST_OBSERVER: u32 = game_options::HOST_OBSERVER;
pub const END_GAME_COUNTDOWN_TICKS: u32 = 300;
pub const FLAG_SETTLE_TICKS: i32 = 180;
pub const FLAG_REACH_RADIUS: i32 = 0xa00;
pub const STAMPEDE_REACH_RADIUS: i32 = 0x800;

pub const SITE_MP_TEAM_SHUFFLE: u32 = 200;
pub const SITE_MP_TEAM_ASSIGN: u32 = 201;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(i16)]
pub enum M3GameType {
    BodyCount = 0,
    StealTheBacon = 1,
    LastManOnTheHill = 2,
    ScavengerHunt = 3,
    FlagRally = 4,
    CaptureTheFlag = 5,
    BallsOnParade = 6,
    Territories = 7,
    Captures = 8,
    KingOfTheHill = 9,
    Stampede = 10,
    Assassin = 11,
    Hunting = 12,
    None = 13,
}

impl M3GameType {
    pub const ALL: [Self; 14] = [
        Self::BodyCount,
        Self::StealTheBacon,
        Self::LastManOnTheHill,
        Self::ScavengerHunt,
        Self::FlagRally,
        Self::CaptureTheFlag,
        Self::BallsOnParade,
        Self::Territories,
        Self::Captures,
        Self::KingOfTheHill,
        Self::Stampede,
        Self::Assassin,
        Self::Hunting,
        Self::None,
    ];

    pub const fn from_i16(raw: i16) -> Self {
        match raw {
            0 => Self::BodyCount,
            1 => Self::StealTheBacon,
            2 => Self::LastManOnTheHill,
            3 => Self::ScavengerHunt,
            4 => Self::FlagRally,
            5 => Self::CaptureTheFlag,
            6 => Self::BallsOnParade,
            7 => Self::Territories,
            8 => Self::Captures,
            9 => Self::KingOfTheHill,
            10 => Self::Stampede,
            11 => Self::Assassin,
            12 => Self::Hunting,
            _ => Self::None,
        }
    }

    pub const fn to_i16(self) -> i16 {
        self as i16
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::BodyCount => "Body Count",
            Self::StealTheBacon => "Steal the Bacon",
            Self::LastManOnTheHill => "Last Man on the Hill",
            Self::ScavengerHunt => "Scavenger Hunt",
            Self::FlagRally => "Flag Rally",
            Self::CaptureTheFlag => "Capture the Flag",
            Self::BallsOnParade => "Balls on Parade",
            Self::Territories => "Territories",
            Self::Captures => "Captures",
            Self::KingOfTheHill => "King of the Hill",
            Self::Stampede => "Stampede!",
            Self::Assassin => "Assassin",
            Self::Hunting => "Hunting",
            Self::None => "None",
        }
    }

    pub const fn flag_count_mode(self) -> u32 {
        match self {
            Self::StealTheBacon | Self::LastManOnTheHill => 0x1a,
            Self::CaptureTheFlag | Self::BallsOnParade => 0x0e,
            Self::KingOfTheHill => 0x0a,
            Self::Stampede => 0x09,
            Self::Territories | Self::Captures => 0x0c,
            _ => 0x08,
        }
    }

    pub const fn supports_sudden_death(self) -> bool {
        matches!(
            self,
            Self::StealTheBacon
                | Self::LastManOnTheHill
                | Self::ScavengerHunt
                | Self::FlagRally
                | Self::CaptureTheFlag
                | Self::BallsOnParade
                | Self::Territories
                | Self::Captures
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3PlayerRuntime {
    pub slot: usize,
    pub net_id: i32,
    pub captain: i32,
    pub team: i16,
    pub initial_team: i16,
    pub flags: u16,
    pub is_observer: bool,
    pub is_computer: bool,
    pub dropped: bool,
    pub name: String,
    pub team_name: String,
    pub primary_color: [u16; 3],
    pub secondary_color: [u16; 3],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3UnitTradeRow {
    pub team: i16,
    pub unit_tag: FourCC,
    pub uncontrollable: bool,
    pub adjustable: bool,
    pub placed: i16,
    pub current: i16,
    pub minimum: i16,
    pub maximum: i16,
    pub cost: i16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3UnitTradingState {
    pub team: i16,
    pub allowed: bool,
    pub unit_trading_applied: bool,
    pub budget: i32,
    pub spent: i32,
    pub rows: Vec<M3UnitTradeRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3TeamRuntime {
    pub team: i16,
    pub occupied: bool,
    pub eliminated: bool,
    pub unit_trading_applied: bool,
    pub captain_player: i16,
    pub initial_players: u8,
    pub active_players: u8,
    pub score: i32,
    pub flags_held: i16,
    pub flag_time: i32,
    pub best_flags: i16,
    pub best_score: i32,
    pub best_tick: u32,
    pub level_tick: u32,
    pub score_tick: u32,
    pub numbers_taken: u32,
    pub taken_count: i32,
    pub trade_budget: i32,
    pub trade_rows: Vec<M3UnitTradeRow>,
}

impl M3TeamRuntime {
    pub(crate) fn new(team: i16) -> Self {
        Self {
            team,
            occupied: false,
            eliminated: false,
            unit_trading_applied: false,
            captain_player: -1,
            initial_players: 0,
            active_players: 0,
            score: 0,
            flags_held: 0,
            flag_time: 0,
            best_flags: 0,
            best_score: 0,
            best_tick: 0,
            level_tick: 0,
            score_tick: 0,
            numbers_taken: 0,
            taken_count: 0,
            trade_budget: 0,
            trade_rows: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3FlagRecord {
    pub kind: i16,
    pub flags: u32,
    pub object_index: usize,
    pub projectile: Option<FourCC>,
    pub team: i16,
    pub previous_team: i16,
    pub original_team: i16,
    pub number: i16,
    pub marker_index: usize,
    pub time: i32,
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct M3FlagState {
    pub records: Vec<M3FlagRecord>,
    pub unnumbered: i16,
    pub numbered: i16,
    pub numbers_mask: u32,
}

impl M3FlagState {
    #[allow(clippy::too_many_arguments)]
    pub fn register_flag(
        &mut self,
        object_index: usize,
        projectile: Option<FourCC>,
        team: i16,
        number: i16,
        marker_index: usize,
        marker_flags: u32,
        x: i32,
        y: i32,
    ) -> usize {
        if number < 0 {
            self.unnumbered = self.unnumbered.saturating_add(1);
        } else {
            let bit = 1u32.wrapping_shl((number as u32) & 0x1f);
            if (self.numbers_mask & bit) == 0 {
                self.numbers_mask |= bit;
                self.numbered = self.numbered.saturating_add(1);
            }
        }
        let mut flags = 0u32;
        if (marker_flags & 2) != 0 {
            flags |= 1;
        }
        if (marker_flags & 1) != 0 {
            flags |= 2;
        }
        let idx = self.records.len();
        self.records.push(M3FlagRecord {
            kind: i16::from(projectile.is_some()),
            flags,
            object_index,
            projectile,
            team,
            previous_team: team,
            original_team: team,
            number,
            marker_index,
            time: 0,
            x,
            y,
        });
        idx
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3AllianceChange {
    pub tick: u32,
    pub team: i16,
    pub other_team: i16,
    pub allied: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3DropEvent {
    pub tick: u32,
    pub player: u8,
    pub reassigned_to: Option<i16>,
    pub eliminated_team: Option<i16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3OwnerChangeEvent {
    pub tick: u32,
    pub monster_index: usize,
    pub monster_id: i16,
    pub from_player: i16,
    pub to_player: i16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3TeamScoreSnapshot {
    pub team: i16,
    pub rank: i16,
    pub score: i32,
    pub flags_held: i16,
    pub flag_time: i32,
    pub eliminated: bool,
    pub occupied: bool,
    pub active_players: u8,
    pub kills: u32,
    pub casualties: u32,
    pub damage_dealt: u32,
    pub damage_taken: u32,
    pub survivors: u32,
}

#[derive(Debug, Clone)]
pub struct M3MultiplayerState {
    pub enabled: bool,
    pub game_type: M3GameType,
    pub players: Vec<M3PlayerRuntime>,
    pub teams: Vec<M3TeamRuntime>,
    pub occupied_teams: usize,
    pub planning_ticks_remaining: u32,
    pub time_limit: u32,
    pub time_remaining: Option<u32>,
    pub overtime: bool,
    pub flags: M3FlagState,
    pub seen_flagged_monsters: bool,
    pub seen_prey_monsters: bool,
    pub(crate) prev_prey_alive: HashSet<usize>,
    pub(crate) prev_assassin_alive: HashSet<usize>,
    pub winning_team: Option<i16>,
    pub ended_at: Option<u32>,
    pub team_rankings: Vec<M3TeamScoreSnapshot>,
    pub alliance_events: Vec<M3AllianceChange>,
    pub drop_events: Vec<M3DropEvent>,
    pub owner_changes: Vec<M3OwnerChangeEvent>,
    pub preset_selections: HashMap<(u8, u16), Vec<u16>>,
}

impl Default for M3MultiplayerState {
    fn default() -> Self {
        Self::disabled()
    }
}

impl M3MultiplayerState {
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            game_type: M3GameType::None,
            players: Vec::new(),
            teams: Vec::new(),
            occupied_teams: 0,
            planning_ticks_remaining: 0,
            time_limit: 0,
            time_remaining: None,
            overtime: false,
            flags: M3FlagState::default(),
            seen_flagged_monsters: false,
            seen_prey_monsters: false,
            prev_prey_alive: HashSet::new(),
            prev_assassin_alive: HashSet::new(),
            winning_team: None,
            ended_at: None,
            team_rankings: Vec::new(),
            alliance_events: Vec::new(),
            drop_events: Vec::new(),
            owner_changes: Vec::new(),
            preset_selections: HashMap::new(),
        }
    }
}
