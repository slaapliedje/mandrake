pub mod canvas;
pub mod controls;
pub mod core;
pub mod fade;
pub mod m3;
pub mod resources;
pub mod screens;
pub mod slices;
#[cfg(test)]
#[path = "../../mandrake-common/tests/support/require_data.rs"]
pub(crate) mod test_data;
pub mod tfl;

pub use mandrake_view::interface_picture::{
    BackdropGpuLayer, InterfaceFilter, InterfaceLayer as Layer, InterfacePicture, MenuCanvas,
};

use mandrake_session::net::DEFAULT_PORT;
use std::sync::Arc;

use mandrake_session::{
    FrameInput, FrameOutput, FrontEnd, MetaserverAction, MetaserverScreen, MetaserverSettings,
    PluginFetchModal, Screen, Text, UiEvent,
};
use mandrake_tag::TagLookup;
use mandrake_tag::font::{Bitmap32, FontFamily, TextLocale};

use crate::canvas::CanvasFit;
use crate::core::{CANVAS_BLACK, DialogCanvasHost, DialogStack};
use crate::resources::Resources;
pub use crate::screens::metaserver::MetaserverFrameOutput;
use crate::screens::metaserver::{MetaserverController, MetaserverFrame};
use crate::screens::{OpenScreen, ScreenFrame, ScreenKind};

pub struct EngineDialogs {
    res: Resources,
    stack: DialogStack,
    kind: Option<ScreenKind>,
    open: Option<Box<dyn OpenScreen>>,
    metaserver: MetaserverController,
    metaserver_settings: Option<MetaserverSettings>,
    metaserver_host_port: u16,
    metaserver_game_name: Text,
    pending_metaserver_actions: Vec<MetaserverAction>,
    pending_clicked_urls: Vec<Text>,
    host: DialogCanvasHost,
    hints_scale: f64,
    menu_filter: InterfaceFilter,
    last_full_art: Option<(Bitmap32, (u32, u32))>,
    loading_dialog_shown: bool,
    plugin_fetch: Option<screens::plugin_fetch::PluginFetchOverlay>,
}

impl EngineDialogs {
    pub fn new(tags: TagLookup) -> Self {
        Self::with_resources(Resources::new(tags))
    }

    /// Drops the decoded interface pictures (`Resources::forget_art`).
    pub fn forget_art(&mut self) {
        self.res.forget_art();
    }

    pub fn with_resources(res: Resources) -> Self {
        let canvas_size = res
            .dialog(screens::main_menu::IMM6)
            .map_or((640, 480), |d| (d.width() as u32, d.height() as u32));
        Self {
            res,
            stack: DialogStack::new(),
            kind: None,
            open: None,
            metaserver: MetaserverController::new(),
            metaserver_settings: None,
            metaserver_host_port: DEFAULT_PORT,
            metaserver_game_name: Text::default(),
            pending_metaserver_actions: Vec::new(),
            pending_clicked_urls: Vec::new(),
            host: DialogCanvasHost::new(canvas_size),
            hints_scale: 1.5,
            menu_filter: InterfaceFilter::default(),
            last_full_art: None,
            loading_dialog_shown: false,
            plugin_fetch: None,
        }
    }

    #[must_use]
    pub fn with_hints_scale(mut self, scale: f64) -> Self {
        self.hints_scale = scale.max(1.0);
        self
    }

    #[must_use]
    pub fn with_menu_filter(mut self, filter: InterfaceFilter) -> Self {
        self.menu_filter = filter;
        self
    }

    #[must_use]
    pub fn with_random_seed(mut self, seed: u32) -> Self {
        self.res.set_random_seed(seed);
        self
    }

    #[must_use]
    pub fn with_campaign_art(mut self, source: resources::CampaignArtSource) -> Self {
        self.res.set_campaign_art(source);
        self
    }

