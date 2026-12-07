pub mod find_player;
pub mod password;
pub mod player_info;
pub mod progress;
pub mod room;
pub mod server_select;
pub mod url_prompt;

use mandrake_common::FourCC;
use mandrake_session::{Action, FrameInput, MetaserverAction, MetaserverScreen, SoundCue, Text};

use crate::core::{DialogStack, Hit};
use crate::resources::Resources;

pub const MEDI: FourCC = FourCC(*b"medi");
pub const ALT_MDI: FourCC = FourCC(*b"!mdi");
pub const INMS: FourCC = FourCC(*b"inms");
pub const INMS_PAIR: (FourCC, FourCC) = (FourCC(*b"stli"), INMS);
pub const INAS: FourCC = FourCC(*b"inas");
pub const NEPI: FourCC = FourCC(*b"nepi");
pub const NEGI: FourCC = FourCC(*b"negi");

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MetaserverFrameOutput {
    pub actions: Vec<Action>,
    pub metaserver_actions: Vec<MetaserverAction>,
    pub sounds: Vec<SoundCue>,
    pub clicked_urls: Vec<Text>,
}

pub struct MetaserverFrame<'a> {
    pub stack: &'a mut DialogStack,
    pub res: &'a mut Resources,
    pub input: &'a FrameInput<'a>,
    pub now_tick: u64,
    pub ticks: i32,
    pub hits: &'a [Hit],
    pub host_port: u16,
    pub host_game_name: &'a Text,
    pub out: &'a mut MetaserverFrameOutput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetaserverScreenKind {
    ServerSelect,
    Connecting,
    Error,
    Room,
    PasswordPrompt,
    FindPlayer,
    PlayerInfo,
    UrlPrompt,
}

impl MetaserverScreenKind {
    pub const fn of(screen: &MetaserverScreen<'_>) -> Self {
        match screen {
            MetaserverScreen::ServerSelect(_) => Self::ServerSelect,
            MetaserverScreen::Connecting(_) => Self::Connecting,
            MetaserverScreen::Error(_, _) => Self::Error,
            MetaserverScreen::Room(_) => Self::Room,
            MetaserverScreen::PasswordPrompt(_, _) => Self::PasswordPrompt,
            MetaserverScreen::FindPlayer(_, _) => Self::FindPlayer,
            MetaserverScreen::PlayerInfo(_, _) => Self::PlayerInfo,
            MetaserverScreen::UrlPrompt(_, _) => Self::UrlPrompt,
        }
    }

    pub const fn uses_room_base(self) -> bool {
        matches!(
            self,
            Self::Room | Self::PasswordPrompt | Self::FindPlayer | Self::PlayerInfo
        )
    }
}

enum ModalState {
    None,
    Error(progress::ProgressScreen),
    Password(password::PasswordPromptScreen),
    FindPlayer(find_player::FindPlayerScreen),
    PlayerInfo(player_info::PlayerInfoScreen),
    UrlPrompt(url_prompt::UrlPromptScreen),
}

enum ActiveState {
    ServerSelect(server_select::ServerSelectScreen),
    Connecting(progress::ProgressScreen),
    Error(progress::ProgressScreen),
    Room {
        base: Box<room::RoomScreen>,
        modal: ModalState,
    },
    StandaloneUrlPrompt(url_prompt::UrlPromptScreen),
}

pub struct MetaserverController {
    kind: Option<MetaserverScreenKind>,
    state: Option<ActiveState>,
    alt_layout: bool,
}

impl Default for MetaserverController {
    fn default() -> Self {
        Self::new()
    }
}

impl MetaserverController {
    pub const fn new() -> Self {
        Self {
            kind: None,
            state: None,
            alt_layout: false,
        }
    }

    pub fn set_alt_layout(&mut self, alt_layout: bool) {
        self.alt_layout = alt_layout;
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
            if let Some(ActiveState::Room { base, modal }) = &mut self.state {
                pop_modal(modal, stack);
                *modal = match screen {
                    MetaserverScreen::Room(_) => ModalState::None,
                    MetaserverScreen::Error(_, e) => {
                        progress::ProgressScreen::open_error(e, res, stack)
                            .map_or(ModalState::None, ModalState::Error)
                    }
                    MetaserverScreen::PasswordPrompt(_, p) => {
                        password::PasswordPromptScreen::open(p, res, stack)
                            .map_or(ModalState::None, ModalState::Password)
                    }
                    MetaserverScreen::FindPlayer(_, f) => {
                        find_player::FindPlayerScreen::open(f, res, stack)
                            .map_or(ModalState::None, ModalState::FindPlayer)
                    }
                    MetaserverScreen::PlayerInfo(_, info) => {
                        player_info::PlayerInfoScreen::open(info, res, stack)
                            .map_or(ModalState::None, ModalState::PlayerInfo)
                    }
                    MetaserverScreen::UrlPrompt(_, u) => {
                        url_prompt::UrlPromptScreen::open(u, res, stack)
                            .map_or(ModalState::None, ModalState::UrlPrompt)
                    }
                    _ => ModalState::None,
                };
                let _ = base;
            }
            self.kind = Some(next);
            return true;
        }

