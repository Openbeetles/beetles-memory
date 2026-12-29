//! Governed evidence address-closure and lifecycle-event post-image validators.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{
    governed_evidence_source_ref_from_document, scoped_governed_evidence_document_key,
    validate_governed_evidence_document, validate_governed_evidence_source_ref,
    GovernedEvidenceDocument, GovernedEvidenceSourceRef, GovernedMemoryOwnerPlane,
    GovernedMemoryOwnerRef, MemoryLongTermGovernancePolicy, LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
};
use bm_core::runtime::{
    RuntimeLifecycleEffect, RuntimeLifecycleOperation, RuntimeLifecycleTrigger,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::recall_store::manifests::{
    governed_evidence_source_claim_manifest_key, GovernedEvidenceOwnerClaimBinding,
    GovernedEvidenceSourceClaimManifest, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
    GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE, GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
};
use crate::runtime::soul_store::withdrawal::merge_json_preconditions;
use crate::storage::backend::StorageSnapshot;
use crate::storage::types::{
    MemoryStoreEvent, MemoryStoreEventKind, Mutation, Precondition, StoreEventScope, WriteBatch,
};

fn evidence_owner_before_document_for_scope(
    physical_key: &str,
    memory_space_id: &str,
    mounted_subject_id: &str,
    owner_ref: &GovernedMemoryOwnerRef,
    preconditions: &[Precondition],
) -> Result<Option<GovernedEvidenceDocument>> {
    let stage = "memory_write_transaction_evidence_source_ref_closure_invalid";
    for pre in preconditions {
        let Precondition::JsonExact {
            namespace,
            key,
            expected,
        } = pre
        else {
            continue;
        };
        if namespace != GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE || key != physical_key {
            continue;
        }
        let doc: GovernedEvidenceDocument =
            bm_core::compact_runtime::json::from_value_ref(expected).map_err(|e| {
                Error::config(stage, format!("invalid evidence owner precondition: {e}"))
            })?;
        validate_governed_evidence_document(&doc).map_err(|e| {
            Error::config(stage, format!("invalid evidence owner precondition: {e:?}"))
        })?;
        let pre_owner_ref = GovernedMemoryOwnerRef::new(
            GovernedMemoryOwnerPlane::EvidenceDocument,
            doc.document_id.clone(),
        );
        if doc.physical_key != *physical_key
            || doc.memory_space_id != memory_space_id
            || doc.mounted_subject_id != mounted_subject_id
            || pre_owner_ref != *owner_ref
        {
            return Err(Error::config(
                stage,
                "evidence owner precondition does not match canonical typed owner scope",
            ));
        }
        return Ok(Some(doc));
    }
    Ok(None)
}

fn evidence_owner_document_for_mutation(
    mutation: &Mutation,
    preconditions: &[Precondition],
) -> Result<GovernedEvidenceDocument> {
    let stage = "memory_write_transaction_evidence_source_ref_closure_invalid";
    let value = match mutation {
        Mutation::PutJson { value, .. } => value,
        Mutation::DeleteJson { namespace, key }
        | Mutation::DeleteJsonIfPresent { namespace, key } => preconditions
            .iter()
            .find_map(|p| match p {
                Precondition::JsonExact {
                    namespace: ns,
                    key: k,
                    expected,
                } if ns == namespace && k == key => Some(expected),
                _ => None,
            })
            .ok_or_else(|| {
                Error::config(
                    stage,
                    "evidence owner delete requires an exact typed precondition",
                )
            })?,
        _ => return Err(Error::config(stage, "evidence owner closure requires JSON")),
    };
    bm_core::compact_runtime::json::from_value_ref(value)
        .map_err(|e| Error::config(stage, format!("invalid evidence owner document: {e}")))
}

/// Validates exact address bijection across `GovernedEvidenceDocument`,
/// `GovernedEvidenceSourceRef`, and `GovernedEvidenceSourceClaimManifest`, enforcing CAS
/// preconditions against `snap` so unconditional overwrites can never orphan old source refs
/// or bypass Soul evidence withdrawal.
pub(crate) fn validate_evidence_effect_address_closure_in_batch(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    batch: &mut WriteBatch,
) -> Result<()> {
    let stage = "memory_write_transaction_evidence_source_ref_closure_invalid";
    let mut actual_addresses = BTreeSet::new();
    let mut expected_addresses = BTreeSet::new();
    let mut owner_ids = BTreeSet::new();
    let mut absent_fences = Vec::new();

    for mutation in &batch.mutations {
        let (namespace, key) = match mutation {
            Mutation::PutJson { namespace, key, .. }
            | Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if matches!(
                    namespace.as_str(),
                    GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE
                        | GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE
                        | GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE
                ) =>
            {
                (namespace, key)
            }
            _ => continue,
        };
        if !actual_addresses.insert((namespace.clone(), key.clone())) {
            return Err(Error::config(
                stage,
                format!("duplicate evidence mutation effect address {namespace}/{key}"),
            ));
        }
        if namespace != GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE {
            continue;
        }

        let snap_before = snap.get_json(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, key)?;
        if let Some(existing_val) = &snap_before {
            let has_exact = batch.preconditions.iter().any(|p| {
                matches!(
                    p,
                    Precondition::JsonExact {
                        namespace: ns,
                        key: k,
                        expected,
                    } if ns == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE
                        && k == key
                        && expected == existing_val
                )
            });
            if !has_exact {
                return Err(Error::config(
                    stage,
                    "existing evidence owner mutation requires a matching JsonExact precondition",
                ));
            }
        } else {
            absent_fences.push(Precondition::JsonAbsent {
                namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
                key: key.clone(),
            });
        }

        let doc = evidence_owner_document_for_mutation(mutation, &batch.preconditions)?;
        validate_governed_evidence_document(&doc)
            .map_err(|e| Error::config(stage, format!("invalid evidence owner mutation: {e:?}")))?;
        if doc.memory_space_id != scope.memory_space_id
            || doc.mounted_subject_id != scope.subject_id
        {
            return Err(Error::config(
                stage,
                "evidence owner mutation scope does not match transaction scope",
            ));
        }
        if key != &doc.physical_key || !owner_ids.insert(doc.document_id.clone()) {
            return Err(Error::config(
                stage,
                "evidence owner mutation address or logical identity is not exact",
            ));
        }

        let owner_key =
            scoped_governed_evidence_document_key(&scope.memory_space_id, &doc.document_id)?;
        expected_addresses.insert((GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(), owner_key));
        let source_ref_key = governed_evidence_source_ref_from_document(&doc)?.physical_key;
        expected_addresses.insert((
            GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
            source_ref_key,
        ));
        if matches!(mutation, Mutation::PutJson { .. }) {
            let owner_ref = GovernedMemoryOwnerRef::new(
                GovernedMemoryOwnerPlane::EvidenceDocument,
                doc.document_id.clone(),
            );
            if let Some(before_doc) = evidence_owner_before_document_for_scope(
                &doc.physical_key,
                &scope.memory_space_id,
                &scope.subject_id,
                &owner_ref,
                &batch.preconditions,
            )? {
                let before_source_ref_key =
                    governed_evidence_source_ref_from_document(&before_doc)?.physical_key;
                expected_addresses.insert((
                    GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                    before_source_ref_key,
                ));
            }
        }
    }

    if !absent_fences.is_empty() {
        merge_json_preconditions(&mut batch.preconditions, absent_fences)?;
    }

    if !owner_ids.is_empty() {
        expected_addresses.insert((
            GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
            governed_evidence_source_claim_manifest_key(&scope.memory_space_id, &scope.subject_id)?,
        ));
    }

    if actual_addresses == expected_addresses {
        if !actual_addresses.is_empty() {
            let mut claim_fences = Vec::new();
            for (ns, k) in &actual_addresses {
                if ns == GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE
                    || ns == GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE
                {
                    claim_fences.push(match snap.get_json(ns, k)? {
                        Some(expected) => Precondition::JsonExact {
                            namespace: ns.clone(),
                            key: k.clone(),
                            expected,
                        },
                        None => Precondition::JsonAbsent {
                            namespace: ns.clone(),
                            key: k.clone(),
                        },
                    });
                }
            }
            if !claim_fences.is_empty() {
                merge_json_preconditions(&mut batch.preconditions, claim_fences)?;
            }
            validate_evidence_post_image_closure(snap, scope, batch)?;
        }
        return Ok(());
    }
    let missing: Vec<String> = expected_addresses
        .difference(&actual_addresses)
        .map(|(ns, k)| format!("{ns}/{k}"))
        .collect();
    let extra: Vec<String> = actual_addresses
        .difference(&expected_addresses)
        .map(|(ns, k)| format!("{ns}/{k}"))
        .collect();
    Err(Error::config(
        stage,
        format!(
            "evidence mutation effect address closure drift: missing [{}], extra [{}]",
            missing.join(","),
            extra.join(",")
        ),
    ))
}

fn validate_evidence_post_image_closure(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    batch: &WriteBatch,
) -> Result<()> {
    fn post_err(msg: impl std::fmt::Display) -> Error {
        Error::config(
            "memory_write_transaction_evidence_source_ref_post_image_invalid",
            msg.to_string(),
        )
    }
    for m in &batch.mutations {
        let Mutation::PutJson {
            namespace,
            key,
            value,
        } = m
        else {
            continue;
        };
        if namespace != GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE {
            continue;
        }
        let claim: GovernedEvidenceSourceRef =
            bm_core::compact_runtime::json::from_value_ref(value).map_err(post_err)?;
        if claim.memory_space_id != scope.memory_space_id
            || claim.mounted_subject_id != scope.subject_id
            || &claim.physical_key != key
        {
            return Err(post_err(
                "governed evidence source claim scope or key mismatch",
            ));
        }
    }
    let overlay_ns = |ns: &str| -> Result<BTreeMap<String, Value>> {
        let mut map: BTreeMap<String, Value> = snap.list_json_prefix(ns, "")?.into_iter().collect();
        for m in &batch.mutations {
            match m {
                Mutation::PutJson {
                    namespace,
                    key,
                    value,
                } if namespace == ns => {
                    map.insert(key.clone(), value.clone());
                }
                Mutation::DeleteJson { namespace, key }
                | Mutation::DeleteJsonIfPresent { namespace, key }
                    if namespace == ns =>
                {
                    map.remove(key);
                }
                _ => {}
            }
        }
        Ok(map)
    };
    let raw_owners = overlay_ns(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE)?;
    let raw_claims = overlay_ns(GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE)?;
    let raw_manifests = overlay_ns(GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE)?;

    let mut owners = BTreeMap::<String, GovernedEvidenceDocument>::new();
    for (k, v) in raw_owners {
        let doc: GovernedEvidenceDocument =
            bm_core::compact_runtime::json::from_value_ref(&v).map_err(post_err)?;
        if doc.memory_space_id == scope.memory_space_id
            && doc.mounted_subject_id == scope.subject_id
        {
            if k != doc.physical_key {
                return Err(post_err("governed evidence document key mismatch"));
            }
            owners.insert(k, doc);
        }
    }
    let mut claims = BTreeMap::<String, GovernedEvidenceSourceRef>::new();
    for (k, v) in raw_claims {
        let claim: GovernedEvidenceSourceRef =
            bm_core::compact_runtime::json::from_value_ref(&v).map_err(post_err)?;
        if claim.memory_space_id == scope.memory_space_id
            && claim.mounted_subject_id == scope.subject_id
        {
            if k != claim.physical_key {
                return Err(post_err("governed evidence source claim key mismatch"));
            }
            claims.insert(k, claim);
        }
    }
    let mut expected_bindings = Vec::with_capacity(owners.len());
    for doc in owners.values() {
        let expected_claim = governed_evidence_source_ref_from_document(doc).map_err(post_err)?;
        let Some(claim) = claims.get(&expected_claim.physical_key) else {
            return Err(post_err(
                "governed evidence document is missing its typed source claim",
            ));
        };
        validate_governed_evidence_source_ref(doc, claim)
            .map_err(|e| post_err(format!("{e:?}")))?;
        expected_bindings.push(
            GovernedEvidenceOwnerClaimBinding::from_document_claim(doc, claim).map_err(post_err)?,
        );
    }
    if claims.len() != expected_bindings.len() {
        return Err(post_err(
            "governed evidence post-image contains orphan source claims",
        ));
    }
    let manifest_key =
        governed_evidence_source_claim_manifest_key(&scope.memory_space_id, &scope.subject_id)
            .map_err(post_err)?;
    let Some(raw_manifest) = raw_manifests.get(&manifest_key) else {
        if expected_bindings.is_empty() {
            return Ok(());
        }
        return Err(post_err(
            "governed evidence scope is missing its source claim manifest",
        ));
    };
    let manifest: GovernedEvidenceSourceClaimManifest =
        bm_core::compact_runtime::json::from_value_ref(raw_manifest).map_err(post_err)?;
    manifest
        .validate_exact(
            &scope.memory_space_id,
            &scope.subject_id,
            expected_bindings,
            usize::MAX,
        )
        .map_err(post_err)
}

/// Validates that any `GovernedEvidenceDocument` mutation carries an exact bound
/// `RuntimeLifecycle` `AppendEvent`.
pub(crate) fn validate_evidence_lifecycle_closure_in_batch(
    operation_name: &str,
    transaction_id: &str,
    batch: &WriteBatch,
) -> Result<()> {
    let owner_mutated = batch.mutations.iter().any(|m| {
        matches!(
            m,
            Mutation::PutJson { namespace, .. }
                | Mutation::DeleteJson { namespace, .. }
                | Mutation::DeleteJsonIfPresent { namespace, .. }
                if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE
        )
    });
    if !owner_mutated {
        return Ok(());
    }

    let lifecycle_events: Vec<&MemoryStoreEvent> = batch
        .mutations
        .iter()
        .filter_map(|m| match m {
            Mutation::AppendEvent(ev)
                if ev.kind == MemoryStoreEventKind::RuntimeLifecycle
                    && ev.plane == "runtime_lifecycle" =>
            {
                Some(ev)
            }
            _ => None,
        })
        .collect();
    let [event] = lifecycle_events.as_slice() else {
        return Err(Error::config(
            "memory_write_transaction_evidence_lifecycle_closure_invalid",
            "evidence owner mutation requires exactly one lifecycle AppendEvent",
        ));
    };

    let expected_operation = RuntimeLifecycleOperation::Maintain.as_str();
    let expected_effect = RuntimeLifecycleEffect::RunMaintenance.as_str();
    let expected_trigger = RuntimeLifecycleTrigger::SdkCall.as_str();
    let exact_binding = event.kind == MemoryStoreEventKind::RuntimeLifecycle
        && event.kind_name == MemoryStoreEventKind::RuntimeLifecycle.as_str()
        && event.plane == "runtime_lifecycle"
        && event.record_key == expected_operation
        && event.scope == StoreEventScope::system(expected_operation)
        && event.payload.get("runtime_operation").map(String::as_str) == Some(expected_operation)
        && event.payload.get("operation").map(String::as_str) == Some(operation_name)
        && event.payload.get("transaction_id").map(String::as_str) == Some(transaction_id)
        && event.payload.get("effect").map(String::as_str) == Some(expected_effect)
        && event.payload.get("trigger").map(String::as_str) == Some(expected_trigger)
        && !event.event_id.trim().is_empty()
        && !event.content_hash.trim().is_empty();
    if exact_binding {
        Ok(())
    } else {
        Err(Error::config(
            "memory_write_transaction_evidence_lifecycle_closure_invalid",
            "evidence owner lifecycle AppendEvent is not exactly bound to the transaction",
        ))
    }
}

/// Verifies all 5 `Precondition` variants against a snapshot before closures/post-image checks run.
pub(crate) fn verify_preconditions_in_snapshot(
    snap: &dyn StorageSnapshot,
    preconditions: &[Precondition],
) -> Result<()> {
    const PRECONDITION_STAGE: &str = "memory_write_transaction_precondition_failed";
    for pre in preconditions {
        match pre {
            Precondition::JsonAbsent { namespace, key } => {
                if snap.get_json(namespace, key)?.is_some() {
                    return Err(Error::conflict(
                        PRECONDITION_STAGE,
                        format!(
                            "precondition failed: json key already exists ({namespace}, {key})"
                        ),
                    ));
                }
            }
            Precondition::JsonExact {
                namespace,
                key,
                expected,
            } => {
                if snap.get_json(namespace, key)?.as_ref() != Some(expected) {
                    return Err(Error::conflict(
                        PRECONDITION_STAGE,
                        format!("precondition failed: json value mismatch ({namespace}, {key})"),
                    ));
                }
            }
            Precondition::JsonPrefixCount {
                namespace,
                prefix,
                expected_count,
            } => {
                let actual = snap
                    .list_json_keys_prefix_window(
                        namespace,
                        prefix,
                        None,
                        expected_count.saturating_add(1),
                    )?
                    .len();
                if actual != *expected_count {
                    return Err(Error::conflict(
                        PRECONDITION_STAGE,
                        format!(
                            "precondition failed: json prefix count mismatch ({namespace}, {prefix})"
                        ),
                    ));
                }
            }
            Precondition::BlobAbsent { namespace, key } => {
                if snap.get_blob(namespace, key)?.is_some() {
                    return Err(Error::conflict(
                        PRECONDITION_STAGE,
                        format!(
                            "precondition failed: blob key already exists ({namespace}, {key})"
                        ),
                    ));
                }
            }
            Precondition::BlobExactSha256 {
                namespace,
                key,
                expected_sha256,
            } => {
                let actual = snap
                    .get_blob(namespace, key)?
                    .map(|bytes| crate::storage::backend::sha256_bytes(&bytes));
                if actual.as_ref() != Some(expected_sha256) {
                    return Err(Error::conflict(
                        PRECONDITION_STAGE,
                        format!("precondition failed: blob digest mismatch ({namespace}, {key})"),
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Enforces logical identity uniqueness for all surviving `LONG_TERM_GOVERNANCE_POLICY_NAMESPACE` entries.
pub(crate) fn validate_unique_governance_policies_in_batch(
    snap: &dyn StorageSnapshot,
    batch: &WriteBatch,
) -> Result<()> {
    let policy_mutated = batch.mutations.iter().any(|m| match m {
        Mutation::PutJson { namespace, .. }
        | Mutation::DeleteJson { namespace, .. }
        | Mutation::DeleteJsonIfPresent { namespace, .. } => {
            namespace == LONG_TERM_GOVERNANCE_POLICY_NAMESPACE
        }
        _ => false,
    });
    if !policy_mutated {
        return Ok(());
    }
    let mut after: BTreeMap<String, Value> = snap
        .list_json_prefix(LONG_TERM_GOVERNANCE_POLICY_NAMESPACE, "")?
        .into_iter()
        .collect();
    for mutation in &batch.mutations {
        match mutation {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == LONG_TERM_GOVERNANCE_POLICY_NAMESPACE => {
                after.insert(key.clone(), value.clone());
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if namespace == LONG_TERM_GOVERNANCE_POLICY_NAMESPACE =>
            {
                after.remove(key);
            }
            _ => {}
        }
    }
    let mut identities = BTreeSet::new();
    for value in after.values() {
        let policy: MemoryLongTermGovernancePolicy =
            bm_core::compact_runtime::json::from_value_ref(value)
                .map_err(|error| Error::config("long_term_policy_closure", error.to_string()))?;
        let identity = bm_core::compact_runtime::json::to_string(&(
            &policy.memory_space_id,
            &policy.kind,
            &policy.selector,
            &policy.duration,
            &policy.expires_at,
        ))
        .map_err(|error| Error::config("long_term_policy_closure", error.to_string()))?;
        if !identities.insert(identity) {
            return Err(Error::storage(
                "memory_write_transaction_commit_failed",
                Error::conflict(
                    "long_term_policy_duplicate",
                    "policy logical identity is already present",
                ),
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_caller_method_transaction_authority(
    mutations: &[Mutation],
    has_idempotency: bool,
) -> Result<()> {
    use crate::runtime::procedural_store::{
        AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
        AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
    };

    if has_idempotency {
        return Ok(());
    }
    let touches_method = mutations.iter().any(|m| match m {
        Mutation::PutJson { namespace, .. }
        | Mutation::DeleteJson { namespace, .. }
        | Mutation::DeleteJsonIfPresent { namespace, .. } => matches!(
            namespace.as_str(),
            AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE
                | AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE
                | AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE
        ),
        _ => false,
    });
    if touches_method {
        return Err(Error::config(
            "method_transaction_authority",
            "method owners require their exact governed transaction closure",
        ));
    }
    Ok(())
}

pub(crate) fn validate_explicit_long_term_control_authorization(
    snap: &dyn StorageSnapshot,
    batch: &WriteBatch,
    authorizer: Option<&super::extended_validators::LongTermControlRevisionAuthorizer>,
) -> Result<()> {
    use bm_core::memory::{
        long_term_version_material_key, scoped_long_term_control_storage_key,
        LongTermControlOperation, LongTermMemoryControlRevision, LongTermMemoryCorrectionLifecycle,
        LongTermMemoryVersionMaterial, LongTermTransitionBasis,
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
    };
    const CONF_STAGE: &str = "memory_write_transaction_confirmation_evidence_invalid";
    let is_authorized = |rev: &LongTermMemoryControlRevision| {
        !matches!(rev.basis, LongTermTransitionBasis::ExplicitControl)
            || authorizer.is_some_and(|auth| auth.authorizes(rev))
    };
    let mut batch_revs: BTreeMap<String, LongTermMemoryControlRevision> = BTreeMap::new();
    for m in &batch.mutations {
        let Mutation::PutJson {
            namespace,
            key,
            value,
        } = m
        else {
            continue;
        };
        if namespace != LONG_TERM_CONTROL_REVISION_NAMESPACE {
            continue;
        }
        let rev: LongTermMemoryControlRevision =
            bm_core::compact_runtime::json::from_value_ref(value)
                .map_err(|e| Error::config("long_term_control_authority", e.to_string()))?;
        rev.validate_contract()?;
        if snap.get_json(namespace, key)?.as_ref() != Some(value) && !is_authorized(&rev) {
            return Err(Error::config_code(
                "long_term_control_authority",
                "explicit_long_term_control_authority_required",
            ));
        }
        batch_revs.insert(key.clone(), rev);
    }
    let mat_ns = crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE;
    for m in &batch.mutations {
        let Mutation::PutJson {
            namespace,
            key,
            value,
        } = m
        else {
            continue;
        };
        if namespace != mat_ns || snap.get_json(namespace, key)?.as_ref() == Some(value) {
            continue;
        }
        let mat: LongTermMemoryVersionMaterial =
            bm_core::compact_runtime::json::from_value_ref(value)
                .map_err(|e| Error::config(CONF_STAGE, e.to_string()))?;
        if !mat.validate_contract().accepted {
            return Err(Error::config_code(
                CONF_STAGE,
                "invalid_long_term_version_material",
            ));
        }
        let expected_key = long_term_version_material_key(
            &mat.memory_space_id,
            &mat.factual_owner_id,
            &mat.owner_ref,
            mat.owner_revision,
        )
        .map_err(|e| Error::config(CONF_STAGE, e.to_string()))?;
        if key != &expected_key {
            return Err(Error::config_code(
                CONF_STAGE,
                "long_term_version_material_key_mismatch",
            ));
        }
        if let Some(conf) = mat.governed_content.confirmation_evidence.as_ref() {
            conf.validate_contract()
                .map_err(|e| Error::config(CONF_STAGE, e.to_string()))?;
            if mat.governed_content.correction_evidence.as_ref() != Some(&conf.correction) {
                return Err(Error::config_code(
                    CONF_STAGE,
                    "forged_confirmation_evidence_requires_control_revision",
                ));
            }
        }
        let Some(corr) = mat.governed_content.correction_evidence.as_ref() else {
            continue;
        };
        corr.validate_contract()
            .map_err(|e| Error::config(CONF_STAGE, e.to_string()))?;
        let rev_key = scoped_long_term_control_storage_key(
            &mat.memory_space_id,
            LONG_TERM_CONTROL_REVISION_NAMESPACE,
            &corr.control_revision_id,
        )
        .map_err(|e| Error::config(CONF_STAGE, e.to_string()))?;
        let matches_successor = |rev: &LongTermMemoryControlRevision| {
            rev.memory_space_id == mat.memory_space_id
                && rev.factual_owner_id == mat.factual_owner_id
                && rev.transition.successor.as_ref().is_some_and(|s| {
                    s.owner_ref == mat.owner_ref && s.owner_revision == mat.owner_revision
                })
                && rev.successor_material_digest.as_deref() == Some(mat.content_digest.as_str())
                && is_authorized(rev)
        };
        let newly_corrected = batch_revs.get(&rev_key).is_some_and(|rev| {
            matches_successor(rev)
                && rev.operation == LongTermControlOperation::Correct
                && corr.memory_space_id == rev.memory_space_id
                && rev.actor_subject_id.as_deref() == Some(corr.actor_subject_id.as_str())
                && corr.predecessor == rev.transition.predecessor
                && corr.successor.owner_ref == mat.owner_ref
                && corr.successor.owner_revision == mat.owner_revision
                && corr.lifecycle == LongTermMemoryCorrectionLifecycle::Correct
                && corr.corrected_at == rev.created_at
                && corr.control_revision_id == rev.revision_id
        });
        let mut inherited = false;
        if !newly_corrected {
            for rev in batch_revs.values().filter(|r| matches_successor(r)) {
                let pred_key = long_term_version_material_key(
                    &mat.memory_space_id,
                    &mat.factual_owner_id,
                    &rev.transition.predecessor.owner_ref,
                    rev.transition.predecessor.owner_revision,
                )
                .map_err(|e| Error::config(CONF_STAGE, e.to_string()))?;
                if let Some(raw_pred) = snap.get_json(mat_ns, &pred_key)? {
                    if let Ok(pred) = bm_core::compact_runtime::json::from_value::<
                        LongTermMemoryVersionMaterial,
                    >(raw_pred)
                    {
                        if pred.governed_content.content == mat.governed_content.content
                            && pred.governed_content.correction_evidence.as_ref() == Some(corr)
                            && pred.governed_content.confirmation_evidence
                                == mat.governed_content.confirmation_evidence
                        {
                            inherited = true;
                            break;
                        }
                    }
                }
            }
        }
        if !newly_corrected && !inherited {
            return Err(Error::config_code(
                CONF_STAGE,
                "forged_confirmation_evidence_requires_control_revision",
            ));
        }
    }
    Ok(())
}
