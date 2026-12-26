//! Network play: joining a game hosted by another copy of the game (`--net-join HOST:PORT`).
//!
//! The lockstep itself is the shared `mandrake_session::net_game::NetLoop`, as in the PC client's
//! headless join (`mandrake-client`'s `net_game::run_headless_game`): each frame the network is
//! polled, the game speed's pace says how many ticks may run, m2view runs them as it runs any
//! tick, and the orders the player gave go out after the batch. On the V4 the connection is a
//! polled socket (mandrake-net's transport has no threads there).

use std::net::{SocketAddr, ToSocketAddrs};
use std::time::{Duration, Instant};

use mandrake_net::endpoint::{Endpoint, Event};
use mandrake_net::lobby::code;
use mandrake_net::player_data::JoinRequest;
use mandrake_rec::writer::NewGameData;
use mandrake_session::net::NetSettings;
use mandrake_session::net_game::{FrameStep, NetFrame, NetLoop, NetNews, PollClock};
use mandrake_sim::Simulation;
use mandrake_sim::game_speed::{GameMode, GameSpeed, NORMAL_INDEX, NetGate};
use mandrake_sim::net_game::SystemEvent;

mandrake_session::net_sim_adapters!(pub(crate), Simulation, GameSpeed, NetGate);

/// How long after the game's description arrives the player says Ready (the client's).
const READY_AFTER: Duration = Duration::from_millis(2000);

/// The player as the other peers see them: the client's defaults with `name`.
fn join_request(name: &str) -> JoinRequest {
    let mut settings = NetSettings {
        team: mandrake_session::Text(b"\xd5s Team".to_vec()),
        colors: [
            0x5998, 0x08f3, 0x2f4b, 0x0000, 0xc424, 0x8cb2, 0x1a27, 0x0000,
        ],
        ..NetSettings::default()
    };
    settings.set_name(&mandrake_session::Text(name.as_bytes().to_vec()));
    JoinRequest {
        name: settings.name_text().0,
        password: Vec::new(),
        player: settings.player_data(),
    }
}

/// A network game its host has started: the lockstep loop on its connection, and the game's
/// start (the same new-game data on every peer). From `--net-join` ([`join`]) or the menus.
pub(crate) struct NetStart {
    pub(crate) core: NetLoop,
    pub(crate) game: NewGameData,
    pub(crate) host: bool,
}

impl NetStart {
    /// The film header the sim starts from.
    pub(crate) fn film_header(&self) -> Vec<u8> {
        mandrake_net::client::film(self.game.clone(), &[], 0, b"Network Game")
    }
}

/// Joins the game at `address`, says Ready once its description is in, and waits (printing the
/// lobby) until the host starts it or `timeout` runs out.
pub(crate) fn join(address: &str, name: &str, timeout: Duration) -> Result<NetStart, String> {
    let host: SocketAddr = address
        .to_socket_addrs()
        .map_err(|e| format!("{address}: {e}"))?
        .find(SocketAddr::is_ipv4)
        .ok_or_else(|| format!("{address}: no IPv4 address"))?;
    let clock = Instant::now();
    let mut endpoint =
        Endpoint::join(host, join_request(name), 0).map_err(|e| format!("joining {host}: {e}"))?;
    println!(
        "net: connected to {host} in {} ms",
        clock.elapsed().as_millis()
    );
    let mut described_at = None::<Instant>;
    let mut ready = false;
    while clock.elapsed() < timeout {
        let now = clock.elapsed().as_millis() as u64;
        for event in endpoint.poll(now) {
            match event {
                Event::Joined { id } => println!("net: joined as player {id}"),
                Event::Description(d) => println!(
                    "net: the game \"{}\": map {}, type {}, time limit {}",
                    String::from_utf8_lossy(&d.game_name),
                    String::from_utf8_lossy(&d.parameters.mesh),
                    d.parameters.game_type,
                    d.parameters.time_limit
                ),
                Event::Player { player, new } => println!(
                    "net: {} player {} \"{}\" ready {}",
                    if new { "new" } else { "changed" },
                    player.id,
                    String::from_utf8_lossy(&player.name),
                    player.data.ready
                ),
                Event::Configuration {
                    flags: 0,
                    code: code::START,
                    ..
                } => {
                    let game = match endpoint.joiner().new_game_data() {
                        Some(Ok(g)) => g,
                        other => {
                            return Err(format!("net: no new-game data at the start: {other:?}"));
                        }
                    };
                    println!(
                        "net: the host starts the game: player {}, seed {:#x}",
                        endpoint.joiner().local_id().unwrap_or(0),
                        game.seed()
                    );
                    return Ok(NetStart {
                        core: NetLoop::new(endpoint, Box::new(move || clock.elapsed()), "net"),
                        game,
                        host: false,
                    });
                }
                Event::BeginMidgame { .. } => {
                    return Err("net: the game is in progress (joining one isn't done yet)".into());
                }
                Event::Denied { reason } => {
                    return Err(format!(
                        "net: the host said no: {}",
                        String::from_utf8_lossy(&reason)
                    ));
                }
                Event::JoinTimedOut => return Err("net: no answer from the host in 5 s".into()),
                Event::HostLost => return Err("net: the host is gone".into()),
                _ => {}
            }
        }
        let j = endpoint.joiner_mut();
        if !ready
            && j.local_id().is_some()
            && j.description().is_some()
            && described_at.get_or_insert_with(Instant::now).elapsed() >= READY_AFTER
        {
            ready = j.set_ready(true);
            println!("net: ready");
        }
        endpoint.flush();
        std::thread::sleep(Duration::from_millis(5));
    }
    Err(format!(
        "net: the host didn't start the game in {timeout:?}"
    ))
}

