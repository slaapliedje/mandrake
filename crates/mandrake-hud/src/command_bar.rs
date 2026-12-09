//! The control bar's display half: commands, prompts, chat packing and the selection's
//! inventory buttons. The bar actions that change the game are in the client.

use mandrake_common::FourCC;
use mandrake_sim::attack_ai::{AttackDefinition, Own};
use mandrake_sim::engine_rng::{EngineWorld, Unmodelled};
use mandrake_tag::font::{self, Bitmap32, FontFamily, RgbColor, TextClip, TextLocale, text_flags};
use mandrake_tag::interface::{
    COLOR_CONSOLE_TEXT, FONT_SCREEN_HIGH_RES, FONT_SCREEN_LOW_RES, InterfaceDefinition,
};
use mandrake_tag::{CollectionTag, InterfaceColorTable, Rect, TagLookup};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarAction {
    Whisper,
    Ally,
    General(u16),
    Special,
    Formation(i16),
}

pub const GENERAL_STOP: u16 = 0;
pub const GENERAL_SCATTER: u16 = 1;
pub const GENERAL_HOLD: u16 = 4;
pub const GENERAL_TAUNT: u16 = 5;

pub fn bar_action(kind: u8) -> Option<BarAction> {
    Some(match kind {
        1 => BarAction::Whisper,
        2 => BarAction::Ally,
        3 => BarAction::General(GENERAL_STOP),
        4 => BarAction::General(GENERAL_HOLD),
        5 | 6 => BarAction::General(GENERAL_SCATTER),
        7 => BarAction::Special,
        8..=17 => BarAction::Formation(i16::from(kind) - 8),
        _ => return None,
    })
}

pub const GENERAL_SPECIAL: u16 = 3;

pub const SELECTION_MODE_NORMAL: i16 = -1;
pub const SELECTION_MODE_FORMATION: i16 = 1;
pub const SELECTION_MODE_ATTACK_GROUND: i16 = 2;
pub const SELECTION_MODE_SPECIAL: i16 = 3;

pub const SELECTION_MODE_PRESET: i16 = 0;
pub const SELECTION_MODE_ALLY: i16 = 8;
pub const SELECTION_MODE_INVENTORY: i16 = 9;
pub const SELECTION_MODE_FORMATION_KEY: i16 = 12;
pub const SELECTION_MODE_FORMATION_KEY_IN_PLACE: i16 = 13;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsolePrompts {
    pub left: Vec<u8>,
    pub right: Vec<u8>,
    pub selection_mode: i16,
    pub input: crate::console::ConsoleInput,
    pub cursor: Option<u16>,
    revision: u64,
}

impl Default for ConsolePrompts {
    fn default() -> Self {
        Self {
            left: Vec::new(),
            right: Vec::new(),
            selection_mode: SELECTION_MODE_NORMAL,
            input: crate::console::ConsoleInput::default(),
            cursor: None,
            revision: 0,
        }
    }
}

impl ConsolePrompts {
    pub fn set(&mut self, left: &[u8], right: &[u8], mode: i16) {
        if self.input.state != crate::console::InputState::Off {
            self.input.stop();
            self.cursor = None;
            self.revision += 1;
        }
        self.set_prompts(left, right, mode);
    }

    pub fn start_chat(&mut self, left: &[u8], right: &[u8], mode: i16, now: i32) {
        if !matches!(self.selection_mode, CHAT_MODE_TEAM | CHAT_MODE_ALL) {
            self.input.start(CHAT_INPUT_LENGTH, now);
            self.revision += 1;
        }
        self.set_prompts(left, right, mode);
    }

    pub fn input_changed(&mut self) {
        self.revision += 1;
    }

    pub fn update_cursor(&mut self, now: i32) {
        let cursor = self.input.cursor(now);
        if cursor != self.cursor {
            self.cursor = cursor;
            self.revision += 1;
        }
    }

