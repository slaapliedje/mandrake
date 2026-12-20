use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::bagrada_api::http::{AccountApiError, AccountClient};
use crate::bagrada_api::key_store::{
    DeviceKey, delete_device_key, load_device_key, normalize_title_slug, save_device_key,
};
use crate::bagrada_api::types::{
    ApprovedTitle, ClientMessage, LinkPollOutcome, LinkStart, RoomListing, RoomMember,
    RoomMovePayload, ServerMessage, StatusInstance, WelcomePayload, WelcomeRoom,
};
use crate::bagrada_api::ws::{WsClient, WsIncoming, parse_and_validate_ws_url};

const PING_INTERVAL: Duration = Duration::from_secs(30);
const WELCOME_TIMEOUT: Duration = Duration::from_secs(15);
const INITIAL_BACKOFF_SECS: u64 = 2;
const MAX_BACKOFF_SECS: u64 = 60;

#[derive(Clone, Debug)]
pub enum BagradaCommand {
    RefreshStatus {
        base_url: String,
        quiet: bool,
    },
    StartLink {
        base_url: String,
        title: String,
        device_name: String,
        auto_connect_instance: Option<Option<i32>>,
    },
    CancelLink,
    ConnectRoom {
        base_url: String,
        title: String,
        instance_id: Option<i32>,
    },
    SwitchInstance {
        instance_id: i32,
    },
    Disconnect,
    SendChat {
        text: String,
        target: Option<u64>,
    },
    SendWhisper {
        to: u64,
        to_name: String,
        text: String,
    },
    Shutdown,
}

#[derive(Clone, Debug)]
pub enum BagradaEvent {
    StatusUpdated {
        instances: Vec<StatusInstance>,
        titles: Option<Vec<ApprovedTitle>>,
    },
    StatusError {
        message: String,
        quiet: bool,
    },
    LinkStarted {
        title: String,
        prompt: LinkStart,
    },
    LinkSucceeded {
        title: String,
        user_id: u64,
        device_id: u64,
    },
    LinkCancelled,
    LinkFailed(String),
    Connecting {
        instance_id: Option<i32>,
    },
    Connected {
        instance_id: i32,
        room: WelcomeRoom,
        you: RoomMember,
        companion: bool,
    },
    RoomSnapshot {
        members: Vec<RoomMember>,
        listings: Vec<RoomListing>,
    },
    MemberUpsert(RoomMember),
    MemberLeave {
        user_id: u64,
    },
    YouUpdated {
        member: RoomMember,
        companion: bool,
    },
    ChatReceived {
        from: u64,
        name: String,
        text: String,
    },
    WhisperReceived {
        from: u64,
        name: String,
        text: String,
    },
    WhisperSent {
        to: u64,
        to_name: String,
        text: String,
    },
    NoticeReceived {
        text: String,
    },
    ListingUpsert(RoomListing),
    ListingRemove {
        host: u64,
    },
    ServerError {
        code: String,
        message: String,
    },
    Reconnecting {
        in_seconds: u64,
        reason: String,
    },
    KeyRevoked {
        title: String,
        message: String,
    },
    Disconnected {
        reason: Option<String>,
        will_reconnect: bool,
    },
}

pub struct BagradaWorkerHandle {
    cmd_tx: Sender<BagradaCommand>,
    event_rx: Receiver<BagradaEvent>,
    join: Option<JoinHandle<()>>,
}

impl BagradaWorkerHandle {
    pub fn spawn(config_dir: PathBuf, repaint_ctx: Option<egui::Context>) -> Self {
        Self::spawn_with_timings(
            config_dir,
            repaint_ctx,
            PING_INTERVAL,
            INITIAL_BACKOFF_SECS,
            MAX_BACKOFF_SECS,
        )
    }

