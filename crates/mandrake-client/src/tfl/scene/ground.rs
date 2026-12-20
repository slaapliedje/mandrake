use mandrake_common::LocalRandom;
use mandrake_tag::collection::CollectionTag;
use mandrake_view::camera::Camera;
use mandrake_view::landscape::{LandscapeTexels, ShadeOverlay};
use tracing::info;

use crate::corpse::StainSequence;
use crate::object_sprites::DrawnObject;
use crate::scenery_billboards::ObjectShadow;
use crate::tfl_game::TflReplay;
use crate::tfl_map::TflMap;
use crate::tfl_objects::{TFL_CELL_SIZE, TflSprites, WORLD_PER_RENDER_UNIT};

pub(super) const OBJECT_NO_SHADOW: u32 = 0x20_0000;
pub(in crate::tfl) const TFL_FOOTPRINT_SHADE: u8 = 0x28;

pub(in crate::tfl) type RemappedStain = (StainSequence, [u8; 256]);

pub(crate) fn tfl_landscape_texels(
    tex: &mandrake_tag::collection::TerrainTexture,
) -> LandscapeTexels {
    let table = mandrake_tag::tfl::landscape_shading_table(
        &tex.palette16,
        tex.color_count,
        mandrake_tag::tfl::TFL_SHADING_LEVELS,
    );
    LandscapeTexels::with_table(tex, &table)
}

pub(super) fn tfl_deferred_tiles(
    cells: &[mandrake_tag::tfl::TflCell],
    (cell_w, cell_h): (u32, u32),
    tex_w: u32,
    tex_h: u32,
) -> crate::myth2_rig::DeferredLandscapeTiles {
    crate::myth2_rig::DeferredLandscapeTiles::from_grid(
        cell_w,
        cell_h,
        TFL_CELL_SIZE,
        tex_w,
        tex_h,
        |c, r| {
            let cell = cells.get((r * cell_w + c) as usize)?;
            let ph = f32::from(cell.physical_height) / WORLD_PER_RENDER_UNIT;
            let dh = f32::from(crate::tfl_landscape::drawn_height(cell)) / WORLD_PER_RENDER_UNIT;
            Some((ph.min(dh), ph.max(dh)))
        },
    )
}

pub(super) struct TflGround {
    pub(super) stains: TflStains,
    pub(super) texture: mandrake_render::LandscapeTexture,
    pub(super) static_shadows: Vec<ObjectShadow>,
    pub(super) dynamic_shadows: Vec<ObjectShadow>,
    pub(super) baked_shadow_scale_256: u16,
    pub(super) static_grid: crate::myth2_rig::StaticShadowGridCache,
    pub(super) overlay_diff_scratch: mandrake_view::landscape::OverlayDiffScratch,
    pub(super) upload: crate::myth2_rig::LandscapeUpload,
    pub(super) deferred_tiles: crate::myth2_rig::DeferredLandscapeTiles,
    pub(super) pending_dirty: Vec<mandrake_view::landscape::PixelRect>,
    pub(super) dirty_scratch: Vec<mandrake_view::landscape::PixelRect>,
}

impl TflGround {
    pub(super) fn paint(
        &mut self,
        map: &TflMap,
        replay: &TflReplay,
        before_mark: &mut dyn FnMut(Option<u32>, &mut LocalRandom),
    ) {
        self.pending_dirty
            .extend(self.stains.paint(map, replay, before_mark));
    }

