use std::sync::Arc;

use mandrake_common::FourCC;
use mandrake_session::net::DEFAULT_PORT;
use mandrake_session::{
    FrameInput, FrameOutput, FrontEnd, MetaserverAction, MetaserverScreen, MetaserverSettings,
    Overlay, Screen, Text, UiEvent, UiKey,
};
use mandrake_tag::font::{self, Bitmap32, RgbColor};
use mandrake_tag::m3::M3JpegTag;
use mandrake_tag::{Rect, TagArchive};
use mandrake_view::interface_bitmap::{InterfaceArt, StoredBitmap};

use crate::canvas::CanvasFit;
use crate::core::{BlitBlend, CANVAS_BLACK, Dialog, DialogCanvasHost, DialogStack, dialog_flags};
use crate::resources::{self, Resources};
use crate::screens::metaserver::{MetaserverFrame, MetaserverFrameOutput};
use crate::screens::{OpenScreen, ScreenFrame, ScreenKind};
use crate::{InterfaceFilter, InterfacePicture, Layer, MenuCanvas};

pub mod briefing;
pub mod cutscene;
pub mod films;
pub mod lobby;
pub mod main_menu;
pub mod metaserver;
pub mod modals;
pub mod net;
pub mod new_game;
pub mod options;
pub mod overlays;
pub mod postgame;
pub mod saved_games;
pub mod unit_trading;

pub const CANVAS: (u32, u32) = (1600, 1200);
pub const TEXT_COLOR: RgbColor = [0xf7f7, 0xe9e9, 0xa7a7];
pub const PARCHMENT_INK: RgbColor = [0x1c00, 0x1000, 0x0400];
pub const PARCHMENT_HEADER_INK: RgbColor = [0x6500, 0x0f00, 0x0f00];
pub const PARCHMENT_DISABLED_INK: RgbColor = [0x6000, 0x4e00, 0x3800];
pub const PARCHMENT_SELECT_BG: RgbColor = [0xc200, 0xb000, 0x7400];
pub const PANEL_OPACITY: u8 = 224;
pub const VERSION_TEXT: &[u8] = b"|i1.3.1-mandrake|p";

pub const DIBA: FourCC = FourCC(*b"diba");

const CANVAS_TRANSPARENT: u32 = 0x0000_0000;

pub struct M3Dialogs {
    res: Resources,
    stack: DialogStack,
    kind: Option<ScreenKind>,
    open: Option<Box<dyn OpenScreen>>,
    metaserver: metaserver::M3MetaserverController,
    metaserver_settings: Option<MetaserverSettings>,
    metaserver_host_port: u16,
    metaserver_game_name: Text,
    pending_metaserver_actions: Vec<MetaserverAction>,
    pending_clicked_urls: Vec<Text>,
    backdrop: Option<briefing::BackdropState>,
    fade_to_black: Option<briefing::FadeHandle>,
    last_fade_bits: u32,
    last_opacity_sig: u64,
    host: DialogCanvasHost,
    prologue_scroll: Option<(Rect, f32, i32, bool)>,
    menu_filter: InterfaceFilter,
}

impl M3Dialogs {
    pub fn new(archive: TagArchive) -> Self {
        let archive = Arc::new(archive);
        let res = Resources::from_source(move |group, id| {
            let entry = archive.find_tag_by_id(group, id)?;
            archive.get_tag_data(entry).ok()
        });
        Self::with_resources(res)
    }

    pub fn with_resources(res: Resources) -> Self {
        Self {
            res,
            stack: DialogStack::m3(),
            kind: None,
            open: None,
            metaserver: metaserver::M3MetaserverController::new(),
            metaserver_settings: None,
            metaserver_host_port: DEFAULT_PORT,
            metaserver_game_name: Text::default(),
            pending_metaserver_actions: Vec::new(),
            pending_clicked_urls: Vec::new(),
            backdrop: None,
            fade_to_black: None,
            last_fade_bits: 0,
            last_opacity_sig: 0,
            host: DialogCanvasHost::new(CANVAS),
            prologue_scroll: None,
            menu_filter: InterfaceFilter::default(),
        }
    }

    pub fn set_metaserver_settings(&mut self, settings: Option<MetaserverSettings>) {
        self.metaserver_settings = settings;
    }

    pub fn set_metaserver_host_port(&mut self, port: u16) {
        self.metaserver_host_port = port;
    }

    pub fn set_metaserver_game_name(&mut self, name: Text) {
        self.metaserver_game_name = name;
    }

