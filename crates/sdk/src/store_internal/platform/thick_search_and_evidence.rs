#![allow(dead_code, unused_imports)]
use bm_core::compact_runtime::CompactSortExt;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::*;

pub(super) const TRANSCRIPT_OPEN_CLOSURE_NAMESPACES: &[&str] = &[
    "conversation_transcript",
    CONVERSATION_RECALL_MANIFEST_NAMESPACE,
    TRANSCRIPT_CATALOG_STATE_NAMESPACE,
    TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
    crate::store_internal::message_index::NAMESPACE,
    TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
];

impl StorePlatform {
    pub(crate) fn read_governed_evidence_exact(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        request: StoreGovernedEvidenceExactReadRequest,
    ) -> Result<StoreGovernedEvidenceExactReadResult> {
        let stage = "governed_evidence_exact_read_admission";
        runtime_budget.validate_for_admission(current_unix_secs())?;
        let active_report = crate::RuntimeBudgetLease::active_report(
            &self.runtime_budget_authority,
        )
        .ok_or_else(|| {
            Error::config(
                stage,
                "exact evidence read requires an active request-scoped runtime budget lease",
            )
        })?;
        if active_report.report_id != runtime_budget.report_id {
            return Err(Error::config(
                stage,
                "exact evidence read budget identity differs from the active request lease",
            ));
        }
        let capacity = StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget);
        let mut session = self.engine.open_immutable_read_session(capacity)?;
        read_governed_evidence_exact_in_session(session.as_mut(), &request)
    }
}

pub(super) fn validate_evidence_source_ref_post_image(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    max_scope_entries: usize,
) -> Result<()> {
    let stage = "memory_write_transaction_evidence_source_ref_post_image_invalid";
    let mut owner_keys = BTreeSet::new();
    let mut source_ref_keys = BTreeSet::new();
    let mut manifest_touched = false;
    for mutation in &batch.mutations {
        match mutation {
            StoreMutation::PutJson { namespace, key, .. }
            | StoreMutation::DeleteJson { namespace, key, .. }
                if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE =>
            {
                owner_keys.insert(key.clone());
            }
            StoreMutation::PutJson { namespace, key, .. }
            | StoreMutation::DeleteJson { namespace, key, .. }
                if namespace == GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE =>
            {
                source_ref_keys.insert(key.clone());
            }
            StoreMutation::PutJson { namespace, .. }
            | StoreMutation::DeleteJson { namespace, .. }
                if namespace == GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE =>
            {
                manifest_touched = true;
            }
            _ => {}
        }
    }
    if owner_keys.is_empty() && source_ref_keys.is_empty() && !manifest_touched {
        return Ok(());
    }

    for source_ref_key in &source_ref_keys {
        let source_ref_address = (
            GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
            source_ref_key.clone(),
        );
        for image in [before, after] {
            let Some(source_ref) = decode_optional_governed_doc::<GovernedEvidenceSourceRef>(
                image.json.get(&source_ref_address),
                stage,
            )?
            else {
                continue;
            };
            owner_keys.insert(validate_evidence_source_ref_image(
                &source_ref,
                source_ref_key,
                batch,
                image,
                stage,
            )?);
        }
    }

    for owner_key in owner_keys {
        let owner_address = (GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(), owner_key);
        let before_owner = decode_optional_governed_doc::<GovernedEvidenceDocument>(
            before.json.get(&owner_address),
            stage,
        )?;
        let after_owner = decode_optional_governed_doc::<GovernedEvidenceDocument>(
            after.json.get(&owner_address),
            stage,
        )?;

        if let Some(before_owner) = before_owner.as_ref() {
            validate_evidence_owner_source_ref_image(
                before_owner,
                &owner_address.1,
                batch,
                before,
                stage,
            )?;
        }
        if let Some(after_owner) = after_owner.as_ref() {
            validate_evidence_owner_source_ref_image(
                after_owner,
                &owner_address.1,
                batch,
                after,
                stage,
            )?;
        }
    }
    validate_evidence_source_claim_manifest_image(before, batch, false, max_scope_entries, stage)?;
    validate_evidence_source_claim_manifest_image(after, batch, true, max_scope_entries, stage)?;
    Ok(())
}

