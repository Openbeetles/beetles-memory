//! Incremental O(changed_owners) `GovernedEvidenceDocument` post-image closure validator.
//!
//! Validates only the current scope's `GovernedEvidenceSourceClaimManifest` and the exact
//! owners/claims mutated in `batch`, avoiding full-namespace scans or reading untouched 256 KB
//! sibling documents.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{
    governed_evidence_source_ref_from_document, scoped_governed_evidence_document_key,
    validate_governed_evidence_document, validate_governed_evidence_source_ref,
    EvidenceDocumentScope, GovernedEvidenceDocument, GovernedEvidenceSourceRef,
    GovernedMemoryOwnerPlane,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::recall_store::manifests::{
    governed_evidence_source_claim_manifest_key, GovernedEvidenceOwnerClaimBinding,
    GovernedEvidenceSourceClaimManifest, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
    GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE, GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::types::{Mutation, Precondition, StoreEventScope, WriteBatch};

const POST_IMAGE_STAGE: &str = "memory_write_transaction_evidence_source_ref_post_image_invalid";

fn post_err(msg: impl std::fmt::Display) -> Error {
    Error::config(POST_IMAGE_STAGE, msg.to_string())
}

fn decode_doc<T: serde::de::DeserializeOwned>(value: &Value) -> Result<T> {
    bm_core::compact_runtime::json::from_value_ref(value).map_err(post_err)
}

fn verify_owner_doc_scope(
    doc: &GovernedEvidenceDocument,
    key: &str,
    scope: &StoreEventScope,
) -> Result<()> {
    validate_governed_evidence_document(doc).map_err(|e| post_err(format!("{e:?}")))?;
    if doc.memory_space_id != scope.memory_space_id
        || doc.mounted_subject_id != scope.subject_id
        || doc.physical_key != key
    {
        return Err(post_err("governed evidence document scope or key mismatch"));
    }
    Ok(())
}

fn verify_claim_scope(
    claim: &GovernedEvidenceSourceRef,
    key: &str,
    scope: &StoreEventScope,
) -> Result<String> {
    if claim.memory_space_id != scope.memory_space_id
        || claim.mounted_subject_id != scope.subject_id
        || claim.physical_key != key
        || claim.owner_ref.owner_plane != GovernedMemoryOwnerPlane::EvidenceDocument
    {
        return Err(post_err(
            "governed evidence source claim scope or key mismatch",
        ));
    }
    scoped_governed_evidence_document_key(&scope.memory_space_id, &claim.owner_ref.owner_id)
        .map_err(post_err)
}

/// Validates governed evidence post-image closure incrementally without scanning untouched
/// documents in `GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE` or `GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE`.
pub(crate) fn validate_evidence_post_image_closure(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    batch: &mut WriteBatch,
    max_scope_entries: usize,
) -> Result<()> {
    let manifest_key =
        governed_evidence_source_claim_manifest_key(&scope.memory_space_id, &scope.subject_id)
            .map_err(post_err)?;

    let mut touched_owners: BTreeMap<String, Option<&Value>> = BTreeMap::new();
    let mut touched_claims: BTreeMap<String, Option<&Value>> = BTreeMap::new();
    let mut after_manifest_mutation: Option<Option<&Value>> = None;

    for m in &batch.mutations {
        match m {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } => match namespace.as_str() {
                GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE => {
                    touched_owners.insert(key.clone(), Some(value));
                }
                GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE => {
                    touched_claims.insert(key.clone(), Some(value));
                }
                GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE if key == &manifest_key => {
                    after_manifest_mutation = Some(Some(value));
                }
                _ => {}
            },
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key } => match namespace.as_str() {
                GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE => {
                    touched_owners.insert(key.clone(), None);
                }
                GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE => {
                    touched_claims.insert(key.clone(), None);
                }
                GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE if key == &manifest_key => {
                    after_manifest_mutation = Some(None);
                }
                _ => {}
            },
            _ => {}
        }
    }

    let before_manifest_raw = snap.get_json(
        GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
        &manifest_key,
    )?;
    let prior_bindings: Option<BTreeMap<String, GovernedEvidenceOwnerClaimBinding>> =
        if let Some(raw) = &before_manifest_raw {
            let prior: GovernedEvidenceSourceClaimManifest = decode_doc(raw)?;
            prior
                .validate_exact(
                    &scope.memory_space_id,
                    &scope.subject_id,
                    prior.owner_claim_bindings.clone(),
                    max_scope_entries,
                )
                .map_err(post_err)?;
            Some(
                prior
                    .owner_claim_bindings
                    .into_iter()
                    .map(|b| (b.owner_physical_key.clone(), b))
                    .collect(),
            )
        } else {
            None
        };

    let mut expected_touched_bindings: BTreeMap<String, Option<GovernedEvidenceOwnerClaimBinding>> =
        BTreeMap::new();
    let mut after_live_claim_keys: BTreeSet<String> = BTreeSet::new();

    for (owner_key, after_val) in &touched_owners {
        let before_owner = snap
            .get_json(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, owner_key)?
            .map(|v| decode_doc::<GovernedEvidenceDocument>(&v))
            .transpose()?;
        let after_owner = after_val
            .map(decode_doc::<GovernedEvidenceDocument>)
            .transpose()?;

        if let Some(bo) = &before_owner {
            verify_owner_doc_scope(bo, owner_key, scope)?;
            if bo.scope == EvidenceDocumentScope::SubjectPrivate
                && after_owner
                    .as_ref()
                    .is_some_and(|ao| ao.owner_incarnation != bo.owner_incarnation)
            {
                return Err(post_err(
                    "private evidence cannot transfer to another subject incarnation",
                ));
            }
            let old_claim_expected =
                governed_evidence_source_ref_from_document(bo).map_err(post_err)?;
            let old_claim_raw = snap
                .get_json(
                    GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
                    &old_claim_expected.physical_key,
                )?
                .ok_or_else(|| post_err("existing evidence owner lacks before source claim"))?;
            let old_claim: GovernedEvidenceSourceRef = decode_doc(&old_claim_raw)?;
            validate_governed_evidence_source_ref(bo, &old_claim)
                .map_err(|e| post_err(format!("{e:?}")))?;

            let new_claim_key = after_owner
                .as_ref()
                .map(|ao| governed_evidence_source_ref_from_document(ao).map(|c| c.physical_key))
                .transpose()
                .map_err(post_err)?;
            if new_claim_key.as_deref() != Some(old_claim_expected.physical_key.as_str())
                && touched_claims.get(&old_claim_expected.physical_key) != Some(&None)
            {
                return Err(post_err(
                    "replaced or deleted evidence owner left orphan prior source claim",
                ));
            }
        }

        if let Some(ao) = &after_owner {
            verify_owner_doc_scope(ao, owner_key, scope)?;
            let expected_claim =
                governed_evidence_source_ref_from_document(ao).map_err(post_err)?;
            let Some(Some(raw_claim)) = touched_claims.get(&expected_claim.physical_key) else {
                return Err(post_err(
                    "governed evidence document is missing its typed source claim",
                ));
            };
            let claim: GovernedEvidenceSourceRef = decode_doc(raw_claim)?;
            verify_claim_scope(&claim, &expected_claim.physical_key, scope)?;
            validate_governed_evidence_source_ref(ao, &claim)
                .map_err(|e| post_err(format!("{e:?}")))?;
            let binding = GovernedEvidenceOwnerClaimBinding::from_document_claim(ao, &claim)
                .map_err(post_err)?;
            after_live_claim_keys.insert(expected_claim.physical_key);
            expected_touched_bindings.insert(owner_key.clone(), Some(binding));
        } else {
            expected_touched_bindings.insert(owner_key.clone(), None);
        }
    }

    for (claim_key, after_val) in &touched_claims {
        let Some(raw_claim) = after_val else {
            continue;
        };
        let claim: GovernedEvidenceSourceRef = decode_doc(raw_claim)?;
        let owner_key = verify_claim_scope(&claim, claim_key, scope)?;
        if !after_live_claim_keys.contains(claim_key) {
            // Check whether an untouched owner actually owns this claim; otherwise orphan.
            if touched_owners.contains_key(&owner_key) {
                return Err(post_err(
                    "governed evidence post-image contains orphan source claims",
                ));
            }
            let raw_owner = snap
                .get_json(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, &owner_key)?
                .ok_or_else(|| {
                    post_err("governed evidence post-image contains orphan source claims")
                })?;
            let owner: GovernedEvidenceDocument = decode_doc(&raw_owner)?;
            verify_owner_doc_scope(&owner, &owner_key, scope)?;
            validate_governed_evidence_source_ref(&owner, &claim)
                .map_err(|e| post_err(format!("{e:?}")))?;
        }
    }

    let after_manifest_val: Option<&Value> = match after_manifest_mutation {
        Some(v) => v,
        None => before_manifest_raw.as_ref(),
    };
    let Some(raw_manifest) = after_manifest_val else {
        let has_live_touched = expected_touched_bindings.values().any(Option::is_some);
        let has_remaining_prior = prior_bindings.as_ref().is_some_and(|prior| {
            prior
                .keys()
                .any(|k| expected_touched_bindings.get(k) != Some(&None))
        });
        if !has_live_touched && !has_remaining_prior {
            return Ok(());
        }
        return Err(post_err(
            "governed evidence scope is missing its source claim manifest",
        ));
    };

    let manifest: GovernedEvidenceSourceClaimManifest = decode_doc(raw_manifest)?;
    manifest
        .validate_exact(
            &scope.memory_space_id,
            &scope.subject_id,
            manifest.owner_claim_bindings.clone(),
            max_scope_entries,
        )
        .map_err(post_err)?;

    let mut seen_owner_keys = BTreeSet::new();
    let mut fallback_fences = Vec::new();
    for binding in &manifest.owner_claim_bindings {
        seen_owner_keys.insert(binding.owner_physical_key.as_str());
        if let Some(expected_opt) = expected_touched_bindings.get(&binding.owner_physical_key) {
            if expected_opt.as_ref() != Some(binding) {
                return Err(post_err(
                    "manifest evidence binding differs from committed owner claim",
                ));
            }
            continue;
        }
        let unchanged_from_prior = prior_bindings
            .as_ref()
            .is_some_and(|prior| prior.get(&binding.owner_physical_key) == Some(binding));
        if unchanged_from_prior && !touched_claims.contains_key(&binding.claim_physical_key) {
            continue;
        }
        // Unchanged-in-batch owner whose binding changed or lacked prior manifest: point-verify.
        let raw_owner = snap
            .get_json(
                GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                &binding.owner_physical_key,
            )?
            .ok_or_else(|| post_err("manifest evidence owner is missing"))?;
        fallback_fences.push(Precondition::JsonExact {
            namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
            key: binding.owner_physical_key.clone(),
            expected: raw_owner.clone(),
        });
        let owner: GovernedEvidenceDocument = decode_doc(&raw_owner)?;
        verify_owner_doc_scope(&owner, &binding.owner_physical_key, scope)?;
        let raw_claim = match touched_claims.get(&binding.claim_physical_key) {
            Some(Some(v)) => (*v).clone(),
            Some(None) => return Err(post_err("manifest evidence source claim is missing")),
            None => {
                let claim_val = snap
                    .get_json(
                        GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
                        &binding.claim_physical_key,
                    )?
                    .ok_or_else(|| post_err("manifest evidence source claim is missing"))?;
                fallback_fences.push(Precondition::JsonExact {
                    namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                    key: binding.claim_physical_key.clone(),
                    expected: claim_val.clone(),
                });
                claim_val
            }
        };
        let claim: GovernedEvidenceSourceRef = decode_doc(&raw_claim)?;
        verify_claim_scope(&claim, &binding.claim_physical_key, scope)?;
        validate_governed_evidence_source_ref(&owner, &claim)
            .map_err(|e| post_err(format!("{e:?}")))?;
        let actual = GovernedEvidenceOwnerClaimBinding::from_document_claim(&owner, &claim)
            .map_err(post_err)?;
        if &actual != binding {
            return Err(post_err(
                "manifest evidence binding differs from committed owner claim",
            ));
        }
    }

    for (owner_key, expected_opt) in &expected_touched_bindings {
        if expected_opt.is_some() && !seen_owner_keys.contains(owner_key.as_str()) {
            return Err(post_err(
                "committed evidence owner is missing from source claim manifest",
            ));
        }
    }

    if let Some(prior) = &prior_bindings {
        for (old_owner_key, old_binding) in prior {
            if seen_owner_keys.contains(old_owner_key.as_str()) {
                continue;
            }
            if touched_owners.get(old_owner_key) != Some(&None)
                || touched_claims.get(&old_binding.claim_physical_key) != Some(&None)
            {
                return Err(post_err("removed_manifest_binding_orphaned_owner_or_claim"));
            }
        }
    }
    if !fallback_fences.is_empty() {
        crate::runtime::soul_store::withdrawal::merge_json_preconditions(
            &mut batch.preconditions,
            fallback_fences,
        )?;
    }
    Ok(())
}
