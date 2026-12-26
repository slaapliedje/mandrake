pub mod arena;
pub mod commands;
pub mod imitation;
pub mod m3;
pub mod micro;
pub mod myth2;
pub mod params;
pub mod plan;
pub mod policy;
pub mod rng;
pub mod roles;
pub mod strategy;
pub mod terrain;
pub mod tfl;
pub mod trace;
pub mod trading;
pub mod world;

use std::collections::{BTreeSet, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use mandrake_common::FourCC;
use mandrake_net::game_kind::GameKind;
use mandrake_rec::CommandPacket;
use mandrake_sim::Simulation;

pub use commands::{
    FORMATION_LONG_LINE, FORMATION_LOOSE_LINE, FORMATION_SHORT_LINE, FORMATION_STAGGERED_LINE,
    GENERAL_HOLD, GENERAL_RETREAT, GENERAL_SCATTER, GENERAL_SPECIAL, GENERAL_STOP,
    TARGET_FLAG_SPECIAL, encode_attack_location, encode_detach, encode_general, encode_inventory,
    encode_movement, encode_pick_up, encode_sync_formation, encode_target, encode_unit_adjustment,
    is_valid_dedicated_myth2_command, is_valid_formation_id,
};
pub use m3::{M3WorldView, sanitize_m3_formation_definition};
pub use micro::{
    MicroMemoryState, compute_attention_focus, find_best_safe_artillery_target,
    flight_tracking_key, friendly_fire_score, friendly_fire_score_with_weights,
    projected_impact_point,
};
pub use myth2::{Myth2EngineWorldView, Myth2WorldView};
pub use params::{BotDifficulty, BotParams, ParamSpec, TUNABLE_I32_PARAMS};
pub use plan::{
    CLAIM_ARRIVAL_DIST_WU, DEFAULT_MIN_COMMIT_TICKS, EMERGENCY_CONTACT_DIST_WU,
    FFA_CLASH_PAIR_DIST_WU, FFA_CLASH_VALUE_LOSS_MIN, GameDoctrine, GamePhase, GamePlan,
    OPENING_FORM_UP_TICKS, OPENING_SKIP_ENEMY_DIST_WU, ThirdPartyOpportunity,
    detect_third_party_opportunity, select_doctrine, update_game_plan,
};
pub use policy::{
    FormationChoice, MASKED_LOGIT, MacroAction, POLICY_FEATURES, POLICY_FORMATIONS, POLICY_HIDDEN,
    POLICY_MACRO_ACTIONS, POLICY_Q8_ONE, POLICY_TARGET_FEATURES, PolicyEvaluation,
    TacticalPolicyNet, extract_policy_features, extract_target_features, has_active_objective_flag,
    is_lmoth_endgame_override, select_primary_objective_flag,
};
pub use rng::BotRng;
pub use roles::{
    MELEE_RANGE_THRESHOLD_WU, MONSTER_FLAG_INVISIBLE, MONSTER_FLAG_UNCONTROLLABLE,
    PROJECTILE_FLAG_MEDIA_EXTINGUISHED, RoleCache, UnitProfile, UnitRole, classify_definition,
    classify_monster, is_enemy_perceivable, is_friendly_controllable,
    is_high_damage_linear_projectile, is_projectile_extinguished_by_media, monster_combat_value,
};
pub use strategy::{
    EnemyCluster, EngagementTrade, GAME_TYPE_ASSASSIN, GAME_TYPE_BALLS_ON_PARADE,
    GAME_TYPE_BODY_COUNT, GAME_TYPE_CAPTURE_THE_FLAG, GAME_TYPE_CAPTURES, GAME_TYPE_FLAG_RALLY,
    GAME_TYPE_HUNTING, GAME_TYPE_KING_OF_THE_HILL, GAME_TYPE_LAST_MAN_ON_THE_HILL,
    GAME_TYPE_SCAVENGER_HUNT, GAME_TYPE_STAMPEDE, GAME_TYPE_STEAL_THE_BACON, GAME_TYPE_TERRITORIES,
    GameModeKind, KOTH_CAPTURE_RADIUS, LMOTH_CAPTURE_RADIUS, LMOTH_ENDGAME_TICKS,
    MOVE_HYSTERESIS_WU, STAMPEDE_CAPTURE_RADIUS, StrategicPlan, StrategicPosture,
    estimate_engagement_trade,
};
pub use terrain::{
    CoarseTile, InfluenceGrid, MediaDepth, PathOptions, TILE_CELLS, TILE_WORLD_UNITS, TerrainGrid,
    has_clear_ballistic_los, is_point_wet_for_explosives, sample_ground_z,
};
pub use tfl::TflWorldView;
pub use trading::{plan_unit_trade, plan_unit_trade_with_doctrine, verify_trade_invariants};
pub use world::{
    BotCommandEncoder, BotPlayerInfo, BotWorldView, CellTerrainSample, HealerAction,
    ObjectiveFlagView, PickableItemView, ProjectileFlightView, UnitSpecialAction, UnitTradeRowView,
    UnitTradingView, UnitView,
};

pub const STRATEGIC_CADENCE_TICKS: u32 = 60;
pub const SQUAD_CADENCE_TICKS: u32 = 20;
pub const MICRO_CADENCE_TICKS: u32 = 10;
pub const BOT_STAGGER_TICKS: u32 = 5;
pub const MAX_COMMANDS_PER_SECOND: usize = 3;
pub const RATE_WINDOW_TICKS: u32 = Simulation::TICKS_PER_SECOND;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotIdentity {
    pub net_id: u8,
    pub player_index: i16,
    pub team: i16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCommand {
    pub bot_net_id: u8,
    pub packet: CommandPacket,
}

impl BotCommand {
    pub fn kind(&self) -> u8 {
        self.packet.command_type.to_u8()
    }

    pub fn wire_payload(&self) -> &[u8] {
        &self.packet.raw_payload
    }

    pub fn into_wire(self) -> (u8, Vec<u8>) {
        (self.packet.command_type.to_u8(), self.packet.raw_payload)
    }
}

pub struct BotBrain {
    bot_net_id: u8,
    bot_slot: usize,
    difficulty: BotDifficulty,
    params: BotParams,
    policy: TacticalPolicyNet,
    rng: BotRng,
    roles: RoleCache,
    terrain: Option<TerrainGrid>,
    sync_formation_sent: bool,
    unit_trade_sent: bool,
    delegation_planned: bool,
    delegation_queue: VecDeque<(i16, Vec<u16>)>,
    sent_command_ticks: VecDeque<u32>,
    game_plan: Option<GamePlan>,
    strategic_plan: Option<StrategicPlan>,
    squad_memory: strategy::SquadMemoryState,
    micro_memory: MicroMemoryState,
}

impl BotBrain {
    pub fn new(game_seed: u32, bot_net_id: u8, bot_slot: usize) -> Self {
        Self::with_difficulty(game_seed, bot_net_id, bot_slot, BotDifficulty::Normal)
    }

    pub fn with_difficulty(
        game_seed: u32,
        bot_net_id: u8,
        bot_slot: usize,
        difficulty: BotDifficulty,
    ) -> Self {
        Self::with_game_difficulty(game_seed, bot_net_id, bot_slot, GameKind::Myth2, difficulty)
    }

    pub fn with_game_difficulty(
        game_seed: u32,
        bot_net_id: u8,
        bot_slot: usize,
        game: GameKind,
        difficulty: BotDifficulty,
    ) -> Self {
        Self::new_internal(
            game_seed,
            bot_net_id,
            bot_slot,
            difficulty,
            difficulty.params_for(game),
            TacticalPolicyNet::default_for(game),
        )
    }

    pub fn with_params(game_seed: u32, bot_net_id: u8, bot_slot: usize, params: BotParams) -> Self {
        Self::with_params_and_policy(
            game_seed,
            bot_net_id,
            bot_slot,
            params,
            TacticalPolicyNet::TRAINED_V3,
        )
    }

    pub fn with_params_and_policy(
        game_seed: u32,
        bot_net_id: u8,
        bot_slot: usize,
        params: BotParams,
        policy: TacticalPolicyNet,
    ) -> Self {
        let clamped = params.clamped();
        let difficulty = if clamped == BotParams::EASY {
            BotDifficulty::Easy
        } else if clamped == BotParams::HARD {
            BotDifficulty::Hard
        } else {
            BotDifficulty::Normal
        };
        Self::new_internal(game_seed, bot_net_id, bot_slot, difficulty, clamped, policy)
    }

    fn new_internal(
        game_seed: u32,
        bot_net_id: u8,
        bot_slot: usize,
        difficulty: BotDifficulty,
        params: BotParams,
        policy: TacticalPolicyNet,
    ) -> Self {
        Self {
            bot_net_id,
            bot_slot,
            difficulty,
            params: params.clamped(),
            policy,
            rng: BotRng::new(game_seed, bot_net_id),
            roles: RoleCache::default(),
            terrain: None,
            sync_formation_sent: false,
            unit_trade_sent: false,
            delegation_planned: false,
            delegation_queue: VecDeque::new(),
            sent_command_ticks: VecDeque::with_capacity(MAX_COMMANDS_PER_SECOND + 1),
            game_plan: None,
            strategic_plan: None,
            squad_memory: strategy::SquadMemoryState::default(),
            micro_memory: MicroMemoryState::default(),
        }
    }

    pub fn net_id(&self) -> u8 {
        self.bot_net_id
    }

    pub fn slot(&self) -> usize {
        self.bot_slot
    }

    pub fn difficulty(&self) -> BotDifficulty {
        self.difficulty
    }

    pub fn params(&self) -> &BotParams {
        &self.params
    }

    pub fn policy(&self) -> &TacticalPolicyNet {
        &self.policy
    }

    pub fn attention_focus(&self) -> Option<(i32, i32)> {
        self.micro_memory.focus_pos()
    }

    pub fn micro_memory(&self) -> &MicroMemoryState {
        &self.micro_memory
    }

    pub fn stagger_offset(&self) -> u32 {
        (self.bot_slot as u32).saturating_mul(BOT_STAGGER_TICKS)
    }

    pub fn game_plan(&self) -> Option<&GamePlan> {
        self.game_plan.as_ref()
    }

    pub fn strategic_plan(&self) -> Option<&StrategicPlan> {
        self.strategic_plan.as_ref()
    }

    fn ensure_game_plan<W: BotWorldView + ?Sized>(&mut self, world: &W, tick: u32, bot_team: i16) {
        if self.game_plan.is_some() {
            return;
        }
        let mut enemy_teams = BTreeSet::new();
        for idx in 0..world.unit_count() {
            if let Some(u) = world.unit(idx)
                && u.is_enemy_perceivable(world, bot_team)
                && u.team >= 0
            {
                enemy_teams.insert(u.team);
            }
        }
        let doctrine = plan::select_doctrine(&mut self.rng, world.game_type(), enemy_teams.len());
        self.game_plan = Some(GamePlan::new(
            doctrine,
            tick,
            plan::DEFAULT_MIN_COMMIT_TICKS,
        ));
    }

    pub fn resolve_identity_view<W: BotWorldView + ?Sized>(
        &self,
        world: &W,
    ) -> Option<BotIdentity> {
        let info = world.resolve_player(self.bot_net_id)?;
        Some(BotIdentity {
            net_id: self.bot_net_id,
            player_index: info.player_index,
            team: info.team,
        })
    }

    pub fn resolve_identity(&self, sim: &Simulation) -> Option<BotIdentity> {
        self.resolve_identity_view(&Myth2WorldView::new(sim))
    }

    pub fn tick_view<W: BotWorldView + ?Sized, E: BotCommandEncoder + ?Sized>(
        &mut self,
        world: &W,
        encoder: &E,
    ) -> Vec<CommandPacket> {
        self.tick_view_at(world, encoder, world.current_tick())
    }

    pub fn tick_view_wire<W: BotWorldView + ?Sized, E: BotCommandEncoder + ?Sized>(
        &mut self,
        world: &W,
        encoder: &E,
    ) -> Vec<(u8, Vec<u8>)> {
        self.tick_view(world, encoder)
            .into_iter()
            .map(|pkt| (pkt.command_type.to_u8(), pkt.raw_payload))
            .collect()
    }

    pub fn tick_view_at<W: BotWorldView + ?Sized, E: BotCommandEncoder + ?Sized>(
        &mut self,
        world: &W,
        encoder: &E,
        tick: u32,
    ) -> Vec<CommandPacket> {
        let need_rebuild = self
            .terrain
            .as_ref()
            .is_none_or(|g| !g.matches_world_view(world));
        if need_rebuild {
            self.terrain = Some(TerrainGrid::from_world_view(world));
        }
        let shared = self.terrain.take().expect("initialized terrain grid");
        let packets = self.tick_view_with_terrain(world, encoder, tick, &shared);
        self.terrain = Some(shared);
        packets
    }

    pub fn tick_view_with_terrain<W: BotWorldView + ?Sized, E: BotCommandEncoder + ?Sized>(
        &mut self,
        world: &W,
        encoder: &E,
        tick: u32,
        terrain: &TerrainGrid,
    ) -> Vec<CommandPacket> {
        if world.is_game_over() {
            return Vec::new();
        }
        let Some(identity) = self.resolve_identity_view(world) else {
            return Vec::new();
        };
        if identity.team < 0 {
            return Vec::new();
        }

        let rate_window = world.ticks_per_second().max(1);
        self.prune_rate_window(tick, rate_window);
        let mut emitted = Vec::new();

        if !self.sync_formation_sent && self.remaining_budget() > 0 {
            self.sync_formation_sent = true;
            if let Some(pkt) = encoder.encode_sync_formation(self.bot_net_id) {
                self.record_emitted(tick, &mut emitted, pkt);
            }
        }

        if world.is_pre_game() {
            self.ensure_game_plan(world, tick, identity.team);
            if !self.unit_trade_sent && self.remaining_budget() > 0 {
                if !world.is_team_captain(identity.player_index, identity.team) {
                    self.unit_trade_sent = true;
                } else if let Some(view) = world.unit_trading_view(identity.team) {
                    self.unit_trade_sent = true;
                    let doctrine = self.game_plan.as_ref().map(|p| p.doctrine);
                    if !view.already_applied
                        && let Some(counts) = trading::plan_unit_trade_with_doctrine(
                            world,
                            &mut self.roles,
                            &view,
                            self.difficulty,
                            doctrine,
                            &mut self.rng,
                        )
                        && let Some(pkt) = encoder.encode_unit_adjustment(self.bot_net_id, &counts)
                    {
                        self.record_emitted(tick, &mut emitted, pkt);
                    }
                }
            }
            return emitted;
        }

        if !self.delegation_planned {
            let teammates = world.team_teammates(identity.player_index, identity.team);
            if teammates.is_empty() || !world.is_team_captain(identity.player_index, identity.team)
            {
                self.delegation_planned = true;
            } else {
                let mut units = Vec::new();
                for idx in 0..world.unit_count() {
                    let Some(u) = world.unit(idx) else {
                        continue;
                    };
                    if u.id != 0
                        && u.is_controllable_by(identity.player_index, identity.team, true, true)
                    {
                        let profile = self.roles.unit_profile(world, idx);
                        let val = u.combat_value(&profile);
                        units.push((u.id, profile.role, val));
                    }
                }
                if !units.is_empty() {
                    if units.len() >= 2 {
                        for assignment in plan_team_delegation(&units, &teammates) {
                            self.delegation_queue.push_back(assignment);
                        }
                    }
                    self.delegation_planned = true;
                }
            }
        }

        while self.remaining_budget() > 0 {
            let Some((target_player, unit_ids)) = self.delegation_queue.pop_front() else {
                break;
            };
            if let Some(pkt) = encoder.encode_detach(self.bot_net_id, target_player, &unit_ids) {
                self.record_emitted(tick, &mut emitted, pkt);
            }
        }

        self.micro_memory.sync_active_flights_view(world, tick);

        let offset = self.stagger_offset();
        if tick < offset {
            return emitted;
        }
        let elapsed = tick - offset;
        let urgent_flight = self.params.juke_chance_pct > 0
            && self.remaining_budget() > 0
            && self.micro_memory.has_newly_matured_flight_view(
                world,
                tick,
                self.params.reaction_delay_ticks,
            );
        let due_strategic =
            self.strategic_plan.is_none() || elapsed.is_multiple_of(STRATEGIC_CADENCE_TICKS);
        let due_squad = elapsed.is_multiple_of(SQUAD_CADENCE_TICKS);
        let due_micro = elapsed.is_multiple_of(MICRO_CADENCE_TICKS) || urgent_flight;

        if !due_strategic && !due_squad && !due_micro {
            return emitted;
        }
        if self.remaining_budget() == 0 && !due_strategic && !due_micro {
            return emitted;
        }

        let snapshot = strategy::build_world_snapshot_view(
            world,
            &mut self.roles,
            identity.player_index,
            identity.team,
        );
        let influence = terrain.build_influence(&snapshot.friendly_points, &snapshot.enemy_points);

        if due_strategic {
            self.ensure_game_plan(world, tick, identity.team);
            if let Some(gp) = self.game_plan.as_mut() {
                plan::update_game_plan(
                    gp,
                    world,
                    tick,
                    identity.team,
                    &snapshot,
                    terrain,
                    &influence,
                );
            }
            self.strategic_plan = Some(strategy::evaluate_strategic_plan_view_with_plan(
                world,
                tick,
                identity.team,
                &self.params,
                &snapshot,
                terrain,
                &influence,
                &mut self.roles,
                &self.policy,
                self.game_plan.as_ref(),
                &mut self.rng,
            ));
        }

        if due_micro {
            let budget = self.remaining_budget();
            let orders = micro::issue_micro_orders_view(
                world,
                encoder,
                tick,
                self.bot_net_id,
                identity.team,
                &self.params,
                &self.policy,
                terrain,
                &mut self.roles,
                &snapshot,
                self.strategic_plan.as_ref(),
                &mut self.rng,
                &mut self.micro_memory,
                budget,
            );
            for pkt in orders {
                if self.remaining_budget() == 0 {
                    break;
                }
                self.record_emitted(tick, &mut emitted, pkt);
            }
        }

        let max_cap = self.command_cap();
        let squad_budget = if max_cap >= 3 {
            self.remaining_budget().saturating_sub(1)
        } else {
            self.remaining_budget()
        };
        if due_squad
            && squad_budget > 0
            && let Some(plan) = self.strategic_plan.as_ref()
        {
            let orders = strategy::issue_squad_tactical_orders_view(
                world,
                encoder,
                tick,
                self.bot_net_id,
                &self.params,
                &mut self.roles,
                plan,
                &snapshot,
                terrain,
                &influence,
                &self.micro_memory,
                &mut self.squad_memory,
                squad_budget,
            );
            for pkt in orders {
                if self.remaining_budget() == 0 {
                    break;
                }
                self.record_emitted(tick, &mut emitted, pkt);
            }
        }

        emitted
    }

    pub fn tick(&mut self, sim: &Simulation) -> Vec<CommandPacket> {
        let view = Myth2WorldView::new(sim);
        self.tick_view(&view, &view)
    }

    pub fn tick_wire(&mut self, sim: &Simulation) -> Vec<(u8, Vec<u8>)> {
        let view = Myth2WorldView::new(sim);
        self.tick_view_wire(&view, &view)
    }

    pub fn tick_at(&mut self, sim: &Simulation, tick: u32) -> Vec<CommandPacket> {
        let view = Myth2WorldView::new(sim);
        self.tick_view_at(&view, &view, tick)
    }

    pub fn tick_with_terrain(
        &mut self,
        sim: &Simulation,
        tick: u32,
        terrain: &TerrainGrid,
    ) -> Vec<CommandPacket> {
        let view = Myth2WorldView::new(sim);
        self.tick_view_with_terrain(&view, &view, tick, terrain)
    }

    fn command_cap(&self) -> usize {
        self.params
            .max_commands_per_second
            .clamp(1, MAX_COMMANDS_PER_SECOND as i32) as usize
    }

    fn prune_rate_window(&mut self, tick: u32, rate_window: u32) {
        while let Some(&front) = self.sent_command_ticks.front() {
            if tick.saturating_sub(front) >= rate_window {
                self.sent_command_ticks.pop_front();
            } else {
                break;
            }
        }
    }

    fn remaining_budget(&self) -> usize {
        self.command_cap()
            .saturating_sub(self.sent_command_ticks.len())
    }

    fn record_emitted(
        &mut self,
        tick: u32,
        emitted: &mut Vec<CommandPacket>,
        mut pkt: CommandPacket,
    ) {
        pkt.tick = tick;
        self.sent_command_ticks.push_back(tick);
        emitted.push(pkt);
    }
}

pub fn plan_team_delegation(
    units: &[(u16, UnitRole, i32)],
    teammates: &[i16],
) -> Vec<(i16, Vec<u16>)> {
    if units.len() < 2 || teammates.is_empty() {
        return Vec::new();
    }
    let mut sorted = units.to_vec();
    sorted.sort_by(|a, b| {
        a.1.cmp(&b.1)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.0.cmp(&b.0))
    });

    if teammates.len() == 1 {
        let mut captain_bucket = Vec::new();
        let mut teammate_bucket = Vec::new();
        for &(id, role, _) in &sorted {
            match role {
                UnitRole::MeleeVanguard | UnitRole::Detonator => captain_bucket.push(id),
                UnitRole::RangedDirect | UnitRole::ExplosiveArtillery | UnitRole::HealerSupport => {
                    teammate_bucket.push(id)
                }
            }
        }
        let assigned = if !captain_bucket.is_empty() && !teammate_bucket.is_empty() {
            teammate_bucket
        } else {
            sorted
                .iter()
                .enumerate()
                .filter_map(|(i, &(id, _, _))| (i % 2 == 1).then_some(id))
                .collect()
        };
        return if assigned.is_empty() {
            Vec::new()
        } else {
            vec![(teammates[0], assigned)]
        };
    }

    let player_count = 1 + teammates.len();
    let mut buckets: Vec<Vec<u16>> = vec![Vec::new(); teammates.len()];
    for (i, &(id, _, _)) in sorted.iter().enumerate() {
        let round = i / player_count;
        let offset = i % player_count;
        let slot = if round.is_multiple_of(2) {
            offset
        } else {
            player_count - 1 - offset
        };
        if slot > 0 {
            buckets[slot - 1].push(id);
        }
    }
    teammates
        .iter()
        .copied()
        .zip(buckets)
        .filter(|(_, ids)| !ids.is_empty())
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotOverrides {
    pub params: Option<BotParams>,
    pub policy: Option<TacticalPolicyNet>,
}

fn sanitized_mesh_id(mesh_id: FourCC) -> Option<String> {
    let s: String = mesh_id
        .0
        .iter()
        .copied()
        .filter(|b| b.is_ascii_alphanumeric())
        .map(char::from)
        .collect();
    (!s.is_empty()).then_some(s)
}

fn append_extension(path: &Path, suffix: &str) -> PathBuf {
    let mut os = OsString::from(path.as_os_str());
    os.push(suffix);
    PathBuf::from(os)
}

fn plugin_sidecar_paths(plugin_path: &Path, suffix: &str) -> Vec<PathBuf> {
    let exact = append_extension(plugin_path, suffix);
    let mut out = vec![exact.clone()];
    if let (Some(parent), Some(stem)) = (plugin_path.parent(), plugin_path.file_stem()) {
        let mut stem_os = OsString::from(stem);
        stem_os.push(suffix);
        let stem_path = parent.join(stem_os);
        if stem_path != exact {
            out.push(stem_path);
        }
    }
    out
}

fn load_override_from_candidates<T>(
    label: &str,
    explicit: Option<&Path>,
    sidecars: &[PathBuf],
    parse: impl Fn(&str) -> Result<T, String>,
) -> Option<T> {
    if let Some(path) = explicit {
        match std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|text| parse(&text))
        {
            Ok(val) => {
                tracing::info!(
                    "bot: loaded explicit {label} override from {}",
                    path.display()
                );
                return Some(val);
            }
            Err(err) => {
                tracing::warn!(
                    "bot: failed to load explicit {label} override from {}: {err}",
                    path.display()
                );
            }
        }
    }

    for path in sidecars {
        if !path.is_file() {
            continue;
        }
        match std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|text| parse(&text))
        {
            Ok(val) => {
                tracing::info!("bot: loaded {label} sidecar from {}", path.display());
                return Some(val);
            }
            Err(err) => {
                tracing::warn!(
                    "bot: ignoring invalid {label} sidecar {}: {err}",
                    path.display()
                );
            }
        }
    }

    None
}

