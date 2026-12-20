use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::Path;

use egui::{Color32, CornerRadius, Margin, RichText, Stroke, Vec2};
use mandrake_session::metaserver::{ROOM_TYPE_RANKED, ROOM_TYPE_TOURNAMENT};
use mandrake_tag::tfl::Game;

use super::{ALL_GAMES, LauncherApp};
use crate::bagrada_api::{
    ApprovedTitle, BagradaCommand, BagradaEvent, BagradaWorkerHandle, DEFAULT_BAGRADA_API_TITLE,
    DEFAULT_BAGRADA_RANK_SERVER_BASE, LinkStart, RoomListing, RoomMember, StatusGamePreview,
    StatusInstance, StatusPlayerPreview, WelcomeRoom, bagrada_title_label,
    build_metaserver_host_args, build_metaserver_join_args, build_metaserver_room_args,
    default_device_install_name, delete_device_key, game_from_bagrada_title, has_device_key,
    normalize_rank_server_base_url, normalize_title_slug,
};
use crate::folders::game_short_label;
use crate::os_integration::open_url;
use crate::theme::LauncherPalette;

const MAX_CHAT_HISTORY: usize = 500;
const DEFAULT_VERIFY_FALLBACK_URL: &str = "https://bagrada.net/link";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum BagradaConnectionPhase {
    Disconnected,
    Connecting {
        instance_id: Option<i32>,
    },
    Connected {
        instance_id: i32,
        room: WelcomeRoom,
        you: RoomMember,
        companion: bool,
    },
    Reconnecting {
        in_seconds: u64,
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum BagradaChatLine {
    Chat {
        from: u64,
        name: String,
        text: String,
    },
    WhisperIn {
        from: u64,
        name: String,
        text: String,
    },
    WhisperOut {
        to: u64,
        to_name: String,
        text: String,
    },
    Notice {
        text: String,
        is_error: bool,
    },
}

pub(super) struct BagradaTabState {
    pub(super) worker: Option<BagradaWorkerHandle>,
    pub(super) initial_refresh_done: bool,
    pub(super) refreshing_status: bool,
    pub(super) status_error: Option<String>,
    pub(super) instances: Vec<StatusInstance>,
    pub(super) approved_titles: Vec<ApprovedTitle>,
    pub(super) selected_instance_id: Option<i32>,
    pub(super) has_linked_key: bool,
    pub(super) account_card_collapsed: bool,
    pub(super) force_open_api_settings: bool,
    pub(super) link_prompt: Option<(String, LinkStart)>,
    pub(super) link_error: Option<String>,
    pub(super) connection_phase: BagradaConnectionPhase,
    pub(super) connection_error: Option<String>,
    pub(super) members: Vec<RoomMember>,
    pub(super) listings: Vec<RoomListing>,
    pub(super) selected_member_id: Option<u64>,
    pub(super) whisper_mode: bool,
    pub(super) chat_log: VecDeque<BagradaChatLine>,
    pub(super) chat_input: String,
    pub(super) refocus_chat_input: bool,
    pub(super) title_slug_input: String,
    pub(super) base_url_input: String,
    pub(super) settings_error: Option<String>,
}

impl BagradaTabState {
    pub(super) fn new(
        config_dir: &Path,
        api_base: &str,
        api_title: &str,
        last_instance: Option<i32>,
        persisted_collapsed: Option<bool>,
    ) -> Self {
        let has_linked_key = has_device_key(config_dir, api_title);
        Self {
            worker: None,
            initial_refresh_done: false,
            refreshing_status: false,
            status_error: None,
            instances: Vec::new(),
            approved_titles: Vec::new(),
            selected_instance_id: last_instance,
            has_linked_key,
            account_card_collapsed: persisted_collapsed.unwrap_or(has_linked_key),
            force_open_api_settings: false,
            link_prompt: None,
            link_error: None,
            connection_phase: BagradaConnectionPhase::Disconnected,
            connection_error: None,
            members: Vec::new(),
            listings: Vec::new(),
            selected_member_id: None,
            whisper_mode: false,
            chat_log: VecDeque::new(),
            chat_input: String::new(),
            refocus_chat_input: false,
            title_slug_input: api_title.to_owned(),
            base_url_input: api_base.to_owned(),
            settings_error: None,
        }
    }

    pub(super) fn push_chat_line(&mut self, line: BagradaChatLine) {
        while self.chat_log.len() >= MAX_CHAT_HISTORY {
            self.chat_log.pop_front();
        }
        self.chat_log.push_back(line);
    }

    pub(super) fn sort_members(&mut self) {
        self.members.sort_by(|a, b| {
            a.system
                .cmp(&b.system)
                .then_with(|| {
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase())
                })
                .then_with(|| a.user_id.cmp(&b.user_id))
        });
    }

    pub(super) fn sort_listings(&mut self) {
        self.listings.sort_by(|a, b| {
            a.in_progress
                .cmp(&b.in_progress)
                .then_with(|| b.joinable.cmp(&a.joinable))
                .then_with(|| a.title.cmp(&b.title))
                .then_with(|| {
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase())
                })
                .then_with(|| a.host.cmp(&b.host))
        });
    }

    pub(super) fn connected_instance_id(&self) -> Option<i32> {
        match &self.connection_phase {
            BagradaConnectionPhase::Connected { instance_id, .. } => Some(*instance_id),
            _ => None,
        }
    }

    pub(super) fn is_connected(&self) -> bool {
        matches!(
            self.connection_phase,
            BagradaConnectionPhase::Connected { .. }
        )
    }

    pub(super) fn is_session_active(&self) -> bool {
        !matches!(self.connection_phase, BagradaConnectionPhase::Disconnected)
    }

    pub(super) fn selected_room_id(&self) -> Option<i16> {
        let sel = self.selected_instance_id?;
        if let BagradaConnectionPhase::Connected {
            instance_id, room, ..
        } = &self.connection_phase
            && *instance_id == sel
            && let Some(id) = room.room_id_i16()
        {
            return Some(id);
        }
        self.instances
            .iter()
            .find(|i| i.instance_id == sel)
            .and_then(StatusInstance::primary_room)
            .and_then(|r| r.room_id_i16())
    }

    pub(super) fn member_name(&self, user_id: u64) -> Option<&str> {
        self.members
            .iter()
            .find(|m| m.user_id == user_id)
            .map(|m| m.name.as_str())
    }
}

fn draw_pill_badge(
    ui: &mut egui::Ui,
    text: &str,
    fill: Color32,
    border: Color32,
    text_color: Color32,
) {
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .inner_margin(Margin::symmetric(6, 1))
        .corner_radius(CornerRadius::same(8))
        .show(ui, |ui| {
            ui.label(RichText::new(text).small().strong().color(text_color));
        });
}

fn draw_color_swatch(ui: &mut egui::Ui, palette: &LauncherPalette, rgb24: u32) {
    let r = ((rgb24 >> 16) & 0xff) as u8;
    let g = ((rgb24 >> 8) & 0xff) as u8;
    let b = (rgb24 & 0xff) as u8;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(10.0, 10.0), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(2), Color32::from_rgb(r, g, b));
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(2),
            Stroke::new(1.0, palette.card_border),
            egui::StrokeKind::Inside,
        );
    }
}

fn chat_line_layout_job(
    prefix: &str,
    prefix_color: Color32,
    body: &str,
    body_color: Color32,
    body_italics: bool,
) -> egui::text::LayoutJob {
    let font_id = egui::FontId::new(13.5, egui::FontFamily::Proportional);
    let mut job = egui::text::LayoutJob::default();
    job.append(
        prefix,
        0.0,
        egui::TextFormat {
            font_id: font_id.clone(),
            color: prefix_color,
            ..Default::default()
        },
    );
    job.append(
        body,
        0.0,
        egui::TextFormat {
            font_id,
            color: body_color,
            italics: body_italics,
            ..Default::default()
        },
    );
    job
}

fn member_tag_badge(tag: &str, game: &str, system: bool) -> String {
    if system {
        return "[Discord]".to_owned();
    }
    let trimmed_tag = tag.trim();
    if !trimmed_tag.is_empty() {
        return format!("[{}]", trimmed_tag.to_ascii_uppercase());
    }
    match game_from_bagrada_title(game) {
        Some(Game::Myth2) => "[M2]".to_owned(),
        Some(Game::Tfl) => "[TFL]".to_owned(),
        Some(Game::Myth3) => "[M3]".to_owned(),
        None => {
            let trimmed_game = game.trim();
            if trimmed_game.is_empty() {
                String::new()
            } else {
                let short: String = trimmed_game.chars().take(4).collect();
                format!("[{}]", short.to_ascii_uppercase())
            }
        }
    }
}

