use mandrake_tag::Rect;

use crate::command_bar::{self};
use crate::console::{self};
use crate::scores::{self, ScoreLine};

use mandrake_render::{OverlayDraw, OverlayImage, OverlayLayer, OverlayRenderer};

pub use mandrake_hud::hud::*;

pub(crate) const FPS_LAYER: OverlayLayer = OverlayLayer::PostRasterization(-100);

#[derive(Default)]
pub(crate) struct OverlayImageSlot {
    revision: Option<u64>,
    image: Option<OverlayImage>,
}

impl OverlayImageSlot {
    pub(crate) fn sync(
        &mut self,
        renderer: &OverlayRenderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        revision: u64,
        dims: (u32, u32),
        rgba: impl FnOnce() -> Vec<u8>,
    ) {
        let (w, h) = dims;
        match &mut self.image {
            Some(img) if img.width == w && img.height == h => {
                if self.revision != Some(revision) {
                    OverlayRenderer::update_image(queue, img, &rgba());
                    self.revision = Some(revision);
                }
            }
            slot => {
                *slot = Some(renderer.create_image(device, queue, w, h, &rgba()));
                self.revision = Some(revision);
            }
        }
    }

    pub(crate) fn clear(&mut self) {
        self.revision = None;
        self.image = None;
    }

    pub(crate) fn image(&self) -> Option<&OverlayImage> {
        self.image.as_ref()
    }
}

#[derive(Default)]
pub(crate) struct FpsOverlay {
    key: Option<(Rect, [u8; 32], usize)>,
    band: Rect,
    image: Option<OverlayImage>,
}

impl FpsOverlay {
    pub(crate) fn update(
        &mut self,
        renderer: &OverlayRenderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        text: Option<&[u8]>,
        frame: Rect,
        render: impl FnOnce(&[u8]) -> Option<(Rect, Vec<u8>)>,
    ) {
        let Some(text) = text else {
            self.image = None;
            self.key = None;
            return;
        };
        let mut buf = [0u8; 32];
        let len = text.len().min(buf.len());
        buf[..len].copy_from_slice(&text[..len]);
        let key = (frame, buf, len);
        if self.key.as_ref() == Some(&key) {
            return;
        }
        self.key = Some(key);
        let Some((band, rgba)) = render(&buf[..len]) else {
            self.image = None;
            return;
        };
        let (w, h) = (band.width() as u32, band.height() as u32);
        match &mut self.image {
            Some(img) if img.width == w && img.height == h => {
                OverlayRenderer::update_image(queue, img, &rgba);
                self.band = band;
            }
            slot => {
                *slot = Some(renderer.create_image(device, queue, w, h, &rgba));
                self.band = band;
            }
        }
    }

    pub(crate) fn draw(&self) -> Option<OverlayDraw<'_>> {
        let img = self.image.as_ref()?;
        Some(OverlayDraw::at(
            FPS_LAYER,
            img,
            self.band.left,
            self.band.top,
            0xff,
        ))
    }
}

type LinesKey = (u64, bool, Rect, bool, Option<Vec<u8>>);

struct ChatTagImage {
    rect: Rect,
    color: [u8; 3],
    tag_transparency: u16,
    name: OverlayImage,
    name_transparency: u16,
    stamp: i32,
}

struct LineImage {
    band: Rect,
    band_transparency: u16,
    text_at: (i32, i32),
    text: OverlayImage,
    tag: Option<ChatTagImage>,
}

#[derive(Default)]
pub struct HudImages {
    status: OverlayImageSlot,
    control: OverlayImageSlot,
    prompt: Option<(Rect, OverlayImage)>,
    white: Option<OverlayImage>,
    prompt_revision: Option<(u64, Rect)>,
    lines: Vec<LineImage>,
    lines_revision: Option<LinesKey>,
    speed_popup: Option<(Rect, OverlayImage)>,
    speed_popup_revision: Option<(u64, Rect)>,
    speed_popup_fade: Option<(u16, u16)>,
    fps: FpsOverlay,
    scores: Vec<(Rect, Option<[u16; 3]>, bool, OverlayImage)>,
    scores_key: Option<(Vec<ScoreLine>, i32, Rect)>,
    key_bindings: crate::key_bindings::KeyBindingsImage,
}

