use mandrake_common::FourCC;
use mandrake_session::MetaserverAction;
use mandrake_session::metaserver::{MetaserverConnecting, MetaserverError};

use super::{INMS, MetaserverFrame};
use crate::core::{Dialog, DialogStack, dialog_flags};
use crate::resources::Resources;
use crate::screens::main_menu;

pub const PRDN: FourCC = FourCC(*b"prdn");
const INNB: FourCC = FourCC(*b"innb");

pub const TEXT: i16 = 1;
pub const BUTTON: i16 = 2;

const STRING_CONNECTING: usize = 0;
const STRING_OK: usize = 8;
const CANCEL_LABEL: &[u8] = b"Cancel";
const FALLBACK_OK: &[u8] = b"OK";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressMode {
    Connecting,
    Error,
}

pub struct ProgressScreen {
    mode: ProgressMode,
    message: Vec<u8>,
}

impl ProgressScreen {
    pub fn open_connecting(
        data: &MetaserverConnecting,
        res: &mut Resources,
        stack: &mut DialogStack,
    ) -> Option<Self> {
        let message = if data.message.0.is_empty() {
            res.string_line(INMS, STRING_CONNECTING).to_vec()
        } else {
            data.message.0.clone()
        };
        Self::open_inner(ProgressMode::Connecting, message, res, stack)
    }

    pub fn open_error(
        data: &MetaserverError,
        res: &mut Resources,
        stack: &mut DialogStack,
    ) -> Option<Self> {
        Self::open_inner(ProgressMode::Error, data.message.0.clone(), res, stack)
    }

    fn open_inner(
        mode: ProgressMode,
        message: Vec<u8>,
        res: &mut Resources,
        stack: &mut DialogStack,
    ) -> Option<Self> {
        let def = res.dialog(PRDN)?;
        if stack.is_empty() {
            if stack.is_tfl() {
                crate::tfl::push_main_menu_behind(res, stack);
            } else {
                main_menu::push_behind(res, stack);
            }
        }
        let mut dialog = Dialog::new(&def, PRDN, dialog_flags::MODAL, res);
        dialog.set_background(res.art(INNB), 0);
        dialog.set_static_text(TEXT, &message);
        match mode {
            ProgressMode::Connecting => {
                dialog.set_button_caption(BUTTON, CANCEL_LABEL);
                dialog.set_cancel_item(BUTTON);
            }
            ProgressMode::Error => {
                let ok = res.string_line(INMS, STRING_OK);
                let label = if ok.is_empty() { FALLBACK_OK } else { ok };
                dialog.set_button_caption(BUTTON, label);
                dialog.set_default_item(BUTTON);
                dialog.set_cancel_item(BUTTON);
            }
        }
        stack.push(dialog);
        Some(Self { mode, message })
    }

    pub fn frame_connecting(
        &mut self,
        data: &MetaserverConnecting,
        frame: &mut MetaserverFrame<'_>,
    ) {
        let next = if data.message.0.is_empty() {
            frame.res.string_line(INMS, STRING_CONNECTING).to_vec()
        } else {
            data.message.0.clone()
        };
        self.frame_common(&next, frame);
    }

    pub fn frame_error(&mut self, data: &MetaserverError, frame: &mut MetaserverFrame<'_>) {
        self.frame_common(&data.message.0, frame);
    }

    fn frame_common(&mut self, message: &[u8], frame: &mut MetaserverFrame<'_>) {
        if self.message != message {
            if let Some(dialog) = frame.stack.find_mut(PRDN) {
                dialog.set_static_text(TEXT, message);
            }
            self.message = message.to_vec();
        }
        if frame
            .hits
            .iter()
            .any(|h| h.dialog == PRDN && h.item == BUTTON)
        {
            let action = match self.mode {
                ProgressMode::Connecting => MetaserverAction::Cancel,
                ProgressMode::Error => MetaserverAction::DismissError,
            };
            frame.out.metaserver_actions.push(action);
        }
    }
}