#[derive(Clone, Debug)]
struct RoomCardSummary {
    instance_id: i32,
    room_id: i32,
    room_name: Option<String>,
    players: u32,
    games: u32,
    room_type: i16,
    requires_films: bool,
    has_api: bool,
}

#[derive(Clone, Debug)]
struct DisplayGameRow {
    host_user_id: Option<u32>,
    host_display: String,
    title_slug: String,
    title_badge: String,
    target_game: Option<Game>,
    name: String,
    map: String,
    mode: String,
    players_display: String,
    in_progress: bool,
    joinable: bool,
}

impl LauncherApp {
    fn ensure_bagrada_worker(&mut self, ctx: Option<&egui::Context>) -> &BagradaWorkerHandle {
        if self.bagrada.worker.is_none() {
            self.bagrada.worker = Some(BagradaWorkerHandle::spawn(
                self.config_dir.clone(),
                ctx.cloned(),
            ));
        }
        self.bagrada.worker.as_ref().expect("worker initialized")
    }

    pub(super) fn ensure_bagrada_initial_refresh(&mut self, ctx: &egui::Context) {
        if self.capture.is_some() || cfg!(test) || self.bagrada.initial_refresh_done {
            return;
        }
        self.bagrada.initial_refresh_done = true;
        self.trigger_bagrada_refresh(Some(ctx), true);
    }

    pub(super) fn trigger_bagrada_refresh(&mut self, ctx: Option<&egui::Context>, quiet: bool) {
        if self.bagrada.refreshing_status {
            return;
        }
        self.bagrada.refreshing_status = true;
        if !quiet {
            self.bagrada.status_error = None;
        }
        let base_url = self.state.bagrada_api_base.clone();
        let worker = self.ensure_bagrada_worker(ctx);
        let _ = worker.send(BagradaCommand::RefreshStatus { base_url, quiet });
    }

    pub(super) fn set_bagrada_account_collapsed(&mut self, collapsed: bool) {
        self.bagrada.account_card_collapsed = collapsed;
        self.state.bagrada_account_collapsed = Some(collapsed);
        self.save_launcher_state();
    }

    pub(super) fn start_bagrada_link(&mut self, ctx: Option<&egui::Context>, auto_connect: bool) {
        self.bagrada.link_error = None;
        self.bagrada.connection_error = None;
        self.bagrada.account_card_collapsed = false;
        let base_url = self.state.bagrada_api_base.clone();
        let title = self.state.bagrada_api_title.clone();
        let device_name = default_device_install_name();
        let auto_connect_instance = auto_connect.then_some(
            self.bagrada
                .selected_instance_id
                .or(self.state.bagrada_last_instance),
        );
        let worker = self.ensure_bagrada_worker(ctx);
        let _ = worker.send(BagradaCommand::StartLink {
            base_url,
            title,
            device_name,
            auto_connect_instance,
        });
    }

    pub(super) fn cancel_bagrada_link(&mut self) {
        if let Some(worker) = &self.bagrada.worker {
            let _ = worker.send(BagradaCommand::CancelLink);
        }
        self.bagrada.link_prompt = None;
    }

    pub(super) fn connect_bagrada_room(&mut self, ctx: Option<&egui::Context>) {
        self.bagrada.connection_error = None;
        let base_url = self.state.bagrada_api_base.clone();
        let title = self.state.bagrada_api_title.clone();
        let instance_id = self
            .bagrada
            .selected_instance_id
            .or(self.state.bagrada_last_instance);
        let worker = self.ensure_bagrada_worker(ctx);
        let _ = worker.send(BagradaCommand::ConnectRoom {
            base_url,
            title,
            instance_id,
        });
    }

    pub(super) fn disconnect_bagrada_room(&mut self) {
        if let Some(worker) = &self.bagrada.worker {
            let _ = worker.send(BagradaCommand::Disconnect);
        }
        self.bagrada.connection_phase = BagradaConnectionPhase::Disconnected;
        self.bagrada.members.clear();
        self.bagrada.listings.clear();
    }

    pub(super) fn unlink_bagrada_account(&mut self) {
        let slug = self.state.bagrada_api_title.clone();
        if self.bagrada.is_session_active() {
            self.disconnect_bagrada_room();
        }
        match delete_device_key(&self.config_dir, &slug) {
            Ok(_) => {
                self.bagrada.has_linked_key = has_device_key(&self.config_dir, &slug);
                self.bagrada.connection_error = None;
                self.bagrada.link_error = None;
                self.status_notice = Some(format!("Unlinked Bagrada device key for `{slug}`."));
            }
            Err(e) => {
                self.bagrada.link_error = Some(e);
            }
        }
    }

    pub(super) fn select_bagrada_instance(&mut self, instance_id: i32) {
        self.bagrada.selected_instance_id = Some(instance_id);
        if self.state.bagrada_last_instance != Some(instance_id) {
            self.state.bagrada_last_instance = Some(instance_id);
            self.save_launcher_state();
        }
        if self.bagrada.is_session_active()
            && self.bagrada.connected_instance_id() != Some(instance_id)
            && let Some(worker) = &self.bagrada.worker
        {
            let _ = worker.send(BagradaCommand::SwitchInstance { instance_id });
        }
    }

    pub(super) fn apply_bagrada_title_slug(&mut self, raw: &str) {
        match normalize_title_slug(raw) {
            Ok(slug) => {
                let changed = slug != self.state.bagrada_api_title;
                self.state.bagrada_api_title = slug.clone();
                self.bagrada.title_slug_input = slug.clone();
                self.bagrada.settings_error = None;
                self.bagrada.has_linked_key = has_device_key(&self.config_dir, &slug);
                if changed {
                    if self.bagrada.is_session_active() {
                        self.disconnect_bagrada_room();
                    }
                    self.cancel_bagrada_link();
                    self.save_launcher_state();
                }
            }
            Err(err) => {
                self.bagrada.settings_error = Some(err);
            }
        }
    }

    pub(super) fn apply_bagrada_base_url(&mut self, raw: &str, ctx: Option<&egui::Context>) {
        match normalize_rank_server_base_url(raw) {
            Ok((clean, _)) => {
                let changed = clean != self.state.bagrada_api_base;
                self.state.bagrada_api_base = clean.clone();
                self.bagrada.base_url_input = clean;
                self.bagrada.settings_error = None;
                if changed {
                    if self.bagrada.is_session_active() {
                        self.disconnect_bagrada_room();
                    }
                    self.cancel_bagrada_link();
                    self.save_launcher_state();
                    if !cfg!(test) && self.capture.is_none() {
                        self.trigger_bagrada_refresh(ctx, false);
                    }
                }
            }
            Err(err) => {
                self.bagrada.settings_error = Some(err.to_string());
            }
        }
    }

    pub(super) fn send_bagrada_chat_input(&mut self) {
        if !self.bagrada.is_connected() {
            return;
        }
        let raw = self.bagrada.chat_input.trim().to_owned();
        if raw.is_empty() {
            return;
        }
        let Some(worker) = &self.bagrada.worker else {
            return;
        };
        if self.bagrada.whisper_mode
            && let Some(target_uid) = self.bagrada.selected_member_id
        {
            let to_name = self
                .bagrada
                .member_name(target_uid)
                .unwrap_or("Player")
                .to_owned();
            let _ = worker.send(BagradaCommand::SendWhisper {
                to: target_uid,
                to_name,
                text: raw,
            });
        } else {
            let target = self.bagrada.selected_member_id;
            let _ = worker.send(BagradaCommand::SendChat { text: raw, target });
        }
        self.bagrada.chat_input.clear();
        self.bagrada.refocus_chat_input = true;
    }

    pub(super) fn launch_bagrada_metaserver_game(
        &mut self,
        ctx: &egui::Context,
        target_game: Game,
        session_args: &[OsString],
    ) {
        if let Err(reason) = self.can_play_game(target_game) {
            self.error_notice = Some(reason);
            return;
        }
        if self.state.game != target_game {
            if self.state.preset.custom_name().is_some()
                && self.per_map_is_dirty()
                && !self.save_per_map_edits()
            {
                return;
            }
            self.select_game(target_game);
        }
        self.trigger_play_with_session_args(ctx, session_args);
    }

    pub(super) fn poll_bagrada_events(&mut self) {
        let mut drained = Vec::new();
        if let Some(worker) = &self.bagrada.worker {
            while let Some(ev) = worker.try_recv() {
                drained.push(ev);
            }
        }
        for ev in drained {
            self.apply_bagrada_event(ev);
        }
    }

