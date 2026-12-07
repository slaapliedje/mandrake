use std::sync::Arc;

use mandrake_common::FourCC;
use mandrake_session::net::{DEFAULT_PORT, JoinFailure, NetNotice, NetPlayer, NetScreen};
use mandrake_session::{Action, Screen, Text};
use mandrake_tag::Rect;
use mandrake_tag::font::{RgbColor, text_flags};
use mandrake_view::interface_bitmap::InterfaceArt;

use super::modals::close_if_top;
use super::{
    DIBA, PARCHMENT_HEADER_INK, PARCHMENT_INK, PARCHMENT_SELECT_BG, TEXT_COLOR,
    decode_art_frame_rgba, open_panel, style_static_colored,
};
use crate::controls::button::button_flags;
use crate::controls::edit::edit_flags;
use crate::controls::list::list_flags;
use crate::core::{Dialog, DialogStack, dialog_flags, format_one};
use crate::resources::Resources;
use crate::screens::net_join::LanList;
use crate::screens::net_player::{Appearance, split_colors};
use crate::screens::{OpenScreen, ScreenFrame};

pub const MUTI: FourCC = FourCC(*b"muti");
pub const TOBA: FourCC = FourCC(*b"toba");
pub const LANN: FourCC = FourCC(*b"lann");
pub const OKDI: FourCC = FourCC(*b"okdi");
pub const PROG: FourCC = FourCC(*b"prog");
pub const PRDB: FourCC = FourCC(*b"prdb");
pub const PRDN: FourCC = FourCC(*b"prdn");

const BG_ART: FourCC = FourCC(*b"inmu");
const TITLE_ART: FourCC = FourCC(*b"inmt");
const TOP_BAR_ART: FourCC = FourCC(*b"inmv");
const LAN_ART: FourCC = FourCC(*b"inmm");
const JTAB_ART: FourCC = FourCC(*b"JTab");
const OKDI_BG: FourCC = FourCC(*b"IOKx");
const OKDI_BTN_ART: FourCC = FourCC(*b"IOKB");
const PRDN_BG: FourCC = FourCC(*b"innb");
const FLAG_ART: FourCC = FourCC(*b"MFla");
const FLAG_MASK_ART: FourCC = FourCC(*b"MFlM");
const WHEEL_ART_1: FourCC = FourCC(*b"MIO1");
const WHEEL_ART_2: FourCC = FourCC(*b"MIO2");
const WHEEL_BLIP_ART: FourCC = FourCC(*b"cosb");
const SLIDER_BLIP_ART: FourCC = FourCC(*b"cosc");
const NEPI_ART: FourCC = FourCC(*b"nepi");
const LOBBY_BG: FourCC = FourCC(*b"JBG1");

const STLI_MULT: FourCC = FourCC(*b"mult");
const STLI_INMN: FourCC = FourCC(*b"inmn");
const STLI_INNS: FourCC = FourCC(*b"inns");

pub const TOBA_PLAYMYTH: i16 = 1;
pub const TOBA_TCPIP: i16 = 2;
pub const TOBA_EXIT: i16 = 3;

pub const LANN_GAMES_LABEL: i16 = 1;
pub const LANN_HOST: i16 = 2;
pub const LANN_JOIN: i16 = 3;
pub const LANN_NICK_LABEL: i16 = 21;
pub const LANN_NICK_EDIT: i16 = 22;
pub const LANN_TEAM_LABEL: i16 = 23;
pub const LANN_TEAM_EDIT: i16 = 24;
pub const LANN_PRIMARY_LABEL: i16 = 25;
pub const LANN_SECONDARY_LABEL: i16 = 26;
pub const LANN_DECAL_LABEL: i16 = 27;
pub const LANN_IP_LABEL: i16 = 28;
pub const LANN_IP_EDIT: i16 = 29;
pub const LANN_FLAG: i16 = 30;
pub const LANN_JOIN_IP: i16 = 31;
pub const LANN_LAN_LIST: i16 = 888;
pub const LANN_PRIMARY: i16 = 1000;
pub const LANN_SECONDARY: i16 = 2000;
pub const LANN_DECAL: i16 = 4000;

pub const OKDI_OK: i16 = 1;
pub const OKDI_TITLE: i16 = 3;
pub const OKDI_MESSAGE: i16 = 4;

pub const PROG_CANCEL: i16 = 1;
pub const PROG_TEXT: i16 = 2;
pub const PROG_BAR: i16 = 3;

const PRDB_TEXT: i16 = 1;
const PRDB_CANCEL: i16 = 2;
const PRDB_BAR: i16 = 3;

const MULT_NICKNAME: usize = 11;
const MULT_TEAM: usize = 12;
const MULT_PRIMARY: usize = 13;
const MULT_SECONDARY: usize = 14;
const MULT_DECAL: usize = 15;
const MULT_GAMES: usize = 17;
const MULT_HOST: usize = 18;
const MULT_JOIN: usize = 19;
const MULT_JOIN_BY_IP: usize = 20;
const MULT_IP_LABEL: usize = 21;

const INMN_WAITING_FOR: usize = 4;
const INMN_WAITING_OTHERS: usize = 5;
const INMN_HOST_LOST: usize = 20;
const INMN_GAME_NAME: usize = 24;
const INMN_CREATE_FAILED: usize = 26;

const INNS_ATTEMPTING: usize = 0;
const INNS_CANCELLED: usize = 1;
const INNS_TIMED_OUT: usize = 2;
const INNS_UNABLE: usize = 3;

