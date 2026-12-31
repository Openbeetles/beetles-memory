//! Subject-owner-prefixed `ContinuityCapsuleScopeIndex` (`H-05` / `F-20`).
//!
//! Shares `continuity_capsule_owner_prefix(space, subject)` (`48-hex + ":"`) with
//! `continuity_capsule` rows so capsule batch validation scans only the affected
//! `(memory_space_id, mounted_subject_id)` prefix with zero cross-subject reads.

use bm_core::memory::MAX_CONTINUITY_CAPSULES_PER_SCOPE;
use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::index::{
    canonical_entries, recall_index_entries_digest, recall_index_physical_key, require_component,
    RecallIndexAddress, TypedRecallIndex, CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE,
    RECALL_INDEX_SCHEMA_VERSION,
};

pub(crate) fn continuity_capsule_owner_prefix(space: &str, subject: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(b"beetle_memory_continuity_capsule_owner_v1");
    for component in [space, subject] {
        hash.update((component.len() as u64).to_be_bytes());
        hash.update(component.as_bytes());
    }
    let digest = format!("{:x}", hash.finalize());
    format!("{}:", &digest[..48])
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct ContinuityCapsuleScopeIndex {
    pub schema_version: u32,
    pub physical_key: String,
    pub revision: u64,
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub scope_kind: String,
    pub scope_id: String,
    pub entry_count: usize,
    pub entries: Vec<RecallIndexAddress>,
    pub entries_digest: String,
}

impl ContinuityCapsuleScopeIndex {
    pub(crate) fn owner_prefix(memory_space_id: &str, mounted_subject_id: &str) -> Result<String> {
        require_component(memory_space_id, "memory_space_id")?;
        require_component(mounted_subject_id, "mounted_subject_id")?;
        Ok(continuity_capsule_owner_prefix(
            memory_space_id,
            mounted_subject_id,
        ))
    }

    pub(crate) fn key(
        memory_space_id: &str,
        mounted_subject_id: &str,
        scope_kind: &str,
        scope_id: &str,
    ) -> Result<String> {
        let prefix = Self::owner_prefix(memory_space_id, mounted_subject_id)?;
        let suffix = recall_index_physical_key(
            Self::KIND,
            &[memory_space_id, mounted_subject_id, scope_kind, scope_id],
        )?;
        Ok(format!("{prefix}{suffix}"))
    }

    pub(crate) fn build(
        revision: u64,
        memory_space_id: &str,
        mounted_subject_id: &str,
        scope_kind: &str,
        scope_id: &str,
        entries: impl IntoIterator<Item = RecallIndexAddress>,
    ) -> Result<Self> {
        require_component(memory_space_id, "memory_space_id")?;
        require_component(mounted_subject_id, "mounted_subject_id")?;
        require_component(scope_kind, "scope_kind")?;
        require_component(scope_id, "scope_id")?;
        if revision == 0 {
            return Err(Error::config(
                "typed_recall_index",
                "revision must be greater than zero",
            ));
        }
        let entries = canonical_entries(entries, MAX_CONTINUITY_CAPSULES_PER_SCOPE)?;
        let physical_key = Self::key(memory_space_id, mounted_subject_id, scope_kind, scope_id)?;
        let entries_digest = recall_index_entries_digest(
            Self::KIND,
            RECALL_INDEX_SCHEMA_VERSION,
            revision,
            &[memory_space_id, mounted_subject_id, scope_kind, scope_id],
            &entries,
        )?;
        let value = Self {
            schema_version: RECALL_INDEX_SCHEMA_VERSION,
            physical_key,
            revision,
            memory_space_id: memory_space_id.to_string(),
            mounted_subject_id: mounted_subject_id.to_string(),
            scope_kind: scope_kind.to_string(),
            scope_id: scope_id.to_string(),
            entry_count: entries.len(),
            entries,
            entries_digest,
        };
        value.validate()?;
        Ok(value)
    }
}

impl TypedRecallIndex for ContinuityCapsuleScopeIndex {
    const KIND: &'static str = "continuity_capsule_scope_index_v2";
    const NAMESPACE: &'static str = CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE;
    const MAX_ENTRIES: usize = MAX_CONTINUITY_CAPSULES_PER_SCOPE;

    fn schema_version(&self) -> u32 {
        self.schema_version
    }
    fn physical_key(&self) -> &str {
        &self.physical_key
    }
    fn revision(&self) -> u64 {
        self.revision
    }
    fn entry_count(&self) -> usize {
        self.entry_count
    }
    fn entries(&self) -> &[RecallIndexAddress] {
        &self.entries
    }
    fn entries_digest(&self) -> &str {
        &self.entries_digest
    }
    fn expected_physical_key(&self) -> Result<String> {
        Self::key(
            self.memory_space_id.as_str(),
            self.mounted_subject_id.as_str(),
            self.scope_kind.as_str(),
            self.scope_id.as_str(),
        )
    }
    fn scope_digest_parts(&self) -> Vec<&str> {
        vec![
            self.memory_space_id.as_str(),
            self.mounted_subject_id.as_str(),
            self.scope_kind.as_str(),
            self.scope_id.as_str(),
        ]
    }
}
