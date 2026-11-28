#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

pub fn subject_soul_generation_layer_intent_digest_v1(
    owner: &SubjectSoulOwnerV1,
    expected_state: &SubjectSoulExpectedStateV1,
    intent: &SubjectSoulGenerationLayerIntentV1,
) -> SubjectSoulContractResult<String> {
    validate_generation_layer_intent(owner, intent)?;
    expected_state.validate_contract()?;
    match expected_state {
        SubjectSoulExpectedStateV1::PristineAbsent { .. } => {
            canonical_digest("subject_soul_generation_layer_intent_v1", &(owner, intent))
        }
        SubjectSoulExpectedStateV1::Exact { .. } => canonical_digest(
            "subject_soul_generation_layer_intent_v1",
            &(owner, expected_state, intent),
        ),
    }
}

pub fn plan_subject_soul_generation_layer_delta_v1(
    owner: &SubjectSoulOwnerV1,
    basis: &SubjectSoulGenerationLayerBasisV1,
    intent: &SubjectSoulGenerationLayerIntentV1,
    recorded_at: u64,
) -> SubjectSoulContractResult<SubjectSoulGenerationLayerDeltaPlanV1> {
    owner.validate_contract()?;
    validate_generation_layer_intent(owner, intent)?;
    if recorded_at == 0 {
        return Err(SubjectSoulContractError::repair(
            "generation-owned Soul layer delta requires a positive commit time",
        ));
    }
    let (expected_state, mut post_head, mut post_manifest, next_manifest_revision) = match basis {
        SubjectSoulGenerationLayerBasisV1::ImplicitUnseeded {
            closure_certificate_digest,
        } => {
            validate_digest(closure_certificate_digest, "closure_certificate_digest")?;
            source_lineage::validate_layer_review_admission(
                owner,
                &SubjectSoulSourceReviewStateV1::empty(),
                intent,
            )?;
            (
                SubjectSoulExpectedStateV1::PristineAbsent {
                    closure_certificate_digest: closure_certificate_digest.clone(),
                },
                SubjectSoulLifecycleHeadV1 {
                    schema_version: SUBJECT_SOUL_SCHEMA_VERSION,
                    memory_space_id: owner.memory_space_id.clone(),
                    subject_id: owner.subject_id.clone(),
                    soul_id: owner.soul_id.clone(),
                    generation: 1,
                    state: SubjectSoulLifecycleStateV1::Unseeded,
                    current_revision: None,
                    current_material_digest: None,
                    current_ledger_digest: None,
                    scope_manifest_digest: String::new(),
                    retained_revision_refs: Vec::new(),
                    retained_tombstone_refs: Vec::new(),
                    updated_at: recorded_at,
                    head_digest: String::new(),
                },
                SubjectSoulScopeManifestV1 {
                    source_review: SubjectSoulSourceReviewStateV1::empty(),
                    schema_version: SUBJECT_SOUL_SCHEMA_VERSION,
                    memory_space_id: owner.memory_space_id.clone(),
                    subject_id: owner.subject_id.clone(),
                    soul_id: owner.soul_id.clone(),
                    generation: 1,
                    manifest_revision: 1,
                    entries: Vec::new(),
                    closure_digest: String::new(),
                },
                1,
            )
        }
        SubjectSoulGenerationLayerBasisV1::Verified { snapshot } => {
            snapshot.validate_contract()?;
            validate_subject_soul_snapshot_owner(owner, snapshot)?;
            source_lineage::validate_layer_review_admission(
                owner,
                &snapshot.manifest.source_review,
                intent,
            )?;
            match snapshot.head.state {
                SubjectSoulLifecycleStateV1::Unseeded | SubjectSoulLifecycleStateV1::Active => {}
                SubjectSoulLifecycleStateV1::Archived => {
                    return Err(SubjectSoulContractError {
                        key: SubjectSoulLifecycleErrorKey::Archived,
                        reason: "archived Soul cannot accept generation layer mutations"
                            .to_string(),
                    });
                }
                SubjectSoulLifecycleStateV1::Deleted => {
                    return Err(SubjectSoulContractError {
                        key: SubjectSoulLifecycleErrorKey::Deleted,
                        reason: "deleted Soul cannot accept generation layer mutations".to_string(),
                    });
                }
            }
            if recorded_at < snapshot.head.updated_at {
                return Err(SubjectSoulContractError::repair(
                    "generation layer commit time cannot precede the verified head",
                ));
            }
            (
                SubjectSoulExpectedStateV1::Exact {
                    generation: snapshot.head.generation,
                    revision: snapshot.head.current_revision,
                    lifecycle_state: snapshot.head.state,
                    head_digest: snapshot.head.head_digest.clone(),
                    manifest_digest: snapshot.manifest.closure_digest.clone(),
                },
                snapshot.head.clone(),
                snapshot.manifest.clone(),
                next_subject_soul_manifest_revision(snapshot.manifest.manifest_revision)?,
            )
        }
    };
    let intent_digest =
        subject_soul_generation_layer_intent_digest_v1(owner, &expected_state, intent)?;
    let mut seen = BTreeSet::new();
    let mut upsert_documents = Vec::new();
    let mut delete_addresses = Vec::new();
    for mutation in &intent.mutations {
        let (layer, address) = match mutation {
            SubjectSoulGenerationLayerMutationV1::Upsert {
                layer, document, ..
            } => (
                *layer,
                SubjectSoulManifestAddressV1 {
                    namespace: document.namespace.clone(),
                    physical_key: document.physical_key.clone(),
                },
            ),
            SubjectSoulGenerationLayerMutationV1::Delete { layer, address, .. } => {
                (*layer, address.clone())
            }
        };
        address.validate_contract()?;
        if address.namespace != layer.canonical_namespace() {
            return Err(SubjectSoulContractError::repair(
                "generation layer kind does not own the supplied namespace",
            ));
        }
        if !seen.insert((address.namespace.clone(), address.physical_key.clone())) {
            return Err(SubjectSoulContractError::repair(
                "generation layer delta contains a duplicate physical address",
            ));
        }
        let existing_index = post_manifest.entries.iter().position(|entry| {
            entry.namespace == address.namespace && entry.physical_key == address.physical_key
        });
        match mutation {
            SubjectSoulGenerationLayerMutationV1::Upsert {
                layer,
                expected_previous_digest,
                document,
            } => {
                document.validate_contract()?;
                let expected_revision = match post_head.state {
                    SubjectSoulLifecycleStateV1::Unseeded => None,
                    SubjectSoulLifecycleStateV1::Active => post_head.current_revision,
                    SubjectSoulLifecycleStateV1::Archived
                    | SubjectSoulLifecycleStateV1::Deleted => unreachable!("rejected above"),
                };
                if document.memory_space_id != owner.memory_space_id
                    || document.subject_id != owner.subject_id
                    || document.soul_id != owner.soul_id
                    || document.generation != post_head.generation
                    || document.revision != expected_revision
                {
                    return Err(SubjectSoulContractError::repair(
                        "generation layer document owner/generation/revision mismatch",
                    ));
                }
                validate_optional_digest(expected_previous_digest, "expected_previous_digest")?;
                match (existing_index, expected_previous_digest.as_deref()) {
                    (None, None) => {}
                    (Some(index), Some(expected))
                        if post_manifest.entries[index].owner_role == layer.owner_role()
                            && post_manifest.entries[index].content_digest == expected =>
                    {
                        post_manifest.entries.remove(index);
                    }
                    _ => {
                        return Err(SubjectSoulContractError {
                            key: SubjectSoulLifecycleErrorKey::GenerationConflict,
                            reason:
                                "generation layer expected digest does not match manifest membership"
                                    .to_string(),
                        });
                    }
                }
                if expected_previous_digest.as_deref() == Some(&document.content_digest) {
                    post_manifest.entries.push(SubjectSoulScopeManifestEntryV1 {
                        source_lineage: document.source_lineage.clone(),
                        namespace: address.namespace,
                        physical_key: address.physical_key,
                        owner_role: layer.owner_role(),
                        generation: post_head.generation,
                        revision: document.revision,
                        content_digest: document.content_digest.clone(),
                    });
                    continue;
                }
                post_manifest.entries.push(SubjectSoulScopeManifestEntryV1 {
                    source_lineage: document.source_lineage.clone(),
                    namespace: address.namespace,
                    physical_key: address.physical_key,
                    owner_role: layer.owner_role(),
                    generation: post_head.generation,
                    revision: document.revision,
                    content_digest: document.content_digest.clone(),
                });
                upsert_documents.push((**document).clone());
            }
            SubjectSoulGenerationLayerMutationV1::Delete {
                layer,
                expected_content_digest,
                ..
            } => {
                validate_digest(expected_content_digest, "expected_content_digest")?;
                let Some(index) = existing_index else {
                    return Err(SubjectSoulContractError {
                        key: SubjectSoulLifecycleErrorKey::GenerationConflict,
                        reason: "generation layer delete target is absent".to_string(),
                    });
                };
                if post_manifest.entries[index].owner_role != layer.owner_role()
                    || post_manifest.entries[index].content_digest != *expected_content_digest
                {
                    return Err(SubjectSoulContractError {
                        key: SubjectSoulLifecycleErrorKey::GenerationConflict,
                        reason: "generation layer delete does not match exact manifest ownership"
                            .to_string(),
                    });
                }
                post_manifest.entries.remove(index);
                delete_addresses.push(address);
            }
        }
    }
    if upsert_documents.is_empty() && delete_addresses.is_empty() {
        return Ok(SubjectSoulGenerationLayerDeltaPlanV1::NoEffect {
            expected_state,
            intent_digest,
        });
    }
    post_manifest.entries.compact_sort();
    post_manifest.manifest_revision = next_manifest_revision;
    post_manifest.refresh_digest()?;
    post_head.scope_manifest_digest = post_manifest.closure_digest.clone();
    post_head.updated_at = recorded_at;
    post_head.refresh_digest()?;
    match basis {
        SubjectSoulGenerationLayerBasisV1::ImplicitUnseeded { .. } => {
            validate_subject_soul_post_image(&post_head, &post_manifest, None, None, None)?;
        }
        SubjectSoulGenerationLayerBasisV1::Verified { snapshot } => {
            validate_subject_soul_post_image(
                &post_head,
                &post_manifest,
                snapshot.current_material.as_ref(),
                snapshot.current_core.as_ref(),
                snapshot
                    .current_revision_ledger_document
                    .as_ref()
                    .map(|document| document.content_digest.as_str()),
            )?;
        }
    }
    upsert_documents.compact_sort_by(|left, right| {
        (&left.namespace, &left.physical_key).cmp(&(&right.namespace, &right.physical_key))
    });
    delete_addresses.compact_sort_by(|left, right| {
        (&left.namespace, &left.physical_key).cmp(&(&right.namespace, &right.physical_key))
    });
    Ok(SubjectSoulGenerationLayerDeltaPlanV1::Commit {
        expected_state,
        intent_digest,
        post_head: Box::new(post_head),
        post_manifest: Box::new(post_manifest),
        upsert_documents,
        delete_addresses,
    })
}

