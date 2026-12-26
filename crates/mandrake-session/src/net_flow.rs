use mandrake_common::FourCC;
use mandrake_common::game_options;
use mandrake_net::game_description::new_game_data;

use super::{GameSetup, Session, State};
use crate::Loading;
use crate::action::{Action, GameEvent, GameStart, LevelStart, Request};
use crate::catalog::ENTRY_NET_MASK;
use crate::metaserver::{
    MetaserverAction, MetaserverConfig, MetaserverEvent, MetaserverRequest, MetaserverScreen,
    MetaserverSession, MetaserverSessionEvent, MetaserverSettings, MetaserverStartupTarget,
    SessionBridge,
};
use crate::net::{
    CODE_MIDGAME, CODE_START, ChatLine, ChatTo, FLAG_PASSWORD, FORCED_RESTART, GAME_OVER,
    GAME_STARTED, GameDescription, GameKind, GameOptions, HostOrJoin, JoinFailed, JoinFailure,
    JoinRequest, Joining, Lobby, LobbyScreen, NETGAME_FILM_PREFIX, NetEvent, NetGameStart,
    NetNotice, NetPlayer, NetPostgame, NetProtocol, NetRequest, NetScreen, NetSettings, PlayerData,
    Plugin, PluginDownload, PluginList, Protocol, description_valid, film_game, game_plugins,
    host_description, invalid_game_text, m3_data_text, m3_host_description, may_change_options,
    may_kick, missing_plugins, net_mapsets, other_game_text, tfl_data_text, tfl_host_description,
};
use crate::report::PostgameReport;
use crate::text::Text;
use mandrake_net::lobby::InvalidGame;
use mandrake_rec::header::MonsterInitializer;

#[derive(Debug)]
pub(super) enum NetState {
    Player(NetPlayer),
    Protocol(NetProtocol, NetPlayer),
    HostOrJoin(HostOrJoin),
    Joining(Joining, Box<JoinWait>),
    JoinFailed(JoinFailed),
    Lobby,
    MissingPlugins(Vec<Plugin>),
    Downloading(PluginDownload),
    LobbyFailed(JoinFailed),
    GameOptions(Box<GameOptions>),
    EndBarrier,
    Postgame(NetPostgame),
    Notice(NetNotice),
}

const NETWORK_SAVE_NAME: &[u8] = b"Network Save Game";

const OPTION_COOP_NARRATION: u32 = game_options::COOPERATIVE | game_options::NARRATION;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct NetEpilogue {
    originator: bool,
    waiting: bool,
    undrawn: Option<bool>,
    hidden: bool,
}

impl NetEpilogue {
    pub(super) fn hidden(&self) -> bool {
        self.hidden
    }
}

#[derive(Debug, Default)]
pub(super) struct JoinWait {
    players: Vec<PlayerData>,
    description: Option<GameDescription>,
    owner: bool,
    downloads: Option<Text>,
}

#[derive(Debug)]
pub(super) struct NetGame {
    lobby: Lobby,
    loaded: bool,
    report: PostgameReport,
    end_synced: bool,
    host_lost: bool,
    password: Text,
    latencies: Vec<(i32, u16)>,
    veterans: Option<Vec<MonsterInitializer>>,
    replies: crate::net::BackLog,
    forced_end: i16,
    game_over: bool,
    start_heard: bool,
    next_map: Option<FourCC>,
    next_map_name: Option<Text>,
    end_code: i16,
    download_url: Option<Text>,
    download_tried: Vec<Plugin>,
    disconnected: bool,
    barrier_waiting: Option<Text>,
    saved_game: Option<crate::net::NetSavedGame>,
    save_allowed: bool,
    restoring: Option<crate::screen::Restoring>,
}

impl NetGame {
    fn new(lobby: Lobby, password: Text, download_url: Option<Text>) -> Self {
        Self {
            lobby,
            loaded: false,
            report: PostgameReport::default(),
            end_synced: false,
            host_lost: false,
            password,
            latencies: Vec::new(),
            veterans: None,
            replies: Default::default(),
            forced_end: 0,
            game_over: false,
            start_heard: false,
            next_map: None,
            next_map_name: None,
            end_code: 0,
            download_url,
            download_tried: Vec::new(),
            disconnected: false,
            barrier_waiting: None,
            saved_game: None,
            save_allowed: false,
            restoring: None,
        }
    }

    fn lobby_screen(&self, show_ping: bool) -> LobbyScreen<'_> {
        LobbyScreen {
            lobby: &self.lobby,
            latencies: &self.latencies,
            replies: &self.replies,
            show_ping,
        }
    }

    pub(super) fn restoring(&self) -> Option<&crate::screen::Restoring> {
        self.restoring.as_ref()
    }

    pub(super) fn save_allowed(&self) -> bool {
        self.save_allowed
    }

    pub(super) fn game_over(&self) -> bool {
        self.game_over
    }

    pub(super) fn owner(&self) -> bool {
        self.lobby.owner
    }
}

pub(super) fn screen<'a>(
    state: &'a NetState,
    net: Option<&'a NetGame>,
    show_ping: bool,
) -> NetScreen<'a> {
    match state {
        NetState::Player(s) => NetScreen::Player(s),
        NetState::Protocol(s, _) => NetScreen::Protocol(s),
        NetState::HostOrJoin(s) => NetScreen::HostOrJoin(s),
        NetState::Joining(s, _) => NetScreen::Joining(s),
        NetState::JoinFailed(s) => NetScreen::JoinFailed(s),
        NetState::Lobby => {
            let net = net.expect("the lobby has its game");
            NetScreen::Lobby(net.lobby_screen(show_ping))
        }
        NetState::MissingPlugins(plugins) => {
            let net = net.expect("missing plugins dialog is over the lobby");
            NetScreen::MissingPlugins(net.lobby_screen(show_ping), plugins)
        }
        NetState::Downloading(download) => {
            let net = net.expect("the download is over the lobby");
            NetScreen::Downloading(net.lobby_screen(show_ping), download)
        }
        NetState::LobbyFailed(failed) => {
            let net = net.expect("join failure dialog is over the lobby");
            NetScreen::LobbyFailed(net.lobby_screen(show_ping), failed)
        }
        NetState::GameOptions(s) => NetScreen::GameOptions(s),
        NetState::EndBarrier => NetScreen::EndBarrier {
            waiting: net.and_then(|n| n.barrier_waiting.as_ref()),
        },
        NetState::Postgame(s) => {
            let net = net.expect("net postgame has its game");
            NetScreen::Postgame(s, net.lobby_screen(show_ping))
        }
        NetState::Notice(n) => NetScreen::Notice(*n),
    }
}

pub(super) fn name(state: &NetState) -> &'static str {
    match state {
        NetState::Player(_) => "net player",
        NetState::Protocol(..) => "net protocol",
        NetState::HostOrJoin(_) => "host or join",
        NetState::Joining(..) => "joining",
        NetState::JoinFailed(_) => "join failed",
        NetState::Lobby => "lobby",
        NetState::MissingPlugins(_) => "missing plugins",
        NetState::Downloading(_) => "downloading plugins",
        NetState::LobbyFailed(_) => "lobby join failed",
        NetState::GameOptions(_) => "game options",
        NetState::EndBarrier => "end barrier",
        NetState::Postgame(_) => "net postgame",
        NetState::Notice(_) => "net notice",
    }
}

fn metaserver_join_failure_message(reason: &JoinFailure, text: &Text) -> Text {
    match reason {
        JoinFailure::Denied(msg) if !msg.0.is_empty() => msg.clone(),
        JoinFailure::Denied(_) => Text(b"Join game denied.".to_vec()),
        JoinFailure::TimedOut | JoinFailure::Unreachable(_) | JoinFailure::HostLost => {
            Text(b"Game timed out waiting to join.".to_vec())
        }
        JoinFailure::Cancelled => Text(b"User cancelled.".to_vec()),
        JoinFailure::InProgress => Text(b"That game is already in progress.".to_vec()),
        JoinFailure::InvalidGame if !text.0.is_empty() => text.clone(),
        JoinFailure::InvalidGame => Text(b"Unable to join that game.".to_vec()),
    }
}

fn back_log_notices(kind: GameKind) -> bool {
    kind != GameKind::Tfl
}

impl Session {
    pub fn set_metaserver_config(&mut self, config: MetaserverConfig) {
        if let Some(ms) = &mut self.metaserver {
            ms.update_config(config);
            ms.set_auto_fetch_plugins(self.plugin_auto_fetch);
            if let Some(target) = self.pending_metaserver_startup_target.take() {
                ms.set_startup_target(Some(target));
            }
        } else {
            let mut ms = MetaserverSession::new(config);
            ms.set_auto_fetch_plugins(self.plugin_auto_fetch);
            if let Some(target) = self.pending_metaserver_startup_target.take() {
                ms.set_startup_target(Some(target));
            }
            self.metaserver = Some(ms);
        }
        let available = self.metaserver_available();
        if let State::Net(NetState::Player(p) | NetState::Protocol(_, p)) = &mut self.state {
            p.metaserver = available;
        }
    }

    pub fn set_metaserver_startup_target(&mut self, target: Option<MetaserverStartupTarget>) {
        if let Some(ms) = &mut self.metaserver {
            ms.set_startup_target(target);
            self.pending_metaserver_startup_target = None;
        } else {
            self.pending_metaserver_startup_target = target;
        }
    }

    pub fn metaserver_startup_target(&self) -> Option<&MetaserverStartupTarget> {
        self.metaserver
            .as_ref()
            .and_then(MetaserverSession::startup_target)
            .or(self.pending_metaserver_startup_target.as_ref())
    }

    pub fn metaserver_config(&self) -> Option<&MetaserverConfig> {
        self.metaserver.as_ref().map(MetaserverSession::config)
    }

    pub fn enable_metaserver(&mut self, config: MetaserverConfig) {
        self.set_metaserver_config(config);
    }

    pub fn metaserver_available(&self) -> bool {
        matches!(
            self.game_kind,
            GameKind::Myth2 | GameKind::Tfl | GameKind::Myth3
        ) && self.metaserver.is_some()
    }

    pub fn metaserver_settings(&self) -> Option<&MetaserverSettings> {
        self.metaserver.as_ref().map(MetaserverSession::settings)
    }

