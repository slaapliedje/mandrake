use std::collections::HashMap;

use mandrake_common::FourCC;
use mandrake_tag::TagArchive;
use mandrake_tag::m3::{SkmdTag, TxstFormat, TxstTag};

use crate::model::M3ModelRenderer;

pub const TXST_LAYER_TYPE_MASK: u16 = 0xff00;
pub const TXST_LAYER_SELF_ILLUM: u16 = 0x0500;
pub const TXST_LAYER_ENVMAP_GLOSS: u16 = 0x0600;

const MESH_ENVMAP_TXST_OFFSET: usize = 0x208;
const DEFAULT_ENVMAP_TXST: FourCC = FourCC(*b"chro");

pub fn tag_data(archive: &TagArchive, group: &[u8; 4], id: FourCC) -> Option<Vec<u8>> {
    let entry = archive.find_tag_by_id(FourCC::new(*group), id)?;
    archive.get_tag_data(entry).ok()
}

pub fn apply_m3_team_colors_modulate(
    txst: &TxstTag,
    primary: Option<[u8; 3]>,
    secondary: Option<[u8; 3]>,
    rgba: &mut [u8],
    width: u32,
    height: u32,
) {
    let Some(stack) = txst.stacks.first() else {
        return;
    };
    let Some(byte_len) = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
    else {
        return;
    };
    if rgba.len() < byte_len {
        return;
    }
    for (flag, color_opt) in [(0x0300u16, primary), (0x0301u16, secondary)] {
        let Some(team_rgb) = color_opt else {
            continue;
        };
        let Some(mask_tex) = stack.textures.iter().find(|t| t.flags == flag) else {
            continue;
        };
        if u32::from(mask_tex.width) != width || u32::from(mask_tex.height) != height {
            continue;
        }
        let Ok(mask_rgba) = mask_tex.decode_rgba() else {
            continue;
        };
        if mask_rgba.len() < byte_len {
            continue;
        }
        let tr = f32::from(team_rgb[0]);
        let tg = f32::from(team_rgb[1]);
        let tb = f32::from(team_rgb[2]);
        for (px, mpx) in rgba[..byte_len]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(mask_rgba[..byte_len].as_chunks::<4>().0)
        {
            let m = f32::from(mpx[0]) / 255.0;
            if m <= 0.01 {
                continue;
            }
            let shade = f32::from(px[1]) / 255.0;
            let nr = (tr * shade).min(255.0);
            let ng = (tg * shade).min(255.0);
            let nb = (tb * shade).min(255.0);
            px[0] = (f32::from(px[0]) * (1.0 - m) + nr * m).round() as u8;
            px[1] = (f32::from(px[1]) * (1.0 - m) + ng * m).round() as u8;
            px[2] = (f32::from(px[2]) * (1.0 - m) + nb * m).round() as u8;
        }
    }
}

pub fn decode_txst_part_rgba_from_tag(
    txst: &TxstTag,
    primary_color: Option<[u8; 3]>,
    secondary_color: Option<[u8; 3]>,
) -> Option<(u32, u32, Vec<u8>)> {
    let tex = txst.stacks.first()?.textures.first()?;
    let mut rgba = tex.decode_rgba().ok()?;
    let w = u32::from(tex.width);
    let h = u32::from(tex.height);
    if primary_color.is_some() || secondary_color.is_some() {
        apply_m3_team_colors_modulate(txst, primary_color, secondary_color, &mut rgba, w, h);
    }
    Some((w, h, rgba))
}

pub fn decode_txst_part_rgba(
    archive: &TagArchive,
    id: FourCC,
    primary_color: Option<[u8; 3]>,
    secondary_color: Option<[u8; 3]>,
) -> Option<(u32, u32, Vec<u8>)> {
    let data = tag_data(archive, b"txst", id)?;
    let txst = TxstTag::from_bytes(&data).ok()?;
    decode_txst_part_rgba_from_tag(&txst, primary_color, secondary_color)
}

