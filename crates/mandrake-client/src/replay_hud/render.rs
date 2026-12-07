use mandrake_render::overlay::{OverlayDraw, OverlayImage, OverlayLayer, OverlayRenderer};
use mandrake_tag::Rect;
use mandrake_tag::font::{
    Bitmap32, FontFamily, RgbColor, STYLE_PLAIN, TextClip, TextLocale, draw_string, text_flags,
};

use super::{
    KillFeedLog, ReplayHudLayout, ReplayHudState, ReplayStatsSnapshot, SPEED_PRESETS, UiRect,
};

const BG_DARK: [u8; 3] = [14, 16, 20];
const BORDER_TINT: [u8; 3] = [120, 114, 98];
const BTN_IDLE: [u8; 3] = [36, 40, 48];
const BTN_ACTIVE: [u8; 3] = [146, 112, 52];
const BTN_HOVER: [u8; 3] = [66, 72, 84];
const TRACK_BG: [u8; 3] = [44, 48, 56];
const TRACK_FILL: [u8; 3] = [196, 152, 68];
const TRACK_SEEK: [u8; 3] = [120, 176, 224];
const HANDLE_TINT: [u8; 3] = [240, 226, 188];
const HOVER_TICK_TINT: [u8; 3] = [190, 210, 232];
const DIVIDER_TINT: [u8; 3] = [88, 84, 72];

const fn rgb8(r: u8, g: u8, b: u8) -> RgbColor {
    [
        (r as u16) * 0x0101,
        (g as u16) * 0x0101,
        (b as u16) * 0x0101,
    ]
}

const TEXT_PRIMARY: RgbColor = rgb8(236, 228, 208);
const TEXT_MUTED: RgbColor = rgb8(176, 170, 156);
const TEXT_ACCENT: RgbColor = rgb8(255, 220, 132);
const TEXT_KILL: RgbColor = rgb8(236, 162, 148);

const MAX_KILL_FEED_ROWS: usize = 10;

#[derive(Clone, Debug, PartialEq, Eq)]
struct BarTextKey {
    bar: UiRect,
    paused: bool,
    speed_index: i16,
    stats_open: bool,
    time_label: String,
    hover_label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PanelTextKey {
    panel: UiRect,
    team_lines: Vec<(String, String, [u8; 3])>,
    kill_lines: Vec<String>,
}

#[derive(Default)]
pub struct ReplayHudRenderer {
    white: Option<OverlayImage>,
    bar_text_key: Option<BarTextKey>,
    bar_text_image: Option<(UiRect, OverlayImage)>,
    panel_text_key: Option<PanelTextKey>,
    panel_text_image: Option<(UiRect, OverlayImage)>,
}

impl ReplayHudRenderer {
    pub fn new() -> Self {
        Self::default()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        renderer: &OverlayRenderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        viewport_w: i32,
        viewport_h: i32,
        state: &ReplayHudState,
        stats: &ReplayStatsSnapshot,
        kill_feed: &KillFeedLog,
        font: Option<&FontFamily>,
        locale: Option<&TextLocale>,
    ) {
        if !state.visible {
            return;
        }
        if self.white.is_none() {
            self.white = Some(renderer.create_image(device, queue, 1, 1, &[0xff; 4]));
        }
        let Some(font) = font else {
            self.bar_text_key = None;
            self.bar_text_image = None;
            self.panel_text_key = None;
            self.panel_text_image = None;
            return;
        };
        let default_locale = TextLocale::from_stli_bytes(&[]);
        let locale = locale.unwrap_or(&default_locale);
        let layout = state.layout(viewport_w, viewport_h);

        let time_label = format_time_readout(state);
        let hover_label = state
            .hovered_tick
            .map(|t| format!("{} (t={})", ReplayHudState::format_time(t), t));
        let bar_key = BarTextKey {
            bar: layout.bar,
            paused: state.paused,
            speed_index: state.speed_index,
            stats_open: state.stats_open,
            time_label,
            hover_label,
        };
        if self.bar_text_key.as_ref() != Some(&bar_key) {
            let bmp = rasterize_bar_text(&layout, &bar_key, font, locale);
            let img = renderer.create_image(
                device,
                queue,
                bmp.width as u32,
                bmp.height as u32,
                &bitmap_to_rgba(&bmp),
            );
            self.bar_text_image = Some((layout.bar, img));
            self.bar_text_key = Some(bar_key);
        }

        if let Some(panel) = layout.stats_panel {
            let team_lines: Vec<(String, String, [u8; 3])> = stats
                .teams
                .iter()
                .map(|t| {
                    let left = truncate_ascii(&t.team_name, 14);
                    let right = format!(
                        "{}/{}  K:{} L:{}  D:{}",
                        t.alive_units, t.total_units, t.kills, t.losses, t.damage_dealt
                    );
                    (left, right, t.color)
                })
                .collect();
            let kill_lines: Vec<String> = kill_feed
                .recent_up_to(state.current_tick, MAX_KILL_FEED_ROWS)
                .into_iter()
                .map(|e| {
                    let ts = ReplayHudState::format_time(e.tick);
                    match &e.killer_name {
                        Some(killer) => format!(
                            "{ts} {} -> {}",
                            truncate_ascii(killer, 14),
                            truncate_ascii(&e.victim_name, 14)
                        ),
                        None => format!("{ts} {} slain", truncate_ascii(&e.victim_name, 20)),
                    }
                })
                .collect();
            let panel_key = PanelTextKey {
                panel,
                team_lines,
                kill_lines,
            };
            if self.panel_text_key.as_ref() != Some(&panel_key) {
                let bmp = rasterize_panel_text(&panel_key, font, locale);
                let img = renderer.create_image(
                    device,
                    queue,
                    bmp.width as u32,
                    bmp.height as u32,
                    &bitmap_to_rgba(&bmp),
                );
                self.panel_text_image = Some((panel, img));
                self.panel_text_key = Some(panel_key);
            }
        } else {
            self.panel_text_key = None;
            self.panel_text_image = None;
        }
    }