    pub(super) fn apply_bagrada_event(&mut self, ev: BagradaEvent) {
        match ev {
            BagradaEvent::StatusUpdated {
                mut instances,
                titles,
            } => {
                self.bagrada.refreshing_status = false;
                self.bagrada.status_error = None;
                instances.sort_by_key(|i| i.instance_id);
                if let Some(approved) = titles {
                    self.bagrada.approved_titles = approved;
                }
                let current_sel = self.bagrada.selected_instance_id;
                let connected_inst = self.bagrada.connected_instance_id();
                let keep_current = current_sel.is_some_and(|sel| {
                    connected_inst == Some(sel) || instances.iter().any(|i| i.instance_id == sel)
                });
                if !keep_current {
                    let preferred = self
                        .state
                        .bagrada_last_instance
                        .filter(|&id| instances.iter().any(|i| i.instance_id == id))
                        .or_else(|| {
                            instances
                                .iter()
                                .max_by_key(|i| {
                                    (
                                        i.has_api_url(),
                                        i.primary_room().map_or(0, |r| r.player_count),
                                    )
                                })
                                .map(|i| i.instance_id)
                        });
                    self.bagrada.selected_instance_id = preferred;
                }
                self.bagrada.instances = instances;
            }
            BagradaEvent::StatusError { message, quiet } => {
                self.bagrada.refreshing_status = false;
                self.bagrada.status_error = Some(message.clone());
                let _ = quiet;
            }
            BagradaEvent::LinkStarted { title, prompt } => {
                self.bagrada.link_prompt = Some((title, prompt));
                self.bagrada.link_error = None;
                self.bagrada.account_card_collapsed = false;
            }
            BagradaEvent::LinkSucceeded { title, user_id, .. } => {
                self.bagrada.link_prompt = None;
                self.bagrada.link_error = None;
                self.bagrada.has_linked_key =
                    has_device_key(&self.config_dir, &self.state.bagrada_api_title);
                self.set_bagrada_account_collapsed(true);
                self.status_notice = Some(format!(
                    "Linked Bagrada account (#{user_id}) for `{title}`."
                ));
            }
            BagradaEvent::LinkCancelled => {
                self.bagrada.link_prompt = None;
            }
            BagradaEvent::LinkFailed(err) => {
                self.bagrada.link_prompt = None;
                self.bagrada.link_error = Some(err);
                self.bagrada.account_card_collapsed = false;
                self.bagrada.force_open_api_settings = true;
            }
            BagradaEvent::Connecting { instance_id } => {
                self.bagrada.connection_phase = BagradaConnectionPhase::Connecting { instance_id };
                self.bagrada.connection_error = None;
            }
            BagradaEvent::Connected {
                instance_id,
                room,
                you,
                companion,
            } => {
                self.bagrada.members.clear();
                self.bagrada.listings.clear();
                self.bagrada.selected_instance_id = Some(instance_id);
                if self.state.bagrada_last_instance != Some(instance_id) {
                    self.state.bagrada_last_instance = Some(instance_id);
                    self.save_launcher_state();
                }
                self.bagrada.connection_error = None;
                self.bagrada.connection_phase = BagradaConnectionPhase::Connected {
                    instance_id,
                    room,
                    you,
                    companion,
                };
            }
            BagradaEvent::RoomSnapshot { members, listings } => {
                self.bagrada.members = members;
                self.bagrada.sort_members();
                self.bagrada.listings = listings;
                self.bagrada.sort_listings();
                if let Some(sel_uid) = self.bagrada.selected_member_id
                    && !self.bagrada.members.iter().any(|m| m.user_id == sel_uid)
                {
                    self.bagrada.selected_member_id = None;
                    self.bagrada.whisper_mode = false;
                }
            }
            BagradaEvent::MemberUpsert(member) => {
                if let Some(existing) = self
                    .bagrada
                    .members
                    .iter_mut()
                    .find(|m| m.user_id == member.user_id)
                {
                    *existing = member;
                } else {
                    self.bagrada.members.push(member);
                }
                self.bagrada.sort_members();
            }
            BagradaEvent::MemberLeave { user_id } => {
                self.bagrada.members.retain(|m| m.user_id != user_id);
                if self.bagrada.selected_member_id == Some(user_id) {
                    self.bagrada.selected_member_id = None;
                    self.bagrada.whisper_mode = false;
                }
            }
            BagradaEvent::YouUpdated { member, companion } => {
                if let BagradaConnectionPhase::Connected {
                    you,
                    companion: comp,
                    ..
                } = &mut self.bagrada.connection_phase
                {
                    *you = member;
                    *comp = companion;
                }
            }
            BagradaEvent::ChatReceived { from, name, text } => {
                self.bagrada
                    .push_chat_line(BagradaChatLine::Chat { from, name, text });
            }
            BagradaEvent::WhisperReceived { from, name, text } => {
                self.bagrada
                    .push_chat_line(BagradaChatLine::WhisperIn { from, name, text });
            }
            BagradaEvent::WhisperSent { to, to_name, text } => {
                self.bagrada
                    .push_chat_line(BagradaChatLine::WhisperOut { to, to_name, text });
            }
            BagradaEvent::NoticeReceived { text } => {
                self.bagrada.push_chat_line(BagradaChatLine::Notice {
                    text,
                    is_error: false,
                });
            }
            BagradaEvent::ListingUpsert(listing) => {
                if let Some(existing) = self
                    .bagrada
                    .listings
                    .iter_mut()
                    .find(|l| l.host == listing.host)
                {
                    *existing = listing;
                } else {
                    self.bagrada.listings.push(listing);
                }
                self.bagrada.sort_listings();
            }
            BagradaEvent::ListingRemove { host } => {
                self.bagrada.listings.retain(|l| l.host != host);
            }
            BagradaEvent::ServerError { code, message } => {
                self.bagrada.push_chat_line(BagradaChatLine::Notice {
                    text: format!("[{code}] {message}"),
                    is_error: true,
                });
            }
            BagradaEvent::Reconnecting { in_seconds, reason } => {
                self.bagrada.connection_phase =
                    BagradaConnectionPhase::Reconnecting { in_seconds, reason };
            }
            BagradaEvent::KeyRevoked { title, message } => {
                let _ = title;
                self.bagrada.connection_phase = BagradaConnectionPhase::Disconnected;
                self.bagrada.members.clear();
                self.bagrada.listings.clear();
                self.bagrada.selected_member_id = None;
                self.bagrada.whisper_mode = false;
                self.bagrada.has_linked_key =
                    has_device_key(&self.config_dir, &self.state.bagrada_api_title);
                self.bagrada.connection_error = Some(message);
                self.bagrada.account_card_collapsed = false;
            }
            BagradaEvent::Disconnected { reason, .. } => {
                self.bagrada.connection_phase = BagradaConnectionPhase::Disconnected;
                self.bagrada.members.clear();
                self.bagrada.listings.clear();
                self.bagrada.selected_member_id = None;
                self.bagrada.whisper_mode = false;
                if reason.is_some() {
                    self.bagrada.account_card_collapsed = false;
                }
                self.bagrada.connection_error = reason;
            }
        }
    }

    pub(super) fn render_bagrada_tab(&mut self, ui: &mut egui::Ui) {
        self.render_bagrada_rooms_card(ui);
        ui.add_space(10.0);
        self.render_bagrada_account_card(ui);
        ui.add_space(10.0);
        self.render_bagrada_games_card(ui);
        ui.add_space(10.0);
        self.render_bagrada_members_and_chat_card(ui);
    }

    fn render_bagrada_rooms_card(&mut self, ui: &mut egui::Ui) {
        let palette = LauncherPalette::for_ui(ui);
        let mut clicked_refresh = false;
        let mut clicked_instance: Option<i32> = None;
        let mut quick_launch: Option<(Game, Vec<OsString>)> = None;

        let selected_inst = self.bagrada.selected_instance_id;
        let selected_room_id = self.bagrada.selected_room_id();
        let connected_inst = self.bagrada.connected_instance_id();

        Self::section_frame(
            ui,
            "Bagrada Metaserver Rooms",
            Some(
                "Browse live multi-title Bagrada rooms and launch straight into Myth II, The Fallen Lords, or Myth III.",
            ),
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    let refresh_btn = ui.add_enabled(
                        !self.bagrada.refreshing_status,
                        egui::Button::new("Refresh Rooms"),
                    );
                    if refresh_btn.clicked() {
                        clicked_refresh = true;
                    }
                    if self.bagrada.refreshing_status {
                        ui.spinner();
                        ui.label(
                            RichText::new("Refreshing Bagrada status...")
                                .small()
                                .color(palette.secondary_text),
                        );
                    } else if let Some(err) = &self.bagrada.status_error {
                        ui.label(RichText::new(err).small().color(palette.status_error_text));
                    } else if self.bagrada.instances.is_empty() {
                        ui.label(
                            RichText::new("Click Refresh Rooms to load live Bagrada instances.")
                                .small()
                                .color(palette.muted_text),
                        );
                    }
                });

