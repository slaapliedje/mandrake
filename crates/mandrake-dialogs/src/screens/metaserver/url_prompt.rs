use mandrake_common::FourCC;
use mandrake_session::MetaserverAction;
use mandrake_session::metaserver::UrlPromptModal;

use super::MetaserverFrame;
use crate::core::{Dialog, DialogStack, dialog_flags};
use crate::resources::Resources;
use crate::screens::main_menu;

pub const MEUD: FourCC = FourCC(*b"meud");

pub const MESSAGE: i16 = 1;
pub const NO: i16 = 2;
pub const YES: i16 = 3;

pub struct UrlPromptScreen {
    shown: Vec<u8>,
}

impl UrlPromptScreen {
    pub fn open(
        data: &UrlPromptModal,
        res: &mut Resources,
        stack: &mut DialogStack,
    ) -> Option<Self> {
        let def = res.dialog(MEUD)?;
        if stack.is_empty() {
            if stack.is_tfl() {
                crate::tfl::push_main_menu_behind(res, stack);
            } else {
                main_menu::push_behind(res, stack);
            }
        }
        let mut dialog = Dialog::new(&def, MEUD, dialog_flags::MODAL, res);
        dialog.set_default_item(YES);
        dialog.set_cancel_item(NO);
        let text = format_prompt(data);
        dialog.set_static_text(MESSAGE, &text);
        stack.push(dialog);
        Some(Self { shown: text })
    }

    pub fn frame(&mut self, data: &UrlPromptModal, frame: &mut MetaserverFrame<'_>) {
        let next = format_prompt(data);
        if next != self.shown {
            if let Some(dialog) = frame.stack.find_mut(MEUD) {
                dialog.set_static_text(MESSAGE, &next);
            }
            self.shown = next;
        }
        for hit in frame.hits.iter().filter(|h| h.dialog == MEUD) {
            match hit.item {
                YES => frame
                    .out
                    .metaserver_actions
                    .push(MetaserverAction::ConfirmUrl),
                NO => frame
                    .out
                    .metaserver_actions
                    .push(MetaserverAction::DeclineUrl),
                _ => {}
            }
        }
    }
}

pub(crate) fn format_prompt(data: &UrlPromptModal) -> Vec<u8> {
    if data.message.0.is_empty() {
        data.url.0.clone()
    } else if data.url.0.is_empty()
        || data
            .message
            .0
            .windows(data.url.0.len())
            .any(|w| w == data.url.0.as_slice())
    {
        data.message.0.clone()
    } else {
        let mut out = data.message.0.clone();
        out.push(b'\r');
        out.extend_from_slice(&data.url.0);
        out
    }
}
