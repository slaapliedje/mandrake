use std::sync::Arc;

use mandrake_common::FourCC;
use mandrake_session::metaserver::{
    GamePasswordPrompt, MetaserverConnecting, MetaserverError, MetaserverRoom, MetaserverScreen,
    RoomEntry, RoomTab, UrlPromptModal,
};
use mandrake_session::{MetaserverAction, Text};
use mandrake_tag::Rect;
use mandrake_tag::font::text_flags;
use mandrake_view::interface_bitmap::InterfaceArt;

use super::modals::{
    YESN, YESN_CANCEL, YESN_MESSAGE, YESN_OK, YESN_TITLE, YesNoResult, close_if_top, open_yesno,
    poll_yesno,
};
use super::net::{
    OKDI, OKDI_MESSAGE, OKDI_OK, OKDI_TITLE, PROG_BAR, open_okdi, open_progress_modal,
    style_m3_button_seq, style_m3_edit, update_progress_modal,
};
use super::{
    DIBA, PARCHMENT_HEADER_INK, PARCHMENT_INK, PARCHMENT_SELECT_BG, TEXT_COLOR, open_panel,
    style_button_colored, style_static, style_static_colored,
};
use crate::controls::button::button_flags;
use crate::controls::edit::edit_flags;
use crate::controls::game_list::GameRow;
use crate::controls::item_flags;
use crate::controls::list::list_flags;
use crate::controls::lobby_rows::PlayerRow;
use crate::core::{Dialog, DialogStack, dialog_flags};
use crate::resources::Resources;
use crate::screens::metaserver::room::{
    ChatSyncOp, append_chat_line, game_row_of, non_empty, player_row_of, search_rows_of,
    sync_chat_lines,
};
use crate::screens::metaserver::{
    INMS, MetaserverFrame, MetaserverScreenKind, NEGI, NEPI, find_player, player_info, url_prompt,
};

pub const NEMA: FourCC = FourCC(*b"nema");
pub const PLLI: FourCC = FourCC(*b"plli");
pub const PBLI: FourCC = FourCC(*b"pbli");
pub const POLI: FourCC = FourCC(*b"poli");
pub const ROTA: FourCC = FourCC(*b"rota");
pub const BUTA: FourCC = FourCC(*b"buta");
pub const ORTA: FourCC = FourCC(*b"orta");
pub const LOTA: FourCC = FourCC(*b"lota");
pub const NATA: FourCC = FourCC(*b"nata");
pub const ROLI: FourCC = FourCC(*b"roli");
pub const GALI: FourCC = FourCC(*b"gali");
pub const GEID: FourCC = FourCC(*b"geid");

const BG_ART: FourCC = FourCC(*b"JBG1");
const STANDALONE_BG_ART: FourCC = FourCC(*b"inmu");
const JTAB_ART: FourCC = FourCC(*b"JTab");
const INNN: FourCC = FourCC(*b"innn");
const GEID_BG_PRIMARY: FourCC = FourCC(*b"IYes");
const GEID_BG_FALLBACK: FourCC = FourCC(*b"IOKx");
const GEID_CANCEL_ART: FourCC = FourCC(*b"IYB1");
const GEID_OK_ART: FourCC = FourCC(*b"IYB2");
const GEID_BTN_FALLBACK: FourCC = FourCC(*b"IOKB");

pub const NEMA_CHAT_EDIT: i16 = 2;
pub const NEMA_LEAVE: i16 = 3;
pub const NEMA_SEND: i16 = 4;
pub const NEMA_MUTE: i16 = 5;
pub const NEMA_STATS: i16 = 6;
pub const NEMA_FIND: i16 = 7;
pub const NEMA_BUDDY: i16 = 8;
pub const NEMA_HOST_GAME: i16 = 9;
pub const NEMA_ENTER_OR_JOIN: i16 = 10;
pub const NEMA_SAVE_FILM: i16 = 11;
pub const NEMA_CHAT_LOG: i16 = 444;

pub const PLLI_LIST: i16 = 555;
pub const PBLI_LIST: i16 = 556;
pub const POLI_LIST: i16 = 557;
const LIST_HEADER: i16 = 1001;

pub const ROTA_TAB: i16 = 1000;
pub const BUTA_TAB: i16 = 2000;
pub const ORTA_TAB: i16 = 3000;
pub const LOTA_TAB: i16 = 4000;
pub const NATA_TAB: i16 = 5000;

pub const ROLI_LIST: i16 = 777;
pub const GALI_LIST: i16 = 888;

pub const GEID_CANCEL: i16 = 1;
pub const GEID_OK: i16 = 2;
pub const GEID_TITLE: i16 = 3;
pub const GEID_MESSAGE: i16 = 4;
pub const GEID_EDIT: i16 = 5;

const JTAB_LONG_SEQ: i32 = 0;
const JTAB_SHORT_SEQ: i32 = 3;
const JTAB_TAB_LONG_UP: i32 = 12;
const JTAB_TAB_LONG_DOWN: i32 = 13;
const JTAB_TAB_UP: i32 = 15;
const JTAB_TAB_DOWN: i32 = 16;

const STRING_CONNECTING: usize = 0;
const STRING_MUTE: usize = 9;
const STRING_UNMUTE: usize = 10;
const STRING_TAB_ROOM: usize = 19;
const STRING_TAB_BUDDY: usize = 20;
const STRING_NOT_BUDDY: usize = 21;
const STRING_TAB_ORDER: usize = 22;

const CHAT_MAX: usize = 255;
const PASSWORD_MAX: usize = 31;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RightTab {
    World,
    Room,
}

fn style_jtab_button(
    dialog: &mut Dialog,
    id: i16,
    art: Option<Arc<InterfaceArt>>,
    seq: i32,
    font_slot: usize,
    res: &Resources,
) {
    style_m3_button_seq(dialog, id, art, seq, font_slot, TEXT_COLOR, res);
}

fn push_standalone_bg(res: &mut Resources, stack: &mut DialogStack) {
    if !stack.is_empty() {
        return;
    }
    let bg = if res.art(STANDALONE_BG_ART).is_some() {
        STANDALONE_BG_ART
    } else {
        BG_ART
    };
    if let Some(diba) = open_panel(DIBA, Some(bg), 0, res) {
        stack.push(diba);
    }
}

fn pick_art(res: &mut Resources, primary: FourCC, fallback: FourCC) -> FourCC {
    if res.art(primary).is_some() {
        primary
    } else {
        fallback
    }
}

fn format_room_row(entry: &RoomEntry, max_players: u16, is_current: bool) -> Vec<u8> {
    let mut line = Vec::new();
    if is_current {
        line.extend_from_slice(b"* ");
    }
    line.extend_from_slice(&entry.name.0);
    let players = entry.info.player_count;
    let games = entry.info.game_count;
    let game_word = if games == 1 { "game" } else { "games" };
    if max_players > 0 {
        line.extend_from_slice(
            format!("  ({players}/{max_players} players, {games} {game_word})").as_bytes(),
        );
    } else {
        line.extend_from_slice(format!("  ({players} players, {games} {game_word})").as_bytes());
    }
    if entry.is_tournament {
        line.extend_from_slice(b" [Tournament]");
    } else if entry.is_ranked {
        line.extend_from_slice(b" [Ranked]");
    }
    if entry.is_locked {
        line.extend_from_slice(b" [Locked]");
    } else if entry.is_full {
        line.extend_from_slice(b" [Full]");
    }
    line
}

