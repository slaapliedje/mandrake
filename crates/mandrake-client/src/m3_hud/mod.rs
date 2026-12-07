use crate::ui_scale::UiScale;
use mandrake_common::FourCC;
use mandrake_render::OverlayLayer;
use mandrake_tag::font::{RgbColor, STYLE_PLAIN};
use mandrake_tag::{DialogDefinition, Rect, TagArchive};
use mandrake_view::interface_bitmap::placement;

mod bitmaps;
mod gpu;
mod minimap;
mod strings;
#[cfg(test)]
mod tests;

pub use gpu::M3HudGpu;
pub use minimap::project_camera_frustum_cells;
pub use strings::{
    M3SelectedUnitInfo, compute_team_vitality_pct, format_selected_unit_summary,
    load_m3_mission_title_lines,
};

const IGAM_ID: FourCC = FourCC(*b"IGam");
const PLLE_ID: FourCC = FourCC(*b"plle");
const SCROLL_UP_ID: FourCC = FourCC(*b"NS01");
const SCROLL_DOWN_ID: FourCC = FourCC(*b"NS03");
const UPIC_ID: FourCC = FourCC(*b"upic");
const INGA_STLI_ID: FourCC = FourCC(*b"inga");
const BINA_LEBC: FourCC = FourCC(*b"lebc");
const BINA_MABA: FourCC = FourCC(*b"maba");
const BINA_RIBA: FourCC = FourCC(*b"riba");
const BINA_UNSB: FourCC = FourCC(*b"unsb");
const BINA_MABU: FourCC = FourCC(*b"mabu");
const BINA_BOBB: FourCC = FourCC(*b"bobb");

const SEQ_MAIN_BAR: i32 = 0;
const SEQ_LEFT_BG: i32 = 1;
const SEQ_LEFT_LENS: i32 = 2;
const SEQ_LEFT_OVERLAY: i32 = 3;
const SEQ_RIGHT_BG: i32 = 4;
const SEQ_RIGHT_BUTTONS: i32 = 5;
const SEQ_BOTTOM_FIRST: i32 = 6;
const SEQ_NUMBER_BTN_1: i32 = 24;
const SEQ_NUMBER_BTN_2: i32 = 25;
const SEQ_MAP_BUTTON: i32 = 30;
const SEQ_MAP_PENCIL: i32 = 31;
const SEQ_MAP_ERASER: i32 = 32;
const SEQ_MAP_SCALE: i32 = 33;
const SEQ_ICON_SWORD1: i32 = 34;
const SEQ_ICON_SHIELD1: i32 = 38;
const SEQ_ICON_CROWN: i32 = 41;
const SEQ_ICON_COMET: i32 = 42;
const SEQ_ICON_VETERAN: i32 = 43;

const MESH_FLAG_EXPLORED_MAP: u32 = 0x0008_0000;
const MESH_FLAG_UNCLAMPED_WINDOW: u32 = 0x0800_0000;
const OVERHEAD_SCROLL_WINDOW_PX: i32 = 128;
const OVERHEAD_MAP_ALPHA: u8 = 191;

const TOP_BAR_BASE_HEIGHT: i32 = 102;
const LEFT_CAP_BASE_WIDTH: i32 = 98;
const RIGHT_BAR_BASE_WIDTH: i32 = 77;
const STATUS_BAR_BASE_WIDTH: i32 = 309;
const STATUS_BAR_BASE_HEIGHT: i32 = 46;
const SCROLLBAR_WIDTH: i32 = 15;
const UNIT_SET_COUNT: usize = 11;
const BOTTOM_BUTTON_COUNT: usize = 18;