pub(super) fn validate_subject_soul_autonomous_cycle_intent(
    owner: &SubjectSoulOwnerV1,
    intent: &SubjectSoulAutonomousCycleIntentV1,
) -> SubjectSoulContractResult<()> {
    intent.evidence.validate(owner)?;
    validate_component(&intent.operation_id, "operation_id")?;
    validate_component(&intent.actor_subject_id, "actor_subject_id")?;
    if intent.actor_subject_id != owner.subject_id {
        return Err(SubjectSoulContractError {
            key: SubjectSoulLifecycleErrorKey::AuthorityDenied,
            reason: "autonomous Soul cycle actor must match the mounted Soul owner".to_string(),
        });
    }
    Ok(())
}

pub(super) fn subject_soul_generation_basis_from_autonomous_basis(
    basis: &SubjectSoulSelfAuthoredRevisionBasisV1,
) -> SubjectSoulGenerationLayerBasisV1 {
    match basis {
        SubjectSoulSelfAuthoredRevisionBasisV1::ImplicitUnseeded {
            closure_certificate_digest,
        } => SubjectSoulGenerationLayerBasisV1::ImplicitUnseeded {
            closure_certificate_digest: closure_certificate_digest.clone(),
        },
        SubjectSoulSelfAuthoredRevisionBasisV1::Verified { snapshot } => {
            SubjectSoulGenerationLayerBasisV1::Verified {
                snapshot: snapshot.clone(),
            }
        }
    }
}

pub(super) fn autonomous_cycle_from_layer_only_plan(
    basis: &SubjectSoulSelfAuthoredRevisionBasisV1,
    expected_state: SubjectSoulExpectedStateV1,
    intent_digest: String,
    layer_plan: SubjectSoulGenerationLayerDeltaPlanV1,
) -> SubjectSoulContractResult<SubjectSoulAutonomousCyclePlanV1> {
    match layer_plan {
        SubjectSoulGenerationLayerDeltaPlanV1::NoEffect { .. } => {
            Ok(SubjectSoulAutonomousCyclePlanV1::NoEffect {
                expected_state,
                intent_digest,
            })
        }
        SubjectSoulGenerationLayerDeltaPlanV1::Commit {
            post_head,
            post_manifest,
            upsert_documents,
            delete_addresses,
            ..
        } => {
            let (
                current_material,
                current_core,
                current_core_document,
                current_revision_ledger,
                current_revision_ledger_document,
            ) = match basis {
                SubjectSoulSelfAuthoredRevisionBasisV1::ImplicitUnseeded { .. } => {
                    (None, None, None, None, None)
                }
                SubjectSoulSelfAuthoredRevisionBasisV1::Verified { snapshot } => (
                    snapshot.current_material.clone().map(Box::new),
                    snapshot.current_core.clone().map(Box::new),
                    snapshot.current_core_document.clone().map(Box::new),
                    snapshot.current_revision_ledger.clone().map(Box::new),
                    snapshot
                        .current_revision_ledger_document
                        .clone()
                        .map(Box::new),
                ),
            };
            Ok(SubjectSoulAutonomousCyclePlanV1::Commit {
                expected_state,
                intent_digest,
                post_image: Box::new(SubjectSoulAutonomousCyclePostImageV1 {
                    head: post_head,
                    manifest: post_manifest,
                    current_material,
                    current_core,
                    current_core_document,
                    current_revision_ledger,
                    current_revision_ledger_document,
                }),
                revision_delta: Box::new(SubjectSoulAutonomousRevisionDeltaV1::None),
                layer_upserts: upsert_documents,
                layer_deletes: delete_addresses,
            })
        }
    }
}

#[allow(clippy::type_complexity)]
pub(super) fn autonomous_cycle_from_revision_plan(
    basis: &SubjectSoulSelfAuthoredRevisionBasisV1,
    revision_plan: SubjectSoulSelfAuthoredCommitPlanV1,
) -> SubjectSoulContractResult<(
    SubjectSoulAutonomousCyclePostImageV1,
    SubjectSoulAutonomousRevisionDeltaV1,
    SubjectSoulLifecycleHeadV1,
    SubjectSoulScopeManifestV1,
)> {
    match revision_plan {
        SubjectSoulSelfAuthoredCommitPlanV1::NoEffect => Err(SubjectSoulContractError::repair(
            "non-skipped autonomous refresh unexpectedly produced no revision effect",
        )),
        SubjectSoulSelfAuthoredCommitPlanV1::ReviewedRejected {
            post_head,
            post_manifest,
            revision_ledger,
            revision_ledger_document,
            purge_manifest_addresses,
            ..
        } => {
            let SubjectSoulSelfAuthoredRevisionBasisV1::Verified { snapshot } = basis else {
                return Err(SubjectSoulContractError::repair(
                    "reviewed rejection requires a verified active Soul basis",
                ));
            };
            let head = *post_head;
            let manifest = *post_manifest;
            let post_image = SubjectSoulAutonomousCyclePostImageV1 {
                head: Box::new(head.clone()),
                manifest: Box::new(manifest.clone()),
                current_material: snapshot.current_material.clone().map(Box::new),
                current_core: snapshot.current_core.clone().map(Box::new),
                current_core_document: snapshot.current_core_document.clone().map(Box::new),
                current_revision_ledger: Some(revision_ledger),
                current_revision_ledger_document: Some(revision_ledger_document.clone()),
            };
            Ok((
                post_image,
                SubjectSoulAutonomousRevisionDeltaV1::ReviewedRejected {
                    revision_ledger_document,
                    purge_manifest_addresses,
                },
                head,
                manifest,
            ))
        }
        SubjectSoulSelfAuthoredCommitPlanV1::Adopt {
            post_head,
            post_manifest,
            material,
            core,
            core_document,
            revision_ledger,
            revision_ledger_document,
            purge_manifest_addresses,
            ..
        } => {
            let head = *post_head;
            let manifest = *post_manifest;
            let post_image = SubjectSoulAutonomousCyclePostImageV1 {
                head: Box::new(head.clone()),
                manifest: Box::new(manifest.clone()),
                current_material: Some(material.clone()),
                current_core: Some(core),
                current_core_document: Some(core_document.clone()),
                current_revision_ledger: Some(revision_ledger),
                current_revision_ledger_document: Some(revision_ledger_document.clone()),
            };
            Ok((
                post_image,
                SubjectSoulAutonomousRevisionDeltaV1::Adopt {
                    material,
                    core_document,
                    revision_ledger_document,
                    purge_manifest_addresses,
                },
                head,
                manifest,
            ))
        }
    }
}

pub(super) fn autonomous_cycle_input_binding(
    basis: &SubjectSoulSelfAuthoredRevisionBasisV1,
) -> (u64, Option<u64>) {
    match basis {
        SubjectSoulSelfAuthoredRevisionBasisV1::ImplicitUnseeded { .. } => (1, None),
        SubjectSoulSelfAuthoredRevisionBasisV1::Verified { snapshot } => {
            (snapshot.head.generation, snapshot.head.current_revision)
        }
    }
}

