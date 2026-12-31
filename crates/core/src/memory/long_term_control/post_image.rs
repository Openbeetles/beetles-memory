use std::collections::{BTreeMap, BTreeSet};

use crate::compact_runtime::{CompactBTreeExt, CompactSortExt};

use super::super::governed_post_image::{
    revision_is_exact_successor, GovernedDocumentImage, GovernedPostImageValidation,
};
use super::super::long_term::scoped_long_term_control_storage_key;
use super::super::long_term_version::{
    LongTermMemoryCorrectionLifecycle, LongTermMemoryVersionMaterialImage,
};
use super::super::{MemorySpaceId, SubjectId};
use super::{
    ControlEffectRef, LongTermControlOperation, LongTermMemoryControlAuditEvent,
    LongTermMemoryControlRevision, LongTermMemoryTombstone, LongTermTombstoneScope,
    LongTermTransitionBasis, MemoryLongTermGovernancePolicy, LONG_TERM_CONTROL_AUDIT_NAMESPACE,
    LONG_TERM_CONTROL_REVISION_NAMESPACE, LONG_TERM_CONTROL_SCHEMA_VERSION,
    LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE, LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LongTermControlPostImageClosure {
    pub transaction_id: String,
    pub expected_operation: Option<LongTermControlOperation>,
    pub memory_space_id: String,
    pub factual_owner_id: MemorySpaceId,
    pub actor_subject_id: Option<SubjectId>,
    pub owner_records: Vec<LongTermMemoryVersionMaterialImage>,
    pub revisions: Vec<GovernedDocumentImage<LongTermMemoryControlRevision>>,
    pub tombstones: Vec<GovernedDocumentImage<LongTermMemoryTombstone>>,
    pub policies: Vec<GovernedDocumentImage<MemoryLongTermGovernancePolicy>>,
    pub audits: Vec<GovernedDocumentImage<LongTermMemoryControlAuditEvent>>,
}

fn expected_policy_operation(policy_kind: &str, deleted: bool) -> Option<LongTermControlOperation> {
    match (policy_kind, deleted) {
        ("pause", false) => Some(LongTermControlOperation::PolicyPause),
        ("pause", true) => Some(LongTermControlOperation::PolicyResume),
        ("suppress", false) => Some(LongTermControlOperation::PolicySuppress),
        ("suppress", true) => Some(LongTermControlOperation::PolicyRemoveSuppression),
        _ => None,
    }
}

pub fn validate_long_term_control_post_image(
    closure: &LongTermControlPostImageClosure,
) -> GovernedPostImageValidation {
    let memory_space_id = closure.memory_space_id.trim();
    let factual_owner_id = closure.factual_owner_id.trim();
    let mut failures = Vec::new();
    if memory_space_id.is_empty()
        || factual_owner_id.is_empty()
        || closure.transaction_id.trim().is_empty()
    {
        failures.push("long_term_control_transaction_scope_invalid".to_string());
        return GovernedPostImageValidation::from_failures(failures);
    }

    let source_governed_batch = closure.expected_operation.is_none()
        && closure.policies.is_empty()
        && !closure.revisions.is_empty()
        && closure.revisions.iter().all(|image| {
            image.after.as_ref().is_some_and(|revision| {
                matches!(
                    revision.basis,
                    LongTermTransitionBasis::SourceGoverned { .. }
                ) && matches!(
                    revision.operation,
                    LongTermControlOperation::Refresh | LongTermControlOperation::Delete
                )
            })
        });
    let expected_single_operation = if source_governed_batch {
        None
    } else {
        let has_source_governed = closure.revisions.iter().any(|image| {
            image.after.as_ref().is_some_and(|revision| {
                matches!(
                    revision.basis,
                    LongTermTransitionBasis::SourceGoverned { .. }
                )
            })
        });
        let has_explicit = closure.revisions.iter().any(|image| {
            image.after.as_ref().is_some_and(|revision| {
                matches!(revision.basis, LongTermTransitionBasis::ExplicitControl)
            })
        });
        if has_source_governed && (has_explicit || !closure.policies.is_empty()) {
            failures.push("long_term_control_mixed_basis_forbidden".to_string());
        }
        if !closure.policies.is_empty()
            && (!closure.revisions.is_empty() || !closure.tombstones.is_empty())
        {
            failures.push("long_term_control_policy_mixed_with_owner_mutation".to_string());
        }
        closure.expected_operation.or_else(|| {
            closure
                .audits
                .iter()
                .find_map(|image| image.after.as_ref().map(|audit| audit.operation))
        })
    };

    let mut owners = BTreeMap::new();
    for image in &closure.owner_records {
        let logical_id = image
            .observed_owner_ref()
            .map(|owner_ref| owner_ref.owner_id.as_str())
            .unwrap_or_default();
        if !image.has_exact_physical_closure(memory_space_id, factual_owner_id) {
            failures.push("long_term_control_owner_physical_key_drift".to_string());
        }
        if image.before != image.after
            && !revision_is_exact_successor(
                image.before.as_ref().map(|owner| owner.owner_revision),
                image.after.as_ref().map(|owner| owner.owner_revision),
            )
        {
            failures.push("long_term_control_owner_revision_successor_drift".to_string());
        }
        if owners.insert(logical_id.to_string(), image).is_some() {
            failures.push("long_term_control_owner_duplicate".to_string());
        }
    }

    let mut expected_effects = Vec::new();
    let mut expected_effects_by_op: BTreeMap<LongTermControlOperation, Vec<ControlEffectRef>> =
        BTreeMap::new();
    let mut deleted_revision_owner_ids = BTreeSet::new();
    let mut terminal_purge_revision_ids = BTreeMap::new();
    for image in &closure.revisions {
        let Some(revision) = image.after.as_ref() else {
            failures.push("long_term_control_revision_delete_forbidden".to_string());
            continue;
        };
        if image.before.is_some() {
            failures.push("long_term_control_revision_append_only_violation".to_string());
        }
        validate_control_physical_key(
            image,
            memory_space_id,
            LONG_TERM_CONTROL_REVISION_NAMESPACE,
            &revision.revision_id,
            "long_term_control_revision_physical_key_drift",
            &mut failures,
        );
        if revision.validate_contract().is_err() {
            failures.push("long_term_control_revision_schema_version_drift".to_string());
        }
        let op_matches = if source_governed_batch {
            matches!(
                revision.operation,
                LongTermControlOperation::Refresh | LongTermControlOperation::Delete
            )
        } else {
            expected_single_operation == Some(revision.operation)
        };
        if !op_matches
            || revision.memory_space_id != memory_space_id
            || revision.factual_owner_id != factual_owner_id
            || revision.actor_subject_id != closure.actor_subject_id
        {
            failures.push("long_term_control_revision_operation_scope_drift".to_string());
        }
        let before_owner = owners
            .get(&revision.transition.predecessor.owner_ref.owner_id)
            .and_then(|owner| owner.before.as_ref());
        let after_owner = revision
            .transition
            .successor
            .as_ref()
            .and_then(|successor| {
                owners
                    .get(&successor.owner_ref.owner_id)
                    .and_then(|owner| owner.after.as_ref())
            });
        if before_owner.is_none_or(|owner| {
            owner.owner_revision_ref() != revision.transition.predecessor
                || owner.content_digest != revision.predecessor_material_digest
        }) || match (
            revision.transition.successor.as_ref(),
            revision.successor_material_digest.as_ref(),
            after_owner,
        ) {
            (Some(successor), Some(successor_digest), Some(owner)) => {
                owner.owner_revision_ref() != *successor
                    || owner.content_digest != *successor_digest
            }
            (None, None, None) => false,
            _ => true,
        } {
            failures.push("long_term_control_revision_owner_version_or_digest_drift".to_string());
        }
        match revision.operation {
            LongTermControlOperation::Correct => {
                let expected_actor = revision.actor_subject_id.as_deref();
                let expected_successor = revision.transition.successor.as_ref();
                let correction = after_owner
                    .and_then(|owner| owner.governed_content.correction_evidence.as_ref());
                if match (correction, expected_actor, expected_successor) {
                    (Some(evidence), Some(actor), Some(successor)) => {
                        evidence.validate_contract().is_err()
                            || evidence.memory_space_id != revision.memory_space_id
                            || evidence.actor_subject_id != actor
                            || evidence.predecessor != revision.transition.predecessor
                            || evidence.successor != *successor
                            || evidence.lifecycle != LongTermMemoryCorrectionLifecycle::Correct
                            || evidence.corrected_at != revision.created_at
                            || evidence.control_revision_id != revision.revision_id
                    }
                    _ => true,
                } {
                    failures.push("long_term_control_correction_evidence_drift".to_string());
                }
                if after_owner
                    .and_then(|owner| owner.governed_content.confirmation_evidence.as_ref())
                    .is_some_and(|confirmation| {
                        confirmation.validate_contract().is_err()
                            || Some(&confirmation.correction) != correction
                    })
                {
                    failures
                        .push("long_term_control_human_confirmation_evidence_drift".to_string());
                }
            }
            _ => {
                let before_correction = before_owner
                    .and_then(|owner| owner.governed_content.correction_evidence.as_ref());
                let after_correction = after_owner
                    .and_then(|owner| owner.governed_content.correction_evidence.as_ref());
                let before_confirmation = before_owner
                    .and_then(|owner| owner.governed_content.confirmation_evidence.as_ref());
                let after_confirmation = after_owner
                    .and_then(|owner| owner.governed_content.confirmation_evidence.as_ref());
                if (after_correction.is_some() && after_correction != before_correction)
                    || (after_confirmation.is_some() && after_confirmation != before_confirmation)
                {
                    failures.push(
                        "long_term_control_non_correction_evidence_forgery_forbidden".to_string(),
                    );
                }
            }
        }
        if revision.operation == LongTermControlOperation::Delete {
            deleted_revision_owner_ids
                .insert(revision.transition.predecessor.owner_ref.owner_id.clone());
        }
        if matches!(
            revision.operation,
            LongTermControlOperation::Delete | LongTermControlOperation::ForgetByQuery
        ) {
            terminal_purge_revision_ids.insert(
                revision.transition.predecessor.owner_ref.owner_id.clone(),
                revision.revision_id.clone(),
            );
        }
        let effect = ControlEffectRef::Revision {
            revision_id: revision.revision_id.clone(),
            transition: revision.transition.clone(),
            factual_owner_id: revision.factual_owner_id.clone(),
        };
        expected_effects_by_op
            .entry(revision.operation)
            .or_default()
            .push(effect.clone());
        expected_effects.push(effect);
    }

    for image in &closure.tombstones {
        let Some(tombstone) = image.after.as_ref() else {
            failures.push("long_term_control_tombstone_delete_forbidden".to_string());
            continue;
        };
        if image.before.is_some() {
            failures.push("long_term_control_tombstone_append_only_violation".to_string());
        }
        validate_control_physical_key(
            image,
            memory_space_id,
            LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
            &tombstone.record_id,
            "long_term_control_tombstone_physical_key_drift",
            &mut failures,
        );
        if tombstone.validate_contract().is_err() {
            failures.push("long_term_control_tombstone_schema_version_drift".to_string());
        }
        let tombstone_op_matches = if source_governed_batch {
            tombstone.operation == LongTermControlOperation::Delete
                && deleted_revision_owner_ids.contains(&tombstone.record_id)
        } else {
            expected_single_operation == Some(tombstone.operation)
        };
        if !tombstone_op_matches
            || tombstone.memory_space_id != memory_space_id
            || tombstone.factual_owner_id != factual_owner_id
            || tombstone.actor_subject_id != closure.actor_subject_id
        {
            failures.push("long_term_control_tombstone_operation_scope_drift".to_string());
        }
        match owners
            .get(&tombstone.record_id)
            .and_then(|image| image.before.as_ref())
        {
            Some(owner)
                if owner.owner_revision == tombstone.last_owner_revision
                    && owner.governed_content.source_revision == tombstone.last_source_revision
                    && owner.content_digest == tombstone.previous_digest
                    && LongTermTombstoneScope::from_owner(owner)
                        .is_ok_and(|scope| scope == tombstone.source_scope)
                    && owner.subject_visibility == tombstone.subject_visibility
                    && owner.privacy_class == tombstone.privacy_class
                    && (!owner.governed_content.perception_sources.is_empty())
                        == tombstone.has_perception_sources
                    && match tombstone.operation {
                        LongTermControlOperation::Supersede => {
                            tombstone.purged_control_revision_ids.is_empty()
                        }
                        LongTermControlOperation::Delete
                        | LongTermControlOperation::ForgetByQuery => {
                            usize::try_from(tombstone.last_owner_revision).ok()
                                == Some(tombstone.purged_control_revision_ids.len())
                                && tombstone.purged_control_revision_ids.last()
                                    == terminal_purge_revision_ids.get(&tombstone.record_id)
                        }
                        _ => false,
                    } => {}
            _ => failures
                .push("long_term_control_tombstone_owner_version_or_digest_drift".to_string()),
        }
        let effect = ControlEffectRef::Tombstone {
            tombstone_id: tombstone.tombstone_id.clone(),
            record_id: tombstone.record_id.clone(),
            factual_owner_id: tombstone.factual_owner_id.clone(),
            owner_revision: tombstone.last_owner_revision,
            source_revision: tombstone.last_source_revision,
        };
        expected_effects_by_op
            .entry(tombstone.operation)
            .or_default()
            .push(effect.clone());
        expected_effects.push(effect);
    }

    for image in &closure.policies {
        let policy = image.after.as_ref().or(image.before.as_ref());
        let Some(policy) = policy else {
            failures.push("long_term_control_policy_image_empty".to_string());
            continue;
        };
        validate_control_physical_key(
            image,
            memory_space_id,
            LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
            &policy.policy_id,
            "long_term_control_policy_physical_key_drift",
            &mut failures,
        );
        if policy.validate_contract().is_err()
            || policy.memory_space_id != memory_space_id
            || policy.selector.memory_space_id.as_deref() != Some(memory_space_id)
        {
            failures.push("long_term_control_policy_schema_or_scope_drift".to_string());
        }
        if expected_policy_operation(policy.kind.as_str(), image.after.is_none())
            != expected_single_operation
        {
            failures.push("long_term_control_policy_operation_drift".to_string());
        }
        let before_revision = image.before.as_ref().map(|value| value.policy_revision);
        let after_revision = image.after.as_ref().map(|value| value.policy_revision);
        let revision_valid = match (before_revision, after_revision) {
            (None, Some(1)) => true,
            (Some(before), Some(after)) => before.checked_add(1) == Some(after),
            (Some(_), None) => true,
            _ => false,
        };
        if !revision_valid {
            failures.push("long_term_control_policy_revision_successor_drift".to_string());
        }
        expected_effects.push(ControlEffectRef::Policy {
            policy_id: policy.policy_id.clone(),
            factual_owner_id: factual_owner_id.to_string(),
            policy_revision: image
                .after
                .as_ref()
                .map(|value| value.policy_revision)
                .unwrap_or(policy.policy_revision),
            deleted: image.after.is_none(),
        });
    }
    expected_effects.compact_sort();
    if expected_effects.windows(2).any(|pair| pair[0] == pair[1]) {
        failures.push("long_term_control_effect_duplicate".to_string());
    }
    for bucket in expected_effects_by_op.values_mut() {
        bucket.compact_sort();
    }

    if source_governed_batch {
        if closure.audits.len() != expected_effects_by_op.len() {
            failures.push("long_term_control_batch_audit_count_drift".to_string());
        }
    } else if closure.audits.len() != 1 {
        failures.push("long_term_control_exactly_one_audit_required".to_string());
    }
    let mut seen_audit_ops = BTreeSet::new();
    for image in &closure.audits {
        let Some(audit) = image.after.as_ref() else {
            failures.push("long_term_control_audit_missing".to_string());
            continue;
        };
        if image.before.is_some() {
            failures.push("long_term_control_audit_append_only_violation".to_string());
        }
        validate_control_physical_key(
            image,
            memory_space_id,
            LONG_TERM_CONTROL_AUDIT_NAMESPACE,
            &audit.event_id,
            "long_term_control_audit_physical_key_drift",
            &mut failures,
        );
        if audit.schema_version != LONG_TERM_CONTROL_SCHEMA_VERSION {
            failures.push("long_term_control_audit_schema_version_drift".to_string());
        }
        if audit.transaction_id != closure.transaction_id {
            failures.push("long_term_control_audit_transaction_drift".to_string());
        }
        if audit.memory_space_id.as_deref() != Some(memory_space_id)
            || audit.factual_owner_id != factual_owner_id
        {
            failures.push("long_term_control_audit_scope_drift".to_string());
        }
        if audit.actor_subject_id != closure.actor_subject_id {
            failures.push("long_term_control_audit_actor_drift".to_string());
        }
        let mut actual_effects = audit.effects.clone();
        actual_effects.compact_sort();
        let unique = actual_effects.iter().collect_btree_set();
        if source_governed_batch {
            if !seen_audit_ops.insert(audit.operation) {
                failures.push("long_term_control_audit_operation_duplicate".to_string());
            }
            match expected_effects_by_op.get(&audit.operation) {
                Some(expected_bucket) => {
                    if unique.len() != actual_effects.len() || actual_effects != *expected_bucket {
                        failures
                            .push("long_term_control_audit_effect_exact_closure_drift".to_string());
                    }
                }
                None => failures.push("long_term_control_audit_operation_drift".to_string()),
            }
        } else {
            if expected_single_operation != Some(audit.operation) {
                failures.push("long_term_control_audit_operation_drift".to_string());
            }
            if unique.len() != actual_effects.len() || actual_effects != expected_effects {
                failures.push("long_term_control_audit_effect_exact_closure_drift".to_string());
            }
        }
    }

    GovernedPostImageValidation::from_failures(failures)
}

fn validate_control_physical_key<T>(
    image: &GovernedDocumentImage<T>,
    memory_space_id: &str,
    namespace: &str,
    logical_id: &str,
    failure: &str,
    failures: &mut Vec<String>,
) {
    if scoped_long_term_control_storage_key(memory_space_id, namespace, logical_id)
        .map(|expected| image.physical_key != expected)
        .unwrap_or(true)
    {
        failures.push(failure.to_string());
    }
}