const JOINING_BOX_MS: u64 = 1000;
const JOIN_WAIT_MS: u64 = 30_000;
const TEXT_MAX: usize = 31;

const DARK_BOX_TEXT: RgbColor = TEXT_COLOR;
const DARK_BOX_SELECT_BG: RgbColor = PARCHMENT_SELECT_BG;

fn mult_line(res: &mut Resources, index: usize, fallback: &[u8]) -> Vec<u8> {
    let line = res.raw_string_line(STLI_MULT, index);
    if line.is_empty() {
        fallback.to_vec()
    } else {
        line.to_vec()
    }
}

fn style_m3_button_seq(
    dialog: &mut Dialog,
    item_id: i16,
    art: Option<Arc<InterfaceArt>>,
    sequence: i32,
    font_slot: usize,
    color: RgbColor,
    res: &Resources,
) {
    let family = res.m3_font(font_slot).cloned();
    if let Some((item, button)) = dialog.control_mut(item_id).and_then(|c| c.button_mut()) {
        button.set_flags(button_flags::TOP_LEFT | button_flags::NO_SHADOW);
        button.set_shape(item, art, sequence);
        button.set_text_color(item, color);
        button.set_font(item, family);
    }
}

pub(crate) fn style_m3_edit(
    dialog: &mut Dialog,
    item_id: i16,
    font_slot: usize,
    color: RgbColor,
    max_len: usize,
    res: &Resources,
) {
    let family = res.m3_font(font_slot).cloned();
    if let Some((item, edit)) = dialog.control_mut(item_id).and_then(|c| c.edit_mut()) {
        edit.set_font(item, family);
        edit.set_color(item, color);
        edit.set_flag(item, edit_flags::NO_BOX, true);
        edit.set_flag(item, edit_flags::FOCUS_RING, false);
        edit.set_max_length(max_len);
    }
}

pub(crate) fn open_okdi(
    title: &[u8],
    message: &[u8],
    res: &mut Resources,
    stack: &mut DialogStack,
) -> Option<FourCC> {
    if let Some(mut dialog) = open_panel(
        OKDI,
        Some(OKDI_BG),
        dialog_flags::MODAL | dialog_flags::TRANSPARENT | dialog_flags::CENTERED,
        res,
    ) {
        let art = res.art(OKDI_BTN_ART);
        style_m3_button_seq(&mut dialog, OKDI_OK, art, 0, 3, PARCHMENT_HEADER_INK, res);
        dialog.set_static_text(OKDI_TITLE, title);
        dialog.set_static_text(OKDI_MESSAGE, message);
        style_static_colored(
            &mut dialog,
            OKDI_TITLE,
            4,
            PARCHMENT_HEADER_INK,
            Some(text_flags::CENTER | text_flags::COLOR_CODES),
            res,
        );
        style_static_colored(
            &mut dialog,
            OKDI_MESSAGE,
            3,
            PARCHMENT_INK,
            Some(
                text_flags::CENTER
                    | text_flags::MIDDLE
                    | text_flags::WRAP
                    | text_flags::COLOR_CODES,
            ),
            res,
        );
        dialog.set_default_item(OKDI_OK);
        dialog.set_cancel_item(OKDI_OK);
        stack.push(dialog);
        return Some(OKDI);
    }
    let mut dialog = open_panel(
        PRDN,
        Some(PRDN_BG),
        dialog_flags::MODAL | dialog_flags::CENTERED,
        res,
    )?;
    dialog.set_static_text(PRDB_TEXT, message);
    dialog.set_button_caption(PRDB_CANCEL, b"OK");
    dialog.set_default_item(PRDB_CANCEL);
    dialog.set_cancel_item(PRDB_CANCEL);
    stack.push(dialog);
    Some(PRDN)
}

pub(crate) fn open_progress_modal(
    message: &[u8],
    with_bar: bool,
    cancellable: bool,
    res: &mut Resources,
    stack: &mut DialogStack,
) -> Option<(FourCC, i16, i16, i16)> {
    if let Some(mut dialog) = open_panel(
        PROG,
        Some(OKDI_BG),
        dialog_flags::MODAL | dialog_flags::TRANSPARENT | dialog_flags::CENTERED,
        res,
    ) {
        let art = res.art(OKDI_BTN_ART);
        style_m3_button_seq(
            &mut dialog,
            PROG_CANCEL,
            art,
            0,
            3,
            PARCHMENT_HEADER_INK,
            res,
        );
        dialog.set_static_text(PROG_TEXT, message);
        style_static_colored(
            &mut dialog,
            PROG_TEXT,
            3,
            PARCHMENT_INK,
            Some(
                text_flags::CENTER
                    | text_flags::MIDDLE
                    | text_flags::WRAP
                    | text_flags::COLOR_CODES,
            ),
            res,
        );
        dialog.set_visible(PROG_BAR, with_bar);
        dialog.set_visible(PROG_CANCEL, cancellable);
        dialog.set_enabled(PROG_CANCEL, cancellable);
        if cancellable {
            dialog.set_cancel_item(PROG_CANCEL);
        }
        stack.push(dialog);
        return Some((PROG, PROG_TEXT, PROG_BAR, PROG_CANCEL));
    }
    let id = if with_bar { PRDB } else { PRDN };
    let mut dialog = open_panel(
        id,
        Some(PRDN_BG),
        dialog_flags::MODAL | dialog_flags::CENTERED,
        res,
    )?;
    dialog.set_static_text(PRDB_TEXT, message);
    dialog.set_visible(PRDB_CANCEL, cancellable);
    dialog.set_enabled(PRDB_CANCEL, cancellable);
    if cancellable {
        dialog.set_cancel_item(PRDB_CANCEL);
    }
    stack.push(dialog);
    Some((id, PRDB_TEXT, PRDB_BAR, PRDB_CANCEL))
}

