use mandrake_tag::collection::TerrainTexture;

pub const WORLD_UNITS_PER_PIXEL_SHIFT: u32 = 6;
const SUBMESH_PIXELS: u32 = 256;

pub const DARKEN_FLOOR: i32 = 0x40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayMode {
    Darken,
    Lighten,
    Min,
}

impl OverlayMode {
    pub fn from_descriptor_flags(flags: u32) -> Self {
        if flags & 1 != 0 {
            Self::Lighten
        } else {
            Self::Darken
        }
    }

    fn drawn_last(self) -> bool {
        self == Self::Lighten
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ShadeOverlay<'a> {
    pub x: i32,
    pub y: i32,
    pub pixels: &'a [u8],
    pub width: i16,
    pub height: i16,
    pub row_bytes: i16,
    pub intensity: u16,
    pub mode: OverlayMode,
}

impl PartialEq for ShadeOverlay<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.x == other.x
            && self.y == other.y
            && self.intensity == other.intensity
            && self.width == other.width
            && self.height == other.height
            && self.row_bytes == other.row_bytes
            && self.mode == other.mode
            && self.pixels.len() == other.pixels.len()
            && (self.pixels.as_ptr() == other.pixels.as_ptr() || self.pixels == other.pixels)
    }
}

impl Eq for ShadeOverlay<'_> {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl PixelRect {
    #[cfg(test)]
    fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x as i32
            && y >= self.y as i32
            && x < (self.x + self.width) as i32
            && y < (self.y + self.height) as i32
    }

    fn intersects(&self, o: &PixelRect) -> bool {
        self.x < o.x + o.width
            && o.x < self.x + self.width
            && self.y < o.y + o.height
            && o.y < self.y + self.height
    }
}

