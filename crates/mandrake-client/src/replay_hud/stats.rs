use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamArmyRow {
    pub team_index: i16,
    pub team_name: String,
    pub color: [u8; 3],
    pub alive_units: u32,
    pub total_units: u32,
    pub kills: u32,
    pub losses: u32,
    pub damage_dealt: u32,
    pub damage_taken: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct KillFeedEntry {
    pub tick: u32,
    pub victim_id: u32,
    pub victim_name: Arc<str>,
    pub victim_team: i16,
    pub victim_color: [u8; 3],
    pub killer_name: Option<Arc<str>>,
    pub killer_team: Option<i16>,
    pub killer_color: Option<[u8; 3]>,
    pub world_pos: Option<[f32; 3]>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplayStatsSnapshot {
    pub current_tick: u32,
    pub teams: Vec<TeamArmyRow>,
}

#[derive(Clone, Debug, Default)]
pub struct KillFeedLog {
    entries: Vec<KillFeedEntry>,
}

impl KillFeedLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn record(&mut self, entry: KillFeedEntry) -> bool {
        let key = (entry.tick, entry.victim_id);
        match self
            .entries
            .binary_search_by_key(&key, |e| (e.tick, e.victim_id))
        {
            Ok(_) => false,
            Err(idx) => {
                self.entries.insert(idx, entry);
                true
            }
        }
    }

    pub fn entries_up_to(&self, current_tick: u32) -> &[KillFeedEntry] {
        let end = self.entries.partition_point(|e| e.tick <= current_tick);
        &self.entries[..end]
    }

    pub fn recent_up_to(&self, current_tick: u32, limit: usize) -> Vec<&KillFeedEntry> {
        let slice = self.entries_up_to(current_tick);
        slice.iter().rev().take(limit).collect()
    }

    pub fn count_up_to(&self, current_tick: u32) -> usize {
        self.entries_up_to(current_tick).len()
    }
}