    pub fn draws<'a>(
        &'a self,
        viewport_w: i32,
        viewport_h: i32,
        state: &ReplayHudState,
        stats: &ReplayStatsSnapshot,
    ) -> Vec<OverlayDraw<'a>> {
        if !state.visible {
            return Vec::new();
        }
        let Some(white) = self.white.as_ref() else {
            return Vec::new();
        };
        let layer = OverlayLayer::Dialog;
        let layout = state.layout(viewport_w, viewport_h);
        let mut draws = Vec::with_capacity(48);

        // Bottom control bar backdrop and 1px frame.
        draws.push(OverlayDraw::fill(
            layer,
            white,
            layout.bar.to_dst(),
            BG_DARK,
            212,
        ));
        push_rect_border(&mut draws, layer, white, layout.bar, BORDER_TINT, 190);

        let hovered = |r: UiRect| state.cursor_pos.is_some_and(|(px, py)| r.contains(px, py));

        // Play/Pause button.
        let play_tint = if state.paused {
            BTN_ACTIVE
        } else if hovered(layout.play_pause) {
            BTN_HOVER
        } else {
            BTN_IDLE
        };
        draws.push(OverlayDraw::fill(
            layer,
            white,
            layout.play_pause.to_dst(),
            play_tint,
            220,
        ));

        // Speed preset pills.
        for (preset, rect) in layout.speed_buttons {
            let tint = if state.speed_index == preset.speed_index {
                BTN_ACTIVE
            } else if hovered(rect) {
                BTN_HOVER
            } else {
                BTN_IDLE
            };
            draws.push(OverlayDraw::fill(layer, white, rect.to_dst(), tint, 220));
        }

        // Stats toggle button.
        let stats_tint = if state.stats_open {
            BTN_ACTIVE
        } else if hovered(layout.stats_button) {
            BTN_HOVER
        } else {
            BTN_IDLE
        };
        draws.push(OverlayDraw::fill(
            layer,
            white,
            layout.stats_button.to_dst(),
            stats_tint,
            220,
        ));

        // Hide button.
        let hide_tint = if hovered(layout.hide_button) {
            BTN_HOVER
        } else {
            BTN_IDLE
        };
        draws.push(OverlayDraw::fill(
            layer,
            white,
            layout.hide_button.to_dst(),
            hide_tint,
            220,
        ));

        // Scrub bar track, fill, optional target marker, hover tick, and handle knob.
        draws.push(OverlayDraw::fill(
            layer,
            white,
            layout.scrub_track.to_dst(),
            TRACK_BG,
            225,
        ));
        let cur_x = layout.x_for_tick(state.current_tick, state.total_ticks);
        let fill_w = (cur_x - layout.scrub_track.x).clamp(0, layout.scrub_track.w);
        if fill_w > 0 {
            draws.push(OverlayDraw::fill(
                layer,
                white,
                [
                    layout.scrub_track.x,
                    layout.scrub_track.y,
                    fill_w,
                    layout.scrub_track.h,
                ],
                TRACK_FILL,
                235,
            ));
        }
        if let Some(target) = state.seeking_target {
            let target_x = layout.x_for_tick(target, state.total_ticks);
            draws.push(OverlayDraw::fill(
                layer,
                white,
                [
                    target_x - 1,
                    layout.scrub_track.y - 3,
                    3,
                    layout.scrub_track.h + 6,
                ],
                TRACK_SEEK,
                245,
            ));
        }
        if let Some(hover_t) = state.hovered_tick {
            let hx = layout.x_for_tick(hover_t, state.total_ticks);
            draws.push(OverlayDraw::fill(
                layer,
                white,
                [hx, layout.scrub_track.y - 2, 1, layout.scrub_track.h + 4],
                HOVER_TICK_TINT,
                180,
            ));
        }
        let handle_x = cur_x.clamp(
            layout.scrub_track.x,
            layout.scrub_track.x + layout.scrub_track.w - 4,
        );
        draws.push(OverlayDraw::fill(
            layer,
            white,
            [
                handle_x - 3,
                layout.scrub_track.y - 4,
                7,
                layout.scrub_track.h + 8,
            ],
            HANDLE_TINT,
            250,
        ));

