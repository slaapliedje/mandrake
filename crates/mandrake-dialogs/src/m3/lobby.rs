use std::sync::Arc;

use mandrake_common::FourCC;
use mandrake_session::chat_commands as dot;
use mandrake_session::net::{
    ChatTo, HOST_ID, LobbyScreen, NetPostgame, NetScreen, PlayerData, Plugin,
};
use mandrake_session::saves::{AUTOSAVE_PREFIX, LocalZone, autosave_name};
use mandrake_session::{Action, FilmDetails, FilmPages, Screen, Text};
use mandrake_tag::font::text_flags;
use mandrake_view::interface_bitmap::InterfaceArt;

use super::modals::close_if_top;
use super::net::{
    OKDI, OKDI_OK, PROG_BAR, PROG_CANCEL, PROG_TEXT, open_okdi, open_progress_modal, style_m3_edit,
    update_progress_modal,
};
use super::options::OptionsPanel;
use super::postgame::POCR;
use super::{TEXT_COLOR, open_panel, style_static};
use crate::controls::button::button_flags;
use crate::controls::carnage::{CarnageText, Page};
use crate::controls::item_flags;
use crate::controls::list::list_flags;
use crate::controls::lobby_rows::PlayerRow;
use crate::core::{Dialog, DialogStack, dialog_flags};
use crate::resources::Resources;
use crate::screens::lobby::{TEAM_ROW, chat_color, until_nul};
use crate::screens::{OpenScreen, ScreenFrame};

pub const NEMA: FourCC = FourCC(*b"nema");
pub const PLLI: FourCC = FourCC(*b"plli");
pub const GASA: FourCC = FourCC(*b"gasa");
pub const GARE: FourCC = FourCC(*b"gare");

const BG_ART: FourCC = FourCC(*b"JBG1");
const JTAB_ART: FourCC = FourCC(*b"JTab");
const NEPI_ART: FourCC = FourCC(*b"nepi");
const DEFAULT_MAP_ART: FourCC = FourCC(*b"LM00");
const STLI_INMN: FourCC = FourCC(*b"inmn");

pub const NEMA_CHAT_EDIT: i16 = 2;
pub const NEMA_LEAVE: i16 = 3;
pub const NEMA_SEND: i16 = 4;
pub const NEMA_TEAM: i16 = 5;
pub const NEMA_TEAM_LOCK: i16 = 6;
pub const NEMA_BOOT: i16 = 7;
pub const NEMA_CLOSE_GAME: i16 = 8;
pub const NEMA_HOST_OPTIONS: i16 = 9;
pub const NEMA_READY_START: i16 = 10;
pub const NEMA_SAVE_FILM: i16 = 11;
pub const NEMA_CHAT_LOG: i16 = 444;

pub const PLLI_LIST: i16 = 555;
const PLLI_HEADER: i16 = 1001;

pub const GASA_GAME: i16 = 4444;

pub const GARE_FIRST_TAB: i16 = 1;
pub const GARE_LAST_TAB: i16 = 7;
pub const GARE_STATS: i16 = 1040;
pub const GARE_GRAPH: i16 = 1041;
pub const GARE_HEADER: i16 = 1042;

const STRING_JOIN_TEAM: usize = 0;
const STRING_CLOSE_GAME: usize = 15;
const STRING_OPEN_GAME: usize = 16;
const STRING_NOT_CONNECTED: usize = 22;
const STRING_LOCK_TEAM: usize = 32;
const STRING_UNLOCK_TEAM: usize = 33;
const STRING_UNREADY: usize = 35;
const STRING_READY: usize = 36;

const HOST_TEXT: &[u8] = b"host";
const UNKNOWN_LATENCY: &[u8] = b"---";
const LATENCY_SHOWN_BELOW: u16 = 1000;
const CHAT_MAX: usize = 255;

const JTAB_LONG_SEQ: i32 = 0;
const JTAB_SHORT_SEQ: i32 = 3;
const JTAB_SHORT_DOWN_SEQ: i32 = 4;

fn recording_time_string(unix_secs: i64) -> Vec<u8> {
    autosave_name(unix_secs, &LocalZone::system())[AUTOSAVE_PREFIX.len()..].to_vec()
}

fn style_jtab_button(
    dialog: &mut Dialog,
    id: i16,
    art: Option<Arc<InterfaceArt>>,
    seq: i32,
    font_slot: usize,
    res: &Resources,
) {
    let family = res.m3_font(font_slot).cloned();
    if let Some((item, button)) = dialog.control_mut(id).and_then(|c| c.button_mut()) {
        button.set_flags(button_flags::TOP_LEFT | button_flags::NO_SHADOW);
        button.set_shape(item, art, seq);
        button.set_text_color(item, TEXT_COLOR);
        button.set_font(item, family);
    }
}

