//! A map from unit ids (16-bit monster identifiers widened to u32) for the per-unit animation
//! state. It replaces `BTreeMap<u32, V>` where every unit is looked up several times a tick: the
//! values sit in a table indexed by id, and a sorted list of the ids present gives iteration in
//! the same ascending order as the B-tree, so nothing that walks the map changes order. On the
//! 68k a B-tree lookup cost about 3 µs; this is an index.

/// Ids must be below this (identifiers are 16 bits; it keeps the table bounded).
const DENSE: u32 = 1 << 16;

#[derive(Clone, Debug)]
pub struct IdMap<V> {
    keys: Vec<u32>,
    /// The value for id `base + i` at index `i`: the slots start at the lowest id seen, since
    /// unit ids start well above 0 (about 10,000 in a film).
    slots: Vec<Option<V>>,
    base: u32,
    /// The sorted id list from before the last `clear`, for `sort_keys` to reuse when the map is
    /// refilled with the same ids (each tick refills the per-unit maps from a hash map, and the
    /// set of units seldom changes).
    spare: Vec<u32>,
    /// `insert_unsorted` has put `keys` out of order since the last `sort_keys`.
    unsorted: bool,
}

impl<V> Default for IdMap<V> {
    fn default() -> Self {
        Self {
            keys: Vec::new(),
            slots: Vec::new(),
            base: 0,
            spare: Vec::new(),
            unsorted: false,
        }
    }
}

impl<V: PartialEq> PartialEq for IdMap<V> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().zip(other.iter()).all(|(a, b)| a == b)
    }
}

impl<V> IdMap<V> {
    pub fn new() -> Self {
        Self::default()
    }

    /// The slot index of an id that may be absent (below `base` wraps to a large index).
    #[inline]
    fn at(&self, id: u32) -> usize {
        id.wrapping_sub(self.base) as usize
    }

    /// The slot index for an id about to be stored, growing the slots to hold it.
    fn slot_for(&mut self, id: u32) -> usize {
        assert!(id < DENSE, "unit id {id} out of range");
        if self.slots.is_empty() {
            self.base = id;
        } else if id < self.base {
            let more = (self.base - id) as usize;
            self.slots
                .splice(0..0, core::iter::repeat_with(|| None).take(more));
            self.base = id;
        }
        let at = (id - self.base) as usize;
        if at >= self.slots.len() {
            self.slots.resize_with(at + 1, || None);
        }
        at
    }

    #[inline]
    pub fn get(&self, id: &u32) -> Option<&V> {
        self.slots.get(self.at(*id))?.as_ref()
    }

    #[inline]
    pub fn get_mut(&mut self, id: &u32) -> Option<&mut V> {
        let at = self.at(*id);
        self.slots.get_mut(at)?.as_mut()
    }

    #[inline]
    pub fn contains_key(&self, id: &u32) -> bool {
        self.get(id).is_some()
    }

    pub fn insert(&mut self, id: u32, value: V) -> Option<V> {
        let at = self.slot_for(id);
        let old = self.slots[at].replace(value);
        if old.is_none() {
            // New ids mostly arrive in ascending order: check the end before searching.
            match self.keys.last() {
                Some(&last) if last > id => {
                    let pos = self.keys.partition_point(|&k| k < id);
                    self.keys.insert(pos, id);
                }
                _ => self.keys.push(id),
            }
        }
        old
    }

    /// `insert` without keeping the id list in order, for filling a cleared map from an unordered
    /// source (a hash map's values); call `sort_keys` once after the last before the map is
    /// read. Each out-of-order `insert` searches and shifts the list.
    pub fn insert_unsorted(&mut self, id: u32, value: V) -> Option<V> {
        let at = self.slot_for(id);
        let old = self.slots[at].replace(value);
        if old.is_none() {
            self.keys.push(id);
            self.unsorted = true;
        }
        old
    }

    /// Puts the id list back in ascending order after `insert_unsorted`. Two 8-bit radix passes
    /// (ids are below 65536): the GCC backend turns each swap in core's sorts into a memmove call
    /// on the 68k, which made a sort of a few dozen ids cost thousands of cycles.
    pub fn sort_keys(&mut self) {
        self.unsorted = false;
        let n = self.keys.len();
        // The same ids as before the last clear: that list, already in order.
        if self.spare.len() == n
            && self
                .spare
                .iter()
                .all(|&k| self.slots.get(self.at(k)).is_some_and(Option::is_some))
        {
            core::mem::swap(&mut self.keys, &mut self.spare);
            return;
        }
        if n < 2 {
            return;
        }
        let mut tmp = vec![0u32; n];
        for shift in [0u32, 8] {
            let mut count = [0u32; 257];
            for &k in &self.keys {
                count[((k >> shift) & 0xff) as usize + 1] += 1;
            }
            for i in 0..256 {
                count[i + 1] += count[i];
            }
            for &k in &self.keys {
                let b = ((k >> shift) & 0xff) as usize;
                tmp[count[b] as usize] = k;
                count[b] += 1;
            }
            core::mem::swap(&mut self.keys, &mut tmp);
        }
    }