pub fn resolve_bot_overrides(
    game_dir: &Path,
    mesh_id: FourCC,
    plugin_paths: &[PathBuf],
    explicit_params: Option<&Path>,
    explicit_policy: Option<&Path>,
) -> BotOverrides {
    let mut param_sidecars = Vec::new();
    let mut policy_sidecars = Vec::new();

    for plugin_path in plugin_paths.iter().rev() {
        param_sidecars.extend(plugin_sidecar_paths(plugin_path, ".bot.toml"));
        policy_sidecars.extend(plugin_sidecar_paths(plugin_path, ".policy.toml"));
    }

    if let Some(mesh) = sanitized_mesh_id(mesh_id) {
        let bots_dir = game_dir.join("bots");
        param_sidecars.push(bots_dir.join(format!("{mesh}.bot.toml")));
        policy_sidecars.push(bots_dir.join(format!("{mesh}.policy.toml")));
    }

    let params = load_override_from_candidates(
        "params",
        explicit_params,
        &param_sidecars,
        BotParams::from_toml_str,
    );
    let policy = load_override_from_candidates(
        "policy",
        explicit_policy,
        &policy_sidecars,
        TacticalPolicyNet::from_toml_str,
    );

    BotOverrides { params, policy }
}

pub struct BotMatchRoster {
    game_seed: u32,
    bots: Vec<BotBrain>,
    terrain: Option<TerrainGrid>,
}

