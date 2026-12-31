//! Clean scoped adapters exposing `bm_core` platform & store traits over `MemoryStorage`.
//!
//! Zero legacy store imports. All persistence flows through `MemoryStorage` and clean
//! domain repositories (`transcript_store`, `soul_store`, `recall_store`, `governance_store`,
//! `perception_store`, `procedural_store`, `subject_authority_store`).

pub(crate) mod capsule_store;
pub(crate) mod commit_validators;
pub(crate) mod evidence_post_image;
pub(crate) mod evidence_validators;
pub(crate) mod extended_validators;
pub(crate) mod facet_planner;
pub(crate) mod governed_commit;
pub(crate) mod graph_closure;
pub(crate) mod graph_factual_planner;
pub(crate) mod json_admission;
pub(crate) mod keyed_and_blob_stores;
pub(crate) mod lifecycle_hooks;
pub(crate) mod long_term_read_stores;
pub(crate) mod maintenance_hook;
pub(crate) mod overlay_backend;
pub(crate) mod overlay_snapshot;
pub(crate) mod owner_planners;
pub(crate) mod platform_facade;
#[cfg(any(test, feature = "nonproduction-replay-harness"))]
pub(crate) mod replay_harness_ops;
pub(crate) mod retired_bridges;
pub(crate) mod snapshot_closure;
pub(crate) mod soul_governed_commit;
pub(crate) mod soul_snapshot_closure;
pub(crate) mod task_stores;
pub(crate) mod transcript_aux_read;
pub(crate) mod transcript_store_adapter;

#[cfg(test)]
mod coordinator_tests;
#[cfg(test)]
mod platform_tests;
#[cfg(test)]
mod r_batch1_tests;
#[cfg(test)]
mod r_batch2_tests;
#[cfg(test)]
mod r_batch4_tests;
#[cfg(test)]
mod r_batch5_tests;
#[cfg(test)]
mod s3a3a_tests;
#[cfg(test)]
mod s3a3b_tests;
#[cfg(test)]
mod s3a3c_tests;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use bm_core::agent::ActiveWorkStore;
use bm_core::budget::{RuntimeBudgetAuthority, RuntimeBudgetReport};
use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::authorization::SubjectAuthorityRoot;
#[cfg(feature = "nonproduction-replay-harness")]
use bm_core::memory::SessionStore;
use bm_core::memory::{
    AutonomyStrategy, ContinuityCapsuleStore, ConversationKey, ConversationTranscriptStore,
    CoreRevisionLedger, ExecutionState, FeltSignificance, InnerConflict, InnerLife,
    LongTermMemoryExtractionState, MemoryStore, MentalPrivacyState, OuterVoice,
    PostTurnGovernanceExecutionBindingV1, PrivateDocWorkspace, PrivateGardenStore,
    RelationshipConstitution, RelationshipPortfolio, RelationshipTopology, RemindAtStore,
    ScopedRecordStore, SelfAuthoredCore, SelfContinuity, SelfModel, SessionSummaryStore,
    TemperamentContinuity, TurnContinuityEvidenceStore, TurnLedgerStore, WorldSense,
};
use bm_core::platform::{MemorySystemKind, Platform, SkillMetaStore, SkillStorage, StateFs};
use bm_core::resource::RuntimeResourceProbe;
use bm_core::runtime::{
    RuntimeLifecycleEvent, RuntimeLifecycleEventKind, RuntimeLifecycleEventSink,
};
use bm_core::task::TaskStore;
use bm_core::task_execution::{TaskArtifactStore, TaskLearningStore, TaskRunStore};
use bm_core::{Error, Result};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use crate::learning_wake::LearningWakeRegistry;
use crate::runtime::governance_store::GovernanceStore;
use crate::runtime::perception_store::PerceptionStore;
use crate::runtime::procedural_store::ProceduralStore;
use crate::runtime::recall_store::RecallStore;
use crate::runtime::soul_store::SoulStore;
use crate::runtime::subject_authority_store::SubjectAuthorityStore;
use crate::runtime::transcript_store::cursor::MountCursorSeed;
use crate::runtime::transcript_store::TranscriptStore;
use crate::storage::config::{StoreBackendConfig, StoreBackendKind, StoreCapacityBudget};
use crate::storage::error::StoreOpenReport;
use crate::storage::types::{
    MemoryStoreEvent, MemoryStoreEventKind, Mutation, Precondition, StoreEventScope, WriteBatch,
};
use crate::storage::MemoryStorage;