struct M3ProgressModal {
    dialog_id: FourCC,
    text_id: i16,
    button_id: i16,
    connecting: bool,
    message: Vec<u8>,
}

impl M3ProgressModal {
    fn open_connecting(
        data: &MetaserverConnecting,
        res: &mut Resources,
        stack: &mut DialogStack,
    ) -> Option<Self> {
        push_standalone_bg(res, stack);
        let msg = if data.message.0.is_empty() {
            non_empty(
                res.string_line(INMS, STRING_CONNECTING),
                b"Connecting to network servers...",
            )
        } else {
            data.message.0.clone()
        };
        let (dialog_id, text_id, _bar_id, button_id) =
            open_progress_modal(&msg, false, true, res, stack)?;
        Some(Self {
            dialog_id,
            text_id,
            button_id,
            connecting: true,
            message: msg,
        })
    }

    fn open_error(
        data: &MetaserverError,
        res: &mut Resources,
        stack: &mut DialogStack,
    ) -> Option<Self> {
        push_standalone_bg(res, stack);
        let msg = data.message.0.clone();
        let dialog_id = open_okdi(b"PLAYMYTH", &msg, res, stack)?;
        let (text_id, button_id) = if dialog_id == OKDI {
            (OKDI_MESSAGE, OKDI_OK)
        } else {
            (1, 2)
        };
        Some(Self {
            dialog_id,
            text_id,
            button_id,
            connecting: false,
            message: msg,
        })
    }

    fn dialog_id(&self) -> FourCC {
        self.dialog_id
    }

    fn frame_connecting(&mut self, data: &MetaserverConnecting, frame: &mut MetaserverFrame<'_>) {
        let next = if data.message.0.is_empty() {
            non_empty(
                frame.res.string_line(INMS, STRING_CONNECTING),
                b"Connecting to network servers...",
            )
        } else {
            data.message.0.clone()
        };
        self.frame_common(&next, frame);
    }

    fn frame_error(&mut self, data: &MetaserverError, frame: &mut MetaserverFrame<'_>) {
        self.frame_common(&data.message.0, frame);
    }

    fn frame_common(&mut self, next: &[u8], frame: &mut MetaserverFrame<'_>) {
        if self.message != next {
            if self.connecting {
                update_progress_modal(
                    frame.stack,
                    self.dialog_id,
                    self.text_id,
                    PROG_BAR,
                    Some(next),
                    None,
                );
            } else if let Some(d) = frame.stack.find_mut(self.dialog_id) {
                d.set_static_text(self.text_id, next);
            }
            self.message = next.to_vec();
        }
        if frame
            .hits
            .iter()
            .any(|h| h.dialog == self.dialog_id && h.item == self.button_id)
        {
            let action = if self.connecting {
                MetaserverAction::Cancel
            } else {
                MetaserverAction::DismissError
            };
            frame.out.metaserver_actions.push(action);
        }
    }
}

struct M3PasswordModal;

impl M3PasswordModal {
    fn open(
        data: &GamePasswordPrompt,
        res: &mut Resources,
        stack: &mut DialogStack,
    ) -> Option<Self> {
        let bg = pick_art(res, GEID_BG_PRIMARY, GEID_BG_FALLBACK);
        let cancel_art = pick_art(res, GEID_CANCEL_ART, GEID_BTN_FALLBACK);
        let ok_art = pick_art(res, GEID_OK_ART, GEID_BTN_FALLBACK);
        let mut dialog = open_panel(
            GEID,
            Some(bg),
            dialog_flags::MODAL | dialog_flags::TRANSPARENT | dialog_flags::CENTERED,
            res,
        )?;
        style_button_colored(
            &mut dialog,
            GEID_CANCEL,
            cancel_art,
            3,
            PARCHMENT_HEADER_INK,
            res,
        );
        style_button_colored(&mut dialog, GEID_OK, ok_art, 3, PARCHMENT_HEADER_INK, res);
        dialog.set_static_text(GEID_TITLE, b"GAME PASSWORD");
        let prompt = if data.game_name.0.is_empty() {
            b"Enter the password for this game:".to_vec()
        } else {
            let mut p = b"Enter the password for \"".to_vec();
            p.extend_from_slice(&data.game_name.0);
            p.extend_from_slice(b"\":");
            p
        };
        dialog.set_static_text(GEID_MESSAGE, &prompt);
        style_static_colored(
            &mut dialog,
            GEID_TITLE,
            5,
            PARCHMENT_HEADER_INK,
            Some(text_flags::CENTER | text_flags::COLOR_CODES),
            res,
        );
        style_static_colored(
            &mut dialog,
            GEID_MESSAGE,
            5,
            PARCHMENT_INK,
            Some(
                text_flags::CENTER
                    | text_flags::MIDDLE
                    | text_flags::WRAP
                    | text_flags::COLOR_CODES,
            ),
            res,
        );
        style_m3_edit(&mut dialog, GEID_EDIT, 5, TEXT_COLOR, PASSWORD_MAX, res);
        if let Some((item, edit)) = dialog.control_mut(GEID_EDIT).and_then(|c| c.edit_mut()) {
            edit.set_flag(item, edit_flags::NO_BOX, false);
            edit.set_flag(item, edit_flags::PASSWORD, true);
            if !data.password.0.is_empty() {
                edit.set_text(item, &data.password.0);
            }
        }
        dialog.set_focus(GEID_EDIT);
        dialog.set_default_item(GEID_OK);
        dialog.set_cancel_item(GEID_CANCEL);
        stack.push(dialog);
        Some(Self)
    }

    fn frame(&mut self, _data: &GamePasswordPrompt, frame: &mut MetaserverFrame<'_>) {
        let Some(dialog) = frame.stack.find_mut(GEID) else {
            return;
        };
        let password = dialog.edit_text_slice(GEID_EDIT).to_vec();
        for hit in frame.hits.iter().filter(|h| h.dialog == GEID) {
            match hit.item {
                GEID_OK => frame
                    .out
                    .metaserver_actions
                    .push(MetaserverAction::SubmitGamePassword(Text(password.clone()))),
                GEID_CANCEL => frame.out.metaserver_actions.push(MetaserverAction::Cancel),
                _ => {}
            }
        }
    }
}

struct M3UrlPromptModal {
    dialog_id: FourCC,
    shown: Vec<u8>,
}

