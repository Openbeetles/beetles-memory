//! Single-snapshot Subject Soul live-source CAS verification and composite governed commit
//! orchestration (`F-06`).
//!
//! Ensures every active Transcript, Perception, and Evidence source referenced by a committed
//! Soul `manifest` or non-denied retained revision is verified against the exact commit snapshot
//! (overlay-aware for same-batch writes) and pinned via `Precondition::JsonExact` /
//! `expected_generation` in BOTH pure-Soul and cross-plane `GovernedCommitCoordinator` paths.

use std::collections::BTreeMap;

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    GovernedEvidenceDocument, MemoryMutationOperationIdentity, MemoryMutationOperationKind,
    SubjectSoulLifecycleHeadV1, SubjectSoulLifecycleStateV1, SubjectSoulOwnerV1,
    SubjectSoulRevisionMaterialV1, SubjectSoulScopeManifestV1, SubjectSoulSourceRefV1,
    MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::recall_store::manifests::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE;
use crate::runtime::soul_store::keys::{
    subject_soul_scope_key, subject_soul_source_address, SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
    SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE, SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::soul_store::pristine_verify::verify_pristine_absent_soul_in_snapshot;
use crate::runtime::soul_store::read::decode_value;
use crate::runtime::soul_store::read_verify::verify_live_source;
use crate::runtime::soul_store::withdrawal::{
    append_evidence_withdrawal_in_snapshot, merge_json_preconditions,
};
use crate::runtime::soul_store::write::{
    SubjectSoulStoreMutationOutcome, SubjectSoulStoreMutationPlan,
};
use crate::runtime::soul_store::write_validate::validate_commit_soul_receipt;
use crate::runtime::soul_store::SubjectSoulStoreFailure;
use crate::runtime::subject_authority_store::{read_root_in_snapshot, subject_authority_key};
use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::{
    is_relationship_protected_namespace, is_soul_protected_namespace,
    is_subject_authority_namespace, SUBJECT_AUTHORITY_NAMESPACE,
};
use crate::storage::types::{Mutation, Precondition, StoreEventScope, WriteBatch};

use super::governed_commit::{GovernedCommitOutcome, GovernedMutationPlan, GovernedOperationSpec};
use super::{current_unix_secs, ScopedStoragePlatform};

const LIVE_SOURCE_CAS_STAGE: &str = "subject_soul_live_source_cas";
const PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE: &str = "perception_episode_tombstones";

fn is_pure_soul_namespace(ns: &str) -> bool {
    is_soul_protected_namespace(ns)
        || ns == MEMORY_MUTATION_RECEIPT_NAMESPACE
        || ns == SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE
}

fn pin_expected_generation(batch: &mut WriteBatch, snap_gen: u64) -> Result<()> {
    if let Some(existing) = batch.expected_generation {
        if existing != snap_gen {
            return Err(Error::conflict_code(
                "subject_soul_store",
                "stale_generation",
            ));
        }
    } else {
        batch.expected_generation = Some(snap_gen);
    }
    Ok(())
}

fn is_existing_receipt_replay(
    snap: &dyn StorageSnapshot,
    op_identity: Option<&MemoryMutationOperationIdentity>,
    batch: &WriteBatch,
) -> Result<bool> {
    let receipt_key = op_identity
        .map(MemoryMutationOperationIdentity::storage_key)
        .or_else(|| {
            batch
                .idempotency
                .as_ref()
                .map(|idem| idem.receipt_storage_key.clone())
        });
    match receipt_key {
        Some(key) => Ok(snap
            .get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, &key)?
            .is_some()),
        None => Ok(false),
    }
}

/// Re-verifies pristine absence across all 26 Subject Soul tables for any Soul root created
/// with `Precondition::JsonAbsent`, BEFORE generic precondition checks can swallow corrupt
/// half-roots (`{}`) into `GenerationConflict`. Returns `Ok(true)` if at least one pristine
/// Soul creation was verified (requiring global `expected_generation` pinning to close 26-table
/// prefix TOCTOU).
pub(crate) fn verify_pristine_soul_roots_if_creating(
    snap: &dyn StorageSnapshot,
    op_identity: Option<&MemoryMutationOperationIdentity>,
    batch: &WriteBatch,
) -> Result<bool> {
    if is_existing_receipt_replay(snap, op_identity, batch)? {
        return Ok(false);
    }
    let mut verified_pristine = false;
    for m in &batch.mutations {
        let Mutation::PutJson {
            namespace,
            key: scope_key,
            value: head_val,
        } = m
        else {
            continue;
        };
        if namespace != SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE {
            continue;
        }
        let is_pristine_create = batch.preconditions.iter().any(|p| {
            matches!(
                p,
                Precondition::JsonAbsent { namespace, key }
                    if namespace == SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE && key == scope_key
            )
        });
        if is_pristine_create {
            let head: SubjectSoulLifecycleHeadV1 = decode_value(head_val)?;
            verify_pristine_absent_soul_in_snapshot(
                snap,
                &head.memory_space_id,
                &head.subject_id,
                &head.soul_id,
            )
            .map_err(SubjectSoulStoreFailure::into_store_error)?;
            verified_pristine = true;
        }
    }
    Ok(verified_pristine)
}

