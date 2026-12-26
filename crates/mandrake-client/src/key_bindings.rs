use mandrake_render::overlay::{OverlayDraw, OverlayImage, OverlayLayer, OverlayRenderer};
use mandrake_tag::Rect;

pub use mandrake_hud::key_bindings::*;

#[derive(Default)]
pub(crate) struct KeyBindingsImage {
    key: Option<(Vec<KeyBindingRow>, Rect)>,
    image: Option<(Rect, OverlayImage)>,
}

impl KeyBindingsImage {
    pub(crate) fn update(
        &mut self,
        renderer: &OverlayRenderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        rows: Option<&[KeyBindingRow]>,
        frame: Rect,
        style: &KeyBindingsStyle<'_>,
    ) {
        let Some(rows) = rows else {
            self.key = None;
            self.image = None;
            return;
        };
        if self
            .key
            .as_ref()
            .is_some_and(|(r, f)| r.as_slice() == rows && *f == frame)
        {
            return;
        }
        self.key = Some((rows.to_vec(), frame));
        self.image = image(rows, frame, style).map(|(r, bmp)| {
            let image = renderer.create_image(
                device,
                queue,
                bmp.width as u32,
                bmp.height as u32,
                &rgba(&bmp),
            );
            (r, image)
        });
    }

    pub(crate) fn draws(&self) -> Option<OverlayDraw<'_>> {
        let (r, image) = self.image.as_ref()?;
        Some(OverlayDraw::at(
            OverlayLayer::PostRasterization(PRIORITY),
            image,
            r.left,
            r.top,
            0xff,
        ))
    }
}