pub(super) fn apply_autonomous_cycle_layer_mutations(
    owner: &SubjectSoulOwnerV1,
    basis: &SubjectSoulSelfAuthoredRevisionBasisV1,
    post_head: &mut SubjectSoulLifecycleHeadV1,
    post_manifest: &mut SubjectSoulScopeManifestV1,
    mutations: &[SubjectSoulGenerationLayerMutationV1],
) -> SubjectSoulContractResult<(
    Vec<SubjectSoulOwnedDocumentV1>,
    Vec<SubjectSoulManifestAddressV1>,
)> {
    let (input_generation, input_revision) = autonomous_cycle_input_binding(basis);
    let final_revision = match post_head.state {
        SubjectSoulLifecycleStateV1::Unseeded => None,
        SubjectSoulLifecycleStateV1::Active => post_head.current_revision,
        SubjectSoulLifecycleStateV1::Archived => {
            return Err(SubjectSoulContractError {
                key: SubjectSoulLifecycleErrorKey::Archived,
                reason: "archived Soul cannot accept autonomous layer mutations".to_string(),
            })
        }
        SubjectSoulLifecycleStateV1::Deleted => {
            return Err(SubjectSoulContractError {
                key: SubjectSoulLifecycleErrorKey::Deleted,
                reason: "deleted Soul cannot accept autonomous layer mutations".to_string(),
            })
        }
    };
    let mut seen = BTreeSet::new();
    let mut upserts = Vec::new();
    let mut deletes = Vec::new();
    for mutation in mutations {
        if let SubjectSoulGenerationLayerMutationV1::Upsert {
            layer, document, ..
        } = mutation
        {
            if document.source_lineage.iter().any(|source| {
                post_manifest
                    .source_review
                    .withdrawn_sources
                    .contains(source)
            }) {
                return Err(SubjectSoulContractError {
                    key: SubjectSoulLifecycleErrorKey::SourceReviewRequired,
                    reason: "withdrawn sources cannot reenter autonomous layer mutations".into(),
                });
            }
            if post_manifest.source_review.requires_review()
                && (*layer != SubjectSoulGenerationLayerKindV1::TurnPersonaEvidence
                    || document.source_lineage.is_empty())
            {
                return Err(SubjectSoulContractError {
                    key: SubjectSoulLifecycleErrorKey::SourceReviewRequired,
                    reason: "pending review only admits lawful observation evidence".into(),
                });
            }
        } else if post_manifest.source_review.requires_review() {
            return Err(SubjectSoulContractError {
                key: SubjectSoulLifecycleErrorKey::SourceReviewRequired,
                reason: "pending review cannot delete Soul layers".into(),
            });
        }
        let (layer, address) = match mutation {
            SubjectSoulGenerationLayerMutationV1::Upsert {
                layer, document, ..
            } => (
                *layer,
                SubjectSoulManifestAddressV1 {
                    namespace: document.namespace.clone(),
                    physical_key: document.physical_key.clone(),
                },
            ),
            SubjectSoulGenerationLayerMutationV1::Delete { layer, address, .. } => {
                (*layer, address.clone())
            }
        };
        address.validate_contract()?;
        if address.namespace != layer.canonical_namespace() {
            return Err(SubjectSoulContractError::repair(
                "autonomous layer kind does not own the supplied namespace",
            ));
        }
        if !seen.insert((address.namespace.clone(), address.physical_key.clone())) {
            return Err(SubjectSoulContractError::repair(
                "autonomous cycle contains a duplicate layer address",
            ));
        }
        let existing_index = post_manifest.entries.iter().position(|entry| {
            entry.namespace == address.namespace && entry.physical_key == address.physical_key
        });
        match mutation {
            SubjectSoulGenerationLayerMutationV1::Upsert {
                expected_previous_digest,
                document,
                ..
            } => {
                document.validate_contract()?;
                if document.memory_space_id != owner.memory_space_id
                    || document.subject_id != owner.subject_id
                    || document.soul_id != owner.soul_id
                    || document.generation != input_generation
                    || document.revision != input_revision
                {
                    return Err(SubjectSoulContractError::repair(
                        "autonomous layer input owner/generation/revision mismatch",
                    ));
                }
                validate_optional_digest(expected_previous_digest, "expected_previous_digest")?;
                match (existing_index, expected_previous_digest.as_deref()) {
                    (None, None) => {}
                    (Some(index), Some(expected))
                        if post_manifest.entries[index].owner_role == layer.owner_role()
                            && post_manifest.entries[index].content_digest == expected =>
                    {
                        post_manifest.entries.remove(index);
                    }
                    _ => {
                        return Err(SubjectSoulContractError {
                            key: SubjectSoulLifecycleErrorKey::GenerationConflict,
                            reason: "autonomous layer expected digest does not match the exact manifest entry"
                                .to_string(),
                        })
                    }
                }
                let rebound = SubjectSoulOwnedDocumentV1::new(
                    owner,
                    post_head.generation,
                    final_revision,
                    &address,
                    &document.body,
                )?
                .with_source_lineage(document.source_lineage.clone())?;
                let unchanged =
                    expected_previous_digest.as_deref() == Some(rebound.content_digest.as_str());
                post_manifest.entries.push(SubjectSoulScopeManifestEntryV1 {
                    source_lineage: document.source_lineage.clone(),
                    namespace: address.namespace,
                    physical_key: address.physical_key,
                    owner_role: layer.owner_role(),
                    generation: post_head.generation,
                    revision: rebound.revision,
                    content_digest: rebound.content_digest.clone(),
                });
                if !unchanged {
                    upserts.push(rebound);
                }
            }
            SubjectSoulGenerationLayerMutationV1::Delete {
                expected_content_digest,
                ..
            } => {
                validate_digest(expected_content_digest, "expected_content_digest")?;
                let Some(index) = existing_index else {
                    return Err(SubjectSoulContractError {
                        key: SubjectSoulLifecycleErrorKey::GenerationConflict,
                        reason: "autonomous layer delete target is absent".to_string(),
                    });
                };
                if post_manifest.entries[index].owner_role != layer.owner_role()
                    || post_manifest.entries[index].content_digest != *expected_content_digest
                {
                    return Err(SubjectSoulContractError {
                        key: SubjectSoulLifecycleErrorKey::GenerationConflict,
                        reason: "autonomous layer delete does not match exact manifest ownership"
                            .to_string(),
                    });
                }
                post_manifest.entries.remove(index);
                deletes.push(address);
            }
        }
    }
    if !mutations.is_empty() {
        post_manifest.entries.compact_sort();
        post_manifest.refresh_digest()?;
        post_head.scope_manifest_digest = post_manifest.closure_digest.clone();
        post_head.refresh_digest()?;
    }
    upserts.compact_sort_by(|left, right| {
        (&left.namespace, &left.physical_key).cmp(&(&right.namespace, &right.physical_key))
    });
    deletes.compact_sort_by(|left, right| {
        (&left.namespace, &left.physical_key).cmp(&(&right.namespace, &right.physical_key))
    });
    Ok((upserts, deletes))
}

