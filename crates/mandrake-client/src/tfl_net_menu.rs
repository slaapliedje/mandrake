use std::path::{Path, PathBuf};

use mandrake_net::endpoint::{Endpoint, HostMode};
use mandrake_net::game_kind::GameKind;
use mandrake_net::tfl::TflWireMode;
use mandrake_session::net::{NetEvent, NetRequest, Networking};
use mandrake_session::net_game::NetLoop;
use mandrake_session::{GameEvent, Request, Session, Text};
use tracing::{info, warn};

use super::{TflNetPlay, TflNetWindow};
use crate::args::Args;
use crate::clock::Instant;
#[cfg(not(target_arch = "wasm32"))]
use crate::net_menu_common::ConnectError;
use crate::net_menu_common::{
    AsyncConnect, HeldEndpoint, HeldGameWindow, TFL_CONNECT_FAILED, build_host_options,
    dispatch_menu_request,
};

#[cfg(target_arch = "wasm32")]
const WEB_TFL_PATH: &str = "/myth2-ws/tfl";

impl HeldGameWindow for TflNetWindow {
    fn core_mut(&mut self) -> &mut NetLoop {
        self.play.core_mut()
    }

    fn listen_addr(&self) -> Option<std::net::SocketAddr> {
        self.play.endpoint.listen_addr()
    }

    fn poll_in_menu(&mut self) -> Vec<NetEvent> {
        let tick = self.tick();
        self.play.poll(tick);
        self.play.take_session_events()
    }

    fn leave_game(self) {
        self.leave();
    }
}

pub(crate) struct TflMenuNet {
    offered: bool,
    announced: bool,
    connecting: Option<AsyncConnect>,
    clock: Instant,
    held: HeldEndpoint<TflNetWindow>,
    sync_counter: i32,
    survivors: Vec<mandrake_tfl_sim::MonsterInitializer>,
    carry_serial: u32,
    internal: Vec<Vec<u8>>,
    settings_path: Option<PathBuf>,
    game_dir: Option<PathBuf>,
    tfl_wire: TflWireMode,
    base_archive: Option<std::sync::Arc<mandrake_tag::TagArchive>>,
    archive: std::sync::Arc<mandrake_tag::TagArchive>,
    #[cfg(all(test, feature = "slow-tests"))]
    join_answer_timeout_ms: Option<u64>,
}

impl TflMenuNet {
    #[cfg(all(test, feature = "slow-tests"))]
    pub(crate) fn new(
        archive: impl Into<std::sync::Arc<mandrake_tag::TagArchive>>,
        offered: bool,
        settings_path: Option<PathBuf>,
    ) -> Self {
        Self::new_with_options(archive, offered, settings_path, None, TflWireMode::Mandrake)
    }

    pub(crate) fn new_with_options(
        archive: impl Into<std::sync::Arc<mandrake_tag::TagArchive>>,
        offered: bool,
        settings_path: Option<PathBuf>,
        game_dir: Option<PathBuf>,
        tfl_wire: TflWireMode,
    ) -> Self {
        let archive = archive.into();
        let id = mandrake_common::FourCC(*b"inns");
        let internal = mandrake_session::tfl::tfl_tag(&archive, b"stli", id)
            .and_then(|(v, d)| mandrake_tag::tfl::menus::TflStringList::from_tag(id, v, &d).ok())
            .map(|l| l.strings)
            .unwrap_or_default();
        Self {
            offered,
            announced: false,
            connecting: None,
            clock: Instant::now(),
            held: HeldEndpoint::None,
            sync_counter: 0,
            survivors: Vec::new(),
            carry_serial: 0,
            internal,
            settings_path,
            game_dir,
            tfl_wire,
            base_archive: None,
            archive,
            #[cfg(all(test, feature = "slow-tests"))]
            join_answer_timeout_ms: None,
        }
    }