    fn set_prompts(&mut self, left: &[u8], right: &[u8], mode: i16) {
        let cut = |s: &[u8]| s[..s.len().min(127)].to_vec();
        let (left, right) = (cut(left), cut(right));
        if (&left, &right, mode) != (&self.left, &self.right, self.selection_mode) {
            self.left = left;
            self.right = right;
            self.selection_mode = mode;
            self.revision += 1;
        }
    }

    pub fn clear(&mut self) {
        self.set(b"", b"", SELECTION_MODE_NORMAL);
    }

    pub fn shown(&self) -> bool {
        !self.left.is_empty() || !self.right.is_empty()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }
}

pub const SELECTION_STRINGS_ID: FourCC = FourCC(*b"insm");
pub const FORMATION_NAMES_ID: FourCC = FourCC(*b"infn");
pub const FORMATION_MODE_STRING: usize = 2;
pub const ATTACK_GROUND_STRINGS: (usize, usize) = (4, 5);
pub const SPECIAL_ABILITY_STRINGS: (usize, usize) = (6, 7);

pub const ALLY_STRINGS: (usize, usize) = (16, 17);
pub const INVENTORY_STRINGS: (usize, usize) = (18, 19);

pub const INVENTORY_BUTTON_FIRST_ITEM: u32 = 18;
pub const INVENTORY_BUTTON_COUNT: usize = 10;
pub const INVENTORY_SLOT_NONE: i32 = -1;
pub const INVENTORY_SLOT_MIXED: i32 = -2;
pub const INVENTORY_ACTIVE_COLOR: RgbColor = [0xffff, 0xffff, 0x7777];
pub const INVENTORY_INACTIVE_COLOR: RgbColor = [0xffff, 0xffff, 0xffff];
pub const INVENTORY_BUTTON_MIN_WIDTH: i32 = 66;
pub const INVENTORY_BUTTON_MAX_WIDTH: i32 = 128;
pub const INVENTORY_BUTTON_GAP: i32 = 16;
pub const INVENTORY_BUTTON_TOP: i32 = 8;
pub const INVENTORY_BUTTON_BOTTOM: i32 = 24;
pub const INVENTORY_BUTTON_SEQ_NARROW: i32 = 8;
pub const INVENTORY_BUTTON_SEQ_WIDE: i32 = 11;

pub const MONS_HAS_INVENTORY: u32 = 0x20_0000;
const MONS_DEAD_OR_HIDDEN: u32 = 0x4000_0000;
const ARTIFACT_CANNOT_SWITCH: u32 = 0x20;
const ARTIFACT_CANNOT_DROP: u32 = 0x40;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct InventoryItem {
    pub projectile: FourCC,
    pub name: Vec<u8>,
    pub count: u16,
    pub droppable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SelectionInventory {
    pub none_label: Vec<u8>,
    pub items: Vec<InventoryItem>,
    pub active_unique: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventoryButtonSpec {
    pub item: u32,
    pub slot: i32,
    pub rect: Rect,
    pub sequence: i32,
    pub caption: Vec<u8>,
    pub color: RgbColor,
}

pub fn raw_tag_ref(data: &[u8], offset: usize) -> Option<FourCC> {
    let bytes: [u8; 4] = data.get(offset..offset + 4)?.try_into().ok()?;
    let v = u32::from_be_bytes(bytes);
    (v != 0 && v != u32::MAX).then_some(FourCC(bytes))
}

fn artifact_bytes<'a>(
    w: &'a EngineWorld,
    tags: &TagLookup,
    projectile: FourCC,
) -> Option<std::borrow::Cow<'a, [u8]>> {
    let arti_tag = w
        .catalog
        .projectiles
        .get(&projectile)
        .and_then(|p| raw_tag_ref(&p.raw, 0x78))
        .or_else(|| {
            let proj_raw = tags.get(FourCC(*b"proj"), projectile)?;
            raw_tag_ref(&proj_raw, 0x78)
        })?;
    if let Some((_, bytes)) = w.catalog.artifacts.iter().find(|(t, _)| *t == arti_tag) {
        return Some(std::borrow::Cow::Borrowed(bytes.as_slice()));
    }
    tags.get(FourCC(*b"arti"), arti_tag)
        .map(std::borrow::Cow::Owned)
}