impl BotMatchRoster {
    pub fn new(game_seed: u32, bot_net_ids: &[u8]) -> Self {
        Self::with_difficulty(game_seed, bot_net_ids, BotDifficulty::Normal)
    }

    pub fn with_difficulty(game_seed: u32, bot_net_ids: &[u8], difficulty: BotDifficulty) -> Self {
        Self::with_game_difficulty(game_seed, bot_net_ids, GameKind::Myth2, difficulty)
    }

    pub fn with_game_difficulty(
        game_seed: u32,
        bot_net_ids: &[u8],
        game: GameKind,
        difficulty: BotDifficulty,
    ) -> Self {
        Self::with_overrides(
            game_seed,
            bot_net_ids,
            game,
            difficulty,
            &BotOverrides::default(),
        )
    }

    pub fn with_overrides(
        game_seed: u32,
        bot_net_ids: &[u8],
        game: GameKind,
        difficulty: BotDifficulty,
        overrides: &BotOverrides,
    ) -> Self {
        let params = overrides
            .params
            .unwrap_or_else(|| difficulty.params_for(game));
        let policy = overrides
            .policy
            .unwrap_or_else(|| TacticalPolicyNet::default_for(game));
        let mut sorted_ids: Vec<u8> = bot_net_ids.to_vec();
        sorted_ids.sort_unstable();
        sorted_ids.dedup();
        let bots = sorted_ids
            .into_iter()
            .enumerate()
            .map(|(slot, net_id)| {
                BotBrain::new_internal(game_seed, net_id, slot, difficulty, params, policy)
            })
            .collect();
        Self {
            game_seed,
            bots,
            terrain: None,
        }
    }

