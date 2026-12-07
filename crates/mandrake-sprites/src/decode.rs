//! Sprite decoding: collections to RGBA images and frame tables, team and flag colours, HD
//! substitutes and the unit list a map needs. No GPU: the client uploads the images it builds.

use crate::fasthash::FastMap;
use crate::shadowgen;
use crate::team_colours;
use crate::unit_anim::{FrameVisual, ShadowSprite, UnitSpriteVisual, ViewSprite};
use mandrake_common::FourCC;
use mandrake_tag::collection::{CollectionTag, CorePermutations};
use mandrake_tag::{BoundDetailCollection, DetailCollection, MeshTag, TagArchive};
use mandrake_view::billboard::AtlasFrameRef;
use mandrake_view::{
    billboard::{AtlasFrame, SpriteFrames},
    selection,
};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use tracing::info;

/// Where the monster class sits in a `mons` tag.
pub const MONS_CLASS_OFFSET: usize = 0x1b6;

pub static INTERNATIONAL_SMALL: std::sync::OnceLock<Option<TagArchive>> =
    std::sync::OnceLock::new();

pub fn find_tag_data(
    small_archive: &TagArchive,
    large_archive: Option<&TagArchive>,
    group: [u8; 4],
    id: FourCC,
    large_first: bool,
) -> Option<Vec<u8>> {
    let intl = INTERNATIONAL_SMALL.get().and_then(Option::as_ref);
    let archives = if large_first {
        [large_archive, Some(small_archive), intl]
    } else {
        [Some(small_archive), large_archive, intl]
    };
    archives.into_iter().flatten().find_map(|a| {
        a.find_tag_by_id(FourCC::new(group), id)
            .and_then(|e| a.get_tag_data(e).ok())
    })
}

pub fn collect_velocity_aligned_unit_sequences(
    unit_visuals: &BTreeMap<FourCC, UnitSpriteVisual>,
) -> std::collections::HashSet<(FourCC, u8)> {
    let mut set = std::collections::HashSet::new();
    for (&arch, visual) in unit_visuals {
        for (&seq, flags) in &visual.instance_flags {
            if let Ok(seq_u8) = u8::try_from(seq)
                && flags
                    .iter()
                    .any(|&f| f & mandrake_tag::collection::INSTANCE_FLAG_VELOCITY_ALIGNED != 0)
            {
                set.insert((arch, seq_u8));
            }
        }
    }
    set
}

pub fn sequence_instance_flags(
    coll: &CollectionTag,
    sequence_index: usize,
    seq: &mandrake_tag::CollectionSequence,
) -> Vec<u32> {
    (0..usize::from(seq.num_views))
        .flat_map(|v| (0..usize::from(seq.frames_per_view)).map(move |f| (v, f)))
        .map(|(v, f)| coll.instance_flags(sequence_index, v, f))
        .collect()
}

pub fn atlas_anchor(atlas: &dyn SpriteFrames, index: usize) -> [f32; 2] {
    atlas
        .create_instance_with_world_size(index, [0.0; 3], [1.0; 2], false)
        .map_or([0.0; 2], |i| i.anchor)
}

pub fn frame_flags(flags: &[u32], frames: usize) -> impl Fn(usize, usize) -> u32 + '_ {
    move |view, frame| flags.get(view * frames + frame).copied().unwrap_or(0)
}

pub fn hd_registration_offset(
    bound: &BoundDetailCollection,
    bitmap_idx: usize,
    f: &mandrake_tag::BitmapFrame,
    hd_w: u16,
    hd_h: u16,
) -> (i16, i16) {
    if let Some(bref) = bound.bitmap_ref(bitmap_idx) {
        return bref.hd_registration_point(f.offset_x, f.offset_y, f.width, f.height, hd_w, hd_h);
    }
    let ox = (f64::from(f.offset_x) * f64::from(hd_w) / f64::from(f.width.max(1))).round() as i16;
    let oy = (f64::from(f.offset_y) * f64::from(hd_h) / f64::from(f.height.max(1))).round() as i16;
    (ox, oy)
}

pub fn apply_hd_size_ratios(frames: &mut [FrameVisual], ratios: &BTreeMap<usize, [f32; 2]>) {
    for frame in frames {
        for view in frame.views.iter_mut().flatten() {
            if let Some(&[rx, ry]) = ratios.get(&view.atlas_index) {
                view.world_size[0] *= rx;
                view.world_size[1] *= ry;
            }
        }
    }
}

pub fn find_detail_collection(
    small_archive: &TagArchive,
    large_archive: Option<&TagArchive>,
    hd_sprite_packs: &[Arc<TagArchive>],
    coll_id: FourCC,
    coll: &CollectionTag,
) -> Option<Arc<BoundDetailCollection>> {
    let d256 = FourCC::new(*b"d256");
    let mut candidates = Vec::new();
    for archive in hd_sprite_packs
        .iter()
        .map(Arc::as_ref)
        .chain(std::iter::once(small_archive))
        .chain(large_archive)
    {
        for entry in archive.find_tags_by_subgroup(d256, coll_id) {
            if let Ok(bytes) = archive.get_tag_data(entry)
                && let Ok(detail) = DetailCollection::from_bytes(&bytes)
            {
                candidates.push(detail);
            }
        }
    }
    if candidates.is_empty() {
        return None;
    }
    let c_bytes = find_tag_data(small_archive, large_archive, *b".256", coll_id, true)?;
    BoundDetailCollection::bind_many(&candidates, coll, &c_bytes).map(Arc::new)
}

#[derive(Clone, Debug)]
pub struct ArcSliceKey<T>(Arc<[T]>);

impl<T> PartialEq for ArcSliceKey<T> {
    fn eq(&self, other: &Self) -> bool {
        if self.0.is_empty() && other.0.is_empty() {
            true
        } else {
            Arc::ptr_eq(&self.0, &other.0)
        }
    }
}

impl<T> Eq for ArcSliceKey<T> {}

