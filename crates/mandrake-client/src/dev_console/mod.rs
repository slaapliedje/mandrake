pub mod commands;
pub mod cvar;
pub(crate) mod host_common;
pub mod render;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;

use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{KeyCode, PhysicalKey};

use crate::clock::Instant;
use crate::controls::Modifiers;

pub use commands::{
    ConsoleStats, ConsoleStreamStats, DevConsoleHost, PluginInfo, PresetDumpData, SyncHealth,
    complete_input, execute_line, format_preset_dump, tokenize,
};
pub use cvar::{CvarBounds, CvarEntry, CvarMeta, CvarRegistry, CvarTomlKey, CvarValue};
pub use render::{ConsoleStatus, DevConsoleRenderer};

const MAX_LOG_ENTRIES: usize = 512;
const MAX_HISTORY_ENTRIES: usize = 128;
const MAX_INPUT_BYTES: usize = 512;
const PAGE_SCROLL_LINES: usize = 6;
const WHEEL_SCROLL_LINES: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsoleSeverity {
    Info,
    Echo,
    Warn,
    Error,
    Success,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleEntry {
    pub severity: ConsoleSeverity,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DevConsoleAction {
    Ignored,
    Consumed,
    Opened,
    Closed,
    Submit(String),
}

#[derive(Clone, Debug)]
pub struct DevConsoleKeyEvent<'a> {
    pub code: Option<KeyCode>,
    pub pressed: bool,
    pub repeat: bool,
    pub modifiers: Modifiers,
    pub text: Option<&'a str>,
}

impl<'a> DevConsoleKeyEvent<'a> {
    pub fn from_winit(event: &'a KeyEvent, modifiers: Modifiers) -> Self {
        let code = match event.physical_key {
            PhysicalKey::Code(c) => Some(c),
            PhysicalKey::Unidentified(_) => None,
        };
        Self {
            code,
            pressed: event.state == ElementState::Pressed,
            repeat: event.repeat,
            modifiers,
            text: event.text.as_deref(),
        }
    }
}

pub fn is_toggle_key(code: Option<KeyCode>, modifiers: Modifiers) -> bool {
    if modifiers.ctrl || modifiers.alt {
        return false;
    }
    match code {
        Some(KeyCode::F8) => !modifiers.shift,
        Some(KeyCode::Backquote) => modifiers.shift,
        _ => false,
    }
}

pub fn f8_bound_to_show_key_bindings(controls: &crate::controls::Controls) -> bool {
    controls
        .bindings(crate::controls::ControlAction::ShowKeyBindings)
        .iter()
        .any(|b| {
            b.key.name() == "F8" && !b.modifiers.ctrl && !b.modifiers.alt && !b.modifiers.shift
        })
}

#[derive(Clone, Debug)]
pub struct DevConsole {
    open: bool,
    entries: VecDeque<ConsoleEntry>,
    pub(crate) input: String,
    pub(crate) cursor: usize,
    history: VecDeque<String>,
    history_index: Option<usize>,
    saved_draft: String,
    scroll_offset: usize,
    revision: u64,
    pub registry: CvarRegistry,
}

impl Default for DevConsole {
    fn default() -> Self {
        Self::new()
    }
}

impl DevConsole {
    pub fn new() -> Self {
        let mut console = Self {
            open: false,
            entries: VecDeque::with_capacity(64),
            input: String::new(),
            cursor: 0,
            history: VecDeque::with_capacity(32),
            history_index: None,
            saved_draft: String::new(),
            scroll_offset: 0,
            revision: 1,
            registry: CvarRegistry::with_builtins(),
        };
        console.log(
            ConsoleSeverity::Info,
            "Mandrake Settings Console - type 'help' for commands, 'list' for cvars, Tab to complete."
                .to_owned(),
        );
        console
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self) {
        if !self.open {
            self.open = true;
            self.bump_revision();
        }
    }

    pub fn close(&mut self) {
        if self.open {
            self.open = false;
            self.bump_revision();
        }
    }

    pub fn toggle(&mut self) -> bool {
        self.open = !self.open;
        self.bump_revision();
        self.open
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn input_text(&self) -> &str {
        &self.input
    }

    pub fn cursor_pos(&self) -> usize {
        self.cursor
    }

    pub fn scroll_offset(&self) -> usize {
        self.scroll_offset
    }

    pub fn entries(&self) -> &VecDeque<ConsoleEntry> {
        &self.entries
    }

    pub fn history(&self) -> &VecDeque<String> {
        &self.history
    }

    pub fn log(&mut self, severity: ConsoleSeverity, text: String) {
        for line in text.lines() {
            if self.entries.len() >= MAX_LOG_ENTRIES {
                self.entries.pop_front();
            }
            self.entries.push_back(ConsoleEntry {
                severity,
                text: line.to_owned(),
            });
        }
        if text.is_empty() {
            if self.entries.len() >= MAX_LOG_ENTRIES {
                self.entries.pop_front();
            }
            self.entries.push_back(ConsoleEntry {
                severity,
                text: String::new(),
            });
        }
        self.scroll_offset = 0;
        self.bump_revision();
    }

    pub fn clear_output(&mut self) {
        self.entries.clear();
        self.scroll_offset = 0;
        self.bump_revision();
    }

    pub fn visible_entries(&self, max_rows: usize) -> Vec<&ConsoleEntry> {
        if max_rows == 0 || self.entries.is_empty() {
            return Vec::new();
        }
        let total = self.entries.len();
        let max_scroll = total.saturating_sub(max_rows);
        let offset = self.scroll_offset.min(max_scroll);
        let end = total.saturating_sub(offset);
        let start = end.saturating_sub(max_rows);
        self.entries.range(start..end).collect()
    }

    pub fn handle_mouse_wheel(&mut self, notches: i32) -> bool {
        if !self.open {
            return false;
        }
        if notches > 0 {
            self.scroll_up(notches as usize * WHEEL_SCROLL_LINES);
        } else if notches < 0 {
            self.scroll_down(notches.unsigned_abs() as usize * WHEEL_SCROLL_LINES);
        }
        true
    }

    pub fn handle_key(&mut self, ev: DevConsoleKeyEvent<'_>) -> DevConsoleAction {
        self.handle_key_with_context(ev, false, true)
    }

    pub fn handle_key_with_context(
        &mut self,
        ev: DevConsoleKeyEvent<'_>,
        text_input_active: bool,
        f8_can_open: bool,
    ) -> DevConsoleAction {
        if is_toggle_key(ev.code, ev.modifiers) {
            let allow_toggle = if self.open {
                true
            } else {
                match ev.code {
                    Some(KeyCode::Backquote) => !text_input_active,
                    Some(KeyCode::F8) => f8_can_open,
                    _ => false,
                }
            };
            if allow_toggle {
                if ev.pressed && !ev.repeat {
                    let opened = self.toggle();
                    return if opened {
                        DevConsoleAction::Opened
                    } else {
                        DevConsoleAction::Closed
                    };
                }
                return if self.open {
                    DevConsoleAction::Consumed
                } else {
                    DevConsoleAction::Ignored
                };
            }
        }

        if !self.open {
            return DevConsoleAction::Ignored;
        }

        if !ev.pressed {
            return DevConsoleAction::Consumed;
        }

        if ev.modifiers.ctrl && !ev.modifiers.alt {
            match ev.code {
                Some(KeyCode::KeyU) => {
                    self.delete_to_line_start();
                    return DevConsoleAction::Consumed;
                }
                Some(KeyCode::KeyK) => {
                    self.delete_to_line_end();
                    return DevConsoleAction::Consumed;
                }
                Some(KeyCode::KeyW) => {
                    self.delete_prev_word();
                    return DevConsoleAction::Consumed;
                }
                Some(KeyCode::KeyA) => {
                    self.move_home();
                    return DevConsoleAction::Consumed;
                }
                Some(KeyCode::KeyE) => {
                    self.move_end();
                    return DevConsoleAction::Consumed;
                }
                Some(KeyCode::KeyL) => {
                    self.clear_output();
                    return DevConsoleAction::Consumed;
                }
                _ => return DevConsoleAction::Consumed,
            }
        }

        match ev.code {
            Some(KeyCode::Escape) => {
                if !ev.repeat {
                    self.close();
                    return DevConsoleAction::Closed;
                }
                return DevConsoleAction::Consumed;
            }
            Some(KeyCode::Enter | KeyCode::NumpadEnter) => {
                let line = self.take_submitted_line();
                return DevConsoleAction::Submit(line);
            }
            Some(KeyCode::Tab) => {
                complete_input(self);
                return DevConsoleAction::Consumed;
            }
            Some(KeyCode::Backspace) => {
                self.backspace();
                return DevConsoleAction::Consumed;
            }
            Some(KeyCode::Delete) => {
                self.delete_char();
                return DevConsoleAction::Consumed;
            }
            Some(KeyCode::ArrowLeft) => {
                self.move_left();
                return DevConsoleAction::Consumed;
            }
            Some(KeyCode::ArrowRight) => {
                self.move_right();
                return DevConsoleAction::Consumed;
            }
            Some(KeyCode::Home) => {
                self.move_home();
                return DevConsoleAction::Consumed;
            }
            Some(KeyCode::End) => {
                self.move_end();
                return DevConsoleAction::Consumed;
            }
            Some(KeyCode::ArrowUp) => {
                self.history_prev();
                return DevConsoleAction::Consumed;
            }
            Some(KeyCode::ArrowDown) => {
                self.history_next();
                return DevConsoleAction::Consumed;
            }
            Some(KeyCode::PageUp) => {
                self.scroll_up(PAGE_SCROLL_LINES);
                return DevConsoleAction::Consumed;
            }
            Some(KeyCode::PageDown) => {
                self.scroll_down(PAGE_SCROLL_LINES);
                return DevConsoleAction::Consumed;
            }
            _ => {}
        }

        if !ev.modifiers.alt
            && let Some(text) = ev.text
        {
            self.insert_str(text);
        }

        DevConsoleAction::Consumed
    }

    pub fn execute(&mut self, line: &str, host: &mut dyn DevConsoleHost) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return;
        }
        self.log(ConsoleSeverity::Echo, format!("> {trimmed}"));
        self.push_history(trimmed);
        execute_line(self, trimmed, host);
    }

    pub fn set_input_for_test(&mut self, text: &str) {
        self.input = text.to_owned();
        self.cursor = self.input.len();
        self.bump_revision();
    }

    pub fn cursor_blink_visible(elapsed_ms: u64) -> bool {
        (elapsed_ms / 500).is_multiple_of(2)
    }

    fn take_submitted_line(&mut self) -> String {
        let line = std::mem::take(&mut self.input);
        self.cursor = 0;
        self.history_index = None;
        self.saved_draft.clear();
        self.scroll_offset = 0;
        self.bump_revision();
        line
    }

    fn push_history(&mut self, line: &str) {
        if self.history.back().is_some_and(|last| last == line) {
            return;
        }
        if self.history.len() >= MAX_HISTORY_ENTRIES {
            self.history.pop_front();
        }
        self.history.push_back(line.to_owned());
    }

    fn insert_str(&mut self, text: &str) {
        let mut changed = false;
        for ch in text.chars() {
            if ch.is_control() || !ch.is_ascii() {
                continue;
            }
            if self.input.len() + ch.len_utf8() > MAX_INPUT_BYTES {
                break;
            }
            self.input.insert(self.cursor, ch);
            self.cursor += ch.len_utf8();
            changed = true;
        }
        if changed {
            self.history_index = None;
            self.bump_revision();
        }
    }

    fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let prev = prev_char_boundary(&self.input, self.cursor);
        self.input.drain(prev..self.cursor);
        self.cursor = prev;
        self.history_index = None;
        self.bump_revision();
    }

    fn delete_char(&mut self) {
        if self.cursor >= self.input.len() {
            return;
        }
        let next = next_char_boundary(&self.input, self.cursor);
        self.input.drain(self.cursor..next);
        self.history_index = None;
        self.bump_revision();
    }

    fn delete_to_line_start(&mut self) {
        if self.cursor == 0 {
            return;
        }
        self.input.drain(..self.cursor);
        self.cursor = 0;
        self.history_index = None;
        self.bump_revision();
    }

    fn delete_to_line_end(&mut self) {
        if self.cursor >= self.input.len() {
            return;
        }
        self.input.truncate(self.cursor);
        self.history_index = None;
        self.bump_revision();
    }

    fn delete_prev_word(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let before = &self.input[..self.cursor];
        let trimmed_end = before.trim_end_matches(char::is_whitespace).len();
        let word_start = before[..trimmed_end]
            .rfind(char::is_whitespace)
            .map_or(0, |idx| idx + 1);
        self.input.drain(word_start..self.cursor);
        self.cursor = word_start;
        self.history_index = None;
        self.bump_revision();
    }

    fn move_left(&mut self) {
        if self.cursor > 0 {
            self.cursor = prev_char_boundary(&self.input, self.cursor);
            self.bump_revision();
        }
    }

    fn move_right(&mut self) {
        if self.cursor < self.input.len() {
            self.cursor = next_char_boundary(&self.input, self.cursor);
            self.bump_revision();
        }
    }

    fn move_home(&mut self) {
        if self.cursor != 0 {
            self.cursor = 0;
            self.bump_revision();
        }
    }

    fn move_end(&mut self) {
        if self.cursor != self.input.len() {
            self.cursor = self.input.len();
            self.bump_revision();
        }
    }

    fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let next_idx = match self.history_index {
            None => {
                self.saved_draft = self.input.clone();
                self.history.len() - 1
            }
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.history_index = Some(next_idx);
        self.input = self.history[next_idx].clone();
        self.cursor = self.input.len();
        self.bump_revision();
    }

    fn history_next(&mut self) {
        let Some(idx) = self.history_index else {
            return;
        };
        if idx + 1 < self.history.len() {
            let next_idx = idx + 1;
            self.history_index = Some(next_idx);
            self.input = self.history[next_idx].clone();
        } else {
            self.history_index = None;
            self.input = std::mem::take(&mut self.saved_draft);
        }
        self.cursor = self.input.len();
        self.bump_revision();
    }

    fn scroll_up(&mut self, lines: usize) {
        let max_scroll = self.entries.len().saturating_sub(1);
        let next = (self.scroll_offset + lines).min(max_scroll);
        if next != self.scroll_offset {
            self.scroll_offset = next;
            self.bump_revision();
        }
    }

    fn scroll_down(&mut self, lines: usize) {
        let next = self.scroll_offset.saturating_sub(lines);
        if next != self.scroll_offset {
            self.scroll_offset = next;
            self.bump_revision();
        }
    }
}

fn prev_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 {
        idx -= 1;
        if s.is_char_boundary(idx) {
            return idx;
        }
    }
    0
}

fn next_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx < s.len() {
        idx += 1;
        if s.is_char_boundary(idx) {
            return idx;
        }
    }
    s.len()
}

#[derive(Clone, Debug, Default)]
pub struct FrameTimingTracker {
    last: Option<Instant>,
    ema_ms: f32,
}

impl FrameTimingTracker {
    pub fn record(&mut self, now: Instant) {
        if let Some(prev) = self.last {
            let dt_ms = now.saturating_duration_since(prev).as_secs_f32() * 1000.0;
            if dt_ms > 0.0 && dt_ms < 5000.0 {
                if self.ema_ms <= 0.0 {
                    self.ema_ms = dt_ms;
                } else {
                    self.ema_ms = self.ema_ms * 0.9 + dt_ms * 0.1;
                }
            }
        }
        self.last = Some(now);
    }

    pub fn frame_ms(&self) -> f32 {
        self.ema_ms
    }

    pub fn fps(&self) -> f32 {
        if self.ema_ms > 0.0 {
            1000.0 / self.ema_ms
        } else {
            0.0
        }
    }
}
