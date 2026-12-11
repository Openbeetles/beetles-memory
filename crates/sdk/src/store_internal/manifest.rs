use std::io::{self, Write};

#[cfg(not(feature = "target-esp"))]
use bm_core::feature_gate::ProfileId;
#[cfg(not(feature = "target-esp"))]
use bm_core::platform::MemorySystemKind;
use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};

use crate::store_internal::config::StoreCapacityBudget;
#[cfg(not(feature = "target-esp"))]
use crate::store_internal::config::{profile_memory_system_kind, StoreBackendKind};
use crate::store_internal::event::{MemoryStoreEvent, StorePhysicalOwningScope};

pub const STORE_SCHEMA_ID: &str = "beetle_memory_store_schema";
pub const STORE_SCHEMA_VERSION: u32 = 27;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum StoreProjectionScope {
    FullStore,
    MemorySpace {
        memory_space_id: String,
        physical_owning_scope: StorePhysicalOwningScope,
        includes_private: bool,
    },
}

#[cfg(not(feature = "target-esp"))]
pub(crate) fn validate_store_schema_identity(
    schema_id: &str,
    schema_version: u32,
    stage: &'static str,
) -> Result<()> {
    if schema_id != STORE_SCHEMA_ID || schema_version != STORE_SCHEMA_VERSION {
        return Err(Error::config(
            stage,
            format!(
                "unsupported store schema {schema_id}@v{schema_version}; expected {STORE_SCHEMA_ID}@v{STORE_SCHEMA_VERSION}"
            ),
        ));
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct StoreSchemaManifest {
    pub schema_id: String,
    pub schema_version: u32,
    pub backend: String,
    pub profile: String,
    pub memory_system_kind: String,
    pub projection_scope: StoreProjectionScope,
    pub created_at_unix_secs: u64,
    pub last_opened_at_unix_secs: u64,
}

#[cfg(not(feature = "target-esp"))]
impl StoreSchemaManifest {
    pub fn new(backend: StoreBackendKind, profile: ProfileId, now_secs: u64) -> Self {
        Self {
            schema_id: STORE_SCHEMA_ID.to_string(),
            schema_version: STORE_SCHEMA_VERSION,
            backend: backend.as_str().to_string(),
            profile: profile.as_str().to_string(),
            memory_system_kind: profile_memory_system_kind(profile).as_str().to_string(),
            projection_scope: StoreProjectionScope::FullStore,
            created_at_unix_secs: now_secs,
            last_opened_at_unix_secs: now_secs,
        }
    }

    pub fn validate_against(
        &self,
        backend: StoreBackendKind,
        profile: ProfileId,
        memory_system_kind: MemorySystemKind,
        stage: &'static str,
    ) -> Result<()> {
        validate_store_schema_identity(&self.schema_id, self.schema_version, stage)?;
        if self.backend != backend.as_str() {
            return Err(Error::config(
                stage,
                format!(
                    "backend mismatch: manifest={}, config={}",
                    self.backend,
                    backend.as_str()
                ),
            ));
        }
        if self.profile != profile.as_str() {
            return Err(Error::config(
                stage,
                format!(
                    "profile mismatch: manifest={}, config={}",
                    self.profile,
                    profile.as_str()
                ),
            ));
        }
        if self.memory_system_kind != memory_system_kind.as_str() {
            return Err(Error::config(
                stage,
                format!(
                    "memory system kind mismatch: manifest={}, config={}",
                    self.memory_system_kind,
                    memory_system_kind.as_str()
                ),
            ));
        }
        if self.projection_scope != StoreProjectionScope::FullStore {
            return Err(Error::config(
                stage,
                "store manifest must use full_store projection scope",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreMetricEventSourceRead {
    pub events: Vec<MemoryStoreEvent>,
    pub accounted_snapshot_bytes: usize,
}

struct MetricEventByteCounter {
    total: usize,
    limit: usize,
}

impl Write for MetricEventByteCounter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let next = self
            .total
            .checked_add(bytes.len())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "metric byte overflow"))?;
        if next > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "runtime metric event source exceeds the active byte budget",
            ));
        }
        self.total = next;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn materialize_metric_event_source(
    events: &[MemoryStoreEvent],
    capacity: StoreCapacityBudget,
) -> Result<StoreMetricEventSourceRead> {
    if events.len() > capacity.event_log_max_items {
        return Err(Error::config(
            "runtime_metrics_event_capacity",
            "runtime metric event source exceeds the active item budget",
        ));
    }
    let mut counter = MetricEventByteCounter {
        total: 0,
        limit: capacity.snapshot_max_bytes,
    };
    for event in events {
        serde_json::to_writer(&mut counter, event)
            .map_err(|error| Error::config("runtime_metrics_event_bytes", error.to_string()))?;
    }
    Ok(StoreMetricEventSourceRead {
        events: events.to_vec(),
        accounted_snapshot_bytes: counter.total,
    })
}
