use mandrake_render::{OverlayDraw, OverlayImage};
use mandrake_tag::Rect;
use mandrake_view::camera::Camera;

use super::*;

// The original engine draws a fixed-footprint ground trapezoid in cell space
// (ahead, side) relative to the observer eye and yaw, independent of pitch or aspect.
pub(super) const OVERHEAD_FRUSTUM_OFFSETS: [(f32, f32); 4] =
    [(30.0, -15.0), (30.0, 15.0), (-5.0, 7.0), (-5.0, -7.0)];

pub fn project_camera_frustum_cells(
    camera: &Camera,
    _aspect: f32,
    cell_width: u16,
    cell_height: u16,
) -> Option<[(f32, f32); 4]> {
    if cell_width == 0 || cell_height == 0 {
        return None;
    }
    let cw = f32::from(cell_width);
    let ch = f32::from(cell_height);
    let eye = camera.eye_position();
    let origin_x = cw * 0.5 - eye[0];
    let origin_y = eye[2] + ch * 0.5;
    let (sin_yaw, cos_yaw) = camera.yaw.sin_cos();
    let fwd_x = sin_yaw;
    let fwd_y = -cos_yaw;
    let side_x = cos_yaw;
    let side_y = sin_yaw;
    let out = OVERHEAD_FRUSTUM_OFFSETS.map(|(ahead, side)| {
        let cell_x = (origin_x + fwd_x * ahead + side_x * side).clamp(0.0, cw);
        let cell_y = (origin_y + fwd_y * ahead + side_y * side).clamp(0.0, ch);
        (cell_x, cell_y)
    });
    Some(out)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn rasterize_minimap_rect(
    rgba: &mut [u8],
    width: i32,
    height: i32,
    x0: i32,
    y0: i32,
    sz: i32,
    color: [u8; 3],
    alpha: u8,
) {
    let x_start = x0.max(0);
    let y_start = y0.max(0);
    let x_end = (x0 + sz).min(width);
    let y_end = (y0 + sz).min(height);
    if alpha == 0 || x_start >= x_end || y_start >= y_end {
        return;
    }
    let w = width as usize;
    let sa = u32::from(alpha);
    let inv_sa = 255 - sa;
    for y in y_start..y_end {
        let row = (y as usize) * w;
        for x in x_start..x_end {
            let idx = (row + (x as usize)) * 4;
            let px = &mut rgba[idx..idx + 4];
            let da = u32::from(px[3]);
            if da == 0 {
                px[0] = color[0];
                px[1] = color[1];
                px[2] = color[2];
                px[3] = alpha;
            } else {
                let da_scaled = (da * inv_sa + 127) / 255;
                let out_a = (sa + da_scaled).max(1);
                px[0] = ((u32::from(color[0]) * sa + u32::from(px[0]) * da_scaled + out_a / 2)
                    / out_a) as u8;
                px[1] = ((u32::from(color[1]) * sa + u32::from(px[1]) * da_scaled + out_a / 2)
                    / out_a) as u8;
                px[2] = ((u32::from(color[2]) * sa + u32::from(px[2]) * da_scaled + out_a / 2)
                    / out_a) as u8;
                px[3] = out_a.min(255) as u8;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn rasterize_minimap_line(
    rgba: &mut [u8],
    width: i32,
    height: i32,
    origin: (i32, i32),
    p0: (i32, i32),
    p1: (i32, i32),
    color: [u8; 3],
    alpha: u8,
    clip: Rect,
    thickness: i32,
) -> bool {
    let dx = p1.0 - p0.0;
    let dy = p1.1 - p0.1;
    let steps = dx.abs().max(dy.abs()).clamp(1, 256);
    let sz = thickness.max(1);
    let half = sz / 2;
    let mut drew = false;
    for s in 0..=steps {
        let t = s as f32 / steps as f32;
        let x = p0.0 + (dx as f32 * t).round() as i32;
        let y = p0.1 + (dy as f32 * t).round() as i32;
        if clip.contains(x, y) {
            rasterize_minimap_rect(
                rgba,
                width,
                height,
                x - origin.0 - half,
                y - origin.1 - half,
                sz,
                color,
                alpha,
            );
            drew = true;
        }
    }
    drew
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_line_draws_sized<'a>(
    draws: &mut Vec<OverlayDraw<'a>>,
    white: &'a OverlayImage,
    p0: (i32, i32),
    p1: (i32, i32),
    color: [u8; 3],
    alpha: u8,
    clip: Rect,
    thickness: i32,
) {
    let dx = p1.0 - p0.0;
    let dy = p1.1 - p0.1;
    let steps = dx.abs().max(dy.abs()).clamp(1, 256);
    let sz = thickness.max(1);
    let half = sz / 2;
    let horizontal_major = dx.abs() >= dy.abs();
    let mut run: Option<[i32; 4]> = None;
    for s in 0..=steps {
        let t = s as f32 / steps as f32;
        let x = p0.0 + (dx as f32 * t).round() as i32;
        let y = p0.1 + (dy as f32 * t).round() as i32;
        if !clip.contains(x, y) {
            if let Some(rect) = run.take() {
                draws.push(OverlayDraw::fill(
                    OverlayLayer::PostRasterization(2),
                    white,
                    rect,
                    color,
                    alpha,
                ));
            }
            continue;
        }
        let rx = x - half;
        let ry = y - half;
        match &mut run {
            Some(rect)
                if horizontal_major
                    && rect[1] == ry
                    && (rx == rect[0] + rect[2] || rx + sz == rect[0]) =>
            {
                let min_x = rect[0].min(rx);
                let max_x = (rect[0] + rect[2]).max(rx + sz);
                rect[0] = min_x;
                rect[2] = max_x - min_x;
            }
            Some(rect)
                if !horizontal_major
                    && rect[0] == rx
                    && (ry == rect[1] + rect[3] || ry + sz == rect[1]) =>
            {
                let min_y = rect[1].min(ry);
                let max_y = (rect[1] + rect[3]).max(ry + sz);
                rect[1] = min_y;
                rect[3] = max_y - min_y;
            }
            Some(rect) => {
                draws.push(OverlayDraw::fill(
                    OverlayLayer::PostRasterization(2),
                    white,
                    *rect,
                    color,
                    alpha,
                ));
                *rect = [rx, ry, sz, sz];
            }
            None => {
                run = Some([rx, ry, sz, sz]);
            }
        }
    }
    if let Some(rect) = run {
        draws.push(OverlayDraw::fill(
            OverlayLayer::PostRasterization(2),
            white,
            rect,
            color,
            alpha,
        ));
    }
}

pub(super) fn push_line_draws<'a>(
    draws: &mut Vec<OverlayDraw<'a>>,
    white: &'a OverlayImage,
    p0: (i32, i32),
    p1: (i32, i32),
    color: [u8; 3],
    alpha: u8,
    clip: Rect,
) {
    push_line_draws_sized(draws, white, p0, p1, color, alpha, clip, 1);
}

pub(super) fn minimap_unit_dot_color(team: i16, local_team: i16, controllable: bool) -> [u8; 3] {
    if local_team >= 0 && team == local_team {
        if controllable {
            [0, 255, 0]
        } else {
            [0, 0, 255]
        }
    } else {
        [255, 0, 0]
    }
}
