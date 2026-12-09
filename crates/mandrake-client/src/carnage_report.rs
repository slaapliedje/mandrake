//! The carnage report lives in `mandrake_hud::carnage_report`; this keeps the client's output
//! (stdout, or the browser's console) and the GPU test of its fade.

pub(crate) use mandrake_hud::carnage_report::*;

use mandrake_session::{PostgameReport, Text};
use mandrake_sim::Simulation;
use mandrake_sim::game_state::GameEnd;
use mandrake_tag::TagLookup;
use std::io;

pub(crate) fn print(
    sim: &Simulation,
    map: &str,
    end: GameEnd,
    alternative_next_level: bool,
    lookup: Option<&TagLookup>,
    names: &[(Text, Text)],
) -> (PostgameReport, io::Result<()>) {
    #[cfg(not(target_arch = "wasm32"))]
    let mut out = io::stdout().lock();
    #[cfg(target_arch = "wasm32")]
    let mut out = crate::web::ConsoleLine(Vec::new());
    print_to(
        &mut out,
        sim,
        map,
        end,
        alternative_next_level,
        lookup,
        names,
    )
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "slow-tests")]
    #[test]
    fn the_screen_fade_darkens_the_whole_target() {
        let Some((device, queue)) = crate::tests::test_gpu() else {
            eprintln!("Notice: no GPU adapter, skipping");
            return;
        };
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let fade = mandrake_render::ScreenFade::new(&device, format);
        let pixels_after = |alpha: f32| -> Vec<u8> {
            let target = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Fade Test Target"),
                size: wgpu::Extent3d {
                    width: 4,
                    height: 4,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = target.create_view(&Default::default());
            let read = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Fade Test Readback"),
                size: 256 * 4,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    depth_slice: None,
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 1.0,
                            g: 0.6,
                            b: 0.2,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            fade.encode(&mut encoder, &view, alpha);
            encoder.copy_texture_to_buffer(
                target.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &read,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(256),
                        rows_per_image: Some(4),
                    },
                },
                wgpu::Extent3d {
                    width: 4,
                    height: 4,
                    depth_or_array_layers: 1,
                },
            );
            queue.submit(std::iter::once(encoder.finish()));
            read.slice(..)
                .map_async(wgpu::MapMode::Read, |r| r.unwrap());
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let bytes = read.slice(..).get_mapped_range().unwrap().to_vec();
            bytes
                .chunks(256)
                .flat_map(|row| row[..16].to_vec())
                .collect()
        };
        for (alpha, rgb) in [
            (0.0f32, [255, 153, 51]),
            (0.5, [128, 77, 26]),
            (1.0, [0, 0, 0]),
        ] {
            let pixels = pixels_after(alpha);
            assert_eq!(pixels.len(), 64);
            for px in pixels.chunks(4) {
                for (got, want) in px[..3].iter().zip(rgb) {
                    assert!((i32::from(*got) - want).abs() <= 1, "{alpha}: {px:?}");
                }
                assert_eq!(px[3], 255, "the frame stays opaque");
            }
        }
    }
}
