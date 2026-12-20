use mandrake_common::FourCC;
use mandrake_session::metaserver::GamePasswordPrompt;
use mandrake_session::{MetaserverAction, Text};

use super::MetaserverFrame;
use crate::core::{Dialog, DialogStack, dialog_flags};
use crate::resources::Resources;

pub const GAPD: FourCC = FourCC(*b"gapd");
const INNB: FourCC = FourCC(*b"innb");

pub const OK: i16 = 1;
pub const CANCEL: i16 = 2;
pub const PROMPT: i16 = 3;
pub const PASSWORD: i16 = 4;

const PASSWORD_MAX_LEN: usize = 31;

pub struct PasswordPromptScreen;

impl PasswordPromptScreen {
    pub fn open(
        data: &GamePasswordPrompt,
        res: &mut Resources,
        stack: &mut DialogStack,
    ) -> Option<Self> {
        let def = res.dialog(GAPD)?;
        let mut dialog = Dialog::new(&def, GAPD, dialog_flags::MODAL, res);
        if !stack.is_tfl() {
            dialog.set_background(res.art(INNB), 0);
        }
        dialog.set_default_item(OK);
        dialog.set_cancel_item(CANCEL);
        if let Some((item, edit)) = dialog.control_mut(PASSWORD).and_then(|c| c.edit_mut()) {
            edit.set_max_length(PASSWORD_MAX_LEN);
            if !data.password.0.is_empty() {
                edit.set_text(item, &data.password.0);
            }
        }
        dialog.set_focus(PASSWORD);
        stack.push(dialog);
        Some(Self)
    }

    pub fn frame(&mut self, _data: &GamePasswordPrompt, frame: &mut MetaserverFrame<'_>) {
        let Some(dialog) = frame.stack.find_mut(GAPD) else {
            return;
        };
        let password = dialog.edit_text_slice(PASSWORD).to_vec();
        for hit in frame.hits.iter().filter(|h| h.dialog == GAPD) {
            match hit.item {
                OK => frame
                    .out
                    .metaserver_actions
                    .push(MetaserverAction::SubmitGamePassword(Text(password.clone()))),
                CANCEL => frame.out.metaserver_actions.push(MetaserverAction::Cancel),
                _ => {}
            }
        }
    }
}