fn artifact_flags(arti: &[u8]) -> u32 {
    arti.get(0..4)
        .and_then(|b| b.try_into().ok())
        .map_or(0, u32::from_be_bytes)
}

fn artifact_name(arti: &[u8], tags: &TagLookup) -> Option<Vec<u8>> {
    let stli = raw_tag_ref(arti, 0x94)?;
    let data = tags.get(FourCC(*b"stli"), stli)?;
    let list = crate::unit_info::string_list(&data);
    list.into_iter().next().filter(|s| !s.is_empty())
}

fn monster_none_label(mons_raw: &[u8], tags: &TagLookup) -> Vec<u8> {
    raw_tag_ref(mons_raw, 0x1a8)
        .and_then(|stli| tags.get(FourCC(*b"stli"), stli))
        .and_then(|data| {
            let list = crate::unit_info::string_list(&data);
            (list.len() > 2).then(|| list[2].clone())
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| b"None".to_vec())
}

impl SelectionInventory {
    pub fn from_selection(
        w: &EngineWorld,
        selection: &[usize],
        tags: &TagLookup,
        ignore_unswitchable: bool,
    ) -> Option<Self> {
        if selection.is_empty() {
            return None;
        }
        let mut shared: Option<Vec<FourCC>> = None;
        let mut none_label: Option<Vec<u8>> = None;
        let mut active_state: Option<Option<Option<FourCC>>> = None;

        for &m_idx in selection {
            let m = w.monsters.get(m_idx)?;
            if m.identifier == -1 || m.flags & MONS_DEAD_OR_HIDDEN != 0 {
                continue;
            }
            let def = w.monster_definitions.get(m.definition)?;
            let eval = crate::selection::evaluate_monster(w, m_idx);
            if m.flags_8 & 0x1000 != 0 || def.field_1b6 == 5 || eval & 1 == 0 {
                return None;
            }
            if def.flags & MONS_HAS_INVENTORY == 0 {
                return None;
            }
            let c = w.combat(m_idx);
            if c.inventory.len <= 0 {
                return None;
            }
            if none_label.is_none() {
                none_label = Some(monster_none_label(&def.ai.raw, tags));
            }
            let mut monster_projs = Vec::with_capacity(c.inventory.objects().len());
            let mut carried_proj: Option<FourCC> = None;
            for &obj_idx in c.inventory.objects() {
                let Some(p) = w
                    .projectiles
                    .iter()
                    .find(|p| p.object.index == i32::from(obj_idx) && p.object.kind == 4)
                else {
                    continue;
                };
                if obj_idx == c.carried {
                    if !ignore_unswitchable
                        && let Some(arti) = artifact_bytes(w, tags, p.definition)
                        && artifact_flags(&arti) & ARTIFACT_CANNOT_SWITCH != 0
                    {
                        return None;
                    }
                    carried_proj = Some(p.definition);
                }
                monster_projs.push(p.definition);
            }
            if monster_projs.is_empty() {
                return None;
            }
            match &mut shared {
                None => shared = Some(monster_projs),
                Some(common) => {
                    let mut remaining = monster_projs;
                    common.retain(|proj| {
                        if let Some(pos) = remaining.iter().position(|p| p == proj) {
                            remaining.swap_remove(pos);
                            true
                        } else {
                            false
                        }
                    });
                    if common.is_empty() {
                        return None;
                    }
                }
            }
            active_state = Some(match active_state {
                None => Some(carried_proj),
                Some(Some(prev)) if prev == carried_proj => Some(prev),
                _ => None,
            });
        }

        let common = shared.filter(|v| !v.is_empty())?;
        let mut items: Vec<InventoryItem> = Vec::new();
        for proj in common {
            if let Some(existing) = items.iter_mut().find(|it| it.projectile == proj) {
                existing.count = existing.count.saturating_add(1);
            } else {
                let arti = artifact_bytes(w, tags, proj);
                let droppable = arti
                    .as_deref()
                    .is_none_or(|a| artifact_flags(a) & ARTIFACT_CANNOT_DROP == 0);
                let name = arti
                    .as_deref()
                    .and_then(|a| artifact_name(a, tags))
                    .unwrap_or_else(|| b"Carried Projectile".to_vec());
                items.push(InventoryItem {
                    projectile: proj,
                    name,
                    count: 1,
                    droppable,
                });
            }
        }
        let active_unique = match active_state.flatten() {
            Some(None) => INVENTORY_SLOT_NONE,
            Some(Some(proj)) => items
                .iter()
                .position(|it| it.projectile == proj)
                .map_or(INVENTORY_SLOT_MIXED, |i| i as i32),
            None => INVENTORY_SLOT_MIXED,
        };
        Some(Self {
            none_label: none_label.unwrap_or_else(|| b"None".to_vec()),
            items,
            active_unique,
        })
    }

    pub fn format_slot(
        &self,
        slot: i32,
        include_number: bool,
        include_check: bool,
        pad_check: bool,
        include_count: bool,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        if include_number {
            out.extend_from_slice(format!("{}.", slot + 1).as_bytes());
        }
        if include_check {
            out.push(0xc3);
        } else if pad_check {
            out.extend_from_slice(b"|x\xc3|p");
        }
        if slot == INVENTORY_SLOT_NONE {
            out.extend_from_slice(&self.none_label);
        } else if let Some(item) = usize::try_from(slot).ok().and_then(|i| self.items.get(i)) {
            out.extend_from_slice(&item.name);
            if include_count && item.count > 1 {
                out.extend_from_slice(format!(" (x{})", item.count).as_bytes());
            }
        } else {
            out.extend_from_slice(b"Carried Projectile");
        }
        out
    }

    pub fn control_bar_buttons(&self, bar_width: i32) -> Vec<InventoryButtonSpec> {
        let count = (self.items.len() + 1).min(INVENTORY_BUTTON_COUNT);
        if count == 0 {
            return Vec::new();
        }
        let n = count as i32;
        let raw_w = (bar_width - INVENTORY_BUTTON_GAP * (n + 1)) / n;
        let btn_w = raw_w.clamp(INVENTORY_BUTTON_MIN_WIDTH, INVENTORY_BUTTON_MAX_WIDTH);
        let stride = btn_w + INVENTORY_BUTTON_GAP;
        let sequence = if btn_w == INVENTORY_BUTTON_MIN_WIDTH {
            INVENTORY_BUTTON_SEQ_NARROW
        } else {
            INVENTORY_BUTTON_SEQ_WIDE
        };
        let mut x = INVENTORY_BUTTON_GAP;
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let slot = i as i32 - 1;
            let color = if self.active_unique == slot {
                INVENTORY_ACTIVE_COLOR
            } else {
                INVENTORY_INACTIVE_COLOR
            };
            out.push(InventoryButtonSpec {
                item: INVENTORY_BUTTON_FIRST_ITEM + i as u32,
                slot,
                rect: Rect::new(INVENTORY_BUTTON_TOP, x, INVENTORY_BUTTON_BOTTOM, x + btn_w),
                sequence,
                caption: self.format_slot(slot, false, false, false, true),
                color,
            });
            x += stride;
        }
        out
    }
}