/// Pins every live Transcript, Perception, and Evidence source referenced by committed Soul
/// manifests/materials in ONE snapshot. Pins global `expected_generation` ONLY when
/// `pin_global_generation` is `true` (pristine 26-table prefix-absence creation), avoiding
/// false cross-subject OCC conflicts on ordinary per-key-fenced Soul evolutions.
pub(crate) fn verify_and_pin_soul_live_sources_in_snapshot(
    snap: &dyn StorageSnapshot,
    op_identity: Option<&MemoryMutationOperationIdentity>,
    batch: &mut WriteBatch,
    pin_global_generation: bool,
) -> Result<()> {
    let touches_soul_roots = batch.mutations.iter().any(|m| {
        matches!(
            m,
            Mutation::PutJson { namespace, .. }
                if namespace == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE
                    || namespace == SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE
                    || namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE
        )
    });
    if !touches_soul_roots || is_existing_receipt_replay(snap, op_identity, batch)? {
        return Ok(());
    }

    let snap_gen = snap.generation()?;

    // Build an overlay map of JSON mutations in this batch.
    let mut json_overlay: BTreeMap<(String, String), Option<Value>> = BTreeMap::new();
    let mut manifest_puts: Vec<(String, Value)> = Vec::new();
    for m in &batch.mutations {
        match m {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } => {
                json_overlay.insert((namespace.clone(), key.clone()), Some(value.clone()));
                if namespace == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE {
                    manifest_puts.push((key.clone(), value.clone()));
                }
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key } => {
                json_overlay.insert((namespace.clone(), key.clone()), None);
            }
            _ => {}
        }
    }

    let mut extra_preconditions: Vec<Precondition> = Vec::new();

    for (scope_key, manifest_val) in &manifest_puts {
        let manifest: SubjectSoulScopeManifestV1 = decode_value(manifest_val)?;
        let head_val = match json_overlay.get(&(
            SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
            scope_key.clone(),
        )) {
            Some(Some(val)) => Some(val.clone()),
            Some(None) => None,
            None => snap.get_json(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, scope_key)?,
        };
        let post_head: Option<SubjectSoulLifecycleHeadV1> =
            head_val.as_ref().map(decode_value).transpose()?;

        // Group all distinct `SubjectSoulSourceRefV1` entries by `(namespace, key)`, upgrading
        // `require_admission` to `true` if any manifest entry cites that exact source ref.
        let mut live_checks: BTreeMap<(String, String), BTreeMap<SubjectSoulSourceRefV1, bool>> =
            BTreeMap::new();
        for entry in &manifest.entries {
            for src in &entry.source_lineage {
                let withdrawn_history = manifest.source_review.withdrawn_sources.contains(src)
                    && matches!(
                        entry.namespace.as_str(),
                        SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE
                            | "self_authored_core"
                            | "core_revision_ledger"
                    );
                if !withdrawn_history {
                    let addr = subject_soul_source_address(src)?;
                    live_checks
                        .entry(addr)
                        .or_default()
                        .entry(src.clone())
                        .and_modify(|req| *req = true)
                        .or_insert(true);
                }
            }
        }
        if let Some(head) = &post_head {
            for rev_key in &head.retained_revision_refs {
                let mat_val = match json_overlay.get(&(
                    SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
                    rev_key.clone(),
                )) {
                    Some(Some(val)) => Some(val.clone()),
                    Some(None) => None,
                    None => snap.get_json(SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE, rev_key)?,
                };
                let Some(mat_val) = mat_val else {
                    return Err(Error::conflict(
                        LIVE_SOURCE_CAS_STAGE,
                        format!("retained Soul revision material missing at commit: {rev_key}"),
                    ));
                };
                let mat: SubjectSoulRevisionMaterialV1 = decode_value(&mat_val)?;
                if !manifest.source_review.denies_revision(&mat) {
                    for src in &mat.source_lineage {
                        let addr = subject_soul_source_address(src)?;
                        live_checks
                            .entry(addr)
                            .or_default()
                            .entry(src.clone())
                            .or_insert(false);
                    }
                }
            }
        }

        for ((ns, key), sources) in live_checks {
            if let Some(overlay_entry) = json_overlay.get(&(ns.clone(), key.clone())) {
                let Some(after_val) = overlay_entry else {
                    return Err(Error::conflict(
                        LIVE_SOURCE_CAS_STAGE,
                        format!("live Soul source {ns}/{key} is deleted in the same batch"),
                    ));
                };
                for (src, require_admission) in &sources {
                    verify_live_source(after_val, &manifest, src, *require_admission)
                        .map_err(|err| Error::conflict(LIVE_SOURCE_CAS_STAGE, err.to_string()))?;
                }
                let pre = match snap.get_json(&ns, &key)? {
                    Some(pre_val) => Precondition::JsonExact {
                        namespace: ns.clone(),
                        key: key.clone(),
                        expected: pre_val,
                    },
                    None => Precondition::JsonAbsent {
                        namespace: ns.clone(),
                        key: key.clone(),
                    },
                };
                extra_preconditions.push(pre);
            } else {
                let raw = snap.get_json(&ns, &key)?.ok_or_else(|| {
                    Error::conflict(
                        LIVE_SOURCE_CAS_STAGE,
                        format!("live Soul source missing at commit snapshot: {ns}/{key}"),
                    )
                })?;
                for (src, require_admission) in &sources {
                    verify_live_source(&raw, &manifest, src, *require_admission)
                        .map_err(|err| Error::conflict(LIVE_SOURCE_CAS_STAGE, err.to_string()))?;
                }
                extra_preconditions.push(Precondition::JsonExact {
                    namespace: ns.clone(),
                    key: key.clone(),
                    expected: raw,
                });
            }

            if sources
                .keys()
                .any(|src| matches!(src, SubjectSoulSourceRefV1::Perception(_)))
            {
                let tomb_key = (
                    PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.to_string(),
                    key.clone(),
                );
                let tomb_present = match json_overlay.get(&tomb_key) {
                    Some(Some(_)) => true,
                    Some(None) => false,
                    None => snap
                        .get_json(PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE, &key)?
                        .is_some(),
                };
                if tomb_present {
                    return Err(Error::conflict(
                        LIVE_SOURCE_CAS_STAGE,
                        format!("perception source {key} is tombstoned at commit snapshot"),
                    ));
                }
                extra_preconditions.push(Precondition::JsonAbsent {
                    namespace: PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.to_string(),
                    key,
                });
            }
        }
    }

    merge_json_preconditions(&mut batch.preconditions, extra_preconditions)?;
    if pin_global_generation {
        pin_expected_generation(batch, snap_gen)?;
    }
    Ok(())
}

