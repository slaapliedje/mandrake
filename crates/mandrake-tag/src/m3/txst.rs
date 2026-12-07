use mandrake_common::M2Error;

use crate::m3::jpeg::{
    decode_jfif_luma, decode_jfif_rgb, decode_jfif_rgba, encode_jfif_luma, encode_jfif_rgb,
};
use crate::m3::mesh::M3_MAX_SUBMESH_DIM;
use crate::parse::{be_u16, be_u32};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum TxstFormat {
    Raw8,
    Jpeg8,
    RawRgb24,
    JpegRgb,
    RawRgba32,
    JpegRgba,
    Unknown(u16),
}

impl TxstFormat {
    pub fn from_raw(raw: u16) -> Self {
        match raw {
            0x0100 => Self::Raw8,
            0x0101 => Self::Jpeg8,
            0x0300 => Self::RawRgb24,
            0x0301 => Self::JpegRgb,
            0x0400 => Self::RawRgba32,
            0x0401 => Self::JpegRgba,
            other => Self::Unknown(other),
        }
    }

    pub fn to_raw(self) -> u16 {
        match self {
            Self::Raw8 => 0x0100,
            Self::Jpeg8 => 0x0101,
            Self::RawRgb24 => 0x0300,
            Self::JpegRgb => 0x0301,
            Self::RawRgba32 => 0x0400,
            Self::JpegRgba => 0x0401,
            Self::Unknown(v) => v,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxstTexture {
    pub format: TxstFormat,
    pub flags: u16,
    pub width: u16,
    pub height: u16,
    pub metadata: [u32; 3],
    pub data: Vec<u8>,
}

impl TxstTexture {
    pub const HEADER_SIZE: usize = 28;
    pub const MAX_DIMENSION: u16 = 4096;
    pub const MAX_DECODED_BYTES: usize = 64 * 1024 * 1024;

    fn checked_pixel_count(&self) -> Result<usize, M2Error> {
        if self.width > Self::MAX_DIMENSION || self.height > Self::MAX_DIMENSION {
            return Err(M2Error::TagParse(format!(
                "txst dimensions {}x{} exceed maximum {}x{}",
                self.width,
                self.height,
                Self::MAX_DIMENSION,
                Self::MAX_DIMENSION
            )));
        }
        let pixel_count = usize::from(self.width)
            .checked_mul(usize::from(self.height))
            .ok_or_else(|| M2Error::TagParse("txst pixel count overflow".to_string()))?;
        let rgba_bytes = pixel_count
            .checked_mul(4)
            .ok_or_else(|| M2Error::TagParse("txst rgba byte size overflow".to_string()))?;
        if rgba_bytes > Self::MAX_DECODED_BYTES {
            return Err(M2Error::TagParse(format!(
                "txst decoded size {rgba_bytes} exceeds cap {}",
                Self::MAX_DECODED_BYTES
            )));
        }
        Ok(pixel_count)
    }

    pub fn decode_luma(&self) -> Result<Vec<u8>, M2Error> {
        let pixel_count = self.checked_pixel_count()?;
        match self.format {
            TxstFormat::Raw8 => {
                if self.data.len() < pixel_count {
                    return Err(M2Error::TagParse(format!(
                        "txst Raw8 payload too short: {} < {}",
                        self.data.len(),
                        pixel_count
                    )));
                }
                Ok(self.data[..pixel_count].to_vec())
            }
            TxstFormat::Jpeg8 => {
                let decoded = decode_jfif_luma(&self.data)?;
                if decoded.width != self.width
                    || decoded.height != self.height
                    || decoded.pixels.len() != pixel_count
                {
                    return Err(M2Error::TagParse(format!(
                        "txst Jpeg8 size mismatch: decoded {}x{} != {}x{}",
                        decoded.width, decoded.height, self.width, self.height
                    )));
                }
                Ok(decoded.pixels)
            }
            TxstFormat::RawRgb24 => {
                let expected = pixel_count
                    .checked_mul(3)
                    .ok_or_else(|| M2Error::TagParse("txst RawRgb24 size overflow".to_string()))?;
                if self.data.len() < expected {
                    return Err(M2Error::TagParse(format!(
                        "txst RawRgb24 payload too short: {} < {}",
                        self.data.len(),
                        expected
                    )));
                }
                let mut luma = Vec::with_capacity(pixel_count);
                for px in self.data[..expected].as_chunks::<3>().0 {
                    luma.push(px[0]);
                }
                Ok(luma)
            }
            TxstFormat::JpegRgb => {
                let expected = pixel_count
                    .checked_mul(3)
                    .ok_or_else(|| M2Error::TagParse("txst JpegRgb size overflow".to_string()))?;
                let decoded = decode_jfif_rgb(&self.data)?;
                if decoded.width != self.width
                    || decoded.height != self.height
                    || decoded.pixels.len() != expected
                {
                    return Err(M2Error::TagParse(format!(
                        "txst JpegRgb size mismatch: decoded {}x{} != {}x{}",
                        decoded.width, decoded.height, self.width, self.height
                    )));
                }
                let mut luma = Vec::with_capacity(pixel_count);
                for px in decoded.pixels.as_chunks::<3>().0 {
                    luma.push(px[0]);
                }
                Ok(luma)
            }
            TxstFormat::RawRgba32 => {
                let expected = pixel_count
                    .checked_mul(4)
                    .ok_or_else(|| M2Error::TagParse("txst RawRgba32 size overflow".to_string()))?;
                if self.data.len() < expected {
                    return Err(M2Error::TagParse(format!(
                        "txst RawRgba32 payload too short: {} < {}",
                        self.data.len(),
                        expected
                    )));
                }
                let mut luma = Vec::with_capacity(pixel_count);
                for px in self.data[..expected].as_chunks::<4>().0 {
                    luma.push(px[0]);
                }
                Ok(luma)
            }
            TxstFormat::JpegRgba => {
                let rgba = self.decode_rgba()?;
                let mut luma = Vec::with_capacity(pixel_count);
                for px in rgba.as_chunks::<4>().0 {
                    luma.push(px[0]);
                }
                Ok(luma)
            }
            TxstFormat::Unknown(raw) => Err(M2Error::TagParse(format!(
                "unsupported txst format {raw:#06x}"
            ))),
        }
    }

    pub fn decode_rgba(&self) -> Result<Vec<u8>, M2Error> {
        let pixel_count = self.checked_pixel_count()?;
        let rgba_bytes = pixel_count
            .checked_mul(4)
            .ok_or_else(|| M2Error::TagParse("txst rgba byte size overflow".to_string()))?;
        match self.format {
            TxstFormat::Raw8 => {
                if self.data.len() < pixel_count {
                    return Err(M2Error::TagParse(format!(
                        "txst Raw8 payload too short: {} < {}",
                        self.data.len(),
                        pixel_count
                    )));
                }
                let mut rgba = Vec::with_capacity(rgba_bytes);
                for &g in &self.data[..pixel_count] {
                    rgba.extend_from_slice(&[g, g, g, 0xff]);
                }
                Ok(rgba)
            }
            TxstFormat::Jpeg8 => {
                let decoded = decode_jfif_luma(&self.data)?;
                if decoded.width != self.width
                    || decoded.height != self.height
                    || decoded.pixels.len() != pixel_count
                {
                    return Err(M2Error::TagParse(format!(
                        "txst Jpeg8 size mismatch: decoded {}x{} != {}x{}",
                        decoded.width, decoded.height, self.width, self.height
                    )));
                }
                let mut rgba = Vec::with_capacity(rgba_bytes);
                for &g in &decoded.pixels {
                    rgba.extend_from_slice(&[g, g, g, 0xff]);
                }
                Ok(rgba)
            }
            TxstFormat::RawRgb24 => {
                let expected = pixel_count
                    .checked_mul(3)
                    .ok_or_else(|| M2Error::TagParse("txst RawRgb24 size overflow".to_string()))?;
                if self.data.len() < expected {
                    return Err(M2Error::TagParse(format!(
                        "txst RawRgb24 payload too short: {} < {}",
                        self.data.len(),
                        expected
                    )));
                }
                let mut rgba = Vec::with_capacity(rgba_bytes);
                for px in self.data[..expected].as_chunks::<3>().0 {
                    rgba.extend_from_slice(&[px[0], px[1], px[2], 0xff]);
                }
                Ok(rgba)
            }
            TxstFormat::JpegRgb => {
                let decoded = decode_jfif_rgba(&self.data)?;
                if decoded.width != self.width
                    || decoded.height != self.height
                    || decoded.pixels.len() != rgba_bytes
                {
                    return Err(M2Error::TagParse(format!(
                        "txst JpegRgb size mismatch: decoded {}x{} != {}x{}",
                        decoded.width, decoded.height, self.width, self.height
                    )));
                }
                Ok(decoded.pixels)
            }
            TxstFormat::RawRgba32 => {
                if self.data.len() < rgba_bytes {
                    return Err(M2Error::TagParse(format!(
                        "txst RawRgba32 payload too short: {} < {}",
                        self.data.len(),
                        rgba_bytes
                    )));
                }
                Ok(self.data[..rgba_bytes].to_vec())
            }
            TxstFormat::JpegRgba => {
                // Format 0x0401 stores a 24-bit big-endian RGB JFIF byte length, followed by the
                // RGB JFIF stream and then a separate greyscale JFIF stream for alpha.
                if self.data.len() < 3 {
                    return Err(M2Error::TagParse(
                        "txst JpegRgba payload too short for length prefix".to_string(),
                    ));
                }
                let rgb_len = ((self.data[0] as usize) << 16)
                    | ((self.data[1] as usize) << 8)
                    | (self.data[2] as usize);
                let alpha_start = 3usize.checked_add(rgb_len).ok_or_else(|| {
                    M2Error::TagParse("txst JpegRgba length overflow".to_string())
                })?;
                if alpha_start >= self.data.len() {
                    return Err(M2Error::TagParse(format!(
                        "txst JpegRgba RGB slice out of bounds: {rgb_len} in {}",
                        self.data.len()
                    )));
                }
                let rgb_expected = pixel_count
                    .checked_mul(3)
                    .ok_or_else(|| M2Error::TagParse("txst JpegRgba size overflow".to_string()))?;
                let rgb = decode_jfif_rgb(&self.data[3..alpha_start])?;
                let alpha = decode_jfif_luma(&self.data[alpha_start..])?;
                if rgb.width != self.width
                    || rgb.height != self.height
                    || rgb.pixels.len() != rgb_expected
                    || alpha.width != self.width
                    || alpha.height != self.height
                    || alpha.pixels.len() != pixel_count
                {
                    return Err(M2Error::TagParse(format!(
                        "txst JpegRgba size mismatch: rgb={}x{} alpha={}x{} expected={}x{}",
                        rgb.width, rgb.height, alpha.width, alpha.height, self.width, self.height
                    )));
                }
                let mut rgba = Vec::with_capacity(rgba_bytes);
                for (px, &a) in rgb.pixels.as_chunks::<3>().0.iter().zip(&alpha.pixels) {
                    rgba.extend_from_slice(&[px[0], px[1], px[2], a]);
                }
                Ok(rgba)
            }
            TxstFormat::Unknown(raw) => Err(M2Error::TagParse(format!(
                "unsupported txst format {raw:#06x}"
            ))),
        }
    }

    pub fn encode_jpeg_rgb(
        width: u16,
        height: u16,
        rgb: &[u8],
        quality: u8,
    ) -> Result<Self, M2Error> {
        let data = encode_jfif_rgb(width, height, rgb, quality)?;
        Ok(Self {
            format: TxstFormat::JpegRgb,
            flags: 0,
            width,
            height,
            metadata: [0; 3],
            data,
        })
    }

    pub fn encode_jpeg_rgba(
        width: u16,
        height: u16,
        rgba: &[u8],
        quality: u8,
    ) -> Result<Self, M2Error> {
        let pixel_count = usize::from(width)
            .checked_mul(usize::from(height))
            .ok_or_else(|| M2Error::TagParse("txst encode pixel count overflow".to_string()))?;
        let expected = pixel_count
            .checked_mul(4)
            .ok_or_else(|| M2Error::TagParse("txst encode rgba size overflow".to_string()))?;
        if rgba.len() != expected {
            return Err(M2Error::TagParse(format!(
                "txst encode_jpeg_rgba length {} != expected {expected}",
                rgba.len()
            )));
        }
        let mut rgb = Vec::with_capacity(pixel_count * 3);
        let mut alpha = Vec::with_capacity(pixel_count);
        for px in rgba.as_chunks::<4>().0 {
            rgb.extend_from_slice(&px[0..3]);
            alpha.push(px[3]);
        }
        let rgb_jfif = encode_jfif_rgb(width, height, &rgb, quality)?;
        let alpha_jfif = encode_jfif_luma(width, height, &alpha, quality)?;
        if rgb_jfif.len() > 0x00ff_ffff {
            return Err(M2Error::TagParse(format!(
                "txst JpegRgba RGB payload {} exceeds 24-bit length limit",
                rgb_jfif.len()
            )));
        }
        let rgb_len = rgb_jfif.len() as u32;
        let mut data = Vec::with_capacity(3 + rgb_jfif.len() + alpha_jfif.len());
        data.push(((rgb_len >> 16) & 0xff) as u8);
        data.push(((rgb_len >> 8) & 0xff) as u8);
        data.push((rgb_len & 0xff) as u8);
        data.extend_from_slice(&rgb_jfif);
        data.extend_from_slice(&alpha_jfif);
        Ok(Self {
            format: TxstFormat::JpegRgba,
            flags: 0,
            width,
            height,
            metadata: [0; 3],
            data,
        })
    }

    pub fn encode_jpeg_luma(
        width: u16,
        height: u16,
        luma: &[u8],
        quality: u8,
    ) -> Result<Self, M2Error> {
        let data = encode_jfif_luma(width, height, luma, quality)?;
        Ok(Self {
            format: TxstFormat::Jpeg8,
            flags: 0,
            width,
            height,
            metadata: [0; 3],
            data,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxstStack {
    pub flags: u16,
    pub textures: Vec<TxstTexture>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxstTag {
    pub stacks: Vec<TxstStack>,
}

impl TxstTag {
    pub const STACK_REF_SIZE: usize = 12;

    pub fn validate_structure_and_stack_count(data: &[u8]) -> Result<usize, M2Error> {
        let stack_count = be_u16(data, 0)
            .ok_or_else(|| M2Error::TagParse(format!("txst tag too short: {} bytes", data.len())))?
            as usize;
        let table_end = 4usize
            .checked_add(
                stack_count
                    .checked_mul(Self::STACK_REF_SIZE)
                    .ok_or_else(|| M2Error::TagParse("txst stack table overflow".to_string()))?,
            )
            .ok_or_else(|| M2Error::TagParse("txst stack table overflow".to_string()))?;
        if table_end > data.len() {
            return Err(M2Error::TagParse(format!(
                "txst stack table truncated: need {table_end}, got {}",
                data.len()
            )));
        }

        let max_total_bytes = data.len().saturating_mul(2);
        let mut total_accounted_bytes = 0usize;
        for i in 0..stack_count {
            let ref_off = 4 + i * Self::STACK_REF_SIZE;
            let offset = be_u32(data, ref_off).unwrap() as usize;
            let size = be_u32(data, ref_off + 4).unwrap() as usize;
            let end = offset
                .checked_add(size)
                .ok_or_else(|| M2Error::TagParse(format!("txst stack {i} range overflow")))?;
            let stack_bytes = data.get(offset..end).ok_or_else(|| {
                M2Error::TagParse(format!(
                    "txst stack {i} out of bounds: {offset}..{end} of {}",
                    data.len()
                ))
            })?;

            let tex_count = be_u16(stack_bytes, 0)
                .ok_or_else(|| M2Error::TagParse(format!("txst stack {i} header truncated")))?
                as usize;
            let tex_headers_end = 4usize
                .checked_add(
                    tex_count
                        .checked_mul(TxstTexture::HEADER_SIZE)
                        .ok_or_else(|| M2Error::TagParse("txst tex header overflow".to_string()))?,
                )
                .ok_or_else(|| M2Error::TagParse("txst tex header overflow".to_string()))?;
            if tex_headers_end > stack_bytes.len() {
                return Err(M2Error::TagParse(format!(
                    "txst stack {i} headers truncated: need {tex_headers_end}, got {}",
                    stack_bytes.len()
                )));
            }

            for j in 0..tex_count {
                let h = 4 + j * TxstTexture::HEADER_SIZE;
                let data_offset = be_u32(stack_bytes, h).unwrap() as usize;
                let data_size = be_u32(stack_bytes, h + 4).unwrap() as usize;
                let tex_end = data_offset.checked_add(data_size).ok_or_else(|| {
                    M2Error::TagParse(format!("txst stack {i} tex {j} range overflow"))
                })?;
                if tex_end > stack_bytes.len() {
                    return Err(M2Error::TagParse(format!(
                        "txst stack {i} tex {j} out of bounds: {data_offset}..{tex_end} of {}",
                        stack_bytes.len()
                    )));
                }
                total_accounted_bytes = total_accounted_bytes
                    .checked_add(TxstTexture::HEADER_SIZE)
                    .and_then(|n| n.checked_add(data_size))
                    .ok_or_else(|| {
                        M2Error::TagParse("txst total payload size overflow".to_string())
                    })?;
                if total_accounted_bytes > max_total_bytes {
                    return Err(M2Error::TagParse(format!(
                        "txst aliased payload bytes {total_accounted_bytes} exceed cap {max_total_bytes}"
                    )));
                }
            }
        }

        Ok(stack_count)
    }

    pub fn from_bytes(data: &[u8]) -> Result<Self, M2Error> {
        let stack_count = be_u16(data, 0)
            .ok_or_else(|| M2Error::TagParse(format!("txst tag too short: {} bytes", data.len())))?
            as usize;
        let table_end = 4usize
            .checked_add(
                stack_count
                    .checked_mul(Self::STACK_REF_SIZE)
                    .ok_or_else(|| M2Error::TagParse("txst stack table overflow".to_string()))?,
            )
            .ok_or_else(|| M2Error::TagParse("txst stack table overflow".to_string()))?;
        if table_end > data.len() {
            return Err(M2Error::TagParse(format!(
                "txst stack table truncated: need {table_end}, got {}",
                data.len()
            )));
        }

        let max_total_bytes = data.len().saturating_mul(2);
        let mut total_accounted_bytes = 0usize;
        let mut stacks = Vec::with_capacity(stack_count);
        for i in 0..stack_count {
            let ref_off = 4 + i * Self::STACK_REF_SIZE;
            let offset = be_u32(data, ref_off).unwrap() as usize;
            let size = be_u32(data, ref_off + 4).unwrap() as usize;
            let flags = be_u16(data, ref_off + 8).unwrap();
            let end = offset
                .checked_add(size)
                .ok_or_else(|| M2Error::TagParse(format!("txst stack {i} range overflow")))?;
            let stack_bytes = data.get(offset..end).ok_or_else(|| {
                M2Error::TagParse(format!(
                    "txst stack {i} out of bounds: {offset}..{end} of {}",
                    data.len()
                ))
            })?;

            let tex_count = be_u16(stack_bytes, 0)
                .ok_or_else(|| M2Error::TagParse(format!("txst stack {i} header truncated")))?
                as usize;
            let tex_headers_end = 4usize
                .checked_add(
                    tex_count
                        .checked_mul(TxstTexture::HEADER_SIZE)
                        .ok_or_else(|| M2Error::TagParse("txst tex header overflow".to_string()))?,
                )
                .ok_or_else(|| M2Error::TagParse("txst tex header overflow".to_string()))?;
            if tex_headers_end > stack_bytes.len() {
                return Err(M2Error::TagParse(format!(
                    "txst stack {i} headers truncated: need {tex_headers_end}, got {}",
                    stack_bytes.len()
                )));
            }

            let mut textures = Vec::with_capacity(tex_count);
            for j in 0..tex_count {
                let h = 4 + j * TxstTexture::HEADER_SIZE;
                let data_offset = be_u32(stack_bytes, h).unwrap() as usize;
                let data_size = be_u32(stack_bytes, h + 4).unwrap() as usize;
                let format = TxstFormat::from_raw(be_u16(stack_bytes, h + 8).unwrap());
                let tex_flags = be_u16(stack_bytes, h + 10).unwrap();
                let width = be_u16(stack_bytes, h + 12).unwrap();
                let height = be_u16(stack_bytes, h + 14).unwrap();
                let metadata = [
                    be_u32(stack_bytes, h + 16).unwrap(),
                    be_u32(stack_bytes, h + 20).unwrap(),
                    be_u32(stack_bytes, h + 24).unwrap(),
                ];
                let tex_end = data_offset.checked_add(data_size).ok_or_else(|| {
                    M2Error::TagParse(format!("txst stack {i} tex {j} range overflow"))
                })?;
                let payload = stack_bytes.get(data_offset..tex_end).ok_or_else(|| {
                    M2Error::TagParse(format!(
                        "txst stack {i} tex {j} out of bounds: {data_offset}..{tex_end} of {}",
                        stack_bytes.len()
                    ))
                })?;
                total_accounted_bytes = total_accounted_bytes
                    .checked_add(TxstTexture::HEADER_SIZE)
                    .and_then(|n| n.checked_add(payload.len()))
                    .ok_or_else(|| {
                        M2Error::TagParse("txst total payload size overflow".to_string())
                    })?;
                if total_accounted_bytes > max_total_bytes {
                    return Err(M2Error::TagParse(format!(
                        "txst aliased payload bytes {total_accounted_bytes} exceed cap {max_total_bytes}"
                    )));
                }
                textures.push(TxstTexture {
                    format,
                    flags: tex_flags,
                    width,
                    height,
                    metadata,
                    data: payload.to_vec(),
                });
            }
            stacks.push(TxstStack { flags, textures });
        }

        Ok(Self { stacks })
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, M2Error> {
        let stack_count = u16::try_from(self.stacks.len()).map_err(|_| {
            M2Error::TagParse(format!(
                "txst stack count {} exceeds u16",
                self.stacks.len()
            ))
        })?;

        let header_and_refs = 4usize
            .checked_add(self.stacks.len() * Self::STACK_REF_SIZE)
            .ok_or_else(|| M2Error::TagParse("txst header size overflow".to_string()))?;

        let mut stack_blobs = Vec::with_capacity(self.stacks.len());
        let mut total_size = header_and_refs;

        for (i, stack) in self.stacks.iter().enumerate() {
            let tex_count = u16::try_from(stack.textures.len()).map_err(|_| {
                M2Error::TagParse(format!(
                    "txst stack {i} texture count {} exceeds u16",
                    stack.textures.len()
                ))
            })?;
            let tex_headers_end = 4usize
                .checked_add(stack.textures.len() * TxstTexture::HEADER_SIZE)
                .ok_or_else(|| M2Error::TagParse(format!("txst stack {i} header size overflow")))?;
            let payload_total: usize = stack.textures.iter().map(|t| t.data.len()).sum();
            let stack_len = tex_headers_end
                .checked_add(payload_total)
                .ok_or_else(|| M2Error::TagParse(format!("txst stack {i} size overflow")))?;
            u32::try_from(stack_len)
                .map_err(|_| M2Error::TagParse(format!("txst stack {i} exceeds u32")))?;

            let mut blob = Vec::with_capacity(stack_len);
            blob.extend_from_slice(&tex_count.to_be_bytes());
            blob.extend_from_slice(&0u16.to_be_bytes());

            let mut tex_offset = tex_headers_end;
            for (j, tex) in stack.textures.iter().enumerate() {
                let off_u32 = u32::try_from(tex_offset).map_err(|_| {
                    M2Error::TagParse(format!("txst stack {i} tex {j} offset exceeds u32"))
                })?;
                let len_u32 = u32::try_from(tex.data.len()).map_err(|_| {
                    M2Error::TagParse(format!("txst stack {i} tex {j} length exceeds u32"))
                })?;
                blob.extend_from_slice(&off_u32.to_be_bytes());
                blob.extend_from_slice(&len_u32.to_be_bytes());
                blob.extend_from_slice(&tex.format.to_raw().to_be_bytes());
                blob.extend_from_slice(&tex.flags.to_be_bytes());
                blob.extend_from_slice(&tex.width.to_be_bytes());
                blob.extend_from_slice(&tex.height.to_be_bytes());
                for word in tex.metadata {
                    blob.extend_from_slice(&word.to_be_bytes());
                }
                tex_offset += tex.data.len();
            }
            for tex in &stack.textures {
                blob.extend_from_slice(&tex.data);
            }
            debug_assert_eq!(blob.len(), stack_len);

            total_size = total_size
                .checked_add(stack_len)
                .ok_or_else(|| M2Error::TagParse("txst total size overflow".to_string()))?;
            stack_blobs.push(blob);
        }

        let mut out = Vec::with_capacity(total_size);
        out.extend_from_slice(&stack_count.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());

        let mut stack_offset = header_and_refs;
        for (i, (stack, blob)) in self.stacks.iter().zip(&stack_blobs).enumerate() {
            let off_u32 = u32::try_from(stack_offset)
                .map_err(|_| M2Error::TagParse(format!("txst stack {i} offset exceeds u32")))?;
            let size_u32 = blob.len() as u32;
            out.extend_from_slice(&off_u32.to_be_bytes());
            out.extend_from_slice(&size_u32.to_be_bytes());
            out.extend_from_slice(&stack.flags.to_be_bytes());
            out.extend_from_slice(&1u16.to_be_bytes());
            stack_offset += blob.len();
        }
        for blob in &stack_blobs {
            out.extend_from_slice(blob);
        }
        debug_assert_eq!(out.len(), total_size);
        Ok(out)
    }
}

pub const M3_TERRAIN_TILE_SIZE: usize = 128;
pub const M3_TERRAIN_TILE_INNER: usize = 126;

fn sample_rgba_bilinear(rgba: &[u8], width: usize, height: usize, x: f32, y: f32) -> [u8; 3] {
    let cx = x.clamp(0.0, (width - 1) as f32);
    let cy = y.clamp(0.0, (height - 1) as f32);
    let x0 = cx.floor() as usize;
    let y0 = cy.floor() as usize;
    let x1 = (x0 + 1).min(width - 1);
    let y1 = (y0 + 1).min(height - 1);
    let fx = cx - x0 as f32;
    let fy = cy - y0 as f32;
    let idx00 = (y0 * width + x0) * 4;
    let idx10 = (y0 * width + x1) * 4;
    let idx01 = (y1 * width + x0) * 4;
    let idx11 = (y1 * width + x1) * 4;
    std::array::from_fn(|c| {
        let top = f32::from(rgba[idx00 + c]) * (1.0 - fx) + f32::from(rgba[idx10 + c]) * fx;
        let bot = f32::from(rgba[idx01 + c]) * (1.0 - fx) + f32::from(rgba[idx11 + c]) * fx;
        (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8
    })
}

pub fn slice_colormap_to_txst(
    rgba: &[u8],
    width: u32,
    height: u32,
    submesh_w: u16,
    submesh_h: u16,
    quality: u8,
) -> Result<TxstTag, M2Error> {
    if !(1..=M3_MAX_SUBMESH_DIM).contains(&submesh_w)
        || !(1..=M3_MAX_SUBMESH_DIM).contains(&submesh_h)
    {
        return Err(M2Error::TagParse(format!(
            "colormap submesh dimensions {}x{} out of range 1..={}",
            submesh_w, submesh_h, M3_MAX_SUBMESH_DIM
        )));
    }
    if width == 0 || height == 0 {
        return Err(M2Error::TagParse(
            "colormap dimensions must be non-zero".to_string(),
        ));
    }
    let w = width as usize;
    let h = height as usize;
    let expected = w
        .checked_mul(h)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| M2Error::TagParse("colormap size overflow".to_string()))?;
    if rgba.len() != expected {
        return Err(M2Error::TagParse(format!(
            "colormap rgba length {} != expected {expected} ({width}x{height}x4)",
            rgba.len()
        )));
    }

    let tiles_x = usize::from(submesh_w) * 2;
    let tiles_y = usize::from(submesh_h) * 2;
    let tile_count = tiles_x * tiles_y;
    let inner_w = tiles_x * M3_TERRAIN_TILE_INNER;
    let inner_h = tiles_y * M3_TERRAIN_TILE_INNER;
    let full_w = tiles_x * M3_TERRAIN_TILE_SIZE;
    let full_h = tiles_y * M3_TERRAIN_TILE_SIZE;

    let mut stacks: Vec<Option<TxstStack>> = vec![None; tile_count];
    let mut tile_rgb = vec![0u8; M3_TERRAIN_TILE_SIZE * M3_TERRAIN_TILE_SIZE * 3];

    for ty in 0..tiles_y {
        for tx in 0..tiles_x {
            for yy in 0..M3_TERRAIN_TILE_SIZE {
                for xx in 0..M3_TERRAIN_TILE_SIZE {
                    // Terrain stacks are stored right-to-left per row and horizontally flipped per tile.
                    let ux = M3_TERRAIN_TILE_SIZE - 1 - xx;
                    let rgb = if w == inner_w && h == inner_h {
                        let sx = (tx as isize * M3_TERRAIN_TILE_INNER as isize + ux as isize - 1)
                            .clamp(0, w as isize - 1) as usize;
                        let sy = (ty as isize * M3_TERRAIN_TILE_INNER as isize + yy as isize - 1)
                            .clamp(0, h as isize - 1) as usize;
                        let src = (sy * w + sx) * 4;
                        [rgba[src], rgba[src + 1], rgba[src + 2]]
                    } else if w == full_w && h == full_h {
                        let sx = tx * M3_TERRAIN_TILE_SIZE + ux;
                        let sy = ty * M3_TERRAIN_TILE_SIZE + yy;
                        let src = (sy * w + sx) * 4;
                        [rgba[src], rgba[src + 1], rgba[src + 2]]
                    } else {
                        let gx = tx as f32 * M3_TERRAIN_TILE_INNER as f32 + ux as f32 - 1.0;
                        let gy = ty as f32 * M3_TERRAIN_TILE_INNER as f32 + yy as f32 - 1.0;
                        let sx = (gx + 0.5) * (w as f32 / inner_w as f32) - 0.5;
                        let sy = (gy + 0.5) * (h as f32 / inner_h as f32) - 0.5;
                        sample_rgba_bilinear(rgba, w, h, sx, sy)
                    };
                    let dst = (yy * M3_TERRAIN_TILE_SIZE + xx) * 3;
                    tile_rgb[dst..dst + 3].copy_from_slice(&rgb);
                }
            }
            let tex = TxstTexture::encode_jpeg_rgb(
                M3_TERRAIN_TILE_SIZE as u16,
                M3_TERRAIN_TILE_SIZE as u16,
                &tile_rgb,
                quality,
            )?;
            let stack_idx = ty * tiles_x + (tiles_x - 1 - tx);
            stacks[stack_idx] = Some(TxstStack {
                flags: 0,
                textures: vec![tex],
            });
        }
    }

    Ok(TxstTag {
        stacks: stacks.into_iter().map(Option::unwrap).collect(),
    })
}

fn validate_terrain_txst_dims(
    txst: &TxstTag,
    submesh_w: usize,
    submesh_h: usize,
    require_all_bases: bool,
) -> Result<(usize, usize), M2Error> {
    let max_dim = usize::from(M3_MAX_SUBMESH_DIM);
    if !(1..=max_dim).contains(&submesh_w) || !(1..=max_dim).contains(&submesh_h) {
        return Err(M2Error::TagParse(format!(
            "terrain txst submesh dimensions {}x{} out of range 1..={max_dim}",
            submesh_w, submesh_h
        )));
    }
    let tiles_x = submesh_w * 2;
    let tiles_y = submesh_h * 2;
    let tile_count = tiles_x * tiles_y;
    if txst.stacks.len() < tile_count {
        return Err(M2Error::TagParse(format!(
            "terrain txst has {} stacks, need at least {tile_count} for {tiles_x}x{tiles_y} tiles",
            txst.stacks.len()
        )));
    }
    let mut tile_dims: Option<(usize, usize)> = None;
    for (stack_idx, stack) in txst.stacks.iter().enumerate().take(tile_count) {
        let Some(base) = stack.textures.first() else {
            if require_all_bases {
                return Err(M2Error::TagParse(format!(
                    "terrain txst stack {stack_idx} has no base texture"
                )));
            }
            continue;
        };
        let w = usize::from(base.width);
        let h = usize::from(base.height);
        if w == 0
            || h == 0
            || base.width > TxstTexture::MAX_DIMENSION
            || base.height > TxstTexture::MAX_DIMENSION
        {
            return Err(M2Error::TagParse(format!(
                "terrain txst stack {stack_idx} has invalid base texture dimensions {w}x{h}"
            )));
        }
        match tile_dims {
            None => tile_dims = Some((w, h)),
            Some((exp_w, exp_h)) if (w, h) != (exp_w, exp_h) => {
                return Err(M2Error::TagParse(format!(
                    "terrain txst stack {stack_idx} dimensions {w}x{h} do not match expected {exp_w}x{exp_h}"
                )));
            }
            Some(_) => {}
        }
    }
    match tile_dims {
        Some(dims) => Ok(dims),
        None if !require_all_bases => Ok((M3_TERRAIN_TILE_SIZE, M3_TERRAIN_TILE_SIZE)),
        None => Err(M2Error::TagParse("terrain txst has no tiles".to_string())),
    }
}

pub fn terrain_txst_tile_dims(
    txst: &TxstTag,
    submesh_w: usize,
    submesh_h: usize,
) -> Result<(usize, usize), M2Error> {
    validate_terrain_txst_dims(txst, submesh_w, submesh_h, true)
}

pub fn update_terrain_txst_tiles(
    txst: &mut TxstTag,
    submesh_w: usize,
    submesh_h: usize,
    stitched_rgba: &[u8],
    dirty_tiles: &[(usize, usize)],
    quality: u8,
) -> Result<(), M2Error> {
    let (tile_w, tile_h) = validate_terrain_txst_dims(txst, submesh_w, submesh_h, false)?;
    let tiles_x = submesh_w * 2;
    let tiles_y = submesh_h * 2;
    let tile_count = tiles_x * tiles_y;
    let full_w = tiles_x
        .checked_mul(tile_w)
        .ok_or_else(|| M2Error::TagParse("terrain colormap width overflow".to_string()))?;
    let full_h = tiles_y
        .checked_mul(tile_h)
        .ok_or_else(|| M2Error::TagParse("terrain colormap height overflow".to_string()))?;
    let expected = full_w
        .checked_mul(full_h)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| M2Error::TagParse("terrain colormap size overflow".to_string()))?;
    if stitched_rgba.len() != expected {
        return Err(M2Error::TagParse(format!(
            "stitched colormap rgba length {} != expected {expected} ({full_w}x{full_h}x4)",
            stitched_rgba.len()
        )));
    }

    let mut seen = vec![false; tile_count];
    let mut unique_tiles = Vec::with_capacity(dirty_tiles.len());
    for &(tx, ty) in dirty_tiles {
        if tx >= tiles_x || ty >= tiles_y {
            return Err(M2Error::TagParse(format!(
                "dirty terrain tile ({tx}, {ty}) out of bounds for {tiles_x}x{tiles_y}"
            )));
        }
        let linear = ty * tiles_x + tx;
        if !seen[linear] {
            seen[linear] = true;
            unique_tiles.push((tx, ty));
        }
    }
    if unique_tiles.is_empty() {
        return Ok(());
    }

    let tile_rgb_len = tile_w
        .checked_mul(tile_h)
        .and_then(|n| n.checked_mul(3))
        .ok_or_else(|| M2Error::TagParse("terrain tile buffer overflow".to_string()))?;
    let mut tile_rgb = vec![0u8; tile_rgb_len];
    for (tx, ty) in unique_tiles {
        for yy in 0..tile_h {
            let sy = ty * tile_h + yy;
            let src_row = sy * full_w;
            let dst_row = yy * tile_w;
            for xx in 0..tile_w {
                let ux = tile_w - 1 - xx;
                let src = (src_row + tx * tile_w + ux) * 4;
                let dst = (dst_row + xx) * 3;
                tile_rgb[dst] = stitched_rgba[src];
                tile_rgb[dst + 1] = stitched_rgba[src + 1];
                tile_rgb[dst + 2] = stitched_rgba[src + 2];
            }
        }
        let mut encoded =
            TxstTexture::encode_jpeg_rgb(tile_w as u16, tile_h as u16, &tile_rgb, quality)?;
        let stack_idx = ty * tiles_x + (tiles_x - 1 - tx);
        let stack = &mut txst.stacks[stack_idx];
        if let Some(existing) = stack.textures.first_mut() {
            encoded.flags = existing.flags;
            encoded.metadata = existing.metadata;
            *existing = encoded;
        } else {
            stack.textures.push(encoded);
        }
    }
    Ok(())
}

fn sample_detail_layer_rgb(
    tex: &TxstTexture,
    work_w: usize,
    work_h: usize,
) -> Result<Vec<u8>, M2Error> {
    let w = usize::from(tex.width);
    let h = usize::from(tex.height);
    if w == 0 || h == 0 {
        return Err(M2Error::TagParse(
            "detail texture has zero dimensions".to_string(),
        ));
    }
    let rgba = tex.decode_rgba()?;

    let mut o_x = 0.0f32;
    let mut o_y = 0.0f32;
    let mut d_ux = -64.0f32;
    let mut d_uy = 0.0f32;
    let mut d_vx = 0.0f32;
    let mut d_vy = 64.0f32;

    let corner_x = (tex.metadata[0] >> 16) as i16;
    let corner_y = (tex.metadata[0] & 0xffff) as i16;
    let ux_i16 = (tex.metadata[1] >> 16) as i16;
    let uy_i16 = (tex.metadata[1] & 0xffff) as i16;
    let vx_i16 = (tex.metadata[2] >> 16) as i16;
    let vy_i16 = (tex.metadata[2] & 0xffff) as i16;

    if (ux_i16 | uy_i16) != 0 {
        o_x = f32::from(corner_x);
        d_ux = f32::from(ux_i16);
        d_uy = f32::from(uy_i16);
    }
    if (vx_i16 | vy_i16) != 0 {
        o_y = f32::from(corner_y);
        d_vx = f32::from(vx_i16);
        d_vy = f32::from(vy_i16);
    }

    let su = (w as f32) / (d_ux * d_ux + d_uy * d_uy);
    d_ux *= su;
    d_uy *= su;
    let sv = (h as f32) / (d_vx * d_vx + d_vy * d_vy);
    d_vx *= sv;
    d_vy *= sv;

    const SUBSAMPLE: usize = 8;
    let big_w = work_w * SUBSAMPLE;
    let big_h = work_h * SUBSAMPLE;
    let step_x = (w as f32) / (big_w as f32);
    let step_y = (h as f32) / (big_h as f32);
    let inv_samples = 1.0 / ((SUBSAMPLE * SUBSAMPLE) as f32);

    let mut out = vec![0u8; work_w * work_h * 3];
    for wy in 0..work_h {
        for wx in 0..work_w {
            let mut sum_r = 0.0f32;
            let mut sum_g = 0.0f32;
            let mut sum_b = 0.0f32;
            for sy in 0..SUBSAMPLE {
                let y = ((wy * SUBSAMPLE + sy) as f32) * step_y;
                let dy = y - o_y;
                for sx in 0..SUBSAMPLE {
                    let x = ((wx * SUBSAMPLE + sx) as f32) * step_x;
                    let dx = x - o_x;
                    let u = ((dy * d_uy + dx * d_ux) as isize).rem_euclid(w as isize) as usize;
                    let v = ((dy * d_vy + dx * d_vx) as isize).rem_euclid(h as isize) as usize;
                    let off = (v * w + u) * 4;
                    sum_r += f32::from(rgba[off]);
                    sum_g += f32::from(rgba[off + 1]);
                    sum_b += f32::from(rgba[off + 2]);
                }
            }
            let dst = (wy * work_w + wx) * 3;
            out[dst] = (sum_r * inv_samples).clamp(0.0, 255.0) as u8;
            out[dst + 1] = (sum_g * inv_samples).clamp(0.0, 255.0) as u8;
            out[dst + 2] = (sum_b * inv_samples).clamp(0.0, 255.0) as u8;
        }
    }
    Ok(out)
}

pub fn collapse_terrain_detail(
    terrain_txst: &TxstTag,
    detail_txst: &TxstTag,
    quality: u8,
) -> Result<TxstTag, M2Error> {
    if terrain_txst.stacks.is_empty() {
        return Ok(TxstTag { stacks: Vec::new() });
    }
    let first_base = terrain_txst
        .stacks
        .first()
        .and_then(|s| s.textures.first())
        .ok_or_else(|| M2Error::TagParse("terrain txst stack 0 has no base texture".to_string()))?;
    let work_w = usize::from(first_base.width);
    let work_h = usize::from(first_base.height);
    if work_w == 0 || work_h == 0 {
        return Err(M2Error::TagParse(
            "terrain txst base texture has zero dimensions".to_string(),
        ));
    }

    let mut sampled_details = Vec::new();
    for stack in &detail_txst.stacks {
        if let Some(tex) = stack.textures.first() {
            sampled_details.push(sample_detail_layer_rgb(tex, work_w, work_h)?);
        }
    }

    let mut out_stacks = Vec::with_capacity(terrain_txst.stacks.len());
    for (stack_idx, stack) in terrain_txst.stacks.iter().enumerate() {
        let base = stack.textures.first().ok_or_else(|| {
            M2Error::TagParse(format!(
                "terrain txst stack {stack_idx} has no base texture"
            ))
        })?;
        let base_w = usize::from(base.width);
        let base_h = usize::from(base.height);
        let base_rgba = base.decode_rgba()?;
        let mut work_rgb = Vec::with_capacity(base_w * base_h * 3);
        for px in base_rgba.as_chunks::<4>().0 {
            work_rgb.extend_from_slice(&px[0..3]);
        }

        for tex in stack.textures.iter().skip(1) {
            if (tex.flags >> 8) != 1 {
                continue;
            }
            let layer = usize::from(tex.flags & 0xff);
            let Some(detail_rgb) = sampled_details.get(layer) else {
                continue;
            };
            if usize::from(tex.width) != base_w
                || usize::from(tex.height) != base_h
                || base_w != work_w
                || base_h != work_h
            {
                continue;
            }
            let mask = tex.decode_luma()?;
            for (i, &m) in mask.iter().enumerate() {
                let alpha = f32::from(m) * (1.0 / 255.0);
                let off = i * 3;
                for c in 0..3 {
                    let s = (1.0 - f32::from(detail_rgb[off + c]) * (1.0 / 255.0)) * alpha;
                    let d = (f32::from(work_rgb[off + c]) * (1.0 / 255.0)) * (1.0 - s);
                    work_rgb[off + c] = (d * 255.0).clamp(0.0, 255.0) as u8;
                }
            }
        }

        let encoded = TxstTexture::encode_jpeg_rgb(base.width, base.height, &work_rgb, quality)?;
        out_stacks.push(TxstStack {
            flags: stack.flags,
            textures: vec![encoded],
        });
    }

    Ok(TxstTag { stacks: out_stacks })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn txst_rejects_offset_aliasing_oom_bomb() {
        let stack_count = 64u16;
        let tex_count = 16u16;
        let payload_len = 256u32;
        let stack_off = 4 + usize::from(stack_count) * TxstTag::STACK_REF_SIZE;
        let tex_data_off = 4 + usize::from(tex_count) * TxstTexture::HEADER_SIZE;
        let stack_size = tex_data_off + payload_len as usize;

        let mut data = vec![0u8; stack_off + stack_size];
        data[0..2].copy_from_slice(&stack_count.to_be_bytes());
        for i in 0..usize::from(stack_count) {
            let r = 4 + i * TxstTag::STACK_REF_SIZE;
            data[r..r + 4].copy_from_slice(&(stack_off as u32).to_be_bytes());
            data[r + 4..r + 8].copy_from_slice(&(stack_size as u32).to_be_bytes());
        }
        data[stack_off..stack_off + 2].copy_from_slice(&tex_count.to_be_bytes());
        for j in 0..usize::from(tex_count) {
            let h = stack_off + 4 + j * TxstTexture::HEADER_SIZE;
            data[h..h + 4].copy_from_slice(&(tex_data_off as u32).to_be_bytes());
            data[h + 4..h + 8].copy_from_slice(&payload_len.to_be_bytes());
            data[h + 8..h + 10].copy_from_slice(&TxstFormat::Raw8.to_raw().to_be_bytes());
            data[h + 12..h + 14].copy_from_slice(&16u16.to_be_bytes());
            data[h + 14..h + 16].copy_from_slice(&16u16.to_be_bytes());
        }

        let err = TxstTag::from_bytes(&data).expect_err("aliased txst must be rejected");
        assert!(err.to_string().contains("exceed cap"), "{err}");
    }

    #[test]
    fn txst_rejects_oversized_dimensions_and_decodes_luma() {
        let oversized = TxstTexture {
            format: TxstFormat::Raw8,
            flags: 0,
            width: TxstTexture::MAX_DIMENSION + 1,
            height: 4,
            metadata: [0; 3],
            data: Vec::new(),
        };
        assert!(oversized.decode_rgba().is_err());
        assert!(oversized.decode_luma().is_err());

        let raw8 = TxstTexture {
            format: TxstFormat::Raw8,
            flags: 0,
            width: 2,
            height: 2,
            metadata: [0; 3],
            data: vec![10, 20, 30, 40],
        };
        assert_eq!(raw8.decode_luma().expect("raw8 luma"), vec![10, 20, 30, 40]);

        let rgb = TxstTexture {
            format: TxstFormat::RawRgb24,
            flags: 0,
            width: 2,
            height: 1,
            metadata: [0; 3],
            data: vec![11, 22, 33, 44, 55, 66],
        };
        assert_eq!(rgb.decode_luma().expect("rgb luma"), vec![11, 44]);
    }

    #[test]
    fn update_terrain_txst_tiles_validates_and_preserves_masks() {
        let mut rgba = vec![80u8; 256 * 256 * 4];
        for px in rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        let mut txst = slice_colormap_to_txst(&rgba, 256, 256, 1, 1, 90).expect("slice 1x1");
        let mask = TxstTexture {
            format: TxstFormat::Raw8,
            flags: 0x0102,
            width: 4,
            height: 4,
            metadata: [1, 2, 3],
            data: vec![0xaa; 16],
        };
        txst.stacks[1].flags = 0x55;
        txst.stacks[1].textures.push(mask.clone());
        let orig_untouched = txst.stacks[0].clone();

        for yy in 0..M3_TERRAIN_TILE_SIZE {
            for xx in 0..M3_TERRAIN_TILE_SIZE {
                let off = (yy * 256 + xx) * 4;
                rgba[off..off + 4].copy_from_slice(&[240, 20, 20, 255]);
            }
        }
        update_terrain_txst_tiles(&mut txst, 1, 1, &rgba, &[(0, 0)], 92).expect("update (0,0)");
        assert_eq!(txst.stacks[0], orig_untouched);
        assert_eq!(txst.stacks[1].flags, 0x55);
        assert_eq!(txst.stacks[1].textures[1], mask);

        let dec = txst.stacks[1].textures[0]
            .decode_rgba()
            .expect("decode updated base");
        assert!(dec[0] > 200 && dec[1] < 50 && dec[2] < 50);

        assert!(update_terrain_txst_tiles(&mut txst, 1, 1, &rgba, &[(2, 0)], 92).is_err());
        assert!(update_terrain_txst_tiles(&mut txst, 1, 1, &rgba[..16], &[(0, 0)], 92).is_err());
    }

    #[test]
    fn update_terrain_txst_tiles_preserves_non_128_tile_dimensions_and_rejects_mixed() {
        for tile_dim in [64usize, 256usize] {
            let tile_rgb = vec![40u8; tile_dim * tile_dim * 3];
            let base =
                TxstTexture::encode_jpeg_rgb(tile_dim as u16, tile_dim as u16, &tile_rgb, 90)
                    .expect("encode uniform tile");
            let mut txst = TxstTag {
                stacks: (0..4)
                    .map(|_| TxstStack {
                        flags: 0,
                        textures: vec![base.clone()],
                    })
                    .collect(),
            };
            assert_eq!(
                terrain_txst_tile_dims(&txst, 1, 1).expect("infer tile dims"),
                (tile_dim, tile_dim)
            );

            let full_w = tile_dim * 2;
            let full_h = tile_dim * 2;
            let mut rgba = vec![40u8; full_w * full_h * 4];
            for px in rgba.as_chunks_mut::<4>().0 {
                px[3] = 255;
            }
            for yy in 0..tile_dim {
                for xx in 0..tile_dim {
                    let off = (yy * full_w + xx) * 4;
                    rgba[off..off + 4].copy_from_slice(&[20, 220, 40, 255]);
                }
            }

            update_terrain_txst_tiles(&mut txst, 1, 1, &rgba, &[(0, 0)], 92)
                .expect("update non-128 tile");
            for stack in &txst.stacks {
                let tex = stack.textures.first().expect("base texture");
                assert_eq!(usize::from(tex.width), tile_dim);
                assert_eq!(usize::from(tex.height), tile_dim);
            }
            let updated_dec = txst.stacks[1].textures[0]
                .decode_rgba()
                .expect("decode updated non-128 tile");
            assert_eq!(updated_dec.len(), tile_dim * tile_dim * 4);
            assert!(updated_dec[0] < 60 && updated_dec[1] > 180 && updated_dec[2] < 80);

            let mismatched = TxstTexture::encode_jpeg_rgb(32, 32, &vec![10u8; 32 * 32 * 3], 90)
                .expect("encode mismatched tile");
            txst.stacks[2].textures[0] = mismatched;
            let err = update_terrain_txst_tiles(&mut txst, 1, 1, &rgba, &[(0, 0)], 92)
                .expect_err("mixed tile dimensions must error");
            assert!(err.to_string().contains("do not match"), "{err}");
        }
    }

    #[test]
    fn validate_structure_and_stack_count_matches_from_bytes() {
        let valid = TxstTag {
            stacks: (0..4)
                .map(|i| TxstStack {
                    flags: i,
                    textures: vec![TxstTexture {
                        format: TxstFormat::Raw8,
                        flags: 0,
                        width: 4,
                        height: 4,
                        metadata: [0; 3],
                        data: vec![i as u8; 16],
                    }],
                })
                .collect(),
        };
        let bytes = valid.to_bytes().expect("serialize txst");
        assert_eq!(
            TxstTag::validate_structure_and_stack_count(&bytes).expect("valid count"),
            4
        );

        assert!(TxstTag::validate_structure_and_stack_count(&bytes[..2]).is_err());
        assert!(TxstTag::validate_structure_and_stack_count(&bytes[..bytes.len() - 4]).is_err());

        let mut bad_tex = bytes.clone();
        let stack0_off = u32::from_be_bytes(bad_tex[4..8].try_into().unwrap()) as usize;
        bad_tex[stack0_off + 8..stack0_off + 12].copy_from_slice(&0x00ff_ffffu32.to_be_bytes());
        assert!(TxstTag::validate_structure_and_stack_count(&bad_tex).is_err());
        assert!(TxstTag::from_bytes(&bad_tex).is_err());
    }
}
