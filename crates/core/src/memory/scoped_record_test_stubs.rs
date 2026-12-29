use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use crate::error::Result;
use crate::memory::ScopedRecordStore;

pub(crate) struct StubScopedRecordStore<T> {
    pub(crate) value: Mutex<Option<T>>,
}

impl<T> Default for StubScopedRecordStore<T> {
    fn default() -> Self {
        Self {
            value: Mutex::new(None),
        }
    }
}

impl<T> StubScopedRecordStore<T> {}

impl<T: Clone + Send + Sync> ScopedRecordStore<T> for StubScopedRecordStore<T> {
    fn get(&self, _scope_id: &str) -> Result<Option<T>> {
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _scope_id: &str, value: &T) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(value.clone());
        Ok(())
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

pub(crate) struct CountingScopedRecordStore<T> {
    pub(crate) value: Mutex<Option<T>>,
    get_calls: AtomicU32,
}

impl<T> Default for CountingScopedRecordStore<T> {
    fn default() -> Self {
        Self {
            value: Mutex::new(None),
            get_calls: AtomicU32::new(0),
        }
    }
}

impl<T> CountingScopedRecordStore<T> {
    pub(crate) fn with_value(value: T) -> Self {
        Self {
            value: Mutex::new(Some(value)),
            get_calls: AtomicU32::new(0),
        }
    }

    pub(crate) fn get_calls(&self) -> u32 {
        self.get_calls.load(Ordering::Relaxed)
    }
}

impl<T: Clone + Send + Sync> ScopedRecordStore<T> for CountingScopedRecordStore<T> {
    fn get(&self, _scope_id: &str) -> Result<Option<T>> {
        self.get_calls.fetch_add(1, Ordering::Relaxed);
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _scope_id: &str, value: &T) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(value.clone());
        Ok(())
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

pub(crate) struct MapScopedRecordStore<T> {
    pub(crate) entries: Mutex<HashMap<String, T>>,
}

impl<T> Default for MapScopedRecordStore<T> {
    fn default() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }
}

impl<T: Clone + Send + Sync> ScopedRecordStore<T> for MapScopedRecordStore<T> {
    fn get(&self, scope_id: &str) -> Result<Option<T>> {
        Ok(self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(scope_id)
            .cloned())
    }

    fn set(&self, scope_id: &str, value: &T) -> Result<()> {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(scope_id.to_string(), value.clone());
        Ok(())
    }

    fn clear(&self, scope_id: &str) -> Result<()> {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(scope_id);
        Ok(())
    }
}