    #[must_use]
    pub fn with_wall_clock(mut self, clock: resources::WallClockSource) -> Self {
        self.res.set_wall_clock(clock);
        self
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

    pub fn set_metaserver_alt_layout(&mut self, alt_layout: bool) {
        self.metaserver.set_alt_layout(alt_layout);
    }

    pub fn reload_tags(&mut self, tags: TagLookup) {
        self.reload_resources(Resources::new(tags));
    }

    pub fn reload_resources(&mut self, res: Resources) {
        self.res = res;
        self.stack.clear();
        self.kind = None;
        self.open = None;
        self.plugin_fetch = None;
        self.metaserver.clear();
        self.host.mark_dirty(true, true);
    }

    pub fn invalidate_plugin_art_cache(&mut self) {
        self.res.invalidate_plugin_art_cache();
        self.host.mark_dirty(true, true);
    }

    pub fn font(&self, index: usize) -> Option<&Arc<FontFamily>> {
        self.res.font(index)
    }

    pub fn locale(&self) -> &TextLocale {
        self.res.locale()
    }

    pub fn drain_metaserver_actions(&mut self) -> Vec<MetaserverAction> {
        std::mem::take(&mut self.pending_metaserver_actions)
    }

    pub fn drain_clicked_urls(&mut self) -> Vec<Text> {
        std::mem::take(&mut self.pending_clicked_urls)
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

    fn full_art_dialog(&self) -> Option<&core::Dialog> {
        if !self.metaserver.is_active() && self.kind.is_some_and(ScreenKind::over_the_game) {
            return None;
        }
        let bottom = self.stack.bottom()?;
        if matches!(
            bottom.id,
            screens::briefing::PRDI
                | screens::postgame::EPDI
                | screens::campaign_end::INGE
                | screens::lobby::NE1
                | screens::game_options::NGP
                | screens::net_postgame::ENDI
                | screens::net_postgame::END
                | screens::metaserver::MEDI
                | screens::metaserver::ALT_MDI
        ) {
            let bounds = bottom.bounds();
            let dialog_size = (bounds.width().max(1) as u32, bounds.height().max(1) as u32);
            if dialog_size != self.host.canvas_size() {
                return Some(bottom);
            }
        }
        None
    }

    fn active_menu_canvas(&self, window_size: (u32, u32)) -> (u32, u32) {
        let base = self.host.canvas_size();
        if let Some(d) = self.full_art_dialog() {
            let bounds = d.bounds();
            let dialog_size = (bounds.width().max(1) as u32, bounds.height().max(1) as u32);
            if window_size != base || dialog_size.0 > base.0 || dialog_size.1 > base.1 {
                return dialog_size;
            }
        }
        base
    }

    fn is_frozen_loading(&self) -> bool {
        self.kind == Some(ScreenKind::Loading)
            && !self.loading_dialog_shown
            && self.stack.is_empty()
    }

    fn use_last_full_art(&self, window_size: (u32, u32)) -> Option<&(Bitmap32, (u32, u32))> {
        if !self.is_frozen_loading() {
            return None;
        }
        let base = self.host.canvas_size();
        let saved @ (_, dialog_size) = self.last_full_art.as_ref()?;
        (window_size != base || dialog_size.0 > base.0 || dialog_size.1 > base.1).then_some(saved)
    }

    pub fn picture(&mut self, size: (u32, u32)) -> InterfacePicture<'_> {
        self.host.set_window_invalidating(size);
        let in_menu =
            self.metaserver.is_active() || self.kind.is_some_and(|kind| !kind.over_the_game());
        if in_menu {
            let use_saved = self.use_last_full_art(size).is_some();
            if !use_saved {
                let canvas_size = self.active_menu_canvas(size);
                if !self.is_frozen_loading() {
                    self.stack
                        .place((canvas_size.0 as i32, canvas_size.1 as i32));
                    self.host.compose_static(canvas_size, &self.stack);
                }
            }
            if let Some((bitmap, dialog_size)) = self.use_last_full_art(size) {
                return InterfacePicture::Menu(MenuCanvas {
                    canvas: bitmap,
                    revision: self.host.static_revision(),
                    size: *dialog_size,
                    backdrop: None,
                    prologue: None,
                    scroll: None,
                    fade_to_black: 0.0,
                });
            }
            let canvas_size = self.active_menu_canvas(size);
            let prologue = self.stack.iter().find_map(|d| d.gpu_prologue());
            let scroll = if !self.is_frozen_loading() {
                prologue.map(|(rect, p)| (rect, p.scroll, p.strength, p.is_in_view(rect.height())))
            } else {
                None
            };
            InterfacePicture::Menu(MenuCanvas {
                canvas: self.host.static_canvas(),
                revision: self.host.static_revision(),
                size: canvas_size,
                backdrop: None,
                prologue: prologue.map(|(_, p)| p),
                scroll,
                fade_to_black: 0.0,
            })
        } else {
            self.stack.place((size.0 as i32, size.1 as i32));
            InterfacePicture::Layers {
                layers: self.layers(),
                revision: self.host.revision(),
            }
        }
    }

    fn overlay_dst(&self, d: &core::Dialog) -> ([i32; 4], f64) {
        let b = d.bounds();
        let (w, h) = (b.width().max(1), b.height().max(1));
        let wanted = if self.kind == Some(ScreenKind::Hints) {
            self.hints_scale
        } else {
            1.0
        };
        let window = self.host.window();
        let factor = (window.0.max(1) as f64 / w as f64)
            .min(window.1.max(1) as f64 / h as f64)
            .min(wanted)
            .max(1.0);
        if (factor - 1.0).abs() < 1e-6 {
            return ([b.left, b.top, b.width(), b.height()], 1.0);
        }
        let dw = (w as f64 * factor).round() as i32;
        let dh = (h as f64 * factor).round() as i32;
        let left = (window.0 as i32 / 2 - dw / 2).max(0);
        let top = (window.1 as i32 / 2 - dh / 2).max(0);
        ([left, top, dw, dh], factor)
    }

    pub fn layers(&self) -> Vec<Layer<'_>> {
        let window = self.host.window();
        if self.metaserver.is_active() {
            let size = self.active_menu_canvas(window);
            let fit = CanvasFit::new(window, size);
            return vec![Layer {
                bitmap: self.canvas(),
                dst: [fit.origin.0, fit.origin.1, fit.size.0, fit.size.1],
            }];
        }
        match self.kind {
            Some(kind) if kind.over_the_game() => self
                .stack
                .iter()
                .map(|d| {
                    let (dst, _) = self.overlay_dst(d);
                    Layer {
                        bitmap: d.bitmap(),
                        dst,
                    }
                })
                .collect(),
            Some(_) => {
                if let Some((bitmap, dialog_size)) = self.use_last_full_art(window) {
                    let fit = CanvasFit::new(window, *dialog_size);
                    vec![Layer {
                        bitmap,
                        dst: [fit.origin.0, fit.origin.1, fit.size.0, fit.size.1],
                    }]
                } else {
                    let size = self.active_menu_canvas(window);
                    let fit = CanvasFit::new(window, size);
                    vec![Layer {
                        bitmap: self.canvas(),
                        dst: [fit.origin.0, fit.origin.1, fit.size.0, fit.size.1],
                    }]
                }
            }
            None => Vec::new(),
        }
    }