fn validate_evidence_source_claim_manifest_image(
    image: &BackendTransactionState,
    batch: &StoreMutationBatch,
    required: bool,
    max_scope_entries: usize,
    stage: &'static str,
) -> Result<()> {
    let manifest_key = governed_evidence_source_claim_manifest_key(
        &batch.scope.memory_space_id,
        &batch.scope.subject_id,
    )?;
    let manifest = decode_optional_governed_doc::<GovernedEvidenceSourceClaimManifest>(
        image.json.get(&(
            GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
            manifest_key,
        )),
        stage,
    )?;
    let Some(manifest) = manifest else {
        return if required {
            Err(Error::config(
                stage,
                "evidence source claim scope manifest is missing",
            ))
        } else {
            Ok(())
        };
    };
    manifest.validate_exact(
        &batch.scope.memory_space_id,
        &batch.scope.subject_id,
        manifest.owner_claim_bindings.clone(),
        max_scope_entries,
    )?;
    for owner_key in &manifest.owner_keys {
        let owner = decode_optional_governed_doc::<GovernedEvidenceDocument>(
            image.json.get(&(
                GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
                owner_key.clone(),
            )),
            stage,
        )?
        .ok_or_else(|| Error::config(stage, "manifest evidence owner is missing"))?;
        validate_evidence_owner_source_ref_image(&owner, owner_key, batch, image, stage)?;
    }
    for claim_key in &manifest.claim_keys {
        let claim = decode_optional_governed_doc::<GovernedEvidenceSourceRef>(
            image.json.get(&(
                GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                claim_key.clone(),
            )),
            stage,
        )?
        .ok_or_else(|| Error::config(stage, "manifest evidence source claim is missing"))?;
        validate_evidence_source_ref_image(&claim, claim_key, batch, image, stage)?;
    }
    Ok(())
}

fn evidence_source_ref_owner_key(
    source_ref: &GovernedEvidenceSourceRef,
    source_ref_key: &str,
    batch: &StoreMutationBatch,
    stage: &'static str,
) -> Result<String> {
    if source_ref.physical_key != source_ref_key
        || source_ref.memory_space_id != batch.scope.memory_space_id
        || source_ref.mounted_subject_id != batch.scope.subject_id
        || source_ref.owner_ref.owner_plane != GovernedMemoryOwnerPlane::EvidenceDocument
    {
        return Err(Error::config(
            stage,
            "touched evidence source claim does not match canonical typed owner scope",
        ));
    }
    scoped_governed_evidence_document_key(
        &source_ref.memory_space_id,
        &source_ref.owner_ref.owner_id,
    )
    .map_err(|error| Error::config(stage, format!("evidence source claim owner key: {error:?}")))
}

fn validate_evidence_source_ref_image(
    source_ref: &GovernedEvidenceSourceRef,
    source_ref_key: &str,
    batch: &StoreMutationBatch,
    image: &BackendTransactionState,
    stage: &'static str,
) -> Result<String> {
    let owner_key = evidence_source_ref_owner_key(source_ref, source_ref_key, batch, stage)?;
    let owner_address = (
        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
        owner_key.clone(),
    );
    let owner = decode_optional_governed_doc::<GovernedEvidenceDocument>(
        image.json.get(&owner_address),
        stage,
    )?
    .ok_or_else(|| Error::config(stage, "evidence source claim image owner is missing"))?;
    validate_evidence_owner_source_ref_image(&owner, &owner_key, batch, image, stage)?;
    validate_governed_evidence_source_ref(&owner, source_ref)
        .map_err(|error| Error::config(stage, format!("{error:?}")))?;
    Ok(owner_key)
}

fn validate_evidence_owner_source_ref_image(
    owner: &GovernedEvidenceDocument,
    owner_key: &str,
    batch: &StoreMutationBatch,
    image: &BackendTransactionState,
    stage: &'static str,
) -> Result<()> {
    validate_governed_evidence_document(owner).map_err(|error| {
        Error::config(stage, format!("invalid evidence owner image: {error:?}"))
    })?;
    let owner_ref = GovernedMemoryOwnerRef::new(
        GovernedMemoryOwnerPlane::EvidenceDocument,
        owner.document_id.clone(),
    );
    let expected_owner_key =
        scoped_governed_evidence_document_key(&owner.memory_space_id, &owner_ref.owner_id)
            .map_err(|error| Error::config(stage, format!("evidence owner key: {error:?}")))?;
    if owner.physical_key != owner_key
        || expected_owner_key != owner_key
        || owner.memory_space_id != batch.scope.memory_space_id
        || owner.mounted_subject_id != batch.scope.subject_id
    {
        return Err(Error::config(
            stage,
            "evidence owner image does not match canonical typed owner scope",
        ));
    }
    let expected_source_ref = governed_evidence_source_ref_from_document(owner)?;
    let source_ref_address = (
        GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
        expected_source_ref.physical_key.clone(),
    );
    let source_ref = decode_optional_governed_doc::<GovernedEvidenceSourceRef>(
        image.json.get(&source_ref_address),
        stage,
    )?
    .ok_or_else(|| {
        Error::config(
            stage,
            "evidence owner image is missing its typed source claim",
        )
    })?;
    if source_ref.owner_ref != owner_ref {
        return Err(Error::config(
            stage,
            "evidence source claim owner ref does not close back to its owner",
        ));
    }
    validate_governed_evidence_source_ref(owner, &source_ref)
        .map_err(|error| Error::config(stage, format!("{error:?}")))
}

