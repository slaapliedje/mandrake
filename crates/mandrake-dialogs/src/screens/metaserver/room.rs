use std::sync::Arc;

use mandrake_common::FourCC;
use mandrake_net::game_kind::{
    M3_GAMEPLAY_VERSION, TFL_GAMEPLAY_VERSION, TFL_METASERVER_VERSION_RANGE,
};
use mandrake_net::gameplay::{gameplay_version_from_version_id, gameplay_version_to_string};
use mandrake_session::metaserver::{
    MetaserverRoom, PLAYER_FLAG_ADMIN, RoomChatKind, RoomChatLine, RoomEntry, RoomGame, RoomPlayer,
    RoomTab, SearchPlayerResult,
};
use mandrake_session::{MetaserverAction, Text};
use mandrake_view::interface_bitmap::InterfaceArt;

use super::{ALT_MDI, INMS, INMS_PAIR, MEDI, MetaserverFrame, NEGI, NEPI};
use crate::controls::edit::edit_flags;
use crate::controls::game_list::GameRow;
use crate::controls::item_flags;
use crate::controls::lobby_rows::PlayerRow;
use crate::controls::room_popup::RoomPopupEntry;
use crate::core::{Dialog, DialogStack, dialog_flags};
use crate::resources::{BAIE, Resources};
use crate::screens::lobby::until_nul;
use crate::screens::net_player::split_colors;

const MEGR: FourCC = FourCC(*b"megr");
const ALT_MGR: FourCC = FourCC(*b"!mgr");
const INMG: FourCC = FourCC(*b"inmg");
const INNN: FourCC = FourCC(*b"innn");
const POLI: FourCC = FourCC(*b"poli");
const PBLI: FourCC = FourCC(*b"pbli");

pub const BANNER: i16 = 1;
pub const ROOM_POPUP: i16 = 2;
pub const PLAYERS: i16 = 3;
pub const GAMES: i16 = 4;
pub const CHAT: i16 = 5;
pub const LEAVE: i16 = 6;
pub const NEW_GAME: i16 = 7;
pub const JOIN: i16 = 8;
pub const CHAT_EDIT: i16 = 9;
pub const MUTE: i16 = 10;
pub const STATS: i16 = 11;
pub const FIND: i16 = 12;
pub const BUDDY: i16 = 13;
pub const TABS: i16 = 14;
const HIDDEN_TABS: i16 = 15;
pub const SEND: i16 = 16;
const HIDDEN_PREFS: i16 = 17;
pub const ORDER_LIST: i16 = 0x13;
pub const BUDDY_LIST: i16 = 0x14;

const SMALL_BUTTON_SHAPE: i32 = 0x14;
const STRING_MUTE: usize = 9;
const STRING_UNMUTE: usize = 10;
const STRING_TAB_ROOM: usize = 19;
const STRING_TAB_BUDDY: usize = 20;
const STRING_NOT_BUDDY: usize = 21;
const STRING_TAB_ORDER: usize = 22;
const MINUTE_TICKS: i32 = 1800;

pub struct RoomScreen {
    dialog_id: FourCC,
    nepi: Option<Arc<InterfaceArt>>,
    negi: Option<Arc<InterfaceArt>>,
    game_types: Vec<Vec<u8>>,
    rooms: Vec<RoomPopupEntry>,
    rooms_rev: Option<u64>,
    active_room_id: Option<i16>,
    max_players_per_room: u16,
    players: Vec<PlayerRow>,
    players_rev: Option<u64>,
    buddies: Vec<PlayerRow>,
    buddies_rev: Option<u64>,
    order_members: Vec<PlayerRow>,
    order_rev: Option<u64>,
    games: Vec<GameRow>,
    games_rev: Option<u64>,
    chat_synced: u64,
    chat_clear_rev: u64,
    active_tab: RoomTab,
    buddies_enabled: bool,
    order_enabled: bool,
    last_selected_player: Option<u32>,
    last_selected_game: Option<u32>,
    mute_label: Vec<u8>,
    unmute_label: Vec<u8>,
    buddy_label: Vec<u8>,
    not_buddy_label: Vec<u8>,
}

