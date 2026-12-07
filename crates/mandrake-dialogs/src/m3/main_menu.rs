use mandrake_common::FourCC;
use mandrake_session::{Action, MainMenu, Screen};
use mandrake_tag::Rect;
use mandrake_tag::font::text_flags;

use super::{TEXT_COLOR, VERSION_TEXT, open_panel, style_static};
use crate::controls::button::button_flags;
use crate::core::{DialogStack, dialog_flags};
use crate::resources::Resources;
use crate::screens::{OpenScreen, ScreenFrame};

pub const MAIN: FourCC = FourCC(*b"main");
pub const MAIO: FourCC = FourCC(*b"maio");

const BG_ART: FourCC = FourCC(*b"MBG1");
const TITLE_ART: FourCC = FourCC(*b"MTit");

pub const NEW_GAME: i16 = 1;
pub const MULTIPLAY: i16 = 2;
pub const LOAD_GAME: i16 = 3;
pub const FILMS: i16 = 4;
pub const OPTIONS: i16 = 5;
pub const EXTRAS: i16 = 6;
pub const EXIT: i16 = 7;
pub const VERSION_ITEM: i16 = 1000;

const STAT: FourCC = FourCC(*b"stat");

struct ButtonSpec {
    id: i16,
    art: FourCC,
    key: char,
}

const BUTTONS: [ButtonSpec; 7] = [
    ButtonSpec {
        id: NEW_GAME,
        art: FourCC(*b"MB01"),
        key: 'N',
    },
    ButtonSpec {
        id: MULTIPLAY,
        art: FourCC(*b"MB02"),
        key: 'G',
    },
    ButtonSpec {
        id: LOAD_GAME,
        art: FourCC(*b"MB03"),
        key: 'L',
    },
    ButtonSpec {
        id: FILMS,
        art: FourCC(*b"MB04"),
        key: 'F',
    },
    ButtonSpec {
        id: OPTIONS,
        art: FourCC(*b"MB05"),
        key: 'P',
    },
    ButtonSpec {
        id: EXTRAS,
        art: FourCC(*b"MB06"),
        key: 'R',
    },
    ButtonSpec {
        id: EXIT,
        art: FourCC(*b"MB07"),
        key: 'Q',
    },
];

pub fn open(
    data: &MainMenu,
    res: &mut Resources,
    stack: &mut DialogStack,
) -> Option<Box<dyn OpenScreen>> {
    let mut main = open_panel(MAIN, Some(BG_ART), 0, res)?;
    for spec in &BUTTONS {
        let art = res.art(spec.art);
        if let Some((item, button)) = main.control_mut(spec.id).and_then(|c| c.button_mut()) {
            button.set_flags(button_flags::TOP_LEFT | button_flags::NO_SHADOW);
            button.set_shape(item, art, 0);
            button.set_caption(item, b"");
            button.set_text_color(item, TEXT_COLOR);
        }
        main.set_keyboard_equivalent(spec.id, spec.key, false);
    }
    main.set_cancel_item(EXIT);
    main.add_control(
        STAT,
        VERSION_ITEM,
        Rect::new(4, 10, 60, 600),
        VERSION_TEXT,
        res,
    );
    style_static(
        &mut main,
        VERSION_ITEM,
        3,
        Some(text_flags::SHADOW | text_flags::COLOR_CODES),
        res,
    );
    apply_enabled(&mut main, data);
    stack.push(main);

    if let Some(maio) = open_panel(MAIO, Some(TITLE_ART), dialog_flags::TRANSPARENT, res) {
        stack.push(maio);
    }

    Some(Box::new(MainScreen))
}

fn apply_enabled(dialog: &mut crate::core::Dialog, data: &MainMenu) {
    dialog.set_enabled_if(NEW_GAME, data.new_game);
    dialog.set_enabled_if(MULTIPLAY, data.multiplayer);
    dialog.set_enabled_if(LOAD_GAME, data.saved_games);
    dialog.set_enabled_if(FILMS, data.films);
    dialog.set_enabled_if(OPTIONS, data.preferences);
    dialog.set_enabled_if(EXTRAS, data.intro);
    dialog.set_enabled_if(EXIT, true);
}

struct MainScreen;

impl OpenScreen for MainScreen {
    fn frame(&mut self, screen: &Screen<'_>, frame: &mut ScreenFrame<'_>) {
        let Screen::MainMenu(data) = screen else {
            return;
        };
        if let Some(main) = frame.stack.find_mut(MAIN) {
            apply_enabled(main, data);
        }
        for hit in frame.hits.iter().filter(|h| h.dialog == MAIN) {
            let action = match hit.item {
                NEW_GAME => Some(Action::NewGame {
                    all_levels: frame.input.shift_held,
                    include_secret: frame.input.shift_held && frame.input.ctrl_held,
                }),
                MULTIPLAY if data.multiplayer => Some(Action::Multiplayer),
                LOAD_GAME => Some(Action::OpenSavedGames),
                FILMS => Some(Action::OpenFilms),
                EXIT => Some(Action::Quit),
                _ => None,
            };
            if let Some(action) = action {
                frame.out.actions.push(action);
            }
        }
    }
}
