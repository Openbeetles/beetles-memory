//! Unified `ScopedStoragePlatform` lifecycle, authority, sharing, read, metrics,
//! compaction, and cross-plane governed commit facade methods.

use std::path::Path;
use std::sync::Arc;

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::authorization::SubjectAuthorityRoot;
#[cfg(test)]
use bm_core::memory::TranscriptAppendIntent;
use bm_core::memory::{
    ConversationKey, MemoryMutationOperationKind, PerceptionEpisodeSourceRef,
    PostTurnGovernanceDecisionSummaryV1, PostTurnGovernanceJob, PostTurnGovernanceJobStatusV2,
    PrivateFactScope, SubjectRegistry, TranscriptCommitReport, TranscriptTurnRecord,
};
use bm_core::platform::Platform;
use bm_core::{Error, ErrorClass, Result};
use serde_json::Value;

use crate::runtime::governance_store::binding_and_index::completed_job_if_same_receipt;
use crate::runtime::governance_store::completion::{plan_completion_in_snapshot, CompletionPlan};
use crate::runtime::metric_events::StoreMetricEventSourceRead;
use crate::runtime::perception_store::compaction_visual_authority_in_snapshot;
use crate::runtime::soul_store::keys::{
    SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE,
    SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE, SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::soul_store::write::{
    SubjectSoulStoreMutationOutcome, SubjectSoulStoreMutationPlan,
};
use crate::runtime::soul_store::write_validate::validate_commit_soul_receipt;
use crate::runtime::soul_store::SubjectSoulStoreFailure;
use crate::runtime::transcript_store::compaction::{
    compaction_subject_generation_with_reader, visible_compaction_with_reader, StoredCheckpoint,
};
use crate::storage::config::{StoreBackendConfig, StoreBackendKind, StoreCapacityBudget};
use crate::storage::error::{SqliteCompactionReport, SqliteRepairOutcome};
use crate::storage::schema::{
    is_relationship_protected_namespace, is_soul_protected_namespace,
    is_subject_authority_namespace, lookup_json_namespace, STORE_SCHEMA_ID, STORE_SCHEMA_VERSION,
};
use crate::storage::types::{Mutation, Precondition, StoreSnapshot};
use crate::storage::MemoryStorage;
#[cfg(feature = "nonproduction-replay-harness")]
use crate::storage::NonproductionStorePreparation;
use sha2::{Digest, Sha256};

use super::governed_commit::{GovernedCommitOutcome, GovernedMutationPlan, GovernedOperationSpec};
use super::maintenance_hook::SdkDomainMaintenanceHook;
use super::{current_unix_secs, ScopedStoragePlatform};

fn is_pure_soul_namespace(ns: &str) -> bool {
    is_soul_protected_namespace(ns)
        || ns == bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE
        || ns == SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE
}

pub(crate) fn format_learning_store_authority_digest(
    backend: StoreBackendKind,
    data_path: Option<&Path>,
    mounted_engine_id: u64,
) -> String {
    let backend_identity = match (backend, data_path) {
        (_, Some(path)) => {
            format!(
                "path:sha256:{:x}",
                Sha256::digest(path.as_os_str().as_encoded_bytes())
            )
        }
        (StoreBackendKind::InMemory | StoreBackendKind::Embedded, None) => {
            format!("process:{mounted_engine_id:#x}")
        }
        (StoreBackendKind::Sqlite, None) => "path:missing".to_string(),
    };
    format!(
        "sha256:{:x}",
        Sha256::digest(format!(
            "learning_store_authority_v1\0{}\0{}\0{}",
            backend.as_str(),
            STORE_SCHEMA_ID,
            backend_identity
        ))
    )
}

impl ScopedStoragePlatform {
    pub(crate) fn open_in_memory(config: StoreBackendConfig) -> Result<Self> {
        if config.backend() != StoreBackendKind::InMemory {
            return Err(Error::config_code(
                "storage_open",
                "in_memory_backend_required",
            ));
        }
        Self::open(config)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(crate) fn prepare_for_nonproduction_harness(
        config: StoreBackendConfig,
    ) -> Result<NonproductionStorePreparation> {
        MemoryStorage::prepare_for_nonproduction_harness(config)
    }

    pub(crate) fn into_arc(self) -> Arc<dyn Platform> {
        Arc::new(self)
    }

    pub(crate) fn current_runtime_budget(&self, now_secs: u64) -> RuntimeBudgetReport {
        self.storage().runtime_budget(now_secs)
    }

    pub(crate) fn refresh_runtime_resource_snapshot(
        &self,
        now_secs: u64,
    ) -> Result<RuntimeBudgetReport> {
        self.runtime_budget_authority().refresh(now_secs)
    }

    pub(crate) fn refresh_runtime_resource_snapshot_if_stale(
        &self,
        now_secs: u64,
    ) -> Result<RuntimeBudgetReport> {
        let current = self.runtime_budget_authority().current_report(now_secs);
        if current.resource_snapshot.stale {
            self.runtime_budget_authority().refresh(now_secs)
        } else {
            Ok(current)
        }
    }

    pub(crate) fn exact_runtime_skill_manifest_materializer_available(&self) -> bool {
        self.open_report().schema_id == STORE_SCHEMA_ID
            && self.open_report().schema_version == STORE_SCHEMA_VERSION
    }

    pub(crate) fn learning_store_authority_digest(&self) -> String {
        format_learning_store_authority_digest(
            self.config().backend(),
            self.config().data_path(),
            self.storage().mounted_engine_id(),
        )
    }

    pub(crate) fn repair_sqlite_offline(
        config: &StoreBackendConfig,
    ) -> Result<SqliteRepairOutcome> {
        if config.backend() != StoreBackendKind::Sqlite {
            return Err(Error::config_code(
                "storage_maintenance",
                "sqlite_store_required",
            ));
        }
        let _maint_guard = super::maintenance_hook::acquire_sqlite_maintenance_guard(config)?;
        let storage = MemoryStorage::open(config.clone())?;
        let budget = storage.runtime_budget(current_unix_secs().max(1));
        let hook = SdkDomainMaintenanceHook::from_runtime_budget(&budget);
        storage.repair_sqlite(Some(&hook))
    }

    pub(crate) fn compact_sqlite_offline(
        config: &StoreBackendConfig,
    ) -> Result<SqliteCompactionReport> {
        if config.backend() != StoreBackendKind::Sqlite {
            return Err(Error::config_code(
                "storage_maintenance",
                "sqlite_store_required",
            ));
        }
        let _maint_guard = super::maintenance_hook::acquire_sqlite_maintenance_guard(config)?;
        let storage = MemoryStorage::open(config.clone())?;
        let budget = storage.runtime_budget(current_unix_secs().max(1));
        let hook = SdkDomainMaintenanceHook::from_runtime_budget(&budget);
        let report = storage.verify_sqlite(Some(&hook))?;
        if !report.is_valid() {
            return Err(Error::config_code(
                "storage_sqlite_maintenance",
                "sqlite_compaction_requires_verified_store",
            ));
        }
        storage.compact_sqlite()
    }

    pub(crate) fn check_mounted_authority(&self) -> Result<()> {
        let Some(root) = self.subject_authority() else {
            return Ok(());
        };
        self.subject_authority_store()
            .validate_mounted_authority(root)
    }

    pub(crate) fn mounted_share_root(&self) -> Result<&SubjectAuthorityRoot> {
        self.subject_authority().map(Arc::as_ref).ok_or_else(|| {
            Error::config_code("subject_sharing", "mounted_subject_authority_required")
        })
    }

    pub(crate) fn subject_authority_root(
        &self,
        space_id: &str,
    ) -> Result<Option<SubjectAuthorityRoot>> {
        self.subject_authority_store().read_root(space_id)
    }

    pub(crate) fn initialize_subject_registry(
        &self,
        registry: SubjectRegistry,
    ) -> Result<SubjectAuthorityRoot> {
        self.subject_authority_store()
            .initialize_subject_registry(registry)
    }

    pub(crate) fn compare_exchange_subject_registry(
        &self,
        expected: &SubjectAuthorityRoot,
        registry: SubjectRegistry,
    ) -> Result<SubjectAuthorityRoot> {
        self.subject_authority_store()
            .compare_exchange_subject_registry(expected, registry)
    }

    pub(crate) fn share_source(
        &self,
        source: &crate::store::sharing::Source,
    ) -> Result<Box<TranscriptTurnRecord>> {
        self.subject_authority_store()
            .read_settled_turn_for_source(source)?
            .ok_or_else(|| Error::config_code("subject_sharing", "share_denied"))
    }

    pub(crate) fn share_journal(
        &self,
        key: &str,
    ) -> Result<Option<crate::store::sharing::Journal>> {
        self.subject_authority_store().share_journal(key)
    }

    pub(crate) fn share_fact_index(
        &self,
        key: &str,
    ) -> Result<Option<crate::store::sharing::recall::Index>> {
        self.subject_authority_store().fact_index(key)
    }

    pub(crate) fn commit_share(
        &self,
        root: &SubjectAuthorityRoot,
        key: &str,
        previous: Option<&crate::store::sharing::Journal>,
        next: &crate::store::sharing::Journal,
        turns: &[Box<TranscriptTurnRecord>],
        now: u64,
    ) -> Result<()> {
        self.subject_authority_store()
            .commit_share(root, key, previous, next, turns, now)
    }

    pub(crate) fn verify_share_read(
        &self,
        root: &SubjectAuthorityRoot,
        id: &str,
        journal: &crate::store::sharing::Journal,
        turns: &[Box<TranscriptTurnRecord>],
    ) -> Result<()> {
        self.subject_authority_store()
            .verify_share_read(root, id, journal, turns)
    }

    pub(crate) fn verify_share_batch<'a>(
        &self,
        root: &SubjectAuthorityRoot,
        reads: impl IntoIterator<Item = crate::store::sharing::recall::Read<'a>>,
    ) -> Result<()> {
        self.subject_authority_store()
            .verify_share_batch(root, reads)
    }

    pub(crate) fn read_metric_events(
        &self,
        capacity: StoreCapacityBudget,
    ) -> Result<StoreMetricEventSourceRead> {
        crate::runtime::metric_events::read_storage_metric_events(self.storage(), capacity)
    }

    pub(crate) fn read_sqlite_metric_events(
        path: &Path,
        capacity: StoreCapacityBudget,
    ) -> Result<StoreMetricEventSourceRead> {
        #[cfg(feature = "sqlite-store")]
        {
            crate::runtime::metric_events::read_sqlite_metric_events(path, capacity)
        }
        #[cfg(not(feature = "sqlite-store"))]
        {
            let _ = (path, capacity);
            Err(Error::config(
                "runtime_metrics_event_store",
                "sqlite-store feature is not enabled",
            ))
        }
    }

    pub fn read_json_docs_by_keys(
        &self,
        namespace: &str,
        keys: &[String],
    ) -> Result<Vec<(String, Value)>> {
        const STAGE: &str = "store_json_known_key_read";
        if lookup_json_namespace(namespace).is_none() {
            return Err(Error::config(
                STAGE,
                format!("unknown or forbidden json namespace: {namespace}"),
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut unique_keys = Vec::with_capacity(keys.len());
        for key in keys {
            if key.is_empty() || key.chars().any(char::is_control) {
                return Err(Error::config(STAGE, "invalid json store key"));
            }
            if seen.insert(key.as_str()) {
                unique_keys.push(key.clone());
            }
        }
        let now = current_unix_secs().max(1);
        let budget = self.runtime_budget_authority().current_report(now);
        if budget.resource_snapshot.stale || budget.resource_snapshot.is_expired(now) {
            return Err(Error::config(
                STAGE,
                "known-key read requires a fresh runtime budget report",
            ));
        }
        let cap = StoreCapacityBudget::from_runtime_budget(budget.store_budget);
        if unique_keys.len() > cap.kv_max_entries {
            return Err(crate::storage::config::budget_error(format!(
                "known-key read count {} exceeds {}",
                unique_keys.len(),
                cap.kv_max_entries
            )));
        }
        let docs = self
            .storage()
            .with_snapshot(|snap| snap.get_json_batch(namespace, &unique_keys))?;
        let mut total_bytes = 0usize;
        let mut out = Vec::with_capacity(docs.len());
        for (k, v) in docs {
            super::json_admission::admit_store_json_document(namespace, &k, &v, STAGE)?;
            let encoded_len = bm_core::compact_runtime::json::to_vec(&v)
                .map_err(|e| Error::config(STAGE, e.to_string()))?
                .len();
            total_bytes = total_bytes
                .checked_add(encoded_len)
                .ok_or_else(|| crate::storage::config::budget_error("json read size overflow"))?;
            if total_bytes > cap.snapshot_max_bytes {
                return Err(crate::storage::config::budget_error(format!(
                    "known-key read bytes {} exceed {}",
                    total_bytes, cap.snapshot_max_bytes
                )));
            }
            out.push((k, v));
        }
        Ok(out)
    }

    pub fn read_json_namespace(&self, namespace: &str) -> Result<Vec<(String, Value)>> {
        const STAGE: &str = "store_json_namespace_read";
        if lookup_json_namespace(namespace).is_none() {
            return Err(Error::config(
                STAGE,
                format!("unknown or forbidden json namespace: {namespace}"),
            ));
        }
        let rows = self.storage().list_json_prefix(namespace, "")?;
        for (k, v) in &rows {
            super::json_admission::admit_store_json_document(namespace, k, v, STAGE)?;
        }
        Ok(rows)
    }

    pub fn export_store_snapshot(&self) -> Result<StoreSnapshot> {
        const STAGE: &str = "store_snapshot_export";
        let snapshot = self.storage().export_snapshot()?;
        super::json_admission::validate_store_snapshot_closure(&snapshot, self.capacity(), STAGE)?;
        super::snapshot_closure::validate_snapshot_byte_budget(
            &snapshot,
            self.capacity().export_max_bytes,
            "export",
        )?;
        Ok(snapshot)
    }

    pub fn import_store_snapshot(&self, snapshot: &StoreSnapshot) -> Result<()> {
        super::json_admission::validate_store_snapshot_for_import(snapshot, self.capacity())?;
        self.storage().replace_snapshot(snapshot.clone())
    }

    #[cfg(any(test, feature = "nonproduction-replay-harness"))]
    pub fn read_events(&self) -> Result<Vec<crate::storage::types::MemoryStoreEvent>> {
        let events = self.storage().export_snapshot()?.events;
        if events.len() > self.capacity().event_log_max_items {
            return Err(Error::config(
                "store_budget_exceeded",
                format!(
                    "event log read ({}) exceeds event budget ({})",
                    events.len(),
                    self.capacity().event_log_max_items
                ),
            ));
        }
        Ok(events)
    }

    /// Binds (or bootstraps on first mount) the subject authority root for `registry`.
    pub(crate) fn bind_authority(
        self,
        observed: Option<SubjectAuthorityRoot>,
        registry: &SubjectRegistry,
    ) -> Result<(Self, bm_core::memory::authorization::ReadStamp)> {
        const STAGE: &str = "subject_authority";
        let store = self.subject_authority_store();
        let root = match observed {
            Some(root) => root,
            None if store.has_directory()? => {
                let root = store.read_root(&registry.memory_space_id)?.ok_or_else(|| {
                    Error::config_code(STAGE, "explicit_space_initialization_required")
                })?;
                if &root.registry != registry {
                    return Err(Error::conflict(STAGE, "registry_expectation_mismatch"));
                }
                root
            }
            None => {
                let initial =
                    crate::runtime::subject_authority_store::SubjectAuthorityStore::initial_subject_root(
                        registry.clone(),
                    )?;
                match store.bootstrap_authority(&initial) {
                    Ok(()) => initial,
                    Err(error) => match store.read_root(&registry.memory_space_id)? {
                        Some(root) if &root.registry == registry => root,
                        _ => return Err(error),
                    },
                }
            }
        };
        let stamp = root.read_stamp();
        Ok((self.with_subject_authority(Some(Arc::new(root))), stamp))
    }

    pub(crate) fn read_procedural_application_ledgers_with_runtime_budget(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        keys: &[String],
    ) -> Result<Vec<(String, Value)>> {
        self.procedural_store()
            .read_procedural_application_ledgers_with_runtime_budget(runtime_budget, keys)
    }

    /// Commits a canonical settled turn with optional PFI-2 intake authority proof,
    /// extra OCC preconditions, and perception intake hook.
    pub(crate) fn append_authorized_canonical_turn_with_proof_and_perception(
        &self,
        intent: &bm_core::memory::CanonicalTurnAppendIntent,
        intake_proof: Option<&crate::runtime::procedural_store::selection::ProceduralIntakeProof>,
        extra_intake_preconditions: Vec<Precondition>,
        perception_hook: Option<
            crate::runtime::transcript_store::write_finish::PerceptionIntakeHook<'_>,
        >,
    ) -> Result<TranscriptCommitReport> {
        self.transcript_store()
            .append_authorized_transcript_intake_atomic(
                &intent.transcript,
                Some(intent),
                intake_proof,
                extra_intake_preconditions,
                perception_hook,
            )
    }

    /// Commits a canonical settled turn with optional procedural intake proof preconditions
    /// and perception intake hook.
    #[cfg(test)]
    pub(crate) fn append_authorized_canonical_turn_with_perception(
        &self,
        intent: &TranscriptAppendIntent,
        extra_intake_preconditions: Vec<Precondition>,
        perception_hook: Option<
            crate::runtime::transcript_store::write_finish::PerceptionIntakeHook<'_>,
        >,
    ) -> Result<TranscriptCommitReport> {
        self.transcript_store().append_transcript_intake_atomic(
            intent,
            None,
            extra_intake_preconditions,
            perception_hook,
        )
    }

    #[cfg(test)]
    pub(crate) fn append_canonical_turn_with_perception(
        &self,
        intent: &TranscriptAppendIntent,
        perception_hook: Option<
            crate::runtime::transcript_store::write_finish::PerceptionIntakeHook<'_>,
        >,
    ) -> Result<TranscriptCommitReport> {
        self.append_authorized_canonical_turn_with_perception(intent, Vec::new(), perception_hook)
    }

    pub(crate) fn compaction_visual_authority(
        &self,
        source: &PerceptionEpisodeSourceRef,
        checks: &mut Vec<Precondition>,
    ) -> Result<bool> {
        self.perception_store()
            .compaction_visual_authority(source, current_unix_secs(), checks)
    }

    pub(crate) fn compaction_subject_generation(
        &self,
        space: &str,
        subject: &str,
        soul: Option<&str>,
        checks: &mut Vec<Precondition>,
    ) -> Result<Option<u64>> {
        self.storage().with_snapshot(|snap| {
            compaction_subject_generation_with_reader(space, subject, soul, checks, &mut |ns, k| {
                snap.get_json(ns, k)
            })
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn visible_compaction(
        &self,
        key: &ConversationKey,
        scope: &PrivateFactScope,
        chat: &str,
        soul: Option<&str>,
        privacy: &str,
        visual: bool,
        as_of: Option<u64>,
    ) -> Result<Option<StoredCheckpoint>> {
        let max_entries = self.capacity().kv_max_entries;
        let now_secs = current_unix_secs();
        self.storage().with_snapshot(|snap| {
            visible_compaction_with_reader(
                key,
                scope,
                chat,
                soul,
                privacy,
                visual,
                as_of,
                &mut |ns, k| snap.get_json(ns, k),
                |_read_json, source| {
                    compaction_visual_authority_in_snapshot(
                        snap,
                        source,
                        max_entries,
                        now_secs,
                        &mut Vec::new(),
                    )
                },
            )
        })
    }

    /// Critical Gap #1 closure: commits a composite `SubjectSoulStoreMutationPlan` through
    /// `GovernedCommitCoordinator`'s closure & post-image validator pipeline whenever it touches
    /// any non-Soul namespace.
    pub(crate) fn commit_subject_soul_mutation_governed(
        &self,
        mut plan: SubjectSoulStoreMutationPlan,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<SubjectSoulStoreMutationOutcome, SubjectSoulStoreFailure> {
        let has_cross_plane = plan.batch.mutations.iter().any(|m| {
            let ns = match m {
                Mutation::PutJson { namespace, .. }
                | Mutation::DeleteJson { namespace, .. }
                | Mutation::DeleteJsonIfPresent { namespace, .. }
                | Mutation::PutBlob { namespace, .. }
                | Mutation::DeleteBlob { namespace, .. }
                | Mutation::DeleteBlobIfPresent { namespace, .. } => namespace.as_str(),
                Mutation::AppendEvent(_) | Mutation::DeleteEventIfPresent { .. } => return false,
            };
            !is_pure_soul_namespace(ns)
                && !is_relationship_protected_namespace(ns)
                && !is_subject_authority_namespace(ns)
        });
        let touches_soul_perception_surface = plan.batch.mutations.iter().any(|m| {
            matches!(
                m,
                Mutation::PutJson { namespace, .. }
                    | Mutation::DeleteJson { namespace, .. }
                    | Mutation::DeleteJsonIfPresent { namespace, .. }
                    if matches!(
                        namespace.as_str(),
                        SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE
                            | SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE
                            | SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE
                    )
            )
        });
        if !has_cross_plane {
            if touches_soul_perception_surface {
                let now = current_unix_secs().max(1);
                runtime_budget
                    .validate_for_admission(now)
                    .map_err(SubjectSoulStoreFailure::from_store)?;
                let validated_gen = self
                    .storage()
                    .with_snapshot(|snap| {
                        let gen = snap.generation()?;
                        super::extended_validators::validate_extended_governed_post_image_in_snapshot(
                            snap,
                            self.event_scope(),
                            &mut plan.batch,
                            runtime_budget,
                            None,
                        )?;
                        Ok(gen)
                    })
                    .map_err(SubjectSoulStoreFailure::from_store)?;
                if let Some(existing) = plan.batch.expected_generation {
                    if existing != validated_gen {
                        return Err(SubjectSoulStoreFailure::from_store(Error::conflict_code(
                            "subject_soul_store",
                            "stale_generation",
                        )));
                    }
                } else {
                    plan.batch.expected_generation = Some(validated_gen);
                }
            }
            return self
                .soul_store()
                .commit_subject_soul_mutation(plan, runtime_budget);
        }
        let now = current_unix_secs().max(1);
        runtime_budget
            .validate_for_admission(now)
            .map_err(SubjectSoulStoreFailure::from_store)?;
        validate_commit_soul_receipt(&plan.receipt, &plan.durable_result)?;
        let quota = runtime_budget
            .retention_quota_report()
            .mutation_operation_receipts;
        if let Some(idem) = plan.batch.idempotency.as_mut() {
            idem.quota = Some(quota.clone());
        }
        let mut gplan = GovernedMutationPlan::new(
            plan.batch.transaction_id.clone(),
            plan.identity.operation_kind().canonical_key(),
            self.event_scope().clone(),
        );
        gplan.preconditions = plan.batch.preconditions.clone();
        gplan.mutations = plan.batch.mutations.clone();
        gplan.privilege = plan.batch.privilege;
        gplan.runtime_budget = Some(runtime_budget.clone());
        gplan.timestamp_unix_secs = Some(plan.receipt.committed_at_unix_secs);
        gplan.idempotency_operation = Some(GovernedOperationSpec {
            identity: plan.identity.clone(),
            intent_digest: plan.receipt.intent_digest.clone(),
            effect_plan_digest: Some(plan.receipt.effect_plan_digest.clone()),
            transaction_id: plan.receipt.transaction_id.clone(),
            effect: plan.receipt.effect,
            committed_at_unix_secs: plan.receipt.committed_at_unix_secs,
            business_result: plan.receipt.business_result.clone(),
            quota: Some(quota),
            max_receipts: None,
            changed_count_override: Some(plan.receipt.changed_count as u64),
        });
        let outcome = self
            .commit_governed_mutation_plan(gplan)
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let (final_receipt, commit_report, learning_enqueued) = match outcome {
            GovernedCommitOutcome::Committed {
                receipt,
                report,
                batch_report,
            } => (
                receipt.unwrap_or_else(|| plan.receipt.clone()),
                report,
                batch_report.learning_work_enqueued,
            ),
            GovernedCommitOutcome::Replayed { receipt } => {
                let replay_report = crate::storage::types::WriteCommitReport {
                    transaction_id: receipt.transaction_id.clone(),
                    applied_mutations: 0,
                    generation: 0,
                    replayed_receipt: Some(receipt),
                    budget: crate::storage::error::StoreMutationBudgetReport::default(),
                };
                (plan.receipt.clone(), replay_report, false)
            }
        };
        self.soul_store().finalize_soul_commit_outcome(
            &plan.identity,
            &plan.durable_result,
            &final_receipt,
            commit_report,
            learning_enqueued,
        )
    }

    /// Critical Gap #3 closure: completes a `PostTurnGovernanceJob` with a memory plan by
    /// routing `pending.batch` through `GovernedCommitCoordinator` so recall bindings,
    /// control-plane manifests, facet/graph post-image validators, and write events execute.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn complete_governance_job_with_memory_plan_governed(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        job_id: &str,
        lease_owner: &str,
        lease_epoch: u64,
        decision_summary: PostTurnGovernanceDecisionSummaryV1,
        memory_mutations: Vec<Mutation>,
        memory_preconditions: Vec<Precondition>,
        now_secs: u64,
    ) -> Result<PostTurnGovernanceJob> {
        runtime_budget.validate_for_admission(current_unix_secs().max(1))?;
        let plan = self.storage().with_snapshot(|snap| {
            plan_completion_in_snapshot(
                snap,
                job_id,
                lease_owner,
                lease_epoch,
                decision_summary,
                memory_mutations,
                memory_preconditions,
                now_secs,
            )
        })?;
        let pending = match plan {
            CompletionPlan::AlreadyCompleted { job, .. } => return Ok(*job),
            CompletionPlan::Pending(pending) => *pending,
        };
        let mut gplan = GovernedMutationPlan::new(
            pending.batch.transaction_id.clone(),
            MemoryMutationOperationKind::Write.canonical_key(),
            self.event_scope().clone(),
        );
        gplan.preconditions = pending.batch.preconditions;
        gplan.mutations = pending.batch.mutations;
        gplan.privilege = pending.batch.privilege;
        gplan.runtime_budget = Some(runtime_budget.clone());
        gplan.timestamp_unix_secs = Some(now_secs);
        gplan.method_transaction_authorized = true;
        match self.commit_governed_mutation_plan(gplan) {
            Ok(_) => Ok(pending.after_job),
            Err(err) if err.class() == Some(ErrorClass::Conflict) => {
                if let Some(current) = self.governance_store().read_job(job_id)? {
                    if current.status == PostTurnGovernanceJobStatusV2::Succeeded {
                        return completed_job_if_same_receipt(current, &pending.expected_receipt);
                    }
                }
                Err(err)
            }
            Err(err) => Err(err),
        }
    }

    /// Composite Post-Turn Governance + Subject Soul governed completion: merges governance
    /// completion + Soul plan + extra cross-plane mutations/preconditions (including blobs)
    /// and commits atomically via `commit_subject_soul_mutation_governed`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn complete_governance_job_with_subject_soul_plan_governed(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        job_id: &str,
        lease_owner: &str,
        lease_epoch: u64,
        decision_summary: bm_core::memory::PostTurnGovernanceDecisionSummaryV1,
        soul_plan: SubjectSoulStoreMutationPlan,
        additional_mutations: Vec<Mutation>,
        additional_preconditions: Vec<Precondition>,
        now_secs: u64,
    ) -> Result<crate::runtime::governance_store::SubjectSoulGovernanceCompletionOutcome> {
        self.governance_store()
            .complete_governance_job_with_subject_soul_plan_with(
                runtime_budget,
                job_id,
                lease_owner,
                lease_epoch,
                decision_summary,
                soul_plan,
                additional_mutations,
                additional_preconditions,
                now_secs,
                |plan, budget| self.commit_subject_soul_mutation_governed(plan, budget),
            )
    }
}