        if let Some((bar_rect, text_img)) = self.bar_text_image.as_ref() {
            draws.push(OverlayDraw::at(
                layer, text_img, bar_rect.x, bar_rect.y, 255,
            ));
        }

        // Collapsible right-hand Army Scoreboard + Kill-Feed drawer.
        if let Some(panel) = layout.stats_panel {
            draws.push(OverlayDraw::fill(
                layer,
                white,
                panel.to_dst(),
                BG_DARK,
                206,
            ));
            push_rect_border(&mut draws, layer, white, panel, BORDER_TINT, 180);

            let row_h = 18;
            let team_start_y = panel.y + 26;
            for (idx, team) in stats.teams.iter().enumerate() {
                let y = team_start_y + idx as i32 * row_h;
                if y + 12 > panel.y + panel.h - 24 {
                    break;
                }
                draws.push(OverlayDraw::fill(
                    layer,
                    white,
                    [panel.x + 8, y + 3, 8, 10],
                    team.color,
                    240,
                ));
            }

            let divider_y = team_start_y + (stats.teams.len().max(1) as i32) * row_h + 6;
            if divider_y + 24 < panel.y + panel.h {
                draws.push(OverlayDraw::fill(
                    layer,
                    white,
                    [panel.x + 8, divider_y, panel.w - 16, 1],
                    DIVIDER_TINT,
                    160,
                ));
            }

            if let Some((panel_rect, text_img)) = self.panel_text_image.as_ref() {
                draws.push(OverlayDraw::at(
                    layer,
                    text_img,
                    panel_rect.x,
                    panel_rect.y,
                    255,
                ));
            }
        }

        draws
    }
}

fn push_rect_border<'a>(
    draws: &mut Vec<OverlayDraw<'a>>,
    layer: OverlayLayer,
    white: &'a OverlayImage,
    r: UiRect,
    tint: [u8; 3],
    alpha: u8,
) {
    draws.push(OverlayDraw::fill(
        layer,
        white,
        [r.x, r.y, r.w, 1],
        tint,
        alpha,
    ));
    draws.push(OverlayDraw::fill(
        layer,
        white,
        [r.x, r.y + r.h - 1, r.w, 1],
        tint,
        alpha,
    ));
    draws.push(OverlayDraw::fill(
        layer,
        white,
        [r.x, r.y, 1, r.h],
        tint,
        alpha,
    ));
    draws.push(OverlayDraw::fill(
        layer,
        white,
        [r.x + r.w - 1, r.y, 1, r.h],
        tint,
        alpha,
    ));
}

fn format_time_readout(state: &ReplayHudState) -> String {
    let cur = ReplayHudState::format_time(state.current_tick);
    let tot = ReplayHudState::format_time(state.total_ticks);
    if let Some(target) = state.seeking_target {
        format!(
            "Seeking {} ({}/{})",
            ReplayHudState::format_time(target),
            state.current_tick,
            target
        )
    } else {
        format!("{cur} / {tot}  t={}", state.current_tick)
    }
}

fn truncate_ascii(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (i, ch) in text.chars().enumerate() {
        if i >= max_chars {
            break;
        }
        out.push(if ch.is_ascii() { ch } else { '?' });
    }
    out
}

fn draw_label(
    bmp: &mut Bitmap32,
    rel: UiRect,
    text: &str,
    font: &FontFamily,
    color: RgbColor,
    flags: u32,
    locale: &TextLocale,
) {
    let rect = Rect::new(rel.y, rel.x, rel.y + rel.h, rel.x + rel.w);
    draw_string(
        bmp,
        rect,
        TextClip::SameAsRect,
        font,
        STYLE_PLAIN,
        text.as_bytes(),
        color,
        flags,
        0,
        locale,
    );
}