impl RoomScreen {
    pub fn open(
        room: &MetaserverRoom,
        alt_layout: bool,
        res: &mut Resources,
        stack: &mut DialogStack,
    ) -> Option<Self> {
        let (dialog_id, bg_id) = if alt_layout && res.dialog(ALT_MDI).is_some() {
            (ALT_MDI, ALT_MGR)
        } else {
            (MEDI, MEGR)
        };
        let def = res.dialog(dialog_id)?;
        let mut dialog = Dialog::new(&def, dialog_id, dialog_flags::MODAL, res);
        let bg = res.art(bg_id).or_else(|| res.art(MEGR));
        dialog.set_background(bg, 0);

        let inmg = res.art(INMG);
        if let Some((item, banner)) = dialog.control_mut(BANNER).and_then(|c| c.banner_mut()) {
            banner.set_art(item, inmg, 1, 0);
            banner.set_animated(item, false);
        }

        if let Some((item, edit)) = dialog.control_mut(CHAT_EDIT).and_then(|c| c.edit_mut()) {
            edit.set_flag(item, edit_flags::NO_BOX, true);
            edit.set_flag(item, edit_flags::FOCUS_RING, false);
            edit.set_flag(item, edit_flags::NO_WIDTH_LIMIT, true);
        }
        dialog.set_focus(CHAT_EDIT);

        if let Some(c) = dialog.control_mut(SEND) {
            c.item.flags |= item_flags::REPORT_AT_PRESS;
        }
        dialog.set_default_item(SEND);
        dialog.set_cancel_item(LEAVE);
        dialog.set_keyboard_equivalent(NEW_GAME, 'N', true);
        dialog.set_keyboard_equivalent(JOIN, 'J', true);
        dialog.set_visible(HIDDEN_TABS, false);
        dialog.set_visible(HIDDEN_PREFS, false);

        let baie = res.art(BAIE);
        for id in [MUTE, STATS, FIND, BUDDY] {
            if let Some((item, b)) = dialog.control_mut(id).and_then(|c| c.button_mut()) {
                b.set_shape(item, baie.clone(), SMALL_BUTTON_SHAPE);
            }
        }

        let tab_room = non_empty(res.string_line(INMS, STRING_TAB_ROOM), b"Room");
        let tab_buddy = non_empty(res.string_line(INMS, STRING_TAB_BUDDY), b"Buddy");
        let tab_order = non_empty(res.string_line(INMS, STRING_TAB_ORDER), b"Order");
        if let Some((item, tabs)) = dialog.control_mut(TABS).and_then(|c| c.tabs_mut()) {
            tabs.set_count(item, 3);
            tabs.set_name(item, 0, &tab_room);
            tabs.set_name(item, 1, &tab_buddy);
            tabs.set_name(item, 2, &tab_order);
            tabs.set_tab_enabled(item, 0, true);
            tabs.set_tab_enabled(item, 1, room.buddies_tab_enabled);
            tabs.set_tab_enabled(item, 2, room.order_tab_enabled);
            tabs.set_selected(item, tab_index(room.active_tab));
        }

        if let Some(list) = dialog.list_mut(PLAYERS) {
            list.set_double_click_item(STATS);
        }
        if let Some(list) = dialog.list_mut(GAMES) {
            list.set_double_click_item(JOIN);
        }

        if let Some(player_rect) = dialog.control(PLAYERS).map(|c| c.item.rect) {
            dialog.add_control(POLI, ORDER_LIST, player_rect, b"", res);
            dialog.add_control(PBLI, BUDDY_LIST, player_rect, b"", res);
        }
        dialog.set_visible(PLAYERS, room.active_tab == RoomTab::Players);
        dialog.set_visible(BUDDY_LIST, room.active_tab == RoomTab::Buddies);
        dialog.set_visible(ORDER_LIST, room.active_tab == RoomTab::Order);

        let mute_label = non_empty(res.string_line(INMS, STRING_MUTE), b"Mute");
        let unmute_label = non_empty(res.string_line(INMS, STRING_UNMUTE), b"Unmute");
        let buddy_label = non_empty(res.string_line(INMS, STRING_TAB_BUDDY), b"Buddy");
        let not_buddy_label = non_empty(res.string_line(INMS, STRING_NOT_BUDDY), b"Not Buddy");

        let mut screen = Self {
            dialog_id,
            nepi: res.art_beside(NEPI, INMS_PAIR),
            negi: res.art(NEGI),
            game_types: res.string_list(INNN).to_vec(),
            rooms: Vec::new(),
            rooms_rev: None,
            active_room_id: None,
            max_players_per_room: 0,
            players: Vec::new(),
            players_rev: None,
            buddies: Vec::new(),
            buddies_rev: None,
            order_members: Vec::new(),
            order_rev: None,
            games: Vec::new(),
            games_rev: None,
            chat_synced: 0,
            chat_clear_rev: room.chat_clear_rev,
            active_tab: room.active_tab,
            buddies_enabled: room.buddies_tab_enabled,
            order_enabled: room.order_tab_enabled,
            last_selected_player: room.selected_player,
            last_selected_game: room.selected_game,
            mute_label,
            unmute_label,
            buddy_label,
            not_buddy_label,
        };
        screen.sync(room, &mut dialog, false, 0);
        stack.push(dialog);
        Some(screen)
    }