fn right_column(p: &PlayerData, latency: Option<u16>) -> Vec<u8> {
    match latency {
        None => Vec::new(),
        Some(_) if p.net_id == HOST_ID => HOST_TEXT.to_vec(),
        Some(ms) if ms < LATENCY_SHOWN_BELOW => format!("{ms:3}ms").into_bytes(),
        Some(_) => UNKNOWN_LATENCY.to_vec(),
    }
}

fn build_player_rows(lobby: &LobbyScreen<'_>, show_ready: bool) -> Vec<PlayerRow> {
    let mut rows = Vec::new();
    for p in lobby.listed() {
        let c = p.appearance.colors;
        let base = PlayerRow {
            id: p.net_id,
            icon: p.appearance.field_00 as i16,
            name: until_nul(&p.appearance.name).to_vec(),
            colors: [[c[0], c[1], c[2], c[3]], [c[4], c[5], c[6], c[7]]],
            ready: show_ready && p.ready != 0,
            host: show_ready && p.net_id == HOST_ID,
            in_team: p.team != -1,
            heading: false,
            right: right_column(&p, lobby.show_ping.then(|| lobby.latency(p.net_id))),
            right_under_bar: false,
            rank_icon: None,
            is_buddy: false,
            is_gagged: false,
            is_admin_watermark: false,
            dimmed: false,
        };
        if p.team != -1 && p.team == p.net_id {
            rows.push(PlayerRow {
                id: TEAM_ROW | p.net_id,
                name: until_nul(&p.appearance.team_name).to_vec(),
                heading: true,
                right: Vec::new(),
                ..base.clone()
            });
        }
        rows.push(base);
    }
    rows
}

fn selected_plli_row(stack: &DialogStack) -> Option<i32> {
    stack.find(PLLI)?.selected_list_value(PLLI_LIST)
}

fn selected_plli_player(stack: &DialogStack) -> Option<i32> {
    selected_plli_row(stack).map(|v| v & !TEAM_ROW)
}

fn build_nema(res: &mut Resources) -> Option<Dialog> {
    let mut dialog = open_panel(NEMA, Some(BG_ART), 0, res)?;
    let jtab = res.art(JTAB_ART);

    for id in [
        NEMA_LEAVE,
        NEMA_HOST_OPTIONS,
        NEMA_READY_START,
        NEMA_SAVE_FILM,
    ] {
        style_jtab_button(&mut dialog, id, jtab.clone(), JTAB_LONG_SEQ, 3, res);
    }
    for id in [NEMA_TEAM, NEMA_TEAM_LOCK, NEMA_BOOT, NEMA_CLOSE_GAME] {
        style_jtab_button(&mut dialog, id, jtab.clone(), JTAB_SHORT_SEQ, 2, res);
    }

    // Keep Hidden Send Button live for Return-key dispatch without rendering a visible chrome rect.
    if let Some((item, button)) = dialog.control_mut(NEMA_SEND).and_then(|c| c.button_mut()) {
        button.set_no_shape(item, 0, 0);
        button.set_caption(item, b"");
        item.flags |= item_flags::REPORT_AT_PRESS;
    }

    if let Some(chat) = dialog.list_mut(NEMA_CHAT_LOG) {
        chat.set_flag(list_flags::FRAME, false);
        chat.set_flag(list_flags::FOCUS_RING, false);
        chat.set_flag(list_flags::TILED_TRACK, false);
        chat.set_font(res.m3_font(4).cloned());
    }

    style_m3_edit(&mut dialog, NEMA_CHAT_EDIT, 4, TEXT_COLOR, CHAT_MAX, res);
    dialog.set_focus(NEMA_CHAT_EDIT);
    dialog.set_default_item(NEMA_SEND);
    dialog.set_cancel_item(NEMA_LEAVE);
    dialog.set_enabled(NEMA_SEND, true);
    dialog.set_visible(NEMA_SAVE_FILM, false);
    dialog.set_button_caption(NEMA_TEAM, b"Team");
    dialog.set_button_caption(NEMA_TEAM_LOCK, b"Lock");
    dialog.set_button_caption(NEMA_BOOT, b"Boot");
    dialog.set_button_caption(NEMA_CLOSE_GAME, b"Close");
    Some(dialog)
}

fn build_plli(res: &mut Resources) -> Option<Dialog> {
    let mut dialog = open_panel(PLLI, None, dialog_flags::TRANSPARENT, res)?;
    dialog.add_control(
        FourCC(*b"stat"),
        PLLI_HEADER,
        mandrake_tag::Rect::new(4, 10, 36, 532),
        b"PLAYERS",
        res,
    );
    style_static(
        &mut dialog,
        PLLI_HEADER,
        3,
        Some(text_flags::COLOR_CODES),
        res,
    );
    if let Some(list) = dialog.list_mut(PLLI_LIST) {
        list.set_flag(list_flags::FRAME, false);
        list.set_flag(list_flags::FOCUS_RING, false);
        list.set_flag(list_flags::TILED_TRACK, false);
        list.set_font(res.m3_font(4).cloned());
        list.set_player_name_padding(4);
    }
    Some(dialog)
}