    pub fn with_bot_params(game_seed: u32, bot_configs: &[(u8, BotParams)]) -> Self {
        let with_policies: Vec<(u8, BotParams, TacticalPolicyNet)> = bot_configs
            .iter()
            .map(|&(id, p)| (id, p, TacticalPolicyNet::TRAINED_V3))
            .collect();
        Self::with_bot_policies(game_seed, &with_policies)
    }

    pub fn with_bot_policies(
        game_seed: u32,
        bot_configs: &[(u8, BotParams, TacticalPolicyNet)],
    ) -> Self {
        let mut sorted = bot_configs.to_vec();
        sorted.sort_by_key(|&(id, _, _)| id);
        sorted.dedup_by_key(|(id, _, _)| *id);
        let bots = sorted
            .into_iter()
            .enumerate()
            .map(|(slot, (net_id, params, policy))| {
                BotBrain::with_params_and_policy(game_seed, net_id, slot, params, policy)
            })
            .collect();
        Self {
            game_seed,
            bots,
            terrain: None,
        }
    }

    pub fn from_world_view<W: BotWorldView + ?Sized>(
        world: &W,
        game_seed: u32,
        bot_net_ids: &[u8],
    ) -> Self {
        Self::from_world_view_with_difficulty(world, game_seed, bot_net_ids, BotDifficulty::Normal)
    }