pub const CHAT_MODE_TEAM: i16 = 5;
pub const CHAT_MODE_ALL: i16 = 6;
pub const CHAT_INPUT_LENGTH: usize = 0xc0;
pub const CHAT_COMMAND: u8 = 10;

pub fn chat_command_data(team: bool, text: &[u8]) -> Vec<u8> {
    let text = &text[..text.iter().position(|&b| b == 0).unwrap_or(text.len())];
    let text = &text[..text.len().min(CHAT_INPUT_LENGTH)];
    let mut d = u16::from(team).to_be_bytes().to_vec();
    d.extend_from_slice(text);
    d.push(0);
    d
}

pub fn chat_command_parts(data: &[u8]) -> Option<(u16, &[u8])> {
    let flags = u16::from_be_bytes([*data.first()?, *data.get(1)?]);
    let text = &data[2..];
    let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
    Some((flags, &text[..end.min(CHAT_INPUT_LENGTH)]))
}

pub const CONSOLE_MODE: i16 = 1;

pub const PROMPT_BAND_TRANSPARENCY: u16 = 0x8000;
pub const PROMPT_BAND_HEIGHT: i32 = 0x16;

pub struct PromptTags {
    pub family: FontFamily,
    pub locale: TextLocale,
    pub color: RgbColor,
    pub selection_strings: Option<Vec<Vec<u8>>>,
    pub formation_names: Option<Vec<Vec<u8>>>,
}