pub(crate) fn update_progress_modal(
    stack: &mut DialogStack,
    dialog_id: FourCC,
    text_id: i16,
    bar_id: i16,
    text: Option<&[u8]>,
    fraction: Option<i16>,
) {
    let Some(dialog) = stack.find_mut(dialog_id) else {
        return;
    };
    if let Some(line) = text {
        dialog.set_static_text(text_id, line);
    }
    if let Some(frac) = fraction
        && let Some((item, bar)) = dialog.control_mut(bar_id).and_then(|c| c.progress_mut())
    {
        bar.set_fraction(item, frac.clamp(0, 0x100));
    }
}

fn compose_flag_rgba(
    colors: [[u16; 4]; 2],
    icon: i16,
    flag: Option<&InterfaceArt>,
    mask: Option<&InterfaceArt>,
    nepi: Option<&InterfaceArt>,
) -> Option<(u32, u32, Vec<u8>)> {
    let flag = flag?;
    let (bm, _) = flag.bitmap(0, 0, 0)?;
    let (w, h, mut rgba) = decode_art_frame_rgba(flag, bm)?;
    let mask_rgba = mask.and_then(|m| {
        let (mb, _) = m.bitmap(0, 0, 0)?;
        decode_art_frame_rgba(m, mb)
    });
    let primary = [
        (colors[0][0] >> 8) as u32,
        (colors[0][1] >> 8) as u32,
        (colors[0][2] >> 8) as u32,
    ];
    let secondary = [
        (colors[1][0] >> 8) as u32,
        (colors[1][1] >> 8) as u32,
        (colors[1][2] >> 8) as u32,
    ];
    let primary = if primary == [0, 0, 0] {
        [180, 48, 36]
    } else {
        primary
    };
    let secondary = if secondary == [0, 0, 0] {
        [220, 195, 110]
    } else {
        secondary
    };
    let total = (w as usize) * (h as usize);
    for i in 0..total {
        let off = i * 4;
        if rgba[off + 3] == 0 {
            continue;
        }
        let shade = u32::from(rgba[off]);
        let use_secondary = mask_rgba.as_ref().is_some_and(|(mw, mh, mpx)| {
            *mw == w && *mh == h && mpx[off + 3] > 0 && mpx[off] > 127
        });
        let tint = if use_secondary { secondary } else { primary };
        rgba[off] = ((tint[0] * shade + 127) / 255) as u8;
        rgba[off + 1] = ((tint[1] * shade + 127) / 255) as u8;
        rgba[off + 2] = ((tint[2] * shade + 127) / 255) as u8;
    }

    if let Some(nepi) = nepi
        && let Some((ib, _)) = nepi.bitmap(0, -1, i32::from(icon))
        && ib.width > 0
        && ib.height > 0
    {
        let palette = nepi.coll.palette_of_colors(&colors);
        let scale = 4i32;
        let iw = ib.width * scale;
        let ih = ib.height * scale;
        let x0 = (w as i32 - iw) / 2;
        let y0 = (h as i32 - ih) / 2;
        for sy in 0..ib.height {
            for sx in 0..ib.width {
                let Some((idx, _)) = ib.pixels[(sy * ib.width + sx) as usize] else {
                    continue;
                };
                let c = palette
                    .get(usize::from(idx))
                    .copied()
                    .unwrap_or([0, 0, 0, 255]);
                if c[3] == 0 {
                    continue;
                }
                for dy in 0..scale {
                    let y = y0 + sy * scale + dy;
                    if !(0..h as i32).contains(&y) {
                        continue;
                    }
                    for dx in 0..scale {
                        let x = x0 + sx * scale + dx;
                        if !(0..w as i32).contains(&x) {
                            continue;
                        }
                        let off = ((y as usize) * (w as usize) + (x as usize)) * 4;
                        if rgba[off + 3] == 0 {
                            continue;
                        }
                        rgba[off] = c[0];
                        rgba[off + 1] = c[1];
                        rgba[off + 2] = c[2];
                    }
                }
            }
        }
    }
    Some((w, h, rgba))
}

fn update_flag_preview(
    dialog: &mut Dialog,
    colors: [[u16; 4]; 2],
    icon: i16,
    flag: Option<&InterfaceArt>,
    mask: Option<&InterfaceArt>,
    nepi: Option<&InterfaceArt>,
) {
    if let Some((w, h, rgba)) = compose_flag_rgba(colors, icon, flag, mask, nepi)
        && let Some((item, bmp)) = dialog.control_mut(LANN_FLAG).and_then(|c| c.bitmap_mut())
    {
        bmp.set_rgba(item, w, h, rgba);
    }
}

fn read_appearance(dialog: &Dialog) -> Appearance {
    Appearance::read_dialog(
        dialog,
        LANN_NICK_EDIT,
        LANN_TEAM_EDIT,
        LANN_DECAL,
        LANN_PRIMARY,
        LANN_SECONDARY,
    )
}