    pub fn from_world_view_with_difficulty<W: BotWorldView + ?Sized>(
        world: &W,
        game_seed: u32,
        bot_net_ids: &[u8],
        difficulty: BotDifficulty,
    ) -> Self {
        Self::from_world_view_with_game_difficulty(
            world,
            game_seed,
            bot_net_ids,
            GameKind::Myth2,
            difficulty,
        )
    }

    pub fn from_world_view_with_game_difficulty<W: BotWorldView + ?Sized>(
        world: &W,
        game_seed: u32,
        bot_net_ids: &[u8],
        game: GameKind,
        difficulty: BotDifficulty,
    ) -> Self {
        Self::from_world_view_with_overrides(
            world,
            game_seed,
            bot_net_ids,
            game,
            difficulty,
            &BotOverrides::default(),
        )
    }

    pub fn from_world_view_with_overrides<W: BotWorldView + ?Sized>(
        world: &W,
        game_seed: u32,
        bot_net_ids: &[u8],
        game: GameKind,
        difficulty: BotDifficulty,
        overrides: &BotOverrides,
    ) -> Self {
        let mut roster = Self::with_overrides(game_seed, bot_net_ids, game, difficulty, overrides);
        roster.terrain = Some(TerrainGrid::from_world_view(world));
        roster
    }

