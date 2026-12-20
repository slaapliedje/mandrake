use mandrake_common::{FourCC, game_options};
use mandrake_session::net::{
    FLAG_PASSWORD, GameDescription, GameOptions, M3_HOST_OBSERVER, NetMap, NetMapset, choose_map,
};
use mandrake_session::{Action, Text, UiEvent, UiKey};
use mandrake_tag::font::text_flags;

use super::modals::close_if_top;
use super::net::style_m3_edit;
use super::{
    DIFFICULTY_MAX_STOP, PARCHMENT_INK, PARCHMENT_SELECT_BG, TEXT_COLOR, difficulty_to_stop,
    format_difficulty, open_panel, stop_to_difficulty, style_button, style_static,
};
use crate::controls::button::button_flags;
use crate::controls::list::list_flags;
use crate::controls::numb::Format;
use crate::core::{Dialog, DialogStack, dialog_flags};
use crate::resources::Resources;
use crate::screens::ScreenFrame;
use crate::screens::net_join::valid_game_name;

pub const NEOP: FourCC = FourCC(*b"neop");
pub const DRDL: FourCC = FourCC(*b"drdl");

const BG_ART: FourCC = FourCC(*b"JOBg");
const CHECK_ART: FourCC = FourCC(*b"JChB");
const PLUGINS_ART: FourCC = FourCC(*b"JTab");
const STLI_INNN: FourCC = FourCC(*b"innn");

pub const NAME: i16 = 1;
pub const SINGLE_PLAYER: i16 = 2;
pub const MAP_BUTTON: i16 = 3;
pub const GAME_TYPE_BUTTON: i16 = 4;
pub const DIFFICULTY_SLIDER: i16 = 5;
pub const OBSERVER: i16 = 6;
pub const SHOW_ENEMY: i16 = 7;
pub const VETERANS: i16 = 8;
pub const ALLIANCES: i16 = 9;
pub const DEATHMATCH: i16 = 10;
pub const PLAYER_LIMIT_LABEL: i16 = 11;
pub const TIME_LIMIT_LABEL: i16 = 13;
pub const PLANNING: i16 = 15;
pub const UNIT_TRADING: i16 = 17;
pub const TEAMS: i16 = 18;
pub const TEAMS_MAXIMUM: i16 = 19;
pub const PASSWORD_LABEL: i16 = 21;
pub const PASSWORD: i16 = 22;
pub const PLAYER_LIMIT: i16 = 23;
pub const TIME_LIMIT: i16 = 24;
pub const PLANNING_TIME: i16 = 25;
pub const TEAMS_COUNT: i16 = 26;
pub const DIFFICULTY_LABEL: i16 = 27;
pub const NAME_LABEL: i16 = 28;
pub const PLUGINS: i16 = 99;

pub const DRDL_LIST: i16 = 1099;

const MAP_TRADING: u32 = 0x2_0000;
const MAP_VETERANS: u32 = 0x4_0000;
const COOPERATIVE_GAME_TYPE: i16 = 13;
const OPTION_LAST_GAME: u32 = 0x40;

const TIME_LIMIT_DELTAS: [(i32, i32); 5] = [
    (18000, 1800),
    (36000, 3600),
    (162_000, 9000),
    (270_000, 18000),
    (810_000, 90000),
];
const PLANNING_DELTAS: [(i32, i32); 3] = [(1800, 450), (9000, 900), (18000, 1800)];

const TIME_LIMIT_MIN: i32 = 1800;
const TIME_LIMIT_MAX: i32 = 810_000;
const PLANNING_MIN: i32 = 450;
const PLANNING_MAX: i32 = 18000;
const PLAYERS_MIN: i32 = 1;
const PLAYERS_MAX: i32 = 16;
const TEAMS_MIN: i32 = 2;
const TEAMS_MAX: i32 = 16;
const NAME_MAX: usize = 31;

