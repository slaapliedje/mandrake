use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use mandrake_common::report::hmac_sha256;

pub const MAX_IP_LRU_ENTRIES: usize = 4096;
const MAX_SPENT_NONCES: usize = 16_384;
const MAX_DEDUP_KEYS: usize = 4096;

const TEN_MINUTES_SECS: u64 = 600;
const ONE_HOUR_SECS: u64 = 3_600;
const ONE_DAY_SECS: u64 = 86_400;

pub struct ConnectionSemaphore {
    active: AtomicUsize,
    max: usize,
}

pub struct ConnectionGuard {
    sem: Arc<ConnectionSemaphore>,
}

impl ConnectionSemaphore {
    pub fn new(max: usize) -> Arc<Self> {
        Arc::new(Self {
            active: AtomicUsize::new(0),
            max,
        })
    }

    pub fn try_acquire(self: &Arc<Self>) -> Option<ConnectionGuard> {
        self.active
            .try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                (cur < self.max).then_some(cur + 1)
            })
            .ok()
            .map(|_| ConnectionGuard {
                sem: Arc::clone(self),
            })
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.sem.active.fetch_sub(1, Ordering::Release);
    }
}

pub fn is_trusted_proxy_peer(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            if v6.is_loopback() {
                return true;
            }
            if let Some(v4) = v6.to_ipv4_mapped() {
                return v4.is_loopback() || v4.is_private() || v4.is_link_local();
            }
            let seg0 = v6.segments()[0];
            let is_ula = (seg0 & 0xfe00) == 0xfc00;
            let is_link_local = (seg0 & 0xffc0) == 0xfe80;
            is_ula || is_link_local
        }
    }
}

pub fn extract_client_ip(peer: IpAddr, cf_header: Option<&str>, trust_cf_header: bool) -> IpAddr {
    if trust_cf_header
        && is_trusted_proxy_peer(peer)
        && let Some(raw) = cf_header
        && let Ok(parsed) = raw.trim().parse::<IpAddr>()
    {
        return parsed;
    }
    peer
}

struct IpWindow {
    last_seq: u64,
    timestamps: VecDeque<u64>,
}

pub struct RateLimiter {
    salt: [u8; 32],
    ip_limit_10m: usize,
    ip_limit_24h: usize,
    global_limit_1h: usize,
    global_limit_24h: usize,
    seq: u64,
    per_ip: HashMap<[u8; 32], IpWindow>,
    global: VecDeque<u64>,
}

impl RateLimiter {
    pub fn new(
        salt: [u8; 32],
        ip_limit_10m: usize,
        ip_limit_24h: usize,
        global_limit_1h: usize,
        global_limit_24h: usize,
    ) -> Self {
        Self {
            salt,
            ip_limit_10m,
            ip_limit_24h,
            global_limit_1h,
            global_limit_24h,
            seq: 0,
            per_ip: HashMap::new(),
            global: VecDeque::new(),
        }
    }

    pub fn hash_ip(&self, ip: IpAddr) -> [u8; 32] {
        hmac_sha256(&self.salt, ip.to_string().as_bytes())
    }

    pub fn tracked_ip_count(&self) -> usize {
        self.per_ip.len()
    }

    pub fn check_and_record_ip(&mut self, ip: IpAddr, now_unix: u64) -> Result<(), u64> {
        let key = self.hash_ip(ip);
        let day_cutoff = now_unix.saturating_sub(ONE_DAY_SECS);

        if let Some(entry) = self.per_ip.get_mut(&key) {
            while entry.timestamps.front().is_some_and(|&t| t <= day_cutoff) {
                entry.timestamps.pop_front();
            }
        }

        if let Some(entry) = self.per_ip.get(&key) {
            if let Some(retry) = check_window(
                &entry.timestamps,
                now_unix,
                TEN_MINUTES_SECS,
                self.ip_limit_10m,
            ) {
                return Err(retry);
            }
            if let Some(retry) =
                check_window(&entry.timestamps, now_unix, ONE_DAY_SECS, self.ip_limit_24h)
            {
                return Err(retry);
            }
        } else if self.ip_limit_10m == 0 || self.ip_limit_24h == 0 {
            return Err(60);
        }

        self.seq = self.seq.wrapping_add(1);
        let seq = self.seq;

        if !self.per_ip.contains_key(&key) && self.per_ip.len() >= MAX_IP_LRU_ENTRIES {
            self.evict_stale_or_lru(day_cutoff);
        }

        let entry = self.per_ip.entry(key).or_insert_with(|| IpWindow {
            last_seq: seq,
            timestamps: VecDeque::new(),
        });
        entry.last_seq = seq;
        entry.timestamps.push_back(now_unix);
        Ok(())
    }