    pub fn from_world_view_with_bot_params<W: BotWorldView + ?Sized>(
        world: &W,
        game_seed: u32,
        bot_configs: &[(u8, BotParams)],
    ) -> Self {
        let mut roster = Self::with_bot_params(game_seed, bot_configs);
        roster.terrain = Some(TerrainGrid::from_world_view(world));
        roster
    }

    pub fn from_world_view_with_bot_policies<W: BotWorldView + ?Sized>(
        world: &W,
        game_seed: u32,
        bot_configs: &[(u8, BotParams, TacticalPolicyNet)],
    ) -> Self {
        let mut roster = Self::with_bot_policies(game_seed, bot_configs);
        roster.terrain = Some(TerrainGrid::from_world_view(world));
        roster
    }

    pub fn from_sim(sim: &Simulation, game_seed: u32, bot_net_ids: &[u8]) -> Self {
        Self::from_world_view(&Myth2WorldView::new(sim), game_seed, bot_net_ids)
    }

    pub fn from_sim_with_difficulty(
        sim: &Simulation,
        game_seed: u32,
        bot_net_ids: &[u8],
        difficulty: BotDifficulty,
    ) -> Self {
        Self::from_world_view_with_difficulty(
            &Myth2WorldView::new(sim),
            game_seed,
            bot_net_ids,
            difficulty,
        )
    }