fn rasterize_bar_text(
    layout: &ReplayHudLayout,
    key: &BarTextKey,
    font: &FontFamily,
    locale: &TextLocale,
) -> Bitmap32 {
    let mut bmp = Bitmap32::new(layout.bar.w.max(1), layout.bar.h.max(1), 0);
    let rel = |r: UiRect| UiRect::new(r.x - layout.bar.x, r.y - layout.bar.y, r.w, r.h);

    let center = text_flags::CENTER | text_flags::MIDDLE | text_flags::SHADOW;
    let left_mid = text_flags::MIDDLE | text_flags::SHADOW;
    let right_mid = text_flags::RIGHT | text_flags::MIDDLE | text_flags::SHADOW;

    let play_text = if key.paused { "Play" } else { "Pause" };
    draw_label(
        &mut bmp,
        rel(layout.play_pause),
        play_text,
        font,
        TEXT_PRIMARY,
        center,
        locale,
    );

    if layout.time_box.w > 24 {
        draw_label(
            &mut bmp,
            rel(layout.time_box),
            &key.time_label,
            font,
            TEXT_PRIMARY,
            left_mid,
            locale,
        );
    }

    for (i, &preset) in SPEED_PRESETS.iter().enumerate() {
        let (_, rect) = layout.speed_buttons[i];
        let color = if key.speed_index == preset.speed_index {
            TEXT_ACCENT
        } else {
            TEXT_PRIMARY
        };
        draw_label(
            &mut bmp,
            rel(rect),
            preset.label,
            font,
            color,
            center,
            locale,
        );
    }

    let stats_color = if key.stats_open {
        TEXT_ACCENT
    } else {
        TEXT_PRIMARY
    };
    draw_label(
        &mut bmp,
        rel(layout.stats_button),
        "Stats",
        font,
        stats_color,
        center,
        locale,
    );
    draw_label(
        &mut bmp,
        rel(layout.hide_button),
        "X",
        font,
        TEXT_MUTED,
        center,
        locale,
    );

    if let Some(hover) = &key.hover_label {
        let hint_rect = UiRect::new(
            layout.scrub_track.x - layout.bar.x,
            layout.scrub_track.y - layout.bar.y - 12,
            layout.scrub_track.w,
            12,
        );
        draw_label(
            &mut bmp, hint_rect, hover, font, TEXT_MUTED, right_mid, locale,
        );
    }

    bmp
}

fn rasterize_panel_text(key: &PanelTextKey, font: &FontFamily, locale: &TextLocale) -> Bitmap32 {
    let w = key.panel.w.max(1);
    let h = key.panel.h.max(1);
    let mut bmp = Bitmap32::new(w, h, 0);
    let left_mid = text_flags::MIDDLE | text_flags::SHADOW;
    let right_mid = text_flags::RIGHT | text_flags::MIDDLE | text_flags::SHADOW;

    draw_label(
        &mut bmp,
        UiRect::new(8, 6, w - 16, 18),
        "ARMY SCOREBOARD",
        font,
        TEXT_ACCENT,
        left_mid,
        locale,
    );

    let row_h = 18;
    let team_start_y = 26;
    for (idx, (name, metrics, _color)) in key.team_lines.iter().enumerate() {
        let y = team_start_y + idx as i32 * row_h;
        if y + row_h > h - 24 {
            break;
        }
        draw_label(
            &mut bmp,
            UiRect::new(22, y, (w / 2).max(60), row_h),
            name,
            font,
            TEXT_PRIMARY,
            left_mid,
            locale,
        );
        draw_label(
            &mut bmp,
            UiRect::new(22, y, w - 30, row_h),
            metrics,
            font,
            TEXT_MUTED,
            right_mid,
            locale,
        );
    }

    let kill_header_y = team_start_y + (key.team_lines.len().max(1) as i32) * row_h + 12;
    if kill_header_y + 18 <= h {
        draw_label(
            &mut bmp,
            UiRect::new(8, kill_header_y, w - 16, 18),
            "KILL FEED",
            font,
            TEXT_ACCENT,
            left_mid,
            locale,
        );
        let feed_start_y = kill_header_y + 20;
        for (idx, line) in key.kill_lines.iter().enumerate() {
            let y = feed_start_y + idx as i32 * 16;
            if y + 16 > h - 6 {
                break;
            }
            draw_label(
                &mut bmp,
                UiRect::new(8, y, w - 16, 16),
                line,
                font,
                TEXT_KILL,
                left_mid,
                locale,
            );
        }
    }

    bmp
}

fn bitmap_to_rgba(bmp: &Bitmap32) -> Vec<u8> {
    bmp.pixels
        .iter()
        .flat_map(|&p| [(p >> 16) as u8, (p >> 8) as u8, p as u8, (p >> 24) as u8])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_renderer_emits_zero_draws() {
        let renderer = ReplayHudRenderer::new();
        let state = ReplayHudState::new(1000);
        let stats = ReplayStatsSnapshot::default();
        assert!(!state.visible);
        assert!(renderer.draws(1280, 720, &state, &stats).is_empty());
    }
}
