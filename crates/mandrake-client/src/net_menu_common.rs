use std::net::SocketAddr;

use mandrake_net::endpoint::Joiner;
#[cfg(not(target_arch = "wasm32"))]
use mandrake_net::endpoint::{Endpoint, HostOptions};
#[cfg(not(target_arch = "wasm32"))]
use mandrake_net::game_description::GameDescription;
#[cfg(not(target_arch = "wasm32"))]
use mandrake_net::game_kind::GameKind;
use mandrake_net::lobby::{BarrierKind, ChatTo, code};
use mandrake_net::ours::Ours;
#[cfg(not(target_arch = "wasm32"))]
use mandrake_net::player_data::{JoinRequest, PlayerData, until_nul};
use mandrake_session::Request;
use mandrake_session::net::{NetEvent, NetRequest};
use mandrake_session::net_game::NetLoop;
use tracing::{info, warn};

pub(crate) const TFL_CONNECT_FAILED: i32 = -4994;

#[cfg(any(not(target_arch = "wasm32"), test))]
pub(crate) fn normalize_join_address(raw: &str, default_port: u16) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.parse::<SocketAddr>().is_ok() {
        return trimmed.to_owned();
    }
    if trimmed.parse::<std::net::Ipv6Addr>().is_ok() {
        return format!("[{trimmed}]:{default_port}");
    }
    if trimmed.starts_with('[') {
        if trimmed.ends_with(']') {
            return format!("{trimmed}:{default_port}");
        }
        return trimmed.to_owned();
    }
    if !trimmed.contains(':') {
        return format!("{trimmed}:{default_port}");
    }
    trimmed.to_owned()
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) enum ConnectError {
    Unresolved(String),
    Connect(std::io::Error),
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct AsyncConnect {
    result: std::sync::mpsc::Receiver<Result<Endpoint, ConnectError>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl AsyncConnect {
    pub(crate) fn start_with_greeting(
        kind: GameKind,
        raw_address: String,
        request: JoinRequest,
        waker: Option<mandrake_net::transport::Waker>,
        log_prefix: &'static str,
        use_greeting: bool,
    ) -> Self {
        let (send, result) = std::sync::mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("net-connect".to_owned())
            .spawn(move || {
                let normalized =
                    normalize_join_address(&raw_address, mandrake_session::net::DEFAULT_PORT);
                let outcome = match crate::net_game::resolve(&normalized) {
                    Ok(host) => {
                        info!("{log_prefix}: connecting to {host}");
                        Endpoint::join_as_with_greeting(kind, host, request, 0, use_greeting)
                            .map_err(ConnectError::Connect)
                    }
                    Err(e) => Err(ConnectError::Unresolved(e.to_string())),
                };
                let _ = send.send(outcome);
                if let Some(wake) = waker {
                    wake();
                }
            });
        Self { result }
    }

    pub(crate) fn poll(&mut self) -> Option<Result<Endpoint, ConnectError>> {
        use std::sync::mpsc::TryRecvError;
        match self.result.try_recv() {
            Ok(r) => Some(r),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(ConnectError::Connect(
                std::io::Error::other("connect thread ended with no answer"),
            ))),
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) type AsyncConnect = crate::web::Connecting;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn m3_connect_failure_event(err: &std::io::Error) -> NetEvent {
    if err.kind() == std::io::ErrorKind::TimedOut {
        NetEvent::TimedOut
    } else {
        NetEvent::Unreachable {
            error: err.raw_os_error().unwrap_or(-1),
        }
    }
}

pub(crate) trait HeldGameWindow {
    fn core_mut(&mut self) -> &mut NetLoop;
    fn listen_addr(&self) -> Option<SocketAddr>;
    fn poll_in_menu(&mut self) -> Vec<NetEvent>;
    fn leave_game(self);
}

pub(crate) enum HeldEndpoint<W> {
    None,
    Lobby(Box<NetLoop>),
    Game(Box<W>),
}

impl<W: HeldGameWindow> HeldEndpoint<W> {
    pub(crate) fn has_endpoint(&self) -> bool {
        !matches!(self, Self::None)
    }

    pub(crate) fn listen_addr(&self) -> Option<SocketAddr> {
        match self {
            Self::None => None,
            Self::Lobby(core) => core.endpoint.listen_addr(),
            Self::Game(w) => w.listen_addr(),
        }
    }

    pub(crate) fn core_mut(&mut self) -> Option<&mut NetLoop> {
        match self {
            Self::None => None,
            Self::Lobby(core) => Some(core),
            Self::Game(w) => Some(w.core_mut()),
        }
    }

    pub(crate) fn set_waker(&mut self, waker: Option<mandrake_net::transport::Waker>) {
        if let Some(core) = self.core_mut() {
            core.endpoint.set_waker(waker);
        }
    }

    pub(crate) fn poll(
        &mut self,
        host_log_prefix: &str,
        barrier_waiting: Option<&mut Option<i32>>,
        debug_log_prefix: Option<&str>,
    ) -> Vec<NetEvent> {
        match self {
            Self::None => Vec::new(),
            Self::Lobby(core) => {
                let (_, events) = core.poll_events(None, |_| {});
                if let Some(host) = core.endpoint.as_host_mut() {
                    for e in host.take_events() {
                        mandrake_session::net_game::log_host_event(host_log_prefix, &e, None);
                    }
                }
                core.end_poll(None);
                if let Some(prefix) = debug_log_prefix {
                    for e in &events {
                        tracing::debug!("{prefix}: {e:?}");
                    }
                }
                let mut out: Vec<NetEvent> =
                    events.iter().filter_map(NetEvent::from_endpoint).collect();
                if let Some(last) = barrier_waiting
                    && let Some(waiting_event) = poll_barrier_waiting(core, last)
                {
                    out.push(waiting_event);
                }
                out
            }
            Self::Game(w) => w.poll_in_menu(),
        }
    }

    pub(crate) fn leave(&mut self, log_prefix: &str) {
        match std::mem::replace(self, Self::None) {
            Self::None => {}
            Self::Lobby(core) => {
                info!("{log_prefix}: leaving lobby");
                core.endpoint.leave();
            }
            Self::Game(window) => {
                info!("{log_prefix}: leaving game");
                window.leave_game();
            }
        }
    }
}

pub(crate) fn poll_barrier_waiting(core: &NetLoop, last: &mut Option<i32>) -> Option<NetEvent> {
    let host = core.endpoint.as_host()?;
    let lobby = host.lobby();
    let waiting = (lobby.barrier() == Some(BarrierKind::End))
        .then(|| {
            host.topology()
                .joined_ids()
                .into_iter()
                .find(|id| !lobby.arrived().contains(id))
        })
        .flatten()
        .map(i32::from);
    if waiting != *last {
        *last = waiting;
        Some(NetEvent::BarrierWaiting(waiting))
    } else {
        None
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn build_host_options(
    player: PlayerData,
    password: Vec<u8>,
    description: GameDescription,
) -> HostOptions {
    HostOptions {
        player: JoinRequest {
            name: until_nul(&player.appearance.name).to_vec(),
            password: Vec::new(),
            player,
        },
        password,
        description,
    }
}

pub(crate) fn send_owner_joiner_request(
    joiner: &mut Joiner,
    request: &NetRequest,
    allow_force_end: bool,
) -> bool {
    match request {
        NetRequest::Description(d) | NetRequest::Options(d) => {
            joiner.send_ours(Ours::Description(d.to_bytes()))
        }
        NetRequest::Start { .. } | NetRequest::Restart => joiner.owner_configure(code::START, 0),
        NetRequest::Kick(id) => match u16::try_from(*id) {
            Ok(id) => joiner.send_ours(Ours::Boot { id }),
            Err(_) => false,
        },
        NetRequest::Lock(locked) => joiner.send_ours(Ours::Lock { locked: *locked }),
        NetRequest::Password(p) => joiner.send_ours(Ours::Password(p.0.clone())),
        NetRequest::ForceEnd(kind) if allow_force_end => {
            joiner.send_ours(Ours::ForceEnd { kind: *kind })
        }
        _ => false,
    }
}

pub(crate) fn dispatch_owner_request(
    core: &mut NetLoop,
    request: &NetRequest,
    allow_force_end: bool,
    log_prefix: &str,
) -> bool {
    if core.endpoint.as_host_mut().is_some() || !core.endpoint.joiner().is_owner() {
        return false;
    }
    let sent = send_owner_joiner_request(core.endpoint.joiner_mut(), request, allow_force_end);
    core.endpoint.flush();
    if sent {
        info!("{log_prefix}: owner sent {request:?} to server");
    }
    sent
}

pub(crate) fn dispatch_endpoint_request(
    core: &mut NetLoop,
    request: NetRequest,
    send_vets: bool,
    log_prefix: &str,
) {
    let endpoint = &mut core.endpoint;
    match request {
        NetRequest::Ready(ready) => {
            endpoint.joiner_mut().set_ready(ready);
        }
        NetRequest::TeamButton(chosen) => {
            endpoint.joiner_mut().team_button(chosen);
        }
        NetRequest::TeamKick(id) => {
            endpoint.joiner_mut().team_kick(id);
        }
        NetRequest::TeamLock => {
            endpoint.joiner_mut().team_lock();
        }
        NetRequest::Chat(text) => {
            if !endpoint.joiner_mut().chat(ChatTo::All, &text.0) {
                warn!("{log_prefix}: chat line wasn't sent");
            }
        }
        NetRequest::Description(d) => {
            if let Some(host) = endpoint.as_host_mut() {
                host.set_description(*d);
            }
        }
        NetRequest::Options(d) => {
            if let Some(host) = endpoint.as_host_mut() {
                info!("{log_prefix}: host updated game options; clearing ready states");
                host.set_options(*d);
            }
        }
        NetRequest::Start { vets } => {
            if let Some(host) = endpoint.as_host_mut() {
                info!("{log_prefix}: host: Start");
                host.set_after_game(vets.is_some());
                host.set_vets(if send_vets { vets } else { None });
                host.start(crate::net_game::machine_ticks());
            }
        }
        NetRequest::Restart => {
            if let Some(host) = endpoint.as_host_mut() {
                info!("{log_prefix}: host: Restart Game");
                host.restart_game();
            }
        }
        NetRequest::Kick(id) => {
            if let (Some(host), Ok(id)) = (endpoint.as_host_mut(), u8::try_from(id)) {
                info!("{log_prefix}: host: boot player {id}");
                host.boot(id);
            }
        }
        NetRequest::Lock(locked) => {
            if let Some(host) = endpoint.as_host_mut() {
                host.set_accepting(!locked);
            }
        }
        NetRequest::Password(password) => {
            if let Some(host) = endpoint.as_host_mut() {
                host.set_password(password.0);
            }
        }
        other => warn!("{log_prefix}: unsupported request {other:?}"),
    }
    endpoint.flush();
}

pub(crate) fn dispatch_menu_request(
    core: &mut NetLoop,
    request: Request,
    send_vets: bool,
    log_prefix: &str,
) {
    match request {
        Request::Net(r) if dispatch_owner_request(core, &r, false, log_prefix) => {}
        Request::Net(NetRequest::Loaded) => core.map_loaded(),
        Request::Net(NetRequest::MapOver) => core.map_over(),
        Request::Net(r) => dispatch_endpoint_request(core, r, send_vets, log_prefix),
        Request::NetChatTo(to, text) => {
            let sent = core.endpoint.joiner_mut().chat(to, &text.0);
            core.endpoint.flush();
            if !sent {
                warn!("{log_prefix}: chat to {to:?} wasn't sent");
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_join_address_handles_ipv4_hostnames_and_ipv6_literals() {
        assert_eq!(normalize_join_address("127.0.0.1", 3453), "127.0.0.1:3453");
        assert_eq!(
            normalize_join_address("127.0.0.1:4000", 3453),
            "127.0.0.1:4000"
        );
        assert_eq!(
            normalize_join_address("example.com", 3453),
            "example.com:3453"
        );
        assert_eq!(
            normalize_join_address("example.com:5000", 3453),
            "example.com:5000"
        );
        assert_eq!(normalize_join_address("::1", 3453), "[::1]:3453");
        assert_eq!(normalize_join_address("[::1]", 3453), "[::1]:3453");
        assert_eq!(normalize_join_address("[::1]:4000", 3453), "[::1]:4000");
        assert_eq!(
            normalize_join_address("  2001:db8::1  ", 3453),
            "[2001:db8::1]:3453"
        );
        assert_eq!(normalize_join_address("   ", 3453), "");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn m3_connect_failure_event_maps_timeout_and_os_error() {
        assert_eq!(
            m3_connect_failure_event(&std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "timed out"
            )),
            NetEvent::TimedOut
        );
        assert_eq!(
            m3_connect_failure_event(&std::io::Error::from_raw_os_error(111)),
            NetEvent::Unreachable { error: 111 }
        );
        assert_eq!(
            m3_connect_failure_event(&std::io::Error::other("other")),
            NetEvent::Unreachable { error: -1 }
        );
    }
}