pub fn decode_txst_sprite_rgba_at(
    archive: &TagArchive,
    id: FourCC,
    stack_index: usize,
    texture_index: usize,
) -> Option<(u32, u32, Vec<u8>)> {
    let data = tag_data(archive, b"txst", id)?;
    let txst = TxstTag::from_bytes(&data).ok()?;
    let stack = txst
        .stacks
        .get(stack_index)
        .or_else(|| txst.stacks.first())?;
    let tex = stack
        .textures
        .get(texture_index)
        .or_else(|| stack.textures.first())?;
    let mut rgba = tex.decode_rgba().ok()?;
    if matches!(tex.format, TxstFormat::JpegRgb | TxstFormat::RawRgb24) {
        for px in rgba.as_chunks_mut::<4>().0 {
            let max_c = px[0].max(px[1]).max(px[2]);
            px[3] = if max_c < 16 {
                0
            } else {
                max_c.saturating_mul(2)
            };
        }
    }
    Some((u32::from(tex.width), u32::from(tex.height), rgba))
}

pub fn decode_txst_m3_spri_rgba_at(
    archive: &TagArchive,
    id: FourCC,
    stack_index: usize,
    texture_index: usize,
) -> Option<(u32, u32, Vec<u8>)> {
    let data = tag_data(archive, b"txst", id)?;
    let txst = TxstTag::from_bytes(&data).ok()?;
    let stack = txst
        .stacks
        .get(stack_index)
        .or_else(|| txst.stacks.first())?;
    let tex = stack
        .textures
        .get(texture_index)
        .or_else(|| stack.textures.first())?;
    let mut rgba = tex.decode_rgba().ok()?;
    if matches!(tex.format, TxstFormat::JpegRgb | TxstFormat::RawRgb24) {
        for px in rgba.as_chunks_mut::<4>().0 {
            px[3] = 0;
        }
    }
    Some((u32::from(tex.width), u32::from(tex.height), rgba))
}

pub fn decode_txst_material_mask_from_tag(txst: &TxstTag) -> Option<(u32, u32, Vec<u8>)> {
    let stack = txst.stacks.first()?;
    let glow_tex = stack
        .textures
        .iter()
        .find(|t| (t.flags & TXST_LAYER_TYPE_MASK) == TXST_LAYER_SELF_ILLUM);
    let gloss_tex = stack
        .textures
        .iter()
        .find(|t| (t.flags & TXST_LAYER_TYPE_MASK) == TXST_LAYER_ENVMAP_GLOSS);
    if glow_tex.is_none() && gloss_tex.is_none() {
        return None;
    }

    let glow = glow_tex.and_then(|t| {
        t.decode_luma()
            .ok()
            .map(|l| (u32::from(t.width), u32::from(t.height), l))
    });
    let gloss = gloss_tex.and_then(|t| {
        t.decode_luma()
            .ok()
            .map(|l| (u32::from(t.width), u32::from(t.height), l))
    });

    let (w, h) = match (&glow, &gloss) {
        (Some((gw, gh, _)), Some((sw, sh, _))) => ((*gw).max(*sw), (*gh).max(*sh)),
        (Some((gw, gh, _)), None) => (*gw, *gh),
        (None, Some((sw, sh, _))) => (*sw, *sh),
        (None, None) => return None,
    };
    if w == 0 || h == 0 {
        return None;
    }

    let sample = |layer: &Option<(u32, u32, Vec<u8>)>, x: u32, y: u32| -> u8 {
        let Some((lw, lh, data)) = layer else {
            return 0;
        };
        if *lw == 0 || *lh == 0 {
            return 0;
        }
        let sx = if *lw == w { x } else { (x * *lw) / w };
        let sy = if *lh == h { y } else { (y * *lh) / h };
        data.get((sy * *lw + sx) as usize).copied().unwrap_or(0)
    };

    let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) as usize) * 4;
            rgba[idx] = sample(&glow, x, y);
            rgba[idx + 1] = sample(&gloss, x, y);
            rgba[idx + 2] = 0;
            rgba[idx + 3] = 255;
        }
    }
    Some((w, h, rgba))
}

