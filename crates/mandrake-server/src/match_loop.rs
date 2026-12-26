use std::path::PathBuf;
use std::time::Instant;

use mandrake_common::FourCC;
use mandrake_net::endpoint::{Endpoint, Event, Host, HostEvent};
use mandrake_net::ours::Ours;
use mandrake_rec::CommandPacket;
use mandrake_session::net_game::{NetLoop, NetNews, NetSim, PollClock, log_host_event};
use tracing::{info, warn};

use crate::game::{
    FRAME, GameResult, Next, Postgame, RoomSignal, Server, alone, human_player_count, log_event,
    run_postgame,
};
use crate::metaserver_host::DedicatedMetaserver;
use crate::owner::Owner;

pub(crate) trait NetQueue {
    fn horizon(&self) -> u32;
    fn queue_incoming_command(&mut self, packet: CommandPacket);
    fn take_outgoing_commands(&mut self) -> Vec<CommandPacket>;
}

struct Incoming<'a, Q: NetQueue> {
    queue: &'a mut Q,
    tick: u32,
}

impl<Q: NetQueue> NetSim for Incoming<'_, Q> {
    fn current_tick(&self) -> u32 {
        self.tick
    }

    fn net_horizon(&self) -> Option<u32> {
        Some(self.queue.horizon())
    }

    fn queue_incoming_command(&mut self, packet: CommandPacket) {
        self.queue.queue_incoming_command(packet);
    }

    fn take_outgoing_commands(&mut self) -> Vec<CommandPacket> {
        self.queue.take_outgoing_commands()
    }

    fn update_head(&mut self, _filling: bool) {}

    fn net_game_speed(&self) -> Option<i16> {
        None
    }

    fn ticks_stopped(&self) -> bool {
        false
    }

    fn net_body_may_run(&mut self) -> bool {
        true
    }
}

pub(crate) struct MatchNet {
    pub(crate) core: NetLoop,
    pub(crate) host_events: Vec<HostEvent>,
}

impl MatchNet {
    pub(crate) fn new(endpoint: Endpoint, clock: Instant) -> Self {
        Self {
            core: NetLoop::new(endpoint, Box::new(move || clock.elapsed()), "game"),
            host_events: Vec::new(),
        }
    }

    pub(crate) fn host(&mut self) -> &mut Host {
        self.core.endpoint.as_host_mut().expect("a host")
    }

    pub(crate) fn poll_queue<Q: NetQueue>(
        &mut self,
        queue: &mut Q,
        tick: u32,
    ) -> (NetNews, Vec<Event>) {
        let mut sim = Incoming { queue, tick };
        let (news, events) = self.core.poll_events(Some(&mut sim), |_| {});
        if let Some(host) = self.core.endpoint.as_host_mut() {
            self.host_events.extend(host.take_events());
        }
        self.core.end_poll(Some(&mut sim));
        self.core.send_outgoing(&mut sim, Vec::new(), |_| {});
        (news, events)
    }

    pub(crate) fn poll_and_log<Q: NetQueue>(&mut self, queue: &mut Q, tick: u32) -> NetNews {
        let (news, events) = self.poll_queue(queue, tick);
        log_events(&events);
        news
    }
}

pub(crate) struct SyncSummary {
    pub(crate) syncs_checked: u32,
    pub(crate) out_of_sync: Vec<(u32, String)>,
}

pub(crate) struct RestartState {
    pub(crate) next_mesh: Option<(FourCC, Option<Vec<u8>>)>,
    pub(crate) vets: Vec<u8>,
}

pub(crate) trait DedicatedGameDriver {
    fn game_label(&self) -> &'static str;
    fn tick(&self) -> u32;
    fn game_over(&self) -> bool;

    fn should_stop(&self, stop_at_tick: Option<u32>) -> Option<String> {
        stop_at_tick
            .filter(|&t| self.tick() >= t)
            .map(|_| format!("stopped at tick {}", self.tick()))
    }

