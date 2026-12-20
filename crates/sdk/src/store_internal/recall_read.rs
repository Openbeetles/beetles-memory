#![allow(unused_imports)]
#[cfg_attr(
    feature = "target-esp",
    path = "recall_read/procedural_authority_esp.rs"
)]
mod procedural_authority;

pub(crate) use procedural_authority::MaterializedAgentToolExperienceScopeClosure;

#[cfg_attr(
    feature = "target-esp",
    path = "recall_read/historical_evidence_esp.rs"
)]
mod historical_evidence;

#[allow(unused_imports)]
use bm_core::compact_runtime::CompactBTreeExt;

#[allow(unused_imports)]
use bm_core::compact_runtime::CompactSortExt;

use std::cell::RefCell;

use std::cmp::Reverse;

use std::collections::{BTreeMap, BTreeSet};

use std::sync::Arc;

use bm_core::agent::{ActiveWorkRecord, ActiveWorkStore};

use bm_core::budget::RuntimeBudgetReport;

use bm_core::memory::{
    build_long_term_current_recall_authority,
    build_long_term_current_recall_authority_with_verified_scope,
    build_long_term_historical_recall_authority, long_term_version_head_key,
    long_term_version_material_key, long_term_version_scope_manifest_key,
    scoped_governed_evidence_document_key, scoped_long_term_control_storage_key,
    select_long_term_version_as_of, select_long_term_version_current,
    validate_governed_evidence_document, validate_long_term_scope_manifest_root, ContinuityCapsule,
    ContinuityCapsuleDraft, ContinuityCapsuleScopeKind, ContinuityCapsuleStore,
    ContinuityCapsuleWriteOutcome, ConversationCatalogCandidatePage, ConversationKey,
    ConversationTranscriptStore, DerivedMemoryRef, GovernedEvidenceDocument,
    GovernedMemoryOwnerRef, GovernedOwnerRevisionRef, LongTermCurrentRecallAuthority,
    LongTermHistoricalRecallAuthority, LongTermMemoryControlRevision, LongTermMemoryEntry,
    LongTermMemoryHeadManifest, LongTermMemoryQuery, LongTermMemoryReadStore,
    LongTermMemoryVersionHeadBinding, LongTermMemoryVersionMaterial,
    LongTermMemoryVersionReadProjection, LongTermMemoryVersionScopeManifest, MemoryStore,
    PremiseTypedSource, RedactedTranscriptSlice, SessionMessage, SessionMessageRecord,
    SessionStore, SessionSummaryStore, SubjectSoulReadRequestV1, TranscriptActivityCandidateReport,
    TranscriptActivityQuery, TranscriptAppendIntent, TranscriptAttrEnvelope,
    TranscriptAttrWriteReport, TranscriptCatalogQuery, TranscriptCommitReport,
    TranscriptConversationAlias, TranscriptLifecycleReport, TranscriptLifecycleRequest,
    TranscriptReplayView, TranscriptSearchCandidatePage, TranscriptSearchQuery,
    TranscriptTimelineCandidatePage, TranscriptTimelineQuery, TranscriptTurnPage,
    TranscriptTurnRecord, TurnLedger, TurnLedgerStore, LONG_TERM_CONTROL_REVISION_NAMESPACE,
    LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
};

use bm_core::platform::SkillStorage;

use bm_core::skills::{
    agent_tool_experience_head_key, agent_tool_experience_material_key,
    agent_tool_experience_scope_manifest_key, runtime_skill_scope_manifest_key,
    validate_agent_tool_experience_owner_history, validate_agent_tool_experience_scope_closure,
    AgentToolExperienceHeadStateV3, AgentToolExperienceOwnerHeadV3,
    AgentToolExperienceOwningScopeV1, AgentToolExperienceRevisionMaterialV4,
    AgentToolExperienceScopeManifestV1, RuntimeSkillOwnerBinding, RuntimeSkillOwnerRecord,
    RuntimeSkillOwningScope, RuntimeSkillPremise, RuntimeSkillScopeManifest,
};

use bm_core::task_execution::{TaskLearningRecord, TaskLearningStore, TaskRunRecord, TaskRunStore};

use bm_core::{Error, Result};

use serde::{de::DeserializeOwned, Deserialize};

use sha2::{Digest, Sha256};

use super::recall_index::{
    decode_typed_recall_index, ConversationRecallManifest, ConversationTranscriptPageIndex,
    TypedRecallIndex, CONVERSATION_TRANSCRIPT_PAGE_SIZE,
};

use super::subject_soul::{
    read_verified_subject_soul_in_session, read_verified_subject_soul_with_relationship_in_session,
    StoreOpenClosureCertificate, SubjectSoulStoreFailure, SubjectSoulVerifiedStoreRead,
};

use super::transaction::{
    StoreBoundedKnownBlobRead, StoreBoundedKnownJsonRead, StoreImmutableReadSession,
};

use crate::StoreReadReceipt;

use bm_core::memory::{
    ProceduralFeedbackApplicationLedgerV3, ProceduralFeedbackJobV2,
    ProceduralLearningReadAvailabilityV1, ProceduralReadAuthorityV1,
    ProceduralSubjectValidityRootV1,
};

type RecallJsonRead = ((String, String), Option<serde_json::Value>);

#[derive(Clone, Debug)]
pub(crate) struct MaterializedLongTermOwnerClosure {
    scope_manifest: Arc<LongTermMemoryVersionScopeManifest>,
    head: Box<LongTermMemoryHeadManifest>,
    owner_materials: Vec<LongTermMemoryVersionMaterial>,
    dependency_heads: Vec<LongTermMemoryHeadManifest>,
    dependency_materials: Vec<LongTermMemoryVersionMaterial>,
    control_revisions: Vec<LongTermMemoryControlRevision>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MaterializedRuntimeSkillScopeClosure {
    memory_space_id: String,
    owning_scope: RuntimeSkillOwningScope,
    manifest: Option<Box<RuntimeSkillScopeManifest>>,
    records: Vec<RuntimeSkillOwnerRecord>,
    read_availability: ProceduralLearningReadAvailabilityV1,
}

#[allow(
    dead_code,
    reason = "typed RuntimeSkill read substrate consumed by the next production runtime step"
)]
impl MaterializedRuntimeSkillScopeClosure {
    pub(crate) fn read_availability(&self) -> ProceduralLearningReadAvailabilityV1 {
        self.read_availability
    }
    pub(crate) fn memory_space_id(&self) -> &str {
        &self.memory_space_id
    }

    pub(crate) fn owning_scope(&self) -> &RuntimeSkillOwningScope {
        &self.owning_scope
    }

    pub(crate) fn manifest(&self) -> Option<&RuntimeSkillScopeManifest> {
        self.manifest.as_deref()
    }

    pub(crate) fn records(&self) -> &[RuntimeSkillOwnerRecord] {
        &self.records
    }
}

#[allow(
    dead_code,
    reason = "foundation type consumed by the production recall integration"
)]
pub(crate) struct RecallImmutableReadContext<'a> {
    session: Box<dyn StoreImmutableReadSession + 'a>,
    archive_catalog: Option<MaterializedArchiveCatalog>,
    final_receipt: RefCell<Option<StoreReadReceipt>>,
    catalog_mode: bool,
    catalog_scope_root: Option<(
        String,
        String,
        Option<Arc<LongTermMemoryVersionScopeManifest>>,
    )>,
    catalog_completed: StoreReadReceipt,
    subject_soul_open_closure_certificate: Option<StoreOpenClosureCertificate>,
    json_cache: BTreeMap<(String, String), Option<serde_json::Value>>,
    blob_cache: BTreeMap<(String, String), Option<Vec<u8>>>,
    json_observations: BTreeMap<(String, String), Option<serde_json::Value>>,
    blob_observations: BTreeMap<(String, String), Option<Vec<u8>>>,
    long_term_scope_roots:
        BTreeMap<(String, String), Option<Arc<LongTermMemoryVersionScopeManifest>>>,
    long_term_owner_closures: BTreeMap<GovernedMemoryOwnerRef, MaterializedLongTermOwnerClosure>,
    runtime_skill_scope_closures:
        BTreeMap<(String, RuntimeSkillOwningScope), MaterializedRuntimeSkillScopeClosure>,
    agent_tool_experience_scope_closures: BTreeMap<
        (String, AgentToolExperienceOwningScopeV1),
        MaterializedAgentToolExperienceScopeClosure,
    >,
    runtime_skill_premise_evidence: BTreeMap<GovernedOwnerRevisionRef, bool>,
    runtime_skill_task_evidence: BTreeMap<(PremiseTypedSource, String), (String, String, String)>,
    facet_ranked_long_term_owners: Vec<GovernedMemoryOwnerRef>,
    budget_deferred_graph_index_keys: BTreeSet<String>,
}