fn build_toba(res: &mut Resources) -> Option<Dialog> {
    let mut dialog = open_panel(TOBA, Some(TOP_BAR_ART), dialog_flags::TRANSPARENT, res)?;
    let art = res.art(TOP_BAR_ART);
    style_m3_button_seq(
        &mut dialog,
        TOBA_PLAYMYTH,
        art.clone(),
        1,
        3,
        PARCHMENT_HEADER_INK,
        res,
    );
    style_m3_button_seq(
        &mut dialog,
        TOBA_TCPIP,
        art.clone(),
        4,
        4,
        PARCHMENT_HEADER_INK,
        res,
    );
    style_m3_button_seq(&mut dialog, TOBA_EXIT, art, 7, 4, PARCHMENT_HEADER_INK, res);
    dialog.set_enabled(TOBA_PLAYMYTH, false);
    dialog.set_enabled(TOBA_TCPIP, true);
    dialog.set_enabled(TOBA_EXIT, true);
    dialog.set_cancel_item(TOBA_EXIT);
    Some(dialog)
}

struct LannArt {
    flag: Option<Arc<InterfaceArt>>,
    mask: Option<Arc<InterfaceArt>>,
    nepi: Option<Arc<InterfaceArt>>,
}

fn build_lann(
    player: &NetPlayer,
    address: &[u8],
    res: &mut Resources,
) -> Option<(Dialog, LannArt)> {
    let mut dialog = open_panel(LANN, None, dialog_flags::TRANSPARENT, res)?;
    let lan_art = res.art(LAN_ART);
    if let Some(art) = lan_art.clone() {
        dialog.set_background_direct(Some(art), 1);
    }

    // Override static/button strings explicitly from stli mult because patch updates shifted indices.
    let games_label = mult_line(res, MULT_GAMES, b"Games On The Network:");
    let host_label = mult_line(res, MULT_HOST, b"Host Game");
    let join_label = mult_line(res, MULT_JOIN, b"Join Game");
    let join_ip_label = mult_line(res, MULT_JOIN_BY_IP, b"Join By IP");
    let ip_label = mult_line(res, MULT_IP_LABEL, b"IP Address To Join");
    let nick_label = mult_line(res, MULT_NICKNAME, b"Nickname:");
    let team_label = mult_line(res, MULT_TEAM, b"Team Name:");
    let primary_label = mult_line(res, MULT_PRIMARY, b"Primary Color");
    let secondary_label = mult_line(res, MULT_SECONDARY, b"Secondary Color");
    let decal_label = mult_line(res, MULT_DECAL, b"Personal Decal:");

    for (id, text, flags) in [
        (
            LANN_GAMES_LABEL,
            games_label.as_slice(),
            text_flags::COLOR_CODES,
        ),
        (
            LANN_NICK_LABEL,
            nick_label.as_slice(),
            text_flags::COLOR_CODES,
        ),
        (
            LANN_TEAM_LABEL,
            team_label.as_slice(),
            text_flags::COLOR_CODES,
        ),
        (
            LANN_PRIMARY_LABEL,
            primary_label.as_slice(),
            text_flags::CENTER | text_flags::COLOR_CODES,
        ),
        (
            LANN_SECONDARY_LABEL,
            secondary_label.as_slice(),
            text_flags::CENTER | text_flags::COLOR_CODES,
        ),
        (
            LANN_DECAL_LABEL,
            decal_label.as_slice(),
            text_flags::COLOR_CODES,
        ),
        (LANN_IP_LABEL, ip_label.as_slice(), text_flags::COLOR_CODES),
    ] {
        dialog.set_static_text(id, text);
        style_static_colored(&mut dialog, id, 3, PARCHMENT_HEADER_INK, Some(flags), res);
    }

    style_m3_button_seq(
        &mut dialog,
        LANN_HOST,
        lan_art.clone(),
        8,
        4,
        PARCHMENT_HEADER_INK,
        res,
    );
    dialog.set_button_caption(LANN_HOST, &host_label);
    style_m3_button_seq(
        &mut dialog,
        LANN_JOIN,
        lan_art,
        10,
        4,
        PARCHMENT_HEADER_INK,
        res,
    );
    dialog.set_button_caption(LANN_JOIN, &join_label);

    dialog.add_control(
        FourCC(*b"butt"),
        LANN_JOIN_IP,
        Rect::new(626, 555, 671, 720),
        &join_ip_label,
        res,
    );
    let jtab = res.art(JTAB_ART);
    style_m3_button_seq(&mut dialog, LANN_JOIN_IP, jtab, 0, 3, TEXT_COLOR, res);

    style_m3_edit(&mut dialog, LANN_NICK_EDIT, 3, DARK_BOX_TEXT, TEXT_MAX, res);
    style_m3_edit(&mut dialog, LANN_TEAM_EDIT, 3, DARK_BOX_TEXT, TEXT_MAX, res);
    style_m3_edit(&mut dialog, LANN_IP_EDIT, 3, PARCHMENT_INK, 128, res);
    if let Some((item, edit)) = dialog.control_mut(LANN_IP_EDIT).and_then(|c| c.edit_mut()) {
        edit.set_flag(item, edit_flags::NO_BOX, false);
        edit.set_color(item, DARK_BOX_TEXT);
    }

    let shown = Appearance::of(player);
    dialog.set_edit_text(LANN_NICK_EDIT, &shown.name);
    dialog.set_edit_text(LANN_TEAM_EDIT, &shown.team);
    dialog.set_edit_text(LANN_IP_EDIT, address);

    let colors = split_colors(shown.colors);
    let wheel1 = res.art(WHEEL_ART_1);
    let wheel2 = res.art(WHEEL_ART_2);
    let wheel_blip = res.art(WHEEL_BLIP_ART);
    let slider_blip = res.art(SLIDER_BLIP_ART);
    for (id, color, overlay) in [
        (LANN_PRIMARY, colors[0], wheel1),
        (LANN_SECONDARY, colors[1], wheel2),
    ] {
        if let Some((item, picker)) = dialog.control_mut(id).and_then(|c| c.color_picker_mut()) {
            picker.set_m3_layout(item, overlay, wheel_blip.clone(), slider_blip.clone());
            picker.set_color(item, color);
        }
    }

    let nepi = res.art(NEPI_ART);
    if let Some((item, decal)) = dialog
        .control_mut(LANN_DECAL)
        .and_then(|c| c.icon_popup_mut())
    {
        decal.set_information(item, nepi.clone(), 0, 3, shown.icon as i16, 2);
        decal.set_columns(item, 16);
        decal.set_colors(item, colors);
    }

    let flag_art = res.art(FLAG_ART);
    let mask_art = res.art(FLAG_MASK_ART);
    update_flag_preview(
        &mut dialog,
        colors,
        shown.icon as i16,
        flag_art.as_deref(),
        mask_art.as_deref(),
        nepi.as_deref(),
    );

    if let Some(list) = dialog.list_mut(LANN_LAN_LIST) {
        list.set_flag(list_flags::FRAME, false);
        list.set_flag(list_flags::FOCUS_RING, false);
        list.set_flag(list_flags::TILED_TRACK, false);
        list.set_font(res.m3_font(3).cloned());
        list.set_row_colors(
            DARK_BOX_TEXT,
            [0x8000, 0x7400, 0x5800],
            DARK_BOX_SELECT_BG,
            PARCHMENT_INK,
        );
        list.set_double_click_item(LANN_JOIN);
    }

    dialog.set_default_item(LANN_JOIN_IP);
    Some((
        dialog,
        LannArt {
            flag: flag_art,
            mask: mask_art,
            nepi,
        },
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ModalKind {
    Joining,
    Error(Vec<u8>),
}

#[derive(Debug, Clone)]
enum PendingAction {
    Host,
    JoinLan(Text),
    JoinIp(Text),
    ExitToMenu,
}

pub fn open(
    screen: &NetScreen<'_>,
    res: &mut Resources,
    stack: &mut DialogStack,
) -> Option<Box<dyn OpenScreen>> {
    if let NetScreen::Notice(notice) = *screen {
        return open_notice(notice, res, stack);
    }
    if matches!(screen, NetScreen::EndBarrier { .. }) {
        return open_end_barrier(screen, res, stack);
    }
    let player = match screen {
        NetScreen::Player(p) => (*p).clone(),
        _ => NetPlayer::default(),
    };
    let address = match screen {
        NetScreen::HostOrJoin(h) => h.address.0.clone(),
        NetScreen::Joining(j) => j.address.0.clone(),
        _ => Vec::new(),
    };
    let port = match screen {
        NetScreen::HostOrJoin(h) if h.port != 0 => h.port,
        _ => DEFAULT_PORT,
    };

    if let Some(diba) = open_panel(DIBA, Some(BG_ART), 0, res) {
        stack.push(diba);
    }
    if let Some(muti) = open_panel(MUTI, Some(TITLE_ART), dialog_flags::TRANSPARENT, res) {
        stack.push(muti);
    }
    if let Some(toba) = build_toba(res) {
        stack.push(toba);
    }
    let (lann, lann_art) = build_lann(&player, &address, res)?;
    let sent = read_appearance(&lann);
    stack.push(lann);

    let default_game_name = {
        let s = res.string_line(STLI_INMN, INMN_GAME_NAME);
        if s.is_empty() {
            b"Stinky Thrall Feet".to_vec()
        } else {
            s.to_vec()
        }
    };

    Some(Box::new(NetSetupScreen {
        sent,
        synced_player: matches!(screen, NetScreen::Player(_)),
        synced_address: !address.is_empty(),
        port,
        default_game_name,
        flag_art: lann_art.flag,
        mask_art: lann_art.mask,
        nepi: lann_art.nepi,
        lan: LanList::default(),
        modal: None,
        modal_dialog: None,
        modal_text_id: PROG_TEXT,
        modal_bar_id: PROG_BAR,
        modal_cancel_id: PROG_CANCEL,
        joining_since: None,
        pending: None,
        appearance_dirty_in_hoj: false,
    }))
}

struct NetSetupScreen {
    sent: Appearance,
    synced_player: bool,
    synced_address: bool,
    port: u16,
    default_game_name: Vec<u8>,
    flag_art: Option<Arc<InterfaceArt>>,
    mask_art: Option<Arc<InterfaceArt>>,
    nepi: Option<Arc<InterfaceArt>>,
    lan: LanList,
    modal: Option<ModalKind>,
    modal_dialog: Option<FourCC>,
    modal_text_id: i16,
    modal_bar_id: i16,
    modal_cancel_id: i16,
    joining_since: Option<u64>,
    pending: Option<PendingAction>,
    appearance_dirty_in_hoj: bool,
}

fn failure_message(
    screen: &NetScreen<'_>,
    joining_ms: u64,
    res: &mut Resources,
) -> Option<ModalKind> {
    match screen {
        NetScreen::Joining(_) => (joining_ms >= JOINING_BOX_MS).then_some(ModalKind::Joining),
        NetScreen::HostOrJoin(h) => h.host_failed.as_ref().map(|reason| {
            ModalKind::Error(format_one(
                res.string_line(STLI_INMN, INMN_CREATE_FAILED),
                &reason.0,
            ))
        }),
        NetScreen::JoinFailed(f) => Some(ModalKind::Error(match &f.reason {
            JoinFailure::Denied(reason) => reason.0.clone(),
            JoinFailure::TimedOut | JoinFailure::HostLost => {
                res.string_line(STLI_INNS, INNS_TIMED_OUT).to_vec()
            }
            JoinFailure::Cancelled => res.string_line(STLI_INNS, INNS_CANCELLED).to_vec(),
            JoinFailure::Unreachable(err) => format_one(
                res.string_line(STLI_INNS, INNS_UNABLE),
                err.to_string().as_bytes(),
            ),
            JoinFailure::InProgress => format_one(res.string_line(STLI_INNS, INNS_UNABLE), b"0"),
            JoinFailure::InvalidGame => f.text.0.clone(),
        })),
        _ => None,
    }
}

impl NetSetupScreen {
    fn close_modal(&mut self, stack: &mut DialogStack) {
        if let Some(id) = self.modal_dialog.take() {
            close_if_top(stack, id);
        }
        self.modal = None;
    }

    fn sync_modal(
        &mut self,
        net: &NetScreen<'_>,
        joining_ms: u64,
        frame: &mut ScreenFrame<'_>,
    ) -> bool {
        let wanted = failure_message(net, joining_ms, frame.res);
        if wanted != self.modal {
            self.close_modal(frame.stack);
            match &wanted {
                Some(ModalKind::Joining) => {
                    let msg = frame.res.string_line(STLI_INNS, INNS_ATTEMPTING).to_vec();
                    let msg = if msg.is_empty() {
                        b"Attempting to join game...".to_vec()
                    } else {
                        msg
                    };
                    if let Some((id, text_id, bar_id, cancel_id)) =
                        open_progress_modal(&msg, true, true, frame.res, frame.stack)
                    {
                        self.modal_dialog = Some(id);
                        self.modal_text_id = text_id;
                        self.modal_bar_id = bar_id;
                        self.modal_cancel_id = cancel_id;
                    }
                }
                Some(ModalKind::Error(msg)) => {
                    if let Some(id) = open_okdi(b"MULTIPLAY", msg, frame.res, frame.stack) {
                        self.modal_dialog = Some(id);
                    }
                }
                None => {}
            }
            self.modal = wanted;
        }
        let Some(modal) = &self.modal else {
            return false;
        };
        let Some(dlg_id) = self.modal_dialog else {
            return false;
        };
        match modal {
            ModalKind::Joining => {
                let frac = i16::try_from(joining_ms * 0x100 / JOIN_WAIT_MS)
                    .unwrap_or(0x100)
                    .min(0x100);
                update_progress_modal(
                    frame.stack,
                    dlg_id,
                    self.modal_text_id,
                    self.modal_bar_id,
                    None,
                    Some(frac),
                );
                if frame
                    .hits
                    .iter()
                    .any(|h| h.dialog == dlg_id && h.item == self.modal_cancel_id)
                {
                    frame.out.actions.push(Action::Cancel);
                }
            }
            ModalKind::Error(_) => {
                let ok_item = if dlg_id == OKDI { OKDI_OK } else { PRDB_CANCEL };
                if frame
                    .hits
                    .iter()
                    .any(|h| h.dialog == dlg_id && h.item == ok_item)
                {
                    frame.out.actions.push(Action::Ok);
                }
            }
        }
        true
    }

    fn dispatch_action_for_hoj(&mut self, action: PendingAction, out: &mut Vec<Action>) {
        match action {
            PendingAction::Host => out.push(Action::HostGame {
                name: Text(self.default_game_name.clone()),
                password: Text::default(),
                port: self.port,
            }),
            PendingAction::JoinLan(address) => out.push(Action::JoinLanGame { address }),
            PendingAction::JoinIp(address) => out.push(Action::JoinByAddress {
                address,
                password: Text::default(),
            }),
            PendingAction::ExitToMenu => {}
        }
    }

    fn update_buttons(&self, dialog: &mut Dialog, idle: bool) {
        let has_lan = dialog.selected_list_value(LANN_LAN_LIST).is_some();
        let has_ip = !dialog.edit_text_slice(LANN_IP_EDIT).is_empty();
        dialog.set_enabled_if(LANN_HOST, idle);
        dialog.set_enabled_if(LANN_JOIN, idle && (has_lan || has_ip));
        dialog.set_enabled_if(LANN_JOIN_IP, idle && has_ip);
    }
}

impl OpenScreen for NetSetupScreen {
    fn frame(&mut self, screen: &Screen<'_>, frame: &mut ScreenFrame<'_>) {
        let Screen::Net(net) = screen else {
            return;
        };

        if let NetScreen::Player(p) = net
            && !self.synced_player
        {
            self.synced_player = true;
            if let Some(lann) = frame.stack.find_mut(LANN) {
                let shown = Appearance::of(p);
                lann.set_edit_text(LANN_NICK_EDIT, &shown.name);
                lann.set_edit_text(LANN_TEAM_EDIT, &shown.team);
                let colors = split_colors(shown.colors);
                for (id, color) in [(LANN_PRIMARY, colors[0]), (LANN_SECONDARY, colors[1])] {
                    if let Some((item, picker)) =
                        lann.control_mut(id).and_then(|c| c.color_picker_mut())
                    {
                        picker.set_color(item, color);
                    }
                }
                if let Some((item, decal)) = lann
                    .control_mut(LANN_DECAL)
                    .and_then(|c| c.icon_popup_mut())
                {
                    decal.set_value(item, shown.icon as i16);
                    decal.set_colors(item, colors);
                }
                update_flag_preview(
                    lann,
                    colors,
                    shown.icon as i16,
                    self.flag_art.as_deref(),
                    self.mask_art.as_deref(),
                    self.nepi.as_deref(),
                );
                self.sent = read_appearance(lann);
            }
        }

        if let NetScreen::HostOrJoin(h) = net {
            if h.port != 0 {
                self.port = h.port;
            }
            if !self.synced_address && !h.address.0.is_empty() {
                self.synced_address = true;
                if let Some(lann) = frame.stack.find_mut(LANN)
                    && lann.edit_text_slice(LANN_IP_EDIT).is_empty()
                {
                    lann.set_edit_text(LANN_IP_EDIT, &h.address.0);
                }
            }
        }

        if !matches!(net, NetScreen::HostOrJoin(_)) {
            self.lan.close();
        }

        let now = frame.input.now_ms;
        let joining_ms = match net {
            NetScreen::Joining(_) => now.saturating_sub(*self.joining_since.get_or_insert(now)),
            _ => {
                self.joining_since = None;
                0
            }
        };

        if self.sync_modal(net, joining_ms, frame) {
            return;
        }

        // Handle pending multi-step transitions cleanly across Player <-> HostOrJoin.
        if let Some(pending) = self.pending.clone() {
            match (net, pending) {
                (NetScreen::Player(_), PendingAction::ExitToMenu) => {
                    self.pending = None;
                    frame.out.actions.push(Action::Cancel);
                    return;
                }
                (NetScreen::Player(_), action) => {
                    if let Some(lann) = frame.stack.find(LANN) {
                        let now = read_appearance(lann);
                        if now != self.sent || self.appearance_dirty_in_hoj {
                            frame.out.actions.push(now.action());
                            self.sent = now;
                            self.appearance_dirty_in_hoj = false;
                        }
                    }
                    let _ = action;
                    frame.out.actions.push(Action::Ok);
                    return;
                }
                (NetScreen::Protocol(_), PendingAction::ExitToMenu) => {
                    self.pending = None;
                    frame.out.actions.push(Action::Cancel);
                    return;
                }
                (NetScreen::Protocol(_), _) => {
                    frame.out.actions.push(Action::Ok);
                    return;
                }
                (NetScreen::HostOrJoin(h), action) if !h.hosting && h.host_failed.is_none() => {
                    self.pending = None;
                    self.dispatch_action_for_hoj(action, &mut frame.out.actions);
                    return;
                }
                _ => {}
            }
        }

        // Sync appearance controls (live flag/decal recolor + SetNetPlayer when in Player state).
        if let Some(lann) = frame.stack.find_mut(LANN)
            && !self.sent.matches_dialog(
                lann,
                LANN_NICK_EDIT,
                LANN_TEAM_EDIT,
                LANN_DECAL,
                LANN_PRIMARY,
                LANN_SECONDARY,
            )
        {
            let now = read_appearance(lann);
            let colors = split_colors(now.colors);
            if let Some((item, decal)) = lann
                .control_mut(LANN_DECAL)
                .and_then(|c| c.icon_popup_mut())
            {
                decal.set_colors(item, colors);
            }
            update_flag_preview(
                lann,
                colors,
                now.icon as i16,
                self.flag_art.as_deref(),
                self.mask_art.as_deref(),
                self.nepi.as_deref(),
            );
            if matches!(net, NetScreen::Player(_)) {
                frame.out.actions.push(now.action());
                self.sent = now;
            } else {
                self.appearance_dirty_in_hoj = true;
            }
        }

        let target = match net {
            NetScreen::HostOrJoin(h) if !h.hosting => h.lan_broadcast,
            _ => None,
        };
        if let Some(lann) = frame.stack.find_mut(LANN) {
            self.lan.poll(
                target,
                frame.input.now_ms,
                lann,
                LANN_LAN_LIST,
                false,
                "M3 lann",
            );
        }

        let idle = match net {
            NetScreen::Player(_) | NetScreen::Protocol(_) => true,
            NetScreen::HostOrJoin(h) => !h.hosting && h.host_failed.is_none(),
            _ => false,
        };

        let hits: Vec<(FourCC, i16)> = frame.hits.iter().map(|h| (h.dialog, h.item)).collect();
        for (dlg, item) in hits {
            match (dlg, item) {
                (TOBA, TOBA_EXIT) => {
                    if matches!(net, NetScreen::HostOrJoin(_)) {
                        self.pending = Some(PendingAction::ExitToMenu);
                    }
                    frame.out.actions.push(Action::Cancel);
                    return;
                }
                (TOBA, TOBA_TCPIP) => {
                    if matches!(net, NetScreen::Player(_) | NetScreen::Protocol(_)) {
                        frame.out.actions.push(Action::Ok);
                    }
                }
                (LANN, LANN_HOST) if idle => {
                    self.trigger_net_op(net, PendingAction::Host, &mut frame.out.actions);
                    return;
                }
                (LANN, LANN_JOIN) if idle => {
                    let Some(lann) = frame.stack.find(LANN) else {
                        continue;
                    };
                    let lan = lann
                        .selected_list_value(LANN_LAN_LIST)
                        .and_then(|v| self.lan.address(v));
                    let ip = lann.edit_text_slice(LANN_IP_EDIT).to_vec();
                    let op = if let Some(addr) = lan {
                        Some(PendingAction::JoinLan(Text(addr.to_string().into_bytes())))
                    } else if !ip.is_empty() {
                        Some(PendingAction::JoinIp(Text(ip)))
                    } else {
                        None
                    };
                    if let Some(op) = op {
                        self.trigger_net_op(net, op, &mut frame.out.actions);
                        return;
                    }
                }
                (LANN, LANN_JOIN_IP) if idle => {
                    let ip = frame
                        .stack
                        .find(LANN)
                        .map(|d| d.edit_text_slice(LANN_IP_EDIT).to_vec())
                        .unwrap_or_default();
                    if !ip.is_empty() {
                        self.trigger_net_op(
                            net,
                            PendingAction::JoinIp(Text(ip)),
                            &mut frame.out.actions,
                        );
                        return;
                    }
                }
                _ => {}
            }
        }

        if let Some(lann) = frame.stack.find_mut(LANN) {
            self.update_buttons(lann, idle);
        }
    }
}

impl NetSetupScreen {
    fn trigger_net_op(&mut self, net: &NetScreen<'_>, op: PendingAction, out: &mut Vec<Action>) {
        match net {
            NetScreen::HostOrJoin(_) if !self.appearance_dirty_in_hoj => {
                self.dispatch_action_for_hoj(op, out);
            }
            NetScreen::HostOrJoin(_) => {
                self.pending = Some(op);
                out.push(Action::Cancel);
            }
            NetScreen::Player(_) | NetScreen::Protocol(_) => {
                self.pending = Some(op);
                out.push(Action::Ok);
            }
            _ => {}
        }
    }
}

fn open_notice(
    notice: NetNotice,
    res: &mut Resources,
    stack: &mut DialogStack,
) -> Option<Box<dyn OpenScreen>> {
    if let Some(diba) = open_panel(DIBA, Some(BG_ART), 0, res) {
        stack.push(diba);
    }
    let message = match notice {
        NetNotice::HostLost => {
            let line = res.string_line(STLI_INMN, INMN_HOST_LOST);
            if line.is_empty() {
                b"Myth has lost its connection to the person who hosted this game.".to_vec()
            } else {
                line.to_vec()
            }
        }
        NetNotice::LoadFailed => b"Failed to load map.".to_vec(),
    };
    let dialog_id = open_okdi(b"MULTIPLAY", &message, res, stack)?;
    Some(Box::new(NoticeScreen { dialog_id }))
}

struct NoticeScreen {
    dialog_id: FourCC,
}

impl OpenScreen for NoticeScreen {
    fn frame(&mut self, screen: &Screen<'_>, frame: &mut ScreenFrame<'_>) {
        if !matches!(screen, Screen::Net(NetScreen::Notice(_))) {
            return;
        }
        let ok_item = if self.dialog_id == OKDI {
            OKDI_OK
        } else {
            PRDB_CANCEL
        };
        if frame
            .hits
            .iter()
            .any(|h| h.dialog == self.dialog_id && h.item == ok_item)
        {
            frame.out.actions.push(Action::Ok);
        }
    }
}

fn barrier_text(waiting: Option<&Text>, res: &mut Resources) -> Vec<u8> {
    match waiting {
        Some(name) => {
            let fmt = res.string_line(STLI_INMN, INMN_WAITING_FOR);
            if fmt.is_empty() {
                let mut msg = b"Waiting for ".to_vec();
                msg.extend_from_slice(&name.0);
                msg.extend_from_slice(b"...");
                msg
            } else {
                format_one(fmt, &name.0)
            }
        }
        None => {
            let line = res.string_line(STLI_INMN, INMN_WAITING_OTHERS);
            if line.is_empty() {
                b"Waiting for the other players...".to_vec()
            } else {
                line.to_vec()
            }
        }
    }
}

fn open_end_barrier(
    screen: &NetScreen<'_>,
    res: &mut Resources,
    stack: &mut DialogStack,
) -> Option<Box<dyn OpenScreen>> {
    let NetScreen::EndBarrier { waiting } = *screen else {
        return None;
    };
    if let Some(diba) = open_panel(DIBA, Some(LOBBY_BG), 0, res) {
        stack.push(diba);
    }
    let msg = barrier_text(waiting, res);
    let (dialog_id, text_id, _bar_id, cancel_id) =
        open_progress_modal(&msg, false, true, res, stack)?;
    Some(Box::new(EndBarrierScreen {
        dialog_id,
        text_id,
        cancel_id,
        last_waiting: waiting.cloned(),
    }))
}

struct EndBarrierScreen {
    dialog_id: FourCC,
    text_id: i16,
    cancel_id: i16,
    last_waiting: Option<Text>,
}

impl OpenScreen for EndBarrierScreen {
    fn frame(&mut self, screen: &Screen<'_>, frame: &mut ScreenFrame<'_>) {
        let Screen::Net(NetScreen::EndBarrier { waiting }) = *screen else {
            return;
        };
        if self.last_waiting.as_ref() != waiting {
            self.last_waiting = waiting.cloned();
            let msg = barrier_text(waiting, frame.res);
            update_progress_modal(
                frame.stack,
                self.dialog_id,
                self.text_id,
                PROG_BAR,
                Some(&msg),
                None,
            );
        }
        if frame
            .hits
            .iter()
            .any(|h| h.dialog == self.dialog_id && h.item == self.cancel_id)
        {
            frame.out.actions.push(Action::Cancel);
        }
    }
}