    pub(super) fn reset_for_jump(&mut self, map: &TflMap, rewound: bool) {
        if rewound && let Some(tex) = map.texture.as_ref() {
            let texels = tfl_landscape_texels(tex);
            let (w, h) = (texels.width, texels.height);
            self.stains = TflStains::new(map, texels);
            self.static_shadows.clear();
            self.dynamic_shadows.clear();
            self.static_grid = crate::myth2_rig::StaticShadowGridCache::default();
            self.deferred_tiles = tfl_deferred_tiles(
                &map.tfl_mesh.cells,
                (map.tfl_mesh.cell_width, map.tfl_mesh.cell_height),
                w,
                h,
            );
            self.pending_dirty.clear();
            self.pending_dirty
                .push(mandrake_view::landscape::PixelRect {
                    x: 0,
                    y: 0,
                    width: w,
                    height: h,
                });
        } else {
            self.stains.painted = 0;
            self.stains.marks_painted = 0;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn upload_changes(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        camera: &Camera,
        scene_size: (u32, u32),
        pending_static: Option<Vec<ObjectShadow>>,
        pending_dynamic: Option<Vec<ObjectShadow>>,
        next_baked_shadow_scale: u16,
    ) {
        let prev_scale = self.baked_shadow_scale_256;
        let scale_changed = prev_scale != next_baked_shadow_scale;
        if !scale_changed
            && self.pending_dirty.is_empty()
            && pending_static.is_none()
            && pending_dynamic.is_none()
            && !self.deferred_tiles.has_deferred()
        {
            return;
        }
        self.baked_shadow_scale_256 = next_baked_shadow_scale;
        let texels = &mut self.stains.texels;
        let (w, h) = (texels.width, texels.height);
        let mut dirty = std::mem::take(&mut self.dirty_scratch);
        dirty.clear();
        dirty.append(&mut self.pending_dirty);

        match pending_static {
            Some(new_static) => {
                if scale_changed
                    || !crate::myth2_rig::shadows_equal_scaled(
                        &self.static_shadows,
                        prev_scale,
                        &new_static,
                        next_baked_shadow_scale,
                    )
                {
                    let old_s: Vec<ShadeOverlay<'_>> = self
                        .static_shadows
                        .iter()
                        .map(|s| s.overlay_scaled(prev_scale))
                        .collect();
                    let new_s: Vec<ShadeOverlay<'_>> = new_static
                        .iter()
                        .map(|s| s.overlay_scaled(next_baked_shadow_scale))
                        .collect();
                    mandrake_view::landscape::changed_overlay_rects_into(
                        &old_s,
                        &new_s,
                        w,
                        h,
                        &mut self.overlay_diff_scratch,
                        &mut dirty,
                    );
                    drop((old_s, new_s));
                    self.static_shadows = new_static;
                    self.static_grid.valid = false;
                }
            }
            None if scale_changed => {
                let old_s: Vec<ShadeOverlay<'_>> = self
                    .static_shadows
                    .iter()
                    .map(|s| s.overlay_scaled(prev_scale))
                    .collect();
                let new_s: Vec<ShadeOverlay<'_>> = self
                    .static_shadows
                    .iter()
                    .map(|s| s.overlay_scaled(next_baked_shadow_scale))
                    .collect();
                mandrake_view::landscape::changed_overlay_rects_into(
                    &old_s,
                    &new_s,
                    w,
                    h,
                    &mut self.overlay_diff_scratch,
                    &mut dirty,
                );
                self.static_grid.valid = false;
            }
            None => {}
        }

        match pending_dynamic {
            Some(new_dynamic) => {
                if scale_changed
                    || !crate::myth2_rig::shadows_equal_scaled(
                        &self.dynamic_shadows,
                        prev_scale,
                        &new_dynamic,
                        next_baked_shadow_scale,
                    )
                {
                    let old_d: Vec<ShadeOverlay<'_>> = self
                        .dynamic_shadows
                        .iter()
                        .map(|s| s.overlay_scaled(prev_scale))
                        .collect();
                    let new_d: Vec<ShadeOverlay<'_>> = new_dynamic
                        .iter()
                        .map(|s| s.overlay_scaled(next_baked_shadow_scale))
                        .collect();
                    mandrake_view::landscape::changed_overlay_rects_into(
                        &old_d,
                        &new_d,
                        w,
                        h,
                        &mut self.overlay_diff_scratch,
                        &mut dirty,
                    );
                    drop((old_d, new_d));
                    self.dynamic_shadows = new_dynamic;
                }
            }
            None if scale_changed => {
                let old_d: Vec<ShadeOverlay<'_>> = self
                    .dynamic_shadows
                    .iter()
                    .map(|s| s.overlay_scaled(prev_scale))
                    .collect();
                let new_d: Vec<ShadeOverlay<'_>> = self
                    .dynamic_shadows
                    .iter()
                    .map(|s| s.overlay_scaled(next_baked_shadow_scale))
                    .collect();
                mandrake_view::landscape::changed_overlay_rects_into(
                    &old_d,
                    &new_d,
                    w,
                    h,
                    &mut self.overlay_diff_scratch,
                    &mut dirty,
                );
            }
            None => {}
        }

        self.deferred_tiles
            .filter_dirty(&mut dirty, camera, scene_size);

        if !dirty.is_empty() {
            self.static_grid
                .ensure(&self.static_shadows, w, h, next_baked_shadow_scale, false);
            let dynamic_overlays: Vec<ShadeOverlay<'_>> = self
                .dynamic_shadows
                .iter()
                .map(|s| s.overlay_scaled(next_baked_shadow_scale))
                .collect();
            self.upload.clear();
            let upload = &mut self.upload;
            let static_shadows = &self.static_shadows;
            texels.rebuild_regions_with_static(
                &mut dirty,
                &self.static_grid.grid,
                |i| static_shadows[i].overlay_scaled(next_baked_shadow_scale),
                &dynamic_overlays,
                |rect, write_rgba| {
                    upload.add_with(rect, |dst, padded| write_rgba(dst, padded));
                },
            );
            upload.encode_into(device, queue, encoder, &mut self.texture);
        }

        dirty.clear();
        self.dirty_scratch = dirty;
    }
}

pub(super) fn shadow_shape_of(
    sprites: &TflSprites,
    o: &DrawnObject,
    detail: bool,
) -> Option<crate::unit_anim::ShadowSprite> {
    let seq = sprites.decoded(o)?;
    let frame = seq
        .frames
        .get(usize::try_from(o.frame).unwrap_or(0) % seq.frames.len().max(1))?;
    if detail {
        let scale = (i64::from(o.scale) * 7 / 10).clamp(0, 0xffff) as u16;
        crate::shadowgen::drawn_shadow(
            &seq.sequence,
            frame,
            &crate::shadowgen::ShadowObject {
                facing: o.facing,
                stored_view: o.view.into(),
                scale,
                flags: o.flags,
            },
        )
    } else {
        frame.shadow.clone()
    }
}

pub(crate) struct TflStains {
    pub(in crate::tfl) texels: LandscapeTexels,
    pub(in crate::tfl) sequences:
        std::collections::BTreeMap<(mandrake_common::FourCC, i16), Option<RemappedStain>>,
    pub(in crate::tfl) random: LocalRandom,
    pub(in crate::tfl) painted: usize,
    pub(in crate::tfl) marks_painted: usize,
}

impl TflStains {
    pub(crate) fn new(map: &TflMap, mut texels: LandscapeTexels) -> Self {
        match map
            .tag(b".256", map.tfl_mesh.landscape_tag)
            .and_then(|d| tag_blend_table(&d))
        {
            Some(table) => texels.set_blend_table(table),
            None => texels.prepare_stains(),
        }
        Self {
            texels,
            sequences: std::collections::BTreeMap::new(),
            random: LocalRandom::new(0),
            painted: 0,
            marks_painted: 0,
        }
    }

    pub(crate) fn paint(
        &mut self,
        map: &TflMap,
        replay: &TflReplay,
        before_mark: &mut dyn FnMut(Option<u32>, &mut LocalRandom),
    ) -> Vec<mandrake_view::landscape::PixelRect> {
        let (stains, marks) = (
            replay.stains_from(self.painted),
            replay.marks_from(self.marks_painted),
        );
        let mut dirty = Vec::new();
        if stains.is_empty() && marks.is_empty() {
            before_mark(None, &mut self.random);
            return dirty;
        }
        let sim = replay.sim();
        let is_media = |x: i32, y: i32| sim.is_some_and(|s| s.media_pixel(x, y).unwrap_or(false));
        let (mut si, mut mi) = (0usize, 0usize);
        loop {
            let stain_next = match (stains.get(si), marks.get(mi)) {
                (Some(s), Some(m)) => s.order < m.order(),
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => break,
            };
            if stain_next {
                before_mark(Some(stains[si].order), &mut self.random);
                dirty.extend(self.paint_stain(map, &stains[si], &is_media));
                si += 1;
            } else {
                before_mark(Some(marks[mi].order()), &mut self.random);
                dirty.extend(self.paint_mark(&marks[mi], &is_media));
                mi += 1;
            }
        }
        before_mark(None, &mut self.random);
        info!(
            "TFL marks: {} stains, {} blood and footprints painted at tick {}",
            si,
            mi,
            replay.tick()
        );
        self.painted += si;
        self.marks_painted += mi;
        dirty
    }

    pub(super) fn paint_stain(
        &mut self,
        map: &TflMap,
        s: &mandrake_tfl_sim::stains::Stain,
        is_media: &dyn Fn(i32, i32) -> bool,
    ) -> Option<mandrake_view::landscape::PixelRect> {
        let collection = s.collection?;
        let texels = &self.texels;
        let stain = self
            .sequences
            .entry((collection, s.sequence))
            .or_insert_with(|| {
                let stain = map
                    .tag(b".256", collection)
                    .and_then(|d| CollectionTag::from_bytes_tfl(&d).ok())
                    .and_then(|c| StainSequence::from_collection(&c, s.sequence as usize))?;
                let remap = texels.stain_remap(&stain.color_table);
                Some((stain, remap))
            });
        let (bitmap, remap) = stain
            .as_ref()
            .and_then(|(st, remap)| Some((st.bitmap(s.random)?, remap)))?;
        let mirror = crate::landscape_edit::stain_mirror(&mut self.random);
        self.texels
            .apply_stain_remapped(bitmap, remap, (s.world[0], s.world[1]), mirror, is_media)
    }

    pub(super) fn paint_mark(
        &mut self,
        mark: &mandrake_tfl_sim::stains::Mark,
        is_media: &dyn Fn(i32, i32) -> bool,
    ) -> Option<mandrake_view::landscape::PixelRect> {
        let random = &mut self.random;
        match mark {
            mandrake_tfl_sim::stains::Mark::Blood(b) => {
                self.texels
                    .bloody_mesh((b.world[0], b.world[1]), is_media, &mut || {
                        random.next_u16()
                    })
            }
            mandrake_tfl_sim::stains::Mark::Footprint(f) => {
                self.texels
                    .footstep_above(f.world, TFL_FOOTPRINT_SHADE, &mut || random.next_u16())
            }
        }
    }
}

pub(in crate::tfl) fn tag_blend_table(data: &[u8]) -> Option<Vec<u8>> {
    let word = |at: usize| {
        data.get(at..at + 4)
            .map(|b| i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    };
    let (count, offset) = (word(0xa0)?, usize::try_from(word(0xa4)?).ok()?);
    let start = mandrake_tag::collection::TerrainTexture::HDR + offset;
    (count != 0)
        .then(|| data.get(start..start + (1 << 16)))
        .flatten()
        .map(<[u8]>::to_vec)
}

pub(super) fn tfl_ground_height_at(
    (cols, rows): (u32, u32),
    cell_flags: &[mandrake_tag::tfl::TflCell],
    x: f32,
    z: f32,
) -> f32 {
    if cols == 0 || rows == 0 || cell_flags.len() < (cols * rows) as usize {
        return 0.0;
    }
    let half_w = cols as f32 * TFL_CELL_SIZE * 0.5;
    let half_d = rows as f32 * TFL_CELL_SIZE * 0.5;
    let col = ((half_w - x) / TFL_CELL_SIZE).clamp(0.0, (cols - 1) as f32);
    let row = ((z + half_d) / TFL_CELL_SIZE).clamp(0.0, (rows - 1) as f32);
    let c0 = (col.floor() as u32).min(cols - 1);
    let r0 = (row.floor() as u32).min(rows - 1);
    let c1 = (c0 + 1).min(cols - 1);
    let r1 = (r0 + 1).min(rows - 1);
    let fc = col - c0 as f32;
    let fr = row - r0 as f32;
    let height = |c: u32, r: u32| {
        f32::from(crate::tfl_landscape::drawn_height(
            &cell_flags[(r * cols + c) as usize],
        )) / WORLD_PER_RENDER_UNIT
    };
    let h00 = height(c0, r0);
    let h10 = height(c1, r0);
    let h01 = height(c0, r1);
    let h11 = height(c1, r1);
    let top = h00 + (h10 - h00) * fc;
    let bot = h01 + (h11 - h01) * fc;
    top + (bot - top) * fr
}