    fn render_canvas(&self) -> Bitmap32 {
        let window = self.host.window();
        if let Some((bitmap, _)) = self.use_last_full_art(window) {
            return bitmap.clone();
        }
        let size = self.active_menu_canvas(window);
        let mut bitmap = self.host.clone_or_compose_static(size, CANVAS_BLACK, |b| {
            for d in self.stack.iter() {
                core::blit(b, d.bounds(), d.bitmap());
            }
        });
        let now_tick = self.host.now_tick();
        for d in self.stack.iter() {
            d.draw_prologues(&self.res, now_tick, &mut bitmap);
        }
        bitmap
    }

    pub fn frame_metaserver(
        &mut self,
        metaserver: &MetaserverScreen<'_>,
        input: &FrameInput<'_>,
    ) -> MetaserverFrameOutput {
        self.frame_metaserver_with_fetch(metaserver, None, input)
    }

    pub fn frame_metaserver_with_fetch(
        &mut self,
        metaserver: &MetaserverScreen<'_>,
        fetch_modal: Option<&PluginFetchModal>,
        input: &FrameInput<'_>,
    ) -> MetaserverFrameOutput {
        let mut out = MetaserverFrameOutput::default();
        self.host.set_window_invalidating(input.size);
        if self.open.is_some() || self.kind.is_some() {
            screens::plugin_fetch::pop_if_open(&mut self.plugin_fetch, &mut self.stack);
            self.open = None;
            self.kind = None;
        }
        let preserved_fetch =
            screens::plugin_fetch::detach_if_open(&mut self.plugin_fetch, &mut self.stack);
        if self
            .metaserver
            .ensure_open(metaserver, &mut self.res, &mut self.stack)
        {
            self.host.mark_dirty(true, true);
            self.last_full_art = None;
        } else {
            screens::plugin_fetch::reattach(
                &mut self.plugin_fetch,
                preserved_fetch,
                &mut self.stack,
            );
        }
        if screens::plugin_fetch::sync_open(
            &mut self.plugin_fetch,
            fetch_modal,
            &mut self.res,
            &mut self.stack,
        ) {
            self.host.mark_dirty(true, true);
        }
        let screen_size = self.active_menu_canvas(input.size);
        self.stack
            .place((screen_size.0 as i32, screen_size.1 as i32));
        let fit = CanvasFit::new(input.size, screen_size);
        let mut hits = Vec::new();
        self.stack.set_shift_held(input.shift_held);
        for event in input.events {
            let event = match *event {
                UiEvent::PointerMoved { x, y } => {
                    let (x, y) = fit.to_canvas(x, y);
                    UiEvent::PointerMoved { x, y }
                }
                e => e,
            };
            self.stack.event(&event, &mut hits);
        }
        let (now_tick, ticks) = self.host.advance_tick(input.now_ms);
        self.stack.tick(ticks, now_tick, &mut hits);
        let active_hits = if self.plugin_fetch.is_some() {
            &[][..]
        } else {
            hits.as_slice()
        };
        self.metaserver.frame(
            metaserver,
            &mut MetaserverFrame {
                stack: &mut self.stack,
                res: &mut self.res,
                input,
                now_tick,
                ticks,
                hits: active_hits,
                host_port: self.metaserver_host_port,
                host_game_name: &self.metaserver_game_name,
                out: &mut out,
            },
        );
        screens::plugin_fetch::handle_hits(&self.plugin_fetch, &hits, &mut out.actions);
        let (any_dirty, static_dirty) = self.stack.redraw_with_static(&self.res, now_tick);
        self.host.mark_dirty(any_dirty, static_dirty);
        out
    }