impl HudImages {
    pub fn update(
        &mut self,
        renderer: &OverlayRenderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        hud: &Hud,
    ) {
        self.update_prompts(renderer, device, queue, hud);
        self.update_lines(renderer, device, queue, hud);
        self.update_speed_popup(renderer, device, queue, hud);
        self.update_fps(renderer, device, queue, hud);
        self.update_scores(renderer, device, queue, hud);
        if let Some(style) = hud.key_bindings_style() {
            self.key_bindings.update(
                renderer,
                device,
                queue,
                hud.key_rows(),
                hud.view_frame(),
                &style,
            );
        }
        for (id, slot) in [
            (BarId::Status, &mut self.status),
            (BarId::Control, &mut self.control),
        ] {
            if (id == BarId::Status && !hud.status_bar_shown)
                || (id == BarId::Control && !hud.control_bar_shown)
            {
                slot.clear();
                continue;
            }
            let rev = hud.bar_revision(id);
            if slot.revision == Some(rev) {
                continue;
            }
            let bmp = hud.draw(id);
            let dims = (bmp.width.max(0) as u32, bmp.height.max(0) as u32);
            slot.sync(renderer, device, queue, rev, dims, || bmp.to_rgba());
        }
    }

    fn update_fps(
        &mut self,
        renderer: &OverlayRenderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        hud: &Hud,
    ) {
        let mut buf = [0u8; 32];
        let text = hud.fps.write_text(&mut buf);
        self.fps
            .update(renderer, device, queue, text, hud.view_frame(), |_| {
                let (band, black, white) = hud.fps_image()?;
                Some((band, command_bar::coverage_rgba(&black, &white)))
            });
    }

    fn update_speed_popup(
        &mut self,
        renderer: &OverlayRenderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        hud: &Hud,
    ) {
        self.speed_popup_fade = hud.speed_popup_fade;
        let key = (hud.speed_popup_revision, hud.screen_frame());
        if self.speed_popup_revision == Some(key) {
            return;
        }
        self.speed_popup_revision = Some(key);
        self.speed_popup = None;
        let (Some(popup), Some(tags)) = (&hud.speed_popup, hud.prompt_tags()) else {
            return;
        };
        let band = popup.band(tags, hud.screen_frame());
        let (w, h, rgba) = popup.rgba(tags, band);
        self.speed_popup = Some((band, renderer.create_image(device, queue, w, h, &rgba)));
        if self.white.is_none() {
            self.white = Some(renderer.create_image(device, queue, 1, 1, &[0xff; 4]));
        }
    }

    fn update_scores(
        &mut self,
        renderer: &OverlayRenderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        hud: &Hud,
    ) {
        let frame = hud.view_frame();
        if self.scores_key.as_ref().is_some_and(|(lines, w, f)| {
            *w == hud.score_width && *f == frame && lines.as_slice() == hud.score_lines.as_slice()
        }) {
            return;
        }
        self.scores_key = Some((hud.score_lines.clone(), hud.score_width, frame));
        self.scores.clear();
        let Some(tags) = hud.prompt_tags() else {
            return;
        };
        for line in &hud.score_lines {
            let band = scores::line_rect(frame, line, hud.score_width);
            let (w, h, rgba) = scores::line_rgba(tags, line, hud.score_width);
            self.scores.push((
                band,
                line.fill,
                line.active,
                renderer.create_image(device, queue, w, h, &rgba),
            ));
        }
        if self.white.is_none() {
            self.white = Some(renderer.create_image(device, queue, 1, 1, &[0xff; 4]));
        }
    }