impl PromptTags {
    pub fn load(tags: &TagLookup, inte: &InterfaceDefinition, locale: TextLocale) -> Option<Self> {
        Self::load_with_console_mode(tags, inte, locale, CONSOLE_MODE)
    }

    pub fn load_with_console_mode(
        tags: &TagLookup,
        inte: &InterfaceDefinition,
        locale: TextLocale,
        mode: i16,
    ) -> Option<Self> {
        let fc = |s: &[u8; 4]| FourCC(*s);
        let font = if mode != 0 {
            FONT_SCREEN_HIGH_RES
        } else {
            FONT_SCREEN_LOW_RES
        };
        let family = FontFamily::load(inte.font(font)?, |id| tags.get(fc(b"font"), id)).ok()?;
        let colors = inte
            .collection
            .and_then(|id| tags.get(fc(b".256"), id))
            .and_then(|d| CollectionTag::from_bytes(&d).ok())
            .and_then(|c| InterfaceColorTable::from_collection(&c))?;
        let c = colors.color(COLOR_CONSOLE_TEXT);
        let list = |id| {
            tags.get(fc(b"stli"), id)
                .map(|d| crate::unit_info::string_list(&d))
        };
        Some(Self {
            family,
            locale,
            color: [
                u16::from(c[0]) << 8,
                u16::from(c[1]) << 8,
                u16::from(c[2]) << 8,
            ],
            selection_strings: list(SELECTION_STRINGS_ID),
            formation_names: list(FORMATION_NAMES_ID),
        })
    }

    pub fn formation_prompts(&self, formation: i16) -> (Vec<u8>, Vec<u8>) {
        let get = |l: &Option<Vec<Vec<u8>>>, i: usize| {
            l.as_ref()
                .and_then(|l| l.get(i))
                .cloned()
                .unwrap_or_default()
        };
        (
            get(&self.selection_strings, FORMATION_MODE_STRING),
            get(&self.formation_names, formation.max(0) as usize),
        )
    }

    pub fn preset_mode_prompts(&self, mode: i16, alternate: bool) -> (Vec<u8>, Vec<u8>) {
        match mode {
            SELECTION_MODE_PRESET if alternate => (self.selection_prompts((1, 1)).0, Vec::new()),
            SELECTION_MODE_PRESET => self.selection_prompts((0, 1)),
            SELECTION_MODE_FORMATION_KEY_IN_PLACE => (
                self.selection_prompts((2, 2)).0,
                b"(change in place)".to_vec(),
            ),
            _ => self.selection_prompts((2, 25)),
        }
    }