    fn take_solo_survivors(&mut self, session: &Session) {
        let serial = session.tfl_carry_serial();
        if serial == self.carry_serial {
            return;
        }
        self.carry_serial = serial;
        self.survivors = session
            .tfl_carry()
            .and_then(|c| c.as_any().downcast_ref::<crate::tfl_live::TflCarry>())
            .map(|c| c.veterans.clone())
            .unwrap_or_default();
        info!(
            "TFL net: {} survivors of the last solo game for the next network film",
            self.survivors.len()
        );
    }

    pub(crate) fn step(&mut self, session: &mut Session) {
        self.take_solo_survivors(session);
        let mut events = Vec::new();
        if !self.announced && self.offered {
            self.announced = true;
            let settings = self
                .settings_path
                .as_deref()
                .and_then(|p| crate::settings::load_tfl_net_settings(p).ok())
                .unwrap_or_else(crate::settings::net_defaults);
            info!(
                "TFL net: networking offered, the player {:?} from [net.tfl]",
                settings.name.to_plain_utf8()
            );
            events.push(NetEvent::Available(Box::new(Networking {
                settings,
                plugins: Vec::new(),
                foundation_checksum: 0,
                allow_downloads: false,
                #[cfg(target_arch = "wasm32")]
                server: Some(Text(
                    crate::net_menu_common::web_ws_address(
                        &crate::web::site_address(),
                        WEB_TFL_PATH,
                    )
                    .into_bytes(),
                )),
                #[cfg(not(target_arch = "wasm32"))]
                server: None,
            })));
        }
        if let Some(answer) = self.connecting.as_mut().and_then(AsyncConnect::poll) {
            self.connecting = None;
            #[cfg(not(target_arch = "wasm32"))]
            match answer {
                Ok(mut endpoint) => {
                    info!(
                        "TFL net: connected in {} ms",
                        self.clock.elapsed().as_millis()
                    );
                    endpoint.set_internal_messages(self.internal.clone());
                    #[cfg(all(test, feature = "slow-tests"))]
                    if let Some(ms) = self.join_answer_timeout_ms {
                        endpoint.joiner_mut().set_join_answer_timeout_ms(ms);
                    }
                    self.held = HeldEndpoint::Lobby(Box::new(self.new_loop(endpoint)));
                }
                Err(ConnectError::Unresolved(e)) => {
                    warn!("TFL net: {e}");
                    events.push(NetEvent::Unresolved);
                }
                Err(ConnectError::Connect(e)) => {
                    warn!("TFL net: the connect: {e}");
                    events.push(NetEvent::Unreachable {
                        error: TFL_CONNECT_FAILED,
                    });
                }
            }
            #[cfg(target_arch = "wasm32")]
            match answer {
                Ok(mut endpoint) => {
                    info!(
                        "TFL net: connected in {} ms",
                        self.clock.elapsed().as_millis()
                    );
                    endpoint.set_internal_messages(self.internal.clone());
                    self.held = HeldEndpoint::Lobby(Box::new(self.new_loop(endpoint)));
                }
                Err(e) => {
                    warn!("TFL net: the connect: {e}");
                    events.push(NetEvent::Unreachable {
                        error: TFL_CONNECT_FAILED,
                    });
                }
            }
        }
        events.extend(self.poll());
        for e in events {
            session.game_event(GameEvent::Net(e));
        }
    }

    fn poll(&mut self) -> Vec<NetEvent> {
        self.held.poll("TFL net: host: ", None, Some("TFL net"))
    }

    fn new_loop(&self, endpoint: Endpoint) -> NetLoop {
        let clock = self.clock;
        NetLoop::new(endpoint, Box::new(move || clock.elapsed()), "net")
    }