    pub const fn dialog_id(&self) -> FourCC {
        self.dialog_id
    }

    pub fn sync_background(
        &mut self,
        room: &MetaserverRoom,
        stack: &mut DialogStack,
        now_tick: u64,
    ) {
        if let Some(dialog) = stack.find_mut(self.dialog_id) {
            self.sync(room, dialog, false, now_tick);
        }
    }

    fn sync(
        &mut self,
        room: &MetaserverRoom,
        dialog: &mut Dialog,
        shift_held: bool,
        now_tick: u64,
    ) {
        let new_caption: &[u8] = if shift_held { b"Autohost" } else { b"New" };
        dialog.set_button_caption_if_changed(NEW_GAME, new_caption);

        let display_room_id = room.display_room_id();
        if self.rooms_rev != Some(room.rooms_rev)
            || display_room_id != self.active_room_id
            || room.max_players_per_room != self.max_players_per_room
        {
            let room_entries: Vec<RoomPopupEntry> = room
                .rooms
                .iter()
                .map(|r| room_popup_entry(r, room.max_players_per_room))
                .collect();
            if let Some((item, popup)) = dialog
                .control_mut(ROOM_POPUP)
                .and_then(|c| c.room_popup_mut())
            {
                popup.set_rooms(item, room_entries.clone(), display_room_id);
            }
            self.rooms = room_entries;
            self.active_room_id = display_room_id;
            self.max_players_per_room = room.max_players_per_room;
            self.rooms_rev = Some(room.rooms_rev);
        }

        if self.buddies_enabled != room.buddies_tab_enabled
            || self.order_enabled != room.order_tab_enabled
            || self.active_tab != room.active_tab
        {
            if let Some((item, tabs)) = dialog.control_mut(TABS).and_then(|c| c.tabs_mut()) {
                tabs.set_tab_enabled(item, 1, room.buddies_tab_enabled);
                tabs.set_tab_enabled(item, 2, room.order_tab_enabled);
                tabs.set_selected(item, tab_index(room.active_tab));
            }
            dialog.set_visible_if(PLAYERS, room.active_tab == RoomTab::Players);
            dialog.set_visible_if(BUDDY_LIST, room.active_tab == RoomTab::Buddies);
            dialog.set_visible_if(ORDER_LIST, room.active_tab == RoomTab::Order);
            if self.active_tab != room.active_tab {
                if room.active_tab == RoomTab::Buddies
                    && let Some(list) = dialog.list_mut(BUDDY_LIST)
                {
                    list.reset_refresh_timer(now_tick);
                } else if room.active_tab == RoomTab::Order
                    && let Some(list) = dialog.list_mut(ORDER_LIST)
                {
                    list.reset_refresh_timer(now_tick);
                }
            }
            self.buddies_enabled = room.buddies_tab_enabled;
            self.order_enabled = room.order_tab_enabled;
            self.active_tab = room.active_tab;
        }

        if self.players_rev != Some(room.players_rev) {
            let player_rows: Vec<PlayerRow> = room.players.iter().map(player_row_of).collect();
            if player_rows != self.players {
                if let Some(list) = dialog.list_mut(PLAYERS) {
                    list.set_player_rows(player_rows.clone(), self.nepi.clone());
                    if let Some(sel) = room.selected_player {
                        list.select_value(sel as i32);
                    }
                }
                if let Some(c) = dialog.control_mut(PLAYERS) {
                    c.item.dirty = true;
                }
                self.players = player_rows;
            }
            self.players_rev = Some(room.players_rev);
        }

        if self.buddies_rev != Some(room.buddies_rev) {
            let buddy_rows = search_rows_of(&room.buddy_results, room);
            if buddy_rows != self.buddies {
                if let Some(list) = dialog.list_mut(BUDDY_LIST) {
                    list.set_player_rows(buddy_rows.clone(), self.nepi.clone());
                }
                if let Some(c) = dialog.control_mut(BUDDY_LIST) {
                    c.item.dirty = true;
                }
                self.buddies = buddy_rows;
            }
            self.buddies_rev = Some(room.buddies_rev);
        }

        if self.order_rev != Some(room.order_rev) {
            let order_rows = search_rows_of(&room.order_results, room);
            if order_rows != self.order_members {
                if let Some(list) = dialog.list_mut(ORDER_LIST) {
                    list.set_player_rows(order_rows.clone(), self.nepi.clone());
                }
                if let Some(c) = dialog.control_mut(ORDER_LIST) {
                    c.item.dirty = true;
                }
                self.order_members = order_rows;
            }
            self.order_rev = Some(room.order_rev);
        }

        if self.games_rev != Some(room.games_rev) {
            let game_rows: Vec<GameRow> = room
                .games
                .iter()
                .map(|g| game_row_of(g, &self.game_types))
                .collect();
            if game_rows != self.games {
                if let Some(list) = dialog.list_mut(GAMES) {
                    list.set_game_rows(game_rows.clone(), self.negi.clone(), now_tick);
                    if let Some(sel) = room.selected_game {
                        list.select_value(sel as i32);
                    }
                }
                if let Some(c) = dialog.control_mut(GAMES) {
                    c.item.dirty = true;
                }
                self.games = game_rows;
            }
            self.games_rev = Some(room.games_rev);
        }

        let chat_dirty = sync_chat_lines(
            &mut self.chat_synced,
            &mut self.chat_clear_rev,
            room,
            |op| {
                if let Some(list) = dialog.list_mut(CHAT) {
                    match op {
                        ChatSyncOp::Clear => list.clear(),
                        ChatSyncOp::Line(line) => append_chat_line(list, line),
                    }
                }
            },
        );
        if chat_dirty && let Some(c) = dialog.control_mut(CHAT) {
            c.item.dirty = true;
        }

        self.update_action_buttons(room, dialog);
    }