fn show_gasa_details(dialog: &mut Dialog, details: Option<FilmDetails>, res: &mut Resources) {
    let art = details.as_ref().and_then(|d| {
        d.game
            .art
            .and_then(|art_id| res.art_of_plugins(&d.game.art_plugins, art_id))
            .filter(|a| a.bitmap(0, -1, 0).is_some())
    });
    let fallback = res
        .art(DEFAULT_MAP_ART)
        .or_else(|| res.art(crate::controls::game::NO_ART));
    if let Some((item, game)) = dialog.control_mut(GASA_GAME).and_then(|c| c.game_mut()) {
        game.set_m3(item, true);
        game.set_font(item, res.m3_font(4).cloned());
        game.set_description(item, details, art.or(fallback));
    }
}

const fn gare_page_of(tab: i16) -> Page {
    match tab - GARE_FIRST_TAB {
        0 => Page::Stats(0),
        1 => Page::Stats(1),
        t => Page::Graph(t - 2),
    }
}

fn gare_page_valid(pages: &FilmPages, page: Page) -> bool {
    match page {
        Page::Stats(0) => true,
        Page::Stats(_) => pages.perm.is_some(),
        Page::Graph(g) => usize::try_from(g)
            .ok()
            .and_then(|g| pages.graphs.get(g))
            .is_some_and(Option::is_some),
    }
}

struct GarePanel {
    dialog_id: FourCC,
    text: CarnageText,
    pages: FilmPages,
    jtab: Option<Arc<InterfaceArt>>,
    active_tab: i16,
    saved_replay: bool,
    disconnected_notice_added: bool,
}

impl GarePanel {
    fn open(post: &NetPostgame, res: &mut Resources, stack: &mut DialogStack) -> Option<Self> {
        let jtab = res.art(JTAB_ART);
        let m3_font = res.m3_font(2).or_else(|| res.font(0)).cloned();
        let text = CarnageText::new_m3(res);
        let pages = post.report.pages.clone().unwrap_or_default();

        let (dialog_id, mut dialog) = if let Some(d) =
            open_panel(GARE, None, dialog_flags::TRANSPARENT, res)
        {
            (GARE, d)
        } else {
            let mut d = open_panel(POCR, Some(FourCC(*b"infs")), dialog_flags::TRANSPARENT, res)?;
            d.move_to(641, 81);
            (POCR, d)
        };

        let (stats_id, _graph_id, header_id, first_tab, last_tab) = if dialog_id == GARE {
            (
                GARE_STATS,
                GARE_GRAPH,
                GARE_HEADER,
                GARE_FIRST_TAB,
                GARE_LAST_TAB,
            )
        } else {
            (2, 3, 4, 5, 11)
        };

        if let Some(list) = dialog.list_mut(stats_id) {
            list.set_flag(list_flags::FRAME, false);
            list.set_flag(list_flags::NO_ROW_CLICKS, true);
            list.set_font(m3_font.clone());
        }
        if let Some((item, header)) = dialog
            .control_mut(header_id)
            .and_then(|c| c.carnage_header_mut())
        {
            header.set_text(item, text.clone());
        }
        for tab in first_tab..=last_tab {
            let page = gare_page_of(GARE_FIRST_TAB + (tab - first_tab));
            if let Some((item, button)) = dialog.control_mut(tab).and_then(|c| c.button_mut()) {
                button.set_flags(
                    button_flags::TOP_LEFT | button_flags::NO_SHADOW | button_flags::STICKS,
                );
                button.set_shape(item, jtab.clone(), JTAB_SHORT_SEQ);
                button.set_text_color(item, TEXT_COLOR);
                button.set_font(item, m3_font.clone());
            }
            dialog.set_enabled(tab, gare_page_valid(&pages, page));
        }

        let mut panel = Self {
            dialog_id,
            text,
            pages,
            jtab,
            active_tab: first_tab,
            saved_replay: false,
            disconnected_notice_added: false,
        };
        panel.show_tab(&mut dialog, first_tab);
        stack.push(dialog);
        Some(panel)
    }