    fn step_frame(
        &mut self,
        net: &mut MatchNet,
        polls: i16,
    ) -> Result<Option<(NetNews, Vec<Event>)>, String>;
    fn poll(&mut self, net: &mut MatchNet) -> NetNews;
    fn on_tick_advanced(&mut self);
    fn step_bots(
        &mut self,
        _net: &mut MatchNet,
        _stop_at_tick: Option<u32>,
        _room_stopped: bool,
    ) -> bool {
        false
    }
    fn on_match_end(&mut self, server: &mut Server, game_over: bool) -> Option<PathBuf>;
    fn sync_summary(&self) -> SyncSummary;
    fn save_sync_counter(&self, server: &mut Server);
    fn prepare_restart(&mut self, server: &Server) -> RestartState;
}

struct MatchPostgame<'a, D: DedicatedGameDriver> {
    net: &'a mut MatchNet,
    driver: &'a mut D,
    metaserver: Option<&'a mut DedicatedMetaserver>,
    room_signal: Option<&'a RoomSignal>,
}

impl<D: DedicatedGameDriver> Postgame for MatchPostgame<'_, D> {
    fn poll(&mut self) -> Vec<HostEvent> {
        self.driver.poll(self.net);
        if let Some(signal) = self.room_signal {
            signal.active_players.store(
                human_player_count(self.endpoint()),
                std::sync::atomic::Ordering::Release,
            );
        }
        if let Some(meta) = self.metaserver.as_deref_mut() {
            meta.poll(None, false);
        }
        std::mem::take(&mut self.net.host_events)
    }

    fn should_stop(&self) -> bool {
        self.room_signal
            .is_some_and(|signal| signal.stop.load(std::sync::atomic::Ordering::Acquire))
    }

    fn endpoint(&self) -> &Endpoint {
        &self.net.core.endpoint
    }

    fn endpoint_mut(&mut self) -> &mut Endpoint {
        &mut self.net.core.endpoint
    }
}