    pub fn from_sim_with_bot_params(
        sim: &Simulation,
        game_seed: u32,
        bot_configs: &[(u8, BotParams)],
    ) -> Self {
        Self::from_world_view_with_bot_params(&Myth2WorldView::new(sim), game_seed, bot_configs)
    }

    pub fn from_sim_with_bot_policies(
        sim: &Simulation,
        game_seed: u32,
        bot_configs: &[(u8, BotParams, TacticalPolicyNet)],
    ) -> Self {
        Self::from_world_view_with_bot_policies(&Myth2WorldView::new(sim), game_seed, bot_configs)
    }

    pub fn game_seed(&self) -> u32 {
        self.game_seed
    }

    pub fn is_empty(&self) -> bool {
        self.bots.is_empty()
    }

    pub fn len(&self) -> usize {
        self.bots.len()
    }

    pub fn bots(&self) -> &[BotBrain] {
        &self.bots
    }

    pub fn terrain(&self) -> Option<&TerrainGrid> {
        self.terrain.as_ref()
    }

    pub fn tick_view<W: BotWorldView + ?Sized, E: BotCommandEncoder + ?Sized>(
        &mut self,
        world: &W,
        encoder: &E,
    ) -> Vec<BotCommand> {
        self.tick_view_at(world, encoder, world.current_tick())
    }