    pub fn frame_with_metaserver(
        &mut self,
        screen: &Screen<'_>,
        metaserver: Option<&MetaserverScreen<'_>>,
        input: &FrameInput<'_>,
    ) -> MetaserverFrameOutput {
        self.frame_with_metaserver_and_fetch(screen, metaserver, None, input)
    }

    pub fn frame_with_metaserver_and_fetch(
        &mut self,
        screen: &Screen<'_>,
        metaserver: Option<&MetaserverScreen<'_>>,
        fetch_modal: Option<&PluginFetchModal>,
        input: &FrameInput<'_>,
    ) -> MetaserverFrameOutput {
        if let Some(ms) = metaserver {
            return self.frame_metaserver_with_fetch(ms, fetch_modal, input);
        }
        let base = self.frame_with_fetch(screen, fetch_modal, input);
        MetaserverFrameOutput {
            actions: base.actions,
            metaserver_actions: self.drain_metaserver_actions(),
            sounds: base.sounds,
            clicked_urls: self.drain_clicked_urls(),
        }
    }

    pub fn frame_with_fetch(
        &mut self,
        screen: &Screen<'_>,
        fetch_modal: Option<&PluginFetchModal>,
        input: &FrameInput<'_>,
    ) -> FrameOutput {
        let mut out = FrameOutput::default();
        self.host.set_window_invalidating(input.size);
        if self.metaserver.is_active() {
            self.metaserver.clear();
            self.stack.clear();
            self.kind = None;
            self.open = None;
            self.plugin_fetch = None;
            self.host.mark_dirty(true, true);
        }
        let kind = ScreenKind::of(screen);
        let over_the_game = kind.over_the_game();
        if self.kind != Some(kind) {
            screens::plugin_fetch::pop_if_open(&mut self.plugin_fetch, &mut self.stack);
            if kind == ScreenKind::Loading {
                if let Some(d) = self.full_art_dialog() {
                    let bounds = d.bounds();
                    let dialog_size = (bounds.width().max(1) as u32, bounds.height().max(1) as u32);
                    self.stack
                        .place((dialog_size.0 as i32, dialog_size.1 as i32));
                    let mut full_art =
                        Bitmap32::new(dialog_size.0 as i32, dialog_size.1 as i32, CANVAS_BLACK);
                    for dialog in self.stack.iter() {
                        core::blit(&mut full_art, dialog.bounds(), dialog.bitmap());
                    }
                    self.last_full_art = Some((full_art, dialog_size));
                }
                let base = self.host.canvas_size();
                self.stack.place((base.0 as i32, base.1 as i32));
                self.host.compose_static(base, &self.stack);
            }
            self.stack.clear();
            self.plugin_fetch = None;
            self.loading_dialog_shown = false;
            self.open = screens::open(screen, &mut self.res, &mut self.stack);
            self.kind = Some(kind);
            if kind == ScreenKind::Loading && !self.stack.is_empty() {
                self.loading_dialog_shown = true;
                self.last_full_art = None;
                self.host.mark_dirty(true, true);
            } else if kind != ScreenKind::Loading {
                self.host.mark_dirty(true, true);
                self.last_full_art = None;
            }
        }
        if screens::plugin_fetch::sync_open(
            &mut self.plugin_fetch,
            fetch_modal,
            &mut self.res,
            &mut self.stack,
        ) {
            self.host.mark_dirty(true, true);
        }
        let screen_size = if over_the_game {
            input.size
        } else {
            self.active_menu_canvas(input.size)
        };
        self.stack
            .place((screen_size.0 as i32, screen_size.1 as i32));
        let fit = CanvasFit::new(input.size, screen_size);
        let mut hits = Vec::new();
        self.stack.set_shift_held(input.shift_held);
        for event in input.events {
            let event = match *event {
                UiEvent::PointerMoved { x, y } if !over_the_game => {
                    let (x, y) = fit.to_canvas(x, y);
                    UiEvent::PointerMoved { x, y }
                }
                UiEvent::PointerMoved { x, y } => {
                    if let Some(top) = self.stack.top() {
                        let (dst, factor) = self.overlay_dst(top);
                        if (factor - 1.0).abs() >= 1e-6 {
                            let b = top.bounds();
                            let lx = (f64::from(x - dst[0]) / factor).floor() as i32;
                            let ly = (f64::from(y - dst[1]) / factor).floor() as i32;
                            UiEvent::PointerMoved {
                                x: b.left + lx,
                                y: b.top + ly,
                            }
                        } else {
                            UiEvent::PointerMoved { x, y }
                        }
                    } else {
                        UiEvent::PointerMoved { x, y }
                    }
                }
                e => e,
            };
            self.stack.event(&event, &mut hits);
        }
        let (now_tick, ticks) = self.host.advance_tick(input.now_ms);
        self.stack.tick(ticks, now_tick, &mut hits);
        let had_dialog = !self.stack.is_empty();
        let active_hits = if self.plugin_fetch.is_some() {
            &[][..]
        } else {
            hits.as_slice()
        };
        if let Some(open) = &mut self.open {
            open.sync_metaserver_settings(
                self.metaserver_settings.as_ref(),
                &mut self.stack,
                &mut self.res,
            );
            open.frame(
                screen,
                &mut ScreenFrame {
                    stack: &mut self.stack,
                    res: &mut self.res,
                    input,
                    now_tick,
                    ticks,
                    hits: active_hits,
                    out: &mut out,
                },
            );
            open.drain_metaserver_actions(&mut self.pending_metaserver_actions);
            open.drain_clicked_urls(&mut self.pending_clicked_urls);
        }
        screens::plugin_fetch::handle_hits(&self.plugin_fetch, &hits, &mut out.actions);
        let has_dialog = !self.stack.is_empty();
        if self.kind == Some(ScreenKind::Loading) && has_dialog {
            self.loading_dialog_shown = true;
            self.last_full_art = None;
        }
        if had_dialog != has_dialog {
            if has_dialog {
                self.stack
                    .place((screen_size.0 as i32, screen_size.1 as i32));
            }
            self.host.mark_dirty(true, true);
        }
        let (any_dirty, static_dirty) = self.stack.redraw_with_static(&self.res, now_tick);
        self.host.mark_dirty(any_dirty, static_dirty);
        out
    }
}