    pub fn check_and_record_global(&mut self, now_unix: u64) -> Result<(), u64> {
        let day_cutoff = now_unix.saturating_sub(ONE_DAY_SECS);

        while self.global.front().is_some_and(|&t| t <= day_cutoff) {
            self.global.pop_front();
        }

        if let Some(retry) =
            check_window(&self.global, now_unix, ONE_HOUR_SECS, self.global_limit_1h)
        {
            return Err(retry);
        }
        if let Some(retry) =
            check_window(&self.global, now_unix, ONE_DAY_SECS, self.global_limit_24h)
        {
            return Err(retry);
        }

        self.global.push_back(now_unix);
        Ok(())
    }

    pub fn check_and_record(&mut self, ip: IpAddr, now_unix: u64) -> Result<(), u64> {
        let key = self.hash_ip(ip);
        let day_cutoff = now_unix.saturating_sub(ONE_DAY_SECS);

        while self.global.front().is_some_and(|&t| t <= day_cutoff) {
            self.global.pop_front();
        }
        if let Some(entry) = self.per_ip.get_mut(&key) {
            while entry.timestamps.front().is_some_and(|&t| t <= day_cutoff) {
                entry.timestamps.pop_front();
            }
        }

        if let Some(entry) = self.per_ip.get(&key) {
            if let Some(retry) = check_window(
                &entry.timestamps,
                now_unix,
                TEN_MINUTES_SECS,
                self.ip_limit_10m,
            ) {
                return Err(retry);
            }
            if let Some(retry) =
                check_window(&entry.timestamps, now_unix, ONE_DAY_SECS, self.ip_limit_24h)
            {
                return Err(retry);
            }
        } else if self.ip_limit_10m == 0 || self.ip_limit_24h == 0 {
            return Err(60);
        }

        if let Some(retry) =
            check_window(&self.global, now_unix, ONE_HOUR_SECS, self.global_limit_1h)
        {
            return Err(retry);
        }
        if let Some(retry) =
            check_window(&self.global, now_unix, ONE_DAY_SECS, self.global_limit_24h)
        {
            return Err(retry);
        }

        self.seq = self.seq.wrapping_add(1);
        let seq = self.seq;

        if !self.per_ip.contains_key(&key) && self.per_ip.len() >= MAX_IP_LRU_ENTRIES {
            self.evict_stale_or_lru(day_cutoff);
        }

        let entry = self.per_ip.entry(key).or_insert_with(|| IpWindow {
            last_seq: seq,
            timestamps: VecDeque::new(),
        });
        entry.last_seq = seq;
        entry.timestamps.push_back(now_unix);
        self.global.push_back(now_unix);
        Ok(())
    }

    fn evict_stale_or_lru(&mut self, day_cutoff: u64) {
        self.per_ip
            .retain(|_, w| w.timestamps.back().is_some_and(|&t| t > day_cutoff));
        if self.per_ip.len() >= MAX_IP_LRU_ENTRIES
            && let Some((&oldest_key, _)) = self.per_ip.iter().min_by_key(|(_, w)| w.last_seq)
        {
            self.per_ip.remove(&oldest_key);
        }
    }
}

fn check_window(
    timestamps: &VecDeque<u64>,
    now_unix: u64,
    window: u64,
    limit: usize,
) -> Option<u64> {
    if limit == 0 {
        return Some(window.min(60));
    }
    let cutoff = now_unix.saturating_sub(window);
    let mut oldest_in_window: Option<u64> = None;
    let mut count = 0usize;
    for &ts in timestamps {
        if ts > cutoff {
            if oldest_in_window.is_none() {
                oldest_in_window = Some(ts);
            }
            count += 1;
        }
    }
    if count >= limit {
        let oldest = oldest_in_window.unwrap_or(now_unix);
        let retry = oldest
            .saturating_add(window)
            .saturating_sub(now_unix)
            .max(1);
        Some(retry)
    } else {
        None
    }
}