impl<T> std::hash::Hash for ArcSliceKey<T> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        if self.0.is_empty() {
            0usize.hash(state);
        } else {
            (self.0.as_ptr() as usize).hash(state);
            self.0.len().hash(state);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BitmapPixelKey {
    pub coll_id: FourCC,
    pub pixels: ArcSliceKey<u8>,
    pub wide_pixels: ArcSliceKey<u16>,
    pub width: u16,
    pub height: u16,
    pub flags: u16,
}

impl BitmapPixelKey {
    fn of(coll_id: FourCC, f: &mandrake_tag::BitmapFrame) -> Self {
        Self {
            coll_id,
            pixels: ArcSliceKey(Arc::clone(&f.pixels)),
            wide_pixels: ArcSliceKey(Arc::clone(&f.wide_pixels)),
            width: f.width,
            height: f.height,
            flags: f.flags,
        }
    }
}

pub type PaletteMask = [u64; 4];

pub fn used_palette_mask(f: &mandrake_tag::BitmapFrame) -> PaletteMask {
    let mut mask = [0u64; 4];
    let total = usize::from(f.width) * usize::from(f.height);
    for &px in f.pixels.iter().take(total) {
        if px != 0 {
            mask[usize::from(px >> 6)] |= 1u64 << (px & 63);
        }
    }
    mask
}

pub fn palette_entry(palette: &[[u8; 4]], idx: usize) -> [u8; 4] {
    let b = idx as u8;
    palette.get(idx).copied().unwrap_or([b, b, b, 255])
}

pub fn palette_diff_mask(a: &[[u8; 4]], b: &[[u8; 4]]) -> PaletteMask {
    let mut mask = [0u64; 4];
    for i in 1..256 {
        if palette_entry(a, i) != palette_entry(b, i) {
            mask[i >> 6] |= 1u64 << (i & 63);
        }
    }
    mask
}

pub fn masks_disjoint(a: PaletteMask, b: PaletteMask) -> bool {
    (a[0] & b[0]) | (a[1] & b[1]) | (a[2] & b[2]) | (a[3] & b[3]) == 0
}

pub fn effective_palette_colors(palette: &[[u8; 4]], mask: PaletteMask) -> Box<[[u8; 4]]> {
    let count: usize = mask.iter().map(|w| w.count_ones() as usize).sum();
    let mut colors = Vec::with_capacity(count);
    for (chunk, &word) in mask.iter().enumerate() {
        let mut w = word;
        let base = chunk << 6;
        while w != 0 {
            let bit = w.trailing_zeros() as usize;
            colors.push(palette_entry(palette, base + bit));
            w &= w - 1;
        }
    }
    colors.into_boxed_slice()
}

pub fn scenery_only_core_permutations(
    scenery: &[mandrake_sim::engine_rng::EngineScenery],
    marker_scen_tag: impl Fn(usize) -> Option<FourCC>,
    scenery_core_ids: &BTreeMap<FourCC, FourCC>,
    non_scenery_only_cores: &HashSet<FourCC>,
) -> BTreeMap<FourCC, std::collections::BTreeSet<usize>> {
    if scenery.is_empty() {
        return BTreeMap::new();
    }
    let mut allowed: BTreeMap<FourCC, std::collections::BTreeSet<usize>> = scenery_core_ids
        .values()
        .copied()
        .filter(|core| !non_scenery_only_cores.contains(core))
        .map(|core| (core, std::collections::BTreeSet::new()))
        .collect();
    if allowed.is_empty() {
        return allowed;
    }
    for s in scenery {
        if s.deleted {
            continue;
        }
        let Some(scen_tag) = marker_scen_tag(s.marker) else {
            continue;
        };
        let Some(&core_id) = scenery_core_ids.get(&scen_tag) else {
            continue;
        };
        if let Some(set) = allowed.get_mut(&core_id)
            && let Ok(p) = usize::try_from(s.object.permutation)
        {
            set.insert(p);
        }
    }
    allowed
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteImageKey {
    Indexed {
        pixel: BitmapPixelKey,
        colors: Box<[[u8; 4]]>,
    },
    Wide {
        pixel: BitmapPixelKey,
        palette: Arc<[[u8; 4]]>,
    },
    Hd {
        coll_id: FourCC,
        bitmap: usize,
        palette: Arc<[[u8; 4]]>,
    },
}

// Palettes are hashed as one run of bytes: derived, each colour was a separate length and write.
impl std::hash::Hash for PaletteImageKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        match self {
            Self::Indexed { pixel, colors } => {
                state.write_u8(0);
                pixel.hash(state);
                state.write(colors.as_flattened());
            }
            Self::Wide { pixel, palette } => {
                state.write_u8(1);
                pixel.hash(state);
                state.write(palette.as_flattened());
            }
            Self::Hd {
                coll_id,
                bitmap,
                palette,
            } => {
                state.write_u8(2);
                coll_id.hash(state);
                bitmap.hash(state);
                state.write(palette.as_flattened());
            }
        }
    }
}

#[derive(Default)]
pub struct SpriteAtlasBuilder {
    pub images: Vec<image::RgbaImage>,
    pub frame_refs: Vec<AtlasFrameRef>,
    pub base_pixel_images: FastMap<BitmapPixelKey, usize>,
    pub pixel_used_masks: FastMap<BitmapPixelKey, PaletteMask>,
    pub palette_images: FastMap<PaletteImageKey, usize>,
    pub frame_by_image_offset: FastMap<(usize, i16, i16), usize>,
    pub atlas_of: BTreeMap<(FourCC, usize), usize>,
}

impl SpriteAtlasBuilder {
    fn used_mask_for(
        &mut self,
        pixel_key: &BitmapPixelKey,
        f: &mandrake_tag::BitmapFrame,
    ) -> PaletteMask {
        if let Some(&mask) = self.pixel_used_masks.get(pixel_key) {
            return mask;
        }
        let mask = used_palette_mask(f);
        self.pixel_used_masks.insert(pixel_key.clone(), mask);
        mask
    }

    fn intern_frame(&mut self, image_index: usize, offset_x: i16, offset_y: i16) -> usize {
        if let Some(&frame_idx) = self
            .frame_by_image_offset
            .get(&(image_index, offset_x, offset_y))
        {
            return frame_idx;
        }
        let frame_idx = self.frame_refs.len();
        self.frame_refs.push(AtlasFrameRef {
            image_index,
            offset_x,
            offset_y,
        });
        self.frame_by_image_offset
            .insert((image_index, offset_x, offset_y), frame_idx);
        frame_idx
    }

    pub fn push_unique_frame(&mut self, img: image::RgbaImage, offset: (i16, i16)) -> usize {
        let image_index = self.images.len();
        self.images.push(img);
        let frame_idx = self.frame_refs.len();
        self.frame_refs.push(AtlasFrameRef {
            image_index,
            offset_x: offset.0,
            offset_y: offset.1,
        });
        frame_idx
    }

    fn upload_base(
        &mut self,
        coll_id: FourCC,
        coll: &CollectionTag,
        bitmap_idx: usize,
        f: &mandrake_tag::BitmapFrame,
    ) -> Option<usize> {
        if let Some(&atlas_idx) = self.atlas_of.get(&(coll_id, bitmap_idx)) {
            return Some(atlas_idx);
        }
        let pixel_key = BitmapPixelKey::of(coll_id, f);
        let image_index = match self.base_pixel_images.get(&pixel_key) {
            Some(&img_idx) => img_idx,
            None => {
                let rgba = sprite_texels(f, coll.palette(), &coll.color_table);
                let img = image::RgbaImage::from_raw(
                    f.width.max(1) as u32,
                    f.height.max(1) as u32,
                    rgba,
                )?;
                let img_idx = self.images.len();
                self.images.push(img);
                self.base_pixel_images.insert(pixel_key, img_idx);
                img_idx
            }
        };
        let atlas_idx = self.intern_frame(image_index, f.offset_x, f.offset_y);
        self.atlas_of.insert((coll_id, bitmap_idx), atlas_idx);
        Some(atlas_idx)
    }

    fn decode_paletted(
        &mut self,
        coll_id: FourCC,
        coll: &CollectionTag,
        detail: Option<&BoundDetailCollection>,
        bitmaps: &[(usize, usize)],
        palette: &[[u8; 4]],
        target_colors: &[[u16; 4]],
    ) -> Vec<(usize, usize)> {
        let has_active_hue = target_colors.iter().any(|c| c[3] & 4 == 0);
        if palette == coll.palette.as_slice() && !(detail.is_some() && has_active_hue) {
            return Vec::new();
        }
        let base_diff = palette_diff_mask(palette, coll.palette());
        let palette_key: Arc<[[u8; 4]]> = Arc::from(palette);
        let mut out = Vec::with_capacity(bitmaps.len());
        for &(bitmap, base) in bitmaps {
            let Some(f) = coll
                .frame(bitmap)
                .filter(|f| f.flags & mandrake_tag::BITMAP_FLAG_RAW_COLOR_TABLE == 0)
            else {
                continue;
            };
            let hd_detail = detail.filter(|d| d.has_bitmap(bitmap));
            let (image_index, offset) = if let Some(d) = hd_detail {
                let key = PaletteImageKey::Hd {
                    coll_id,
                    bitmap,
                    palette: Arc::clone(&palette_key),
                };
                if let Some(&img_idx) = self.palette_images.get(&key) {
                    let img = &self.images[img_idx];
                    let off = hd_registration_offset(
                        d,
                        bitmap,
                        f,
                        img.width() as u16,
                        img.height() as u16,
                    );
                    (img_idx, off)
                } else if let Some(hd) =
                    d.decode_for_bitmap(bitmap, &coll.hue_changes, Some(target_colors))
                {
                    let Some(img) = image::RgbaImage::from_raw(
                        u32::from(hd.width),
                        u32::from(hd.height),
                        hd.rgba,
                    ) else {
                        continue;
                    };
                    let off = hd_registration_offset(d, bitmap, f, hd.width, hd.height);
                    let img_idx = self.images.len();
                    self.images.push(img);
                    self.palette_images.insert(key, img_idx);
                    (img_idx, off)
                } else {
                    let Some(img_idx) = self.decode_standard_paletted_image(
                        coll_id,
                        coll,
                        f,
                        palette,
                        &palette_key,
                        base_diff,
                    ) else {
                        continue;
                    };
                    (img_idx, (f.offset_x, f.offset_y))
                }
            } else {
                let Some(img_idx) = self.decode_standard_paletted_image(
                    coll_id,
                    coll,
                    f,
                    palette,
                    &palette_key,
                    base_diff,
                ) else {
                    continue;
                };
                (img_idx, (f.offset_x, f.offset_y))
            };
            let frame_idx = self.intern_frame(image_index, offset.0, offset.1);
            out.push((base, frame_idx));
        }
        out
    }