    pub fn spawn_with_timings(
        config_dir: PathBuf,
        repaint_ctx: Option<egui::Context>,
        ping_interval: Duration,
        initial_backoff_secs: u64,
        max_backoff_secs: u64,
    ) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let join = std::thread::Builder::new()
            .name("bagrada-api-worker".to_owned())
            .spawn(move || {
                let mut worker = WorkerRuntime {
                    config_dir,
                    cmd_rx,
                    event_tx,
                    repaint_ctx,
                    ping_interval,
                    initial_backoff_secs: initial_backoff_secs.max(1),
                    max_backoff_secs: max_backoff_secs.max(1),
                };
                worker.run();
            })
            .ok();
        Self {
            cmd_tx,
            event_rx,
            join,
        }
    }

    pub fn send(&self, cmd: BagradaCommand) -> bool {
        self.cmd_tx.send(cmd).is_ok()
    }

    pub fn try_recv(&self) -> Option<BagradaEvent> {
        self.event_rx.try_recv().ok()
    }

    #[cfg(test)]
    pub(crate) fn mock_channels() -> (Self, Receiver<BagradaCommand>, Sender<BagradaEvent>) {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        (
            Self {
                cmd_tx,
                event_rx,
                join: None,
            },
            cmd_rx,
            event_tx,
        )
    }
}

impl Drop for BagradaWorkerHandle {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(BagradaCommand::Shutdown);
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

struct WorkerRuntime {
    config_dir: PathBuf,
    cmd_rx: Receiver<BagradaCommand>,
    event_tx: Sender<BagradaEvent>,
    repaint_ctx: Option<egui::Context>,
    ping_interval: Duration,
    initial_backoff_secs: u64,
    max_backoff_secs: u64,
}

enum NextAction {
    Idle,
    Command(BagradaCommand),
    Exit,
}

enum HandshakeResult {
    Welcomed {
        ws: WsClient,
        welcome: WelcomePayload,
    },
    ServerRejected {
        code: String,
        message: String,
    },
    TransportFailed(String),
}

fn select_target_instance(
    instances: &[StatusInstance],
    wanted: Option<i32>,
) -> Option<(&StatusInstance, Option<String>)> {
    if let Some(want_id) = wanted {
        if let Some(exact) = instances
            .iter()
            .find(|i| i.instance_id == want_id && i.has_api_url())
        {
            return Some((exact, None));
        }
        let fallback = busiest_api_instance(instances)?;
        let note = Some(format!(
            "Requested room instance #{want_id} is unavailable; connected to instance #{} instead.",
            fallback.instance_id
        ));
        return Some((fallback, note));
    }
    busiest_api_instance(instances).map(|inst| (inst, None))
}

fn busiest_api_instance(instances: &[StatusInstance]) -> Option<&StatusInstance> {
    instances.iter().filter(|i| i.has_api_url()).max_by(|a, b| {
        let pa = a.primary_room().map_or(0, |r| r.player_count);
        let pb = b.primary_room().map_or(0, |r| r.player_count);
        pa.cmp(&pb).then_with(|| b.instance_id.cmp(&a.instance_id))
    })
}

fn is_terminal_ws_error_code(code: &str) -> bool {
    matches!(code, "kicked" | "title_disabled" | "version" | "protocol")
}

impl WorkerRuntime {
    fn emit(&self, ev: BagradaEvent) {
        if self.event_tx.send(ev).is_ok()
            && let Some(ctx) = &self.repaint_ctx
        {
            ctx.request_repaint();
        }
    }

    fn run(&mut self) {
        let mut pending: Option<BagradaCommand> = None;
        loop {
            let cmd = match pending.take() {
                Some(c) => c,
                None => match self.cmd_rx.recv() {
                    Ok(c) => c,
                    Err(_) => break,
                },
            };
            let next = self.dispatch_idle_command(cmd);
            match next {
                NextAction::Idle => {}
                NextAction::Command(c) => pending = Some(c),
                NextAction::Exit => break,
            }
        }
    }