const COLOR_TITLE_TEXT: RgbColor = [0xf200, 0xec00, 0xd800];
const COLOR_BUTTON_TEXT: RgbColor = [0xf000, 0xe400, 0xc000];
const COLOR_UNIT_SET_ASSIGNED: RgbColor = [0xffff, 0xffff, 0xffff];
const COLOR_UNIT_SET_UNASSIGNED: RgbColor = [0x0000, 0x0000, 0x0000];
const COLOR_SUBTITLE_TEXT: RgbColor = [0xbf00, 0xbf00, 0xbf00];
const COLOR_EVENT_BANNER_TEXT: RgbColor = [0xf200, 0xec00, 0xd800];
const COLOR_POPUP_TEXT: RgbColor = [0xf200, 0xec00, 0xd800];
const COLOR_STATUS_BAR_TEXT: RgbColor = [0xffff, 0xffff, 0xffff];
const COLOR_AMMO_COUNT_TEXT: RgbColor = [0xf7f7, 0xe9e9, 0xa7a7];
const TOP_BAR_ICON_Y: i32 = 4;
const TOP_BAR_ICON_GAP: i32 = 5;
const MAX_TOP_BAR_ICONS: usize = 12;
const POPUP_BASE_HEIGHT: i32 = 22;
const POPUP_EXTRA_WIDTH: i32 = 50;
const POPUP_GAP: i32 = 20;
const POPUP_PAD_X: i32 = 10;
const POPUP_SINGLE_PAD: i32 = 32;
const POPUP_BAND_TRANSPARENCY: u32 = 0x8000;
const STATUS_BAR_FILL_ARGB: u32 = 0xffbe_bebe;
const HUD_CHROME_TINT: [u8; 3] = [191, 191, 191];
const FRUSTUM_COLOR: [u8; 3] = [235, 220, 45];
const MINIMAP_BORDER_COLOR: [u8; 3] = [38, 34, 24];
const MINIMAP_PEN_COLOR: [u8; 3] = [255, 0, 0];
const MAX_MINIMAP_STROKE_POINTS: usize = 1000;
const MINIMAP_STROKE_MIN_STEP_SQ: f32 = 0.04;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct M3HudUnit {
    pub world_pos: [f32; 3],
    pub cell_pos: (f32, f32),
    pub mons_tag: FourCC,
    pub team: i16,
    pub controllable: bool,
    pub is_ambient: bool,
    pub submerged: bool,
    pub selected: bool,
    pub hovered: bool,
    pub health_fraction: f32,
    pub radius_cells: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct M3ScreenFade {
    pub color: [f32; 3],
    pub alpha: f32,
    pub under_hud: bool,
}

impl M3ScreenFade {
    pub const fn to_white(alpha: f32) -> Self {
        Self {
            color: [1.0, 1.0, 1.0],
            alpha,
            under_hud: false,
        }
    }

    pub const fn to_black(alpha: f32) -> Self {
        Self {
            color: [0.0, 0.0, 0.0],
            alpha,
            under_hud: false,
        }
    }

    pub const fn world(color: [f32; 3], alpha: f32) -> Self {
        Self {
            color,
            alpha,
            under_hud: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3SelectedUnitSummary {
    pub heading: String,
    pub details: String,
    pub description: Option<String>,
    pub portrait_tag: Option<FourCC>,
    pub total_kills: u32,
    pub experience: u32,
    pub levels_survived: u8,
    pub is_veteran: bool,
    pub single_selection: bool,
    pub ammo_icon: Option<(FourCC, u16)>,
}

pub const M3_SUBTITLE_HOLD_TICKS: u32 = 90;
pub const M3_SUBTITLE_FADE_TICKS: u32 = 15;
pub const M3_SUBTITLE_TOTAL_TICKS: u32 = M3_SUBTITLE_HOLD_TICKS + M3_SUBTITLE_FADE_TICKS;
pub const M3_DIALOGUE_HISTORY_MAX: usize = 200;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct M3SubtitleTracker {
    text: Option<String>,
    start_tick: u32,
    history: Vec<String>,
}

impl M3SubtitleTracker {
    pub fn push(&mut self, tick: u32, text: impl Into<String>) {
        let text = text.into();
        if text.trim().is_empty() {
            return;
        }
        if self.history.last().map(String::as_str) != Some(text.as_str()) {
            if self.history.len() >= M3_DIALOGUE_HISTORY_MAX {
                self.history.remove(0);
            }
            self.history.push(text.clone());
        }
        self.text = Some(text);
        self.start_tick = tick;
    }

    pub fn history(&self) -> &[String] {
        &self.history
    }

    pub fn current(&self, now_tick: u32) -> Option<(&str, u8)> {
        let text = self.text.as_deref()?;
        let elapsed = now_tick.saturating_sub(self.start_tick);
        if elapsed >= M3_SUBTITLE_TOTAL_TICKS {
            return None;
        }
        let alpha = if elapsed <= M3_SUBTITLE_HOLD_TICKS {
            255
        } else {
            let remaining = M3_SUBTITLE_TOTAL_TICKS - elapsed;
            ((remaining * 255 + M3_SUBTITLE_FADE_TICKS / 2) / M3_SUBTITLE_FADE_TICKS) as u8
        };
        Some((text, alpha))
    }

    pub fn clear(&mut self) {
        self.text = None;
    }
}

pub const M3_POPUP_SPEED_HOLD_TICKS: u32 = 15;
pub const M3_POPUP_ACTION_HOLD_TICKS: u32 = 45;
pub const M3_POPUP_FADE_TICKS: u32 = 7;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3HudPopup {
    pub title: String,
    pub value: Option<String>,
    pub band_alpha: u8,
    pub text_alpha: u8,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct M3PopupTracker {
    title: Option<String>,
    value: Option<String>,
    start_tick: u32,
    hold_ticks: u32,
}

impl M3PopupTracker {
    pub fn push(
        &mut self,
        now_tick: u32,
        title: impl Into<String>,
        value: Option<String>,
        hold_ticks: u32,
    ) {
        let title = title.into();
        let value = value.filter(|v| !v.is_empty());
        if title.is_empty() && value.is_none() {
            return;
        }
        self.title = Some(title);
        self.value = value;
        self.start_tick = now_tick;
        self.hold_ticks = hold_ticks.max(1);
    }

    pub fn current(&self, now_tick: u32) -> Option<M3HudPopup> {
        let title = self.title.as_deref()?;
        let elapsed = now_tick.saturating_sub(self.start_tick);
        let total = self.hold_ticks.saturating_add(M3_POPUP_FADE_TICKS);
        if elapsed >= total {
            return None;
        }
        let (band_t, text_t) = if elapsed <= self.hold_ticks {
            (POPUP_BAND_TRANSPARENCY as u16, 0u16)
        } else {
            let past = elapsed - self.hold_ticks;
            let fade = (past << 16) / M3_POPUP_FADE_TICKS;
            ((POPUP_BAND_TRANSPARENCY + fade / 2) as u16, fade as u16)
        };
        Some(M3HudPopup {
            title: title.to_owned(),
            value: self.value.clone(),
            band_alpha: mandrake_render::overlay::transparency_alpha(band_t),
            text_alpha: mandrake_render::overlay::transparency_alpha(text_t),
        })
    }

    pub fn clear(&mut self) {
        self.title = None;
        self.value = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum M3CursorKind {
    Default,
    Attack,
    Hand,
    Scroll,
    Unit,
    Invalid,
}

impl M3CursorKind {
    const COUNT: usize = 6;

    const fn slot(self) -> usize {
        match self {
            Self::Default => 0,
            Self::Attack => 1,
            Self::Hand => 2,
            Self::Scroll => 3,
            Self::Unit => 4,
            Self::Invalid => 5,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct M3HudCursor {
    pub pos: (f32, f32),
    pub kind: M3CursorKind,
}

#[derive(Debug, Clone, PartialEq)]
pub struct M3HudState {
    pub title_lines: Vec<String>,
    pub selected_summary: Option<M3SelectedUnitSummary>,
    pub subtitle: Option<String>,
    pub subtitle_alpha: u8,
    pub dialogue_history: Vec<String>,
    pub dialogue_history_open: bool,
    pub dialogue_history_scroll: usize,
    pub event_banner: Option<String>,
    pub console_prompt: Option<(String, String)>,
    pub popup: Option<M3HudPopup>,
    pub paused: bool,
    pub hints_open: bool,
    pub inventory_open: bool,
    pub carried_artifact_text: Option<String>,
    pub overhead_map_visible: bool,
    pub minimap_pen_active: bool,
    pub minimap_strokes: Vec<Vec<(f32, f32)>>,
    pub minimap_strokes_rev: u64,
    pub status_bar_visible: bool,
    pub local_team: i16,
    pub is_multiplayer: bool,
    pub alliances: [u16; 16],
    pub team_name: String,
    pub team_vitality_pct: u8,
    pub active_unit_set: Option<usize>,
    pub populated_unit_sets: [bool; 10],
    pub active_bottom_button: Option<usize>,
    pub units: Vec<M3HudUnit>,
    pub units_rev: u64,
    pub selection_box: Option<[f32; 4]>,
    pub formation_line: Option<([f32; 2], [f32; 2])>,
    pub fade: Option<M3ScreenFade>,
    pub fps_text: Option<String>,
    pub cursor: Option<M3HudCursor>,
}

impl Default for M3HudState {
    fn default() -> Self {
        Self {
            title_lines: Vec::new(),
            selected_summary: None,
            subtitle: None,
            subtitle_alpha: 255,
            dialogue_history: Vec::new(),
            dialogue_history_open: false,
            dialogue_history_scroll: 0,
            event_banner: None,
            console_prompt: None,
            popup: None,
            paused: false,
            hints_open: false,
            inventory_open: false,
            carried_artifact_text: None,
            overhead_map_visible: true,
            minimap_pen_active: false,
            minimap_strokes: Vec::new(),
            minimap_strokes_rev: 0,
            status_bar_visible: true,
            local_team: 0,
            is_multiplayer: false,
            alliances: [0; 16],
            team_name: "Light".to_owned(),
            team_vitality_pct: 100,
            active_unit_set: None,
            populated_unit_sets: [false; 10],
            active_bottom_button: None,
            units: Vec::new(),
            units_rev: 0,
            selection_box: None,
            formation_line: None,
            fade: None,
            fps_text: None,
            cursor: None,
        }
    }
}

impl M3HudState {
    pub fn is_allied_with_local(&self, team: i16) -> bool {
        if self.local_team < 0 {
            return false;
        }
        if team == self.local_team {
            return true;
        }
        if let (Ok(ai), Ok(bi)) = (usize::try_from(self.local_team), usize::try_from(team))
            && ai < 16
            && bi < 16
        {
            return (self.alliances[ai] & (1u16 << bi)) != 0;
        }
        false
    }

    pub fn begin_minimap_stroke(&mut self, cell_x: f32, cell_y: f32) {
        self.minimap_strokes.push(vec![(cell_x, cell_y)]);
        self.trim_minimap_strokes();
        self.minimap_strokes_rev = self.minimap_strokes_rev.wrapping_add(1).max(1);
    }

    pub fn extend_minimap_stroke(&mut self, cell_x: f32, cell_y: f32) {
        if let Some(stroke) = self.minimap_strokes.last_mut() {
            if let Some(&(lx, ly)) = stroke.last() {
                let dx = cell_x - lx;
                let dy = cell_y - ly;
                if dx * dx + dy * dy < MINIMAP_STROKE_MIN_STEP_SQ {
                    return;
                }
            }
            stroke.push((cell_x, cell_y));
            self.trim_minimap_strokes();
            self.minimap_strokes_rev = self.minimap_strokes_rev.wrapping_add(1).max(1);
        } else {
            self.begin_minimap_stroke(cell_x, cell_y);
        }
    }

    pub fn clear_minimap_strokes(&mut self) {
        if !self.minimap_strokes.is_empty() {
            self.minimap_strokes.clear();
            self.minimap_strokes_rev = self.minimap_strokes_rev.wrapping_add(1).max(1);
        }
    }

    fn trim_minimap_strokes(&mut self) {
        let mut total: usize = self.minimap_strokes.iter().map(Vec::len).sum();
        while total > MAX_MINIMAP_STROKE_POINTS {
            let excess = total - MAX_MINIMAP_STROKE_POINTS;
            let Some(first) = self.minimap_strokes.first_mut() else {
                break;
            };
            if first.len() <= excess {
                total -= first.len();
                self.minimap_strokes.remove(0);
            } else {
                first.drain(..excess);
                break;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum M3HudAction {
    None,
    Consumed,
    TogglePause,
    ToggleHints,
    ToggleDialogueHistory,
    ScrollDialogueHistory(i32),
    ToggleOverheadMap,
    ToggleMinimapPen,
    ClearMinimapDrawings,
    ToggleStatusBar,
    MinimapJump { cell_x: f32, cell_y: f32 },
    MinimapDrawStart { cell_x: f32, cell_y: f32 },
    MinimapDrawPoint { cell_x: f32, cell_y: f32 },
    UnitSetButton(usize),
    BottomCommand(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HudButton {
    Pause,
    Hints,
    HistoryToggle,
    HistoryScrollUp,
    HistoryScrollDown,
    MapToggle,
    MapPencil,
    MapEraser,
    StatusToggle,
    UnitSet(usize),
    Bottom(usize),
}

#[derive(Debug, Clone)]
pub struct M3HudDialogDefs {
    pub left_cap_width: i32,
    pub right_bar_width: i32,
    pub top_bar_height: i32,
    pub header_rect: Rect,
    pub pause_rect: Rect,
    pub hints_rect: Rect,
    pub ammo_count_rect: Rect,
    pub unit_set_rect: Rect,
    pub unit_set_items: Vec<Rect>,
    pub map_bar_rect: Rect,
    pub map_bar_items: Vec<Rect>,
    pub bottom_bar_rect: Rect,
    pub bottom_bar_items: Vec<Rect>,
}

impl Default for M3HudDialogDefs {
    fn default() -> Self {
        let unit_set_items = (0..UNIT_SET_COUNT)
            .map(|i| {
                let x = (i as i32) * 38;
                Rect::new(0, x, 22, x + 36)
            })
            .collect();
        let map_bar_items = vec![
            Rect::new(0, 0, 22, 37),
            Rect::new(0, 38, 22, 58),
            Rect::new(0, 59, 22, 79),
            Rect::new(0, 80, 22, 95),
            Rect::new(0, 96, 22, 112),
        ];
        let mut bottom_bar_items = Vec::with_capacity(BOTTOM_BUTTON_COUNT);
        for i in 0..BOTTOM_BUTTON_COUNT {
            let group_gap = if i >= 8 {
                50
            } else if i >= 3 {
                25
            } else {
                0
            };
            let x = (i as i32) * 33 + group_gap;
            bottom_bar_items.push(Rect::new(0, x, 22, x + 31));
        }
        Self {
            left_cap_width: LEFT_CAP_BASE_WIDTH,
            right_bar_width: RIGHT_BAR_BASE_WIDTH,
            top_bar_height: TOP_BAR_BASE_HEIGHT,
            header_rect: Rect::new(8, 4, 24, 1100),
            pause_rect: Rect::new(25, 10, 47, 68),
            hints_rect: Rect::new(50, 10, 72, 68),
            ammo_count_rect: Rect::new(5, 1, 21, 77),
            unit_set_rect: Rect::new(96, 592, 118, 1008),
            unit_set_items,
            map_bar_rect: Rect::new(96, 1481, 118, 1595),
            map_bar_items,
            bottom_bar_rect: Rect::new(1175, 0, 1197, 640),
            bottom_bar_items,
        }
    }
}

impl M3HudDialogDefs {
    pub fn from_archive(archive: &TagArchive) -> Self {
        let mut defs = Self::default();
        let load_bina = |id: FourCC| -> Option<DialogDefinition> {
            let entry = archive.find_tag_by_id(FourCC(*b"bina"), id)?;
            let raw = archive.get_tag_data(entry).ok()?;
            DialogDefinition::from_bytes(&raw).ok()
        };

        if let Some(lebc) = load_bina(BINA_LEBC) {
            defs.left_cap_width = lebc.rect.width().max(1);
            defs.top_bar_height = lebc.rect.height().max(1);
        }
        if let Some(maba) = load_bina(BINA_MABA) {
            defs.top_bar_height = defs.top_bar_height.max(maba.rect.height());
            if let Some(stat) = maba.items.iter().find(|it| it.id == 1) {
                defs.header_rect = stat.rect;
            }
        }
        if let Some(riba) = load_bina(BINA_RIBA) {
            defs.right_bar_width = riba.rect.width().max(1);
            for item in &riba.items {
                if item.id == 1 {
                    defs.pause_rect = item.rect;
                } else if item.id == 2 {
                    defs.hints_rect = item.rect;
                } else if item.id == 3 {
                    defs.ammo_count_rect = item.rect;
                }
            }
        }
        if let Some(unsb) = load_bina(BINA_UNSB)
            && !unsb.items.is_empty()
        {
            defs.unit_set_rect = unsb.rect;
            defs.unit_set_items = unsb.items.iter().map(|it| it.rect).collect();
        }
        if let Some(mabu) = load_bina(BINA_MABU)
            && !mabu.items.is_empty()
        {
            defs.map_bar_rect = mabu.rect;
            defs.map_bar_items = mabu.items.iter().map(|it| it.rect).collect();
        }
        if let Some(bobb) = load_bina(BINA_BOBB)
            && !bobb.items.is_empty()
        {
            defs.bottom_bar_rect = bobb.rect;
            defs.bottom_bar_items = bobb.items.iter().map(|it| it.rect).collect();
        }
        defs
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct M3HudLayout {
    pub viewport: (u32, u32),
    pub scale: f32,
    pub top_bar: Rect,
    pub pause_button: Rect,
    pub hints_button: Rect,
    pub history_toggle_button: Rect,
    pub unit_set_bar: Rect,
    pub unit_set_buttons: Vec<Rect>,
    pub map_bar: Rect,
    pub map_buttons: Vec<Rect>,
    pub status_bar: Rect,
    pub minimap: Rect,
    pub bottom_bar: Rect,
    pub bottom_buttons: Vec<Rect>,
    pub subtitle_bar: Rect,
    pub event_banner_bar: Rect,
    pub console_prompt_bar: Rect,
}

fn scale_px(v: i32, s: f32) -> i32 {
    (v as f32 * s).round() as i32
}

fn scale_rect(r: Rect, origin_x: i32, origin_y: i32, s: f32) -> Rect {
    Rect::new(
        origin_y + scale_px(r.top, s),
        origin_x + scale_px(r.left, s),
        origin_y + scale_px(r.bottom, s),
        origin_x + scale_px(r.right, s),
    )
}

impl M3HudLayout {
    pub fn compute_for_ui(ui: UiScale, defs: &M3HudDialogDefs, map_aspect: f32) -> Self {
        Self::compute(ui.logical, defs, map_aspect)
    }

    pub fn compute(viewport: (u32, u32), defs: &M3HudDialogDefs, map_aspect: f32) -> Self {
        let vw = viewport.0.max(1) as i32;
        let vh = viewport.1.max(1) as i32;
        // Myth III HUD chrome is authored at 1:1 native pixels (640px minimum width); only shrink
        // below 640px so bars remain visible on tiny viewports.
        let scale = (vw as f32 / 640.0).clamp(0.5, 1.0);

        let top_h = scale_px(defs.top_bar_height, scale).max(48);
        let left_w = scale_px(defs.left_cap_width, scale);
        let right_w = scale_px(defs.right_bar_width, scale).max(48);
        let top_bar = Rect::new(0, 0, top_h, vw);
        let right_x = vw - right_w;
        let pause_button = scale_rect(defs.pause_rect, right_x, 0, scale);
        let hints_button = scale_rect(defs.hints_rect, right_x, 0, scale);
        let scroll_w = scale_px(SCROLLBAR_WIDTH, scale).max(10);
        let scroll_left = (right_x - scroll_w).max(left_w);
        let history_toggle_button = Rect::new(
            scale_px(25, scale),
            scroll_left,
            scale_px(41, scale).max(scale_px(25, scale) + 12),
            right_x.max(scroll_left + 1),
        );

        let unsb_w = scale_px(defs.unit_set_rect.width(), scale);
        let unsb_h = scale_px(defs.unit_set_rect.height(), scale).max(14);
        let mabu_w = scale_px(defs.map_bar_rect.width(), scale);
        let mabu_h = scale_px(defs.map_bar_rect.height(), scale).max(14);
        let mabu_x = (vw - mabu_w - scale_px(10, scale)).max(0);
        let unsb_y = top_h - scale_px(6, scale).max(2);
        let unsb_x = ((vw - unsb_w) / 2).max(0);
        let unit_set_bar = Rect::new(unsb_y, unsb_x, unsb_y + unsb_h, unsb_x + unsb_w);
        let unit_set_buttons = defs
            .unit_set_items
            .iter()
            .map(|&r| scale_rect(r, unsb_x, unsb_y, scale))
            .collect();

        let mabu_y = unsb_y;
        let map_bar = Rect::new(mabu_y, mabu_x, mabu_y + mabu_h, mabu_x + mabu_w);
        let map_buttons = defs
            .map_bar_items
            .iter()
            .map(|&r| scale_rect(r, mabu_x, mabu_y, scale))
            .collect();

        let status_w = scale_px(STATUS_BAR_BASE_WIDTH, scale).min(vw);
        let status_h = scale_px(STATUS_BAR_BASE_HEIGHT, scale).max(28);
        let status_y = unit_set_bar.bottom + scale_px(8, scale).max(4);
        let status_bar = Rect::new(status_y, 0, status_y + status_h, status_w);

        let aspect = map_aspect.clamp(0.5, 2.0);
        let max_dim = (vw as f32 * 0.15).min(vh as f32 * 0.20).clamp(96.0, 240.0);
        let (mm_w, mm_h) = if aspect >= 1.0 {
            (max_dim.round() as i32, (max_dim / aspect).round() as i32)
        } else {
            ((max_dim * aspect).round() as i32, max_dim.round() as i32)
        };
        let mm_margin = scale_px(18, scale).max(6);
        let mm_right = vw - mm_margin;
        let mm_top = map_bar.bottom + scale_px(8, scale).max(2);
        let minimap = Rect::new(mm_top, mm_right - mm_w, mm_top + mm_h, mm_right);

        let bobb_w = scale_px(defs.bottom_bar_rect.width(), scale).min(vw);
        let bobb_h = scale_px(defs.bottom_bar_rect.height(), scale).max(16);
        let bobb_x = (vw - bobb_w) / 2;
        let bobb_y = vh - bobb_h;
        let bottom_bar = Rect::new(bobb_y, bobb_x, vh, bobb_x + bobb_w);
        let bottom_buttons = defs
            .bottom_bar_items
            .iter()
            .map(|&r| scale_rect(r, bobb_x, bobb_y, scale))
            .collect();

        let sub_h = scale_px(20, scale).max(16);
        let sub_bottom = bottom_bar.top - scale_px(3, scale).max(1);
        let subtitle_bar = Rect::new(sub_bottom - sub_h, 0, sub_bottom, vw);

        let event_h = scale_px(20, scale).max(16);
        let event_bottom = bottom_bar.top - scale_px(3, scale).max(1);
        let event_banner_bar = Rect::new(event_bottom - event_h, 0, event_bottom, vw);

        let prompt_pad = scale_px(4, scale).max(2);
        let prompt_h = scale_px(22, scale).max(18);
        let prompt_bottom = (bottom_bar.top - prompt_pad).max(prompt_h);
        let prompt_right = (vw - prompt_pad).max(prompt_pad + 1);
        let console_prompt_bar = Rect::new(
            (prompt_bottom - prompt_h).max(0),
            prompt_pad,
            prompt_bottom,
            prompt_right,
        );

        Self {
            viewport,
            scale,
            top_bar,
            pause_button,
            hints_button,
            history_toggle_button,
            unit_set_bar,
            unit_set_buttons,
            map_bar,
            map_buttons,
            status_bar,
            minimap,
            bottom_bar,
            bottom_buttons,
            subtitle_bar,
            event_banner_bar,
            console_prompt_bar,
        }
    }

    pub fn cell_to_minimap_px(
        &self,
        cell_x: f32,
        cell_y: f32,
        cell_width: u16,
        cell_height: u16,
    ) -> (i32, i32) {
        let cw = f32::from(cell_width.max(1));
        let ch = f32::from(cell_height.max(1));
        // Overhead map art matches Myth III's horizontal world axis (cell_x = 0 on the right).
        let u = (1.0 - cell_x / cw).clamp(0.0, 1.0);
        let v = (cell_y / ch).clamp(0.0, 1.0);
        let px = self.minimap.left + (u * self.minimap.width() as f32).round() as i32;
        let py = self.minimap.top + (v * self.minimap.height() as f32).round() as i32;
        (px, py)
    }

    pub fn minimap_px_to_cell(
        &self,
        px: f32,
        py: f32,
        cell_width: u16,
        cell_height: u16,
    ) -> Option<(f32, f32)> {
        let ix = px.round() as i32;
        let iy = py.round() as i32;
        if !self.minimap.contains(ix, iy) {
            return None;
        }
        let u =
            ((px - self.minimap.left as f32) / self.minimap.width().max(1) as f32).clamp(0.0, 1.0);
        let v =
            ((py - self.minimap.top as f32) / self.minimap.height().max(1) as f32).clamp(0.0, 1.0);
        Some((
            (1.0 - u) * f32::from(cell_width),
            v * f32::from(cell_height),
        ))
    }

    pub fn dialogue_history_panel_rect(
        &self,
        status_bar_visible: bool,
        overhead_map_visible: bool,
    ) -> Rect {
        let vw = self.viewport.0.max(1) as i32;
        let vh = self.viewport.1.max(1) as i32;
        let s = self.scale;
        let gap = scale_px(8, s).max(4);
        let left = if vw >= 800 {
            scale_px(LEFT_CAP_BASE_WIDTH, s)
        } else {
            scale_px(16, s).max(4)
        };
        let main_right = self.history_toggle_button.right.min(vw - gap);
        let right = if overhead_map_visible {
            (self.minimap.left - gap).min(main_right)
        } else {
            main_right
        }
        .max((left + 160).min(vw - gap));
        let mut top = self.unit_set_bar.bottom + gap;
        if status_bar_visible && left < self.status_bar.right + gap {
            top = top.max(self.status_bar.bottom + gap);
        }
        let max_bottom = (self.subtitle_bar.top - gap).max(top + 60);
        let available_h = (max_bottom - top).max(60);
        let target_h = ((vh * 40) / 100).clamp(160, 340).min(available_h);
        Rect::new(top, left, top + target_h, right)
    }

    pub fn dialogue_history_scroll_buttons(panel: Rect, scale: f32) -> (Rect, Rect) {
        let border_r = scale_px(6, scale).max(3);
        let sb_w = scale_px(SCROLLBAR_WIDTH, scale).max(10);
        let sb_h = scale_px(16, scale).max(12);
        let sb_right = (panel.right - border_r).max(panel.left + sb_w);
        let sb_left = (sb_right - sb_w).max(panel.left);
        let up_top = panel.top + scale_px(32, scale).max(24);
        let up = Rect::new(up_top, sb_left, up_top + sb_h, sb_right);
        let down_bottom = (panel.bottom - scale_px(16, scale).max(10)).max(up.bottom + sb_h);
        let down = Rect::new(down_bottom - sb_h, sb_left, down_bottom, sb_right);
        (up, down)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn hit_test_window(
        &self,
        x: f32,
        y: f32,
        ui: UiScale,
        overhead_map_visible: bool,
        status_bar_visible: bool,
        cell_width: u16,
        cell_height: u16,
    ) -> M3HudAction {
        let (lx, ly) = ui.to_logical(x, y);
        self.hit_test(
            lx as f32,
            ly as f32,
            overhead_map_visible,
            status_bar_visible,
            cell_width,
            cell_height,
        )
    }

    pub fn hit_test(
        &self,
        x: f32,
        y: f32,
        overhead_map_visible: bool,
        status_bar_visible: bool,
        cell_width: u16,
        cell_height: u16,
    ) -> M3HudAction {
        self.hit_test_with_history(
            x,
            y,
            overhead_map_visible,
            status_bar_visible,
            false,
            cell_width,
            cell_height,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn hit_test_with_history(
        &self,
        x: f32,
        y: f32,
        overhead_map_visible: bool,
        status_bar_visible: bool,
        dialogue_history_open: bool,
        cell_width: u16,
        cell_height: u16,
    ) -> M3HudAction {
        self.hit_test_with_minimap(
            x,
            y,
            overhead_map_visible,
            status_bar_visible,
            dialogue_history_open,
            cell_width,
            cell_height,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn hit_test_with_minimap(
        &self,
        x: f32,
        y: f32,
        overhead_map_visible: bool,
        status_bar_visible: bool,
        dialogue_history_open: bool,
        cell_width: u16,
        cell_height: u16,
        minimap_view: Option<MinimapView>,
    ) -> M3HudAction {
        let ix = x.round() as i32;
        let iy = y.round() as i32;

        if self.pause_button.contains(ix, iy) {
            return M3HudAction::TogglePause;
        }
        if self.hints_button.contains(ix, iy) {
            return M3HudAction::ToggleHints;
        }
        if self.history_toggle_button.contains(ix, iy) {
            return M3HudAction::ToggleDialogueHistory;
        }
        if self.top_bar.contains(ix, iy) {
            return M3HudAction::Consumed;
        }
        for (i, r) in self.unit_set_buttons.iter().enumerate() {
            if r.contains(ix, iy) {
                return M3HudAction::UnitSetButton(i);
            }
        }
        if self.unit_set_bar.contains(ix, iy) {
            return M3HudAction::Consumed;
        }
        if let Some(first) = self.map_buttons.first()
            && first.contains(ix, iy)
        {
            return M3HudAction::ToggleOverheadMap;
        }
        if let Some(pencil_btn) = self.map_buttons.get(1)
            && pencil_btn.contains(ix, iy)
        {
            return M3HudAction::ToggleMinimapPen;
        }
        if let Some(eraser_btn) = self.map_buttons.get(2)
            && eraser_btn.contains(ix, iy)
        {
            return M3HudAction::ClearMinimapDrawings;
        }
        if let Some(status_btn) = self.map_buttons.get(4)
            && status_btn.contains(ix, iy)
        {
            return M3HudAction::ToggleStatusBar;
        }
        if self.map_bar.contains(ix, iy) {
            return M3HudAction::Consumed;
        }
        if dialogue_history_open {
            let panel = self.dialogue_history_panel_rect(status_bar_visible, overhead_map_visible);
            let (up_btn, down_btn) = Self::dialogue_history_scroll_buttons(panel, self.scale);
            if up_btn.contains(ix, iy) {
                return M3HudAction::ScrollDialogueHistory(1);
            }
            if down_btn.contains(ix, iy) {
                return M3HudAction::ScrollDialogueHistory(-1);
            }
            if panel.contains(ix, iy) {
                return M3HudAction::Consumed;
            }
        }
        if status_bar_visible && self.status_bar.contains(ix, iy) {
            return M3HudAction::Consumed;
        }
        if overhead_map_visible {
            let hit = match minimap_view {
                Some(view) => view.px_to_cell(x, y, cell_width, cell_height),
                None => self.minimap_px_to_cell(x, y, cell_width, cell_height),
            };
            if let Some((cell_x, cell_y)) = hit {
                return M3HudAction::MinimapJump { cell_x, cell_y };
            }
        }
        for (i, r) in self.bottom_buttons.iter().enumerate() {
            if r.contains(ix, iy) {
                return M3HudAction::BottomCommand(i);
            }
        }
        if self.bottom_bar.contains(ix, iy) {
            return M3HudAction::Consumed;
        }
        M3HudAction::None
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct MinimapView {
    pub(super) rect: Rect,
    pub(super) base_bottom: i32,
    pub(super) src: [i32; 4],
    pub(super) u0: f32,
    pub(super) v0: f32,
    pub(super) win_u: f32,
    pub(super) win_v: f32,
}

impl MinimapView {
    pub(super) fn full(rect: Rect, art_dims: (u32, u32)) -> Self {
        Self {
            rect,
            base_bottom: rect.bottom,
            src: [0, 0, art_dims.0.max(1) as i32, art_dims.1.max(1) as i32],
            u0: 0.0,
            v0: 0.0,
            win_u: 1.0,
            win_v: 1.0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn compute_explored(
        layout: &M3HudLayout,
        ui: UiScale,
        overhead_scrolling: bool,
        art_dims: (u32, u32),
        window: (i32, i32),
        scroll: (i16, i16),
        offset: (i16, i16),
    ) -> Self {
        let art_w = art_dims.0.max(1) as i32;
        let art_h = art_dims.1.max(1) as i32;
        let win_w = window.0.clamp(1, art_w);
        let win_h = window.1.clamp(1, art_h);
        let (mm_w, mm_h) = if overhead_scrolling {
            let vw_f = ui.logical.0.max(1) as f32;
            let vh_f = ui.logical.1.max(1) as f32;
            (
                (win_w as f32 * vw_f / 1024.0).round().clamp(48.0, 240.0) as i32,
                (win_h as f32 * vh_f / 768.0).round().clamp(48.0, 240.0) as i32,
            )
        } else {
            (
                layout.minimap.width().max(1),
                layout.minimap.height().max(1),
            )
        };
        let base_left = (layout.minimap.right - mm_w).max(0);
        let base_top = layout.minimap.top;
        let base_bottom = base_top + mm_h;
        let scale_x = mm_w as f32 / win_w as f32;
        let scale_y = mm_h as f32 / win_h as f32;
        let off_x = (f32::from(offset.0) * scale_x).round() as i32;
        let off_y = (f32::from(offset.1) * scale_y).round() as i32;
        let left = base_left + off_x;
        let top = base_top + off_y;
        let sx = i32::from(scroll.0).clamp(0, (art_w - win_w).max(0));
        let sy = i32::from(scroll.1).clamp(0, (art_h - win_h).max(0));
        Self {
            rect: Rect::new(top, left, top + mm_h, left + mm_w),
            base_bottom,
            src: [0, 0, win_w, win_h],
            u0: sx as f32 / art_w as f32,
            v0: sy as f32 / art_h as f32,
            win_u: win_w as f32 / art_w as f32,
            win_v: win_h as f32 / art_h as f32,
        }
    }

    pub(super) fn cell_to_px(
        &self,
        cell_x: f32,
        cell_y: f32,
        cell_width: u16,
        cell_height: u16,
    ) -> (i32, i32) {
        let cw = f32::from(cell_width.max(1));
        let ch = f32::from(cell_height.max(1));
        let u = ((1.0 - cell_x / cw) - self.u0) / self.win_u;
        let v = ((cell_y / ch) - self.v0) / self.win_v;
        (
            self.rect.left + (u * self.rect.width() as f32).round() as i32,
            self.rect.top + (v * self.rect.height() as f32).round() as i32,
        )
    }

    pub(super) fn px_to_cell(
        &self,
        px: f32,
        py: f32,
        cell_width: u16,
        cell_height: u16,
    ) -> Option<(f32, f32)> {
        let ix = px.round() as i32;
        let iy = py.round() as i32;
        if !self.rect.contains(ix, iy) {
            return None;
        }
        let local_u =
            ((px - self.rect.left as f32) / self.rect.width().max(1) as f32).clamp(0.0, 1.0);
        let local_v =
            ((py - self.rect.top as f32) / self.rect.height().max(1) as f32).clamp(0.0, 1.0);
        let u = (self.u0 + local_u * self.win_u).clamp(0.0, 1.0);
        let v = (self.v0 + local_v * self.win_v).clamp(0.0, 1.0);
        Some((
            (1.0 - u) * f32::from(cell_width),
            v * f32::from(cell_height),
        ))
    }
}
