//! A map from small sequence indices to values, stored by index.
//!
//! A unit's sequence indices are its collection's (a few dozen at most), and the sprite code looks
//! them up several times per unit per frame. A `BTreeMap` lookup costs a few microseconds on the
//! Apollo V4's 68080; this is one bounds check. It iterates in key order like the map it replaces.

#[derive(Clone, Debug)]
pub struct SeqMap<V> {
    slots: Vec<Option<V>>,
    len: usize,
}

impl<V> Default for SeqMap<V> {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            len: 0,
        }
    }
}

impl<V> FromIterator<(usize, V)> for SeqMap<V> {
    fn from_iter<I: IntoIterator<Item = (usize, V)>>(iter: I) -> Self {
        let mut map = Self::default();
        for (k, v) in iter {
            map.insert(k, v);
        }
        map
    }
}

impl<V> SeqMap<V> {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn get(&self, key: &usize) -> Option<&V> {
        self.slots.get(*key)?.as_ref()
    }

    #[inline]
    pub fn get_mut(&mut self, key: &usize) -> Option<&mut V> {
        self.slots.get_mut(*key)?.as_mut()
    }

    #[inline]
    pub fn contains_key(&self, key: &usize) -> bool {
        self.get(key).is_some()
    }

    pub fn insert(&mut self, key: usize, value: V) -> Option<V> {
        if key >= self.slots.len() {
            self.slots.resize_with(key + 1, || None);
        }
        let old = self.slots[key].replace(value);
        if old.is_none() {
            self.len += 1;
        }
        old
    }

    pub fn remove(&mut self, key: &usize) -> Option<V> {
        let old = self.slots.get_mut(*key)?.take();
        if old.is_some() {
            self.len -= 1;
        }
        old
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = (usize, &V)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(k, v)| Some((k, v.as_ref()?)))
    }

    pub fn keys(&self) -> impl Iterator<Item = usize> + '_ {
        self.iter().map(|(k, _)| k)
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.slots.iter().flatten()
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
        self.slots.iter_mut().flatten()
    }
}
