//! Non-production replay and test harness helpers on [`ScopedStoragePlatform`].
//!
//! Compiled strictly under `#[cfg(any(test, feature = "nonproduction-replay-harness"))]`.

use std::sync::Arc;

use bm_core::memory::{
    long_term_version_scope_manifest_key, scoped_long_term_control_storage_prefix,
    scoped_long_term_memory_storage_prefix, LongTermMemoryControlReadStore,
    LongTermMemoryReadStore, MemoryStore, LONG_TERM_CONTROL_REVISION_NAMESPACE,
};
use bm_core::Result;
use serde_json::Value;

use crate::storage::types::{Mutation, WriteBatch, WritePrivilege};

use super::long_term_read_stores::{
    ScopedLongTermMemoryControlReadStore, ScopedLongTermMemoryStore,
};
use super::ScopedStoragePlatform;

impl ScopedStoragePlatform {
    /// Overwrites a raw JSON document for fault-injection and corruption-detection tests.
    pub fn tamper_json_document_for_nonproduction_harness(
        &self,
        namespace: &str,
        key: &str,
        value: Value,
    ) -> Result<()> {
        let batch = WriteBatch::new("nonproduction_harness_tamper")
            .with_privilege(WritePrivilege::Retirement)
            .with_mutation(Mutation::PutJson {
                namespace: namespace.to_string(),
                key: key.to_string(),
                value,
            });
        self.storage().commit(batch)?;
        Ok(())
    }

    /// Deletes a raw JSON document (if present) for fault-injection and repair tests.
    pub fn delete_json_document_for_nonproduction_harness(
        &self,
        namespace: &str,
        key: &str,
    ) -> Result<()> {
        let batch = WriteBatch::new("nonproduction_harness_delete")
            .with_privilege(WritePrivilege::Retirement)
            .with_mutation(Mutation::DeleteJsonIfPresent {
                namespace: namespace.to_string(),
                key: key.to_string(),
            });
        self.storage().commit(batch)?;
        Ok(())
    }

    /// Reads all JSON documents in `namespace` without schema admission filtering.
    pub fn read_json_namespace_unchecked_for_nonproduction_harness(
        &self,
        namespace: &str,
    ) -> Result<Vec<(String, Value)>> {
        self.storage().list_json_prefix(namespace, "")
    }

    /// Opens a read-only `LongTermMemoryReadStore` scoped to `memory_space_id`.
    pub fn memory_space_long_term_memory_read_store(
        &self,
        memory_space_id: &str,
    ) -> Result<Arc<dyn LongTermMemoryReadStore>> {
        let memory_space_id = memory_space_id.trim().to_string();
        scoped_long_term_memory_storage_prefix(&memory_space_id)?;
        long_term_version_scope_manifest_key(&memory_space_id, &memory_space_id)?;
        Ok(Arc::new(ScopedLongTermMemoryStore::new(
            self.clone(),
            memory_space_id.clone(),
            memory_space_id,
        )))
    }

    /// Opens a read-only `LongTermMemoryControlReadStore` scoped to `memory_space_id`.
    pub fn memory_space_long_term_memory_control_read_store(
        &self,
        memory_space_id: &str,
    ) -> Result<Arc<dyn LongTermMemoryControlReadStore>> {
        let memory_space_id = memory_space_id.trim().to_string();
        scoped_long_term_control_storage_prefix(
            &memory_space_id,
            LONG_TERM_CONTROL_REVISION_NAMESPACE,
        )?;
        Ok(Arc::new(ScopedLongTermMemoryControlReadStore::new(
            self.clone(),
            memory_space_id.clone(),
            memory_space_id,
        )))
    }

    /// Writes a daily note through the canonical `MemoryStore` archive-indexed blob path.
    pub fn write_daily_note(&self, name: &str, content: &str) -> Result<()> {
        MemoryStore::write_daily_note(self, name, content)
    }
}
