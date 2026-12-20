use std::sync::Arc;

use mandrake_common::FourCC;
use mandrake_render::billboard::{PreparedAtlasCell, build_atlas_cell_rgba};
use mandrake_render::upload_budget::UploadPriority;
use mandrake_tag::collection::CollectionTag;
use mandrake_tag::{BoundDetailCollection, DetailCollection, TagArchive};

use super::{CancelToken, SharedStream, StreamDecodeJob, StreamUploadPayload};

const HD_CHUNK_BITMAPS: usize = 16;

#[derive(Clone)]
pub(crate) struct HdVariantTarget {
    pub(crate) target_colors: Option<Arc<[[u16; 4]]>>,
    pub(crate) atlas_indices: Vec<usize>,
}

#[derive(Clone)]
pub(crate) struct HdBitmapTarget {
    pub(crate) bitmap_idx: usize,
    pub(crate) base_atlas_idx: usize,
    pub(crate) is_scenery: bool,
    pub(crate) variants: Vec<HdVariantTarget>,
}

pub(crate) struct HdCollectionBindJob {
    pub(crate) coll_id: FourCC,
    pub(crate) coll: Arc<CollectionTag>,
    pub(crate) coll_bytes: Vec<u8>,
    pub(crate) hd_sprite_packs: Vec<Arc<TagArchive>>,
    pub(crate) extra_d256_blobs: Vec<Vec<u8>>,
    pub(crate) bitmaps: Vec<HdBitmapTarget>,
    pub(crate) atlas_max_dim: u32,
    pub(crate) priority: UploadPriority,
}

pub(crate) struct HdBitmapChunkJob {
    pub(crate) coll: Arc<CollectionTag>,
    pub(crate) bound: Arc<BoundDetailCollection>,
    pub(crate) bitmaps: Vec<HdBitmapTarget>,
    pub(crate) atlas_max_dim: u32,
    pub(crate) priority: UploadPriority,
}

pub(crate) struct HdAtlasCellsPayload {
    pub(crate) is_scenery: bool,
    pub(crate) base_atlas_idx: usize,
    pub(crate) world_size_ratio: Option<[f32; 2]>,
    pub(crate) cell: PreparedAtlasCell,
    pub(crate) targets: Vec<(usize, (i16, i16))>,
}

pub(super) fn process_bind_hd_collection(
    shared: &SharedStream,
    token: &CancelToken,
    job: HdCollectionBindJob,
) {
    let d256 = FourCC::new(*b"d256");
    let mut candidates = Vec::new();
    for archive in &job.hd_sprite_packs {
        if token.is_cancelled() {
            return;
        }
        for entry in archive.find_tags_by_subgroup(d256, job.coll_id) {
            if let Ok(bytes) = archive.get_tag_data(entry)
                && let Ok(detail) = DetailCollection::from_bytes(&bytes)
            {
                candidates.push(detail);
            }
        }
    }
    for bytes in &job.extra_d256_blobs {
        if token.is_cancelled() {
            return;
        }
        if let Ok(detail) = DetailCollection::from_bytes(bytes) {
            candidates.push(detail);
        }
    }
    if candidates.is_empty() || token.is_cancelled() {
        return;
    }
    let Some(bound) =
        BoundDetailCollection::bind_many(&candidates, &job.coll, &job.coll_bytes).map(Arc::new)
    else {
        return;
    };
    if token.is_cancelled() {
        return;
    }

    shared.push_uploads(
        token,
        [(
            UploadPriority::Immediate,
            StreamUploadPayload::HdCollectionBound {
                coll_id: job.coll_id,
                bound: Arc::clone(&bound),
            },
        )],
    );

    if !job.bitmaps.is_empty() {
        let mut chunks = Vec::new();
        for chunk in job.bitmaps.chunks(HD_CHUNK_BITMAPS) {
            chunks.push(StreamDecodeJob::DecodeHdBitmapChunk(Box::new(
                HdBitmapChunkJob {
                    coll: Arc::clone(&job.coll),
                    bound: Arc::clone(&bound),
                    bitmaps: chunk.to_vec(),
                    atlas_max_dim: job.atlas_max_dim,
                    priority: job.priority,
                },
            )));
        }
        shared.push_follow_up_decodes(token, job.priority, chunks);
    }
}

fn hd_registration_point_for(
    bound: &BoundDetailCollection,
    bitmap_idx: usize,
    frame: &mandrake_tag::BitmapFrame,
    hd_w: u16,
    hd_h: u16,
) -> (i16, i16) {
    if let Some(bref) = bound.bitmap_ref(bitmap_idx) {
        return bref.hd_registration_point(
            frame.offset_x,
            frame.offset_y,
            frame.width,
            frame.height,
            hd_w,
            hd_h,
        );
    }
    let ox = (f64::from(frame.offset_x) * f64::from(hd_w) / f64::from(frame.width.max(1))).round()
        as i16;
    let oy = (f64::from(frame.offset_y) * f64::from(hd_h) / f64::from(frame.height.max(1))).round()
        as i16;
    (ox, oy)
}

pub(super) fn process_decode_hd_bitmap_chunk(
    shared: &SharedStream,
    token: &CancelToken,
    job: HdBitmapChunkJob,
) {
    let mut batch = Vec::new();
    for target in job.bitmaps {
        if token.is_cancelled() {
            return;
        }
        let Some(frame) = job.coll.frame(target.bitmap_idx) else {
            continue;
        };
        for variant in target.variants {
            if token.is_cancelled() {
                return;
            }
            if variant.atlas_indices.is_empty() {
                continue;
            }
            let Some(hd) = job.bound.decode_for_bitmap(
                target.bitmap_idx,
                &job.coll.hue_changes,
                variant.target_colors.as_deref(),
            ) else {
                continue;
            };
            let Some(img) =
                image::RgbaImage::from_raw(u32::from(hd.width), u32::from(hd.height), hd.rgba)
            else {
                continue;
            };
            let offset = hd_registration_point_for(
                &job.bound,
                target.bitmap_idx,
                frame,
                hd.width,
                hd.height,
            );
            let cell = build_atlas_cell_rgba(&img, job.atlas_max_dim);
            let world_size_ratio = if variant.target_colors.is_none() {
                job.bound
                    .bitmap_ref(target.bitmap_idx)
                    .map(|bref| {
                        bref.world_size_ratio(frame.width, frame.height, hd.width, hd.height)
                    })
                    .filter(|&r| r != [1.0, 1.0])
            } else {
                None
            };
            let targets = variant
                .atlas_indices
                .into_iter()
                .map(|atlas_idx| (atlas_idx, offset))
                .collect();
            batch.push((
                job.priority,
                StreamUploadPayload::HdAtlasCells(Box::new(HdAtlasCellsPayload {
                    is_scenery: target.is_scenery,
                    base_atlas_idx: target.base_atlas_idx,
                    world_size_ratio,
                    cell,
                    targets,
                })),
            ));
        }
    }
    if !batch.is_empty() {
        shared.push_uploads(token, batch);
    }
}