pub(super) fn validate_snapshot_evidence_documents(
    json: &BTreeMap<(String, String), serde_json::Value>,
    capacity: StoreCapacityBudget,
) -> Result<()> {
    let mut evidence_documents = BTreeMap::new();
    let mut evidence_source_claims = BTreeMap::new();
    let mut evidence_claim_manifests = BTreeMap::new();
    for ((namespace, key), value) in json {
        if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE {
            let document = bm_core::compact_runtime::json::from_value::<GovernedEvidenceDocument>(
                value.clone(),
            )
            .map_err(|error| Error::config("store_snapshot_import", error.to_string()))?;
            validate_governed_evidence_document(&document)
                .map_err(|error| Error::config("store_snapshot_import", format!("{error:?}")))?;
            if document.physical_key != *key {
                return Err(Error::config(
                    "store_snapshot_import",
                    "evidence document snapshot key mismatch",
                ));
            }
            evidence_documents.insert(document.physical_key.clone(), document);
        } else if namespace == GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE {
            let source_claim = bm_core::compact_runtime::json::from_value::<
                GovernedEvidenceSourceRef,
            >(value.clone())
            .map_err(|error| Error::config("store_snapshot_import", error.to_string()))?;
            if source_claim.physical_key != *key {
                return Err(Error::config(
                    "store_snapshot_import",
                    "evidence source claim snapshot key mismatch",
                ));
            }
            evidence_source_claims.insert(source_claim.physical_key.clone(), source_claim);
        } else if namespace == GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE {
            let manifest = bm_core::compact_runtime::json::from_value::<
                GovernedEvidenceSourceClaimManifest,
            >(value.clone())
            .map_err(|error| Error::config("store_snapshot_import", error.to_string()))?;
            if manifest.physical_key != *key {
                return Err(Error::config(
                    "store_snapshot_import",
                    "evidence source claim manifest snapshot key mismatch",
                ));
            }
            evidence_claim_manifests.insert(
                (
                    manifest.memory_space_id.clone(),
                    manifest.mounted_subject_id.clone(),
                ),
                manifest,
            );
        }
    }
    for document in evidence_documents.values() {
        let expected_claim = governed_evidence_source_ref_from_document(document)
            .map_err(|error| Error::config("store_snapshot_import", error.to_string()))?;
        let Some(source_claim) = evidence_source_claims.get(&expected_claim.physical_key) else {
            return Err(Error::config(
                "store_snapshot_import",
                "evidence document snapshot is missing source claim",
            ));
        };
        validate_governed_evidence_source_ref(document, source_claim)
            .map_err(|error| Error::config("store_snapshot_import", format!("{error:?}")))?;
    }
    for source_claim in evidence_source_claims.values() {
        let owner_key = scoped_governed_evidence_document_key(
            &source_claim.memory_space_id,
            &source_claim.owner_ref.owner_id,
        )
        .map_err(|error| Error::config("store_snapshot_import", error.to_string()))?;
        let Some(document) = evidence_documents.get(&owner_key) else {
            return Err(Error::config(
                "store_snapshot_import",
                "evidence source claim snapshot owner is missing",
            ));
        };
        validate_governed_evidence_source_ref(document, source_claim)
            .map_err(|error| Error::config("store_snapshot_import", format!("{error:?}")))?;
    }
    let mut evidence_scopes = BTreeSet::new();
    evidence_scopes.extend(evidence_documents.values().map(|document| {
        (
            document.memory_space_id.clone(),
            document.mounted_subject_id.clone(),
        )
    }));
    evidence_scopes.extend(evidence_source_claims.values().map(|claim| {
        (
            claim.memory_space_id.clone(),
            claim.mounted_subject_id.clone(),
        )
    }));
    evidence_scopes.extend(evidence_claim_manifests.keys().cloned());
    for (memory_space_id, mounted_subject_id) in evidence_scopes {
        let manifest = evidence_claim_manifests
            .get(&(memory_space_id.clone(), mounted_subject_id.clone()))
            .ok_or_else(|| {
                Error::config(
                    "store_snapshot_import",
                    "evidence source claim scope manifest is missing",
                )
            })?;
        let bindings = evidence_documents
            .values()
            .filter(|document| {
                document.memory_space_id == memory_space_id
                    && document.mounted_subject_id == mounted_subject_id
            })
            .map(|document| {
                let expected = governed_evidence_source_ref_from_document(document)?;
                let claim = evidence_source_claims.get(&expected.physical_key).ok_or_else(|| {
                    Error::config(
                        "store_snapshot_import",
                        "manifest evidence owner is missing its exact claim",
                    )
                })?;
                crate::store_internal::schema::GovernedEvidenceOwnerClaimBinding::from_document_claim(
                    document,
                    claim,
                )
            })
            .collect::<Result<Vec<_>>>()?;
        manifest.validate_exact(
            &memory_space_id,
            &mounted_subject_id,
            bindings,
            capacity.kv_max_entries,
        )?;
    }
    Ok(())
}