impl ScopedStoragePlatform {
    pub(super) fn append_governed_evidence_soul_withdrawal_in_snapshot(
        &self,
        snap: &dyn StorageSnapshot,
        scope: &StoreEventScope,
        operation: Option<&GovernedOperationSpec>,
        timestamp_unix_secs: u64,
        batch: &mut WriteBatch,
    ) -> Result<()> {
        let mut changed: BTreeMap<&str, Option<&Value>> = BTreeMap::new();
        for m in &batch.mutations {
            match m {
                Mutation::PutJson {
                    namespace,
                    key,
                    value,
                } if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE => {
                    changed.insert(key.as_str(), Some(value));
                }
                Mutation::DeleteJson { namespace, key }
                | Mutation::DeleteJsonIfPresent { namespace, key }
                    if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE =>
                {
                    changed.insert(key.as_str(), None);
                }
                _ => {}
            }
        }
        if changed.is_empty() {
            return Ok(());
        }

        let mut cognitive_incarnation: Option<u64> = None;
        for (&key, &after) in &changed {
            let Some(expected) = snap.get_json(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, key)? else {
                continue;
            };
            if after == Some(&expected) {
                continue;
            }
            let doc: GovernedEvidenceDocument =
                bm_core::compact_runtime::json::from_value_ref(&expected)
                    .map_err(|e| Error::config("subject_soul_source_withdrawal", e.to_string()))?;
            if !doc.permits_subject_cognition() {
                continue;
            }
            if cognitive_incarnation
                .replace(doc.owner_incarnation)
                .is_some_and(|prev| prev != doc.owner_incarnation)
            {
                return Err(Error::config(
                    "subject_soul_source_withdrawal",
                    "evidence owners have different incarnations",
                ));
            }
        }
        let Some(incarnation) = cognitive_incarnation else {
            return Ok(());
        };

        let auth_key = subject_authority_key(&scope.memory_space_id)?;
        let auth_fence = match snap.get_json(SUBJECT_AUTHORITY_NAMESPACE, &auth_key)? {
            Some(expected) => Precondition::JsonExact {
                namespace: SUBJECT_AUTHORITY_NAMESPACE.to_string(),
                key: auth_key,
                expected,
            },
            None => Precondition::JsonAbsent {
                namespace: SUBJECT_AUTHORITY_NAMESPACE.to_string(),
                key: auth_key,
            },
        };
        merge_json_preconditions(&mut batch.preconditions, [auth_fence])?;

        let authority = match read_root_in_snapshot(snap, &scope.memory_space_id)? {
            Some(stored) => stored,
            None => self
                .subject_authority()
                .map(|mounted| (**mounted).clone())
                .ok_or_else(|| {
                    Error::config(
                        "subject_soul_source_withdrawal",
                        "subject authority root is required to withdraw cognitive evidence",
                    )
                })?,
        };
        let registry = &authority.registry;
        let identity = registry.instance_by_owner_component(&scope.subject_id, incarnation)?;
        let soul_id = if registry.retired_through(&identity.subject_id) >= incarnation {
            registry.retired_soul_id(&identity)?
        } else {
            registry
                .subject(&identity.subject_id)
                .and_then(|s| s.soul_binding.as_ref())
                .map(|b| b.soul_id.as_str())
        };
        let Some(soul_id) = soul_id else {
            return Ok(());
        };
        let owner = SubjectSoulOwnerV1 {
            memory_space_id: scope.memory_space_id.clone(),
            subject_id: scope.subject_id.clone(),
            soul_id: soul_id.to_owned(),
        };

        if let Some(op) = operation.filter(|op| {
            op.identity.operation_kind() == MemoryMutationOperationKind::RetiredSubjectResidueErase
                && batch.privilege.allows_soul_protected()
        }) {
            let head_key =
                subject_soul_scope_key(&owner.memory_space_id, &owner.subject_id, &owner.soul_id)?;
            let post_val = batch
                .mutations
                .iter()
                .find_map(|m| match m {
                    Mutation::PutJson {
                        namespace,
                        key,
                        value,
                    } if namespace == SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE && key == &head_key => {
                        Some(value)
                    }
                    _ => None,
                })
                .ok_or_else(|| {
                    Error::config(
                        "subject_soul_source_withdrawal",
                        "terminal residue erase lacks Deleted Soul head mutation",
                    )
                })?;
            let post: SubjectSoulLifecycleHeadV1 =
                bm_core::compact_runtime::json::from_value_ref(post_val)
                    .map_err(|e| Error::config("subject_soul_source_withdrawal", e.to_string()))?;
            if op.identity.mounted_subject_id() != owner.subject_id
                || op.identity.mounted_incarnation() != incarnation
                || post.state != SubjectSoulLifecycleStateV1::Deleted
                || post.soul_id != owner.soul_id
            {
                return Err(Error::config(
                    "subject_soul_source_withdrawal",
                    "terminal plan does not cover evidence dependencies",
                ));
            }
            return Ok(());
        }

        let op_id = operation
            .map(|op| {
                format!(
                    "soul-evidence-withdrawal:{}",
                    op.identity.operation_id_digest()
                )
            })
            .unwrap_or_else(|| format!("soul-evidence-withdrawal:{}", batch.transaction_id));
        append_evidence_withdrawal_in_snapshot(
            snap,
            &owner,
            op_id,
            scope.subject_id.clone(),
            batch,
            timestamp_unix_secs,
        )?;
        Ok(())
    }