struct RecallSubjectSoulSession<'context, 'session> {
    context: &'context mut RecallImmutableReadContext<'session>,
}

impl StoreImmutableReadSession for RecallSubjectSoulSession<'_, '_> {
    fn read_json_known_keys(
        &mut self,
        addresses: &[(String, String)],
    ) -> Result<Vec<StoreBoundedKnownJsonRead>> {
        self.context.read_json_values(addresses).map(|reads| {
            reads
                .into_iter()
                .map(|((namespace, key), value)| StoreBoundedKnownJsonRead {
                    namespace,
                    key,
                    value,
                })
                .collect()
        })
    }

    fn read_blob_known_keys(
        &mut self,
        addresses: &[(String, String)],
    ) -> Result<Vec<StoreBoundedKnownBlobRead>> {
        addresses
            .iter()
            .map(|(namespace, key)| {
                self.context
                    .read_blob(namespace, key)
                    .map(|value| StoreBoundedKnownBlobRead {
                        namespace: namespace.clone(),
                        key: key.clone(),
                        value,
                    })
            })
            .collect()
    }

    fn receipt(&self) -> Result<StoreReadReceipt> {
        if let Some(receipt) = self.context.final_receipt.borrow().as_ref() {
            return Ok(receipt.clone());
        }
        let receipt = self.context.session.receipt()?;
        self.context.final_receipt.replace(Some(receipt.clone()));
        Ok(receipt)
    }
}

fn current_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

pub(crate) struct RecallReadSetClosureEvidence {
    pub(crate) read_set_exact: bool,
}

#[allow(
    dead_code,
    reason = "foundation API consumed by the production recall integration"
)]
impl<'a> RecallImmutableReadContext<'a> {
    pub(crate) fn new(session: Box<dyn StoreImmutableReadSession + 'a>) -> Self {
        Self {
            session,
            archive_catalog: None,
            final_receipt: RefCell::new(None),
            catalog_mode: false,
            catalog_scope_root: None,
            catalog_completed: StoreReadReceipt::default(),
            subject_soul_open_closure_certificate: None,
            json_cache: BTreeMap::new(),
            blob_cache: BTreeMap::new(),
            json_observations: BTreeMap::new(),
            blob_observations: BTreeMap::new(),
            long_term_scope_roots: BTreeMap::new(),
            long_term_owner_closures: BTreeMap::new(),
            runtime_skill_scope_closures: BTreeMap::new(),
            agent_tool_experience_scope_closures: BTreeMap::new(),
            runtime_skill_premise_evidence: BTreeMap::new(),
            runtime_skill_task_evidence: BTreeMap::new(),
            facet_ranked_long_term_owners: Vec::new(),
            budget_deferred_graph_index_keys: BTreeSet::new(),
        }
    }

    pub(crate) fn new_catalog(
        mut session: Box<dyn StoreImmutableReadSession + 'a>,
    ) -> Result<Self> {
        session.begin_catalog_scan()?;
        let mut context = Self::new(session);
        context.catalog_mode = true;
        Ok(context)
    }

    pub(crate) fn pin_long_term_catalog_scope_root(
        &mut self,
        memory_space_id: &str,
    ) -> Result<Option<LongTermMemoryVersionScopeManifest>> {
        if !self.catalog_mode || self.catalog_scope_root.is_some() {
            return Err(Error::config(
                "long_term_catalog_read",
                "catalog scope root must be pinned exactly once in catalog mode",
            ));
        }
        let key = long_term_version_scope_manifest_key(memory_space_id, memory_space_id)?;
        let root = self.read_json::<LongTermMemoryVersionScopeManifest>(
            crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
            &key,
        )?;
        if let Some(root) = root.as_ref() {
            validate_long_term_scope_root_shape(root, &key, memory_space_id, memory_space_id)?;
        }
        self.catalog_scope_root = Some((
            memory_space_id.to_string(),
            memory_space_id.to_string(),
            root.clone().map(Arc::new),
        ));
        Ok(root)
    }

    /// Finish one bounded Store batch while keeping its underlying immutable
    /// snapshot open. Only the typed scope root survives for subsequent owners.
    pub(crate) fn checkpoint_catalog_batch(&mut self) -> Result<()> {
        if !self.catalog_mode {
            return Err(Error::config(
                "long_term_catalog_read",
                "catalog checkpoint requires catalog mode",
            ));
        }
        self.ensure_receipt_not_finalized()?;
        let batch = self.session.checkpoint_catalog_batch()?;
        let (json_doc_count, blob_count, entry_count, json_bytes, blob_bytes) =
            self.observed_read_metrics()?;
        if batch.json_doc_count != json_doc_count
            || batch.blob_count != blob_count
            || batch.entry_count != entry_count
            || batch.json_bytes != json_bytes
            || batch.blob_bytes != blob_bytes
        {
            return Err(Error::config(
                "long_term_catalog_read",
                "catalog batch receipt differs from the exact observed batch",
            ));
        }
        self.catalog_completed.json_doc_count = self
            .catalog_completed
            .json_doc_count
            .checked_add(json_doc_count)
            .ok_or_else(|| Error::config("long_term_catalog_read", "JSON count overflow"))?;
        self.catalog_completed.blob_count = self
            .catalog_completed
            .blob_count
            .checked_add(blob_count)
            .ok_or_else(|| Error::config("long_term_catalog_read", "blob count overflow"))?;
        self.catalog_completed.entry_count = self
            .catalog_completed
            .entry_count
            .checked_add(entry_count)
            .ok_or_else(|| Error::config("long_term_catalog_read", "entry count overflow"))?;
        self.catalog_completed.json_bytes = self
            .catalog_completed
            .json_bytes
            .checked_add(json_bytes)
            .ok_or_else(|| Error::config("long_term_catalog_read", "JSON byte count overflow"))?;
        self.catalog_completed.blob_bytes = self
            .catalog_completed
            .blob_bytes
            .checked_add(blob_bytes)
            .ok_or_else(|| Error::config("long_term_catalog_read", "blob byte count overflow"))?;
        self.json_cache.clear();
        self.blob_cache.clear();
        self.json_observations.clear();
        self.blob_observations.clear();
        self.long_term_scope_roots.clear();
        self.long_term_owner_closures.clear();
        self.facet_ranked_long_term_owners.clear();
        self.budget_deferred_graph_index_keys.clear();
        Ok(())
    }

    pub(super) fn observed_read_metrics(&self) -> Result<(usize, usize, usize, usize, usize)> {
        let json_doc_count = self
            .json_observations
            .values()
            .filter(|value| value.is_some())
            .count();
        let blob_count = self
            .blob_observations
            .values()
            .filter(|value| value.is_some())
            .count();
        let entry_count = self
            .json_observations
            .len()
            .checked_add(self.blob_observations.len())
            .ok_or_else(|| {
                Error::config("recall_immutable_read_session", "read-set count overflow")
            })?;
        let json_bytes = self
            .json_observations
            .values()
            .filter_map(Option::as_ref)
            .try_fold(0usize, |total, value| {
                let bytes = bm_core::compact_runtime::json::to_vec(value).map_err(|error| {
                    Error::config("recall_immutable_read_session", error.to_string())
                })?;
                total.checked_add(bytes.len()).ok_or_else(|| {
                    Error::config("recall_immutable_read_session", "JSON byte count overflow")
                })
            })?;
        let blob_bytes = self
            .blob_observations
            .values()
            .filter_map(Option::as_ref)
            .try_fold(0usize, |total, value| {
                total.checked_add(value.len()).ok_or_else(|| {
                    Error::config("recall_immutable_read_session", "blob byte count overflow")
                })
            })?;
        Ok((
            json_doc_count,
            blob_count,
            entry_count,
            json_bytes,
            blob_bytes,
        ))
    }