    pub fn metaserver_screen(&self) -> Option<MetaserverScreen<'_>> {
        self.metaserver.as_ref().and_then(MetaserverSession::screen)
    }

    pub fn metaserver_connected(&self) -> bool {
        self.metaserver
            .as_ref()
            .is_some_and(MetaserverSession::connected)
    }

    pub fn metaserver_connection_died_in_game(&self) -> bool {
        self.metaserver
            .as_ref()
            .is_some_and(MetaserverSession::connection_lost_in_game)
    }

    pub fn active_game_is_metaserver(&self) -> bool {
        self.metaserver
            .as_ref()
            .is_some_and(MetaserverSession::active_game_is_metaserver)
    }

    pub fn active_game_uses_greeting(&self) -> bool {
        !self.active_game_is_metaserver()
    }

    pub fn metaserver_autohost_armed(&self) -> bool {
        self.metaserver
            .as_ref()
            .is_some_and(MetaserverSession::autohost_armed)
    }

    pub fn drain_metaserver_requests(&mut self) -> Vec<MetaserverRequest> {
        self.metaserver
            .as_mut()
            .map_or_else(Vec::new, MetaserverSession::drain_requests)
    }

    pub fn metaserver_action(&mut self, action: MetaserverAction) {
        if !self.metaserver_available() {
            return;
        }
        if matches!(action, MetaserverAction::Connect { .. })
            && let State::Net(NetState::Player(p)) = &self.state
        {
            let p = p.clone();
            let settings = self.net_settings_mut();
            let prev = settings.clone();
            settings.set_name(&p.name);
            settings.set_team(&p.team);
            settings.icon = p.icon;
            settings.colors = p.colors;
            if *settings != prev {
                let saved = settings.clone();
                self.requests.push(Request::SaveNetPlayer(saved));
            }
        }
        let on_net_player = matches!(self.state, State::Net(NetState::Player(_)));
        let game_kind = self.game_kind;
        let appearance = self.net_settings().player_data().appearance;
        let bridge = match &mut self.metaserver {
            Some(ms) => ms.handle_action(action, game_kind, &appearance, on_net_player),
            None => SessionBridge::None,
        };
        self.apply_metaserver_bridge(bridge);
    }

    pub fn metaserver_event(&mut self, event: MetaserverSessionEvent) {
        if self.metaserver.is_none() {
            return;
        }
        let game_kind = self.game_kind;
        let installed = self.effective_installed_plugins();
        let foundation = self.metaserver_foundation_checksum();
        let tfl_data = self.tfl_data;
        let tfl_external_plugins = self.tfl_external_plugins.clone();
        let hosted_name = self
            .net
            .as_ref()
            .filter(|n| n.lobby.host)
            .map(|n| n.lobby.description.game_name.clone());
        let bridge = match &mut self.metaserver {
            Some(ms) => ms.handle_event(
                event,
                game_kind,
                &installed,
                foundation,
                tfl_data,
                &tfl_external_plugins,
                hosted_name.as_deref(),
            ),
            None => SessionBridge::None,
        };
        self.apply_metaserver_bridge(bridge);
    }

    pub fn metaserver_wire_event(&mut self, event: MetaserverEvent) {
        self.metaserver_event(MetaserverSessionEvent::Wire(event));
    }

    pub(super) fn apply_metaserver_bridge(&mut self, bridge: SessionBridge) {
        match bridge {
            SessionBridge::None => {}
            SessionBridge::ReturnToNetPlayer => {
                self.state = State::Net(self.net_player());
            }
            SessionBridge::ReturnToMainMenu => {
                self.state = State::MainMenu;
                if self.tfl.is_some() {
                    self.tfl_after_network();
                } else if self.m3.is_some() {
                    self.m3_after_network();
                }
            }
            SessionBridge::LaunchHost {
                name,
                password,
                port,
                room_id,
            } => {
                self.host_metaserver_game(name, password, port, room_id);
            }
            SessionBridge::LaunchJoin { address, password } => {
                self.join(address, password);
                if let State::Net(NetState::Joining(joining, _)) = &mut self.state {
                    joining.direct = true;
                }
            }
            SessionBridge::NotifyLobbyDisconnected => {
                if let Some(net) = &mut self.net {
                    net.lobby
                        .chat
                        .push(ChatLine::notice(b"Connection to metaserver lost."));
                }
            }
            SessionBridge::ResolveMissingPlugins { source, plugins } => {
                self.begin_plugin_resolve(source, plugins, true);
            }
        }
    }

    fn finish_net_game_return(&mut self) -> bool {
        if self
            .metaserver
            .as_mut()
            .is_some_and(MetaserverSession::return_to_room)
        {
            self.state = State::MainMenu;
            true
        } else {
            false
        }
    }

    fn sync_metaserver_hosted_game(&mut self) {
        if let (Some(ms), Some(net)) = (&mut self.metaserver, &self.net)
            && net.lobby.host
        {
            ms.sync_hosted_game(&net.lobby.description, net.lobby.locked);
        }
    }

    fn metaserver_foundation_checksum(&self) -> u32 {
        if self.game_kind == GameKind::Myth3 {
            self.m3_foundation_checksum()
        } else {
            self.networking
                .as_ref()
                .map_or(0, |n| n.foundation_checksum)
        }
    }

    pub(super) fn recompute_metaserver_compatibility(&mut self) {
        let game_kind = self.game_kind;
        let installed = self.effective_installed_plugins();
        let foundation = self.metaserver_foundation_checksum();
        let tfl_data = self.tfl_data;
        let tfl_external_plugins = self.tfl_external_plugins.clone();
        if let Some(ms) = &mut self.metaserver {
            ms.recompute_game_compatibility(
                game_kind,
                &installed,
                foundation,
                tfl_data,
                &tfl_external_plugins,
            );
        }
    }

    fn net_settings(&self) -> NetSettings {
        self.networking
            .as_ref()
            .map(|n| n.settings.clone())
            .unwrap_or_default()
    }

    fn net_settings_mut(&mut self) -> &mut NetSettings {
        &mut self
            .networking
            .get_or_insert_with(|| {
                Box::new(crate::net::Networking {
                    settings: NetSettings::default(),
                    plugins: Vec::new(),
                    foundation_checksum: 0,
                    allow_downloads: false,
                    server: None,
                })
            })
            .settings
    }

    fn host_or_join(&self) -> NetState {
        let settings = self.net_settings();
        NetState::HostOrJoin(HostOrJoin {
            address: settings.address,
            port: settings.port,
            lan_broadcast: (!cfg!(target_arch = "wasm32")).then_some(crate::net::LAN_BROADCAST),
            hosting: false,
            host_failed: None,
        })
    }

    fn keep_net_player(&mut self, p: &NetPlayer) {
        self.set_metaserver_startup_target(None);
        let settings = self.net_settings_mut();
        settings.set_name(&p.name);
        settings.set_team(&p.team);
        settings.icon = p.icon;
        settings.colors = p.colors;
        let settings = settings.clone();
        self.requests.push(Request::SaveNetPlayer(settings));
        self.state = State::Net(self.host_or_join());
    }

    fn net_player(&self) -> NetState {
        let settings = self.net_settings();
        NetState::Player(NetPlayer {
            team: settings.team_text(),
            name: settings.name_text(),
            icon: settings.icon,
            colors: settings.colors,
            metaserver: self.metaserver_available(),
        })
    }

    fn leave_net_game(&mut self) {
        self.net = None;
        self.game.net = None;
        self.net_load = None;
        if self.game_kind == GameKind::Tfl {
            let target = self
                .tfl
                .as_deref()
                .and_then(|t| t.default_plugin_checksum)
                .unwrap_or(self.tfl_private_checksum);
            if self.tfl_data[1] != target {
                self.switch_tfl_plugin(target);
            }
        }
    }

    pub fn select_tfl_plugin(&mut self, checksum: u32) -> bool {
        if self.game_kind != GameKind::Tfl {
            return false;
        }
        if !self.switch_tfl_plugin(checksum) {
            return false;
        }
        if let Some(tfl) = self.tfl.as_mut() {
            tfl.default_plugin_checksum = (checksum != self.tfl_private_checksum
                && checksum != mandrake_net::tfl::NO_PLUGIN)
                .then_some(checksum);
        }
        true
    }

    fn switch_tfl_plugin(&mut self, checksum: u32) -> bool {
        let known = checksum == self.tfl_private_checksum
            || self
                .tfl_external_plugins
                .iter()
                .any(|p| p.checksum == checksum);
        if !known {
            return false;
        }
        if let Some(tfl) = self.tfl.as_mut() {
            match tfl.switch_plugin(checksum, self.tfl_private_checksum) {
                Ok(changed) => {
                    if changed {
                        let (net_mapset, net_max_teams) = crate::tfl::net_mapset_with_teams(
                            &tfl.archive,
                            b"Myth: The Fallen Lords",
                        );
                        self.catalog.net_mapsets = vec![net_mapset];
                        self.catalog.net_max_teams = net_max_teams;
                        self.catalog.difficulties = tfl
                            .difficulties()
                            .into_iter()
                            .map(|name| crate::screen::Difficulty {
                                name: Text(name),
                                description: Text::default(),
                            })
                            .collect();
                        if matches!(self.state, State::MainMenu) {
                            self.main_menu.intro = tfl.has_intro();
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "session: failed to switch TFL external plugin");
                    return false;
                }
            }
        }
        if self.tfl_data[1] != checksum {
            self.tfl_data[1] = checksum;
            self.net_push(NetRequest::SwitchTflPlugin(checksum));
            self.recompute_metaserver_compatibility();
        }
        true
    }

    fn build_options_mapsets(
        &self,
    ) -> (
        Vec<crate::net::NetMapset>,
        Vec<crate::net::NetMapset>,
        Vec<crate::net::NetMapset>,
    ) {
        let installed = self.effective_installed_plugins();
        let mut mapsets = net_mapsets(
            &self.catalog.net_mapsets,
            &installed,
            ENTRY_NET_MASK,
            &self.catalog.net_max_teams,
        );
        if self.game_kind == GameKind::Tfl {
            let tfl_plugins = self.tfl_plugin_entries();
            if !tfl_plugins.is_empty() {
                if let Some(first) = mapsets.first_mut() {
                    first.plugins = tfl_plugins;
                } else {
                    mapsets.push(crate::net::NetMapset {
                        name: Text(b"Myth: The Fallen Lords".to_vec()),
                        plugin_names: Vec::new(),
                        plugins: tfl_plugins,
                        maps: Vec::new(),
                    });
                }
            }
        }
        let (cooperative_mapsets, cooperative_all_mapsets) =
            match (self.tfl.as_deref(), self.m3.as_deref()) {
                (Some(tfl), _) => (
                    vec![crate::tfl::coop_mapset(&tfl.archive, &tfl.prefs, false)],
                    vec![crate::tfl::coop_mapset(&tfl.archive, &tfl.prefs, true)],
                ),
                (_, Some(m3)) => (vec![m3.coop_mapset()], Vec::new()),
                (None, None) => (
                    net_mapsets(
                        &self.catalog.campaigns,
                        &installed,
                        crate::rules::ENTRY_SOLO,
                        &self.catalog.net_max_teams,
                    ),
                    Vec::new(),
                ),
            };
        (mapsets, cooperative_mapsets, cooperative_all_mapsets)
    }

    fn net_push(&mut self, request: NetRequest) {
        self.requests.push(Request::Net(request));
    }

    pub(super) fn net_act(&mut self, action: Action) -> Option<Action> {
        if matches!(self.state, State::MainMenu) && action == Action::Multiplayer {
            if let Some(server) = self.direct_server().filter(|_| self.main_menu.multiplayer) {
                self.join_direct(server, Text::default());
            } else if self.main_menu.multiplayer {
                self.state = State::Net(self.net_player());
            } else {
                tracing::debug!("session: no networking here");
            }
            return None;
        }
        if matches!(self.state, State::MainMenu)
            && let Action::JoinByAddress { address, password } = &action
        {
            if let Some(server) = self.direct_server().filter(|s| s == address) {
                self.join_direct(server, password.clone());
            } else if !address.0.is_empty() {
                self.join_by_address(address.clone(), password.clone());
            }
            return None;
        }
        if self.net.is_some()
            && matches!(
                self.state,
                State::Playing(Some(super::OpenOverlay::Paused(_)))
            )
            && action == Action::QuitToMenu
        {
            self.net_push(NetRequest::Leave);
            self.requests.push(Request::DropGame);
            self.leave_net_game();
            if !self.finish_net_game_return() {
                self.state = State::MainMenu;
            }
            return None;
        }
        if let State::Playing(overlay @ Some(super::OpenOverlay::UnitTrading(_))) = &mut self.state
        {
            let Some(super::OpenOverlay::UnitTrading(trading)) = overlay.as_mut() else {
                return Some(action);
            };
            match action {
                Action::SetTradeCounts(counts) => {
                    if counts.len() == trading.counts.len() {
                        trading.counts = counts;
                    }
                }
                Action::Ok => {
                    let counts = std::mem::take(&mut trading.counts);
                    *overlay = None;
                    self.net_push(NetRequest::TradeUnits(counts));
                }
                Action::Cancel => *overlay = None,
                action => return Some(action),
            }
            return None;
        }
        if self.net.is_some() && matches!(self.state, State::Postgame(_)) {
            return self.net_epilogue_act(action);
        }
        let direct = self.networking.as_ref().is_some_and(|n| n.server.is_some());
        let direct_player_ok = matches!(self.game_kind, GameKind::Tfl | GameKind::Myth3);
        let State::Net(state) = &mut self.state else {
            return Some(action);
        };
        match (state, action) {
            (NetState::Player(_) | NetState::Protocol(..), action) => {
                self.net_player_act(action, direct_player_ok);
            }
            (NetState::HostOrJoin(_), action) => self.net_host_or_join_act(action),
            (NetState::Joining(..), Action::Cancel) => {
                self.join_failed(JoinFailure::Cancelled, Text::default());
            }
            (NetState::JoinFailed(_), Action::Ok) if direct => {
                if !self.finish_net_game_return() {
                    self.state = State::MainMenu;
                }
            }
            (NetState::JoinFailed(_), Action::Ok) => {
                if !self.finish_net_game_return() {
                    self.state = State::Net(self.host_or_join());
                }
            }
            (NetState::MissingPlugins(missing), Action::Ok) if missing.is_empty() => {
                tracing::info!("session: the game's plugins are all here now");
                self.state = State::Net(NetState::Lobby);
                self.describe_net_game();
                self.check_lobby_plugins();
            }
            (NetState::MissingPlugins(_), Action::ReloadPlugins) => {
                self.net_push(NetRequest::ReloadPlugins);
            }
            (NetState::MissingPlugins(missing), Action::FindMissingPlugins) => {
                let specs: Vec<_> = missing
                    .iter()
                    .map(crate::plugin_fetch::MissingPluginSpec::from_net_plugin)
                    .collect();
                self.begin_plugin_resolve(
                    crate::plugin_fetch::PluginFetchSource::NetLobby,
                    specs,
                    true,
                );
            }
            (NetState::Downloading(_), Action::Cancel) => {
                tracing::info!("session: the download was cancelled");
                self.net_push(NetRequest::CancelDownload);
                self.net_push(NetRequest::Leave);
                self.leave_net_game();
                if !self.finish_net_game_return() {
                    self.state = State::MainMenu;
                }
            }
            (NetState::MissingPlugins(_) | NetState::LobbyFailed(_), Action::Ok) => {
                self.net_push(NetRequest::Leave);
                self.leave_net_game();
                if !self.finish_net_game_return() {
                    self.state = State::MainMenu;
                }
            }

            (NetState::Lobby | NetState::GameOptions(_), Action::ChatCommand(command)) => {
                self.chat_command(command);
            }
            (NetState::Postgame(p), Action::ChatCommand(command)) if p.can_chat => {
                self.chat_command(command);
            }
            (NetState::Lobby | NetState::GameOptions(_), Action::LobbyChat(text)) => {
                self.net_push(NetRequest::Chat(text));
            }
            (NetState::Postgame(p), Action::LobbyChat(text)) if p.can_chat => {
                self.net_push(NetRequest::Chat(text));
            }
            (NetState::Postgame(p), Action::LobbyChatTo(to, text)) if p.can_chat => {
                self.send_lobby_chat_to(to, text);
            }
            (NetState::Lobby | NetState::GameOptions(_), Action::LobbyChatTo(to, text)) => {
                self.send_lobby_chat_to(to, text);
            }
            (NetState::Lobby, action) => self.lobby_act(action),
            (NetState::GameOptions(_), action) => self.net_game_options_act(action),
            (NetState::Postgame(_), action) => self.net_postgame_act(action),

            (NetState::Notice(_), Action::Ok) => self.state = State::MainMenu,
            (NetState::EndBarrier, Action::Cancel) => {
                tracing::info!("session: the end barrier given up");
                self.end_barrier_done();
            }

            (state, action) => {
                tracing::debug!(?action, screen = name(state), "session: ignored");
            }
        }
        None
    }

    fn send_lobby_chat_to(&mut self, to: ChatTo, text: Text) {
        if to == ChatTo::All {
            self.net_push(NetRequest::Chat(text));
        } else {
            self.requests.push(Request::NetChatTo(to, text));
        }
    }

    fn net_player_act(&mut self, action: Action, tfl: bool) {
        let State::Net(state) = &mut self.state else {
            return;
        };
        match (state, action) {
            (
                NetState::Player(p) | NetState::Protocol(_, p),
                Action::SetNetPlayer {
                    name,
                    team,
                    icon,
                    colors,
                },
            ) => {
                p.name = name;
                p.team = team;
                p.icon = icon;
                p.colors = colors;
            }
            (NetState::Player(p), Action::ChooseOther) => {
                let player = p.clone();
                self.state = State::Net(NetState::Protocol(
                    NetProtocol {
                        protocols: vec![Protocol::TcpIp],
                        selected: Protocol::TcpIp,
                    },
                    player,
                ));
            }
            (NetState::Protocol(_, p), Action::ChooseMetaserver) if p.metaserver => {
                let player = p.clone();
                self.state = State::Net(NetState::Player(player));
            }
            (NetState::Player(_), Action::Cancel) => {
                self.set_metaserver_startup_target(None);
                self.state = State::MainMenu;
            }
            (NetState::Player(p), Action::Ok) if tfl => {
                let p = p.clone();
                self.keep_net_player(&p);
            }
            (NetState::Protocol(_, p), Action::Ok) => {
                let p = p.clone();
                self.keep_net_player(&p);
            }
            (NetState::Protocol(..), Action::Cancel) => {
                self.set_metaserver_startup_target(None);
                self.state = State::MainMenu;
            }
            (state, action) => {
                tracing::debug!(?action, screen = name(state), "session: ignored");
            }
        }
    }

    fn net_host_or_join_act(&mut self, action: Action) {
        let State::Net(NetState::HostOrJoin(h)) = &mut self.state else {
            return;
        };
        match action {
            Action::Ok if h.host_failed.is_some() => {
                h.host_failed = None;
            }
            Action::Cancel if h.hosting => {
                h.hosting = false;
                self.net = None;
                self.net_push(NetRequest::Leave);
                self.finish_net_game_return();
            }
            action if h.hosting || h.host_failed.is_some() => {
                tracing::debug!(?action, "session: waiting for the host's game");
            }
            Action::JoinByAddress { address, password } if !address.0.is_empty() => {
                self.join_by_address(address, password);
            }
            Action::JoinLanGame { address, password } => self.join_lan_game(address, password),
            Action::HostGame {
                name,
                password,
                port,
            } => self.host_game(name, password, port),
            Action::Cancel => self.state = State::Net(self.net_player()),
            action => tracing::debug!(?action, screen = "host or join", "session: ignored"),
        }
    }

    fn net_game_options_act(&mut self, action: Action) {
        let State::Net(NetState::GameOptions(o)) = &mut self.state else {
            return;
        };
        if o.picker.is_some() {
            self.net_picker_act(action);
            return;
        }
        match action {
            Action::LoadNetSave
                if o.description.parameters.options & game_options::COOPERATIVE != 0 =>
            {
                o.picker = Some(Box::default());
                self.requests.push(Request::ListSaves);
            }
            Action::ClearNetSave => {
                o.saved_game = None;
                o.description.parameters.flags &= !1;
            }
            Action::SetGameOptions(mut description) => {
                if self.game_kind == GameKind::Myth3 {
                    description.parameters.plugin_count = description.plugins.0.len() as u16;
                }
                if o.description != *description {
                    o.description = *description;
                    let game = film_game(&o.description);
                    self.requests.push(Request::DescribeNetGame(Box::new(game)));
                }
            }
            Action::SelectTflPlugin(checksum) if self.game_kind == GameKind::Tfl => {
                if self.switch_tfl_plugin(checksum) {
                    let (mapsets, cooperative_mapsets, cooperative_all_mapsets) =
                        self.build_options_mapsets();
                    if let State::Net(NetState::GameOptions(o)) = &mut self.state {
                        o.mapsets = mapsets;
                        o.cooperative_mapsets = cooperative_mapsets;
                        o.cooperative_all_mapsets = cooperative_all_mapsets;
                        o.description.field_230 = checksum;
                        let solo =
                            o.description.parameters.options & game_options::COOPERATIVE != 0;
                        let maps = if solo {
                            o.cooperative_mapsets
                                .first()
                                .map_or(&[][..], |m| m.maps.as_slice())
                        } else {
                            o.mapsets.first().map_or(&[][..], |m| m.maps.as_slice())
                        };
                        let current = FourCC(o.description.parameters.mesh);
                        let valid_current = maps.iter().any(|m| m.mesh == current)
                            || (solo
                                && o.cooperative_all_mapsets
                                    .first()
                                    .is_some_and(|m| m.maps.iter().any(|map| map.mesh == current)));
                        if !valid_current && let Some(first) = maps.first() {
                            o.description.parameters.mesh = first.mesh.0;
                            o.description.map_name = first.name.0.clone();
                        }
                        let game = film_game(&o.description);
                        self.requests.push(Request::DescribeNetGame(Box::new(game)));
                    }
                }
            }
            Action::SetGamePassword(password) => {
                if self.game_kind == GameKind::Myth3 {
                    if password.0.is_empty() {
                        o.description.flags &= !FLAG_PASSWORD;
                    } else {
                        o.description.flags |= FLAG_PASSWORD;
                    }
                }
                o.password = password;
            }
            Action::Ok => {
                let description = o.description.clone();
                let password = o.password.clone();
                let saved_game = o.saved_game.clone();
                if let Some(net) = &mut self.net {
                    let path = saved_game.as_ref().map(|s| s.path.clone());
                    if net.saved_game.is_some() || path.is_some() {
                        self.requests.push(Request::Net(NetRequest::NetSave(path)));
                    }
                    net.saved_game = saved_game;
                    net.password = password.clone();
                    self.requests
                        .push(Request::Net(NetRequest::Password(password)));
                    net.lobby.description = description.clone();
                    net.lobby.refresh();
                    let description = net.lobby.description.clone();
                    self.net_push(NetRequest::Options(Box::new(description)));
                }
                self.describe_net_game();
                self.sync_metaserver_hosted_game();
                self.state = State::Net(NetState::Lobby);
            }
            Action::Cancel => {
                if self.game_kind == GameKind::Tfl
                    && let Some(lobby_plugin) =
                        self.net.as_ref().map(|n| n.lobby.description.field_230)
                    && self.tfl_data[1] != lobby_plugin
                {
                    self.switch_tfl_plugin(lobby_plugin);
                }
                self.state = State::Net(NetState::Lobby);
            }
            action => tracing::debug!(?action, screen = "game options", "session: ignored"),
        }
    }

    fn net_postgame_act(&mut self, action: Action) {
        let disconnected = self.net.as_ref().is_some_and(|n| n.disconnected);
        let State::Net(NetState::Postgame(p)) = &self.state else {
            return;
        };
        let can_restart = p.can_restart;
        match action {
            Action::SaveReplay { name } => {
                let mut film = NETGAME_FILM_PREFIX.to_vec();
                film.extend_from_slice(&name.0);
                self.requests.push(Request::SaveFilm { name: Text(film) });
            }
            Action::RestartNetGame if can_restart => {
                self.net_push(NetRequest::Restart);
            }
            Action::Ok if disconnected => {
                self.leave_net_game();
                if !self.finish_net_game_return() {
                    self.state = State::MainMenu;
                }
            }
            Action::Ok => {
                self.state = State::Net(NetState::Lobby);
                if let (Some(ms), Some(net)) = (&mut self.metaserver, &self.net) {
                    ms.on_return_to_lobby_after_game(&net.lobby.description, net.lobby.locked);
                }
            }
            Action::Leave => {
                self.net_push(NetRequest::Leave);
                self.leave_net_game();
                if !self.finish_net_game_return() {
                    self.state = State::MainMenu;
                }
            }
            action => tracing::debug!(?action, screen = "net postgame", "session: ignored"),
        }
    }

    fn net_picker_act(&mut self, action: Action) {
        let asking = self
            .saved_games_mut()
            .is_some_and(|s| s.delete_save.is_some());
        match action {
            Action::ConfirmDeleteSave if asking => self.delete_save(),
            Action::Cancel if asking => {
                if let Some(s) = self.saved_games_mut() {
                    s.delete_save = None;
                }
            }
            _ if asking => tracing::debug!("session: Delete's question is open"),
            Action::DeleteSave => self.ask_delete_save(),
            Action::ChooseSave(row) => self.choose_save(Some(row)),
            Action::OpenSave => {
                let chosen = self
                    .saved_games_mut()
                    .filter(|s| s.can_open)
                    .and_then(|s| s.selected)
                    .and_then(|row| self.saves.saves.get(row))
                    .cloned();
                let none = self.saved_games_mut().is_some_and(|s| s.selected.is_none());
                if let State::Net(NetState::GameOptions(o)) = &mut self.state {
                    if let Some(save) = chosen {
                        o.description =
                            crate::net::description_from_save(&o.description, &save.game);
                        o.saved_game = Some(crate::net::NetSavedGame {
                            name: save.name.clone(),
                            snapshot: save.snapshot.clone(),
                            path: save.path.clone(),
                        });
                        o.picker = None;
                        let game = film_game(&o.description);
                        self.requests.push(Request::DescribeNetGame(Box::new(game)));
                    } else if none {
                        o.picker = None;
                    }
                }
            }
            Action::Cancel => {
                if let State::Net(NetState::GameOptions(o)) = &mut self.state {
                    o.picker = None;
                }
            }
            action => tracing::debug!(?action, "session: Continue Saved Game is open over !ngp"),
        }
    }

    fn describe_net_game(&mut self) {
        if let Some(net) = &self.net {
            let game = film_game(&net.lobby.description);
            self.requests.push(Request::DescribeNetGame(Box::new(game)));
        }
    }

    fn lobby_act(&mut self, action: Action) {
        let Some(net) = &mut self.net else {
            return;
        };
        let lobby = &mut net.lobby;
        match action {
            Action::SetReady(ready) => {
                let id = lobby.local_id;
                if let Some(mut me) = lobby.player(id).cloned() {
                    me.ready = u32::from(ready);
                    lobby.set_player(me);
                }
                self.net_push(NetRequest::Ready(ready));
            }
            Action::OpenOptions if may_change_options(lobby) => {
                let description = lobby.description.clone();
                let password = net.password.clone();
                let details = lobby.details.clone();
                let saved_game = net.saved_game.clone();
                let (mapsets, cooperative_mapsets, cooperative_all_mapsets) =
                    self.build_options_mapsets();
                let options = GameOptions {
                    description,
                    password,
                    mapsets,
                    cooperative_mapsets,
                    cooperative_all_mapsets,
                    difficulties: self.catalog.difficulties.clone(),
                    details,
                    saved_game,
                    picker: None,
                };
                self.state = State::Net(NetState::GameOptions(Box::new(options)));
            }
            Action::StartNetGame if lobby.can_start => self.start_net_game(),
            Action::Kick(id) if may_kick(lobby, id) => {
                if lobby.host {
                    let lowered = mandrake_net::lobby::boot_unready(
                        &lobby.net_players(),
                        lobby.local_id as u16,
                        id,
                    );
                    for p in lobby.players.iter_mut() {
                        if lowered.iter().any(|&l| i32::from(l) == p.net_id) {
                            p.ready = 0;
                        }
                    }
                }
                lobby.remove_player(id);
                self.net_push(NetRequest::Kick(id));
                self.sync_metaserver_hosted_game();
            }
            Action::TeamButton(chosen) => self.net_push(NetRequest::TeamButton(chosen)),
            Action::TeamKick(id) => {
                if let Ok(id) = u16::try_from(id) {
                    self.net_push(NetRequest::TeamKick(id));
                }
            }
            Action::TeamLock => self.net_push(NetRequest::TeamLock),
            Action::Lock(locked) if may_change_options(lobby) => {
                lobby.locked = locked;
                self.net_push(NetRequest::Lock(locked));
                self.sync_metaserver_hosted_game();
            }
            Action::Leave => {
                self.net_push(NetRequest::Leave);
                self.leave_net_game();
                if !self.finish_net_game_return() {
                    self.state = State::MainMenu;
                }
            }
            action => tracing::debug!(?action, "session: not in this lobby"),
        }
    }

    fn join_by_address(&mut self, address: Text, password: Text) {
        let settings = self.net_settings_mut();
        if settings.address != address {
            settings.address = address.clone();
            let settings = settings.clone();
            self.requests.push(Request::SaveNetPlayer(settings));
        }
        self.join(address, password);
    }

    fn join_lan_game(&mut self, address: Text, password: Text) {
        self.join(address, password);
    }

    fn direct_server(&self) -> Option<Text> {
        self.networking.as_ref().and_then(|n| n.server.clone())
    }

    fn join_direct(&mut self, server: Text, password: Text) {
        tracing::info!(
            server = %String::from_utf8_lossy(&server.0),
            "session: joining the site's server"
        );
        self.join(server, password);
        if let State::Net(NetState::Joining(joining, _)) = &mut self.state {
            joining.direct = true;
        }
    }

    fn our_player_data(&self) -> PlayerData {
        let mut p = self.net_settings().player_data();
        if self.game_kind == GameKind::Tfl {
            p.version = mandrake_net::player_data::TFL_PLAYER_VERSION;
        }
        if let Some(ms) = self
            .metaserver
            .as_ref()
            .filter(|m| m.active_game_is_metaserver())
        {
            p.metaserver = 1;
            p.metaserver_id = ms.user_id() as i32;
            if let Some(canonical) = ms.canonical_appearance() {
                p.appearance = canonical;
            }
            p.appearance.rank = ms.rank_icon();
        }
        p
    }

    fn join(&mut self, address: Text, password: Text) {
        let settings = self.net_settings();
        self.net_push(NetRequest::Join {
            address: address.clone(),
            request: Box::new(JoinRequest {
                name: settings.name_text().0,
                password: password.0,
                player: self.our_player_data(),
            }),
        });
        self.state = State::Net(NetState::Joining(
            Joining {
                address,
                id: None,
                direct: false,
            },
            Box::default(),
        ));
    }

    fn build_host_description(&self, name: &Text, password: &Text) -> GameDescription {
        match self.game_kind {
            GameKind::Myth2 => {
                let foundation = self
                    .networking
                    .as_ref()
                    .map_or(0, |n| n.foundation_checksum);
                let mut description = host_description(name, password, foundation);
                let (mapsets, _, _) = self.build_options_mapsets();
                if let Some(map) = mapsets
                    .iter()
                    .flat_map(|m| &m.maps)
                    .find(|m| m.mesh.0 == description.parameters.mesh)
                {
                    description.map_name = map.name.0.clone();
                }
                description
            }
            GameKind::Tfl => tfl_host_description(name, password, self.tfl_data),
            GameKind::Myth3 => {
                let default_map = self.default_m3_mp_map();
                let default_ref = default_map
                    .as_ref()
                    .map(|(mesh, map_name)| (*mesh, map_name.as_slice()));
                m3_host_description(
                    name,
                    password,
                    self.m3_foundation_checksum(),
                    default_ref,
                    PluginList::default(),
                )
            }
        }
    }

    fn host_metaserver_game(&mut self, name: Text, password: Text, port: u16, room_id: i16) {
        let settings = self.net_settings_mut();
        if settings.port != port {
            settings.port = port;
            let settings = settings.clone();
            self.requests.push(Request::SaveNetPlayer(settings));
        }
        let mut description = self.build_host_description(&name, &password);
        description.parameters.field_28 = room_id as u16;
        let mut me = self.our_player_data();
        me.net_id = crate::net::HOST_ID;
        let mut lobby = Lobby {
            host: true,
            owner: false,
            local_id: crate::net::HOST_ID,
            players: vec![me.clone()],
            description: description.clone(),
            chat: crate::net::BackLog::default(),
            locked: false,
            can_start: false,
            host_controls: false,
            details: None,
        };
        lobby.refresh();
        self.net = Some(NetGame::new(lobby, password.clone(), None));
        self.net_push(NetRequest::Host {
            port,
            password,
            player: Box::new(me),
            description: Box::new(description),
        });
        self.describe_net_game();
        let mut hoj = match self.host_or_join() {
            NetState::HostOrJoin(h) => h,
            _ => unreachable!(),
        };
        hoj.hosting = true;
        hoj.port = port;
        self.state = State::Net(NetState::HostOrJoin(hoj));
    }

    fn m3_foundation_checksum(&self) -> u32 {
        self.m3_foundation_checksum
            .or_else(|| {
                self.networking
                    .as_ref()
                    .map(|n| n.foundation_checksum)
                    .filter(|&c| c != 0)
            })
            .or_else(|| {
                self.m3
                    .as_deref()
                    .map(crate::m3::M3Game::foundation_checksum)
            })
            .unwrap_or(0)
    }

    fn default_m3_mp_map(&self) -> Option<(FourCC, Vec<u8>)> {
        if let Some(base) = self.catalog.net_mapsets.first() {
            if let Some(entry) = base
                .entries
                .iter()
                .find(|e| e.mesh == crate::m3::M3_DEFAULT_MP_MESH)
            {
                return Some((entry.mesh, entry.name.0.clone()));
            }
            if let Some(entry) = base.entries.iter().find(|e| e.flags & ENTRY_NET_MASK != 0) {
                return Some((entry.mesh, entry.name.0.clone()));
            }
        }
        self.m3
            .as_deref()
            .and_then(crate::m3::M3Game::default_mp_level)
            .map(|l| (l.id, l.name))
    }

    fn host_game(&mut self, name: Text, password: Text, port: u16) {
        let settings = self.net_settings_mut();
        if settings.port != port {
            settings.port = port;
            let settings = settings.clone();
            self.requests.push(Request::SaveNetPlayer(settings));
        }
        let description = self.build_host_description(&name, &password);
        let mut me = self.our_player_data();
        me.net_id = crate::net::HOST_ID;
        let mut lobby = Lobby {
            host: true,
            owner: false,
            local_id: crate::net::HOST_ID,
            players: vec![me.clone()],
            description: description.clone(),
            chat: crate::net::BackLog::default(),
            locked: false,
            can_start: false,
            host_controls: false,
            details: None,
        };
        lobby.refresh();
        self.net = Some(NetGame::new(lobby, password.clone(), None));
        self.net_push(NetRequest::Host {
            port,
            password,
            player: Box::new(me),
            description: Box::new(description),
        });
        self.describe_net_game();
        if let State::Net(NetState::HostOrJoin(h)) = &mut self.state {
            h.hosting = true;
            h.port = port;
        }
    }

    fn join_failed(&mut self, reason: JoinFailure, text: Text) {
        tracing::info!(?reason, "session: the join failed");
        self.net_push(NetRequest::Leave);
        self.leave_net_game();
        if self.active_game_is_metaserver() {
            let message = metaserver_join_failure_message(&reason, &text);
            if let Some(ms) = &mut self.metaserver {
                ms.on_join_failed(message);
            }
            self.state = State::MainMenu;
            return;
        }
        self.state = State::Net(NetState::JoinFailed(JoinFailed { reason, text }));
    }

    fn installed_plugins(&self) -> &[Plugin] {
        self.networking
            .as_ref()
            .map_or(&self.refreshed_installed_plugins, |n| n.plugins.as_slice())
    }

    pub(super) fn net_plugins_refreshed(&mut self, plugins: Vec<Plugin>) {
        self.checked_missing_plugins.clear();
        if let Some(networking) = &mut self.networking {
            networking.plugins = plugins;
        }
        let installed = self.effective_installed_plugins();
        match &mut self.state {
            State::Net(NetState::MissingPlugins(missing)) => {
                if let Some(net) = &self.net {
                    *missing = missing_plugins(&net.lobby.description, &installed);
                }
            }
            State::Net(NetState::GameOptions(_)) => {
                self.refresh_open_game_options_mapsets();
            }
            _ => {}
        }
        self.recompute_metaserver_compatibility();
    }

    pub(super) fn refresh_open_game_options_mapsets(&mut self) {
        if matches!(self.state, State::Net(NetState::GameOptions(_))) {
            let (mapsets, cooperative_mapsets, cooperative_all_mapsets) =
                self.build_options_mapsets();
            if let State::Net(NetState::GameOptions(o)) = &mut self.state {
                o.mapsets = mapsets;
                o.cooperative_mapsets = cooperative_mapsets;
                o.cooperative_all_mapsets = cooperative_all_mapsets;
            }
        }
    }

    pub(super) fn finish_net_lobby_fetch(&mut self) {
        let installed = self.effective_installed_plugins();
        let missing = self
            .net
            .as_ref()
            .map(|n| missing_plugins(&n.lobby.description, &installed))
            .unwrap_or_default();
        if missing.is_empty() && matches!(self.state, State::Net(NetState::MissingPlugins(_))) {
            self.checked_missing_plugins.clear();
            self.resume_net_lobby_after_fetch();
        } else if let State::Net(NetState::MissingPlugins(cur)) = &mut self.state {
            *cur = missing;
            self.plugin_fetch = Some(crate::plugin_fetch::PluginFetchModal::Notice {
                message: crate::text::Text(
                    b"Installed plugin(s), but the lobby still requires additional missing plugins.".to_vec(),
                ),
            });
        }
    }

    pub(super) fn resume_net_lobby_after_fetch(&mut self) {
        self.state = State::Net(NetState::Lobby);
        self.describe_net_game();
        self.check_lobby_plugins();
    }

    pub(super) fn effective_installed_plugins(&self) -> Vec<Plugin> {
        let mut plugins = self.installed_plugins().to_vec();
        if self.m3_in_m2_enabled {
            plugins.extend(self.catalog.m3_virtual_plugins.iter().cloned());
        }
        plugins
    }

    fn check_lobby_plugins(&mut self) {
        let Some(net) = &self.net else { return };
        if net.lobby.host || !matches!(self.state, State::Net(NetState::Lobby)) {
            return;
        }
        if self.game_kind == GameKind::Myth2
            && let Err(refusal) = crate::m3_in_m2::check_m3_net_plugins(
                &net.lobby.description.plugins.0,
                self.m3_in_m2_enabled,
                self.m3_in_m2_catalog.as_ref(),
            )
        {
            let can_try_download = matches!(
                refusal,
                crate::m3_in_m2::M3VirtualRefusal::MissingPlugin { .. }
            ) && self.networking.as_ref().is_some_and(|n| n.allow_downloads)
                && net.download_url.is_some();
            if can_try_download {
                let installed = self.effective_installed_plugins();
                let missing = missing_plugins(&net.lobby.description, &installed);
                if !missing.is_empty() && net.download_tried != missing {
                    self.missing_or_download(missing);
                    return;
                }
            }
            tracing::info!(?refusal, "session: Myth III mapset check failed in lobby");
            self.state = State::Net(NetState::LobbyFailed(JoinFailed {
                reason: JoinFailure::InvalidGame,
                text: refusal.join_notice(),
            }));
            return;
        }
        let installed = self.effective_installed_plugins();
        let Some(net) = &self.net else { return };
        let description = &net.lobby.description;
        let missing = missing_plugins(description, &installed);
        if !missing.is_empty() {
            tracing::info!(
                count = missing.len(),
                "session: the game's plugins are missing"
            );
            self.missing_or_download(missing);
        } else if self.game_kind == GameKind::Myth2 && !description_valid(description) {
            let text = invalid_game_text(description, &installed);
            tracing::info!("session: the game's version doesn't match");
            self.state = State::Net(NetState::LobbyFailed(JoinFailed {
                reason: JoinFailure::InvalidGame,
                text,
            }));
        }
    }

    fn missing_or_download(&mut self, missing: Vec<Plugin>) {
        let allowed = self.networking.as_ref().is_some_and(|n| n.allow_downloads);
        let has_unsafe_target = missing.iter().any(|p| {
            p.checksum == 0
                || p.checksum == u32::MAX
                || (!crate::m3_in_m2::is_m3_virtual_net_plugin(p) && {
                    let decoded = mandrake_rec::mac_roman::decode(
                        mandrake_net::player_data::until_nul(&p.name),
                    );
                    mandrake_common::plugin_registry::sanitize_peer_plugin_filename(&decoded)
                        .is_err()
                })
        });
        let url = match &mut self.net {
            Some(net) if allowed && !has_unsafe_target && net.download_tried != missing => net
                .download_url
                .clone()
                .filter(|u| {
                    mandrake_common::plugin_registry::is_plausible_server_downloads_base(&u.0)
                })
                .inspect(|_| {
                    net.download_tried = missing.clone();
                }),
            _ => None,
        };
        match url {
            Some(url) => {
                tracing::info!(
                    count = missing.len(),
                    url = %String::from_utf8_lossy(&url.0),
                    "session: downloading the game's plugins from our server"
                );
                self.net_push(NetRequest::DownloadPlugins {
                    url,
                    plugins: missing.clone(),
                });
                self.state = State::Net(NetState::Downloading(PluginDownload {
                    plugins: missing,
                    progress: Default::default(),
                }));
            }
            None => {
                let specs: Vec<_> = missing
                    .iter()
                    .map(crate::plugin_fetch::MissingPluginSpec::from_net_plugin)
                    .collect();
                self.state = State::Net(NetState::MissingPlugins(missing));
                if self.plugin_auto_fetch
                    && self.game_kind == GameKind::Myth2
                    && self.plugin_fetch.is_none()
                    && !specs.is_empty()
                    && self.checked_missing_plugins != specs
                {
                    self.checked_missing_plugins = specs.clone();
                    self.begin_plugin_resolve(
                        crate::plugin_fetch::PluginFetchSource::NetLobby,
                        specs,
                        false,
                    );
                }
            }
        }
    }

    fn try_enter_lobby(&mut self) {
        let State::Net(NetState::Joining(joining, wait)) = &mut self.state else {
            return;
        };
        let Some(id) = joining.id else {
            return;
        };
        let Some(description) = wait.description.take() else {
            return;
        };
        let mut players = std::mem::take(&mut wait.players);
        let owner = wait.owner;
        let download_url = wait.downloads.take();
        if let Err(InvalidGame::OtherGame(theirs)) =
            mandrake_net::lobby::check_as_with_checksum(self.game_kind, &description, None)
        {
            self.join_failed(JoinFailure::InvalidGame, other_game_text(theirs));
            return;
        }
        if self.game_kind == GameKind::Tfl {
            let host_archive = mandrake_net::tfl::archive_checksum(&description);
            if host_archive != self.tfl_data[0] {
                self.join_failed(
                    JoinFailure::InvalidGame,
                    tfl_data_text(mandrake_net::tfl::DataMismatch::Archive {
                        host: host_archive,
                        ours: self.tfl_data[0],
                    }),
                );
                return;
            }
            if description.field_230 != self.tfl_data[1]
                && !self.switch_tfl_plugin(description.field_230)
            {
                self.join_failed(
                    JoinFailure::InvalidGame,
                    tfl_data_text(mandrake_net::tfl::DataMismatch::Plugin {
                        host: description.field_230,
                        ours: self.tfl_data[1],
                    }),
                );
                return;
            }
        }
        if self.game_kind == GameKind::Myth2
            && let Err(refusal) = crate::m3_in_m2::check_m3_net_plugins(
                &description.plugins.0,
                self.m3_in_m2_enabled,
                self.m3_in_m2_catalog.as_ref(),
            )
        {
            let downloadable = matches!(
                refusal,
                crate::m3_in_m2::M3VirtualRefusal::MissingPlugin { .. }
            ) && self.networking.as_ref().is_some_and(|n| n.allow_downloads)
                && download_url.is_some();
            if !downloadable {
                self.join_failed(JoinFailure::InvalidGame, refusal.join_notice());
                return;
            }
        }
        if self.game_kind == GameKind::Myth3
            && let Err(mismatch) =
                mandrake_net::m3::check_data(&description, self.m3_foundation_checksum())
        {
            self.join_failed(JoinFailure::InvalidGame, m3_data_text(mismatch));
            return;
        }
        if !players.iter().any(|p| p.net_id == id) {
            let mut me = self.our_player_data();
            me.net_id = id;
            players.push(me);
        }
        let mut lobby = Lobby {
            host: false,
            owner,
            local_id: id,
            players,
            description,
            chat: crate::net::BackLog::default(),
            locked: false,
            can_start: false,
            host_controls: false,
            details: None,
        };
        lobby.refresh();
        self.net = Some(NetGame::new(lobby, Text::default(), download_url));
        self.state = State::Net(NetState::Lobby);
        self.describe_net_game();
        self.check_lobby_plugins();
    }

    fn start_net_load(&mut self) {
        self.start_net_load_from(None);
    }

    fn start_net_load_from(&mut self, midgame: Option<Vec<u8>>) {
        let Some(net) = &mut self.net else {
            return;
        };
        let lobby = &net.lobby;
        let players: Vec<PlayerData> = lobby
            .players
            .iter()
            .map(|p| PlayerData {
                ready: 1,
                ..p.clone()
            })
            .collect();
        let kind = GameKind::of(&lobby.description);
        let built = match (kind, &midgame) {
            (GameKind::Myth2, Some(start)) => Ok((
                mandrake_net::game_description::midgame_new_game_data(
                    &lobby.description,
                    start,
                    &lobby.players,
                ),
                None,
                None,
            )),
            (GameKind::Myth2, None) => new_game_data(&lobby.description, &players, lobby.local_id)
                .map(|data| (data, None, None)),
            (GameKind::Tfl, _) => {
                mandrake_net::tfl::new_game(&lobby.description, &players, lobby.local_id).map(
                    |tfl| {
                        (
                            mandrake_rec::writer::NewGameData(Vec::new()),
                            Some(tfl),
                            None,
                        )
                    },
                )
            }
            (GameKind::Myth3, _) => {
                mandrake_net::m3::new_game(&lobby.description, &players, lobby.local_id).map(|m3| {
                    (
                        mandrake_rec::writer::NewGameData(Vec::new()),
                        None,
                        Some(Box::new(m3)),
                    )
                })
            }
        };
        let (new_game_data, tfl, m3) = match built {
            Ok(built) => built,
            Err(error) => {
                tracing::error!(?error, "session: no new-game data for the network game");
                return;
            }
        };
        let parameters = &lobby.description.parameters;
        let mesh = FourCC(parameters.mesh);
        let difficulty = parameters.difficulty;
        let options = parameters.options;
        let plugins = game_plugins(&lobby.description);
        let plugin_checksums: Vec<i32> = lobby
            .description
            .plugins
            .0
            .iter()
            .rev()
            .map(|p| p.checksum as i32)
            .collect();
        let player_metaserver_ids: Vec<u32> = lobby
            .players
            .iter()
            .filter(|p| p.metaserver != 0 && p.metaserver_id >= 0)
            .map(|p| p.metaserver_id as u32)
            .collect();
        let meta_desc = lobby.description.clone();
        let meta_locked = lobby.locked;
        let start = NetGameStart {
            new_game_data,
            local_id: lobby.local_id,
            host: lobby.host,
            kind,
            tfl,
            m3,
        };
        let restarted = net.forced_end == FORCED_RESTART;
        net.loaded = false;
        net.end_synced = false;
        net.host_lost = false;
        net.barrier_waiting = None;
        net.forced_end = 0;
        net.game_over = false;
        net.save_allowed = false;
        net.restoring = None;
        net.start_heard = false;
        net.next_map = None;
        net.next_map_name = None;
        net.end_code = 0;
        let plugin_checksum = self.plugin_checksum_for_mesh(mesh, plugin_checksums, &plugins);
        self.game = GameSetup {
            mesh: Some(mesh),
            plugin_checksum,
            difficulty,
            plugins,
            film: None,
            restore: false,
            start: LevelStart::NewGame,
            net: Some(start.clone()),
        };
        let load = GameStart {
            start: LevelStart::NewGame,
            mesh,
            difficulty,
            plugins: self.game.plugins.clone(),
            veterans: Vec::new(),
            reset_rankings: false,
            film: None,
            restore: false,
            net: Some(start),
        };
        if let Some(ms) = &mut self.metaserver {
            ms.on_game_starting(&meta_desc, meta_locked, player_metaserver_ids);
        }
        if kind == GameKind::Myth2
            && options & OPTION_COOP_NARRATION == OPTION_COOP_NARRATION
            && !restarted
            && midgame.is_none()
        {
            tracing::info!("session: the network game's prologue");
            self.net_load = Some(load);
            self.enter_level();
            return;
        }
        self.requests.push(Request::LoadGame(load));
        self.state = State::Loading(Loading::default());
    }

    pub(super) fn net_game_event(&mut self, event: GameEvent) -> Option<GameEvent> {
        let event = match event {
            GameEvent::Net(event) => {
                self.net_event(event);
                return None;
            }
            event => event,
        };
        let Some(net) = &mut self.net else {
            return Some(event);
        };
        match (&self.state, event) {
            (State::Loading(_), GameEvent::Loaded) if net.host_lost => {
                net.loaded = true;
                self.endi_disconnected();
            }
            (State::Loading(_), GameEvent::Loaded) => {
                net.loaded = true;
                self.net_push(NetRequest::Loaded);
            }
            (State::Loading(_), GameEvent::LoadFailed(error)) => {
                tracing::error!(%error, "session: the network game's map didn't load");
                self.net_push(NetRequest::Leave);
                self.leave_net_game();
                if !self.finish_net_game_return() {
                    self.state = State::Net(NetState::Notice(NetNotice::LoadFailed));
                }
            }
            (State::Playing(_), GameEvent::MapOver { report, veterans }) => {
                net.end_code = report.end_code;
                net.report = report;
                net.veterans = Some(veterans);
                if !net.host_lost && self.open_net_epilogue() {
                    return None;
                }
                self.end_network_game();
            }
            (_, event) => return Some(event),
        }
        None
    }

    fn open_net_epilogue(&mut self) -> bool {
        let Some(net) = &self.net else {
            return false;
        };
        let description = &net.lobby.description;
        let p = &description.parameters;
        if GameKind::of(description) != GameKind::Myth2 || net.forced_end == FORCED_RESTART {
            return false;
        }
        if p.options & OPTION_COOP_NARRATION != OPTION_COOP_NARRATION {
            if p.options & game_options::COOPERATIVE != 0 && net.forced_end == 0 {
                self.mark_next_level_visited();
            }
            return false;
        }
        let host = net.lobby.host;
        let report = net.report.clone();
        let mesh = FourCC(p.mesh);
        let build = net
            .lobby
            .players
            .iter()
            .map(|p| p.build as i16)
            .min()
            .unwrap_or(-1);
        let gameplay = crate::films::compute_gameplay_version(p.options, p.version as i32, build);
        let old_gameplay = i32::from(gameplay) <= game_options::GAMEPLAY_1_8_4;
        let forced = net.forced_end != 0;
        let rule = crate::rules::postgame(self.level_in_game(mesh), report.end_code, false);
        let (mut choice, art) = match rule {
            crate::rules::PostgameRule::Dialog(choice) => (choice, true),
            crate::rules::PostgameRule::Undrawn(choice) => (choice, false),
            _ => return false,
        };
        let undrawn = (forced || old_gameplay || !art).then_some(choice.won);
        if !host {
            choice.exits.next = false;
            choice.exits.restart = false;
            choice.exits.skip = false;
        }
        tracing::info!(
            end_code = report.end_code,
            host,
            ?undrawn,
            "session: the network game's epilogue"
        );
        self.open_postgame(
            report,
            choice,
            Some(NetEpilogue {
                originator: host,
                waiting: false,
                undrawn,
                hidden: undrawn.is_some(),
            }),
        );
        self.net_epilogue_opened();
        true
    }

    fn mark_next_level_visited(&mut self) {
        let Some(net) = &self.net else {
            return;
        };
        if net.end_code != 1 {
            return;
        }
        let mesh = FourCC(net.lobby.description.parameters.mesh);
        let Some(level) = self.level_in_game(mesh) else {
            return;
        };
        if let Some(next) = level.next {
            let checksum = self
                .level_in_game(next)
                .map_or(level.plugin_checksum, |l| l.plugin_checksum);
            self.progress_changed |= self.progress.mark_visited(next, checksum);
        }
    }

    fn net_epilogue_act(&mut self, action: Action) -> Option<Action> {
        let State::Postgame(after) = &mut self.state else {
            return Some(action);
        };
        let Some(epilogue) = after.network.as_mut() else {
            return Some(action);
        };
        if after.screen.save_film.is_some() {
            return Some(action);
        }
        let exits = &after.screen.exits;
        let kind = match action {
            Action::NextLevel if exits.next => 2,
            Action::SkipLevel if exits.skip => 2,
            Action::RestartLevel if exits.restart => FORCED_RESTART,
            Action::QuitToMenu if epilogue.originator => 2,
            Action::QuitToMenu => {
                if epilogue.waiting {
                    return None;
                }
                tracing::info!("session: the epilogue's Quit: no next level");
                if let Some(net) = &mut self.net {
                    net.end_code = 0;
                }
                self.end_network_game();
                return None;
            }
            Action::NextLevel
            | Action::SkipLevel
            | Action::RestartLevel
            | Action::LastSavedGame => {
                tracing::debug!(?action, "session: not in this epilogue");
                return None;
            }
            action => return Some(action),
        };
        if std::mem::replace(&mut epilogue.waiting, true) {
            return None;
        }
        tracing::info!(kind, "session: the epilogue forces the network's end");
        self.net_push(NetRequest::ForceEnd(kind));
        None
    }

    pub(super) fn net_epilogue_opened(&mut self) {
        let State::Postgame(after) = &mut self.state else {
            return;
        };
        let Some(epilogue) = after.network.as_mut() else {
            return;
        };
        if self.net.as_ref().is_some_and(|n| n.forced_end != 0) {
            self.end_network_game();
            return;
        }
        match epilogue.undrawn.take() {
            Some(true) => {
                epilogue.waiting = true;
                tracing::info!("session: the epilogue's default item, Next Level: the forced end");
                self.net_push(NetRequest::ForceEnd(2));
            }
            Some(false) => {
                tracing::info!("session: the epilogue's default item: no save, it goes on");
                self.end_network_game();
            }
            None => {}
        }
    }

    fn end_network_game(&mut self) {
        let next_choice = self.net.as_ref().and_then(|net| {
            if GameKind::of(&net.lobby.description) == GameKind::Myth2
                && (1..=2).contains(&net.end_code)
            {
                let mesh = FourCC(net.lobby.description.parameters.mesh);
                let next = self
                    .level_in_game(mesh)
                    .and_then(|l| {
                        if net.end_code == 1 {
                            l.next
                        } else {
                            l.alternate
                        }
                    })
                    .filter(|&n| n != mesh)?;
                let name = self.level_in_game(next).map(|l| l.title.clone());
                Some((next, name))
            } else if GameKind::of(&net.lobby.description) == GameKind::Myth3
                && net.end_code == 1
                && net.lobby.description.parameters.options & game_options::COOPERATIVE != 0
            {
                let m3 = self.m3.as_deref()?;
                let mesh = FourCC(net.lobby.description.parameters.mesh);
                let next = crate::m3::level_header(&m3.archive, mesh)?
                    .next_mesh
                    .filter(|&n| n != mesh)?;
                let name = crate::m3::level_header(&m3.archive, next)
                    .map(|h| Text(crate::m3::level_name(&m3.archive, next, &h)));
                Some((next, name))
            } else {
                None
            }
        });
        let Some(net) = &mut self.net else {
            return;
        };
        if let Some((next, name)) = next_choice {
            tracing::info!(%next, "session: the co-op game's next level");
            net.next_map = Some(next);
            net.next_map_name = name;
        }
        if let Some(ms) = &mut self.metaserver {
            ms.on_game_map_over();
        }
        let synced = std::mem::take(&mut net.end_synced);
        let host_lost = net.host_lost;
        self.net_push(NetRequest::MapOver);
        self.state = State::Net(NetState::EndBarrier);
        if host_lost && synced {
            tracing::info!("session: the host left after the end barrier: the main menu");
            self.host_lost_in_endi();
        } else if synced || host_lost {
            self.end_barrier_done();
        }
    }

    fn take_next_map(&mut self) {
        let Some(net) = &mut self.net else {
            return;
        };
        let Some(mesh) = net.next_map.take() else {
            return;
        };
        tracing::info!(%mesh, "session: the next level");
        net.lobby.description.parameters.mesh = mesh.0;
        if let Some(name) = net.next_map_name.take() {
            net.lobby.description.map_name = name.0;
        }
        let had_save =
            net.saved_game.take().is_some() || net.lobby.description.parameters.flags & 1 != 0;
        if had_save {
            net.lobby.description.parameters.flags &= !1;
        }
        net.lobby.refresh();
        let host_description = net.lobby.host.then(|| net.lobby.description.clone());
        if let Some(description) = host_description {
            if had_save {
                self.net_push(NetRequest::NetSave(None));
            }
            self.net_push(NetRequest::Description(Box::new(description)));
        }
        self.describe_net_game();
        self.sync_metaserver_hosted_game();
    }

    fn chat_command(&mut self, command: crate::chat_commands::DotCommand) {
        use crate::chat_commands::{self as dot, DotCommand, LoadRefused};
        if command == DotCommand::Ping {
            self.show_ping = !self.show_ping;
            return;
        }
        let local = self.local_plugins();
        let Some(net) = &mut self.net else {
            return;
        };
        let options = net.lobby.description.parameters.options;
        let table = net.veterans.as_deref().unwrap_or_default();
        let lines = match &command {
            DotCommand::Vets => vec![dot::vets_line(net.lobby.host, options, table.len()).to_vec()],
            DotCommand::SaveVets(name) => {
                let request = NetRequest::SaveVeterans {
                    name: name.clone(),
                    table: mandrake_rec::writer::initializer_block(table),
                };
                self.net_push(request);
                return;
            }
            DotCommand::LoadVets(name)
                if !net.lobby.host || options & game_options::COOPERATIVE == 0 =>
            {
                vec![dot::load_line(&name.0, Err(LoadRefused::NotCoopHost))]
            }
            DotCommand::LoadVets(name) => {
                self.net_push(NetRequest::LoadVeterans { name: name.clone() });
                return;
            }
            DotCommand::Bot(line) => {
                if net.lobby.players.iter().any(crate::net::is_our_server) {
                    self.requests
                        .push(Request::NetChatTo(ChatTo::Player(0), line.clone()));
                    return;
                }
                vec![dot::BOTS_DEDICATED_ONLY.to_vec()]
            }
            command => dot::lines(command, &net.lobby, &local),
        };
        for line in lines {
            self.chat_reply(&line);
        }
        tracing::info!(?command, "session: a chat dot command");
    }

    fn chat_reply(&mut self, line: &[u8]) {
        if let Some(net) = &mut self.net {
            net.replies.push(ChatLine::notice(line));
        }
    }

    fn veterans_loaded(&mut self, name: &Text, table: Option<Vec<MonsterInitializer>>) {
        use crate::chat_commands::{self as dot, LoadRefused};

        let Some(net) = &mut self.net else {
            return;
        };
        let Some(table) = table else {
            self.chat_reply(&dot::load_line(&name.0, Err(LoadRefused::Unreadable)));
            return;
        };
        tracing::info!(veterans = table.len(), "session: .loadvets");
        net.veterans = Some(table);
        let both = game_options::VETERANS | game_options::CARRY_VETERANS;
        if net.lobby.description.parameters.options & both != both {
            net.lobby.description.parameters.options |= both;
            net.lobby.refresh();
            let description = net.lobby.description.clone();
            self.net_push(NetRequest::Description(Box::new(description)));
        }
        self.chat_reply(&dot::load_line(&name.0, Ok(())));
    }

    fn local_plugins(&self) -> Vec<crate::chat_commands::LocalPlugin> {
        let Some(networking) = &self.networking else {
            return Vec::new();
        };
        networking
            .plugins
            .iter()
            .map(|p| crate::chat_commands::LocalPlugin {
                name: p.name.clone(),
                checksum: p.checksum,
                has_levels: self.catalog.listed_plugins.contains(&(p.checksum as i32)),
            })
            .collect()
    }

    fn start_net_game(&mut self) {
        let vets = self
            .net
            .as_ref()
            .and_then(|n| n.veterans.as_deref())
            .map(mandrake_rec::writer::initializer_block);
        self.net_push(NetRequest::Start { vets });
    }

    fn end_barrier_done(&mut self) {
        let Some(net) = &mut self.net else {
            return;
        };
        if net.forced_end == FORCED_RESTART {
            tracing::info!("session: Restart: the next game starts");
            let heard = std::mem::take(&mut net.start_heard);
            let host = net.lobby.host;
            net.report = PostgameReport::default();
            self.state = State::Net(NetState::Lobby);
            self.take_next_map();
            if host {
                self.start_net_game();
            } else if heard {
                self.start_net_load();
            }
            return;
        }
        if back_log_notices(self.game_kind) {
            net.lobby.chat.push(ChatLine::notice(GAME_OVER));
        }
        self.state = State::Net(NetState::Postgame(NetPostgame {
            report: std::mem::take(&mut net.report),
            can_restart: may_change_options(&net.lobby),
            can_chat: true,
        }));
    }

    fn host_lost_in_endi(&mut self) {
        self.net_push(NetRequest::Leave);
        self.leave_net_game();
        if !self.finish_net_game_return() {
            self.state = State::MainMenu;
        }
    }

    fn endi_disconnected(&mut self) {
        tracing::info!("session: the host left in the load: endi, disconnected");
        self.net_push(NetRequest::Standings);
        self.requests.push(Request::DropGame);
        self.net_push(NetRequest::Leave);
        if let Some(net) = &mut self.net {
            net.disconnected = true;
            net.report = PostgameReport::default();
            net.latencies = net.lobby.players.iter().map(|p| (p.net_id, 0)).collect();
            if back_log_notices(self.game_kind) {
                net.lobby.chat.push(ChatLine::notice(GAME_STARTED));
                net.lobby.chat.push(ChatLine::notice(GAME_OVER));
            }
        }
        self.state = State::Net(NetState::Postgame(NetPostgame {
            report: PostgameReport::default(),
            can_restart: false,
            can_chat: false,
        }));
    }

    fn joining_net_event(&mut self, event: NetEvent) -> Option<NetEvent> {
        let State::Net(NetState::Joining(joining, wait)) = &mut self.state else {
            return Some(event);
        };
        match event {
            NetEvent::Joined { id } => {
                joining.id = Some(id);
                self.try_enter_lobby();
            }
            NetEvent::Description(description) => {
                wait.description = Some(*description);
                self.try_enter_lobby();
            }
            NetEvent::Player(player) => {
                match wait.players.iter_mut().find(|p| p.net_id == player.net_id) {
                    Some(p) => *p = *player,
                    None => wait.players.push(*player),
                }
            }
            NetEvent::PlayerLeft { id } => {
                wait.players.retain(|p| p.net_id != id);
            }
            NetEvent::BadDescription => {
                self.join_failed(JoinFailure::InvalidGame, Text::default());
            }
            NetEvent::Denied(reason) => {
                self.join_failed(JoinFailure::Denied(reason), Text::default());
            }
            NetEvent::TimedOut => {
                self.join_failed(JoinFailure::TimedOut, Text::default());
            }
            NetEvent::Unreachable { error } => {
                self.join_failed(JoinFailure::Unreachable(error), Text::default());
            }
            NetEvent::Unresolved => {
                tracing::info!("session: the address didn't resolve");
                let direct = joining.direct;
                self.net_push(NetRequest::Leave);
                self.leave_net_game();
                if !self.finish_net_game_return() {
                    self.state = if direct {
                        State::MainMenu
                    } else {
                        State::Net(self.host_or_join())
                    };
                }
            }
            NetEvent::Owner => wait.owner = true,
            NetEvent::DownloadsFrom(url) => wait.downloads = Some(url),
            NetEvent::HostLost => self.join_failed(JoinFailure::HostLost, Text::default()),
            NetEvent::Midgame(_) => self.join_failed(JoinFailure::InProgress, Text::default()),
            other => return Some(other),
        }
        None
    }

    fn host_lost_net_event(&mut self) {
        match &self.state {
            State::Playing(_) => {
                if let Some(net) = &mut self.net {
                    net.host_lost = true;
                }
            }
            State::Net(NetState::EndBarrier) => {
                if let Some(net) = &mut self.net {
                    net.host_lost = true;
                }
                self.end_barrier_done();
            }
            State::Net(NetState::Postgame(_)) => {
                tracing::info!("session: the host left endi: the main menu");
                self.host_lost_in_endi();
            }
            State::Net(NetState::Lobby | NetState::GameOptions(_)) => {
                tracing::info!("session: the host left the lobby: the main menu");
                self.net_push(NetRequest::Leave);
                self.leave_net_game();
                if !self.finish_net_game_return() {
                    self.state = State::MainMenu;
                }
            }
            State::Loading(_) => {
                let loaded = self.net.as_mut().is_some_and(|net| {
                    net.host_lost = true;
                    net.loaded
                });
                if loaded {
                    self.endi_disconnected();
                } else {
                    tracing::info!("session: the host left in the load: endi once it's loaded");
                }
            }
            state => {
                if matches!(state, State::Net(NetState::Downloading(_))) {
                    self.net_push(NetRequest::CancelDownload);
                }
                self.net_push(NetRequest::Leave);
                self.leave_net_game();
                if !self.finish_net_game_return() {
                    self.state = State::Net(NetState::Notice(NetNotice::HostLost));
                }
            }
        }
    }

    fn net_event(&mut self, event: NetEvent) {
        let Some(event) = self.joining_net_event(event) else {
            return;
        };
        if matches!(event, NetEvent::HostLost) && self.net.is_some() {
            self.host_lost_net_event();
            return;
        }
        match (&mut self.state, event) {
            (_, NetEvent::Available(networking)) => {
                self.main_menu.multiplayer = true;
                self.networking = Some(networking);
                self.recompute_metaserver_compatibility();
            }
            (State::Net(NetState::HostOrJoin(h)), NetEvent::Listening) if h.hosting => {
                self.state = State::Net(NetState::Lobby);
                if let (Some(ms), Some(net)) = (&mut self.metaserver, &self.net) {
                    ms.on_host_listening(&net.lobby.description);
                }
            }
            (State::Net(NetState::HostOrJoin(h)), NetEvent::HostFailed(reason)) if h.hosting => {
                let is_meta = self
                    .metaserver
                    .as_ref()
                    .is_some_and(MetaserverSession::active_game_is_metaserver);
                if is_meta {
                    self.net = None;
                    if let Some(ms) = &mut self.metaserver {
                        ms.on_host_failed(reason);
                    }
                    self.state = State::MainMenu;
                } else {
                    h.hosting = false;
                    h.host_failed = Some(reason);
                    self.net = None;
                }
            }

            (_, NetEvent::DownloadsFrom(url)) if self.net.is_some() => {
                if let Some(net) = &mut self.net {
                    net.download_url = Some(url);
                }
                if let State::Net(NetState::MissingPlugins(missing)) = &self.state {
                    let missing = missing.clone();
                    self.missing_or_download(missing);
                }
            }
            (State::Net(NetState::Downloading(d)), NetEvent::DownloadProgress(progress)) => {
                d.progress = progress;
            }
            (State::Net(NetState::Downloading(_)), NetEvent::DownloadDone(failed)) => {
                if let Some(why) = &failed {
                    tracing::warn!(
                        "session: the download failed: {}",
                        String::from_utf8_lossy(&why.0)
                    );
                }
                let installed = self.effective_installed_plugins();
                let missing = self
                    .net
                    .as_ref()
                    .map(|n| missing_plugins(&n.lobby.description, &installed))
                    .unwrap_or_default();
                if missing.is_empty() {
                    tracing::info!("session: the game's plugins are all here now");
                    self.state = State::Net(NetState::Lobby);
                    self.describe_net_game();
                    self.check_lobby_plugins();
                } else if self.game_kind == GameKind::Myth2
                    && let Some(net) = &self.net
                    && let Err(refusal) = crate::m3_in_m2::check_m3_net_plugins(
                        &net.lobby.description.plugins.0,
                        self.m3_in_m2_enabled,
                        self.m3_in_m2_catalog.as_ref(),
                    )
                {
                    self.state = State::Net(NetState::LobbyFailed(JoinFailed {
                        reason: JoinFailure::InvalidGame,
                        text: refusal.join_notice(),
                    }));
                } else {
                    self.missing_or_download(missing);
                }
            }
            (state, NetEvent::Owner) if self.net.is_some() => {
                if let Some(net) = &mut self.net {
                    tracing::info!("session: we own this game on our server");
                    net.lobby.owner = true;
                    net.lobby.refresh();
                    if let State::Net(NetState::Postgame(p)) = state
                        && !net.disconnected
                    {
                        p.can_restart = may_change_options(&net.lobby);
                    }
                }
            }
            (State::Net(NetState::Lobby), NetEvent::Midgame(start))
                if self.net.as_ref().is_some_and(|n| !n.lobby.host) =>
            {
                tracing::info!("session: state {CODE_MIDGAME:#x}: the game is in play; joining it");
                self.start_net_load_from(Some(start));
            }

            (State::Net(NetState::Lobby), NetEvent::Configuration(CODE_START)) => {
                self.start_net_load();
            }
            (State::Net(NetState::Postgame(_)), NetEvent::Configuration(CODE_START)) => {
                self.state = State::Net(NetState::Lobby);
                self.take_next_map();
                if let (Some(ms), Some(net)) = (&mut self.metaserver, &self.net) {
                    ms.on_return_to_lobby_after_game(&net.lobby.description, net.lobby.locked);
                }
            }
            (State::Playing(_) | State::Net(NetState::EndBarrier), NetEvent::NextMap(mesh))
                if self.net.as_ref().is_some_and(|n| {
                    matches!(
                        GameKind::of(&n.lobby.description),
                        GameKind::Tfl | GameKind::Myth3
                    )
                }) =>
            {
                if let Some(net) = &mut self.net {
                    net.next_map = Some(mesh);
                }
            }

            (state, NetEvent::Chat { name, text, kind }) if self.net.is_some() => match state {
                State::Net(
                    NetState::Lobby
                    | NetState::MissingPlugins(_)
                    | NetState::Downloading(_)
                    | NetState::GameOptions(_)
                    | NetState::Postgame(_),
                ) => {
                    if let Some(net) = &mut self.net {
                        net.lobby.chat.push(ChatLine { kind, name, text });
                    }
                }
                _ => tracing::debug!("session: chat out of the lobby"),
            },

            (State::Loading(_), NetEvent::AllSynced)
                if self.net.as_ref().is_some_and(|n| n.loaded) =>
            {
                self.mission_advances = 0;
                if let Some(net) = &mut self.net
                    && back_log_notices(self.game_kind)
                {
                    net.lobby.chat.push(ChatLine::notice(GAME_STARTED));
                }
                self.requests.push(Request::BeginPlay);
                self.state = State::Playing(None);
            }
            (State::Net(NetState::EndBarrier), NetEvent::AllSynced) => self.end_barrier_done(),
            (
                State::Postgame(_) | State::Cutscene(..) | State::CampaignEnd(..),
                NetEvent::ForcedEnd(kind),
            ) if self.net.as_ref().is_some_and(|n| n.forced_end == 0) => {
                if let Some(net) = &mut self.net {
                    tracing::info!(kind, "session: the forced end came in the postgame");
                    net.forced_end = kind;
                    if let Some(line) = crate::net::forced_end_line(kind) {
                        net.lobby.chat.push(ChatLine::notice(line));
                    }
                }
                self.net_epilogue_opened();
            }
            (State::Playing(_), NetEvent::ForcedEnd(kind)) => {
                if let Some(net) = &mut self.net
                    && net.forced_end == 0
                {
                    net.forced_end = kind;
                    if let Some(line) = crate::net::forced_end_line(kind) {
                        net.lobby.chat.push(ChatLine::notice(line));
                    }
                }
            }
            (_, NetEvent::Plugins(plugins)) => {
                tracing::info!(count = plugins.len(), "session: the plugins read again");
                if let Some(networking) = &mut self.networking {
                    networking.plugins = plugins;
                }
                let installed = self.effective_installed_plugins();
                if let (State::Net(NetState::MissingPlugins(missing)), Some(net)) =
                    (&mut self.state, &self.net)
                {
                    *missing = missing_plugins(&net.lobby.description, &installed);
                }
                self.recompute_metaserver_compatibility();
            }
            (_, NetEvent::SaveAllowed(allowed)) => {
                if let Some(net) = &mut self.net {
                    net.save_allowed = allowed;
                }
            }
            (State::Playing(_), NetEvent::SaveRestoring { ticks, end }) => {
                if let Some(net) = &mut self.net {
                    let name = match (&net.saved_game, net.lobby.host) {
                        (Some(save), true) => save.name.clone(),
                        _ => Text(NETWORK_SAVE_NAME.to_vec()),
                    };
                    let steps = i64::from(end / super::RESTORE_TICKS_PER_STEP + 1);
                    let done = i64::from(ticks.div_ceil(super::RESTORE_TICKS_PER_STEP)).min(steps);
                    net.restoring = Some(crate::screen::Restoring {
                        name,
                        fraction: ((done << 8) / steps) as i16,
                        network: true,
                    });
                }
            }
            (_, NetEvent::SaveRestored) => {
                if let Some(net) = &mut self.net {
                    net.restoring = None;
                }
            }
            (State::Playing(_), NetEvent::GameOver) => {
                if let Some(net) = &mut self.net {
                    net.game_over = true;
                }
            }
            (
                State::Playing(_) | State::Net(NetState::EndBarrier),
                NetEvent::Configuration(CODE_START),
            ) if self
                .net
                .as_ref()
                .is_some_and(|n| n.forced_end == FORCED_RESTART && !n.lobby.host) =>
            {
                if let Some(net) = &mut self.net {
                    net.start_heard = true;
                }
            }
            (State::Playing(overlay @ None), NetEvent::UnitTrading(trading)) => {
                *overlay = Some(super::OpenOverlay::UnitTrading(*trading));
            }
            (
                State::Playing(overlay @ Some(super::OpenOverlay::UnitTrading(_))),
                NetEvent::TradingOver,
            ) => {
                if let Some(super::OpenOverlay::UnitTrading(trading)) = overlay.take() {
                    self.net_push(NetRequest::TradeUnits(trading.counts));
                }
            }
            (State::Playing(_), NetEvent::AllSynced) => {
                if let Some(net) = &mut self.net {
                    net.end_synced = true;
                }
            }

            (State::Net(NetState::Postgame(p)), NetEvent::Standings(report))
                if self.net.as_ref().is_some_and(|n| n.disconnected) =>
            {
                p.report = *report;
            }
            (_, NetEvent::BarrierWaiting(id)) if self.net.is_some() => {
                if let Some(net) = &mut self.net {
                    net.barrier_waiting = id.and_then(|id| {
                        net.lobby.player(id).map(|p| {
                            Text(mandrake_net::player_data::until_nul(&p.appearance.name).to_vec())
                        })
                    });
                }
            }

            (_, NetEvent::Description(description)) if self.net.is_some() => {
                let is_joiner = self.net.as_ref().is_some_and(|n| !n.lobby.host);
                if self.game_kind == GameKind::Tfl && is_joiner {
                    let host_archive = mandrake_net::tfl::archive_checksum(&description);
                    if host_archive != self.tfl_data[0] {
                        self.state = State::Net(NetState::LobbyFailed(JoinFailed {
                            reason: JoinFailure::InvalidGame,
                            text: tfl_data_text(mandrake_net::tfl::DataMismatch::Archive {
                                host: host_archive,
                                ours: self.tfl_data[0],
                            }),
                        }));
                        return;
                    }
                    if description.field_230 != self.tfl_data[1]
                        && !self.switch_tfl_plugin(description.field_230)
                    {
                        self.state = State::Net(NetState::LobbyFailed(JoinFailed {
                            reason: JoinFailure::InvalidGame,
                            text: tfl_data_text(mandrake_net::tfl::DataMismatch::Plugin {
                                host: description.field_230,
                                ours: self.tfl_data[1],
                            }),
                        }));
                        return;
                    }
                }
                if let Some(net) = &mut self.net {
                    net.lobby.description = *description;
                    net.lobby.refresh();
                }
                self.describe_net_game();
                if matches!(self.state, State::Net(NetState::MissingPlugins(_)))
                    && let Some(net) = &self.net
                {
                    if self.game_kind == GameKind::Myth2
                        && crate::m3_in_m2::check_m3_net_plugins(
                            &net.lobby.description.plugins.0,
                            self.m3_in_m2_enabled,
                            self.m3_in_m2_catalog.as_ref(),
                        )
                        .is_err()
                    {
                        self.state = State::Net(NetState::Lobby);
                        self.check_lobby_plugins();
                    } else {
                        let installed = self.effective_installed_plugins();
                        let Some(net) = &self.net else { return };
                        let missing = missing_plugins(&net.lobby.description, &installed);
                        if missing.is_empty() {
                            self.state = State::Net(NetState::Lobby);
                            self.check_lobby_plugins();
                        } else {
                            self.missing_or_download(missing);
                        }
                    }
                } else {
                    self.check_lobby_plugins();
                }
            }
            (State::Net(NetState::GameOptions(o)), NetEvent::GameDescribed(game)) => {
                o.details = Some(crate::screen::FilmDetails {
                    name: Text(o.description.game_name.clone()),
                    game: *game,
                });
            }
            (_, NetEvent::GameDescribed(game)) if self.net.is_some() => {
                if let Some(net) = &mut self.net {
                    net.lobby.details = Some(crate::screen::FilmDetails {
                        name: Text(net.lobby.description.game_name.clone()),
                        game: *game,
                    });
                }
            }
            (_, NetEvent::VeteransSaved { name, saved }) => {
                self.chat_reply(&crate::chat_commands::save_line(&name.0, saved));
            }
            (_, NetEvent::VeteransLoaded { name, table }) => self.veterans_loaded(&name, table),
            (_, NetEvent::Latencies(_)) if self.net.as_ref().is_some_and(|n| n.disconnected) => {}
            (_, NetEvent::Latencies(latencies)) if self.net.is_some() => {
                if let Some(net) = &mut self.net {
                    net.latencies = latencies;
                }
            }
            (_, NetEvent::Player(player)) if self.net.is_some() => {
                if let Some(net) = &mut self.net {
                    net.lobby.set_player(*player);
                }
                self.sync_metaserver_hosted_game();
            }
            (state, NetEvent::PlayerLeft { id }) if self.net.is_some() => {
                if matches!(state, State::Playing(_)) {
                    tracing::info!(id, "session: a player left the game");
                }
                if let Some(net) = &mut self.net {
                    net.lobby.remove_player(id);
                }
                self.sync_metaserver_hosted_game();
            }

            (state, event) => {
                tracing::debug!(?event, screen = state.name(), "session: ignored");
            }
        }
    }
}