    pub fn score_draws(&self) -> Vec<OverlayDraw<'_>> {
        let layer = OverlayLayer::PostRasterization(1);
        let Some(white) = &self.white else {
            return Vec::new();
        };
        let mut draws = Vec::new();
        for (band, fill, active, text) in &self.scores {
            if let Some(c) = fill {
                draws.push(OverlayDraw::fill(
                    layer,
                    white,
                    [
                        band.left,
                        band.top,
                        band.right - band.left,
                        band.bottom - band.top,
                    ],
                    c.map(|v| (v >> 8) as u8),
                    mandrake_render::overlay::transparency_alpha(if *active {
                        scores::FILL_TRANSPARENCY
                    } else {
                        scores::FADED_FILL_TRANSPARENCY
                    }),
                ));
            }
            let alpha = if *active {
                0xff
            } else {
                mandrake_render::overlay::transparency_alpha(scores::FADED_TEXT_TRANSPARENCY)
            };
            draws.push(OverlayDraw::at(layer, text, band.left, band.top, alpha));
        }
        draws
    }

    fn update_prompts(
        &mut self,
        renderer: &OverlayRenderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        hud: &Hud,
    ) {
        let band = hud.prompt_band();
        if self.prompt_revision == Some((hud.console.revision(), band)) {
            return;
        }
        self.prompt_revision = Some((hud.console.revision(), band));
        self.prompt = None;
        let Some(tags) = hud.prompt_tags().filter(|_| hud.console.shown()) else {
            return;
        };
        if band.right <= band.left || band.bottom <= band.top {
            return;
        }
        let (w, h, rgba) = command_bar::prompt_rgba(tags, &hud.console, band);
        self.prompt = Some((band, renderer.create_image(device, queue, w, h, &rgba)));
        if self.white.is_none() {
            self.white = Some(renderer.create_image(device, queue, 1, 1, &[0xff; 4]));
        }
    }

    fn update_lines(
        &mut self,
        renderer: &OverlayRenderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        hud: &Hud,
    ) {
        let frame = hud.view_frame();
        let rev = hud.console_lines.revision();
        let shown = hud.console.shown();
        if self
            .lines_revision
            .as_ref()
            .is_some_and(|(r, back_log, f, s, stop)| {
                *r == rev
                    && *back_log == hud.back_log
                    && *f == frame
                    && *s == shown
                    && stop.as_deref() == hud.stop_line.as_deref()
            })
        {
            for line in &mut self.lines {
                if let Some(tag) = &mut line.tag {
                    let fade = if hud.back_log {
                        0
                    } else {
                        console::chat_fade_stamp(tag.stamp, hud.console_lines.life, hud.console_now)
                    };
                    tag.tag_transparency = console::chat_tag_transparency(fade);
                    tag.name_transparency = fade.min(0xffff) as u16;
                }
            }
            return;
        }
        self.lines_revision = Some((rev, hud.back_log, frame, shown, hud.stop_line.clone()));
        self.lines.clear();
        let Some(tags) = hud.prompt_tags() else {
            return;
        };
        let rows = hud.console_rows();
        let k = rows.len();
        for row in rows {
            let band = row.band;
            if band.right <= band.left || band.bottom <= band.top {
                continue;
            }
            let Some((name, color, fade)) = row.chat else {
                let (w, h, rgba) = console::line_rgba(tags, &row.row.text, band);
                self.lines.push(LineImage {
                    band,
                    band_transparency: console::LINE_BAND_TRANSPARENCY,
                    text_at: (band.left, band.top),
                    text: renderer.create_image(device, queue, w, h, &rgba),
                    tag: None,
                });
                continue;
            };
            let (tag, rest) = console::chat_rects(band);
            let (w, h, rgba) =
                console::text_rgba(tags, &row.row.text, rest, console::LINE_TEXT_FLAGS);
            let text = renderer.create_image(device, queue, w, h, &rgba);
            let (nw, nh, name_rgba) =
                console::text_rgba(tags, &name, tag, console::CHAT_NAME_FLAGS);
            let name_image = renderer.create_image(device, queue, nw, nh, &name_rgba);
            self.lines.push(LineImage {
                band,
                band_transparency: if row.row.team {
                    console::TEAM_LINE_BAND_TRANSPARENCY
                } else {
                    console::LINE_BAND_TRANSPARENCY
                },
                text_at: (rest.left, rest.top),
                text,
                tag: Some(ChatTagImage {
                    rect: tag,
                    color: color.map(|c| (c >> 8) as u8),
                    tag_transparency: console::chat_tag_transparency(fade),
                    name: name_image,
                    name_transparency: fade.min(0xffff) as u16,
                    stamp: row.row.stamp,
                }),
            });
        }
        if let Some(text) = &hud.stop_line {
            let band = console::line_band(frame, k, shown);
            if band.right > band.left && band.bottom > band.top {
                let (w, h, rgba) = console::line_rgba(tags, text, band);
                self.lines.push(LineImage {
                    band,
                    band_transparency: console::LINE_BAND_TRANSPARENCY,
                    text_at: (band.left, band.top),
                    text: renderer.create_image(device, queue, w, h, &rgba),
                    tag: None,
                });
            }
        }
        if self.white.is_none() {
            self.white = Some(renderer.create_image(device, queue, 1, 1, &[0xff; 4]));
        }
    }

    pub fn console_draws(&self) -> Vec<OverlayDraw<'_>> {
        let layer = OverlayLayer::PostRasterization(1);
        let Some(white) = &self.white else {
            return Vec::new();
        };
        let fill_in = |band: &Rect, color: [u8; 3], transparency| {
            OverlayDraw::fill(
                layer,
                white,
                [
                    band.left,
                    band.top,
                    band.right - band.left,
                    band.bottom - band.top,
                ],
                color,
                mandrake_render::overlay::transparency_alpha(transparency),
            )
        };
        let fill = |band: &Rect, transparency| fill_in(band, [0; 3], transparency);
        let mut draws = Vec::new();
        for line in &self.lines {
            draws.push(fill(&line.band, line.band_transparency));
            if let Some(tag) = &line.tag {
                draws.push(fill_in(&tag.rect, tag.color, tag.tag_transparency));
                draws.push(OverlayDraw::at(
                    layer,
                    &tag.name,
                    tag.rect.left,
                    tag.rect.top,
                    mandrake_render::overlay::transparency_alpha(tag.name_transparency),
                ));
            }
            draws.push(OverlayDraw::at(
                layer,
                &line.text,
                line.text_at.0,
                line.text_at.1,
                0xff,
            ));
        }
        if let (Some((band, text)), Some((band_t, text_t))) =
            (&self.speed_popup, self.speed_popup_fade)
        {
            draws.push(fill(band, band_t));
            draws.push(OverlayDraw::at(
                layer,
                text,
                band.left,
                band.top,
                mandrake_render::overlay::transparency_alpha(text_t),
            ));
        }
        let Some((band, text)) = &self.prompt else {
            return draws;
        };
        draws.extend([
            fill(band, command_bar::PROMPT_BAND_TRANSPARENCY),
            OverlayDraw::at(layer, text, band.left, band.top, 0xff),
        ]);
        draws
    }

    pub fn key_binding_draws(&self) -> Option<OverlayDraw<'_>> {
        self.key_bindings.draws()
    }

    pub fn fps_draws(&self) -> Option<OverlayDraw<'_>> {
        self.fps.draw()
    }

    pub fn draws<'a>(&'a self, hud: &Hud, translucent: bool) -> Vec<OverlayDraw<'a>> {
        let alpha = mandrake_render::overlay::transparency_alpha(if translucent {
            mandrake_render::overlay::TRANSLUCENT_BAR_TRANSPARENCY
        } else {
            0
        });
        [(&self.status, &hud.status), (&self.control, &hud.control)]
            .into_iter()
            .filter_map(|(slot, bar)| {
                let img = slot.image()?;
                Some(OverlayDraw::at(
                    OverlayLayer::Dialog,
                    img,
                    bar.rect.left,
                    bar.rect.top,
                    alpha,
                ))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fps_display_is_the_last_effect_under_the_bars() {
        assert_eq!(FPS_LAYER, OverlayLayer::PostRasterization(-100));
        assert!(
            FPS_LAYER > OverlayLayer::PostRasterization(3),
            "over the map"
        );
        assert!(
            FPS_LAYER > OverlayLayer::PostRasterization(1),
            "over the console"
        );
        assert!(FPS_LAYER < OverlayLayer::Dialog, "under the bars");
    }
}