impl M3UrlPromptModal {
    fn open(data: &UrlPromptModal, res: &mut Resources, stack: &mut DialogStack) -> Option<Self> {
        push_standalone_bg(res, stack);
        let text = url_prompt::format_prompt(data);
        if open_yesno(b"OPEN LINK", &text, res, stack) {
            if let Some(d) = stack.find_mut(YESN) {
                d.set_button_caption(YESN_OK, b"Yes");
                d.set_button_caption(YESN_CANCEL, b"No");
                style_static_colored(
                    d,
                    YESN_TITLE,
                    5,
                    PARCHMENT_HEADER_INK,
                    Some(text_flags::CENTER | text_flags::COLOR_CODES),
                    res,
                );
                style_static_colored(
                    d,
                    YESN_MESSAGE,
                    5,
                    PARCHMENT_INK,
                    Some(text_flags::CENTER | text_flags::WRAP | text_flags::COLOR_CODES),
                    res,
                );
            }
            return Some(Self {
                dialog_id: YESN,
                shown: text,
            });
        }
        let id = open_okdi(b"OPEN LINK", &text, res, stack)?;
        if id == OKDI
            && let Some(d) = stack.find_mut(OKDI)
        {
            style_static_colored(
                d,
                OKDI_TITLE,
                5,
                PARCHMENT_HEADER_INK,
                Some(text_flags::CENTER | text_flags::COLOR_CODES),
                res,
            );
            style_static_colored(
                d,
                OKDI_MESSAGE,
                5,
                PARCHMENT_INK,
                Some(text_flags::CENTER | text_flags::WRAP | text_flags::COLOR_CODES),
                res,
            );
        }
        Some(Self {
            dialog_id: id,
            shown: text,
        })
    }

    fn dialog_id(&self) -> FourCC {
        self.dialog_id
    }

    fn frame(&mut self, data: &UrlPromptModal, frame: &mut MetaserverFrame<'_>) {
        let next = url_prompt::format_prompt(data);
        if next != self.shown {
            if let Some(d) = frame.stack.find_mut(self.dialog_id) {
                let text_id = if self.dialog_id == YESN {
                    YESN_MESSAGE
                } else if self.dialog_id == OKDI {
                    OKDI_MESSAGE
                } else {
                    1
                };
                d.set_static_text(text_id, &next);
            }
            self.shown = next;
        }
        if self.dialog_id == YESN {
            match poll_yesno(frame.hits) {
                YesNoResult::Yes => frame
                    .out
                    .metaserver_actions
                    .push(MetaserverAction::ConfirmUrl),
                YesNoResult::No => frame
                    .out
                    .metaserver_actions
                    .push(MetaserverAction::DeclineUrl),
                YesNoResult::None => {}
            }
        } else {
            let ok_item = if self.dialog_id == OKDI { OKDI_OK } else { 2 };
            if frame
                .hits
                .iter()
                .any(|h| h.dialog == self.dialog_id && h.item == ok_item)
            {
                frame
                    .out
                    .metaserver_actions
                    .push(MetaserverAction::DeclineUrl);
            }
        }
    }
}

fn build_left_list_panel(
    id: FourCC,
    list_id: i16,
    header_text: &[u8],
    res: &mut Resources,
) -> Option<Dialog> {
    let mut dialog = open_panel(id, None, dialog_flags::TRANSPARENT, res)?;
    dialog.add_control(
        FourCC(*b"stat"),
        LIST_HEADER,
        Rect::new(4, 10, 36, 532),
        header_text,
        res,
    );
    style_static(
        &mut dialog,
        LIST_HEADER,
        3,
        Some(text_flags::COLOR_CODES),
        res,
    );
    if let Some(list) = dialog.list_mut(list_id) {
        list.set_flag(list_flags::FRAME, false);
        list.set_flag(list_flags::FOCUS_RING, false);
        list.set_flag(list_flags::TILED_TRACK, false);
        list.set_font(res.m3_font(4).cloned());
        list.set_player_name_padding(4);
    }
    Some(dialog)
}

fn build_tab_dialog(
    id: FourCC,
    item_id: i16,
    caption: &[u8],
    jtab: Option<Arc<InterfaceArt>>,
    seq: i32,
    res: &mut Resources,
) -> Option<Dialog> {
    let mut dialog = open_panel(id, None, dialog_flags::TRANSPARENT, res)?;
    if let Some((item, button)) = dialog.control_mut(item_id).and_then(|c| c.button_mut()) {
        button.set_flags(button_flags::TOP_LEFT | button_flags::NO_SHADOW | button_flags::STICKS);
        button.set_shape(item, jtab, seq);
        button.set_text_color(item, TEXT_COLOR);
        button.set_font(item, res.m3_font(3).cloned());
    }
    dialog.set_button_caption(item_id, caption);
    Some(dialog)
}

pub struct M3RoomScreen {
    jtab: Option<Arc<InterfaceArt>>,
    nepi: Option<Arc<InterfaceArt>>,
    negi: Option<Arc<InterfaceArt>>,
    game_types: Vec<Vec<u8>>,
    rooms_rev: Option<u64>,
    active_room_id: Option<i16>,
    last_entered_room_id: Option<i16>,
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
    right_tab: RightTab,
    buddies_enabled: bool,
    order_enabled: bool,
    last_selected_player: Option<u32>,
    last_selected_game: Option<u32>,
    mute_label: Vec<u8>,
    unmute_label: Vec<u8>,
    buddy_label: Vec<u8>,
    not_buddy_label: Vec<u8>,
}

