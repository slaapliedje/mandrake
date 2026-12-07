use std::path::{Path, PathBuf};
use std::sync::Arc;

use mandrake_common::FourCC;
use mandrake_net::endpoint::Endpoint;
use mandrake_net::game_kind::GameKind;
use mandrake_rec::m3::M3MonsterInitializer;
use mandrake_session::m3::{m3_dir_foundation_checksum, m3_installed_net_plugins, m3_string_lines};
use mandrake_session::net::{NetEvent, NetRequest, Networking};
use mandrake_session::net_game::NetLoop;
use mandrake_session::{GameEvent, Request, Session, Text};
use mandrake_tag::TagArchive;
use tracing::{info, warn};

use crate::args::Args;
use crate::clock::Instant;
use crate::m3::map::M3Map;
use crate::m3::net::{M3NetPlay, M3NetWindow};
use crate::net_menu_common::{
    AsyncConnect, HeldEndpoint, HeldGameWindow, build_host_options, dispatch_menu_request,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::net_menu_common::{ConnectError, m3_connect_failure_event};

#[cfg(target_arch = "wasm32")]
const WEB_M3_PATH: &str = "/myth2-ws/m3";

impl HeldGameWindow for M3NetWindow {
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

pub struct M3MenuNet {
    offered: bool,
    announced: bool,
    connecting: Option<AsyncConnect>,
    clock: Instant,
    held: HeldEndpoint<M3NetWindow>,
    sync_counter: i32,
    survivors: Vec<M3MonsterInitializer>,
    foundation_checksum: u32,
    game_dir: PathBuf,
    internal: Vec<Vec<u8>>,
    settings_path: Option<PathBuf>,
    archive: Arc<TagArchive>,
    waker: Option<mandrake_net::transport::Waker>,
    barrier_waiting: Option<i32>,
}

impl M3MenuNet {
    pub fn new(
        game_dir: PathBuf,
        archive: impl Into<Arc<TagArchive>>,
        offered: bool,
        settings_path: Option<PathBuf>,
    ) -> Self {
        let archive = archive.into();
        let internal = m3_string_lines(&archive, FourCC(*b"inns"));
        let foundation_checksum = m3_dir_foundation_checksum(&game_dir);
        Self {
            offered,
            announced: false,
            connecting: None,
            clock: Instant::now(),
            held: HeldEndpoint::None,
            sync_counter: 0,
            survivors: Vec::new(),
            foundation_checksum,
            game_dir,
            internal,
            settings_path,
            archive,
            waker: None,
            barrier_waiting: None,
        }
    }

    pub fn foundation_checksum(&self) -> u32 {
        self.foundation_checksum
    }

    pub fn has_endpoint(&self) -> bool {
        self.held.has_endpoint()
    }

    pub fn listen_addr(&self) -> Option<std::net::SocketAddr> {
        self.held.listen_addr()
    }

    pub fn set_waker(&mut self, waker: Option<mandrake_net::transport::Waker>) {
        self.waker = waker.clone();
        self.held.set_waker(waker);
    }

    pub fn step(&mut self, session: &mut Session) {
        let mut events = Vec::new();
        if !self.announced && self.offered {
            self.announced = true;
            if let Some((mapsets, max_teams)) = session.m3().map(|m| m.net_mapsets()) {
                session.set_m3_net_catalog(self.foundation_checksum, mapsets, max_teams);
            } else {
                session.set_m3_net(self.foundation_checksum);
            }
            let settings = self
                .settings_path
                .as_deref()
                .and_then(|p| crate::settings::load_m3_net_settings(p).ok())
                .unwrap_or_else(crate::settings::net_defaults);
            let plugins = m3_installed_net_plugins(&self.game_dir);
            info!(
                "m3 net: networking offered (checksum {:#010x}, {} plugins, player {:?})",
                self.foundation_checksum,
                plugins.len(),
                settings.name.to_plain_utf8()
            );
            events.push(NetEvent::Available(Box::new(Networking {
                settings,
                plugins,
                foundation_checksum: self.foundation_checksum,
                allow_downloads: false,
                #[cfg(target_arch = "wasm32")]
                server: Some(Text(
                    crate::net_menu_common::web_ws_address(
                        &crate::web::site_address(),
                        WEB_M3_PATH,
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
                        "m3 net: connected in {} ms",
                        self.clock.elapsed().as_millis()
                    );
                    endpoint.set_internal_messages(self.internal.clone());
                    if let Some(waker) = &self.waker {
                        endpoint.set_waker(Some(waker.clone()));
                    }
                    self.held = HeldEndpoint::Lobby(Box::new(self.new_loop(endpoint)));
                }
                Err(ConnectError::Unresolved(e)) => {
                    warn!("m3 net: {e}");
                    events.push(NetEvent::Unresolved);
                }
                Err(ConnectError::Connect(e)) => {
                    warn!("m3 net: connect failed: {e}");
                    events.push(m3_connect_failure_event(&e));
                }
            }
            #[cfg(target_arch = "wasm32")]
            match answer {
                Ok(mut endpoint) => {
                    info!(
                        "m3 net: connected in {} ms",
                        self.clock.elapsed().as_millis()
                    );
                    endpoint.set_internal_messages(self.internal.clone());
                    if let Some(waker) = &self.waker {
                        endpoint.set_waker(Some(waker.clone()));
                    }
                    self.held = HeldEndpoint::Lobby(Box::new(self.new_loop(endpoint)));
                }
                Err(e) => {
                    warn!("m3 net: connect failed: {e}");
                    events.push(NetEvent::TimedOut);
                }
            }
        }
        events.extend(self.poll());
        for e in events {
            session.game_event(GameEvent::Net(e));
        }
    }

    pub fn poll(&mut self) -> Vec<NetEvent> {
        self.held
            .poll("m3 net: host: ", Some(&mut self.barrier_waiting), None)
    }

    fn new_loop(&self, endpoint: Endpoint) -> NetLoop {
        let clock = self.clock;
        NetLoop::new(endpoint, Box::new(move || clock.elapsed()), "m3-net")
    }

    pub fn perform(&mut self, request: Request, game: Option<&mut M3NetWindow>) -> Vec<NetEvent> {
        let mut out = Vec::new();
        let request = match request {
            Request::SaveNetPlayer(settings) => {
                if let Some(path) = &self.settings_path
                    && let Err(e) = crate::settings::save_m3_net_settings(path, &settings)
                {
                    warn!(
                        "settings: {}: Myth III net player wasn't saved: {e}",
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
                    let url = crate::net_menu_common::web_ws_address(&text, WEB_M3_PATH);
                    match AsyncConnect::start_as(GameKind::Myth3, &url, *request) {
                        Ok(c) => self.connecting = Some(c),
                        Err(e) => {
                            warn!("m3 net: {url}: {e}");
                            out.push(NetEvent::TimedOut);
                        }
                    }
                }
                #[cfg(not(target_arch = "wasm32"))]
                {
                    self.connecting = Some(AsyncConnect::start(
                        GameKind::Myth3,
                        text,
                        *request,
                        self.waker.clone(),
                        "m3 net",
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
                match Endpoint::host(port, options, 0) {
                    Ok(mut endpoint) => {
                        info!("m3 net: hosting on {:?}", endpoint.listen_addr());
                        endpoint.set_internal_messages(self.internal.clone());
                        if let Some(waker) = &self.waker {
                            endpoint.set_waker(Some(waker.clone()));
                        }
                        self.held = HeldEndpoint::Lobby(Box::new(self.new_loop(endpoint)));
                        out.push(NetEvent::Listening);
                    }
                    Err(e) => {
                        warn!("m3 net: listening on port {port}: {e}");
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
                let plugins = m3_installed_net_plugins(&self.game_dir);
                out.push(NetEvent::Plugins(plugins));
                return out;
            }
            Request::DescribeNetGame(mut game) => {
                mandrake_session::m3::describe_net_game(&self.archive, &mut game);
                out.push(NetEvent::GameDescribed(game));
                return out;
            }
            Request::Net(NetRequest::TradeUnits(counts)) => {
                match game {
                    Some(w) => w.trade_units(&counts),
                    None => warn!("m3 net: TradeUnits {counts:?} with no active map"),
                }
                return out;
            }
            r @ (Request::Net(_) | Request::NetChatTo(..)) => r,
            other => {
                tracing::debug!(?other, "m3 net: ignored non-network request");
                return out;
            }
        };
        let core = match game {
            Some(w) => w.play.core_mut(),
            None => match self.held.core_mut() {
                Some(core) => core,
                None => {
                    warn!("m3 net: {request:?} with no endpoint");
                    return out;
                }
            },
        };
        dispatch_menu_request(core, request, true, "m3 net");
        out
    }

    pub fn take_game_sim(
        &mut self,
        args: &Args,
        game_dir: &Path,
    ) -> anyhow::Result<(Box<M3NetWindow>, mandrake_m3_sim::M3Sim)> {
        self.take_game(args, game_dir)
            .map(|(w, _map, sim)| (w, sim))
    }

    pub(crate) fn take_game(
        &mut self,
        args: &Args,
        game_dir: &Path,
    ) -> anyhow::Result<(Box<M3NetWindow>, M3Map, mandrake_m3_sim::M3Sim)> {
        match std::mem::replace(&mut self.held, HeldEndpoint::None) {
            HeldEndpoint::Lobby(core) => {
                let mut play = match M3NetPlay::try_from_loop(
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
                if let Some(waker) = &self.waker {
                    play.set_waker(Some(waker.clone()));
                }
                info!(
                    "m3 net: game starts: net id {}, local player {} of {}, seed {:#x}, map {}",
                    play.local_id,
                    play.header.local_player,
                    play.header.players.len(),
                    play.header.initial_seed,
                    play.header.mesh_tag_id
                );
                let mut window = Box::new(M3NetWindow::new(args, play, self.clock));
                match window.load(game_dir) {
                    Ok((map, sim)) => Ok((window, map, sim)),
                    Err(err) => {
                        self.held = HeldEndpoint::Game(window);
                        Err(err)
                    }
                }
            }
            HeldEndpoint::Game(mut window) => {
                info!("m3 net: starting next map on existing endpoint");
                match window.next_map(game_dir) {
                    Ok((map, sim)) => Ok((window, map, sim)),
                    Err(err) => {
                        self.held = HeldEndpoint::Game(window);
                        Err(err)
                    }
                }
            }
            HeldEndpoint::None => anyhow::bail!("m3 net: game started with no endpoint"),
        }
    }

    pub fn hold(&mut self, window: Box<M3NetWindow>) {
        self.sync_counter = window.play.net.sync_counter();
        self.survivors = window.play.survivors().to_vec();
        self.held = HeldEndpoint::Game(window);
    }

    pub fn leave(&mut self) {
        self.barrier_waiting = None;
        self.held.leave("m3 net");
    }
}