pub fn load_m3_mesh_envmap_rgba(
    archive: &TagArchive,
    mesh_id: FourCC,
) -> Option<(u32, u32, Vec<u8>)> {
    let mesh_env_id = tag_data(archive, b"mesh", mesh_id).and_then(|raw| {
        let bytes: [u8; 4] = raw
            .get(MESH_ENVMAP_TXST_OFFSET..MESH_ENVMAP_TXST_OFFSET + 4)?
            .try_into()
            .ok()?;
        if bytes == [0xff; 4] || bytes == [0; 4] {
            None
        } else {
            Some(FourCC(bytes))
        }
    });
    let decode = |id: FourCC| -> Option<(u32, u32, Vec<u8>)> {
        let data = tag_data(archive, b"txst", id)?;
        let txst = TxstTag::from_bytes(&data).ok()?;
        let tex = txst.stacks.first()?.textures.first()?;
        let rgba = tex.decode_rgba().ok()?;
        Some((u32::from(tex.width), u32::from(tex.height), rgba))
    };
    mesh_env_id
        .and_then(decode)
        .or_else(|| decode(DEFAULT_ENVMAP_TXST))
}

pub type TxstBindGroupKey = (FourCC, Option<[u8; 3]>, Option<[u8; 3]>);

pub struct DecodedTxstPart {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub material_mask: Option<(u32, u32, Vec<u8>)>,
}

pub fn decode_txst_material_mask(archive: &TagArchive, id: FourCC) -> Option<(u32, u32, Vec<u8>)> {
    let data = tag_data(archive, b"txst", id)?;
    let txst = TxstTag::from_bytes(&data).ok()?;
    decode_txst_material_mask_from_tag(&txst)
}

pub fn decode_txst_part_with_mask_from_bytes(
    bytes: &[u8],
    primary_color: Option<[u8; 3]>,
    secondary_color: Option<[u8; 3]>,
) -> Option<DecodedTxstPart> {
    let txst = TxstTag::from_bytes(bytes).ok()?;
    let (width, height, rgba) =
        decode_txst_part_rgba_from_tag(&txst, primary_color, secondary_color)?;
    let material_mask = decode_txst_material_mask_from_tag(&txst);
    Some(DecodedTxstPart {
        width,
        height,
        rgba,
        material_mask,
    })
}

pub fn decode_txst_part_with_mask(
    archive: &TagArchive,
    txst_id: FourCC,
    primary_color: Option<[u8; 3]>,
    secondary_color: Option<[u8; 3]>,
) -> Option<DecodedTxstPart> {
    let data = tag_data(archive, b"txst", txst_id)?;
    decode_txst_part_with_mask_from_bytes(&data, primary_color, secondary_color)
}

#[derive(Default)]
pub struct TxstBindGroupCache {
    txst_color_flags: HashMap<FourCC, (bool, bool)>,
    skmd_color_flags: HashMap<FourCC, (bool, bool)>,
    entries: HashMap<TxstBindGroupKey, Option<(wgpu::BindGroup, bool)>>,
    in_flight: std::collections::HashSet<TxstBindGroupKey>,
    in_flight_cutout: Option<(wgpu::BindGroup, bool)>,
    warned_missing_txst: std::collections::HashSet<FourCC>,
    warned_none_txst: bool,
}

