use jpeg_encoder::{ColorType, Encoder};
use mandrake_common::M2Error;
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

pub const MAX_JPEG_DIMENSION: usize = 4096;

fn base_decoder_options() -> DecoderOptions {
    DecoderOptions::default()
        .set_max_width(MAX_JPEG_DIMENSION)
        .set_max_height(MAX_JPEG_DIMENSION)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedJpeg {
    pub width: u16,
    pub height: u16,
    pub pixels: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3JpegTag {
    pub raw_jfif: Vec<u8>,
}

impl M3JpegTag {
    pub fn from_bytes(data: &[u8]) -> Result<Self, M2Error> {
        if data.len() < 4 || data[0] != 0xff || data[1] != 0xd8 {
            return Err(M2Error::TagParse(format!(
                "jpeg tag missing SOI marker (len={})",
                data.len()
            )));
        }
        Ok(Self {
            raw_jfif: data.to_vec(),
        })
    }

    pub fn dimensions(&self) -> Result<(u16, u16), M2Error> {
        let mut decoder = JpegDecoder::new_with_options(
            ZCursor::new(self.raw_jfif.as_slice()),
            base_decoder_options(),
        );
        decoder
            .decode_headers()
            .map_err(|e| M2Error::TagParse(format!("jpeg header decode failed: {e}")))?;
        let (w, h) = decoder
            .dimensions()
            .ok_or_else(|| M2Error::TagParse("jpeg missing dimensions".to_string()))?;
        let width = u16::try_from(w)
            .map_err(|_| M2Error::TagParse(format!("jpeg width {w} exceeds u16")))?;
        let height = u16::try_from(h)
            .map_err(|_| M2Error::TagParse(format!("jpeg height {h} exceeds u16")))?;
        Ok((width, height))
    }

    pub fn decode_rgba(&self) -> Result<DecodedJpeg, M2Error> {
        decode_jfif_rgba(&self.raw_jfif)
    }

    pub fn decode_rgb(&self) -> Result<DecodedJpeg, M2Error> {
        decode_jfif_rgb(&self.raw_jfif)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        self.raw_jfif.clone()
    }

    pub fn encode_rgb(width: u16, height: u16, rgb: &[u8], quality: u8) -> Result<Self, M2Error> {
        Ok(Self {
            raw_jfif: encode_jfif_rgb(width, height, rgb, quality)?,
        })
    }

    pub fn encode_luma(width: u16, height: u16, luma: &[u8], quality: u8) -> Result<Self, M2Error> {
        Ok(Self {
            raw_jfif: encode_jfif_luma(width, height, luma, quality)?,
        })
    }
}

fn encode_with_colortype(
    width: u16,
    height: u16,
    pixels: &[u8],
    channels: usize,
    color_type: ColorType,
    quality: u8,
) -> Result<Vec<u8>, M2Error> {
    if width == 0
        || height == 0
        || usize::from(width) > MAX_JPEG_DIMENSION
        || usize::from(height) > MAX_JPEG_DIMENSION
    {
        return Err(M2Error::TagParse(format!(
            "jpeg encode dimensions {}x{} out of range 1..={}",
            width, height, MAX_JPEG_DIMENSION
        )));
    }
    let expected = usize::from(width)
        .checked_mul(usize::from(height))
        .and_then(|n| n.checked_mul(channels))
        .ok_or_else(|| M2Error::TagParse("jpeg encode byte size overflow".to_string()))?;
    if pixels.len() != expected {
        return Err(M2Error::TagParse(format!(
            "jpeg encode buffer length {} != expected {expected} ({width}x{height}x{channels})",
            pixels.len()
        )));
    }
    let mut out = Vec::new();
    let encoder = Encoder::new(&mut out, quality.clamp(1, 100));
    encoder
        .encode(pixels, width, height, color_type)
        .map_err(|e| M2Error::TagParse(format!("jpeg encode failed: {e}")))?;
    Ok(out)
}

pub fn encode_jfif_rgb(
    width: u16,
    height: u16,
    rgb: &[u8],
    quality: u8,
) -> Result<Vec<u8>, M2Error> {
    encode_with_colortype(width, height, rgb, 3, ColorType::Rgb, quality)
}

pub fn encode_jfif_luma(
    width: u16,
    height: u16,
    luma: &[u8],
    quality: u8,
) -> Result<Vec<u8>, M2Error> {
    encode_with_colortype(width, height, luma, 1, ColorType::Luma, quality)
}

fn decode_with_colorspace(data: &[u8], colorspace: ColorSpace) -> Result<DecodedJpeg, M2Error> {
    let options = base_decoder_options().jpeg_set_out_colorspace(colorspace);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(data), options);
    let pixels = decoder
        .decode()
        .map_err(|e| M2Error::TagParse(format!("jpeg decode failed: {e}")))?;
    let (w, h) = decoder
        .dimensions()
        .ok_or_else(|| M2Error::TagParse("jpeg missing dimensions".to_string()))?;
    let width =
        u16::try_from(w).map_err(|_| M2Error::TagParse(format!("jpeg width {w} exceeds u16")))?;
    let height =
        u16::try_from(h).map_err(|_| M2Error::TagParse(format!("jpeg height {h} exceeds u16")))?;
    Ok(DecodedJpeg {
        width,
        height,
        pixels,
    })
}

pub fn decode_jfif_rgb(data: &[u8]) -> Result<DecodedJpeg, M2Error> {
    decode_with_colorspace(data, ColorSpace::RGB)
}

pub fn decode_jfif_rgba(data: &[u8]) -> Result<DecodedJpeg, M2Error> {
    decode_with_colorspace(data, ColorSpace::RGBA)
}

pub fn decode_jfif_luma(data: &[u8]) -> Result<DecodedJpeg, M2Error> {
    decode_with_colorspace(data, ColorSpace::Luma)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jpeg_rejects_dimensions_above_cap() {
        let mut jfif = vec![
            0xff, 0xd8, // SOI
            0xff, 0xc0, // SOF0
            0x00, 0x0b, // length = 11
            0x08, // 8-bit precision
            0x13, 0x88, // height = 5000
            0x13, 0x88, // width = 5000
            0x01, // 1 component
            0x01, 0x11, 0x00, // component 1
            0xff, 0xd9, // EOI
        ];
        let tag = M3JpegTag::from_bytes(&jfif).expect("SOI valid");
        assert!(tag.dimensions().is_err());
        assert!(tag.decode_rgba().is_err());
        jfif[7..9].copy_from_slice(&1u16.to_be_bytes());
        assert!(M3JpegTag::from_bytes(&jfif).unwrap().dimensions().is_err());
    }
}
