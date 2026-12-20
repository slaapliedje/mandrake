use std::collections::HashMap;

use crate::app::cursor::CursorBitmap;
use crate::ui_scale::{UiFilter, UiScale};
use mandrake_common::FourCC;
use mandrake_render::{InterfaceScaler, OverlayDraw, OverlayImage, OverlayLayer, OverlayRenderer};
use mandrake_tag::font::{Bitmap32, FontFamily, TextLocale};
use mandrake_tag::m3::M3MeshTag;
use mandrake_tag::{Rect, TagArchive};
use mandrake_view::camera::Camera;
use mandrake_view::interface_bitmap::InterfaceArt;
use mandrake_view::interface_picture::InterfaceFilter;

use super::bitmaps::*;
use super::minimap::*;
use super::strings::*;
use super::*;

#[derive(PartialEq, Eq)]
pub(super) struct TopBarKey {
    pub(super) width: i32,
    pub(super) title_lines: Vec<String>,
    pub(super) selected_summary: Option<M3SelectedUnitSummary>,
    pub(super) pause_hovered: bool,
    pub(super) pause_pressed: bool,
    pub(super) hints_hovered: bool,
    pub(super) hints_pressed: bool,
    pub(super) history_hovered: bool,
    pub(super) history_pressed: bool,
    pub(super) paused: bool,
    pub(super) hints_open: bool,
    pub(super) dialogue_history_open: bool,
    pub(super) inventory_open: bool,
    pub(super) carried_artifact_text: Option<String>,
}