    fn decode_standard_paletted_image(
        &mut self,
        coll_id: FourCC,
        coll: &CollectionTag,
        f: &mandrake_tag::BitmapFrame,
        palette: &[[u8; 4]],
        palette_key: &Arc<[[u8; 4]]>,
        base_diff: PaletteMask,
    ) -> Option<usize> {
        let pixel_key = BitmapPixelKey::of(coll_id, f);
        if !f.wide_pixels.is_empty() {
            let key = PaletteImageKey::Wide {
                pixel: pixel_key,
                palette: Arc::clone(palette_key),
            };
            if let Some(&img_idx) = self.palette_images.get(&key) {
                return Some(img_idx);
            }
            let img = image::RgbaImage::from_raw(
                f.width.max(1) as u32,
                f.height.max(1) as u32,
                sprite_texels(f, palette, &coll.color_table),
            )?;
            let img_idx = self.images.len();
            self.images.push(img);
            self.palette_images.insert(key, img_idx);
            return Some(img_idx);
        }

        let used_mask = self.used_mask_for(&pixel_key, f);
        if masks_disjoint(used_mask, base_diff) {
            return self.base_pixel_images.get(&pixel_key).copied();
        }

        let key = PaletteImageKey::Indexed {
            pixel: pixel_key,
            colors: effective_palette_colors(palette, used_mask),
        };
        if let Some(&img_idx) = self.palette_images.get(&key) {
            return Some(img_idx);
        }
        let img = image::RgbaImage::from_raw(
            f.width.max(1) as u32,
            f.height.max(1) as u32,
            sprite_texels(f, palette, &coll.color_table),
        )?;
        let img_idx = self.images.len();
        self.images.push(img);
        self.palette_images.insert(key, img_idx);
        Some(img_idx)
    }

    /// Every frame as the atlas will hold it, without texture coordinates: each frame's `layer` is
    /// its own index and its coordinates span the whole of its image.
    pub fn frame_table(&self) -> Vec<AtlasFrame> {
        self.frame_refs
            .iter()
            .enumerate()
            .map(|(index, f)| {
                let img = &self.images[f.image_index];
                AtlasFrame {
                    index,
                    uv_min: [0.0; 2],
                    uv_max: [1.0; 2],
                    width: img.width().max(1),
                    height: img.height().max(1),
                    offset_x: f.offset_x,
                    offset_y: f.offset_y,
                    layer: index as u32,
                    shard: 0,
                }
            })
            .collect()
    }
}

pub fn substitute_hd_sprites(
    small_archive: &TagArchive,
    large_archive: Option<&TagArchive>,
    hd_sprite_packs: &[Arc<TagArchive>],
    get_collection: &mut dyn FnMut(FourCC) -> Option<Arc<CollectionTag>>,
    atlas: &mut SpriteAtlasBuilder,
) -> (
    BTreeMap<FourCC, Arc<BoundDetailCollection>>,
    BTreeMap<usize, [f32; 2]>,
) {
    let coll_ids: std::collections::BTreeSet<FourCC> =
        atlas.atlas_of.keys().map(|&(coll_id, _)| coll_id).collect();
    let mut detail_of = BTreeMap::new();
    for coll_id in coll_ids {
        let Some(coll) = get_collection(coll_id) else {
            continue;
        };
        if let Some(bound) = find_detail_collection(
            small_archive,
            large_archive,
            hd_sprite_packs,
            coll_id,
            &coll,
        ) {
            detail_of.insert(coll_id, bound);
        }
    }
    let mut ref_counts = vec![0u32; atlas.images.len()];
    for fref in &atlas.frame_refs {
        ref_counts[fref.image_index] += 1;
    }
    let mut replaced = 0usize;
    let mut per_coll: BTreeMap<FourCC, usize> = BTreeMap::new();
    let mut size_ratios: BTreeMap<usize, [f32; 2]> = BTreeMap::new();
    let entries: Vec<((FourCC, usize), usize)> =
        atlas.atlas_of.iter().map(|(&k, &v)| (k, v)).collect();
    for ((coll_id, bitmap_idx), atlas_idx) in entries {
        let Some(bound) = detail_of.get(&coll_id) else {
            continue;
        };
        let Some(coll) = get_collection(coll_id) else {
            continue;
        };
        let Some(f) = coll.frame(bitmap_idx) else {
            continue;
        };
        let Some(hd) = bound.decode_for_bitmap(bitmap_idx, &coll.hue_changes, None) else {
            continue;
        };
        if let Some(img) =
            image::RgbaImage::from_raw(u32::from(hd.width), u32::from(hd.height), hd.rgba)
        {
            let old_img_idx = atlas.frame_refs[atlas_idx].image_index;
            let (ox, oy) = hd_registration_offset(bound, bitmap_idx, f, hd.width, hd.height);
            if ref_counts[old_img_idx] == 1 {
                atlas.images[old_img_idx] = img;
                atlas
                    .base_pixel_images
                    .remove(&BitmapPixelKey::of(coll_id, f));
            } else {
                ref_counts[old_img_idx] -= 1;
                let new_img_idx = atlas.images.len();
                atlas.images.push(img);
                ref_counts.push(1);
                atlas.frame_refs[atlas_idx].image_index = new_img_idx;
            }
            atlas.frame_refs[atlas_idx].offset_x = ox;
            atlas.frame_refs[atlas_idx].offset_y = oy;
            if let Some(bref) = bound.bitmap_ref(bitmap_idx) {
                let ratio = bref.world_size_ratio(f.width, f.height, hd.width, hd.height);
                if ratio != [1.0, 1.0] {
                    size_ratios.insert(atlas_idx, ratio);
                }
            }
            replaced += 1;
            *per_coll.entry(coll_id).or_default() += 1;
        }
    }
    let summary: Vec<String> = per_coll.iter().map(|(id, n)| format!("{id}:{n}")).collect();
    info!(
        "HD sprites: substituted {} bitmaps across {} collections ({})",
        replaced,
        detail_of.len(),
        summary.join(", ")
    );
    (detail_of, size_ratios)
}