    fn active_player_list_id(&self) -> i16 {
        match self.active_tab {
            RoomTab::Players => PLAYERS,
            RoomTab::Buddies => BUDDY_LIST,
            RoomTab::Order => ORDER_LIST,
        }
    }

    fn selected_player_id(&self, dialog: &Dialog) -> Option<u32> {
        dialog
            .selected_list_value(self.active_player_list_id())
            .map(|v| v as u32)
    }

    fn update_action_buttons(&self, room: &MetaserverRoom, dialog: &mut Dialog) {
        let sel_player = self.selected_player_id(dialog);
        let is_other = sel_player.is_some_and(|id| id != 0 && id != room.user_id);

        dialog.set_enabled_if(MUTE, is_other);
        let gagged = sel_player.is_some_and(|id| room.is_gagged(id));
        dialog.set_button_caption_if_changed(
            MUTE,
            if gagged {
                &self.unmute_label
            } else {
                &self.mute_label
            },
        );

        let can_stats = sel_player.is_some() || (!room.is_guest && room.user_id != 0);
        dialog.set_enabled_if(STATS, can_stats);
        dialog.set_enabled_if(FIND, room.connected);

        dialog.set_enabled_if(BUDDY, is_other && !room.is_guest);
        let is_buddy = sel_player.is_some_and(|id| room.is_buddy(id));
        dialog.set_button_caption_if_changed(
            BUDDY,
            if is_buddy {
                &self.not_buddy_label
            } else {
                &self.buddy_label
            },
        );

        let sel_game = dialog
            .control(GAMES)
            .and_then(|c| c.list())
            .and_then(|l| l.selected_game_id());
        let can_join = sel_game.and_then(|id| room.game(id)).is_some_and(|g| {
            let compat_ok = g.incompatible.is_none()
                || (room.auto_fetch_plugins
                    && matches!(
                        g.incompatible,
                        Some(mandrake_session::metaserver::GameIncompatibility::MissingPlugins(_))
                    ));
            compat_ok && !g.is_closed && (!g.in_progress || g.allows_midgame)
        });
        dialog.set_enabled_if(JOIN, can_join);
        dialog.set_enabled_if(NEW_GAME, room.connected && room.pending_room_id.is_none());
    }