pub(crate) use long_term_read_stores::{
    ScopedLongTermMemoryControlReadStore, ScopedLongTermMemoryStore,
};

static ADAPTER_EVENT_SEQUENCE: AtomicU64 = AtomicU64::new(1);

pub(crate) fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(crate) fn next_event_id(prefix: &str) -> String {
    let seq = ADAPTER_EVENT_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{}-{seq}", current_unix_secs())
}

pub(crate) fn stable_hash_bytes_hex(bytes: &[u8]) -> String {
    bm_core::compact_runtime::digest::sha256_bytes_hex32(bytes)
}

pub(crate) fn stable_hash_json(value: &Value) -> Result<String> {
    let bytes = bm_core::compact_runtime::json::to_vec(value)
        .map_err(|e| Error::config("scoped_adapter_hash", e.to_string()))?;
    Ok(stable_hash_bytes_hex(&bytes))
}

pub(crate) fn push_exact_json_precondition(
    preconditions: &mut Vec<Precondition>,
    namespace: &str,
    key: &str,
    before: Option<Value>,
) -> Result<()> {
    let next = match before {
        Some(expected) => Precondition::JsonExact {
            namespace: namespace.to_string(),
            key: key.to_string(),
            expected,
        },
        None => Precondition::JsonAbsent {
            namespace: namespace.to_string(),
            key: key.to_string(),
        },
    };
    if let Some(existing) = preconditions.iter().find(|p| match p {
        Precondition::JsonAbsent {
            namespace: ns,
            key: k,
        }
        | Precondition::JsonExact {
            namespace: ns,
            key: k,
            ..
        } => ns == namespace && k == key,
        _ => false,
    }) {
        if existing != &next {
            return Err(Error::conflict(
                "scoped_owner_mutation_plan",
                format!("conflicting owner preconditions for {namespace}/{key}"),
            ));
        }
        return Ok(());
    }
    preconditions.push(next);
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RuntimeLifecycleStoreBinding<'a> {
    Direct,
    Transaction {
        operation: &'a str,
        transaction_id: &'a str,
    },
}

pub(crate) fn materialize_runtime_lifecycle_store_event(
    event: &RuntimeLifecycleEvent,
    binding: RuntimeLifecycleStoreBinding<'_>,
) -> Result<MemoryStoreEvent> {
    event.validate_for_recording()?;
    let event_value = bm_core::compact_runtime::json::to_value(event)
        .map_err(|error| Error::config("runtime_lifecycle_event", error.to_string()))?;
    let content_hash = stable_hash_json(&event_value)?;
    let kind = match event.kind {
        RuntimeLifecycleEventKind::RuntimeLifecycle => MemoryStoreEventKind::RuntimeLifecycle,
        RuntimeLifecycleEventKind::OperatorAction => MemoryStoreEventKind::OperatorAction,
    };
    let operation = match binding {
        RuntimeLifecycleStoreBinding::Direct => event.operation.as_str(),
        RuntimeLifecycleStoreBinding::Transaction { operation, .. } => operation,
    };
    let mut store_event = MemoryStoreEvent::new(
        event.event_id.clone(),
        kind,
        StoreEventScope::system(event.operation.as_str()),
        event.timestamp_unix_secs,
    )
    .with_plane("runtime_lifecycle")
    .with_record_key(event.operation.as_str())
    .with_content_hash(content_hash)
    .with_payload("runtime_operation", event.operation.as_str())
    .with_payload("operation", operation)
    .with_payload("trigger", event.trigger.as_str())
    .with_payload("disposition", event.disposition.as_str())
    .with_payload("effect", event.effect.as_str())
    .with_payload("profile", event.profile.as_str())
    .with_payload("mode", event.mode.as_str())
    .with_payload(
        "pressure",
        format!("{:?}", event.pressure).to_ascii_lowercase(),
    )
    .with_payload("reason", event.reason.clone())
    .with_payload("success", event.success().to_string())
    .with_payload("result", event.result())
    .with_payload("result_summary", event.result_summary())
    .with_payload("error_stage", event.error_stage.clone().unwrap_or_default());
    if let RuntimeLifecycleStoreBinding::Transaction { transaction_id, .. } = binding {
        store_event = store_event.with_payload("transaction_id", transaction_id);
    }
    for (key, value) in event.payload() {
        store_event = store_event.with_payload(key.clone(), value.clone());
    }
    Ok(store_event)
}

