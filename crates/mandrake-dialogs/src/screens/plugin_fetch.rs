use mandrake_common::FourCC;
use mandrake_session::{Action, PluginFetchModal};

use super::metaserver::{progress as ms_progress, url_prompt};
use super::{join_failed, main_menu, restoring};
use crate::core::{Dialog, DialogStack, Hit, dialog_flags};
use crate::resources::Resources;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchKind {
    Progress,
    Confirm,
    Notice,
}

impl FetchKind {
    const fn dialog_id(self) -> FourCC {
        match self {
            Self::Progress => restoring::PRDB,
            Self::Confirm => url_prompt::MEUD,
            Self::Notice => ms_progress::PRDN,
        }
    }

    const fn of_modal(modal: &PluginFetchModal) -> Self {
        match modal {
            PluginFetchModal::Resolving { .. } | PluginFetchModal::Downloading { .. } => {
                Self::Progress
            }
            PluginFetchModal::Confirm { .. } => Self::Confirm,
            PluginFetchModal::Notice { .. } => Self::Notice,
        }
    }
}

pub struct PluginFetchOverlay {
    kind: FetchKind,
    message: Vec<u8>,
    fraction: i16,
}

fn fraction_256(done: u64, total: u64) -> i16 {
    if total == 0 {
        return 0;
    }
    ((u128::from(done.min(total)) * 256) / u128::from(total)) as i16
}

fn modal_fields(modal: &PluginFetchModal) -> (FetchKind, Vec<u8>, i16) {
    let kind = FetchKind::of_modal(modal);
    let message = modal.message().0.clone();
    let fraction = match modal {
        PluginFetchModal::Downloading {
            done_bytes,
            total_bytes,
            ..
        } => fraction_256(*done_bytes, *total_bytes),
        _ => 0,
    };
    (kind, message, fraction)
}

pub fn pop_if_open(overlay: &mut Option<PluginFetchOverlay>, stack: &mut DialogStack) -> bool {
    let Some(active) = overlay.take() else {
        return false;
    };
    if stack.top().is_some_and(|d| d.id == active.kind.dialog_id()) {
        stack.pop();
    }
    true
}

pub fn detach_if_open(
    overlay: &mut Option<PluginFetchOverlay>,
    stack: &mut DialogStack,
) -> Option<(PluginFetchOverlay, Dialog)> {
    let active = overlay.take()?;
    if stack.top().is_some_and(|d| d.id == active.kind.dialog_id()) {
        stack.pop().map(|dialog| (active, dialog))
    } else {
        None
    }
}

pub fn reattach(
    overlay: &mut Option<PluginFetchOverlay>,
    saved: Option<(PluginFetchOverlay, Dialog)>,
    stack: &mut DialogStack,
) {
    if let Some((active, dialog)) = saved {
        stack.push(dialog);
        *overlay = Some(active);
    }
}

fn open_dialog(
    kind: FetchKind,
    message: &[u8],
    fraction: i16,
    res: &mut Resources,
    stack: &mut DialogStack,
) -> Option<PluginFetchOverlay> {
    if stack.is_empty() {
        main_menu::push_behind(res, stack);
    }
    match kind {
        FetchKind::Confirm => {
            let def = res.dialog(url_prompt::MEUD)?;
            let mut dialog = Dialog::new(&def, url_prompt::MEUD, dialog_flags::MODAL, res);
            dialog.set_default_item(url_prompt::YES);
            dialog.set_cancel_item(url_prompt::NO);
            dialog.set_static_text(url_prompt::MESSAGE, message);
            stack.push(dialog);
        }
        FetchKind::Progress => {
            let def = res.dialog(restoring::PRDB)?;
            let mut dialog = Dialog::new(
                &def,
                restoring::PRDB,
                join_failed::PRDB_FLAGS | dialog_flags::MODAL,
                res,
            );
            dialog.set_background(res.art(join_failed::INBP), 0);
            dialog.set_visible(restoring::CANCEL, true);
            dialog.set_cancel_item(restoring::CANCEL);
            join_failed::set_static_text(&mut dialog, restoring::TEXT, message);
            if let Some((item, bar)) = dialog
                .control_mut(restoring::BAR)
                .and_then(|c| c.progress_mut())
            {
                bar.set_fraction(item, fraction);
            }
            stack.push(dialog);
        }
        FetchKind::Notice => {
            let def = res.dialog(ms_progress::PRDN)?;
            let mut dialog = Dialog::new(&def, ms_progress::PRDN, dialog_flags::MODAL, res);
            dialog.set_background(res.art(FourCC(*b"innb")), 0);
            dialog.set_static_text(ms_progress::TEXT, message);
            dialog.set_button_caption(ms_progress::BUTTON, b"OK");
            dialog.set_default_item(ms_progress::BUTTON);
            dialog.set_cancel_item(ms_progress::BUTTON);
            stack.push(dialog);
        }
    }
    Some(PluginFetchOverlay {
        kind,
        message: message.to_vec(),
        fraction,
    })
}

pub fn sync_open(
    overlay: &mut Option<PluginFetchOverlay>,
    modal: Option<&PluginFetchModal>,
    res: &mut Resources,
    stack: &mut DialogStack,
) -> bool {
    let Some(modal) = modal else {
        return pop_if_open(overlay, stack);
    };
    let (kind, message, fraction) = modal_fields(modal);
    let mut changed = false;
    if overlay.as_ref().is_some_and(|o| o.kind != kind) {
        changed |= pop_if_open(overlay, stack);
    }
    if let Some(active) = overlay.as_mut() {
        if let Some(dialog) = stack.find_mut(kind.dialog_id()) {
            if active.message != message {
                match kind {
                    FetchKind::Confirm => dialog.set_static_text(url_prompt::MESSAGE, &message),
                    FetchKind::Progress => {
                        join_failed::set_static_text(dialog, restoring::TEXT, &message);
                        if let Some(c) = dialog.control_mut(restoring::TEXT) {
                            c.item.dirty = true;
                        }
                    }
                    FetchKind::Notice => dialog.set_static_text(ms_progress::TEXT, &message),
                }
                active.message = message;
            }
            if kind == FetchKind::Progress
                && active.fraction != fraction
                && let Some((item, bar)) = dialog
                    .control_mut(restoring::BAR)
                    .and_then(|c| c.progress_mut())
            {
                bar.set_fraction(item, fraction);
                active.fraction = fraction;
            }
        }
    } else if let Some(opened) = open_dialog(kind, &message, fraction, res, stack) {
        *overlay = Some(opened);
        changed = true;
    }
    changed
}

pub fn handle_hits(overlay: &Option<PluginFetchOverlay>, hits: &[Hit], actions: &mut Vec<Action>) {
    let Some(active) = overlay else {
        return;
    };
    let id = active.kind.dialog_id();
    for hit in hits.iter().filter(|h| h.dialog == id) {
        match (active.kind, hit.item) {
            (FetchKind::Confirm, url_prompt::YES) => actions.push(Action::ConfirmPluginFetch),
            (FetchKind::Confirm, url_prompt::NO) => actions.push(Action::CancelPluginFetch),
            (FetchKind::Progress, restoring::CANCEL) => actions.push(Action::CancelPluginFetch),
            (FetchKind::Notice, ms_progress::BUTTON) => {
                actions.push(Action::DismissPluginFetchNotice);
            }
            _ => {}
        }
    }
}
