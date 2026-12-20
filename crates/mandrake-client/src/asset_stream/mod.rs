mod detail;
mod hd_sprites;
mod m3;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use mandrake_common::FourCC;
use mandrake_m3_render::{DecodedTxstPart, PreparedM3DetailLayer, TxstBindGroupKey};
use mandrake_render::upload_budget::{
    BudgetedUploadQueue, DrainReport, StreamingStats, UploadBudgetConfig, UploadPriority,
};
use mandrake_tag::BoundDetailCollection;

#[allow(unused_imports)]
pub(crate) use detail::{
    LandscapeDetailJob, LandscapeDetailLayerPayload, LandscapeDetailStartPayload,
};
#[allow(unused_imports)]
pub(crate) use hd_sprites::{
    HdAtlasCellsPayload, HdBitmapChunkJob, HdBitmapTarget, HdCollectionBindJob, HdVariantTarget,
};
#[allow(unused_imports)]
pub(crate) use m3::{M3DetailDecodeJob, M3DetailStartPayload, M3TxstDecodeJob};

use detail::process_landscape_detail;
use hd_sprites::{process_bind_hd_collection, process_decode_hd_bitmap_chunk};
use m3::{process_m3_detail_map, process_m3_txst};

#[cfg(target_arch = "wasm32")]
const WASM_DECODES_PER_FRAME: usize = 2;

#[derive(Clone)]
pub(crate) struct CancelToken {
    generation: u64,
    shared_generation: Arc<AtomicU64>,
    shutdown: Arc<AtomicBool>,
}

impl CancelToken {
    pub(crate) fn is_cancelled(&self) -> bool {
        self.shutdown.load(Ordering::Acquire)
            || self.shared_generation.load(Ordering::Acquire) != self.generation
    }
}

pub(crate) enum StreamDecodeJob {
    LandscapeDetail(Box<LandscapeDetailJob>),
    BindHdCollection(Box<HdCollectionBindJob>),
    DecodeHdBitmapChunk(Box<HdBitmapChunkJob>),
    M3DetailMap(Box<M3DetailDecodeJob>),
    M3Txst(Box<M3TxstDecodeJob>),
}

impl StreamDecodeJob {
    fn has_scenery_hd(&self) -> bool {
        match self {
            Self::BindHdCollection(job) => job.bitmaps.iter().any(|b| b.is_scenery),
            Self::DecodeHdBitmapChunk(job) => job.bitmaps.iter().any(|b| b.is_scenery),
            Self::LandscapeDetail(_) | Self::M3DetailMap(_) | Self::M3Txst(_) => false,
        }
    }
}

pub(crate) enum StreamUploadPayload {
    LandscapeDetailStart(Box<LandscapeDetailStartPayload>),
    LandscapeDetailLayer(Box<LandscapeDetailLayerPayload>),
    HdCollectionBound {
        coll_id: FourCC,
        bound: Arc<BoundDetailCollection>,
    },
    HdAtlasCells(Box<HdAtlasCellsPayload>),
    M3DetailStart(Box<M3DetailStartPayload>),
    M3DetailLayer {
        batch_id: u64,
        layer: PreparedM3DetailLayer,
    },
    M3TxstReady {
        key: TxstBindGroupKey,
        decoded: Option<DecodedTxstPart>,
    },
}

