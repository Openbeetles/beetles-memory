//! Core storage transaction, privilege, event, idempotency, and snapshot types.

use std::collections::BTreeMap;

#[cfg(not(feature = "target-esp"))]
use bm_core::budget::MutationOperationReceiptQuota;
use bm_core::compact_runtime::digest::DeterministicSha256;
use bm_core::memory::authorization::SubjectAuthorityRoot;
#[cfg(not(feature = "target-esp"))]
use bm_core::memory::MemoryMutationReceipt;
use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::storage::schema::STORE_SCHEMA_VERSION;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MemoryStoreEventKind {
    MemoryWrite,
    MemoryMerge,
    MemoryControl,
    MemoryDelete,
    MemoryPolicy,
    MemoryMaintenance,
    MemoryProjection,
    RuntimeLifecycle,
    OperatorAction,
}

impl MemoryStoreEventKind {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::MemoryWrite => "memory.write",
            Self::MemoryMerge => "memory.merge",
            Self::MemoryControl => "memory.control",
            Self::MemoryDelete => "memory.delete",
            Self::MemoryPolicy => "memory.policy",
            Self::MemoryMaintenance => "memory.maintenance",
            Self::MemoryProjection => "memory.projection",
            Self::RuntimeLifecycle => "runtime.lifecycle",
            Self::OperatorAction => "operator.action",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum StorePhysicalOwningScope {
    Subject { mounted_subject_id: String },
    SharedProgram,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct StoreEventScope {
    pub agent_id: String,
    pub owner_id: String,
    pub channel: String,
    pub chat_id: String,
    pub memory_space_id: String,
    pub subject_id: String,
    pub physical_owning_scope: StorePhysicalOwningScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
}

impl StoreEventScope {
    pub fn new(
        agent_id: impl Into<String>,
        owner_id: impl Into<String>,
        channel: impl Into<String>,
        chat_id: impl Into<String>,
    ) -> Self {
        let owner_id = owner_id.into();
        Self {
            agent_id: agent_id.into(),
            memory_space_id: owner_id.clone(),
            subject_id: owner_id.clone(),
            physical_owning_scope: StorePhysicalOwningScope::Subject {
                mounted_subject_id: owner_id.clone(),
            },
            owner_id,
            channel: channel.into(),
            chat_id: chat_id.into(),
            conversation_id: None,
        }
    }

    pub fn system(operation: impl Into<String>) -> Self {
        Self {
            agent_id: "system".to_string(),
            owner_id: "system".to_string(),
            channel: "runtime".to_string(),
            chat_id: operation.into(),
            memory_space_id: "system".to_string(),
            subject_id: "system".to_string(),
            physical_owning_scope: StorePhysicalOwningScope::Subject {
                mounted_subject_id: "system".to_string(),
            },
            conversation_id: None,
        }
    }

    pub fn with_memory_space(mut self, memory_space_id: impl Into<String>) -> Self {
        self.memory_space_id = memory_space_id.into();
        self
    }

    pub fn with_subject(mut self, subject_id: impl Into<String>) -> Self {
        self.subject_id = subject_id.into();
        self.physical_owning_scope = StorePhysicalOwningScope::Subject {
            mounted_subject_id: self.subject_id.clone(),
        };
        self
    }

    pub fn with_shared_program(mut self) -> Self {
        self.physical_owning_scope = StorePhysicalOwningScope::SharedProgram;
        self
    }

    pub fn with_conversation(mut self, conversation_id: impl Into<String>) -> Self {
        self.conversation_id = Some(conversation_id.into());
        self
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MemoryStoreEvent {
    pub event_id: String,
    pub kind: MemoryStoreEventKind,
    pub kind_name: String,
    pub scope: StoreEventScope,
    pub plane: String,
    pub record_key: String,
    pub content_hash: String,
    pub schema_version: u32,
    pub timestamp_unix_secs: u64,
    pub payload: BTreeMap<String, String>,
}

impl MemoryStoreEvent {
    pub(crate) fn authority_changed(root: &SubjectAuthorityRoot, now: u64) -> Self {
        Self::new(
            format!("subject-authority:{}", root.digest),
            MemoryStoreEventKind::MemoryPolicy,
            StoreEventScope::system("subject_authority_changed")
                .with_memory_space(root.registry.memory_space_id.clone()),
            now,
        )
        .with_content_hash(root.digest.clone())
        .with_payload("revision", root.revision.to_string())
    }

    pub fn new(
        event_id: impl Into<String>,
        kind: MemoryStoreEventKind,
        scope: StoreEventScope,
        timestamp_unix_secs: u64,
    ) -> Self {
        let kind_name = kind.as_str().to_string();
        Self {
            event_id: event_id.into(),
            kind,
            kind_name,
            scope,
            plane: String::new(),
            record_key: String::new(),
            content_hash: String::new(),
            schema_version: STORE_SCHEMA_VERSION,
            timestamp_unix_secs,
            payload: BTreeMap::new(),
        }
    }

    pub fn with_plane(mut self, plane: impl Into<String>) -> Self {
        self.plane = plane.into();
        self
    }

    pub fn with_record_key(mut self, record_key: impl Into<String>) -> Self {
        self.record_key = record_key.into();
        self
    }

    pub fn with_content_hash(mut self, content_hash: impl Into<String>) -> Self {
        self.content_hash = content_hash.into();
        self
    }

    pub fn with_payload(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.payload.insert(key.into(), value.into());
        self
    }

    pub(crate) fn validate_current_schema(&self, stage: &'static str) -> Result<()> {
        if self.schema_version != STORE_SCHEMA_VERSION {
            return Err(Error::config(
                stage,
                format!("unsupported event schema version {}", self.schema_version),
            ));
        }
        if self.event_id.trim().is_empty()
            || self.kind_name != self.kind.as_str()
            || self.scope.memory_space_id.trim().is_empty()
            || self.scope.subject_id.trim().is_empty()
        {
            return Err(Error::config(
                stage,
                "event identity, kind, memory space, and subject must be canonical",
            ));
        }
        Ok(())
    }
}

/// Single crate-internal write privilege enum replacing intra-crate capability tokens.
#[cfg(not(feature = "target-esp"))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum WritePrivilege {
    /// Ordinary memory, transcript, recall, governance, and perception writes.
    /// Blocked from mutating or deleting protected Soul, Relationship, or Authority namespaces.
    #[default]
    Standard,
    /// Authorized Subject Soul lifecycle & governance writes (26 Soul namespaces).
    SoulGovernance,
    /// Authorized Relationship Source Constitution governance writes (3 Relationship namespaces).
    RelationshipGovernance,
    /// Authorized Subject Authority Root administration writes.
    SubjectAuthority,
    /// Least-privilege scoped archive replacement: permits replacing/deleting scoped
    /// non-Soul `memory_mutation_receipts` without granting Soul/Relationship/Authority writes.
    ArchiveImport,
    /// Authorized retired-subject erasure / archive import spanning protected namespaces.
    Retirement,
    /// Fault-injection privilege compiled strictly for unit tests and nonproduction replay harness.
    #[cfg(any(test, feature = "nonproduction-replay-harness"))]
    NonproductionTamper,
}

#[cfg(not(feature = "target-esp"))]
impl WritePrivilege {
    pub(crate) const fn allows_soul_protected(self) -> bool {
        #[cfg(any(test, feature = "nonproduction-replay-harness"))]
        if matches!(self, Self::NonproductionTamper) {
            return true;
        }
        matches!(self, Self::SoulGovernance | Self::Retirement)
    }

    /// Allows refreshing Soul head/manifest/relationship_projection atomically during
    /// relationship source control without granting access to core Soul/private_garden layers.
    pub(crate) const fn allows_soul_projection_refresh(self) -> bool {
        #[cfg(any(test, feature = "nonproduction-replay-harness"))]
        if matches!(self, Self::NonproductionTamper) {
            return true;
        }
        matches!(
            self,
            Self::SoulGovernance | Self::RelationshipGovernance | Self::Retirement
        )
    }

    pub(crate) const fn allows_relationship_protected(self) -> bool {
        #[cfg(any(test, feature = "nonproduction-replay-harness"))]
        if matches!(self, Self::NonproductionTamper) {
            return true;
        }
        matches!(self, Self::RelationshipGovernance | Self::Retirement)
    }

    pub(crate) const fn allows_subject_authority(self) -> bool {
        #[cfg(any(test, feature = "nonproduction-replay-harness"))]
        if matches!(self, Self::NonproductionTamper) {
            return true;
        }
        matches!(self, Self::SubjectAuthority | Self::Retirement)
    }

    pub(crate) const fn allows_mor_replace_or_delete(self) -> bool {
        #[cfg(any(test, feature = "nonproduction-replay-harness"))]
        if matches!(self, Self::NonproductionTamper) {
            return true;
        }
        matches!(self, Self::ArchiveImport | Self::Retirement)
    }

    pub(crate) const fn bypasses_mor_contract_for_tamper_test(self) -> bool {
        #[cfg(any(test, feature = "nonproduction-replay-harness"))]
        {
            matches!(self, Self::NonproductionTamper)
        }
        #[cfg(not(any(test, feature = "nonproduction-replay-harness")))]
        {
            false
        }
    }
}

/// Optimistic concurrency control precondition verified atomically inside the write fence.
#[cfg(not(feature = "target-esp"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Precondition {
    JsonAbsent {
        namespace: String,
        key: String,
    },
    JsonExact {
        namespace: String,
        key: String,
        expected: Value,
    },
    JsonPrefixCount {
        namespace: String,
        prefix: String,
        expected_count: usize,
    },
    BlobAbsent {
        namespace: String,
        key: String,
    },
    BlobExactSha256 {
        namespace: String,
        key: String,
        expected_sha256: [u8; 32],
    },
}

/// Atomic storage mutation primitive.
#[cfg(not(feature = "target-esp"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Mutation {
    PutJson {
        namespace: String,
        key: String,
        value: Value,
    },
    DeleteJson {
        namespace: String,
        key: String,
    },
    DeleteJsonIfPresent {
        namespace: String,
        key: String,
    },
    PutBlob {
        namespace: String,
        key: String,
        bytes: Vec<u8>,
    },
    DeleteBlob {
        namespace: String,
        key: String,
    },
    DeleteBlobIfPresent {
        namespace: String,
        key: String,
    },
    AppendEvent(MemoryStoreEvent),
    DeleteEventIfPresent {
        event_id: String,
    },
}

/// Single-record atomic idempotency specification stored in `memory_mutation_receipts`.
#[cfg(not(feature = "target-esp"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IdempotencySpec {
    pub receipt_storage_key: String,
    pub intent_digest: String,
    pub receipt: MemoryMutationReceipt,
    pub quota: Option<MutationOperationReceiptQuota>,
    pub max_receipts: Option<usize>,
}