    fn show_tab(&mut self, dialog: &mut Dialog, tab: i16) {
        let (stats_id, graph_id, header_id, first_tab, last_tab) = if self.dialog_id == GARE {
            (
                GARE_STATS,
                GARE_GRAPH,
                GARE_HEADER,
                GARE_FIRST_TAB,
                GARE_LAST_TAB,
            )
        } else {
            (2, 3, 4, 5, 11)
        };
        let page = gare_page_of(GARE_FIRST_TAB + (tab - first_tab));
        if !gare_page_valid(&self.pages, page) {
            return;
        }
        self.active_tab = tab;
        match page {
            Page::Stats(n) => {
                dialog.set_visible(stats_id, true);
                dialog.set_visible(graph_id, false);
                let rows = dialog
                    .control(stats_id)
                    .map(|c| self.text.stats_rows(&self.pages, n, c.item.rect));
                if let (Some(rows), Some(control)) = (rows.clone(), dialog.control_mut(stats_id)) {
                    control.item.dirty = true;
                    if let Some(list) = control.list_mut() {
                        list.set_carnage_rows(rows);
                    }
                }
                if let Some((item, header)) = dialog
                    .control_mut(header_id)
                    .and_then(|c| c.carnage_header_mut())
                {
                    header.set_page(item, page, rows.as_ref());
                }
            }
            Page::Graph(g) => {
                dialog.set_visible(stats_id, false);
                dialog.set_visible(graph_id, true);
                let shown = self.pages.graphs.get(g as usize).cloned().flatten();
                if let Some((item, graph)) = dialog
                    .control_mut(graph_id)
                    .and_then(|c| c.carnage_graph_mut())
                {
                    graph.set_graph(item, g, shown);
                }
                if let Some((item, header)) = dialog
                    .control_mut(header_id)
                    .and_then(|c| c.carnage_header_mut())
                {
                    header.set_page(item, page, None);
                }
            }
        }
        for t in first_tab..=last_tab {
            let seq = if t == tab {
                JTAB_SHORT_DOWN_SEQ
            } else {
                JTAB_SHORT_SEQ
            };
            if let Some((item, button)) = dialog.control_mut(t).and_then(|c| c.button_mut()) {
                button.set_shape(item, self.jtab.clone(), seq);
                button.set_state(item, 0);
            }
        }
    }

    fn close(self, stack: &mut DialogStack) {
        close_if_top(stack, self.dialog_id);
    }
}