impl StreamUploadPayload {
    fn is_scenery_hd(&self) -> bool {
        matches!(self, Self::HdAtlasCells(cells) if cells.is_scenery)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct StreamUploadOutcome {
    pub(crate) bytes: usize,
    pub(crate) hd_upgrade: bool,
    pub(crate) detail_layer: bool,
}

impl StreamUploadOutcome {
    pub(crate) const NONE: Self = Self {
        bytes: 0,
        hd_upgrade: false,
        detail_layer: false,
    };

    pub(crate) fn bytes_only(bytes: usize) -> Self {
        Self {
            bytes,
            hd_upgrade: false,
            detail_layer: false,
        }
    }

    pub(crate) fn hd_upgrade(bytes: usize) -> Self {
        Self {
            bytes,
            hd_upgrade: bytes > 0,
            detail_layer: false,
        }
    }

    pub(crate) fn detail_layer(bytes: usize) -> Self {
        Self {
            bytes,
            hd_upgrade: false,
            detail_layer: bytes > 0,
        }
    }
}

struct DecodeQueueState {
    by_priority: [VecDeque<(u64, StreamDecodeJob)>; 4],
    in_flight: usize,
    queued_scenery_hd: usize,
    in_flight_scenery_hd: usize,
    shutdown: bool,
}

impl DecodeQueueState {
    fn new() -> Self {
        Self {
            by_priority: std::array::from_fn(|_| VecDeque::new()),
            in_flight: 0,
            queued_scenery_hd: 0,
            in_flight_scenery_hd: 0,
            shutdown: false,
        }
    }

    fn queued_count(&self) -> usize {
        self.by_priority.iter().map(VecDeque::len).sum()
    }

    fn push(&mut self, priority: UploadPriority, generation: u64, job: StreamDecodeJob) {
        if job.has_scenery_hd() {
            self.queued_scenery_hd += 1;
        }
        self.by_priority[priority as usize].push_back((generation, job));
    }

    fn pop_next_for_flight(&mut self) -> Option<(u64, StreamDecodeJob, bool)> {
        for p in UploadPriority::ALL_DESC {
            if let Some((job_gen, job)) = self.by_priority[p as usize].pop_front() {
                let scenery_hd = job.has_scenery_hd();
                self.in_flight += 1;
                if scenery_hd {
                    self.queued_scenery_hd = self.queued_scenery_hd.saturating_sub(1);
                    self.in_flight_scenery_hd += 1;
                }
                return Some((job_gen, job, scenery_hd));
            }
        }
        None
    }

    fn finish_flight(&mut self, scenery_hd: bool) {
        self.in_flight = self.in_flight.saturating_sub(1);
        if scenery_hd {
            self.in_flight_scenery_hd = self.in_flight_scenery_hd.saturating_sub(1);
        }
    }

    fn clear_pending(&mut self) {
        for q in &mut self.by_priority {
            q.clear();
        }
        self.queued_scenery_hd = 0;
    }
}

struct SharedStream {
    generation: Arc<AtomicU64>,
    shutdown: Arc<AtomicBool>,
    decode_queue: Mutex<DecodeQueueState>,
    upload_queue: Mutex<BudgetedUploadQueue<StreamUploadPayload>>,
    pending_scenery_hd_uploads: AtomicUsize,
    #[cfg(not(target_arch = "wasm32"))]
    work_cvar: std::sync::Condvar,
    #[cfg(not(target_arch = "wasm32"))]
    idle_cvar: std::sync::Condvar,
}

impl SharedStream {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            generation: Arc::new(AtomicU64::new(1)),
            shutdown: Arc::new(AtomicBool::new(false)),
            decode_queue: Mutex::new(DecodeQueueState::new()),
            upload_queue: Mutex::new(BudgetedUploadQueue::new()),
            pending_scenery_hd_uploads: AtomicUsize::new(0),
            #[cfg(not(target_arch = "wasm32"))]
            work_cvar: std::sync::Condvar::new(),
            #[cfg(not(target_arch = "wasm32"))]
            idle_cvar: std::sync::Condvar::new(),
        })
    }

    fn token_for(&self, generation: u64) -> CancelToken {
        CancelToken {
            generation,
            shared_generation: Arc::clone(&self.generation),
            shutdown: Arc::clone(&self.shutdown),
        }
    }

    fn push_uploads(
        &self,
        token: &CancelToken,
        items: impl IntoIterator<Item = (UploadPriority, StreamUploadPayload)>,
    ) {
        if token.is_cancelled() {
            return;
        }
        let mut q = self.upload_queue.lock().unwrap_or_else(|e| e.into_inner());
        if token.is_cancelled() {
            return;
        }
        let mut scenery_added = 0usize;
        for (priority, payload) in items {
            if payload.is_scenery_hd() {
                scenery_added += 1;
            }
            q.push(priority, payload);
        }
        if scenery_added > 0 {
            self.pending_scenery_hd_uploads
                .fetch_add(scenery_added, Ordering::Release);
        }
    }

    fn push_follow_up_decodes(
        &self,
        token: &CancelToken,
        priority: UploadPriority,
        jobs: impl IntoIterator<Item = StreamDecodeJob>,
    ) {
        if token.is_cancelled() {
            return;
        }
        {
            let mut dq = self.decode_queue.lock().unwrap_or_else(|e| e.into_inner());
            if token.is_cancelled() || dq.shutdown {
                return;
            }
            for job in jobs {
                dq.push(priority, token.generation, job);
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.work_cvar.notify_all();
    }
}

pub(crate) struct AssetStreamer {
    enabled: bool,
    budget_mb: f32,
    budget: UploadBudgetConfig,
    next_batch_id: u64,
    stats: StreamingStats,
    shared: Arc<SharedStream>,
    #[cfg(not(target_arch = "wasm32"))]
    workers: Vec<std::thread::JoinHandle<()>>,
    #[cfg(not(target_arch = "wasm32"))]
    worker_count: usize,
}

impl AssetStreamer {
    pub(crate) fn new(enabled: bool, budget_mb: f32) -> Self {
        let clamped_mb = if budget_mb.is_finite() {
            budget_mb.clamp(0.5, 64.0)
        } else {
            4.0
        };
        #[cfg(not(target_arch = "wasm32"))]
        let worker_count = std::thread::available_parallelism()
            .map_or(2, usize::from)
            .clamp(2, 4);
        Self {
            enabled,
            budget_mb: clamped_mb,
            budget: UploadBudgetConfig::from_budget_mb(clamped_mb),
            next_batch_id: 1,
            stats: StreamingStats::default(),
            shared: SharedStream::new(),
            #[cfg(not(target_arch = "wasm32"))]
            workers: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            worker_count,
        }
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if enabled && self.queued_decode_count() > 0 {
            self.ensure_workers_started();
            #[cfg(not(target_arch = "wasm32"))]
            self.shared.work_cvar.notify_all();
        }
    }

    pub(crate) fn budget_mb(&self) -> f32 {
        self.budget_mb
    }

    pub(crate) fn set_budget_mb(&mut self, budget_mb: f32) {
        let clamped_mb = if budget_mb.is_finite() {
            budget_mb.clamp(0.5, 64.0)
        } else {
            4.0
        };
        self.budget_mb = clamped_mb;
        self.budget = UploadBudgetConfig::from_budget_mb(clamped_mb);
    }

    pub(crate) fn next_batch_id(&mut self) -> u64 {
        let id = self.next_batch_id;
        self.next_batch_id = self.next_batch_id.wrapping_add(1).max(1);
        id
    }

    #[cfg(test)]
    pub(crate) fn worker_count(&self) -> usize {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.worker_count
        }
        #[cfg(target_arch = "wasm32")]
        {
            0
        }
    }

    #[cfg(test)]
    pub(crate) fn spawned_worker_count(&self) -> usize {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.workers.len()
        }
        #[cfg(target_arch = "wasm32")]
        {
            0
        }
    }

    fn ensure_workers_started(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.workers.is_empty() {
            for idx in 0..self.worker_count {
                let shared = Arc::clone(&self.shared);
                match std::thread::Builder::new()
                    .name(format!("asset-stream-{idx}"))
                    .spawn(move || worker_loop(shared))
                {
                    Ok(handle) => self.workers.push(handle),
                    Err(e) => {
                        tracing::warn!("asset_stream: failed to spawn worker thread {idx}: {e}");
                    }
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn cancel_pending(&mut self) {
        self.shared.generation.fetch_add(1, Ordering::AcqRel);
        {
            let mut dq = self
                .shared
                .decode_queue
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            dq.clear_pending();
        }
        {
            let mut uq = self
                .shared
                .upload_queue
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            uq.clear();
            self.shared
                .pending_scenery_hd_uploads
                .store(0, Ordering::Release);
        }
        self.stats.queued_decodes = 0;
        self.stats.pending_uploads = 0;
    }

    pub(crate) fn submit(&mut self, priority: UploadPriority, job: StreamDecodeJob) {
        if self.enabled {
            self.ensure_workers_started();
        }
        let generation = self.shared.generation.load(Ordering::Acquire);
        {
            let mut dq = self
                .shared
                .decode_queue
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            dq.push(priority, generation, job);
            self.stats.queued_decodes = dq.queued_count() + dq.in_flight;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.enabled {
            self.shared.work_cvar.notify_one();
        }
    }

    pub(crate) fn queued_decode_count(&self) -> usize {
        let dq = self
            .shared
            .decode_queue
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        dq.queued_count() + dq.in_flight
    }

    pub(crate) fn pending_upload_count(&self) -> usize {
        let uq = self
            .shared
            .upload_queue
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        uq.len()
    }

    pub(crate) fn has_pending_scenery_hd(&self) -> bool {
        let dq_has = {
            let dq = self
                .shared
                .decode_queue
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            dq.queued_scenery_hd > 0 || dq.in_flight_scenery_hd > 0
        };
        dq_has
            || self
                .shared
                .pending_scenery_hd_uploads
                .load(Ordering::Acquire)
                > 0
    }

    pub(crate) fn is_idle(&self) -> bool {
        self.queued_decode_count() == 0 && self.pending_upload_count() == 0
    }

    pub(crate) fn stats(&self) -> StreamingStats {
        let mut s = self.stats;
        s.queued_decodes = self.queued_decode_count();
        s.pending_uploads = self.pending_upload_count();
        s
    }

    pub(crate) fn format_stats_line(
        stats: &StreamingStats,
        enabled: bool,
        budget_mb: f32,
    ) -> String {
        let total_mib = stats.bytes_uploaded_total as f64 / (1024.0 * 1024.0);
        let last_kib = stats.bytes_uploaded_last_frame as f64 / 1024.0;
        format!(
            "stream: {} (budget {:.1} MiB) | queued {} pending {} | completed {} ({:.2} MiB, last {:.1} KiB in {:.2} ms) | hd {} detail {} deferrals {}",
            if enabled { "on" } else { "off" },
            budget_mb,
            stats.queued_decodes,
            stats.pending_uploads,
            stats.completed_uploads,
            total_mib,
            last_kib,
            stats.last_frame_upload_ms,
            stats.hd_upgrades_completed,
            stats.detail_layers_completed,
            stats.budget_deferrals,
        )
    }

    #[cfg(target_arch = "wasm32")]
    fn step_inline_decodes(&self, max_steps: usize) {
        for _ in 0..max_steps {
            let next = {
                let mut dq = self
                    .shared
                    .decode_queue
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                dq.pop_next_for_flight()
            };
            let Some((job_gen, job, scenery_hd)) = next else {
                break;
            };
            let token = self.shared.token_for(job_gen);
            process_decode_job(&self.shared, &token, job);
            let mut dq = self
                .shared
                .decode_queue
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            dq.finish_flight(scenery_hd);
        }
    }

    pub(crate) fn pump_uploads(
        &mut self,
        mut upload_fn: impl FnMut(StreamUploadPayload) -> StreamUploadOutcome,
    ) -> DrainReport {
        #[cfg(target_arch = "wasm32")]
        self.step_inline_decodes(WASM_DECODES_PER_FRAME);

        self.stats.begin_frame();
        let mut hd_upgrades = 0u64;
        let mut detail_layers = 0u64;
        let mut scenery_drained = 0usize;
        let report = {
            let mut uq = self
                .shared
                .upload_queue
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if uq.is_empty() {
                DrainReport::default()
            } else {
                let report = uq.drain_within_budget(&self.budget, |payload| {
                    if payload.is_scenery_hd() {
                        scenery_drained += 1;
                    }
                    let out = upload_fn(payload);
                    if out.hd_upgrade {
                        hd_upgrades = hd_upgrades.saturating_add(1);
                    }
                    if out.detail_layer {
                        detail_layers = detail_layers.saturating_add(1);
                    }
                    out.bytes
                });
                if scenery_drained > 0 {
                    self.shared
                        .pending_scenery_hd_uploads
                        .fetch_sub(scenery_drained, Ordering::AcqRel);
                }
                report
            }
        };
        let queued = self.queued_decode_count();
        let pending = report.remaining;
        self.stats.hd_upgrades_completed =
            self.stats.hd_upgrades_completed.saturating_add(hd_upgrades);
        self.stats.detail_layers_completed = self
            .stats
            .detail_layers_completed
            .saturating_add(detail_layers);
        self.stats.record_drain(&report, queued, pending);
        report
    }

    pub(crate) fn drain_all_blocking(
        &mut self,
        mut upload_fn: impl FnMut(StreamUploadPayload) -> StreamUploadOutcome,
    ) -> DrainReport {
        #[cfg(not(target_arch = "wasm32"))]
        {
            if !self.workers.is_empty() {
                let mut dq = self
                    .shared
                    .decode_queue
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                while dq.queued_count() > 0 || dq.in_flight > 0 {
                    dq = self
                        .shared
                        .idle_cvar
                        .wait(dq)
                        .unwrap_or_else(|e| e.into_inner());
                }
            } else {
                loop {
                    let next = {
                        let mut dq = self
                            .shared
                            .decode_queue
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        dq.pop_next_for_flight()
                    };
                    let Some((job_gen, job, scenery_hd)) = next else {
                        break;
                    };
                    let token = self.shared.token_for(job_gen);
                    process_decode_job(&self.shared, &token, job);
                    let mut dq = self
                        .shared
                        .decode_queue
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    dq.finish_flight(scenery_hd);
                }
            }
        }
        #[cfg(target_arch = "wasm32")]
        self.step_inline_decodes(usize::MAX);

        self.stats.begin_frame();
        let mut hd_upgrades = 0u64;
        let mut detail_layers = 0u64;
        let mut scenery_drained = 0usize;
        let report = {
            let mut uq = self
                .shared
                .upload_queue
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let report = uq.drain_all(|payload| {
                if payload.is_scenery_hd() {
                    scenery_drained += 1;
                }
                let out = upload_fn(payload);
                if out.hd_upgrade {
                    hd_upgrades = hd_upgrades.saturating_add(1);
                }
                if out.detail_layer {
                    detail_layers = detail_layers.saturating_add(1);
                }
                out.bytes
            });
            if scenery_drained > 0 {
                self.shared
                    .pending_scenery_hd_uploads
                    .fetch_sub(scenery_drained, Ordering::AcqRel);
            }
            report
        };
        self.stats.hd_upgrades_completed =
            self.stats.hd_upgrades_completed.saturating_add(hd_upgrades);
        self.stats.detail_layers_completed = self
            .stats
            .detail_layers_completed
            .saturating_add(detail_layers);
        self.stats.record_drain(&report, 0, 0);
        report
    }
}

impl Drop for AssetStreamer {
    fn drop(&mut self) {
        self.shared.generation.fetch_add(1, Ordering::AcqRel);
        self.shared.shutdown.store(true, Ordering::Release);
        {
            let mut dq = self
                .shared
                .decode_queue
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            dq.shutdown = true;
            dq.clear_pending();
        }
        {
            let mut uq = self
                .shared
                .upload_queue
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            uq.clear();
            self.shared
                .pending_scenery_hd_uploads
                .store(0, Ordering::Release);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.shared.work_cvar.notify_all();
            for handle in self.workers.drain(..) {
                let _ = handle.join();
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn worker_loop(shared: Arc<SharedStream>) {
    loop {
        let next = {
            let mut dq = shared
                .decode_queue
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            loop {
                if dq.shutdown {
                    return;
                }
                if let Some(item) = dq.pop_next_for_flight() {
                    break item;
                }
                if dq.in_flight == 0 {
                    shared.idle_cvar.notify_all();
                }
                dq = shared.work_cvar.wait(dq).unwrap_or_else(|e| e.into_inner());
            }
        };
        let (job_gen, job, scenery_hd) = next;
        let token = shared.token_for(job_gen);
        if !token.is_cancelled() {
            process_decode_job(&shared, &token, job);
        }
        let mut dq = shared
            .decode_queue
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        dq.finish_flight(scenery_hd);
        if dq.queued_count() == 0 && dq.in_flight == 0 {
            shared.idle_cvar.notify_all();
        }
    }
}

fn process_decode_job(shared: &SharedStream, token: &CancelToken, job: StreamDecodeJob) {
    if token.is_cancelled() {
        return;
    }
    match job {
        StreamDecodeJob::LandscapeDetail(job) => process_landscape_detail(shared, token, *job),
        StreamDecodeJob::BindHdCollection(job) => process_bind_hd_collection(shared, token, *job),
        StreamDecodeJob::DecodeHdBitmapChunk(job) => {
            process_decode_hd_bitmap_chunk(shared, token, *job);
        }
        StreamDecodeJob::M3DetailMap(job) => process_m3_detail_map(shared, token, *job),
        StreamDecodeJob::M3Txst(job) => process_m3_txst(shared, token, *job),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_tag::tfl::gor::GorTagHeader;
    use mandrake_tag::{CollectionTag, DetailMap, DetailTexture, TagArchive};
    use std::collections::HashMap;

    fn make_test_archive(name: &str, tags: Vec<([u8; 4], FourCC, Vec<u8>)>) -> TagArchive {
        let entries = tags
            .into_iter()
            .map(|(group, id, payload)| {
                let header = GorTagHeader {
                    name: id.as_str().to_owned(),
                    name_bytes: [0; 32],
                    group: FourCC::new(group),
                    id,
                    reserved: 0,
                    version: 1,
                    unknown_2c: 0,
                    flags: 0,
                    offset: 0,
                    size: payload.len() as u32,
                    user_data: 0,
                };
                (header, payload)
            })
            .collect();
        TagArchive::from_tfl_tags(name, entries)
    }

    fn synthetic_dtex_bytes(w: u32, h: u32) -> Vec<u8> {
        let word0 = (w << 20) | (h << 8) | 0x3f;
        let word1 = 7u32 << 29;
        let mut stream = Vec::with_capacity(8);
        stream.extend_from_slice(&word0.to_le_bytes());
        stream.extend_from_slice(&word1.to_le_bytes());
        let mut payload = vec![0u8; 0x14 + stream.len()];
        payload[0x10..0x14].copy_from_slice(&(stream.len() as i32).to_le_bytes());
        payload[0x14..].copy_from_slice(&stream);
        payload
    }

    fn synthetic_dmap_bytes(w: u32, h: u32, dtex_ids: &[FourCC]) -> Vec<u8> {
        let cells = (w * h) as usize;
        let mut data = vec![0u8; 0x100 + 256 * 64 + cells + 4];
        let cell_offset = 0x100i32 + 256 * 64;
        data[cell_offset as usize..cell_offset as usize + cells].fill(1);
        let tri_offset = cell_offset + cells as i32;
        let mut remaining_tri = cells * 2;
        let mut pos = tri_offset as usize;
        while remaining_tri > 0 {
            let count = remaining_tri.min(128);
            data.resize(pos + 2, 0);
            data[pos] = 0x00;
            data[pos + 1] = (count - 1) as u8;
            pos += 2;
            remaining_tri -= count;
        }
        let header: [i32; 8] = [w as i32, h as i32, cell_offset, 0, tri_offset, 0, 0x100, 0];
        for (i, v) in header.iter().enumerate() {
            data[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
        }
        for entry_idx in 0..128 {
            let base = 0x100 + entry_idx * 64;
            if entry_idx > 0
                && let Some(id) = dtex_ids.get(entry_idx - 1)
            {
                data[base..base + 4].copy_from_slice(&id.0);
                data[base + 4] = 0x0f;
            } else {
                data[base..base + 4].copy_from_slice(&[0xff; 4]);
            }
        }
        data
    }

    #[test]
    fn streamer_spawns_workers_lazily_only_on_enabled_submission() {
        let mut disabled = AssetStreamer::new(false, 4.0);
        assert_eq!(disabled.spawned_worker_count(), 0);
        disabled.submit(
            UploadPriority::High,
            StreamDecodeJob::M3Txst(Box::new(M3TxstDecodeJob {
                key: (FourCC::new(*b"tx00"), None, None),
                txst_bytes: Arc::new(vec![0u8; 8]),
                priority: UploadPriority::High,
            })),
        );
        assert_eq!(disabled.spawned_worker_count(), 0);
        let report = disabled.drain_all_blocking(|_| StreamUploadOutcome::bytes_only(16));
        assert_eq!(report.uploads, 1);
        assert_eq!(disabled.spawned_worker_count(), 0);

        let mut lazy = AssetStreamer::new(true, 4.0);
        assert_eq!(lazy.spawned_worker_count(), 0);
        lazy.set_enabled(false);
        lazy.submit(
            UploadPriority::Normal,
            StreamDecodeJob::M3Txst(Box::new(M3TxstDecodeJob {
                key: (FourCC::new(*b"tx01"), None, None),
                txst_bytes: Arc::new(vec![0u8; 8]),
                priority: UploadPriority::Normal,
            })),
        );
        assert_eq!(lazy.spawned_worker_count(), 0);
        lazy.set_enabled(true);
        #[cfg(not(target_arch = "wasm32"))]
        assert_eq!(lazy.spawned_worker_count(), lazy.worker_count());
        let report2 = lazy.drain_all_blocking(|_| StreamUploadOutcome::bytes_only(16));
        assert_eq!(report2.uploads, 1);
    }

    #[test]
    fn streamer_decodes_landscape_detail_on_worker_and_drains_budgeted() {
        let _ = DetailMap::from_bytes(&[]);
        let _ = DetailTexture::from_bytes(&[]);

        let tex_id = FourCC::new(*b"dtx1");
        let map_id = FourCC::new(*b"dmp1");
        let pack = Arc::new(make_test_archive(
            "detail_pack",
            vec![
                (*b"dmap", map_id, synthetic_dmap_bytes(32, 32, &[tex_id])),
                (*b"dtex", tex_id, synthetic_dtex_bytes(4, 4)),
            ],
        ));

        let mut streamer = AssetStreamer::new(true, 4.0);
        let batch_id = streamer.next_batch_id();
        streamer.submit(
            UploadPriority::High,
            StreamDecodeJob::LandscapeDetail(Box::new(LandscapeDetailJob {
                batch_id,
                priority: UploadPriority::High,
                landscape_tag: map_id,
                submesh_w: 1,
                submesh_h: 1,
                cell_width: 32,
                cell_height: 32,
                pack_archives: vec![pack],
                fallback_dmap_blobs: Vec::new(),
                fallback_dtex_blobs: Arc::new(HashMap::new()),
                max_texture_dimension_2d: 256,
                max_texture_array_layers: 16,
            })),
        );

        let mut started = false;
        let mut uploaded_layers = 0usize;
        let report = streamer.drain_all_blocking(|payload| match payload {
            StreamUploadPayload::LandscapeDetailStart(start) => {
                assert_eq!(start.batch_id, batch_id);
                assert_eq!(start.total_to_upload, 1);
                assert_eq!(start.width, 4);
                assert_eq!(start.height, 4);
                started = true;
                StreamUploadOutcome::NONE
            }
            StreamUploadPayload::LandscapeDetailLayer(layer) => {
                assert_eq!(layer.batch_id, batch_id);
                assert_eq!(layer.layer_index, 0);
                assert!(!layer.mip_chain.is_empty());
                uploaded_layers += 1;
                StreamUploadOutcome::detail_layer(64)
            }
            _ => StreamUploadOutcome::NONE,
        });
        assert!(started);
        assert_eq!(uploaded_layers, 1);
        assert_eq!(report.uploads, 2);
        let stats = streamer.stats();
        assert_eq!(stats.detail_layers_completed, 1);
        assert_eq!(stats.queued_decodes, 0);
        assert_eq!(stats.pending_uploads, 0);
        assert!(streamer.is_idle());
    }

    #[test]
    fn streamer_resamples_2x_dmap_and_accepts_native_cells_for_tfl_mesh() {
        let tex_id = FourCC::new(*b"dtx3");
        let map_id = FourCC::new(*b"01tf");

        let megapack = Arc::new(make_test_archive(
            "megapack-tfl",
            vec![
                (*b"dmap", map_id, synthetic_dmap_bytes(64, 32, &[tex_id])),
                (*b"dtex", tex_id, synthetic_dtex_bytes(4, 4)),
            ],
        ));
        let mut streamer = AssetStreamer::new(true, 4.0);
        let batch_id = streamer.next_batch_id();
        streamer.submit(
            UploadPriority::High,
            StreamDecodeJob::LandscapeDetail(Box::new(LandscapeDetailJob {
                batch_id,
                priority: UploadPriority::High,
                landscape_tag: map_id,
                submesh_w: 2,
                submesh_h: 1,
                cell_width: 32,
                cell_height: 16,
                pack_archives: vec![megapack],
                fallback_dmap_blobs: Vec::new(),
                fallback_dtex_blobs: Arc::new(HashMap::new()),
                max_texture_dimension_2d: 256,
                max_texture_array_layers: 16,
            })),
        );

        let mut resampled_dims = None;
        streamer.drain_all_blocking(|payload| match payload {
            StreamUploadPayload::LandscapeDetailStart(start) => {
                resampled_dims = Some((start.detail.table.width, start.detail.table.height));
                assert_eq!(start.detail.textures.len(), 1);
                StreamUploadOutcome::NONE
            }
            StreamUploadPayload::LandscapeDetailLayer(_) => StreamUploadOutcome::detail_layer(64),
            _ => StreamUploadOutcome::NONE,
        });
        assert_eq!(resampled_dims, Some((32, 16)));

        let native_pack = Arc::new(make_test_archive(
            "native-tfl",
            vec![
                (*b"dmap", map_id, synthetic_dmap_bytes(32, 16, &[tex_id])),
                (*b"dtex", tex_id, synthetic_dtex_bytes(4, 4)),
            ],
        ));
        let native_batch = streamer.next_batch_id();
        streamer.submit(
            UploadPriority::High,
            StreamDecodeJob::LandscapeDetail(Box::new(LandscapeDetailJob {
                batch_id: native_batch,
                priority: UploadPriority::High,
                landscape_tag: map_id,
                submesh_w: 2,
                submesh_h: 1,
                cell_width: 32,
                cell_height: 16,
                pack_archives: vec![native_pack],
                fallback_dmap_blobs: Vec::new(),
                fallback_dtex_blobs: Arc::new(HashMap::new()),
                max_texture_dimension_2d: 256,
                max_texture_array_layers: 16,
            })),
        );

        let mut native_dims = None;
        streamer.drain_all_blocking(|payload| match payload {
            StreamUploadPayload::LandscapeDetailStart(start) => {
                native_dims = Some((start.detail.table.width, start.detail.table.height));
                assert_eq!(start.detail.textures.len(), 1);
                StreamUploadOutcome::NONE
            }
            StreamUploadPayload::LandscapeDetailLayer(_) => StreamUploadOutcome::detail_layer(64),
            _ => StreamUploadOutcome::NONE,
        });
        assert_eq!(native_dims, Some((32, 16)));
    }

    #[test]
    fn streamer_cancel_pending_discards_stale_jobs_cleanly() {
        let tex_id = FourCC::new(*b"dtx2");
        let map_id = FourCC::new(*b"dmp2");
        let pack = Arc::new(make_test_archive(
            "cancel_pack",
            vec![
                (*b"dmap", map_id, synthetic_dmap_bytes(32, 32, &[tex_id])),
                (*b"dtex", tex_id, synthetic_dtex_bytes(4, 4)),
            ],
        ));

        let mut streamer = AssetStreamer::new(true, 4.0);
        let stale_batch = streamer.next_batch_id();
        streamer.submit(
            UploadPriority::Normal,
            StreamDecodeJob::LandscapeDetail(Box::new(LandscapeDetailJob {
                batch_id: stale_batch,
                priority: UploadPriority::Normal,
                landscape_tag: map_id,
                submesh_w: 1,
                submesh_h: 1,
                cell_width: 32,
                cell_height: 32,
                pack_archives: vec![pack],
                fallback_dmap_blobs: Vec::new(),
                fallback_dtex_blobs: Arc::new(HashMap::new()),
                max_texture_dimension_2d: 256,
                max_texture_array_layers: 16,
            })),
        );
        streamer.cancel_pending();
        let report = streamer.drain_all_blocking(|_| {
            panic!("cancelled stale job must not surface after cancel_pending");
        });
        assert_eq!(report.uploads, 0);
        assert!(streamer.is_idle());
    }

    #[test]
    fn streamer_txst_decode_and_stats_formatting() {
        let mut streamer = AssetStreamer::new(true, 1.0);
        let key_low = (FourCC::new(*b"txl1"), None, None);
        let key_high = (FourCC::new(*b"txh1"), None, None);

        streamer.submit(
            UploadPriority::Low,
            StreamDecodeJob::M3Txst(Box::new(M3TxstDecodeJob {
                key: key_low,
                txst_bytes: Arc::new(vec![0u8; 8]),
                priority: UploadPriority::Low,
            })),
        );
        streamer.submit(
            UploadPriority::Immediate,
            StreamDecodeJob::M3Txst(Box::new(M3TxstDecodeJob {
                key: key_high,
                txst_bytes: Arc::new(vec![0u8; 8]),
                priority: UploadPriority::Immediate,
            })),
        );

        let mut seen = Vec::new();
        let report = streamer.drain_all_blocking(|payload| {
            if let StreamUploadPayload::M3TxstReady { key, .. } = payload {
                seen.push(key.0);
            }
            StreamUploadOutcome::bytes_only(128)
        });
        assert_eq!(seen.len(), 2);
        assert!(seen.contains(&key_high.0));
        assert!(seen.contains(&key_low.0));
        assert_eq!(report.uploads, 2);

        let line = AssetStreamer::format_stats_line(&streamer.stats(), true, 1.0);
        assert!(line.contains("stream: on (budget 1.0 MiB)"));
        assert!(line.contains("completed 2"));
    }

    #[test]
    fn streamer_binds_decodes_and_tracks_pending_scenery_hd() {
        let orig_pixels = [1u8, 1, 1, 1];
        let orig_w = 2u16;
        let orig_h = 2u16;
        let orig_dims = (u32::from(orig_w) << 16) | u32::from(orig_h);
        let orig_crc = mandrake_tag::detail_collection::myth_crc32(&orig_pixels);

        let mut coll_bytes = vec![0u8; 0x140 + 0x80 + 0x34 + orig_pixels.len()];
        coll_bytes[0x60..0x64].copy_from_slice(&1i32.to_be_bytes());
        coll_bytes[0x64..0x68].copy_from_slice(&0i32.to_be_bytes());
        let ro = 0x140;
        coll_bytes[ro + 0x40..ro + 0x44].copy_from_slice(&0x80i32.to_be_bytes());
        coll_bytes[ro + 0x44..ro + 0x48]
            .copy_from_slice(&((0x34 + orig_pixels.len()) as i32).to_be_bytes());
        coll_bytes[ro + 0x4c..ro + 0x50].copy_from_slice(&orig_dims.to_be_bytes());
        let bo = 0x140 + 0x80;
        coll_bytes[bo..bo + 2].copy_from_slice(&(orig_w as i16).to_be_bytes());
        coll_bytes[bo + 2..bo + 4].copy_from_slice(&(orig_h as i16).to_be_bytes());
        coll_bytes[bo + 6..bo + 8].copy_from_slice(&0x0020u16.to_be_bytes());
        coll_bytes[bo + 0x34..bo + 0x34 + orig_pixels.len()].copy_from_slice(&orig_pixels);

        let hd_payload = [0x00u8, 0x3e, 0xfe, 0xff, 0x00];
        let mut d256 = vec![0u8; 0x40 + 0x80 + 0x34 + hd_payload.len()];
        d256[0x08..0x0c].copy_from_slice(&1i32.to_be_bytes());
        d256[0x0c..0x10].copy_from_slice(&0i32.to_be_bytes());
        d256[0x10..0x14].copy_from_slice(&0x80i32.to_be_bytes());
        let dro = 0x40;
        d256[dro + 0x40..dro + 0x44].copy_from_slice(&0x80u32.to_be_bytes());
        d256[dro + 0x44..dro + 0x48]
            .copy_from_slice(&((0x34 + hd_payload.len()) as u32).to_be_bytes());
        d256[dro + 0x50..dro + 0x52].copy_from_slice(&1u16.to_be_bytes());
        d256[dro + 0x52..dro + 0x54].copy_from_slice(&1u16.to_be_bytes());
        d256[dro + 0x54..dro + 0x58].copy_from_slice(&orig_crc.to_be_bytes());
        d256[dro + 0x64..dro + 0x68].copy_from_slice(&orig_dims.to_be_bytes());
        let dbo = 0x40 + 0x80;
        d256[dbo..dbo + 2].copy_from_slice(&1i16.to_be_bytes());
        d256[dbo + 2..dbo + 4].copy_from_slice(&1i16.to_be_bytes());
        d256[dbo + 6..dbo + 8].copy_from_slice(&0x0020u16.to_be_bytes());
        d256[dbo + 0x10..dbo + 0x12].copy_from_slice(&14u16.to_be_bytes());
        d256[dbo + 0x34..dbo + 0x34 + hd_payload.len()].copy_from_slice(&hd_payload);

        let mut palette = vec![[0u8, 0, 0, 0]; 256];
        palette[1] = [200, 40, 40, 255];
        let mut color_table = vec![[0u16; 4]; 256];
        color_table[1] = [0xc800, 0x2800, 0x2800, 0];
        let mut mask0 = [0u8; 32];
        mask0[0] = 0b0000_0010;
        let coll = Arc::new(CollectionTag {
            bitmap_count: 1,
            pixels_to_world: 10,
            palette,
            color_table,
            hue_changes: vec![mandrake_tag::collection::HueChange {
                name: "hc0".into(),
                hue_range: (0, 0),
                mask: mask0,
                min_saturation: 0,
                base_hue: 0,
                flags: 0,
            }],
            frames: vec![mandrake_tag::BitmapFrame {
                index: 0,
                name: "f0".to_string(),
                width: orig_w,
                height: orig_h,
                offset_x: 0,
                offset_y: 0,
                flags: 0x0002,
                pixel_data_offset: 0,
                pixel_data_size: orig_pixels.len(),
                pixels: Arc::from(orig_pixels.as_slice()),
                wide_pixels: Arc::default(),
            }],
            sequences: Vec::new(),
            shadow_descriptors: Vec::new(),
            sequence_instance_flags: Vec::new(),
            sequence_missing_bitmaps: Vec::new(),
        });

        let coll_id = FourCC(*b"thds");
        let mut streamer = AssetStreamer::new(false, 0.5);
        assert!(!streamer.has_pending_scenery_hd());
        streamer.submit(
            UploadPriority::High,
            StreamDecodeJob::BindHdCollection(Box::new(HdCollectionBindJob {
                coll_id,
                coll,
                coll_bytes,
                hd_sprite_packs: Vec::new(),
                extra_d256_blobs: vec![d256],
                bitmaps: vec![HdBitmapTarget {
                    bitmap_idx: 0,
                    base_atlas_idx: 0,
                    is_scenery: true,
                    variants: vec![HdVariantTarget {
                        target_colors: None,
                        atlas_indices: vec![0],
                    }],
                }],
                atlas_max_dim: 2048,
                priority: UploadPriority::High,
            })),
        );
        assert!(streamer.has_pending_scenery_hd());

        let mut bound_seen = false;
        let mut cell_seen = false;
        streamer.drain_all_blocking(|payload| match payload {
            StreamUploadPayload::HdCollectionBound { coll_id: cid, .. } => {
                assert_eq!(cid, coll_id);
                bound_seen = true;
                StreamUploadOutcome::NONE
            }
            StreamUploadPayload::HdAtlasCells(cells) => {
                assert!(cells.is_scenery);
                assert_eq!(cells.base_atlas_idx, 0);
                assert_eq!(cells.cell.orig_w, 1);
                assert_eq!(cells.cell.orig_h, 1);
                assert_eq!(cells.targets.len(), 1);
                cell_seen = true;
                StreamUploadOutcome::hd_upgrade(cells.cell.cell_rgba.len())
            }
            _ => StreamUploadOutcome::NONE,
        });
        assert!(bound_seen);
        assert!(cell_seen);
        assert!(!streamer.has_pending_scenery_hd());
        assert_eq!(streamer.stats().hd_upgrades_completed, 1);
    }
}