/// Atomic write unit submitted to [`crate::storage::StorageBackend`].
#[cfg(not(feature = "target-esp"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WriteBatch {
    pub transaction_id: String,
    pub privilege: WritePrivilege,
    pub expected_generation: Option<u64>,
    pub preconditions: Vec<Precondition>,
    pub mutations: Vec<Mutation>,
    pub idempotency: Option<IdempotencySpec>,
}

#[cfg(not(feature = "target-esp"))]
impl WriteBatch {
    pub(crate) fn new(transaction_id: impl Into<String>) -> Self {
        Self {
            transaction_id: transaction_id.into(),
            privilege: WritePrivilege::Standard,
            expected_generation: None,
            preconditions: Vec::new(),
            mutations: Vec::new(),
            idempotency: None,
        }
    }

    pub(crate) fn with_privilege(mut self, privilege: WritePrivilege) -> Self {
        self.privilege = privilege;
        self
    }

    pub(crate) fn with_expected_generation(mut self, expected: u64) -> Self {
        self.expected_generation = Some(expected);
        self
    }

    pub(crate) fn with_precondition(mut self, precondition: Precondition) -> Self {
        self.preconditions.push(precondition);
        self
    }

    pub(crate) fn with_mutation(mut self, mutation: Mutation) -> Self {
        self.mutations.push(mutation);
        self
    }

