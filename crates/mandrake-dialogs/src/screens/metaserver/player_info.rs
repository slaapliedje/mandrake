use std::sync::Arc;

use mandrake_common::FourCC;
use mandrake_session::metaserver::{PlayerInfoModal, PlayerInfoReply};
use mandrake_session::{MetaserverAction, Text};
use mandrake_view::interface_bitmap::InterfaceArt;

use super::{INAS, INMS, INMS_PAIR, MetaserverFrame, NEPI, format_profile_url};
use crate::core::{Dialog, DialogStack, dialog_flags};
use crate::resources::Resources;
use crate::screens::net_player::split_colors;

pub const STAT: FourCC = FourCC(*b"stat");
const INST: FourCC = FourCC(*b"inst");

pub const OK: i16 = 1;
pub const CANCEL: i16 = 2;
pub const NAME: i16 = 3;
pub const LOGIN: i16 = 4;
pub const ORDER: i16 = 5;
pub const CITY_LABEL: i16 = 6;
pub const CITY: i16 = 7;
pub const STATE_LABEL: i16 = 8;
pub const STATE: i16 = 9;
pub const COUNTRY_LABEL: i16 = 10;
pub const COUNTRY: i16 = 11;
pub const QUOTE_LABEL: i16 = 12;
pub const QUOTE: i16 = 13;
pub const ORDER_SCORES: i16 = 14;
pub const CATEGORIES: i16 = 15;
pub const RANK: i16 = 16;
pub const POINTS: i16 = 17;
pub const POINTS_BAR: i16 = 18;
pub const WINS: i16 = 19;
pub const WINS_BAR: i16 = 20;
pub const DMG_INFLICTED: i16 = 21;
pub const DMG_INFLICTED_BAR: i16 = 22;
pub const DMG_RECEIVED: i16 = 23;
pub const DMG_RECEIVED_BAR: i16 = 24;
pub const AVATAR: i16 = 25;
pub const RANK_BADGE: i16 = 26;
pub const GAMES: i16 = 27;
pub const TOP_RANKED: i16 = 28;

const ICON_SEQUENCE: i32 = 0;
const RANK_SEQUENCE: i32 = 2;
const SPECIAL_MAX_RANK: u16 = 800;
const PROFILE_FIELD_MAX: usize = 63;
const QUOTE_MAX: usize = 255;
const CATEGORY_STRIDE: usize = 18;

pub struct PlayerInfoScreen {
    nepi: Option<Arc<InterfaceArt>>,
    categories: Vec<Vec<u8>>,
    loaded_info: Option<Box<PlayerInfoReply>>,
    show_order_scores: bool,
    selected_category: usize,
    is_self: bool,
    last_edit: [Vec<u8>; 4],
    fields_seeded: bool,
}

impl PlayerInfoScreen {
    pub fn open(
        data: &PlayerInfoModal,
        res: &mut Resources,
        stack: &mut DialogStack,
    ) -> Option<Self> {
        Self::open_with_flags(data, dialog_flags::MODAL, res, stack)
    }

    pub fn open_centered(
        data: &PlayerInfoModal,
        res: &mut Resources,
        stack: &mut DialogStack,
    ) -> Option<Self> {
        Self::open_with_flags(
            data,
            dialog_flags::MODAL | dialog_flags::CENTERED,
            res,
            stack,
        )
    }

    fn open_with_flags(
        data: &PlayerInfoModal,
        flags: u16,
        res: &mut Resources,
        stack: &mut DialogStack,
    ) -> Option<Self> {
        let def = res.dialog(STAT)?;
        let nepi = res.art_beside(NEPI, INMS_PAIR);
        let mut categories = res.string_list_beside(INAS, INMS_PAIR);
        if categories.is_empty() {
            categories = vec![b"Total".to_vec()];
        }
        let mut dialog = Dialog::new(&def, STAT, flags, res);
        dialog.set_background(res.art(INST), 0);
        dialog.set_default_item(OK);
        dialog.set_cancel_item(CANCEL);

        for id in [CITY, STATE, COUNTRY] {
            if let Some((_, edit)) = dialog.control_mut(id).and_then(|c| c.edit_mut()) {
                edit.set_max_length(PROFILE_FIELD_MAX);
            }
        }
        if let Some((item, edit)) = dialog.control_mut(QUOTE).and_then(|c| c.edit_mut()) {
            edit.set_multiline(item, true);
            edit.set_max_length(QUOTE_MAX);
        }

        if let Some(list) = dialog.list_mut(CATEGORIES) {
            list.clear();
            for (idx, cat) in categories.iter().enumerate() {
                list.add_row(cat, idx as i32, true);
            }
            let sel = data
                .selected_category
                .min(categories.len().saturating_sub(1));
            list.select(sel);
        }

        let mut screen = Self {
            nepi,
            categories,
            loaded_info: None,
            show_order_scores: data.show_order_scores,
            selected_category: data.selected_category,
            is_self: data.is_self,
            last_edit: [
                data.city.0.clone(),
                data.state.0.clone(),
                data.country.0.clone(),
                data.quote.0.clone(),
            ],
            fields_seeded: false,
        };
        screen.apply_editability(&mut dialog, data.is_self);
        screen.sync(data, &mut dialog);
        if data.is_self {
            dialog.set_focus(CITY);
        }
        stack.push(dialog);
        Some(screen)
    }