    pub fn frame(&mut self, room: &MetaserverRoom, frame: &mut MetaserverFrame<'_>) {
        let Some(dialog) = frame.stack.find_mut(self.dialog_id) else {
            return;
        };
        self.sync(room, dialog, frame.input.shift_held, frame.now_tick);

        let buddy_refresh = dialog
            .list_mut(BUDDY_LIST)
            .is_some_and(|l| l.take_refresh_needed());
        let order_refresh = dialog
            .list_mut(ORDER_LIST)
            .is_some_and(|l| l.take_refresh_needed());
        if buddy_refresh || order_refresh {
            frame
                .out
                .metaserver_actions
                .push(MetaserverAction::RefreshTab {
                    now_ms: frame.input.now_ms,
                });
        }

        if self.active_tab == RoomTab::Players {
            let sel_player = dialog.selected_list_value(PLAYERS).map(|v| v as u32);
            if sel_player != self.last_selected_player {
                self.last_selected_player = sel_player;
                frame
                    .out
                    .metaserver_actions
                    .push(MetaserverAction::SelectPlayer(sel_player));
            }
        }

        let sel_game = dialog
            .control(GAMES)
            .and_then(|c| c.list())
            .and_then(|l| l.selected_game_id());
        if sel_game != self.last_selected_game {
            self.last_selected_game = sel_game;
            frame
                .out
                .metaserver_actions
                .push(MetaserverAction::SelectGame(sel_game));
        }

        if let Some(dbl) = dialog.take_double_clicked_item()
            && matches!(dbl, BUDDY_LIST | ORDER_LIST)
            && let Some(pid) = dialog.selected_list_value(dbl).map(|v| v as u32)
        {
            let list = if dbl == BUDDY_LIST {
                &room.buddy_results
            } else {
                &room.order_results
            };
            if let Some(entry) = list.iter().find(|r| r.player_id == pid) {
                if Some(entry.room_id) != room.active_room_id {
                    frame
                        .out
                        .metaserver_actions
                        .push(MetaserverAction::GoToPlayer {
                            player_id: entry.player_id,
                            room_id: entry.room_id,
                        });
                } else {
                    frame
                        .out
                        .metaserver_actions
                        .push(MetaserverAction::OpenPlayerInfo(entry.player_id));
                }
            }
        }

        let hits: Vec<i16> = frame
            .hits
            .iter()
            .filter(|h| h.dialog == self.dialog_id)
            .map(|h| h.item)
            .collect();
        for item in hits {
            match item {
                ROOM_POPUP => {
                    if let Some(target) = dialog
                        .control(ROOM_POPUP)
                        .and_then(|c| c.room_popup())
                        .and_then(|p| p.selected_room_id())
                        && Some(target) != room.display_room_id()
                    {
                        frame
                            .out
                            .metaserver_actions
                            .push(MetaserverAction::SwitchRoom(target));
                    }
                }
                TABS => {
                    if let Some(tab_idx) = dialog
                        .control(TABS)
                        .and_then(|c| c.tabs())
                        .map(|t| t.selected())
                    {
                        let tab = index_to_tab(tab_idx);
                        if tab != self.active_tab {
                            if tab == RoomTab::Buddies
                                && let Some(list) = dialog.list_mut(BUDDY_LIST)
                            {
                                list.reset_refresh_timer(frame.now_tick);
                            } else if tab == RoomTab::Order
                                && let Some(list) = dialog.list_mut(ORDER_LIST)
                            {
                                list.reset_refresh_timer(frame.now_tick);
                            }
                            frame
                                .out
                                .metaserver_actions
                                .push(MetaserverAction::SelectTab(tab));
                        }
                    }
                }
                SEND => {
                    let typed = dialog.edit_text_slice(CHAT_EDIT).to_vec();
                    if !typed.is_empty() {
                        dialog.set_edit_text(CHAT_EDIT, b"");
                        if typed.starts_with(b".") {
                            frame
                                .out
                                .metaserver_actions
                                .push(MetaserverAction::SendChat(Text(typed)));
                        } else if self.active_tab == RoomTab::Players
                            && let Some(target_id) = dialog
                                .selected_list_value(PLAYERS)
                                .map(|v| v as u32)
                                .filter(|&id| id != 0 && id != room.user_id)
                        {
                            frame
                                .out
                                .metaserver_actions
                                .push(MetaserverAction::SendWhisper {
                                    target_id,
                                    text: Text(typed),
                                });
                        } else {
                            frame
                                .out
                                .metaserver_actions
                                .push(MetaserverAction::SendChat(Text(typed)));
                        }
                    }
                }
                NEW_GAME => {
                    let name = if frame.host_game_name.0.is_empty() {
                        b"Metaserver Game".to_vec()
                    } else {
                        frame.host_game_name.0.clone()
                    };
                    frame
                        .out
                        .metaserver_actions
                        .push(MetaserverAction::HostGame {
                            name: Text(name),
                            password: Text::default(),
                            port: frame.host_port,
                            autohost: frame.input.shift_held,
                        });
                }
                JOIN => {
                    if let Some(gid) = sel_game {
                        frame
                            .out
                            .metaserver_actions
                            .push(MetaserverAction::JoinGame(gid));
                    } else {
                        frame
                            .out
                            .metaserver_actions
                            .push(MetaserverAction::JoinSelectedGame);
                    }
                }
                LEAVE => {
                    frame
                        .out
                        .metaserver_actions
                        .push(MetaserverAction::Disconnect);
                }
                MUTE => {
                    if let Some(pid) = self
                        .selected_player_id(dialog)
                        .filter(|&id| id != 0 && id != room.user_id)
                    {
                        frame
                            .out
                            .metaserver_actions
                            .push(MetaserverAction::ToggleGag(pid));
                    }
                }
                STATS => {
                    let target = self
                        .selected_player_id(dialog)
                        .or_else(|| (!room.is_guest && room.user_id != 0).then_some(room.user_id));
                    if let Some(pid) = target {
                        frame
                            .out
                            .metaserver_actions
                            .push(MetaserverAction::OpenPlayerInfo(pid));
                    }
                }
                FIND => {
                    frame
                        .out
                        .metaserver_actions
                        .push(MetaserverAction::OpenFindPlayer);
                }
                BUDDY => {
                    if let Some(pid) = self
                        .selected_player_id(dialog)
                        .filter(|&id| id != 0 && id != room.user_id)
                    {
                        let action = if room.is_buddy(pid) {
                            MetaserverAction::RemoveBuddy(pid)
                        } else {
                            MetaserverAction::AddBuddy(pid)
                        };
                        frame.out.metaserver_actions.push(action);
                    }
                }
                _ => {}
            }
        }
    }
}