                let mut room_cards: Vec<RoomCardSummary> = self
                    .bagrada
                    .instances
                    .iter()
                    .map(|inst| {
                        let room = inst.primary_room();
                        let mut room_id = room.map_or(0, |r| r.room_id);
                        let mut players = room.map_or(0, |r| r.player_count);
                        let mut games = room.map_or(0, |r| r.game_count);
                        if let BagradaConnectionPhase::Connected {
                            instance_id,
                            room: live_room,
                            ..
                        } = &self.bagrada.connection_phase
                            && *instance_id == inst.instance_id
                        {
                            room_id = live_room.room_id;
                            players =
                                self.bagrada.members.iter().filter(|m| !m.system).count() as u32;
                            games = self.bagrada.listings.len() as u32;
                        }
                        RoomCardSummary {
                            instance_id: inst.instance_id,
                            room_id,
                            room_name: room
                                .and_then(crate::bagrada_api::StatusRoom::display_name)
                                .map(str::to_owned),
                            players,
                            games,
                            room_type: room.map_or(0, |r| r.room_type),
                            requires_films: room.is_some_and(|r| r.requires_films),
                            has_api: inst.has_api_url(),
                        }
                    })
                    .collect();

                if let BagradaConnectionPhase::Connected {
                    instance_id, room, ..
                } = &self.bagrada.connection_phase
                    && !room_cards.iter().any(|c| c.instance_id == *instance_id)
                {
                    let players = self.bagrada.members.iter().filter(|m| !m.system).count() as u32;
                    let games = self.bagrada.listings.len() as u32;
                    room_cards.push(RoomCardSummary {
                        instance_id: *instance_id,
                        room_id: room.room_id,
                        room_name: None,
                        players,
                        games,
                        room_type: 0,
                        requires_films: false,
                        has_api: true,
                    });
                }