#[allow(clippy::too_many_arguments)]
pub fn decode_permuted_sprites_into(
    sources: &[(FourCC, FourCC)],
    drawn: &dyn Fn(FourCC, usize) -> bool,
    core_archives: &[&TagArchive],
    get_collection: &mut dyn FnMut(FourCC) -> Option<std::sync::Arc<CollectionTag>>,
    detail_of: &BTreeMap<FourCC, Arc<BoundDetailCollection>>,
    atlas: &mut SpriteAtlasBuilder,
) -> BTreeMap<(FourCC, usize, usize), usize> {
    let mut sources = sources.to_vec();
    sources.sort_unstable();
    sources.dedup();
    let mut permuted = BTreeMap::new();
    let images_before = atlas.images.len();
    let mut bitmaps_of: BTreeMap<FourCC, Vec<(usize, usize)>> = BTreeMap::new();
    for (&(coll, bitmap), &index) in &atlas.atlas_of {
        bitmaps_of.entry(coll).or_default().push((bitmap, index));
    }
    for list in bitmaps_of.values_mut() {
        list.sort_unstable();
    }
    for (core_id, coll_id) in sources {
        let Some(core) = core_archives.iter().rev().find_map(|a| {
            let e = a.find_tag_by_id(FourCC::new(*b"core"), core_id)?;
            CorePermutations::from_bytes(&a.get_tag_data(e).ok()?).ok()
        }) else {
            continue;
        };
        let Some(coll) = get_collection(coll_id).filter(|c| c.has_hue_changes()) else {
            continue;
        };
        let Some(bitmaps) = bitmaps_of.get(&coll_id) else {
            continue;
        };
        let detail = detail_of.get(&coll_id).map(Arc::as_ref);
        for p in (0..core.len()).filter(|&p| drawn(core_id, p)) {
            let colors = core.colors(p, coll.hue_changes.len());
            let palette = coll.palette_of_colors(&colors);
            for (base, index) in
                atlas.decode_paletted(coll_id, &coll, detail, bitmaps, &palette, &colors)
            {
                if index != base {
                    permuted.insert((core_id, base, p), index);
                }
            }
        }
    }
    info!(
        "Colour permutations: {} unique sprite images for {} (core, base, permutation) draws",
        atlas.images.len() - images_before,
        permuted.len()
    );
    permuted
}

#[allow(clippy::too_many_arguments)]
pub fn decode_flag_tables(
    tables: &team_colours::FlagTables,
    core_id: FourCC,
    coll_id: FourCC,
    core_archives: &[&TagArchive],
    get_collection: &mut dyn FnMut(FourCC) -> Option<std::sync::Arc<CollectionTag>>,
    detail_of: &BTreeMap<FourCC, Arc<BoundDetailCollection>>,
    atlas: &mut SpriteAtlasBuilder,
) -> BTreeMap<(usize, i16), usize> {
    let mut out = BTreeMap::new();
    let Some(core) = core_archives.iter().rev().find_map(|a| {
        let e = a.find_tag_by_id(FourCC::new(*b"core"), core_id)?;
        CorePermutations::from_bytes(&a.get_tag_data(e).ok()?).ok()
    }) else {
        return out;
    };
    let Some(coll) = get_collection(coll_id).filter(|c| c.has_hue_changes()) else {
        return out;
    };
    let bitmaps: Vec<(usize, usize)> = atlas
        .atlas_of
        .range((coll_id, 0)..=(coll_id, usize::MAX))
        .map(|(&(_, bitmap), &index)| (bitmap, index))
        .collect();
    let base = core.colors(0, coll.hue_changes.len());
    let detail = detail_of.get(&coll_id).map(Arc::as_ref);
    let images_before = atlas.images.len();
    for (team, colours) in tables.teams.iter().enumerate() {
        let Some((primary, secondary)) = *colours else {
            continue;
        };
        let colors = coll.team_colors(&base, primary, secondary);
        let palette = coll.palette_of_colors(&colors);
        for (b, index) in atlas.decode_paletted(coll_id, &coll, detail, &bitmaps, &palette, &colors)
        {
            out.insert((b, team as i16), index);
        }
    }
    info!(
        "Flag tables: {} unique sprite images for {} teams of collection '{coll_id}'",
        atlas.images.len() - images_before,
        tables.teams.len()
    );
    out
}

#[derive(Clone, Debug)]
pub struct TeamUnitSprites {
    pub coll_id: FourCC,
    pub coll: std::sync::Arc<CollectionTag>,
    pub detail: Option<Arc<BoundDetailCollection>>,
    pub core: CorePermutations,
    pub bitmaps: Vec<(usize, usize)>,
}

pub fn team_unit_sprites(
    team: &team_colours::TeamColours,
    units: &BTreeMap<FourCC, (FourCC, FourCC)>,
    unit_sprites: &BTreeMap<FourCC, std::collections::BTreeSet<usize>>,
    core_archives: &[&TagArchive],
    get_collection: &mut dyn FnMut(FourCC) -> Option<std::sync::Arc<CollectionTag>>,
    detail_of: &BTreeMap<FourCC, Arc<BoundDetailCollection>>,
    atlas_of: &BTreeMap<(FourCC, usize), usize>,
) -> BTreeMap<FourCC, TeamUnitSprites> {
    let tags: std::collections::BTreeSet<FourCC> =
        team.rows.keys().map(|&(unit, _)| unit).collect();
    let mut out = BTreeMap::new();
    for unit in tags {
        let Some(&(core_id, coll_id)) = units.get(&unit) else {
            continue;
        };
        let Some(core) = core_archives.iter().rev().find_map(|a| {
            let e = a.find_tag_by_id(FourCC::new(*b"core"), core_id)?;
            CorePermutations::from_bytes(&a.get_tag_data(e).ok()?).ok()
        }) else {
            continue;
        };
        let Some(coll) = get_collection(coll_id).filter(|c| c.has_hue_changes()) else {
            continue;
        };
        let Some(drawn) = unit_sprites.get(&unit) else {
            continue;
        };
        let mut bitmaps: Vec<(usize, usize)> = atlas_of
            .range((coll_id, 0)..=(coll_id, usize::MAX))
            .map(|(&(_, bitmap), &index)| (bitmap, index))
            .filter(|(_, index)| drawn.contains(index))
            .collect();
        bitmaps.sort_unstable();
        out.insert(
            unit,
            TeamUnitSprites {
                coll_id,
                coll,
                detail: detail_of.get(&coll_id).cloned(),
                core,
                bitmaps,
            },
        );
    }
    out
}

pub fn decode_team_rows(
    team: &team_colours::TeamColours,
    sources: &BTreeMap<FourCC, TeamUnitSprites>,
    rows: impl IntoIterator<Item = (FourCC, i16)>,
    atlas: &mut SpriteAtlasBuilder,
) -> BTreeMap<(FourCC, i16, usize), usize> {
    let mut out = BTreeMap::new();
    for (unit, player) in rows {
        let (Some(row), Some(src)) = (team.rows.get(&(unit, player)), sources.get(&unit)) else {
            continue;
        };
        let base = src.core.colors(row.base, src.coll.hue_changes.len());
        let colors = src.coll.team_colors(&base, row.primary, row.secondary);
        let palette = src.coll.palette_of_colors(&colors);
        for (base, index) in atlas.decode_paletted(
            src.coll_id,
            &src.coll,
            src.detail.as_deref(),
            &src.bitmaps,
            &palette,
            &colors,
        ) {
            out.insert((unit, player, base), index);
        }
    }
    out
}

#[derive(Default)]
pub struct TeamSpriteCache {
    pub sources: BTreeMap<FourCC, TeamUnitSprites>,
    pub rows: std::collections::BTreeSet<(FourCC, i16)>,
    pub index: BTreeMap<(FourCC, i16, usize), usize>,
}

pub const TEAM_CACHE_FLAG: u32 = 1 << 31;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TeamSprite {
    Atlas(usize),
    Cache(usize),
}