impl FrontEnd for EngineDialogs {
    fn frame(&mut self, screen: &Screen<'_>, input: &FrameInput<'_>) -> FrameOutput {
        self.frame_with_fetch(screen, None, input)
    }

    fn modeless_rect(&self) -> Option<[i32; 4]> {
        let top = self.stack.top()?;
        (self.kind == Some(ScreenKind::UnitTrading) && top.id == screens::unit_trading::UNTR)
            .then(|| self.overlay_dst(top).0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_fits_the_clients_box_with_no_tags() {
        let mut front_end: Box<dyn FrontEnd> = Box::new(EngineDialogs::new(TagLookup::empty()));
        let menu = mandrake_session::MainMenu::default();
        let input = FrameInput {
            now_ms: 0,
            size: (800, 600),
            events: &[],
            sound_busy: false,
            shift_held: false,
            ctrl_held: false,
        };
        let out = front_end.frame(&Screen::MainMenu(&menu), &input);
        assert_eq!(out, FrameOutput::default());
    }

    #[test]
    fn gpu_picture_defers_software_canvas_compose() {
        let mut dialogs = EngineDialogs::new(TagLookup::empty());
        let menu = mandrake_session::MainMenu::default();
        let input = FrameInput {
            now_ms: 0,
            size: (800, 600),
            events: &[],
            sound_busy: false,
            shift_held: false,
            ctrl_held: false,
        };
        dialogs.frame(&Screen::MainMenu(&menu), &input);
        let _ = dialogs.picture((800, 600));
        assert!(!dialogs.host.has_cached_canvas());
        let _ = dialogs.canvas();
        assert!(dialogs.host.has_cached_canvas());
    }
}
