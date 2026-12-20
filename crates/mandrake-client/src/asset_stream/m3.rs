use std::sync::Arc;

use mandrake_common::FourCC;
use mandrake_m3_render::{
    M3DetailStagedSpec, M3DetailUniforms, TxstBindGroupKey, decode_txst_part_with_mask_from_bytes,
    prepare_m3_detail_staging,
};
use mandrake_render::upload_budget::UploadPriority;
use mandrake_tag::MeshTag;
use mandrake_tag::m3::TxstTag;

use super::{CancelToken, SharedStream, StreamUploadPayload};

pub(crate) struct M3DetailDecodeJob {
    pub(crate) batch_id: u64,
    pub(crate) priority: UploadPriority,
    pub(crate) cell_width: u16,
    pub(crate) cell_height: u16,
    pub(crate) terrain_txst: Arc<TxstTag>,
    pub(crate) detail_txst_bytes: Vec<u8>,
    pub(crate) max_dim: u32,
    pub(crate) max_array_layers: usize,
}

pub(crate) struct M3TxstDecodeJob {
    pub(crate) key: TxstBindGroupKey,
    pub(crate) txst_bytes: Arc<Vec<u8>>,
    pub(crate) priority: UploadPriority,
}

pub(crate) struct M3DetailStartPayload {
    pub(crate) batch_id: u64,
    pub(crate) spec: M3DetailStagedSpec,
    pub(crate) final_uniforms: M3DetailUniforms,
    pub(crate) total_layers: usize,
}

pub(super) fn process_m3_detail_map(
    shared: &SharedStream,
    token: &CancelToken,
    job: M3DetailDecodeJob,
) {
    let Ok(d_txst) = TxstTag::from_bytes(&job.detail_txst_bytes) else {
        return;
    };
    if token.is_cancelled() {
        return;
    }
    let minimal_mesh = MeshTag {
        mesh_id: FourCC::new([0; 4]),
        landscape_tag: FourCC::new([0; 4]),
        media_tag: FourCC::new([0; 4]),
        submesh_w: 0,
        submesh_h: 0,
        cell_width: job.cell_width,
        cell_height: job.cell_height,
        total_cells: 0,
        mesh_offset: 0,
        mesh_size: 0,
        cells: Vec::new(),
        palette_count: 0,
        palette_offset: 0,
        marker_count: 0,
        marker_offset: 0,
        palettes: Vec::new(),
        markers: Vec::new(),
        string_list_tag: None,
        overhead_tag: None,
        pregame_story_tag: None,
        postgame_tag: None,
        next_mesh_id: None,
        landscape_shading: mandrake_tag::mesh::LandscapeShading::default(),
        reverb: None,
    };
    let Some(detail_data) =
        mandrake_view::m3::build_m3_detail_map(&minimal_mesh, &job.terrain_txst, &d_txst)
    else {
        return;
    };
    if token.is_cancelled() {
        return;
    }
    let (spec, prepared_layers) =
        prepare_m3_detail_staging(job.max_dim, job.max_array_layers, &detail_data);
    let mut final_uniforms = M3DetailUniforms {
        map_cells: [
            spec.cell_width as f32,
            spec.cell_height as f32,
            spec.count as f32,
            0.0,
        ],
        uv_basis: [[0.25, 0.0, 0.0, 0.25]; mandrake_view::m3::MAX_M3_DETAIL_LAYERS],
        uv_offset: [[0.0; 4]; mandrake_view::m3::MAX_M3_DETAIL_LAYERS],
    };
    for (i, &(basis, offset)) in spec.layer_uv[..spec.count].iter().enumerate() {
        final_uniforms.uv_basis[i] = basis;
        final_uniforms.uv_offset[i] = [offset[0], offset[1], 0.0, 0.0];
    }
    let total_layers = prepared_layers.len();
    let mut payloads = Vec::with_capacity(total_layers + 1);
    payloads.push((
        job.priority,
        StreamUploadPayload::M3DetailStart(Box::new(M3DetailStartPayload {
            batch_id: job.batch_id,
            spec,
            final_uniforms,
            total_layers,
        })),
    ));
    for layer in prepared_layers {
        payloads.push((
            job.priority,
            StreamUploadPayload::M3DetailLayer {
                batch_id: job.batch_id,
                layer,
            },
        ));
    }
    shared.push_uploads(token, payloads);
}

pub(super) fn process_m3_txst(shared: &SharedStream, token: &CancelToken, job: M3TxstDecodeJob) {
    if token.is_cancelled() {
        return;
    }
    let decoded = decode_txst_part_with_mask_from_bytes(&job.txst_bytes, job.key.1, job.key.2);
    shared.push_uploads(
        token,
        [(
            job.priority,
            StreamUploadPayload::M3TxstReady {
                key: job.key,
                decoded,
            },
        )],
    );
}