pub fn placed_monster_flags(mesh_tag: &MeshTag) -> BTreeMap<u32, (i16, u32)> {
    mesh_tag
        .unit_markers()
        .filter_map(|marker| {
            let id = u32::try_from(marker.marker_id).ok()?;
            let palette = mesh_tag.palette_for_marker(marker)?;
            Some((id, (palette.flags, marker.flags)))
        })
        .collect()
}

pub fn mons_flags_and_class(mons: &[u8]) -> (u32, i16) {
    let flags = mons
        .get(0..4)
        .map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let at = MONS_CLASS_OFFSET;
    let class = mons
        .get(at..at + 2)
        .map_or(0, |b| i16::from_be_bytes([b[0], b[1]]));
    (flags, class)
}

pub const BITMAP_FLAG_RLE: u16 = 0x04;
pub const BITMAP_FLAG_KEYED_OR_RLE: u16 = 0x06;

pub fn keeps_color_alpha(f: &mandrake_tag::BitmapFrame) -> bool {
    let tiled =
        f.flags & BITMAP_FLAG_RLE == 0 && f.width.is_power_of_two() && f.height.is_power_of_two();
    f.flags & mandrake_tag::collection::BITMAP_FLAG_COLOR_ALPHA != 0 && !tiled
}

pub fn sprite_texels(
    f: &mandrake_tag::BitmapFrame,
    palette: &[[u8; 4]],
    color_table: &[[u16; 4]],
) -> Vec<u8> {
    if !keeps_color_alpha(f) {
        if !f.wide_pixels.is_empty() {
            return f.to_rgba_wide(palette);
        }
        let mut rgba = f.to_rgba(palette);
        if f.flags & BITMAP_FLAG_KEYED_OR_RLE == 0 {
            for (px, &i) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(f.pixels.iter()) {
                if i == 0 {
                    *px = [0; 4];
                }
            }
        }
        return rgba;
    }
    let mut rgba = f.to_rgba_color_alpha(palette, color_table);
    for px in rgba.as_chunks_mut::<4>().0 {
        let scale = px[3] as u32 + 1;
        for c in &mut px[..3] {
            *c = ((*c as u32 * scale) >> 8) as u8;
        }
    }
    rgba
}

pub fn sequence_frame_visuals_into(
    coll_id: FourCC,
    coll: &CollectionTag,
    seq: &mandrake_tag::CollectionSequence,
    object_scale: u16,
    atlas: &mut SpriteAtlasBuilder,
) -> Vec<FrameVisual> {
    build_sequence_frame_visuals(coll_id, coll, seq, object_scale, &mut |b, f| {
        atlas.upload_base(coll_id, coll, b, f)
    })
}

pub fn sequence_frame_visuals(
    coll_id: FourCC,
    coll: &CollectionTag,
    seq: &mandrake_tag::CollectionSequence,
    object_scale: u16,
    images: &mut Vec<image::RgbaImage>,
    offsets: &mut Vec<(i16, i16)>,
    atlas_of: &mut BTreeMap<(FourCC, usize), usize>,
) -> Vec<FrameVisual> {
    build_sequence_frame_visuals(coll_id, coll, seq, object_scale, &mut |b, f| {
        if let Some(&i) = atlas_of.get(&(coll_id, b)) {
            return Some(i);
        }
        let rgba = sprite_texels(f, coll.palette(), &coll.color_table);
        let img = image::RgbaImage::from_raw(f.width.max(1) as u32, f.height.max(1) as u32, rgba)?;
        let i = images.len();
        images.push(img);
        offsets.push((f.offset_x, f.offset_y));
        atlas_of.insert((coll_id, b), i);
        Some(i)
    })
}

pub fn build_sequence_frame_visuals(
    coll_id: FourCC,
    coll: &CollectionTag,
    seq: &mandrake_tag::CollectionSequence,
    object_scale: u16,
    upload: &mut dyn FnMut(usize, &mandrake_tag::BitmapFrame) -> Option<usize>,
) -> Vec<FrameVisual> {
    let nv = (seq.num_views as usize).max(1);
    let mut frames = Vec::new();
    let mut coverage_of: FastMap<BitmapPixelKey, Arc<[u8]>> = FastMap::default();
    for frame in 0..seq.frames_per_view as usize {
        let mut fv = FrameVisual::default();
        for view in 0..nv {
            if seq.resolve_view(view) != (view, false) {
                fv.views.push(None);
                continue;
            }
            fv.views.push(
                seq.bitmap_index(view, frame)
                    .filter(|_| coll.has_bitmap(seq.index, view, frame))
                    .and_then(|b| coll.frame(b).map(|f| (b, f)))
                    .and_then(|(b, f)| {
                        Some(ViewSprite {
                            atlas_index: upload(b, f)?,
                            world_size: object_bitmap_world_size(
                                f,
                                seq,
                                coll.pixels_to_world,
                                object_scale,
                            ),
                        })
                    }),
            );
        }
        fv.shadow = seq
            .shadow_descriptor_index(frame)
            .and_then(|d| coll.shadow_descriptors().get(d))
            .and_then(|d| {
                let f = coll.frame(usize::try_from(d.shadow_bitmap_index).ok()?)?;
                Some(ShadowSprite {
                    flags: d.flags,
                    offset_x: d.offset_x,
                    offset_y: d.offset_y,
                    width: f.width,
                    height: f.height,
                    pixels: Arc::clone(&f.pixels),
                })
            });
        if fv.shadow.as_ref().is_some_and(|s| s.flags & 1 == 0) {
            fv.shadow_sources = (0..nv)
                .map(|view| {
                    let (stored, mirrored) = seq.resolve_view(view);
                    let b = seq
                        .bitmap_index(stored, frame)
                        .filter(|_| coll.has_bitmap(seq.index, stored, frame))?;
                    let f = coll.frame(b)?;
                    let alpha = coverage_of
                        .entry(BitmapPixelKey::of(coll_id, f))
                        .or_insert_with(|| shadowgen::coverage(f))
                        .clone();
                    let flags = coll.instance_flags(seq.index, stored, frame);
                    shadowgen::source_for_view(seq, f, alpha, flags, mirrored).map(Arc::new)
                })
                .collect();
        }
        frames.push(fv);
    }
    frames
}

pub fn object_bitmap_world_size(
    frame: &mandrake_tag::BitmapFrame,
    seq: &mandrake_tag::CollectionSequence,
    collection_pixels_to_world: i16,
    object_scale: u16,
) -> [f32; 2] {
    let units_per_px = seq.bounds.world_units_per_pixel_fixed();
    if units_per_px <= 0 {
        let (w, h) = frame.world_size(collection_pixels_to_world);
        return [w, h];
    }
    let per_px = units_per_px as f32 / 65536.0 * (object_scale as f32 / 256.0)
        / selection::WORLD_UNITS_PER_CELL;
    [frame.width as f32 * per_px, frame.height as f32 * per_px]
}

pub fn raw_tag_ref(d: &[u8], o: usize) -> Option<FourCC> {
    let b: [u8; 4] = d.get(o..o + 4)?.try_into().ok()?;
    let v = u32::from_be_bytes(b);
    (v != 0 && v != u32::MAX).then_some(FourCC::new(b))
}

pub struct MorphMonsTarget {
    pub carrier: Option<FourCC>,
    pub same_collection: bool,
    pub target: FourCC,
}

pub struct ArtifactAttackSequences {
    pub carrier: Option<FourCC>,
    pub same_collection: bool,
    pub sequences: Vec<usize>,
}