    pub(crate) fn perform(
        &mut self,
        request: Request,
        game: Option<&mut TflNetWindow>,
    ) -> Vec<NetEvent> {
        let mut out = Vec::new();
        let request = match request {
            Request::SaveNetPlayer(settings) => {
                if let Some(path) = &self.settings_path
                    && let Err(e) = crate::settings::save_tfl_net_settings(path, &settings)
                {
                    warn!(
                        "settings: {}: the TFL player wasn't saved: {e}",
                        path.display()
                    );
                }
                return out;
            }
            Request::Net(NetRequest::Join { address, request }) => {
                let text = String::from_utf8_lossy(&address.0).trim().to_owned();
                self.leave();
                self.clock = Instant::now();
                #[cfg(target_arch = "wasm32")]
                {
                    let url = crate::net_menu_common::web_ws_address(&text, WEB_TFL_PATH);
                    match AsyncConnect::start_as(GameKind::Tfl, &url, *request) {
                        Ok(c) => self.connecting = Some(c),
                        Err(e) => {
                            warn!("TFL net: {url}: {e}");
                            out.push(NetEvent::Unreachable {
                                error: TFL_CONNECT_FAILED,
                            });
                        }
                    }
                }
                #[cfg(not(target_arch = "wasm32"))]
                {
                    self.connecting = Some(AsyncConnect::start(
                        GameKind::Tfl,
                        text,
                        *request,
                        None,
                        "TFL net",
                    ));
                }
                return out;
            }
            Request::Net(NetRequest::Host {
                port,
                password,
                player,
                description,
            }) => {
                self.leave();
                let options = build_host_options(*player, password.0, *description);
                self.clock = Instant::now();
                match Endpoint::host_with_mode(port, options, HostMode::tfl(self.tfl_wire), 0) {
                    Ok(mut endpoint) => {
                        info!("TFL net: hosting on {:?}", endpoint.listen_addr());
                        endpoint.set_internal_messages(self.internal.clone());
                        self.held = HeldEndpoint::Lobby(Box::new(self.new_loop(endpoint)));
                        out.push(NetEvent::Listening);
                    }
                    Err(e) => {
                        warn!("TFL net: listening on port {port}: {e}");
                        out.push(NetEvent::HostFailed(Text(e.to_string().into_bytes())));
                    }
                }
                return out;
            }
            Request::Net(NetRequest::Leave) => {
                self.connecting = None;
                self.leave();
                return out;
            }
            Request::Net(NetRequest::Standings) => {
                out.push(NetEvent::Standings(Box::default()));
                return out;
            }
            Request::Net(NetRequest::ReloadPlugins) => {
                out.push(NetEvent::Plugins(Vec::new()));
                return out;
            }
            Request::Net(NetRequest::SwitchTflPlugin(checksum)) => {
                if let Some(dir) = &self.game_dir {
                    match super::resolve_plugin_path(dir, checksum) {
                        Some(path) => {
                            match mandrake_tag::tag_files::open_tfl_tags_with_plugin(
                                dir,
                                Some(&path),
                            ) {
                                Ok(archive) => {
                                    if self.base_archive.is_none() {
                                        self.base_archive =
                                            Some(std::sync::Arc::clone(&self.archive));
                                    }
                                    self.archive = std::sync::Arc::new(archive);
                                    info!(
                                        "TFL net: switched active external plugin to {} ({checksum:08x})",
                                        path.display()
                                    );
                                }
                                Err(e) => warn!(
                                    "TFL net: failed to open external plugin {}: {e}",
                                    path.display()
                                ),
                            }
                        }
                        None => {
                            if let Some(base) = self.base_archive.take() {
                                self.archive = base;
                            }
                        }
                    }
                }
                return out;
            }
            Request::DescribeNetGame(mut game) => {
                mandrake_session::tfl::describe_net_game(&self.archive, &mut game);
                out.push(NetEvent::GameDescribed(game));
                return out;
            }
            Request::Net(NetRequest::TradeUnits(counts)) => {
                match game {
                    Some(w) => w.trade_units(&counts),
                    None => warn!("TFL net: untr's trade {counts:?} with no map"),
                }
                return out;
            }
            r @ (Request::Net(_) | Request::NetChatTo(..)) => r,
            other => {
                tracing::debug!(?other, "TFL net: not a network request");
                return out;
            }
        };
        let core = match game {
            Some(w) => w.play.core_mut(),
            None => match self.held.core_mut() {
                Some(core) => core,
                None => {
                    warn!("TFL net: {request:?} with no game");
                    return out;
                }
            },
        };
        dispatch_menu_request(core, request, false, "TFL net");
        out
    }

