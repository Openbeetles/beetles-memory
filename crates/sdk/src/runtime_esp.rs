//! Unified SDK runtime facade for Beetle Memory (`target-esp`).

#[path = "runtime/perception_memory_esp.rs"]
pub mod perception_memory;

#[path = "runtime/esp_compact/mod.rs"]
pub(crate) mod esp_compact;
#[allow(dead_code)]
#[path = "runtime/metric_events.rs"]
pub(crate) mod metric_events;
#[allow(dead_code)]
#[path = "runtime/procedural_store/mod.rs"]
pub(crate) mod procedural_store;
#[allow(dead_code)]
#[path = "runtime/transcript_store/mod.rs"]
pub(crate) mod transcript_store;
pub use esp_compact::{MemoryRuntime, MemoryRuntimeBuilder, MemoryRuntimeConfig};

pub(crate) use crate::runtime_facade_types::{current_resource_unix_secs, RuntimeBudgetLeaseScope};
pub use crate::runtime_facade_types::{
    MemoryAuditEvent, MemoryAuditSink, MemoryClock, MemoryIdentity, MemoryScope,
    NoopMemoryAuditSink, RuntimeBudgetLease, SystemMemoryClock,
};