                if !room_cards.is_empty() {
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        for card_info in &room_cards {
                            let is_selected = selected_inst == Some(card_info.instance_id);
                            let is_live = connected_inst == Some(card_info.instance_id);
                            let card = ui.scope_builder(
                                egui::UiBuilder::new()
                                    .id_salt(("bagrada_room_card", card_info.instance_id))
                                    .sense(egui::Sense::click()),
                                |ui| {
                                    let resp = ui.response();
                                    let hovered = resp.hovered();
                                    if hovered && !is_selected {
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                    let (fill, stroke) = if is_selected {
                                        (
                                            palette.card_selected_bg,
                                            Stroke::new(1.5, palette.card_selected_border),
                                        )
                                    } else if hovered {
                                        (
                                            palette.card_hover_bg,
                                            Stroke::new(1.0, palette.card_hover_border),
                                        )
                                    } else {
                                        (palette.chrome_bg, Stroke::new(1.0, palette.card_border))
                                    };
                                    egui::Frame::group(ui.style())
                                        .fill(fill)
                                        .stroke(stroke)
                                        .inner_margin(Margin::symmetric(10, 7))
                                        .corner_radius(CornerRadius::same(7))
                                        .show(ui, |ui| {
                                            ui.style_mut().interaction.selectable_labels = false;
                                            ui.horizontal(|ui| {
                                                let title = match card_info.room_name.as_deref() {
                                                    Some(name) => {
                                                        format!(
                                                            "Room {} ({name})",
                                                            card_info.room_id
                                                        )
                                                    }
                                                    None => format!("Room {}", card_info.room_id),
                                                };
                                                ui.label(RichText::new(title).strong().color(
                                                    if is_selected {
                                                        palette.title_text
                                                    } else {
                                                        palette.heading_text
                                                    },
                                                ));
                                                ui.label(
                                                    RichText::new(format!(
                                                        "#{}",
                                                        card_info.instance_id
                                                    ))
                                                    .small()
                                                    .color(palette.muted_text),
                                                );
                                                if is_live {
                                                    draw_pill_badge(
                                                        ui,
                                                        "Live",
                                                        palette.play_enabled_bg,
                                                        palette.play_enabled_bg,
                                                        palette.play_enabled_text,
                                                    );
                                                }
                                            });
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    RichText::new(format!(
                                                        "{} players · {} games",
                                                        card_info.players, card_info.games
                                                    ))
                                                    .small()
                                                    .color(palette.secondary_text),
                                                );
                                                if card_info.room_type == ROOM_TYPE_RANKED {
                                                    draw_pill_badge(
                                                        ui,
                                                        "Ranked",
                                                        palette.selected_badge_bg,
                                                        palette.selected_badge_border,
                                                        palette.selected_badge_text,
                                                    );
                                                } else if card_info.room_type
                                                    == ROOM_TYPE_TOURNAMENT
                                                {
                                                    draw_pill_badge(
                                                        ui,
                                                        "Tournament",
                                                        palette.warn_banner_bg,
                                                        palette.warn_banner_border,
                                                        palette.warn_banner_text,
                                                    );
                                                }
                                                if card_info.requires_films {
                                                    draw_pill_badge(
                                                        ui,
                                                        "Films",
                                                        palette.info_banner_bg,
                                                        palette.info_banner_border,
                                                        palette.info_banner_text,
                                                    );
                                                }
                                                if !card_info.has_api {
                                                    ui.label(
                                                        RichText::new("(No API)")
                                                            .small()
                                                            .color(palette.muted_text),
                                                    );
                                                }
                                            });
                                        });
                                },
                            );
                            if card.response.clicked() {
                                clicked_instance = Some(card_info.instance_id);
                            }
                        }
                    });
                }

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let room_desc = match selected_room_id {
                        Some(rid) => format!("Quick Launch in Room {rid}:"),
                        None => "Quick Launch (select a room above):".to_owned(),
                    };
                    ui.label(
                        RichText::new(room_desc)
                            .small()
                            .strong()
                            .color(palette.secondary_text),
                    );
                    for game in ALL_GAMES {
                        let short = game_short_label(game);
                        let play_check = self.can_play_game(game);
                        let enabled = selected_room_id.is_some() && play_check.is_ok();
                        let disabled_tip = match (&selected_room_id, &play_check) {
                            (None, _) => "Select a live Bagrada room first.".to_owned(),
                            (_, Err(reason)) => reason.clone(),
                            _ => String::new(),
                        };

                        let open_resp = ui
                            .add_enabled(enabled, egui::Button::new(format!("Open {short}")))
                            .on_hover_text(format!(
                                "Launch {short} directly into the selected Bagrada room"
                            ));
                        if !enabled {
                            open_resp.clone().on_disabled_hover_text(&disabled_tip);
                        }
                        if open_resp.clicked()
                            && let Some(rid) = selected_room_id
                        {
                            quick_launch = Some((game, build_metaserver_room_args(rid)));
                        }

                        let host_resp = ui
                            .add_enabled(enabled, egui::Button::new(format!("Host {short}")))
                            .on_hover_text(format!(
                                "Launch {short}, enter the selected Bagrada room, and host a game"
                            ));
                        if !enabled {
                            host_resp.clone().on_disabled_hover_text(&disabled_tip);
                        }
                        if host_resp.clicked()
                            && let Some(rid) = selected_room_id
                        {
                            quick_launch = Some((game, build_metaserver_host_args(rid)));
                        }
                    }
                });
            },
        );

        let ctx = ui.ctx().clone();
        if clicked_refresh {
            self.trigger_bagrada_refresh(Some(&ctx), false);
        }
        if let Some(inst_id) = clicked_instance {
            self.select_bagrada_instance(inst_id);
        }
        if let Some((target_game, args)) = quick_launch {
            self.launch_bagrada_metaserver_game(&ctx, target_game, &args);
        }
    }

    fn render_bagrada_account_card(&mut self, ui: &mut egui::Ui) {
        let palette = LauncherPalette::for_ui(ui);
        let mut do_toggle_collapsed = false;
        let mut do_connect = false;
        let mut do_disconnect = false;
        let mut do_start_link = false;
        let mut do_cancel_link = false;
        let mut do_unlink = false;
        let mut copy_code: Option<String> = None;
        let mut open_verify: Option<String> = None;
        let mut apply_slug: Option<String> = None;
        let mut apply_base: Option<String> = None;
        let mut reset_base = false;

        let collapsed = self.bagrada.account_card_collapsed;
        let active_slug = self.state.bagrada_api_title.clone();
        let has_key = self.bagrada.has_linked_key;
        let game_running = self.running_rx.is_some();
        let link_prompt_active = self.bagrada.link_prompt.is_some();
        let is_disconnected = matches!(
            self.bagrada.connection_phase,
            BagradaConnectionPhase::Disconnected
        );

        egui::Frame::group(ui.style())
            .fill(palette.card_bg)
            .stroke(Stroke::new(1.0, palette.card_border))
            .inner_margin(if collapsed {
                Margin::symmetric(14, 8)
            } else {
                Margin::same(14)
            })
            .corner_radius(CornerRadius::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());

                let disclosure_label = if collapsed {
                    "▸ Account Link & Room Connection"
                } else {
                    "▾ Account Link & Room Connection"
                };
                let draw_disclosure = |ui: &mut egui::Ui| -> egui::Response {
                    ui.add(
                        egui::Button::new(
                            RichText::new(disclosure_label)
                                .size(15.0)
                                .strong()
                                .color(palette.heading_text),
                        )
                        .frame(false),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(if collapsed {
                        "Expand account link and room connection settings"
                    } else {
                        "Minimize account link and room connection section"
                    })
                };

                if collapsed {
                    let phase_snapshot = self.bagrada.connection_phase.clone();
                    let draw_minimized_status = |ui: &mut egui::Ui| match &phase_snapshot {
                        BagradaConnectionPhase::Disconnected => {
                            if has_key {
                                draw_pill_badge(
                                    ui,
                                    &format!("Linked ({active_slug})"),
                                    palette.info_banner_bg,
                                    palette.info_banner_border,
                                    palette.status_ok_text,
                                );
                            } else {
                                draw_pill_badge(
                                    ui,
                                    &format!("Not linked ({active_slug})"),
                                    palette.warn_banner_bg,
                                    palette.warn_banner_border,
                                    palette.warn_banner_text,
                                );
                            }
                        }
                        BagradaConnectionPhase::Connecting { instance_id } => {
                            ui.spinner();
                            let desc = match instance_id {
                                Some(id) => format!("Connecting (#{id})..."),
                                None => "Connecting...".to_owned(),
                            };
                            ui.label(RichText::new(desc).small().color(palette.secondary_text));
                        }
                        BagradaConnectionPhase::Connected {
                            room,
                            you,
                            companion,
                            ..
                        } => {
                            let tag = member_tag_badge(&you.tag, &you.game, you.system);
                            let who = if tag.is_empty() {
                                you.name.clone()
                            } else {
                                format!("{tag} {}", you.name)
                            };
                            ui.label(
                                RichText::new(format!(
                                    "Connected as {who} in Room {}",
                                    room.room_id
                                ))
                                .small()
                                .strong()
                                .color(palette.status_ok_text),
                            );
                            if *companion || game_running {
                                draw_pill_badge(
                                    ui,
                                    "Companion mode",
                                    palette.selected_badge_bg,
                                    palette.selected_badge_border,
                                    palette.selected_badge_text,
                                );
                            }
                        }
                        BagradaConnectionPhase::Reconnecting { in_seconds, reason } => {
                            ui.spinner();
                            let short_reason: String = reason.chars().take(36).collect();
                            let desc = if short_reason.trim().is_empty() {
                                format!("Reconnecting in {in_seconds}s...")
                            } else if reason.chars().count() > 36 {
                                format!("Reconnecting in {in_seconds}s ({short_reason}…)...")
                            } else {
                                format!("Reconnecting in {in_seconds}s ({short_reason})...")
                            };
                            ui.label(RichText::new(desc).small().color(palette.status_warn_text));
                        }
                    };

                    let mut draw_minimized_action = |ui: &mut egui::Ui| {
                        if is_disconnected {
                            if has_key {
                                let connect_btn = egui::Button::new(
                                    RichText::new("Connect Room Chat")
                                        .small()
                                        .strong()
                                        .color(palette.play_enabled_text),
                                )
                                .fill(palette.play_enabled_bg);
                                if ui.add(connect_btn).clicked() {
                                    do_connect = true;
                                }
                            } else {
                                let link_btn = egui::Button::new(
                                    RichText::new("Link Account...")
                                        .small()
                                        .strong()
                                        .color(palette.selected_badge_text),
                                )
                                .fill(palette.selected_badge_bg)
                                .stroke(Stroke::new(1.0, palette.selected_badge_border));
                                if ui.add_enabled(!link_prompt_active, link_btn).clicked() {
                                    do_start_link = true;
                                }
                            }
                        } else if ui
                            .add(egui::Button::new(RichText::new("Disconnect").small()))
                            .clicked()
                        {
                            do_disconnect = true;
                        }
                    };

                    if ui.available_width() >= 860.0 {
                        ui.horizontal(|ui| {
                            if draw_disclosure(ui).clicked() {
                                do_toggle_collapsed = true;
                            }
                            draw_minimized_status(ui);
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add(egui::Button::new(RichText::new("Expand").small()))
                                        .clicked()
                                    {
                                        do_toggle_collapsed = true;
                                    }
                                    draw_minimized_action(ui);
                                },
                            );
                        });
                    } else {
                        ui.horizontal(|ui| {
                            if draw_disclosure(ui).clicked() {
                                do_toggle_collapsed = true;
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add(egui::Button::new(RichText::new("Expand").small()))
                                        .clicked()
                                    {
                                        do_toggle_collapsed = true;
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            draw_minimized_status(ui);
                            draw_minimized_action(ui);
                        });
                    }
                    return;
                }

                ui.horizontal(|ui| {
                    if draw_disclosure(ui).clicked() {
                        do_toggle_collapsed = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(egui::Button::new(RichText::new("Minimize").small()))
                            .clicked()
                        {
                            do_toggle_collapsed = true;
                        }
                    });
                });
                ui.label(
                    RichText::new(
                        "Link your Bagrada account via device code to chat, whisper, and stay connected in companion mode while playing.",
                    )
                    .small()
                    .color(palette.muted_text),
                );
                ui.add_space(8.0);

                ui.horizontal_wrapped(|ui| {
                    if has_key {
                        draw_pill_badge(
                            ui,
                            &format!("Linked ({active_slug})"),
                            palette.info_banner_bg,
                            palette.info_banner_border,
                            palette.status_ok_text,
                        );
                    } else {
                        draw_pill_badge(
                            ui,
                            &format!("Not linked ({active_slug})"),
                            palette.warn_banner_bg,
                            palette.warn_banner_border,
                            palette.warn_banner_text,
                        );
                    }

                    match &self.bagrada.connection_phase {
                        BagradaConnectionPhase::Disconnected => {
                            if has_key {
                                let connect_btn = egui::Button::new(
                                    RichText::new("Connect Room Chat")
                                        .strong()
                                        .color(palette.play_enabled_text),
                                )
                                .fill(palette.play_enabled_bg);
                                if ui.add(connect_btn).clicked() {
                                    do_connect = true;
                                }
                                if ui.button("Unlink").clicked() {
                                    do_unlink = true;
                                }
                            } else {
                                let link_btn = egui::Button::new(
                                    RichText::new("Link Account...")
                                        .strong()
                                        .color(palette.selected_badge_text),
                                )
                                .fill(palette.selected_badge_bg)
                                .stroke(Stroke::new(1.0, palette.selected_badge_border));
                                if ui.add_enabled(!link_prompt_active, link_btn).clicked() {
                                    do_start_link = true;
                                }
                            }
                        }
                        BagradaConnectionPhase::Connecting { instance_id } => {
                            ui.spinner();
                            let desc = match instance_id {
                                Some(id) => format!("Connecting to room instance #{id}..."),
                                None => "Connecting to Bagrada room...".to_owned(),
                            };
                            ui.label(RichText::new(desc).color(palette.secondary_text));
                            if ui.button("Disconnect").clicked() {
                                do_disconnect = true;
                            }
                        }
                        BagradaConnectionPhase::Connected {
                            room,
                            you,
                            companion,
                            ..
                        } => {
                            let tag = member_tag_badge(&you.tag, &you.game, you.system);
                            let who = if tag.is_empty() {
                                you.name.clone()
                            } else {
                                format!("{tag} {}", you.name)
                            };
                            ui.label(
                                RichText::new(format!(
                                    "Connected as {who} in Room {}",
                                    room.room_id
                                ))
                                .strong()
                                .color(palette.status_ok_text),
                            );
                            if *companion || game_running {
                                draw_pill_badge(
                                    ui,
                                    "Companion mode (following active Myth client)",
                                    palette.selected_badge_bg,
                                    palette.selected_badge_border,
                                    palette.selected_badge_text,
                                );
                            }
                            if ui.button("Disconnect").clicked() {
                                do_disconnect = true;
                            }
                        }
                        BagradaConnectionPhase::Reconnecting { in_seconds, reason } => {
                            ui.spinner();
                            ui.label(
                                RichText::new(format!(
                                    "Reconnecting in {in_seconds}s ({reason})..."
                                ))
                                .color(palette.status_warn_text),
                            );
                            if ui.button("Disconnect").clicked() {
                                do_disconnect = true;
                            }
                        }
                    }
                });

                if let Some((link_title, prompt)) = &self.bagrada.link_prompt {
                    ui.add_space(8.0);
                    egui::Frame::group(ui.style())
                        .fill(palette.info_banner_bg)
                        .stroke(Stroke::new(1.0, palette.info_banner_border))
                        .inner_margin(Margin::same(10))
                        .corner_radius(CornerRadius::same(6))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                RichText::new(format!(
                                    "Approve `{link_title}` on Bagrada using this device code:"
                                ))
                                .small()
                                .color(palette.info_banner_text),
                            );
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(&prompt.user_code)
                                        .monospace()
                                        .size(19.0)
                                        .strong()
                                        .color(palette.title_text),
                                );
                                if ui.button("Copy Code").clicked() {
                                    copy_code = Some(prompt.user_code.clone());
                                }
                                if ui.button("Open bagrada.net/link").clicked() {
                                    let target = if prompt.verify_url.trim().is_empty() {
                                        DEFAULT_VERIFY_FALLBACK_URL.to_owned()
                                    } else {
                                        prompt.verify_url.trim().to_owned()
                                    };
                                    open_verify = Some(target);
                                }
                                if ui.button("Cancel").clicked() {
                                    do_cancel_link = true;
                                }
                                ui.spinner();
                                ui.label(
                                    RichText::new("Waiting for approval...")
                                        .small()
                                        .color(palette.secondary_text),
                                );
                            });
                        });
                }

                if let Some(err) = &self.bagrada.link_error {
                    ui.add_space(4.0);
                    ui.label(RichText::new(err).small().color(palette.status_error_text));
                }
                if let Some(err) = &self.bagrada.connection_error {
                    ui.add_space(4.0);
                    ui.label(RichText::new(err).small().color(palette.status_error_text));
                }

                ui.add_space(6.0);
                let force_open_api = std::mem::take(&mut self.bagrada.force_open_api_settings);
                egui::CollapsingHeader::new(
                    RichText::new("API Settings")
                        .small()
                        .strong()
                        .color(palette.secondary_text),
                )
                .id_salt("bagrada_api_settings")
                .open(force_open_api.then_some(true))
                .show(ui, |ui| {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new("API Title Slug:")
                                .small()
                                .color(palette.secondary_text),
                        );
                        let slug_resp = ui.add_sized(
                            Vec2::new(150.0, 24.0),
                            egui::TextEdit::singleline(&mut self.bagrada.title_slug_input)
                                .hint_text(DEFAULT_BAGRADA_API_TITLE),
                        );
                        let enter_slug =
                            slug_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if ui.button("Apply Slug").clicked() || enter_slug {
                            apply_slug = Some(self.bagrada.title_slug_input.clone());
                        }
                        if self.state.bagrada_api_title != DEFAULT_BAGRADA_API_TITLE
                            && ui.button("Use Default").clicked()
                        {
                            apply_slug = Some(DEFAULT_BAGRADA_API_TITLE.to_owned());
                        }
                    });

                    if !self.bagrada.approved_titles.is_empty() {
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new("Approved Titles:")
                                    .small()
                                    .color(palette.muted_text),
                            );
                            for t in &self.bagrada.approved_titles {
                                let slug = t.slug.trim();
                                if slug.is_empty() {
                                    continue;
                                }
                                let chip_label = if t.tag.trim().is_empty() {
                                    slug.to_owned()
                                } else {
                                    format!("[{}] {}", t.tag.trim(), slug)
                                };
                                let selected = self.state.bagrada_api_title == slug;
                                let resp = ui
                                    .selectable_label(selected, RichText::new(chip_label).small());
                                if !t.name.trim().is_empty() || !t.description.trim().is_empty() {
                                    let tip = if t.description.trim().is_empty() {
                                        t.name.trim().to_owned()
                                    } else {
                                        format!("{}: {}", t.name.trim(), t.description.trim())
                                    };
                                    resp.clone().on_hover_text(tip);
                                }
                                if resp.clicked() && !selected {
                                    apply_slug = Some(slug.to_owned());
                                }
                            }
                        });
                    }

                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new("Rank-Server Base URL:")
                                .small()
                                .color(palette.secondary_text),
                        );
                        let base_resp = ui.add_sized(
                            Vec2::new(280.0, 24.0),
                            egui::TextEdit::singleline(&mut self.bagrada.base_url_input)
                                .hint_text(DEFAULT_BAGRADA_RANK_SERVER_BASE),
                        );
                        let enter_base =
                            base_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if ui.button("Apply URL").clicked() || enter_base {
                            apply_base = Some(self.bagrada.base_url_input.clone());
                        }
                        if self.state.bagrada_api_base != DEFAULT_BAGRADA_RANK_SERVER_BASE
                            && ui.button("Reset").clicked()
                        {
                            reset_base = true;
                        }
                    });

                    if let Some(err) = &self.bagrada.settings_error {
                        ui.add_space(4.0);
                        ui.label(RichText::new(err).small().color(palette.status_error_text));
                    }
                });
            });

        let ctx = ui.ctx().clone();
        if do_toggle_collapsed {
            self.set_bagrada_account_collapsed(!collapsed);
        }
        if let Some(code) = copy_code {
            ctx.copy_text(code);
            self.status_notice = Some("Copied Bagrada device link code to clipboard.".to_owned());
        }
        if let Some(url) = open_verify
            && let Err(e) = open_url(&url)
        {
            self.bagrada.link_error = Some(e);
            self.bagrada.account_card_collapsed = false;
        }
        if do_connect {
            self.connect_bagrada_room(Some(&ctx));
        }
        if do_disconnect {
            self.disconnect_bagrada_room();
        }
        if do_start_link {
            self.start_bagrada_link(Some(&ctx), true);
        }
        if do_cancel_link {
            self.cancel_bagrada_link();
        }
        if do_unlink {
            self.unlink_bagrada_account();
        }
        if let Some(slug) = apply_slug {
            self.apply_bagrada_title_slug(&slug);
        }
        if reset_base {
            self.apply_bagrada_base_url(DEFAULT_BAGRADA_RANK_SERVER_BASE, Some(&ctx));
        } else if let Some(base) = apply_base {
            self.apply_bagrada_base_url(&base, Some(&ctx));
        }
    }

    fn collect_selected_room_games(&self) -> Vec<DisplayGameRow> {
        let Some(sel_inst) = self.bagrada.selected_instance_id else {
            return Vec::new();
        };
        if self.bagrada.connected_instance_id() == Some(sel_inst) {
            return self
                .bagrada
                .listings
                .iter()
                .map(|l| {
                    let host_user_id = u32::try_from(l.host).ok().filter(|&id| id > 0);
                    let host_display = self
                        .bagrada
                        .member_name(l.host)
                        .map(str::to_owned)
                        .unwrap_or_else(|| {
                            if l.host > 0 {
                                format!("#{}", l.host)
                            } else {
                                "—".to_owned()
                            }
                        });
                    DisplayGameRow {
                        host_user_id,
                        host_display,
                        title_slug: l.title.clone(),
                        title_badge: bagrada_title_label(&l.title),
                        target_game: game_from_bagrada_title(&l.title),
                        name: l.name.clone(),
                        map: if l.map.trim().is_empty() {
                            "—".to_owned()
                        } else {
                            l.map.clone()
                        },
                        mode: if l.mode.trim().is_empty() {
                            "—".to_owned()
                        } else {
                            l.mode.clone()
                        },
                        players_display: if l.max_players > 0 {
                            format!("{}/{}", l.players, l.max_players)
                        } else {
                            l.players.to_string()
                        },
                        in_progress: l.in_progress,
                        joinable: l.joinable && !l.in_progress,
                    }
                })
                .collect();
        }

        let Some(room) = self
            .bagrada
            .instances
            .iter()
            .find(|i| i.instance_id == sel_inst)
            .and_then(StatusInstance::primary_room)
        else {
            return Vec::new();
        };
        let previews: Vec<StatusGamePreview> = room.game_previews();
        previews
            .into_iter()
            .map(|g| {
                let target_game = if g.title.trim().is_empty() {
                    Some(Game::Myth2)
                } else {
                    game_from_bagrada_title(&g.title)
                };
                let title_badge = if g.title.trim().is_empty() {
                    "Myth II".to_owned()
                } else {
                    bagrada_title_label(&g.title)
                };
                let host_display = if !g.host_name.is_empty() {
                    g.host_name
                } else if let Some(uid) = g.host_user_id {
                    format!("#{uid}")
                } else {
                    "—".to_owned()
                };
                let players_display = match (g.players, g.max_players) {
                    (Some(p), Some(m)) if m > 0 => format!("{p}/{m}"),
                    (Some(p), _) => p.to_string(),
                    _ => "—".to_owned(),
                };
                let joinable = g.joinable.unwrap_or(!g.in_progress) && !g.in_progress;
                DisplayGameRow {
                    host_user_id: g.host_user_id,
                    host_display,
                    title_slug: g.title,
                    title_badge,
                    target_game,
                    name: g.name,
                    map: if g.map.is_empty() {
                        "—".to_owned()
                    } else {
                        g.map
                    },
                    mode: if g.mode.is_empty() {
                        "—".to_owned()
                    } else {
                        g.mode
                    },
                    players_display,
                    in_progress: g.in_progress,
                    joinable,
                }
            })
            .collect()
    }

    fn render_bagrada_games_card(&mut self, ui: &mut egui::Ui) {
        let palette = LauncherPalette::for_ui(ui);
        let selected_room_id = self.bagrada.selected_room_id();
        let rows = self.collect_selected_room_games();
        let mut pending_join: Option<(Game, Vec<OsString>)> = None;

        Self::section_frame(
            ui,
            "Hosted Games (All Titles)",
            Some(
                "One-click Join switches to that Myth title's preset and plugin profile and enters the hosted lobby.",
            ),
            |ui| {
                if rows.is_empty() {
                    ui.label(
                        RichText::new("No hosted games are currently listed in this room.")
                            .italics()
                            .color(palette.muted_text),
                    );
                    return;
                }

                egui::Grid::new("bagrada_hosted_games_grid")
                    .num_columns(8)
                    .striped(true)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        for hdr in [
                            "Title", "Game", "Host", "Map", "Mode", "Players", "Status", "",
                        ] {
                            ui.label(
                                RichText::new(hdr)
                                    .small()
                                    .strong()
                                    .color(palette.secondary_text),
                            );
                        }
                        ui.end_row();

                        for (idx, row) in rows.iter().enumerate() {
                            draw_pill_badge(
                                ui,
                                &row.title_badge,
                                palette.info_banner_bg,
                                palette.info_banner_border,
                                palette.info_banner_text,
                            );
                            ui.label(RichText::new(&row.name).strong().color(palette.body_text));
                            ui.label(
                                RichText::new(&row.host_display).color(palette.secondary_text),
                            );
                            ui.label(RichText::new(&row.map).color(palette.body_text));
                            ui.label(RichText::new(&row.mode).color(palette.secondary_text));
                            ui.label(
                                RichText::new(&row.players_display)
                                    .monospace()
                                    .color(palette.body_text),
                            );
                            let (status_label, status_color) = if row.in_progress {
                                ("In Progress", palette.status_warn_text)
                            } else if row.joinable {
                                ("Open", palette.status_ok_text)
                            } else {
                                ("Closed", palette.muted_text)
                            };
                            ui.label(
                                RichText::new(status_label)
                                    .small()
                                    .strong()
                                    .color(status_color),
                            );

                            match (selected_room_id, row.target_game) {
                                (Some(room_id), Some(target_game)) => {
                                    let play_check = self.can_play_game(target_game);
                                    let can_join = row.joinable && play_check.is_ok();
                                    let disabled_reason = if !row.joinable {
                                        if row.in_progress {
                                            "Game is already in progress.".to_owned()
                                        } else {
                                            "Game lobby is closed.".to_owned()
                                        }
                                    } else {
                                        play_check.err().unwrap_or_default()
                                    };
                                    let btn = egui::Button::new(
                                        RichText::new("Join").small().strong().color(if can_join {
                                            palette.play_enabled_text
                                        } else {
                                            palette.play_disabled_text
                                        }),
                                    )
                                    .fill(if can_join {
                                        palette.play_enabled_bg
                                    } else {
                                        palette.play_disabled_bg
                                    });
                                    let resp = ui
                                        .push_id(("bagrada_join_btn", idx), |ui| {
                                            ui.add_enabled(can_join, btn)
                                        })
                                        .inner;
                                    if !can_join {
                                        resp.clone().on_disabled_hover_text(disabled_reason);
                                    } else {
                                        resp.clone().on_hover_text(format!(
                                            "Launch {} and join `{}` in Room {room_id}",
                                            game_short_label(target_game),
                                            row.name
                                        ));
                                    }
                                    if resp.clicked() {
                                        let args = build_metaserver_join_args(
                                            room_id,
                                            row.host_user_id,
                                            Some(&row.name),
                                        );
                                        pending_join = Some((target_game, args));
                                    }
                                }
                                (_, None) => {
                                    ui.add_enabled(false, egui::Button::new("External"))
                                        .on_disabled_hover_text(format!(
                                            "Hosted by external Bagrada API title `{}`.",
                                            row.title_slug
                                        ));
                                }
                                (None, Some(_)) => {
                                    ui.add_enabled(false, egui::Button::new("Join"))
                                        .on_disabled_hover_text("Select a room first.");
                                }
                            }
                            ui.end_row();
                        }
                    });
            },
        );

        if let Some((target_game, args)) = pending_join {
            let ctx = ui.ctx().clone();
            self.launch_bagrada_metaserver_game(&ctx, target_game, &args);
        }
    }

    fn render_bagrada_members_and_chat_card(&mut self, ui: &mut egui::Ui) {
        let palette = LauncherPalette::for_ui(ui);
        let sel_inst = self.bagrada.selected_instance_id;
        let live_for_selected =
            sel_inst.is_some() && self.bagrada.connected_instance_id() == sel_inst;
        let is_connected = self.bagrada.is_connected();

        let preview_players: Vec<StatusPlayerPreview> = if live_for_selected {
            Vec::new()
        } else {
            sel_inst
                .and_then(|id| self.bagrada.instances.iter().find(|i| i.instance_id == id))
                .and_then(StatusInstance::primary_room)
                .map(crate::bagrada_api::StatusRoom::player_previews)
                .unwrap_or_default()
        };

        let mut send_now = false;

        Self::section_frame(
            ui,
            "Room Members & Chat",
            Some(
                "Click a room member to whisper or target moderation dot-commands (.mute, .block). Room chat reaches Myth players and Bagrada's Discord.",
            ),
            |ui| {
                let wide = ui.available_width() >= 680.0;
                if wide {
                    ui.horizontal_top(|ui| {
                        let members_w = 245.0;
                        ui.allocate_ui_with_layout(
                            Vec2::new(members_w, 300.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                self.render_bagrada_members_list(
                                    ui,
                                    &palette,
                                    live_for_selected,
                                    &preview_players,
                                    true,
                                );
                            },
                        );
                        ui.separator();
                        ui.vertical(|ui| {
                            ui.set_width(ui.available_width());
                            send_now |= self.render_bagrada_chat_panel(ui, &palette, is_connected);
                        });
                    });
                } else {
                    self.render_bagrada_members_list(
                        ui,
                        &palette,
                        live_for_selected,
                        &preview_players,
                        false,
                    );
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(6.0);
                    send_now |= self.render_bagrada_chat_panel(ui, &palette, is_connected);
                }
            },
        );

        if send_now {
            self.send_bagrada_chat_input();
        }
    }

    fn render_bagrada_members_list(
        &mut self,
        ui: &mut egui::Ui,
        palette: &LauncherPalette,
        live_for_selected: bool,
        preview_players: &[StatusPlayerPreview],
        side_by_side: bool,
    ) {
        let count_label = if live_for_selected {
            format!("Members ({})", self.bagrada.members.len())
        } else {
            format!("Lobby Preview ({})", preview_players.len())
        };
        ui.label(
            RichText::new(count_label)
                .size(13.5)
                .strong()
                .color(palette.secondary_text),
        );
        ui.add_space(4.0);

        egui::Frame::new()
            .fill(palette.chrome_bg)
            .stroke(Stroke::new(1.0, palette.card_border))
            .inner_margin(Margin::same(6))
            .corner_radius(CornerRadius::same(6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::vertical()
                    .id_salt("bagrada_members_scroll")
                    .max_height(if side_by_side { 260.0 } else { 160.0 })
                    .auto_shrink([false, !side_by_side])
                    .show(ui, |ui| {
                        if live_for_selected {
                            if self.bagrada.members.is_empty() {
                                ui.label(
                                    RichText::new("No members in room.")
                                        .size(13.0)
                                        .italics()
                                        .color(palette.muted_text),
                                );
                                return;
                            }
                            let snapshot = self.bagrada.members.clone();
                            for m in &snapshot {
                                let selected = self.bagrada.selected_member_id == Some(m.user_id);
                                let row = ui.scope_builder(
                                    egui::UiBuilder::new()
                                        .id_salt(("bagrada_member", m.user_id))
                                        .sense(egui::Sense::click()),
                                    |ui| {
                                        let hovered = ui.response().hovered();
                                        let fill = if selected {
                                            palette.card_selected_bg
                                        } else if hovered {
                                            palette.card_hover_bg
                                        } else {
                                            Color32::TRANSPARENT
                                        };
                                        egui::Frame::new()
                                            .fill(fill)
                                            .inner_margin(Margin::symmetric(5, 3))
                                            .corner_radius(CornerRadius::same(4))
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.style_mut().interaction.selectable_labels =
                                                    false;
                                                ui.horizontal_wrapped(|ui| {
                                                    if !m.system {
                                                        draw_color_swatch(
                                                            ui,
                                                            palette,
                                                            m.primary_color,
                                                        );
                                                    }
                                                    let badge =
                                                        member_tag_badge(&m.tag, &m.game, m.system);
                                                    if !badge.is_empty() {
                                                        ui.label(
                                                            RichText::new(badge)
                                                                .size(12.5)
                                                                .monospace()
                                                                .color(palette.accent_text),
                                                        );
                                                    }
                                                    ui.label(
                                                        RichText::new(&m.name)
                                                            .size(13.5)
                                                            .strong()
                                                            .color(palette.body_text),
                                                    );
                                                    if !m.team.trim().is_empty() {
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "({})",
                                                                m.team.trim()
                                                            ))
                                                            .small()
                                                            .color(palette.muted_text),
                                                        );
                                                    }
                                                    if m.in_game {
                                                        ui.label(
                                                            RichText::new("in game")
                                                                .small()
                                                                .italics()
                                                                .color(palette.status_warn_text),
                                                        );
                                                    }
                                                });
                                            });
                                    },
                                );
                                if row.response.clicked() && !m.system {
                                    if selected {
                                        self.bagrada.selected_member_id = None;
                                        self.bagrada.whisper_mode = false;
                                    } else {
                                        self.bagrada.selected_member_id = Some(m.user_id);
                                        self.bagrada.whisper_mode = true;
                                    }
                                }
                            }
                        } else if preview_players.is_empty() {
                            ui.label(
                                RichText::new(
                                    "Connect room chat to view live members, or refresh status.",
                                )
                                .size(13.0)
                                .italics()
                                .color(palette.muted_text),
                            );
                        } else {
                            for p in preview_players {
                                ui.horizontal_wrapped(|ui| {
                                    if let Some(rgb) = p.primary_color {
                                        draw_color_swatch(ui, palette, rgb);
                                    }
                                    let badge = member_tag_badge(&p.tag, &p.game, false);
                                    if !badge.is_empty() {
                                        ui.label(
                                            RichText::new(badge)
                                                .size(12.5)
                                                .monospace()
                                                .color(palette.accent_text),
                                        );
                                    }
                                    ui.label(
                                        RichText::new(&p.name)
                                            .size(13.5)
                                            .strong()
                                            .color(palette.body_text),
                                    );
                                    if !p.team.trim().is_empty() {
                                        ui.label(
                                            RichText::new(format!("({})", p.team.trim()))
                                                .small()
                                                .color(palette.muted_text),
                                        );
                                    }
                                    if p.in_game {
                                        ui.label(
                                            RichText::new("in game")
                                                .small()
                                                .italics()
                                                .color(palette.status_warn_text),
                                        );
                                    }
                                });
                            }
                        }
                    });
            });
    }

    fn render_bagrada_chat_panel(
        &mut self,
        ui: &mut egui::Ui,
        palette: &LauncherPalette,
        is_connected: bool,
    ) -> bool {
        let mut send_now = false;

        egui::Frame::new()
            .fill(palette.chrome_bg)
            .stroke(Stroke::new(1.0, palette.card_border))
            .inner_margin(Margin::same(8))
            .corner_radius(CornerRadius::same(6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::vertical()
                    .id_salt("bagrada_chat_scroll")
                    .stick_to_bottom(true)
                    .max_height(260.0)
                    .min_scrolled_height(180.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        if self.bagrada.chat_log.is_empty() {
                            let placeholder = if is_connected {
                                "Connected to Bagrada room chat. Type below to chat or run .help."
                            } else {
                                "Link your Bagrada account and click Connect Room Chat to join live room chat."
                            };
                            ui.add(
                                egui::Label::new(
                                    RichText::new(placeholder)
                                        .size(13.5)
                                        .italics()
                                        .color(palette.muted_text),
                                )
                                .wrap(),
                            );
                        } else {
                            for line in &self.bagrada.chat_log {
                                match line {
                                    BagradaChatLine::Chat { name, text, .. } => {
                                        let job = chat_line_layout_job(
                                            &format!("{name}: "),
                                            palette.title_text,
                                            text,
                                            palette.body_text,
                                            false,
                                        );
                                        ui.add(egui::Label::new(job).wrap());
                                    }
                                    BagradaChatLine::WhisperIn { name, text, .. } => {
                                        let job = chat_line_layout_job(
                                            &format!("[whisper from {name}]: "),
                                            palette.accent_text,
                                            text,
                                            palette.accent_text,
                                            true,
                                        );
                                        ui.add(egui::Label::new(job).wrap());
                                    }
                                    BagradaChatLine::WhisperOut { to_name, text, .. } => {
                                        let job = chat_line_layout_job(
                                            &format!("[whisper to {to_name}]: "),
                                            palette.accent_text,
                                            text,
                                            palette.accent_text,
                                            true,
                                        );
                                        ui.add(egui::Label::new(job).wrap());
                                    }
                                    BagradaChatLine::Notice { text, is_error } => {
                                        let color = if *is_error {
                                            palette.status_warn_text
                                        } else {
                                            palette.secondary_text
                                        };
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(format!("* {text}"))
                                                    .size(13.5)
                                                    .color(color),
                                            )
                                            .wrap(),
                                        );
                                    }
                                }
                            }
                        }
                    });
            });

        ui.add_space(6.0);
        let selected_target = self.bagrada.selected_member_id.map(|uid| {
            let name = self.bagrada.member_name(uid).unwrap_or("Player").to_owned();
            (uid, name)
        });
        if let Some((_, ref target_name)) = selected_target {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!("Target: {target_name}"))
                        .small()
                        .strong()
                        .color(palette.accent_text),
                );
                if ui
                    .selectable_label(self.bagrada.whisper_mode, RichText::new("Whisper").small())
                    .clicked()
                {
                    self.bagrada.whisper_mode = true;
                }
                if ui
                    .selectable_label(
                        !self.bagrada.whisper_mode,
                        RichText::new("Room Chat / Command").small(),
                    )
                    .clicked()
                {
                    self.bagrada.whisper_mode = false;
                }
                if ui.small_button("Clear Target").clicked() {
                    self.bagrada.selected_member_id = None;
                    self.bagrada.whisper_mode = false;
                }
            });
            ui.add_space(4.0);
        }

        let hint = match (&selected_target, self.bagrada.whisper_mode) {
            (_, _) if !is_connected => "Connect room chat to send messages...".to_owned(),
            (Some((_, name)), true) => format!("Whisper to {name}..."),
            (Some((_, name)), false) => {
                format!("Say to room (target: {name} for .mute / .block)...")
            }
            (None, _) => "Say to room (or .help, .time, .mutelist)...".to_owned(),
        };

        ui.add_enabled_ui(is_connected, |ui| {
            ui.horizontal(|ui| {
                let send_btn_reserve = 66.0;
                let input_w = (ui.available_width() - send_btn_reserve).max(120.0);
                let resp = ui.add_sized(
                    Vec2::new(input_w, 28.0),
                    egui::TextEdit::singleline(&mut self.bagrada.chat_input)
                        .font(egui::FontId::new(13.5, egui::FontFamily::Proportional))
                        .hint_text(hint),
                );
                if self.bagrada.refocus_chat_input {
                    resp.request_focus();
                    self.bagrada.refocus_chat_input = false;
                }
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    send_now = true;
                }
                let can_send = is_connected && !self.bagrada.chat_input.trim().is_empty();
                if ui
                    .add_enabled(can_send, egui::Button::new("Send"))
                    .clicked()
                {
                    send_now = true;
                }
            });
        });

        send_now
    }
}
