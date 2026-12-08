//! The overhead map: shared with the Apollo V4 port in mandrake-hud; the GPU images stay here.

pub use mandrake_hud::minimap::*;

#[derive(Default)]
pub struct MinimapImages {
    map: Option<mandrake_render::OverlayImage>,
    white: Option<mandrake_render::OverlayImage>,
    uploaded: Option<(u64, bool, u32, u32)>,
    cached_frame: Option<(MinimapFrameKey, Option<MinimapFrame>)>,
}

impl MinimapImages {
    pub fn update(
        &mut self,
        renderer: &mandrake_render::OverlayRenderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        map: &OverheadMap,
    ) {
        if !map.drawn() {
            return;
        }
        let (w, h) = (map.overlay_w as u32, map.overlay_h as u32);
        let key = (map.overlay_rev, map.team_mode, w, h);
        if self.uploaded != Some(key) {
            let rgba = map.overlay_rgba();
            match &self.map {
                Some(img) if img.width == w && img.height == h => {
                    mandrake_render::OverlayRenderer::update_image(queue, img, &rgba)
                }
                _ => {
                    self.map =
                        Some(renderer.create_image_filtered(device, queue, w, h, &rgba, true))
                }
            }
            self.uploaded = Some(key);
        }
        if self.white.is_none() {
            self.white = Some(renderer.create_image(device, queue, 1, 1, &[0xff; 4]));
        }
    }

    pub fn cached_frame(&self, key: MinimapFrameKey) -> Option<Option<&MinimapFrame>> {
        self.cached_frame
            .as_ref()
            .filter(|(k, _)| *k == key)
            .map(|(_, frame)| frame.as_ref())
    }

    pub fn store_frame(
        &mut self,
        key: MinimapFrameKey,
        frame: Option<MinimapFrame>,
    ) -> Option<&MinimapFrame> {
        self.cached_frame = Some((key, frame));
        self.cached_frame.as_ref().and_then(|(_, f)| f.as_ref())
    }

    pub fn draws<'a>(&'a self, frame: &MinimapFrame) -> Vec<mandrake_render::OverlayDraw<'a>> {
        use mandrake_render::{OverlayDraw, OverlayLayer};
        let layer = OverlayLayer::PostRasterization(3);
        let mut out = Vec::new();
        if let Some(img) = &self.map {
            out.push(OverlayDraw {
                layer,
                image: img,
                src: [0, 0, img.width as i32, img.height as i32],
                dst: frame.dst,
                alpha: frame.map_alpha,
                tint: [0xff; 3],
            });
        }
        if let Some(white) = &self.white {
            for f in &frame.fills {
                out.push(OverlayDraw::fill(
                    layer,
                    white,
                    f.rect,
                    f.color,
                    frame.fill_alpha,
                ));
            }
        }
        out
    }
}