enum RightPanel {
    Staging { details: Option<Box<FilmDetails>> },
    Options(Box<OptionsPanel>),
    Results(Box<GarePanel>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum OverlayModal {
    MissingPlugins(Vec<Plugin>),
    Downloading,
    LobbyFailed(Vec<u8>),
}

pub fn open(
    screen: &NetScreen<'_>,
    res: &mut Resources,
    stack: &mut DialogStack,
) -> Option<Box<dyn OpenScreen>> {
    let nema = build_nema(res)?;
    stack.push(nema);
    if let Some(plli) = build_plli(res) {
        stack.push(plli);
    }

    let nepi = res.art(NEPI_ART);
    let mut state = LobbyComposite {
        nepi,
        rows: Vec::new(),
        last_players: Vec::new(),
        last_latencies: Vec::new(),
        last_show_ready: true,
        chat_lines: 0,
        reply_lines: 0,
        right: None,
        modal: None,
        modal_dialog: None,
        modal_text_id: PROG_TEXT,
        modal_bar_id: PROG_BAR,
        modal_cancel_id: PROG_CANCEL,
    };

    state.ensure_right(screen, res, stack);
    if let Some(lobby) = lobby_of(screen) {
        let show_ready = !matches!(screen, NetScreen::Postgame(..));
        state.sync_players(&lobby, show_ready, stack);
        state.sync_chat(&lobby, stack);
    }
    Some(Box::new(state))
}

fn lobby_of<'a>(screen: &'a NetScreen<'a>) -> Option<LobbyScreen<'a>> {
    match *screen {
        NetScreen::Lobby(l)
        | NetScreen::MissingPlugins(l, _)
        | NetScreen::Downloading(l, _)
        | NetScreen::LobbyFailed(l, _)
        | NetScreen::Postgame(_, l) => Some(l),
        _ => None,
    }
}

struct LobbyComposite {
    nepi: Option<Arc<InterfaceArt>>,
    rows: Vec<PlayerRow>,
    last_players: Vec<PlayerData>,
    last_latencies: Vec<(i32, u16)>,
    last_show_ready: bool,
    chat_lines: u64,
    reply_lines: u64,
    right: Option<RightPanel>,
    modal: Option<OverlayModal>,
    modal_dialog: Option<FourCC>,
    modal_text_id: i16,
    modal_bar_id: i16,
    modal_cancel_id: i16,
}

impl LobbyComposite {
    fn close_modal(&mut self, stack: &mut DialogStack) {
        if let Some(id) = self.modal_dialog.take() {
            close_if_top(stack, id);
        }
        self.modal = None;
    }

    fn close_right(&mut self, stack: &mut DialogStack) {
        self.close_modal(stack);
        match self.right.take() {
            Some(RightPanel::Staging { .. }) => close_if_top(stack, GASA),
            Some(RightPanel::Options(mut o)) => o.close(stack),
            Some(RightPanel::Results(g)) => g.close(stack),
            None => {}
        }
    }

    fn ensure_right(
        &mut self,
        screen: &NetScreen<'_>,
        res: &mut Resources,
        stack: &mut DialogStack,
    ) {
        match *screen {
            NetScreen::Lobby(l)
            | NetScreen::MissingPlugins(l, _)
            | NetScreen::Downloading(l, _)
            | NetScreen::LobbyFailed(l, _) => {
                if !matches!(self.right, Some(RightPanel::Staging { .. })) {
                    self.close_right(stack);
                    if let Some(mut gasa) = open_panel(GASA, None, dialog_flags::TRANSPARENT, res) {
                        show_gasa_details(&mut gasa, l.details.clone(), res);
                        stack.push(gasa);
                    }
                    self.right = Some(RightPanel::Staging {
                        details: l.details.clone().map(Box::new),
                    });
                } else if let Some(RightPanel::Staging { details }) = &mut self.right
                    && details.as_deref() != l.details.as_ref()
                {
                    *details = l.details.clone().map(Box::new);
                    if let Some(gasa) = stack.find_mut(GASA) {
                        show_gasa_details(gasa, l.details.clone(), res);
                    }
                }
            }
            NetScreen::GameOptions(opts) if !matches!(self.right, Some(RightPanel::Options(_))) => {
                self.close_right(stack);
                if let Some(panel) = OptionsPanel::open(opts, res, stack) {
                    self.right = Some(RightPanel::Options(Box::new(panel)));
                }
            }
            NetScreen::Postgame(post, _) if !matches!(self.right, Some(RightPanel::Results(_))) => {
                self.close_right(stack);
                if let Some(panel) = GarePanel::open(post, res, stack) {
                    self.right = Some(RightPanel::Results(Box::new(panel)));
                }
            }
            _ => {}
        }
    }

    fn sync_players(&mut self, lobby: &LobbyScreen<'_>, show_ready: bool, stack: &mut DialogStack) {
        let same = self.last_show_ready == show_ready
            && self.last_players == lobby.players
            && self.last_latencies == lobby.latencies;
        if same {
            return;
        }
        self.last_show_ready = show_ready;
        self.last_players.clone_from(&lobby.players);
        self.last_latencies = lobby.latencies.to_vec();
        let rows = build_player_rows(lobby, show_ready);
        if rows != self.rows {
            if let Some(plli) = stack.find_mut(PLLI) {
                if let Some(list) = plli.list_mut(PLLI_LIST) {
                    list.set_player_rows(rows.clone(), self.nepi.clone());
                }
                if let Some(c) = plli.control_mut(PLLI_LIST) {
                    c.item.dirty = true;
                }
                let header = format!(
                    "PLAYERS ({}/{})",
                    lobby.listed().len(),
                    lobby.description.parameters.max_players
                );
                plli.set_static_text(PLLI_HEADER, header.as_bytes());
            }
            self.rows = rows;
        }
    }

    fn sync_chat(&mut self, lobby: &LobbyScreen<'_>, stack: &mut DialogStack) {
        let Some(nema) = stack.find_mut(NEMA) else {
            return;
        };
        if lobby.chat.added() < self.chat_lines {
            self.chat_lines = 0;
        }
        for line in lobby.chat.since(self.chat_lines) {
            let color = chat_color(&self.rows, &line.name.0);
            if let Some(list) = nema.list_mut(NEMA_CHAT_LOG) {
                list.add_chat_of_kind(line.kind.code(), &line.name.0, color, &line.text.0);
            }
            if let Some(c) = nema.control_mut(NEMA_CHAT_LOG) {
                c.item.dirty = true;
            }
        }
        self.chat_lines = lobby.chat.added();

        if lobby.replies.added() < self.reply_lines {
            self.reply_lines = 0;
        }
        for line in lobby.replies.since(self.reply_lines) {
            let color = chat_color(&self.rows, &line.name.0);
            if let Some(list) = nema.list_mut(NEMA_CHAT_LOG) {
                list.add_chat_of_kind(line.kind.code(), &line.name.0, color, &line.text.0);
            }
            if let Some(c) = nema.control_mut(NEMA_CHAT_LOG) {
                c.item.dirty = true;
            }
        }
        self.reply_lines = lobby.replies.added();
    }

    fn sync_modal(&mut self, screen: &NetScreen<'_>, frame: &mut ScreenFrame<'_>) -> bool {
        let wanted = match *screen {
            NetScreen::MissingPlugins(_, missing) => {
                Some(OverlayModal::MissingPlugins(missing.to_vec()))
            }
            NetScreen::Downloading(_, _) => Some(OverlayModal::Downloading),
            NetScreen::LobbyFailed(_, failed) => {
                Some(OverlayModal::LobbyFailed(failed.text.0.clone()))
            }
            _ => None,
        };
        if wanted != self.modal {
            self.close_modal(frame.stack);
            match &wanted {
                Some(OverlayModal::MissingPlugins(missing)) => {
                    let msg = format_missing_plugins(missing);
                    if let Some(id) = open_okdi(b"PLUGIN NOT FOUND!", &msg, frame.res, frame.stack)
                    {
                        self.modal_dialog = Some(id);
                    }
                }
                Some(OverlayModal::Downloading) => {
                    let text = match *screen {
                        NetScreen::Downloading(_, dl) => dl.text().0,
                        _ => b"Downloading plugins...".to_vec(),
                    };
                    if let Some((id, text_id, bar_id, cancel_id)) =
                        open_progress_modal(&text, true, true, frame.res, frame.stack)
                    {
                        self.modal_dialog = Some(id);
                        self.modal_text_id = text_id;
                        self.modal_bar_id = bar_id;
                        self.modal_cancel_id = cancel_id;
                    }
                }
                Some(OverlayModal::LobbyFailed(msg)) => {
                    if let Some(id) = open_okdi(b"MULTIPLAY", msg, frame.res, frame.stack) {
                        self.modal_dialog = Some(id);
                    }
                }
                None => {}
            }
            self.modal = wanted;
        }
        let Some(modal) = &self.modal else {
            return false;
        };
        let Some(dlg_id) = self.modal_dialog else {
            return false;
        };
        match modal {
            OverlayModal::MissingPlugins(_) | OverlayModal::LobbyFailed(_) => {
                let ok_item = if dlg_id == OKDI { OKDI_OK } else { 2 };
                if frame
                    .hits
                    .iter()
                    .any(|h| h.dialog == dlg_id && h.item == ok_item)
                {
                    frame.out.actions.push(Action::Ok);
                }
            }
            OverlayModal::Downloading => {
                if let NetScreen::Downloading(_, dl) = *screen {
                    update_progress_modal(
                        frame.stack,
                        dlg_id,
                        self.modal_text_id,
                        self.modal_bar_id,
                        Some(&dl.text().0),
                        Some(dl.fraction()),
                    );
                }
                if frame
                    .hits
                    .iter()
                    .any(|h| h.dialog == dlg_id && h.item == self.modal_cancel_id)
                {
                    frame.out.actions.push(Action::Cancel);
                }
            }
        }
        true
    }

    fn update_nema_buttons(
        &self,
        screen: &NetScreen<'_>,
        stack: &mut DialogStack,
        res: &mut Resources,
    ) {
        let chosen_row = selected_plli_row(stack);
        let chosen_player = selected_plli_player(stack);
        let name_valid = match &self.right {
            Some(RightPanel::Options(o)) => o.name_valid(stack),
            _ => true,
        };
        let saved_replay = match &self.right {
            Some(RightPanel::Results(g)) => g.saved_replay,
            _ => false,
        };

        let Some(nema) = stack.find_mut(NEMA) else {
            return;
        };
        match *screen {
            NetScreen::Lobby(lobby) => {
                let host = lobby.host_controls;
                let team = lobby.team_button(chosen_player);
                nema.set_visible_if(NEMA_TEAM, true);
                nema.set_enabled_if(NEMA_TEAM, team.enabled);
                if let Some(idx) = team.name {
                    nema.set_button_caption_if_changed(
                        NEMA_TEAM,
                        res.string_line(STLI_INMN, STRING_JOIN_TEAM + idx),
                    );
                }
                let lock_enabled = lobby.player(lobby.local_id).is_some_and(|me| {
                    me.team == me.net_id && me.flags & mandrake_net::lobby::FLAG_NO_TEAM_CHANGE == 0
                });
                let locked = lobby
                    .player(lobby.local_id)
                    .is_some_and(|me| me.team_locked != 0);
                nema.set_visible_if(NEMA_TEAM_LOCK, true);
                nema.set_enabled_if(NEMA_TEAM_LOCK, lock_enabled);
                nema.set_button_caption_if_changed(
                    NEMA_TEAM_LOCK,
                    res.string_line(
                        STLI_INMN,
                        if locked {
                            STRING_UNLOCK_TEAM
                        } else {
                            STRING_LOCK_TEAM
                        },
                    ),
                );
                let heading = chosen_row.is_some_and(|v| v & TEAM_ROW != 0);
                let boot_ok = host
                    && !heading
                    && chosen_player.is_some_and(|id| mandrake_session::net::may_kick(&lobby, id));
                nema.set_visible_if(NEMA_BOOT, host);
                nema.set_enabled_if(NEMA_BOOT, boot_ok);
                nema.set_visible_if(NEMA_CLOSE_GAME, host);
                nema.set_enabled_if(NEMA_CLOSE_GAME, host);
                nema.set_button_caption_if_changed(
                    NEMA_CLOSE_GAME,
                    res.string_line(
                        STLI_INMN,
                        if lobby.locked {
                            STRING_OPEN_GAME
                        } else {
                            STRING_CLOSE_GAME
                        },
                    ),
                );
                nema.set_visible_if(NEMA_SAVE_FILM, false);
                nema.set_visible_if(NEMA_HOST_OPTIONS, host);
                nema.set_enabled_if(NEMA_HOST_OPTIONS, host);
                nema.set_button_caption_if_changed(NEMA_HOST_OPTIONS, b"Options");

                nema.set_visible_if(NEMA_READY_START, true);
                if host {
                    nema.set_button_caption_if_changed(NEMA_READY_START, b"Start Game");
                    nema.set_enabled_if(NEMA_READY_START, lobby.can_start);
                } else {
                    let ready_label = res.string_line(
                        STLI_INMN,
                        if lobby.ready() {
                            STRING_UNREADY
                        } else {
                            STRING_READY
                        },
                    );
                    let ready_label = if ready_label.is_empty() {
                        if lobby.ready() {
                            b"Unready".as_slice()
                        } else {
                            b"Ready".as_slice()
                        }
                    } else {
                        ready_label
                    };
                    nema.set_button_caption_if_changed(NEMA_READY_START, ready_label);
                    nema.set_enabled_if(NEMA_READY_START, true);
                }
                nema.set_enabled_if(NEMA_CHAT_EDIT, true);
                nema.set_enabled_if(NEMA_SEND, true);
                nema.set_button_caption_if_changed(NEMA_LEAVE, b"Leave");
            }
            NetScreen::GameOptions(_) => {
                for id in [
                    NEMA_TEAM,
                    NEMA_TEAM_LOCK,
                    NEMA_BOOT,
                    NEMA_CLOSE_GAME,
                    NEMA_SAVE_FILM,
                ] {
                    nema.set_enabled_if(id, false);
                }
                nema.set_visible_if(NEMA_SAVE_FILM, false);
                nema.set_visible_if(NEMA_HOST_OPTIONS, true);
                nema.set_enabled_if(NEMA_HOST_OPTIONS, true);
                nema.set_button_caption_if_changed(NEMA_HOST_OPTIONS, b"Cancel");
                nema.set_visible_if(NEMA_READY_START, true);
                nema.set_enabled_if(NEMA_READY_START, name_valid);
                nema.set_button_caption_if_changed(NEMA_READY_START, b"OK");
                nema.set_enabled_if(NEMA_SEND, true);
            }
            NetScreen::Postgame(post, _) => {
                for id in [NEMA_TEAM, NEMA_TEAM_LOCK, NEMA_BOOT, NEMA_CLOSE_GAME] {
                    nema.set_visible_if(id, false);
                }
                nema.set_visible_if(NEMA_SAVE_FILM, true);
                nema.set_enabled_if(NEMA_SAVE_FILM, !saved_replay);
                nema.set_button_caption_if_changed(NEMA_SAVE_FILM, b"Save Film");
                nema.set_visible_if(NEMA_HOST_OPTIONS, post.can_restart);
                nema.set_enabled_if(NEMA_HOST_OPTIONS, post.can_restart);
                nema.set_button_caption_if_changed(NEMA_HOST_OPTIONS, b"Restart");
                nema.set_visible_if(NEMA_READY_START, true);
                nema.set_enabled_if(NEMA_READY_START, true);
                nema.set_button_caption_if_changed(NEMA_READY_START, b"OK");
                nema.set_enabled_if(NEMA_CHAT_EDIT, post.can_chat);
                nema.set_enabled_if(NEMA_SEND, post.can_chat);
                nema.set_button_caption_if_changed(NEMA_LEAVE, b"Leave");
            }
            _ => {}
        }
    }

    fn send_chat(&mut self, stack: &mut DialogStack, actions: &mut Vec<Action>) {
        let chosen = selected_plli_row(stack);
        let Some(nema) = stack.find_mut(NEMA) else {
            return;
        };
        let raw = nema.edit_text_slice(NEMA_CHAT_EDIT);
        let text = raw[..raw.len().min(CHAT_MAX)].to_vec();
        if text.is_empty() {
            return;
        }
        if let Some(cmd) = dot::parse(&text) {
            actions.push(Action::ChatCommand(cmd));
        } else {
            match chosen {
                None => actions.push(Action::LobbyChat(Text(text))),
                Some(row) if row & TEAM_ROW != 0 => {
                    let leader = u16::try_from(row & !TEAM_ROW).unwrap_or(u16::MAX);
                    actions.push(Action::LobbyChatTo(ChatTo::Team(leader), Text(text)));
                }
                Some(id) => {
                    let target = u16::try_from(id).unwrap_or(u16::MAX);
                    actions.push(Action::LobbyChatTo(ChatTo::Player(target), Text(text)));
                }
            }
        }
        nema.set_edit_text(NEMA_CHAT_EDIT, b"");
    }
}

fn format_missing_plugins(plugins: &[Plugin]) -> Vec<u8> {
    let mut out = b"Couldn't join the game because the following plugins are missing:\r".to_vec();
    for p in plugins {
        out.extend_from_slice(until_nul(&p.name));
        out.push(b'\r');
    }
    out
}

impl OpenScreen for LobbyComposite {
    fn frame(&mut self, screen: &Screen<'_>, frame: &mut ScreenFrame<'_>) {
        let Screen::Net(net) = screen else {
            return;
        };

        self.ensure_right(net, frame.res, frame.stack);

        if let Some(lobby) = lobby_of(net) {
            let show_ready = !matches!(net, NetScreen::Postgame(..));
            self.sync_players(&lobby, show_ready, frame.stack);
            self.sync_chat(&lobby, frame.stack);
        }

        if let NetScreen::Postgame(post, _) = *net
            && !post.can_chat
            && let Some(RightPanel::Results(gare)) = &mut self.right
            && !gare.disconnected_notice_added
        {
            gare.disconnected_notice_added = true;
            let color = chat_color(&self.rows, &[]);
            if let Some(nema) = frame.stack.find_mut(NEMA) {
                for idx in [STRING_NOT_CONNECTED, STRING_NOT_CONNECTED + 1] {
                    let line = frame.res.string_line(STLI_INMN, idx).to_vec();
                    if !line.is_empty()
                        && let Some(list) = nema.list_mut(NEMA_CHAT_LOG)
                    {
                        list.add_chat_of_kind(2, &[], color, &line);
                    }
                }
            }
        }

        if self.sync_modal(net, frame) {
            return;
        }

        if let NetScreen::GameOptions(opts) = *net
            && let Some(RightPanel::Options(panel)) = &mut self.right
            && panel.frame(opts, frame)
        {
            return;
        }

        let hits: Vec<(FourCC, i16)> = frame.hits.iter().map(|h| (h.dialog, h.item)).collect();
        for (dlg, item) in hits {
            if dlg == GARE || dlg == POCR {
                if let Some(RightPanel::Results(gare)) = &mut self.right {
                    let (first, last) = if gare.dialog_id == GARE {
                        (GARE_FIRST_TAB, GARE_LAST_TAB)
                    } else {
                        (5, 11)
                    };
                    if (first..=last).contains(&item)
                        && let Some(d) = frame.stack.find_mut(gare.dialog_id)
                    {
                        gare.show_tab(d, item);
                    }
                }
                continue;
            }
            if dlg != NEMA {
                continue;
            }
            match item {
                NEMA_SEND => {
                    let can_chat = match *net {
                        NetScreen::Postgame(p, _) => p.can_chat,
                        _ => true,
                    };
                    if can_chat {
                        self.send_chat(frame.stack, &mut frame.out.actions);
                    }
                }
                NEMA_LEAVE => match *net {
                    NetScreen::GameOptions(_) => frame.out.actions.push(Action::Cancel),
                    _ => frame.out.actions.push(Action::Leave),
                },
                NEMA_TEAM => {
                    if matches!(*net, NetScreen::Lobby(_)) {
                        let chosen = selected_plli_player(frame.stack);
                        frame.out.actions.push(Action::TeamButton(chosen));
                        if let Some(plli) = frame.stack.find_mut(PLLI)
                            && let Some(list) = plli.list_mut(PLLI_LIST)
                        {
                            list.clear_selection();
                        }
                    }
                }
                NEMA_TEAM_LOCK => {
                    if matches!(*net, NetScreen::Lobby(_)) {
                        frame.out.actions.push(Action::TeamLock);
                    }
                }
                NEMA_BOOT => {
                    if let NetScreen::Lobby(lobby) = *net
                        && lobby.host_controls
                        && let Some(id) = selected_plli_player(frame.stack)
                    {
                        frame.out.actions.push(Action::Kick(id));
                    }
                }
                NEMA_CLOSE_GAME => {
                    if let NetScreen::Lobby(lobby) = *net
                        && lobby.host_controls
                    {
                        frame.out.actions.push(Action::Lock(!lobby.locked));
                    }
                }
                NEMA_HOST_OPTIONS => match *net {
                    NetScreen::Lobby(lobby) if lobby.host_controls => {
                        frame.out.actions.push(Action::OpenOptions);
                    }
                    NetScreen::GameOptions(_) => {
                        frame.out.actions.push(Action::Cancel);
                    }
                    NetScreen::Postgame(post, _) if post.can_restart => {
                        frame.out.actions.push(Action::RestartNetGame);
                    }
                    _ => {}
                },
                NEMA_READY_START => match *net {
                    NetScreen::Lobby(lobby) => {
                        if lobby.host_controls {
                            if lobby.can_start {
                                frame.out.actions.push(Action::StartNetGame);
                            }
                        } else {
                            frame.out.actions.push(Action::SetReady(!lobby.ready()));
                        }
                    }
                    NetScreen::GameOptions(opts) => {
                        if let Some(RightPanel::Options(panel)) = &mut self.right
                            && panel.name_valid(frame.stack)
                        {
                            let actions = panel.finalize_ok(opts, frame.stack);
                            frame.out.actions.extend(actions);
                        }
                    }
                    NetScreen::Postgame(..) => {
                        frame.out.actions.push(Action::Ok);
                    }
                    _ => {}
                },
                NEMA_SAVE_FILM => {
                    if matches!(*net, NetScreen::Postgame(..))
                        && let Some(RightPanel::Results(gare)) = &mut self.right
                        && !gare.saved_replay
                    {
                        gare.saved_replay = true;
                        let secs = frame.res.unix_secs(frame.input.now_ms);
                        frame.out.actions.push(Action::SaveReplay {
                            name: Text(recording_time_string(secs)),
                        });
                    }
                }
                _ => {}
            }
        }

        self.update_nema_buttons(net, frame.stack, frame.res);
    }
}
