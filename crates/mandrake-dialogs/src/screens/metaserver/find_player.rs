use mandrake_common::FourCC;
use mandrake_session::metaserver::{FindPlayerModal, SearchPlayerResult};
use mandrake_session::{MetaserverAction, Text};

use super::MetaserverFrame;
use crate::core::{Dialog, DialogStack, dialog_flags};
use crate::resources::Resources;

pub const FIPL: FourCC = FourCC(*b"fipl");
const INFP: FourCC = FourCC(*b"infp");

pub const GO_TO_PLAYER: i16 = 1;
pub const CANCEL: i16 = 2;
pub const RESULTS: i16 = 3;
pub const NAME_LABEL: i16 = 4;
pub const QUERY_EDIT: i16 = 5;
pub const FIND_PLAYER: i16 = 6;
pub const INSTRUCTIONS: i16 = 7;

const QUERY_MAX_LEN: usize = 31;

pub struct FindPlayerScreen {
    results: Vec<SearchPlayerResult>,
    selected: Option<usize>,
    searching: bool,
    default_instructions: Vec<u8>,
}

impl FindPlayerScreen {
    pub fn open(
        data: &FindPlayerModal,
        res: &mut Resources,
        stack: &mut DialogStack,
    ) -> Option<Self> {
        Self::open_with_flags(data, dialog_flags::MODAL, res, stack)
    }

    pub fn open_centered(
        data: &FindPlayerModal,
        res: &mut Resources,
        stack: &mut DialogStack,
    ) -> Option<Self> {
        Self::open_with_flags(
            data,
            dialog_flags::MODAL | dialog_flags::CENTERED,
            res,
            stack,
        )
    }

    fn open_with_flags(
        data: &FindPlayerModal,
        flags: u16,
        res: &mut Resources,
        stack: &mut DialogStack,
    ) -> Option<Self> {
        let def = res.dialog(FIPL)?;
        let default_instructions = def
            .item(INSTRUCTIONS as u32)
            .map_or_else(Vec::new, |i| i.name.clone());
        let mut dialog = Dialog::new(&def, FIPL, flags, res);
        dialog.set_background(res.art(INFP), 0);
        dialog.set_default_item(FIND_PLAYER);
        dialog.set_cancel_item(CANCEL);
        if let Some((item, edit)) = dialog.control_mut(QUERY_EDIT).and_then(|c| c.edit_mut()) {
            edit.set_max_length(QUERY_MAX_LEN);
            if !data.query.0.is_empty() {
                edit.set_text(item, &data.query.0);
            }
        }
        if let Some(list) = dialog.list_mut(RESULTS) {
            list.set_double_click_item(GO_TO_PLAYER);
        }
        dialog.set_focus(QUERY_EDIT);
        let mut screen = Self {
            results: Vec::new(),
            selected: None,
            searching: false,
            default_instructions,
        };
        screen.sync(data, &mut dialog);
        stack.push(dialog);
        Some(screen)
    }

    fn sync(&mut self, data: &FindPlayerModal, dialog: &mut Dialog) {
        if data.results != self.results {
            if let Some(list) = dialog.list_mut(RESULTS) {
                list.clear();
                for (idx, r) in data.results.iter().enumerate() {
                    let row = format_search_row(r);
                    list.add_row(&row, idx as i32, true);
                }
                if let Some(sel) = data.selected.filter(|&i| i < data.results.len()) {
                    list.select(sel);
                }
            }
            if let Some(c) = dialog.control_mut(RESULTS) {
                c.item.dirty = true;
            }
            self.results = data.results.clone();
            self.selected = data.selected;
        } else if data.selected != self.selected {
            if let Some(list) = dialog.list_mut(RESULTS) {
                match data.selected.filter(|&i| i < self.results.len()) {
                    Some(sel) => list.select(sel),
                    None => list.clear_selection(),
                }
            }
            if let Some(c) = dialog.control_mut(RESULTS) {
                c.item.dirty = true;
            }
            self.selected = data.selected;
        }

        if data.searching != self.searching {
            let msg: &[u8] = if data.searching {
                b"Searching..."
            } else {
                &self.default_instructions
            };
            dialog.set_static_text(INSTRUCTIONS, msg);
            self.searching = data.searching;
        }

        let has_query = !dialog.edit_text_slice(QUERY_EDIT).is_empty();
        dialog.set_enabled_if(FIND_PLAYER, has_query && !data.searching);
        let can_go = dialog
            .selected_list_value(RESULTS)
            .and_then(|v| usize::try_from(v).ok())
            .is_some_and(|idx| idx < self.results.len());
        dialog.set_enabled_if(GO_TO_PLAYER, can_go);
    }

    pub fn frame(&mut self, data: &FindPlayerModal, frame: &mut MetaserverFrame<'_>) {
        let Some(dialog) = frame.stack.find_mut(FIPL) else {
            return;
        };
        self.sync(data, dialog);

        let list_sel = dialog
            .selected_list_value(RESULTS)
            .and_then(|v| usize::try_from(v).ok())
            .filter(|&i| i < data.results.len());
        if list_sel != self.selected {
            self.selected = list_sel;
            frame
                .out
                .metaserver_actions
                .push(MetaserverAction::SelectSearchResult(list_sel));
        }

        let query = dialog.edit_text_slice(QUERY_EDIT).to_vec();
        for hit in frame.hits.iter().filter(|h| h.dialog == FIPL) {
            match hit.item {
                FIND_PLAYER => {
                    if !query.is_empty() {
                        frame
                            .out
                            .metaserver_actions
                            .push(MetaserverAction::SearchPlayers(Text(query.clone())));
                    }
                }
                GO_TO_PLAYER => {
                    if let Some(idx) = list_sel
                        && let Some(entry) = data.results.get(idx)
                    {
                        frame
                            .out
                            .metaserver_actions
                            .push(MetaserverAction::GoToPlayer {
                                player_id: entry.player_id,
                                room_id: entry.room_id,
                            });
                    }
                }
                CANCEL => frame.out.metaserver_actions.push(MetaserverAction::Cancel),
                _ => {}
            }
        }
    }
}

fn format_search_row(r: &SearchPlayerResult) -> Vec<u8> {
    let mut out = r.name.0.clone();
    if !r.room_name.0.is_empty() {
        out.extend_from_slice(b" (");
        out.extend_from_slice(&r.room_name.0);
        out.push(b')');
    }
    if r.in_game {
        out.extend_from_slice(b" [In Game]");
    }
    out
}