    pub(super) fn ensure_receipt_not_finalized(&self) -> Result<()> {
        if self.final_receipt.borrow().is_some() {
            return Err(Error::config(
                "recall_immutable_read_session",
                "immutable read attempted after the final receipt was pinned",
            ));
        }
        Ok(())
    }

    pub(crate) fn with_subject_soul_open_closure_certificate(
        mut self,
        certificate: StoreOpenClosureCertificate,
    ) -> Self {
        self.subject_soul_open_closure_certificate = Some(certificate);
        self
    }

    pub(crate) fn read_verified_subject_soul(
        &mut self,
        memory_space_id: &str,
        soul_id: &str,
        request: &SubjectSoulReadRequestV1,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<SubjectSoulVerifiedStoreRead, SubjectSoulStoreFailure> {
        runtime_budget
            .validate_for_admission(current_unix_secs())
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let certificate = self
            .subject_soul_open_closure_certificate
            .clone()
            .ok_or_else(|| {
                SubjectSoulStoreFailure::from_store(Error::config(
                    "subject_soul_recall_session",
                    "recall session has no pinned Subject Soul closure certificate",
                ))
            })?;
        let mut session = RecallSubjectSoulSession { context: self };
        read_verified_subject_soul_in_session(
            &mut session,
            memory_space_id,
            &request.target_subject_id,
            soul_id,
            request,
            &certificate,
        )
    }

    pub(crate) fn read_verified_subject_soul_with_relationship(
        &mut self,
        memory_space_id: &str,
        soul_id: &str,
        request: &SubjectSoulReadRequestV1,
        relationship_id: Option<&str>,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<SubjectSoulVerifiedStoreRead, SubjectSoulStoreFailure> {
        runtime_budget
            .validate_for_admission(current_unix_secs())
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let certificate = self
            .subject_soul_open_closure_certificate
            .clone()
            .ok_or_else(|| {
                SubjectSoulStoreFailure::from_store(Error::config(
                    "subject_soul_recall_session",
                    "recall session has no pinned Subject Soul closure certificate",
                ))
            })?;
        let mut session = RecallSubjectSoulSession { context: self };
        read_verified_subject_soul_with_relationship_in_session(
            &mut session,
            memory_space_id,
            &request.target_subject_id,
            soul_id,
            request,
            relationship_id,
            &certificate,
        )
    }

    /// A missing graph manifest means empty only if all its dependency lanes
    /// are also empty in this same snapshot. Never enumerate another subject.
    pub(crate) fn graph_has_residue(&mut self, space: &str, subject: &str) -> Result<bool> {
        use bm_core::memory::{
            memory_graph_scope_prefix, MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
            MEMORY_GRAPH_BACKLINK_NAMESPACE, MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
            MEMORY_GRAPH_EDGE_NAMESPACE, MEMORY_GRAPH_INDEX_NAMESPACE,
            MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_NODE_NAMESPACE,
            MEMORY_GRAPH_REVISION_NAMESPACE,
        };
        let prefix = memory_graph_scope_prefix(space, subject);
        for namespace in [
            MEMORY_GRAPH_REVISION_NAMESPACE,
            MEMORY_GRAPH_INDEX_NAMESPACE,
            MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
            MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
            MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
            MEMORY_GRAPH_NODE_NAMESPACE,
            MEMORY_GRAPH_EDGE_NAMESPACE,
            MEMORY_GRAPH_BACKLINK_NAMESPACE,
        ] {
            if !self
                .session
                .json_keys_with_prefix(namespace, &prefix, "", 1)?
                .is_empty()
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) fn materialized_long_term_owner_count(&self) -> usize {
        self.long_term_owner_closures.len()
    }

    pub(crate) fn has_materialized_long_term_owner(
        &self,
        owner_ref: &GovernedMemoryOwnerRef,
    ) -> bool {
        self.long_term_owner_closures.contains_key(owner_ref)
    }

    pub(crate) fn is_materialized_long_term_dependency_head(
        &self,
        owner_ref: &GovernedMemoryOwnerRef,
    ) -> bool {
        self.long_term_owner_closures.values().any(|closure| {
            closure
                .dependency_heads
                .iter()
                .any(|head| &head.owner_ref == owner_ref)
        })
    }

    pub(crate) fn materialized_long_term_owner_refs(&self) -> Vec<GovernedMemoryOwnerRef> {
        self.long_term_owner_closures.keys().cloned().collect()
    }

    pub(crate) fn extend_facet_ranked_long_term_owners(
        &mut self,
        owners: &[GovernedMemoryOwnerRef],
    ) {
        self.facet_ranked_long_term_owners
            .extend(owners.iter().cloned());
    }

    pub(crate) fn facet_ranked_long_term_owners(&self) -> &[GovernedMemoryOwnerRef] {
        &self.facet_ranked_long_term_owners
    }

    pub(crate) fn defer_graph_index_key(&mut self, index_key: String) {
        self.budget_deferred_graph_index_keys.insert(index_key);
    }

    pub(super) fn ensure_long_term_owner_join_budget(
        &self,
        owner_ref: &GovernedMemoryOwnerRef,
        max_distinct_owners: usize,
    ) -> Result<()> {
        if max_distinct_owners == 0
            || self.long_term_owner_closures.len() > max_distinct_owners
            || (!self.long_term_owner_closures.contains_key(owner_ref)
                && self.long_term_owner_closures.len() >= max_distinct_owners)
        {
            return Err(super::store_budget_error(
                "request-pinned validity join budget would be exceeded before owner IO",
            ));
        }
        Ok(())
    }

    pub(super) fn record_json_observation(
        &mut self,
        address: (String, String),
        value: Option<serde_json::Value>,
    ) -> Result<()> {
        if self.json_observations.insert(address, value).is_some() {
            return Err(Error::config(
                "recall_immutable_read_session",
                "backend returned a duplicate JSON observation",
            ));
        }
        Ok(())
    }

    pub(super) fn record_blob_observation(
        &mut self,
        address: (String, String),
        value: Option<Vec<u8>>,
    ) -> Result<()> {
        if self.blob_observations.insert(address, value).is_some() {
            return Err(Error::config(
                "recall_immutable_read_session",
                "backend returned a duplicate blob observation",
            ));
        }
        Ok(())
    }

    pub(crate) fn read_json_value(
        &mut self,
        namespace: &str,
        key: &str,
    ) -> Result<Option<serde_json::Value>> {
        self.ensure_receipt_not_finalized()?;
        let address = (namespace.to_string(), key.to_string());
        // A transient/evicted source still has its exact first-read observation.
        // Reuse that pinned value without promoting it back into the projection
        // cache or reading a second snapshot of the same owner.
        if let Some(value) = self
            .json_cache
            .get(&address)
            .or_else(|| self.json_observations.get(&address))
        {
            return Ok(value.clone());
        }
        let reads = self
            .session
            .read_json_known_keys(std::slice::from_ref(&address))?;
        let [read] = reads.as_slice() else {
            return Err(Error::config(
                "recall_immutable_read_session",
                "backend did not return exactly one JSON address",
            ));
        };
        if read.namespace != namespace || read.key != key {
            return Err(Error::config(
                "recall_immutable_read_session",
                "backend returned a different JSON address",
            ));
        }
        self.record_json_observation(address.clone(), read.value.clone())?;
        self.json_cache.insert(address, read.value.clone());
        Ok(read.value.clone())
    }

    pub(crate) fn read_json_values(
        &mut self,
        addresses: &[(String, String)],
    ) -> Result<Vec<RecallJsonRead>> {
        self.ensure_receipt_not_finalized()?;
        let mut unique = BTreeSet::new();
        let addresses = addresses
            .iter()
            .filter(|address| unique.insert((*address).clone()))
            .cloned()
            .collect::<Vec<_>>();
        let missing = addresses
            .iter()
            .filter(|address| {
                !self.json_cache.contains_key(*address)
                    && !self.json_observations.contains_key(*address)
            })
            .cloned()
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            let reads = self.session.read_json_known_keys(&missing)?;
            if reads.len() != missing.len() {
                return Err(Error::config(
                    "recall_immutable_read_session",
                    "backend did not return every requested JSON address",
                ));
            }
            let expected = missing.iter().cloned().collect_btree_set();
            let mut observed = BTreeSet::new();
            for read in reads {
                let address = (read.namespace, read.key);
                if !expected.contains(&address) || !observed.insert(address.clone()) {
                    return Err(Error::config(
                        "recall_immutable_read_session",
                        "backend returned a different or duplicate JSON address",
                    ));
                }
                self.record_json_observation(address.clone(), read.value.clone())?;
                self.json_cache.insert(address, read.value);
            }
        }
        Ok(addresses
            .into_iter()
            .map(|address| {
                let value = self
                    .json_cache
                    .get(&address)
                    .or_else(|| self.json_observations.get(&address))
                    .cloned()
                    .unwrap_or(None);
                (address, value)
            })
            .collect())
    }

    pub(crate) fn read_json_values_transient(
        &mut self,
        addresses: &[(String, String)],
    ) -> Result<Vec<RecallJsonRead>> {
        self.ensure_receipt_not_finalized()?;
        let mut unique = BTreeSet::new();
        let addresses = addresses
            .iter()
            .filter(|address| unique.insert((*address).clone()))
            .cloned()
            .collect::<Vec<_>>();
        let missing = addresses
            .iter()
            .filter(|address| {
                !self.json_cache.contains_key(*address)
                    && !self.json_observations.contains_key(*address)
            })
            .cloned()
            .collect::<Vec<_>>();
        let reads = if missing.is_empty() {
            BTreeMap::new()
        } else {
            let reads = self.session.read_json_known_keys(&missing)?;
            if reads.len() != missing.len() {
                return Err(Error::config(
                    "recall_immutable_read_session",
                    "backend did not return every transient JSON address",
                ));
            }
            let expected = missing.iter().cloned().collect_btree_set();
            let mut observed = BTreeMap::new();
            for read in reads {
                let address = (read.namespace, read.key);
                if !expected.contains(&address)
                    || observed
                        .insert(address.clone(), read.value.clone())
                        .is_some()
                {
                    return Err(Error::config(
                        "recall_immutable_read_session",
                        "backend returned a different or duplicate transient JSON address",
                    ));
                }
                self.record_json_observation(address, read.value)?;
            }
            observed
        };
        Ok(addresses
            .into_iter()
            .map(|address| {
                let value = self
                    .json_cache
                    .get(&address)
                    .or_else(|| self.json_observations.get(&address))
                    .cloned()
                    .or_else(|| reads.get(&address).cloned())
                    .unwrap_or(None);
                (address, value)
            })
            .collect())
    }

    pub(crate) fn read_json<T: DeserializeOwned>(
        &mut self,
        namespace: &str,
        key: &str,
    ) -> Result<Option<T>> {
        self.read_json_value(namespace, key)?
            .map(|value| {
                bm_core::compact_runtime::json::from_value(value).map_err(|_| {
                    Error::config_code("recall_immutable_read_decode", "invalid_typed_document")
                })
            })
            .transpose()
    }

    pub(crate) fn read_typed_index<T: TypedRecallIndex>(
        &mut self,
        physical_key: &str,
    ) -> Result<Option<T>> {
        self.read_json_value(T::NAMESPACE, physical_key)?
            .map(|value| decode_typed_recall_index::<T>(physical_key, value))
            .transpose()
    }

    #[inline(never)]
    pub(crate) fn materialize_long_term_owner_closure(
        &mut self,
        memory_space_id: &str,
        factual_owner_id: &str,
        owner_ref: &GovernedMemoryOwnerRef,
        max_retained_revisions_per_owner: usize,
        max_distinct_owners: usize,
    ) -> Result<Option<MaterializedLongTermOwnerClosure>> {
        if max_retained_revisions_per_owner == 0 {
            return Err(super::store_budget_error(
                "request-pinned retention limit must be positive",
            ));
        }
        self.ensure_long_term_owner_join_budget(owner_ref, max_distinct_owners)?;
        if let Some(closure) = self.long_term_owner_closures.get(owner_ref) {
            return Ok(Some(closure.clone()));
        }
        let root_key = long_term_version_scope_manifest_key(memory_space_id, factual_owner_id)?;
        let root = if let Some((pinned_space, pinned_owner, pinned_root)) =
            self.catalog_scope_root.as_ref()
        {
            if pinned_space != memory_space_id || pinned_owner != factual_owner_id {
                return Err(Error::config(
                    "long_term_catalog_read",
                    "owner closure differs from the pinned catalog scope",
                ));
            }
            pinned_root.clone()
        } else if let Some(cached_root) = self
            .long_term_scope_roots
            .get(&(memory_space_id.to_string(), factual_owner_id.to_string()))
        {
            cached_root.clone()
        } else {
            let loaded = self
                .read_json::<LongTermMemoryVersionScopeManifest>(
                    crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
                    &root_key,
                )?
                .map(|root| -> Result<Arc<LongTermMemoryVersionScopeManifest>> {
                    validate_long_term_scope_root_shape(
                        &root,
                        &root_key,
                        memory_space_id,
                        factual_owner_id,
                    )?;
                    Ok(Arc::new(root))
                })
                .transpose()?;
            self.long_term_scope_roots.insert(
                (memory_space_id.to_string(), factual_owner_id.to_string()),
                loaded.clone(),
            );
            loaded
        };
        let Some(root) = root else {
            return Ok(None);
        };
        let Some(head_binding) = root
            .head_bindings
            .binary_search_by(|binding| binding.owner_ref.cmp(owner_ref))
            .ok()
            .map(|index| &root.head_bindings[index])
        else {
            return Ok(None);
        };
        let expected_head_key =
            long_term_version_head_key(memory_space_id, factual_owner_id, owner_ref)?;
        if head_binding.head_physical_key != expected_head_key {
            return Err(Error::config(
                "recall_long_term_owner_closure",
                "scope root head binding address drift",
            ));
        }
        let head = self
            .read_json::<LongTermMemoryHeadManifest>(
                crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                &head_binding.head_physical_key,
            )?
            .ok_or_else(|| {
                Error::config(
                    "recall_long_term_owner_closure",
                    "scope root head binding is missing its exact head",
                )
            })?;
        if LongTermMemoryVersionHeadBinding::from_head(&head)? != *head_binding
            || head.owner_ref != *owner_ref
            || head.memory_space_id != memory_space_id
            || head.factual_owner_id != factual_owner_id
        {
            return Err(Error::config(
                "recall_long_term_owner_closure",
                "long-term head identity, digest, or scope drift",
            ));
        }
        if head.retained_revision_digests.len() > max_retained_revisions_per_owner {
            return Err(super::store_budget_error(
                "retained revision count exceeds request budget",
            ));
        }

        let material_addresses = head
            .retained_revision_digests
            .iter()
            .map(|retained| {
                Ok((
                    crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
                    long_term_version_material_key(
                        memory_space_id,
                        factual_owner_id,
                        owner_ref,
                        retained.owner_revision,
                    )?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let owner_materials = self
            .read_json_values(&material_addresses)?
            .into_iter()
            .map(|((_, key), value)| {
                value
                    .ok_or_else(|| {
                        Error::config(
                            "recall_long_term_owner_closure",
                            format!("retained long-term material is missing at {key}"),
                        )
                    })
                    .and_then(|value| {
                        bm_core::compact_runtime::json::from_value::<LongTermMemoryVersionMaterial>(
                            value,
                        )
                        .map_err(|error| {
                            Error::config(
                                "recall_long_term_owner_closure",
                                format!("invalid retained material at {key}: {error}"),
                            )
                        })
                    })
            })
            .collect::<Result<Vec<_>>>()?;
        let retained_by_revision = head
            .retained_revision_digests
            .iter()
            .map(|retained| (retained.owner_revision, retained.content_digest.as_str()))
            .collect_btree_map();
        if owner_materials.iter().any(|material| {
            !material.validate_contract().accepted
                || material.memory_space_id != memory_space_id
                || material.factual_owner_id != factual_owner_id
                || material.owner_ref != *owner_ref
                || retained_by_revision.get(&material.owner_revision).copied()
                    != Some(material.content_digest.as_str())
        }) {
            return Err(Error::config(
                "recall_long_term_owner_closure",
                "retained material identity, scope, or digest differs from the pinned head",
            ));
        }

        let expected_transition_refs = owner_materials
            .iter()
            .filter(|material| {
                material.owner_revision != head.current_revision
                    || head.terminal_transition_ref.as_ref() == Some(&material.owner_revision_ref())
            })
            .map(LongTermMemoryVersionMaterial::owner_revision_ref)
            .collect_btree_set();
        let transition_bindings = root
            .transition_bindings
            .iter()
            .filter(|binding| expected_transition_refs.contains(&binding.predecessor))
            .collect::<Vec<_>>();
        if transition_bindings.len() != expected_transition_refs.len() {
            return Err(Error::config(
                "recall_long_term_owner_closure",
                "retained owner transition closure is incomplete",
            ));
        }
        let control_addresses = transition_bindings
            .iter()
            .map(|binding| {
                (
                    LONG_TERM_CONTROL_REVISION_NAMESPACE.to_string(),
                    binding.control_revision_physical_key.clone(),
                )
            })
            .collect::<Vec<_>>();
        let control_revisions = self
            .read_json_values(&control_addresses)?
            .into_iter()
            .map(|((_, key), value)| {
                value
                    .ok_or_else(|| {
                        Error::config(
                            "recall_long_term_owner_closure",
                            format!("bound long-term control revision is missing at {key}"),
                        )
                    })
                    .and_then(|value| {
                        bm_core::compact_runtime::json::from_value::<LongTermMemoryControlRevision>(
                            value,
                        )
                        .map_err(|error| {
                            Error::config(
                                "recall_long_term_owner_closure",
                                format!("invalid long-term control revision at {key}: {error}"),
                            )
                        })
                    })
            })
            .collect::<Result<Vec<_>>>()?;
        let mut dependency_heads = BTreeMap::new();
        let mut dependency_materials = Vec::new();
        for (binding, revision) in transition_bindings.iter().zip(&control_revisions) {
            revision.validate_contract()?;
            let canonical_control_key = scoped_long_term_control_storage_key(
                memory_space_id,
                LONG_TERM_CONTROL_REVISION_NAMESPACE,
                &revision.revision_id,
            )?;
            if binding.control_revision_physical_key != canonical_control_key
                || revision.memory_space_id != memory_space_id
                || revision.factual_owner_id != factual_owner_id
                || revision.transition.predecessor != binding.predecessor
                || revision.content_digest != binding.control_revision_content_digest
            {
                return Err(Error::config(
                    "recall_long_term_owner_closure",
                    "control transition scope, predecessor, or digest drift",
                ));
            }
            if let Some(successor) = revision.transition.successor.as_ref() {
                if owner_materials
                    .iter()
                    .all(|material| material.owner_revision_ref() != *successor)
                {
                    let successor_key = long_term_version_material_key(
                        memory_space_id,
                        factual_owner_id,
                        &successor.owner_ref,
                        successor.owner_revision,
                    )?;
                    let successor_material = self
                        .read_json::<LongTermMemoryVersionMaterial>(
                            crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                            &successor_key,
                        )?
                        .ok_or_else(|| {
                            Error::config(
                                "recall_long_term_owner_closure",
                                "cross-owner successor material is missing",
                            )
                        })?;
                    let successor_head_binding = root
                        .head_bindings
                        .iter()
                        .find(|binding| binding.owner_ref == successor.owner_ref)
                        .ok_or_else(|| {
                            Error::config(
                                "recall_long_term_owner_closure",
                                "cross-owner successor head binding is missing",
                            )
                        })?;
                    let successor_head_key = long_term_version_head_key(
                        memory_space_id,
                        factual_owner_id,
                        &successor.owner_ref,
                    )?;
                    if successor_head_binding.head_physical_key != successor_head_key {
                        return Err(Error::config(
                            "recall_long_term_owner_closure",
                            "cross-owner successor head address drift",
                        ));
                    }
                    let successor_head = self
                        .read_json::<LongTermMemoryHeadManifest>(
                            crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                            &successor_head_key,
                        )?
                        .ok_or_else(|| {
                            Error::config(
                                "recall_long_term_owner_closure",
                                "cross-owner successor head is missing",
                            )
                        })?;
                    dependency_heads.insert(successor.owner_ref.clone(), Box::new(successor_head));
                    dependency_materials.push(successor_material);
                }
            }
        }
        let all_materials = owner_materials
            .iter()
            .chain(&dependency_materials)
            .collect::<Vec<_>>();
        for revision in &control_revisions {
            let predecessor = all_materials
                .iter()
                .find(|material| material.owner_revision_ref() == revision.transition.predecessor)
                .copied()
                .ok_or_else(|| {
                    Error::config(
                        "recall_long_term_owner_closure",
                        "control predecessor material is missing",
                    )
                })?;
            let successor = revision
                .transition
                .successor
                .as_ref()
                .and_then(|successor| {
                    all_materials
                        .iter()
                        .find(|material| material.owner_revision_ref() == *successor)
                        .copied()
                });
            if revision.predecessor_material_digest != predecessor.content_digest
                || revision.successor_material_digest.as_deref()
                    != successor.map(|material| material.content_digest.as_str())
                || !revision
                    .transition
                    .validate_contract(predecessor, successor)
                    .accepted
            {
                return Err(Error::config(
                    "recall_long_term_owner_closure",
                    "control transition differs from its immutable material closure",
                ));
            }
        }
        for material in owner_materials.iter().chain(&dependency_materials) {
            for source in &material.governed_content.transcript_sources {
                self.materialize_long_term_transcript_source(source)?;
            }
        }
        let closure = MaterializedLongTermOwnerClosure {
            scope_manifest: root,
            head: Box::new(head),
            owner_materials,
            dependency_heads: dependency_heads.into_values().map(|v| *v).collect(),
            dependency_materials,
            control_revisions,
        };
        self.long_term_owner_closures
            .insert(owner_ref.clone(), closure.clone());
        Ok(Some(closure))
    }

    pub(super) fn materialize_long_term_transcript_source(
        &mut self,
        source: &bm_core::memory::TranscriptEvidenceRef,
    ) -> Result<()> {
        let subject = source
            .subject_id
            .as_deref()
            .ok_or_else(|| Error::config("recall_source_closure", "source has no exact subject"))?;
        let key = ConversationKey::new(
            &source.memory_space_id,
            &source.channel_id,
            &source.conversation_id,
        )?;
        let physical_key =
            bm_core::memory::TranscriptTurnHeader::storage_key_for(&key, subject, &source.turn_id);
        let value = self
            .read_json_value(
                crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                &physical_key,
            )?
            .ok_or_else(|| Error::config("recall_source_closure", "bound source is missing"))?;
        let header: bm_core::memory::TranscriptTurnHeader =
            bm_core::compact_runtime::json::from_value(value.clone())
                .map_err(|error| Error::config("recall_source_closure", error.to_string()))?;
        if !header.turn_phase.is_settled()
            || header.key != key
            || header.mounted_subject_id != subject
            || header.turn_id != source.turn_id
            || header.turn_seq == 0
        {
            return Err(Error::config(
                "recall_source_closure",
                "bound source identity differs",
            ));
        }
        let head_key = ConversationRecallManifest::build(
            1,
            &key.memory_space_id,
            subject,
            &key.channel_id,
            &key.conversation_id,
            0,
            0,
        )?
        .physical_key;
        let head = self
            .read_typed_index::<ConversationRecallManifest>(&head_key)?
            .ok_or_else(|| Error::config("recall_source_closure", "source head is missing"))?;
        head.validate()?;
        let page_id = (header.turn_seq - 1)
            / u64::try_from(CONVERSATION_TRANSCRIPT_PAGE_SIZE).unwrap_or(u64::MAX);
        if header.turn_seq > head.last_sequence || page_id >= head.page_count {
            return Err(Error::config(
                "recall_source_closure",
                "source lies outside its head",
            ));
        }
        let page_key = ConversationTranscriptPageIndex::build(
            1,
            &key.memory_space_id,
            subject,
            &key.channel_id,
            &key.conversation_id,
            &format!("{page_id:020}"),
            std::iter::empty(),
        )?
        .physical_key;
        let page = self
            .read_typed_index::<ConversationTranscriptPageIndex>(&page_key)?
            .ok_or_else(|| Error::config("recall_source_closure", "source page is missing"))?;
        page.validate()?;
        let address = page
            .entries
            .iter()
            .find(|entry| {
                entry.namespace
                    == crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                    && entry.key == physical_key
            })
            .ok_or_else(|| Error::config("recall_source_closure", "source page omits the owner"))?;
        let expected = super::recall_index::RecallIndexAddress::json(
            crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            &physical_key,
            address.revision,
            header.updated_at,
            &value,
        )?;
        if &expected != address {
            return Err(Error::config(
                "recall_source_closure",
                "source page digest differs",
            ));
        }
        Ok(())
    }
}

fn depends_on_feedback(record: &RuntimeSkillOwnerRecord) -> bool {
    matches!(
        record.creation_ref,
        bm_core::skills::RuntimeSkillCreationRef::AgentToolExperiencePromotion { .. }
    ) || !record
        .lifecycle
        .usage_outcome
        .retained_contributions
        .is_empty()
}

impl RecallImmutableReadContext<'_> {
    pub(crate) fn materialize_runtime_skill_scope(
        &mut self,
        memory_space_id: &str,
        owning_scope: &RuntimeSkillOwningScope,
        max_owners_per_scope: usize,
    ) -> Result<Option<Vec<RuntimeSkillOwnerRecord>>> {
        if max_owners_per_scope == 0 {
            return Err(Error::config(
                "recall_runtime_skill_scope",
                "request-pinned runtime skill owner bound must be positive",
            ));
        }
        let scope_key = (memory_space_id.to_string(), owning_scope.clone());
        if let Some(closure) = self.runtime_skill_scope_closures.get(&scope_key) {
            if closure.records.len() > max_owners_per_scope {
                return Err(Error::config(
                    "recall_runtime_skill_scope",
                    "materialized runtime skill scope exceeds the current request-pinned bound",
                ));
            }
            return Ok(closure.manifest.is_some().then(|| closure.records.clone()));
        }
        let manifest_key = runtime_skill_scope_manifest_key(memory_space_id, owning_scope)?;
        let fence = match owning_scope {
            RuntimeSkillOwningScope::Subject { mounted_subject_id } => {
                self.materialize_subject_learning_fence(memory_space_id, mounted_subject_id)?
            }
            RuntimeSkillOwningScope::SharedProgram => {
                Some(ProceduralLearningReadAvailabilityV1::Ready)
            }
        };
        let Some(manifest) = self.read_json::<RuntimeSkillScopeManifest>(
            crate::store_internal::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
            &manifest_key,
        )?
        else {
            self.runtime_skill_scope_closures.insert(
                scope_key,
                MaterializedRuntimeSkillScopeClosure {
                    read_availability: fence.unwrap_or(ProceduralLearningReadAvailabilityV1::Ready),
                    memory_space_id: memory_space_id.to_string(),
                    owning_scope: owning_scope.clone(),
                    manifest: None,
                    records: Vec::new(),
                },
            );
            return Ok(None);
        };
        if manifest.physical_key != manifest_key
            || manifest.memory_space_id != memory_space_id
            || &manifest.owning_scope != owning_scope
            || manifest.owner_count != manifest.owner_bindings.len()
            || manifest.owner_count > max_owners_per_scope
            || manifest
                .owner_bindings
                .iter()
                .map(|binding| &binding.owner_ref)
                .collect_btree_set()
                .len()
                != manifest.owner_bindings.len()
            || manifest
                .owner_bindings
                .iter()
                .map(|binding| &binding.owner_physical_key)
                .collect_btree_set()
                .len()
                != manifest.owner_bindings.len()
        {
            return Err(Error::config(
                "recall_runtime_skill_scope",
                "runtime skill scope manifest identity, scope, or bound drift",
            ));
        }
        let owner_addresses = manifest
            .owner_bindings
            .iter()
            .map(|binding| {
                (
                    crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
                    binding.owner_physical_key.clone(),
                )
            })
            .collect::<Vec<_>>();
        let mut records = self
            .read_json_values(&owner_addresses)?
            .into_iter()
            .map(|((_, key), value)| {
                value
                    .ok_or_else(|| {
                        Error::config(
                            "recall_runtime_skill_scope",
                            format!("bound runtime skill owner is missing at {key}"),
                        )
                    })
                    .and_then(|value| {
                        bm_core::compact_runtime::json::from_value::<RuntimeSkillOwnerRecord>(value)
                            .map_err(|error| {
                                Error::config(
                                    "recall_runtime_skill_scope",
                                    format!("invalid runtime skill owner at {key}: {error}"),
                                )
                            })
                    })
            })
            .collect::<Result<Vec<_>>>()?;
        let bindings = records
            .iter()
            .map(RuntimeSkillOwnerBinding::from_record)
            .collect::<Result<Vec<_>>>()?;
        manifest.validate_exact(
            memory_space_id,
            owning_scope,
            bindings,
            max_owners_per_scope,
        )?;
        // Validate the persisted owner/manifest closure first, then expose only
        // permitted owners to candidate construction. Static/task-owned skills
        // are not procedural-feedback assets merely because they share a subject.
        // The exact unfiltered manifest remains the Store authority, not a forged
        // filtered index; denied raw documents are not copied to the read view.
        let depends_on_feedback = |record: &RuntimeSkillOwnerRecord| {
            matches!(
                record.creation_ref,
                bm_core::skills::RuntimeSkillCreationRef::AgentToolExperiencePromotion { .. }
            ) || !record
                .lifecycle
                .usage_outcome
                .retained_contributions
                .is_empty()
        };
        if fence.is_none() && records.iter().any(depends_on_feedback) {
            return Err(Error::config(
                "procedural_read_authority",
                "feedback-derived RuntimeSkill exists without subject initialization",
            ));
        }
        if fence.is_some_and(|value| !value.is_ready()) {
            for record in records.iter().filter(|record| depends_on_feedback(record)) {
                self.json_cache.remove(&(
                    crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
                    record.physical_key.clone(),
                ));
            }
            records.retain(|record| !depends_on_feedback(record));
        } else if let RuntimeSkillOwningScope::Subject { mounted_subject_id } = owning_scope {
            records = self.filter_feedback_derived_runtime_skills(
                memory_space_id,
                mounted_subject_id,
                records,
            )?;
        }
        self.runtime_skill_scope_closures.insert(
            scope_key,
            MaterializedRuntimeSkillScopeClosure {
                read_availability: fence.unwrap_or(ProceduralLearningReadAvailabilityV1::Ready),
                memory_space_id: memory_space_id.to_string(),
                owning_scope: owning_scope.clone(),
                manifest: Some(Box::new(manifest)),
                records: records.clone(),
            },
        );
        Ok(Some(records))
    }

    pub(crate) fn materialize_runtime_skill_scopes(
        &mut self,
        memory_space_id: &str,
        mounted_subject_id: &str,
        max_owners_per_scope: usize,
    ) -> Result<(usize, usize)> {
        self.materialize_runtime_skill_scope(
            memory_space_id,
            &RuntimeSkillOwningScope::Subject {
                mounted_subject_id: mounted_subject_id.to_string(),
            },
            max_owners_per_scope,
        )?;
        self.materialize_runtime_skill_scope(
            memory_space_id,
            &RuntimeSkillOwningScope::SharedProgram,
            max_owners_per_scope,
        )?;
        let closures = [
            RuntimeSkillOwningScope::Subject {
                mounted_subject_id: mounted_subject_id.to_string(),
            },
            RuntimeSkillOwningScope::SharedProgram,
        ]
        .into_iter()
        .map(|scope| {
            self.runtime_skill_scope_closures
                .get(&(memory_space_id.to_string(), scope))
                .ok_or_else(|| {
                    Error::config(
                        "recall_runtime_skill_scope",
                        "materializer did not retain both exact scope observations",
                    )
                })
        })
        .collect::<Result<Vec<_>>>()?;
        let owner_key_count = closures.iter().try_fold(0usize, |total, closure| {
            total.checked_add(closure.records.len()).ok_or_else(|| {
                Error::config(
                    "recall_runtime_skill_scope",
                    "runtime skill owner-key count overflow",
                )
            })
        })?;
        Ok((closures.len(), owner_key_count))
    }

    pub(crate) fn bind_runtime_skill_task_run_evidence(
        &mut self,
        memory_space_id: &str,
        channel_id: &str,
        chat_id: &str,
        record: &TaskRunRecord,
    ) -> Result<()> {
        if record.run.source_channel != channel_id
            || record.run.source_chat_id != chat_id
            || record.run.run_id.trim().is_empty()
        {
            return Err(Error::config(
                "recall_runtime_skill_task_evidence",
                "TaskRun evidence scope or identity drift",
            ));
        }
        self.bind_runtime_skill_task_evidence(
            PremiseTypedSource::TaskRun,
            &record.run.run_id,
            memory_space_id,
            channel_id,
            chat_id,
        )
    }

    pub(crate) fn bind_runtime_skill_task_learning_evidence(
        &mut self,
        memory_space_id: &str,
        channel_id: &str,
        chat_id: &str,
        record: &TaskLearningRecord,
    ) -> Result<()> {
        if record.source_channel != channel_id
            || record.source_chat_id != chat_id
            || record.learning_id.trim().is_empty()
        {
            return Err(Error::config(
                "recall_runtime_skill_task_evidence",
                "TaskLearning evidence scope or identity drift",
            ));
        }
        self.bind_runtime_skill_task_evidence(
            PremiseTypedSource::TaskLearning,
            &record.learning_id,
            memory_space_id,
            channel_id,
            chat_id,
        )
    }

    fn bind_runtime_skill_task_evidence(
        &mut self,
        source: PremiseTypedSource,
        safe_ref: &str,
        memory_space_id: &str,
        channel_id: &str,
        chat_id: &str,
    ) -> Result<()> {
        let key = (source, safe_ref.to_string());
        let binding = (
            memory_space_id.to_string(),
            channel_id.to_string(),
            chat_id.to_string(),
        );
        if self
            .runtime_skill_task_evidence
            .get(&key)
            .is_some_and(|existing| existing != &binding)
        {
            return Err(Error::config(
                "recall_runtime_skill_task_evidence",
                "typed task evidence has conflicting session scope",
            ));
        }
        self.runtime_skill_task_evidence.insert(key, binding);
        Ok(())
    }

    pub(crate) fn materialize_typed_index<T: TypedRecallIndex>(
        &mut self,
        physical_key: &str,
    ) -> Result<Option<T>> {
        self.materialize_selected_index::<T>(physical_key, |_| true)
    }

    pub(crate) fn materialize_transcript_catalog_head(
        &mut self,
        key: &ConversationKey,
        subject: &str,
    ) -> Result<Option<bm_core::memory::ConversationCatalogHead>> {
        use super::transcript_query::{catalog_head_key, TRANSCRIPT_CATALOG_HEAD_NAMESPACE};
        self.read_json_value(
            TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
            &catalog_head_key(key, subject),
        )?
        .map(bm_core::compact_runtime::json::from_value)
        .transpose()
        .map_err(|error| Error::config("production_recall_materialize", error.to_string()))
    }

    pub(crate) fn materialize_archive_catalog(
        &mut self,
        space: &str,
        scope: &bm_core::memory::PrivateFactScope,
        channel: &str,
        limit: usize,
    ) -> Result<Vec<ConversationKey>> {
        use super::transcript_query::{
            catalog_state_key, TranscriptCatalogState, TRANSCRIPT_CATALOG_STATE_NAMESPACE,
        };
        let subject = scope.mounted().subject_id.as_str();
        let state_key = catalog_state_key(space, subject, Some(channel));
        let state: Option<TranscriptCatalogState> = self
            .read_json_value(TRANSCRIPT_CATALOG_STATE_NAMESPACE, &state_key)?
            .map(serde_json::from_value)
            .transpose()
            .map_err(|error| Error::config("store_catalog_read_session", error.to_string()))?;
        let count = if let Some(state) = &state {
            state.validate(space, subject, Some(channel))?;
            state.active_or_archived_count
        } else {
            0
        };
        let mut heads = self
            .session
            .recent_catalog_heads(space, subject, channel, limit)?;
        if heads.len() as u64 != count.min(limit as u64) {
            return Err(Error::config(
                "store_catalog_read_session",
                "scoped directory window differs from the pinned catalog count",
            ));
        }
        heads.retain(|head| head.may_contain(scope));
        let keys = heads.iter().map(|head| head.key.clone()).collect();
        self.archive_catalog = Some(MaterializedArchiveCatalog {
            space: space.to_owned(),
            subject: subject.to_owned(),
            channel: channel.to_owned(),
            complete: count <= limit as u64,
            heads,
        });
        Ok(keys)
    }

    pub(crate) fn materialize_daily_archive(&mut self, space: &str, subject: &str) -> Result<()> {
        use super::recall_index::ArchiveRecallAddress;
        let prefix = ArchiveRecallAddress::prefix(space, subject, Some("daily"))?;
        let mut after = String::new();
        loop {
            let keys = self.session.json_keys_with_prefix(
                ArchiveRecallAddress::NAMESPACE,
                &prefix,
                &after,
                16,
            )?;
            let done = keys.len() < 16;
            for key in keys {
                if key <= after || !key.starts_with(&prefix) {
                    return Err(Error::config(
                        "store_catalog_read_session",
                        "archive range returned an invalid address",
                    ));
                }
                self.materialize_typed_index::<ArchiveRecallAddress>(&key)?
                    .ok_or_else(|| {
                        Error::config(
                            "store_catalog_read_session",
                            "archive range references missing owner",
                        )
                    })?;
                after = key;
            }
            if done {
                return Ok(());
            }
        }
    }

    pub(crate) fn materialize_selected_index<T: TypedRecallIndex>(
        &mut self,
        physical_key: &str,
        select: impl Fn(&super::recall_index::RecallIndexAddress) -> bool,
    ) -> Result<Option<T>> {
        let Some(index) = self.read_typed_index::<T>(physical_key)? else {
            return Ok(None);
        };
        let json_addresses = index
            .entries()
            .iter()
            .filter(|entry| select(entry))
            .filter(|entry| entry.kind == super::recall_index::RecallIndexAddressKind::Json)
            .map(|entry| (entry.namespace.clone(), entry.key.clone()))
            .collect::<Vec<_>>();
        self.read_json_values(&json_addresses)?;
        for entry in index.entries().iter().filter(|entry| select(entry)) {
            match entry.kind {
                super::recall_index::RecallIndexAddressKind::Json => {
                    let value = self
                        .json_cache
                        .get(&(entry.namespace.clone(), entry.key.clone()))
                        .and_then(Option::as_ref)
                        .ok_or_else(|| {
                            Error::config(
                                "typed_recall_index_entry",
                                format!(
                                    "{} declared JSON owner is missing at {}/{}",
                                    T::KIND,
                                    entry.namespace,
                                    entry.key
                                ),
                            )
                        })?;
                    let bytes = bm_core::compact_runtime::json::to_vec(value).map_err(|error| {
                        Error::config("typed_recall_index_entry", error.to_string())
                    })?;
                    verify_entry_digest::<T>(entry, &bytes)?;
                }
                super::recall_index::RecallIndexAddressKind::Blob => {
                    let value = self
                        .read_blob(&entry.namespace, &entry.key)?
                        .ok_or_else(|| {
                            Error::config(
                                "typed_recall_index_entry",
                                format!(
                                    "{} declared blob owner is missing at {}/{}",
                                    T::KIND,
                                    entry.namespace,
                                    entry.key
                                ),
                            )
                        })?;
                    verify_entry_digest::<T>(entry, &value)?;
                }
            }
        }
        Ok(Some(index))
    }

    pub(crate) fn read_blob(&mut self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>> {
        self.ensure_receipt_not_finalized()?;
        let address = (namespace.to_string(), key.to_string());
        if let Some(value) = self.blob_cache.get(&address) {
            return Ok(value.clone());
        }
        let reads = self
            .session
            .read_blob_known_keys(std::slice::from_ref(&address))?;
        let [read] = reads.as_slice() else {
            return Err(Error::config(
                "recall_immutable_read_session",
                "backend did not return exactly one blob address",
            ));
        };
        if read.namespace != namespace || read.key != key {
            return Err(Error::config(
                "recall_immutable_read_session",
                "backend returned a different blob address",
            ));
        }
        self.record_blob_observation(address.clone(), read.value.clone())?;
        self.blob_cache.insert(address, read.value.clone());
        Ok(read.value.clone())
    }

    pub(crate) fn finish(self) -> Result<(StoreReadReceipt, RecallReadSetClosureEvidence)> {
        let receipt = if let Some(receipt) = self.final_receipt.borrow().as_ref() {
            receipt.clone()
        } else {
            self.session.receipt()?
        };
        let (json_doc_count, blob_count, entry_count, json_bytes, blob_bytes) =
            self.observed_read_metrics()?;
        let json_doc_count = self
            .catalog_completed
            .json_doc_count
            .checked_add(json_doc_count)
            .ok_or_else(|| Error::config("recall_immutable_read_session", "JSON count overflow"))?;
        let blob_count = self
            .catalog_completed
            .blob_count
            .checked_add(blob_count)
            .ok_or_else(|| Error::config("recall_immutable_read_session", "blob count overflow"))?;
        let entry_count = self
            .catalog_completed
            .entry_count
            .checked_add(entry_count)
            .ok_or_else(|| {
                Error::config("recall_immutable_read_session", "entry count overflow")
            })?;
        let json_bytes = self
            .catalog_completed
            .json_bytes
            .checked_add(json_bytes)
            .ok_or_else(|| {
                Error::config("recall_immutable_read_session", "JSON byte count overflow")
            })?;
        let blob_bytes = self
            .catalog_completed
            .blob_bytes
            .checked_add(blob_bytes)
            .ok_or_else(|| {
                Error::config("recall_immutable_read_session", "blob byte count overflow")
            })?;
        let read_set_exact = receipt.json_doc_count == json_doc_count
            && receipt.blob_count == blob_count
            && receipt.event_count == 0
            && receipt.entry_count == entry_count
            && receipt.json_bytes == json_bytes
            && receipt.blob_bytes == blob_bytes;
        if !read_set_exact {
            return Err(Error::config(
                "recall_immutable_read_session",
                "immutable receipt differs from the materialized exact read set",
            ));
        }
        Ok((receipt, RecallReadSetClosureEvidence { read_set_exact }))
    }

    pub(crate) fn cached_json<T: DeserializeOwned>(
        &self,
        namespace: &str,
        key: &str,
    ) -> Result<Option<T>> {
        self.json_cache
            .get(&(namespace.to_string(), key.to_string()))
            .and_then(Option::as_ref)
            .cloned()
            .map(|value| {
                bm_core::compact_runtime::json::from_value(value).map_err(|error| {
                    Error::config(
                        "recall_immutable_read_session",
                        format!("invalid cached typed JSON at {namespace}/{key}: {error}"),
                    )
                })
            })
            .transpose()
    }

    pub(crate) fn cached_json_docs<T: DeserializeOwned>(&self, namespace: &str) -> Result<Vec<T>> {
        self.json_cache
            .iter()
            .filter_map(|((observed_namespace, _), value)| {
                (observed_namespace == namespace)
                    .then_some(value.as_ref())
                    .flatten()
            })
            .cloned()
            .map(|value| {
                bm_core::compact_runtime::json::from_value(value).map_err(|error| {
                    Error::config("recall_immutable_read_session", error.to_string())
                })
            })
            .collect()
    }

    pub(crate) fn take_materialized_view(&mut self) -> RecallReadView {
        RecallReadView {
            archive_catalog: self.archive_catalog.take(),
            json: std::mem::take(&mut self.json_cache),
            blobs: std::mem::take(&mut self.blob_cache),
            long_term_owner_closures: std::mem::take(&mut self.long_term_owner_closures),
            runtime_skill_scope_closures: std::mem::take(&mut self.runtime_skill_scope_closures),
            agent_tool_experience_scope_closures: std::mem::take(
                &mut self.agent_tool_experience_scope_closures,
            ),
            runtime_skill_premise_evidence: std::mem::take(
                &mut self.runtime_skill_premise_evidence,
            ),
            runtime_skill_task_evidence: std::mem::take(&mut self.runtime_skill_task_evidence),
            budget_deferred_graph_index_keys: std::mem::take(
                &mut self.budget_deferred_graph_index_keys,
            ),
        }
    }

    #[cfg(test)]
    pub(crate) fn cached_address_counts(&self) -> (usize, usize) {
        (self.json_cache.len(), self.blob_cache.len())
    }
}

pub(super) fn validate_long_term_scope_root_shape(
    root: &LongTermMemoryVersionScopeManifest,
    expected_key: &str,
    memory_space_id: &str,
    factual_owner_id: &str,
) -> Result<()> {
    if root.schema_version != LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION
        || root.physical_key != expected_key
        || root.memory_space_id != memory_space_id
        || root.factual_owner_id != factual_owner_id
        || root.manifest_revision == 0
        || root.head_count != root.head_bindings.len() as u64
        || root.transition_count != root.transition_bindings.len() as u64
        || root.material_count < root.head_count
        || root.closure_digest.len() != 64
        || !root
            .closure_digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        || root.head_bindings.windows(2).any(|pair| pair[0] >= pair[1])
        || root
            .transition_bindings
            .windows(2)
            .any(|pair| pair[0] >= pair[1])
    {
        return Err(Error::config(
            "recall_long_term_owner_closure",
            "long-term scope root shape, counts, order, or digest is invalid",
        ));
    }
    Ok(())
}

fn verify_entry_digest<T: TypedRecallIndex>(
    entry: &super::recall_index::RecallIndexAddress,
    bytes: &[u8],
) -> Result<()> {
    let observed = format!("sha256:{:x}", Sha256::digest(bytes));
    if observed != entry.content_sha256 {
        return Err(Error::config(
            "typed_recall_index_entry",
            format!("{} declared owner content digest drift", T::KIND),
        ));
    }
    Ok(())
}

#[derive(Clone, Default)]
pub(crate) struct RecallReadView {
    archive_catalog: Option<MaterializedArchiveCatalog>,
    json: BTreeMap<(String, String), Option<serde_json::Value>>,
    blobs: BTreeMap<(String, String), Option<Vec<u8>>>,
    long_term_owner_closures: BTreeMap<GovernedMemoryOwnerRef, MaterializedLongTermOwnerClosure>,
    runtime_skill_scope_closures:
        BTreeMap<(String, RuntimeSkillOwningScope), MaterializedRuntimeSkillScopeClosure>,
    agent_tool_experience_scope_closures: BTreeMap<
        (String, AgentToolExperienceOwningScopeV1),
        MaterializedAgentToolExperienceScopeClosure,
    >,
    runtime_skill_premise_evidence: BTreeMap<GovernedOwnerRevisionRef, bool>,
    runtime_skill_task_evidence: BTreeMap<(PremiseTypedSource, String), (String, String, String)>,
    budget_deferred_graph_index_keys: BTreeSet<String>,
}

impl RecallReadView {
    pub(crate) fn is_graph_index_budget_deferred(&self, index_key: &str) -> bool {
        self.budget_deferred_graph_index_keys.contains(index_key)
    }
}

#[derive(Clone)]
struct MaterializedArchiveCatalog {
    space: String,
    subject: String,
    channel: String,
    complete: bool,
    heads: Vec<bm_core::memory::ConversationCatalogHead>,
}

pub(crate) struct RecallReadJsonDoc {
    pub(crate) key: String,
    pub(crate) value: serde_json::Value,
}

#[cfg(all(test, not(feature = "target-esp")))]
mod tests;

mod closure_verification;
#[allow(unused_imports)]
use self::closure_verification::insert_exact;