pub(crate) fn serialized_len(value: &impl serde::Serialize) -> Result<usize> {
    bm_core::compact_runtime::json::to_vec(value)
        .map(|bytes| bytes.len())
        .map_err(|e| Error::config("scoped_adapter_json_encode", e.to_string()))
}

/// Scoped runtime adapter binding a `MemoryStorage` engine and mounted scope to `bm_core` traits.
#[derive(Clone)]
pub struct ScopedStoragePlatform {
    storage: MemoryStorage,
    subject_authority: Option<Arc<SubjectAuthorityRoot>>,
    event_scope: StoreEventScope,
    transaction_mutex: Arc<Mutex<()>>,
    pub(crate) learning_wake_registry: Arc<LearningWakeRegistry>,
    pub(crate) governance_current_binding: Arc<Mutex<Option<PostTurnGovernanceExecutionBindingV1>>>,
    pub(crate) mount_cursor_seed: Arc<MountCursorSeed>,
    _sqlite_mount_guard: Option<Arc<maintenance_hook::SqliteMountGuard>>,
}

impl ScopedStoragePlatform {
    pub fn open(config: StoreBackendConfig) -> Result<Self> {
        Self::open_with_firmware_resource_probe(config, None)
    }

    pub fn open_with_firmware_resource_probe(
        config: StoreBackendConfig,
        firmware_probe: Option<Arc<dyn RuntimeResourceProbe>>,
    ) -> Result<Self> {
        let sqlite_mount_guard =
            maintenance_hook::acquire_sqlite_mount_guard(&config)?.map(Arc::new);
        let storage = MemoryStorage::open_with_firmware_resource_probe(config, firmware_probe)?;
        if storage.config().backend() == StoreBackendKind::InMemory
            && storage
                .runtime_budget(current_unix_secs().max(1))
                .volatile_memory_headroom
                .is_none()
        {
            return Err(Error::config(
                crate::storage::error::STORE_MEDIUM_CAPACITY_STAGE,
                "in-memory store requires measured volatile memory headroom",
            ));
        }
        Self::from_storage_with_guard(storage, sqlite_mount_guard)
    }

    pub(crate) fn from_storage(storage: MemoryStorage) -> Result<Self> {
        let guard = maintenance_hook::acquire_sqlite_mount_guard(storage.config())?.map(Arc::new);
        Self::from_storage_with_guard(storage, guard)
    }

    fn from_storage_with_guard(
        storage: MemoryStorage,
        sqlite_mount_guard: Option<Arc<maintenance_hook::SqliteMountGuard>>,
    ) -> Result<Self> {
        let event_scope = storage.config().event_scope().clone();
        Ok(Self {
            storage,
            subject_authority: None,
            event_scope,
            transaction_mutex: Arc::new(Mutex::new(())),
            learning_wake_registry: Arc::new(LearningWakeRegistry::default()),
            governance_current_binding: Arc::new(Mutex::new(None)),
            mount_cursor_seed: Arc::new(MountCursorSeed::new()?),
            _sqlite_mount_guard: sqlite_mount_guard,
        })
    }