    fn dispatch_idle_command(&mut self, cmd: BagradaCommand) -> NextAction {
        match cmd {
            BagradaCommand::Shutdown => NextAction::Exit,
            BagradaCommand::RefreshStatus { base_url, quiet } => {
                self.handle_refresh_status(&base_url, quiet);
                NextAction::Idle
            }
            BagradaCommand::StartLink {
                base_url,
                title,
                device_name,
                auto_connect_instance,
            } => self.handle_link_flow(&base_url, &title, &device_name, auto_connect_instance),
            BagradaCommand::ConnectRoom {
                base_url,
                title,
                instance_id,
            } => self.handle_room_session(&base_url, &title, instance_id),
            BagradaCommand::CancelLink
            | BagradaCommand::Disconnect
            | BagradaCommand::SwitchInstance { .. }
            | BagradaCommand::SendChat { .. }
            | BagradaCommand::SendWhisper { .. } => NextAction::Idle,
        }
    }

    fn handle_refresh_status(&self, base_url: &str, quiet: bool) {
        let client = match AccountClient::new(base_url) {
            Ok(c) => c,
            Err(e) => {
                self.emit(BagradaEvent::StatusError {
                    message: e.to_string(),
                    quiet,
                });
                return;
            }
        };
        let instances_res = client.instances();
        let titles_res = client.list_titles();
        match instances_res {
            Ok(instances) => {
                self.emit(BagradaEvent::StatusUpdated {
                    instances,
                    titles: titles_res.ok(),
                });
            }
            Err(e) => {
                if let Ok(titles) = titles_res {
                    self.emit(BagradaEvent::StatusUpdated {
                        instances: Vec::new(),
                        titles: Some(titles),
                    });
                }
                self.emit(BagradaEvent::StatusError {
                    message: e.to_string(),
                    quiet,
                });
            }
        }
    }

    fn handle_link_flow(
        &mut self,
        base_url: &str,
        raw_title: &str,
        device_name: &str,
        auto_connect_instance: Option<Option<i32>>,
    ) -> NextAction {
        let slug = match normalize_title_slug(raw_title) {
            Ok(s) => s,
            Err(e) => {
                self.emit(BagradaEvent::LinkFailed(e));
                return NextAction::Idle;
            }
        };
        let client = match AccountClient::new(base_url) {
            Ok(c) => c,
            Err(e) => {
                self.emit(BagradaEvent::LinkFailed(e.to_string()));
                return NextAction::Idle;
            }
        };
        let prompt = match client.start_link(&slug, device_name) {
            Ok(p) => p,
            Err(e) => {
                self.emit(BagradaEvent::LinkFailed(e.to_string()));
                return NextAction::Idle;
            }
        };
        let poll_interval = Duration::from_secs(prompt.interval.max(1));
        let expires_in = Duration::from_secs(if prompt.expires_in == 0 {
            600
        } else {
            prompt.expires_in
        });
        let deadline = Instant::now() + expires_in;
        let device_code = prompt.device_code.clone();
        self.emit(BagradaEvent::LinkStarted {
            title: slug.clone(),
            prompt,
        });

        loop {
            let now = Instant::now();
            if now >= deadline {
                self.emit(BagradaEvent::LinkFailed(
                    "Device link code expired. Start linking again.".to_owned(),
                ));
                return NextAction::Idle;
            }
            let wait = poll_interval.min(deadline.saturating_duration_since(now));
            match self.cmd_rx.recv_timeout(wait) {
                Ok(BagradaCommand::Shutdown) => return NextAction::Exit,
                Ok(BagradaCommand::CancelLink) => {
                    self.emit(BagradaEvent::LinkCancelled);
                    return NextAction::Idle;
                }
                Ok(BagradaCommand::RefreshStatus { base_url: b, quiet }) => {
                    self.handle_refresh_status(&b, quiet);
                    continue;
                }
                Ok(
                    other @ (BagradaCommand::StartLink { .. }
                    | BagradaCommand::ConnectRoom { .. }
                    | BagradaCommand::Disconnect),
                ) => {
                    self.emit(BagradaEvent::LinkCancelled);
                    return NextAction::Command(other);
                }
                Ok(
                    BagradaCommand::SwitchInstance { .. }
                    | BagradaCommand::SendChat { .. }
                    | BagradaCommand::SendWhisper { .. },
                ) => continue,
                Err(RecvTimeoutError::Disconnected) => return NextAction::Exit,
                Err(RecvTimeoutError::Timeout) => {}
            }

            match client.poll_link(&device_code) {
                Ok(LinkPollOutcome::Pending) => {}
                Ok(LinkPollOutcome::Linked {
                    device_key,
                    user_id,
                    device_id,
                    ..
                }) => {
                    if let Err(err) = save_device_key(&self.config_dir, &slug, &device_key) {
                        self.emit(BagradaEvent::LinkFailed(err));
                        return NextAction::Idle;
                    }
                    self.emit(BagradaEvent::LinkSucceeded {
                        title: slug.clone(),
                        user_id,
                        device_id,
                    });
                    if let Some(target_inst) = auto_connect_instance {
                        return NextAction::Command(BagradaCommand::ConnectRoom {
                            base_url: base_url.to_owned(),
                            title: slug,
                            instance_id: target_inst,
                        });
                    }
                    return NextAction::Idle;
                }
                Ok(LinkPollOutcome::Expired) => {
                    self.emit(BagradaEvent::LinkFailed(
                        "Device link code expired. Start linking again.".to_owned(),
                    ));
                    return NextAction::Idle;
                }
                Ok(LinkPollOutcome::Refused(reason)) => {
                    self.emit(BagradaEvent::LinkFailed(format!(
                        "Account link refused: {reason}"
                    )));
                    return NextAction::Idle;
                }
                Err(err) => {
                    self.emit(BagradaEvent::LinkFailed(err.to_string()));
                    return NextAction::Idle;
                }
            }
        }
    }