pub(super) fn validate_generation_layer_intent(
    owner: &SubjectSoulOwnerV1,
    intent: &SubjectSoulGenerationLayerIntentV1,
) -> SubjectSoulContractResult<()> {
    owner.validate_contract()?;
    validate_component(&intent.operation_id, "operation_id")?;
    validate_component(intent.authority.actor_subject_id(), "actor_subject_id")?;
    match &intent.authority {
        SubjectSoulGenerationLayerAuthorityV1::MountedAgentPersona { actor_subject_id }
        | SubjectSoulGenerationLayerAuthorityV1::SourceReviewEvidence {
            actor_subject_id, ..
        } if actor_subject_id != &owner.subject_id => {
            return Err(SubjectSoulContractError {
                key: SubjectSoulLifecycleErrorKey::AuthorityDenied,
                reason: "mounted AgentPersona layer authority must match the Soul owner"
                    .to_string(),
            });
        }
        SubjectSoulGenerationLayerAuthorityV1::SystemGovernor { actor_subject_id }
            if actor_subject_id == &owner.subject_id =>
        {
            return Err(SubjectSoulContractError {
                key: SubjectSoulLifecycleErrorKey::AuthorityDenied,
                reason: "SystemGovernor layer authority cannot impersonate the Soul owner"
                    .to_string(),
            });
        }
        _ => {}
    }
    if intent.mutations.is_empty() {
        return Err(SubjectSoulContractError::repair(
            "generation layer intent requires at least one mutation",
        ));
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "selector", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubjectSoulReadSelectorV1 {
    Current,
    Exact {
        generation: u64,
        revision: u64,
        material_digest: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectSoulReadViewV1 {
    OperatorSafe,
    RuntimePrivate,
    GovernedDisclosure,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulReadRequestV1 {
    pub target_subject_id: String,
    pub selector: SubjectSoulReadSelectorV1,
    pub view: SubjectSoulReadViewV1,
}

impl SubjectSoulReadRequestV1 {
    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        validate_component(&self.target_subject_id, "target_subject_id")?;
        if let SubjectSoulReadSelectorV1::Exact {
            generation,
            revision,
            material_digest,
        } = &self.selector
        {
            if *generation == 0 || *revision == 0 {
                return Err(SubjectSoulContractError::repair(
                    "exact Soul selector requires positive generation/revision",
                ));
            }
            validate_digest(material_digest, "material_digest")?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "availability", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubjectSoulSourceReadAvailabilityV1 {
    Available,
    SourceReviewPending {
        basis: SubjectSoulSourceReviewBasisV1,
    },
    RevisionSourceWithdrawn,
}

impl SubjectSoulSourceReadAvailabilityV1 {
    pub fn permits_content(&self) -> bool {
        matches!(self, Self::Available)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifiedSubjectSoulReadViewV1 {
    pub source_read_availability: SubjectSoulSourceReadAvailabilityV1,
    pub memory_space_id: String,
    pub subject_id: String,
    pub soul_id: String,
    pub state: SubjectSoulLifecycleStateV1,
    pub generation: u64,
    pub revision: Option<u64>,
    pub material_digest: Option<String>,
    pub origin: Option<SubjectSoulRevisionOriginV1>,
    pub requested_view: SubjectSoulReadViewV1,
    pub runtime_private_core: Option<SelfAuthoredCore>,
    pub governed_disclosure: Option<String>,
    pub head_digest: String,
    pub manifest_digest: String,
}

impl VerifiedSubjectSoulReadViewV1 {
    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        validate_component(&self.memory_space_id, "memory_space_id")?;
        validate_component(&self.subject_id, "subject_id")?;
        validate_component(&self.soul_id, "soul_id")?;
        if self.generation == 0 {
            return Err(SubjectSoulContractError::repair(
                "verified Soul view generation must be positive",
            ));
        }
        validate_digest(&self.head_digest, "head_digest")?;
        validate_digest(&self.manifest_digest, "manifest_digest")?;
        match self.state {
            SubjectSoulLifecycleStateV1::Active | SubjectSoulLifecycleStateV1::Archived => {
                if self.revision.is_none()
                    || self.material_digest.is_none()
                    || self.origin.is_none()
                {
                    return Err(SubjectSoulContractError::repair(
                        "active/archived view requires verified revision metadata",
                    ));
                }
            }
            SubjectSoulLifecycleStateV1::Unseeded | SubjectSoulLifecycleStateV1::Deleted => {
                if self.revision.is_some()
                    || self.material_digest.is_some()
                    || self.origin.is_some()
                    || self.runtime_private_core.is_some()
                    || self.governed_disclosure.is_some()
                {
                    return Err(SubjectSoulContractError::repair(
                        "unseeded/deleted view cannot expose Soul material",
                    ));
                }
            }
        }
        validate_optional_digest(&self.material_digest, "material_digest")?;
        if !self.source_read_availability.permits_content()
            && (self.runtime_private_core.is_some() || self.governed_disclosure.is_some())
        {
            return Err(SubjectSoulContractError::repair(
                "unavailable Soul sources cannot expose content",
            ));
        }
        if let SubjectSoulSourceReadAvailabilityV1::SourceReviewPending { basis } =
            &self.source_read_availability
        {
            if basis.epoch == 0 {
                return Err(SubjectSoulContractError::repair(
                    "pending read basis requires a positive epoch",
                ));
            }
            validate_digest(&basis.pending_digest, "pending_review_digest")?;
        }
        match self.requested_view {
            SubjectSoulReadViewV1::OperatorSafe => {
                if self.runtime_private_core.is_some() || self.governed_disclosure.is_some() {
                    return Err(SubjectSoulContractError::repair(
                        "operator-safe view cannot carry Soul content",
                    ));
                }
            }
            SubjectSoulReadViewV1::RuntimePrivate => {
                if self.state == SubjectSoulLifecycleStateV1::Active
                    && self.source_read_availability.permits_content()
                    && self.runtime_private_core.is_none()
                {
                    return Err(SubjectSoulContractError::repair(
                        "active runtime-private view requires exact Core material",
                    ));
                }
                if self.governed_disclosure.is_some() {
                    return Err(SubjectSoulContractError::repair(
                        "runtime-private view cannot masquerade as disclosure",
                    ));
                }
            }
            SubjectSoulReadViewV1::GovernedDisclosure => {
                if self.runtime_private_core.is_some() {
                    return Err(SubjectSoulContractError::repair(
                        "governed disclosure cannot carry raw Core material",
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubjectSoulReadOutcomeV1 {
    ImplicitUnseeded {
        memory_space_id: String,
        subject_id: String,
        soul_id: String,
        generation: u64,
        closure_certificate_digest: String,
    },
    Verified {
        view: Box<VerifiedSubjectSoulReadViewV1>,
    },
    TerminatedGeneration {
        memory_space_id: String,
        subject_id: String,
        soul_id: String,
        terminal: Box<SubjectSoulTerminatedGenerationV1>,
    },
}

impl SubjectSoulReadOutcomeV1 {
    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        match self {
            Self::ImplicitUnseeded {
                memory_space_id,
                subject_id,
                soul_id,
                generation,
                closure_certificate_digest,
            } => {
                validate_component(memory_space_id, "memory_space_id")?;
                validate_component(subject_id, "subject_id")?;
                validate_component(soul_id, "soul_id")?;
                if *generation != 1 {
                    return Err(SubjectSoulContractError::repair(
                        "implicit unseeded is exactly generation one",
                    ));
                }
                validate_digest(closure_certificate_digest, "closure_certificate_digest")
            }
            Self::Verified { view } => view.validate_contract(),
            Self::TerminatedGeneration {
                memory_space_id,
                subject_id,
                soul_id,
                terminal,
            } => {
                validate_component(memory_space_id, "memory_space_id")?;
                validate_component(subject_id, "subject_id")?;
                validate_component(soul_id, "soul_id")?;
                terminal.validate_contract()
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulTerminatedGenerationV1 {
    pub generation: u64,
    pub terminal_revision: Option<u64>,
    pub terminal_material_digest: Option<String>,
    pub terminal_action: SubjectSoulTerminalActionV1,
    pub tombstone_digest: String,
    pub terminated_at: u64,
    pub current_generation: u64,
    pub current_state: SubjectSoulLifecycleStateV1,
}

impl SubjectSoulTerminatedGenerationV1 {
    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        if self.generation == 0 || self.current_generation == 0 || self.terminated_at == 0 {
            return Err(SubjectSoulContractError::repair(
                "terminated generation metadata requires positive generation/time",
            ));
        }
        match (
            self.terminal_revision,
            self.terminal_material_digest.as_ref(),
        ) {
            (Some(revision), Some(digest)) if revision > 0 => {
                validate_digest(digest, "terminal_material_digest")?;
            }
            (None, None) => {}
            _ => {
                return Err(SubjectSoulContractError::repair(
                    "terminated revision/material metadata must be present together",
                ));
            }
        }
        match self.terminal_action {
            SubjectSoulTerminalActionV1::Reset | SubjectSoulTerminalActionV1::Reseed
                if self.current_generation <= self.generation =>
            {
                return Err(SubjectSoulContractError::repair(
                    "reset/reseed terminal metadata must precede the current generation",
                ));
            }
            SubjectSoulTerminalActionV1::Delete
                if self.current_generation != self.generation
                    || self.current_state != SubjectSoulLifecycleStateV1::Deleted =>
            {
                return Err(SubjectSoulContractError::repair(
                    "delete terminal metadata must bind the current deleted generation",
                ));
            }
            _ => {}
        }
        validate_digest(&self.tombstone_digest, "tombstone_digest")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulOperatorSafeExportV1 {
    pub subject_id: String,
    pub soul_id: String,
    pub state: SubjectSoulLifecycleStateV1,
    pub generation: u64,
    pub revision: Option<u64>,
    pub material_digest: Option<String>,
    pub origin: Option<SubjectSoulRevisionOriginV1>,
    pub terminated_generations: Vec<SubjectSoulTerminatedGenerationV1>,
}

impl SubjectSoulOperatorSafeExportV1 {
    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        validate_component(&self.subject_id, "subject_id")?;
        validate_component(&self.soul_id, "soul_id")?;
        if self.generation == 0 {
            return Err(SubjectSoulContractError::repair(
                "operator-safe export generation must be positive",
            ));
        }
        match self.state {
            SubjectSoulLifecycleStateV1::Active | SubjectSoulLifecycleStateV1::Archived => {
                if self.revision.is_none()
                    || self.material_digest.is_none()
                    || self.origin.is_none()
                {
                    return Err(SubjectSoulContractError::repair(
                        "active/archived safe export requires revision metadata",
                    ));
                }
            }
            SubjectSoulLifecycleStateV1::Unseeded | SubjectSoulLifecycleStateV1::Deleted => {
                if self.revision.is_some()
                    || self.material_digest.is_some()
                    || self.origin.is_some()
                {
                    return Err(SubjectSoulContractError::repair(
                        "unseeded/deleted safe export cannot claim current material",
                    ));
                }
            }
        }
        validate_optional_digest(&self.material_digest, "material_digest")?;
        if self
            .terminated_generations
            .windows(2)
            .any(|window| window[0].generation >= window[1].generation)
        {
            return Err(SubjectSoulContractError::repair(
                "terminated generations must be sorted and unique",
            ));
        }
        for terminal in &self.terminated_generations {
            terminal.validate_contract()?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectSoulMutationOutcomeV1 {
    UnseededNoEffect,
    Committed,
    Replayed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulMutationReportV1 {
    pub outcome: SubjectSoulMutationOutcomeV1,
    pub state_before: SubjectSoulLifecycleStateV1,
    pub state_after: SubjectSoulLifecycleStateV1,
    pub generation: u64,
    pub revision: Option<u64>,
    pub head_digest: Option<String>,
    pub transaction_id: Option<String>,
    pub durable_receipt_ref: Option<String>,
    pub replayed: bool,
    pub safe_event_ref: Option<String>,
}

impl SubjectSoulMutationReportV1 {
    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        if self.generation == 0 {
            return Err(SubjectSoulContractError::repair(
                "report generation must be positive",
            ));
        }
        match self.outcome {
            SubjectSoulMutationOutcomeV1::UnseededNoEffect => {
                if self.state_before != SubjectSoulLifecycleStateV1::Unseeded
                    || self.state_after != SubjectSoulLifecycleStateV1::Unseeded
                    || self.revision.is_some()
                    || self.head_digest.is_some()
                    || self.transaction_id.is_some()
                    || self.durable_receipt_ref.is_some()
                    || self.safe_event_ref.is_some()
                    || self.replayed
                {
                    return Err(SubjectSoulContractError::repair(
                        "unseeded no-effect report cannot claim durable effects",
                    ));
                }
            }
            SubjectSoulMutationOutcomeV1::Committed => {
                if self.transaction_id.is_none()
                    || self.durable_receipt_ref.is_none()
                    || self.safe_event_ref.is_none()
                    || self.head_digest.is_none()
                    || self.replayed
                {
                    return Err(SubjectSoulContractError::repair(
                        "committed report requires transaction, receipt, and event refs",
                    ));
                }
            }
            SubjectSoulMutationOutcomeV1::Replayed => {
                if self.transaction_id.is_none()
                    || self.durable_receipt_ref.is_none()
                    || self.safe_event_ref.is_none()
                    || self.head_digest.is_none()
                    || !self.replayed
                {
                    return Err(SubjectSoulContractError::repair(
                        "replayed report must reference the durable committed effect",
                    ));
                }
            }
        }
        validate_optional_digest(&self.head_digest, "head_digest")?;
        validate_optional_component(&self.transaction_id, "transaction_id")?;
        validate_optional_component(&self.durable_receipt_ref, "durable_receipt_ref")?;
        validate_optional_component(&self.safe_event_ref, "safe_event_ref")?;
        match self.state_after {
            SubjectSoulLifecycleStateV1::Active | SubjectSoulLifecycleStateV1::Archived
                if self.revision.is_none() =>
            {
                return Err(SubjectSoulContractError::repair(
                    "active/archived report requires a verified revision",
                ));
            }
            SubjectSoulLifecycleStateV1::Unseeded | SubjectSoulLifecycleStateV1::Deleted
                if self.revision.is_some() =>
            {
                return Err(SubjectSoulContractError::repair(
                    "unseeded/deleted report cannot claim a current revision",
                ));
            }
            _ => {}
        }
        Ok(())
    }
}

pub fn validate_subject_soul_post_image(
    head: &SubjectSoulLifecycleHeadV1,
    manifest: &SubjectSoulScopeManifestV1,
    material: Option<&SubjectSoulRevisionMaterialV1>,
    current_core: Option<&SelfAuthoredCore>,
    current_ledger_digest: Option<&str>,
) -> SubjectSoulContractResult<()> {
    head.validate_contract()?;
    manifest.validate_contract()?;
    if head.memory_space_id != manifest.memory_space_id
        || head.subject_id != manifest.subject_id
        || head.soul_id != manifest.soul_id
        || head.generation != manifest.generation
        || head.scope_manifest_digest != manifest.closure_digest
    {
        return Err(SubjectSoulContractError::repair(
            "head and manifest owner/generation mismatch",
        ));
    }
    match head.state {
        SubjectSoulLifecycleStateV1::Unseeded | SubjectSoulLifecycleStateV1::Deleted => {
            if material.is_some() || current_core.is_some() || current_ledger_digest.is_some() {
                return Err(SubjectSoulContractError::repair(
                    "unseeded/deleted post-image cannot retain current material",
                ));
            }
        }
        SubjectSoulLifecycleStateV1::Active | SubjectSoulLifecycleStateV1::Archived => {
            let material = material.ok_or_else(|| {
                SubjectSoulContractError::repair("active post-image is missing material")
            })?;
            let current_core = current_core.ok_or_else(|| {
                SubjectSoulContractError::repair("active post-image is missing current core")
            })?;
            material.validate_contract()?;
            let ledger_digest = current_ledger_digest.ok_or_else(|| {
                SubjectSoulContractError::repair("active post-image is missing ledger digest")
            })?;
            validate_digest(ledger_digest, "current_ledger_digest")?;
            if material.memory_space_id != head.memory_space_id
                || material.subject_id != head.subject_id
                || material.soul_id != head.soul_id
                || material.generation != head.generation
                || Some(material.revision) != head.current_revision
                || Some(&material.content_digest) != head.current_material_digest.as_ref()
                || current_core != &material.core
                || current_ledger_digest != head.current_ledger_digest.as_deref()
            {
                return Err(SubjectSoulContractError::repair(
                    "head/material/current Core post-image is not exact",
                ));
            }
            let material_is_owned = manifest.entries.iter().any(|entry| {
                entry.owner_role == SubjectSoulManifestOwnerRoleV1::SubjectGlobal
                    && entry.revision == Some(material.revision)
                    && entry.content_digest == material.content_digest
                    && entry.source_lineage == material.source_lineage
            });
            let ledger_is_owned = manifest.entries.iter().any(|entry| {
                entry.owner_role == SubjectSoulManifestOwnerRoleV1::SubjectGlobal
                    && entry.revision == Some(material.revision)
                    && entry.content_digest == ledger_digest
            });
            if !material_is_owned || !ledger_is_owned {
                return Err(SubjectSoulContractError::repair(
                    "manifest does not own exact current material and ledger closure",
                ));
            }
        }
    }
    Ok(())
}

pub fn validate_relationship_source_post_image(
    source: &RelationshipSourceConstitutionV1,
    manifest: &RelationshipSourceScopeManifestV1,
) -> SubjectSoulContractResult<()> {
    source.validate_contract()?;
    manifest.validate_contract()?;
    if source.memory_space_id != manifest.memory_space_id
        || source.relationship_id != manifest.relationship_id
        || source.revision != manifest.current_revision
        || source.content_digest != manifest.current_digest
    {
        return Err(SubjectSoulContractError::repair(
            "relationship source and manifest post-image is not exact",
        ));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipDisclosureCeilingV1 {
    None,
    RefusalOnly,
    GovernedSummary,
    FullGovernedDisclosure,
}

impl RelationshipDisclosureCeilingV1 {
    pub fn most_restrictive(self, other: Self) -> Self {
        self.min(other)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelationshipSourceClausesV1 {
    pub disclosure_ceiling: RelationshipDisclosureCeilingV1,
    pub access_constraints: Vec<RelationshipAccessConstraintV1>,
    pub truth_commitments: Vec<String>,
    pub mutual_boundary_commitments: Vec<String>,
    pub repair_commitments: Vec<String>,
}

impl RelationshipSourceClausesV1 {
    pub fn validate_canonical(&self) -> SubjectSoulContractResult<()> {
        if self
            .access_constraints
            .windows(2)
            .any(|window| window[0] >= window[1])
        {
            return Err(SubjectSoulContractError::invalid(
                "access_constraints must be sorted and unique",
            ));
        }
        validate_sorted_unique_components(&self.truth_commitments, "truth_commitments")?;
        validate_sorted_unique_components(
            &self.mutual_boundary_commitments,
            "mutual_boundary_commitments",
        )?;
        validate_sorted_unique_components(&self.repair_commitments, "repair_commitments")
    }

    pub fn most_restrictive_merge(&self, other: &Self) -> Self {
        Self {
            disclosure_ceiling: self
                .disclosure_ceiling
                .most_restrictive(other.disclosure_ceiling),
            access_constraints: union_sorted(&self.access_constraints, &other.access_constraints),
            truth_commitments: union_sorted(&self.truth_commitments, &other.truth_commitments),
            mutual_boundary_commitments: union_sorted(
                &self.mutual_boundary_commitments,
                &other.mutual_boundary_commitments,
            ),
            repair_commitments: union_sorted(&self.repair_commitments, &other.repair_commitments),
        }
    }

    pub fn tightens_or_equals(&self, previous: &Self) -> bool {
        self.disclosure_ceiling <= previous.disclosure_ceiling
            && is_ordered_superset(&self.access_constraints, &previous.access_constraints)
            && is_ordered_superset(&self.truth_commitments, &previous.truth_commitments)
            && is_ordered_superset(
                &self.mutual_boundary_commitments,
                &previous.mutual_boundary_commitments,
            )
            && is_ordered_superset(&self.repair_commitments, &previous.repair_commitments)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipAccessConstraintV1 {
    NoPrivateRaw,
    NoHistoricalRaw,
    NoToolAuthority,
    NoIdentityMutation,
    NoThirdPartyDisclosure,
    GovernedDisclosureOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipSourceAuthorityKindV1 {
    HumanRelationshipCommitment,
    SubjectSelfBoundary,
    SystemPolicyFloor,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelationshipSourceProvenanceV1 {
    pub source: RelationshipSourceAuthorityKindV1,
    pub source_subject_id: String,
    pub source_asserted_at: Option<u64>,
    pub recorded_at: u64,
    pub evidence_digest: String,
}

impl RelationshipSourceProvenanceV1 {
    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        validate_component(&self.source_subject_id, "provenance.source_subject_id")?;
        validate_digest(&self.evidence_digest, "evidence_digest")?;
        if self.recorded_at == 0
            || self
                .source_asserted_at
                .is_some_and(|value| value > self.recorded_at)
        {
            return Err(SubjectSoulContractError::repair(
                "relationship provenance time binding is invalid",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelationshipSourceContributionV1 {
    pub contributor_subject_id: String,
    pub clauses: RelationshipSourceClausesV1,
    pub provenance: RelationshipSourceProvenanceV1,
    pub contribution_digest: String,
}

impl RelationshipSourceContributionV1 {
    pub fn refresh_digest(&mut self) -> SubjectSoulContractResult<()> {
        self.contribution_digest.clear();
        self.contribution_digest = canonical_digest("relationship_source_contribution_v1", self)?;
        Ok(())
    }

    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        validate_component(&self.contributor_subject_id, "contributor_subject_id")?;
        if self.provenance.source_subject_id != self.contributor_subject_id {
            return Err(SubjectSoulContractError::repair(
                "relationship contribution provenance actor mismatch",
            ));
        }
        self.clauses.validate_canonical()?;
        self.provenance.validate_contract()?;
        validate_digest(&self.contribution_digest, "contribution_digest")?;
        let mut canonical = self.clone();
        canonical.contribution_digest.clear();
        if canonical_digest("relationship_source_contribution_v1", &canonical)?
            != self.contribution_digest
        {
            return Err(SubjectSoulContractError::repair(
                "relationship contribution digest mismatch",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipSourceStateV1 {
    Active,
    Archived,
    Terminated,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelationshipSourceConstitutionV1 {
    pub schema_version: u32,
    pub memory_space_id: String,
    pub relationship_id: String,
    pub mounted_subject_id: String,
    pub counterparty_subject_ids: Vec<String>,
    pub revision: u64,
    pub supersedes_revision: Option<u64>,
    pub state: RelationshipSourceStateV1,
    pub clauses: RelationshipSourceClausesV1,
    pub contributions: Vec<RelationshipSourceContributionV1>,
    pub content_digest: String,
}

impl RelationshipSourceConstitutionV1 {
    pub fn refresh_digest(&mut self) -> SubjectSoulContractResult<()> {
        self.content_digest.clear();
        self.content_digest = canonical_digest("relationship_source_constitution_v1", self)?;
        Ok(())
    }

    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        if self.schema_version != SUBJECT_SOUL_SCHEMA_VERSION || self.revision == 0 {
            return Err(SubjectSoulContractError::repair(
                "relationship source schema/revision is invalid",
            ));
        }
        if (self.revision == 1 && self.supersedes_revision.is_some())
            || (self.revision > 1 && self.supersedes_revision != self.revision.checked_sub(1))
        {
            return Err(SubjectSoulContractError::repair(
                "relationship source revision lineage is not exact",
            ));
        }
        validate_component(&self.memory_space_id, "memory_space_id")?;
        validate_component(&self.relationship_id, "relationship_id")?;
        validate_component(&self.mounted_subject_id, "mounted_subject_id")?;
        validate_sorted_unique_components(
            &self.counterparty_subject_ids,
            "counterparty_subject_ids",
        )?;
        if self.counterparty_subject_ids.is_empty()
            || self
                .counterparty_subject_ids
                .iter()
                .any(|subject_id| subject_id == &self.mounted_subject_id)
        {
            return Err(SubjectSoulContractError::repair(
                "relationship source requires distinct canonical counterparties",
            ));
        }
        self.clauses.validate_canonical()?;
        if self.contributions.is_empty() {
            return Err(SubjectSoulContractError::repair(
                "relationship source requires typed contributions",
            ));
        }
        let mut previous_key: Option<(RelationshipSourceAuthorityKindV1, &str)> = None;
        let mut aggregate: Option<RelationshipSourceClausesV1> = None;
        for contribution in &self.contributions {
            contribution.validate_contract()?;
            let key = (
                contribution.provenance.source,
                contribution.contributor_subject_id.as_str(),
            );
            if previous_key.is_some_and(|previous| previous >= key) {
                return Err(SubjectSoulContractError::repair(
                    "relationship contributions must be sorted and unique by authority and actor",
                ));
            }
            match contribution.provenance.source {
                RelationshipSourceAuthorityKindV1::HumanRelationshipCommitment => {
                    if contribution.contributor_subject_id == self.mounted_subject_id
                        || !self
                            .counterparty_subject_ids
                            .contains(&contribution.contributor_subject_id)
                    {
                        return Err(SubjectSoulContractError::repair(
                            "human relationship contribution must belong to a counterparty",
                        ));
                    }
                }
                RelationshipSourceAuthorityKindV1::SubjectSelfBoundary => {
                    if contribution.contributor_subject_id != self.mounted_subject_id {
                        return Err(SubjectSoulContractError::repair(
                            "subject self-boundary must belong to the mounted subject",
                        ));
                    }
                }
                RelationshipSourceAuthorityKindV1::SystemPolicyFloor => {
                    if contribution.contributor_subject_id == self.mounted_subject_id
                        || self
                            .counterparty_subject_ids
                            .contains(&contribution.contributor_subject_id)
                    {
                        return Err(SubjectSoulContractError::repair(
                            "system policy floor cannot be authored by a relationship member",
                        ));
                    }
                }
            }
            aggregate = Some(match aggregate {
                Some(current) => current.most_restrictive_merge(&contribution.clauses),
                None => contribution.clauses.clone(),
            });
            previous_key = Some(key);
        }
        if aggregate.as_ref() != Some(&self.clauses) {
            return Err(SubjectSoulContractError::repair(
                "relationship clauses do not equal the deny-biased contribution aggregate",
            ));
        }
        validate_digest(&self.content_digest, "content_digest")?;
        let mut canonical = self.clone();
        canonical.content_digest.clear();
        if canonical_digest("relationship_source_constitution_v1", &canonical)?
            != self.content_digest
        {
            return Err(SubjectSoulContractError::repair(
                "relationship source digest mismatch",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelationshipSourceScopeManifestV1 {
    pub schema_version: u32,
    pub memory_space_id: String,
    pub relationship_id: String,
    pub current_revision: u64,
    pub current_digest: String,
    pub retained_revision_refs: Vec<String>,
    pub closure_digest: String,
}

impl RelationshipSourceScopeManifestV1 {
    pub fn refresh_digest(&mut self) -> SubjectSoulContractResult<()> {
        self.closure_digest.clear();
        self.closure_digest = canonical_digest("relationship_source_manifest_v1", self)?;
        Ok(())
    }

    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        if self.schema_version != SUBJECT_SOUL_SCHEMA_VERSION || self.current_revision == 0 {
            return Err(SubjectSoulContractError::repair(
                "relationship manifest schema/revision is invalid",
            ));
        }
        validate_component(&self.memory_space_id, "memory_space_id")?;
        validate_component(&self.relationship_id, "relationship_id")?;
        validate_digest(&self.current_digest, "current_digest")?;
        validate_sorted_unique_components(&self.retained_revision_refs, "retained_revision_refs")?;
        validate_digest(&self.closure_digest, "closure_digest")?;
        let mut canonical = self.clone();
        canonical.closure_digest.clear();
        if canonical_digest("relationship_source_manifest_v1", &canonical)? != self.closure_digest {
            return Err(SubjectSoulContractError::repair(
                "relationship manifest digest mismatch",
            ));
        }
        Ok(())
    }
}

pub fn canonical_relationship_source_revision_ref_v1(
    memory_space_id: &str,
    relationship_id: &str,
    revision: u64,
) -> RelationshipSourceControlResultV1<String> {
    relationship_component(memory_space_id, "memory_space_id")?;
    relationship_component(relationship_id, "relationship_id")?;
    if revision == 0 {
        return Err(RelationshipSourceControlContractErrorV1::new(
            RelationshipSourceControlErrorKeyV1::RevisionConflict,
            "relationship source revision reference must be positive",
        ));
    }
    let mut hasher = Sha256::new();
    hash_relationship_ref_field(&mut hasher, b"relationship-source-revision");
    hash_relationship_ref_field(&mut hasher, memory_space_id.as_bytes());
    hash_relationship_ref_field(&mut hasher, relationship_id.as_bytes());
    hash_relationship_ref_field(&mut hasher, revision.to_string().as_bytes());
    Ok(format!("scope:sha256:{:x}", hasher.finalize()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipSourceControlErrorKeyV1 {
    TargetMismatch,
    MembershipMismatch,
    AuthorityDenied,
    InvalidClauseMutation,
    RevisionConflict,
    Archived,
    Terminated,
    OperationConflict,
    CapacityExceeded,
    RepairRequired,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{key:?}: {reason}")]
pub struct RelationshipSourceControlContractErrorV1 {
    pub key: RelationshipSourceControlErrorKeyV1,
    pub reason: String,
}

impl RelationshipSourceControlContractErrorV1 {
    pub(super) fn new(key: RelationshipSourceControlErrorKeyV1, reason: impl Into<String>) -> Self {
        Self {
            key,
            reason: reason.into(),
        }
    }
}

pub type RelationshipSourceControlResultV1<T> = Result<T, RelationshipSourceControlContractErrorV1>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "authority", rename_all = "snake_case", deny_unknown_fields)]
pub enum RelationshipSourceControlAuthorityV1 {
    HumanUser {
        actor_subject_id: String,
    },
    MountedAgentPersona {
        actor_subject_id: String,
        self_governance_capability_digest: String,
    },
    SystemGovernor {
        actor_subject_id: String,
        policy_capability_digest: String,
    },
}

impl RelationshipSourceControlAuthorityV1 {
    pub fn actor_subject_id(&self) -> &str {
        match self {
            Self::HumanUser { actor_subject_id }
            | Self::MountedAgentPersona {
                actor_subject_id, ..
            }
            | Self::SystemGovernor {
                actor_subject_id, ..
            } => actor_subject_id,
        }
    }

    pub fn validate_contract(&self) -> RelationshipSourceControlResultV1<()> {
        relationship_component(self.actor_subject_id(), "actor_subject_id")?;
        match self {
            Self::HumanUser { .. } => Ok(()),
            Self::MountedAgentPersona {
                self_governance_capability_digest,
                ..
            } => relationship_digest(
                self_governance_capability_digest,
                "self_governance_capability_digest",
            ),
            Self::SystemGovernor {
                policy_capability_digest,
                ..
            } => relationship_digest(policy_capability_digest, "policy_capability_digest"),
        }
    }

    pub(super) fn source_kind(&self) -> RelationshipSourceAuthorityKindV1 {
        match self {
            Self::HumanUser { .. } => {
                RelationshipSourceAuthorityKindV1::HumanRelationshipCommitment
            }
            Self::MountedAgentPersona { .. } => {
                RelationshipSourceAuthorityKindV1::SubjectSelfBoundary
            }
            Self::SystemGovernor { .. } => RelationshipSourceAuthorityKindV1::SystemPolicyFloor,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "expected", rename_all = "snake_case", deny_unknown_fields)]
pub enum RelationshipSourceExpectedStateV1 {
    PristineAbsent {
        closure_certificate_digest: String,
    },
    Exact {
        revision: u64,
        state: RelationshipSourceStateV1,
        source_digest: String,
        manifest_digest: String,
    },
}

impl RelationshipSourceExpectedStateV1 {
    pub fn validate_contract(&self) -> RelationshipSourceControlResultV1<()> {
        match self {
            Self::PristineAbsent {
                closure_certificate_digest,
            } => relationship_digest(closure_certificate_digest, "closure_certificate_digest"),
            Self::Exact {
                revision,
                source_digest,
                manifest_digest,
                ..
            } => {
                if *revision == 0 {
                    return Err(RelationshipSourceControlContractErrorV1::new(
                        RelationshipSourceControlErrorKeyV1::RevisionConflict,
                        "expected relationship revision must be positive",
                    ));
                }
                relationship_digest(source_digest, "source_digest")?;
                relationship_digest(manifest_digest, "manifest_digest")
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipSourceControlActionV1 {
    Create,
    UpdateContribution,
    Archive,
    Terminate,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum RelationshipSourceControlIntentActionV1 {
    Create {
        clauses: RelationshipSourceClausesV1,
        source_asserted_at: Option<u64>,
        evidence_digest: String,
    },
    UpdateContribution {
        clauses: RelationshipSourceClausesV1,
        source_asserted_at: Option<u64>,
        evidence_digest: String,
    },
    Archive,
    Terminate,
}

impl RelationshipSourceControlIntentActionV1 {
    pub(super) fn kind(&self) -> RelationshipSourceControlActionV1 {
        match self {
            Self::Create { .. } => RelationshipSourceControlActionV1::Create,
            Self::UpdateContribution { .. } => {
                RelationshipSourceControlActionV1::UpdateContribution
            }
            Self::Archive => RelationshipSourceControlActionV1::Archive,
            Self::Terminate => RelationshipSourceControlActionV1::Terminate,
        }
    }

    pub(super) fn contribution_input(
        &self,
    ) -> Option<(&RelationshipSourceClausesV1, Option<u64>, &str)> {
        match self {
            Self::Create {
                clauses,
                source_asserted_at,
                evidence_digest,
            }
            | Self::UpdateContribution {
                clauses,
                source_asserted_at,
                evidence_digest,
            } => Some((clauses, *source_asserted_at, evidence_digest)),
            Self::Archive | Self::Terminate => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelationshipSourceControlIntentV1 {
    pub operation_id: String,
    pub memory_space_id: String,
    pub relationship_id: String,
    pub mounted_subject_id: String,
    pub counterparty_subject_ids: Vec<String>,
    pub expected_state: RelationshipSourceExpectedStateV1,
    pub authority: RelationshipSourceControlAuthorityV1,
    pub action: RelationshipSourceControlIntentActionV1,
}

impl RelationshipSourceControlIntentV1 {
    pub fn validate_contract(&self) -> RelationshipSourceControlResultV1<()> {
        relationship_component(&self.operation_id, "operation_id")?;
        relationship_component(&self.memory_space_id, "memory_space_id")?;
        relationship_component(&self.relationship_id, "relationship_id")?;
        relationship_component(&self.mounted_subject_id, "mounted_subject_id")?;
        relationship_sorted_members(&self.counterparty_subject_ids)?;
        self.expected_state.validate_contract()?;
        self.authority.validate_contract()?;
        validate_relationship_control_membership(
            &self.mounted_subject_id,
            &self.counterparty_subject_ids,
            &self.authority,
        )?;
        match &self.action {
            RelationshipSourceControlIntentActionV1::Create {
                clauses,
                evidence_digest,
                ..
            } => {
                if !matches!(
                    self.expected_state,
                    RelationshipSourceExpectedStateV1::PristineAbsent { .. }
                ) {
                    return Err(RelationshipSourceControlContractErrorV1::new(
                        RelationshipSourceControlErrorKeyV1::RevisionConflict,
                        "create requires pristine relationship absence",
                    ));
                }
                map_relationship_contract(clauses.validate_canonical())?;
                relationship_digest(evidence_digest, "evidence_digest")
            }
            RelationshipSourceControlIntentActionV1::UpdateContribution {
                clauses,
                evidence_digest,
                ..
            } => {
                if !matches!(
                    self.expected_state,
                    RelationshipSourceExpectedStateV1::Exact {
                        state: RelationshipSourceStateV1::Active,
                        ..
                    }
                ) {
                    return Err(RelationshipSourceControlContractErrorV1::new(
                        RelationshipSourceControlErrorKeyV1::RevisionConflict,
                        "contribution update requires exact active roots",
                    ));
                }
                map_relationship_contract(clauses.validate_canonical())?;
                relationship_digest(evidence_digest, "evidence_digest")
            }
            RelationshipSourceControlIntentActionV1::Archive => {
                if !matches!(
                    self.authority,
                    RelationshipSourceControlAuthorityV1::SystemGovernor { .. }
                ) || !matches!(
                    self.expected_state,
                    RelationshipSourceExpectedStateV1::Exact {
                        state: RelationshipSourceStateV1::Active,
                        ..
                    }
                ) {
                    return Err(RelationshipSourceControlContractErrorV1::new(
                        RelationshipSourceControlErrorKeyV1::AuthorityDenied,
                        "archive requires SystemGovernor and exact active roots",
                    ));
                }
                Ok(())
            }
            RelationshipSourceControlIntentActionV1::Terminate => {
                if !matches!(
                    self.authority,
                    RelationshipSourceControlAuthorityV1::SystemGovernor { .. }
                ) || !matches!(
                    self.expected_state,
                    RelationshipSourceExpectedStateV1::Exact {
                        state: RelationshipSourceStateV1::Active
                            | RelationshipSourceStateV1::Archived,
                        ..
                    }
                ) {
                    return Err(RelationshipSourceControlContractErrorV1::new(
                        RelationshipSourceControlErrorKeyV1::AuthorityDenied,
                        "terminate requires SystemGovernor and exact non-terminal roots",
                    ));
                }
                Ok(())
            }
        }
    }

    pub fn intent_digest(&self) -> RelationshipSourceControlResultV1<String> {
        self.validate_contract()?;
        match self.expected_state {
            RelationshipSourceExpectedStateV1::PristineAbsent { .. } => {
                relationship_canonical_digest(
                    "relationship_source_control_intent_v1",
                    &(
                        &self.operation_id,
                        &self.memory_space_id,
                        &self.relationship_id,
                        &self.mounted_subject_id,
                        &self.counterparty_subject_ids,
                        &self.authority,
                        &self.action,
                    ),
                )
            }
            RelationshipSourceExpectedStateV1::Exact { .. } => {
                relationship_canonical_digest("relationship_source_control_intent_v1", self)
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelationshipSourceControlPlanV1 {
    pub action: RelationshipSourceControlActionV1,
    pub expected_state: RelationshipSourceExpectedStateV1,
    pub actor_subject_id: String,
    pub intent_digest: String,
    pub post_source: RelationshipSourceConstitutionV1,
    pub post_manifest: RelationshipSourceScopeManifestV1,
}

impl RelationshipSourceControlPlanV1 {
    pub fn validate_contract(&self) -> RelationshipSourceControlResultV1<()> {
        relationship_component(&self.actor_subject_id, "actor_subject_id")?;
        relationship_digest(&self.intent_digest, "intent_digest")?;
        self.expected_state.validate_contract()?;
        map_relationship_contract(validate_relationship_source_post_image(
            &self.post_source,
            &self.post_manifest,
        ))?;
        match (&self.action, &self.expected_state) {
            (
                RelationshipSourceControlActionV1::Create,
                RelationshipSourceExpectedStateV1::PristineAbsent { .. },
            ) if self.post_source.revision == 1
                && self.post_source.supersedes_revision.is_none()
                && self.post_source.state == RelationshipSourceStateV1::Active =>
            {
                Ok(())
            }
            (
                RelationshipSourceControlActionV1::UpdateContribution,
                RelationshipSourceExpectedStateV1::Exact {
                    revision,
                    state: RelationshipSourceStateV1::Active,
                    ..
                },
            ) if self.post_source.revision == revision.saturating_add(1)
                && self.post_source.supersedes_revision == Some(*revision)
                && self.post_source.state == RelationshipSourceStateV1::Active =>
            {
                Ok(())
            }
            (
                RelationshipSourceControlActionV1::Archive,
                RelationshipSourceExpectedStateV1::Exact {
                    revision,
                    state: RelationshipSourceStateV1::Active,
                    ..
                },
            ) if self.post_source.revision == revision.saturating_add(1)
                && self.post_source.supersedes_revision == Some(*revision)
                && self.post_source.state == RelationshipSourceStateV1::Archived =>
            {
                Ok(())
            }
            (
                RelationshipSourceControlActionV1::Terminate,
                RelationshipSourceExpectedStateV1::Exact {
                    revision,
                    state: RelationshipSourceStateV1::Active | RelationshipSourceStateV1::Archived,
                    ..
                },
            ) if self.post_source.revision == revision.saturating_add(1)
                && self.post_source.supersedes_revision == Some(*revision)
                && self.post_source.state == RelationshipSourceStateV1::Terminated =>
            {
                Ok(())
            }
            _ => Err(RelationshipSourceControlContractErrorV1::new(
                RelationshipSourceControlErrorKeyV1::RevisionConflict,
                "relationship plan action does not match its exact post-image lineage",
            )),
        }
    }
}

pub fn plan_relationship_source_control(
    intent: &RelationshipSourceControlIntentV1,
    previous_source: Option<&RelationshipSourceConstitutionV1>,
    previous_manifest: Option<&RelationshipSourceScopeManifestV1>,
    recorded_at: u64,
) -> RelationshipSourceControlResultV1<RelationshipSourceControlPlanV1> {
    intent.validate_contract()?;
    let intent_digest = intent.intent_digest()?;
    let (mut post_source, retained_revision_refs) = match &intent.action {
        RelationshipSourceControlIntentActionV1::Create { .. } => {
            if previous_source.is_some() || previous_manifest.is_some() {
                return Err(RelationshipSourceControlContractErrorV1::new(
                    RelationshipSourceControlErrorKeyV1::RevisionConflict,
                    "create cannot consume existing relationship roots",
                ));
            }
            let contribution = build_relationship_contribution(intent, recorded_at)?;
            (
                RelationshipSourceConstitutionV1 {
                    schema_version: SUBJECT_SOUL_SCHEMA_VERSION,
                    memory_space_id: intent.memory_space_id.clone(),
                    relationship_id: intent.relationship_id.clone(),
                    mounted_subject_id: intent.mounted_subject_id.clone(),
                    counterparty_subject_ids: intent.counterparty_subject_ids.clone(),
                    revision: 1,
                    supersedes_revision: None,
                    state: RelationshipSourceStateV1::Active,
                    clauses: contribution.clauses.clone(),
                    contributions: vec![contribution],
                    content_digest: String::new(),
                },
                Vec::new(),
            )
        }
        RelationshipSourceControlIntentActionV1::UpdateContribution { clauses, .. } => {
            let (previous, manifest) =
                validated_relationship_previous(intent, previous_source, previous_manifest)?;
            let mut post = previous.clone();
            post.revision = previous.revision.saturating_add(1);
            post.supersedes_revision = Some(previous.revision);
            let next = build_relationship_contribution(intent, recorded_at)?;
            if !matches!(
                intent.authority,
                RelationshipSourceControlAuthorityV1::HumanUser { .. }
            ) {
                if let Some(prior) = previous.contributions.iter().find(|value| {
                    value.contributor_subject_id == intent.authority.actor_subject_id()
                        && value.provenance.source == intent.authority.source_kind()
                }) {
                    if !clauses.tightens_or_equals(&prior.clauses) {
                        return Err(RelationshipSourceControlContractErrorV1::new(
                            RelationshipSourceControlErrorKeyV1::InvalidClauseMutation,
                            "Agent/System contribution may only tighten its existing floor",
                        ));
                    }
                }
            }
            post.contributions.retain(|value| {
                value.contributor_subject_id != intent.authority.actor_subject_id()
                    || value.provenance.source != intent.authority.source_kind()
            });
            post.contributions.push(next);
            post.contributions.compact_sort_by(|left, right| {
                (left.provenance.source, left.contributor_subject_id.as_str()).cmp(&(
                    right.provenance.source,
                    right.contributor_subject_id.as_str(),
                ))
            });
            post.clauses = aggregate_relationship_contributions(&post.contributions)?;
            let previous_ref = canonical_relationship_source_revision_ref_v1(
                &previous.memory_space_id,
                &previous.relationship_id,
                previous.revision,
            )?;
            (
                post,
                union_sorted(
                    &manifest.retained_revision_refs,
                    std::slice::from_ref(&previous_ref),
                ),
            )
        }
        RelationshipSourceControlIntentActionV1::Archive
        | RelationshipSourceControlIntentActionV1::Terminate => {
            let (previous, manifest) =
                validated_relationship_previous(intent, previous_source, previous_manifest)?;
            if previous.state == RelationshipSourceStateV1::Terminated {
                return Err(RelationshipSourceControlContractErrorV1::new(
                    RelationshipSourceControlErrorKeyV1::Terminated,
                    "terminated relationship source is final",
                ));
            }
            let mut post = previous.clone();
            post.revision = previous.revision.saturating_add(1);
            post.supersedes_revision = Some(previous.revision);
            post.state = match intent.action {
                RelationshipSourceControlIntentActionV1::Archive => {
                    RelationshipSourceStateV1::Archived
                }
                RelationshipSourceControlIntentActionV1::Terminate => {
                    RelationshipSourceStateV1::Terminated
                }
                _ => unreachable!("matched lifecycle actions"),
            };
            let previous_ref = canonical_relationship_source_revision_ref_v1(
                &previous.memory_space_id,
                &previous.relationship_id,
                previous.revision,
            )?;
            (
                post,
                union_sorted(
                    &manifest.retained_revision_refs,
                    std::slice::from_ref(&previous_ref),
                ),
            )
        }
    };
    post_source.refresh_digest().map_err(|error| {
        RelationshipSourceControlContractErrorV1::new(
            RelationshipSourceControlErrorKeyV1::RepairRequired,
            error.reason,
        )
    })?;
    let mut post_manifest = RelationshipSourceScopeManifestV1 {
        schema_version: SUBJECT_SOUL_SCHEMA_VERSION,
        memory_space_id: intent.memory_space_id.clone(),
        relationship_id: intent.relationship_id.clone(),
        current_revision: post_source.revision,
        current_digest: post_source.content_digest.clone(),
        retained_revision_refs,
        closure_digest: String::new(),
    };
    post_manifest.refresh_digest().map_err(|error| {
        RelationshipSourceControlContractErrorV1::new(
            RelationshipSourceControlErrorKeyV1::RepairRequired,
            error.reason,
        )
    })?;
    let post_input = RelationshipSourceControlPostImageInputV1 {
        operation_id: intent.operation_id.clone(),
        memory_space_id: intent.memory_space_id.clone(),
        relationship_id: intent.relationship_id.clone(),
        mounted_subject_id: intent.mounted_subject_id.clone(),
        counterparty_subject_ids: intent.counterparty_subject_ids.clone(),
        expected_state: intent.expected_state.clone(),
        authority: intent.authority.clone(),
        action: intent.action.kind(),
        previous_source: previous_source.cloned().map(Box::new),
        previous_manifest: previous_manifest.cloned().map(Box::new),
        post_source: Box::new(post_source.clone()),
        post_manifest: Box::new(post_manifest.clone()),
    };
    post_input.validate_contract()?;
    let plan = RelationshipSourceControlPlanV1 {
        action: intent.action.kind(),
        expected_state: intent.expected_state.clone(),
        actor_subject_id: intent.authority.actor_subject_id().to_string(),
        intent_digest,
        post_source,
        post_manifest,
    };
    plan.validate_contract()?;
    Ok(plan)
}