impl TxstBindGroupCache {
    pub fn txst_color_mask_flags(&mut self, archive: &TagArchive, id: FourCC) -> (bool, bool) {
        *self.txst_color_flags.entry(id).or_insert_with(|| {
            let Some(data) = tag_data(archive, b"txst", id) else {
                return (false, false);
            };
            let Ok(txst) = TxstTag::from_bytes(&data) else {
                return (false, false);
            };
            let Some(stack) = txst.stacks.first() else {
                return (false, false);
            };
            let has_primary = stack.textures.iter().any(|t| t.flags == 0x0300);
            let has_secondary = stack.textures.iter().any(|t| t.flags == 0x0301);
            (has_primary, has_secondary)
        })
    }

    pub fn skmd_color_mask_flags(&mut self, archive: &TagArchive, skmd_id: FourCC) -> (bool, bool) {
        if let Some(&flags) = self.skmd_color_flags.get(&skmd_id) {
            return flags;
        }
        let mut has_primary = false;
        let mut has_secondary = false;
        if let Some(raw) = tag_data(archive, b"skmd", skmd_id)
            && let Ok(skmd) = SkmdTag::from_bytes(&raw)
        {
            for part in &skmd.parts {
                if let Some(txst_id) = part.texture_stack {
                    let (p, s) = self.txst_color_mask_flags(archive, txst_id);
                    has_primary |= p;
                    has_secondary |= s;
                    if has_primary && has_secondary {
                        break;
                    }
                }
            }
        }
        self.skmd_color_flags
            .insert(skmd_id, (has_primary, has_secondary));
        (has_primary, has_secondary)
    }

    pub fn canonical_colors(
        &mut self,
        archive: &TagArchive,
        skmd_id: FourCC,
        primary_color: Option<[u8; 3]>,
        secondary_color: Option<[u8; 3]>,
    ) -> (Option<[u8; 3]>, Option<[u8; 3]>) {
        if primary_color.is_none() && secondary_color.is_none() {
            return (None, None);
        }
        let (has_p, has_s) = self.skmd_color_mask_flags(archive, skmd_id);
        (
            if has_p { primary_color } else { None },
            if has_s { secondary_color } else { None },
        )
    }

    pub fn canonical_txst_key(
        &mut self,
        archive: &TagArchive,
        id: FourCC,
        primary_color: Option<[u8; 3]>,
        secondary_color: Option<[u8; 3]>,
    ) -> TxstBindGroupKey {
        let (has_p, has_s) = if primary_color.is_some() || secondary_color.is_some() {
            self.txst_color_mask_flags(archive, id)
        } else {
            (false, false)
        };
        (
            id,
            if has_p { primary_color } else { None },
            if has_s { secondary_color } else { None },
        )
    }

    pub fn contains_key(&self, key: &TxstBindGroupKey) -> bool {
        self.entries.contains_key(key)
    }

    pub fn mark_in_flight(&mut self, key: TxstBindGroupKey) -> bool {
        if self.entries.contains_key(&key) {
            return false;
        }
        self.in_flight.insert(key)
    }

    pub fn is_in_flight(&self, key: &TxstBindGroupKey) -> bool {
        self.in_flight.contains(key)
    }

    pub fn get(&self, key: &TxstBindGroupKey) -> Option<&(wgpu::BindGroup, bool)> {
        self.entries.get(key).and_then(Option::as_ref)
    }

    pub fn insert_decoded(
        &mut self,
        key: TxstBindGroupKey,
        decoded: Option<DecodedTxstPart>,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &M3ModelRenderer,
    ) -> usize {
        self.in_flight.remove(&key);
        if self.entries.contains_key(&key) {
            return 0;
        }
        if decoded.is_none() && self.warned_missing_txst.insert(key.0) {
            mandrake_render::tracing::warn!(
                txst = %key.0,
                "skipping Myth III skmd part with missing or unreadable txst"
            );
        }
        let mut uploaded_bytes = 0usize;
        let loaded = decoded.map(|part| {
            uploaded_bytes = part.rgba.len()
                + part
                    .material_mask
                    .as_ref()
                    .map_or(0, |(_, _, mrgba)| mrgba.len());
            let mask_ref = part
                .material_mask
                .as_ref()
                .map(|(mw, mh, mrgba)| (*mw, *mh, mrgba.as_slice()));
            renderer.create_texture_bind_group_with_mask_and_alpha(
                device,
                queue,
                part.width,
                part.height,
                &part.rgba,
                mask_ref,
            )
        });
        self.entries.insert(key, loaded);
        uploaded_bytes
    }