    pub fn drain_metaserver_actions(&mut self) -> Vec<MetaserverAction> {
        std::mem::take(&mut self.pending_metaserver_actions)
    }

    pub fn drain_clicked_urls(&mut self) -> Vec<Text> {
        std::mem::take(&mut self.pending_clicked_urls)
    }

    #[must_use]
    pub fn with_menu_filter(mut self, filter: InterfaceFilter) -> Self {
        self.menu_filter = filter;
        self
    }

    #[must_use]
    pub fn with_wall_clock(mut self, clock: resources::WallClockSource) -> Self {
        self.res.set_wall_clock(clock);
        self
    }

    pub fn stack(&self) -> &DialogStack {
        &self.stack
    }

    pub fn canvas(&self) -> &Bitmap32 {
        self.host.canvas_or_init(|| self.render_canvas())
    }

    pub fn canvas_size(&self) -> (u32, u32) {
        self.host.canvas_size()
    }

    pub fn revision(&self) -> u64 {
        self.host.revision()
    }

    pub fn menu_filter(&self) -> InterfaceFilter {
        self.menu_filter
    }

    pub fn reset(&mut self) {
        self.stack.clear();
        self.kind = None;
        self.open = None;
        self.metaserver.clear();
        self.pending_metaserver_actions.clear();
        self.pending_clicked_urls.clear();
        self.backdrop = None;
        self.fade_to_black = None;
        self.last_fade_bits = 0;
        self.last_opacity_sig = 0;
        self.prologue_scroll = None;
        self.host.reset();
    }

    pub fn fade_to_black(&self) -> f32 {
        self.fade_to_black
            .as_ref()
            .map_or(0.0, briefing::FadeHandle::get)
    }

    fn is_compact_overlay(kind: ScreenKind) -> bool {
        matches!(
            kind,
            ScreenKind::Playing | ScreenKind::Paused | ScreenKind::Hints | ScreenKind::UnitTrading
        )
    }

    const fn screen_group(kind: ScreenKind) -> ScreenKind {
        match kind {
            ScreenKind::NetPlayer | ScreenKind::NetJoin => ScreenKind::NetPlayer,
            ScreenKind::Lobby
            | ScreenKind::GameOptions
            | ScreenKind::NetPostgame
            | ScreenKind::MissingPlugins
            | ScreenKind::DownloadingPlugins
            | ScreenKind::LobbyFailed => ScreenKind::Lobby,
            other => other,
        }
    }