pub(crate) fn run_match_loop<D: DedicatedGameDriver>(
    server: &mut Server,
    mut net: MatchNet,
    mut driver: D,
    owner: &mut Owner,
) -> anyhow::Result<(GameResult, Next)> {
    net.core.map_loaded();
    let mut polls_clock = PollClock::new(net.core.elapsed());
    let mut film_path: Option<PathBuf> = None;
    let mut written = false;
    let mut stopped: Option<String> = None;
    let mut owner_left = false;
    loop {
        let begun = Instant::now();
        let polls = if net.core.started && !written && stopped.is_none() {
            polls_clock.polls(net.core.elapsed())
        } else {
            0
        };
        let tick = driver.tick();
        let mut seen = None;
        if polls > 0 {
            match driver.step_frame(&mut net, polls.min(i16::MAX as u32) as i16) {
                Ok(s) => seen = s,
                Err(stop) => {
                    warn!(
                        "game: the {} sim stopped at tick {}: {stop}",
                        driver.game_label(),
                        driver.tick()
                    );
                    stopped = Some(stop);
                }
            }
        }
        if stopped.is_none() {
            stopped = driver.should_stop(server.stop_at_tick);
        }
        if stopped.is_none() && server.room_should_stop() {
            stopped = Some("room stopped".to_owned());
        }
        let news = match seen {
            Some((news, events)) => {
                log_events(&events);
                news
            }
            None => driver.poll(&mut net),
        };
        server.update_room_players(&net.core.endpoint);
        if news.started {
            info!("game: begins");
            polls_clock = PollClock::new(net.core.elapsed());
            if !written
                && stopped.is_none()
                && !owner_left
                && driver.step_bots(&mut net, server.stop_at_tick, server.room_should_stop())
            {
                let _ = driver.poll(&mut net);
            }
        }
        for e in std::mem::take(&mut net.host_events) {
            match e {
                HostEvent::PlayerLeft { id, .. } => {
                    let was_owner = owner.left(id);
                    log_host_event("", &e, Some(driver.tick()));
                    if was_owner {
                        owner_left = true;
                    }
                }
                HostEvent::Ours {
                    from,
                    ours: Ours::ForceEnd { kind },
                } => {
                    let label = driver.game_label();
                    warn!("game: player {from}'s forced end, kind {kind}: {label} has none");
                    let reply = format!("A {label} game has no Rehost or Restart.");
                    net.host().chat_as_to(
                        crate::owner::SERVER_NAME,
                        mandrake_net::lobby::ChatTo::Player(u16::from(from)),
                        reply.as_bytes(),
                    );
                }
                other => log_host_event("", &other, Some(driver.tick())),
            }
        }
        if driver.tick() != tick {
            driver.on_tick_advanced();
            if !written
                && stopped.is_none()
                && !owner_left
                && driver.step_bots(&mut net, server.stop_at_tick, server.room_should_stop())
            {
                let _ = driver.poll(&mut net);
            }
        }
        if let Some(meta) = &mut server.metaserver {
            meta.poll(None, false);
        }
        let game_over = driver.game_over();
        let abandon = (stopped.is_some() || owner_left) && !game_over;
        let deserted = net.core.started && !written && alone(&net.core.endpoint);
        if (game_over || abandon || deserted) && !written {
            written = true;
            if deserted {
                info!(
                    "game: every player has left at tick {}: the game ends",
                    driver.tick()
                );
            }
            film_path = driver.on_match_end(server, game_over);
            net.core.map_over();
        }
        if abandon || (written && alone(&net.core.endpoint) && !net.core.ended) {
            if owner_left {
                info!(
                    "game: the owner left at tick {}: {} has no forced end, so the server \
                     leaves and the game ends for everyone",
                    driver.tick(),
                    driver.game_label()
                );
            } else if stopped.is_some() {
                warn!("game: the server leaves: the game ends for everyone");
            }
            let sync = driver.sync_summary();
            log_done(driver.tick(), &net.core, &sync);
            let r = GameResult {
                film: film_path,
                end_tick: driver.tick(),
                out_of_sync: sync.out_of_sync.len(),
                owner_left,
                stopped,
            };
            driver.save_sync_counter(server);
            net.core.endpoint.leave();
            return Ok((r, Next::Leave));
        }
        if net.core.ended || (written && net.core.end_given_up()) {
            let sync = driver.sync_summary();
            log_done(driver.tick(), &net.core, &sync);
            let r = GameResult {
                film: film_path,
                end_tick: driver.tick(),
                out_of_sync: sync.out_of_sync.len(),
                owner_left,
                stopped,
            };
            driver.save_sync_counter(server);
            let more = server.max_games.is_none_or(|n| server.games < n);
            let games = server.games;
            let autohost_restart = server.autohost_restart;
            let restart = run_postgame(
                &mut MatchPostgame {
                    net: &mut net,
                    driver: &mut driver,
                    metaserver: server.metaserver.as_mut(),
                    room_signal: server.room_signal.as_deref(),
                },
                owner,
                owner_left,
                more,
                games,
                autohost_restart,
            );
            if restart {
                let next_lobby = driver.prepare_restart(server);
                if let Some((mesh, name)) = next_lobby.next_mesh {
                    let host = net.host();
                    let mut d = host.lobby().description().clone();
                    d.parameters.mesh = mesh.0;
                    if let Some(name) = name {
                        d.map_name = name;
                    }
                    info!("game: the next level is {mesh}");
                    host.set_description(d);
                }
                return Ok((
                    r,
                    Next::Lobby {
                        endpoint: net.core.endpoint,
                        vets: next_lobby.vets,
                        start_now: false,
                    },
                ));
            }
            net.core.endpoint.leave();
            return Ok((r, Next::Leave));
        }
        if let Some(rest) = FRAME.checked_sub(begun.elapsed()) {
            net.core.endpoint.wait(rest);
        }
    }
}

