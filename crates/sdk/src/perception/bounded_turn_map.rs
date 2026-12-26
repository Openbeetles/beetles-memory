use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug)]
struct TimedTurnEntry<V> {
    value: V,
    touched_at_secs: u64,
    seq: u64,
}

/// Bounded per-turn LRU + TTL map for runtime visual perception state.
/// Ordering uses a strictly monotonic `seq: u64` rather than wall-clock seconds so
/// multiple turns touched within the same second never collide or leak.
#[derive(Clone, Debug)]
pub(crate) struct BoundedTurnMap<V> {
    entries: HashMap<String, TimedTurnEntry<V>>,
    lru: BTreeMap<u64, String>,
    next_seq: u64,
}

impl<V> Default for BoundedTurnMap<V> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            lru: BTreeMap::new(),
            next_seq: 0,
        }
    }
}

impl<V> BoundedTurnMap<V> {
    fn allocate_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        seq
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    #[allow(dead_code)]
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn contains_key(&self, turn_id: &str) -> bool {
        self.entries.contains_key(turn_id)
    }

    pub(crate) fn get(&self, turn_id: &str) -> Option<&V> {
        self.entries.get(turn_id).map(|entry| &entry.value)
    }

    pub(crate) fn get_unexpired(&self, turn_id: &str, now_secs: u64, ttl_secs: u64) -> Option<&V> {
        let entry = self.entries.get(turn_id)?;
        if ttl_secs > 0 && now_secs.saturating_sub(entry.touched_at_secs) >= ttl_secs {
            return None;
        }
        Some(&entry.value)
    }

    pub(crate) fn get_mut(&mut self, turn_id: &str) -> Option<&mut V> {
        self.entries.get_mut(turn_id).map(|entry| &mut entry.value)
    }

    #[cfg(test)]
    pub(crate) fn touch(&mut self, turn_id: &str, now_secs: u64) -> Option<&mut V> {
        let new_seq = self.allocate_seq();
        let entry = self.entries.get_mut(turn_id)?;
        let old_seq = entry.seq;
        entry.seq = new_seq;
        entry.touched_at_secs = now_secs;
        self.lru.remove(&old_seq);
        self.lru.insert(new_seq, turn_id.to_owned());
        Some(&mut entry.value)
    }

    pub(crate) fn insert_or_touch(
        &mut self,
        turn_id: String,
        value: V,
        now_secs: u64,
        max_entries: usize,
        ttl_secs: u64,
    ) -> Vec<String> {
        let mut evicted = self.prune_expired(now_secs, ttl_secs);
        if max_entries == 0 {
            evicted.extend(self.clear_returning_keys());
            return evicted;
        }
        let new_seq = self.allocate_seq();
        if let Some(existing) = self.entries.get_mut(&turn_id) {
            let old_seq = existing.seq;
            existing.value = value;
            existing.touched_at_secs = now_secs;
            existing.seq = new_seq;
            self.lru.remove(&old_seq);
            self.lru.insert(new_seq, turn_id);
        } else {
            self.lru.insert(new_seq, turn_id.clone());
            self.entries.insert(
                turn_id,
                TimedTurnEntry {
                    value,
                    touched_at_secs: now_secs,
                    seq: new_seq,
                },
            );
        }
        evicted.extend(self.evict_to_cap(max_entries));
        evicted
    }

    pub(crate) fn get_or_insert_default_bounded(
        &mut self,
        turn_id: &str,
        now_secs: u64,
        max_entries: usize,
        ttl_secs: u64,
    ) -> (Option<&mut V>, Vec<String>)
    where
        V: Default,
    {
        let mut evicted = self.prune_expired(now_secs, ttl_secs);
        if max_entries == 0 {
            evicted.extend(self.clear_returning_keys());
            return (None, evicted);
        }
        let new_seq = self.allocate_seq();
        if let Some(existing) = self.entries.get_mut(turn_id) {
            let old_seq = existing.seq;
            existing.touched_at_secs = now_secs;
            existing.seq = new_seq;
            self.lru.remove(&old_seq);
            self.lru.insert(new_seq, turn_id.to_owned());
        } else {
            self.lru.insert(new_seq, turn_id.to_owned());
            self.entries.insert(
                turn_id.to_owned(),
                TimedTurnEntry {
                    value: V::default(),
                    touched_at_secs: now_secs,
                    seq: new_seq,
                },
            );
        }
        evicted.extend(self.evict_to_cap(max_entries));
        (
            self.entries.get_mut(turn_id).map(|entry| &mut entry.value),
            evicted,
        )
    }

    pub(crate) fn remove(&mut self, turn_id: &str) -> Option<V> {
        let removed = self.entries.remove(turn_id)?;
        self.lru.remove(&removed.seq);
        Some(removed.value)
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.lru.clear();
    }

    fn clear_returning_keys(&mut self) -> Vec<String> {
        let keys: Vec<String> = self.entries.drain().map(|(k, _)| k).collect();
        self.lru.clear();
        keys
    }

    pub(crate) fn prune_expired(&mut self, now_secs: u64, ttl_secs: u64) -> Vec<String> {
        if ttl_secs == 0 || self.entries.is_empty() {
            return Vec::new();
        }
        let expired: Vec<(String, u64)> = self
            .entries
            .iter()
            .filter(|(_, entry)| now_secs.saturating_sub(entry.touched_at_secs) >= ttl_secs)
            .map(|(key, entry)| (key.clone(), entry.seq))
            .collect();
        let mut evicted = Vec::with_capacity(expired.len());
        for (key, seq) in expired {
            self.entries.remove(&key);
            self.lru.remove(&seq);
            evicted.push(key);
        }
        evicted
    }