impl M3RoomScreen {
    pub fn open(
        room: &MetaserverRoom,
        res: &mut Resources,
        stack: &mut DialogStack,
    ) -> Option<Self> {
        let mut nema = open_panel(NEMA, Some(BG_ART), 0, res)?;
        let jtab = res.art(JTAB_ART);

        for id in [
            NEMA_LEAVE,
            NEMA_HOST_GAME,
            NEMA_ENTER_OR_JOIN,
            NEMA_SAVE_FILM,
        ] {
            style_jtab_button(&mut nema, id, jtab.clone(), JTAB_LONG_SEQ, 3, res);
        }
        for id in [NEMA_MUTE, NEMA_STATS, NEMA_FIND, NEMA_BUDDY] {
            style_jtab_button(&mut nema, id, jtab.clone(), JTAB_SHORT_SEQ, 2, res);
        }

        if let Some((item, button)) = nema.control_mut(NEMA_SEND).and_then(|c| c.button_mut()) {
            button.set_no_shape(item, 0, 0);
            button.set_caption(item, b"");
            item.flags |= item_flags::REPORT_AT_PRESS;
        }
        if let Some(chat) = nema.list_mut(NEMA_CHAT_LOG) {
            chat.set_flag(list_flags::FRAME, false);
            chat.set_flag(list_flags::FOCUS_RING, false);
            chat.set_flag(list_flags::TILED_TRACK, false);
            chat.set_font(res.m3_font(4).cloned());
        }
        style_m3_edit(&mut nema, NEMA_CHAT_EDIT, 4, TEXT_COLOR, CHAT_MAX, res);
        nema.set_focus(NEMA_CHAT_EDIT);
        nema.set_default_item(NEMA_SEND);
        nema.set_cancel_item(NEMA_LEAVE);
        nema.set_enabled(NEMA_SEND, true);
        nema.set_visible(NEMA_SAVE_FILM, false);
        nema.set_button_caption(NEMA_LEAVE, b"Leave");
        nema.set_button_caption(NEMA_HOST_GAME, b"Host Game");
        nema.set_button_caption(NEMA_ENTER_OR_JOIN, b"Join Game");
        nema.set_button_caption(NEMA_STATS, b"Stats");
        nema.set_button_caption(NEMA_FIND, b"Find");
        stack.push(nema);

        let tab_room = non_empty(res.string_line(INMS, STRING_TAB_ROOM), b"Room");
        let tab_buddy = non_empty(res.string_line(INMS, STRING_TAB_BUDDY), b"Buddy");
        let tab_order = non_empty(res.string_line(INMS, STRING_TAB_ORDER), b"Order");

        let right_tab = if room.display_room_id().is_some() {
            RightTab::Room
        } else {
            RightTab::World
        };

        if let Some(rota) = build_tab_dialog(
            ROTA,
            ROTA_TAB,
            &tab_room,
            jtab.clone(),
            if room.active_tab == RoomTab::Players {
                JTAB_TAB_DOWN
            } else {
                JTAB_TAB_UP
            },
            res,
        ) {
            stack.push(rota);
        }
        if let Some(mut buta) = build_tab_dialog(
            BUTA,
            BUTA_TAB,
            &tab_buddy,
            jtab.clone(),
            if room.active_tab == RoomTab::Buddies {
                JTAB_TAB_DOWN
            } else {
                JTAB_TAB_UP
            },
            res,
        ) {
            buta.set_enabled(BUTA_TAB, room.buddies_tab_enabled);
            stack.push(buta);
        }
        if let Some(mut orta) = build_tab_dialog(
            ORTA,
            ORTA_TAB,
            &tab_order,
            jtab.clone(),
            if room.active_tab == RoomTab::Order {
                JTAB_TAB_DOWN
            } else {
                JTAB_TAB_UP
            },
            res,
        ) {
            orta.set_enabled(ORTA_TAB, room.order_tab_enabled);
            orta.set_panel_visible(room.order_tab_enabled);
            stack.push(orta);
        }

        if let Some(lota) = build_tab_dialog(
            LOTA,
            LOTA_TAB,
            b"World",
            jtab.clone(),
            if right_tab == RightTab::World {
                JTAB_TAB_DOWN
            } else {
                JTAB_TAB_UP
            },
            res,
        ) {
            stack.push(lota);
        }
        let room_title = room
            .active_room()
            .map_or_else(|| b"Room".to_vec(), |r| r.name.0.clone());
        if let Some(nata) = build_tab_dialog(
            NATA,
            NATA_TAB,
            &room_title,
            jtab.clone(),
            if right_tab == RightTab::Room {
                JTAB_TAB_LONG_DOWN
            } else {
                JTAB_TAB_LONG_UP
            },
            res,
        ) {
            stack.push(nata);
        }

        if let Some(mut plli) = build_left_list_panel(PLLI, PLLI_LIST, b"PLAYERS", res) {
            plli.set_panel_visible(room.active_tab == RoomTab::Players);
            stack.push(plli);
        }
        if let Some(mut pbli) = build_left_list_panel(PBLI, PBLI_LIST, b"BUDDIES", res) {
            pbli.set_panel_visible(room.active_tab == RoomTab::Buddies);
            stack.push(pbli);
        }
        if let Some(mut poli) = build_left_list_panel(POLI, POLI_LIST, b"ORDER", res) {
            poli.set_panel_visible(room.active_tab == RoomTab::Order);
            stack.push(poli);
        }

        if let Some(mut roli) = open_panel(ROLI, None, dialog_flags::TRANSPARENT, res) {
            if let Some(list) = roli.list_mut(ROLI_LIST) {
                list.set_flag(list_flags::FRAME, false);
                list.set_flag(list_flags::FOCUS_RING, false);
                list.set_flag(list_flags::TILED_TRACK, false);
                list.set_font(res.m3_font(5).cloned());
                list.set_row_colors(
                    TEXT_COLOR,
                    [0x8000, 0x7400, 0x5800],
                    PARCHMENT_SELECT_BG,
                    PARCHMENT_INK,
                );
            }
            roli.set_panel_visible(right_tab == RightTab::World);
            stack.push(roli);
        }
        if let Some(mut gali) = open_panel(GALI, None, dialog_flags::TRANSPARENT, res) {
            if let Some(list) = gali.list_mut(GALI_LIST) {
                list.set_flag(list_flags::FRAME, false);
                list.set_flag(list_flags::FOCUS_RING, false);
                list.set_flag(list_flags::TILED_TRACK, false);
                list.set_font(res.m3_font(3).or_else(|| res.m3_font(4)).cloned());
            }
            gali.set_panel_visible(right_tab == RightTab::Room);
            stack.push(gali);
        }

        let mute_label = non_empty(res.string_line(INMS, STRING_MUTE), b"Mute");
        let unmute_label = non_empty(res.string_line(INMS, STRING_UNMUTE), b"Unmute");
        let buddy_label = non_empty(res.string_line(INMS, STRING_TAB_BUDDY), b"Buddy");
        let not_buddy_label = non_empty(res.string_line(INMS, STRING_NOT_BUDDY), b"Not Buddy");

        let mut screen = Self {
            jtab,
            nepi: res.art(NEPI),
            negi: res.art(NEGI),
            game_types: res.string_list(INNN).to_vec(),
            rooms_rev: None,
            active_room_id: None,
            last_entered_room_id: room.active_room_id,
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
            right_tab,
            buddies_enabled: room.buddies_tab_enabled,
            order_enabled: room.order_tab_enabled,
            last_selected_player: room.selected_player,
            last_selected_game: room.selected_game,
            mute_label,
            unmute_label,
            buddy_label,
            not_buddy_label,
        };
        screen.sync(room, stack, false, 0);
        Some(screen)
    }

    pub fn sync_background(
        &mut self,
        room: &MetaserverRoom,
        stack: &mut DialogStack,
        now_tick: u64,
    ) {
        self.sync(room, stack, false, now_tick);
    }

    fn apply_left_tabs(&self, room: &MetaserverRoom, stack: &mut DialogStack) {
        let tabs = [
            (ROTA, ROTA_TAB, room.active_tab == RoomTab::Players, true),
            (
                BUTA,
                BUTA_TAB,
                room.active_tab == RoomTab::Buddies,
                room.buddies_tab_enabled,
            ),
            (
                ORTA,
                ORTA_TAB,
                room.active_tab == RoomTab::Order,
                room.order_tab_enabled,
            ),
        ];
        for (dlg_id, item_id, active, enabled) in tabs {
            if let Some(d) = stack.find_mut(dlg_id) {
                let seq = if active { JTAB_TAB_DOWN } else { JTAB_TAB_UP };
                if let Some((item, button)) = d.control_mut(item_id).and_then(|c| c.button_mut()) {
                    button.set_shape(item, self.jtab.clone(), seq);
                    button.set_state(item, 0);
                }
                d.set_enabled_if(item_id, enabled);
                if dlg_id == ORTA {
                    d.set_panel_visible(enabled);
                }
            }
        }
        if let Some(d) = stack.find_mut(PLLI) {
            d.set_panel_visible(room.active_tab == RoomTab::Players);
        }
        if let Some(d) = stack.find_mut(PBLI) {
            d.set_panel_visible(room.active_tab == RoomTab::Buddies);
        }
        if let Some(d) = stack.find_mut(POLI) {
            d.set_panel_visible(room.active_tab == RoomTab::Order);
        }
    }