    pub fn picture(&mut self, size: (u32, u32)) -> InterfacePicture<'_> {
        self.host.set_window(size);
        let full_canvas =
            self.metaserver.is_active() || self.kind.is_some_and(|k| !Self::is_compact_overlay(k));
        if full_canvas {
            let canvas_size = self.host.canvas_size();
            if self.backdrop.is_some() {
                self.host.compose_static_blended(
                    canvas_size,
                    &self.stack,
                    CANVAS_TRANSPARENT,
                    BlitBlend::StraightAlpha,
                );
            } else {
                self.host.compose_static_blended(
                    canvas_size,
                    &self.stack,
                    CANVAS_BLACK,
                    BlitBlend::OpaqueDest,
                );
            }
            let prologue = self.stack.iter().find_map(|d| d.gpu_prologue());
            InterfacePicture::Menu(MenuCanvas {
                canvas: self.host.static_canvas(),
                revision: self.host.static_revision(),
                size: canvas_size,
                backdrop: self
                    .backdrop
                    .as_ref()
                    .map(briefing::BackdropState::gpu_layer),
                prologue: prologue.map(|(_, p)| p),
                scroll: self.prologue_scroll,
                fade_to_black: self.fade_to_black(),
            })
        } else {
            self.stack.place((size.0 as i32, size.1 as i32));
            InterfacePicture::Layers {
                layers: self.layers(),
                revision: self.host.revision(),
            }
        }
    }

    pub fn layers(&self) -> Vec<Layer<'_>> {
        if self.metaserver.is_active() {
            let fit = CanvasFit::new(self.host.window(), self.host.canvas_size());
            return vec![Layer {
                bitmap: self.canvas(),
                dst: [fit.origin.0, fit.origin.1, fit.size.0, fit.size.1],
            }];
        }
        match self.kind {
            Some(kind) if Self::is_compact_overlay(kind) => self
                .stack
                .iter()
                .map(|d| {
                    let b = d.bounds();
                    Layer {
                        bitmap: d.bitmap(),
                        dst: [b.left, b.top, b.width(), b.height()],
                    }
                })
                .collect(),
            Some(_) => {
                let fit = CanvasFit::new(self.host.window(), self.host.canvas_size());
                vec![Layer {
                    bitmap: self.canvas(),
                    dst: [fit.origin.0, fit.origin.1, fit.size.0, fit.size.1],
                }]
            }
            None => Vec::new(),
        }
    }

    fn render_canvas(&self) -> Bitmap32 {
        let canvas_size = self.host.canvas_size();
        let mut bitmap = if let Some(backdrop) = &self.backdrop {
            let mut b = backdrop.render_bitmap(canvas_size);
            for d in self.stack.iter() {
                crate::core::blit_alpha_opacity(&mut b, d.bounds(), d.bitmap(), d.opacity());
            }
            b
        } else {
            self.host
                .clone_or_compose_static(canvas_size, CANVAS_BLACK, |b| {
                    for d in self.stack.iter() {
                        crate::core::blit_alpha_opacity(b, d.bounds(), d.bitmap(), d.opacity());
                    }
                })
        };
        let now_tick = self.host.now_tick();
        for d in self.stack.iter() {
            d.draw_prologues(&self.res, now_tick, &mut bitmap);
        }
        let fade = self.fade_to_black().clamp(0.0, 1.0);
        if fade > 0.0 {
            let keep = ((1.0 - fade) * 256.0).round() as u32;
            for px in &mut bitmap.pixels {
                let a = *px & 0xff00_0000;
                let r = (((*px >> 16) & 0xff) * keep + 128) >> 8;
                let g = (((*px >> 8) & 0xff) * keep + 128) >> 8;
                let b = ((*px & 0xff) * keep + 128) >> 8;
                *px = a | (r << 16) | (g << 8) | b;
            }
        }
        bitmap
    }

    pub fn frame_metaserver(
        &mut self,
        metaserver: &MetaserverScreen<'_>,
        input: &FrameInput<'_>,
    ) -> MetaserverFrameOutput {
        let mut out = MetaserverFrameOutput::default();
        self.host.set_window(input.size);
        if self.open.is_some()
            || self.kind.is_some()
            || self.backdrop.is_some()
            || self.fade_to_black.is_some()
        {
            self.open = None;
            self.kind = None;
            self.backdrop = None;
            self.fade_to_black = None;
            self.last_fade_bits = 0;
            self.prologue_scroll = None;
        }
        let canvas_size = self.host.canvas_size();
        self.stack
            .place((canvas_size.0 as i32, canvas_size.1 as i32));
        if self
            .metaserver
            .ensure_open(metaserver, &mut self.res, &mut self.stack)
        {
            self.host.mark_dirty(true, true);
            self.stack
                .place((canvas_size.0 as i32, canvas_size.1 as i32));
        }
        let fit = CanvasFit::new(input.size, canvas_size);
        let mut hits = Vec::new();
        self.stack.set_shift_held(input.shift_held);
        for event in input.events {
            let event = match *event {
                UiEvent::PointerMoved { x, y } => {
                    let (cx, cy) = fit.to_canvas(x, y);
                    UiEvent::PointerMoved { x: cx, y: cy }
                }
                e => e,
            };
            self.stack.event(&event, &mut hits);
        }
        let (now_tick, ticks) = self.host.advance_tick(input.now_ms);
        self.stack.tick(ticks, now_tick, &mut hits);
        self.metaserver.frame(
            metaserver,
            &mut MetaserverFrame {
                stack: &mut self.stack,
                res: &mut self.res,
                input,
                now_tick,
                ticks,
                hits: &hits,
                host_port: self.metaserver_host_port,
                host_game_name: &self.metaserver_game_name,
                out: &mut out,
            },
        );
        let (any_dirty, static_dirty) = self.stack.redraw_with_static(&self.res, now_tick);
        let opacity_sig = self.stack.iter().fold(0u64, |acc, d| {
            let tag = u64::from(u32::from_be_bytes(d.id.0));
            acc.rotate_left(9) ^ (tag << 8) ^ u64::from(d.opacity())
        });
        let opacity_changed = opacity_sig != self.last_opacity_sig;
        if opacity_changed {
            self.last_opacity_sig = opacity_sig;
        }
        self.host.mark_dirty(
            any_dirty || opacity_changed,
            static_dirty || opacity_changed,
        );
        out
    }

    pub fn frame_with_metaserver(
        &mut self,
        screen: &Screen<'_>,
        metaserver: Option<&MetaserverScreen<'_>>,
        input: &FrameInput<'_>,
    ) -> MetaserverFrameOutput {
        if let Some(ms) = metaserver {
            return self.frame_metaserver(ms, input);
        }
        let base = self.frame(screen, input);
        MetaserverFrameOutput {
            actions: base.actions,
            metaserver_actions: self.drain_metaserver_actions(),
            sounds: base.sounds,
            clicked_urls: self.drain_clicked_urls(),
        }
    }
}

