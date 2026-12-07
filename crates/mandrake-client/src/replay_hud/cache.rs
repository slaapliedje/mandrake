pub const CHECKPOINT_STRIDE_TICKS: u32 = 300;
pub const MAX_CHECKPOINTS: usize = 48;

#[derive(Debug, Clone)]
pub struct ReplayCheckpointCache<C> {
    entries: Vec<(u32, C)>,
    stride_ticks: u32,
    max_slots: usize,
}

impl<C> Default for ReplayCheckpointCache<C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C> ReplayCheckpointCache<C> {
    pub fn new() -> Self {
        Self::with_limits(CHECKPOINT_STRIDE_TICKS, MAX_CHECKPOINTS)
    }

    pub fn with_limits(stride_ticks: u32, max_slots: usize) -> Self {
        Self {
            entries: Vec::new(),
            stride_ticks: stride_ticks.max(1),
            max_slots: max_slots.max(2),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn stride_ticks(&self) -> u32 {
        self.stride_ticks
    }

    pub fn max_slots(&self) -> usize {
        self.max_slots
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn contains_tick(&self, tick: u32) -> bool {
        self.entries
            .binary_search_by_key(&tick, |&(t, _)| t)
            .is_ok()
    }

    pub fn should_capture(&self, tick: u32) -> bool {
        if self.contains_tick(tick) {
            return false;
        }
        tick == 0 || tick.is_multiple_of(self.stride_ticks)
    }

    pub fn capture_if_due(&mut self, tick: u32, make: impl FnOnce() -> C) -> bool {
        if !self.should_capture(tick) {
            return false;
        }
        self.insert(tick, make());
        true
    }

    pub fn insert(&mut self, tick: u32, checkpoint: C) {
        match self.entries.binary_search_by_key(&tick, |&(t, _)| t) {
            Ok(idx) => self.entries[idx].1 = checkpoint,
            Err(idx) => self.entries.insert(idx, (tick, checkpoint)),
        }
        self.enforce_cap();
    }

    pub fn get(&self, tick: u32) -> Option<&C> {
        self.entries
            .binary_search_by_key(&tick, |&(t, _)| t)
            .ok()
            .map(|idx| &self.entries[idx].1)
    }

    pub fn nearest_at_or_before(&self, target_tick: u32) -> Option<(u32, &C)> {
        let pos = self.entries.partition_point(|&(t, _)| t <= target_tick);
        pos.checked_sub(1)
            .map(|idx| (self.entries[idx].0, &self.entries[idx].1))
    }

    pub fn ticks(&self) -> impl Iterator<Item = u32> + '_ {
        self.entries.iter().map(|&(t, _)| t)
    }

    fn enforce_cap(&mut self) {
        while self.entries.len() > self.max_slots {
            // Keep tick-0 (index 0) and the newest entry pinned; thin older interior entries
            // with the smallest combined neighbor span so density degrades smoothly over long films.
            let last = self.entries.len() - 1;
            let mut best_idx = 1;
            let mut best_span = u32::MAX;
            for i in 1..last {
                let span = self.entries[i + 1].0.saturating_sub(self.entries[i - 1].0);
                if span < best_span {
                    best_span = span;
                    best_idx = i;
                }
            }
            self.entries.remove(best_idx);
        }
    }
}
