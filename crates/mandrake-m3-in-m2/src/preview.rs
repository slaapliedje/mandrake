use mandrake_common::FourCC;
use mandrake_tag::{CollectionTag, TagArchive};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedRgbaImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub fn decode_dot256_rgba(raw: &[u8]) -> Option<DecodedRgbaImage> {
    let coll = CollectionTag::from_bytes(raw).ok()?;
    let frame = (0..coll.frame_count())
        .filter_map(|i| coll.frame(i))
        .find(|f| f.width > 0 && f.height > 0)?;
    let rgba = if !frame.wide_pixels.is_empty() {
        frame.to_rgba_wide(coll.palette())
    } else {
        frame.to_rgba(coll.palette())
    };
    Some(DecodedRgbaImage {
        width: u32::from(frame.width),
        height: u32::from(frame.height),
        rgba,
    })
}

pub fn decode_dot256_tag(archive: &TagArchive, id: FourCC) -> Option<DecodedRgbaImage> {
    let entry = archive.find_tag_by_id(FourCC(*b".256"), id)?;
    let raw = archive.get_tag_data(entry).ok()?;
    decode_dot256_rgba(&raw)
}

pub fn decode_map_preview_rgba(
    archive: &TagArchive,
    level_picture_256: Option<FourCC>,
    pregame_art: Option<FourCC>,
    overhead_map_tag: Option<FourCC>,
) -> Option<DecodedRgbaImage> {
    for candidate in [level_picture_256, pregame_art, overhead_map_tag]
        .into_iter()
        .flatten()
    {
        if let Some(img) = decode_dot256_tag(archive, candidate) {
            return Some(img);
        }
    }
    None
}

pub fn box_downsample_rgba(
    src: &DecodedRgbaImage,
    max_width: u32,
    max_height: u32,
) -> DecodedRgbaImage {
    if src.width == 0
        || src.height == 0
        || max_width == 0
        || max_height == 0
        || (src.width <= max_width && src.height <= max_height)
    {
        return src.clone();
    }

    let scale_w = max_width as f64 / src.width as f64;
    let scale_h = max_height as f64 / src.height as f64;
    let scale = scale_w.min(scale_h);
    let dst_w = ((src.width as f64 * scale).round() as u32).clamp(1, max_width);
    let dst_h = ((src.height as f64 * scale).round() as u32).clamp(1, max_height);

    let mut out = vec![0u8; (dst_w * dst_h * 4) as usize];
    for y in 0..dst_h {
        let sy0 = (u64::from(y) * u64::from(src.height) / u64::from(dst_h)) as u32;
        let sy1 = ((u64::from(y + 1) * u64::from(src.height) / u64::from(dst_h)) as u32)
            .max(sy0 + 1)
            .min(src.height);
        for x in 0..dst_w {
            let sx0 = (u64::from(x) * u64::from(src.width) / u64::from(dst_w)) as u32;
            let sx1 = ((u64::from(x + 1) * u64::from(src.width) / u64::from(dst_w)) as u32)
                .max(sx0 + 1)
                .min(src.width);
            let mut sums = [0u32; 4];
            let mut count = 0u32;
            for sy in sy0..sy1 {
                for sx in sx0..sx1 {
                    let off = ((sy * src.width + sx) * 4) as usize;
                    if off + 4 <= src.rgba.len() {
                        for c in 0..4 {
                            sums[c] += u32::from(src.rgba[off + c]);
                        }
                        count += 1;
                    }
                }
            }
            let dst = ((y * dst_w + x) * 4) as usize;
            let denom = count.max(1);
            for c in 0..4 {
                out[dst + c] = (sums[c] / denom) as u8;
            }
        }
    }

    DecodedRgbaImage {
        width: dst_w,
        height: dst_h,
        rgba: out,
    }
}
