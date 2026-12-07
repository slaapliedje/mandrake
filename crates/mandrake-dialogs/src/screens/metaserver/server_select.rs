use mandrake_common::FourCC;
use mandrake_session::MetaserverAction;
use mandrake_session::metaserver::ServerSelect;

use super::MetaserverFrame;
use crate::core::{Dialog, DialogStack, dialog_flags};
use crate::resources::Resources;
use crate::screens::main_menu;

pub const SRSW: FourCC = FourCC(*b"srsw");
const INSH: FourCC = FourCC(*b"insh");

pub const OK: i16 = 1;
pub const CANCEL: i16 = 2;
pub const LIST: i16 = 3;
pub const TITLE: i16 = 4;

const TITLE_TEXT: &[u8] = b"Select Metaserver:";

pub struct ServerSelectScreen {
    labels: Vec<String>,
    selected: usize,
}

impl ServerSelectScreen {
    pub fn open(data: &ServerSelect, res: &mut Resources, stack: &mut DialogStack) -> Option<Self> {
        let def = res.dialog(SRSW)?;
        if stack.is_empty() {
            main_menu::push_behind(res, stack);
        }
        let mut dialog = Dialog::new(&def, SRSW, dialog_flags::MODAL, res);
        dialog.set_background(res.art(INSH), 0);
        dialog.set_default_item(OK);
        dialog.set_cancel_item(CANCEL);
        dialog.set_static_text(TITLE, TITLE_TEXT);
        if let Some(list) = dialog.list_mut(LIST) {
            list.set_double_click_item(OK);
        }
        let mut screen = Self {
            labels: Vec::new(),
            selected: usize::MAX,
        };
        screen.sync(data, &mut dialog);
        dialog.set_focus(LIST);
        stack.push(dialog);
        Some(screen)
    }

    fn sync(&mut self, data: &ServerSelect, dialog: &mut Dialog) {
        let labels: Vec<String> = data.entries.iter().map(|e| e.label.clone()).collect();
        if labels != self.labels {
            if let Some(list) = dialog.list_mut(LIST) {
                list.clear();
                for (idx, label) in labels.iter().enumerate() {
                    list.add_row(label.as_bytes(), idx as i32, true);
                }
                if data.selected < labels.len() {
                    list.select(data.selected);
                }
            }
            if let Some(c) = dialog.control_mut(LIST) {
                c.item.dirty = true;
            }
            self.labels = labels;
            self.selected = data.selected;
        } else if data.selected != self.selected {
            if let Some(list) = dialog.list_mut(LIST)
                && data.selected < self.labels.len()
            {
                list.select(data.selected);
            }
            if let Some(c) = dialog.control_mut(LIST) {
                c.item.dirty = true;
            }
            self.selected = data.selected;
        }
        dialog.set_enabled_if(OK, !self.labels.is_empty());
    }

    pub fn frame(&mut self, data: &ServerSelect, frame: &mut MetaserverFrame<'_>) {
        let Some(dialog) = frame.stack.find_mut(SRSW) else {
            return;
        };
        self.sync(data, dialog);

        if let Some(chosen) = dialog.selected_list_value(LIST) {
            let idx = chosen as usize;
            if idx != self.selected && idx < data.entries.len() {
                self.selected = idx;
                frame
                    .out
                    .metaserver_actions
                    .push(MetaserverAction::SelectServer(idx));
            }
        }

        for hit in frame.hits.iter().filter(|h| h.dialog == SRSW) {
            match hit.item {
                OK => frame
                    .out
                    .metaserver_actions
                    .push(MetaserverAction::ConfirmServerSelect),
                CANCEL => frame.out.metaserver_actions.push(MetaserverAction::Cancel),
                _ => {}
            }
        }
    }
}