pub(crate) const MAX_IMAGE_DIM: usize = 4096;

impl FrontEnd for M3Dialogs {
    fn frame(&mut self, screen: &Screen<'_>, input: &FrameInput<'_>) -> FrameOutput {
        let mut out = FrameOutput::default();
        self.host.set_window(input.size);
        if self.metaserver.is_active() {
            self.metaserver.clear();
            self.stack.clear();
            self.kind = None;
            self.open = None;
            self.host.mark_dirty(true, true);
        }
        let kind = Self::screen_group(ScreenKind::of(screen));
        let compact_overlay = Self::is_compact_overlay(kind);
        let canvas_size = self.host.canvas_size();
        let screen_size = if compact_overlay {
            input.size
        } else {
            canvas_size
        };
        self.stack
            .place((screen_size.0 as i32, screen_size.1 as i32));
        if self.kind != Some(kind) {
            self.stack.clear();
            let (open, backdrop, fade) = open_screen(
                screen,
                input.size,
                self.metaserver_settings.as_ref(),
                &mut self.res,
                &mut self.stack,
            );
            self.open = open;
            self.backdrop = backdrop;
            self.fade_to_black = fade;
            self.last_fade_bits = self.fade_to_black().to_bits();
            self.kind = Some(kind);
            self.host.mark_dirty(true, true);
            self.stack
                .place((screen_size.0 as i32, screen_size.1 as i32));
        }
        if let Some(open) = &mut self.open {
            open.sync_metaserver_settings(
                self.metaserver_settings.as_ref(),
                &mut self.stack,
                &mut self.res,
            );
        }
        let fit = CanvasFit::new(input.size, canvas_size);
        let mut hits = Vec::new();
        self.stack.set_shift_held(input.shift_held);
        for event in input.events {
            let event = match *event {
                UiEvent::PointerMoved { x, y } if !compact_overlay => {
                    let (cx, cy) = fit.to_canvas(x, y);
                    UiEvent::PointerMoved { x: cx, y: cy }
                }
                e => e,
            };
            self.stack.event(&event, &mut hits);
        }
        let (now_tick, ticks) = self.host.advance_tick(input.now_ms);
        self.stack.tick(ticks, now_tick, &mut hits);
        if let Some(open) = &mut self.open {
            open.frame(
                screen,
                &mut ScreenFrame {
                    stack: &mut self.stack,
                    res: &mut self.res,
                    input,
                    now_tick,
                    ticks,
                    hits: &hits,
                    out: &mut out,
                },
            );
            open.drain_metaserver_actions(&mut self.pending_metaserver_actions);
            open.drain_clicked_urls(&mut self.pending_clicked_urls);
        }
        if let Some(backdrop) = &mut self.backdrop {
            backdrop.advance(input.now_ms);
            self.host.invalidate_canvas();
        }
        let fade_bits = self.fade_to_black().to_bits();
        if fade_bits != self.last_fade_bits {
            self.last_fade_bits = fade_bits;
            self.host.invalidate_canvas();
        }
        let (any_dirty, static_dirty) = self.stack.redraw_with_static(&self.res, now_tick);
        let opacity_sig = self.stack.iter().fold(0u64, |acc, d| {
            let tag = u64::from(u32::from_be_bytes(d.id.0));
            acc.rotate_left(9) ^ (tag << 8) ^ u64::from(d.opacity())
        });
        let opacity_changed = opacity_sig != self.last_opacity_sig;
        if opacity_changed {
            self.last_opacity_sig = opacity_sig;
        }
        self.host.mark_dirty(
            any_dirty || opacity_changed,
            static_dirty || opacity_changed,
        );
        self.prologue_scroll = DialogCanvasHost::prologue_scroll(&self.stack);
        out
    }
}