    pub fn selection_prompts(&self, pair: (usize, usize)) -> (Vec<u8>, Vec<u8>) {
        let get = |i: usize| {
            self.selection_strings
                .as_ref()
                .and_then(|l| l.get(i))
                .cloned()
                .unwrap_or_default()
        };
        (get(pair.0), get(pair.1))
    }
}

pub fn prompt_band(frame: Rect) -> Rect {
    Rect::new(0, 0, PROMPT_BAND_HEIGHT, frame.right - frame.left - 8)
        .offset(frame.left + 4, frame.bottom - 0x1a)
}

pub fn draw_prompts(
    tags: &PromptTags,
    prompts: &ConsolePrompts,
    band: Rect,
    background: u32,
) -> Bitmap32 {
    let (w, h) = (band.right - band.left, band.bottom - band.top);
    let mut bmp = Bitmap32::new(w, h, background);
    let rect = Rect::new(0, 0, h, w);
    let pen = font::draw_string_at(
        &mut bmp,
        (0, 0),
        rect,
        TextClip::None,
        &tags.family,
        font::STYLE_PLAIN,
        &prompts.left,
        tags.color,
        text_flags::MIDDLE,
        0,
        &tags.locale,
    );
    let mut pen = (pen.0 + 3, pen.1);
    if prompts.input.typing() {
        pen = font::draw_string_at(
            &mut bmp,
            pen,
            rect,
            TextClip::None,
            &tags.family,
            font::STYLE_PLAIN,
            &prompts.input.text,
            tags.color,
            text_flags::MIDDLE,
            0,
            &tags.locale,
        );
        if let Some(t) = prompts.cursor {
            pen = font::draw_string_at(
                &mut bmp,
                pen,
                rect,
                TextClip::None,
                &tags.family,
                font::STYLE_PLAIN,
                &[INPUT_CURSOR],
                tags.color,
                text_flags::MIDDLE,
                u32::from(t),
                &tags.locale,
            );
        }
    }
    font::draw_string_at(
        &mut bmp,
        pen,
        rect,
        TextClip::None,
        &tags.family,
        font::STYLE_PLAIN,
        &prompts.right,
        tags.color,
        text_flags::MIDDLE | text_flags::RIGHT,
        0,
        &tags.locale,
    );
    bmp
}

pub const INPUT_CURSOR: u8 = 0xff;

pub fn input_fits(tags: &PromptTags, prompts: &ConsolePrompts, band: Rect, text: &[u8]) -> bool {
    let (w, h) = (band.right - band.left, band.bottom - band.top);
    let mut bmp = Bitmap32::new(w.max(1), h.max(1), 0);
    let pen = font::draw_string_at(
        &mut bmp,
        (0, 0),
        Rect::new(0, 0, h, w),
        TextClip::None,
        &tags.family,
        font::STYLE_PLAIN,
        &prompts.left,
        tags.color,
        text_flags::MIDDLE,
        0,
        &tags.locale,
    );
    let (left, right) = (pen.0 + 3, w - 0xe);
    font::string_width(&tags.family, font::STYLE_PLAIN, text, &tags.locale) < right - 2 - left
}

pub fn coverage_image(w: i32, h: i32, mut draw: impl FnMut(&mut Bitmap32)) -> (u32, u32, Vec<u8>) {
    let (w, h) = (w.max(1), h.max(1));
    let mut black = Bitmap32::new(w, h, 0xff00_0000);
    let mut white = Bitmap32::new(w, h, 0xffff_ffff);
    draw(&mut black);
    draw(&mut white);
    (w as u32, h as u32, coverage_rgba(&black, &white))
}

pub fn prompt_rgba(tags: &PromptTags, prompts: &ConsolePrompts, band: Rect) -> (u32, u32, Vec<u8>) {
    let black = draw_prompts(tags, prompts, band, 0xff00_0000);
    let white = draw_prompts(tags, prompts, band, 0xffff_ffff);
    (
        black.width.max(0) as u32,
        black.height.max(0) as u32,
        coverage_rgba(&black, &white),
    )
}

