#[allow(unused_imports)]
use bm_core::compact_runtime::CompactBTreeExt;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};

use bm_core::memory::{
    MemoryMutationAuditRecord, MemoryMutationOperationKind, MemoryMutationReceipt,
    MEMORY_MUTATION_AUDIT_NAMESPACE, MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::{Error, Result};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::store_internal::snapshot::StoreSnapshotBlob;
use crate::store_internal::transaction::{
    ConditionalDeleteEventTemplate, StoreAdmissionAuthority, StoreBoundedKnownKeyReadResult,
    StoreImmutableReadSession, StoreTransactionAdmission,
};
use crate::StorePhysicalOwningScope;
use crate::{MemoryStoreEvent, StoreEventLog, StoreSnapshotJsonDoc};
use crate::{
    StoreCapacityBudget, StoreEngineMutation, StoreTransactionReport, StoreTransactionRequest,
};
#[cfg(feature = "nonproduction-replay-harness")]
use crate::{StoreConsistentReadRequest, StoreConsistentReadResult};

#[cfg(feature = "nonproduction-replay-harness")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreSnapshotReplaceReport {
    pub json_deleted: usize,
    pub blobs_deleted: usize,
    pub events_imported: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StoreScopedProjectionScope {
    pub memory_space_id: String,
    pub physical_owning_scope: StorePhysicalOwningScope,
}

impl StoreScopedProjectionScope {
    pub fn subject(
        memory_space_id: impl Into<String>,
        mounted_subject_id: impl Into<String>,
    ) -> Result<Self> {
        let mounted_subject_id = mounted_subject_id.into();
        let scope = Self {
            memory_space_id: memory_space_id.into(),
            physical_owning_scope: StorePhysicalOwningScope::Subject { mounted_subject_id },
        };
        scope.validate()?;
        Ok(scope)
    }

    pub fn shared_program(memory_space_id: impl Into<String>) -> Result<Self> {
        let scope = Self {
            memory_space_id: memory_space_id.into(),
            physical_owning_scope: StorePhysicalOwningScope::SharedProgram,
        };
        scope.validate()?;
        Ok(scope)
    }

    pub fn mounted_subject_id(&self) -> Option<&str> {
        match &self.physical_owning_scope {
            StorePhysicalOwningScope::Subject { mounted_subject_id } => Some(mounted_subject_id),
            StorePhysicalOwningScope::SharedProgram => None,
        }
    }

    pub fn runtime_skill_owning_scope(&self) -> bm_core::skills::RuntimeSkillOwningScope {
        match &self.physical_owning_scope {
            StorePhysicalOwningScope::Subject { mounted_subject_id } => {
                bm_core::skills::RuntimeSkillOwningScope::Subject {
                    mounted_subject_id: mounted_subject_id.clone(),
                }
            }
            StorePhysicalOwningScope::SharedProgram => {
                bm_core::skills::RuntimeSkillOwningScope::SharedProgram
            }
        }
    }

    fn validate(&self) -> Result<()> {
        let canonical_memory_space = !self.memory_space_id.trim().is_empty()
            && self.memory_space_id == self.memory_space_id.trim();
        let canonical_physical_owner = self
            .mounted_subject_id()
            .is_none_or(|subject| !subject.trim().is_empty() && subject == subject.trim());
        if !canonical_memory_space || !canonical_physical_owner {
            return Err(bm_core::Error::config(
                "store_scoped_projection",
                "memory_space_id and physical owning scope must be canonical",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreScopedProjectionRequest {
    pub scope: StoreScopedProjectionScope,
    pub json_namespaces: Vec<String>,
    pub include_events: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoreScopedProjection {
    pub scope: StoreScopedProjectionScope,
    pub json_docs: Vec<StoreSnapshotJsonDoc>,
    pub events: Vec<MemoryStoreEvent>,
    pub receipt: crate::StoreReadReceipt,
}

/// Visual media is returned with the exact scoped JSON projection under one
/// backend read fence. A separate blob read would permit a mixed owner image.
#[derive(Clone, Debug, PartialEq)]
pub struct StoreScopedVisualMediaProjection {
    pub projection: StoreScopedProjection,
    pub blobs: Vec<StoreSnapshotBlob>,
}

/// Each selected media blob must have one typed episode and one exact root
/// edge. The helper does not treat an arbitrary Store blob as exportable.
pub(crate) use super::perception::scoped_visual_media_owners;

pub(crate) fn validate_scoped_visual_media_blobs(
    owners: &BTreeMap<String, super::perception::PerceptionMediaOwnerRefV1>,
    blobs: &[StoreSnapshotBlob],
    capacity: StoreCapacityBudget,
) -> Result<()> {
    let mut seen = BTreeSet::new();
    let mut total_bytes = 0usize;
    for blob in blobs {
        if blob.namespace != super::perception::PERCEPTION_MEDIA_NAMESPACE
            || !seen.insert(blob.key.as_str())
        {
            return Err(Error::config(
                "store_scoped_visual_media",
                "media blob namespace or key is invalid or duplicated",
            ));
        }
        let owner = owners.get(&blob.key).ok_or_else(|| {
            Error::config(
                "store_scoped_visual_media",
                "media blob has no selected episode owner",
            )
        })?;
        if blob.value.len() != owner.byte_len
            || format!("sha256:{:x}", Sha256::digest(&blob.value)) != owner.sha256
        {
            return Err(Error::config(
                "store_scoped_visual_media",
                "media bytes differ from typed owner digest",
            ));
        }
        total_bytes = total_bytes.checked_add(blob.value.len()).ok_or_else(|| {
            Error::config("store_scoped_visual_media", "media byte count overflow")
        })?;
    }
    if seen.len() != owners.len()
        || total_bytes > capacity.blob_max_bytes
        || seen.len() > capacity.kv_max_entries
    {
        return Err(Error::config(
            "store_scoped_visual_media",
            "selected media closure exceeds budget or omits an owner",
        ));
    }
    Ok(())
}

pub(crate) fn collect_scoped_visual_media_under_fence(
    projection: StoreScopedProjection,
    capacity: StoreCapacityBudget,
    mut read_blob: impl FnMut(&str, usize) -> Result<Option<Vec<u8>>>,
) -> Result<StoreScopedVisualMediaProjection> {
    let owners = scoped_visual_media_owners(&projection.scope, &projection.json_docs)?;
    let mut blobs = Vec::with_capacity(owners.len());
    let mut remaining = capacity.blob_max_bytes;
    for (key, owner) in &owners {
        if owner.byte_len > remaining {
            return Err(Error::config(
                "store_scoped_visual_media",
                "selected media bytes exceed pinned read budget",
            ));
        }
        let value = read_blob(key, remaining)?.ok_or_else(|| {
            Error::config("store_scoped_visual_media", "typed media owner has no blob")
        })?;
        remaining = remaining.saturating_sub(value.len());
        blobs.push(StoreSnapshotBlob {
            namespace: super::perception::PERCEPTION_MEDIA_NAMESPACE.into(),
            key: key.clone(),
            value,
        });
    }
    validate_scoped_visual_media_blobs(&owners, &blobs, capacity)?;
    Ok(StoreScopedVisualMediaProjection { projection, blobs })
}

pub(crate) fn reject_visual_episode_in_plain_scoped_replace(
    request: &StoreScopedProjectionReplaceRequest,
) -> Result<()> {
    if request.json_namespaces.iter().any(|namespace| {
        namespace == super::perception::PERCEPTION_EPISODE_NAMESPACE
            || namespace == super::perception::PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE
    }) || request.json_docs.iter().any(|doc| {
        doc.namespace == super::perception::PERCEPTION_EPISODE_NAMESPACE
            || doc.namespace == super::perception::PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE
    }) {
        return Err(Error::config(
            "store_scoped_visual_media",
            "visual episodes require the atomic visual-media scoped replace",
        ));
    }
    Ok(())
}

pub(crate) struct ScopedVisualMediaReplacePlan {
    pub deleted_keys: BTreeSet<String>,
}

pub(crate) fn plan_scoped_visual_media_replace(
    request: &StoreScopedProjectionReplaceRequest,
    before_docs: &[StoreSnapshotJsonDoc],
    media_blobs: &[StoreSnapshotBlob],
    capacity: StoreCapacityBudget,
) -> Result<ScopedVisualMediaReplacePlan> {
    if !request
        .json_namespaces
        .iter()
        .any(|value| value == super::perception::PERCEPTION_EPISODE_NAMESPACE)
        || !request
            .json_namespaces
            .iter()
            .any(|value| value == super::perception::PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE)
    {
        return Err(Error::config(
            "store_scoped_visual_media",
            "atomic visual replace requires episode and dependents namespaces",
        ));
    }
    let protected_visual_namespace = |namespace: &str| {
        namespace == super::perception::PERCEPTION_EPISODE_NAMESPACE
            || namespace == super::perception::PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE
    };
    let incoming_visual_docs = request
        .json_docs
        .iter()
        .filter(|doc| protected_visual_namespace(&doc.namespace))
        .map(|doc| ((doc.namespace.as_str(), doc.key.as_str()), &doc.value))
        .collect_btree_map();
    for prior in before_docs
        .iter()
        .filter(|doc| protected_visual_namespace(&doc.namespace))
    {
        if incoming_visual_docs
            .get(&(prior.namespace.as_str(), prior.key.as_str()))
            .is_none_or(|value| *value != &prior.value)
        {
            return Err(Error::config(
                "store_scoped_visual_media",
                "archive cannot delete or rewrite a live visual episode or source root; use governed source control",
            ));
        }
    }
    let before = scoped_visual_media_owners(&request.scope, before_docs)?;
    let after = scoped_visual_media_owners(&request.scope, &request.json_docs)?;
    validate_scoped_visual_media_blobs(&after, media_blobs, capacity)?;
    Ok(ScopedVisualMediaReplacePlan {
        deleted_keys: before.into_keys().collect(),
    })
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StoreScopedProjectionReplaceRequest {
    pub scope: StoreScopedProjectionScope,
    pub json_namespaces: Vec<String>,
    pub json_docs: Vec<StoreSnapshotJsonDoc>,
    pub events: Vec<MemoryStoreEvent>,
    pub preserve_protected_owner_state: bool,
    /// Store-planned, non-wire source closure. Raw backend harness requests may
    /// omit it only when no governed source is present in the replaced image.
    pub source_closure: Option<Box<super::platform::scoped_projection_source::ScopedSourceClosure>>,
}

fn operation_kind_is_protected_owner(operation_kind: MemoryMutationOperationKind) -> bool {
    matches!(
        operation_kind,
        MemoryMutationOperationKind::ContinuityCapsuleErase
            | MemoryMutationOperationKind::RuntimeSkillErase
            | MemoryMutationOperationKind::RetiredSubjectResidueErase
            | MemoryMutationOperationKind::VisualMemoryWithdrawal
            | MemoryMutationOperationKind::ConversationCompaction
            | MemoryMutationOperationKind::SoulEvidence
            | MemoryMutationOperationKind::SoulProvision
            | MemoryMutationOperationKind::SoulRevision
            | MemoryMutationOperationKind::SoulArchive
            | MemoryMutationOperationKind::SoulRestore
            | MemoryMutationOperationKind::SoulReset
            | MemoryMutationOperationKind::SoulReseed
            | MemoryMutationOperationKind::SoulDelete
            | MemoryMutationOperationKind::RelationshipControl
            | MemoryMutationOperationKind::ProceduralLearning
            | MemoryMutationOperationKind::ProceduralLifecycle
            | MemoryMutationOperationKind::ProceduralProducerControl
    )
}

pub(crate) fn json_document_is_protected_owner(namespace: &str, value: &Value) -> Result<bool> {
    if matches!(
        namespace,
        super::compaction::CHECKPOINT
            | super::compaction::GOVERNANCE
            | super::platform::subject_authority::NAMESPACE
    ) || namespace == super::procedural_selection::NAMESPACE
        || crate::store_internal::schema::is_runtime_skill_protected_json_namespace(namespace)
        || crate::store_internal::schema::is_subject_soul_protected_json_namespace(namespace)
        || crate::store_internal::schema::is_relationship_source_protected_json_namespace(namespace)
        || matches!(
            namespace,
            crate::store_internal::schema::AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE
                | crate::store_internal::schema::AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE
                | crate::store_internal::schema::AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE
                | crate::store_internal::schema::PROCEDURAL_FEEDBACK_JOB_NAMESPACE
                | crate::store_internal::schema::PROCEDURAL_PRODUCER_BINDING_NAMESPACE
                | crate::store_internal::schema::PROCEDURAL_PRODUCER_HEAD_NAMESPACE
                | crate::store_internal::schema::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE
                | crate::store_internal::schema::PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE
                | crate::store_internal::schema::PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE
                | crate::store_internal::schema::PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE
                | crate::store_internal::schema::PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE
        )
    {
        return Ok(true);
    }
    let operation_kind = match namespace {
        MEMORY_MUTATION_RECEIPT_NAMESPACE => {
            let receipt =
                bm_core::compact_runtime::json::from_value::<MemoryMutationReceipt>(value.clone())
                    .map_err(|error| Error::config("store_scoped_projection", error.to_string()))?;
            receipt.validate_contract()?;
            Some(receipt.identity.operation_kind())
        }
        MEMORY_MUTATION_AUDIT_NAMESPACE => {
            let audit = bm_core::compact_runtime::json::from_value::<MemoryMutationAuditRecord>(
                value.clone(),
            )
            .map_err(|error| Error::config("store_scoped_projection", error.to_string()))?;
            audit.validate_contract()?;
            Some(audit.identity.operation_kind())
        }
        _ => None,
    };
    Ok(operation_kind.is_some_and(operation_kind_is_protected_owner))
}

pub(crate) fn event_is_protected_owner(event: &MemoryStoreEvent) -> bool {
    matches!(
        event.plane.as_str(),
        super::compaction::CHECKPOINT | super::compaction::GOVERNANCE
    ) || event.plane == super::procedural_feedback::EVENT_PLANE
        || event.plane == super::procedural_selection::NAMESPACE
        || crate::store_internal::schema::is_runtime_skill_protected_json_namespace(&event.plane)
        || event
            .payload
            .get("operation")
            .is_some_and(|operation| operation.starts_with("procedural_selection."))
        || crate::store_internal::schema::is_subject_soul_protected_json_namespace(&event.plane)
        || crate::store_internal::schema::is_relationship_source_protected_json_namespace(
            &event.plane,
        )
        || event.payload.get("operation").is_some_and(|operation| {
            operation.starts_with("subject_soul.")
                || operation.starts_with("relationship_source.")
                || operation.starts_with("agent_tool_experience.")
                || operation.starts_with("runtime_skill.")
                || operation.starts_with("post_turn.procedural.")
                || operation == "conversation.transcript.compact"
                || operation == "conversation.transcript.lifecycle"
        })
}

pub(crate) fn json_document_is_preserved_by_scoped_projection(
    namespace: &str,
    value: &Value,
    request: &StoreScopedProjectionReplaceRequest,
) -> Result<bool> {
    // A local turn's visual taint is durable replay authority. Replacing a
    // memory projection may add imported taint, but cannot erase local taint.
    if namespace == super::perception::PERCEPTION_TURN_TAINT_NAMESPACE {
        return Ok(true);
    }
    // A public-only subject archive carries no transcript query replacement.
    // Its omission must not delete the MemorySpace-wide cursor authority used
    // by retained conversations in other subjects. Full transcript restores
    // still replace this authority with the freshly planned incarnation.
    if namespace == super::transcript_query::TRANSCRIPT_QUERY_KEYRING_NAMESPACE
        && !request
            .json_docs
            .iter()
            .any(|doc| doc.namespace == namespace)
    {
        return Ok(true);
    }
    Ok(request.preserve_protected_owner_state
        && json_document_is_protected_owner(namespace, value)?)
}

pub(crate) fn event_is_replaced_by_scoped_projection(
    event: &MemoryStoreEvent,
    request: &StoreScopedProjectionReplaceRequest,
) -> bool {
    crate::store_internal::transaction::event_matches_scoped_projection(event, &request.scope)
        && !(request.preserve_protected_owner_state && event_is_protected_owner(event))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreScopedProjectionReplaceReport {
    pub admission_report_id: String,
    pub deleted_json: usize,
    pub inserted_json: usize,
    pub deleted_events: usize,
    pub inserted_events: usize,
}

pub(crate) use super::manifest::materialize_metric_event_source;
pub use super::manifest::StoreMetricEventSourceRead;

pub trait StoreEngine: StoreEventLog {
    /// Plans and commits writes under one physical writer fence. An error leaves the committed store unchanged.
    fn with_atomic_write(
        &self,
        _run: &mut dyn FnMut(std::sync::Arc<dyn StoreEngine>) -> Result<()>,
    ) -> Result<()> {
        Err(Error::config_code(
            "store_atomic_write",
            "atomic_batch_unsupported",
        ))
    }

    #[cfg(feature = "sqlite-store")]
    fn sqlite_archive_source(&self) -> Option<&super::sqlite::SqliteStoreEngine> {
        None
    }

    fn admission_authority(&self) -> &StoreAdmissionAuthority;
    fn read_metric_events(
        &self,
        capacity: StoreCapacityBudget,
    ) -> Result<StoreMetricEventSourceRead>;
    #[cfg(feature = "nonproduction-replay-harness")]
    fn store_capacity(&self) -> StoreCapacityBudget;
    #[cfg(feature = "nonproduction-replay-harness")]
    fn commit_transaction(
        &self,
        request: &StoreTransactionRequest,
    ) -> Result<StoreTransactionReport> {
        let admission = StoreTransactionAdmission::for_nonproduction_harness(
            self.store_capacity(),
            self.admission_authority(),
        );
        self.commit_transaction_admitted(request, &admission)
    }
    /// Validate the authority bound to admission inside the same write fence
    /// as the mutations, before staging the transaction's content read set.
    fn commit_transaction_admitted(
        &self,
        request: &StoreTransactionRequest,
        admission: &StoreTransactionAdmission,
    ) -> Result<StoreTransactionReport>;
    #[cfg(feature = "nonproduction-replay-harness")]
    fn read_consistent(
        &self,
        request: &StoreConsistentReadRequest,
    ) -> Result<StoreConsistentReadResult>;
    fn read_consistent_known_keys(
        &self,
        json_keys: &[(String, String)],
        blob_keys: &[(String, String)],
        include_events: bool,
        capacity: StoreCapacityBudget,
    ) -> Result<StoreBoundedKnownKeyReadResult>;
    fn open_immutable_read_session<'a>(
        &'a self,
        capacity: StoreCapacityBudget,
    ) -> Result<Box<dyn StoreImmutableReadSession + 'a>>;
    fn read_scoped_projection(
        &self,
        request: &StoreScopedProjectionRequest,
        capacity: StoreCapacityBudget,
    ) -> Result<StoreScopedProjection>;
    fn read_scoped_projection_with_visual_media(
        &self,
        request: &StoreScopedProjectionRequest,
        capacity: StoreCapacityBudget,
    ) -> Result<StoreScopedVisualMediaProjection>;
    fn read_scoped_projection_with_transcript_blobs(
        &self,
        request: &StoreScopedProjectionRequest,
        capacity: StoreCapacityBudget,
        include_visual_media: bool,
    ) -> Result<StoreScopedVisualMediaProjection> {
        if include_visual_media {
            self.read_scoped_projection_with_visual_media(request, capacity)
        } else {
            let projection = self.read_scoped_projection(request, capacity)?;
            Ok(StoreScopedVisualMediaProjection {
                projection,
                blobs: Vec::new(),
            })
        }
    }
    fn replace_scoped_projection(
        &self,
        request: &StoreScopedProjectionReplaceRequest,
        admission: &StoreTransactionAdmission,
    ) -> Result<StoreScopedProjectionReplaceReport>;
    fn replace_scoped_projection_with_visual_media(
        &self,
        request: &StoreScopedProjectionReplaceRequest,
        media_blobs: &[StoreSnapshotBlob],
        admission: &StoreTransactionAdmission,
    ) -> Result<StoreScopedProjectionReplaceReport>;
    #[cfg(feature = "nonproduction-replay-harness")]
    fn replace_scoped_projection_with_capacity(
        &self,
        request: &StoreScopedProjectionReplaceRequest,
        operation_capacity: StoreCapacityBudget,
    ) -> Result<StoreScopedProjectionReplaceReport> {
        let admission = StoreTransactionAdmission::for_nonproduction_harness(
            operation_capacity,
            self.admission_authority(),
        );
        self.replace_scoped_projection(request, &admission)
    }
    fn get_json_value(&self, namespace: &str, key: &str) -> Result<Option<Value>>;
    #[cfg(feature = "nonproduction-replay-harness")]
    fn put_json_value(&self, namespace: &str, key: &str, value: Value) -> Result<()>;
    fn put_json_value_and_event(
        &self,
        namespace: &str,
        key: &str,
        value: Value,
        event: MemoryStoreEvent,
        admission: &StoreTransactionAdmission,
    ) -> Result<()> {
        let request = StoreTransactionRequest::new(
            format!("{}:put-json", event.event_id),
            Vec::new(),
            vec![
                StoreEngineMutation::PutJson {
                    namespace: namespace.to_string(),
                    key: key.to_string(),
                    value,
                },
                StoreEngineMutation::AppendEvent {
                    event: Box::new(event),
                },
            ],
            None,
        );
        self.commit_transaction_admitted(&request, admission)
            .map(|_| ())
    }
    #[cfg(feature = "nonproduction-replay-harness")]
    fn delete_json_value(&self, namespace: &str, key: &str) -> Result<bool>;
    fn delete_json_value_and_materialize_event(
        &self,
        namespace: &str,
        key: &str,
        event_template: ConditionalDeleteEventTemplate,
        admission: &StoreTransactionAdmission,
    ) -> Result<bool> {
        let transaction_id = format!("{}:delete-json", event_template.event_id());
        let request = StoreTransactionRequest::new(
            transaction_id,
            Vec::new(),
            vec![StoreEngineMutation::delete_json_if_present(
                namespace,
                key,
                event_template,
            )],
            None,
        );
        self.commit_transaction_admitted(&request, admission)
            .map(|report| report.changed_json == 1)
    }
    fn message_index_window(
        &self,
        query: &super::message_index::MessageSelection<'_>,
        after: Option<&super::message_index::MessageIndexPosition>,
        limit: usize,
    ) -> Result<Vec<(String, super::message_index::MessageIndexCandidate)>> {
        use super::message_index::{NAMESPACE, STAGE};
        let start = query.first_key(after);
        let mut keys = self.list_json_keys(NAMESPACE)?;
        keys.sort_unstable();
        let rows = keys
            .into_iter()
            .filter(|key| key.as_str() > start)
            .map(|key| {
                let value = self
                    .get_json_value(NAMESPACE, &key)?
                    .ok_or_else(|| Error::config(STAGE, "missing selected message index row"))?;
                let row = serde_json::from_value(value)
                    .map_err(|error| Error::config(STAGE, error.to_string()))?;
                Ok((key, row))
            });
        query.portable_window(after, limit, rows)
    }
    fn catalog_window(
        &self,
        selection: &super::transcript_query::CatalogSelection<'_>,
        after: Option<(u64, &str, &str)>,
        limit: usize,
    ) -> Result<Vec<bm_core::memory::ConversationCatalogHead>> {
        use super::transcript_query::TRANSCRIPT_CATALOG_HEAD_NAMESPACE;
        let rows = self
            .list_json_keys(TRANSCRIPT_CATALOG_HEAD_NAMESPACE)?
            .into_iter()
            .map(|key| {
                let value = self
                    .get_json_value(TRANSCRIPT_CATALOG_HEAD_NAMESPACE, &key)?
                    .ok_or_else(|| {
                        Error::config(
                            "conversation_transcript_catalog_index",
                            "missing selected catalog head",
                        )
                    })?;
                let head = serde_json::from_value(value).map_err(|error| {
                    Error::config("conversation_transcript_catalog_index", error.to_string())
                })?;
                Ok((key, head))
            });
        selection.select(rows, after, limit)
    }
    fn list_json_keys(&self, namespace: &str) -> Result<Vec<String>>;
    fn list_json_keys_by_prefix_window(
        &self,
        namespace: &str,
        prefix: &str,
        after_key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut keys: Vec<String> = self
            .list_json_keys(namespace)?
            .into_iter()
            .filter(|key| {
                key.starts_with(prefix) && after_key.is_none_or(|after| key.as_str() > after)
            })
            .collect();
        keys.sort_unstable();
        keys.truncate(limit);
        Ok(keys)
    }
    fn get_blob(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>>;
    #[cfg(feature = "nonproduction-replay-harness")]
    fn put_blob(&self, namespace: &str, key: &str, value: &[u8]) -> Result<()>;
    fn put_blob_and_event(
        &self,
        namespace: &str,
        key: &str,
        value: &[u8],
        event: MemoryStoreEvent,
        admission: &StoreTransactionAdmission,
    ) -> Result<()> {
        let request = StoreTransactionRequest::new(
            format!("{}:put-blob", event.event_id),
            Vec::new(),
            vec![
                StoreEngineMutation::PutBlob {
                    namespace: namespace.to_string(),
                    key: key.to_string(),
                    value: value.to_vec(),
                },
                StoreEngineMutation::AppendEvent {
                    event: Box::new(event),
                },
            ],
            None,
        );
        self.commit_transaction_admitted(&request, admission)
            .map(|_| ())
    }
    #[cfg(feature = "nonproduction-replay-harness")]
    fn delete_blob(&self, namespace: &str, key: &str) -> Result<bool>;
    fn delete_blob_and_materialize_event(
        &self,
        namespace: &str,
        key: &str,
        event_template: ConditionalDeleteEventTemplate,
        admission: &StoreTransactionAdmission,
    ) -> Result<bool> {
        let transaction_id = format!("{}:delete-blob", event_template.event_id());
        let request = StoreTransactionRequest::new(
            transaction_id,
            Vec::new(),
            vec![StoreEngineMutation::delete_blob_if_present(
                namespace,
                key,
                event_template,
            )],
            None,
        );
        self.commit_transaction_admitted(&request, admission)
            .map(|report| report.changed_blobs == 1)
    }
    fn list_blob_keys(&self, namespace: &str) -> Result<Vec<String>>;
    #[cfg(feature = "nonproduction-replay-harness")]
    fn replace_snapshot(
        &self,
        json_namespaces: &[&str],
        blob_namespaces: &[&str],
        json_docs: &[StoreSnapshotJsonDoc],
        blobs: &[StoreSnapshotBlob],
        events: &[MemoryStoreEvent],
    ) -> Result<StoreSnapshotReplaceReport>;
}

pub(crate) fn prefix_exclusive_upper_bound(prefix: &str) -> Option<String> {
    let mut bytes = prefix.as_bytes().to_vec();
    while let Some(last) = bytes.pop() {
        if last < 0x7f {
            bytes.push(last + 1);
            return String::from_utf8(bytes).ok();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store_internal::{MemoryStoreEventKind, StoreEventScope};

    #[test]
    fn procedural_selection_signing_authority_is_never_public_archive_content() {
        assert!(json_document_is_protected_owner(
            "procedural_selection_authorities_private",
            &serde_json::json!({"secret_hex": "synthetic-secret-must-never-export"}),
        )
        .expect("protected owner classification"));
        assert!(
            !json_document_is_protected_owner("chat_messages", &serde_json::json!({}))
                .expect("ordinary owner classification")
        );
    }

    fn metric_event() -> MemoryStoreEvent {
        MemoryStoreEvent::new(
            "metric-event",
            MemoryStoreEventKind::RuntimeLifecycle,
            StoreEventScope::system("metrics"),
            10,
        )
        .with_payload("operation", "recall")
        .with_payload("success", "true")
        .with_payload("result", "ok")
    }

    #[test]
    fn metric_event_materialization_admits_exact_bytes_and_rejects_n_plus_one() {
        let event = metric_event();
        let exact_bytes = bm_core::compact_runtime::json::to_vec(&event)
            .expect("event bytes")
            .len();
        let mut exact_capacity = StoreCapacityBudget::full();
        exact_capacity.event_log_max_items = 1;
        exact_capacity.snapshot_max_bytes = exact_bytes;

        let admitted =
            materialize_metric_event_source(std::slice::from_ref(&event), exact_capacity)
                .expect("exact metric bytes");
        assert_eq!(admitted.accounted_snapshot_bytes, exact_bytes);
        assert_eq!(admitted.events, vec![event.clone()]);

        let mut below_capacity = exact_capacity;
        below_capacity.snapshot_max_bytes = exact_bytes - 1;
        let error = materialize_metric_event_source(&[event], below_capacity)
            .expect_err("N+1 bytes must fail before the event vector is cloned");
        assert_eq!(error.stage(), "runtime_metrics_event_bytes");
    }

    #[test]
    fn scoped_import_cannot_omit_episode_or_rewrite_its_source_root() {
        let episode_namespace = super::super::perception::PERCEPTION_EPISODE_NAMESPACE;
        let root_namespace = super::super::perception::PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE;
        let scope = StoreScopedProjectionScope::subject("space", "subject").unwrap();
        let episode = StoreSnapshotJsonDoc {
            namespace: episode_namespace.into(),
            key: "episode-a".into(),
            value: serde_json::json!({"existing": true}),
        };
        let root = StoreSnapshotJsonDoc {
            namespace: root_namespace.into(),
            key: "episode-a".into(),
            value: serde_json::json!({"edges": ["soul-revision"]}),
        };
        let request = |json_docs| StoreScopedProjectionReplaceRequest {
            scope: scope.clone(),
            json_namespaces: vec![episode_namespace.into(), root_namespace.into()],
            json_docs,
            events: Vec::new(),
            preserve_protected_owner_state: true,
            source_closure: None,
        };
        let before = vec![episode.clone(), root.clone()];
        assert!(plan_scoped_visual_media_replace(
            &request(vec![root.clone()]),
            &before,
            &[],
            StoreCapacityBudget::full(),
        )
        .is_err());
        let rewritten_root = StoreSnapshotJsonDoc {
            value: serde_json::json!({"edges": []}),
            ..root
        };
        assert!(plan_scoped_visual_media_replace(
            &request(vec![episode, rewritten_root]),
            &before,
            &[],
            StoreCapacityBudget::full(),
        )
        .is_err());
    }
}
