//! Plan-binding & privilege-boundary validation for Subject Soul & Relationship Source writes.

use bm_core::memory::{
    CoreRevisionLedger, MemoryMutationOperationIdentity, MemoryMutationOperationKind,
    MemoryMutationReceipt, RelationshipSourceConstitutionV1, RelationshipSourceControlReportV1,
    RelationshipSourceExpectedStateV1, RelationshipSourceScopeManifestV1, SelfAuthoredCore,
    SubjectSoulExpectedStateV1, SubjectSoulLifecycleHeadV1, SubjectSoulMutationOutcomeV1,
    SubjectSoulMutationReportV1, SubjectSoulOwnedDocumentV1, SubjectSoulRelationshipProjectionV1,
    SubjectSoulRevisionMaterialV1, SubjectSoulScopeManifestV1, SubjectSoulVerifiedSnapshotV1,
    MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::runtime::soul_store::keys::{
    relationship_source_revision_key, relationship_source_scope_key,
    subject_soul_relationship_projection_key, subject_soul_scope_key, validate_composite_result,
    SubjectSoulDurableOperationResultV1, RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE,
    RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE, RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE,
    SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE,
    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::soul_store::read::decode_value;
use crate::runtime::soul_store::SubjectSoulStoreFailure;
use crate::storage::schema::{
    is_relationship_protected_namespace, is_soul_protected_namespace,
    is_subject_authority_namespace,
};
use crate::storage::types::{Mutation, Precondition};

#[derive(Clone, Debug)]
pub(crate) struct SubjectSoulStorePostImage {
    pub(crate) head: SubjectSoulLifecycleHeadV1,
    pub(crate) manifest: SubjectSoulScopeManifestV1,
    pub(crate) current_material: Option<SubjectSoulRevisionMaterialV1>,
    pub(crate) current_core: Option<SelfAuthoredCore>,
    pub(crate) current_core_document: Option<SubjectSoulOwnedDocumentV1>,
    pub(crate) current_ledger: Option<CoreRevisionLedger>,
    pub(crate) current_ledger_document: Option<SubjectSoulOwnedDocumentV1>,
}

impl SubjectSoulStorePostImage {
    pub(crate) fn validate(&self) -> std::result::Result<(), SubjectSoulStoreFailure> {
        SubjectSoulVerifiedSnapshotV1 {
            head: self.head.clone(),
            manifest: self.manifest.clone(),
            current_material: self.current_material.clone(),
            current_core: self.current_core.clone(),
            current_core_document: self.current_core_document.clone(),
            current_revision_ledger: self.current_ledger.clone(),
            current_revision_ledger_document: self.current_ledger_document.clone(),
        }
        .validate_contract()
        .map_err(SubjectSoulStoreFailure::contract)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SubjectSoulStoreMutationOutcome {
    pub(crate) report: SubjectSoulMutationReportV1,
    pub(crate) receipt: MemoryMutationReceipt,
    pub(crate) learning_work_enqueued: bool,
}

impl SubjectSoulStoreMutationOutcome {
    pub(crate) const fn learning_work_enqueued(&self) -> bool {
        self.learning_work_enqueued
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RelationshipSourceStoreMutationOutcome {
    pub(crate) report: RelationshipSourceControlReportV1,
    pub(crate) receipt: MemoryMutationReceipt,
}

/// Rejects any caller-supplied additional/extra mutation targeting protected Soul, Relationship,
/// Subject Authority, or Receipt namespaces so elevated privilege cannot be abused.
pub(crate) fn reject_protected_additional_mutations(
    mutations: &[Mutation],
) -> std::result::Result<(), SubjectSoulStoreFailure> {
    for mutation in mutations {
        let ns = match mutation {
            Mutation::PutJson { namespace, .. }
            | Mutation::DeleteJson { namespace, .. }
            | Mutation::DeleteJsonIfPresent { namespace, .. } => namespace.as_str(),
            _ => continue,
        };
        if is_soul_protected_namespace(ns)
            || is_relationship_protected_namespace(ns)
            || is_subject_authority_namespace(ns)
            || ns == MEMORY_MUTATION_RECEIPT_NAMESPACE
        {
            return Err(SubjectSoulStoreFailure::repair(format!(
                "additional mutation may not target protected namespace {ns}"
            )));
        }
    }
    Ok(())
}

fn find_precondition<'a>(
    preconditions: &'a [Precondition],
    namespace: &str,
    key: &str,
) -> Option<&'a Precondition> {
    preconditions.iter().find(|p| match p {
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
    })
}

fn find_put_value<'a>(mutations: &'a [Mutation], namespace: &str, key: &str) -> Option<&'a Value> {
    mutations.iter().find_map(|m| match m {
        Mutation::PutJson {
            namespace: ns,
            key: k,
            value,
        } if ns == namespace && k == key => Some(value),
        _ => None,
    })
}

/// Validates owner binding, `expected_state` CAS preconditions, and `post_image` root `PutJson`
/// mutations for a `SubjectSoulStoreMutationPlan`.
pub(crate) fn validate_soul_plan_binding(
    identity: &MemoryMutationOperationIdentity,
    expected_state: &SubjectSoulExpectedStateV1,
    post_image: &SubjectSoulStorePostImage,
    preconditions: &[Precondition],
    mutations: &[Mutation],
) -> std::result::Result<(), SubjectSoulStoreFailure> {
    identity
        .validate_contract()
        .map_err(SubjectSoulStoreFailure::from_store)?;
    if identity.memory_space_id() != post_image.head.memory_space_id
        || identity.mounted_subject_id() != post_image.head.subject_id
    {
        return Err(SubjectSoulStoreFailure::repair(
            "Subject Soul operation identity differs from post-image owner",
        ));
    }
    let scope_key = subject_soul_scope_key(
        &post_image.head.memory_space_id,
        &post_image.head.subject_id,
        &post_image.head.soul_id,
    )
    .map_err(SubjectSoulStoreFailure::from_store)?;

    match expected_state {
        SubjectSoulExpectedStateV1::PristineAbsent { .. } => {
            if !matches!(
                find_precondition(
                    preconditions,
                    SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
                    &scope_key
                ),
                Some(Precondition::JsonAbsent { .. })
            ) || !matches!(
                find_precondition(
                    preconditions,
                    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
                    &scope_key
                ),
                Some(Precondition::JsonAbsent { .. })
            ) {
                return Err(SubjectSoulStoreFailure::repair(
                    "pristine Soul mutation requires JsonAbsent preconditions on head and manifest",
                ));
            }
        }
        SubjectSoulExpectedStateV1::Exact {
            generation,
            revision,
            lifecycle_state,
            head_digest,
            manifest_digest,
        } => {
            let Some(Precondition::JsonExact {
                expected: head_val, ..
            }) = find_precondition(
                preconditions,
                SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
                &scope_key,
            )
            else {
                return Err(SubjectSoulStoreFailure::repair(
                    "exact Soul mutation requires JsonExact precondition on prior head",
                ));
            };
            let Some(Precondition::JsonExact {
                expected: manifest_val,
                ..
            }) = find_precondition(
                preconditions,
                SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
                &scope_key,
            )
            else {
                return Err(SubjectSoulStoreFailure::repair(
                    "exact Soul mutation requires JsonExact precondition on prior manifest",
                ));
            };
            let prior_head: SubjectSoulLifecycleHeadV1 = decode_value(head_val)
                .map_err(|e| SubjectSoulStoreFailure::repair(format!("invalid prior head: {e}")))?;
            let prior_manifest: SubjectSoulScopeManifestV1 =
                decode_value(manifest_val).map_err(|e| {
                    SubjectSoulStoreFailure::repair(format!("invalid prior manifest: {e}"))
                })?;
            if prior_head.generation != *generation
                || prior_head.current_revision != *revision
                || prior_head.state != *lifecycle_state
                || prior_head.head_digest != *head_digest
                || prior_manifest.closure_digest != *manifest_digest
            {
                return Err(SubjectSoulStoreFailure::repair(
                    "prior Soul head/manifest preconditions disagree with expected_state",
                ));
            }
        }
    }

    let expected_head_val = bm_core::compact_runtime::json::to_value(&post_image.head)
        .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
    let expected_manifest_val = bm_core::compact_runtime::json::to_value(&post_image.manifest)
        .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
    if find_put_value(mutations, SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, &scope_key)
        != Some(&expected_head_val)
        || find_put_value(mutations, SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE, &scope_key)
            != Some(&expected_manifest_val)
    {
        return Err(SubjectSoulStoreFailure::repair(
            "Subject Soul batch mutations disagree with post-image head or manifest",
        ));
    }
    Ok(())
}

/// Validates owner/kind binding, `expected_state` CAS, `post_source`/`post_manifest` `PutJson`,
/// and any paired Soul projection refresh mutations for a `RelationshipSourceStoreMutationPlan`.
pub(crate) fn validate_relationship_plan_binding(
    identity: &MemoryMutationOperationIdentity,
    expected_state: &RelationshipSourceExpectedStateV1,
    post_source: &RelationshipSourceConstitutionV1,
    post_manifest: &RelationshipSourceScopeManifestV1,
    preconditions: &[Precondition],
    mutations: &[Mutation],
) -> std::result::Result<(), SubjectSoulStoreFailure> {
    identity
        .validate_contract()
        .map_err(SubjectSoulStoreFailure::from_store)?;
    if identity.operation_kind() != MemoryMutationOperationKind::RelationshipControl
        || identity.memory_space_id() != post_source.memory_space_id
        || identity.mounted_subject_id() != post_source.mounted_subject_id
    {
        return Err(SubjectSoulStoreFailure::repair(
            "relationship control identity differs from post source owner or kind",
        ));
    }
    let manifest_key =
        relationship_source_scope_key(&post_source.memory_space_id, &post_source.relationship_id)
            .map_err(SubjectSoulStoreFailure::from_store)?;
    let post_source_key = relationship_source_revision_key(
        &post_source.memory_space_id,
        &post_source.relationship_id,
        post_source.revision,
    )
    .map_err(SubjectSoulStoreFailure::from_store)?;

    // Unconditionally require `JsonAbsent` CAS on the new immutable relationship revision key.
    if !matches!(
        find_precondition(
            preconditions,
            RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE,
            &post_source_key
        ),
        Some(Precondition::JsonAbsent { .. })
    ) {
        return Err(SubjectSoulStoreFailure::repair(
            "relationship control requires JsonAbsent precondition on new revision key",
        ));
    }

    match expected_state {
        RelationshipSourceExpectedStateV1::PristineAbsent { .. } => {
            if post_source.revision != 1
                || !matches!(
                    find_precondition(
                        preconditions,
                        RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE,
                        &manifest_key
                    ),
                    Some(Precondition::JsonAbsent { .. })
                )
            {
                return Err(SubjectSoulStoreFailure::repair(
                    "pristine relationship create requires revision 1 and JsonAbsent on manifest",
                ));
            }
        }
        RelationshipSourceExpectedStateV1::Exact {
            revision,
            state,
            source_digest,
            manifest_digest,
        } => {
            if post_source.revision != revision.saturating_add(1) {
                return Err(SubjectSoulStoreFailure::repair(
                    "relationship update post_source.revision must equal prior revision + 1",
                ));
            }
            let prior_source_key = relationship_source_revision_key(
                &post_source.memory_space_id,
                &post_source.relationship_id,
                *revision,
            )
            .map_err(SubjectSoulStoreFailure::from_store)?;
            let Some(Precondition::JsonExact {
                expected: prior_src_val,
                ..
            }) = find_precondition(
                preconditions,
                RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE,
                &prior_source_key,
            )
            else {
                return Err(SubjectSoulStoreFailure::repair(
                    "exact relationship update requires JsonExact precondition on prior source",
                ));
            };
            let Some(Precondition::JsonExact {
                expected: prior_man_val,
                ..
            }) = find_precondition(
                preconditions,
                RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE,
                &manifest_key,
            )
            else {
                return Err(SubjectSoulStoreFailure::repair(
                    "exact relationship update requires JsonExact precondition on prior manifest",
                ));
            };
            let prior_src: RelationshipSourceConstitutionV1 =
                decode_value(prior_src_val).map_err(|e| {
                    SubjectSoulStoreFailure::repair(format!("invalid prior rel source: {e}"))
                })?;
            let prior_man: RelationshipSourceScopeManifestV1 = decode_value(prior_man_val)
                .map_err(|e| {
                    SubjectSoulStoreFailure::repair(format!("invalid prior rel manifest: {e}"))
                })?;
            if prior_src.revision != *revision
                || prior_src.state != *state
                || prior_src.content_digest != *source_digest
                || prior_man.closure_digest != *manifest_digest
            {
                return Err(SubjectSoulStoreFailure::repair(
                    "prior relationship preconditions disagree with expected_state",
                ));
            }
        }
    }

    // Reject stray mutations targeting unrelated keys in relationship root/result/receipt namespaces.
    for m in mutations {
        match m {
            Mutation::PutJson { namespace, key, .. }
            | Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key } => {
                if namespace == RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE
                    && key != &post_source_key
                {
                    return Err(SubjectSoulStoreFailure::repair(
                        "unexpected relationship constitution mutation key outside plan",
                    ));
                }
                if namespace == RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE && key != &manifest_key
                {
                    return Err(SubjectSoulStoreFailure::repair(
                        "unexpected relationship manifest mutation key outside plan",
                    ));
                }
                if namespace == RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE
                    || namespace == MEMORY_MUTATION_RECEIPT_NAMESPACE
                {
                    return Err(SubjectSoulStoreFailure::repair(format!(
                        "caller relationship batch may not mutate {namespace}"
                    )));
                }
            }
            _ => {}
        }
    }

    let expected_src_val = bm_core::compact_runtime::json::to_value(post_source)
        .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
    let expected_man_val = bm_core::compact_runtime::json::to_value(post_manifest)
        .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
    if find_put_value(
        mutations,
        RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE,
        &post_source_key,
    ) != Some(&expected_src_val)
        || find_put_value(
            mutations,
            RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE,
            &manifest_key,
        ) != Some(&expected_man_val)
    {
        return Err(SubjectSoulStoreFailure::repair(
            "relationship batch mutations disagree with post_source or post_manifest",
        ));
    }

    // If any Soul projection refresh mutations are bundled, verify single canonical Soul root pair,
    // full contract/digest validation, exact prior CAS, and exact manifest-entry binding.
    let has_soul_proj = mutations.iter().any(|m| {
        matches!(
            m,
            Mutation::PutJson { namespace, .. }
                | Mutation::DeleteJson { namespace, .. }
                | Mutation::DeleteJsonIfPresent { namespace, .. }
                if matches!(
                    namespace.as_str(),
                    SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE
                        | SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE
                        | SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE
                )
        )
    });
    if has_soul_proj {
        validate_bundled_soul_projection_refresh(post_source, preconditions, mutations)?;
    }
    Ok(())
}

fn validate_bundled_soul_projection_refresh(
    post_source: &RelationshipSourceConstitutionV1,
    preconditions: &[Precondition],
    mutations: &[Mutation],
) -> std::result::Result<(), SubjectSoulStoreFailure> {
    let mut soul_head: Option<(String, SubjectSoulLifecycleHeadV1)> = None;
    let mut soul_manifest: Option<(String, SubjectSoulScopeManifestV1)> = None;
    let mut upserted_projs: Vec<(String, SubjectSoulRelationshipProjectionV1)> = Vec::new();
    let mut deleted_projs: Vec<(String, SubjectSoulRelationshipProjectionV1)> = Vec::new();

    for m in mutations {
        match m {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE => {
                let post_head: SubjectSoulLifecycleHeadV1 = decode_value(value)
                    .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
                post_head
                    .validate_contract()
                    .map_err(SubjectSoulStoreFailure::contract)?;
                let expected_key = subject_soul_scope_key(
                    &post_head.memory_space_id,
                    &post_head.subject_id,
                    &post_head.soul_id,
                )
                .map_err(SubjectSoulStoreFailure::from_store)?;
                if post_head.memory_space_id != post_source.memory_space_id
                    || post_head.subject_id != post_source.mounted_subject_id
                    || expected_key != *key
                {
                    return Err(SubjectSoulStoreFailure::repair(
                        "relationship projection Soul head owner or canonical key mismatch",
                    ));
                }
                if soul_head.replace((key.clone(), post_head)).is_some() {
                    return Err(SubjectSoulStoreFailure::repair(
                        "relationship projection refresh may mutate at most one Soul head",
                    ));
                }
            }
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE => {
                let post_man: SubjectSoulScopeManifestV1 = decode_value(value)
                    .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
                post_man
                    .validate_contract()
                    .map_err(SubjectSoulStoreFailure::contract)?;
                if soul_manifest.replace((key.clone(), post_man)).is_some() {
                    return Err(SubjectSoulStoreFailure::repair(
                        "relationship projection refresh may mutate at most one Soul manifest",
                    ));
                }
            }
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE => {
                let proj: SubjectSoulRelationshipProjectionV1 = decode_value(value)
                    .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
                let expected_key = subject_soul_relationship_projection_key(
                    &proj.memory_space_id,
                    &proj.subject_id,
                    &proj.soul_id,
                    &proj.relationship_id,
                    proj.generation,
                )
                .map_err(SubjectSoulStoreFailure::from_store)?;
                if expected_key != *key
                    || proj.memory_space_id != post_source.memory_space_id
                    || proj.subject_id != post_source.mounted_subject_id
                    || proj.relationship_id != post_source.relationship_id
                    || proj.relationship_source_revision != post_source.revision
                    || proj.relationship_source_digest != post_source.content_digest
                {
                    return Err(SubjectSoulStoreFailure::repair(
                        "relationship projection PutJson key or post_source binding invalid",
                    ));
                }
                upserted_projs.push((key.clone(), proj));
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if namespace == SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE =>
            {
                let Some(Precondition::JsonExact { expected, .. }) =
                    find_precondition(preconditions, namespace, key)
                else {
                    return Err(SubjectSoulStoreFailure::repair(
                        "relationship projection delete requires JsonExact CAS",
                    ));
                };
                let prior: SubjectSoulRelationshipProjectionV1 = decode_value(expected)
                    .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
                let expected_key = subject_soul_relationship_projection_key(
                    &prior.memory_space_id,
                    &prior.subject_id,
                    &prior.soul_id,
                    &prior.relationship_id,
                    prior.generation,
                )
                .map_err(SubjectSoulStoreFailure::from_store)?;
                if expected_key != *key
                    || prior.memory_space_id != post_source.memory_space_id
                    || prior.subject_id != post_source.mounted_subject_id
                    || prior.relationship_id != post_source.relationship_id
                {
                    return Err(SubjectSoulStoreFailure::repair(
                        "relationship projection delete key or owner mismatch",
                    ));
                }
                deleted_projs.push((key.clone(), prior));
            }
            _ => {}
        }
    }
    let (Some((root_key, post_head)), Some((man_key, post_man))) = (soul_head, soul_manifest)
    else {
        return Err(SubjectSoulStoreFailure::repair(
            "relationship projection refresh requires exact Soul head and manifest PutJson",
        ));
    };
    if man_key != root_key
        || post_man.memory_space_id != post_head.memory_space_id
        || post_man.subject_id != post_head.subject_id
        || post_man.soul_id != post_head.soul_id
        || post_head.scope_manifest_digest != post_man.closure_digest
        || !matches!(
            find_precondition(
                preconditions,
                SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
                &root_key
            ),
            Some(Precondition::JsonExact { .. })
        )
        || !matches!(
            find_precondition(
                preconditions,
                SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
                &root_key
            ),
            Some(Precondition::JsonExact { .. })
        )
    {
        return Err(SubjectSoulStoreFailure::repair(
            "relationship projection refresh requires exact prior Soul root CAS and matching post head/manifest",
        ));
    }
    for (proj_key, proj) in &upserted_projs {
        if proj.soul_id != post_head.soul_id
            || proj.generation != post_head.generation
            || !post_man.entries.iter().any(|e| {
                e.namespace == SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE
                    && e.physical_key == *proj_key
                    && e.content_digest == proj.content_digest
            })
        {
            return Err(SubjectSoulStoreFailure::repair(
                "relationship projection upsert disagrees with post Soul head/manifest",
            ));
        }
    }
    for (del_key, prior) in &deleted_projs {
        if prior.soul_id != post_head.soul_id
            || prior.generation != post_head.generation
            || post_man.entries.iter().any(|e| {
                e.namespace == SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE
                    && e.physical_key == *del_key
            })
        {
            return Err(SubjectSoulStoreFailure::repair(
                "deleted relationship projection owner mismatch or still present in post Soul manifest",
            ));
        }
    }
    Ok(())
}

/// Enforces `receipt.validate_contract()`, `receipt.business_result_digest()`, and composite
/// owner-result binding prior to committing a `SubjectSoulStoreMutationPlan`.
pub(crate) fn validate_commit_soul_receipt(
    receipt: &MemoryMutationReceipt,
    durable_result: &SubjectSoulDurableOperationResultV1,
) -> std::result::Result<(), SubjectSoulStoreFailure> {
    receipt
        .validate_contract()
        .map_err(SubjectSoulStoreFailure::from_store)?;
    receipt
        .business_result_digest()
        .map_err(SubjectSoulStoreFailure::from_store)?;
    if matches!(
        receipt.identity.operation_kind(),
        MemoryMutationOperationKind::VisualMemoryWithdrawal
            | MemoryMutationOperationKind::RetiredSubjectResidueErase
    ) {
        validate_composite_result(receipt, Some(durable_result))
            .map_err(SubjectSoulStoreFailure::from_store)?;
    }
    Ok(())
}

/// Ensures `transaction_id` satisfies `MemoryMutationReceipt::validate_contract()` (`sha256:<64hex>`).
pub(crate) fn canonical_sha256_tx_id(raw: &str) -> String {
    if let Some(hex) = raw.strip_prefix("sha256:") {
        if crate::runtime::soul_store::keys::is_lower_hex_64(hex) {
            return raw.to_string();
        }
    }
    let mut h = Sha256::new();
    h.update(b"bm.soul.tx_id.v1:");
    h.update(raw.as_bytes());
    format!("sha256:{:x}", h.finalize())
}

pub(crate) fn canonical_effect_plan_digest(mutations: &[Mutation]) -> String {
    let mut h = Sha256::new();
    h.update(b"bm.soul.effect_plan.v1:");
    h.update((mutations.len() as u64).to_be_bytes());
    for mutation in mutations {
        match mutation {
            Mutation::PutJson { namespace, key, .. } => {
                h.update(b"P");
                h.update(namespace.as_bytes());
                h.update(b":");
                h.update(key.as_bytes());
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key } => {
                h.update(b"D");
                h.update(namespace.as_bytes());
                h.update(b":");
                h.update(key.as_bytes());
            }
            Mutation::PutBlob { namespace, key, .. } => {
                h.update(b"B");
                h.update(namespace.as_bytes());
                h.update(b":");
                h.update(key.as_bytes());
            }
            Mutation::DeleteBlob { namespace, key }
            | Mutation::DeleteBlobIfPresent { namespace, key } => {
                h.update(b"X");
                h.update(namespace.as_bytes());
                h.update(b":");
                h.update(key.as_bytes());
            }
            Mutation::AppendEvent(ev) => {
                h.update(b"E");
                h.update(ev.event_id.as_bytes());
            }
            Mutation::DeleteEventIfPresent { event_id } => {
                h.update(b"R");
                h.update(event_id.as_bytes());
            }
        }
    }
    format!("sha256:{:x}", h.finalize())
}

pub(super) fn verify_replayed_soul_result(
    raw: &Value,
    identity: &MemoryMutationOperationIdentity,
    durable_result: &SubjectSoulDurableOperationResultV1,
    replayed_receipt: &MemoryMutationReceipt,
) -> std::result::Result<SubjectSoulMutationReportV1, SubjectSoulStoreFailure> {
    let stored: SubjectSoulDurableOperationResultV1 = decode_value(raw)
        .map_err(|e| SubjectSoulStoreFailure::repair(format!("corrupt result: {e}")))?;
    stored
        .validate_contract()
        .map_err(SubjectSoulStoreFailure::from_store)?;
    if &stored.identity != identity
        || stored.soul_id != durable_result.soul_id
        || stored.committed_report.transaction_id.as_deref()
            != Some(replayed_receipt.transaction_id.as_str())
        || stored.committed_report.durable_receipt_ref.as_deref()
            != Some(replayed_receipt.audit_record_id.as_str())
    {
        return Err(SubjectSoulStoreFailure::repair(
            "replayed Soul operation result disagrees with receipt or plan owner",
        ));
    }
    if matches!(
        identity.operation_kind(),
        MemoryMutationOperationKind::VisualMemoryWithdrawal
            | MemoryMutationOperationKind::RetiredSubjectResidueErase
    ) {
        validate_composite_result(replayed_receipt, Some(&stored))
            .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
    }
    let mut report = stored.committed_report;
    report.outcome = SubjectSoulMutationOutcomeV1::Replayed;
    report.replayed = true;
    report
        .validate_contract()
        .map_err(|e| SubjectSoulStoreFailure::repair(e.reason))?;
    Ok(report)
}