    /// Commits a composite `SubjectSoulStoreMutationPlan` through `GovernedCommitCoordinator`'s
    /// closure & post-image validator pipeline whenever it touches any non-Soul namespace, and
    /// enforces single-snapshot live-source CAS on both pure-Soul and cross-plane paths.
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
            let now = current_unix_secs().max(1);
            runtime_budget
                .validate_for_admission(now)
                .map_err(SubjectSoulStoreFailure::from_store)?;
            self.storage()
                .with_snapshot(|snap| {
                    if is_existing_receipt_replay(snap, Some(&plan.identity), &plan.batch)? {
                        return Ok(());
                    }
                    let pristine = verify_pristine_soul_roots_if_creating(
                        snap,
                        Some(&plan.identity),
                        &plan.batch,
                    )?;
                    verify_and_pin_soul_live_sources_in_snapshot(
                        snap,
                        Some(&plan.identity),
                        &mut plan.batch,
                        pristine,
                    )?;
                    if touches_soul_perception_surface {
                        super::extended_validators::validate_extended_governed_post_image_in_snapshot(
                            snap,
                            self.event_scope(),
                            &mut plan.batch,
                            runtime_budget,
                            None,
                        )?;
                    }
                    Ok(())
                })
                .map_err(SubjectSoulStoreFailure::from_store)?;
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
        gplan.expected_generation = plan.batch.expected_generation;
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