/// The colour and alpha that give `black` over black and `white` over white. Written out per
/// channel: the array maps it had compiled to slow code on the 68k.
pub fn coverage_rgba(black: &Bitmap32, white: &Bitmap32) -> Vec<u8> {
    let n = black.pixels.len().min(white.pixels.len());
    let mut out = vec![0u8; n * 4];
    for ((o, &b), &wh) in out
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(&black.pixels)
        .zip(&white.pixels)
    {
        coverage_pixel(o, b, wh);
    }
    out
}

/// `coverage_rgba` for columns `x0..x1` only, into `out` (zeroed, of the whole image's size).
pub fn coverage_rgba_columns(black: &Bitmap32, white: &Bitmap32, out: &mut [u8], x0: i32, x1: i32) {
    let w = black.width;
    let (x0, x1) = (x0.max(0), x1.min(w));
    if x0 >= x1 {
        return;
    }
    for y in 0..black.height {
        let from = (y * w + x0) as usize;
        let to = (y * w + x1) as usize;
        for ((o, &b), &wh) in out[from * 4..to * 4]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(&black.pixels[from..to])
            .zip(&white.pixels[from..to])
        {
            coverage_pixel(o, b, wh);
        }
    }
}

#[inline]
fn coverage_pixel(o: &mut [u8; 4], b: u32, wh: u32) {
    if b & 0xff_ffff == 0 && wh & 0xff_ffff == 0xff_ffff {
        // Untouched background: transparent, as zeroed.
        return;
    }
    let (br, bg, bb) = ((b >> 16) & 0xff, (b >> 8) & 0xff, b & 0xff);
    if b & 0xff_ffff == wh & 0xff_ffff {
        // Drawn alike on both: opaque, and (x * 255 + 127) / 255 is x.
        *o = [br as u8, bg as u8, bb as u8, 0xff];
        return;
    }
    let d = |s: u32, bc: u32| ((wh >> s) & 0xff) as i32 - bc as i32;
    let m = d(16, br).max(d(8, bg)).max(d(0, bb));
    let a = (255 - m).clamp(0, 255);
    if a == 0 {
        return;
    }
    let c = |x: u32| ((x as i32 * 255 + a / 2) / a).min(255) as u8;
    *o = [c(br), c(bg), c(bb), a as u8];
}

pub const SPECIAL_NONE: i16 = -1;

pub fn special_ability_of_selection(
    w: &EngineWorld,
    selection: &[usize],
) -> Result<(i16, Option<FourCC>), Unmodelled> {
    let (mut kind, mut uniform, mut list) = (SPECIAL_NONE, true, None);
    for &i in selection {
        let Some((attack_index, a)) = special_attack(w, i)? else {
            continue;
        };
        let k = i16::from(a.flags & 0x40 == 0);
        if uniform && kind == SPECIAL_NONE {
            kind = k;
        } else if k != kind {
            uniform = false;
            kind = SPECIAL_NONE;
        }
        list = if attack_index == -0x45 {
            usize::try_from(w.combat(i).special)
                .ok()
                .and_then(|idx| w.catalog.artifacts.get(idx))
                .and_then(|(_, arti)| raw_tag_ref(arti, 0x94))
        } else {
            let d = &w.monster_definitions[w.monsters[i].definition].ai;
            definition_special_strings(&d.raw)
        };
    }
    Ok((kind, list))
}

fn special_attack(
    w: &EngineWorld,
    i: usize,
) -> Result<Option<(i16, AttackDefinition)>, Unmodelled> {
    let m = &w.monsters[i];
    let own = Own {
        position: m.position,
        timer: 0,
        speed: m.speed,
        facing: 0,
        desired_facing: 0,
    };
    let a = w.choose_attack(i, 2, &own)?;
    if a == -1 {
        return Ok(None);
    }
    Ok(w.attack_definition(i, a)?.map(|def| (a, def)))
}