pub struct SpentNonces {
    entries: HashMap<String, u64>,
}

impl SpentNonces {
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    pub fn check_and_mark(&mut self, nonce: &str, now_unix: u64, expires_at: u64) -> bool {
        self.entries.retain(|_, exp| *exp >= now_unix);
        if self.entries.contains_key(nonce) {
            return false;
        }
        if self.entries.len() >= MAX_SPENT_NONCES
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, exp)| **exp)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(nonce.to_owned(), expires_at);
        true
    }
}

impl Default for SpentNonces {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DedupKey {
    pub game: String,
    pub version: String,
    pub commit: String,
    pub signature: String,
}

pub struct DedupTracker {
    entries: HashMap<DedupKey, VecDeque<u64>>,
}

impl DedupTracker {
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    pub fn count_24h(&mut self, key: &DedupKey, now_unix: u64) -> usize {
        let cutoff = now_unix.saturating_sub(ONE_DAY_SECS);
        if let Some(q) = self.entries.get_mut(key) {
            while q.front().is_some_and(|&t| t <= cutoff) {
                q.pop_front();
            }
            q.len()
        } else {
            0
        }
    }

    pub fn record(&mut self, key: DedupKey, now_unix: u64) -> usize {
        let cutoff = now_unix.saturating_sub(ONE_DAY_SECS);
        if !self.entries.contains_key(&key) && self.entries.len() >= MAX_DEDUP_KEYS {
            self.entries
                .retain(|_, q| q.back().is_some_and(|&t| t > cutoff));
            if self.entries.len() >= MAX_DEDUP_KEYS
                && let Some(oldest) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, q)| q.back().copied().unwrap_or(0))
                    .map(|(k, _)| k.clone())
            {
                self.entries.remove(&oldest);
            }
        }
        let q = self.entries.entry(key).or_default();
        while q.front().is_some_and(|&t| t <= cutoff) {
            q.pop_front();
        }
        q.push_back(now_unix);
        q.len()
    }
}

impl Default for DedupTracker {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    #[test]
    fn lru_caps_tracked_ips_at_4096() {
        let mut rl = RateLimiter::new([7u8; 32], 10, 100, 100_000, 100_000);
        for i in 0u32..5_000 {
            let ip = IpAddr::V4(Ipv4Addr::from(0x0a00_0000 + i));
            assert!(rl.check_and_record(ip, 1_700_000_000).is_ok());
        }
        assert!(rl.tracked_ip_count() <= MAX_IP_LRU_ENTRIES);
        assert_eq!(rl.tracked_ip_count(), MAX_IP_LRU_ENTRIES);
    }

    #[test]
    fn trusts_cf_header_only_for_private_or_loopback_peer() {
        let loopback = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let public = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 5));
        let claimed = Some("198.51.100.42");

        assert_eq!(
            extract_client_ip(loopback, claimed, true),
            IpAddr::V4(Ipv4Addr::new(198, 51, 100, 42))
        );
        assert_eq!(extract_client_ip(loopback, claimed, false), loopback);
        assert_eq!(extract_client_ip(public, claimed, true), public);
    }

    #[test]
    fn ip_check_does_not_consume_global_quota() {
        let mut rl = RateLimiter::new([11u8; 32], 2, 10, 2, 4);
        let now = 1_700_000_000;
        for i in 0u32..20 {
            let ip = IpAddr::V4(Ipv4Addr::from(0xc633_6400 + i));
            assert!(rl.check_and_record_ip(ip, now).is_ok());
            assert!(rl.check_and_record_ip(ip, now).is_ok());
            assert!(rl.check_and_record_ip(ip, now).is_err());
        }

        assert!(rl.check_and_record_global(now).is_ok());
        assert!(rl.check_and_record_global(now).is_ok());
        assert!(rl.check_and_record_global(now).is_err());
    }
}
