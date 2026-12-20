use mandrake_common::FourCC;
use mandrake_session::{Action, NewGame, Overlay, Screen};
use mandrake_tag::font::text_flags;

use super::{
    DIBA, DIFFICULTY_MAX_STOP, PARCHMENT_HEADER_INK, PARCHMENT_INK, difficulty_to_stop, open_panel,
    open_parchment_panel, set_preview_art, stop_to_difficulty, style_button, style_button_colored,
    style_parchment_list, style_static_colored,
};
use crate::core::{DialogStack, dialog_flags};
use crate::resources::Resources;
use crate::screens::{OpenScreen, ScreenFrame};

pub const NEWT: FourCC = FourCC(*b"newt");
pub const NEWL: FourCC = FourCC(*b"newl");
pub const NEWR: FourCC = FourCC(*b"newr");
pub const NEWM: FourCC = FourCC(*b"newm");

const BG_ART: FourCC = FourCC(*b"NBG1");
const TITLE_ART: FourCC = FourCC(*b"NTit");
const LEFT_ART: FourCC = FourCC(*b"NLLi");
const RIGHT_ART: FourCC = FourCC(*b"NRLi");
const CANCEL_ART: FourCC = FourCC(*b"NB01");
const OK_ART: FourCC = FourCC(*b"NB02");
const PLUGINS_ART: FourCC = FourCC(*b"JTab");

pub const NEWL_LIST: i16 = 666;
pub const NEWL_TITLE: i16 = 3;
pub const NEWL_PLUGINS: i16 = 99;

pub const NEWR_SLIDER: i16 = 1;
pub const NEWR_CANCEL: i16 = 2;
pub const NEWR_OK: i16 = 3;
pub const NEWR_LEVEL_NAME: i16 = 4;
pub const NEWR_LEVEL_DATE: i16 = 5;
pub const NEWR_DIFF_LABEL: i16 = 6;
pub const NEWR_TICK_WEAK: i16 = 7;
pub const NEWR_TICK_MIGHTY: i16 = 8;
pub const NEWR_TICK_LEGENDARY: i16 = 9;

pub fn open(
    data: &NewGame,
    res: &mut Resources,
    stack: &mut DialogStack,
) -> Option<Box<dyn OpenScreen>> {
    if let Some(diba) = open_panel(DIBA, Some(BG_ART), 0, res) {
        stack.push(diba);
    }
    if let Some(newt) = open_panel(NEWT, Some(TITLE_ART), dialog_flags::TRANSPARENT, res) {
        stack.push(newt);
    }

    let mut newl = open_parchment_panel(NEWL, Some(LEFT_ART), dialog_flags::TRANSPARENT, res)?;
    style_static_colored(
        &mut newl,
        NEWL_TITLE,
        3,
        PARCHMENT_HEADER_INK,
        Some(text_flags::COLOR_CODES),
        res,
    );
    style_button(&mut newl, NEWL_PLUGINS, PLUGINS_ART, 2, res);
    newl.set_enabled(NEWL_PLUGINS, false);
    style_parchment_list(&mut newl, NEWL_LIST, res);
    newl.set_focus(NEWL_LIST);
    stack.push(newl);

    let mut newr = open_parchment_panel(NEWR, Some(RIGHT_ART), dialog_flags::TRANSPARENT, res)?;
    style_button_colored(
        &mut newr,
        NEWR_CANCEL,
        CANCEL_ART,
        3,
        PARCHMENT_HEADER_INK,
        res,
    );
    style_button_colored(&mut newr, NEWR_OK, OK_ART, 3, PARCHMENT_HEADER_INK, res);
    for id in [NEWR_LEVEL_NAME, NEWR_LEVEL_DATE] {
        style_static_colored(
            &mut newr,
            id,
            3,
            PARCHMENT_INK,
            Some(text_flags::COLOR_CODES),
            res,
        );
    }
    for (id, flags) in [
        (NEWR_DIFF_LABEL, text_flags::COLOR_CODES),
        (NEWR_TICK_WEAK, text_flags::COLOR_CODES),
        (
            NEWR_TICK_MIGHTY,
            text_flags::COLOR_CODES | text_flags::CENTER,
        ),
        (
            NEWR_TICK_LEGENDARY,
            text_flags::COLOR_CODES | text_flags::RIGHT,
        ),
    ] {
        style_static_colored(&mut newr, id, 3, PARCHMENT_HEADER_INK, Some(flags), res);
    }
    if let Some((item, slider)) = newr.control_mut(NEWR_SLIDER).and_then(|c| c.slider_mut()) {
        slider.set_range_and_value(
            item,
            0,
            DIFFICULTY_MAX_STOP,
            difficulty_to_stop(data.difficulty),
        );
    }
    newr.set_default_item(NEWR_OK);
    newr.set_cancel_item(NEWR_CANCEL);
    stack.push(newr);

    if let Some(mut newm) = open_panel(NEWM, None, dialog_flags::TRANSPARENT, res) {
        set_preview_art(&mut newm, data.preview, res);
        stack.push(newm);
    }

    let mut screen = NewGameScreen {
        levels: Vec::new(),
        selected: None,
        difficulty: -1,
        preview: None,
    };
    screen.sync(data, res, stack);
    Some(Box::new(screen))
}

