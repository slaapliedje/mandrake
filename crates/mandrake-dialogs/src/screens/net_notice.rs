use mandrake_session::net::{NetNotice, NetScreen};
use mandrake_session::{Action, MainMenu, Screen};

use super::join_failed::{self, INMN, Notice};
use super::{OpenScreen, ScreenFrame, main_menu};
use crate::core::{DialogStack, format_one};
use crate::resources::Resources;

const STRING_JOIN_FAILED: usize = 3;
const STRING_HOST_LOST: usize = 20;

fn notice_text(notice: NetNotice, res: &mut Resources) -> Vec<u8> {
    match notice {
        NetNotice::HostLost => {
            let line = res.string_line(INMN, STRING_HOST_LOST);
            if line.is_empty() {
                b"Myth has lost its connection to the person who hosted this game.".to_vec()
            } else {
                line.to_vec()
            }
        }
        NetNotice::LoadFailed => {
            let fmt = res.string_line(INMN, STRING_JOIN_FAILED);
            if fmt.is_empty() {
                b"Failed to load map.".to_vec()
            } else {
                format_one(fmt, b"the map didn't load.")
            }
        }
    }
}

pub fn open(
    kind: NetNotice,
    res: &mut Resources,
    stack: &mut DialogStack,
) -> Option<Box<dyn OpenScreen>> {
    let menu = MainMenu {
        multiplayer: true,
        ..MainMenu::default()
    };
    let _ = main_menu::open(&menu, res, stack);
    let notice = Notice::Error(notice_text(kind, res));
    join_failed::push(&notice, res, stack);
    Some(Box::new(Open { notice }))
}

struct Open {
    notice: Notice,
}

impl OpenScreen for Open {
    fn frame(&mut self, screen: &Screen<'_>, frame: &mut ScreenFrame<'_>) {
        if !matches!(screen, Screen::Net(NetScreen::Notice(_))) {
            return;
        }
        if frame.stack.find_mut(join_failed::PRDN).is_none() {
            frame.out.actions.push(Action::Ok);
            return;
        }
        join_failed::frame(&self.notice, &[], 0, frame);
    }
}