    pub(crate) fn with_scope(&self, event_scope: StoreEventScope) -> Self {
        let mut cloned = self.clone();
        cloned.event_scope = event_scope;
        cloned
    }

    pub(crate) fn with_subject_authority(
        &self,
        subject_authority: Option<Arc<SubjectAuthorityRoot>>,
    ) -> Self {
        let mut cloned = self.clone();
        cloned.subject_authority = subject_authority;
        cloned
    }

    pub(crate) fn storage(&self) -> &MemoryStorage {
        &self.storage
    }

    pub fn config(&self) -> &StoreBackendConfig {
        self.storage.config()
    }

    pub(crate) fn event_scope(&self) -> &StoreEventScope {
        &self.event_scope
    }

    pub fn capacity(&self) -> StoreCapacityBudget {
        self.storage.capacity()
    }

    pub fn open_report(&self) -> &StoreOpenReport {
        self.storage.open_report()
    }

    pub(crate) fn runtime_budget_authority(&self) -> Arc<RuntimeBudgetAuthority> {
        self.storage.runtime_budget_authority()
    }

    pub(crate) fn subject_authority(&self) -> Option<&Arc<SubjectAuthorityRoot>> {
        self.subject_authority.as_ref()
    }

    pub(crate) fn shares_storage_with(&self, other: &Self) -> bool {
        self.storage.shares_engine_with(&other.storage)
    }

    pub(crate) fn transcript_store(&self) -> TranscriptStore {
        TranscriptStore::with_seed(self.storage.clone(), Arc::clone(&self.mount_cursor_seed))
    }

    pub(crate) fn soul_store(&self) -> SoulStore {
        SoulStore::new(self.storage.clone())
    }

    pub(crate) fn subject_authority_store(&self) -> SubjectAuthorityStore {
        SubjectAuthorityStore::new(self.storage.clone())
    }

    pub(crate) fn recall_store(&self) -> RecallStore {
        RecallStore::new(self.storage.clone())
    }

    pub(crate) fn governance_store(&self) -> GovernanceStore {
        GovernanceStore::new(self.storage.clone())
    }

    pub(crate) fn perception_store(&self) -> PerceptionStore {
        PerceptionStore::new(self.storage.clone())
    }

    pub(crate) fn procedural_store(&self) -> ProceduralStore {
        ProceduralStore::new(self.storage.clone())
    }

    pub(crate) fn scoped_long_term_memory_store(
        &self,
        memory_space_id: impl Into<String>,
        factual_owner_id: impl Into<String>,
    ) -> ScopedLongTermMemoryStore {
        ScopedLongTermMemoryStore::new(self.clone(), memory_space_id, factual_owner_id)
    }

    pub(crate) fn scoped_long_term_control_read_store(
        &self,
        memory_space_id: impl Into<String>,
        control_owner_id: impl Into<String>,
    ) -> ScopedLongTermMemoryControlReadStore {
        ScopedLongTermMemoryControlReadStore::new(self.clone(), memory_space_id, control_owner_id)
    }

