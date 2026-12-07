use mandrake_common::FourCC;
use mandrake_session::screen::UnitTrading;
use mandrake_session::{Action, Overlay, Screen};
use mandrake_tag::font::{STYLE_BOLD, STYLE_PLAIN, text_flags};

use super::TEXT_COLOR;
use crate::core::{Dialog, DialogStack, format_one};
use crate::resources::Resources;
use crate::screens::unit_trading::{CANCEL, OK, POINTS, RESET, ROWS, count_item};
use crate::screens::{OpenScreen, ScreenFrame};

pub const UNTR: FourCC = FourCC(*b"untr");
pub const UNT8: FourCC = FourCC(*b"unt8");
pub const UNT1: FourCC = FourCC(*b"unt1");

const BG_UNTR: FourCC = FourCC(*b"inut");
const BG_UNT8: FourCC = FourCC(*b"inuu");
const BG_UNT1: FourCC = FourCC(*b"inuv");
const STLI_INUT: FourCC = FourCC(*b"inut");

const FLAGS: u16 = 8;
const HEADS: std::ops::RangeInclusive<i16> = 4..=11;
const LEFT_HEADS: u32 = 0x990;
const FIRST_ROW: i16 = 12;

fn pick_variant(res: &Resources) -> (FourCC, FourCC) {
    if res.dialog(UNTR).is_some() {
        (UNTR, BG_UNTR)
    } else if res.dialog(UNT8).is_some() {
        (UNT8, BG_UNT8)
    } else {
        (UNT1, BG_UNT1)
    }
}

fn row_count_value(dialog: &Dialog, k: usize) -> i16 {
    dialog.arrow_value(count_item(k)) as i16
}

fn counts(dialog: &Dialog, rows: usize) -> Vec<i16> {
    (0..rows).map(|k| row_count_value(dialog, k)).collect()
}

fn counts_differ(dialog: &Dialog, rows: usize, sent: &[i16]) -> bool {
    sent.len() != rows || (0..rows).any(|k| row_count_value(dialog, k) != sent[k])
}

fn set_text(dialog: &mut Dialog, id: i16, text: &[u8], style: i16, flags: u32) {
    if let Some((item, t)) = dialog.control_mut(id).and_then(|c| c.static_text_mut()) {
        t.set_text(item, text);
        t.set_appearance(item, None, style, Some(TEXT_COLOR), Some(flags));
    }
}

fn set_arrows(dialog: &mut Dialog, k: usize, min: i32, max: i32, value: i32) {
    if let Some((item, a)) = dialog
        .control_mut(count_item(k))
        .and_then(|c| c.double_arrow_mut())
    {
        a.set_value(item, min, max, value);
    }
}

fn place(dialog: &mut Dialog, data: &UnitTrading, screen: (i32, i32)) {
    let b = dialog.bounds();
    dialog.move_to((screen.0 - b.width()) / 2, data.top);
}

