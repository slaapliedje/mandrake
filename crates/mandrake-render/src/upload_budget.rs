use std::collections::VecDeque;

pub const DEFAULT_STREAM_BUDGET_MB: f32 = 4.0;
pub const STREAM_BUDGET_MB_MIN: f32 = 0.5;
pub const STREAM_BUDGET_MB_MAX: f32 = 64.0;
pub const DEFAULT_STREAM_BUDGET_BYTES: usize = 4 * 1024 * 1024;
pub const DEFAULT_MAX_UPLOADS_PER_FRAME: usize = 32;
pub const DEFAULT_MAX_UPLOAD_MS_PER_FRAME: f32 = 0.75;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum UploadPriority {
    Low = 0,
    #[default]
    Normal = 1,
    High = 2,
    Immediate = 3,
}

impl UploadPriority {
    pub const ALL_DESC: [Self; 4] = [Self::Immediate, Self::High, Self::Normal, Self::Low];

    const fn bucket(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UploadBudgetConfig {
    pub max_bytes_per_frame: usize,
    pub max_uploads_per_frame: usize,
    pub max_ms_per_frame: f32,
}

impl Default for UploadBudgetConfig {
    fn default() -> Self {
        Self {
            max_bytes_per_frame: DEFAULT_STREAM_BUDGET_BYTES,
            max_uploads_per_frame: DEFAULT_MAX_UPLOADS_PER_FRAME,
            max_ms_per_frame: DEFAULT_MAX_UPLOAD_MS_PER_FRAME,
        }
    }
}

impl UploadBudgetConfig {
    pub fn from_budget_mb(mb: f32) -> Self {
        let clamped_mb = if mb.is_finite() {
            mb.clamp(STREAM_BUDGET_MB_MIN, STREAM_BUDGET_MB_MAX)
        } else {
            DEFAULT_STREAM_BUDGET_MB
        };
        let bytes = (f64::from(clamped_mb) * 1024.0 * 1024.0).round() as usize;
        let scaled_ms = (DEFAULT_MAX_UPLOAD_MS_PER_FRAME * (clamped_mb / DEFAULT_STREAM_BUDGET_MB))
            .max(DEFAULT_MAX_UPLOAD_MS_PER_FRAME);
        Self {
            max_bytes_per_frame: bytes.max(1),
            max_uploads_per_frame: DEFAULT_MAX_UPLOADS_PER_FRAME,
            max_ms_per_frame: scaled_ms,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StreamingStats {
    pub queued_decodes: usize,
    pub pending_uploads: usize,
    pub completed_uploads: u64,
    pub bytes_uploaded_total: u64,
    pub bytes_uploaded_last_frame: u64,
    pub last_frame_upload_ms: f32,
    pub hd_upgrades_completed: u64,
    pub detail_layers_completed: u64,
    pub budget_deferrals: u64,
}

impl StreamingStats {
    pub fn begin_frame(&mut self) {
        self.bytes_uploaded_last_frame = 0;
        self.last_frame_upload_ms = 0.0;
    }

    pub fn record_drain(
        &mut self,
        report: &DrainReport,
        queued_decodes: usize,
        pending_uploads: usize,
    ) {
        self.queued_decodes = queued_decodes;
        self.pending_uploads = pending_uploads;
        self.completed_uploads = self.completed_uploads.saturating_add(report.uploads as u64);
        self.bytes_uploaded_total = self
            .bytes_uploaded_total
            .saturating_add(report.bytes as u64);
        self.bytes_uploaded_last_frame = report.bytes as u64;
        self.last_frame_upload_ms = report.elapsed_ms;
        if report.deferred {
            self.budget_deferrals = self.budget_deferrals.saturating_add(1);
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DrainReport {
    pub uploads: usize,
    pub bytes: usize,
    pub elapsed_ms: f32,
    pub remaining: usize,
    pub deferred: bool,
}

#[derive(Debug)]
pub struct BudgetedUploadQueue<T> {
    buckets: [VecDeque<T>; 4],
}

impl<T> Default for BudgetedUploadQueue<T> {
    fn default() -> Self {
        Self {
            buckets: std::array::from_fn(|_| VecDeque::new()),
        }
    }
}

impl<T> BudgetedUploadQueue<T> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, priority: UploadPriority, item: T) {
        self.buckets[priority.bucket()].push_back(item);
    }

    pub fn len(&self) -> usize {
        self.buckets.iter().map(VecDeque::len).sum()
    }

    pub fn len_for(&self, priority: UploadPriority) -> usize {
        self.buckets[priority.bucket()].len()
    }

    pub fn is_empty(&self) -> bool {
        self.buckets.iter().all(VecDeque::is_empty)
    }

    pub fn clear(&mut self) {
        for bucket in &mut self.buckets {
            bucket.clear();
        }
    }

    pub fn peek_priority(&self) -> Option<UploadPriority> {
        UploadPriority::ALL_DESC
            .into_iter()
            .find(|&p| !self.buckets[p.bucket()].is_empty())
    }

    pub fn pop_next(&mut self) -> Option<(UploadPriority, T)> {
        for priority in UploadPriority::ALL_DESC {
            if let Some(item) = self.buckets[priority.bucket()].pop_front() {
                return Some((priority, item));
            }
        }
        None
    }

    pub fn drain_within_budget(
        &mut self,
        config: &UploadBudgetConfig,
        mut upload_fn: impl FnMut(T) -> usize,
    ) -> DrainReport {
        if self.is_empty() {
            return DrainReport::default();
        }
        #[cfg(not(target_arch = "wasm32"))]
        let started = std::time::Instant::now();
        let count_limit = config.max_uploads_per_frame.max(1);
        let mut uploads = 0usize;
        let mut bytes = 0usize;
        let mut deferred = false;

        while let Some((_, item)) = self.pop_next() {
            bytes = bytes.saturating_add(upload_fn(item));
            uploads += 1;

            if self.is_empty() {
                break;
            }
            if uploads >= count_limit || bytes >= config.max_bytes_per_frame {
                deferred = true;
                break;
            }
            #[cfg(not(target_arch = "wasm32"))]
            if config.max_ms_per_frame > 0.0
                && started.elapsed().as_secs_f32() * 1000.0 >= config.max_ms_per_frame
            {
                deferred = true;
                break;
            }
        }

        #[cfg(not(target_arch = "wasm32"))]
        let elapsed_ms = started.elapsed().as_secs_f32() * 1000.0;
        #[cfg(target_arch = "wasm32")]
        let elapsed_ms = 0.0;

        DrainReport {
            uploads,
            bytes,
            elapsed_ms,
            remaining: self.len(),
            deferred,
        }
    }

    pub fn drain_all(&mut self, mut upload_fn: impl FnMut(T) -> usize) -> DrainReport {
        if self.is_empty() {
            return DrainReport::default();
        }
        #[cfg(not(target_arch = "wasm32"))]
        let started = std::time::Instant::now();
        let mut uploads = 0usize;
        let mut bytes = 0usize;

        while let Some((_, item)) = self.pop_next() {
            bytes = bytes.saturating_add(upload_fn(item));
            uploads += 1;
        }

        #[cfg(not(target_arch = "wasm32"))]
        let elapsed_ms = started.elapsed().as_secs_f32() * 1000.0;
        #[cfg(target_arch = "wasm32")]
        let elapsed_ms = 0.0;

        DrainReport {
            uploads,
            bytes,
            elapsed_ms,
            remaining: 0,
            deferred: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priority_ordering_drains_highest_first_and_fifo_within_level() {
        let mut q = BudgetedUploadQueue::new();
        q.push(UploadPriority::Low, ("low-1", 10));
        q.push(UploadPriority::Normal, ("norm-1", 10));
        q.push(UploadPriority::Immediate, ("imm-1", 10));
        q.push(UploadPriority::High, ("high-1", 10));
        q.push(UploadPriority::Normal, ("norm-2", 10));
        q.push(UploadPriority::High, ("high-2", 10));
        q.push(UploadPriority::Immediate, ("imm-2", 10));

        assert_eq!(q.len(), 7);
        assert_eq!(q.peek_priority(), Some(UploadPriority::Immediate));

        let mut order = Vec::new();
        let report = q.drain_all(|(name, bytes)| {
            order.push(name);
            bytes
        });

        assert_eq!(
            order,
            vec![
                "imm-1", "imm-2", "high-1", "high-2", "norm-1", "norm-2", "low-1"
            ]
        );
        assert_eq!(report.uploads, 7);
        assert_eq!(report.bytes, 70);
        assert_eq!(report.remaining, 0);
        assert!(!report.deferred);
        assert!(q.is_empty());
    }

    #[test]
    fn byte_budget_clamps_and_always_allows_at_least_one_oversized_upload() {
        let mut q = BudgetedUploadQueue::new();
        q.push(UploadPriority::High, ("oversized", 10_000));
        q.push(UploadPriority::Normal, ("second", 512));

        let cfg = UploadBudgetConfig {
            max_bytes_per_frame: 1024,
            max_uploads_per_frame: 32,
            max_ms_per_frame: 50.0,
        };

        let mut uploaded = Vec::new();
        let report1 = q.drain_within_budget(&cfg, |(name, bytes)| {
            uploaded.push(name);
            bytes
        });
        assert_eq!(uploaded, vec!["oversized"]);
        assert_eq!(report1.uploads, 1);
        assert_eq!(report1.bytes, 10_000);
        assert_eq!(report1.remaining, 1);
        assert!(report1.deferred);

        let report2 = q.drain_within_budget(&cfg, |(name, bytes)| {
            uploaded.push(name);
            bytes
        });
        assert_eq!(uploaded, vec!["oversized", "second"]);
        assert_eq!(report2.uploads, 1);
        assert_eq!(report2.bytes, 512);
        assert_eq!(report2.remaining, 0);
        assert!(!report2.deferred);
    }

    #[test]
    fn count_budget_and_deferral_stats_accumulate_across_frames() {
        let mut q = BudgetedUploadQueue::new();
        for i in 0..5 {
            q.push(UploadPriority::Normal, (i, 100));
        }

        let cfg = UploadBudgetConfig {
            max_bytes_per_frame: 1024 * 1024,
            max_uploads_per_frame: 2,
            max_ms_per_frame: 50.0,
        };

        let mut stats = StreamingStats::default();
        let mut items = Vec::new();

        stats.begin_frame();
        let r1 = q.drain_within_budget(&cfg, |(i, b)| {
            items.push(i);
            b
        });
        stats.record_drain(&r1, 3, q.len());
        assert_eq!(stats.completed_uploads, 2);
        assert_eq!(stats.pending_uploads, 3);
        assert_eq!(stats.budget_deferrals, 1);
        assert_eq!(stats.bytes_uploaded_last_frame, 200);

        stats.begin_frame();
        let r2 = q.drain_within_budget(&cfg, |(i, b)| {
            items.push(i);
            b
        });
        stats.record_drain(&r2, 1, q.len());
        assert_eq!(stats.completed_uploads, 4);
        assert_eq!(stats.pending_uploads, 1);
        assert_eq!(stats.budget_deferrals, 2);

        stats.begin_frame();
        let r3 = q.drain_within_budget(&cfg, |(i, b)| {
            items.push(i);
            b
        });
        stats.record_drain(&r3, 0, q.len());
        assert_eq!(items, vec![0, 1, 2, 3, 4]);
        assert_eq!(stats.completed_uploads, 5);
        assert_eq!(stats.bytes_uploaded_total, 500);
        assert_eq!(stats.bytes_uploaded_last_frame, 100);
        assert_eq!(stats.pending_uploads, 0);
        assert_eq!(stats.budget_deferrals, 2);
    }

    #[test]
    fn from_budget_mb_clamps_non_finite_and_bounds() {
        let low = UploadBudgetConfig::from_budget_mb(0.1);
        assert_eq!(low.max_bytes_per_frame, 512 * 1024);
        let high = UploadBudgetConfig::from_budget_mb(200.0);
        assert_eq!(high.max_bytes_per_frame, 64 * 1024 * 1024);
        let nan = UploadBudgetConfig::from_budget_mb(f32::NAN);
        assert_eq!(nan.max_bytes_per_frame, DEFAULT_STREAM_BUDGET_BYTES);
    }
}