pub fn artifact_carrier_matches(
    carrier: Option<FourCC>,
    same_collection: bool,
    mons_id: FourCC,
    mons_coll: Option<FourCC>,
    mons_collection: &impl Fn(FourCC) -> Option<FourCC>,
) -> bool {
    match carrier {
        None => true,
        Some(c) if c == mons_id => true,
        Some(c) if same_collection => mons_collection(c).is_some_and(|mc| Some(mc) == mons_coll),
        Some(_) => false,
    }
}

pub fn matching_artifact_attack_sequences(
    artifacts: &[ArtifactAttackSequences],
    matching_mons: &[(FourCC, Option<FourCC>)],
    mons_collection: &impl Fn(FourCC) -> Option<FourCC>,
) -> Vec<usize> {
    let mut out = Vec::new();
    for arti in artifacts {
        if matching_mons.iter().any(|&(mons_id, mons_coll)| {
            artifact_carrier_matches(
                arti.carrier,
                arti.same_collection,
                mons_id,
                mons_coll,
                mons_collection,
            )
        }) {
            out.extend_from_slice(&arti.sequences);
        }
    }
    out
}

pub fn extract_artifact_attack_sequences(arti: &[u8]) -> Option<ArtifactAttackSequences> {
    if arti.len() < 0x94 {
        return None;
    }
    let flags = u32::from_be_bytes([arti[0], arti[1], arti[2], arti[3]]);
    if flags & 1 == 0 {
        return None;
    }
    let mut sequences = Vec::new();
    for j in 0..4 {
        let off = 0x54 + 0x0e + 8 * j;
        let s = i16::from_be_bytes([arti[off], arti[off + 1]]);
        if let Ok(idx) = usize::try_from(s)
            && !sequences.contains(&idx)
        {
            sequences.push(idx);
        }
    }
    (!sequences.is_empty()).then(|| ArtifactAttackSequences {
        carrier: raw_tag_ref(arti, 0x04),
        same_collection: flags & 0x100 != 0,
        sequences,
    })
}

pub fn collect_unit_archetypes_and_morphs(
    mesh_tag: &MeshTag,
    catalog: Option<&mandrake_sim::projectile_groups::ProjectileCatalog>,
) -> (
    Vec<FourCC>,
    Vec<MorphMonsTarget>,
    Vec<ArtifactAttackSequences>,
) {
    let mut unit_archetypes: Vec<FourCC> = Vec::new();
    let mut push_unit_arch = |arch: FourCC| {
        if !unit_archetypes.contains(&arch) {
            unit_archetypes.push(arch);
        }
    };
    for placement in mesh_tag.unit_placements(1.0) {
        push_unit_arch(placement.unit_tag);
    }
    for palette in mesh_tag.palettes.iter().filter(|p| p.marker_type == 3) {
        push_unit_arch(palette.tag_id);
    }
    let mut morph_mons_targets: Vec<MorphMonsTarget> = Vec::new();
    let mut artifact_attack_sequences: Vec<ArtifactAttackSequences> = Vec::new();
    if let Some(catalog) = catalog {
        for proj in catalog.projectiles.values() {
            if let Some(unit_id) = raw_tag_ref(&proj.raw, 0x90) {
                push_unit_arch(unit_id);
            }
        }
        for (_, arti) in &catalog.artifacts {
            if let Some(attack) = extract_artifact_attack_sequences(arti) {
                artifact_attack_sequences.push(attack);
            }
            if arti.len() < 0x9c {
                continue;
            }
            let flags = u32::from_be_bytes([arti[0], arti[1], arti[2], arti[3]]);
            if flags & 4 == 0 {
                continue;
            }
            let Some(target) = raw_tag_ref(arti, 0x98) else {
                continue;
            };
            if flags & 0x8_0000 != 0 {
                push_unit_arch(target);
            } else {
                morph_mons_targets.push(MorphMonsTarget {
                    carrier: raw_tag_ref(arti, 0x04),
                    same_collection: flags & 0x100 != 0,
                    target,
                });
            }
        }
    }
    (
        unit_archetypes,
        morph_mons_targets,
        artifact_attack_sequences,
    )
}