        stack.clear();
        self.state = match screen {
            MetaserverScreen::ServerSelect(s) => {
                server_select::ServerSelectScreen::open(s, res, stack)
                    .map(ActiveState::ServerSelect)
            }
            MetaserverScreen::Connecting(c) => {
                progress::ProgressScreen::open_connecting(c, res, stack)
                    .map(ActiveState::Connecting)
            }
            MetaserverScreen::Error(Some(r), e) => {
                room::RoomScreen::open(r, self.alt_layout, res, stack).map(|base| {
                    let modal = progress::ProgressScreen::open_error(e, res, stack)
                        .map_or(ModalState::None, ModalState::Error);
                    ActiveState::Room {
                        base: Box::new(base),
                        modal,
                    }
                })
            }
            MetaserverScreen::Error(None, e) => {
                progress::ProgressScreen::open_error(e, res, stack).map(ActiveState::Error)
            }
            MetaserverScreen::Room(r) => room::RoomScreen::open(r, self.alt_layout, res, stack)
                .map(|base| ActiveState::Room {
                    base: Box::new(base),
                    modal: ModalState::None,
                }),
            MetaserverScreen::PasswordPrompt(r, p) => {
                room::RoomScreen::open(r, self.alt_layout, res, stack).map(|base| {
                    let modal = password::PasswordPromptScreen::open(p, res, stack)
                        .map_or(ModalState::None, ModalState::Password);
                    ActiveState::Room {
                        base: Box::new(base),
                        modal,
                    }
                })
            }
            MetaserverScreen::FindPlayer(r, f) => {
                room::RoomScreen::open(r, self.alt_layout, res, stack).map(|base| {
                    let modal = find_player::FindPlayerScreen::open(f, res, stack)
                        .map_or(ModalState::None, ModalState::FindPlayer);
                    ActiveState::Room {
                        base: Box::new(base),
                        modal,
                    }
                })
            }
            MetaserverScreen::PlayerInfo(r, info) => {
                room::RoomScreen::open(r, self.alt_layout, res, stack).map(|base| {
                    let modal = player_info::PlayerInfoScreen::open(info, res, stack)
                        .map_or(ModalState::None, ModalState::PlayerInfo);
                    ActiveState::Room {
                        base: Box::new(base),
                        modal,
                    }
                })
            }
            MetaserverScreen::UrlPrompt(Some(r), u) => {
                room::RoomScreen::open(r, self.alt_layout, res, stack).map(|base| {
                    let modal = url_prompt::UrlPromptScreen::open(u, res, stack)
                        .map_or(ModalState::None, ModalState::UrlPrompt);
                    ActiveState::Room {
                        base: Box::new(base),
                        modal,
                    }
                })
            }
            MetaserverScreen::UrlPrompt(None, u) => {
                url_prompt::UrlPromptScreen::open(u, res, stack)
                    .map(ActiveState::StandaloneUrlPrompt)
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
            (ActiveState::ServerSelect(s), MetaserverScreen::ServerSelect(data)) => {
                s.frame(data, frame);
            }
            (ActiveState::Connecting(c), MetaserverScreen::Connecting(data)) => {
                c.frame_connecting(data, frame);
            }
            (ActiveState::Error(e), MetaserverScreen::Error(_, data)) => {
                e.frame_error(data, frame);
            }
            (ActiveState::Room { base, modal }, MetaserverScreen::Room(r)) => {
                let _ = modal;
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
        ModalState::Error(_) => progress::PRDN,
        ModalState::Password(_) => password::GAPD,
        ModalState::FindPlayer(_) => find_player::FIPL,
        ModalState::PlayerInfo(_) => player_info::STAT,
        ModalState::UrlPrompt(_) => url_prompt::MEUD,
    };
    if stack.top().is_some_and(|d| d.id == expected) {
        stack.pop();
    }
    *modal = ModalState::None;
}

pub fn format_profile_url(template: &[u8], player_id: u32) -> Option<Vec<u8>> {
    if template.is_empty() {
        return None;
    }
    let id_str = player_id.to_string();
    if let Some(pos) = template.windows(2).position(|w| w == b"%d") {
        let mut out = Vec::with_capacity(template.len() + id_str.len());
        out.extend_from_slice(&template[..pos]);
        out.extend_from_slice(id_str.as_bytes());
        out.extend_from_slice(&template[pos + 2..]);
        Some(out)
    } else {
        Some(template.to_vec())
    }
}

pub fn normalize_url(raw: &[u8]) -> Vec<u8> {
    let trimmed = raw
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map_or(&[][..], |start| {
            let end = raw
                .iter()
                .rposition(|b| !b.is_ascii_whitespace())
                .map_or(start, |e| e + 1);
            &raw[start..end]
        });
    if trimmed.starts_with(b"http://") || trimmed.starts_with(b"https://") {
        trimmed.to_vec()
    } else {
        let mut out = b"https://".to_vec();
        out.extend_from_slice(trimmed);
        out
    }
}