const CHECKBOX_OPTIONS: [(i16, u32); 8] = [
    (SINGLE_PLAYER, game_options::COOPERATIVE),
    (OBSERVER, M3_HOST_OBSERVER),
    (SHOW_ENEMY, game_options::SHOW_ENEMY),
    (VETERANS, game_options::VETERANS),
    (ALLIANCES, game_options::ALLIANCES),
    (DEATHMATCH, game_options::DEATHMATCH),
    (UNIT_TRADING, game_options::UNIT_TRADING),
    (TEAMS, game_options::TEAMS),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DropdownKind {
    Maps,
    GameTypes,
    Mapsets,
}

fn edit_text(dialog: &Dialog, id: i16) -> Vec<u8> {
    let text = dialog.edit_text_slice(id);
    text[..text.len().min(NAME_MAX)].to_vec()
}

fn style_checkbox(dialog: &mut Dialog, id: i16, res: &mut Resources) {
    let art = res.art(CHECK_ART);
    let family = res.m3_font(2).cloned();
    if let Some((item, button)) = dialog.control_mut(id).and_then(|c| c.button_mut()) {
        button.set_flags(
            button_flags::SHAPE_LEFT | button_flags::TOP_LEFT | button_flags::STATE_WHEN_DISABLED,
        );
        button.set_checked_shape(item, art, 0, 1);
        button.set_text_color(item, TEXT_COLOR);
        button.set_font(item, family);
    }
}

fn style_dropdown_button(dialog: &mut Dialog, id: i16, res: &Resources) {
    let family = res.m3_font(2).cloned();
    if let Some((item, button)) = dialog.control_mut(id).and_then(|c| c.button_mut()) {
        button.set_no_shape(item, 14, 52);
        button.set_text_color(item, TEXT_COLOR);
        button.set_font(item, family);
    }
}

fn style_numb(dialog: &mut Dialog, id: i16, res: &Resources) {
    let family = res.m3_font(2).cloned();
    if let Some((item, arrow)) = dialog.control_mut(id).and_then(|c| c.double_arrow_mut()) {
        arrow.set_font(item, family);
        arrow.set_color(item, TEXT_COLOR);
    }
}

pub(crate) struct OptionsPanel {
    description: GameDescription,
    last_game: u32,
    sent: GameDescription,
    sent_password: Vec<u8>,
    single_player: bool,
    mapset_index: usize,
    map_index: usize,
    game_type: i16,
    difficulty: i16,
    diff_prefix: Vec<u8>,
    dropdown: Option<DropdownKind>,
}

impl OptionsPanel {
    pub(crate) fn open(
        options: &GameOptions,
        res: &mut Resources,
        stack: &mut DialogStack,
    ) -> Option<Self> {
        let mut dialog = open_panel(NEOP, Some(BG_ART), dialog_flags::TRANSPARENT, res)?;

        let diff_prefix = dialog
            .control(DIFFICULTY_LABEL)
            .and_then(|c| c.static_text())
            .map(|s| s.text().to_vec())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| b"DIFFICULTY: ".to_vec());

        for id in [
            NAME_LABEL,
            PLAYER_LIMIT_LABEL,
            TIME_LIMIT_LABEL,
            PASSWORD_LABEL,
            DIFFICULTY_LABEL,
        ] {
            style_static(&mut dialog, id, 2, Some(text_flags::COLOR_CODES), res);
        }

        style_m3_edit(&mut dialog, NAME, 2, TEXT_COLOR, NAME_MAX, res);
        style_m3_edit(&mut dialog, PASSWORD, 2, TEXT_COLOR, NAME_MAX, res);

        for id in [
            SINGLE_PLAYER,
            OBSERVER,
            SHOW_ENEMY,
            VETERANS,
            ALLIANCES,
            DEATHMATCH,
            PLANNING,
            UNIT_TRADING,
            TEAMS,
            TEAMS_MAXIMUM,
        ] {
            style_checkbox(&mut dialog, id, res);
        }

        style_dropdown_button(&mut dialog, MAP_BUTTON, res);
        style_dropdown_button(&mut dialog, GAME_TYPE_BUTTON, res);
        style_button(&mut dialog, PLUGINS, PLUGINS_ART, 2, res);

        for id in [PLAYER_LIMIT, TIME_LIMIT, PLANNING_TIME, TEAMS_COUNT] {
            style_numb(&mut dialog, id, res);
        }
        for (id, deltas) in [
            (TIME_LIMIT, &TIME_LIMIT_DELTAS[..]),
            (PLANNING_TIME, &PLANNING_DELTAS[..]),
        ] {
            if let Some((item, arrow)) = dialog.control_mut(id).and_then(|c| c.double_arrow_mut()) {
                arrow.set_deltas(deltas);
                arrow.set_format(item, Format::Time);
            }
        }

        let mut description = options.description.clone();
        if description.parameters.max_players < 1 {
            description.parameters.max_players = PLAYERS_MAX as i16;
        }
        let p = &description.parameters;
        let single_player = p.options & game_options::COOPERATIVE != 0;
        let mapsets = if single_player {
            &options.cooperative_mapsets
        } else {
            &options.mapsets
        };
        let mapset_index = crate::screens::game_options::mapset_of(mapsets, &description);
        let maps = mapsets
            .get(mapset_index)
            .map_or(&[][..], |m| m.maps.as_slice());
        let mesh = FourCC(p.mesh);
        let map_index = maps.iter().position(|m| m.mesh == mesh).unwrap_or(0);
        let difficulty_stop = difficulty_to_stop(p.difficulty);
        let difficulty = stop_to_difficulty(difficulty_stop);
        let game_type = p.game_type;

        dialog.set_edit_text(NAME, &description.game_name);
        dialog.set_edit_text(PASSWORD, &options.password.0);
        dialog.set_checked(PLANNING, p.planning_time > 0);
        dialog.set_arrows(
            PLANNING_TIME,
            PLANNING_MIN,
            PLANNING_MAX,
            if p.planning_time > 0 {
                p.planning_time
            } else {
                PLANNING_MIN
            },
        );
        dialog.set_arrows(
            TIME_LIMIT,
            TIME_LIMIT_MIN,
            TIME_LIMIT_MAX,
            if p.time_limit > 0 {
                p.time_limit
            } else {
                10 * 1800
            },
        );
        dialog.set_arrows(
            PLAYER_LIMIT,
            PLAYERS_MIN,
            PLAYERS_MAX,
            i32::from(p.max_players),
        );
        dialog.set_checked(TEAMS_MAXIMUM, p.field_16 != -1);
        dialog.set_arrows(
            TEAMS_COUNT,
            TEAMS_MIN,
            TEAMS_MAX,
            if p.field_16 != -1 {
                i32::from(p.field_16)
            } else {
                TEAMS_MIN
            },
        );
        for (id, bit) in CHECKBOX_OPTIONS {
            dialog.set_checked(id, p.options & bit == bit);
        }
        if let Some((item, slider)) = dialog
            .control_mut(DIFFICULTY_SLIDER)
            .and_then(|c| c.slider_mut())
        {
            slider.set_range_and_value(item, 0, DIFFICULTY_MAX_STOP, difficulty_stop);
        }

        let mut panel = Self {
            last_game: p.options & OPTION_LAST_GAME,
            sent: options.description.clone(),
            sent_password: options.password.0.clone(),
            description,
            single_player,
            mapset_index,
            map_index,
            game_type,
            difficulty,
            diff_prefix,
            dropdown: None,
        };
        panel.sync_controls(&mut dialog, options, res);
        panel.rebuild(&dialog, options);
        stack.push(dialog);
        Some(panel)
    }

    pub(crate) fn close(&mut self, stack: &mut DialogStack) {
        if self.dropdown.take().is_some() {
            close_if_top(stack, DRDL);
        }
        close_if_top(stack, NEOP);
    }

    pub(crate) fn name_valid(&self, stack: &DialogStack) -> bool {
        stack
            .find(NEOP)
            .is_some_and(|d| valid_game_name(&edit_text(d, NAME)))
    }

    pub(crate) fn finalize_ok(
        &mut self,
        options: &GameOptions,
        stack: &mut DialogStack,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        if let Some(dialog) = stack.find_mut(NEOP) {
            let players = dialog.arrow_value(PLAYER_LIMIT).clamp(2, PLAYERS_MAX);
            dialog.set_arrows(PLAYER_LIMIT, -1, -1, players);
            self.rebuild(dialog, options);
            self.description.parameters.options |=
                self.last_game | game_options::LIMITED_VISIBILITY;
            if self.description != self.sent {
                actions.push(Action::SetGameOptions(Box::new(self.description.clone())));
                self.sent = self.description.clone();
            }
            let pw = edit_text(dialog, PASSWORD);
            if pw != self.sent_password {
                actions.push(Action::SetGamePassword(Text(pw.clone())));
                self.sent_password = pw;
            }
        }
        actions.push(Action::Ok);
        actions
    }

    fn active_mapsets<'a>(&self, options: &'a GameOptions) -> &'a [NetMapset] {
        if self.single_player {
            &options.cooperative_mapsets
        } else {
            &options.mapsets
        }
    }

    fn current_mapset<'a>(&self, options: &'a GameOptions) -> Option<&'a NetMapset> {
        let sets = self.active_mapsets(options);
        sets.get(self.mapset_index).or_else(|| sets.first())
    }

    fn current_map<'a>(&self, options: &'a GameOptions) -> Option<&'a NetMap> {
        let maps = self.current_mapset(options)?.maps.as_slice();
        maps.get(self.map_index).or_else(|| maps.first())
    }

    fn game_type_allowed(map_flags: u32, gt: usize) -> bool {
        gt < 13 && (map_flags & (1u32 << gt)) != 0
    }

    fn sync_controls(&mut self, dialog: &mut Dialog, options: &GameOptions, res: &mut Resources) {
        let solo = dialog.is_checked(SINGLE_PLAYER);
        if solo != self.single_player {
            self.single_player = solo;
            self.mapset_index = 0;
            self.map_index = 0;
        }
        let mapsets = self.active_mapsets(options);
        if self.mapset_index >= mapsets.len() {
            self.mapset_index = 0;
        }
        let maps = mapsets
            .get(self.mapset_index)
            .map_or(&[][..], |m| m.maps.as_slice());
        if self.map_index >= maps.len() {
            self.map_index = 0;
        }
        let (map_name, map_flags, max_teams) = maps.get(self.map_index).map_or_else(
            || (b"(None)".to_vec(), 0, TEAMS_MAX),
            |m| {
                let most = if m.max_teams >= TEAMS_MIN as i16 {
                    i32::from(m.max_teams).min(TEAMS_MAX)
                } else {
                    TEAMS_MAX
                };
                (m.name.0.clone(), m.flags, most)
            },
        );
        dialog.set_button_caption_if_changed(MAP_BUTTON, &map_name);

        if solo {
            self.game_type = COOPERATIVE_GAME_TYPE;
        } else if !Self::game_type_allowed(map_flags, self.game_type.max(0) as usize) {
            self.game_type = (0..13)
                .find(|&gt| Self::game_type_allowed(map_flags, gt))
                .map_or(0, |gt| gt as i16);
        }
        let gt_name = {
            let names = res.string_list(STLI_INNN);
            names
                .get(self.game_type.max(0) as usize)
                .cloned()
                .unwrap_or_else(|| b"Body Count".to_vec())
        };
        dialog.set_button_caption_if_changed(GAME_TYPE_BUTTON, &gt_name);
        dialog.set_enabled_if(GAME_TYPE_BUTTON, !solo);

        let diff_name = format_difficulty(self.difficulty, res);
        let mut diff_text = self.diff_prefix.clone();
        if !diff_name.is_empty() {
            if !diff_text.ends_with(b" ") {
                diff_text.push(b' ');
            }
            diff_text.extend_from_slice(&diff_name);
        }
        dialog.set_static_text(DIFFICULTY_LABEL, &diff_text);

        dialog.set_enabled_if(TIME_LIMIT, !solo);
        dialog.set_enabled_if(TIME_LIMIT_LABEL, !solo);
        dialog.set_enabled_if(PLANNING, !solo);
        let planning_on = !solo && dialog.is_checked(PLANNING);
        dialog.set_enabled_if(PLANNING_TIME, planning_on);

        let trading_on = !solo && (map_flags & MAP_TRADING != 0) && planning_on;
        dialog.set_enabled_if(UNIT_TRADING, trading_on);

        let veterans_on = map_flags & MAP_VETERANS != 0;
        dialog.set_enabled_if(VETERANS, veterans_on);

        let teams_on = !solo && dialog.is_checked(TEAMS);
        dialog.set_enabled_if(TEAMS, !solo);
        dialog.set_enabled_if(TEAMS_MAXIMUM, teams_on);
        let max_on = teams_on && dialog.is_checked(TEAMS_MAXIMUM);
        dialog.set_enabled_if(TEAMS_COUNT, max_on);
        dialog.set_arrows(TEAMS_COUNT, TEAMS_MIN, max_teams, -1);

        dialog.set_enabled_if(PLUGINS, !solo && options.mapsets.len() > 1);
    }

    fn rebuild(&mut self, dialog: &Dialog, options: &GameOptions) {
        let mut d = self.description.clone();
        d.game_name = edit_text(dialog, NAME);
        if edit_text(dialog, PASSWORD).is_empty() {
            d.flags &= !FLAG_PASSWORD;
        } else {
            d.flags |= FLAG_PASSWORD;
        }

        let mut opts = game_options::LIMITED_VISIBILITY;
        for (id, bit) in CHECKBOX_OPTIONS {
            if dialog.is_checked(id) && dialog.is_enabled(id) {
                opts |= bit;
            }
        }
        if self.single_player {
            opts |= game_options::COOPERATIVE;
        }

        if let (Some(mapset), Some(map)) = (self.current_mapset(options), self.current_map(options))
        {
            choose_map(&mut d, mapset, map);
        }

        let p = &mut d.parameters;
        p.options = opts;
        p.difficulty = self.difficulty;
        p.max_players = dialog.arrow_value(PLAYER_LIMIT) as i16;
        p.field_16 = if !self.single_player
            && dialog.is_checked(TEAMS)
            && dialog.is_checked(TEAMS_MAXIMUM)
        {
            dialog.arrow_value(TEAMS_COUNT) as i16
        } else {
            -1
        };
        if self.single_player {
            p.game_type = COOPERATIVE_GAME_TYPE;
            p.time_limit = -1;
            p.planning_time = 0;
        } else {
            p.game_type = self.game_type;
            p.time_limit = dialog.arrow_value(TIME_LIMIT);
            p.planning_time = if dialog.is_checked(PLANNING) {
                dialog.arrow_value(PLANNING_TIME)
            } else {
                0
            };
        }
        self.description = d;
    }

    fn open_dropdown(
        &mut self,
        kind: DropdownKind,
        options: &GameOptions,
        res: &mut Resources,
        stack: &mut DialogStack,
    ) {
        if self.dropdown.take().is_some() {
            close_if_top(stack, DRDL);
        }
        let Some(mut drdl) = open_panel(
            DRDL,
            None,
            dialog_flags::MODAL & !dialog_flags::CENTERED,
            res,
        ) else {
            return;
        };
        let top = match kind {
            DropdownKind::Maps => 274,
            DropdownKind::GameTypes => 347,
            DropdownKind::Mapsets => 274,
        };
        drdl.move_to(650, top);
        if let Some(list) = drdl.list_mut(DRDL_LIST) {
            list.set_flag(list_flags::FRAME, true);
            list.set_flag(list_flags::KEEP_SELECTION, true);
            list.set_font(res.m3_font(2).cloned());
            list.set_row_colors(
                TEXT_COLOR,
                [0x7000, 0x6400, 0x5000],
                PARCHMENT_SELECT_BG,
                PARCHMENT_INK,
            );
            list.clear();
            match kind {
                DropdownKind::Maps => {
                    if let Some(mapset) = self.current_mapset(options) {
                        for (i, map) in mapset.maps.iter().enumerate() {
                            list.add_row(&map.name.0, i as i32, true);
                        }
                        list.select(self.map_index);
                        list.show_selected();
                    }
                }
                DropdownKind::GameTypes => {
                    let flags = self.current_map(options).map_or(0, |m| m.flags);
                    let names = res.string_list(STLI_INNN);
                    for (i, name) in names.iter().enumerate().take(13) {
                        list.add_row(name, i as i32, Self::game_type_allowed(flags, i));
                    }
                    list.select_value(i32::from(self.game_type));
                    list.show_selected();
                }
                DropdownKind::Mapsets => {
                    for (i, ms) in options.mapsets.iter().enumerate() {
                        list.add_row(&ms.name.0, i as i32, true);
                    }
                    list.select(self.mapset_index);
                    list.show_selected();
                }
            }
        }
        drdl.set_focus(DRDL_LIST);
        stack.push(drdl);
        self.dropdown = Some(kind);
    }

    pub(crate) fn frame(&mut self, options: &GameOptions, frame: &mut ScreenFrame<'_>) -> bool {
        if let Some(kind) = self.dropdown {
            let escaped = frame.input.events.iter().any(|e| {
                matches!(
                    e,
                    UiEvent::Key {
                        key: UiKey::Escape,
                        pressed: true,
                        repeat: false,
                        ..
                    }
                )
            });
            let picked = frame
                .hits
                .iter()
                .any(|h| h.dialog == DRDL && h.item == DRDL_LIST);
            let clicked_inside = frame.input.events.iter().any(|e| {
                matches!(
                    e,
                    UiEvent::Button {
                        left: true,
                        pressed: false,
                    }
                )
            }) && frame
                .stack
                .find(DRDL)
                .is_some_and(|d| d.control(DRDL_LIST).is_some_and(|c| c.item.dirty));
            if picked || clicked_inside {
                let chosen = frame
                    .stack
                    .find(DRDL)
                    .and_then(|d| d.selected_list_value(DRDL_LIST));
                close_if_top(frame.stack, DRDL);
                self.dropdown = None;
                if let Some(val) = chosen {
                    match kind {
                        DropdownKind::Maps => {
                            if let Ok(idx) = usize::try_from(val) {
                                self.map_index = idx;
                            }
                        }
                        DropdownKind::GameTypes => {
                            self.game_type = val as i16;
                        }
                        DropdownKind::Mapsets => {
                            if let Ok(idx) = usize::try_from(val) {
                                self.mapset_index = idx;
                                self.map_index = 0;
                            }
                        }
                    }
                    if let Some(dialog) = frame.stack.find_mut(NEOP) {
                        self.sync_controls(dialog, options, frame.res);
                        self.rebuild(dialog, options);
                        self.flush_changes(dialog, &mut frame.out.actions);
                    }
                }
                return true;
            }
            if escaped {
                close_if_top(frame.stack, DRDL);
                self.dropdown = None;
            }
            return true;
        }

        let hits: Vec<i16> = frame
            .hits
            .iter()
            .filter(|h| h.dialog == NEOP)
            .map(|h| h.item)
            .collect();

        let mut open_dd = None;
        let mut changed = false;

        if let Some(dialog) = frame.stack.find(NEOP)
            && let Some(slider) = dialog.control(DIFFICULTY_SLIDER).and_then(|c| c.slider())
        {
            let val = stop_to_difficulty(slider.value());
            if val != self.difficulty {
                self.difficulty = val;
                changed = true;
            }
        }

        for item in hits {
            match item {
                MAP_BUTTON => open_dd = Some(DropdownKind::Maps),
                GAME_TYPE_BUTTON if !self.single_player => open_dd = Some(DropdownKind::GameTypes),
                PLUGINS if !self.single_player && options.mapsets.len() > 1 => {
                    open_dd = Some(DropdownKind::Mapsets)
                }
                _ => changed = true,
            }
        }

        if let Some(kind) = open_dd {
            self.open_dropdown(kind, options, frame.res, frame.stack);
            return true;
        }

        if let Some(dialog) = frame.stack.find_mut(NEOP) {
            if changed {
                self.sync_controls(dialog, options, frame.res);
            }
            self.rebuild(dialog, options);
            self.flush_changes(dialog, &mut frame.out.actions);
        }
        false
    }

    fn flush_changes(&mut self, dialog: &Dialog, actions: &mut Vec<Action>) {
        if self.description != self.sent {
            actions.push(Action::SetGameOptions(Box::new(self.description.clone())));
            self.sent = self.description.clone();
        }
        let pw = edit_text(dialog, PASSWORD);
        if pw != self.sent_password {
            actions.push(Action::SetGamePassword(Text(pw.clone())));
            self.sent_password = pw;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_session::{FrameInput, FrameOutput};
    use mandrake_tag::{DialogDefinition, DialogItem, Rect};

    fn synthetic_neop_def() -> DialogDefinition {
        let make = |kind: &[u8; 4], id: i16, name: &[u8]| DialogItem {
            kind: FourCC(*kind),
            field_04: 0,
            id: id as u32,
            fields_08: [0; 4],
            rect: Rect::new(0, 0, 120, 20),
            name: name.to_vec(),
        };
        DialogDefinition {
            version: 1,
            rect: Rect::new(0, 0, 800, 600),
            items: vec![
                make(b"edit", NAME, b""),
                make(b"chek", SINGLE_PLAYER, b""),
                make(b"butt", MAP_BUTTON, b""),
                make(b"butt", GAME_TYPE_BUTTON, b""),
                make(b"slid", DIFFICULTY_SLIDER, b""),
                make(b"chek", OBSERVER, b""),
                make(b"chek", SHOW_ENEMY, b""),
                make(b"chek", VETERANS, b""),
                make(b"chek", ALLIANCES, b""),
                make(b"chek", DEATHMATCH, b""),
                make(b"stat", PLAYER_LIMIT_LABEL, b""),
                make(b"stat", TIME_LIMIT_LABEL, b""),
                make(b"chek", PLANNING, b""),
                make(b"chek", UNIT_TRADING, b""),
                make(b"chek", TEAMS, b""),
                make(b"chek", TEAMS_MAXIMUM, b""),
                make(b"stat", PASSWORD_LABEL, b""),
                make(b"edit", PASSWORD, b""),
                make(b"numb", PLAYER_LIMIT, b""),
                make(b"numb", TIME_LIMIT, b""),
                make(b"numb", PLANNING_TIME, b""),
                make(b"numb", TEAMS_COUNT, b""),
                make(b"stat", DIFFICULTY_LABEL, b"DIFFICULTY: "),
                make(b"stat", NAME_LABEL, b""),
                make(b"butt", PLUGINS, b""),
            ],
        }
    }

    fn encode_dialog_def(def: &DialogDefinition) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&def.version.to_be_bytes());
        out.extend_from_slice(&(def.items.len() as i16).to_be_bytes());
        out.extend_from_slice(&(def.rect.top as i16).to_be_bytes());
        out.extend_from_slice(&(def.rect.left as i16).to_be_bytes());
        out.extend_from_slice(&(def.rect.bottom as i16).to_be_bytes());
        out.extend_from_slice(&(def.rect.right as i16).to_be_bytes());
        for item in &def.items {
            out.extend_from_slice(&item.kind.0);
            out.extend_from_slice(&item.field_04.to_be_bytes());
            out.extend_from_slice(&(item.id as i16).to_be_bytes());
            for f in item.fields_08 {
                out.extend_from_slice(&f.to_be_bytes());
            }
            out.extend_from_slice(&(item.rect.top as i16).to_be_bytes());
            out.extend_from_slice(&(item.rect.left as i16).to_be_bytes());
            out.extend_from_slice(&(item.rect.bottom as i16).to_be_bytes());
            out.extend_from_slice(&(item.rect.right as i16).to_be_bytes());
        }
        for item in &def.items {
            out.extend_from_slice(&item.name);
            out.push(0);
        }
        out
    }

    fn test_resources() -> Resources {
        let neop_bytes = encode_dialog_def(&synthetic_neop_def());
        let indl_bytes = b"Weak\rSimple\rMighty\rHeroic\rLegendary\0".to_vec();
        let innn_bytes = b"Body Count\0".to_vec();
        Resources::from_source(move |group, id| {
            if group == FourCC(*b"bina") && id == NEOP {
                Some(neop_bytes.clone())
            } else if group == FourCC(*b"stli") && id == FourCC(*b"indl") {
                Some(indl_bytes.clone())
            } else if group == FourCC(*b"stli") && id == STLI_INNN {
                Some(innn_bytes.clone())
            } else {
                None
            }
        })
    }

    fn sample_options(difficulty: i16) -> GameOptions {
        let mut description = GameDescription::read(&[0u8; 0x23e]).unwrap();
        description.game_name = b"Test Game".to_vec();
        description.parameters.max_players = 8;
        description.parameters.time_limit = 10 * 1800;
        description.parameters.difficulty = difficulty;
        description.parameters.mesh = *b"m001";
        GameOptions {
            description,
            password: Text::default(),
            mapsets: vec![NetMapset {
                name: Text(b"Myth III".to_vec()),
                plugin_names: Vec::new(),
                plugins: Vec::new(),
                maps: vec![NetMap {
                    mesh: FourCC(*b"m001"),
                    name: Text(b"Test Map".to_vec()),
                    flags: 0x1,
                    order: 0,
                    max_teams: 8,
                    plugins: Vec::new(),
                }],
            }],
            cooperative_mapsets: Vec::new(),
            cooperative_all_mapsets: Vec::new(),
            difficulties: Vec::new(),
            details: None,
            saved_game: None,
            picker: None,
        }
    }

    fn difficulty_label(stack: &DialogStack) -> &[u8] {
        stack
            .find(NEOP)
            .and_then(|d| d.control(DIFFICULTY_LABEL))
            .and_then(|c| c.static_text())
            .map_or(&[], |s| s.text())
    }

    #[test]
    fn open_initializes_three_stop_difficulty_slider_and_normalizes_values() {
        for (incoming, expected_stop, expected_difficulty, expected_label) in [
            (0, 0, 0, b"DIFFICULTY: Weak".as_slice()),
            (1, 0, 0, b"DIFFICULTY: Weak".as_slice()),
            (2, 1, 2, b"DIFFICULTY: Mighty".as_slice()),
            (3, 1, 2, b"DIFFICULTY: Mighty".as_slice()),
            (4, 2, 4, b"DIFFICULTY: Legendary".as_slice()),
        ] {
            let mut res = test_resources();
            let mut stack = DialogStack::m3();
            let options = sample_options(incoming);
            let panel = OptionsPanel::open(&options, &mut res, &mut stack).expect("neop opens");
            let dialog = stack.find(NEOP).expect("neop on stack");
            let slider = dialog
                .control(DIFFICULTY_SLIDER)
                .and_then(|c| c.slider())
                .expect("difficulty slider");

            assert_eq!(slider.min(), 0);
            assert_eq!(slider.max(), DIFFICULTY_MAX_STOP);
            assert_eq!(slider.value(), expected_stop);
            assert_eq!(panel.difficulty, expected_difficulty);
            assert_eq!(difficulty_label(&stack), expected_label);
        }
    }

    #[test]
    fn moving_difficulty_slider_updates_label_and_emits_game_options() {
        let mut res = test_resources();
        let mut stack = DialogStack::m3();
        let options = sample_options(0);
        let mut panel = OptionsPanel::open(&options, &mut res, &mut stack).expect("neop opens");

        for (stop, expected_difficulty, expected_label) in [
            (1, 2, b"DIFFICULTY: Mighty".as_slice()),
            (2, 4, b"DIFFICULTY: Legendary".as_slice()),
            (0, 0, b"DIFFICULTY: Weak".as_slice()),
        ] {
            if let Some(dialog) = stack.find_mut(NEOP)
                && let Some((item, slider)) = dialog
                    .control_mut(DIFFICULTY_SLIDER)
                    .and_then(|c| c.slider_mut())
            {
                slider.set_value(item, stop);
            }

            let input = FrameInput {
                size: (1600, 1200),
                events: &[],
                now_ms: 0,
                shift_held: false,
                ctrl_held: false,
                sound_busy: false,
            };
            let mut out = FrameOutput::default();
            let mut frame = ScreenFrame {
                stack: &mut stack,
                res: &mut res,
                input: &input,
                now_tick: 0,
                ticks: 0,
                hits: &[],
                out: &mut out,
            };
            assert!(!panel.frame(&options, &mut frame));

            assert_eq!(panel.difficulty, expected_difficulty);
            assert_eq!(difficulty_label(&stack), expected_label);
            let emitted = out.actions.iter().find_map(|a| match a {
                Action::SetGameOptions(desc) => Some(desc.parameters.difficulty),
                _ => None,
            });
            assert_eq!(emitted, Some(expected_difficulty));
        }
    }
}