impl ShadeOverlay<'_> {
    pub fn pixel_rect(&self, map_w: u32, map_h: u32) -> Option<PixelRect> {
        let x0 = self.x >> WORLD_UNITS_PER_PIXEL_SHIFT;
        let y0 = self.y >> WORLD_UNITS_PER_PIXEL_SHIFT;
        let x1 = (x0 + i32::from(self.width)).min(map_w as i32);
        let y1 = (y0 + i32::from(self.height)).min(map_h as i32);
        let (x0, y0) = (x0.max(0), y0.max(0));
        (x1 > x0 && y1 > y0).then(|| PixelRect {
            x: x0 as u32,
            y: y0 as u32,
            width: (x1 - x0) as u32,
            height: (y1 - y0) as u32,
        })
    }

    pub fn rasterize(&self, buf: &mut [u8], window: PixelRect) {
        self.rasterize_with(buf, window, &mut Vec::new());
    }

    fn rasterize_with(&self, buf: &mut [u8], window: PixelRect, row_hv: &mut Vec<i16>) {
        let (w, h) = (i32::from(self.width), i32::from(self.height));
        if w <= 0 || h <= 0 {
            return;
        }
        let px = self.x >> WORLD_UNITS_PER_PIXEL_SHIFT;
        let py = self.y >> WORLD_UNITS_PER_PIXEL_SHIFT;
        let clip = |first: i32, origin: u32, size: u32, len: i32| -> (i32, i32) {
            let lo = i64::from(origin) - i64::from(first);
            let hi = lo + i64::from(size);
            (
                lo.clamp(0, i64::from(len)) as i32,
                hi.clamp(0, i64::from(len)) as i32,
            )
        };
        let (c0, c1) = clip(px, window.x, window.width, w);
        let (r0, r1) = clip(py, window.y, window.height, h);
        if c0 >= c1 || r0 >= r1 {
            return;
        }
        let stride = window.width as usize;
        let dst_col = (px + c0 - window.x as i32) as usize;
        let dst_row_base = (py + r0 - window.y as i32) as usize * stride + dst_col;
        let visible = (c1 - c0) as usize;
        let row_bytes_i = i32::from(self.row_bytes);
        let in_bounds = row_bytes_i >= 0
            && (r1 - 1) as usize * row_bytes_i as usize + c1 as usize <= self.pixels.len();

        match self.mode {
            OverlayMode::Min => {
                if in_bounds {
                    let rb = row_bytes_i as usize;
                    let c0u = c0 as usize;
                    let c1u = c1 as usize;
                    for (ri, r) in (r0..r1).enumerate() {
                        let o = dst_row_base + ri * stride;
                        let src_row = &self.pixels[r as usize * rb + c0u..r as usize * rb + c1u];
                        for (d, &s) in buf[o..o + visible].iter_mut().zip(src_row) {
                            *d = (*d).min(s);
                        }
                    }
                } else {
                    let row_bytes = self.row_bytes as isize;
                    for (ri, r) in (r0..r1).enumerate() {
                        let o = dst_row_base + ri * stride;
                        for (c, d) in (c0..c1).zip(&mut buf[o..o + visible]) {
                            let idx = r as isize * row_bytes + c as isize;
                            let s = usize::try_from(idx)
                                .ok()
                                .and_then(|idx| self.pixels.get(idx))
                                .copied()
                                .unwrap_or(0);
                            *d = (*d).min(s);
                        }
                    }
                }
            }
            OverlayMode::Darken | OverlayMode::Lighten => {
                if self.intensity == 0 {
                    return;
                }
                let fx = !self.x & 0x3f;
                let fy = !self.y & 0x3f;
                let intensity = i32::from(self.intensity);
                let lighten = self.mode == OverlayMode::Lighten;
                if in_bounds {
                    let rb = row_bytes_i as usize;
                    let c0u = c0 as usize;
                    let r0u = r0 as usize;
                    let r1u = r1 as usize;
                    row_hv.clear();
                    row_hv.resize(visible, 0);
                    #[cfg(target_arch = "x86_64")]
                    if visible >= 8 && std::arch::is_x86_feature_detected!("avx2") {
                        unsafe {
                            rasterize_filtered_avx2(
                                self.pixels,
                                rb,
                                buf,
                                stride,
                                dst_row_base,
                                r0u,
                                r1u,
                                c0u,
                                visible,
                                fx,
                                fy,
                                intensity,
                                lighten,
                                row_hv,
                            );
                        }
                        return;
                    }
                    rasterize_filtered_scalar(
                        self.pixels,
                        rb,
                        buf,
                        stride,
                        dst_row_base,
                        r0u,
                        r1u,
                        c0u,
                        visible,
                        fx,
                        fy,
                        intensity,
                        lighten,
                        row_hv,
                    );
                } else {
                    self.rasterize_filtered_fallback(
                        buf,
                        stride,
                        dst_row_base,
                        r0,
                        r1,
                        c0,
                        c1,
                        fx,
                        fy,
                        intensity,
                        lighten,
                    );
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn rasterize_filtered_fallback(
        &self,
        buf: &mut [u8],
        stride: usize,
        dst_row_base: usize,
        r0: i32,
        r1: i32,
        c0: i32,
        c1: i32,
        fx: i32,
        fy: i32,
        intensity: i32,
        lighten: bool,
    ) {
        let row_bytes = self.row_bytes as isize;
        let visible = (c1 - c0) as usize;
        let (cs, rs) = ((c0 - 1).max(0), (r0 - 1).max(0));
        let mut row_carry = vec![0i32; (c1 - cs) as usize];
        for r in rs..r1 {
            let mut col_carry = 0i32;
            let o = dst_row_base + (r.max(r0) - r0) as usize * stride;
            let out = &mut buf[o..o + visible];
            for c in cs..c1 {
                let idx = r as isize * row_bytes + c as isize;
                let s = usize::try_from(idx)
                    .ok()
                    .and_then(|idx| self.pixels.get(idx))
                    .map_or(0, |&p| i32::from(p));
                let a = (s * intensity) >> 16;
                let hs = fx * a;
                let hv = hs + col_carry;
                col_carry = 63 * a - hs;
                let vs = fy * hv;
                let carry = &mut row_carry[(c - cs) as usize];
                let v = (*carry + vs) >> 12;
                *carry = 63 * hv - vs;
                if r < r0 || c < c0 {
                    continue;
                }
                let d = &mut out[(c - c0) as usize];
                let shade = i32::from(*d);
                if lighten {
                    *d = (shade + v).min(255) as u8;
                } else if a != 0 {
                    *d = (((255 - v) * shade) >> 8).max(DARKEN_FLOOR).min(shade) as u8;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn rasterize_filtered_scalar(
    pixels: &[u8],
    rb: usize,
    buf: &mut [u8],
    stride: usize,
    dst_row_base: usize,
    r0: usize,
    r1: usize,
    c0: usize,
    visible: usize,
    fx: i32,
    fy: i32,
    intensity: i32,
    lighten: bool,
    row_hv: &mut [i16],
) {
    let inv_fx = 63 - fx;
    let inv_fy = 63 - fy;
    if r0 > 0 {
        let src_row = &pixels[(r0 - 1) * rb..(r0 - 1) * rb + c0 + visible];
        let mut a_left = if c0 > 0 {
            (i32::from(src_row[c0 - 1]) * intensity) >> 16
        } else {
            0
        };
        for (hv_out, &s) in row_hv.iter_mut().zip(&src_row[c0..c0 + visible]) {
            let a = (i32::from(s) * intensity) >> 16;
            *hv_out = (fx * a + inv_fx * a_left) as i16;
            a_left = a;
        }
    }
    if lighten {
        for (ri, r) in (r0..r1).enumerate() {
            let src_row = &pixels[r * rb..r * rb + c0 + visible];
            let out = &mut buf[dst_row_base + ri * stride..dst_row_base + ri * stride + visible];
            let mut a_left = if c0 > 0 {
                (i32::from(src_row[c0 - 1]) * intensity) >> 16
            } else {
                0
            };
            for ((d, hv_slot), &s) in out
                .iter_mut()
                .zip(row_hv.iter_mut())
                .zip(&src_row[c0..c0 + visible])
            {
                let a = (i32::from(s) * intensity) >> 16;
                let hv = fx * a + inv_fx * a_left;
                a_left = a;
                let hv_prev = i32::from(*hv_slot);
                *hv_slot = hv as i16;
                let v = (inv_fy * hv_prev + fy * hv) >> 12;
                if v != 0 {
                    *d = (i32::from(*d) + v).min(255) as u8;
                }
            }
        }
    } else {
        for (ri, r) in (r0..r1).enumerate() {
            let src_row = &pixels[r * rb..r * rb + c0 + visible];
            let out = &mut buf[dst_row_base + ri * stride..dst_row_base + ri * stride + visible];
            let mut a_left = if c0 > 0 {
                (i32::from(src_row[c0 - 1]) * intensity) >> 16
            } else {
                0
            };
            for ((d, hv_slot), &s) in out
                .iter_mut()
                .zip(row_hv.iter_mut())
                .zip(&src_row[c0..c0 + visible])
            {
                let a = (i32::from(s) * intensity) >> 16;
                let hv = fx * a + inv_fx * a_left;
                a_left = a;
                let hv_prev = i32::from(*hv_slot);
                *hv_slot = hv as i16;
                if a != 0 {
                    let v = (inv_fy * hv_prev + fy * hv) >> 12;
                    let shade = i32::from(*d);
                    *d = (((255 - v) * shade) >> 8).max(DARKEN_FLOOR).min(shade) as u8;
                }
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[allow(clippy::too_many_arguments)]
unsafe fn rasterize_filtered_avx2(
    pixels: &[u8],
    rb: usize,
    buf: &mut [u8],
    stride: usize,
    dst_row_base: usize,
    r0: usize,
    r1: usize,
    c0: usize,
    visible: usize,
    fx: i32,
    fy: i32,
    intensity: i32,
    lighten: bool,
    row_hv: &mut [i16],
) {
    use std::arch::x86_64::*;

    let inv_fx = 63 - fx;
    let inv_fy = 63 - fy;
    let v_int = _mm256_set1_epi16(intensity as i16);
    let v_fx = _mm256_set1_epi16(fx as i16);
    let v_inv_fx = _mm256_set1_epi16(inv_fx as i16);
    let v_fy_pair = _mm256_set1_epi32((fy << 16) | inv_fy);
    let v_255 = _mm256_set1_epi16(255);
    let v_64 = _mm256_set1_epi16(DARKEN_FLOOR as i16);
    let v_zero = _mm256_setzero_si256();

    let s_int = _mm_set1_epi16(intensity as i16);
    let s_fx = _mm_set1_epi16(fx as i16);
    let s_inv_fx = _mm_set1_epi16(inv_fx as i16);
    let s_fy_pair = _mm_set1_epi32((fy << 16) | inv_fy);
    let s_255 = _mm_set1_epi16(255);
    let s_64 = _mm_set1_epi16(DARKEN_FLOOR as i16);
    let s_zero = _mm_setzero_si128();

    let start = usize::from(c0 == 0);
    let px_ptr = pixels.as_ptr();
    let hv_ptr = row_hv.as_mut_ptr();

    if r0 > 0 {
        let src_row = unsafe { px_ptr.add((r0 - 1) * rb) };
        if c0 == 0 {
            let a = (i32::from(unsafe { *src_row }) * intensity) >> 16;
            unsafe { *hv_ptr = (fx * a) as i16 };
        }
        let mut j = start;
        while j + 16 <= visible {
            unsafe {
                let src_cur =
                    _mm256_cvtepu8_epi16(_mm_loadu_si128(src_row.add(c0 + j) as *const __m128i));
                let src_left = _mm256_cvtepu8_epi16(_mm_loadu_si128(
                    src_row.add(c0 + j - 1) as *const __m128i
                ));
                let a_cur = _mm256_mulhi_epu16(src_cur, v_int);
                let a_left = _mm256_mulhi_epu16(src_left, v_int);
                let hv = _mm256_add_epi16(
                    _mm256_mullo_epi16(a_cur, v_fx),
                    _mm256_mullo_epi16(a_left, v_inv_fx),
                );
                _mm256_storeu_si256(hv_ptr.add(j) as *mut __m256i, hv);
            }
            j += 16;
        }
        if j + 8 <= visible {
            unsafe {
                let src_cur =
                    _mm_cvtepu8_epi16(_mm_loadl_epi64(src_row.add(c0 + j) as *const __m128i));
                let src_left =
                    _mm_cvtepu8_epi16(_mm_loadl_epi64(src_row.add(c0 + j - 1) as *const __m128i));
                let a_cur = _mm_mulhi_epu16(src_cur, s_int);
                let a_left = _mm_mulhi_epu16(src_left, s_int);
                let hv = _mm_add_epi16(
                    _mm_mullo_epi16(a_cur, s_fx),
                    _mm_mullo_epi16(a_left, s_inv_fx),
                );
                _mm_storeu_si128(hv_ptr.add(j) as *mut __m128i, hv);
            }
            j += 8;
        }
        while j < visible {
            unsafe {
                let a_cur = (i32::from(*src_row.add(c0 + j)) * intensity) >> 16;
                let a_left = (i32::from(*src_row.add(c0 + j - 1)) * intensity) >> 16;
                *hv_ptr.add(j) = (fx * a_cur + inv_fx * a_left) as i16;
            }
            j += 1;
        }
    }

    for (ri, r) in (r0..r1).enumerate() {
        let src_row = unsafe { px_ptr.add(r * rb) };
        let out_slice = &mut buf[dst_row_base + ri * stride..dst_row_base + ri * stride + visible];
        let out_ptr = out_slice.as_mut_ptr();

        if c0 == 0 {
            unsafe {
                let a = (i32::from(*src_row) * intensity) >> 16;
                let hv = fx * a;
                let hv_prev = i32::from(*hv_ptr);
                *hv_ptr = hv as i16;
                if lighten {
                    let v = (inv_fy * hv_prev + fy * hv) >> 12;
                    if v != 0 {
                        *out_ptr = (i32::from(*out_ptr) + v).min(255) as u8;
                    }
                } else if a != 0 {
                    let v = (inv_fy * hv_prev + fy * hv) >> 12;
                    let shade = i32::from(*out_ptr);
                    *out_ptr = (((255 - v) * shade) >> 8).max(DARKEN_FLOOR).min(shade) as u8;
                }
            }
        }

        let mut j = start;
        if lighten {
            while j + 16 <= visible {
                unsafe {
                    let src_cur = _mm256_cvtepu8_epi16(_mm_loadu_si128(
                        src_row.add(c0 + j) as *const __m128i
                    ));
                    let src_left = _mm256_cvtepu8_epi16(_mm_loadu_si128(
                        src_row.add(c0 + j - 1) as *const __m128i
                    ));
                    let a_cur = _mm256_mulhi_epu16(src_cur, v_int);
                    let a_left = _mm256_mulhi_epu16(src_left, v_int);
                    let hv = _mm256_add_epi16(
                        _mm256_mullo_epi16(a_cur, v_fx),
                        _mm256_mullo_epi16(a_left, v_inv_fx),
                    );
                    let hv_prev = _mm256_loadu_si256(hv_ptr.add(j) as *const __m256i);
                    _mm256_storeu_si256(hv_ptr.add(j) as *mut __m256i, hv);
                    let both = _mm256_or_si256(hv, hv_prev);
                    if _mm256_testz_si256(both, both) == 0 {
                        let lo = _mm256_srai_epi32(
                            _mm256_madd_epi16(_mm256_unpacklo_epi16(hv_prev, hv), v_fy_pair),
                            12,
                        );
                        let hi = _mm256_srai_epi32(
                            _mm256_madd_epi16(_mm256_unpackhi_epi16(hv_prev, hv), v_fy_pair),
                            12,
                        );
                        let v = _mm256_packus_epi32(lo, hi);
                        let shade =
                            _mm256_cvtepu8_epi16(_mm_loadu_si128(out_ptr.add(j) as *const __m128i));
                        let res = _mm256_min_epi16(_mm256_add_epi16(shade, v), v_255);
                        let packed = _mm256_packus_epi16(res, res);
                        let ordered = _mm256_permute4x64_epi64(packed, 0b11_01_10_00);
                        _mm_storeu_si128(
                            out_ptr.add(j) as *mut __m128i,
                            _mm256_castsi256_si128(ordered),
                        );
                    }
                }
                j += 16;
            }
            if j + 8 <= visible {
                unsafe {
                    let src_cur =
                        _mm_cvtepu8_epi16(_mm_loadl_epi64(src_row.add(c0 + j) as *const __m128i));
                    let src_left = _mm_cvtepu8_epi16(_mm_loadl_epi64(
                        src_row.add(c0 + j - 1) as *const __m128i
                    ));
                    let a_cur = _mm_mulhi_epu16(src_cur, s_int);
                    let a_left = _mm_mulhi_epu16(src_left, s_int);
                    let hv = _mm_add_epi16(
                        _mm_mullo_epi16(a_cur, s_fx),
                        _mm_mullo_epi16(a_left, s_inv_fx),
                    );
                    let hv_prev = _mm_loadu_si128(hv_ptr.add(j) as *const __m128i);
                    _mm_storeu_si128(hv_ptr.add(j) as *mut __m128i, hv);
                    let both = _mm_or_si128(hv, hv_prev);
                    if _mm_testz_si128(both, both) == 0 {
                        let lo = _mm_srai_epi32(
                            _mm_madd_epi16(_mm_unpacklo_epi16(hv_prev, hv), s_fy_pair),
                            12,
                        );
                        let hi = _mm_srai_epi32(
                            _mm_madd_epi16(_mm_unpackhi_epi16(hv_prev, hv), s_fy_pair),
                            12,
                        );
                        let v = _mm_packus_epi32(lo, hi);
                        let shade =
                            _mm_cvtepu8_epi16(_mm_loadl_epi64(out_ptr.add(j) as *const __m128i));
                        let res = _mm_min_epi16(_mm_add_epi16(shade, v), s_255);
                        let packed = _mm_packus_epi16(res, res);
                        _mm_storel_epi64(out_ptr.add(j) as *mut __m128i, packed);
                    }
                }
                j += 8;
            }
            while j < visible {
                unsafe {
                    let a_cur = (i32::from(*src_row.add(c0 + j)) * intensity) >> 16;
                    let a_left = (i32::from(*src_row.add(c0 + j - 1)) * intensity) >> 16;
                    let hv = fx * a_cur + inv_fx * a_left;
                    let hv_prev = i32::from(*hv_ptr.add(j));
                    *hv_ptr.add(j) = hv as i16;
                    let v = (inv_fy * hv_prev + fy * hv) >> 12;
                    if v != 0 {
                        let d = out_ptr.add(j);
                        *d = (i32::from(*d) + v).min(255) as u8;
                    }
                }
                j += 1;
            }
        } else {
            while j + 16 <= visible {
                unsafe {
                    let src_cur = _mm256_cvtepu8_epi16(_mm_loadu_si128(
                        src_row.add(c0 + j) as *const __m128i
                    ));
                    let src_left = _mm256_cvtepu8_epi16(_mm_loadu_si128(
                        src_row.add(c0 + j - 1) as *const __m128i
                    ));
                    let a_cur = _mm256_mulhi_epu16(src_cur, v_int);
                    let a_left = _mm256_mulhi_epu16(src_left, v_int);
                    let hv = _mm256_add_epi16(
                        _mm256_mullo_epi16(a_cur, v_fx),
                        _mm256_mullo_epi16(a_left, v_inv_fx),
                    );
                    let hv_prev = _mm256_loadu_si256(hv_ptr.add(j) as *const __m256i);
                    _mm256_storeu_si256(hv_ptr.add(j) as *mut __m256i, hv);
                    if _mm256_testz_si256(a_cur, a_cur) == 0 {
                        let lo = _mm256_srai_epi32(
                            _mm256_madd_epi16(_mm256_unpacklo_epi16(hv_prev, hv), v_fy_pair),
                            12,
                        );
                        let hi = _mm256_srai_epi32(
                            _mm256_madd_epi16(_mm256_unpackhi_epi16(hv_prev, hv), v_fy_pair),
                            12,
                        );
                        let v = _mm256_packus_epi32(lo, hi);
                        let shade =
                            _mm256_cvtepu8_epi16(_mm_loadu_si128(out_ptr.add(j) as *const __m128i));
                        let inv_v = _mm256_sub_epi16(v_255, v);
                        let dark = _mm256_srli_epi16(_mm256_mullo_epi16(inv_v, shade), 8);
                        let dark = _mm256_min_epi16(_mm256_max_epi16(dark, v_64), shade);
                        let zero_mask = _mm256_cmpeq_epi16(a_cur, v_zero);
                        let res = _mm256_blendv_epi8(dark, shade, zero_mask);
                        let packed = _mm256_packus_epi16(res, res);
                        let ordered = _mm256_permute4x64_epi64(packed, 0b11_01_10_00);
                        _mm_storeu_si128(
                            out_ptr.add(j) as *mut __m128i,
                            _mm256_castsi256_si128(ordered),
                        );
                    }
                }
                j += 16;
            }
            if j + 8 <= visible {
                unsafe {
                    let src_cur =
                        _mm_cvtepu8_epi16(_mm_loadl_epi64(src_row.add(c0 + j) as *const __m128i));
                    let src_left = _mm_cvtepu8_epi16(_mm_loadl_epi64(
                        src_row.add(c0 + j - 1) as *const __m128i
                    ));
                    let a_cur = _mm_mulhi_epu16(src_cur, s_int);
                    let a_left = _mm_mulhi_epu16(src_left, s_int);
                    let hv = _mm_add_epi16(
                        _mm_mullo_epi16(a_cur, s_fx),
                        _mm_mullo_epi16(a_left, s_inv_fx),
                    );
                    let hv_prev = _mm_loadu_si128(hv_ptr.add(j) as *const __m128i);
                    _mm_storeu_si128(hv_ptr.add(j) as *mut __m128i, hv);
                    if _mm_testz_si128(a_cur, a_cur) == 0 {
                        let lo = _mm_srai_epi32(
                            _mm_madd_epi16(_mm_unpacklo_epi16(hv_prev, hv), s_fy_pair),
                            12,
                        );
                        let hi = _mm_srai_epi32(
                            _mm_madd_epi16(_mm_unpackhi_epi16(hv_prev, hv), s_fy_pair),
                            12,
                        );
                        let v = _mm_packus_epi32(lo, hi);
                        let shade =
                            _mm_cvtepu8_epi16(_mm_loadl_epi64(out_ptr.add(j) as *const __m128i));
                        let inv_v = _mm_sub_epi16(s_255, v);
                        let dark = _mm_srli_epi16(_mm_mullo_epi16(inv_v, shade), 8);
                        let dark = _mm_min_epi16(_mm_max_epi16(dark, s_64), shade);
                        let zero_mask = _mm_cmpeq_epi16(a_cur, s_zero);
                        let res = _mm_blendv_epi8(dark, shade, zero_mask);
                        let packed = _mm_packus_epi16(res, res);
                        _mm_storel_epi64(out_ptr.add(j) as *mut __m128i, packed);
                    }
                }
                j += 8;
            }
            while j < visible {
                unsafe {
                    let a_cur = (i32::from(*src_row.add(c0 + j)) * intensity) >> 16;
                    let a_left = (i32::from(*src_row.add(c0 + j - 1)) * intensity) >> 16;
                    let hv = fx * a_cur + inv_fx * a_left;
                    let hv_prev = i32::from(*hv_ptr.add(j));
                    *hv_ptr.add(j) = hv as i16;
                    if a_cur != 0 {
                        let v = (inv_fy * hv_prev + fy * hv) >> 12;
                        let d = out_ptr.add(j);
                        let shade = i32::from(*d);
                        *d = (((255 - v) * shade) >> 8).max(DARKEN_FLOOR).min(shade) as u8;
                    }
                }
                j += 1;
            }
        }
    }
}

pub fn map_overlay_intensity(
    height: i32,
    light: bool,
    transfer_mode: i8,
    transfer_phase: i16,
) -> Option<(u16, i32)> {
    map_overlay_intensity_of(0xffff, height, light, transfer_mode, transfer_phase)
}

pub fn map_overlay_intensity_of(
    opacity: u16,
    height: i32,
    light: bool,
    transfer_mode: i8,
    transfer_phase: i16,
) -> Option<(u16, i32)> {
    let caller = i32::from(opacity);
    let (base, shift) = if height > 0 {
        let h = height << 16;
        let (fade, shift) = if light {
            let h = if h < 0 { h + 0x3ff } else { h };
            (h >> 10, 0)
        } else {
            let fade = ((i64::from(h) * 0x2aaa_aaab) >> 32) as i32;
            let fade = (fade >> 9) - (h >> 31);
            (fade, ((fade * 3) << 9) >> 16)
        };
        ((0x10000 - fade).min(0xffff), shift)
    } else if height < 0 {
        let h = (-height) << 16;
        if h <= 0x1ff {
            (0xffff, 0)
        } else {
            let h = if h < 0 { h + 0x1ff } else { h };
            (0x10000 - (h >> 9), 0)
        }
    } else {
        (0xffff, 0)
    };
    let mut intensity = (((caller >> 8) & 0xff) * base) >> 8;
    if intensity <= 0 {
        return None;
    }
    let phase = i32::from(transfer_phase);
    let hi = (intensity as u16 >> 8) as i32;
    intensity = match transfer_mode {
        1 => hi * ((!phase) >> 8),
        2 => hi * (phase >> 8),
        5 => hi * (0xff - ((0xffff - (phase >> 1)) >> 8)),
        6 => hi * (0xff - (((phase >> 1) + 0x7fff) >> 8)),
        _ => intensity,
    };
    Some((intensity as u16, shift))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TflShadowPlace {
    pub above_ground: i16,
    pub drawn_height: i32,
    pub in_water_top: Option<i32>,
    pub transfer: (u8, u16),
}

pub fn tfl_shadow_intensity(place: &TflShadowPlace) -> Option<u16> {
    let fade = match place.in_water_top {
        Some(top) if top <= 0 => return None,
        Some(_) if (place.drawn_height as i16) < 0 => {
            (i32::from(place.drawn_height as i16) + 0x200) << 7
        }
        Some(_) => (0x800 - i32::from(place.above_ground.max(0))) << 5,
        None => (0x800 - i32::from(place.above_ground)) << 5,
    };
    let intensity = if fade >= 0x10000 {
        0xffff
    } else if fade <= 0 {
        return None;
    } else {
        fade
    };
    let (mode, ratio) = place.transfer;
    let ratio = u32::from(ratio);
    let scaled = |r: u32| (((r as i32) >> 8).wrapping_mul(intensity >> 8)) as u16;
    Some(match mode {
        1 => scaled(!ratio),
        2 => scaled(ratio),
        _ => intensity as u16,
    })
}

pub const MYTH2_FOOTSTEP_SHADE: u8 = 0x50;

#[derive(Clone, Debug)]
pub struct LandscapeTexels {
    pub width: u32,
    pub height: u32,
    color_index: Vec<u8>,
    shade: Vec<u8>,
    table: Vec<[u8; 3]>,
    table_rgba: Vec<u32>,
    palette16: [[u16; 3]; 256],
    color_count: usize,
    blend: Option<Vec<u8>>,
    blood_remap: Option<Box<[u8; 256]>>,
    shown_shade: Vec<u8>,
    color_dirty_bits: Vec<u64>,
    color_dirty_count: usize,
    scratch: RegionScratch,
}

const BUCKET_SHIFT: u32 = 6;

#[derive(Clone, Debug, Default)]
pub struct OverlayGrid {
    rects: Vec<Option<PixelRect>>,
    columns: u32,
    starts: Vec<u32>,
    members: Vec<u32>,
    has_lighten: bool,
}

impl OverlayGrid {
    fn buckets(rect: &PixelRect) -> (std::ops::RangeInclusive<u32>, std::ops::RangeInclusive<u32>) {
        (
            rect.x >> BUCKET_SHIFT..=(rect.x + rect.width - 1) >> BUCKET_SHIFT,
            rect.y >> BUCKET_SHIFT..=(rect.y + rect.height - 1) >> BUCKET_SHIFT,
        )
    }

    pub fn build<'a>(
        &mut self,
        overlays: impl ExactSizeIterator<Item = ShadeOverlay<'a>>,
        map_w: u32,
        map_h: u32,
    ) {
        self.build_clipped(overlays, map_w, map_h, None);
    }

    fn build_clipped<'a>(
        &mut self,
        overlays: impl ExactSizeIterator<Item = ShadeOverlay<'a>>,
        map_w: u32,
        map_h: u32,
        clip: Option<PixelRect>,
    ) {
        self.rects.clear();
        self.rects.reserve(overlays.len());
        self.has_lighten = false;
        let mut active = 0usize;
        for o in overlays {
            if o.mode != OverlayMode::Min && o.intensity == 0 {
                self.rects.push(None);
                continue;
            }
            let rect = o
                .pixel_rect(map_w, map_h)
                .filter(|r| clip.is_none_or(|c| r.intersects(&c)));
            if rect.is_some() {
                active += 1;
                if o.mode.drawn_last() {
                    self.has_lighten = true;
                }
            }
            self.rects.push(rect);
        }
        self.columns = (map_w >> BUCKET_SHIFT) + 1;
        let columns = self.columns;
        let count = (columns * ((map_h >> BUCKET_SHIFT) + 1)) as usize;
        self.starts.clear();
        self.starts.resize(count + 2, 0);
        if active == 0 {
            self.members.clear();
            return;
        }
        for rect in self.rects.iter().flatten() {
            let (xs, ys) = Self::buckets(rect);
            for by in ys {
                for bx in xs.clone() {
                    self.starts[(by * columns + bx) as usize + 2] += 1;
                }
            }
        }
        for b in 1..self.starts.len() {
            self.starts[b] += self.starts[b - 1];
        }
        self.members.clear();
        self.members.resize(self.starts[count + 1] as usize, 0);
        for (i, rect) in self.rects.iter().enumerate() {
            let Some(rect) = rect else { continue };
            let (xs, ys) = Self::buckets(rect);
            for by in ys {
                for bx in xs.clone() {
                    let at = &mut self.starts[(by * columns + bx) as usize + 1];
                    self.members[*at as usize] = i as u32;
                    *at += 1;
                }
            }
        }
    }

    fn find_hits(&self, rect: &PixelRect, hits: &mut Vec<u32>) {
        hits.clear();
        if rect.width == 0 || rect.height == 0 || self.members.is_empty() {
            return;
        }
        let (xs, ys) = Self::buckets(rect);
        let several = xs.start() != xs.end() || ys.start() != ys.end();
        for by in ys {
            for bx in xs.clone() {
                let b = (by * self.columns + bx) as usize;
                let (from, to) = (self.starts[b] as usize, self.starts[b + 1] as usize);
                let rects = &self.rects;
                hits.extend(
                    self.members[from..to]
                        .iter()
                        .filter(|&&i| rects[i as usize].is_some_and(|r| r.intersects(rect))),
                );
            }
        }
        if several {
            hits.sort_unstable();
            hits.dedup();
        }
    }
}

#[derive(Clone, Debug, Default)]
struct RegionScratch {
    shade: Vec<u8>,
    rgba: Vec<u8>,
    row_hv: Vec<i16>,
    grid: OverlayGrid,
    hits: Vec<u32>,
    static_hits: Vec<u32>,
}

fn pack_table_rgba(table: &[[u8; 3]]) -> Vec<u32> {
    table
        .iter()
        .map(|&[r, g, b]| u32::from_ne_bytes([r, g, b, 255]))
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StainBitmap {
    pub width: u16,
    pub height: u16,
    pub key_x: i16,
    pub key_y: i16,
    pub color: Vec<u8>,
    pub mask: Vec<u8>,
}

fn closest_color(table: &[[u16; 3]], color: [u16; 3]) -> u8 {
    let mut best = i32::MAX;
    let mut found = 0u8;
    for (i, c) in table.iter().enumerate() {
        let d = |k: usize| (i32::from(color[k]) - i32::from(c[k])) >> 4;
        let (r, g, b) = (d(0), d(1), d(2));
        let e = 2 * r * r + 5 * g * g + b * b;
        if i == 0 || e < best {
            best = e;
            found = i as u8;
        }
    }
    found
}

fn build_blend_table(colors: &[[u16; 3]]) -> Vec<u8> {
    let n = colors.len();
    let mut table = vec![0u8; 65536];
    for b in 0..n {
        for a in 0..n {
            table[a << 8 | b] = if a == 0 {
                b as u8
            } else if b == 0 {
                a as u8
            } else {
                let avg =
                    |k: usize| ((u32::from(colors[b][k]) + u32::from(colors[a][k])) >> 1) as u16;
                closest_color(colors, [avg(0), avg(1), avg(2)])
            };
        }
    }
    table
}

impl LandscapeTexels {
    pub fn new(texture: &TerrainTexture, shading: &mandrake_tag::LandscapeShading) -> Self {
        Self::with_table(texture, &texture.shading_table(shading))
    }

    pub fn with_table(
        texture: &TerrainTexture,
        table: &mandrake_tag::LandscapeShadingTable,
    ) -> Self {
        let rgb = table.rgb8();
        let table_rgba = pack_table_rgba(&rgb);
        Self {
            width: texture.width,
            height: texture.height,
            color_index: texture.color_index.clone(),
            shade: texture.shadow_map.clone(),
            table: rgb,
            table_rgba,
            palette16: texture.palette16,
            color_count: texture.color_count,
            blend: None,
            blood_remap: texture.blood_remap.clone(),
            shown_shade: Vec::new(),
            color_dirty_bits: Vec::new(),
            color_dirty_count: 0,
            scratch: RegionScratch::default(),
        }
    }

    pub fn prepare_stains(&mut self) {
        let colors = &self.palette16[..self.color_count.min(256)];
        self.blend.get_or_insert_with(|| build_blend_table(colors));
    }

    /// The palette the blend table is made from.
    pub fn palette(&self) -> &[[u16; 3]] {
        &self.palette16[..self.color_count.min(256)]
    }

    /// The table `prepare_stains` makes, to keep for `set_blend_table`.
    pub fn blend_table(&self) -> Option<&[u8]> {
        self.blend.as_deref()
    }

    pub fn set_blend_table(&mut self, table: Vec<u8>) {
        if table.len() == 1 << 16 {
            self.blend = Some(table);
        }
    }

    pub fn color_index(&self) -> &[u8] {
        &self.color_index
    }

    pub fn shade(&self) -> &[u8] {
        &self.shade
    }

    pub fn table(&self) -> &[[u8; 3]] {
        &self.table
    }

    fn submesh_pixel(&self, x: i32, y: i32) -> Option<(u32, u32)> {
        let row_submeshes = (self.width / SUBMESH_PIXELS) as i32;
        let submesh = (x >> 14) + (y >> 14) * row_submeshes;
        if submesh < 0 || submesh >= row_submeshes * (self.height / SUBMESH_PIXELS) as i32 {
            return None;
        }
        Some((
            (submesh % row_submeshes) as u32 * SUBMESH_PIXELS
                + (x >> WORLD_UNITS_PER_PIXEL_SHIFT & 0xff) as u32,
            (submesh / row_submeshes) as u32 * SUBMESH_PIXELS
                + (y >> WORLD_UNITS_PER_PIXEL_SHIFT & 0xff) as u32,
        ))
    }

    pub fn footstep(
        &mut self,
        point: (i32, i32),
        random: &mut dyn FnMut() -> u16,
    ) -> Option<PixelRect> {
        self.footstep_above(point, MYTH2_FOOTSTEP_SHADE, random)
    }

    pub fn footstep_above(
        &mut self,
        (x, y): (i32, i32),
        threshold: u8,
        random: &mut dyn FnMut() -> u16,
    ) -> Option<PixelRect> {
        let (px, py) = self.submesh_pixel(x, y)?;
        let shade = &mut self.shade[(py * self.width + px) as usize];
        if *shade <= threshold {
            return None;
        }
        *shade -= 6 + (random() & 3) as u8;
        Some(PixelRect {
            x: px,
            y: py,
            width: 1,
            height: 1,
        })
    }

    pub fn bloody_mesh(
        &mut self,
        (x, y): (i32, i32),
        is_media: &dyn Fn(i32, i32) -> bool,
        random: &mut dyn FnMut() -> u16,
    ) -> Option<PixelRect> {
        let table = self.blood_remap.as_ref()?;
        if is_media(
            x >> WORLD_UNITS_PER_PIXEL_SHIFT,
            y >> WORLD_UNITS_PER_PIXEL_SHIFT,
        ) {
            return None;
        }
        let (px, py) = self.submesh_pixel(x, y)?;
        let o = (py * self.width + px) as usize;
        let new = table[usize::from(self.color_index[o])];
        if new == self.color_index[o] {
            return None;
        }
        self.color_index[o] = new;
        self.mark_color_dirty(o);
        if self.shade[o] > 0x28 {
            self.shade[o] -= 6 + (random() & 7) as u8;
        }
        Some(PixelRect {
            x: px,
            y: py,
            width: 1,
            height: 1,
        })
    }

    pub fn apply_stain(
        &mut self,
        stain: &StainBitmap,
        color_table: &[[u16; 4]],
        point: (i32, i32),
        mirror: (bool, bool),
        is_media: &dyn Fn(i32, i32) -> bool,
    ) -> Option<PixelRect> {
        let remap = self.stain_remap(color_table);
        self.apply_stain_remapped(stain, &remap, point, mirror, is_media)
    }

    pub fn stain_remap(&self, color_table: &[[u16; 4]]) -> [u8; 256] {
        let colors = &self.palette16[..self.color_count.min(256)];
        let mut remap = [0u8; 256];
        for (i, c) in color_table.iter().enumerate().take(256).skip(1) {
            remap[i] = closest_color(colors, [c[0], c[1], c[2]]);
        }
        remap
    }

    pub fn apply_stain_remapped(
        &mut self,
        stain: &StainBitmap,
        remap: &[u8; 256],
        (x, y): (i32, i32),
        mirror: (bool, bool),
        is_media: &dyn Fn(i32, i32) -> bool,
    ) -> Option<PixelRect> {
        let colors = &self.palette16[..self.color_count.min(256)];
        let blend = self.blend.get_or_insert_with(|| build_blend_table(colors));
        let (w, h) = (i32::from(stain.width), i32::from(stain.height));
        let x0 = (x >> WORLD_UNITS_PER_PIXEL_SHIFT) - i32::from(stain.key_x);
        let y0 = (y >> WORLD_UNITS_PER_PIXEL_SHIFT) - i32::from(stain.key_y);
        let (map_w, map_h) = (self.width as i32, self.height as i32);
        for row in 0..h {
            let py = y0 + row;
            if py < 0 || py >= map_h {
                continue;
            }
            let sy = if mirror.1 { h - 1 - row } else { row };
            for col in 0..w {
                let px = x0 + col;
                if px < 0 || px >= map_w || is_media(px, py) {
                    continue;
                }
                let sx = if mirror.0 { w - 1 - col } else { col };
                let s = (sy * w + sx) as usize;
                let o = (py * map_w + px) as usize;
                let m = i32::from(stain.mask.get(s).copied().unwrap_or(0));
                self.shade[o] = ((i32::from(self.shade[o]) * (255 - m)) >> 8) as u8;
                let c = stain.color.get(s).copied().unwrap_or(0);
                if c != 0 {
                    let dst = usize::from(self.color_index[o]);
                    let blended = blend[dst << 8 | usize::from(remap[usize::from(c)])];
                    if blended != self.color_index[o] {
                        self.color_index[o] = blended;
                        mark_color_dirty_in(
                            self.shown_shade.len(),
                            &mut self.color_dirty_bits,
                            &mut self.color_dirty_count,
                            o,
                        );
                    }
                }
            }
        }
        let (x1, y1) = ((x0 + w).min(map_w), (y0 + h).min(map_h));
        let (x0, y0) = (x0.max(0), y0.max(0));
        (x1 > x0 && y1 > y0).then(|| PixelRect {
            x: x0 as u32,
            y: y0 as u32,
            width: (x1 - x0) as u32,
            height: (y1 - y0) as u32,
        })
    }

    pub fn region_rgba(&self, rect: PixelRect, overlays: &[ShadeOverlay<'_>]) -> Vec<u8> {
        let mut scratch = RegionScratch::default();
        scratch.grid.build_clipped(
            overlays.iter().copied(),
            self.width,
            self.height,
            Some(rect),
        );
        self.build_region(rect, overlays, &mut scratch);
        scratch.rgba
    }

    pub fn rebuild_regions(
        &mut self,
        dirty: &mut Vec<PixelRect>,
        overlays: &[ShadeOverlay<'_>],
        mut upload: impl FnMut(PixelRect, &[u8]),
    ) {
        merge_overlapping_rects(dirty);
        if dirty.is_empty() {
            return;
        }
        let bounds = bounding_rect(dirty);
        let mut scratch = std::mem::take(&mut self.scratch);
        scratch
            .grid
            .build_clipped(overlays.iter().copied(), self.width, self.height, bounds);
        for &rect in dirty.iter() {
            self.build_region(rect, overlays, &mut scratch);
            upload(rect, &scratch.rgba);
        }
        self.scratch = scratch;
    }

    fn mark_color_dirty(&mut self, offset: usize) {
        mark_color_dirty_in(
            self.shown_shade.len(),
            &mut self.color_dirty_bits,
            &mut self.color_dirty_count,
            offset,
        );
    }

    fn take_color_dirty(&mut self, offset: usize) -> bool {
        let word = offset >> 6;
        let bit = 1u64 << (offset & 63);
        if let Some(slot) = self.color_dirty_bits.get_mut(word)
            && *slot & bit != 0
        {
            *slot &= !bit;
            self.color_dirty_count -= 1;
            return true;
        }
        false
    }

    fn diff_and_update_shown(&mut self, rect: PixelRect, shade: &[u8]) -> Option<PixelRect> {
        if self.shown_shade.is_empty() {
            return Some(rect);
        }
        let stride = self.width as usize;
        let (x, y, width, height) = (
            rect.x as usize,
            rect.y as usize,
            rect.width as usize,
            rect.height as usize,
        );
        let mut min_r = height;
        let mut max_r = 0usize;
        let mut min_c = width;
        let mut max_c = 0usize;
        let check_color = self.color_dirty_count > 0;
        for r in 0..height {
            let row_off = (y + r) * stride + x;
            let new_row = &shade[r * width..(r + 1) * width];
            let old_row = &mut self.shown_shade[row_off..row_off + width];
            let mut row_min = width;
            let mut row_max = 0usize;
            if new_row != old_row
                && let Some(first) = new_row.iter().zip(old_row.iter()).position(|(a, b)| a != b)
            {
                let last = new_row
                    .iter()
                    .zip(old_row.iter())
                    .rposition(|(a, b)| a != b)
                    .unwrap_or(first);
                row_min = first;
                row_max = last;
                old_row[first..=last].copy_from_slice(&new_row[first..=last]);
            }
            if check_color {
                for c in 0..width {
                    if self.take_color_dirty(row_off + c) {
                        row_min = row_min.min(c);
                        row_max = row_max.max(c);
                    }
                }
            }
            if row_min < width {
                min_r = min_r.min(r);
                max_r = max_r.max(r);
                min_c = min_c.min(row_min);
                max_c = max_c.max(row_max);
            }
        }
        if min_r >= height {
            return None;
        }
        Some(PixelRect {
            x: (x + min_c) as u32,
            y: (y + min_r) as u32,
            width: (max_c - min_c + 1) as u32,
            height: (max_r - min_r + 1) as u32,
        })
    }

    pub fn rgba_tracking(&mut self, overlays: &[ShadeOverlay<'_>]) -> Vec<u8> {
        let whole = PixelRect {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        };
        let mut scratch = std::mem::take(&mut self.scratch);
        scratch.grid.build_clipped(
            overlays.iter().copied(),
            self.width,
            self.height,
            Some(whole),
        );
        self.build_region(whole, overlays, &mut scratch);
        self.shown_shade.clear();
        self.shown_shade.extend_from_slice(&scratch.shade);
        self.color_dirty_bits.fill(0);
        self.color_dirty_count = 0;
        let rgba = std::mem::take(&mut scratch.rgba);
        self.scratch = scratch;
        rgba
    }

    pub fn rebuild_regions_with_static<'a>(
        &mut self,
        dirty: &mut Vec<PixelRect>,
        static_grid: &OverlayGrid,
        static_overlay: impl Fn(usize) -> ShadeOverlay<'a>,
        dynamic_overlays: &[ShadeOverlay<'_>],
        mut write_region: impl FnMut(PixelRect, &mut dyn FnMut(&mut [u8], usize)),
    ) {
        merge_overlapping_rects(dirty);
        if dirty.is_empty() {
            return;
        }
        let bounds = bounding_rect(dirty);
        let mut scratch = std::mem::take(&mut self.scratch);
        scratch.grid.build_clipped(
            dynamic_overlays.iter().copied(),
            self.width,
            self.height,
            bounds,
        );
        for &rect in dirty.iter() {
            self.shade_region_split(
                rect,
                static_grid,
                &static_overlay,
                dynamic_overlays,
                &mut scratch,
            );
            if let Some(sub) = self.diff_and_update_shown(rect, &scratch.shade) {
                let shade = &scratch.shade;
                write_region(sub, &mut |dst, row_stride| {
                    self.write_subregion_rgba(rect, sub, shade, dst, row_stride);
                });
            }
        }
        self.scratch = scratch;
    }

    fn copy_base_shade(&self, rect: PixelRect, shade: &mut Vec<u8>) {
        let stride = self.width as usize;
        let (x, width) = (rect.x as usize, rect.width as usize);
        let rows = rect.y as usize..(rect.y + rect.height) as usize;
        shade.clear();
        shade.reserve(width * rows.len());
        for y in rows {
            let o = y * stride + x;
            shade.extend_from_slice(&self.shade[o..o + width]);
        }
    }

    fn shade_region_split<'a>(
        &self,
        rect: PixelRect,
        static_grid: &OverlayGrid,
        static_overlay: &impl Fn(usize) -> ShadeOverlay<'a>,
        dynamic_overlays: &[ShadeOverlay<'_>],
        scratch: &mut RegionScratch,
    ) {
        self.copy_base_shade(rect, &mut scratch.shade);
        scratch.grid.find_hits(&rect, &mut scratch.hits);
        static_grid.find_hits(&rect, &mut scratch.static_hits);
        for &i in scratch.hits.iter().rev() {
            let o = &dynamic_overlays[i as usize];
            if !o.mode.drawn_last() {
                o.rasterize_with(&mut scratch.shade, rect, &mut scratch.row_hv);
            }
        }
        for &i in scratch.static_hits.iter().rev() {
            let o = static_overlay(i as usize);
            if !o.mode.drawn_last() {
                o.rasterize_with(&mut scratch.shade, rect, &mut scratch.row_hv);
            }
        }
        if scratch.grid.has_lighten {
            for &i in scratch.hits.iter().rev() {
                let o = &dynamic_overlays[i as usize];
                if o.mode.drawn_last() {
                    o.rasterize_with(&mut scratch.shade, rect, &mut scratch.row_hv);
                }
            }
        }
        if static_grid.has_lighten {
            for &i in scratch.static_hits.iter().rev() {
                let o = static_overlay(i as usize);
                if o.mode.drawn_last() {
                    o.rasterize_with(&mut scratch.shade, rect, &mut scratch.row_hv);
                }
            }
        }
    }

    fn write_region_rgba(&self, rect: PixelRect, shade: &[u8], dst: &mut [u8], row_stride: usize) {
        self.write_subregion_rgba(rect, rect, shade, dst, row_stride);
    }

    fn write_subregion_rgba(
        &self,
        shade_rect: PixelRect,
        sub: PixelRect,
        shade: &[u8],
        dst: &mut [u8],
        row_stride: usize,
    ) {
        let stride = self.width as usize;
        let shade_stride = shade_rect.width as usize;
        let dx = (sub.x - shade_rect.x) as usize;
        let dy = (sub.y - shade_rect.y) as usize;
        let (x, width) = (sub.x as usize, sub.width as usize);
        let height = sub.height as usize;
        let row_bytes = width * 4;
        if let Ok(table) = <&[u32; 65536]>::try_from(self.table_rgba.as_slice()) {
            for r in 0..height {
                let src_o = (sub.y as usize + r) * stride + x;
                let shade_o = (dy + r) * shade_stride + dx;
                let idx_row = &self.color_index[src_o..src_o + width];
                let shade_row = &shade[shade_o..shade_o + width];
                let dst_row = &mut dst[r * row_stride..r * row_stride + row_bytes];
                // A row that starts on a word: whole-word stores (on the 68k a 4-byte
                // `copy_from_slice` is a call to memcpy per texel).
                // SAFETY: every bit pattern is a valid u32 and a valid run of u8.
                let (head, words, _) = unsafe { dst_row.align_to_mut::<u32>() };
                if head.is_empty() && words.len() >= width {
                    for ((w, &s), &c) in words[..width].iter_mut().zip(shade_row).zip(idx_row) {
                        *w = table[(usize::from(s) << 8) | usize::from(c)];
                    }
                    continue;
                }
                let mut i = 0usize;
                while i + 4 <= width {
                    let p0 = table[(usize::from(shade_row[i]) << 8) | usize::from(idx_row[i])];
                    let p1 =
                        table[(usize::from(shade_row[i + 1]) << 8) | usize::from(idx_row[i + 1])];
                    let p2 =
                        table[(usize::from(shade_row[i + 2]) << 8) | usize::from(idx_row[i + 2])];
                    let p3 =
                        table[(usize::from(shade_row[i + 3]) << 8) | usize::from(idx_row[i + 3])];
                    let d = &mut dst_row[i * 4..i * 4 + 16];
                    d[0..4].copy_from_slice(&p0.to_ne_bytes());
                    d[4..8].copy_from_slice(&p1.to_ne_bytes());
                    d[8..12].copy_from_slice(&p2.to_ne_bytes());
                    d[12..16].copy_from_slice(&p3.to_ne_bytes());
                    i += 4;
                }
                while i < width {
                    let p = table[(usize::from(shade_row[i]) << 8) | usize::from(idx_row[i])];
                    dst_row[i * 4..i * 4 + 4].copy_from_slice(&p.to_ne_bytes());
                    i += 1;
                }
            }
        } else {
            for r in 0..height {
                let src_o = (sub.y as usize + r) * stride + x;
                let shade_o = (dy + r) * shade_stride + dx;
                let idx_row = &self.color_index[src_o..src_o + width];
                let shade_row = &shade[shade_o..shade_o + width];
                let dst_row = &mut dst[r * row_stride..r * row_stride + row_bytes];
                for (px, (&index, &s)) in dst_row
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(idx_row.iter().zip(shade_row))
                {
                    let rgb = TerrainTexture::texel(&self.table, s, index);
                    px[0] = rgb[0];
                    px[1] = rgb[1];
                    px[2] = rgb[2];
                    px[3] = 255;
                }
            }
        }
    }

    fn build_region(
        &self,
        rect: PixelRect,
        overlays: &[ShadeOverlay<'_>],
        scratch: &mut RegionScratch,
    ) {
        self.copy_base_shade(rect, &mut scratch.shade);
        scratch.grid.find_hits(&rect, &mut scratch.hits);
        for &i in scratch.hits.iter().rev() {
            let o = &overlays[i as usize];
            if !o.mode.drawn_last() {
                o.rasterize_with(&mut scratch.shade, rect, &mut scratch.row_hv);
            }
        }
        if scratch.grid.has_lighten {
            for &i in scratch.hits.iter().rev() {
                let o = &overlays[i as usize];
                if o.mode.drawn_last() {
                    o.rasterize_with(&mut scratch.shade, rect, &mut scratch.row_hv);
                }
            }
        }
        let width = rect.width as usize;
        let len = width * rect.height as usize * 4;
        scratch.rgba.resize(len, 0);
        self.write_region_rgba(rect, &scratch.shade, &mut scratch.rgba, width * 4);
    }

    pub fn rgba(&self, overlays: &[ShadeOverlay<'_>]) -> Vec<u8> {
        self.region_rgba(
            PixelRect {
                x: 0,
                y: 0,
                width: self.width,
                height: self.height,
            },
            overlays,
        )
    }
}

fn mark_color_dirty_in(shown_len: usize, bits: &mut Vec<u64>, count: &mut usize, offset: usize) {
    if shown_len == 0 {
        return;
    }
    let word = offset >> 6;
    let bit = 1u64 << (offset & 63);
    if bits.len() <= word {
        bits.resize(shown_len.div_ceil(64), 0);
    }
    if bits[word] & bit == 0 {
        bits[word] |= bit;
        *count += 1;
    }
}

fn bounding_rect(rects: &[PixelRect]) -> Option<PixelRect> {
    let first = *rects.first()?;
    let mut x0 = first.x;
    let mut y0 = first.y;
    let mut x1 = first.x + first.width;
    let mut y1 = first.y + first.height;
    for r in &rects[1..] {
        x0 = x0.min(r.x);
        y0 = y0.min(r.y);
        x1 = x1.max(r.x + r.width);
        y1 = y1.max(r.y + r.height);
    }
    Some(PixelRect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    })
}

const MERGE_SLACK: u64 = 96;
const MERGE_ROWS: u32 = 4;

fn merge_overlapping_rects(rects: &mut Vec<PixelRect>) {
    rects.retain(|r| r.width != 0 && r.height != 0);
    rects.sort_unstable_by_key(|r| (r.y, r.x, r.width, r.height));
    let area = |r: &PixelRect| u64::from(r.width) * u64::from(r.height);
    let mut kept = 0;
    for i in 0..rects.len() {
        if rects[i].width == 0 {
            continue;
        }
        let mut a = rects[i];
        for b in &mut rects[i + 1..] {
            if b.y >= a.y + a.height + MERGE_ROWS {
                break;
            }
            if b.width == 0 {
                continue;
            }
            let (x, x1) = (a.x.min(b.x), (a.x + a.width).max(b.x + b.width));
            let both = PixelRect {
                x,
                y: a.y,
                width: x1 - x,
                height: (a.y + a.height).max(b.y + b.height) - a.y,
            };
            if area(&both) <= area(&a) + area(b) + MERGE_SLACK {
                a = both;
                b.width = 0;
            }
        }
        rects[kept] = a;
        kept += 1;
    }
    rects.truncate(kept);
}

#[derive(Clone, Debug, Default)]
pub struct OverlayDiffScratch {
    unmatched: Vec<bool>,
    by_place: Vec<(i32, i32, usize)>,
}

pub fn changed_overlay_rects(
    old: &[ShadeOverlay<'_>],
    new: &[ShadeOverlay<'_>],
    map_w: u32,
    map_h: u32,
) -> Vec<PixelRect> {
    let mut scratch = OverlayDiffScratch::default();
    let mut dirty = Vec::new();
    changed_overlay_rects_into(old, new, map_w, map_h, &mut scratch, &mut dirty);
    dirty.sort_by_key(|r| (r.y, r.x, r.width, r.height));
    dirty.dedup();
    dirty
}

pub fn changed_overlay_rects_into(
    old: &[ShadeOverlay<'_>],
    new: &[ShadeOverlay<'_>],
    map_w: u32,
    map_h: u32,
    scratch: &mut OverlayDiffScratch,
    dirty: &mut Vec<PixelRect>,
) {
    let same = |(a, b): &(&ShadeOverlay<'_>, &ShadeOverlay<'_>)| a == b;
    let head = old.iter().zip(new).take_while(same).count();
    let (old, new) = (&old[head..], &new[head..]);
    let tail = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(same)
        .count();
    let (old, new) = (&old[..old.len() - tail], &new[..new.len() - tail]);

    if old.is_empty() {
        dirty.extend(new.iter().filter_map(|o| o.pixel_rect(map_w, map_h)));
        return;
    }
    if new.is_empty() {
        dirty.extend(old.iter().filter_map(|o| o.pixel_rect(map_w, map_h)));
        return;
    }

    let base = dirty.len();
    scratch.unmatched.clear();
    scratch.unmatched.resize(new.len(), true);
    scratch.by_place.clear();
    scratch
        .by_place
        .extend(new.iter().enumerate().map(|(i, o)| (o.x, o.y, i)));
    scratch.by_place.sort_unstable();
    let by_place = &scratch.by_place;
    let unmatched = &mut scratch.unmatched;
    let mut next = 0;
    let mut in_order = true;
    for o in old {
        let found = if next < new.len() && unmatched[next] && new[next] == *o {
            Some(next)
        } else {
            let from = by_place.partition_point(|&(x, y, _)| (x, y) < (o.x, o.y));
            let here = &by_place[from..];
            let here = &here[..here.partition_point(|&(x, y, _)| (x, y) == (o.x, o.y))];
            let ahead = here.partition_point(|&(_, _, i)| i < next);
            here[ahead..]
                .iter()
                .chain(&here[..ahead])
                .map(|&(_, _, i)| i)
                .find(|&i| unmatched[i] && new[i] == *o)
        };
        match found {
            Some(i) => {
                unmatched[i] = false;
                in_order &= i >= next;
                next = i + 1;
            }
            None => dirty.extend(o.pixel_rect(map_w, map_h)),
        }
    }
    if in_order {
        dirty.extend(
            new.iter()
                .zip(unmatched.iter())
                .filter(|&(_, &came)| came)
                .filter_map(|(o, _)| o.pixel_rect(map_w, map_h)),
        );
    } else {
        dirty.truncate(base);
        dirty.extend(
            old.iter()
                .chain(new)
                .filter_map(|o| o.pixel_rect(map_w, map_h)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlay(
        pixels: &[u8],
        w: i16,
        h: i16,
        x: i32,
        y: i32,
        mode: OverlayMode,
    ) -> ShadeOverlay<'_> {
        ShadeOverlay {
            x,
            y,
            pixels,
            width: w,
            height: h,
            row_bytes: w,
            intensity: 0xfeff,
            mode,
        }
    }

    fn all(w: u32, h: u32) -> PixelRect {
        PixelRect {
            x: 0,
            y: 0,
            width: w,
            height: h,
        }
    }

    #[test]
    fn darken_aligned_single_pixel() {
        let mut buf = vec![200u8; 4 * 4];
        let src = [128u8];
        overlay(&src, 1, 1, 64, 64, OverlayMode::Darken).rasterize(&mut buf, all(4, 4));
        let a = (128 * 0xfeff) >> 16;
        let v = (63 * 63 * a) >> 12;
        assert_eq!(i32::from(buf[5]), (((255 - v) * 200) >> 8).max(0x40));
        assert_eq!(buf.iter().filter(|&&b| b != 200).count(), 1);
        let mut buf = vec![200u8, 0x30];
        overlay(&[255, 255], 2, 1, 0, 0, OverlayMode::Darken).rasterize(&mut buf, all(2, 1));
        assert_eq!(buf, [0x40, 0x30]);
    }

    #[test]
    fn darken_subpixel_carries() {
        let src = [0u8, 255, 0];
        let mut buf = vec![255u8; 3];
        overlay(&src, 3, 1, 32, 0, OverlayMode::Darken).rasterize(&mut buf, all(3, 1));
        let a = (255 * 0xfeff) >> 16;
        let h1 = 31 * a;
        let v1 = (63 * h1) >> 12;
        assert_eq!(buf[0], 255);
        assert_eq!(i32::from(buf[1]), ((255 - v1) * 255) >> 8);
        assert_eq!(buf[2], 255);
        let mut buf = vec![10u8; 3];
        overlay(&src, 3, 1, 32, 0, OverlayMode::Lighten).rasterize(&mut buf, all(3, 1));
        let h2 = 32 * a;
        assert_eq!(
            buf,
            [
                10,
                (10 + v1).min(255) as u8,
                (10 + ((63 * h2) >> 12)).min(255) as u8
            ]
        );
    }

    #[test]
    fn min_mode_and_window() {
        let src = [10u8, 250, 30, 40];
        let mut buf = vec![100u8; 2];
        let o = overlay(&src, 2, 2, 0, 0, OverlayMode::Min);
        o.rasterize(
            &mut buf,
            PixelRect {
                x: 1,
                y: 0,
                width: 1,
                height: 2,
            },
        );
        assert_eq!(buf, [100, 40]);
        assert_eq!(
            o.pixel_rect(1, 8),
            Some(PixelRect {
                x: 0,
                y: 0,
                width: 1,
                height: 2
            })
        );
    }

    #[test]
    fn the_callers_opacity_scales_the_overlay_by_its_high_byte() {
        assert_eq!(
            map_overlay_intensity_of(0x80ff, 0, true, 0, 0),
            Some((((0x80 * 0xffff) >> 8) as u16, 0))
        );
        assert_eq!(map_overlay_intensity_of(0x00ff, 0, true, 0, 0), None);
    }

    #[test]
    fn grounded_shadow_intensity() {
        assert_eq!(map_overlay_intensity(0, false, 0, 0), Some((0xfeff, 0)));
        assert_eq!(map_overlay_intensity(3072, false, 0, 0), None);
        let (i, s) = map_overlay_intensity(1536, false, 0, 0).unwrap();
        assert_eq!((i, s), (((0xff * 0x8000) >> 8) as u16, 768));
        assert_eq!(
            map_overlay_intensity(512, true, 0, 0),
            Some((((0xff * 0x8000) >> 8) as u16, 0))
        );
        assert_eq!(
            map_overlay_intensity(-256, false, 0, 0),
            Some((((0xff * 0x8000) >> 8) as u16, 0))
        );
    }

    #[test]
    fn tfl_shadow_record_intensity() {
        let place = |above_ground, drawn_height, in_water_top, transfer| TflShadowPlace {
            above_ground,
            drawn_height,
            in_water_top,
            transfer,
        };
        assert_eq!(
            tfl_shadow_intensity(&place(0, 0, None, (0, 0))),
            Some(0xffff)
        );
        assert_eq!(
            tfl_shadow_intensity(&place(-40, 0, None, (0, 0))),
            Some(0xffff)
        );
        assert_eq!(
            tfl_shadow_intensity(&place(1024, 0, None, (0, 0))),
            Some(0x8000)
        );
        assert_eq!(tfl_shadow_intensity(&place(2048, 0, None, (0, 0))), None);
        assert_eq!(tfl_shadow_intensity(&place(0, -300, Some(0), (0, 0))), None);
        assert_eq!(
            tfl_shadow_intensity(&place(0, -256, Some(40), (0, 0))),
            Some(0x8000)
        );
        assert_eq!(
            tfl_shadow_intensity(&place(0, -512, Some(40), (0, 0))),
            None
        );
        assert_eq!(
            tfl_shadow_intensity(&place(-90, 10, Some(40), (0, 0))),
            Some(0xffff)
        );
        assert_eq!(
            tfl_shadow_intensity(&place(0, 0, None, (2, 0xc000))),
            Some(0xc0 * 0xff)
        );
        assert_eq!(
            tfl_shadow_intensity(&place(0, 0, None, (1, 0x8000))),
            Some((-129_i32 * 0xff) as u16)
        );
    }

    #[test]
    fn a_stain_darkens_the_shading_and_blends_the_colours() {
        let mut texture = mandrake_tag::collection::TerrainTexture {
            width: 4,
            height: 2,
            color_index: vec![1; 8],
            shadow_map: vec![200; 8],
            palette16: [[0; 3]; 256],
            color_count: 4,
            blood_remap: None,
        };
        texture.palette16[1] = [0x8000, 0x8000, 0x8000];
        texture.palette16[2] = [0xffff, 0xffff, 0xffff];
        texture.palette16[3] = [0xc000, 0xc000, 0xc000];
        let mut texels = LandscapeTexels::new(&texture, &mandrake_tag::LandscapeShading::default());
        let stain = StainBitmap {
            width: 2,
            height: 1,
            key_x: 1,
            key_y: 0,
            color: vec![5, 0],
            mask: vec![128, 64],
        };
        let mut table = vec![[0u16; 4]; 6];
        table[5] = [0xffff, 0xffff, 0xffff, 0];
        let rect = texels
            .apply_stain(&stain, &table, (2 * 64 + 5, 64), (false, false), &|_, _| {
                false
            })
            .unwrap();
        assert_eq!(
            rect,
            PixelRect {
                x: 1,
                y: 1,
                width: 2,
                height: 1
            }
        );
        assert_eq!(texels.color_index[4 + 1], 3);
        assert_eq!(texels.shade[4 + 1], ((200 * (255 - 128)) >> 8) as u8);
        assert_eq!(texels.color_index[4 + 2], 1);
        assert_eq!(texels.shade[4 + 2], ((200 * (255 - 64)) >> 8) as u8);
        assert_eq!(texels.color_index[0], 1);
        assert_eq!(texels.shade[0], 200);
    }

    #[test]
    fn a_stain_is_the_same_with_the_blend_table_built_early() {
        let mut texture = mandrake_tag::collection::TerrainTexture {
            width: 3,
            height: 1,
            color_index: vec![1, 2, 3],
            shadow_map: vec![200; 3],
            palette16: [[0; 3]; 256],
            color_count: 4,
            blood_remap: None,
        };
        texture.palette16[1] = [0x8000, 0x8000, 0x8000];
        texture.palette16[2] = [0xffff, 0xffff, 0xffff];
        texture.palette16[3] = [0xc000, 0xc000, 0xc000];
        let mut lazy = LandscapeTexels::new(&texture, &mandrake_tag::LandscapeShading::default());
        let mut early = lazy.clone();
        early.prepare_stains();
        assert!(early.blend.is_some() && lazy.blend.is_none());
        let stain = StainBitmap {
            width: 3,
            height: 1,
            key_x: 0,
            key_y: 0,
            color: vec![1, 2, 3],
            mask: vec![128, 64, 32],
        };
        let table = vec![[0xffffu16; 4]; 4];
        let stain_on = |t: &mut LandscapeTexels| {
            t.apply_stain(&stain, &table, (0, 0), (false, false), &|_, _| false)
        };
        assert_eq!(stain_on(&mut early), stain_on(&mut lazy));
        assert_eq!(early.blend, lazy.blend);
        assert_eq!(early.color_index, lazy.color_index);
        assert_eq!(early.shade, lazy.shade);
    }

    #[test]
    fn a_stain_mirrors_and_skips_media_pixels() {
        let texture = mandrake_tag::collection::TerrainTexture {
            width: 3,
            height: 1,
            color_index: vec![0; 3],
            shadow_map: vec![255; 3],
            palette16: [[0; 3]; 256],
            color_count: 1,
            blood_remap: None,
        };
        let mut texels = LandscapeTexels::new(&texture, &mandrake_tag::LandscapeShading::default());
        let stain = StainBitmap {
            width: 3,
            height: 1,
            key_x: 0,
            key_y: 0,
            color: vec![0; 3],
            mask: vec![0, 128, 255],
        };
        texels.apply_stain(&stain, &[], (0, 0), (true, false), &|x, _| x == 1);
        assert_eq!(texels.shade[0], 0, "mask 255 lands on pixel 0");
        assert_eq!(texels.shade[1], 255, "media is skipped");
        assert_eq!(texels.shade[2], 254, "mask 0 leaves 255 * 255 >> 8");
    }

    fn blood_texels(remap: bool) -> LandscapeTexels {
        let mut table = [0u8; 256];
        for (i, t) in table.iter_mut().enumerate() {
            *t = if i >= 200 { 202 } else { 200 + (i % 2) as u8 };
        }
        let texture = mandrake_tag::collection::TerrainTexture {
            width: 512,
            height: 256,
            color_index: vec![70; 512 * 256],
            shadow_map: vec![211; 512 * 256],
            palette16: [[0; 3]; 256],
            color_count: 256,
            blood_remap: remap.then(|| Box::new(table)),
        };
        LandscapeTexels::new(&texture, &mandrake_tag::LandscapeShading::default())
    }

    #[test]
    fn a_footstep_above_a_passed_threshold_stops_there() {
        let mut t = blood_texels(true);
        let (point, o) = ((229 * 64, 66 * 64), 66 * 512 + 229);
        let mut random = || 0xfff6u16;
        t.shade[o] = 0x30;
        assert!(t.footstep(point, &mut random).is_none());
        assert!(t.footstep_above(point, 0x28, &mut random).is_some());
        assert_eq!(t.shade[o], 0x30 - 8);
        assert!(t.footstep_above(point, 0x28, &mut random).is_none());
        assert_eq!(t.shade[o], 0x28);
    }

    #[test]
    fn a_footstep_darkens_only_the_shade_of_one_texel_down_to_0x50() {
        let mut t = blood_texels(true);
        let (mut draws, point, o) = (0, (229 * 64 + 11, 66 * 64 + 59), 66 * 512 + 229);
        let mut random = || {
            draws += 1;
            0xfff6u16
        };
        assert_eq!(
            t.footstep(point, &mut random),
            Some(PixelRect {
                x: 229,
                y: 66,
                width: 1,
                height: 1
            })
        );
        assert_eq!((t.shade[o], t.color_index[o]), (203, 70));
        t.shade[o] = 0x51;
        assert!(t.footstep(point, &mut random).is_some());
        assert_eq!(t.shade[o], 0x51 - 8);
        t.shade[o] = 0x50;
        assert_eq!(t.footstep(point, &mut random), None);
        assert_eq!(t.shade[o], 0x50);
        assert_eq!(t.footstep((-1, 0), &mut random), None);
        assert_eq!(t.footstep((0, 256 * 64), &mut random), None);
        assert_eq!(draws, 2);
    }

    #[test]
    fn bloody_mesh_remaps_one_texel_and_darkens_it_only_when_it_changed() {
        let mut t = blood_texels(true);
        let mut draws = 0;
        let mut random = || {
            draws += 1;
            0xfff7u16
        };
        let point = (229 * 64 + 11, 66 * 64 + 59);
        let o = 66 * 512 + 229;
        assert_eq!(
            t.bloody_mesh(point, &|_, _| false, &mut random),
            Some(PixelRect {
                x: 229,
                y: 66,
                width: 1,
                height: 1
            })
        );
        assert_eq!((t.color_index[o], t.shade[o]), (200, 211 - 6 - 7));
        assert!(t.bloody_mesh(point, &|_, _| false, &mut random).is_some());
        assert_eq!((t.color_index[o], t.shade[o]), (202, 211 - 26));
        assert_eq!(t.bloody_mesh(point, &|_, _| false, &mut random), None);
        assert_eq!((t.color_index[o], t.shade[o]), (202, 211 - 26));
        assert_eq!(draws, 2);
    }

    #[test]
    fn bloody_mesh_leaves_a_dark_shade_but_still_changes_the_colour() {
        let mut t = blood_texels(true);
        t.shade[0] = 0x28;
        let mut random = || panic!("no local_random at or under 0x28");
        assert!(t.bloody_mesh((0, 0), &|_, _| false, &mut random).is_some());
        assert_eq!((t.color_index[0], t.shade[0]), (200, 0x28));
    }

    #[test]
    fn bloody_mesh_skips_media_no_table_and_points_off_the_map() {
        let mut random = || panic!("no draw");
        let mut t = blood_texels(true);
        let media = |x: i32, y: i32| (x, y) == (3, 4);
        assert_eq!(t.bloody_mesh((3 * 64, 4 * 64), &media, &mut random), None);
        assert_eq!(t.color_index[4 * 512 + 3], 70);
        assert_eq!(t.bloody_mesh((-1, 0), &|_, _| false, &mut random), None);
        assert_eq!(
            t.bloody_mesh((0, 1 << 14), &|_, _| false, &mut random),
            None
        );
        let mut none = blood_texels(false);
        assert_eq!(none.bloody_mesh((0, 0), &|_, _| false, &mut random), None);
        assert_eq!(none.color_index[0], 70);
    }

    #[test]
    fn bloody_mesh_finds_the_texel_through_the_submesh() {
        let mut t = blood_texels(true);
        let mut random = || 0;
        let r = t.bloody_mesh(((1 << 14) + 5 * 64, 6 * 64), &|_, _| false, &mut random);
        assert_eq!(r.map(|r| (r.x, r.y)), Some((261, 6)));
        assert_eq!(
            t.bloody_mesh((2 << 14, 0), &|_, _| false, &mut random),
            None
        );
    }

    #[test]
    fn the_blend_table_gives_the_other_for_index_0() {
        let c = [
            [0, 0, 0],
            [0x1000, 0x1000, 0x1000],
            [0x2000, 0x2000, 0x2000],
        ];
        let t = build_blend_table(&c);
        assert_eq!(t[1 << 8], 1);
        assert_eq!(t[2], 2);
        assert_eq!(t[1 << 8 | 1], 1);
        assert_eq!(
            closest_color(&c, [0x1800, 0x1800, 0x1800]),
            1,
            "the first of equals"
        );
    }

    fn moving_list<'a>(bitmap: &'a [u8], list: &[(i32, i32, usize)]) -> Vec<ShadeOverlay<'a>> {
        let modes = [OverlayMode::Darken, OverlayMode::Lighten, OverlayMode::Min];
        list.iter()
            .map(|&(x, y, n)| overlay(&bitmap[n..n + 9], 3, 3, x, y, modes[n % 3]))
            .collect()
    }

    #[test]
    fn only_the_changed_rects_rebuild_the_same_landscape() {
        let (w, h) = (16u32, 16u32);
        let bitmap: Vec<u8> = (0..16u32).map(|i| (i * 37 + 40) as u8).collect();
        let table: Vec<[u8; 3]> = (0..65536u32)
            .map(|i| [(i >> 8) as u8, i as u8, (i >> 3) as u8])
            .collect();
        let table_rgba = pack_table_rgba(&table);
        let texels = LandscapeTexels {
            width: w,
            height: h,
            color_index: (0..w * h).map(|i| (i % 4) as u8).collect(),
            shade: (0..w * h).map(|i| (64 + i % 128) as u8).collect(),
            table,
            table_rgba,
            palette16: [[0; 3]; 256],
            color_count: 0,
            blend: None,
            blood_remap: None,
            shown_shade: Vec::new(),
            color_dirty_bits: Vec::new(),
            color_dirty_count: 0,
            scratch: RegionScratch::default(),
        };
        let a = (64, 64, 0);
        let b = (128, 96, 1);
        let c = (96, 128, 2);
        let d = (576, 576, 3);
        let steps: [&[(i32, i32, usize)]; 12] = [
            &[],
            &[a, b, c, d],
            &[a, b, c, d],
            &[(a.0 + 3, a.1, a.2), b, c, d],
            &[(a.0 + 3, a.1, a.2), (b.0, b.1 + 70, b.2), c, d],
            &[a, b, c, (d.0 - 64, d.1, d.2)],
            &[a, (b.0, b.1, 4), c, d],
            &[a, c, d],
            &[b, a, c, d],
            &[a, b, c, d],
            &[b, a, c, d],
            &[a, a, d],
        ];
        let mut shown = texels.rgba(&[]);
        let mut old: Vec<ShadeOverlay<'_>> = Vec::new();
        for (step, list) in steps.iter().enumerate() {
            let new = moving_list(&bitmap, list);
            for rect in changed_overlay_rects(&old, &new, w, h) {
                let rgba = texels.region_rgba(rect, &new);
                for row in 0..rect.height as usize {
                    let to = (rect.y as usize + row) * w as usize * 4 + rect.x as usize * 4;
                    let width = rect.width as usize * 4;
                    shown[to..to + width].copy_from_slice(&rgba[row * width..(row + 1) * width]);
                }
            }
            assert_eq!(shown, texels.rgba(&new), "step {step}");
            old = new;
        }
    }

    fn rasterize_whole_bitmap(o: &ShadeOverlay<'_>, buf: &mut [u8], window: PixelRect) {
        let (w, h) = (i32::from(o.width), i32::from(o.height));
        if w <= 0 || h <= 0 {
            return;
        }
        let px = o.x >> WORLD_UNITS_PER_PIXEL_SHIFT;
        let py = o.y >> WORLD_UNITS_PER_PIXEL_SHIFT;
        let row_bytes = o.row_bytes as isize;
        let src = |r: i32, c: i32| -> i32 {
            let at = r as isize * row_bytes + c as isize;
            usize::try_from(at)
                .ok()
                .and_then(|at| o.pixels.get(at))
                .map_or(0, |&p| i32::from(p))
        };
        let mut put = |c: i32, r: i32, f: &dyn Fn(i32) -> i32| {
            let (x, y) = (px + c, py + r);
            if window.contains(x, y) {
                let at = (y as u32 - window.y) as usize * window.width as usize
                    + (x as u32 - window.x) as usize;
                let d = &mut buf[at];
                *d = f(i32::from(*d)) as u8;
            }
        };
        match o.mode {
            OverlayMode::Min => {
                for r in 0..h {
                    for c in 0..w {
                        let s = src(r, c);
                        put(c, r, &|d| d.min(s));
                    }
                }
            }
            OverlayMode::Darken | OverlayMode::Lighten => {
                let fx = !o.x & 0x3f;
                let fy = !o.y & 0x3f;
                let intensity = i32::from(o.intensity);
                let mut row_carry = vec![0i32; w as usize];
                for r in 0..h {
                    let mut col_carry = 0i32;
                    for c in 0..w {
                        let a = (src(r, c) * intensity) >> 16;
                        let hs = fx * a;
                        let hv = hs + col_carry;
                        col_carry = 63 * a - hs;
                        let vs = fy * hv;
                        let v = (row_carry[c as usize] + vs) >> 12;
                        row_carry[c as usize] = 63 * hv - vs;
                        match o.mode {
                            OverlayMode::Lighten => put(c, r, &|d| (d + v).min(255)),
                            _ if a != 0 => {
                                put(c, r, &|d| (((255 - v) * d) >> 8).max(DARKEN_FLOOR).min(d))
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    fn region_rgba_whole_list(
        texels: &LandscapeTexels,
        rect: PixelRect,
        overlays: &[ShadeOverlay<'_>],
    ) -> Vec<u8> {
        let stride = texels.width as usize;
        let mut shade = Vec::new();
        for y in rect.y..rect.y + rect.height {
            let o = y as usize * stride + rect.x as usize;
            shade.extend_from_slice(&texels.shade[o..o + rect.width as usize]);
        }
        let hit = |o: &&ShadeOverlay<'_>| {
            o.pixel_rect(texels.width, texels.height)
                .is_some_and(|r| r.intersects(&rect))
        };
        for last in [false, true] {
            for o in overlays
                .iter()
                .rev()
                .filter(|o| o.mode.drawn_last() == last)
                .filter(hit)
            {
                rasterize_whole_bitmap(o, &mut shade, rect);
            }
        }
        let mut out = Vec::new();
        let mut s = shade.iter();
        for y in rect.y..rect.y + rect.height {
            for x in rect.x..rect.x + rect.width {
                let index = texels.color_index[y as usize * stride + x as usize];
                let rgb = TerrainTexture::texel(&texels.table, *s.next().unwrap_or(&0), index);
                out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
        }
        out
    }

    fn changed_overlay_rects_whole_list(
        old: &[ShadeOverlay<'_>],
        new: &[ShadeOverlay<'_>],
        map_w: u32,
        map_h: u32,
    ) -> Vec<PixelRect> {
        let same = |(a, b): &(&ShadeOverlay<'_>, &ShadeOverlay<'_>)| a == b;
        let head = old.iter().zip(new).take_while(same).count();
        let (old, new) = (&old[head..], &new[head..]);
        let tail = old
            .iter()
            .rev()
            .zip(new.iter().rev())
            .take_while(same)
            .count();
        let (old, new) = (&old[..old.len() - tail], &new[..new.len() - tail]);

        let mut dirty = Vec::new();
        let mut unmatched = vec![true; new.len()];
        let mut next = 0;
        let mut in_order = true;
        for o in old {
            let found = (next..new.len())
                .chain(0..next)
                .find(|&i| unmatched[i] && new[i] == *o);
            match found {
                Some(i) => {
                    unmatched[i] = false;
                    in_order &= i >= next;
                    next = i + 1;
                }
                None => dirty.extend(o.pixel_rect(map_w, map_h)),
            }
        }
        if in_order {
            dirty.extend(
                new.iter()
                    .zip(&unmatched)
                    .filter(|&(_, &came)| came)
                    .filter_map(|(o, _)| o.pixel_rect(map_w, map_h)),
            );
        } else {
            dirty = old
                .iter()
                .chain(new)
                .filter_map(|o| o.pixel_rect(map_w, map_h))
                .collect();
        }
        dirty.sort_by_key(|r| (r.y, r.x, r.width, r.height));
        dirty.dedup();
        dirty
    }

    fn plain_texels(w: u32, h: u32) -> LandscapeTexels {
        let table: Vec<[u8; 3]> = (0..65536u32)
            .map(|i| [(i >> 8) as u8, i as u8, (i >> 3) as u8])
            .collect();
        let table_rgba = pack_table_rgba(&table);
        LandscapeTexels {
            width: w,
            height: h,
            color_index: (0..w * h).map(|i| (i * 7 % 256) as u8).collect(),
            shade: (0..w * h).map(|i| (40 + i * 13 % 216) as u8).collect(),
            table,
            table_rgba,
            palette16: [[0; 3]; 256],
            color_count: 0,
            blend: None,
            blood_remap: None,
            shown_shade: Vec::new(),
            color_dirty_bits: Vec::new(),
            color_dirty_count: 0,
            scratch: RegionScratch::default(),
        }
    }

    struct Lcg(u64);

    impl Lcg {
        fn below(&mut self, n: u32) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((self.0 >> 33) as u32) % n
        }
    }

    fn random_overlay<'a>(rng: &mut Lcg, bitmap: &'a [u8]) -> ShadeOverlay<'a> {
        let (width, height) = (1 + rng.below(40) as i16, 1 + rng.below(40) as i16);
        let row_bytes = width + rng.below(3) as i16;
        let from = rng.below(64) as usize;
        let len = (row_bytes as usize * height as usize).saturating_sub(rng.below(2) as usize * 9);
        ShadeOverlay {
            x: rng.below(64 * 260) as i32 - 64 * 30,
            y: rng.below(64 * 210) as i32 - 64 * 30,
            pixels: &bitmap[from..from + len],
            width,
            height,
            row_bytes,
            intensity: [0xffff, 0x8000, 0x1234, 0][rng.below(4) as usize],
            mode: [OverlayMode::Darken, OverlayMode::Lighten, OverlayMode::Min]
                [rng.below(3) as usize],
        }
    }

    fn random_bitmap(rng: &mut Lcg) -> Vec<u8> {
        (0..64 + 42 * 40)
            .map(|_| match rng.below(4) {
                0 => 0,
                _ => rng.below(256) as u8,
            })
            .collect()
    }

    #[test]
    fn a_clipped_rasterize_writes_the_whole_bitmaps_values() {
        let mut rng = Lcg(691);
        let bitmap = random_bitmap(&mut rng);
        let (w, h) = (200u32, 150u32);
        for case in 0..4000 {
            let o = random_overlay(&mut rng, &bitmap);
            let x = rng.below(w);
            let y = rng.below(h);
            let window = PixelRect {
                x,
                y,
                width: 1 + rng.below(w - x).min(rng.below(60)),
                height: 1 + rng.below(h - y).min(rng.below(60)),
            };
            let before: Vec<u8> = (0..window.width * window.height)
                .map(|_| rng.below(256) as u8)
                .collect();
            let mut want = before.clone();
            rasterize_whole_bitmap(&o, &mut want, window);
            let mut got = before;
            o.rasterize(&mut got, window);
            assert_eq!(got, want, "case {case}: {o:?} in {window:?}");
        }
    }

    #[test]
    fn rebuilt_regions_are_the_texels_of_the_whole_list() {
        let mut rng = Lcg(0x691);
        let bitmap = random_bitmap(&mut rng);
        let (w, h) = (200u32, 150u32);
        let mut texels = plain_texels(w, h);
        let whole = PixelRect {
            x: 0,
            y: 0,
            width: w,
            height: h,
        };
        let fixed: Vec<ShadeOverlay<'_>> =
            (0..60).map(|_| random_overlay(&mut rng, &bitmap)).collect();
        let mut moving: Vec<ShadeOverlay<'_>> = Vec::new();
        let mut shown = region_rgba_whole_list(&texels, whole, &fixed);
        assert_eq!(texels.rgba(&fixed), shown, "the whole map");
        for frame in 0..300 {
            let mut next = moving.clone();
            match rng.below(8) {
                0..=3 => {
                    for o in &mut next {
                        o.x += rng.below(130) as i32 - 64;
                        o.y += rng.below(130) as i32 - 64;
                    }
                }
                4 => next.extend((0..rng.below(12)).map(|_| random_overlay(&mut rng, &bitmap))),
                5 if !next.is_empty() => {
                    next.remove(rng.below(next.len() as u32) as usize);
                }
                6 if next.len() > 1 => {
                    let (a, b) = (rng.below(next.len() as u32), rng.below(next.len() as u32));
                    next.swap(a as usize, b as usize);
                }
                7 if !next.is_empty() => {
                    let twice = next[rng.below(next.len() as u32) as usize];
                    next.insert(rng.below(next.len() as u32) as usize, twice);
                }
                _ => {}
            }
            let mut dirty = changed_overlay_rects(&moving, &next, w, h);
            assert_eq!(
                dirty,
                changed_overlay_rects_whole_list(&moving, &next, w, h),
                "frame {frame}: the rectangles"
            );
            let overlays: Vec<ShadeOverlay<'_>> = fixed.iter().chain(&next).copied().collect();
            if let Some(&rect) = dirty.first() {
                assert_eq!(
                    texels.region_rgba(rect, &overlays),
                    region_rgba_whole_list(&texels, rect, &overlays),
                    "frame {frame}: {rect:?}"
                );
            }
            let asked = dirty.clone();
            texels.rebuild_regions(&mut dirty, &overlays, |rect, rgba| {
                assert_eq!(rgba.len(), (rect.width * rect.height * 4) as usize);
                for row in 0..rect.height as usize {
                    let to = ((rect.y as usize + row) * w as usize + rect.x as usize) * 4;
                    let width = rect.width as usize * 4;
                    shown[to..to + width].copy_from_slice(&rgba[row * width..(row + 1) * width]);
                }
            });
            let area = |r: &[PixelRect]| r.iter().map(|r| r.width * r.height).sum::<u32>();
            let joined = (asked.len() - dirty.len()) as u32;
            assert!(
                area(&dirty) <= area(&asked) + joined * MERGE_SLACK as u32,
                "frame {frame}: more pixels"
            );
            for a in &asked {
                assert!(
                    dirty.iter().any(|d| d.x <= a.x
                        && d.y <= a.y
                        && a.x + a.width <= d.x + d.width
                        && a.y + a.height <= d.y + d.height),
                    "frame {frame}: {a:?} left out"
                );
            }
            assert_eq!(
                shown,
                region_rgba_whole_list(&texels, whole, &overlays),
                "frame {frame}"
            );
            moving = next;
        }
        assert!(moving.len() > 20, "the list grew: {}", moving.len());
    }

    #[test]
    fn overlapping_and_close_rects_merge_within_the_slack() {
        let r = |x, y, width, height| PixelRect {
            x,
            y,
            width,
            height,
        };
        let mut rects = vec![
            r(150, 50, 4, 4),
            r(10, 10, 8, 8),
            r(11, 10, 8, 8),
            r(80, 30, 5, 5),
            r(80, 30, 5, 5),
            r(151, 51, 2, 2),
        ];
        merge_overlapping_rects(&mut rects);
        assert_eq!(
            rects,
            vec![r(10, 10, 9, 8), r(80, 30, 5, 5), r(150, 50, 4, 4)]
        );
        let mut rects = vec![r(12, 0, 8, 8), r(0, 0, 8, 8), r(52, 0, 8, 8), r(3, 3, 0, 5)];
        merge_overlapping_rects(&mut rects);
        assert_eq!(rects, vec![r(0, 0, 20, 8), r(52, 0, 8, 8)]);
        let mut rects = vec![r(0, 0, 8, 8), r(7, 7, 8, 8)];
        merge_overlapping_rects(&mut rects);
        assert_eq!(rects.len(), 2);
        let mut rects = vec![
            r(0, 0, 8, 2),
            r(0, 5, 8, 2),
            r(100, 0, 8, 2),
            r(100, 6, 8, 2),
        ];
        merge_overlapping_rects(&mut rects);
        assert_eq!(rects, vec![r(0, 0, 8, 7), r(100, 0, 8, 2), r(100, 6, 8, 2)]);
    }

    #[test]
    fn unchanged_overlays_rebuild_nothing() {
        let bitmap = [200u8; 16];
        let list = moving_list(&bitmap, &[(64, 64, 0), (640, 640, 1)]);
        assert!(changed_overlay_rects(&list, &list, 64, 64).is_empty());
        let copy = bitmap;
        let same = moving_list(&copy, &[(64, 64, 0), (640, 640, 1)]);
        assert!(changed_overlay_rects(&list, &same, 64, 64).is_empty());
        let moved = moving_list(&bitmap, &[(64, 64, 0), (704, 640, 1)]);
        assert_eq!(
            changed_overlay_rects(&list, &moved, 64, 64),
            vec![
                PixelRect {
                    x: 10,
                    y: 10,
                    width: 3,
                    height: 3
                },
                PixelRect {
                    x: 11,
                    y: 10,
                    width: 3,
                    height: 3
                },
            ]
        );
    }

    #[test]
    fn wide_overlays_simd_and_scalar_match_whole_bitmap_reference() {
        let mut rng = Lcg(0x1614);
        let widths = [1i16, 7, 8, 9, 15, 16, 17, 31, 32, 33, 64, 144, 252, 336];
        let max_px = 340 * 24;
        let bitmap: Vec<u8> = (0..max_px)
            .map(|_| match rng.below(3) {
                0 => 0,
                _ => rng.below(256) as u8,
            })
            .collect();
        let map_w = 360u32;
        let map_h = 32u32;
        for &w in &widths {
            let h = 12i16;
            for mode in [OverlayMode::Darken, OverlayMode::Lighten, OverlayMode::Min] {
                for &intensity in &[0u16, 0x6aea, 0xffff] {
                    for &(sub_x, sub_y) in &[(0, 0), (1, 63), (31, 32), (63, 1)] {
                        for &(clip_x, clip_y) in &[(0u32, 0u32), (3, 2)] {
                            let o = ShadeOverlay {
                                x: 4 * 64 + sub_x,
                                y: 4 * 64 + sub_y,
                                pixels: &bitmap[..(w as usize * h as usize)],
                                width: w,
                                height: h,
                                row_bytes: w,
                                intensity,
                                mode,
                            };
                            let window = PixelRect {
                                x: (4 + clip_x).min(map_w - 1),
                                y: (4 + clip_y).min(map_h - 1),
                                width: (map_w - (4 + clip_x).min(map_w - 1)).min(w as u32 + 4),
                                height: (map_h - (4 + clip_y).min(map_h - 1)).min(h as u32 + 4),
                            };
                            let before: Vec<u8> = (0..window.width * window.height)
                                .map(|_| rng.below(256) as u8)
                                .collect();
                            let mut want = before.clone();
                            rasterize_whole_bitmap(&o, &mut want, window);

                            let mut got = before.clone();
                            o.rasterize(&mut got, window);
                            assert_eq!(
                                got, want,
                                "rasterize mismatch w={w} mode={mode:?} int={intensity:#x} sub=({sub_x},{sub_y}) clip=({clip_x},{clip_y})"
                            );

                            if mode != OverlayMode::Min && intensity != 0 {
                                let px = o.x >> WORLD_UNITS_PER_PIXEL_SHIFT;
                                let py = o.y >> WORLD_UNITS_PER_PIXEL_SHIFT;
                                let c0 = (i64::from(window.x) - i64::from(px))
                                    .clamp(0, i64::from(w))
                                    as usize;
                                let c1 = (i64::from(window.x) + i64::from(window.width)
                                    - i64::from(px))
                                .clamp(0, i64::from(w))
                                    as usize;
                                let r0 = (i64::from(window.y) - i64::from(py))
                                    .clamp(0, i64::from(h))
                                    as usize;
                                let r1 = (i64::from(window.y) + i64::from(window.height)
                                    - i64::from(py))
                                .clamp(0, i64::from(h))
                                    as usize;
                                if c0 < c1 && r0 < r1 {
                                    let mut got_scalar = before;
                                    let mut row_hv = vec![0i16; c1 - c0];
                                    let dst_row_base = (py + r0 as i32 - window.y as i32) as usize
                                        * window.width as usize
                                        + (px + c0 as i32 - window.x as i32) as usize;
                                    rasterize_filtered_scalar(
                                        o.pixels,
                                        w as usize,
                                        &mut got_scalar,
                                        window.width as usize,
                                        dst_row_base,
                                        r0,
                                        r1,
                                        c0,
                                        c1 - c0,
                                        !o.x & 0x3f,
                                        !o.y & 0x3f,
                                        i32::from(intensity),
                                        mode == OverlayMode::Lighten,
                                        &mut row_hv,
                                    );
                                    assert_eq!(
                                        got_scalar, want,
                                        "scalar mismatch w={w} mode={mode:?} int={intensity:#x}"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn split_static_grid_and_shown_shade_tracking_match_reference_across_stains_and_edits() {
        let mut rng = Lcg(0x1614_0001);
        let bitmap = random_bitmap(&mut rng);
        let (w, h) = (256u32, 256u32);
        let mut blood_table = [0u8; 256];
        for (i, slot) in blood_table.iter_mut().enumerate() {
            *slot = ((i + 17) % 256) as u8;
        }
        let mut palette16 = [[0u16; 3]; 256];
        for (i, c) in palette16.iter_mut().enumerate() {
            let v = (i as u16) << 8;
            *c = [v, v.wrapping_mul(3), v.wrapping_mul(7)];
        }
        let table: Vec<[u8; 3]> = (0..65536u32)
            .map(|i| [(i >> 8) as u8, i as u8, (i >> 3) as u8])
            .collect();
        let table_rgba = pack_table_rgba(&table);
        let mut texels = LandscapeTexels {
            width: w,
            height: h,
            color_index: (0..w * h).map(|i| (i * 11 % 256) as u8).collect(),
            shade: (0..w * h).map(|i| (60 + i * 19 % 196) as u8).collect(),
            table,
            table_rgba,
            palette16,
            color_count: 16,
            blend: None,
            blood_remap: Some(Box::new(blood_table)),
            shown_shade: Vec::new(),
            color_dirty_bits: Vec::new(),
            color_dirty_count: 0,
            scratch: RegionScratch::default(),
        };
        texels.prepare_stains();
        let whole = PixelRect {
            x: 0,
            y: 0,
            width: w,
            height: h,
        };
        let static_overlays: Vec<ShadeOverlay<'_>> =
            (0..80).map(|_| random_overlay(&mut rng, &bitmap)).collect();
        let mut static_grid = OverlayGrid::default();
        static_grid.build(static_overlays.iter().copied(), w, h);

        let mut shown = texels.rgba_tracking(&static_overlays);
        assert_eq!(
            shown,
            region_rgba_whole_list(&texels, whole, &static_overlays)
        );

        let stain = StainBitmap {
            width: 5,
            height: 5,
            key_x: 2,
            key_y: 2,
            color: (0..25u8).map(|i| i % 8).collect(),
            mask: (0..25u8).map(|i| (i * 10) % 200).collect(),
        };
        let stain_palette: Vec<[u16; 4]> = (0..8u16)
            .map(|i| [i * 8000, i * 6000, i * 4000, 0])
            .collect();
        let mut moving: Vec<ShadeOverlay<'_>> = Vec::new();
        let mut diff_scratch = OverlayDiffScratch::default();

        for frame in 0..120 {
            let mut next = moving.clone();
            let mut dirty = Vec::new();
            match rng.below(7) {
                0..=2 => {
                    for o in &mut next {
                        o.x += rng.below(130) as i32 - 64;
                        o.y += rng.below(130) as i32 - 64;
                    }
                }
                3 => next.extend((0..rng.below(10)).map(|_| random_overlay(&mut rng, &bitmap))),
                4 if !next.is_empty() => {
                    next.remove(rng.below(next.len() as u32) as usize);
                }
                5 if next.len() > 1 => {
                    let (a, b) = (rng.below(next.len() as u32), rng.below(next.len() as u32));
                    next.swap(a as usize, b as usize);
                }
                _ => {}
            }
            if frame % 9 == 0 {
                let pt = (rng.below(w * 64) as i32, rng.below(h * 64) as i32);
                if let Some(r) = texels.apply_stain(
                    &stain,
                    &stain_palette,
                    pt,
                    (frame & 1 != 0, false),
                    &|_, _| false,
                ) {
                    dirty.push(r);
                }
            }
            if frame % 7 == 0 {
                let pt = (rng.below(w * 64) as i32, rng.below(h * 64) as i32);
                let mut draw = || rng.below(65536) as u16;
                if let Some(r) = texels.bloody_mesh(pt, &|_, _| false, &mut draw) {
                    dirty.push(r);
                }
            }
            if frame % 5 == 0 {
                let pt = (rng.below(w * 64) as i32, rng.below(h * 64) as i32);
                let mut draw = || rng.below(65536) as u16;
                if let Some(r) = texels.footstep(pt, &mut draw) {
                    dirty.push(r);
                }
            }

            changed_overlay_rects_into(&moving, &next, w, h, &mut diff_scratch, &mut dirty);
            texels.rebuild_regions_with_static(
                &mut dirty,
                &static_grid,
                |i| static_overlays[i],
                &next,
                |rect, write_rgba| {
                    let row = rect.width as usize * 4;
                    let padded = row.next_multiple_of(256);
                    let mut buf = vec![0u8; rect.height as usize * padded];
                    write_rgba(&mut buf, padded);
                    for r in 0..rect.height as usize {
                        let to = ((rect.y as usize + r) * w as usize + rect.x as usize) * 4;
                        shown[to..to + row].copy_from_slice(&buf[r * padded..r * padded + row]);
                    }
                },
            );
            let all_overlays: Vec<ShadeOverlay<'_>> =
                static_overlays.iter().chain(&next).copied().collect();
            assert_eq!(
                shown,
                region_rgba_whole_list(&texels, whole, &all_overlays),
                "frame {frame}"
            );
            moving = next;
        }

        let mut uploads = 0usize;
        let mut noop_dirty = vec![PixelRect {
            x: 10,
            y: 10,
            width: 32,
            height: 32,
        }];
        texels.rebuild_regions_with_static(
            &mut noop_dirty,
            &static_grid,
            |i| static_overlays[i],
            &moving,
            |_, _| uploads += 1,
        );
        assert_eq!(uploads, 0);

        let o = 12 * w as usize + 12;
        texels.shade[o] = 0x20;
        let mut draw = || 0u16;
        let blood_rect = texels
            .bloody_mesh((12 * 64, 12 * 64), &|_, _| false, &mut draw)
            .expect("bloody_mesh changes color_index");
        let mut blood_dirty = vec![blood_rect];
        texels.rebuild_regions_with_static(
            &mut blood_dirty,
            &static_grid,
            |i| static_overlays[i],
            &moving,
            |rect, write_rgba| {
                uploads += 1;
                let row = rect.width as usize * 4;
                let mut buf = vec![0u8; rect.height as usize * row];
                write_rgba(&mut buf, row);
                for r in 0..rect.height as usize {
                    let to = ((rect.y as usize + r) * w as usize + rect.x as usize) * 4;
                    shown[to..to + row].copy_from_slice(&buf[r * row..(r + 1) * row]);
                }
            },
        );
        assert_eq!(uploads, 1);
        let all_overlays: Vec<ShadeOverlay<'_>> =
            static_overlays.iter().chain(&moving).copied().collect();
        assert_eq!(shown, region_rgba_whole_list(&texels, whole, &all_overlays));
    }
}