    pub(crate) fn evict_to_cap(&mut self, max_entries: usize) -> Vec<String> {
        if max_entries == 0 {
            return self.clear_returning_keys();
        }
        let mut evicted = Vec::new();
        while self.entries.len() > max_entries {
            let Some((&oldest_seq, _)) = self.lru.iter().next() else {
                break;
            };
            if let Some(turn_id) = self.lru.remove(&oldest_seq) {
                self.entries.remove(&turn_id);
                evicted.push(turn_id);
            }
        }
        evicted
    }

    pub(crate) fn predict_evicted_on_touch(
        &self,
        turn_id: &str,
        now_secs: u64,
        max_entries: usize,
        ttl_secs: u64,
    ) -> std::collections::HashSet<String> {
        let mut evicted = std::collections::HashSet::new();
        if max_entries == 0 {
            evicted.extend(self.entries.keys().cloned());
            return evicted;
        }
        if ttl_secs > 0 {
            for (key, entry) in &self.entries {
                if now_secs.saturating_sub(entry.touched_at_secs) >= ttl_secs {
                    evicted.insert(key.clone());
                }
            }
        }
        let mut remaining_after_touch = self.entries.len().saturating_sub(evicted.len());
        let already_present = self.entries.contains_key(turn_id) && !evicted.contains(turn_id);
        if !already_present {
            remaining_after_touch = remaining_after_touch.saturating_add(1);
        }
        if remaining_after_touch > max_entries {
            let mut to_evict = remaining_after_touch - max_entries;
            for key in self.lru.values() {
                if to_evict == 0 {
                    break;
                }
                if key == turn_id || evicted.contains(key) {
                    continue;
                }
                evicted.insert(key.clone());
                to_evict -= 1;
            }
        }
        evicted
    }

    pub(crate) fn retain(&mut self, mut predicate: impl FnMut(&str, &V) -> bool) -> Vec<String> {
        let mut removed = Vec::new();
        self.entries.retain(|key, entry| {
            let keep = predicate(key, &entry.value);
            if !keep {
                self.lru.remove(&entry.seq);
                removed.push(key.clone());
            }
            keep
        });
        removed
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&String, &V)> {
        self.entries.iter().map(|(k, entry)| (k, &entry.value))
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.values().map(|entry| &entry.value)
    }

    pub(crate) fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
        self.entries.values_mut().map(|entry| &mut entry.value)
    }

    /// Snapshot and restore exact per-turn entry (value + touched_at_secs) for atomic batch undo.
    pub(crate) fn snapshot_entry(&self, turn_id: &str) -> Option<(V, u64)>
    where
        V: Clone,
    {
        self.entries
            .get(turn_id)
            .map(|entry| (entry.value.clone(), entry.touched_at_secs))
    }

    pub(crate) fn restore_entry(&mut self, turn_id: String, value: V, touched_at_secs: u64) {
        let new_seq = self.allocate_seq();
        if let Some(existing) = self.entries.get_mut(&turn_id) {
            let old_seq = existing.seq;
            existing.value = value;
            existing.touched_at_secs = touched_at_secs;
            existing.seq = new_seq;
            self.lru.remove(&old_seq);
            self.lru.insert(new_seq, turn_id);
        } else {
            self.lru.insert(new_seq, turn_id.clone());
            self.entries.insert(
                turn_id,
                TimedTurnEntry {
                    value,
                    touched_at_secs,
                    seq: new_seq,
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_second_lru_ordering_evicts_oldest_by_monotonic_seq() {
        let mut map = BoundedTurnMap::default();
        assert!(map
            .insert_or_touch("t1".into(), 1, 1000, 3, 1800)
            .is_empty());
        assert!(map
            .insert_or_touch("t2".into(), 2, 1000, 3, 1800)
            .is_empty());
        assert!(map
            .insert_or_touch("t3".into(), 3, 1000, 3, 1800)
            .is_empty());
        // Touch t1 in the exact same second so t2 becomes least-recently-used.
        assert_eq!(map.touch("t1", 1000), Some(&mut 1));
        let evicted = map.insert_or_touch("t4".into(), 4, 1000, 3, 1800);
        assert_eq!(evicted, vec!["t2".to_string()]);
        assert_eq!(map.len(), 3);
        assert!(map.contains_key("t1"));
        assert!(!map.contains_key("t2"));
        assert!(map.contains_key("t3"));
        assert!(map.contains_key("t4"));
    }

    #[test]
    fn zero_cap_and_zero_ttl_guards_never_loop_or_drop_live_entries() {
        let mut map = BoundedTurnMap::default();
        assert!(map
            .insert_or_touch("t1".into(), 1, 1000, 0, 1800)
            .is_empty());
        assert!(map.is_empty());
        assert!(map.insert_or_touch("t2".into(), 2, 1000, 2, 0).is_empty());
        assert!(map.prune_expired(9_999_999, 0).is_empty());
        assert_eq!(map.get("t2"), Some(&2));
        let evicted = map.evict_to_cap(0);
        assert_eq!(evicted, vec!["t2".to_string()]);
        assert!(map.is_empty());
    }

    #[test]
    fn ttl_pruning_evicts_only_stale_turns() {
        let mut map = BoundedTurnMap::default();
        map.insert_or_touch("old".into(), 1, 100, 10, 60);
        map.insert_or_touch("fresh".into(), 2, 140, 10, 60);
        let evicted = map.prune_expired(160, 60);
        assert_eq!(evicted, vec!["old".to_string()]);
        assert!(!map.contains_key("old"));
        assert_eq!(map.get("fresh"), Some(&2));
    }
}