    pub fn remove(&mut self, id: &u32) -> Option<V> {
        let at = self.at(*id);
        let old = self.slots.get_mut(at)?.take();
        if old.is_some() {
            let pos = self.keys.partition_point(|&k| k < *id);
            self.keys.remove(pos);
        }
        old
    }

    pub fn clear(&mut self) {
        for &k in &self.keys {
            self.slots[(k - self.base) as usize] = None;
        }
        if self.unsorted {
            self.keys.clear();
            self.unsorted = false;
        } else {
            core::mem::swap(&mut self.keys, &mut self.spare);
            self.keys.clear();
        }
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn keys(&self) -> impl DoubleEndedIterator<Item = &u32> + '_ {
        self.keys.iter()
    }

    pub fn values(&self) -> impl DoubleEndedIterator<Item = &V> + '_ {
        self.keys.iter().map(|&k| {
            self.slots[(k - self.base) as usize]
                .as_ref()
                .expect("a listed id has a value")
        })
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (&u32, &V)> + '_ {
        self.keys.iter().map(|k| {
            (
                k,
                self.slots[(*k - self.base) as usize]
                    .as_ref()
                    .expect("a listed id has a value"),
            )
        })
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&u32, &mut V)> + '_ {
        let slots = self.slots.as_mut_ptr();
        let n = self.slots.len();
        let base = self.base;
        self.keys.iter().map(move |k| {
            let i = (*k - base) as usize;
            assert!(i < n);
            // SAFETY: the keys are distinct and in range, so each slot is lent out once.
            let v = unsafe { &mut *slots.add(i) };
            (k, v.as_mut().expect("a listed id has a value"))
        })
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut V> + '_ {
        self.iter_mut().map(|(_, v)| v)
    }

    /// Keep the entries for which `keep` is true, visiting them in ascending id order.
    pub fn retain(&mut self, mut keep: impl FnMut(&u32, &mut V) -> bool) {
        let slots = &mut self.slots;
        let base = self.base;
        self.keys.retain(|&k| {
            let slot = &mut slots[(k - base) as usize];
            let kept = keep(&k, slot.as_mut().expect("a listed id has a value"));
            if !kept {
                *slot = None;
            }
            kept
        });
    }

    pub fn entry(&mut self, id: u32) -> Entry<'_, V> {
        Entry { map: self, id }
    }
}

pub struct Entry<'a, V> {
    map: &'a mut IdMap<V>,
    id: u32,
}

impl<'a, V> Entry<'a, V> {
    pub fn or_insert_with(self, make: impl FnOnce() -> V) -> &'a mut V {
        if !self.map.contains_key(&self.id) {
            self.map.insert(self.id, make());
        }
        self.map.get_mut(&self.id).expect("just inserted")
    }

    pub fn or_insert(self, value: V) -> &'a mut V {
        self.or_insert_with(|| value)
    }

    pub fn or_default(self) -> &'a mut V
    where
        V: Default,
    {
        self.or_insert_with(V::default)
    }
}

impl<V> FromIterator<(u32, V)> for IdMap<V> {
    fn from_iter<I: IntoIterator<Item = (u32, V)>>(iter: I) -> Self {
        let mut m = Self::new();
        m.extend(iter);
        m
    }
}

impl<V> Extend<(u32, V)> for IdMap<V> {
    fn extend<I: IntoIterator<Item = (u32, V)>>(&mut self, iter: I) {
        for (k, v) in iter {
            self.insert(k, v);
        }
    }
}

impl<'a, V> IntoIterator for &'a IdMap<V> {
    type Item = (&'a u32, &'a V);
    type IntoIter = Box<dyn DoubleEndedIterator<Item = (&'a u32, &'a V)> + 'a>;

    fn into_iter(self) -> Self::IntoIter {
        Box::new(self.iter())
    }
}

impl<V> std::ops::Index<&u32> for IdMap<V> {
    type Output = V;

    fn index(&self, id: &u32) -> &V {
        self.get(id).expect("no entry for this id")
    }
}

