//! Non-production replay and test harness helpers on [`ScopedStoragePlatform`].
//!
//! Compiled strictly under `#[cfg(any(test, feature = "nonproduction-replay-harness"))]`.

use bm_core::memory::MemoryStore;
use bm_core::Result;
use serde_json::Value;

use crate::storage::types::{Mutation, WriteBatch, WritePrivilege};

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

    /// Writes a daily note through the canonical `MemoryStore` archive-indexed blob path.
    pub fn write_daily_note(&self, name: &str, content: &str) -> Result<()> {
        MemoryStore::write_daily_note(self, name, content)
    }
}