/// A network game in play.
pub(crate) struct Net {
    core: NetLoop,
    gate: NetGate,
    speed: GameSpeed,
    poll_clock: PollClock,
    pub(crate) local_id: u8,
}

impl Net {
    pub(crate) fn new(start: NetStart) -> Self {
        let mut core = start.core;
        core.begin_map();
        let local_id = core.endpoint.joiner().local_id().unwrap_or(0);
        let poll_clock = PollClock::new(core.elapsed());
        Self {
            core,
            gate: NetGate::new_map(),
            speed: GameSpeed::new(GameMode::Network, false, NORMAL_INDEX),
            poll_clock,
            local_id,
        }
    }

    /// The map is loaded: the start barrier may be answered.
    pub(crate) fn map_loaded(&mut self) {
        self.core.map_loaded();
    }

    pub(crate) fn ended(&self) -> bool {
        self.core.ended
    }

    pub(crate) fn counts(&self) -> (usize, usize) {
        (self.core.received, self.core.sent)
    }

    /// Reads the network: stamped commands go to the sim.
    pub(crate) fn poll(&mut self, sim: &mut Simulation) -> NetNews {
        let (news, _) = self.core.poll_events(Some(&mut SimNet(sim)), |_| {});
        if news.started {
            self.poll_clock = PollClock::new(self.core.elapsed());
        }
        self.core.end_poll(Some(&mut SimNet(sim)));
        news
    }

    /// How many ticks may run this frame.
    pub(crate) fn frame(&mut self, sim: &mut Simulation) -> NetFrame {
        let polls = if self.core.started {
            self.poll_clock.polls(self.core.elapsed())
        } else {
            0
        };
        self.core.frame(
            &mut SimNet(sim),
            &mut Pace {
                speed: &mut self.speed,
                gate: &mut self.gate,
            },
            polls,
        )
    }

    /// After the frame's ticks: the sim's end of batch, then the player's orders go out.
    pub(crate) fn after_batch(&mut self, sim: &mut Simulation, step: FrameStep) {
        sim.net_end_of_batch(step.requested);
        self.core
            .send_outgoing(&mut SimNet(sim), Vec::new(), |_| {});
    }

    /// The host's speed changes and pauses since the last call; the pace takes the speed at once
    /// (the client's `show_system_events`).
    pub(crate) fn system_events(&mut self, sim: &mut Simulation) -> Vec<SystemEvent> {
        if let Some(index) = sim.net_game_speed() {
            self.speed.set_network_index(index);
        }
        sim.take_system_events()
    }

    /// The game is over and its film is written.
    pub(crate) fn map_over(&mut self) {
        self.core.map_over();
    }

    pub(crate) fn end_given_up(&self) -> bool {
        self.core.end_given_up()
    }

    pub(crate) fn leave(self) {
        self.core.endpoint.leave();
    }

    /// The game is over with the host still there: the connection goes back to the menus, for
    /// the postgame and the host's Restart (back to the lobby).
    pub(crate) fn into_core(self) -> NetLoop {
        self.core
    }

    pub(crate) fn host_lost(&self) -> bool {
        self.core.host_lost
    }
}