    fn apply_right_tabs(&self, stack: &mut DialogStack) {
        if let Some(d) = stack.find_mut(LOTA) {
            let seq = if self.right_tab == RightTab::World {
                JTAB_TAB_DOWN
            } else {
                JTAB_TAB_UP
            };
            if let Some((item, button)) = d.control_mut(LOTA_TAB).and_then(|c| c.button_mut()) {
                button.set_shape(item, self.jtab.clone(), seq);
                button.set_state(item, 0);
            }
        }
        if let Some(d) = stack.find_mut(NATA) {
            let seq = if self.right_tab == RightTab::Room {
                JTAB_TAB_LONG_DOWN
            } else {
                JTAB_TAB_LONG_UP
            };
            if let Some((item, button)) = d.control_mut(NATA_TAB).and_then(|c| c.button_mut()) {
                button.set_shape(item, self.jtab.clone(), seq);
                button.set_state(item, 0);
            }
        }
        if let Some(d) = stack.find_mut(ROLI) {
            d.set_panel_visible(self.right_tab == RightTab::World);
        }
        if let Some(d) = stack.find_mut(GALI) {
            d.set_panel_visible(self.right_tab == RightTab::Room);
        }
    }

    fn sync(
        &mut self,
        room: &MetaserverRoom,
        stack: &mut DialogStack,
        shift_held: bool,
        now_tick: u64,
    ) {
        if room.active_room_id != self.last_entered_room_id {
            self.last_entered_room_id = room.active_room_id;
            if room.active_room_id.is_some() && self.right_tab != RightTab::Room {
                self.right_tab = RightTab::Room;
                self.apply_right_tabs(stack);
            }
        }

        if let Some(nema) = stack.find_mut(NEMA) {
            let host_caption: &[u8] = if shift_held {
                b"Autohost"
            } else {
                b"Host Game"
            };
            nema.set_button_caption_if_changed(NEMA_HOST_GAME, host_caption);
        }

        let display_room_id = room.display_room_id();
        if self.rooms_rev != Some(room.rooms_rev)
            || display_room_id != self.active_room_id
            || room.max_players_per_room != self.max_players_per_room
        {
            if let Some(nata) = stack.find_mut(NATA) {
                let caption = room
                    .active_room()
                    .map_or_else(|| b"Room".to_vec(), |r| r.name.0.clone());
                nata.set_button_caption_if_changed(NATA_TAB, &caption);
            }
            if let Some(roli) = stack.find_mut(ROLI) {
                let prev_sel = roli.selected_list_value(ROLI_LIST);
                if let Some(list) = roli.list_mut(ROLI_LIST) {
                    list.clear();
                    for entry in &room.rooms {
                        let is_current = Some(entry.info.room_id) == display_room_id;
                        let text = format_room_row(entry, room.max_players_per_room, is_current);
                        let enabled = !entry.is_full && !entry.is_locked;
                        list.add_row(&text, i32::from(entry.info.room_id), enabled);
                    }
                    if let Some(sel) = prev_sel {
                        list.select_value(sel);
                    } else if let Some(active) = display_room_id {
                        list.select_value(i32::from(active));
                    }
                }
                if let Some(c) = roli.control_mut(ROLI_LIST) {
                    c.item.dirty = true;
                }
            }
            self.active_room_id = display_room_id;
            self.max_players_per_room = room.max_players_per_room;
            self.rooms_rev = Some(room.rooms_rev);
        }

        if self.buddies_enabled != room.buddies_tab_enabled
            || self.order_enabled != room.order_tab_enabled
            || self.active_tab != room.active_tab
        {
            let tab_changed = self.active_tab != room.active_tab;
            self.buddies_enabled = room.buddies_tab_enabled;
            self.order_enabled = room.order_tab_enabled;
            self.active_tab = room.active_tab;
            self.apply_left_tabs(room, stack);
            if tab_changed {
                if room.active_tab == RoomTab::Buddies
                    && let Some(list) = stack.find_mut(PBLI).and_then(|d| d.list_mut(PBLI_LIST))
                {
                    list.reset_refresh_timer(now_tick);
                } else if room.active_tab == RoomTab::Order
                    && let Some(list) = stack.find_mut(POLI).and_then(|d| d.list_mut(POLI_LIST))
                {
                    list.reset_refresh_timer(now_tick);
                }
            }
        }

        if self.players_rev != Some(room.players_rev) {
            let player_rows: Vec<PlayerRow> = room.players.iter().map(player_row_of).collect();
            if player_rows != self.players {
                if let Some(plli) = stack.find_mut(PLLI) {
                    if let Some(list) = plli.list_mut(PLLI_LIST) {
                        list.set_player_rows(player_rows.clone(), self.nepi.clone());
                        if let Some(sel) = room.selected_player {
                            list.select_value(sel as i32);
                        }
                    }
                    if let Some(c) = plli.control_mut(PLLI_LIST) {
                        c.item.dirty = true;
                    }
                    let header = format!("PLAYERS ({})", player_rows.len());
                    plli.set_static_text(LIST_HEADER, header.as_bytes());
                }
                self.players = player_rows;
            }
            self.players_rev = Some(room.players_rev);
        }

        if self.buddies_rev != Some(room.buddies_rev) {
            let buddy_rows = search_rows_of(&room.buddy_results, room);
            if buddy_rows != self.buddies {
                if let Some(pbli) = stack.find_mut(PBLI) {
                    if let Some(list) = pbli.list_mut(PBLI_LIST) {
                        list.set_player_rows(buddy_rows.clone(), self.nepi.clone());
                    }
                    if let Some(c) = pbli.control_mut(PBLI_LIST) {
                        c.item.dirty = true;
                    }
                    let header = format!("BUDDIES ({})", buddy_rows.len());
                    pbli.set_static_text(LIST_HEADER, header.as_bytes());
                }
                self.buddies = buddy_rows;
            }
            self.buddies_rev = Some(room.buddies_rev);
        }

        if self.order_rev != Some(room.order_rev) {
            let order_rows = search_rows_of(&room.order_results, room);
            if order_rows != self.order_members {
                if let Some(poli) = stack.find_mut(POLI) {
                    if let Some(list) = poli.list_mut(POLI_LIST) {
                        list.set_player_rows(order_rows.clone(), self.nepi.clone());
                    }
                    if let Some(c) = poli.control_mut(POLI_LIST) {
                        c.item.dirty = true;
                    }
                    let header = format!("ORDER ({})", order_rows.len());
                    poli.set_static_text(LIST_HEADER, header.as_bytes());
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
                if let Some(gali) = stack.find_mut(GALI) {
                    if let Some(list) = gali.list_mut(GALI_LIST) {
                        list.set_game_rows(game_rows.clone(), self.negi.clone(), now_tick);
                        if let Some(sel) = room.selected_game {
                            list.select_value(sel as i32);
                        }
                    }
                    if let Some(c) = gali.control_mut(GALI_LIST) {
                        c.item.dirty = true;
                    }
                }
                self.games = game_rows;
            }
            self.games_rev = Some(room.games_rev);
        }

        if let Some(nema) = stack.find_mut(NEMA) {
            let chat_dirty = sync_chat_lines(
                &mut self.chat_synced,
                &mut self.chat_clear_rev,
                room,
                |op| {
                    if let Some(list) = nema.list_mut(NEMA_CHAT_LOG) {
                        match op {
                            ChatSyncOp::Clear => list.clear(),
                            ChatSyncOp::Line(line) => append_chat_line(list, line),
                        }
                    }
                },
            );
            if chat_dirty && let Some(c) = nema.control_mut(NEMA_CHAT_LOG) {
                c.item.dirty = true;
            }
        }

        self.update_action_buttons(room, stack);
    }

    const fn active_left_panel(&self) -> (FourCC, i16) {
        match self.active_tab {
            RoomTab::Players => (PLLI, PLLI_LIST),
            RoomTab::Buddies => (PBLI, PBLI_LIST),
            RoomTab::Order => (POLI, POLI_LIST),
        }
    }

    fn selected_player_id(&self, stack: &DialogStack) -> Option<u32> {
        let (dlg_id, list_id) = self.active_left_panel();
        stack
            .find(dlg_id)?
            .selected_list_value(list_id)
            .map(|v| v as u32)
    }

    fn selected_game_id(stack: &DialogStack) -> Option<u32> {
        stack
            .find(GALI)?
            .control(GALI_LIST)?
            .list()?
            .selected_game_id()
    }

    fn selected_room_id(stack: &DialogStack) -> Option<i16> {
        stack
            .find(ROLI)?
            .selected_list_value(ROLI_LIST)
            .map(|v| v as i16)
    }

    fn update_action_buttons(&self, room: &MetaserverRoom, stack: &mut DialogStack) {
        let sel_player = self.selected_player_id(stack);
        let is_other = sel_player.is_some_and(|id| id != 0 && id != room.user_id);
        let sel_game = Self::selected_game_id(stack);
        let sel_room = Self::selected_room_id(stack);

        let Some(nema) = stack.find_mut(NEMA) else {
            return;
        };

        nema.set_enabled_if(NEMA_MUTE, is_other);
        let gagged = sel_player.is_some_and(|id| room.is_gagged(id));
        nema.set_button_caption_if_changed(
            NEMA_MUTE,
            if gagged {
                &self.unmute_label
            } else {
                &self.mute_label
            },
        );

        let can_stats = sel_player.is_some() || (!room.is_guest && room.user_id != 0);
        nema.set_enabled_if(NEMA_STATS, can_stats);
        nema.set_enabled_if(NEMA_FIND, room.connected);

        nema.set_enabled_if(NEMA_BUDDY, is_other && !room.is_guest);
        let is_buddy = sel_player.is_some_and(|id| room.is_buddy(id));
        nema.set_button_caption_if_changed(
            NEMA_BUDDY,
            if is_buddy {
                &self.not_buddy_label
            } else {
                &self.buddy_label
            },
        );

        nema.set_enabled_if(
            NEMA_HOST_GAME,
            room.connected && room.pending_room_id.is_none(),
        );

        match self.right_tab {
            RightTab::World => {
                nema.set_button_caption_if_changed(NEMA_ENTER_OR_JOIN, b"Enter Room");
                let can_enter = sel_room.is_some_and(|id| {
                    room.rooms
                        .iter()
                        .find(|r| r.info.room_id == id)
                        .is_some_and(|r| !r.is_full && !r.is_locked)
                });
                nema.set_enabled_if(NEMA_ENTER_OR_JOIN, room.connected && can_enter);
            }
            RightTab::Room => {
                nema.set_button_caption_if_changed(NEMA_ENTER_OR_JOIN, b"Join Game");
                let can_join = sel_game.is_some_and(|id| Self::can_join_game(room, id));
                nema.set_enabled_if(NEMA_ENTER_OR_JOIN, can_join);
            }
        }
    }

    fn can_join_game(room: &MetaserverRoom, gid: u32) -> bool {
        room.game(gid).is_some_and(|g| {
            g.incompatible.is_none() && !g.is_closed && (!g.in_progress || g.allows_midgame)
        })
    }

    pub fn frame(&mut self, room: &MetaserverRoom, frame: &mut MetaserverFrame<'_>) {
        self.sync(room, frame.stack, frame.input.shift_held, frame.now_tick);

        if self.active_tab != RoomTab::Players {
            let (dlg_id, list_id) = self.active_left_panel();
            let refresh_due = frame
                .stack
                .find_mut(dlg_id)
                .and_then(|d| d.list_mut(list_id))
                .is_some_and(|l| l.take_refresh_needed());
            if refresh_due {
                frame
                    .out
                    .metaserver_actions
                    .push(MetaserverAction::RefreshTab {
                        now_ms: frame.input.now_ms,
                    });
            }
        }

        if self.active_tab == RoomTab::Players {
            let sel_player = self.selected_player_id(frame.stack);
            if sel_player != self.last_selected_player {
                self.last_selected_player = sel_player;
                frame
                    .out
                    .metaserver_actions
                    .push(MetaserverAction::SelectPlayer(sel_player));
            }
        }

        let sel_game = Self::selected_game_id(frame.stack);
        if sel_game != self.last_selected_game {
            self.last_selected_game = sel_game;
            frame
                .out
                .metaserver_actions
                .push(MetaserverAction::SelectGame(sel_game));
        }

        // Double-click handling across separate panel dialogs.
        if let Some(plli) = frame.stack.find_mut(PLLI)
            && plli.take_double_clicked_item() == Some(PLLI_LIST)
            && let Some(pid) = plli.selected_list_value(PLLI_LIST).map(|v| v as u32)
        {
            frame
                .out
                .metaserver_actions
                .push(MetaserverAction::OpenPlayerInfo(pid));
        }
        for (dlg_id, list_id, results) in [
            (PBLI, PBLI_LIST, &room.buddy_results),
            (POLI, POLI_LIST, &room.order_results),
        ] {
            if let Some(dlg) = frame.stack.find_mut(dlg_id)
                && dlg.take_double_clicked_item() == Some(list_id)
                && let Some(pid) = dlg.selected_list_value(list_id).map(|v| v as u32)
                && let Some(entry) = results.iter().find(|r| r.player_id == pid)
            {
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
        if let Some(roli) = frame.stack.find_mut(ROLI)
            && roli.take_double_clicked_item() == Some(ROLI_LIST)
            && let Some(room_id) = roli.selected_list_value(ROLI_LIST).map(|v| v as i16)
        {
            if Some(room_id) != room.display_room_id() {
                frame
                    .out
                    .metaserver_actions
                    .push(MetaserverAction::SwitchRoom(room_id));
            } else {
                self.right_tab = RightTab::Room;
                self.apply_right_tabs(frame.stack);
            }
        }
        if let Some(gali) = frame.stack.find_mut(GALI)
            && gali.take_double_clicked_item() == Some(GALI_LIST)
            && let Some(gid) = gali
                .control(GALI_LIST)
                .and_then(|c| c.list())
                .and_then(|l| l.selected_game_id())
            && Self::can_join_game(room, gid)
        {
            frame
                .out
                .metaserver_actions
                .push(MetaserverAction::JoinGame(gid));
        }

        let hits: Vec<(FourCC, i16)> = frame.hits.iter().map(|h| (h.dialog, h.item)).collect();
        for (dlg, item) in hits {
            match (dlg, item) {
                (ROTA, ROTA_TAB) if self.active_tab != RoomTab::Players => {
                    frame
                        .out
                        .metaserver_actions
                        .push(MetaserverAction::SelectTab(RoomTab::Players));
                }
                (BUTA, BUTA_TAB)
                    if room.buddies_tab_enabled && self.active_tab != RoomTab::Buddies =>
                {
                    frame
                        .out
                        .metaserver_actions
                        .push(MetaserverAction::SelectTab(RoomTab::Buddies));
                }
                (ORTA, ORTA_TAB) if room.order_tab_enabled && self.active_tab != RoomTab::Order => {
                    frame
                        .out
                        .metaserver_actions
                        .push(MetaserverAction::SelectTab(RoomTab::Order));
                }
                (LOTA, LOTA_TAB) if self.right_tab != RightTab::World => {
                    self.right_tab = RightTab::World;
                    self.apply_right_tabs(frame.stack);
                    self.update_action_buttons(room, frame.stack);
                }
                (NATA, NATA_TAB) if self.right_tab != RightTab::Room => {
                    self.right_tab = RightTab::Room;
                    self.apply_right_tabs(frame.stack);
                    self.update_action_buttons(room, frame.stack);
                }
                (NEMA, NEMA_SEND) => {
                    let typed = frame
                        .stack
                        .find_mut(NEMA)
                        .map(|nema| {
                            let s = nema.edit_text_slice(NEMA_CHAT_EDIT).to_vec();
                            if !s.is_empty() {
                                nema.set_edit_text(NEMA_CHAT_EDIT, b"");
                            }
                            s
                        })
                        .unwrap_or_default();
                    if !typed.is_empty() {
                        if typed.starts_with(b".") {
                            frame
                                .out
                                .metaserver_actions
                                .push(MetaserverAction::SendChat(Text(typed)));
                        } else if self.active_tab == RoomTab::Players
                            && let Some(target_id) = self
                                .selected_player_id(frame.stack)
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
                (NEMA, NEMA_LEAVE) => {
                    frame
                        .out
                        .metaserver_actions
                        .push(MetaserverAction::Disconnect);
                }
                (NEMA, NEMA_MUTE) => {
                    if let Some(pid) = self
                        .selected_player_id(frame.stack)
                        .filter(|&id| id != 0 && id != room.user_id)
                    {
                        frame
                            .out
                            .metaserver_actions
                            .push(MetaserverAction::ToggleGag(pid));
                    }
                }
                (NEMA, NEMA_STATS) => {
                    let target = self
                        .selected_player_id(frame.stack)
                        .or_else(|| (!room.is_guest && room.user_id != 0).then_some(room.user_id));
                    if let Some(pid) = target {
                        frame
                            .out
                            .metaserver_actions
                            .push(MetaserverAction::OpenPlayerInfo(pid));
                    }
                }
                (NEMA, NEMA_FIND) => {
                    frame
                        .out
                        .metaserver_actions
                        .push(MetaserverAction::OpenFindPlayer);
                }
                (NEMA, NEMA_BUDDY) => {
                    if let Some(pid) = self
                        .selected_player_id(frame.stack)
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
                (NEMA, NEMA_HOST_GAME) => {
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
                (NEMA, NEMA_ENTER_OR_JOIN) => match self.right_tab {
                    RightTab::World => {
                        if let Some(room_id) = Self::selected_room_id(frame.stack) {
                            if Some(room_id) != room.display_room_id() {
                                frame
                                    .out
                                    .metaserver_actions
                                    .push(MetaserverAction::SwitchRoom(room_id));
                            } else {
                                self.right_tab = RightTab::Room;
                                self.apply_right_tabs(frame.stack);
                                self.update_action_buttons(room, frame.stack);
                            }
                        }
                    }
                    RightTab::Room => {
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
                },
                _ => {}
            }
        }
    }
}

fn open_m3_find_player(
    data: &mandrake_session::metaserver::FindPlayerModal,
    res: &mut Resources,
    stack: &mut DialogStack,
) -> Option<find_player::FindPlayerScreen> {
    let screen = find_player::FindPlayerScreen::open_centered(data, res, stack)?;
    if let Some(dialog) = stack.find_mut(find_player::FIPL)
        && let Some(list) = dialog.list_mut(find_player::RESULTS)
    {
        list.set_font(res.m3_font(2).cloned());
        list.set_row_colors(
            TEXT_COLOR,
            [0x8000, 0x7400, 0x5800],
            PARCHMENT_SELECT_BG,
            PARCHMENT_INK,
        );
    }
    Some(screen)
}

fn open_m3_player_info(
    data: &mandrake_session::metaserver::PlayerInfoModal,
    res: &mut Resources,
    stack: &mut DialogStack,
) -> Option<player_info::PlayerInfoScreen> {
    let screen = player_info::PlayerInfoScreen::open_centered(data, res, stack)?;
    if let Some(dialog) = stack.find_mut(player_info::STAT) {
        if let Some(list) = dialog.list_mut(player_info::CATEGORIES) {
            list.set_font(res.m3_font(2).cloned());
            list.set_row_colors(
                TEXT_COLOR,
                [0x8000, 0x7400, 0x5800],
                PARCHMENT_SELECT_BG,
                PARCHMENT_INK,
            );
        }
        if let Some((item, btn)) = dialog
            .control_mut(player_info::ORDER_SCORES)
            .and_then(|c| c.button_mut())
        {
            btn.set_text_color(item, PARCHMENT_INK);
        }
    }
    Some(screen)
}

enum ModalState {
    None,
    Error(M3ProgressModal),
    Password(M3PasswordModal),
    FindPlayer(find_player::FindPlayerScreen),
    PlayerInfo(player_info::PlayerInfoScreen),
    UrlPrompt(M3UrlPromptModal),
}

enum ActiveState {
    Connecting(M3ProgressModal),
    Error(M3ProgressModal),
    Room {
        base: Box<M3RoomScreen>,
        modal: ModalState,
    },
    StandaloneUrlPrompt(M3UrlPromptModal),
}

pub struct M3MetaserverController {
    kind: Option<MetaserverScreenKind>,
    state: Option<ActiveState>,
}

impl Default for M3MetaserverController {
    fn default() -> Self {
        Self::new()
    }
}

impl M3MetaserverController {
    pub const fn new() -> Self {
        Self {
            kind: None,
            state: None,
        }
    }

    pub fn clear(&mut self) {
        self.kind = None;
        self.state = None;
    }

    pub fn is_active(&self) -> bool {
        self.kind.is_some()
    }

    pub fn ensure_open(
        &mut self,
        screen: &MetaserverScreen<'_>,
        res: &mut Resources,
        stack: &mut DialogStack,
    ) -> bool {
        let next = MetaserverScreenKind::of(screen);
        let want_room = next.uses_room_base()
            || matches!(
                screen,
                MetaserverScreen::Error(Some(_), _) | MetaserverScreen::UrlPrompt(Some(_), _)
            );
        let has_room = matches!(self.state, Some(ActiveState::Room { .. }));
        if self.kind == Some(next) && self.state.is_some() && want_room == has_room {
            return false;
        }

        let keep_room = has_room && want_room;
        if keep_room {
            if let Some(ActiveState::Room { modal, .. }) = &mut self.state {
                pop_modal(modal, stack);
                *modal = match screen {
                    MetaserverScreen::Room(_) => ModalState::None,
                    MetaserverScreen::Error(_, e) => M3ProgressModal::open_error(e, res, stack)
                        .map_or(ModalState::None, ModalState::Error),
                    MetaserverScreen::PasswordPrompt(_, p) => M3PasswordModal::open(p, res, stack)
                        .map_or(ModalState::None, ModalState::Password),
                    MetaserverScreen::FindPlayer(_, f) => open_m3_find_player(f, res, stack)
                        .map_or(ModalState::None, ModalState::FindPlayer),
                    MetaserverScreen::PlayerInfo(_, info) => open_m3_player_info(info, res, stack)
                        .map_or(ModalState::None, ModalState::PlayerInfo),
                    MetaserverScreen::UrlPrompt(_, u) => M3UrlPromptModal::open(u, res, stack)
                        .map_or(ModalState::None, ModalState::UrlPrompt),
                    _ => ModalState::None,
                };
            }
            self.kind = Some(next);
            return true;
        }

        stack.clear();
        self.state = match screen {
            MetaserverScreen::ServerSelect(_) => None,
            MetaserverScreen::Connecting(c) => {
                M3ProgressModal::open_connecting(c, res, stack).map(ActiveState::Connecting)
            }
            MetaserverScreen::Error(Some(r), e) => M3RoomScreen::open(r, res, stack).map(|base| {
                let modal = M3ProgressModal::open_error(e, res, stack)
                    .map_or(ModalState::None, ModalState::Error);
                ActiveState::Room {
                    base: Box::new(base),
                    modal,
                }
            }),
            MetaserverScreen::Error(None, e) => {
                M3ProgressModal::open_error(e, res, stack).map(ActiveState::Error)
            }
            MetaserverScreen::Room(r) => {
                M3RoomScreen::open(r, res, stack).map(|base| ActiveState::Room {
                    base: Box::new(base),
                    modal: ModalState::None,
                })
            }
            MetaserverScreen::PasswordPrompt(r, p) => {
                M3RoomScreen::open(r, res, stack).map(|base| {
                    let modal = M3PasswordModal::open(p, res, stack)
                        .map_or(ModalState::None, ModalState::Password);
                    ActiveState::Room {
                        base: Box::new(base),
                        modal,
                    }
                })
            }
            MetaserverScreen::FindPlayer(r, f) => M3RoomScreen::open(r, res, stack).map(|base| {
                let modal = open_m3_find_player(f, res, stack)
                    .map_or(ModalState::None, ModalState::FindPlayer);
                ActiveState::Room {
                    base: Box::new(base),
                    modal,
                }
            }),
            MetaserverScreen::PlayerInfo(r, info) => {
                M3RoomScreen::open(r, res, stack).map(|base| {
                    let modal = open_m3_player_info(info, res, stack)
                        .map_or(ModalState::None, ModalState::PlayerInfo);
                    ActiveState::Room {
                        base: Box::new(base),
                        modal,
                    }
                })
            }
            MetaserverScreen::UrlPrompt(Some(r), u) => {
                M3RoomScreen::open(r, res, stack).map(|base| {
                    let modal = M3UrlPromptModal::open(u, res, stack)
                        .map_or(ModalState::None, ModalState::UrlPrompt);
                    ActiveState::Room {
                        base: Box::new(base),
                        modal,
                    }
                })
            }
            MetaserverScreen::UrlPrompt(None, u) => {
                M3UrlPromptModal::open(u, res, stack).map(ActiveState::StandaloneUrlPrompt)
            }
        };
        self.kind = Some(next);
        true
    }

    pub fn frame(&mut self, screen: &MetaserverScreen<'_>, frame: &mut MetaserverFrame<'_>) {
        let Some(state) = &mut self.state else {
            return;
        };
        match (state, screen) {
            (ActiveState::Connecting(c), MetaserverScreen::Connecting(data)) => {
                c.frame_connecting(data, frame);
            }
            (ActiveState::Error(e), MetaserverScreen::Error(_, data)) => {
                e.frame_error(data, frame);
            }
            (ActiveState::Room { base, .. }, MetaserverScreen::Room(r)) => {
                base.frame(r, frame);
            }
            (
                ActiveState::Room {
                    base,
                    modal: ModalState::Error(e),
                },
                MetaserverScreen::Error(Some(r), data),
            ) => {
                base.sync_background(r, frame.stack, frame.now_tick);
                e.frame_error(data, frame);
            }
            (
                ActiveState::Room {
                    base,
                    modal: ModalState::Password(p),
                },
                MetaserverScreen::PasswordPrompt(r, data),
            ) => {
                base.sync_background(r, frame.stack, frame.now_tick);
                p.frame(data, frame);
            }
            (
                ActiveState::Room {
                    base,
                    modal: ModalState::FindPlayer(f),
                },
                MetaserverScreen::FindPlayer(r, data),
            ) => {
                base.sync_background(r, frame.stack, frame.now_tick);
                f.frame(data, frame);
            }
            (
                ActiveState::Room {
                    base,
                    modal: ModalState::PlayerInfo(info),
                },
                MetaserverScreen::PlayerInfo(r, data),
            ) => {
                base.sync_background(r, frame.stack, frame.now_tick);
                info.frame(data, frame);
            }
            (
                ActiveState::Room {
                    base,
                    modal: ModalState::UrlPrompt(u),
                },
                MetaserverScreen::UrlPrompt(Some(r), data),
            ) => {
                base.sync_background(r, frame.stack, frame.now_tick);
                u.frame(data, frame);
            }
            (ActiveState::StandaloneUrlPrompt(u), MetaserverScreen::UrlPrompt(_, data)) => {
                u.frame(data, frame);
            }
            _ => {}
        }
    }
}

fn pop_modal(modal: &mut ModalState, stack: &mut DialogStack) {
    let expected = match modal {
        ModalState::None => return,
        ModalState::Error(e) => e.dialog_id(),
        ModalState::Password(_) => GEID,
        ModalState::FindPlayer(_) => find_player::FIPL,
        ModalState::PlayerInfo(_) => player_info::STAT,
        ModalState::UrlPrompt(u) => u.dialog_id(),
    };
    close_if_top(stack, expected);
    *modal = ModalState::None;
}