/// Sorts `v` by a unit id, stably: the same order as `sort_by_key(id)`. Two 8-bit radix passes
/// when every id is below 65536 (unit ids are 16-bit), else `sort_by_key`. On the 68k the GCC
/// backend turns each swap in core's sorts into a memmove call.
pub fn sort_by_id<T: Copy>(v: &mut Vec<T>, id: impl Fn(&T) -> u32) {
    if v.len() < 2 || v.windows(2).all(|w| id(&w[0]) <= id(&w[1])) {
        return;
    }
    if v.iter().any(|t| id(t) >= DENSE) {
        v.sort_by_key(|t| id(t));
        return;
    }
    let mut tmp = v.clone();
    for shift in [0u32, 8] {
        let mut count = [0u32; 257];
        for t in v.iter() {
            count[((id(t) >> shift) & 0xff) as usize + 1] += 1;
        }
        for i in 0..256 {
            count[i + 1] += count[i];
        }
        for t in v.iter() {
            let b = ((id(t) >> shift) & 0xff) as usize;
            tmp[count[b] as usize] = *t;
            count[b] += 1;
        }
        core::mem::swap(v, &mut tmp);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn slots_start_at_the_lowest_id() {
        let mut m = IdMap::new();
        m.insert(10_198, 'a');
        m.insert(10_131, 'b');
        m.insert_unsorted(10_200, 'c');
        m.insert_unsorted(7, 'd');
        m.sort_keys();
        assert!(m.slots.len() <= 10_200 - 7 + 1);
        assert_eq!(m.get(&7), Some(&'d'));
        assert_eq!(m.get(&10_131), Some(&'b'));
        assert_eq!(m.get(&6), None);
        assert_eq!(m.get(&10_201), None);
        assert_eq!(
            m.keys().copied().collect::<Vec<_>>(),
            [7, 10_131, 10_198, 10_200]
        );
        assert_eq!(m.remove(&10_131), Some('b'));
        m.retain(|&k, _| k != 7);
        assert_eq!(
            m.iter().map(|(&k, &v)| (k, v)).collect::<Vec<_>>(),
            [(10_198, 'a'), (10_200, 'c')]
        );
        m.clear();
        assert!(m.is_empty());
        m.insert(3, 'e');
        assert_eq!(m.get(&3), Some(&'e'));
        assert_eq!(m.values().copied().collect::<Vec<_>>(), ['e']);
    }

    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn refills_reuse_the_sorted_ids_only_when_they_match() {
        let mut m: IdMap<u32> = IdMap::new();
        let fills: [&[u32]; 5] = [
            &[30, 4, 900, 12],
            &[12, 900, 30, 4],
            &[12, 900, 31, 4],
            &[4, 12, 31],
            &[31, 12, 4, 900, 7],
        ];
        for ids in fills {
            m.clear();
            for &id in ids {
                m.insert_unsorted(id, id * 2);
            }
            m.sort_keys();
            let mut want = ids.to_vec();
            want.sort_unstable();
            assert_eq!(m.keys().copied().collect::<Vec<_>>(), want, "{ids:?}");
            assert!(want.iter().all(|k| m.get(k) == Some(&(k * 2))));
        }
        // Cleared while out of order: the next fill is sorted afresh.
        m.clear();
        m.insert_unsorted(5, 0);
        m.insert_unsorted(1, 0);
        m.clear();
        for id in [9, 3] {
            m.insert_unsorted(id, 0);
        }
        m.sort_keys();
        assert_eq!(m.keys().copied().collect::<Vec<_>>(), [3, 9]);
    }

    #[test]
    fn sort_by_id_matches_a_stable_sort() {
        let mut x = 99u32;
        let mut v: Vec<(u32, u32)> = (0..300)
            .map(|n| {
                x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
                ((x >> 8) % 700, n)
            })
            .collect();
        let mut want = v.clone();
        want.sort_by_key(|t| t.0);
        sort_by_id(&mut v, |t| t.0);
        assert_eq!(v, want);
        let mut big = vec![(70_000u32, 0u32), (5, 1), (70_000, 2), (5, 3)];
        sort_by_id(&mut big, |t| t.0);
        assert_eq!(big, vec![(5, 1), (5, 3), (70_000, 0), (70_000, 2)]);
    }

    #[test]
    fn unsorted_inserts_then_sort_match_ordered_inserts() {
        let ids = [40u32, 7, 300, 7, 12, 65535, 0];
        let (mut a, mut b) = (IdMap::new(), IdMap::new());
        for (n, &id) in ids.iter().enumerate() {
            a.insert(id, n);
            b.insert_unsorted(id, n);
        }
        b.sort_keys();
        assert_eq!(a, b);
        assert_eq!(a.keys().collect::<Vec<_>>(), b.keys().collect::<Vec<_>>());
    }

    #[test]
    fn behaves_as_a_btree_map_under_mixed_operations() {
        let mut a: IdMap<u32> = IdMap::new();
        let mut b: BTreeMap<u32, u32> = BTreeMap::new();
        let mut x = 12345u32;
        for step in 0..5000u32 {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let id = (x >> 8) % 300;
            match x % 7 {
                0..=2 => assert_eq!(a.insert(id, step), b.insert(id, step)),
                3 => assert_eq!(a.remove(&id), b.remove(&id)),
                4 => {
                    a.retain(|k, v| (k + *v) % 5 != 0);
                    b.retain(|k, v| (k + *v) % 5 != 0);
                }
                5 => {
                    *a.entry(id).or_insert(7) += 1;
                    *b.entry(id).or_insert(7) += 1;
                }
                _ => {
                    for (_, v) in a.iter_mut() {
                        *v ^= 1;
                    }
                    for v in b.values_mut() {
                        *v ^= 1;
                    }
                }
            }
            assert_eq!(a.get(&id), b.get(&id));
            assert_eq!(a.len(), b.len());
        }
        assert!(
            a.iter()
                .map(|(k, v)| (*k, *v))
                .eq(b.iter().map(|(k, v)| (*k, *v)))
        );
        a.clear();
        assert!(a.is_empty() && a.get(&5).is_none());
    }
}