    /// Opens a read-only `LongTermMemoryReadStore` scoped to `memory_space_id`.
    pub fn memory_space_long_term_memory_read_store(
        &self,
        memory_space_id: &str,
    ) -> Result<Arc<dyn bm_core::memory::LongTermMemoryReadStore>> {
        let memory_space_id = memory_space_id.trim().to_string();
        bm_core::memory::scoped_long_term_memory_storage_prefix(&memory_space_id)?;
        bm_core::memory::long_term_version_scope_manifest_key(&memory_space_id, &memory_space_id)?;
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
    ) -> Result<Arc<dyn bm_core::memory::LongTermMemoryControlReadStore>> {
        let memory_space_id = memory_space_id.trim().to_string();
        bm_core::memory::scoped_long_term_control_storage_prefix(
            &memory_space_id,
            bm_core::memory::LONG_TERM_CONTROL_REVISION_NAMESPACE,
        )?;
        Ok(Arc::new(ScopedLongTermMemoryControlReadStore::new(
            self.clone(),
            memory_space_id.clone(),
            memory_space_id,
        )))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn maintenance_summary_store(
        &self,
        key: &ConversationKey,
        subject: &str,
        chat: &str,
        privacy_digest: String,
        soul_id: Option<String>,
        relationship_id: Option<String>,
        budget: RuntimeBudgetReport,
    ) -> Result<Arc<dyn SessionSummaryStore>> {
        retired_bridges::build_maintenance_summary_store(
            self,
            key,
            subject,
            chat,
            privacy_digest,
            soul_id,
            relationship_id,
            budget,
        )
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn session_store(&self) -> Arc<dyn SessionStore> {
        Arc::new(self.clone())
    }

    pub(crate) fn lock_transaction(&self, stage: &'static str) -> Result<MutexGuard<'_, ()>> {
        self.transaction_mutex
            .lock()
            .map_err(|_| Error::config_code(stage, "scoped_adapter_transaction_lock_poisoned"))
    }

    pub(crate) fn json_get<T: DeserializeOwned>(
        &self,
        namespace: &str,
        key: &str,
    ) -> Result<Option<T>> {
        let Some(value) = self.storage.get_json(namespace, key)? else {
            return Ok(None);
        };
        bm_core::compact_runtime::json::from_value(value)
            .map(Some)
            .map_err(|e| Error::config("scoped_adapter_json_decode", e.to_string()))
    }

    pub(crate) fn json_put<T: Serialize>(
        &self,
        namespace: &str,
        key: &str,
        value: &T,
    ) -> Result<()> {
        let json = bm_core::compact_runtime::json::to_value(value)
            .map_err(|e| Error::config("scoped_adapter_json_encode", e.to_string()))?;
        let content_hash = stable_hash_json(&json)?;
        let event = MemoryStoreEvent::new(
            next_event_id("put"),
            MemoryStoreEventKind::MemoryWrite,
            self.event_scope.clone(),
            current_unix_secs(),
        )
        .with_plane(namespace)
        .with_record_key(key)
        .with_content_hash(content_hash);
        let batch = WriteBatch::new(next_event_id("tx-put"))
            .with_mutation(Mutation::PutJson {
                namespace: namespace.to_string(),
                key: key.to_string(),
                value: json,
            })
            .with_mutation(Mutation::AppendEvent(event));
        self.storage.commit(batch)?;
        Ok(())
    }

    pub(crate) fn json_delete(&self, namespace: &str, key: &str) -> Result<bool> {
        let _guard = self.lock_transaction("scoped_adapter_json_delete")?;
        let Some(before) = self.storage.get_json(namespace, key)? else {
            return Ok(false);
        };
        let content_hash = stable_hash_json(&before)?;
        let event = MemoryStoreEvent::new(
            next_event_id("del"),
            MemoryStoreEventKind::MemoryDelete,
            self.event_scope.clone(),
            current_unix_secs(),
        )
        .with_plane(namespace)
        .with_record_key(key)
        .with_content_hash(content_hash);
        let mut batch = WriteBatch::new(next_event_id("tx-del"))
            .with_mutation(Mutation::DeleteJson {
                namespace: namespace.to_string(),
                key: key.to_string(),
            })
            .with_mutation(Mutation::AppendEvent(event));
        push_exact_json_precondition(&mut batch.preconditions, namespace, key, Some(before))?;
        self.storage.commit(batch)?;
        Ok(true)
    }

    pub(crate) fn json_list<T: DeserializeOwned>(
        &self,
        namespace: &str,
        limit: usize,
    ) -> Result<Vec<T>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut rows = self.storage.list_json_prefix(namespace, "")?;
        rows.compact_sort_by(|a, b| a.0.cmp(&b.0));
        let mut out = Vec::with_capacity(rows.len().min(limit));
        for (_, raw) in rows.into_iter().take(limit) {
            let decoded: T = bm_core::compact_runtime::json::from_value(raw)
                .map_err(|e| Error::config("scoped_adapter_json_decode", e.to_string()))?;
            out.push(decoded);
        }
        Ok(out)
    }

    pub(crate) fn blob_put(&self, namespace: &str, key: &str, bytes: &[u8]) -> Result<()> {
        json_admission::validate_blob_admission_key(namespace, key, "scoped_adapter_blob_put")?;
        let content_hash = stable_hash_bytes_hex(bytes);
        let event = MemoryStoreEvent::new(
            next_event_id("put-blob"),
            MemoryStoreEventKind::MemoryWrite,
            self.event_scope.clone(),
            current_unix_secs(),
        )
        .with_plane(namespace)
        .with_record_key(key)
        .with_content_hash(content_hash);
        let batch = WriteBatch::new(next_event_id("tx-put-blob"))
            .with_mutation(Mutation::PutBlob {
                namespace: namespace.to_string(),
                key: key.to_string(),
                bytes: bytes.to_vec(),
            })
            .with_mutation(Mutation::AppendEvent(event));
        self.storage.commit(batch)?;
        Ok(())
    }

    pub(crate) fn blob_delete(&self, namespace: &str, key: &str) -> Result<bool> {
        let _guard = self.lock_transaction("scoped_adapter_blob_delete")?;
        let Some(before) = self.storage.get_blob(namespace, key)? else {
            return Ok(false);
        };
        let content_hash = stable_hash_bytes_hex(&before);
        let event = MemoryStoreEvent::new(
            next_event_id("del-blob"),
            MemoryStoreEventKind::MemoryDelete,
            self.event_scope.clone(),
            current_unix_secs(),
        )
        .with_plane(namespace)
        .with_record_key(key)
        .with_content_hash(content_hash);
        let batch = WriteBatch::new(next_event_id("tx-del-blob"))
            .with_precondition(Precondition::BlobExactSha256 {
                namespace: namespace.to_string(),
                key: key.to_string(),
                expected_sha256: crate::storage::backend::sha256_bytes(&before),
            })
            .with_mutation(Mutation::DeleteBlob {
                namespace: namespace.to_string(),
                key: key.to_string(),
            })
            .with_mutation(Mutation::AppendEvent(event));
        self.storage.commit(batch)?;
        Ok(true)
    }

    pub fn append_event(&self, event: MemoryStoreEvent) -> Result<()> {
        let batch =
            WriteBatch::new(next_event_id("tx-event")).with_mutation(Mutation::AppendEvent(event));
        self.storage.commit(batch)?;
        Ok(())
    }
}

impl RuntimeLifecycleEventSink for ScopedStoragePlatform {
    fn record_lifecycle_event(&self, event: RuntimeLifecycleEvent) -> Result<()> {
        self.append_event(materialize_runtime_lifecycle_store_event(
            &event,
            RuntimeLifecycleStoreBinding::Direct,
        )?)
    }
}

impl Platform for ScopedStoragePlatform {
    fn memory_system_kind(&self) -> MemorySystemKind {
        self.storage.config().memory_system_kind()
    }

    fn runtime_lifecycle_event_sink(&self) -> Arc<dyn RuntimeLifecycleEventSink> {
        Arc::new(self.clone())
    }

    fn state_fs(&self) -> Arc<dyn StateFs> {
        Arc::new(self.clone())
    }

    fn skill_storage(&self) -> Arc<dyn SkillStorage> {
        Arc::new(self.clone())
    }

    fn skill_meta_store(&self) -> Arc<dyn SkillMetaStore> {
        Arc::new(self.clone())
    }

    fn active_work_store(&self) -> Arc<dyn ActiveWorkStore> {
        Arc::new(self.clone())
    }

    fn memory_store(&self) -> Arc<dyn MemoryStore> {
        Arc::new(self.clone())
    }

    fn conversation_transcript_store(&self) -> Arc<dyn ConversationTranscriptStore> {
        Arc::new(self.clone())
    }

    fn session_summary_store(&self) -> Arc<dyn SessionSummaryStore> {
        Arc::new(self.clone())
    }

    fn long_term_memory_extraction_state_store(
        &self,
    ) -> Arc<dyn ScopedRecordStore<LongTermMemoryExtractionState>> {
        Arc::new(self.clone())
    }

    fn continuity_capsule_store(&self) -> Arc<dyn ContinuityCapsuleStore> {
        Arc::new(self.clone())
    }

    fn turn_ledger_store(&self) -> Arc<dyn TurnLedgerStore> {
        Arc::new(self.clone())
    }

    fn self_model_store(&self) -> Arc<dyn ScopedRecordStore<SelfModel>> {
        Arc::new(self.clone())
    }

    fn self_authored_core_store(&self) -> Arc<dyn ScopedRecordStore<SelfAuthoredCore>> {
        Arc::new(self.clone())
    }

    fn core_revision_ledger_store(&self) -> Arc<dyn ScopedRecordStore<CoreRevisionLedger>> {
        Arc::new(self.clone())
    }

    fn self_continuity_store(&self) -> Arc<dyn ScopedRecordStore<SelfContinuity>> {
        Arc::new(self.clone())
    }

    fn relationship_constitution_store(
        &self,
    ) -> Arc<dyn ScopedRecordStore<RelationshipConstitution>> {
        Arc::new(self.clone())
    }

    fn relationship_portfolio_store(&self) -> Arc<dyn ScopedRecordStore<RelationshipPortfolio>> {
        Arc::new(self.clone())
    }

    fn relationship_topology_store(&self) -> Arc<dyn ScopedRecordStore<RelationshipTopology>> {
        Arc::new(self.clone())
    }

    fn execution_state_store(&self) -> Arc<dyn ScopedRecordStore<ExecutionState>> {
        Arc::new(self.clone())
    }

    fn world_sense_store(&self) -> Arc<dyn ScopedRecordStore<WorldSense>> {
        Arc::new(self.clone())
    }

    fn outer_voice_store(&self) -> Arc<dyn ScopedRecordStore<OuterVoice>> {
        Arc::new(self.clone())
    }

    fn autonomy_strategy_store(&self) -> Arc<dyn ScopedRecordStore<AutonomyStrategy>> {
        Arc::new(self.clone())
    }

    fn inner_life_store(&self) -> Arc<dyn ScopedRecordStore<InnerLife>> {
        Arc::new(self.clone())
    }

    fn felt_significance_store(&self) -> Arc<dyn ScopedRecordStore<FeltSignificance>> {
        Arc::new(self.clone())
    }

    fn temperament_continuity_store(&self) -> Arc<dyn ScopedRecordStore<TemperamentContinuity>> {
        Arc::new(self.clone())
    }

    fn inner_conflict_store(&self) -> Arc<dyn ScopedRecordStore<InnerConflict>> {
        Arc::new(self.clone())
    }

    fn mental_privacy_store(&self) -> Arc<dyn ScopedRecordStore<MentalPrivacyState>> {
        Arc::new(self.clone())
    }

    fn private_doc_store(&self) -> Arc<dyn ScopedRecordStore<PrivateDocWorkspace>> {
        Arc::new(self.clone())
    }

    fn private_garden_store(&self) -> Arc<dyn PrivateGardenStore> {
        Arc::new(self.clone())
    }

    fn turn_continuity_evidence_store(&self) -> Arc<dyn TurnContinuityEvidenceStore> {
        Arc::new(self.clone())
    }

    fn remind_at_store(&self) -> Arc<dyn RemindAtStore> {
        Arc::new(self.clone())
    }

    fn task_store(&self) -> Arc<dyn TaskStore> {
        Arc::new(self.clone())
    }

    fn task_run_store(&self) -> Arc<dyn TaskRunStore> {
        Arc::new(self.clone())
    }

    fn task_artifact_store(&self) -> Arc<dyn TaskArtifactStore> {
        Arc::new(self.clone())
    }

    fn task_learning_store(&self) -> Arc<dyn TaskLearningStore> {
        Arc::new(self.clone())
    }
}