fn definition_special_strings(mons: &[u8]) -> Option<FourCC> {
    let b: [u8; 4] = mons.get(0x20c..0x210)?.try_into().ok()?;
    let v = u32::from_be_bytes(b);
    (v != 0 && v != u32::MAX).then_some(FourCC(b))
}

pub fn special_against_friendlies(w: &EngineWorld, i: usize) -> Result<bool, Unmodelled> {
    if w.formation_globals.gameplay_version <= mandrake_common::game_options::GAMEPLAY_1_5 {
        let d = &w.monster_definitions[w.monsters[i].definition].ai;
        return Ok(d
            .attacks
            .iter()
            .any(|a| a.flags & 0x80 != 0 && a.flags_3c & 1 != 0));
    }
    Ok(special_attack(w, i)?.is_some_and(|(_, a)| a.flags & 0x80 != 0 && a.flags_3c & 1 != 0))
}

#[cfg(test)]
mod coverage_tests {
    use super::*;

    /// The formula as first written, to check the faster one against.
    fn reference(black: &Bitmap32, white: &Bitmap32) -> Vec<u8> {
        let mut out = Vec::new();
        for (&b, &wh) in black.pixels.iter().zip(&white.pixels) {
            let ch = |p: u32, s: u32| ((p >> s) & 0xff) as i32;
            let diff = [16, 8, 0].map(|s| ch(wh, s) - ch(b, s));
            let a = (255 - diff.iter().copied().max().unwrap_or(255)).clamp(0, 255);
            let c = [16, 8, 0].map(|s| {
                if a == 0 {
                    0
                } else {
                    ((ch(b, s) * 255 + a / 2) / a).min(255) as u8
                }
            });
            out.extend_from_slice(&[c[0], c[1], c[2], a as u8]);
        }
        out
    }

    #[test]
    fn coverage_matches_the_reference() {
        let mut black = Bitmap32::new(64, 64, 0xff00_0000);
        let mut white = Bitmap32::new(64, 64, 0xffff_ffff);
        let mut x = 0x1234_5678u32;
        for (k, (b, w)) in black
            .pixels
            .iter_mut()
            .zip(white.pixels.iter_mut())
            .enumerate()
        {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            match k % 4 {
                0 => {}
                1 => *w = *b | (x & 0xff_ffff),
                2 => {
                    *b = 0xff00_0000 | (x & 0xff_ffff);
                    *w = *b;
                }
                _ => {
                    *b = x;
                    *w = x.rotate_left(7);
                }
            }
        }
        assert_eq!(coverage_rgba(&black, &white), reference(&black, &white));
    }

    #[test]
    fn coverage_columns_match_the_whole_image() {
        let (w, h) = (13, 5);
        let mut black = Bitmap32::new(w, h, 0xff00_0000);
        let mut white = Bitmap32::new(w, h, 0xffff_ffff);
        for i in 0..(w * h) as usize {
            let v = (i as u32).wrapping_mul(2_654_435_761);
            match i % 4 {
                0 => {}
                1 => {
                    black.pixels[i] = 0xff00_0000 | (v & 0xff_ffff);
                    white.pixels[i] = black.pixels[i];
                }
                _ => {
                    black.pixels[i] = 0xff00_0000 | (v & 0x7f_7f7f);
                    white.pixels[i] = black.pixels[i] | 0x80_8080 | (v >> 8 & 0x10_1010);
                }
            }
        }
        let whole = coverage_rgba(&black, &white);
        let mut cols = vec![0u8; whole.len()];
        for x in (0..w).step_by(4) {
            coverage_rgba_columns(&black, &white, &mut cols, x, x + 4);
        }
        assert_eq!(cols, whole);
    }
}