    fn apply_editability(&self, dialog: &mut Dialog, is_self: bool) {
        for id in [CITY, STATE, COUNTRY, QUOTE] {
            dialog.set_enabled(id, is_self);
        }
        dialog.set_visible_if(CANCEL, is_self);
    }

    fn sync(&mut self, data: &PlayerInfoModal, dialog: &mut Dialog) {
        if self.is_self != data.is_self {
            self.is_self = data.is_self;
            self.apply_editability(dialog, data.is_self);
        }

        let info_changed = self.loaded_info != data.info;
        let view_changed = info_changed
            || self.show_order_scores != data.show_order_scores
            || self.selected_category != data.selected_category;

        if info_changed {
            self.loaded_info = data.info.clone();
            if !self.fields_seeded || !data.is_self {
                let fields = if let Some(info) = &data.info {
                    [
                        if data.city.0.is_empty() {
                            info.strings[3].clone()
                        } else {
                            data.city.0.clone()
                        },
                        if data.state.0.is_empty() {
                            info.strings[4].clone()
                        } else {
                            data.state.0.clone()
                        },
                        if data.country.0.is_empty() {
                            info.strings[5].clone()
                        } else {
                            data.country.0.clone()
                        },
                        if data.quote.0.is_empty() {
                            info.strings[6].clone()
                        } else {
                            data.quote.0.clone()
                        },
                    ]
                } else {
                    [
                        data.city.0.clone(),
                        data.state.0.clone(),
                        data.country.0.clone(),
                        data.quote.0.clone(),
                    ]
                };
                for (id, value) in [CITY, STATE, COUNTRY, QUOTE].into_iter().zip(&fields) {
                    dialog.set_edit_text(id, value);
                }
                self.last_edit = fields;
                if data.info.is_some() {
                    self.fields_seeded = true;
                }
            }
        }

        if view_changed {
            self.show_order_scores = data.show_order_scores;
            self.selected_category = data.selected_category;
            dialog.set_checked(ORDER_SCORES, data.show_order_scores);
            if let Some(list) = dialog.list_mut(CATEGORIES) {
                let sel = data
                    .selected_category
                    .min(self.categories.len().saturating_sub(1));
                list.select(sel);
            }
            self.refresh_display(data, dialog);
        } else if data.loading && self.loaded_info.is_none() {
            dialog.set_static_text(NAME, b"Name: Loading...");
        }
    }

