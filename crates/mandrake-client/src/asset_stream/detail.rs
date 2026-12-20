use std::collections::HashMap;
use std::sync::Arc;

use mandrake_common::FourCC;
use mandrake_render::detail::{DetailTextures, LandscapeDetail};
use mandrake_render::upload_budget::UploadPriority;
use mandrake_tag::{DetailMap, DetailTexture, TagArchive};

use super::{CancelToken, SharedStream, StreamUploadPayload};

pub(crate) struct LandscapeDetailJob {
    pub(crate) batch_id: u64,
    pub(crate) priority: UploadPriority,
    pub(crate) landscape_tag: FourCC,
    pub(crate) submesh_w: u16,
    pub(crate) submesh_h: u16,
    pub(crate) cell_width: u16,
    pub(crate) cell_height: u16,
    pub(crate) pack_archives: Vec<Arc<TagArchive>>,
    pub(crate) fallback_dmap_blobs: Vec<Vec<u8>>,
    pub(crate) fallback_dtex_blobs: Arc<HashMap<FourCC, Vec<u8>>>,
    pub(crate) max_texture_dimension_2d: u32,
    pub(crate) max_texture_array_layers: u32,
}

pub(crate) struct LandscapeDetailStartPayload {
    pub(crate) batch_id: u64,
    pub(crate) detail: Arc<LandscapeDetail>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) layers: u32,
    pub(crate) mips: u32,
    pub(crate) total_to_upload: usize,
}

pub(crate) struct LandscapeDetailLayerPayload {
    pub(crate) batch_id: u64,
    pub(crate) layer_index: u32,
    pub(crate) mip_chain: Vec<(u32, u32, Vec<u8>)>,
}

fn read_tag_from_archives(archive: &TagArchive, group: FourCC, tag_id: FourCC) -> Option<Vec<u8>> {
    archive
        .find_tag_by_id(group, tag_id)
        .and_then(|e| archive.get_tag_data(e).ok())
}

fn resolve_dmap_bytes_list(job: &LandscapeDetailJob) -> Vec<(Option<usize>, Vec<u8>)> {
    let dmap_group = FourCC::new(*b"dmap");
    let mut out = Vec::new();
    for (idx, archive) in job.pack_archives.iter().enumerate() {
        if let Some(bytes) = read_tag_from_archives(archive, dmap_group, job.landscape_tag) {
            out.push((Some(idx), bytes));
        }
    }
    for blob in &job.fallback_dmap_blobs {
        out.push((None, blob.clone()));
    }
    out
}

pub(super) fn process_landscape_detail(
    shared: &SharedStream,
    token: &CancelToken,
    job: LandscapeDetailJob,
) {
    let dtex_group = FourCC::new(*b"dtex");
    let id = job.landscape_tag;
    let dmap_candidates = resolve_dmap_bytes_list(&job);
    let found_dmap = !dmap_candidates.is_empty();
    let mut warnings = Vec::new();
    let mut decoded_detail = None;

    for (preferred_pack, dmap_bytes) in dmap_candidates {
        if token.is_cancelled() {
            return;
        }
        let map = match DetailMap::from_bytes(&dmap_bytes) {
            Ok(map) => map,
            Err(e) => {
                warnings.push(format!(
                    "Detail textures: dmap {id}: {e}; drawing without detail"
                ));
                continue;
            }
        };
        if !map.matches_mesh_cells(
            job.submesh_w,
            job.submesh_h,
            job.cell_width,
            job.cell_height,
        ) {
            let expected_w = if job.cell_width > 0 {
                u32::from(job.cell_width)
            } else {
                u32::from(job.submesh_w) * 32
            };
            let expected_h = if job.cell_height > 0 {
                u32::from(job.cell_height)
            } else {
                u32::from(job.submesh_h) * 32
            };
            warnings.push(format!(
                "Warning: Detail map not applied because its dimensions do not match mesh \
                 (dmap {id} {}x{}, mesh {expected_w}x{expected_h} cells)",
                map.width, map.height
            ));
            continue;
        }
        let map = map.resampled_to_cells(job.cell_width, job.cell_height);
        let mut dtex_errors = Vec::new();
        let detail = LandscapeDetail::new(&map, |tex| {
            if token.is_cancelled() {
                return None;
            }
            let data = preferred_pack
                .and_then(|pi| {
                    job.pack_archives
                        .get(pi)
                        .and_then(|a| read_tag_from_archives(a, dtex_group, tex))
                })
                .or_else(|| {
                    job.pack_archives
                        .iter()
                        .enumerate()
                        .filter(|&(j, _)| Some(j) != preferred_pack)
                        .find_map(|(_, other)| read_tag_from_archives(other, dtex_group, tex))
                })
                .or_else(|| job.fallback_dtex_blobs.get(&tex).cloned())?;
            match DetailTexture::from_bytes(&data).and_then(|t| t.decode()) {
                Ok(img) => Some(img),
                Err(e) => {
                    dtex_errors.push(format!("Detail textures: dtex {tex}: {e}"));
                    None
                }
            }
        });
        if token.is_cancelled() {
            return;
        }
        if let Some(detail) = detail {
            tracing::info!(
                "Detail textures (streamed): dmap {id}, {} textures",
                detail.textures.len()
            );
            decoded_detail = Some(Arc::new(detail));
            break;
        }
        warnings.extend(dtex_errors);
        warnings.push(
            "Warning: Detail map not applied because some textures could not be found.".to_owned(),
        );
    }

    if token.is_cancelled() {
        return;
    }

    let Some(detail) = decoded_detail else {
        if !found_dmap {
            tracing::info!(
                "Detail textures: no dmap {id} for this landscape; drawing without detail"
            );
        } else {
            for message in warnings {
                tracing::warn!("{message}");
            }
        }
        return;
    };

    let (width, height, layers, mips) = DetailTextures::compute_array_layout_for_limits(
        job.max_texture_dimension_2d,
        job.max_texture_array_layers,
        &detail,
    );
    let total_to_upload = detail.textures.len().min(layers as usize);
    let mut payloads = Vec::with_capacity(total_to_upload + 1);
    payloads.push((
        job.priority,
        StreamUploadPayload::LandscapeDetailStart(Box::new(LandscapeDetailStartPayload {
            batch_id: job.batch_id,
            detail: Arc::clone(&detail),
            width,
            height,
            layers,
            mips,
            total_to_upload,
        })),
    ));
    for i in 0..total_to_upload {
        if token.is_cancelled() {
            return;
        }
        let mip_chain = detail.mip_chain_at(i, width, height);
        payloads.push((
            job.priority,
            StreamUploadPayload::LandscapeDetailLayer(Box::new(LandscapeDetailLayerPayload {
                batch_id: job.batch_id,
                layer_index: i as u32,
                mip_chain,
            })),
        ));
    }
    shared.push_uploads(token, payloads);
}