fn open_screen(
    screen: &Screen<'_>,
    window_size: (u32, u32),
    metaserver_settings: Option<&MetaserverSettings>,
    res: &mut Resources,
    stack: &mut DialogStack,
) -> (
    Option<Box<dyn OpenScreen>>,
    Option<briefing::BackdropState>,
    Option<briefing::FadeHandle>,
) {
    match *screen {
        Screen::MainMenu(data) => (main_menu::open(data, res, stack), None, None),
        Screen::NewGame(data)
        | Screen::Playing {
            overlay: Some(Overlay::NewGame(data)),
        } => (new_game::open(data, res, stack), None, None),
        Screen::Films(data) => (films::open(data, res, stack), None, None),
        Screen::SavedGames(data)
        | Screen::Playing {
            overlay: Some(Overlay::SavedGames(data)),
        } => (saved_games::open_load(data, res, stack), None, None),
        Screen::Playing {
            overlay: Some(Overlay::SaveGame(data)),
        } => (saved_games::open_save(data, res, stack), None, None),
        Screen::Briefing(data) => briefing::open_with_backdrop(data, res, stack),
        Screen::Cutscene(data) => cutscene::open_with_fade(data, res, stack),
        Screen::Postgame(data) => (postgame::open(data, res, stack), None, None),
        Screen::CampaignEnd(data) => (postgame::open_campaign_end(data, res, stack), None, None),
        Screen::FilmReport(data) => (postgame::open_film_report(data, res, stack), None, None),
        Screen::Playing {
            overlay: Some(Overlay::Paused(data)),
        } => (overlays::open_paused(data, res, stack), None, None),
        Screen::Playing {
            overlay: Some(Overlay::Hints(data)),
        } => (overlays::open_hints(data, res, stack), None, None),
        Screen::Playing {
            overlay: Some(Overlay::UnitTrading(data)),
        } => (
            unit_trading::open(data, window_size.0, res, stack),
            None,
            None,
        ),
        Screen::Restoring(data) => (overlays::open_restoring(data, res, stack), None, None),
        Screen::Net(
            ref n @ (mandrake_session::NetScreen::Player(_)
            | mandrake_session::NetScreen::Protocol(_)
            | mandrake_session::NetScreen::HostOrJoin(_)
            | mandrake_session::NetScreen::Joining(_)
            | mandrake_session::NetScreen::JoinFailed(_)
            | mandrake_session::NetScreen::EndBarrier { .. }
            | mandrake_session::NetScreen::Notice(_)),
        ) => (net::open(n, metaserver_settings, res, stack), None, None),
        Screen::Net(
            ref n @ (mandrake_session::NetScreen::Lobby(_)
            | mandrake_session::NetScreen::GameOptions(_)
            | mandrake_session::NetScreen::Postgame(..)
            | mandrake_session::NetScreen::MissingPlugins(..)
            | mandrake_session::NetScreen::Downloading(..)
            | mandrake_session::NetScreen::LobbyFailed(..)),
        ) => (lobby::open(n, res, stack), None, None),
        Screen::Playing { overlay: None } | Screen::Loading(_) | Screen::Quit => (None, None, None),
    }
}

pub(crate) fn open_panel(
    id: FourCC,
    bg_art: Option<FourCC>,
    flags: u16,
    res: &mut Resources,
) -> Option<Dialog> {
    let def = res.dialog(id)?;
    let mut dialog = Dialog::new(&def, id, flags | dialog_flags::NO_BACKGROUND, res);
    if let Some(art_id) = bg_art
        && let Some(art) = res.art(art_id)
    {
        dialog.set_background_direct(Some(art), 0);
    }
    Some(dialog)
}

pub(crate) fn open_parchment_panel(
    id: FourCC,
    bg_art: Option<FourCC>,
    flags: u16,
    res: &mut Resources,
) -> Option<Dialog> {
    let mut dialog = open_panel(id, bg_art, flags, res)?;
    dialog.set_opacity(PANEL_OPACITY);
    Some(dialog)
}

pub(crate) fn style_parchment_list(dialog: &mut Dialog, item_id: i16, res: &Resources) {
    if let Some(list) = dialog.list_mut(item_id) {
        list.set_flag(crate::controls::list::list_flags::FRAME, false);
        list.set_flag(crate::controls::list::list_flags::FOCUS_RING, false);
        list.set_flag(crate::controls::list::list_flags::TILED_TRACK, false);
        list.set_font(res.m3_font(3).cloned());
        list.set_row_colors(
            PARCHMENT_INK,
            PARCHMENT_DISABLED_INK,
            PARCHMENT_SELECT_BG,
            PARCHMENT_INK,
        );
        list.set_no_shadow(true);
    }
}

pub(crate) fn style_button(
    dialog: &mut Dialog,
    item_id: i16,
    art_id: FourCC,
    font_slot: usize,
    res: &mut Resources,
) {
    style_button_colored(dialog, item_id, art_id, font_slot, TEXT_COLOR, res);
}