/// The sound tags of each sequence in a collection (three per sequence).
pub fn sequence_sound_tags(collection: &[u8]) -> Option<Vec<[Option<FourCC>; 3]>> {
    const HEADER: usize = 320;
    let be32 = |o: usize| -> Option<usize> {
        let b: [u8; 4] = collection.get(o..o + 4)?.try_into().ok()?;
        Some(i32::from_be_bytes(b).max(0) as usize)
    };
    let tag = |o: usize| -> Option<Option<FourCC>> {
        let b: [u8; 4] = collection.get(o..o + 4)?.try_into().ok()?;
        Some((u32::from_be_bytes(b) != u32::MAX).then_some(FourCC::new(b)))
    };
    let (count, refs) = (be32(0x80)?, be32(0x84)?);
    (0..count)
        .map(|i| {
            let at = HEADER + be32(HEADER + refs + i * 128 + 64)?;
            Some([tag(at + 0x18)?, tag(at + 0x1c)?, tag(at + 0x20)?])
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artifact_special_ability_attack_sequences_extract_and_match_carriers() {
        let make_arti = |flags: u32, carrier: Option<FourCC>, seqs: [i16; 4]| {
            let mut raw = vec![0u8; 0x9c];
            raw[0..4].copy_from_slice(&flags.to_be_bytes());
            match carrier {
                Some(c) => raw[4..8].copy_from_slice(&c.0),
                None => raw[4..8].copy_from_slice(&u32::MAX.to_be_bytes()),
            }
            for (j, s) in seqs.iter().enumerate() {
                let off = 0x54 + 0x0e + 8 * j;
                raw[off..off + 2].copy_from_slice(&s.to_be_bytes());
            }
            raw
        };

        let zealot = FourCC(*b"zeal");
        let zealot_variant = FourCC(*b"zea2");
        let morph_target = FourCC(*b"mrph");
        let other = FourCC(*b"othr");
        let coll_a = FourCC(*b"colA");
        let coll_b = FourCC(*b"colB");
        let mons_collection = |m: FourCC| match m {
            m if m == zealot || m == zealot_variant => Some(coll_a),
            m if m == morph_target || m == other => Some(coll_b),
            _ => None,
        };

        assert!(extract_artifact_attack_sequences(&[0u8; 0x93]).is_none());
        assert!(
            extract_artifact_attack_sequences(&make_arti(0x4, Some(zealot), [14, -1, -1, -1]))
                .is_none()
        );

        let exact = extract_artifact_attack_sequences(&make_arti(
            0x0020_000b,
            Some(zealot),
            [14, -1, 14, 15],
        ))
        .expect("special-ability artifact with flags & 1 != 0 and flags & 4 == 0");
        assert_eq!(exact.carrier, Some(zealot));
        assert!(!exact.same_collection);
        assert_eq!(exact.sequences, vec![14, 15]);

        let same_coll =
            extract_artifact_attack_sequences(&make_arti(0x0101, Some(zealot), [21, -1, -1, -1]))
                .expect("same-collection special-ability artifact");
        assert!(same_coll.same_collection);

        let any_monster =
            extract_artifact_attack_sequences(&make_arti(0x0001, None, [30, -1, -1, -1]))
                .expect("any-monster special-ability artifact");
        assert_eq!(any_monster.carrier, None);

        let morph_only = extract_artifact_attack_sequences(&make_arti(
            0x0001,
            Some(morph_target),
            [42, -1, -1, -1],
        ))
        .expect("morph-target special-ability artifact");

        let all = vec![exact, same_coll, any_monster, morph_only];

        let zealot_seqs =
            matching_artifact_attack_sequences(&all, &[(zealot, Some(coll_a))], &mons_collection);
        assert_eq!(zealot_seqs, vec![14, 15, 21, 30]);

        let variant_seqs = matching_artifact_attack_sequences(
            &all,
            &[(zealot_variant, Some(coll_a))],
            &mons_collection,
        );
        assert_eq!(variant_seqs, vec![21, 30]);

        let other_seqs =
            matching_artifact_attack_sequences(&all, &[(other, Some(coll_b))], &mons_collection);
        assert_eq!(other_seqs, vec![30]);

        let morphed_seqs = matching_artifact_attack_sequences(
            &all,
            &[(zealot_variant, Some(coll_a)), (morph_target, Some(coll_b))],
            &mons_collection,
        );
        assert_eq!(morphed_seqs, vec![21, 30, 42]);
    }

    #[test]
    fn registration_point_clones_share_base_and_permuted_rgba_with_distinct_offsets() {
        let shared_pixels: Arc<[u8]> = Arc::from([1u8, 2, 1, 2, 0, 1, 2, 0, 1, 1, 2, 2]);
        let distinct_pixels: Arc<[u8]> = Arc::from([2u8, 2, 2, 2, 0, 2, 2, 0, 2, 2, 2, 2]);
        let make_frame =
            |index: usize, offset_x: i16, offset_y: i16, flags: u16, pixels: Arc<[u8]>| {
                mandrake_tag::BitmapFrame {
                    index,
                    name: format!("f{index}"),
                    width: 4,
                    height: 3,
                    offset_x,
                    offset_y,
                    flags,
                    pixel_data_offset: 0,
                    pixel_data_size: pixels.len(),
                    pixels,
                    wide_pixels: Arc::default(),
                }
            };

        let mut palette = vec![[0u8, 0, 0, 0]; 256];
        palette[1] = [200, 40, 40, 255];
        palette[2] = [40, 200, 40, 255];
        let mut color_table = vec![[0u16; 4]; 256];
        color_table[1] = [0xc800, 0x2800, 0x2800, 0];
        color_table[2] = [0x2800, 0xc800, 0x2800, 0];
        let mut mask = [0u8; 32];
        mask[0] = 0b0000_0010;
        let coll = CollectionTag {
            bitmap_count: 4,
            pixels_to_world: 10,
            palette,
            color_table,
            hue_changes: vec![mandrake_tag::collection::HueChange {
                name: "hc0".into(),
                hue_range: (0, 0),
                mask,
                min_saturation: 0,
                base_hue: 0,
                flags: 0,
            }],
            frames: vec![
                make_frame(0, 1, 2, 0x0002, Arc::clone(&shared_pixels)),
                make_frame(1, 3, 4, 0x0002, Arc::clone(&shared_pixels)),
                make_frame(2, 1, 2, 0x0002, Arc::clone(&distinct_pixels)),
                make_frame(3, 5, 6, 0x0802, Arc::clone(&shared_pixels)),
            ],
            sequences: vec![mandrake_tag::CollectionSequence {
                index: 0,
                name: "s0".into(),
                flags: 0,
                pixels_to_world: 10,
                num_views: 1,
                frames_per_view: 4,
                ticks_per_frame: 1,
                loop_frame: 0,
                bitmap_indices: vec![0, 1, 2, 3],
                shadow_indices: Vec::new(),
                bounds: mandrake_tag::collection::SequenceBounds::default(),
                key_frame: -1,
            }],
            shadow_descriptors: Vec::new(),
            sequence_instance_flags: Vec::new(),
            sequence_missing_bitmaps: Vec::new(),
        };

        let coll_id = FourCC(*b"tcls");
        let mut builder = SpriteAtlasBuilder::default();
        let visuals = sequence_frame_visuals_into(
            coll_id,
            &coll,
            &coll.sequences[0],
            selection::OBJECT_SCALE_ONE as u16,
            &mut builder,
        );
        assert_eq!(visuals.len(), 4);
        let idx0 = visuals[0].views[0].as_ref().unwrap().atlas_index;
        let idx1 = visuals[1].views[0].as_ref().unwrap().atlas_index;
        let idx2 = visuals[2].views[0].as_ref().unwrap().atlas_index;
        let idx3 = visuals[3].views[0].as_ref().unwrap().atlas_index;

        assert_eq!(builder.images.len(), 3);
        assert_eq!(builder.frame_refs.len(), 4);
        assert_ne!(idx0, idx1);
        assert_eq!(
            builder.frame_refs[idx0].image_index,
            builder.frame_refs[idx1].image_index
        );
        assert_eq!(
            (
                builder.frame_refs[idx0].offset_x,
                builder.frame_refs[idx0].offset_y
            ),
            (1, 2)
        );
        assert_eq!(
            (
                builder.frame_refs[idx1].offset_x,
                builder.frame_refs[idx1].offset_y
            ),
            (3, 4)
        );
        assert_ne!(
            builder.frame_refs[idx0].image_index,
            builder.frame_refs[idx2].image_index
        );
        assert_ne!(
            builder.frame_refs[idx0].image_index,
            builder.frame_refs[idx3].image_index
        );

        let target_colors = [[0x2000u16, 0x2000, 0xe000, 0]];
        let perm_palette = coll.palette_of_colors(&target_colors);
        let bitmaps: Vec<(usize, usize)> = builder
            .atlas_of
            .iter()
            .map(|(&(_, b), &a)| (b, a))
            .collect();
        let images_before = builder.images.len();
        let mapped: BTreeMap<usize, usize> = builder
            .decode_paletted(
                coll_id,
                &coll,
                None,
                &bitmaps,
                &perm_palette,
                &target_colors,
            )
            .into_iter()
            .collect();
        assert_eq!(builder.images.len() - images_before, 2);
        assert_eq!(mapped[&idx2], idx2);
        let p0 = mapped[&idx0];
        let p1 = mapped[&idx1];
        assert_ne!(p0, p1);
        assert_eq!(
            builder.frame_refs[p0].image_index,
            builder.frame_refs[p1].image_index
        );
        assert_eq!(
            (
                builder.frame_refs[p0].offset_x,
                builder.frame_refs[p0].offset_y
            ),
            (1, 2)
        );
        assert_eq!(
            (
                builder.frame_refs[p1].offset_x,
                builder.frame_refs[p1].offset_y
            ),
            (3, 4)
        );

        let images_after_first = builder.images.len();
        let frames_after_first = builder.frame_refs.len();
        let mapped_again: BTreeMap<usize, usize> = builder
            .decode_paletted(
                coll_id,
                &coll,
                None,
                &bitmaps,
                &perm_palette,
                &target_colors,
            )
            .into_iter()
            .collect();
        assert_eq!(builder.images.len(), images_after_first);
        assert_eq!(builder.frame_refs.len(), frames_after_first);
        assert_eq!(mapped_again, mapped);
    }

    fn make_test_hue_collection(frames: Vec<mandrake_tag::BitmapFrame>) -> CollectionTag {
        let mut palette = vec![[0u8, 0, 0, 0]; 256];
        palette[1] = [200, 40, 40, 255];
        palette[2] = [40, 200, 40, 255];
        palette[3] = [40, 40, 200, 255];
        let mut color_table = vec![[0u16; 4]; 256];
        color_table[1] = [0xc800, 0x2800, 0x2800, 0];
        color_table[2] = [0x2800, 0xc800, 0x2800, 0];
        color_table[3] = [0x2800, 0x2800, 0xc800, 0];
        let mut mask0 = [0u8; 32];
        mask0[0] = 0b0000_0010;
        let mut mask1 = [0u8; 32];
        mask1[0] = 0b0000_0100;
        let bitmap_indices: Vec<usize> = (0..frames.len()).collect();
        CollectionTag {
            bitmap_count: frames.len(),
            pixels_to_world: 10,
            palette,
            color_table,
            hue_changes: vec![
                mandrake_tag::collection::HueChange {
                    name: "hc0".into(),
                    hue_range: (0, 0),
                    mask: mask0,
                    min_saturation: 0,
                    base_hue: 0,
                    flags: 0,
                },
                mandrake_tag::collection::HueChange {
                    name: "hc1".into(),
                    hue_range: (0, 0),
                    mask: mask1,
                    min_saturation: 0,
                    base_hue: 0,
                    flags: 0,
                },
            ],
            frames,
            sequences: vec![mandrake_tag::CollectionSequence {
                index: 0,
                name: "s0".into(),
                flags: 0,
                pixels_to_world: 10,
                num_views: 1,
                frames_per_view: bitmap_indices.len() as u16,
                ticks_per_frame: 1,
                loop_frame: 0,
                bitmap_indices,
                shadow_indices: Vec::new(),
                bounds: mandrake_tag::collection::SequenceBounds::default(),
                key_frame: -1,
            }],
            shadow_descriptors: Vec::new(),
            sequence_instance_flags: Vec::new(),
            sequence_missing_bitmaps: Vec::new(),
        }
    }

    #[test]
    fn unaffected_and_matching_effective_palettes_deduplicate_without_breaking_affected_recolors() {
        let make_frame = |index: usize, pixels: &[u8]| mandrake_tag::BitmapFrame {
            index,
            name: format!("f{index}"),
            width: 2,
            height: 2,
            offset_x: index as i16,
            offset_y: 0,
            flags: 0x0002,
            pixel_data_offset: 0,
            pixel_data_size: pixels.len(),
            pixels: Arc::from(pixels),
            wide_pixels: Arc::default(),
        };
        let coll = make_test_hue_collection(vec![
            make_frame(0, &[0, 3, 3, 0]),
            make_frame(1, &[0, 1, 3, 0]),
            make_frame(2, &[0, 1, 2, 0]),
        ]);
        let coll_id = FourCC(*b"thue");
        let mut builder = SpriteAtlasBuilder::default();
        let visuals = sequence_frame_visuals_into(
            coll_id,
            &coll,
            &coll.sequences[0],
            selection::OBJECT_SCALE_ONE as u16,
            &mut builder,
        );
        let idx_unaffected = visuals[0].views[0].as_ref().unwrap().atlas_index;
        let idx_hc0_only = visuals[1].views[0].as_ref().unwrap().atlas_index;
        let idx_both = visuals[2].views[0].as_ref().unwrap().atlas_index;
        assert_eq!(builder.images.len(), 3);

        let bitmaps: Vec<(usize, usize)> = builder
            .atlas_of
            .iter()
            .map(|(&(_, b), &a)| (b, a))
            .collect();

        let p1_colors = [[0x2000u16, 0xe000, 0x2000, 0], [0xe000, 0x2000, 0x2000, 0]];
        let p1_palette = coll.palette_of_colors(&p1_colors);
        let p1_map: BTreeMap<usize, usize> = builder
            .decode_paletted(coll_id, &coll, None, &bitmaps, &p1_palette, &p1_colors)
            .into_iter()
            .collect();
        assert_eq!(p1_map[&idx_unaffected], idx_unaffected);
        assert_ne!(p1_map[&idx_hc0_only], idx_hc0_only);
        assert_ne!(p1_map[&idx_both], idx_both);
        assert_eq!(builder.images.len(), 5);

        let p1_hc0_img = &builder.images[builder.frame_refs[p1_map[&idx_hc0_only]].image_index];
        assert_eq!(
            p1_hc0_img.as_raw(),
            &sprite_texels(&coll.frames[1], &p1_palette, &coll.color_table)
        );

        let p2_colors = [[0x2000u16, 0xe000, 0x2000, 0], [0x2000, 0x2000, 0xe000, 0]];
        let p2_palette = coll.palette_of_colors(&p2_colors);
        assert_ne!(p1_palette, p2_palette);
        let p2_map: BTreeMap<usize, usize> = builder
            .decode_paletted(coll_id, &coll, None, &bitmaps, &p2_palette, &p2_colors)
            .into_iter()
            .collect();
        assert_eq!(p2_map[&idx_unaffected], idx_unaffected);
        assert_eq!(p2_map[&idx_hc0_only], p1_map[&idx_hc0_only]);
        assert_ne!(p2_map[&idx_both], p1_map[&idx_both]);
        assert_eq!(builder.images.len(), 6);

        let mut team_cache_builder = SpriteAtlasBuilder::default();
        let cache_map: BTreeMap<usize, usize> = team_cache_builder
            .decode_paletted(coll_id, &coll, None, &bitmaps, &p1_palette, &p1_colors)
            .into_iter()
            .collect();
        assert!(!cache_map.contains_key(&idx_unaffected));
        assert!(cache_map.contains_key(&idx_hc0_only));
        assert!(cache_map.contains_key(&idx_both));
        assert_eq!(team_cache_builder.images.len(), 2);
    }

    #[test]
    fn scenery_only_core_prunes_unused_permutations_while_lpgr_and_table0_keep_theirs() {
        let scen_tree = FourCC(*b"sttr");
        let scen_bush = FourCC(*b"stbu");
        let scen_debris = FourCC(*b"stdb");
        let scen_flag = FourCC(*b"stfl");
        let core_tree = FourCC(*b"cttr");
        let core_bush = FourCC(*b"ctbu");
        let core_lpgr = FourCC(*b"ctdb");
        let core_flag = FourCC(*b"ctfl");

        let scenery_core_ids = BTreeMap::from([
            (scen_tree, core_tree),
            (scen_bush, core_bush),
            (scen_debris, core_lpgr),
            (scen_flag, core_flag),
        ]);
        let non_scenery_only_cores = HashSet::from([core_lpgr, core_flag]);
        let table0_cores = HashSet::from([core_bush]);

        let make_scenery = |marker: usize, permutation: i16, deleted: bool| {
            let mut obj =
                mandrake_sim::engine_rng::EngineObject::new(marker as i32, FourCC(*b"test"));
            obj.permutation = permutation;
            mandrake_sim::engine_rng::EngineScenery {
                marker,
                identifier: marker as i16,
                first_draw: 0,
                object: obj,
                position: (0, 0),
                facing: 0,
                scenery_flags: 0,
                projectile: None,
                cell_link: 0,
                deleted,
            }
        };

        let markers = [scen_tree, scen_tree, scen_bush, scen_debris, scen_flag];
        let placed = vec![
            make_scenery(0, 1, false),
            make_scenery(1, 3, true),
            make_scenery(2, 2, false),
            make_scenery(3, 0, false),
            make_scenery(4, 0, false),
        ];

        let pruned = scenery_only_core_permutations(
            &placed,
            |idx| markers.get(idx).copied(),
            &scenery_core_ids,
            &non_scenery_only_cores,
        );
        let is_drawn = |core: FourCC, p: usize| {
            (p == 0 && table0_cores.contains(&core))
                || pruned.get(&core).is_none_or(|s| s.contains(&p))
        };

        assert!(!is_drawn(core_tree, 0));
        assert!(is_drawn(core_tree, 1));
        assert!(!is_drawn(core_tree, 2));
        assert!(!is_drawn(core_tree, 3));

        assert!(is_drawn(core_bush, 0));
        assert!(!is_drawn(core_bush, 1));
        assert!(is_drawn(core_bush, 2));

        for p in 0..5 {
            assert!(is_drawn(core_lpgr, p));
            assert!(is_drawn(core_flag, p));
        }

        let fallback = scenery_only_core_permutations(
            &[],
            |idx| markers.get(idx).copied(),
            &scenery_core_ids,
            &non_scenery_only_cores,
        );
        assert!(fallback.is_empty());
    }
}