    fn refresh_display(&self, data: &PlayerInfoModal, dialog: &mut Dialog) {
        let Some(info) = data.info.as_deref() else {
            dialog.set_static_text(NAME, b"Name: Loading...");
            dialog.set_static_text(LOGIN, b"Login:");
            dialog.set_static_text(ORDER, b"Order:");
            dialog.set_enabled_if(ORDER_SCORES, false);
            dialog.set_static_text(RANK, b"Rank: ---");
            dialog.set_static_text(GAMES, b"Games: ---");
            dialog.set_static_text(TOP_RANKED, b"Top Ranked:");
            dialog.set_static_text(POINTS, b"Points: 0");
            dialog.set_static_text(WINS, b"Wins: 0/0");
            dialog.set_static_text(DMG_INFLICTED, b"Damage Inflicted: 0");
            dialog.set_static_text(DMG_RECEIVED, b"Damage Received: 0");
            for id in [POINTS_BAR, WINS_BAR, DMG_INFLICTED_BAR, DMG_RECEIVED_BAR] {
                if let Some((item, bar)) = dialog.control_mut(id).and_then(|c| c.stat_bar_mut()) {
                    bar.set_values(item, 0, -1);
                }
            }
            return;
        };

        let name = labeled(b"Name: ", &info.strings[0]);
        let login = labeled(b"Login: ", &info.strings[1]);
        let order = labeled(b"Order: ", &info.strings[2]);
        dialog.set_static_text(NAME, &name);
        dialog.set_static_text(LOGIN, &login);
        dialog.set_static_text(ORDER, &order);
        dialog.set_enabled_if(ORDER_SCORES, info.order_id != 0);

        if let Some((item, bmp)) = dialog.control_mut(AVATAR).and_then(|c| c.bitmap_mut()) {
            bmp.set_art(
                item,
                self.nepi.clone(),
                ICON_SEQUENCE,
                i32::from(info.icon_index),
            );
            bmp.set_replacement_colors(item, Some(split_colors(info.colors)));
            bmp.set_drawing_flags(item, 0, 0);
        }
        if let Some((item, bmp)) = dialog.control_mut(RANK_BADGE).and_then(|c| c.bitmap_mut()) {
            if let Some(frame) = rank_frame(self.nepi.as_ref(), info.caste_icon) {
                bmp.set_art(item, self.nepi.clone(), RANK_SEQUENCE, frame);
            } else {
                bmp.set_art(item, None, RANK_SEQUENCE, 0);
            }
            bmp.set_replacement_colors(item, None);
            bmp.set_drawing_flags(item, 0, 0);
        }

        let cat = data.selected_category % CATEGORY_STRIDE;
        let idx = if data.show_order_scores {
            CATEGORY_STRIDE + cat
        } else {
            cat
        };
        let score = info.scores[idx];
        let rank_info = info.ranks[idx];
        let total_pool = if data.show_order_scores {
            info.totals[1]
        } else {
            info.totals[0]
        };

        let rank_text = if score.numerical_rank > 0 && total_pool > 0 {
            format!("Rank: {}/{}", score.numerical_rank, total_pool).into_bytes()
        } else if score.numerical_rank > 0 {
            format!("Rank: {}", score.numerical_rank).into_bytes()
        } else {
            b"Rank: Unranked".to_vec()
        };
        dialog.set_static_text(RANK, &rank_text);

        let games_text = format!("Games: {}", score.games_played).into_bytes();
        dialog.set_static_text(GAMES, &games_text);

        let top_name = until_nul(&rank_info.name);
        let top_text = labeled(b"Top Ranked: ", top_name);
        dialog.set_static_text(TOP_RANKED, &top_text);

        let points_text = format!("Points: {}", score.points).into_bytes();
        dialog.set_static_text(POINTS, &points_text);
        let wins_text = format!("Wins: {}/{}", score.wins, score.games_played).into_bytes();
        dialog.set_static_text(WINS, &wins_text);
        let dmg_inf_text = format!("Damage Inflicted: {}", score.damage_inflicted).into_bytes();
        dialog.set_static_text(DMG_INFLICTED, &dmg_inf_text);
        let dmg_rec_text = format!("Damage Received: {}", score.damage_received).into_bytes();
        dialog.set_static_text(DMG_RECEIVED, &dmg_rec_text);

        let v = &rank_info.values;
        let (pts_frac, pts_avg) = bar_metrics(
            i32::from(score.points),
            v[0].max(i32::from(score.highest_points)).max(100),
            if v[1] > 0 { v[1] } else { 50 },
        );
        let (wins_frac, wins_avg) = bar_metrics(
            i32::from(score.wins),
            v[2].max(i32::from(score.games_played)).max(1),
            if v[3] > 0 {
                v[3]
            } else {
                (i32::from(score.games_played) / 2).max(1)
            },
        );
        let dmg_scale = score
            .damage_inflicted
            .max(score.damage_received)
            .max(v[4])
            .max(v[6])
            .max(1);
        let (inf_frac, inf_avg) = bar_metrics(
            score.damage_inflicted,
            v[4].max(dmg_scale),
            if v[5] > 0 { v[5] } else { dmg_scale / 2 },
        );
        let (rec_frac, rec_avg) = bar_metrics(
            score.damage_received,
            v[6].max(dmg_scale),
            if v[7] > 0 { v[7] } else { dmg_scale / 2 },
        );

        for (id, frac, avg) in [
            (POINTS_BAR, pts_frac, pts_avg),
            (WINS_BAR, wins_frac, wins_avg),
            (DMG_INFLICTED_BAR, inf_frac, inf_avg),
            (DMG_RECEIVED_BAR, rec_frac, rec_avg),
        ] {
            if let Some((item, bar)) = dialog.control_mut(id).and_then(|c| c.stat_bar_mut()) {
                bar.set_values(item, frac, avg);
            }
        }
    }