    #[allow(clippy::too_many_arguments)]
    pub fn get_or_load(
        &mut self,
        archive: &TagArchive,
        txst_id: Option<FourCC>,
        primary_color: Option<[u8; 3]>,
        secondary_color: Option<[u8; 3]>,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &M3ModelRenderer,
    ) -> Option<(wgpu::BindGroup, bool)> {
        let Some(id) = txst_id else {
            if !self.warned_none_txst {
                self.warned_none_txst = true;
                mandrake_render::tracing::warn!(
                    "skipping untextured Myth III skmd part with no txst reference"
                );
            }
            return None;
        };
        let key = self.canonical_txst_key(archive, id, primary_color, secondary_color);
        if let Some(cached) = self.entries.get(&key) {
            return cached.clone();
        }
        if self.in_flight.contains(&key) {
            return Some(
                self.in_flight_cutout
                    .get_or_insert_with(|| {
                        renderer.create_texture_bind_group_with_mask_and_alpha(
                            device,
                            queue,
                            1,
                            1,
                            &[0, 0, 0, 0],
                            None,
                        )
                    })
                    .clone(),
            );
        }
        let decoded = decode_txst_part_with_mask(archive, id, key.1, key.2);
        self.insert_decoded(key, decoded, device, queue, renderer);
        self.entries.get(&key).and_then(Option::as_ref).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_tag::tfl::gor::GorTagHeader;

    #[test]
    fn in_flight_txst_skips_sync_decode_until_insert_decoded_completes() {
        fn block_on<F: core::future::Future>(f: F) -> F::Output {
            let mut f = core::pin::pin!(f);
            let mut cx = core::task::Context::from_waker(core::task::Waker::noop());
            loop {
                if let core::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                    return v;
                }
                std::thread::yield_now();
            }
        }
        let instance = wgpu::Instance::default();
        let Ok(adapter) =
            block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
        else {
            return;
        };
        let Ok((device, queue)) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: adapter.limits(),
            ..Default::default()
        })) else {
            return;
        };
        let config = mandrake_render::RenderPipelineConfig {
            width: 32,
            height: 32,
            target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };
        let terrain = mandrake_render::TerrainRenderer::new(&device, &queue, &config);
        let renderer =
            M3ModelRenderer::new(&device, &queue, &terrain.uniform_bind_group_layout, &config);

        let txst_id = FourCC::new(*b"txif");
        let archive = TagArchive::from_tfl_tags(
            "test",
            vec![(
                GorTagHeader {
                    name: "txif".into(),
                    name_bytes: [0; 32],
                    group: FourCC::new(*b"txst"),
                    id: txst_id,
                    reserved: 0,
                    version: 1,
                    unknown_2c: 0,
                    flags: 0,
                    offset: 0,
                    size: 4,
                    user_data: 0,
                },
                vec![0; 4],
            )],
        );
        let key: TxstBindGroupKey = (txst_id, None, None);
        let mut cache = TxstBindGroupCache::default();
        assert!(cache.mark_in_flight(key));
        assert!(cache.is_in_flight(&key));

        let (_in_flight_bg, in_flight_alpha) = cache
            .get_or_load(
                &archive,
                Some(txst_id),
                None,
                None,
                &device,
                &queue,
                &renderer,
            )
            .expect("in-flight key binds transparent cutout until streaming completes");
        assert!(in_flight_alpha);
        assert!(
            !cache.contains_key(&key),
            "in-flight key must not synchronously decode or cache None"
        );
        assert!(cache.is_in_flight(&key));

        let uploaded = cache.insert_decoded(
            key,
            Some(DecodedTxstPart {
                width: 1,
                height: 1,
                rgba: vec![255, 0, 0, 0],
                material_mask: None,
            }),
            &device,
            &queue,
            &renderer,
        );
        assert_eq!(uploaded, 4);
        assert!(!cache.is_in_flight(&key));
        assert!(cache.contains_key(&key));
        let (_ready_bg, ready_alpha) = cache
            .get_or_load(
                &archive,
                Some(txst_id),
                None,
                None,
                &device,
                &queue,
                &renderer,
            )
            .expect("decoded txst resolves bind group");
        assert!(ready_alpha);
    }

    #[test]
    fn missing_or_corrupt_txst_returns_none_and_caches_failure() {
        fn block_on<F: core::future::Future>(f: F) -> F::Output {
            let mut f = core::pin::pin!(f);
            let mut cx = core::task::Context::from_waker(core::task::Waker::noop());
            loop {
                if let core::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                    return v;
                }
                std::thread::yield_now();
            }
        }
        let instance = wgpu::Instance::default();
        let Ok(adapter) =
            block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
        else {
            return;
        };
        let Ok((device, queue)) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: adapter.limits(),
            ..Default::default()
        })) else {
            return;
        };
        let config = mandrake_render::RenderPipelineConfig {
            width: 32,
            height: 32,
            target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };
        let terrain = mandrake_render::TerrainRenderer::new(&device, &queue, &config);
        let renderer =
            M3ModelRenderer::new(&device, &queue, &terrain.uniform_bind_group_layout, &config);

        let corrupt_id = FourCC::new(*b"badx");
        let missing_id = FourCC::new(*b"miss");
        let valid_id = FourCC::new(*b"good");
        let valid_bytes = TxstTag {
            stacks: vec![mandrake_tag::m3::TxstStack {
                flags: 0,
                textures: vec![mandrake_tag::m3::TxstTexture {
                    format: TxstFormat::RawRgba32,
                    flags: 0,
                    width: 2,
                    height: 2,
                    metadata: [0; 3],
                    data: vec![
                        180, 90, 40, 255, 180, 90, 40, 255, 180, 90, 40, 255, 180, 90, 40, 255,
                    ],
                }],
            }],
        }
        .to_bytes()
        .expect("serialize valid txst");
        let make_hdr = |id: FourCC, size: u32| GorTagHeader {
            name: id.as_str().into(),
            name_bytes: [0; 32],
            group: FourCC::new(*b"txst"),
            id,
            reserved: 0,
            version: 1,
            unknown_2c: 0,
            flags: 0,
            offset: 0,
            size,
            user_data: 0,
        };
        let archive = TagArchive::from_tfl_tags(
            "test",
            vec![
                (make_hdr(corrupt_id, 4), vec![0xff; 4]),
                (make_hdr(valid_id, valid_bytes.len() as u32), valid_bytes),
            ],
        );

        let mut cache = TxstBindGroupCache::default();
        assert!(
            cache
                .get_or_load(&archive, None, None, None, &device, &queue, &renderer)
                .is_none()
        );
        assert!(
            cache
                .get_or_load(
                    &archive,
                    Some(missing_id),
                    None,
                    None,
                    &device,
                    &queue,
                    &renderer,
                )
                .is_none()
        );
        assert!(cache.contains_key(&(missing_id, None, None)));
        assert!(
            cache
                .get_or_load(
                    &archive,
                    Some(corrupt_id),
                    None,
                    None,
                    &device,
                    &queue,
                    &renderer,
                )
                .is_none()
        );
        assert!(cache.contains_key(&(corrupt_id, None, None)));

        let (_bg, alpha_tested) = cache
            .get_or_load(
                &archive,
                Some(valid_id),
                None,
                None,
                &device,
                &queue,
                &renderer,
            )
            .expect("valid txst loads");
        assert!(!alpha_tested);
    }
}