    fn wait_backoff(&mut self, secs: u64, reason: &str) -> Result<(), NextAction> {
        self.emit(BagradaEvent::Reconnecting {
            in_seconds: secs,
            reason: reason.to_owned(),
        });
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Ok(());
            }
            let remaining = deadline.saturating_duration_since(now);
            match self.cmd_rx.recv_timeout(remaining) {
                Ok(BagradaCommand::Shutdown) => return Err(NextAction::Exit),
                Ok(BagradaCommand::Disconnect) => {
                    self.emit(BagradaEvent::Disconnected {
                        reason: None,
                        will_reconnect: false,
                    });
                    return Err(NextAction::Idle);
                }
                Ok(BagradaCommand::RefreshStatus { base_url, quiet }) => {
                    self.handle_refresh_status(&base_url, quiet);
                }
                Ok(
                    other @ (BagradaCommand::ConnectRoom { .. }
                    | BagradaCommand::StartLink { .. }
                    | BagradaCommand::SwitchInstance { .. }),
                ) => return Err(NextAction::Command(other)),
                Ok(
                    BagradaCommand::CancelLink
                    | BagradaCommand::SendChat { .. }
                    | BagradaCommand::SendWhisper { .. },
                ) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(NextAction::Exit),
                Err(RecvTimeoutError::Timeout) => return Ok(()),
            }
        }
    }

    fn dial_and_handshake(
        &self,
        api_url: &str,
        allow_loopback: bool,
        token: &str,
    ) -> HandshakeResult {
        let mut ws = match WsClient::connect(api_url, allow_loopback) {
            Ok(ws) => ws,
            Err(e) => return HandshakeResult::TransportFailed(e.to_string()),
        };
        let hello = match ClientMessage::hello(token).encode_json() {
            Ok(j) => j,
            Err(e) => return HandshakeResult::TransportFailed(e),
        };
        if let Err(e) = ws.send_text(&hello) {
            return HandshakeResult::TransportFailed(e.to_string());
        }

        let deadline = Instant::now() + WELCOME_TIMEOUT;
        while Instant::now() < deadline {
            match ws.poll_event() {
                Ok(None) => continue,
                Ok(Some(WsIncoming::Closed(_))) => {
                    return HandshakeResult::TransportFailed(
                        "Bagrada room closed connection before welcome.".to_owned(),
                    );
                }
                Ok(Some(WsIncoming::Text(raw))) => match ServerMessage::parse_json(&raw) {
                    Ok(ServerMessage::Welcome(welcome)) => {
                        return HandshakeResult::Welcomed { ws, welcome };
                    }
                    Ok(ServerMessage::Error(err)) => {
                        let _ = ws.close();
                        return HandshakeResult::ServerRejected {
                            code: err.code,
                            message: err.message,
                        };
                    }
                    Ok(_) => continue,
                    Err(e) => {
                        let _ = ws.close();
                        return HandshakeResult::TransportFailed(e);
                    }
                },
                Err(e) => {
                    return HandshakeResult::TransportFailed(e.to_string());
                }
            }
        }
        let _ = ws.close();
        HandshakeResult::TransportFailed("Timed out waiting for Bagrada room welcome.".to_owned())
    }

    fn handle_session_token_error(&self, slug: &str, err: AccountApiError) -> Result<String, ()> {
        match err {
            AccountApiError::Unauthorized(_) => {
                let _ = delete_device_key(&self.config_dir, slug);
                self.emit(BagradaEvent::KeyRevoked {
                    title: slug.to_owned(),
                    message:
                        "Device key was revoked or expired; please link your Bagrada account again."
                            .to_owned(),
                });
                Err(())
            }
            AccountApiError::Forbidden(msg) => {
                self.emit(BagradaEvent::Disconnected {
                    reason: Some(msg),
                    will_reconnect: false,
                });
                Err(())
            }
            other => Ok(other.to_string()),
        }
    }

    fn handle_room_session(
        &mut self,
        base_url: &str,
        raw_title: &str,
        initial_instance: Option<i32>,
    ) -> NextAction {
        let slug = match normalize_title_slug(raw_title) {
            Ok(s) => s,
            Err(e) => {
                self.emit(BagradaEvent::Disconnected {
                    reason: Some(e),
                    will_reconnect: false,
                });
                return NextAction::Idle;
            }
        };
        let client = match AccountClient::new(base_url) {
            Ok(c) => c,
            Err(e) => {
                self.emit(BagradaEvent::Disconnected {
                    reason: Some(e.to_string()),
                    will_reconnect: false,
                });
                return NextAction::Idle;
            }
        };
        let device_key: DeviceKey = match load_device_key(&self.config_dir, &slug) {
            Ok(Some(key)) => key,
            Ok(None) => {
                self.emit(BagradaEvent::Disconnected {
                    reason: Some(format!(
                        "No linked Bagrada device key for `{slug}`. Click Link Account first."
                    )),
                    will_reconnect: false,
                });
                return NextAction::Idle;
            }
            Err(e) => {
                self.emit(BagradaEvent::Disconnected {
                    reason: Some(e),
                    will_reconnect: false,
                });
                return NextAction::Idle;
            }
        };

        let mut target_instance = initial_instance;
        let mut backoff_secs = self.initial_backoff_secs;
        let mut bad_token_retried = false;

        'connect_loop: loop {
            self.emit(BagradaEvent::Connecting {
                instance_id: target_instance,
            });

            let instances = match client.instances() {
                Ok(list) => {
                    self.emit(BagradaEvent::StatusUpdated {
                        instances: list.clone(),
                        titles: None,
                    });
                    list
                }
                Err(err) => {
                    let cur_backoff = backoff_secs;
                    backoff_secs = (backoff_secs * 2).min(self.max_backoff_secs);
                    match self.wait_backoff(cur_backoff, &err.to_string()) {
                        Ok(()) => continue 'connect_loop,
                        Err(NextAction::Command(BagradaCommand::SwitchInstance {
                            instance_id,
                        })) => {
                            target_instance = Some(instance_id);
                            backoff_secs = self.initial_backoff_secs;
                            continue 'connect_loop;
                        }
                        Err(next) => return next,
                    }
                }
            };

            let Some((chosen, fallback_notice)) =
                select_target_instance(&instances, target_instance)
            else {
                self.emit(BagradaEvent::Disconnected {
                    reason: Some(
                        "No Bagrada room instances currently accept API v1 connections.".to_owned(),
                    ),
                    will_reconnect: false,
                });
                return NextAction::Idle;
            };
            let api_url = chosen
                .api_url
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .to_owned();
            target_instance = Some(chosen.instance_id);

            let session = match client.new_session(&device_key) {
                Ok(s) => s,
                Err(err) => match self.handle_session_token_error(&slug, err) {
                    Ok(transient_msg) => {
                        let cur_backoff = backoff_secs;
                        backoff_secs = (backoff_secs * 2).min(self.max_backoff_secs);
                        match self.wait_backoff(cur_backoff, &transient_msg) {
                            Ok(()) => continue 'connect_loop,
                            Err(NextAction::Command(BagradaCommand::SwitchInstance {
                                instance_id,
                            })) => {
                                target_instance = Some(instance_id);
                                backoff_secs = self.initial_backoff_secs;
                                continue 'connect_loop;
                            }
                            Err(next) => return next,
                        }
                    }
                    Err(()) => return NextAction::Idle,
                },
            };

            let (mut ws, welcome) =
                match self.dial_and_handshake(&api_url, client.allows_loopback(), &session.token) {
                    HandshakeResult::Welcomed { ws, welcome } => (ws, welcome),
                    HandshakeResult::ServerRejected { code, message } => {
                        if code == "bad_token" && !bad_token_retried {
                            bad_token_retried = true;
                            continue 'connect_loop;
                        }
                        if is_terminal_ws_error_code(&code)
                            || code == "bad_token"
                            || code == "room_full"
                        {
                            self.emit(BagradaEvent::Disconnected {
                                reason: Some(format!("{code}: {message}")),
                                will_reconnect: false,
                            });
                            return NextAction::Idle;
                        }
                        let reason = format!("{code}: {message}");
                        let cur_backoff = backoff_secs;
                        backoff_secs = (backoff_secs * 2).min(self.max_backoff_secs);
                        match self.wait_backoff(cur_backoff, &reason) {
                            Ok(()) => continue 'connect_loop,
                            Err(NextAction::Command(BagradaCommand::SwitchInstance {
                                instance_id,
                            })) => {
                                target_instance = Some(instance_id);
                                backoff_secs = self.initial_backoff_secs;
                                bad_token_retried = false;
                                continue 'connect_loop;
                            }
                            Err(next) => return next,
                        }
                    }
                    HandshakeResult::TransportFailed(reason) => {
                        let cur_backoff = backoff_secs;
                        backoff_secs = (backoff_secs * 2).min(self.max_backoff_secs);
                        match self.wait_backoff(cur_backoff, &reason) {
                            Ok(()) => continue 'connect_loop,
                            Err(NextAction::Command(BagradaCommand::SwitchInstance {
                                instance_id,
                            })) => {
                                target_instance = Some(instance_id);
                                backoff_secs = self.initial_backoff_secs;
                                bad_token_retried = false;
                                continue 'connect_loop;
                            }
                            Err(next) => return next,
                        }
                    }
                };

            backoff_secs = self.initial_backoff_secs;
            bad_token_retried = false;
            target_instance = Some(welcome.room.instance_id);
            self.emit(BagradaEvent::Connected {
                instance_id: welcome.room.instance_id,
                room: welcome.room,
                you: welcome.you,
                companion: welcome.companion,
            });
            if let Some(note) = fallback_notice {
                self.emit(BagradaEvent::NoticeReceived { text: note });
            }

            let mut last_ping = Instant::now();
            let drop_reason: String = 'ws_loop: loop {
                while let Ok(cmd) = self.cmd_rx.try_recv() {
                    match cmd {
                        BagradaCommand::Shutdown => {
                            let _ = ws.close();
                            return NextAction::Exit;
                        }
                        BagradaCommand::Disconnect => {
                            let _ = ws.close();
                            self.emit(BagradaEvent::Disconnected {
                                reason: None,
                                will_reconnect: false,
                            });
                            return NextAction::Idle;
                        }
                        BagradaCommand::SwitchInstance { instance_id } => {
                            if Some(instance_id) != target_instance {
                                let _ = ws.close();
                                target_instance = Some(instance_id);
                                backoff_secs = self.initial_backoff_secs;
                                continue 'connect_loop;
                            }
                        }
                        BagradaCommand::ConnectRoom { .. } | BagradaCommand::StartLink { .. } => {
                            let _ = ws.close();
                            return NextAction::Command(cmd);
                        }
                        BagradaCommand::RefreshStatus { base_url: b, quiet } => {
                            self.handle_refresh_status(&b, quiet);
                        }
                        BagradaCommand::SendChat { text, target } => {
                            match ClientMessage::chat_send(&text, target)
                                .and_then(|m| m.encode_json())
                            {
                                Ok(json) => {
                                    if let Err(e) = ws.send_text(&json) {
                                        break 'ws_loop e.to_string();
                                    }
                                }
                                Err(err) => {
                                    self.emit(BagradaEvent::ServerError {
                                        code: "local_validation".to_owned(),
                                        message: err,
                                    });
                                }
                            }
                        }
                        BagradaCommand::SendWhisper { to, to_name, text } => {
                            match ClientMessage::whisper_send(to, &text) {
                                Ok(msg) => {
                                    let sanitized = match &msg {
                                        ClientMessage::WhisperSend { text, .. } => text.clone(),
                                        _ => String::new(),
                                    };
                                    match msg.encode_json() {
                                        Ok(json) => {
                                            if let Err(e) = ws.send_text(&json) {
                                                break 'ws_loop e.to_string();
                                            }
                                            self.emit(BagradaEvent::WhisperSent {
                                                to,
                                                to_name,
                                                text: sanitized,
                                            });
                                        }
                                        Err(err) => {
                                            self.emit(BagradaEvent::ServerError {
                                                code: "local_validation".to_owned(),
                                                message: err,
                                            });
                                        }
                                    }
                                }
                                Err(err) => {
                                    self.emit(BagradaEvent::ServerError {
                                        code: "local_validation".to_owned(),
                                        message: err,
                                    });
                                }
                            }
                        }
                        BagradaCommand::CancelLink => {}
                    }
                }

                if last_ping.elapsed() >= self.ping_interval {
                    if let Ok(ping_json) = ClientMessage::Ping.encode_json()
                        && let Err(e) = ws.send_text(&ping_json)
                    {
                        break e.to_string();
                    }
                    last_ping = Instant::now();
                }

                match ws.poll_event() {
                    Ok(None) => {}
                    Ok(Some(WsIncoming::Closed(code))) => {
                        break match code {
                            Some(c) => format!("Connection closed by server (code {c})."),
                            None => "Connection closed by server.".to_owned(),
                        };
                    }
                    Ok(Some(WsIncoming::Text(raw))) => {
                        let parsed = match ServerMessage::parse_json(&raw) {
                            Ok(m) => m,
                            Err(e) => {
                                self.emit(BagradaEvent::ServerError {
                                    code: "decode".to_owned(),
                                    message: e,
                                });
                                continue;
                            }
                        };
                        match parsed {
                            ServerMessage::RoomSnapshot(snap) => {
                                self.emit(BagradaEvent::RoomSnapshot {
                                    members: snap.members,
                                    listings: snap.listings,
                                });
                            }
                            ServerMessage::MemberJoin { member }
                            | ServerMessage::MemberChange { member } => {
                                self.emit(BagradaEvent::MemberUpsert(member));
                            }
                            ServerMessage::MemberLeave { user_id } => {
                                self.emit(BagradaEvent::MemberLeave { user_id });
                            }
                            ServerMessage::You { member, companion } => {
                                self.emit(BagradaEvent::YouUpdated { member, companion });
                            }
                            ServerMessage::Chat { from, name, text } => {
                                self.emit(BagradaEvent::ChatReceived { from, name, text });
                            }
                            ServerMessage::Whisper { from, name, text } => {
                                self.emit(BagradaEvent::WhisperReceived { from, name, text });
                            }
                            ServerMessage::Notice { text } => {
                                self.emit(BagradaEvent::NoticeReceived { text });
                            }
                            ServerMessage::ListingPut { listing } => {
                                self.emit(BagradaEvent::ListingUpsert(listing));
                            }
                            ServerMessage::ListingRemove { host } => {
                                self.emit(BagradaEvent::ListingRemove { host });
                            }
                            ServerMessage::Error(err) => {
                                let terminal = is_terminal_ws_error_code(&err.code);
                                self.emit(BagradaEvent::ServerError {
                                    code: err.code.clone(),
                                    message: err.message.clone(),
                                });
                                if terminal {
                                    let _ = ws.close();
                                    self.emit(BagradaEvent::Disconnected {
                                        reason: Some(format!("{}: {}", err.code, err.message)),
                                        will_reconnect: false,
                                    });
                                    return NextAction::Idle;
                                }
                            }
                            ServerMessage::RoomMove(mv) => {
                                match self.perform_room_move(&client, &slug, &device_key, &mv) {
                                    Ok(Some((new_ws, new_welcome))) => {
                                        let _ = ws.close();
                                        ws = new_ws;
                                        target_instance = Some(new_welcome.room.instance_id);
                                        last_ping = Instant::now();
                                        self.emit(BagradaEvent::Connected {
                                            instance_id: new_welcome.room.instance_id,
                                            room: new_welcome.room,
                                            you: new_welcome.you,
                                            companion: new_welcome.companion,
                                        });
                                    }
                                    Ok(None) => {}
                                    Err(()) => {
                                        let _ = ws.close();
                                        return NextAction::Idle;
                                    }
                                }
                            }
                            ServerMessage::Pong
                            | ServerMessage::Welcome(_)
                            | ServerMessage::Unknown { .. } => {}
                        }
                    }
                    Err(e) => break e.to_string(),
                }
            };

            let cur_backoff = backoff_secs;
            backoff_secs = (backoff_secs * 2).min(self.max_backoff_secs);
            match self.wait_backoff(cur_backoff, &drop_reason) {
                Ok(()) => continue 'connect_loop,
                Err(NextAction::Command(BagradaCommand::SwitchInstance { instance_id })) => {
                    target_instance = Some(instance_id);
                    backoff_secs = self.initial_backoff_secs;
                    continue 'connect_loop;
                }
                Err(next) => return next,
            }
        }
    }

    fn perform_room_move(
        &self,
        client: &AccountClient,
        slug: &str,
        device_key: &DeviceKey,
        mv: &RoomMovePayload,
    ) -> Result<Option<(WsClient, WelcomePayload)>, ()> {
        let dest_label = if mv.room_name.trim().is_empty() {
            format!("Room {}", mv.room_id)
        } else {
            mv.room_name.trim().to_owned()
        };
        let reason_label = if mv.reason.trim().is_empty() {
            "server maintenance"
        } else {
            mv.reason.trim()
        };
        self.emit(BagradaEvent::NoticeReceived {
            text: format!("Moving room connection to {dest_label} ({reason_label})..."),
        });

        if let Err(err) = parse_and_validate_ws_url(mv.api_url.trim(), client.allows_loopback()) {
            self.emit(BagradaEvent::ServerError {
                code: "room_move_failed".to_owned(),
                message: format!("Could not move to new room: {err}"),
            });
            return Ok(None);
        }

        let fresh_session = match client.new_session(device_key) {
            Ok(s) => s,
            Err(err) => {
                let msg = self.handle_session_token_error(slug, err)?;
                self.emit(BagradaEvent::ServerError {
                    code: "room_move_failed".to_owned(),
                    message: msg,
                });
                return Ok(None);
            }
        };

        match self.dial_and_handshake(
            mv.api_url.trim(),
            client.allows_loopback(),
            &fresh_session.token,
        ) {
            HandshakeResult::Welcomed { ws, welcome } => Ok(Some((ws, welcome))),
            HandshakeResult::ServerRejected { code, message } => {
                if is_terminal_ws_error_code(&code) {
                    self.emit(BagradaEvent::Disconnected {
                        reason: Some(format!("{code}: {message}")),
                        will_reconnect: false,
                    });
                    return Err(());
                }
                self.emit(BagradaEvent::ServerError {
                    code: "room_move_failed".to_owned(),
                    message: format!("Room move rejected ({code}): {message}"),
                });
                Ok(None)
            }
            HandshakeResult::TransportFailed(err) => {
                self.emit(BagradaEvent::ServerError {
                    code: "room_move_failed".to_owned(),
                    message: format!("Could not move to new room: {err}"),
                });
                Ok(None)
            }
        }
    }
}