impl TopBarKey {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn matches(
        &self,
        width: i32,
        title_lines: &[String],
        selected_summary: Option<&M3SelectedUnitSummary>,
        pause_hovered: bool,
        pause_pressed: bool,
        hints_hovered: bool,
        hints_pressed: bool,
        history_hovered: bool,
        history_pressed: bool,
        paused: bool,
        hints_open: bool,
        dialogue_history_open: bool,
        inventory_open: bool,
        carried_artifact_text: Option<&str>,
    ) -> bool {
        self.width == width
            && self.pause_hovered == pause_hovered
            && self.pause_pressed == pause_pressed
            && self.hints_hovered == hints_hovered
            && self.hints_pressed == hints_pressed
            && self.history_hovered == history_hovered
            && self.history_pressed == history_pressed
            && self.paused == paused
            && self.hints_open == hints_open
            && self.dialogue_history_open == dialogue_history_open
            && self.inventory_open == inventory_open
            && self.carried_artifact_text.as_deref() == carried_artifact_text
            && self.title_lines.as_slice() == title_lines
            && self.selected_summary.as_ref() == selected_summary
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct DialogueHistoryKey {
    pub(super) width: i32,
    pub(super) height: i32,
    pub(super) viewport_width: i32,
    pub(super) history: Vec<String>,
    pub(super) scroll_offset: usize,
    pub(super) up_hovered: bool,
    pub(super) up_pressed: bool,
    pub(super) down_hovered: bool,
    pub(super) down_pressed: bool,
}

impl DialogueHistoryKey {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn matches(
        &self,
        width: i32,
        height: i32,
        viewport_width: i32,
        history: &[String],
        scroll_offset: usize,
        up_hovered: bool,
        up_pressed: bool,
        down_hovered: bool,
        down_pressed: bool,
    ) -> bool {
        self.width == width
            && self.height == height
            && self.viewport_width == viewport_width
            && self.scroll_offset == scroll_offset
            && self.up_hovered == up_hovered
            && self.up_pressed == up_pressed
            && self.down_hovered == down_hovered
            && self.down_pressed == down_pressed
            && self.history.as_slice() == history
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct UnitSetKey {
    pub(super) active: Option<usize>,
    pub(super) populated: [bool; 10],
    pub(super) hovered: Option<usize>,
    pub(super) pressed: Option<usize>,
}

#[derive(PartialEq, Eq)]
pub(super) struct MapButtonsKey {
    pub(super) map_visible: bool,
    pub(super) map_hovered: bool,
    pub(super) map_pressed: bool,
    pub(super) pencil_active: bool,
    pub(super) pencil_hovered: bool,
    pub(super) pencil_pressed: bool,
    pub(super) eraser_hovered: bool,
    pub(super) eraser_pressed: bool,
    pub(super) status_visible: bool,
    pub(super) status_hovered: bool,
    pub(super) status_pressed: bool,
}

#[derive(PartialEq, Eq)]
pub(super) struct BottomBarKey {
    pub(super) active: Option<usize>,
    pub(super) hovered: Option<usize>,
    pub(super) pressed: Option<usize>,
}

#[derive(PartialEq, Eq)]
pub(super) struct StatusBarKey {
    pub(super) mission_title: String,
    pub(super) team_name: String,
    pub(super) team_vitality_pct: u8,
}

impl StatusBarKey {
    pub(super) fn matches(
        &self,
        mission_title: &str,
        team_name: &str,
        team_vitality_pct: u8,
    ) -> bool {
        self.team_vitality_pct == team_vitality_pct
            && self.mission_title == mission_title
            && self.team_name == team_name
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct SubtitleKey {
    pub(super) width: i32,
    pub(super) height: i32,
    pub(super) text: String,
}

impl SubtitleKey {
    pub(super) fn matches(&self, width: i32, height: i32, text: &str) -> bool {
        self.width == width && self.height == height && self.text == text
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct MinimapOverlayKey {
    pub(super) rect: Rect,
    pub(super) src: [i32; 4],
    pub(super) frustum_px: Option<[(i32, i32); 4]>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct MinimapFrustumKey {
    pub(super) target: [u32; 3],
    pub(super) distance: u32,
    pub(super) yaw: u32,
    pub(super) pitch: u32,
    pub(super) aspect: u32,
    pub(super) rect: Rect,
    pub(super) src: [i32; 4],
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct MinimapDotsKey {
    pub(super) units_rev: u64,
    pub(super) visibility_rev: u64,
    pub(super) local_team: i16,
    pub(super) rect: Rect,
    pub(super) src: [i32; 4],
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct MinimapStrokesKey {
    pub(super) strokes_rev: u64,
    pub(super) rect: Rect,
    pub(super) src: [i32; 4],
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MinimapStrokeDraw {
    Dot((i32, i32)),
    Segment((i32, i32), (i32, i32)),
}

#[derive(PartialEq, Eq)]
pub(super) struct PopupKey {
    pub(super) viewport: (u32, u32),
    pub(super) title: String,
    pub(super) value: Option<String>,
}

impl PopupKey {
    pub(super) fn matches(&self, viewport: (u32, u32), title: &str, value: Option<&str>) -> bool {
        self.viewport == viewport && self.title == title && self.value.as_deref() == value
    }
}

pub(super) const STIN_ID: FourCC = FourCC(*b"stin");
pub(super) const STIN_CURSOR_SEQUENCE: i32 = 3;

pub(super) fn load_m3_cursor_images(
    overlay: &OverlayRenderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    archive: &TagArchive,
) -> [Option<(OverlayImage, (i32, i32))>; M3CursorKind::COUNT] {
    let mut slots: [Option<(OverlayImage, (i32, i32))>; M3CursorKind::COUNT] =
        std::array::from_fn(|_| None);
    let upload = |bmp: CursorBitmap| {
        let img = overlay.create_image(device, queue, bmp.size.0, bmp.size.1, &bmp.rgba);
        (img, bmp.hot)
    };
    if let Some(default_bmp) = CursorBitmap::m3_default_from_archive(archive) {
        slots[M3CursorKind::Default.slot()] = Some(upload(default_bmp));
    }
    if let Some(entry) = archive.find_tag_by_id(FourCC(*b".256"), STIN_ID)
        && let Ok(data) = archive.get_tag_data(entry)
        && let Some(art) = InterfaceArt::from_bytes(data)
    {
        for (kind, view) in [
            (M3CursorKind::Hand, 2),
            (M3CursorKind::Attack, 3),
            (M3CursorKind::Scroll, 4),
            (M3CursorKind::Unit, 5),
            (M3CursorKind::Invalid, 6),
        ] {
            if let Some(bmp) = CursorBitmap::of_art_frame(&art, STIN_CURSOR_SEQUENCE, view, 0) {
                slots[kind.slot()] = Some(upload(bmp));
            }
        }
    }
    slots
}

pub struct M3HudGpu {
    pub(super) overlay: OverlayRenderer,
    pub(super) scaler: InterfaceScaler,
    pub(super) cursor_scaler: Option<InterfaceScaler>,
    pub(super) defs: M3HudDialogDefs,
    pub(super) art: Option<InterfaceArt>,
    pub(super) plle_art: Option<InterfaceArt>,
    pub(super) scroll_up_art: Option<InterfaceArt>,
    pub(super) scroll_down_art: Option<InterfaceArt>,
    pub(super) portraits: HashMap<FourCC, InterfaceArt>,
    pub(super) ammo_icons: HashMap<FourCC, InterfaceArt>,
    pub(super) font_large: Option<FontFamily>,
    pub(super) font_title: Option<FontFamily>,
    pub(super) font_small: Option<FontFamily>,
    pub(super) locale: TextLocale,
    pub(super) strings: M3HudStrings,
    pub(super) cell_width: u16,
    pub(super) cell_height: u16,
    pub(super) overhead_explored_only: bool,
    pub(super) overhead_scrolling: bool,
    pub(super) overhead_art_dims: (u32, u32),
    pub(super) overhead_window: (i32, i32),
    pub(super) overhead_source_rgba: Option<Vec<u8>>,
    pub(super) overhead_overlay_rgba: Vec<u8>,
    pub(super) overhead_scroll: (i16, i16),
    pub(super) overhead_offset: (i16, i16),
    pub(super) overhead_overlay_dirty: bool,
    pub(super) mons_stencils: HashMap<FourCC, i16>,
    pub(super) visibility: crate::minimap::Visibility,
    pub(super) visibility_initialized: bool,
    pub(super) visibility_rev: u64,
    pub(super) last_vis_units_rev: Option<u64>,
    pub(super) last_vis_local_team: Option<i16>,
    pub(super) last_vis_sig: Vec<(i32, i32, i16, bool)>,
    pub(super) vis_sig_scratch: Vec<(i32, i32, i16, bool)>,
    pub(super) white: OverlayImage,
    pub(super) minimap_img: Option<OverlayImage>,
    pub(super) minimap_overlay_img: Option<OverlayImage>,
    pub(super) minimap_overlay_rgba: Vec<u8>,
    pub(super) minimap_overlay_key: Option<MinimapOverlayKey>,
    pub(super) minimap_overlay_has_content: bool,
    pub(super) last_minimap_dots: Vec<(i32, i32, i32, [u8; 3])>,
    pub(super) minimap_dots_scratch: Vec<(i32, i32, i32, [u8; 3])>,
    pub(super) last_minimap_dots_key: Option<MinimapDotsKey>,
    pub(super) last_minimap_strokes: Vec<MinimapStrokeDraw>,
    pub(super) minimap_strokes_scratch: Vec<MinimapStrokeDraw>,
    pub(super) last_minimap_strokes_key: Option<MinimapStrokesKey>,
    pub(super) last_frustum_key: Option<MinimapFrustumKey>,
    pub(super) last_frustum_px: Option<[(i32, i32); 4]>,
    #[cfg(test)]
    pub(super) minimap_overlay_uploads: u64,
    #[cfg(test)]
    pub(super) scaled_layer_encodes: u64,
    #[cfg(test)]
    pub(super) cursor_layer_encodes: u64,
    #[cfg(test)]
    pub(super) visibility_sync_scans: u64,
    #[cfg(test)]
    pub(super) minimap_dot_scans: u64,
    pub(super) top_bar_img: Option<OverlayImage>,
    pub(super) top_bar_key: Option<TopBarKey>,
    pub(super) unit_set_img: Option<OverlayImage>,
    pub(super) unit_set_key: Option<UnitSetKey>,
    pub(super) map_buttons_img: Option<OverlayImage>,
    pub(super) map_buttons_key: Option<MapButtonsKey>,
    pub(super) bottom_bar_img: Option<OverlayImage>,
    pub(super) bottom_bar_key: Option<BottomBarKey>,
    pub(super) status_bar_img: Option<OverlayImage>,
    pub(super) status_bar_key: Option<StatusBarKey>,
    pub(super) dialogue_history_img: Option<OverlayImage>,
    pub(super) dialogue_history_key: Option<DialogueHistoryKey>,
    pub(super) dialogue_history_max_scroll: usize,
    pub(super) subtitle_img: Option<OverlayImage>,
    pub(super) subtitle_key: Option<SubtitleKey>,
    pub(super) event_banner_img: Option<OverlayImage>,
    pub(super) event_banner_key: Option<SubtitleKey>,
    pub(super) popup_img: Option<(Rect, OverlayImage)>,
    pub(super) popup_key: Option<PopupKey>,
    pub(super) console_prompt_img: Option<(Rect, OverlayImage)>,
    pub(super) console_prompt_key: Option<PopupKey>,
    pub(super) fps: crate::hud::FpsOverlay,
    pub(super) cursors: [Option<(OverlayImage, (i32, i32))>; M3CursorKind::COUNT],
    pub(super) hovered: Option<HudButton>,
    pub(super) pressed: Option<HudButton>,
    pub(super) dragging_minimap: bool,
    pub(super) drawing_minimap: bool,
    pub(super) last_minimap_view: Option<MinimapView>,
    pub(super) replay_hud_renderer: crate::replay_hud::ReplayHudRenderer,
    pub(super) dev_console_renderer: crate::dev_console::DevConsoleRenderer,
}

impl M3HudGpu {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        archive: &TagArchive,
        mesh: &M3MeshTag,
        fallback_landscape: Option<(u32, u32, &[u8])>,
        format: wgpu::TextureFormat,
    ) -> Self {
        let overlay = OverlayRenderer::new(device, format);
        let scaler = InterfaceScaler::new(device, format);
        let defs = M3HudDialogDefs::from_archive(archive);
        let load_art = |id: FourCC| {
            archive
                .find_tag_by_id(FourCC(*b".256"), id)
                .and_then(|e| archive.get_tag_data(e).ok())
                .and_then(InterfaceArt::from_bytes)
        };
        let art = load_art(IGAM_ID);
        let plle_art = load_art(PLLE_ID);
        let scroll_up_art = load_art(SCROLL_UP_ID);
        let scroll_down_art = load_art(SCROLL_DOWN_ID);
        let portraits = load_portrait_arts(archive);
        let ammo_icons = load_ammo_icon_arts(archive);
        let font_large = load_font_family(
            archive,
            &[
                FourCC(*b"m3s3"),
                FourCC(*b"m3sd"),
                FourCC(*b"m3s2"),
                FourCC(*b"co1b"),
            ],
        );
        let font_title = load_font_family(
            archive,
            &[
                FourCC(*b"m3s2"),
                FourCC(*b"m3sc"),
                FourCC(*b"ti1p"),
                FourCC(*b"co1b"),
            ],
        );
        let font_small = load_font_family(
            archive,
            &[
                FourCC(*b"m3s1"),
                FourCC(*b"m3sb"),
                FourCC(*b"co#1"),
                FourCC(*b"ti1p"),
            ],
        );
        let locale = load_locale(archive);
        let strings = M3HudStrings::from_archive(archive);

        let white = overlay.create_image(device, queue, 1, 1, &[255, 255, 255, 255]);
        let mesh_flags = archive
            .find_tag_by_id(FourCC(*b"mesh"), mesh.mesh.mesh_id)
            .and_then(|e| archive.get_tag_data(e).ok())
            .and_then(|raw| {
                raw.get(0x4c..0x50)
                    .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
            })
            .unwrap_or(0);
        let overhead_explored_only = (mesh_flags & MESH_FLAG_EXPLORED_MAP) != 0;
        let overhead_scrolling =
            overhead_explored_only && (mesh_flags & MESH_FLAG_UNCLAMPED_WINDOW) == 0;
        let overhead_rgba = load_overhead_map_rgba(archive, mesh, fallback_landscape);
        let overhead_art_dims = overhead_rgba
            .as_ref()
            .map_or((154, 154), |(w, h, _)| ((*w).max(1), (*h).max(1)));
        let overhead_window = if overhead_scrolling {
            (
                (overhead_art_dims.0 as i32).clamp(1, OVERHEAD_SCROLL_WINDOW_PX),
                (overhead_art_dims.1 as i32).clamp(1, OVERHEAD_SCROLL_WINDOW_PX),
            )
        } else {
            (overhead_art_dims.0 as i32, overhead_art_dims.1 as i32)
        };
        let (overhead_source_rgba, minimap_img) = match overhead_rgba {
            Some((_, _, rgba)) if overhead_explored_only => (Some(rgba), None),
            Some((w, h, rgba)) => {
                let img = overlay.create_image_filtered(device, queue, w, h, &rgba, true);
                (Some(rgba), Some(img))
            }
            None => (None, None),
        };
        let cell_width = mesh.mesh.cell_width.max(1);
        let cell_height = mesh.mesh.cell_height.max(1);
        let mons_stencils = load_m3_visibility_stencils(archive);
        let visibility = crate::minimap::Visibility::with_stencils(
            i32::from(cell_width),
            i32::from(cell_height),
            &crate::minimap::M3_VISIBILITY_STENCILS,
        );
        let cursors = load_m3_cursor_images(&overlay, device, queue, archive);

        Self {
            overlay,
            scaler,
            cursor_scaler: None,
            defs,
            art,
            plle_art,
            scroll_up_art,
            scroll_down_art,
            portraits,
            ammo_icons,
            font_large,
            font_title,
            font_small,
            locale,
            strings,
            cell_width,
            cell_height,
            overhead_explored_only,
            overhead_scrolling,
            overhead_art_dims,
            overhead_window,
            overhead_source_rgba,
            overhead_overlay_rgba: Vec::new(),
            overhead_scroll: (0, 0),
            overhead_offset: (0, 0),
            overhead_overlay_dirty: overhead_explored_only,
            mons_stencils,
            visibility,
            visibility_initialized: false,
            visibility_rev: 0,
            last_vis_units_rev: None,
            last_vis_local_team: None,
            last_vis_sig: Vec::new(),
            vis_sig_scratch: Vec::new(),
            white,
            minimap_img,
            minimap_overlay_img: None,
            minimap_overlay_rgba: Vec::new(),
            minimap_overlay_key: None,
            minimap_overlay_has_content: false,
            last_minimap_dots: Vec::new(),
            minimap_dots_scratch: Vec::new(),
            last_minimap_dots_key: None,
            last_minimap_strokes: Vec::new(),
            minimap_strokes_scratch: Vec::new(),
            last_minimap_strokes_key: None,
            last_frustum_key: None,
            last_frustum_px: None,
            #[cfg(test)]
            minimap_overlay_uploads: 0,
            #[cfg(test)]
            scaled_layer_encodes: 0,
            #[cfg(test)]
            cursor_layer_encodes: 0,
            #[cfg(test)]
            visibility_sync_scans: 0,
            #[cfg(test)]
            minimap_dot_scans: 0,
            top_bar_img: None,
            top_bar_key: None,
            unit_set_img: None,
            unit_set_key: None,
            map_buttons_img: None,
            map_buttons_key: None,
            bottom_bar_img: None,
            bottom_bar_key: None,
            status_bar_img: None,
            status_bar_key: None,
            dialogue_history_img: None,
            dialogue_history_key: None,
            dialogue_history_max_scroll: 0,
            subtitle_img: None,
            subtitle_key: None,
            event_banner_img: None,
            event_banner_key: None,
            popup_img: None,
            popup_key: None,
            console_prompt_img: None,
            console_prompt_key: None,
            fps: crate::hud::FpsOverlay::default(),
            cursors,
            hovered: None,
            pressed: None,
            dragging_minimap: false,
            drawing_minimap: false,
            last_minimap_view: None,
            replay_hud_renderer: crate::replay_hud::ReplayHudRenderer::new(),
            dev_console_renderer: crate::dev_console::DevConsoleRenderer::new(),
        }
    }

    pub fn layout(&self, ui: UiScale) -> M3HudLayout {
        let aspect = f32::from(self.cell_width) / f32::from(self.cell_height.max(1));
        M3HudLayout::compute_for_ui(ui, &self.defs, aspect)
    }

    pub fn dialogue_history_max_scroll(&self) -> usize {
        self.dialogue_history_max_scroll
    }

    pub fn is_over_dialogue_history(
        &self,
        x: f32,
        y: f32,
        ui: UiScale,
        state: &M3HudState,
    ) -> bool {
        if !state.dialogue_history_open {
            return false;
        }
        let layout = self.layout(ui);
        let (lx, ly) = ui.to_logical(x, y);
        layout
            .dialogue_history_panel_rect(state.status_bar_visible, state.overhead_map_visible)
            .contains(lx, ly)
    }

    pub(super) fn button_for_action(action: M3HudAction) -> Option<HudButton> {
        match action {
            M3HudAction::TogglePause => Some(HudButton::Pause),
            M3HudAction::ToggleHints => Some(HudButton::Hints),
            M3HudAction::ToggleDialogueHistory => Some(HudButton::HistoryToggle),
            M3HudAction::ScrollDialogueHistory(delta) if delta > 0 => {
                Some(HudButton::HistoryScrollUp)
            }
            M3HudAction::ScrollDialogueHistory(delta) if delta < 0 => {
                Some(HudButton::HistoryScrollDown)
            }
            M3HudAction::ToggleOverheadMap => Some(HudButton::MapToggle),
            M3HudAction::ToggleMinimapPen => Some(HudButton::MapPencil),
            M3HudAction::ClearMinimapDrawings => Some(HudButton::MapEraser),
            M3HudAction::ToggleStatusBar => Some(HudButton::StatusToggle),
            M3HudAction::UnitSetButton(idx) => Some(HudButton::UnitSet(idx)),
            M3HudAction::BottomCommand(idx) => Some(HudButton::Bottom(idx)),
            _ => None,
        }
    }

    pub(super) fn minimap_point_explored(&self, lx: f32, ly: f32, view: MinimapView) -> bool {
        if !self.overhead_explored_only {
            return true;
        }
        let (win_w, win_h) = self.overhead_window;
        if win_w <= 0 || win_h <= 0 || self.overhead_overlay_rgba.is_empty() {
            return false;
        }
        let rw = view.rect.width().max(1) as f32;
        let rh = view.rect.height().max(1) as f32;
        let ox = (((lx - view.rect.left as f32) * win_w as f32) / rw).floor() as i32;
        let oy = (((ly - view.rect.top as f32) * win_h as f32) / rh).floor() as i32;
        if ox < 0 || oy < 0 || ox >= win_w || oy >= win_h {
            return false;
        }
        let idx = ((oy * win_w + ox) as usize) * 4 + 3;
        self.overhead_overlay_rgba.get(idx).copied().unwrap_or(0) > 0
    }

    pub(super) fn sync_visibility(&mut self, units: &[M3HudUnit], units_rev: u64, local_team: i16) {
        if units_rev != 0
            && self.visibility_initialized
            && self.last_vis_units_rev == Some(units_rev)
            && self.last_vis_local_team == Some(local_team)
        {
            return;
        }
        #[cfg(test)]
        {
            self.visibility_sync_scans = self.visibility_sync_scans.wrapping_add(1);
        }
        self.vis_sig_scratch.clear();
        for u in units {
            if u.is_ambient || (local_team >= 0 && u.team != local_team) {
                continue;
            }
            let stencil = if u.submerged {
                2
            } else {
                self.mons_stencils.get(&u.mons_tag).copied().unwrap_or(0)
            };
            if !(0..crate::minimap::M3_VISIBILITY_STENCILS.len() as i16).contains(&stencil) {
                continue;
            }
            let cx = u.cell_pos.0.floor() as i32;
            let cy = u.cell_pos.1.floor() as i32;
            self.vis_sig_scratch.push((cx, cy, stencil, u.controllable));
        }
        self.last_vis_units_rev = (units_rev != 0).then_some(units_rev);
        if self.visibility_initialized
            && self.last_vis_local_team == Some(local_team)
            && self.vis_sig_scratch == self.last_vis_sig
        {
            return;
        }
        self.last_vis_local_team = Some(local_team);
        std::mem::swap(&mut self.last_vis_sig, &mut self.vis_sig_scratch);
        self.visibility.reset_accumulating();
        let mut sum_owned = (0i32, 0i32);
        let mut count_owned = 0i32;
        let mut sum_other = (0i32, 0i32);
        let mut count_other = 0i32;
        for &(cx, cy, stencil, controllable) in &self.last_vis_sig {
            self.visibility.rasterize_cell(stencil as usize, cx, cy);
            if controllable {
                sum_owned.0 += cx;
                sum_owned.1 += cy;
                count_owned += 1;
            } else {
                sum_other.0 += cx;
                sum_other.1 += cy;
                count_other += 1;
            }
        }
        let center_override = if count_owned > 0 {
            Some((
                (sum_owned.0 / count_owned) as i16,
                (sum_owned.1 / count_owned) as i16,
            ))
        } else if count_other > 0 {
            Some((
                (sum_other.0 / count_other) as i16,
                (sum_other.1 / count_other) as i16,
            ))
        } else {
            None
        };
        self.visibility.commit_frame(center_override);
        self.visibility_initialized = true;
        self.visibility_rev = self.visibility_rev.wrapping_add(1);
        if self.overhead_explored_only {
            self.overhead_overlay_dirty = true;
        }
    }

    pub(super) fn rebuild_explored_overlay(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let Some(src) = self.overhead_source_rgba.as_deref() else {
            return;
        };
        let mw = i32::from(self.cell_width).max(1);
        let mh = i32::from(self.cell_height).max(1);
        let map_w = self.overhead_art_dims.0.max(1) as i32;
        let map_h = self.overhead_art_dims.1.max(1) as i32;
        let (win_w, win_h) = (
            self.overhead_window.0.clamp(1, map_w),
            self.overhead_window.1.clamp(1, map_h),
        );
        let step_x = (mw << 16) / map_w;
        let step_y = (mh << 16) / map_h;
        let (cx, cy) = (
            i32::from(self.visibility.center.0),
            i32::from(self.visibility.center.1),
        );
        let map_cx = (mw - cx) * map_w / mw;
        let map_cy = cy * map_h / mh;
        let sx = (map_cx - win_w / 2).clamp(0, (map_w - win_w).max(0));
        let sy = (map_cy - win_h / 2).clamp(0, (map_h - win_h).max(0));
        let copy_w = win_w.min(map_w - sx).max(0);
        let copy_h = win_h.min(map_h - sy).max(0);
        self.overhead_scroll = (sx as i16, sy as i16);

        let byte_len = (win_w as usize) * (win_h as usize) * 4;
        self.overhead_overlay_rgba.resize(byte_len, 0);
        self.overhead_overlay_rgba.fill(0);

        let (mut x0, mut x1, mut y0, mut y1) = (i16::MAX, i16::MIN, i16::MAX, i16::MIN);
        let mut acc_y = step_y * sy;
        for row in 0..copy_h {
            let cell_y = acc_y >> 16;
            let mut acc_x = (mw << 16) - 1 - sx * step_x;
            for x in 0..copy_w {
                let cell_x = acc_x >> 16;
                if self.visibility.is_explored(cell_x, cell_y) {
                    let src_i = (((row + sy) * map_w + sx + x) as usize) * 4;
                    let dst_i = ((row * win_w + x) as usize) * 4;
                    if let (Some(s), Some(d)) = (
                        src.get(src_i..src_i + 4),
                        self.overhead_overlay_rgba.get_mut(dst_i..dst_i + 4),
                    ) {
                        d.copy_from_slice(s);
                    }
                    let (xi, ri) = (x as i16, row as i16);
                    x0 = x0.min(xi);
                    x1 = x1.max(xi);
                    y0 = y0.min(ri);
                    y1 = y1.max(ri);
                }
                acc_x -= step_x;
            }
            acc_y += step_y;
        }

        let (w_us, h_us) = (win_w as usize, win_h as usize);
        if w_us >= 8 && h_us >= 8 {
            for (k, &n) in crate::minimap::CORNER_ROWS.iter().enumerate() {
                for (row, left) in [
                    (k, 0),
                    (h_us - 1 - k, 0),
                    (k, w_us - n),
                    (h_us - 1 - k, w_us - n),
                ] {
                    for x in left..(left + n).min(w_us) {
                        let dst_i = (row * w_us + x) * 4;
                        self.overhead_overlay_rgba[dst_i..dst_i + 4].fill(0);
                    }
                }
            }
        }

        self.overhead_offset = if x0 <= x1 && y0 <= y1 {
            crate::minimap::centring_offset(copy_w, copy_h, (x0, x1), (y0, y1))
        } else {
            (0, 0)
        };

        let w = win_w as u32;
        let h = win_h as u32;
        match self.minimap_img.as_ref() {
            Some(img) if img.width == w && img.height == h => {
                OverlayRenderer::update_image(queue, img, &self.overhead_overlay_rgba);
            }
            _ => {
                self.minimap_img = Some(self.overlay.create_image_filtered(
                    device,
                    queue,
                    w,
                    h,
                    &self.overhead_overlay_rgba,
                    true,
                ));
            }
        }
        self.overhead_overlay_dirty = false;
    }

    pub fn on_mouse_down(
        &mut self,
        x: f32,
        y: f32,
        ui: UiScale,
        state: &M3HudState,
    ) -> M3HudAction {
        let layout = self.layout(ui);
        let (lx, ly) = ui.to_logical(x, y);
        let action = layout.hit_test_with_minimap(
            lx as f32,
            ly as f32,
            state.overhead_map_visible,
            state.status_bar_visible,
            state.dialogue_history_open,
            self.cell_width,
            self.cell_height,
            self.last_minimap_view,
        );
        self.hovered = Self::button_for_action(action);
        if let Some(btn) = self.hovered {
            self.pressed = Some(btn);
            return M3HudAction::Consumed;
        }
        if let M3HudAction::MinimapJump { cell_x, cell_y } = action {
            if let Some(view) = self.last_minimap_view
                && !self.minimap_point_explored(lx as f32, ly as f32, view)
            {
                return M3HudAction::None;
            }
            if state.minimap_pen_active {
                self.drawing_minimap = true;
                return M3HudAction::MinimapDrawStart { cell_x, cell_y };
            }
            self.dragging_minimap = true;
        }
        action
    }

    pub fn on_mouse_move(
        &mut self,
        x: f32,
        y: f32,
        ui: UiScale,
        state: &M3HudState,
    ) -> M3HudAction {
        let layout = self.layout(ui);
        let (lx, ly) = ui.to_logical(x, y);
        let (lx_f, ly_f) = (lx as f32, ly as f32);
        if self.drawing_minimap && state.overhead_map_visible && state.minimap_pen_active {
            let mm_view = self
                .last_minimap_view
                .unwrap_or_else(|| MinimapView::full(layout.minimap, self.overhead_art_dims));
            let clamped_x = lx_f.clamp(mm_view.rect.left as f32, (mm_view.rect.right - 1) as f32);
            let clamped_y = ly_f.clamp(mm_view.rect.top as f32, (mm_view.rect.bottom - 1) as f32);
            if let Some((cell_x, cell_y)) =
                mm_view.px_to_cell(clamped_x, clamped_y, self.cell_width, self.cell_height)
            {
                return M3HudAction::MinimapDrawPoint { cell_x, cell_y };
            }
        }
        if self.dragging_minimap && state.overhead_map_visible {
            let mm_view = self
                .last_minimap_view
                .unwrap_or_else(|| MinimapView::full(layout.minimap, self.overhead_art_dims));
            let clamped_x = lx_f.clamp(mm_view.rect.left as f32, (mm_view.rect.right - 1) as f32);
            let clamped_y = ly_f.clamp(mm_view.rect.top as f32, (mm_view.rect.bottom - 1) as f32);
            if let Some((cell_x, cell_y)) =
                mm_view.px_to_cell(clamped_x, clamped_y, self.cell_width, self.cell_height)
            {
                return M3HudAction::MinimapJump { cell_x, cell_y };
            }
        }
        let hit = layout.hit_test_with_minimap(
            lx_f,
            ly_f,
            state.overhead_map_visible,
            state.status_bar_visible,
            state.dialogue_history_open,
            self.cell_width,
            self.cell_height,
            self.last_minimap_view,
        );
        self.hovered = Self::button_for_action(hit);
        M3HudAction::None
    }

    pub fn on_mouse_up(&mut self, x: f32, y: f32, ui: UiScale, state: &M3HudState) -> M3HudAction {
        let was_drawing = self.drawing_minimap;
        self.dragging_minimap = false;
        self.drawing_minimap = false;
        let Some(pressed) = self.pressed.take() else {
            return if was_drawing {
                M3HudAction::Consumed
            } else {
                M3HudAction::None
            };
        };
        let layout = self.layout(ui);
        let (lx, ly) = ui.to_logical(x, y);
        let hit = layout.hit_test_with_minimap(
            lx as f32,
            ly as f32,
            state.overhead_map_visible,
            state.status_bar_visible,
            state.dialogue_history_open,
            self.cell_width,
            self.cell_height,
            self.last_minimap_view,
        );
        self.hovered = Self::button_for_action(hit);
        match (pressed, hit) {
            (HudButton::Pause, M3HudAction::TogglePause) => M3HudAction::TogglePause,
            (HudButton::Hints, M3HudAction::ToggleHints) => M3HudAction::ToggleHints,
            (HudButton::HistoryToggle, M3HudAction::ToggleDialogueHistory) => {
                M3HudAction::ToggleDialogueHistory
            }
            (HudButton::HistoryScrollUp, M3HudAction::ScrollDialogueHistory(d)) if d > 0 => {
                M3HudAction::ScrollDialogueHistory(d)
            }
            (HudButton::HistoryScrollDown, M3HudAction::ScrollDialogueHistory(d)) if d < 0 => {
                M3HudAction::ScrollDialogueHistory(d)
            }
            (HudButton::MapToggle, M3HudAction::ToggleOverheadMap) => {
                M3HudAction::ToggleOverheadMap
            }
            (HudButton::MapPencil, M3HudAction::ToggleMinimapPen) => M3HudAction::ToggleMinimapPen,
            (HudButton::MapEraser, M3HudAction::ClearMinimapDrawings) => {
                M3HudAction::ClearMinimapDrawings
            }
            (HudButton::StatusToggle, M3HudAction::ToggleStatusBar) => M3HudAction::ToggleStatusBar,
            (HudButton::UnitSet(a), M3HudAction::UnitSetButton(b)) if a == b => {
                M3HudAction::UnitSetButton(a)
            }
            (HudButton::Bottom(a), M3HudAction::BottomCommand(b)) if a == b => {
                M3HudAction::BottomCommand(a)
            }
            _ => M3HudAction::Consumed,
        }
    }

    pub fn cancel_input(&mut self) {
        self.hovered = None;
        self.pressed = None;
        self.dragging_minimap = false;
        self.drawing_minimap = false;
    }

    pub(super) fn upload_or_update_argb(
        overlay: &OverlayRenderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        slot: &mut Option<OverlayImage>,
        bmp: &Bitmap32,
        linear: bool,
    ) {
        let w = bmp.width.max(1) as u32;
        let h = bmp.height.max(1) as u32;
        let mut rgba = Vec::with_capacity(bmp.pixels.len() * 4);
        for &px in &bmp.pixels {
            rgba.push(((px >> 16) & 0xff) as u8);
            rgba.push(((px >> 8) & 0xff) as u8);
            rgba.push((px & 0xff) as u8);
            rgba.push(((px >> 24) & 0xff) as u8);
        }
        match slot {
            Some(img) if img.width == w && img.height == h => {
                OverlayRenderer::update_image(queue, img, &rgba);
            }
            _ => {
                *slot = Some(overlay.create_image_filtered(device, queue, w, h, &rgba, linear));
            }
        }
    }

    pub(super) fn upload_or_update(
        overlay: &OverlayRenderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        slot: &mut Option<OverlayImage>,
        bmp: &Bitmap32,
        linear: bool,
        transparent_black: bool,
    ) {
        let w = bmp.width.max(1) as u32;
        let h = bmp.height.max(1) as u32;
        let mut rgba = bmp.to_rgba();
        if transparent_black {
            for px in rgba.as_chunks_mut::<4>().0 {
                if px[0] == 0 && px[1] == 0 && px[2] == 0 {
                    px[3] = 0;
                }
            }
        }
        match slot {
            Some(img) if img.width == w && img.height == h => {
                OverlayRenderer::update_image(queue, img, &rgba);
            }
            _ => {
                *slot = Some(overlay.create_image_filtered(device, queue, w, h, &rgba, linear));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        ui: UiScale,
        ui_filter: Option<UiFilter>,
        camera: &Camera,
        state: &M3HudState,
    ) {
        self.render_with_replay_hud(
            device, queue, encoder, target, ui, ui_filter, camera, state, None, None,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_with_replay_hud(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        ui: UiScale,
        ui_filter: Option<UiFilter>,
        camera: &Camera,
        state: &M3HudState,
        replay_hud: Option<(
            &crate::replay_hud::ReplayHudState,
            &crate::replay_hud::ReplayStatsSnapshot,
            &crate::replay_hud::KillFeedLog,
        )>,
        dev_console: Option<(
            &crate::dev_console::DevConsole,
            bool,
            crate::dev_console::ConsoleStatus<'_>,
        )>,
    ) {
        let viewport = ui.window;
        let layout = self.layout(ui);

        let top_bar_logical_w = ((layout.top_bar.width() as f32) / layout.scale).round() as i32;
        let pause_hovered = self.hovered == Some(HudButton::Pause);
        let pause_pressed = self.pressed == Some(HudButton::Pause);
        let hints_hovered = self.hovered == Some(HudButton::Hints);
        let hints_pressed = self.pressed == Some(HudButton::Hints);
        let history_hovered = self.hovered == Some(HudButton::HistoryToggle);
        let history_pressed = self.pressed == Some(HudButton::HistoryToggle);
        if !self.top_bar_key.as_ref().is_some_and(|k| {
            k.matches(
                top_bar_logical_w,
                &state.title_lines,
                state.selected_summary.as_ref(),
                pause_hovered,
                pause_pressed,
                hints_hovered,
                hints_pressed,
                history_hovered,
                history_pressed,
                state.paused,
                state.hints_open,
                state.dialogue_history_open,
                state.inventory_open,
                state.carried_artifact_text.as_deref(),
            )
        }) {
            let portrait_art = state.selected_summary.as_ref().and_then(|s| {
                s.portrait_tag
                    .and_then(|id| self.portraits.get(&id))
                    .or_else(|| self.portraits.get(&UPIC_ID))
            });
            let ammo_icon_art = state
                .selected_summary
                .as_ref()
                .and_then(|s| s.ammo_icon)
                .and_then(|(id, _)| self.ammo_icons.get(&id));
            let inventory_text = if state.inventory_open {
                Some(
                    state
                        .carried_artifact_text
                        .as_deref()
                        .unwrap_or("Inventory: Empty"),
                )
            } else {
                state.carried_artifact_text.as_deref()
            };
            let bmp = render_top_bar_bitmap_with_history(
                top_bar_logical_w,
                &self.defs,
                self.art.as_ref(),
                self.scroll_up_art.as_ref(),
                self.scroll_down_art.as_ref(),
                portrait_art,
                ammo_icon_art,
                self.font_large.as_ref(),
                self.font_title.as_ref(),
                self.font_small.as_ref(),
                &self.locale,
                &self.strings,
                &state.title_lines,
                state.selected_summary.as_ref(),
                pause_hovered,
                pause_pressed,
                hints_hovered,
                hints_pressed,
                history_hovered,
                history_pressed,
                state.paused,
                state.hints_open,
                state.dialogue_history_open,
                inventory_text,
            );
            Self::upload_or_update(
                &self.overlay,
                device,
                queue,
                &mut self.top_bar_img,
                &bmp,
                true,
                false,
            );
            self.top_bar_key = Some(TopBarKey {
                width: top_bar_logical_w,
                title_lines: state.title_lines.clone(),
                selected_summary: state.selected_summary.clone(),
                pause_hovered,
                pause_pressed,
                hints_hovered,
                hints_pressed,
                history_hovered,
                history_pressed,
                paused: state.paused,
                hints_open: state.hints_open,
                dialogue_history_open: state.dialogue_history_open,
                inventory_open: state.inventory_open,
                carried_artifact_text: state.carried_artifact_text.clone(),
            });
        }

        let unit_set_hovered = match self.hovered {
            Some(HudButton::UnitSet(i)) => Some(i),
            _ => None,
        };
        let unit_set_pressed = match self.pressed {
            Some(HudButton::UnitSet(i)) => Some(i),
            _ => None,
        };
        let unit_set_key = UnitSetKey {
            active: state.active_unit_set,
            populated: state.populated_unit_sets,
            hovered: unit_set_hovered,
            pressed: unit_set_pressed,
        };
        if self.unit_set_key.as_ref() != Some(&unit_set_key) {
            let bmp = render_unit_set_bitmap(
                &self.defs,
                self.art.as_ref(),
                self.font_small.as_ref(),
                &self.locale,
                &self.strings,
                unit_set_key.active,
                unit_set_key.populated,
                unit_set_key.hovered,
                unit_set_key.pressed,
            );
            Self::upload_or_update(
                &self.overlay,
                device,
                queue,
                &mut self.unit_set_img,
                &bmp,
                true,
                true,
            );
            self.unit_set_key = Some(unit_set_key);
        }

        let map_key = MapButtonsKey {
            map_visible: state.overhead_map_visible,
            map_hovered: self.hovered == Some(HudButton::MapToggle),
            map_pressed: self.pressed == Some(HudButton::MapToggle),
            pencil_active: state.minimap_pen_active && state.overhead_map_visible,
            pencil_hovered: self.hovered == Some(HudButton::MapPencil),
            pencil_pressed: self.pressed == Some(HudButton::MapPencil),
            eraser_hovered: self.hovered == Some(HudButton::MapEraser),
            eraser_pressed: self.pressed == Some(HudButton::MapEraser),
            status_visible: state.status_bar_visible,
            status_hovered: self.hovered == Some(HudButton::StatusToggle),
            status_pressed: self.pressed == Some(HudButton::StatusToggle),
        };
        if self.map_buttons_key.as_ref() != Some(&map_key) {
            let bmp = render_map_buttons_bitmap(&self.defs, self.art.as_ref(), &map_key);
            Self::upload_or_update(
                &self.overlay,
                device,
                queue,
                &mut self.map_buttons_img,
                &bmp,
                true,
                true,
            );
            self.map_buttons_key = Some(map_key);
        }

        let bottom_hovered = match self.hovered {
            Some(HudButton::Bottom(i)) => Some(i),
            _ => None,
        };
        let bottom_pressed = match self.pressed {
            Some(HudButton::Bottom(i)) => Some(i),
            _ => None,
        };
        let bottom_key = BottomBarKey {
            active: state.active_bottom_button,
            hovered: bottom_hovered,
            pressed: bottom_pressed,
        };
        if self.bottom_bar_key.as_ref() != Some(&bottom_key) {
            let bmp = render_bottom_bar_bitmap(
                &self.defs,
                self.art.as_ref(),
                bottom_key.active,
                bottom_key.hovered,
                bottom_key.pressed,
            );
            Self::upload_or_update(
                &self.overlay,
                device,
                queue,
                &mut self.bottom_bar_img,
                &bmp,
                true,
                true,
            );
            self.bottom_bar_key = Some(bottom_key);
        }

        if state.status_bar_visible {
            let mission_title = state.title_lines.first().map_or("", String::as_str);
            if !self.status_bar_key.as_ref().is_some_and(|k| {
                k.matches(mission_title, &state.team_name, state.team_vitality_pct)
            }) {
                let bmp = render_status_bar_bitmap(
                    self.plle_art.as_ref(),
                    self.scroll_up_art.as_ref(),
                    self.scroll_down_art.as_ref(),
                    self.font_small.as_ref().or(self.font_title.as_ref()),
                    &self.locale,
                    mission_title,
                    &state.team_name,
                    state.team_vitality_pct,
                );
                Self::upload_or_update_argb(
                    &self.overlay,
                    device,
                    queue,
                    &mut self.status_bar_img,
                    &bmp,
                    true,
                );
                self.status_bar_key = Some(StatusBarKey {
                    mission_title: mission_title.to_owned(),
                    team_name: state.team_name.clone(),
                    team_vitality_pct: state.team_vitality_pct,
                });
            }
        }

        let dialogue_panel_rect = if state.dialogue_history_open {
            let panel = layout
                .dialogue_history_panel_rect(state.status_bar_visible, state.overhead_map_visible);
            let pw = panel.width();
            let ph = panel.height();
            let vw = layout.viewport.0 as i32;
            let up_hovered = self.hovered == Some(HudButton::HistoryScrollUp);
            let up_pressed = self.pressed == Some(HudButton::HistoryScrollUp);
            let down_hovered = self.hovered == Some(HudButton::HistoryScrollDown);
            let down_pressed = self.pressed == Some(HudButton::HistoryScrollDown);
            if !self.dialogue_history_key.as_ref().is_some_and(|k| {
                k.matches(
                    pw,
                    ph,
                    vw,
                    &state.dialogue_history,
                    state.dialogue_history_scroll,
                    up_hovered,
                    up_pressed,
                    down_hovered,
                    down_pressed,
                )
            }) {
                let (bmp, max_scroll) = render_dialogue_history_bitmap(
                    pw,
                    ph,
                    layout.scale,
                    vw,
                    self.art.as_ref(),
                    self.scroll_up_art.as_ref(),
                    self.scroll_down_art.as_ref(),
                    self.font_large.as_ref(),
                    self.font_title.as_ref(),
                    self.font_small.as_ref(),
                    &self.locale,
                    &state.dialogue_history,
                    state.dialogue_history_scroll,
                    up_hovered,
                    up_pressed,
                    down_hovered,
                    down_pressed,
                );
                Self::upload_or_update(
                    &self.overlay,
                    device,
                    queue,
                    &mut self.dialogue_history_img,
                    &bmp,
                    false,
                    false,
                );
                self.dialogue_history_max_scroll = max_scroll;
                self.dialogue_history_key = Some(DialogueHistoryKey {
                    width: pw,
                    height: ph,
                    viewport_width: vw,
                    history: state.dialogue_history.clone(),
                    scroll_offset: state.dialogue_history_scroll,
                    up_hovered,
                    up_pressed,
                    down_hovered,
                    down_pressed,
                });
            }
            Some(panel)
        } else {
            None
        };

        if let Some(sub) = state.subtitle.as_deref().filter(|s| !s.is_empty()) {
            let sub_w = layout.subtitle_bar.width();
            let sub_base_h = layout.subtitle_bar.height();
            if !self
                .subtitle_key
                .as_ref()
                .is_some_and(|k| k.matches(sub_w, sub_base_h, sub))
            {
                let sub_font = select_status_body_font(
                    sub_w,
                    self.font_small.as_ref(),
                    self.font_title.as_ref(),
                    self.font_large.as_ref(),
                );
                let sub_h = subtitle_bitmap_height(sub_w, sub_base_h, sub_font, &self.locale, sub);
                let bmp = render_subtitle_bitmap(sub_w, sub_h, sub_font, &self.locale, sub);
                Self::upload_or_update(
                    &self.overlay,
                    device,
                    queue,
                    &mut self.subtitle_img,
                    &bmp,
                    false,
                    false,
                );
                self.subtitle_key = Some(SubtitleKey {
                    width: sub_w,
                    height: sub_base_h,
                    text: sub.to_owned(),
                });
            }
        }

        if let Some(banner) = state.event_banner.as_deref().filter(|s| !s.is_empty()) {
            let banner_w = layout.event_banner_bar.width();
            let banner_base_h = layout.event_banner_bar.height();
            if !self
                .event_banner_key
                .as_ref()
                .is_some_and(|k| k.matches(banner_w, banner_base_h, banner))
            {
                let banner_font = select_status_body_font(
                    banner_w,
                    self.font_small.as_ref(),
                    self.font_title.as_ref(),
                    self.font_large.as_ref(),
                );
                let banner_h =
                    event_banner_bitmap_height(banner_base_h, banner_font, &self.locale, banner);
                let bmp = render_event_banner_bitmap(
                    banner_w,
                    banner_h,
                    banner_font,
                    &self.locale,
                    banner,
                );
                Self::upload_or_update(
                    &self.overlay,
                    device,
                    queue,
                    &mut self.event_banner_img,
                    &bmp,
                    false,
                    false,
                );
                self.event_banner_key = Some(SubtitleKey {
                    width: banner_w,
                    height: banner_base_h,
                    text: banner.to_owned(),
                });
            }
        }

        if let Some(popup) = state.popup.as_ref().filter(|p| p.text_alpha > 0) {
            if !self
                .popup_key
                .as_ref()
                .is_some_and(|k| k.matches(layout.viewport, &popup.title, popup.value.as_deref()))
            {
                let popup_font = select_status_body_font(
                    layout.viewport.0 as i32,
                    self.font_small.as_ref(),
                    self.font_title.as_ref(),
                    self.font_large.as_ref(),
                );
                let band = popup_band_rect(
                    &layout,
                    popup_font,
                    &self.locale,
                    &popup.title,
                    popup.value.as_deref(),
                );
                let (w, h, rgba) = render_popup_rgba(
                    band.width(),
                    band.height(),
                    popup_font,
                    &self.locale,
                    &popup.title,
                    popup.value.as_deref(),
                );
                let img = self.overlay.create_image(device, queue, w, h, &rgba);
                self.popup_img = Some((band, img));
                self.popup_key = Some(PopupKey {
                    viewport: layout.viewport,
                    title: popup.title.clone(),
                    value: popup.value.clone(),
                });
            }
        } else if self.popup_key.is_some() {
            self.popup_img = None;
            self.popup_key = None;
        }

        if let Some((left, right)) = state
            .console_prompt
            .as_ref()
            .filter(|(l, r)| !l.is_empty() || !r.is_empty())
        {
            if !self
                .console_prompt_key
                .as_ref()
                .is_some_and(|k| k.matches(layout.viewport, left, Some(right.as_str())))
            {
                let prompt_font = select_status_body_font(
                    layout.viewport.0 as i32,
                    self.font_small.as_ref(),
                    self.font_title.as_ref(),
                    self.font_large.as_ref(),
                );
                let base_band = layout.console_prompt_bar;
                let prompt_h = console_prompt_height(
                    base_band.height(),
                    prompt_font,
                    &self.locale,
                    left,
                    right,
                );
                let band = Rect::new(
                    (base_band.bottom - prompt_h).max(0),
                    base_band.left,
                    base_band.bottom,
                    base_band.right,
                );
                let (w, h, rgba) = render_popup_rgba(
                    band.width(),
                    band.height(),
                    prompt_font,
                    &self.locale,
                    left,
                    Some(right.as_str()),
                );
                let img = self.overlay.create_image(device, queue, w, h, &rgba);
                self.console_prompt_img = Some((band, img));
                self.console_prompt_key = Some(PopupKey {
                    viewport: layout.viewport,
                    title: left.clone(),
                    value: Some(right.clone()),
                });
            }
        } else if self.console_prompt_key.is_some() {
            self.console_prompt_img = None;
            self.console_prompt_key = None;
        }

        self.sync_visibility(&state.units, state.units_rev, state.local_team);
        if state.overhead_map_visible && self.overhead_explored_only && self.overhead_overlay_dirty
        {
            self.rebuild_explored_overlay(device, queue);
        }

        let mut world_draws: Vec<OverlayDraw<'_>> = Vec::new();
        let aspect = viewport.0 as f32 / viewport.1.max(1) as f32;

        if let Some([x0, y0, x1, y1]) = state.selection_box {
            let l = x0.min(x1).round() as i32;
            let t = y0.min(y1).round() as i32;
            let r = x0.max(x1).round() as i32;
            let b = y0.max(y1).round() as i32;
            let w = (r - l).max(1);
            let h = (b - t).max(1);
            let stroke = ui.factor.round().max(1.0) as i32;
            let box_color = [64, 240, 64];
            world_draws.push(OverlayDraw::fill(
                OverlayLayer::PostRasterization(1),
                &self.white,
                [l, t, w, stroke],
                box_color,
                220,
            ));
            world_draws.push(OverlayDraw::fill(
                OverlayLayer::PostRasterization(1),
                &self.white,
                [l, b, w, stroke],
                box_color,
                220,
            ));
            world_draws.push(OverlayDraw::fill(
                OverlayLayer::PostRasterization(1),
                &self.white,
                [l, t, stroke, h],
                box_color,
                220,
            ));
            world_draws.push(OverlayDraw::fill(
                OverlayLayer::PostRasterization(1),
                &self.white,
                [r, t, stroke, h + stroke],
                box_color,
                220,
            ));
        }

        if let Some((p0, p1)) = state.formation_line {
            let vp_rect = Rect::new(0, 0, viewport.1 as i32, viewport.0 as i32);
            push_line_draws(
                &mut world_draws,
                &self.white,
                (p0[0].round() as i32, p0[1].round() as i32),
                (p1[0].round() as i32, p1[1].round() as i32),
                [240, 224, 64],
                220,
                vp_rect,
            );
        }

        let visible_replay_hud = replay_hud.filter(|(rstate, _, _)| rstate.visible);
        let logical_vp = (ui.logical.0 as i32, ui.logical.1 as i32);
        if let Some((rstate, rstats, rkill_feed)) = visible_replay_hud {
            let font = self.font_small.as_ref().or(self.font_title.as_ref());
            self.replay_hud_renderer.update(
                &self.overlay,
                device,
                queue,
                logical_vp.0,
                logical_vp.1,
                rstate,
                rstats,
                rkill_feed,
                font,
                Some(&self.locale),
            );
        }
        let visible_console = dev_console.filter(|(c, _, _)| c.is_open());
        if let Some((console, _, status)) = visible_console {
            let font = self.font_small.as_ref().or(self.font_title.as_ref());
            let top_bar_height = layout
                .top_bar
                .bottom
                .max(layout.unit_set_bar.bottom)
                .max(layout.map_bar.bottom)
                .max(0);
            self.dev_console_renderer.update(
                &self.overlay,
                device,
                queue,
                logical_vp.0,
                logical_vp.1,
                top_bar_height,
                console,
                status,
                font,
                Some(&self.locale),
            );
        }

        let mut hud_draws: Vec<OverlayDraw<'_>> = Vec::with_capacity(16);
        let mut minimap_bottom: Option<i32> = None;

        if state.overhead_map_visible {
            let mm_view = if self.overhead_explored_only {
                MinimapView::compute_explored(
                    &layout,
                    ui,
                    self.overhead_scrolling,
                    self.overhead_art_dims,
                    self.overhead_window,
                    self.overhead_scroll,
                    self.overhead_offset,
                )
            } else {
                MinimapView::full(layout.minimap, self.overhead_art_dims)
            };
            self.last_minimap_view = Some(mm_view);
            let mm = mm_view.rect;
            minimap_bottom = Some(mm_view.base_bottom);
            let map_cell_to_px = |cell_x: f32, cell_y: f32| -> (i32, i32) {
                mm_view.cell_to_px(cell_x, cell_y, self.cell_width, self.cell_height)
            };
            if let Some(img) = self.minimap_img.as_ref() {
                hud_draws.push(OverlayDraw {
                    layer: OverlayLayer::PostRasterization(3),
                    image: img,
                    src: mm_view.src,
                    dst: [mm.left, mm.top, mm.width(), mm.height()],
                    alpha: OVERHEAD_MAP_ALPHA,
                    tint: [255, 255, 255],
                });
            } else if !self.overhead_explored_only {
                hud_draws.push(OverlayDraw::fill(
                    OverlayLayer::PostRasterization(4),
                    &self.white,
                    [mm.left - 2, mm.top - 2, mm.width() + 4, mm.height() + 4],
                    MINIMAP_BORDER_COLOR,
                    180,
                ));
            }
            let mm_w = mm.width().max(1);
            let mm_h = mm.height().max(1);
            let local_team = state.local_team;
            let dots_key = MinimapDotsKey {
                units_rev: state.units_rev,
                visibility_rev: self.visibility_rev,
                local_team,
                rect: mm,
                src: mm_view.src,
            };
            let dots_skipped = state.units_rev != 0 && self.last_minimap_dots_key == Some(dots_key);
            let dots_unchanged = if dots_skipped {
                true
            } else {
                #[cfg(test)]
                {
                    self.minimap_dot_scans = self.minimap_dot_scans.wrapping_add(1);
                }
                self.minimap_dots_scratch.clear();
                for u in &state.units {
                    if u.is_ambient || (local_team >= 0 && u.submerged && u.team != local_team) {
                        continue;
                    }
                    if local_team >= 0 && u.team != local_team {
                        let cx = u.cell_pos.0.floor() as i32;
                        let cy = u.cell_pos.1.floor() as i32;
                        if !self.visibility.is_visible(cx, cy) {
                            continue;
                        }
                    }
                    let (px, py) = map_cell_to_px(u.cell_pos.0, u.cell_pos.1);
                    if !mm.contains(px, py) {
                        continue;
                    }
                    let dot_sz = if u.selected { 4 } else { 2 };
                    self.minimap_dots_scratch.push((
                        px,
                        py,
                        dot_sz,
                        minimap_unit_dot_color(u.team, local_team, u.controllable),
                    ));
                }
                self.minimap_dots_scratch == self.last_minimap_dots
            };

            let strokes_key = MinimapStrokesKey {
                strokes_rev: state.minimap_strokes_rev,
                rect: mm,
                src: mm_view.src,
            };
            let strokes_skipped = (state.minimap_strokes.is_empty()
                && self.last_minimap_strokes.is_empty())
                || (state.minimap_strokes_rev != 0
                    && self.last_minimap_strokes_key == Some(strokes_key));
            let strokes_unchanged = if strokes_skipped {
                true
            } else {
                self.minimap_strokes_scratch.clear();
                for stroke in &state.minimap_strokes {
                    if stroke.len() == 1 {
                        let (px, py) = map_cell_to_px(stroke[0].0, stroke[0].1);
                        if mm.contains(px, py) {
                            self.minimap_strokes_scratch
                                .push(MinimapStrokeDraw::Dot((px, py)));
                        }
                    } else {
                        for seg in stroke.windows(2) {
                            let p0 = map_cell_to_px(seg[0].0, seg[0].1);
                            let p1 = map_cell_to_px(seg[1].0, seg[1].1);
                            self.minimap_strokes_scratch
                                .push(MinimapStrokeDraw::Segment(p0, p1));
                        }
                    }
                }
                self.minimap_strokes_scratch == self.last_minimap_strokes
            };

            let frustum_key = MinimapFrustumKey {
                target: [
                    camera.target[0].to_bits(),
                    camera.target[1].to_bits(),
                    camera.target[2].to_bits(),
                ],
                distance: camera.distance.to_bits(),
                yaw: camera.yaw.to_bits(),
                pitch: camera.pitch.to_bits(),
                aspect: aspect.to_bits(),
                rect: mm,
                src: mm_view.src,
            };
            let frustum_px = if self.last_frustum_key == Some(frustum_key) {
                self.last_frustum_px
            } else {
                let computed =
                    project_camera_frustum_cells(camera, aspect, self.cell_width, self.cell_height)
                        .map(|corners| {
                            std::array::from_fn(|i| map_cell_to_px(corners[i].0, corners[i].1))
                        });
                self.last_frustum_key = Some(frustum_key);
                self.last_frustum_px = computed;
                computed
            };
            let overlay_key = MinimapOverlayKey {
                rect: mm,
                src: mm_view.src,
                frustum_px,
            };
            let cache_hit = self.minimap_overlay_key == Some(overlay_key)
                && dots_unchanged
                && strokes_unchanged
                && (!self.minimap_overlay_has_content
                    || self
                        .minimap_overlay_img
                        .as_ref()
                        .is_some_and(|img| img.width == mm_w as u32 && img.height == mm_h as u32));

            if !cache_hit {
                if !dots_skipped {
                    std::mem::swap(&mut self.last_minimap_dots, &mut self.minimap_dots_scratch);
                }
                if !strokes_skipped {
                    std::mem::swap(
                        &mut self.last_minimap_strokes,
                        &mut self.minimap_strokes_scratch,
                    );
                }
                self.minimap_overlay_key = Some(overlay_key);
                let byte_len = (mm_w as usize) * (mm_h as usize) * 4;
                self.minimap_overlay_rgba.resize(byte_len, 0);
                self.minimap_overlay_rgba.fill(0);
                let origin = (mm.left, mm.top);
                let mut has_minimap_overlay = false;

                for &(px, py, dot_sz, color) in &self.last_minimap_dots {
                    rasterize_minimap_rect(
                        &mut self.minimap_overlay_rgba,
                        mm_w,
                        mm_h,
                        px - origin.0 - dot_sz / 2,
                        py - origin.1 - dot_sz / 2,
                        dot_sz,
                        color,
                        245,
                    );
                    has_minimap_overlay = true;
                }
                for &stroke_draw in &self.last_minimap_strokes {
                    match stroke_draw {
                        MinimapStrokeDraw::Dot((px, py)) => {
                            rasterize_minimap_rect(
                                &mut self.minimap_overlay_rgba,
                                mm_w,
                                mm_h,
                                px - origin.0 - 1,
                                py - origin.1 - 1,
                                2,
                                MINIMAP_PEN_COLOR,
                                235,
                            );
                            has_minimap_overlay = true;
                        }
                        MinimapStrokeDraw::Segment(p0, p1) => {
                            if rasterize_minimap_line(
                                &mut self.minimap_overlay_rgba,
                                mm_w,
                                mm_h,
                                origin,
                                p0,
                                p1,
                                MINIMAP_PEN_COLOR,
                                235,
                                mm,
                                2,
                            ) {
                                has_minimap_overlay = true;
                            }
                        }
                    }
                }
                if let Some(pts) = frustum_px {
                    for i in 0..4 {
                        if rasterize_minimap_line(
                            &mut self.minimap_overlay_rgba,
                            mm_w,
                            mm_h,
                            origin,
                            pts[i],
                            pts[(i + 1) % 4],
                            FRUSTUM_COLOR,
                            230,
                            mm,
                            1,
                        ) {
                            has_minimap_overlay = true;
                        }
                    }
                }
                self.minimap_overlay_has_content = has_minimap_overlay;
                if has_minimap_overlay {
                    let w = mm_w as u32;
                    let h = mm_h as u32;
                    match self.minimap_overlay_img.as_ref() {
                        Some(img) if img.width == w && img.height == h => {
                            OverlayRenderer::update_image(queue, img, &self.minimap_overlay_rgba);
                        }
                        _ => {
                            self.minimap_overlay_img = Some(self.overlay.create_image_filtered(
                                device,
                                queue,
                                w,
                                h,
                                &self.minimap_overlay_rgba,
                                false,
                            ));
                        }
                    }
                    #[cfg(test)]
                    {
                        self.minimap_overlay_uploads = self.minimap_overlay_uploads.wrapping_add(1);
                    }
                }
            }
            self.last_minimap_dots_key = (state.units_rev != 0).then_some(dots_key);
            self.last_minimap_strokes_key = (state.minimap_strokes_rev != 0).then_some(strokes_key);
            if self.minimap_overlay_has_content
                && let Some(img) = self.minimap_overlay_img.as_ref()
            {
                hud_draws.push(OverlayDraw {
                    layer: OverlayLayer::PostRasterization(2),
                    image: img,
                    src: [0, 0, mm_w, mm_h],
                    dst: [mm.left, mm.top, mm_w, mm_h],
                    alpha: 255,
                    tint: [255, 255, 255],
                });
            }
        }

        let fps_frame = fps_frame_rect(&layout, minimap_bottom);
        let fps_font = select_status_body_font(
            ui.logical.0 as i32,
            self.font_small.as_ref(),
            self.font_title.as_ref(),
            self.font_large.as_ref(),
        );
        self.fps.update(
            &self.overlay,
            device,
            queue,
            state.fps_text.as_deref().map(str::as_bytes),
            fps_frame,
            |text| {
                let family = fps_font?;
                let (band, black, white) =
                    crate::hud::fps_text_image(family, STYLE_PLAIN, &self.locale, text, fps_frame);
                Some((band, crate::command_bar::coverage_rgba(&black, &white)))
            },
        );
        if let Some(draw) = self.fps.draw() {
            hud_draws.push(draw);
        }

        if let Some(img) = self.top_bar_img.as_ref() {
            let r = layout.top_bar;
            let dst = [r.left, r.top, r.width(), r.height()];
            hud_draws.push(OverlayDraw {
                layer: OverlayLayer::Dialog,
                image: img,
                src: [0, 0, img.width as i32, img.height as i32],
                dst,
                alpha: 255,
                tint: HUD_CHROME_TINT,
            });
        }
        if let Some(img) = self.unit_set_img.as_ref() {
            let r = layout.unit_set_bar;
            let dst = [r.left, r.top, r.width(), r.height()];
            hud_draws.push(OverlayDraw {
                layer: OverlayLayer::Dialog,
                image: img,
                src: [0, 0, img.width as i32, img.height as i32],
                dst,
                alpha: 255,
                tint: HUD_CHROME_TINT,
            });
        }
        if let Some(img) = self.map_buttons_img.as_ref() {
            let r = layout.map_bar;
            let dst = [r.left, r.top, r.width(), r.height()];
            hud_draws.push(OverlayDraw {
                layer: OverlayLayer::Dialog,
                image: img,
                src: [0, 0, img.width as i32, img.height as i32],
                dst,
                alpha: 255,
                tint: HUD_CHROME_TINT,
            });
        }
        if state.status_bar_visible
            && let Some(img) = self.status_bar_img.as_ref()
        {
            let r = layout.status_bar;
            let dst = [r.left, r.top, r.width(), r.height()];
            hud_draws.push(OverlayDraw {
                layer: OverlayLayer::Dialog,
                image: img,
                src: [0, 0, img.width as i32, img.height as i32],
                dst,
                alpha: 255,
                tint: HUD_CHROME_TINT,
            });
        }
        if let Some(r) = dialogue_panel_rect
            && let Some(img) = self.dialogue_history_img.as_ref()
        {
            let dst = [r.left, r.top, r.width(), r.height()];
            hud_draws.push(OverlayDraw {
                layer: OverlayLayer::Dialog,
                image: img,
                src: [0, 0, img.width as i32, img.height as i32],
                dst,
                alpha: 255,
                tint: HUD_CHROME_TINT,
            });
        }
        if let Some(img) = self.bottom_bar_img.as_ref() {
            let r = layout.bottom_bar;
            let dst = [r.left, r.top, r.width(), r.height()];
            hud_draws.push(OverlayDraw {
                layer: OverlayLayer::Dialog,
                image: img,
                src: [0, 0, img.width as i32, img.height as i32],
                dst,
                alpha: 255,
                tint: HUD_CHROME_TINT,
            });
        }
        let bar_gap = scale_px(3, layout.scale).max(1);
        let mut lower_band_top: Option<i32> = None;
        if state.subtitle.as_deref().is_some_and(|s| !s.is_empty())
            && state.subtitle_alpha > 0
            && let Some(img) = self.subtitle_img.as_ref()
        {
            let r = layout.subtitle_bar;
            let h = (img.height as i32).max(r.height());
            let top = (r.bottom - h).max(0);
            let dst = [r.left, top, r.width(), h];
            lower_band_top = Some(top);
            hud_draws.push(OverlayDraw {
                layer: OverlayLayer::Dialog,
                image: img,
                src: [0, 0, img.width as i32, img.height as i32],
                dst,
                alpha: state.subtitle_alpha,
                tint: [255, 255, 255],
            });
        }
        if state.event_banner.as_deref().is_some_and(|s| !s.is_empty())
            && let Some(img) = self.event_banner_img.as_ref()
        {
            let r = layout.event_banner_bar;
            let h = (img.height as i32).max(r.height());
            let bottom = lower_band_top.map_or(r.bottom, |t| (t - bar_gap).max(h));
            let top = (bottom - h).max(0);
            let dst = [r.left, top, r.width(), h];
            lower_band_top = Some(top);
            hud_draws.push(OverlayDraw {
                layer: OverlayLayer::Dialog,
                image: img,
                src: [0, 0, img.width as i32, img.height as i32],
                dst,
                alpha: 255,
                tint: [255, 255, 255],
            });
        }
        if state.console_prompt.is_some()
            && let Some((band, img)) = self.console_prompt_img.as_ref()
        {
            let h = (img.height as i32).max(band.height());
            let bottom = lower_band_top.map_or(band.bottom, |t| (t - bar_gap).max(h));
            let top = (bottom - h).max(0);
            let dst = [band.left, top, band.width(), h];
            hud_draws.push(OverlayDraw::fill(
                OverlayLayer::Dialog,
                &self.white,
                dst,
                [0, 0, 0],
                128,
            ));
            hud_draws.push(OverlayDraw {
                layer: OverlayLayer::Dialog,
                image: img,
                src: [0, 0, img.width as i32, img.height as i32],
                dst,
                alpha: 255,
                tint: [255, 255, 255],
            });
        }
        if let Some(popup) = state.popup.as_ref().filter(|p| p.text_alpha > 0)
            && let Some((band, img)) = self.popup_img.as_ref()
        {
            let dst = [band.left, band.top, band.width(), band.height()];
            if popup.band_alpha > 0 {
                hud_draws.push(OverlayDraw::fill(
                    OverlayLayer::Dialog,
                    &self.white,
                    dst,
                    [0, 0, 0],
                    popup.band_alpha,
                ));
            }
            hud_draws.push(OverlayDraw {
                layer: OverlayLayer::Dialog,
                image: img,
                src: [0, 0, img.width as i32, img.height as i32],
                dst,
                alpha: popup.text_alpha,
                tint: [255, 255, 255],
            });
        }
        if let Some((rstate, rstats, _)) = visible_replay_hud {
            hud_draws.extend(self.replay_hud_renderer.draws(
                logical_vp.0,
                logical_vp.1,
                rstate,
                rstats,
            ));
        }
        if let Some((console, cursor_visible, _)) = visible_console {
            hud_draws.extend(self.dev_console_renderer.draws(console, cursor_visible));
        }

        let (under_hud_fade, over_hud_fade) = match state.fade.filter(|f| f.alpha > 0.0) {
            Some(fade) => {
                let alpha = (fade.alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
                let tint = [
                    (fade.color[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (fade.color[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (fade.color[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                ];
                let layer = if fade.under_hud {
                    OverlayLayer::PostRasterization(0)
                } else {
                    OverlayLayer::Dialog
                };
                let draw = OverlayDraw::fill(
                    layer,
                    &self.white,
                    [0, 0, viewport.0 as i32, viewport.1 as i32],
                    tint,
                    alpha,
                );
                if fade.under_hud {
                    (Some(draw), None)
                } else {
                    (None, Some(draw))
                }
            }
            None => (None, None),
        };
        if let Some(fade_draw) = under_hud_fade {
            world_draws.insert(0, fade_draw);
        }

        let cursor_entry = state.cursor.and_then(|c| {
            self.cursors[c.kind.slot()]
                .as_ref()
                .or_else(|| self.cursors[M3CursorKind::Default.slot()].as_ref())
                .map(|(img, hot)| (c.pos, img, *hot))
        });
        let cursor_draw_unscaled = cursor_entry.map(|(pos, img, hot)| {
            OverlayDraw::at(
                OverlayLayer::Dialog,
                img,
                pos.0.floor() as i32 - hot.0,
                pos.1.floor() as i32 - hot.1,
                0xff,
            )
        });
        let cursor_draw_logical = cursor_entry.map(|(pos, img, hot)| {
            let logical = ui.to_logical(pos.0, pos.1);
            OverlayDraw::at(
                OverlayLayer::Dialog,
                img,
                logical.0 - hot.0,
                logical.1 - hot.1,
                0xff,
            )
        });

        if !ui.is_scaled() {
            world_draws.extend(hud_draws);
            if let Some(fade_draw) = over_hud_fade {
                world_draws.push(fade_draw);
            }
            if let Some(cursor_draw) = cursor_draw_unscaled {
                world_draws.push(cursor_draw);
            }
            self.overlay
                .encode(device, queue, encoder, target, viewport, &world_draws);
        } else {
            if !world_draws.is_empty() {
                self.overlay
                    .encode(device, queue, encoder, target, viewport, &world_draws);
            }
            let filter = InterfaceFilter::from(ui.filter(ui_filter));
            if let Some(cached_content) = self.scaler.cached_layer_content(ui.logical, &hud_draws) {
                self.scaler.composite_content(
                    queue,
                    encoder,
                    target,
                    viewport,
                    filter,
                    cached_content,
                );
            } else {
                let layer = self.scaler.layer_view(device, ui.logical);
                self.overlay
                    .encode_cleared(device, queue, encoder, layer, ui.logical, &hud_draws);
                self.scaler.set_layer_cache(&hud_draws);
                #[cfg(test)]
                {
                    self.scaled_layer_encodes = self.scaled_layer_encodes.wrapping_add(1);
                }
                let content = self
                    .scaler
                    .cached_layer_content(ui.logical, &hud_draws)
                    .unwrap_or(&[]);
                self.scaler
                    .composite_content(queue, encoder, target, viewport, filter, content);
            }
            if let Some(fade_draw) = over_hud_fade {
                self.overlay
                    .encode(device, queue, encoder, target, viewport, &[fade_draw]);
            }
            if let Some(cursor_draw) = cursor_draw_logical {
                let cursor_draws = [cursor_draw];
                let cursor_scaler = self
                    .cursor_scaler
                    .get_or_insert_with(|| self.scaler.sharing_pipelines(device));
                if let Some(cached_content) =
                    cursor_scaler.cached_layer_content(ui.logical, &cursor_draws)
                {
                    cursor_scaler.composite_content(
                        queue,
                        encoder,
                        target,
                        viewport,
                        filter,
                        cached_content,
                    );
                } else {
                    let layer = cursor_scaler.layer_view(device, ui.logical);
                    self.overlay.encode_cleared(
                        device,
                        queue,
                        encoder,
                        layer,
                        ui.logical,
                        &cursor_draws,
                    );
                    cursor_scaler.set_layer_cache(&cursor_draws);
                    #[cfg(test)]
                    {
                        self.cursor_layer_encodes = self.cursor_layer_encodes.wrapping_add(1);
                    }
                    let content = cursor_scaler
                        .cached_layer_content(ui.logical, &cursor_draws)
                        .unwrap_or(&[]);
                    cursor_scaler
                        .composite_content(queue, encoder, target, viewport, filter, content);
                }
            }
        }
    }
}