pub(crate) fn style_button_colored(
    dialog: &mut Dialog,
    item_id: i16,
    art_id: FourCC,
    font_slot: usize,
    color: RgbColor,
    res: &mut Resources,
) {
    let art = res.art(art_id);
    let family = res.m3_font(font_slot).cloned();
    if let Some((item, button)) = dialog.control_mut(item_id).and_then(|c| c.button_mut()) {
        button.set_flags(
            crate::controls::button::button_flags::TOP_LEFT
                | crate::controls::button::button_flags::NO_SHADOW,
        );
        button.set_shape(item, art, 0);
        button.set_text_color(item, color);
        button.set_font(item, family);
    }
}

pub(crate) fn style_static(
    dialog: &mut Dialog,
    item_id: i16,
    font_slot: usize,
    flags: Option<u32>,
    res: &Resources,
) {
    style_static_colored(dialog, item_id, font_slot, TEXT_COLOR, flags, res);
}

pub(crate) fn style_static_colored(
    dialog: &mut Dialog,
    item_id: i16,
    font_slot: usize,
    color: RgbColor,
    flags: Option<u32>,
    res: &Resources,
) {
    let family = res.m3_font(font_slot).cloned();
    if let Some((item, stat)) = dialog
        .control_mut(item_id)
        .and_then(|c| c.static_text_mut())
    {
        stat.set_appearance(item, family, font::STYLE_PLAIN, Some(color), flags);
    }
}

pub(crate) fn set_jpeg_background(dialog: &mut Dialog, jpeg_id: FourCC, res: &Resources) -> bool {
    let Some(bytes) = res.tag(FourCC(*b"jpeg"), jpeg_id) else {
        return false;
    };
    let Ok(tag) = M3JpegTag::from_bytes(&bytes) else {
        return false;
    };
    let Ok(decoded) = tag.decode_rgba() else {
        return false;
    };
    dialog.set_background_rgba(
        u32::from(decoded.width),
        u32::from(decoded.height),
        &decoded.pixels,
    );
    true
}

pub(crate) fn is_skip_event(event: &UiEvent) -> bool {
    matches!(
        event,
        UiEvent::Key {
            key: UiKey::Space | UiKey::Return | UiKey::Escape,
            pressed: true,
            ..
        } | UiEvent::Button {
            left: true,
            pressed: true,
        }
    )
}

pub(crate) fn advance_prologue_scroll(
    dialog: &mut Dialog,
    item_id: i16,
    credit: &mut i32,
    ticks: i32,
    step_ticks: i32,
    elapsed_ms: u64,
    px_per_sec: f32,
) -> bool {
    *credit += ticks;
    while *credit >= step_ticks {
        *credit -= step_ticks;
        if let Some((item, prol)) = dialog.control_mut(item_id).and_then(|c| c.prologue_mut()) {
            prol.update(item);
        }
    }
    if let Some((item, prol)) = dialog.control_mut(item_id).and_then(|c| c.prologue_mut()) {
        let initial = (item.rect.top - item.rect.bottom) as f32;
        prol.set_scroll_f32(initial + 1.0 + (elapsed_ms as f32) * (px_per_sec / 1000.0));
        prol.done()
    } else {
        true
    }
}

pub(crate) fn decode_art_frame_rgba(
    art: &InterfaceArt,
    bm: &StoredBitmap,
) -> Option<(u32, u32, Vec<u8>)> {
    decode_bitmap_rgba(art.palette(), bm)
}