pub(crate) fn non_empty(bytes: &[u8], fallback: &[u8]) -> Vec<u8> {
    if bytes.is_empty() {
        fallback.to_vec()
    } else {
        bytes.to_vec()
    }
}

const fn tab_index(tab: RoomTab) -> usize {
    match tab {
        RoomTab::Players => 0,
        RoomTab::Buddies => 1,
        RoomTab::Order => 2,
    }
}

const fn index_to_tab(idx: usize) -> RoomTab {
    match idx {
        1 => RoomTab::Buddies,
        2 => RoomTab::Order,
        _ => RoomTab::Players,
    }
}

pub(crate) fn room_popup_entry(r: &RoomEntry, max_players: u16) -> RoomPopupEntry {
    RoomPopupEntry {
        room_id: r.info.room_id,
        name: r.name.0.clone(),
        player_count: r.info.player_count,
        max_players,
        game_count: r.info.game_count,
        room_type: r.info.room_type,
        room_flags: r.info.room_flags,
        is_full: r.is_full,
        is_locked: r.is_locked,
        available: true,
    }
}

pub(crate) fn player_row_of(p: &RoomPlayer) -> PlayerRow {
    PlayerRow {
        id: p.player_id as i32,
        icon: i16::from(p.icon_index),
        name: p.name.0.clone(),
        colors: split_colors(p.colors),
        ready: false,
        host: false,
        in_team: false,
        heading: false,
        right: Vec::new(),
        right_under_bar: false,
        rank_icon: (p.rank_icon >= 0).then_some(p.rank_icon as u16),
        is_buddy: p.is_buddy,
        is_gagged: p.is_gagged,
        is_admin_watermark: p.flags & PLAYER_FLAG_ADMIN != 0,
        dimmed: p.in_game,
    }
}