pub fn open(
    data: &UnitTrading,
    screen_width: u32,
    res: &mut Resources,
    stack: &mut DialogStack,
) -> Option<Box<dyn OpenScreen>> {
    let (dialog_id, bg_id) = pick_variant(res);
    let def = res.dialog(dialog_id).or_else(|| res.dialog(UNTR))?;
    let mut dialog = Dialog::new(&def, dialog_id, FLAGS, res);
    let bg = res.art(bg_id).or_else(|| res.art(BG_UNTR));
    dialog.set_background(bg, 0);
    set_text(&mut dialog, POINTS, b"", STYLE_PLAIN, 0x24);
    for id in HEADS {
        let flags = if (LEFT_HEADS >> id) & 1 != 0 {
            text_flags::SHADOW
        } else {
            text_flags::SHADOW | text_flags::RIGHT
        };
        if let Some((item, t)) = dialog.control_mut(id).and_then(|c| c.static_text_mut()) {
            t.set_appearance(item, None, STYLE_BOLD, Some(TEXT_COLOR), Some(flags));
        }
    }
    let mut points = 0;
    for k in 0..ROWS {
        let base = FIRST_ROW + 4 * k as i16;
        // Keep the Cost column's hit box past the Count double-arrow arrows so clicks land on numb.
        if let Some(numb_right) = dialog.control(base + 3).map(|c| c.item.rect.right)
            && let Some(cost_ctrl) = dialog.control_mut(base + 1)
            && cost_ctrl.item.rect.left < numb_right + 1
        {
            cost_ctrl.item.rect.left = numb_right + 1;
        }
        match data.rows.get(k).filter(|r| r.adjustable) {
            Some(row) => {
                set_text(
                    &mut dialog,
                    base,
                    &row.name.0,
                    STYLE_PLAIN,
                    text_flags::SHADOW,
                );
                let range = format!("{}/{}", row.minimum, row.maximum);
                set_text(
                    &mut dialog,
                    base + 2,
                    range.as_bytes(),
                    STYLE_PLAIN,
                    text_flags::RIGHT,
                );
                let cost = row.cost.to_string();
                set_text(
                    &mut dialog,
                    base + 1,
                    cost.as_bytes(),
                    STYLE_PLAIN,
                    text_flags::CENTER,
                );
                points += i32::from(row.placed) * i32::from(row.cost);
            }
            None => {
                for id in base..base + 4 {
                    dialog.set_visible(id, false);
                }
            }
        }
    }
    for (k, row) in data.rows.iter().enumerate().take(ROWS) {
        set_arrows(
            &mut dialog,
            k,
            i32::from(row.minimum),
            i32::from(row.maximum),
            i32::from(row.placed),
        );
    }
    dialog.set_default_item(OK);
    dialog.set_cancel_item(CANCEL);
    let line = {
        let s = res.string_line(STLI_INUT, 0);
        if s.is_empty() {
            b"%d Points Remaining".to_vec()
        } else {
            s.to_vec()
        }
    };
    stack.push(dialog);
    let screen = M3UnitTradingScreen {
        dialog_id,
        points,
        sent: data.counts.clone(),
        line,
    };
    if let Some(dialog) = stack.find_mut(dialog_id) {
        place(dialog, data, (screen_width as i32, 0));
        screen.update(dialog, data);
    }
    Some(Box::new(screen))
}

struct M3UnitTradingScreen {
    dialog_id: FourCC,
    points: i32,
    sent: Vec<i16>,
    line: Vec<u8>,
}

impl M3UnitTradingScreen {
    fn update(&self, dialog: &mut Dialog, data: &UnitTrading) {
        let n = data.rows.len().min(ROWS);
        let now = counts(dialog, n);
        let mut left = self.points;
        if n > 0 {
            let spent: i32 = data
                .rows
                .iter()
                .zip(&now)
                .filter(|(r, _)| r.adjustable)
                .map(|(r, &c)| i32::from(c) * i32::from(r.cost))
                .sum();
            left = i32::from((self.points - spent) as i16);
            for (k, (row, &c)) in data.rows.iter().zip(&now).enumerate().take(n) {
                if !row.adjustable {
                    continue;
                }
                let max = if row.cost == 0 {
                    i32::from(row.maximum)
                } else {
                    (left / i32::from(row.cost) + i32::from(c)).min(i32::from(row.maximum))
                };
                set_arrows(dialog, k, -1, max, -1);
            }
        }
        let text = format_one(&self.line, left.to_string().as_bytes());
        if let Some((item, t)) = dialog.control_mut(POINTS).and_then(|c| c.static_text_mut()) {
            t.set_text(item, &text);
        }
    }
}

impl OpenScreen for M3UnitTradingScreen {
    fn frame(&mut self, screen: &Screen<'_>, frame: &mut ScreenFrame<'_>) {
        let Screen::Playing {
            overlay: Some(Overlay::UnitTrading(data)),
        } = screen
        else {
            return;
        };
        let Some(dialog) = frame.stack.find_mut(self.dialog_id) else {
            return;
        };
        let (w, h) = frame.input.size;
        place(dialog, data, (w as i32, h as i32));
        for hit in frame.hits.iter().filter(|h| h.dialog == self.dialog_id) {
            match hit.item {
                OK => frame.out.actions.push(Action::Ok),
                CANCEL => frame.out.actions.push(Action::Cancel),
                RESET => {
                    for (k, row) in data.rows.iter().enumerate().take(ROWS) {
                        set_arrows(
                            dialog,
                            k,
                            i32::from(row.minimum),
                            i32::from(row.maximum),
                            i32::from(row.placed),
                        );
                    }
                }
                _ => {}
            }
        }
        let n = data.rows.len().min(ROWS);
        if counts_differ(dialog, n, &self.sent) {
            self.update(dialog, data);
            let now = counts(dialog, n);
            self.sent = now.clone();
            let actions = &mut frame.out.actions;
            let at = actions
                .iter()
                .position(|a| *a == Action::Ok)
                .unwrap_or(actions.len());
            actions.insert(at, Action::SetTradeCounts(now));
        }
    }
}