fn log_done(tick: u32, core: &NetLoop, sync: &SyncSummary) {
    info!(
        "game: done at tick {}: {} commands received, {} sent, {} SYNCs checked, {} out of sync",
        tick,
        core.received,
        core.sent,
        sync.syncs_checked,
        sync.out_of_sync.len()
    );
    for (o_tick, line) in &sync.out_of_sync {
        warn!("game: OUT OF SYNC at tick {}: {}", o_tick, line);
    }
}

fn log_events(events: &[Event]) {
    for e in events {
        if !matches!(e, Event::Commands { .. } | Event::AllSynced { .. }) {
            log_event(e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StubQueue {
        horizon: u32,
        incoming: Vec<CommandPacket>,
        outgoing: Vec<CommandPacket>,
    }

    impl NetQueue for StubQueue {
        fn horizon(&self) -> u32 {
            self.horizon
        }

        fn queue_incoming_command(&mut self, packet: CommandPacket) {
            self.incoming.push(packet);
        }

        fn take_outgoing_commands(&mut self) -> Vec<CommandPacket> {
            std::mem::take(&mut self.outgoing)
        }
    }

    struct StubDriver {
        tick: u32,
    }

    impl DedicatedGameDriver for StubDriver {
        fn game_label(&self) -> &'static str {
            "Stub"
        }
        fn tick(&self) -> u32 {
            self.tick
        }
        fn game_over(&self) -> bool {
            false
        }
        fn step_frame(
            &mut self,
            _net: &mut MatchNet,
            _polls: i16,
        ) -> Result<Option<(NetNews, Vec<Event>)>, String> {
            Ok(None)
        }
        fn poll(&mut self, _net: &mut MatchNet) -> NetNews {
            NetNews::default()
        }
        fn on_tick_advanced(&mut self) {}
        fn on_match_end(&mut self, _server: &mut Server, _game_over: bool) -> Option<PathBuf> {
            None
        }
        fn sync_summary(&self) -> SyncSummary {
            SyncSummary {
                syncs_checked: 0,
                out_of_sync: Vec::new(),
            }
        }
        fn save_sync_counter(&self, _server: &mut Server) {}
        fn prepare_restart(&mut self, _server: &Server) -> RestartState {
            RestartState {
                next_mesh: None,
                vets: Vec::new(),
            }
        }
    }

    #[test]
    fn incoming_adapter_forwards_horizon_and_commands() {
        let mut queue = StubQueue {
            horizon: 42,
            incoming: Vec::new(),
            outgoing: vec![CommandPacket::parse(1, 0, 1, &[])],
        };
        let mut incoming = Incoming {
            queue: &mut queue,
            tick: 17,
        };
        assert_eq!(incoming.current_tick(), 17);
        assert_eq!(incoming.net_horizon(), Some(42));
        assert_eq!(incoming.net_game_speed(), None);
        assert!(!incoming.ticks_stopped());
        assert!(incoming.net_body_may_run());
        incoming.queue_incoming_command(CommandPacket::parse(2, 1, 1, &[]));
        let out = incoming.take_outgoing_commands();
        assert_eq!(out.len(), 1);
        assert_eq!(queue.incoming.len(), 1);
        assert!(queue.outgoing.is_empty());
    }

    #[test]
    fn default_should_stop_triggers_at_or_above_configured_tick() {
        let mut driver = StubDriver { tick: 9 };
        assert_eq!(driver.should_stop(None), None);
        assert_eq!(driver.should_stop(Some(10)), None);
        driver.tick = 10;
        assert_eq!(
            driver.should_stop(Some(10)).as_deref(),
            Some("stopped at tick 10")
        );
        driver.tick = 15;
        assert_eq!(
            driver.should_stop(Some(10)).as_deref(),
            Some("stopped at tick 15")
        );
    }
}