    pub(crate) fn take_game(
        &mut self,
        args: &Args,
        game_dir: &Path,
    ) -> anyhow::Result<(
        Box<TflNetWindow>,
        crate::tfl_map::TflMap,
        Option<crate::tfl_game::TflReplay>,
    )> {
        match std::mem::replace(&mut self.held, HeldEndpoint::None) {
            HeldEndpoint::Lobby(core) => {
                let mut play = match TflNetPlay::try_from_loop(
                    *core,
                    self.sync_counter,
                    self.survivors.clone(),
                ) {
                    Ok(play) => play,
                    Err((core, err)) => {
                        self.held = HeldEndpoint::Lobby(core);
                        return Err(err);
                    }
                };
                play.forward_to_session();
                info!(
                    "TFL net: the game starts: net id {}, local player {} of {}, seed {:#x}, map {}",
                    play.local_id,
                    play.new_game.local_player,
                    play.new_game.players.len(),
                    play.new_game.parameters.seed,
                    play.new_game.parameters.mesh
                );
                let mut window = Box::new(TflNetWindow::new(args, play, self.clock));
                match window.load(game_dir) {
                    Ok((map, replay)) => Ok((window, map, replay)),
                    Err(err) => {
                        self.held = HeldEndpoint::Game(window);
                        Err(err)
                    }
                }
            }
            HeldEndpoint::Game(mut window) => {
                info!("TFL net: endi's Restart: the next map");
                match window.next_map(game_dir) {
                    Ok((map, replay)) => Ok((window, map, replay)),
                    Err(err) => {
                        self.held = HeldEndpoint::Game(window);
                        Err(err)
                    }
                }
            }
            HeldEndpoint::None => anyhow::bail!("TFL net: a game started with no endpoint"),
        }
    }

    pub(crate) fn hold(&mut self, window: Box<TflNetWindow>) {
        self.sync_counter = window.play.net.sync_counter();
        self.survivors = window.play.survivors().to_vec();
        self.held = HeldEndpoint::Game(window);
    }

    #[cfg(all(test, feature = "slow-tests"))]
    pub(crate) fn has_endpoint(&self) -> bool {
        self.held.has_endpoint()
    }

    #[cfg(all(test, feature = "slow-tests"))]
    pub(crate) fn set_join_answer_timeout_ms(&mut self, ms: u64) {
        self.join_answer_timeout_ms = Some(ms);
        if let Some(core) = self.held.core_mut() {
            core.endpoint.joiner_mut().set_join_answer_timeout_ms(ms);
        }
    }

    pub(crate) fn leave(&mut self) {
        self.held.leave("TFL net");
    }
}

pub(crate) fn pump(
    session: &mut Session,
    progress: Option<&crate::tfl_menu::ProgressFile>,
    net: &mut TflMenuNet,
    mut game: Option<&mut TflNetWindow>,
) -> Option<crate::tfl_menu::TflLaunch> {
    let mut launch = None;
    for _ in 0..16 {
        let (l, others) = crate::tfl_menu::take_launch_and_others(session, progress);
        launch = l.or(launch);
        if others.is_empty() {
            break;
        }
        for request in others {
            for event in net.perform(request, game.as_deref_mut()) {
                session.game_event(GameEvent::Net(event));
            }
        }
    }
    launch
}