pub(crate) fn search_rows_of(
    entries: &[SearchPlayerResult],
    room: &MetaserverRoom,
) -> Vec<PlayerRow> {
    entries
        .iter()
        .map(|e| PlayerRow {
            id: e.player_id as i32,
            icon: 0,
            name: e.name.0.clone(),
            colors: split_colors(e.colors),
            ready: false,
            host: false,
            in_team: false,
            heading: false,
            right: e.room_name.0.clone(),
            right_under_bar: false,
            rank_icon: (e.rank_icon >= 0).then_some(e.rank_icon as u16),
            is_buddy: room.is_buddy(e.player_id),
            is_gagged: room.is_gagged(e.player_id),
            is_admin_watermark: e.flags & PLAYER_FLAG_ADMIN != 0,
            dimmed: e.in_game,
        })
        .collect()
}

pub(crate) fn game_row_of(g: &RoomGame, game_types: &[Vec<u8>]) -> GameRow {
    let scoring_name = game_types
        .get(usize::from(g.scoring))
        .cloned()
        .unwrap_or_default();
    let raw_version = g.description.parameters.version;
    let version_text = if raw_version == TFL_GAMEPLAY_VERSION
        || TFL_METASERVER_VERSION_RANGE.contains(&raw_version)
    {
        b"v1.5".to_vec()
    } else if raw_version == M3_GAMEPLAY_VERSION {
        b"v1.3.1".to_vec()
    } else {
        let gv = gameplay_version_from_version_id(
            raw_version as i32,
            g.description.parameters.build as i16,
        );
        let version = if gv > 0 {
            gameplay_version_to_string(gv)
        } else {
            String::new()
        };
        if version.is_empty() {
            Vec::new()
        } else {
            format!("v{version}").into_bytes()
        }
    };
    GameRow {
        game_id: g.game_id,
        name: until_nul(&g.description.game_name).to_vec(),
        map_name: until_nul(&g.description.map_name).to_vec(),
        scoring_type: g.scoring,
        scoring_name,
        player_count: g.description.player_count,
        max_players: g.description.parameters.max_players.max(1) as u8,
        has_password: g.has_password,
        in_progress: g.in_progress,
        allows_midgame: g.allows_midgame,
        is_closed: g.is_closed,
        seconds_remaining: g.seconds_remaining,
        time_limit_minutes: (g.description.parameters.time_limit / MINUTE_TICKS).max(0),
        version_text,
        incompatible_reason: g.incompatible.as_ref().map(|i| i.message().0),
        options_summary: Vec::new(),
    }
}

pub(crate) enum ChatSyncOp<'a> {
    Clear,
    Line(&'a RoomChatLine),
}