struct NewGameScreen {
    levels: Vec<FourCC>,
    selected: Option<FourCC>,
    difficulty: i16,
    preview: Option<FourCC>,
}

impl NewGameScreen {
    fn sync(&mut self, data: &NewGame, res: &mut Resources, stack: &mut DialogStack) {
        let levels_changed = self.levels.len() != data.levels.len()
            || self
                .levels
                .iter()
                .zip(&data.levels)
                .any(|(&id, level)| id != level.mesh);
        if levels_changed {
            self.levels.clear();
            self.levels.extend(data.levels.iter().map(|l| l.mesh));
            if let Some(newl) = stack.find_mut(NEWL)
                && let Some(list) = newl.list_mut(NEWL_LIST)
            {
                list.clear();
                for (idx, level) in data.levels.iter().enumerate() {
                    list.add_row(&level.name.0, idx as i32, level.selectable);
                }
            }
        }

        if self.selected != data.level {
            self.selected = data.level;
            if let Some(newl) = stack.find_mut(NEWL)
                && let Some(list) = newl.list_mut(NEWL_LIST)
            {
                if let Some(pos) = data.levels.iter().position(|l| Some(l.mesh) == data.level) {
                    list.select(pos);
                } else {
                    list.clear_selection();
                }
            }
            if let Some(newr) = stack.find_mut(NEWR) {
                let name = data
                    .level
                    .and_then(|id| data.levels.iter().find(|l| l.mesh == id))
                    .map(|l| l.name.0.as_slice())
                    .unwrap_or(&[]);
                newr.set_static_text(NEWR_LEVEL_NAME, name);
                newr.set_static_text(NEWR_LEVEL_DATE, &data.description.0);
            }
        }

        if self.preview != data.preview {
            self.preview = data.preview;
            if let Some(newm) = stack.find_mut(NEWM) {
                set_preview_art(newm, data.preview, res);
            }
        }

        if self.difficulty != data.difficulty {
            self.difficulty = data.difficulty;
            if let Some(newr) = stack.find_mut(NEWR)
                && let Some((item, slider)) =
                    newr.control_mut(NEWR_SLIDER).and_then(|c| c.slider_mut())
            {
                slider.set_value(item, difficulty_to_stop(data.difficulty));
            }
        }

        if let Some(newl) = stack.find_mut(NEWL) {
            newl.set_enabled_if(NEWL_PLUGINS, false);
        }
        if let Some(newr) = stack.find_mut(NEWR) {
            newr.set_enabled_if(NEWR_OK, data.can_start);
        }
    }
}

impl OpenScreen for NewGameScreen {
    fn frame(&mut self, screen: &Screen<'_>, frame: &mut ScreenFrame<'_>) {
        let data = match screen {
            Screen::NewGame(data)
            | Screen::Playing {
                overlay: Some(Overlay::NewGame(data)),
            } => *data,
            _ => return,
        };
        let double_click = frame.stack.take_double_click();
        self.sync(data, frame.res, frame.stack);

        if let Some(newr) = frame.stack.find(NEWR)
            && let Some(slider) = newr.control(NEWR_SLIDER).and_then(|c| c.slider())
        {
            let val = stop_to_difficulty(slider.value());
            if val != self.difficulty {
                self.difficulty = val;
                frame.out.actions.push(Action::ChooseDifficulty(val));
            }
        }

        for hit in frame.hits {
            match (hit.dialog, hit.item) {
                (NEWL, NEWL_LIST) => {
                    if let Some(idx) = frame
                        .stack
                        .find(NEWL)
                        .and_then(|d| d.selected_list_value(NEWL_LIST))
                        .and_then(|v| usize::try_from(v).ok())
                        && let Some(mesh) = self.levels.get(idx).copied()
                    {
                        frame.out.actions.push(Action::ChooseLevel(mesh));
                        if double_click && data.can_start {
                            frame.out.actions.push(Action::StartLevel);
                        }
                    }
                }
                (NEWR, NEWR_SLIDER) => {
                    if let Some(val) = frame
                        .stack
                        .find(NEWR)
                        .and_then(|d| d.control(NEWR_SLIDER))
                        .and_then(|c| c.slider())
                        .map(|s| stop_to_difficulty(s.value()))
                    {
                        frame.out.actions.push(Action::ChooseDifficulty(val));
                    }
                }
                (NEWR, NEWR_OK) => {
                    if data.can_start {
                        frame.out.actions.push(Action::StartLevel);
                    }
                }
                (NEWR, NEWR_CANCEL) => frame.out.actions.push(Action::Cancel),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn difficulty_and_slider_stops_round_trip() {
        assert_eq!(difficulty_to_stop(-1), 0);
        assert_eq!(difficulty_to_stop(0), 0);
        assert_eq!(difficulty_to_stop(1), 0);
        assert_eq!(difficulty_to_stop(2), 1);
        assert_eq!(difficulty_to_stop(3), 1);
        assert_eq!(difficulty_to_stop(4), 2);
        assert_eq!(difficulty_to_stop(99), 2);

        assert_eq!(stop_to_difficulty(-1), 0);
        assert_eq!(stop_to_difficulty(0), 0);
        assert_eq!(stop_to_difficulty(1), 2);
        assert_eq!(stop_to_difficulty(2), 4);
        assert_eq!(stop_to_difficulty(5), 4);
    }
}