    pub fn tick_view_at<W: BotWorldView + ?Sized, E: BotCommandEncoder + ?Sized>(
        &mut self,
        world: &W,
        encoder: &E,
        tick: u32,
    ) -> Vec<BotCommand> {
        if self.bots.is_empty() {
            return Vec::new();
        }
        let need_rebuild = self
            .terrain
            .as_ref()
            .is_none_or(|g| !g.matches_world_view(world));
        if need_rebuild {
            self.terrain = Some(TerrainGrid::from_world_view(world));
        }
        let terrain = self.terrain.as_ref().expect("initialized terrain grid");
        let mut out = Vec::new();
        for bot in &mut self.bots {
            let bot_net_id = bot.net_id();
            for packet in bot.tick_view_with_terrain(world, encoder, tick, terrain) {
                out.push(BotCommand { bot_net_id, packet });
            }
        }
        out
    }

    pub fn tick_view_wire<W: BotWorldView + ?Sized, E: BotCommandEncoder + ?Sized>(
        &mut self,
        world: &W,
        encoder: &E,
    ) -> Vec<(u8, u8, Vec<u8>)> {
        self.tick_view(world, encoder)
            .into_iter()
            .map(|cmd| {
                let net_id = cmd.bot_net_id;
                let (kind, raw) = cmd.into_wire();
                (net_id, kind, raw)
            })
            .collect()
    }

    pub fn tick(&mut self, sim: &Simulation) -> Vec<BotCommand> {
        let view = Myth2WorldView::new(sim);
        self.tick_view(&view, &view)
    }

    pub fn tick_at(&mut self, sim: &Simulation, tick: u32) -> Vec<BotCommand> {
        let view = Myth2WorldView::new(sim);
        self.tick_view_at(&view, &view, tick)
    }

    pub fn tick_wire(&mut self, sim: &Simulation) -> Vec<(u8, u8, Vec<u8>)> {
        let view = Myth2WorldView::new(sim);
        self.tick_view_wire(&view, &view)
    }
}