pub(crate) fn sync_chat_lines(
    chat_synced: &mut u64,
    chat_clear_rev: &mut u64,
    room: &MetaserverRoom,
    mut on_op: impl FnMut(ChatSyncOp<'_>),
) -> bool {
    let effective_seq = room.chat_seq.max(room.chat.len() as u64);
    let mut dirty = false;

    if room.chat_clear_rev != *chat_clear_rev || effective_seq < *chat_synced {
        on_op(ChatSyncOp::Clear);
        *chat_clear_rev = room.chat_clear_rev;
        *chat_synced = effective_seq.saturating_sub(room.chat.len() as u64);
        dirty = true;
    }

    if effective_seq > *chat_synced {
        let delta = (effective_seq - *chat_synced) as usize;
        let len = room.chat.len();
        if delta > len {
            if *chat_synced > 0 {
                on_op(ChatSyncOp::Clear);
            }
            for line in &room.chat {
                on_op(ChatSyncOp::Line(line));
            }
        } else {
            let start = len - delta;
            for line in room.chat.iter().skip(start) {
                on_op(ChatSyncOp::Line(line));
            }
        }
        *chat_synced = effective_seq;
        dirty = true;
    }

    dirty
}

pub(crate) fn append_chat_line(list: &mut crate::controls::list::List, line: &RoomChatLine) {
    let color = [line.color[0], line.color[1], line.color[2]];
    let kind = match line.kind {
        RoomChatKind::Chat => 0,
        RoomChatKind::WhisperFrom => 1,
        RoomChatKind::WhisperTo => 4,
        RoomChatKind::ServerNotice | RoomChatKind::Motd | RoomChatKind::LocalCommand => 2,
    };
    list.add_chat_of_kind(kind, &line.sender_name.0, color, &line.text.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat_line(i: usize) -> RoomChatLine {
        RoomChatLine {
            kind: RoomChatKind::Chat,
            sender_id: Some(101),
            sender_name: Text(b"Alric".to_vec()),
            color: [0; 4],
            text: Text(format!("msg-{i}").into_bytes()),
        }
    }

    #[test]
    fn chat_sync_streams_past_512_line_ring_buffer_capacity() {
        let mut room = MetaserverRoom::default();
        let mut synced = 0u64;
        let mut clear_rev = 0u64;
        let mut rendered: Vec<Vec<u8>> = Vec::new();
        let mut clears = 0usize;

        for i in 0..600 {
            room.push_chat(chat_line(i));
            let dirty = sync_chat_lines(&mut synced, &mut clear_rev, &room, |op| match op {
                ChatSyncOp::Clear => {
                    clears += 1;
                    rendered.clear();
                }
                ChatSyncOp::Line(line) => rendered.push(line.text.0.clone()),
            });
            assert!(dirty, "line {i} must trigger chat sync");
        }

        assert_eq!(clears, 0);
        assert_eq!(room.chat.len(), 512);
        assert_eq!(room.chat_seq, 600);
        assert_eq!(rendered.len(), 600);
        assert_eq!(rendered[0], b"msg-0");
        assert_eq!(rendered[511], b"msg-511");
        assert_eq!(rendered[512], b"msg-512");
        assert_eq!(rendered[599], b"msg-599");

        assert!(!sync_chat_lines(
            &mut synced,
            &mut clear_rev,
            &room,
            |op| match op {
                ChatSyncOp::Clear => clears += 1,
                ChatSyncOp::Line(line) => rendered.push(line.text.0.clone()),
            }
        ));
        assert_eq!(rendered.len(), 600);

        room.clear_chat();
        room.push_chat(chat_line(600));
        assert!(sync_chat_lines(
            &mut synced,
            &mut clear_rev,
            &room,
            |op| match op {
                ChatSyncOp::Clear => {
                    clears += 1;
                    rendered.clear();
                }
                ChatSyncOp::Line(line) => rendered.push(line.text.0.clone()),
            }
        ));
        assert_eq!(clears, 1);
        assert_eq!(rendered, vec![b"msg-600".to_vec()]);
    }

    #[test]
    fn player_and_search_rows_clear_negative_rank_icon() {
        let make_room_player = |id: u32, rank_icon: i16| RoomPlayer {
            player_id: id,
            room_id: 0,
            name: Text(b"Player".to_vec()),
            team_name: Text::default(),
            icon_index: 0,
            caste_index: 0,
            rank_icon,
            ranking: 0,
            order_id: 0,
            flags: 0,
            colors: [0; 8],
            in_game: false,
            is_admin: false,
            is_guest: false,
            is_buddy: false,
            is_gagged: false,
            version: 0,
            build: 0,
        };
        assert_eq!(player_row_of(&make_room_player(1, -1)).rank_icon, None);
        assert_eq!(player_row_of(&make_room_player(2, 0)).rank_icon, Some(0));
        assert_eq!(
            player_row_of(&make_room_player(3, 800)).rank_icon,
            Some(800)
        );
        let mut in_game_player = make_room_player(4, 0);
        in_game_player.in_game = true;
        let in_game_row = player_row_of(&in_game_player);
        assert!(in_game_row.dimmed);
        assert!(in_game_row.right.is_empty());
        assert_eq!(in_game_row.rank_icon, Some(0));

        let room = MetaserverRoom::default();
        let entries = vec![
            SearchPlayerResult {
                player_id: 1,
                room_id: 0,
                room_name: Text(b"Madrigal".to_vec()),
                name: Text(b"Unranked".to_vec()),
                team_name: Text::default(),
                rank_icon: -1,
                order_id: 0,
                flags: 0,
                in_game: false,
                colors: [0; 8],
            },
            SearchPlayerResult {
                player_id: 2,
                room_id: 0,
                room_name: Text(b"Madrigal".to_vec()),
                name: Text(b"Ranked".to_vec()),
                team_name: Text::default(),
                rank_icon: 5,
                order_id: 0,
                flags: 0,
                in_game: false,
                colors: [0; 8],
            },
        ];
        let rows = search_rows_of(&entries, &room);
        assert_eq!(rows[0].rank_icon, None);
        assert_eq!(rows[1].rank_icon, Some(5));
    }
}