    pub(crate) fn with_idempotency(mut self, spec: IdempotencySpec) -> Self {
        self.idempotency = Some(spec);
        self
    }
}

#[cfg(not(feature = "target-esp"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WriteCommitReport {
    pub transaction_id: String,
    pub applied_mutations: usize,
    pub replayed_receipt: Option<MemoryMutationReceipt>,
    pub generation: u64,
    pub budget: crate::storage::error::StoreMutationBudgetReport,
}

/// Portable full snapshot across all three backends (for replay harness and scoped export/import).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreSnapshot {
    pub schema_id: String,
    pub schema_version: u32,
    pub json: BTreeMap<String, BTreeMap<String, Value>>,
    pub blobs: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
    pub events: Vec<MemoryStoreEvent>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoreSnapshotExportReport {
    pub schema_id: String,
    pub json_docs: usize,
    pub blobs: usize,
    pub events: usize,
    pub state_fingerprint: String,
    pub event_fingerprint: String,
}

impl StoreSnapshot {
    pub fn export_report(&self) -> StoreSnapshotExportReport {
        StoreSnapshotExportReport {
            schema_id: self.schema_id.clone(),
            json_docs: self.json.values().map(BTreeMap::len).sum(),
            blobs: self.blobs.values().map(BTreeMap::len).sum(),
            events: self.events.len(),
            state_fingerprint: self.state_fingerprint(),
            event_fingerprint: self.event_fingerprint(),
        }
    }

    pub fn state_fingerprint(&self) -> String {
        let mut h = DeterministicSha256::with_domain("store_snapshot_state_v1");
        h.write_usize(self.json.values().map(BTreeMap::len).sum());
        for (ns, docs) in &self.json {
            for (k, v) in docs {
                h.write_str(ns);
                h.write_str(k);
                h.write_str(&bm_core::compact_runtime::json::to_string(v).unwrap_or_default());
            }
        }
        h.write_usize(self.blobs.values().map(BTreeMap::len).sum());
        for (ns, blobs) in &self.blobs {
            for (k, bytes) in blobs {
                h.write_str(ns);
                h.write_str(k);
                h.write_bytes(bytes);
            }
        }
        h.finish_hex32()
    }

    pub fn event_fingerprint(&self) -> String {
        let mut h = DeterministicSha256::with_domain("store_snapshot_event_v1");
        h.write_usize(self.events.len());
        for e in &self.events {
            h.write_str(&e.event_id);
            h.write_str(&e.kind_name);
            h.write_str(&e.scope.agent_id);
            h.write_str(&e.scope.owner_id);
            h.write_str(&e.scope.memory_space_id);
            h.write_str(&e.scope.subject_id);
            h.write_opt_str(e.scope.conversation_id.as_deref());
            h.write_str(&e.scope.channel);
            h.write_str(&e.scope.chat_id);
            h.write_str(&e.plane);
            h.write_str(&e.record_key);
            h.write_str(&e.content_hash);
            h.write_u32(e.schema_version);
            h.write_u64(e.timestamp_unix_secs);
        }
        h.finish_hex32()
    }
}
