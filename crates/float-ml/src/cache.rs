//! Bounded caches for non-real-time inference state.
use std::collections::VecDeque;

/// Least-recently-used cache with independent entry and caller-measured weight limits.
pub struct BoundedCache<K, V> {
    entries: VecDeque<(K, V, usize)>,
    max_entries: usize,
    max_weight: usize,
    weight: usize,
}

impl<K: Eq, V> BoundedCache<K, V> {
    /// Creates an empty cache. Zero limits disable retention.
    pub fn new(max_entries: usize, max_weight: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            max_entries,
            max_weight,
            weight: 0,
        }
    }

    /// Returns an entry and marks it most recently used.
    pub fn get(&mut self, key: &K) -> Option<&V> {
        self.get_mut(key).map(|value| &*value)
    }

    /// Returns a mutable entry and marks it most recently used.
    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        let index = self
            .entries
            .iter()
            .position(|(candidate, _, _)| candidate == key)?;
        let entry = self.entries.remove(index)?;
        self.entries.push_back(entry);
        self.entries.back_mut().map(|(_, value, _)| value)
    }

    /// Returns whether a key is retained, without changing its recency.
    pub fn contains_key(&self, key: &K) -> bool {
        self.entries
            .iter()
            .any(|(candidate, _, _)| candidate == key)
    }

    /// Retains an entry, evicting least recently used entries to meet both limits.
    /// Oversized entries are returned to the caller by its normal inference path but not cached.
    pub fn insert(&mut self, key: K, value: V, weight: usize) {
        if let Some(index) = self
            .entries
            .iter()
            .position(|(candidate, _, _)| candidate == &key)
            && let Some((_, _, old_weight)) = self.entries.remove(index)
        {
            self.weight -= old_weight;
        }
        if self.max_entries == 0 || weight > self.max_weight {
            return;
        }
        while self.entries.len() >= self.max_entries || self.weight > self.max_weight - weight {
            let Some((_, _, old_weight)) = self.entries.pop_front() else {
                break;
            };
            self.weight -= old_weight;
        }
        self.weight += weight;
        self.entries.push_back((key, value, weight));
    }

    /// Returns the number of retained entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns whether the cache has no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recent_hits_survive_entry_eviction() {
        let mut cache = BoundedCache::new(2, 100);
        cache.insert(1, "a", 1);
        cache.insert(2, "b", 1);
        assert_eq!(cache.get(&1), Some(&"a"));
        cache.insert(3, "c", 1);
        assert!(!cache.contains_key(&2));
        assert_eq!(cache.get(&1), Some(&"a"));
        assert_eq!(cache.len(), 2);
    }
    #[test]
    fn weight_limit_replacement_and_oversize_are_bounded() {
        let mut cache = BoundedCache::new(10, 5);
        cache.insert(1, 1, 3);
        cache.insert(2, 2, 3);
        assert!(!cache.contains_key(&1));
        cache.insert(2, 22, 1);
        cache.insert(3, 3, 4);
        assert_eq!(cache.len(), 2);
        cache.insert(4, 4, 6);
        assert!(!cache.contains_key(&4));
        assert_eq!(cache.get(&2), Some(&22));
        let mut disabled = BoundedCache::new(0, 10);
        disabled.insert(1, 1, 1);
        assert!(disabled.is_empty());
    }
}