    pub fn frame(&mut self, data: &PlayerInfoModal, frame: &mut MetaserverFrame<'_>) {
        let Some(dialog) = frame.stack.find_mut(STAT) else {
            return;
        };
        self.sync(data, dialog);

        if data.is_self {
            let current = [
                dialog.edit_text_slice(CITY).to_vec(),
                dialog.edit_text_slice(STATE).to_vec(),
                dialog.edit_text_slice(COUNTRY).to_vec(),
                dialog.edit_text_slice(QUOTE).to_vec(),
            ];
            if current != self.last_edit {
                self.last_edit = current.clone();
                frame
                    .out
                    .metaserver_actions
                    .push(MetaserverAction::EditProfile {
                        city: Text(current[0].clone()),
                        state: Text(current[1].clone()),
                        country: Text(current[2].clone()),
                        quote: Text(current[3].clone()),
                    });
            }
        }

        if let Some(cat) = dialog
            .selected_list_value(CATEGORIES)
            .and_then(|v| usize::try_from(v).ok())
            && cat != self.selected_category
        {
            self.selected_category = cat;
            frame
                .out
                .metaserver_actions
                .push(MetaserverAction::SelectScoreCategory(cat));
            self.refresh_display(data, dialog);
        }

        let hits: Vec<i16> = frame
            .hits
            .iter()
            .filter(|h| h.dialog == STAT)
            .map(|h| h.item)
            .collect();
        for item in hits {
            match item {
                OK => {
                    if data.is_self && data.dirty {
                        frame
                            .out
                            .metaserver_actions
                            .push(MetaserverAction::SaveProfile);
                    }
                    frame.out.metaserver_actions.push(MetaserverAction::Cancel);
                }
                CANCEL => {
                    frame.out.metaserver_actions.push(MetaserverAction::Cancel);
                }
                ORDER_SCORES => {
                    frame
                        .out
                        .metaserver_actions
                        .push(MetaserverAction::ToggleOrderScores);
                }
                NAME | LOGIN | AVATAR => {
                    let template = frame.res.string_line(INMS, 166);
                    if let Some(url) = format_profile_url(template, data.player_id) {
                        frame.out.clicked_urls.push(Text(url));
                    }
                }
                _ => {}
            }
        }
    }
}

fn rank_frame(nepi: Option<&Arc<InterfaceArt>>, caste_icon: u16) -> Option<i32> {
    if (caste_icon as i16) < 0 {
        return None;
    }
    let Some(art) = nepi else {
        return Some(i32::from(caste_icon));
    };
    let count = art.frames(RANK_SEQUENCE) * art.views(RANK_SEQUENCE).max(1);
    if count <= 0 {
        return None;
    }
    if caste_icon == SPECIAL_MAX_RANK {
        Some(count - 1)
    } else {
        Some(i32::from(caste_icon) % count)
    }
}

fn labeled(prefix: &[u8], value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(prefix.len() + value.len());
    out.extend_from_slice(prefix);
    out.extend_from_slice(value);
    out
}

fn until_nul(bytes: &[u8]) -> &[u8] {
    &bytes[..bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len())]
}

fn bar_metrics(value: i32, max_val: i32, avg_val: i32) -> (i16, i16) {
    let denom = max_val.max(1);
    let frac = ((i64::from(value.max(0)) * 256) / i64::from(denom)).clamp(0, 256) as i16;
    let avg = ((i64::from(avg_val.max(0)) * 256) / i64::from(denom)).clamp(0, 256) as i16;
    (frac, avg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_metrics_clamp_to_256() {
        assert_eq!(bar_metrics(50, 100, 25), (128, 64));
        assert_eq!(bar_metrics(500, 100, 50), (256, 128));
        assert_eq!(bar_metrics(-10, 0, -5), (0, 0));
    }

    #[test]
    fn rank_frame_rejects_negative_caste_icon() {
        assert_eq!(rank_frame(None, 0xffff), None);
        assert_eq!(rank_frame(None, 0x8000), None);
        assert_eq!(rank_frame(None, 0), Some(0));
        assert_eq!(rank_frame(None, SPECIAL_MAX_RANK), Some(800));
    }
}
