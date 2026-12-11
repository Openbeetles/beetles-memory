//! Unified SDK runtime facade for Beetle Memory (`target-esp`).

#[path = "runtime/perception_memory_esp.rs"]
pub mod perception_memory;

#[path = "runtime/esp_compact/mod.rs"]
pub(crate) mod esp_compact;
pub use esp_compact::{MemoryRuntime, MemoryRuntimeBuilder, MemoryRuntimeConfig};

pub(crate) use crate::runtime_facade_types::{current_resource_unix_secs, RuntimeBudgetLeaseScope};
pub use crate::runtime_facade_types::{
    MemoryAuditEvent, MemoryAuditSink, MemoryClock, MemoryIdentity, MemoryScope,
    NoopMemoryAuditSink, RuntimeBudgetLease, SystemMemoryClock,
};
