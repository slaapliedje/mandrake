use std::collections::{HashMap, HashSet};

use anyhow::{Result, bail};
use mandrake_tag::m3::{
    M3_MAX_SUBMESH_DIM, M3_TERRAIN_TILE_SIZE, TxstTag, terrain_txst_tile_dims,
    update_terrain_txst_tiles,
};
pub use mandrake_view::landscape::PixelRect;

pub const TILE_RGBA_BYTES: usize = M3_TERRAIN_TILE_SIZE * M3_TERRAIN_TILE_SIZE * 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ColormapBrushMode {
    #[default]
    Paint,
    Eyedropper,
    Smudge,
    Tint,
}

impl ColormapBrushMode {
    pub const ALL: [Self; 4] = [Self::Paint, Self::Eyedropper, Self::Smudge, Self::Tint];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Paint => "Paint",
            Self::Eyedropper => "Eyedropper",
            Self::Smudge => "Smudge",
            Self::Tint => "Tint",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ColormapBrushShape {
    #[default]
    Round,
    Square,
}

impl ColormapBrushShape {
    pub const ALL: [Self; 2] = [Self::Round, Self::Square];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Round => "Round",
            Self::Square => "Square",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColormapBrushSettings {
    pub mode: ColormapBrushMode,
    pub shape: ColormapBrushShape,
    pub radius_px: f32,
    pub softness: f32,
    pub opacity: f32,
    pub color: [u8; 3],
}

impl Default for ColormapBrushSettings {
    fn default() -> Self {
        Self {
            mode: ColormapBrushMode::Paint,
            shape: ColormapBrushShape::Round,
            radius_px: 12.0,
            softness: 0.5,
            opacity: 0.85,
            color: [140, 120, 90],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirtyTilePatch {
    pub tx: usize,
    pub ty: usize,
    pub tile_w: usize,
    pub tile_h: usize,
    pub before_rgba: Vec<u8>,
    pub after_rgba: Vec<u8>,
}

impl DirtyTilePatch {
    pub fn pixel_rect(&self) -> PixelRect {
        PixelRect {
            x: (self.tx * self.tile_w) as u32,
            y: (self.ty * self.tile_h) as u32,
            width: self.tile_w as u32,
            height: self.tile_h as u32,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ColormapCanvas {
    submesh_w: usize,
    submesh_h: usize,
    tiles_x: usize,
    tiles_y: usize,
    tile_w: usize,
    tile_h: usize,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    dirty_tiles: HashSet<(usize, usize)>,
    stroke_active: bool,
    stroke_before_tiles: HashMap<(usize, usize), Vec<u8>>,
    smudge_carry: Option<[f32; 3]>,
}

impl ColormapCanvas {
    pub fn from_txst(txst: &TxstTag, submesh_w: usize, submesh_h: usize) -> Result<Self> {
        let (tile_w, tile_h) = terrain_txst_tile_dims(txst, submesh_w, submesh_h)?;
        let tiles_x = submesh_w * 2;
        let tiles_y = submesh_h * 2;
        let width = tiles_x
            .checked_mul(tile_w)
            .ok_or_else(|| anyhow::anyhow!("colormap width overflow"))?;
        let height = tiles_y
            .checked_mul(tile_h)
            .ok_or_else(|| anyhow::anyhow!("colormap height overflow"))?;
        let width_u32 =
            u32::try_from(width).map_err(|_| anyhow::anyhow!("colormap width exceeds u32"))?;
        let height_u32 =
            u32::try_from(height).map_err(|_| anyhow::anyhow!("colormap height exceeds u32"))?;
        let byte_len = width
            .checked_mul(height)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| anyhow::anyhow!("colormap byte size overflow"))?;
        let mut rgba = vec![0u8; byte_len];

        for ty in 0..tiles_y {
            for tx in 0..tiles_x {
                // Terrain stacks are stored right-to-left per row and horizontally flipped per tile.
                let stack_idx = ty * tiles_x + (tiles_x - 1 - tx);
                let Some(tex) = txst.stacks.get(stack_idx).and_then(|s| s.textures.first()) else {
                    bail!("terrain txst stack {stack_idx} missing base colormap texture");
                };
                let tex_w = usize::from(tex.width);
                let tex_h = usize::from(tex.height);
                if tex_w != tile_w || tex_h != tile_h {
                    bail!(
                        "terrain txst stack {stack_idx} dimensions {tex_w}x{tex_h} do not match {tile_w}x{tile_h}"
                    );
                }
                let tile_px = tex.decode_rgba()?;
                if tile_px.len() < tile_w * tile_h * 4 {
                    bail!("terrain txst stack {stack_idx} has invalid decoded dimensions");
                }
                for yy in 0..tile_h {
                    let dst_y = ty * tile_h + yy;
                    let dst_row = (dst_y * width + tx * tile_w) * 4;
                    let src_row = yy * tile_w * 4;
                    for xx in 0..tile_w {
                        let sx = tile_w - 1 - xx;
                        let src_px = src_row + sx * 4;
                        let dst_px = dst_row + xx * 4;
                        rgba[dst_px..dst_px + 4].copy_from_slice(&tile_px[src_px..src_px + 4]);
                    }
                }
            }
        }

        Ok(Self {
            submesh_w,
            submesh_h,
            tiles_x,
            tiles_y,
            tile_w,
            tile_h,
            width: width_u32,
            height: height_u32,
            rgba,
            dirty_tiles: HashSet::new(),
            stroke_active: false,
            stroke_before_tiles: HashMap::new(),
            smudge_carry: None,
        })
    }

    pub fn from_rgba(submesh_w: usize, submesh_h: usize, rgba: Vec<u8>) -> Result<Self> {
        Self::from_rgba_with_tile_size(
            submesh_w,
            submesh_h,
            M3_TERRAIN_TILE_SIZE,
            M3_TERRAIN_TILE_SIZE,
            rgba,
        )
    }

    pub fn from_rgba_with_tile_size(
        submesh_w: usize,
        submesh_h: usize,
        tile_w: usize,
        tile_h: usize,
        rgba: Vec<u8>,
    ) -> Result<Self> {
        let max_dim = usize::from(M3_MAX_SUBMESH_DIM);
        if !(1..=max_dim).contains(&submesh_w) || !(1..=max_dim).contains(&submesh_h) {
            bail!("colormap submesh dimensions {submesh_w}x{submesh_h} out of range 1..={max_dim}");
        }
        if tile_w == 0 || tile_h == 0 {
            bail!("colormap tile dimensions {tile_w}x{tile_h} must be non-zero");
        }
        let tiles_x = submesh_w * 2;
        let tiles_y = submesh_h * 2;
        let width = tiles_x
            .checked_mul(tile_w)
            .ok_or_else(|| anyhow::anyhow!("colormap width overflow"))?;
        let height = tiles_y
            .checked_mul(tile_h)
            .ok_or_else(|| anyhow::anyhow!("colormap height overflow"))?;
        let expected = width
            .checked_mul(height)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| anyhow::anyhow!("colormap byte size overflow"))?;
        if rgba.len() != expected {
            bail!(
                "stitched colormap length {} != expected {expected} ({width}x{height}x4)",
                rgba.len()
            );
        }
        Ok(Self {
            submesh_w,
            submesh_h,
            tiles_x,
            tiles_y,
            tile_w,
            tile_h,
            width: width as u32,
            height: height as u32,
            rgba,
            dirty_tiles: HashSet::new(),
            stroke_active: false,
            stroke_before_tiles: HashMap::new(),
            smudge_carry: None,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn tile_w(&self) -> usize {
        self.tile_w
    }

    pub fn tile_h(&self) -> usize {
        self.tile_h
    }

    pub fn submesh_w(&self) -> usize {
        self.submesh_w
    }

    pub fn submesh_h(&self) -> usize {
        self.submesh_h
    }

    pub fn tiles_x(&self) -> usize {
        self.tiles_x
    }

    pub fn tiles_y(&self) -> usize {
        self.tiles_y
    }

    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    pub fn dirty_tile_count(&self) -> usize {
        self.dirty_tiles.len()
    }

    pub fn has_dirty_tiles(&self) -> bool {
        !self.dirty_tiles.is_empty()
    }

    pub fn pixel_rgb(&self, px: u32, py: u32) -> Option<[u8; 3]> {
        if px >= self.width || py >= self.height {
            return None;
        }
        let idx = (py as usize * self.width as usize + px as usize) * 4;
        Some([self.rgba[idx], self.rgba[idx + 1], self.rgba[idx + 2]])
    }

    pub fn extract_region_rgba(&self, rect: PixelRect) -> Vec<u8> {
        if rect.width == 0 || rect.height == 0 {
            return Vec::new();
        }
        let x0 = rect.x.min(self.width) as usize;
        let y0 = rect.y.min(self.height) as usize;
        let x1 = rect.x.saturating_add(rect.width).min(self.width) as usize;
        let y1 = rect.y.saturating_add(rect.height).min(self.height) as usize;
        let rw = x1.saturating_sub(x0);
        let rh = y1.saturating_sub(y0);
        let mut out = vec![0u8; rw * rh * 4];
        let stride = self.width as usize * 4;
        let row_bytes = rw * 4;
        for row in 0..rh {
            let src = (y0 + row) * stride + x0 * 4;
            let dst = row * row_bytes;
            out[dst..dst + row_bytes].copy_from_slice(&self.rgba[src..src + row_bytes]);
        }
        out
    }

    pub fn begin_stroke(&mut self) {
        self.stroke_before_tiles.clear();
        self.stroke_active = true;
        self.smudge_carry = None;
    }

    pub fn sample_color(
        &self,
        cell_x: f32,
        cell_y: f32,
        cell_width: u16,
        cell_height: u16,
    ) -> Option<[u8; 3]> {
        if cell_width == 0 || cell_height == 0 {
            return None;
        }
        let cw = f32::from(cell_width);
        let ch = f32::from(cell_height);
        if cell_x < 0.0 || cell_y < 0.0 || cell_x > cw || cell_y > ch {
            return None;
        }
        let px = ((cell_x / cw) * self.width as f32)
            .floor()
            .clamp(0.0, (self.width - 1) as f32) as u32;
        let py = ((cell_y / ch) * self.height as f32)
            .floor()
            .clamp(0.0, (self.height - 1) as f32) as u32;
        self.pixel_rgb(px, py)
    }

    pub fn apply_dab(
        &mut self,
        cell_x: f32,
        cell_y: f32,
        cell_width: u16,
        cell_height: u16,
        settings: &ColormapBrushSettings,
    ) -> Option<PixelRect> {
        if settings.mode == ColormapBrushMode::Eyedropper || cell_width == 0 || cell_height == 0 {
            return None;
        }
        let opacity = settings.opacity.clamp(0.0, 1.0);
        if opacity <= 0.0 {
            return None;
        }

        let cx = (cell_x / f32::from(cell_width)) * self.width as f32;
        let cy = (cell_y / f32::from(cell_height)) * self.height as f32;
        let radius = settings.radius_px.max(0.5);
        let softness = settings.softness.clamp(0.0, 1.0);

        let x0_i = (cx - radius).floor().max(0.0) as i32;
        let y0_i = (cy - radius).floor().max(0.0) as i32;
        let x1_i = (cx + radius).ceil().min(self.width as f32 - 1.0) as i32;
        let y1_i = (cy + radius).ceil().min(self.height as f32 - 1.0) as i32;
        if x0_i > x1_i || y0_i > y1_i {
            return None;
        }
        let x0 = x0_i as usize;
        let y0 = y0_i as usize;
        let x1 = x1_i as usize;
        let y1 = y1_i as usize;

        let smudge_source = if settings.mode == ColormapBrushMode::Smudge {
            let sampled =
                self.sample_weighted_average(cx, cy, radius, settings.shape, x0, y0, x1, y1)?;
            let active = match self.smudge_carry {
                Some(carry) => carry,
                None => sampled,
            };
            let next_carry = [
                active[0] * 0.65 + sampled[0] * 0.35,
                active[1] * 0.65 + sampled[1] * 0.35,
                active[2] * 0.65 + sampled[2] * 0.35,
            ];
            self.smudge_carry = Some(next_carry);
            Some(active)
        } else {
            None
        };

        let tx_min = x0 / self.tile_w;
        let tx_max = x1 / self.tile_w;
        let ty_min = y0 / self.tile_h;
        let ty_max = y1 / self.tile_h;
        for ty in ty_min..=ty_max {
            for tx in tx_min..=tx_max {
                self.ensure_tile_snapshot(tx, ty);
            }
        }

        let target_f = [
            f32::from(settings.color[0]),
            f32::from(settings.color[1]),
            f32::from(settings.color[2]),
        ];
        let stride = self.width as usize;
        let mut touched_min_x = usize::MAX;
        let mut touched_min_y = usize::MAX;
        let mut touched_max_x = 0usize;
        let mut touched_max_y = 0usize;

        for py in y0..=y1 {
            let dy = (py as f32 + 0.5) - cy;
            let row_off = py * stride;
            for px in x0..=x1 {
                let dx = (px as f32 + 0.5) - cx;
                let norm_d = match settings.shape {
                    ColormapBrushShape::Round => dx.hypot(dy) / radius,
                    ColormapBrushShape::Square => dx.abs().max(dy.abs()) / radius,
                };
                if norm_d > 1.0 {
                    continue;
                }
                let falloff = brush_falloff(norm_d, softness);
                let alpha = (falloff * opacity).clamp(0.0, 1.0);
                if alpha <= 0.0 {
                    continue;
                }

                let idx = (row_off + px) * 4;
                let dst = [
                    f32::from(self.rgba[idx]),
                    f32::from(self.rgba[idx + 1]),
                    f32::from(self.rgba[idx + 2]),
                ];
                let out = match settings.mode {
                    ColormapBrushMode::Paint => [
                        dst[0] * (1.0 - alpha) + target_f[0] * alpha,
                        dst[1] * (1.0 - alpha) + target_f[1] * alpha,
                        dst[2] * (1.0 - alpha) + target_f[2] * alpha,
                    ],
                    ColormapBrushMode::Tint => {
                        let tinted = [
                            dst[0] * (target_f[0] / 255.0),
                            dst[1] * (target_f[1] / 255.0),
                            dst[2] * (target_f[2] / 255.0),
                        ];
                        [
                            dst[0] * (1.0 - alpha) + tinted[0] * alpha,
                            dst[1] * (1.0 - alpha) + tinted[1] * alpha,
                            dst[2] * (1.0 - alpha) + tinted[2] * alpha,
                        ]
                    }
                    ColormapBrushMode::Smudge => {
                        let carry = smudge_source.unwrap_or(dst);
                        [
                            dst[0] * (1.0 - alpha) + carry[0] * alpha,
                            dst[1] * (1.0 - alpha) + carry[1] * alpha,
                            dst[2] * (1.0 - alpha) + carry[2] * alpha,
                        ]
                    }
                    ColormapBrushMode::Eyedropper => dst,
                };

                let new_r = out[0].round().clamp(0.0, 255.0) as u8;
                let new_g = out[1].round().clamp(0.0, 255.0) as u8;
                let new_b = out[2].round().clamp(0.0, 255.0) as u8;
                self.rgba[idx] = new_r;
                self.rgba[idx + 1] = new_g;
                self.rgba[idx + 2] = new_b;
                self.rgba[idx + 3] = 255;

                let tx = px / self.tile_w;
                let ty = py / self.tile_h;
                self.dirty_tiles.insert((tx, ty));
                touched_min_x = touched_min_x.min(px);
                touched_min_y = touched_min_y.min(py);
                touched_max_x = touched_max_x.max(px);
                touched_max_y = touched_max_y.max(py);
            }
        }

        if touched_min_x == usize::MAX {
            return None;
        }

        Some(self.sync_tile_borders_in_rect(
            touched_min_x,
            touched_min_y,
            touched_max_x,
            touched_max_y,
        ))
    }

    pub fn finish_stroke(&mut self) -> Vec<DirtyTilePatch> {
        self.stroke_active = false;
        self.smudge_carry = None;
        let mut entries: Vec<((usize, usize), Vec<u8>)> =
            self.stroke_before_tiles.drain().collect();
        entries.sort_by_key(|&((tx, ty), _)| (ty, tx));

        let mut patches = Vec::with_capacity(entries.len());
        for ((tx, ty), before_rgba) in entries {
            let after_rgba = self.extract_tile_rgba(tx, ty);
            if before_rgba != after_rgba {
                patches.push(DirtyTilePatch {
                    tx,
                    ty,
                    tile_w: self.tile_w,
                    tile_h: self.tile_h,
                    before_rgba,
                    after_rgba,
                });
            }
        }
        patches
    }

    pub fn apply_tile_patches(
        &mut self,
        patches: &[DirtyTilePatch],
        use_after: bool,
    ) -> Vec<PixelRect> {
        let mut rects = Vec::with_capacity(patches.len());
        let stride = self.width as usize * 4;
        let tile_row_bytes = self.tile_w * 4;
        let tile_rgba_bytes = tile_row_bytes * self.tile_h;
        for patch in patches {
            if patch.tx >= self.tiles_x
                || patch.ty >= self.tiles_y
                || patch.tile_w != self.tile_w
                || patch.tile_h != self.tile_h
            {
                continue;
            }
            let src = if use_after {
                &patch.after_rgba
            } else {
                &patch.before_rgba
            };
            if src.len() != tile_rgba_bytes {
                continue;
            }
            let base_x = patch.tx * self.tile_w;
            let base_y = patch.ty * self.tile_h;
            for yy in 0..self.tile_h {
                let dst_off = (base_y + yy) * stride + base_x * 4;
                let src_off = yy * tile_row_bytes;
                self.rgba[dst_off..dst_off + tile_row_bytes]
                    .copy_from_slice(&src[src_off..src_off + tile_row_bytes]);
            }
            self.dirty_tiles.insert((patch.tx, patch.ty));
            rects.push(patch.pixel_rect());
        }
        rects
    }

    pub fn apply_dirty_tiles_to_txst(&self, txst: &mut TxstTag, quality: u8) -> Result<usize> {
        if self.dirty_tiles.is_empty() {
            return Ok(0);
        }
        let mut tiles: Vec<(usize, usize)> = self.dirty_tiles.iter().copied().collect();
        tiles.sort_by_key(|&(tx, ty)| (ty, tx));
        update_terrain_txst_tiles(
            txst,
            self.submesh_w,
            self.submesh_h,
            &self.rgba,
            &tiles,
            quality,
        )?;
        Ok(tiles.len())
    }

    pub fn clear_dirty_tiles(&mut self) {
        self.dirty_tiles.clear();
    }

    pub fn commit_dirty_tiles(&mut self, txst: &mut TxstTag, quality: u8) -> Result<usize> {
        let count = self.apply_dirty_tiles_to_txst(txst, quality)?;
        self.clear_dirty_tiles();
        Ok(count)
    }

    pub(crate) fn mutate_all_pixels(
        &mut self,
        mut f: impl FnMut(u32, u32, [u8; 3]) -> [u8; 3],
    ) -> Vec<DirtyTilePatch> {
        self.begin_stroke();
        for ty in 0..self.tiles_y {
            for tx in 0..self.tiles_x {
                self.ensure_tile_snapshot(tx, ty);
            }
        }
        let w = self.width as usize;
        let h = self.height as usize;
        for py in 0..h {
            let row_off = py * w;
            for px in 0..w {
                let idx = (row_off + px) * 4;
                let orig = [self.rgba[idx], self.rgba[idx + 1], self.rgba[idx + 2]];
                let next = f(px as u32, py as u32, orig);
                if next != orig {
                    self.rgba[idx] = next[0];
                    self.rgba[idx + 1] = next[1];
                    self.rgba[idx + 2] = next[2];
                    self.rgba[idx + 3] = 255;
                    self.dirty_tiles
                        .insert((px / self.tile_w, py / self.tile_h));
                }
            }
        }
        if w > 0 && h > 0 {
            let _ = self.sync_tile_borders_in_rect(0, 0, w - 1, h - 1);
        }
        self.finish_stroke()
    }

    fn ensure_tile_snapshot(&mut self, tx: usize, ty: usize) {
        if !self.stroke_active
            || tx >= self.tiles_x
            || ty >= self.tiles_y
            || self.stroke_before_tiles.contains_key(&(tx, ty))
        {
            return;
        }
        let tile = self.extract_tile_rgba(tx, ty);
        self.stroke_before_tiles.insert((tx, ty), tile);
    }

    fn extract_tile_rgba(&self, tx: usize, ty: usize) -> Vec<u8> {
        let tile_row_bytes = self.tile_w * 4;
        let mut out = vec![0u8; tile_row_bytes * self.tile_h];
        let stride = self.width as usize * 4;
        let base_x = tx * self.tile_w;
        let base_y = ty * self.tile_h;
        for yy in 0..self.tile_h {
            let src_off = (base_y + yy) * stride + base_x * 4;
            let dst_off = yy * tile_row_bytes;
            out[dst_off..dst_off + tile_row_bytes]
                .copy_from_slice(&self.rgba[src_off..src_off + tile_row_bytes]);
        }
        out
    }

    fn copy_pixel_if_changed(
        &mut self,
        src_x: usize,
        src_y: usize,
        dst_x: usize,
        dst_y: usize,
    ) -> bool {
        let w = self.width as usize;
        let s_idx = (src_y * w + src_x) * 4;
        let d_idx = (dst_y * w + dst_x) * 4;
        let src_px = [
            self.rgba[s_idx],
            self.rgba[s_idx + 1],
            self.rgba[s_idx + 2],
            self.rgba[s_idx + 3],
        ];
        if self.rgba[d_idx..d_idx + 4] == src_px {
            return false;
        }
        let dtx = dst_x / self.tile_w;
        let dty = dst_y / self.tile_h;
        self.ensure_tile_snapshot(dtx, dty);
        self.rgba[d_idx..d_idx + 4].copy_from_slice(&src_px);
        self.dirty_tiles.insert((dtx, dty));
        true
    }

    // Terrain tiles include a 1px overlap gutter copied from the neighboring tile's inner
    // border; run horizontal then vertical so corners propagate too.
    fn sync_tile_borders_in_rect(
        &mut self,
        mut x0: usize,
        mut y0: usize,
        mut x1: usize,
        mut y1: usize,
    ) -> PixelRect {
        let tw = self.tile_w;
        if tw >= 2 {
            let tx_start = x0 / tw;
            let tx_end = x1 / tw;

            if tx_start == 0 && x0 <= 1 {
                for py in y0..=y1 {
                    if self.copy_pixel_if_changed(1, py, 0, py) {
                        x0 = 0;
                    }
                }
            }
            if tx_end + 1 == self.tiles_x && x1 >= tx_end * tw + (tw - 2) {
                let src_x = tx_end * tw + (tw - 2);
                let dst_x = tx_end * tw + (tw - 1);
                for py in y0..=y1 {
                    if self.copy_pixel_if_changed(src_x, py, dst_x, py) {
                        x1 = x1.max(dst_x);
                    }
                }
            }

            let first_seam_x = tx_start.saturating_sub(1);
            let last_seam_x = tx_end.min(self.tiles_x.saturating_sub(2));
            if self.tiles_x >= 2 && first_seam_x <= last_seam_x {
                for seam in first_seam_x..=last_seam_x {
                    let left_inner = seam * tw + (tw - 2);
                    let left_gutter = seam * tw + (tw - 1);
                    let right_gutter = (seam + 1) * tw;
                    let right_inner = (seam + 1) * tw + 1;
                    if x1 >= left_inner && x0 <= right_inner {
                        for py in y0..=y1 {
                            if self.copy_pixel_if_changed(left_inner, py, right_gutter, py) {
                                x0 = x0.min(right_gutter);
                                x1 = x1.max(right_gutter);
                            }
                            if self.copy_pixel_if_changed(right_inner, py, left_gutter, py) {
                                x0 = x0.min(left_gutter);
                                x1 = x1.max(left_gutter);
                            }
                        }
                    }
                }
            }
        }

        let th = self.tile_h;
        if th >= 2 {
            let ty_start = y0 / th;
            let ty_end = y1 / th;

            if ty_start == 0 && y0 <= 1 {
                for px in x0..=x1 {
                    if self.copy_pixel_if_changed(px, 1, px, 0) {
                        y0 = 0;
                    }
                }
            }
            if ty_end + 1 == self.tiles_y && y1 >= ty_end * th + (th - 2) {
                let src_y = ty_end * th + (th - 2);
                let dst_y = ty_end * th + (th - 1);
                for px in x0..=x1 {
                    if self.copy_pixel_if_changed(px, src_y, px, dst_y) {
                        y1 = y1.max(dst_y);
                    }
                }
            }

            let first_seam_y = ty_start.saturating_sub(1);
            let last_seam_y = ty_end.min(self.tiles_y.saturating_sub(2));
            if self.tiles_y >= 2 && first_seam_y <= last_seam_y {
                for seam in first_seam_y..=last_seam_y {
                    let top_inner = seam * th + (th - 2);
                    let top_gutter = seam * th + (th - 1);
                    let bot_gutter = (seam + 1) * th;
                    let bot_inner = (seam + 1) * th + 1;
                    if y1 >= top_inner && y0 <= bot_inner {
                        for px in x0..=x1 {
                            if self.copy_pixel_if_changed(px, top_inner, px, bot_gutter) {
                                y0 = y0.min(bot_gutter);
                                y1 = y1.max(bot_gutter);
                            }
                            if self.copy_pixel_if_changed(px, bot_inner, px, top_gutter) {
                                y0 = y0.min(top_gutter);
                                y1 = y1.max(top_gutter);
                            }
                        }
                    }
                }
            }
        }

        PixelRect {
            x: x0 as u32,
            y: y0 as u32,
            width: (x1 - x0 + 1) as u32,
            height: (y1 - y0 + 1) as u32,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn sample_weighted_average(
        &self,
        cx: f32,
        cy: f32,
        radius: f32,
        shape: ColormapBrushShape,
        x0: usize,
        y0: usize,
        x1: usize,
        y1: usize,
    ) -> Option<[f32; 3]> {
        let stride = self.width as usize;
        let mut sum = [0.0f64; 3];
        let mut w_sum = 0.0f64;
        for py in y0..=y1 {
            let dy = (py as f32 + 0.5) - cy;
            let row_off = py * stride;
            for px in x0..=x1 {
                let dx = (px as f32 + 0.5) - cx;
                let norm_d = match shape {
                    ColormapBrushShape::Round => dx.hypot(dy) / radius,
                    ColormapBrushShape::Square => dx.abs().max(dy.abs()) / radius,
                };
                if norm_d > 1.0 {
                    continue;
                }
                let w = f64::from(1.0 - norm_d * 0.5);
                let idx = (row_off + px) * 4;
                sum[0] += f64::from(self.rgba[idx]) * w;
                sum[1] += f64::from(self.rgba[idx + 1]) * w;
                sum[2] += f64::from(self.rgba[idx + 2]) * w;
                w_sum += w;
            }
        }
        if w_sum <= 0.0 {
            return None;
        }
        Some([
            (sum[0] / w_sum) as f32,
            (sum[1] / w_sum) as f32,
            (sum[2] / w_sum) as f32,
        ])
    }
}

fn brush_falloff(norm_d: f32, softness: f32) -> f32 {
    if norm_d >= 1.0 {
        return 0.0;
    }
    let inner = 1.0 - softness;
    if norm_d <= inner || softness <= 1e-5 {
        return 1.0;
    }
    let t = ((norm_d - inner) / softness).clamp(0.0, 1.0);
    1.0 - t * t * (3.0 - 2.0 * t)
}