fn decode_bitmap_rgba(palette: &[[u8; 4]], bm: &StoredBitmap) -> Option<(u32, u32, Vec<u8>)> {
    let w = usize::try_from(bm.width).ok().filter(|&w| w > 0)?;
    let h = usize::try_from(bm.height).ok().filter(|&h| h > 0)?;
    if w > MAX_IMAGE_DIM || h > MAX_IMAGE_DIM {
        return None;
    }
    let pixel_count = w.checked_mul(h)?;
    if bm.pixels.len() != pixel_count {
        return None;
    }
    let byte_len = bm.pixels.len().checked_mul(4)?;
    let mut rgba = Vec::with_capacity(byte_len);
    for px in &bm.pixels {
        match *px {
            Some((idx, _)) => {
                let c = palette
                    .get(usize::from(idx))
                    .copied()
                    .unwrap_or([0, 0, 0, 255]);
                rgba.extend_from_slice(&c);
            }
            None => rgba.extend_from_slice(&[0, 0, 0, 0]),
        }
    }
    Some((w as u32, h as u32, rgba))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn resample_rgba_crop(
    src: &[u8],
    sw: usize,
    sh: usize,
    rect: [f32; 4],
    dst_w: usize,
    dst_h: usize,
    opaque_alpha: bool,
    out: &mut Vec<u8>,
) -> bool {
    if sw == 0
        || sh == 0
        || dst_w == 0
        || dst_h == 0
        || sw > MAX_IMAGE_DIM
        || sh > MAX_IMAGE_DIM
        || dst_w > MAX_IMAGE_DIM
        || dst_h > MAX_IMAGE_DIM
    {
        return false;
    }
    let Some(src_bytes) = sw.checked_mul(sh).and_then(|n| n.checked_mul(4)) else {
        return false;
    };
    let Some(dst_bytes) = dst_w.checked_mul(dst_h).and_then(|n| n.checked_mul(4)) else {
        return false;
    };
    if src.len() < src_bytes {
        return false;
    }
    let [left, top, right, bottom] = rect;
    if !left.is_finite() || !top.is_finite() || !right.is_finite() || !bottom.is_finite() {
        return false;
    }
    out.resize(dst_bytes, 255);
    let max_x = (sw - 1) as f32;
    let max_y = (sh - 1) as f32;
    let span_x = (right - left) / dst_w as f32;
    let span_y = (bottom - top) / dst_h as f32;

    let x_table: Vec<(usize, usize, u32)> = (0..dst_w)
        .map(|dx| {
            let sx = (left + (dx as f32 + 0.5) * span_x - 0.5).clamp(0.0, max_x);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let fx = ((sx - x0 as f32) * 256.0).round() as u32;
            (x0 * 4, x1 * 4, fx)
        })
        .collect();

    let stride = sw * 4;
    let channels = if opaque_alpha { 3 } else { 4 };
    for dy in 0..dst_h {
        let sy = (top + (dy as f32 + 0.5) * span_y - 0.5).clamp(0.0, max_y);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let fy = ((sy - y0 as f32) * 256.0).round() as u32;
        let inv_fy = 256 - fy;

        let row0 = &src[y0 * stride..(y0 + 1) * stride];
        let row1 = &src[y1 * stride..(y1 + 1) * stride];
        let dst_row = &mut out[dy * dst_w * 4..(dy + 1) * dst_w * 4];

        for (dx, &(x0, x1, fx)) in x_table.iter().enumerate() {
            let inv_fx = 256 - fx;
            let o = dx * 4;
            for c in 0..channels {
                let top_v = u32::from(row0[x0 + c]) * inv_fx + u32::from(row0[x1 + c]) * fx;
                let bot_v = u32::from(row1[x0 + c]) * inv_fx + u32::from(row1[x1 + c]) * fx;
                dst_row[o + c] = ((top_v * inv_fy + bot_v * fy + 32768) >> 16) as u8;
            }
            if opaque_alpha {
                dst_row[o + 3] = 255;
            }
        }
    }
    true
}

pub(crate) fn set_preview_art(dialog: &mut Dialog, art_id: Option<FourCC>, res: &mut Resources) {
    if let Some(id) = art_id
        && let Some(art) = res.art(id)
    {
        if let Some((bm, _)) = art.bitmap(0, 0, 0)
            && let Some((w, h, rgba)) = decode_art_frame_rgba(&art, bm)
        {
            dialog.set_background_rgba(w, h, &rgba);
            return;
        }
        dialog.set_background(Some(art), 0);
    } else {
        dialog.set_background(None, 0);
    }
}

pub(crate) fn set_preview_snapshot(
    dialog: &mut Dialog,
    snapshot: Option<&mandrake_session::Snapshot>,
    fallback_art: Option<FourCC>,
    res: &mut Resources,
) {
    if let Some(snap) = snapshot
        && snap.width > 0
        && snap.height > 0
        && (snap.width as usize) <= MAX_IMAGE_DIM
        && (snap.height as usize) <= MAX_IMAGE_DIM
        && (snap.width as usize)
            .checked_mul(snap.height as usize)
            .and_then(|n| n.checked_mul(4))
            .is_some_and(|need| snap.rgba.len() >= need)
    {
        dialog.set_background_rgba(snap.width, snap.height, &snap.rgba);
    } else {
        set_preview_art(dialog, fallback_art, res);
    }
}

pub(crate) const DIFFICULTY_MAX_STOP: i32 = 2;

pub(crate) fn difficulty_to_stop(difficulty: i16) -> i32 {
    i32::from(difficulty / 2).clamp(0, DIFFICULTY_MAX_STOP)
}

pub(crate) fn stop_to_difficulty(stop: i32) -> i16 {
    (stop.clamp(0, DIFFICULTY_MAX_STOP) * 2) as i16
}

pub(crate) fn format_difficulty(difficulty: i16, res: &mut Resources) -> Vec<u8> {
    let label = res.raw_string_line(FourCC(*b"indl"), difficulty.max(0) as usize);
    label.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blit_straight_alpha_opacity_handles_extreme_rects_and_truncated_buffers() {
        let mut canvas = Bitmap32::new(4, 4, 0xff00_0000);
        let src = Bitmap32::new(2, 2, 0xffff_0000);

        for rect in [
            Rect::new(i32::MIN, i32::MIN, i32::MIN, i32::MIN),
            Rect::new(i32::MAX, i32::MAX, i32::MAX, i32::MAX),
            Rect::new(i32::MIN, 0, 0, 2),
            Rect::new(0, i32::MIN, 2, 0),
            Rect::new(i32::MAX - 1, i32::MAX - 1, i32::MAX, i32::MAX),
        ] {
            crate::core::blit_straight_alpha_opacity(&mut canvas, rect, &src, 255);
        }
        assert!(canvas.pixels.iter().all(|&p| p == 0xff00_0000));

        let truncated = Bitmap32 {
            width: 4,
            height: 4,
            pixels: vec![0xffff_ffff; 2],
        };
        crate::core::blit_straight_alpha_opacity(
            &mut canvas,
            Rect::new(0, 0, 4, 4),
            &truncated,
            255,
        );
        assert!(canvas.pixels.iter().all(|&p| p == 0xff00_0000));
    }

    #[test]
    fn decode_bitmap_rgba_rejects_malformed_dimensions_and_lengths() {
        let palette = [[10, 20, 30, 255]];

        let zero = StoredBitmap {
            width: 0,
            height: 4,
            pixels: Vec::new(),
            eight_bit: true,
        };
        assert!(decode_bitmap_rgba(&palette, &zero).is_none());

        let negative = StoredBitmap {
            width: -2,
            height: 2,
            pixels: vec![Some((0, 0)); 4],
            eight_bit: true,
        };
        assert!(decode_bitmap_rgba(&palette, &negative).is_none());

        let mismatched = StoredBitmap {
            width: 2,
            height: 2,
            pixels: vec![Some((0, 0)); 3],
            eight_bit: true,
        };
        assert!(decode_bitmap_rgba(&palette, &mismatched).is_none());

        let oversized = StoredBitmap {
            width: (MAX_IMAGE_DIM + 1) as i32,
            height: 1,
            pixels: vec![Some((0, 0)); MAX_IMAGE_DIM + 1],
            eight_bit: true,
        };
        assert!(decode_bitmap_rgba(&palette, &oversized).is_none());

        let valid = StoredBitmap {
            width: 2,
            height: 1,
            pixels: vec![Some((0, 0)), None],
            eight_bit: true,
        };
        let (w, h, rgba) = decode_bitmap_rgba(&palette, &valid).expect("valid bitmap");
        assert_eq!((w, h), (2, 1));
        assert_eq!(rgba, [10, 20, 30, 255, 0, 0, 0, 0]);
    }

    #[test]
    fn resample_rgba_crop_rejects_zero_oversized_overflow_and_truncated_inputs() {
        let mut out = Vec::new();
        let src = vec![255u8; 16];

        assert!(!resample_rgba_crop(
            &src,
            0,
            2,
            [0.0, 0.0, 2.0, 2.0],
            2,
            2,
            false,
            &mut out
        ));
        assert!(!resample_rgba_crop(
            &src,
            2,
            0,
            [0.0, 0.0, 2.0, 2.0],
            2,
            2,
            false,
            &mut out
        ));
        assert!(!resample_rgba_crop(
            &src,
            2,
            2,
            [0.0, 0.0, 2.0, 2.0],
            0,
            2,
            false,
            &mut out
        ));
        assert!(!resample_rgba_crop(
            &src,
            2,
            2,
            [0.0, 0.0, 2.0, 2.0],
            MAX_IMAGE_DIM + 1,
            1,
            false,
            &mut out
        ));
        assert!(!resample_rgba_crop(
            &src,
            usize::MAX,
            2,
            [0.0, 0.0, 2.0, 2.0],
            2,
            2,
            false,
            &mut out
        ));
        assert!(!resample_rgba_crop(
            &src[..8],
            2,
            2,
            [0.0, 0.0, 2.0, 2.0],
            2,
            2,
            false,
            &mut out
        ));
        assert!(!resample_rgba_crop(
            &src,
            2,
            2,
            [f32::NAN, 0.0, 2.0, 2.0],
            2,
            2,
            false,
            &mut out
        ));
        assert!(out.is_empty());
    }
}
