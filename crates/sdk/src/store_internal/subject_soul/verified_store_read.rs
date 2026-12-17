#![allow(unused_imports)]
use super::*;

impl SubjectSoulVerifiedStoreRead {
    /// Bind the turn to the same immutable Soul image used by projection. This
    /// method never reads a newer root and never creates an unseeded root.
    pub(crate) fn turn_source_admission(
        &self,
    ) -> std::result::Result<
        Option<bm_core::memory::SoulTurnSourceAdmissionV1>,
        SubjectSoulStoreFailure,
    > {
        use bm_core::memory::SoulTurnSourceAdmissionV1;
        self.outcome
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::contract)?;
        let admission = match &self.outcome {
            SubjectSoulReadOutcomeV1::ImplicitUnseeded {
                memory_space_id,
                subject_id,
                soul_id,
                closure_certificate_digest,
                ..
            } => {
                if self.head.is_some() || self.manifest.is_some() {
                    return Err(SubjectSoulStoreFailure::repair(
                        "pristine turn admission has persisted roots",
                    ));
                }
                SoulTurnSourceAdmissionV1 {
                    purpose: bm_core::memory::SoulTurnSourcePurposeV1::Growth,
                    owner: SubjectSoulOwnerV1 {
                        memory_space_id: memory_space_id.clone(),
                        subject_id: subject_id.clone(),
                        soul_id: soul_id.clone(),
                    },
                    basis: SubjectSoulExpectedStateV1::PristineAbsent {
                        closure_certificate_digest: closure_certificate_digest.clone(),
                    },
                }
            }
            SubjectSoulReadOutcomeV1::Verified { view }
                if matches!(
                    view.state,
                    SubjectSoulLifecycleStateV1::Active | SubjectSoulLifecycleStateV1::Unseeded
                ) =>
            {
                let head = self.head.as_ref().ok_or_else(|| {
                    SubjectSoulStoreFailure::repair("verified turn admission is missing head")
                })?;
                let manifest = self.manifest.as_ref().ok_or_else(|| {
                    SubjectSoulStoreFailure::repair("verified turn admission is missing manifest")
                })?;
                if head.generation != view.generation
                    || head.state != view.state
                    || head.scope_manifest_digest != manifest.closure_digest
                {
                    return Err(SubjectSoulStoreFailure::repair(
                        "turn admission differs from verified Soul closure",
                    ));
                }
                SoulTurnSourceAdmissionV1 {
                    purpose: manifest
                        .source_review
                        .pending_basis()
                        .map(
                            |basis| bm_core::memory::SoulTurnSourcePurposeV1::SourceReview {
                                basis,
                            },
                        )
                        .unwrap_or(bm_core::memory::SoulTurnSourcePurposeV1::Growth),
                    owner: SubjectSoulOwnerV1 {
                        memory_space_id: head.memory_space_id.clone(),
                        subject_id: head.subject_id.clone(),
                        soul_id: head.soul_id.clone(),
                    },
                    basis: SubjectSoulExpectedStateV1::Exact {
                        generation: head.generation,
                        revision: head.current_revision,
                        lifecycle_state: head.state,
                        head_digest: head.head_digest.clone(),
                        manifest_digest: head.scope_manifest_digest.clone(),
                    },
                }
            }
            _ => return Ok(None),
        };
        admission
            .generation()
            .map_err(SubjectSoulStoreFailure::from_store)?;
        Ok(Some(admission))
    }

    pub(crate) fn relationship_source(
        &self,
        relationship_id: &str,
    ) -> std::result::Result<Option<RelationshipSourceConstitutionV1>, SubjectSoulStoreFailure>
    {
        let source = self
            .relationship_sources
            .get(relationship_id)
            .map(|v| (**v).clone());
        if let Some(source) = &source {
            source
                .validate_contract()
                .map_err(SubjectSoulStoreFailure::contract)?;
        }
        Ok(source)
    }

    pub(super) fn relationship_projection_dependency_preconditions_for_id(
        &self,
        relationship_id: &str,
    ) -> std::result::Result<Vec<StoreJsonPrecondition>, SubjectSoulStoreFailure> {
        let source = self
            .relationship_sources
            .get(relationship_id)
            .ok_or_else(|| {
                SubjectSoulStoreFailure::repair(
                    "relationship projection dependency has no verified current source",
                )
            })?;
        let manifest = self
            .relationship_source_manifests
            .get(relationship_id)
            .ok_or_else(|| {
                SubjectSoulStoreFailure::repair(
                    "relationship projection dependency has no verified current manifest",
                )
            })?;
        validate_relationship_source_post_image(source, manifest)
            .map_err(SubjectSoulStoreFailure::contract)?;
        let source_key = relationship_source_revision_key(
            &source.memory_space_id,
            relationship_id,
            source.revision,
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;
        let manifest_key = super::super::schema::relationship_source_scope_key(
            &manifest.memory_space_id,
            relationship_id,
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;
        Ok(vec![
            StoreJsonPrecondition::Exact {
                namespace: RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
                key: source_key,
                value: bm_core::compact_runtime::json::to_value(source)
                    .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?,
            },
            StoreJsonPrecondition::Exact {
                namespace: RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: manifest_key,
                value: bm_core::compact_runtime::json::to_value(manifest)
                    .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?,
            },
        ])
    }

    pub(crate) fn relationship_projection_purge_preconditions(
        &self,
        purge_addresses: &[bm_core::memory::SubjectSoulManifestAddressV1],
    ) -> std::result::Result<Vec<StoreJsonPrecondition>, SubjectSoulStoreFailure> {
        let head = self.head.as_ref().ok_or_else(|| {
            SubjectSoulStoreFailure::repair(
                "relationship projection purge requires a verified Subject Soul root",
            )
        })?;
        let mut relationship_projection_digests = BTreeMap::new();
        for address in purge_addresses
            .iter()
            .filter(|address| address.namespace == SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE)
        {
            let value = self
                .closure_documents
                .iter()
                .find(|((namespace, key), _)| {
                    namespace == &address.namespace && key == &address.physical_key
                })
                .map(|(_, value)| value)
                .ok_or_else(|| {
                    SubjectSoulStoreFailure::repair(
                        "relationship projection purge address is outside the verified closure",
                    )
                })?;
            let projection: SubjectSoulRelationshipProjectionV1 =
                bm_core::compact_runtime::json::from_value(value.clone()).map_err(|error| {
                    SubjectSoulStoreFailure::repair(format!(
                        "invalid relationship projection purge document: {error}"
                    ))
                })?;
            let canonical_key = subject_soul_relationship_projection_key(
                &projection.memory_space_id,
                &projection.subject_id,
                &projection.soul_id,
                &projection.relationship_id,
                projection.generation,
            )
            .map_err(SubjectSoulStoreFailure::from_store)?;
            if projection.memory_space_id != head.memory_space_id
                || projection.subject_id != head.subject_id
                || projection.soul_id != head.soul_id
                || projection.generation != head.generation
                || canonical_key != address.physical_key
            {
                return Err(SubjectSoulStoreFailure::repair(
                    "relationship projection purge owner/address differs from the verified Soul",
                ));
            }
            match relationship_projection_digests.insert(
                projection.relationship_id.clone(),
                projection.content_digest.clone(),
            ) {
                Some(existing) if existing != projection.content_digest => {
                    return Err(SubjectSoulStoreFailure::repair(
                        "verified Soul contains conflicting projections for one relationship",
                    ));
                }
                _ => {}
            }
        }

        let mut exact = BTreeMap::new();
        for relationship_id in relationship_projection_digests.keys() {
            for dependency in
                self.relationship_projection_dependency_preconditions_for_id(relationship_id)?
            {
                let StoreJsonPrecondition::Exact {
                    namespace,
                    key,
                    value,
                } = dependency
                else {
                    return Err(SubjectSoulStoreFailure::repair(
                        "relationship projection dependency is not Exact CAS",
                    ));
                };
                match exact.insert((namespace, key), value.clone()) {
                    Some(existing) if existing != value => {
                        return Err(SubjectSoulStoreFailure::repair(
                            "relationship projection dependencies conflict on one Store address",
                        ));
                    }
                    _ => {}
                }
            }
        }
        Ok(exact
            .into_iter()
            .map(|((namespace, key), value)| StoreJsonPrecondition::Exact {
                namespace,
                key,
                value,
            })
            .collect())
    }

    pub(crate) fn relationship_runtime_input(
        &self,
        relationship_id: &str,
    ) -> std::result::Result<Option<SubjectSoulRelationshipRuntimeInputV1>, SubjectSoulStoreFailure>
    {
        let Some(source) = self.relationship_source(relationship_id)? else {
            return Ok(None);
        };
        let mut stored_projection = None;
        for ((namespace, _), value) in &self.closure_documents {
            if namespace != SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE {
                continue;
            }
            let projection: SubjectSoulRelationshipProjectionV1 =
                bm_core::compact_runtime::json::from_value(value.clone()).map_err(|error| {
                    SubjectSoulStoreFailure::repair(format!(
                        "invalid relationship projection in verified closure: {error}"
                    ))
                })?;
            if projection.relationship_id != relationship_id {
                continue;
            }
            let exact_owner = self.head.as_ref().is_some_and(|head| {
                projection.memory_space_id == head.memory_space_id
                    && projection.subject_id == head.subject_id
                    && projection.soul_id == head.soul_id
            });
            if !exact_owner || stored_projection.replace(projection).is_some() {
                return Err(SubjectSoulStoreFailure::repair(
                    "relationship projection owner/cardinality is invalid",
                ));
            }
        }
        Ok(Some(SubjectSoulRelationshipRuntimeInputV1 {
            source,
            current_material: self.current_material.clone(),
            stored_projection,
        }))
    }

    pub(crate) fn relationship_projection(
        &self,
        relationship_id: &str,
    ) -> std::result::Result<
        Option<(
            SubjectSoulRelationshipProjectionV1,
            RelationshipSourceConstitutionV1,
        )>,
        SubjectSoulStoreFailure,
    > {
        let projection = self
            .closure_documents
            .iter()
            .find_map(|((namespace, _), value)| {
                if namespace != SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE {
                    return None;
                }
                bm_core::compact_runtime::json::from_value::<SubjectSoulRelationshipProjectionV1>(
                    value.clone(),
                )
                .ok()
                .filter(|projection| projection.relationship_id == relationship_id)
            });
        let Some(projection) = projection else {
            return Ok(None);
        };
        let source = self.relationship_source(relationship_id)?.filter(|source| {
            source.revision == projection.relationship_source_revision
                && source.content_digest == projection.relationship_source_digest
        });
        let Some(source) = source else {
            return Err(SubjectSoulStoreFailure::repair(
                "verified projection has no exact relationship source root",
            ));
        };
        let material = self
            .closure_documents
            .iter()
            .find_map(|((namespace, _), value)| {
                if namespace != SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE {
                    return None;
                }
                bm_core::compact_runtime::json::from_value::<SubjectSoulRevisionMaterialV1>(
                    value.clone(),
                )
                .ok()
                .filter(|material| {
                    material.generation == projection.generation
                        && material.revision == projection.soul_revision
                        && material.content_digest == projection.soul_material_digest
                })
            })
            .ok_or_else(|| {
                SubjectSoulStoreFailure::repair(
                    "verified projection has no exact Subject Soul material root",
                )
            })?;
        projection
            .validate_contract(&source, &material)
            .map_err(SubjectSoulStoreFailure::contract)?;
        Ok(Some((projection, source)))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RelationshipSourceStoreMutationPlan {
    pub(super) expected_state: RelationshipSourceExpectedStateV1,
    pub(super) source: RelationshipSourceConstitutionV1,
    pub(super) batch: StoreMutationBatch,
    pub(super) preconditions: Vec<StoreJsonPrecondition>,
    pub(super) operation: StoreMutationOperationPlan,
    pub(super) durable_result: RelationshipSourceDurableOperationResultV1,
}

pub(super) fn validate_relationship_projection_plan_binding(
    projection_plan: Option<&SubjectSoulRelationshipProjectionPlanV1>,
    relationship_source: &RelationshipSourceConstitutionV1,
    batch: &StoreMutationBatch,
    preconditions: &[StoreJsonPrecondition],
) -> std::result::Result<(), SubjectSoulStoreFailure> {
    let has_soul_projection_mutation = batch.mutations.iter().any(|mutation| match mutation {
        StoreMutation::PutJson { namespace, .. } | StoreMutation::DeleteJson { namespace, .. } => {
            matches!(
                namespace.as_str(),
                SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE
                    | SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE
                    | SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE
            )
        }
        _ => false,
    });
    let (post_head, post_manifest, projection) = match projection_plan {
        None | Some(SubjectSoulRelationshipProjectionPlanV1::NoEffect) => {
            if has_soul_projection_mutation {
                return Err(SubjectSoulStoreFailure::repair(
                    "relationship projection mutations require the exact Core projection plan",
                ));
            }
            return Ok(());
        }
        Some(SubjectSoulRelationshipProjectionPlanV1::Upsert {
            projection,
            post_head,
            post_manifest,
        }) => (
            post_head.as_ref(),
            post_manifest.as_ref(),
            Some(projection.as_ref()),
        ),
        Some(SubjectSoulRelationshipProjectionPlanV1::Delete {
            post_head,
            post_manifest,
        }) => (post_head.as_ref(), post_manifest.as_ref(), None),
    };
    if post_head.memory_space_id != relationship_source.memory_space_id
        || post_head.subject_id != relationship_source.mounted_subject_id
        || post_manifest.memory_space_id != post_head.memory_space_id
        || post_manifest.subject_id != post_head.subject_id
        || post_manifest.soul_id != post_head.soul_id
    {
        return Err(SubjectSoulStoreFailure::repair(
            "relationship projection plan does not belong to the exact Soul/source owner",
        ));
    }
    let soul_root_key = subject_soul_scope_key(
        &post_head.memory_space_id,
        &post_head.subject_id,
        &post_head.soul_id,
    )
    .map_err(SubjectSoulStoreFailure::from_store)?;
    if mutation_put_value(batch, SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, &soul_root_key)?
        != bm_core::compact_runtime::json::to_value(post_head)
            .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?
        || mutation_put_value(batch, SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE, &soul_root_key)?
            != bm_core::compact_runtime::json::to_value(post_manifest)
                .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?
        || !matches!(
            find_precondition(
                preconditions,
                SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
                &soul_root_key
            ),
            Some(StoreJsonPrecondition::Exact { .. })
        )
        || !matches!(
            find_precondition(
                preconditions,
                SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
                &soul_root_key
            ),
            Some(StoreJsonPrecondition::Exact { .. })
        )
    {
        return Err(SubjectSoulStoreFailure::repair(
            "relationship projection plan requires exact prior Soul roots and exact post roots",
        ));
    }

    if let Some(projection) = projection {
        if projection.memory_space_id != relationship_source.memory_space_id
            || projection.subject_id != relationship_source.mounted_subject_id
            || projection.relationship_id != relationship_source.relationship_id
            || projection.relationship_source_revision != relationship_source.revision
            || projection.relationship_source_digest != relationship_source.content_digest
        {
            return Err(SubjectSoulStoreFailure::repair(
                "relationship projection is not bound to the exact post source",
            ));
        }
        let projection_key = subject_soul_relationship_projection_key(
            &projection.memory_space_id,
            &projection.subject_id,
            &projection.soul_id,
            &projection.relationship_id,
            projection.generation,
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;
        if mutation_put_value(
            batch,
            SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE,
            &projection_key,
        )? != bm_core::compact_runtime::json::to_value(projection)
            .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?
            || !post_manifest.entries.iter().any(|entry| {
                entry.namespace == SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE
                    && entry.physical_key == projection_key
                    && entry.content_digest == projection.content_digest
            })
        {
            return Err(SubjectSoulStoreFailure::repair(
                "relationship projection upsert differs from its Core post-image/manifest",
            ));
        }
    } else {
        let deletes = batch
            .mutations
            .iter()
            .filter_map(|mutation| match mutation {
                StoreMutation::DeleteJson { namespace, key, .. }
                    if namespace == SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE =>
                {
                    Some(key)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        let [projection_key] = deletes.as_slice() else {
            return Err(SubjectSoulStoreFailure::repair(
                "relationship projection delete plan requires one exact projection deletion",
            ));
        };
        let Some(StoreJsonPrecondition::Exact { value, .. }) = find_precondition(
            preconditions,
            SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE,
            projection_key,
        ) else {
            return Err(SubjectSoulStoreFailure::repair(
                "relationship projection delete requires exact prior projection CAS",
            ));
        };
        let prior: SubjectSoulRelationshipProjectionV1 =
            bm_core::compact_runtime::json::from_value(value.clone())
                .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?;
        if prior.memory_space_id != relationship_source.memory_space_id
            || prior.subject_id != relationship_source.mounted_subject_id
            || prior.relationship_id != relationship_source.relationship_id
            || post_manifest.entries.iter().any(|entry| {
                entry.namespace == SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE
                    && entry.physical_key == **projection_key
            })
        {
            return Err(SubjectSoulStoreFailure::repair(
                "relationship projection delete is not the exact Core owner closure",
            ));
        }
    }
    Ok(())
}

impl RelationshipSourceStoreMutationPlan {
    pub(crate) fn new(
        control_plan: RelationshipSourceControlPlanV1,
        projection_plan: Option<SubjectSoulRelationshipProjectionPlanV1>,
        mut batch: StoreMutationBatch,
        mut preconditions: Vec<StoreJsonPrecondition>,
        operation: StoreMutationOperationPlan,
    ) -> std::result::Result<Self, SubjectSoulStoreFailure> {
        let operation =
            operation.authorize_subject_soul(SubjectSoulStoreMutationAuthority::issue());
        control_plan
            .validate_contract()
            .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?;
        let RelationshipSourceControlPlanV1 {
            action,
            expected_state,
            actor_subject_id,
            intent_digest,
            post_source: source,
            post_manifest: manifest,
        } = control_plan;
        let mor_intent_digest = canonical_mor_intent_digest_from_core_digest(&intent_digest)
            .map_err(SubjectSoulStoreFailure::from_store)?;
        expected_state
            .validate_contract()
            .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?;
        validate_relationship_source_post_image(&source, &manifest)
            .map_err(SubjectSoulStoreFailure::contract)?;
        validate_relationship_projection_plan_binding(
            projection_plan.as_ref(),
            &source,
            &batch,
            &preconditions,
        )?;
        if batch.scope.memory_space_id != source.memory_space_id
            || batch.scope.subject_id != source.mounted_subject_id
            || operation.identity().memory_space_id() != source.memory_space_id
            || operation.identity().mounted_subject_id() != source.mounted_subject_id
            || operation.identity().actor_subject_id() != actor_subject_id
            || operation.identity().operation_kind()
                != bm_core::memory::MemoryMutationOperationKind::RelationshipControl
            || operation.intent_digest() != mor_intent_digest
        {
            return Err(SubjectSoulStoreFailure::repair(
                "relationship batch/operation scope or MOR intent is not the exact typed control owner",
            ));
        }
        let source_key = relationship_source_revision_key(
            &source.memory_space_id,
            &source.relationship_id,
            source.revision,
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;
        let manifest_key = super::super::schema::relationship_source_scope_key(
            &source.memory_space_id,
            &source.relationship_id,
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;
        if mutation_put_value(
            &batch,
            RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE,
            &source_key,
        )? != bm_core::compact_runtime::json::to_value(&source)
            .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?
            || mutation_put_value(
                &batch,
                RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE,
                &manifest_key,
            )? != bm_core::compact_runtime::json::to_value(&manifest)
                .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?
        {
            return Err(SubjectSoulStoreFailure::repair(
                "relationship typed plan differs from its batch post-image",
            ));
        }
        if !matches!(
            find_precondition(
                &preconditions,
                RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE,
                &source_key
            ),
            Some(StoreJsonPrecondition::Absent { .. })
        ) {
            return Err(expected_state_failure(
                "immutable relationship revision requires Absent CAS",
            ));
        }
        let manifest_precondition = find_precondition(
            &preconditions,
            RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE,
            &manifest_key,
        );
        match &expected_state {
            RelationshipSourceExpectedStateV1::PristineAbsent { .. } => {
                if source.revision != 1
                    || !matches!(
                        manifest_precondition,
                        Some(StoreJsonPrecondition::Absent { .. })
                    )
                {
                    return Err(expected_state_failure(
                        "relationship create requires revision 1 and Absent manifest CAS",
                    ));
                }
            }
            RelationshipSourceExpectedStateV1::Exact {
                revision,
                state,
                source_digest,
                manifest_digest,
            } => {
                let Some(StoreJsonPrecondition::Exact { value, .. }) = manifest_precondition else {
                    return Err(expected_state_failure(
                        "relationship successor requires Exact manifest CAS",
                    ));
                };
                let prior_manifest: RelationshipSourceScopeManifestV1 =
                    bm_core::compact_runtime::json::from_value(value.clone()).map_err(|error| {
                        SubjectSoulStoreFailure::repair(format!(
                            "invalid prior relationship manifest: {error}"
                        ))
                    })?;
                let prior_key = relationship_source_revision_key(
                    &source.memory_space_id,
                    &source.relationship_id,
                    *revision,
                )
                .map_err(SubjectSoulStoreFailure::from_store)?;
                let Some(StoreJsonPrecondition::Exact {
                    value: prior_value, ..
                }) = find_precondition(
                    &preconditions,
                    RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE,
                    &prior_key,
                )
                else {
                    return Err(expected_state_failure(
                        "relationship successor requires Exact prior source CAS",
                    ));
                };
                let prior_source: RelationshipSourceConstitutionV1 =
                    bm_core::compact_runtime::json::from_value(prior_value.clone()).map_err(
                        |error| {
                            SubjectSoulStoreFailure::repair(format!(
                                "invalid prior relationship source: {error}"
                            ))
                        },
                    )?;
                if prior_source.revision != *revision
                    || prior_source.state != *state
                    || prior_source.content_digest != *source_digest
                    || prior_manifest.closure_digest != *manifest_digest
                {
                    return Err(expected_state_failure(
                        "relationship expected state differs from exact source/manifest CAS",
                    ));
                }
            }
        }
        let safe_event_refs = batch
            .mutations
            .iter()
            .filter_map(|mutation| match mutation {
                StoreMutation::AppendEvent { event } => Some(event.event_id.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        let [safe_event_ref] = safe_event_refs.as_slice() else {
            return Err(SubjectSoulStoreFailure::repair(
                "relationship source mutation requires exactly one safe lifecycle event",
            ));
        };
        let receipt_key = operation.identity().storage_key();
        let committed_report = RelationshipSourceControlReportV1 {
            outcome: RelationshipSourceControlOutcomeV1::Committed,
            action,
            revision: source.revision,
            state: source.state,
            source_digest: source.content_digest.clone(),
            manifest_digest: manifest.closure_digest.clone(),
            intent_digest,
            transaction_id: operation.transaction_id().to_string(),
            durable_receipt_ref: receipt_key.clone(),
            safe_event_ref: safe_event_ref.clone(),
            replayed: false,
        };
        let durable_result = RelationshipSourceDurableOperationResultV1::new(
            operation.identity().clone(),
            source.relationship_id.clone(),
            committed_report,
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;
        preconditions.push(StoreJsonPrecondition::Absent {
            namespace: RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE.to_string(),
            key: receipt_key.clone(),
        });
        batch.mutations.push(StoreMutation::PutJson {
            namespace: RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE.to_string(),
            key: receipt_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&durable_result)
                .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?,
            event_kind: super::super::MemoryStoreEventKind::MemoryControl,
            plane: RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE.to_string(),
            record_key: receipt_key,
        });
        Ok(Self {
            expected_state,
            source,
            batch,
            preconditions,
            operation,
            durable_result,
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RelationshipSourceVerifiedStoreRead {
    pub(crate) source: RelationshipSourceConstitutionV1,
    pub(crate) manifest: RelationshipSourceScopeManifestV1,
    pub(crate) receipt: StoreReadReceipt,
}

#[derive(Clone, Debug)]
pub(crate) enum RelationshipSourceStoreMutationOutcome {
    Committed {
        result: RelationshipSourceControlReportV1,
    },
    Replayed {
        result: RelationshipSourceControlReportV1,
    },
}

#[derive(Clone, Debug)]
pub(crate) enum SubjectSoulStoreMutationOutcome {
    Committed {
        result: SubjectSoulMutationReportV1,
        learning_work_enqueued: bool,
    },
    Replayed {
        result: SubjectSoulMutationReportV1,
    },
}

impl SubjectSoulStoreMutationOutcome {
    pub(crate) fn learning_work_enqueued(&self) -> bool {
        matches!(
            self,
            Self::Committed {
                learning_work_enqueued: true,
                ..
            }
        )
    }
}

impl StorePlatform {
    pub(crate) fn preflight_subject_soul_operation(
        &self,
        identity: &bm_core::memory::MemoryMutationOperationIdentity,
        intent_digest: &str,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<Option<SubjectSoulMutationReportV1>, SubjectSoulStoreFailure> {
        let mor_intent_digest = canonical_mor_intent_digest_from_core_digest(intent_digest)
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let result = self.preflight_typed_operation_result::<SubjectSoulDurableOperationResultV1>(
            identity,
            &mor_intent_digest,
            SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE,
            runtime_budget,
        )?;
        result
            .map(|(result, transaction_id)| {
                result
                    .validate_contract()
                    .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?;
                if result.identity != *identity
                    || result.committed_report.transaction_id.as_deref() != Some(&transaction_id)
                {
                    return Err(SubjectSoulStoreFailure::repair(
                        "Soul preflight result identity mismatch",
                    ));
                }
                let mut report = result.committed_report;
                report.outcome = SubjectSoulMutationOutcomeV1::Replayed;
                report.replayed = true;
                report
                    .validate_contract()
                    .map_err(SubjectSoulStoreFailure::contract)?;
                Ok(report)
            })
            .transpose()
    }

    pub(crate) fn preflight_relationship_source_operation(
        &self,
        identity: &bm_core::memory::MemoryMutationOperationIdentity,
        intent_digest: &str,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<Option<RelationshipSourceControlReportV1>, SubjectSoulStoreFailure>
    {
        let mor_intent_digest = canonical_mor_intent_digest_from_core_digest(intent_digest)
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let result = self
            .preflight_typed_operation_result::<RelationshipSourceDurableOperationResultV1>(
                identity,
                &mor_intent_digest,
                RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE,
                runtime_budget,
            )?;
        result
            .map(|(result, transaction_id)| {
                result
                    .validate_contract()
                    .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?;
                if result.identity != *identity
                    || result.committed_report.intent_digest != intent_digest
                    || result.committed_report.transaction_id != transaction_id
                {
                    return Err(SubjectSoulStoreFailure::repair(
                        "relationship preflight result identity/intent mismatch",
                    ));
                }
                let mut report = result.committed_report;
                report.outcome = RelationshipSourceControlOutcomeV1::Replayed;
                report.replayed = true;
                report
                    .validate_contract()
                    .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?;
                Ok(report)
            })
            .transpose()
    }

    pub(super) fn preflight_typed_operation_result<T: DeserializeOwned>(
        &self,
        identity: &bm_core::memory::MemoryMutationOperationIdentity,
        intent_digest: &str,
        result_namespace: &str,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<Option<(T, String)>, SubjectSoulStoreFailure> {
        identity
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::from_store)?;
        runtime_budget
            .validate_for_admission(current_unix_secs())
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let capacity = StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget);
        let key = identity.storage_key();
        let mut session = self
            .engine_for_subject_soul()
            .open_immutable_read_session(capacity)
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let reads = session
            .read_json_known_keys(&[
                (
                    bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                    key.clone(),
                ),
                (
                    bm_core::memory::MEMORY_MUTATION_AUDIT_NAMESPACE.to_string(),
                    key.clone(),
                ),
                (result_namespace.to_string(), key.clone()),
            ])
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let value = |namespace: &str| {
            reads
                .iter()
                .find(|read| read.namespace == namespace && read.key == key)
                .and_then(|read| read.value.as_ref())
        };
        let receipt = value(bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE);
        let audit = value(bm_core::memory::MEMORY_MUTATION_AUDIT_NAMESPACE);
        let result = value(result_namespace);
        match (receipt, audit, result) {
            (None, None, None) => Ok(None),
            (Some(receipt), Some(audit), Some(result)) => {
                let receipt: MemoryMutationReceipt =
                    bm_core::compact_runtime::json::from_value(receipt.clone())
                        .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?;
                let audit: MemoryMutationAuditRecord =
                    bm_core::compact_runtime::json::from_value(audit.clone())
                        .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?;
                receipt
                    .classify_replay(identity, intent_digest)
                    .map_err(SubjectSoulStoreFailure::from_store)?;
                audit
                    .validate_contract()
                    .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?;
                if audit.identity != receipt.identity
                    || audit.intent_digest != receipt.intent_digest
                    || audit.transaction_id != receipt.transaction_id
                    || audit.audit_record_id != receipt.audit_record_id
                {
                    return Err(SubjectSoulStoreFailure::repair(
                        "typed operation preflight receipt/audit closure mismatch",
                    ));
                }
                bm_core::compact_runtime::json::from_value(result.clone())
                    .map(|result| Some((result, receipt.transaction_id)))
                    .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))
            }
            _ => Err(SubjectSoulStoreFailure::repair(
                "typed operation receipt/audit/result must exist together",
            )),
        }
    }

    pub(crate) fn commit_relationship_source_mutation_with_runtime_budget(
        &self,
        plan: RelationshipSourceStoreMutationPlan,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<RelationshipSourceStoreMutationOutcome, SubjectSoulStoreFailure> {
        if let RelationshipSourceExpectedStateV1::PristineAbsent {
            closure_certificate_digest,
        } = &plan.expected_state
        {
            if closure_certificate_digest != self.subject_soul_open_closure_certificate().digest()
                || !self
                    .subject_soul_open_closure_certificate()
                    .proves_zero_relationship_artifacts(
                        &plan.source.memory_space_id,
                        &plan.source.relationship_id,
                    )
            {
                // A committed creation has occupied this address. Only its exact
                // receipt, audit and durable result can satisfy a retry.
                if let Some(result) = self.preflight_relationship_source_operation(
                    &plan.durable_result.identity,
                    &plan.durable_result.committed_report.intent_digest,
                    runtime_budget,
                )? {
                    return Ok(RelationshipSourceStoreMutationOutcome::Replayed { result });
                }
                return Err(expected_state_failure(
                    "pristine relationship source is not proven by the pinned Store-open closure certificate",
                ));
            }
        }
        let expected_result = plan.durable_result.clone();
        let outcome = self
            .commit_memory_mutation_operation_with_runtime_budget(
                plan.batch,
                &plan.preconditions,
                plan.operation,
                runtime_budget,
            )
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let stored_value = self
            .engine_for_subject_soul()
            .read_consistent_known_keys(
                &[(
                    RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE.to_string(),
                    expected_result.identity.storage_key(),
                )],
                &[],
                false,
                StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget),
            )
            .map_err(SubjectSoulStoreFailure::from_store)?
            .json
            .into_iter()
            .next()
            .and_then(|read| read.value)
            .ok_or_else(|| {
                SubjectSoulStoreFailure::repair(
                    "relationship operation is missing its durable safe result",
                )
            })?;
        let stored: RelationshipSourceDurableOperationResultV1 =
            bm_core::compact_runtime::json::from_value(stored_value).map_err(|error| {
                SubjectSoulStoreFailure::repair(format!(
                    "durable relationship operation result is invalid: {error}"
                ))
            })?;
        stored
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::from_store)?;
        if stored.identity != expected_result.identity
            || stored.committed_report.transaction_id
                != expected_result.committed_report.transaction_id
            || stored.committed_report.intent_digest
                != expected_result.committed_report.intent_digest
        {
            return Err(SubjectSoulStoreFailure::repair(
                "durable relationship result conflicts with the typed operation identity",
            ));
        }
        match outcome {
            StoreMutationOperationOutcome::Committed { .. } => {
                Ok(RelationshipSourceStoreMutationOutcome::Committed {
                    result: stored.committed_report,
                })
            }
            StoreMutationOperationOutcome::Replayed { .. } => {
                let mut result = stored.committed_report;
                result.outcome = RelationshipSourceControlOutcomeV1::Replayed;
                result.replayed = true;
                result
                    .validate_contract()
                    .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?;
                Ok(RelationshipSourceStoreMutationOutcome::Replayed { result })
            }
        }
    }

    pub(crate) fn read_verified_relationship_source(
        &self,
        memory_space_id: &str,
        relationship_id: &str,
        revision: Option<u64>,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<RelationshipSourceVerifiedStoreRead, SubjectSoulStoreFailure> {
        runtime_budget
            .validate_for_admission(current_unix_secs())
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let capacity = StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget);
        let mut session = self
            .engine_for_subject_soul()
            .open_immutable_read_session(capacity)
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let manifest_key =
            super::super::schema::relationship_source_scope_key(memory_space_id, relationship_id)
                .map_err(SubjectSoulStoreFailure::from_store)?;
        let manifest_reads = session
            .read_json_known_keys(&[(
                RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE.to_string(),
                manifest_key.clone(),
            )])
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let manifest: RelationshipSourceScopeManifestV1 = decode_required_read(
            &manifest_reads,
            RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE,
            &manifest_key,
        )?;
        manifest
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::contract)?;
        if manifest.memory_space_id != memory_space_id
            || manifest.relationship_id != relationship_id
        {
            return Err(SubjectSoulStoreFailure::repair(
                "relationship manifest is bound to a different owner",
            ));
        }
        let revision = revision.unwrap_or(manifest.current_revision);
        let source_key =
            relationship_source_revision_key(memory_space_id, relationship_id, revision)
                .map_err(SubjectSoulStoreFailure::from_store)?;
        if revision != manifest.current_revision
            && !manifest.retained_revision_refs.contains(&source_key)
        {
            return Err(SubjectSoulStoreFailure::repair(
                "exact relationship revision is outside the retained source closure",
            ));
        }
        let source_reads = session
            .read_json_known_keys(&[(
                RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
                source_key.clone(),
            )])
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let source: RelationshipSourceConstitutionV1 = decode_required_read(
            &source_reads,
            RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE,
            &source_key,
        )?;
        source
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::contract)?;
        if source.memory_space_id != memory_space_id
            || source.relationship_id != relationship_id
            || source.revision != revision
            || (revision == manifest.current_revision
                && source.content_digest != manifest.current_digest)
        {
            return Err(SubjectSoulStoreFailure::repair(
                "relationship source is stale or bound to a different manifest root",
            ));
        }
        let receipt = session
            .receipt()
            .map_err(SubjectSoulStoreFailure::from_store)?;
        Ok(RelationshipSourceVerifiedStoreRead {
            source,
            manifest,
            receipt,
        })
    }

    pub(crate) fn commit_subject_soul_mutation_with_runtime_budget(
        &self,
        plan: SubjectSoulStoreMutationPlan,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<SubjectSoulStoreMutationOutcome, SubjectSoulStoreFailure> {
        if !plan.composite_binding_verified {
            return Err(SubjectSoulStoreFailure::repair(
                "Subject Soul operation has an unverified full owner-plan intent",
            ));
        }
        if let SubjectSoulExpectedStateV1::PristineAbsent {
            closure_certificate_digest,
        } = &plan.expected_state
        {
            if closure_certificate_digest != self.subject_soul_open_closure_certificate().digest()
                || !self
                    .subject_soul_open_closure_certificate()
                    .proves_zero_artifacts(
                        &plan.post_image.head.memory_space_id,
                        &plan.post_image.head.subject_id,
                        &plan.post_image.head.soul_id,
                    )
            {
                // A committed creation has occupied this address. Only its exact
                // receipt, audit and durable result can satisfy a retry.
                if let Some(result) = self.preflight_subject_soul_operation(
                    &plan.durable_result.identity,
                    &plan.full_intent_digest,
                    runtime_budget,
                )? {
                    return Ok(SubjectSoulStoreMutationOutcome::Replayed { result });
                }
                return Err(expected_state_failure(
                    "pristine Subject Soul is not proven by the pinned Store-open closure certificate",
                ));
            }
        }
        let expected_result = plan.durable_result.clone();
        let outcome = self
            .commit_memory_mutation_operation_with_blob_preconditions_and_runtime_budget(
                plan.batch,
                &plan.preconditions,
                &plan.blob_preconditions,
                plan.operation,
                runtime_budget,
            )
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let stored_result = self
            .engine_for_subject_soul()
            .read_consistent_known_keys(
                &[(
                    SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE.to_string(),
                    expected_result.identity.storage_key(),
                )],
                &[],
                false,
                StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget),
            )
            .map_err(SubjectSoulStoreFailure::from_store)?
            .json
            .into_iter()
            .next()
            .and_then(|read| read.value)
            .ok_or_else(|| {
                SubjectSoulStoreFailure::repair(
                    "committed/replayed Soul operation is missing its durable safe result",
                )
            })?;
        let stored_result: SubjectSoulDurableOperationResultV1 =
            bm_core::compact_runtime::json::from_value(stored_result).map_err(|error| {
                SubjectSoulStoreFailure::repair(format!(
                    "durable Soul operation result is invalid: {error}"
                ))
            })?;
        stored_result
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::from_store)?;
        if stored_result.identity != expected_result.identity
            || stored_result.soul_id != expected_result.soul_id
            || stored_result.committed_report.transaction_id
                != expected_result.committed_report.transaction_id
        {
            return Err(SubjectSoulStoreFailure::repair(
                "durable Soul operation result conflicts with the typed operation identity",
            ));
        }
        match outcome {
            StoreMutationOperationOutcome::Committed { report, .. } => {
                Ok(SubjectSoulStoreMutationOutcome::Committed {
                    result: stored_result.committed_report,
                    learning_work_enqueued: report.learning_work_enqueued,
                })
            }
            StoreMutationOperationOutcome::Replayed { .. } => {
                let mut result = stored_result.committed_report;
                result.outcome = SubjectSoulMutationOutcomeV1::Replayed;
                result.replayed = true;
                result
                    .validate_contract()
                    .map_err(SubjectSoulStoreFailure::contract)?;
                Ok(SubjectSoulStoreMutationOutcome::Replayed { result })
            }
        }
    }

    pub(crate) fn read_verified_subject_soul(
        &self,
        memory_space_id: &str,
        soul_id: &str,
        request: &SubjectSoulReadRequestV1,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<SubjectSoulVerifiedStoreRead, SubjectSoulStoreFailure> {
        request
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::contract)?;
        runtime_budget
            .validate_for_admission(current_unix_secs())
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let capacity = StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget);
        let mut session = self
            .engine_for_subject_soul()
            .open_immutable_read_session(capacity)
            .map_err(SubjectSoulStoreFailure::from_store)?;
        read_verified_subject_soul_in_session(
            session.as_mut(),
            memory_space_id,
            &request.target_subject_id,
            soul_id,
            request,
            self.subject_soul_open_closure_certificate(),
        )
    }

    pub(crate) fn read_verified_subject_soul_for_autonomous_cycle(
        &self,
        memory_space_id: &str,
        soul_id: &str,
        request: &SubjectSoulReadRequestV1,
        relationship_id: Option<&str>,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<SubjectSoulVerifiedStoreRead, SubjectSoulStoreFailure> {
        request
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::contract)?;
        runtime_budget
            .validate_for_admission(current_unix_secs())
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let capacity = StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget);
        let mut session = self
            .engine_for_subject_soul()
            .open_immutable_read_session(capacity)
            .map_err(SubjectSoulStoreFailure::from_store)?;
        read_verified_subject_soul_with_relationship_in_session(
            session.as_mut(),
            memory_space_id,
            &request.target_subject_id,
            soul_id,
            request,
            relationship_id,
            self.subject_soul_open_closure_certificate(),
        )
    }
}

pub(super) fn current_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

pub(super) fn subject_soul_session_receipt(
    session: &dyn StoreImmutableReadSession,
    issue_receipt: bool,
) -> std::result::Result<StoreReadReceipt, SubjectSoulStoreFailure> {
    if issue_receipt {
        session
            .receipt()
            .map_err(SubjectSoulStoreFailure::from_store)
    } else {
        Ok(StoreReadReceipt::default())
    }
}

pub(crate) fn read_verified_subject_soul_in_session(
    session: &mut dyn StoreImmutableReadSession,
    memory_space_id: &str,
    subject_id: &str,
    soul_id: &str,
    request: &SubjectSoulReadRequestV1,
    certificate: &StoreOpenClosureCertificate,
) -> std::result::Result<SubjectSoulVerifiedStoreRead, SubjectSoulStoreFailure> {
    read_verified_subject_soul_in_session_with_receipt(
        session,
        memory_space_id,
        subject_id,
        soul_id,
        request,
        certificate,
        true,
    )
}

pub(crate) fn read_verified_subject_soul_with_relationship_in_session(
    session: &mut dyn StoreImmutableReadSession,
    memory_space_id: &str,
    subject_id: &str,
    soul_id: &str,
    request: &SubjectSoulReadRequestV1,
    relationship_id: Option<&str>,
    certificate: &StoreOpenClosureCertificate,
) -> std::result::Result<SubjectSoulVerifiedStoreRead, SubjectSoulStoreFailure> {
    let mut soul = read_verified_subject_soul_in_session_with_receipt(
        session,
        memory_space_id,
        subject_id,
        soul_id,
        request,
        certificate,
        false,
    )?;
    if let Some(relationship_id) = relationship_id {
        if soul.relationship_source(relationship_id)?.is_none() {
            if let Some((source, manifest)) = read_optional_current_relationship_source_in_session(
                session,
                memory_space_id,
                relationship_id,
            )? {
                if source.mounted_subject_id != subject_id {
                    return Err(SubjectSoulStoreFailure::repair(
                        "relationship source is bound to a different mounted Subject Soul",
                    ));
                }
                let source_key = relationship_source_revision_key(
                    memory_space_id,
                    relationship_id,
                    source.revision,
                )
                .map_err(SubjectSoulStoreFailure::from_store)?;
                let manifest_key = super::super::schema::relationship_source_scope_key(
                    memory_space_id,
                    relationship_id,
                )
                .map_err(SubjectSoulStoreFailure::from_store)?;
                soul.closure_documents.extend([
                    (
                        (
                            RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
                            source_key,
                        ),
                        bm_core::compact_runtime::json::to_value(&source)
                            .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?,
                    ),
                    (
                        (
                            RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE.to_string(),
                            manifest_key,
                        ),
                        bm_core::compact_runtime::json::to_value(&manifest)
                            .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?,
                    ),
                ]);
                soul.relationship_sources
                    .insert(relationship_id.to_string(), Box::new(source));
                soul.relationship_source_manifests
                    .insert(relationship_id.to_string(), Box::new(manifest));
            }
        }
    }
    soul.receipt = session
        .receipt()
        .map_err(SubjectSoulStoreFailure::from_store)?;
    Ok(soul)
}

#[inline(never)]
pub(super) fn read_verified_subject_soul_in_session_with_receipt(
    session: &mut dyn StoreImmutableReadSession,
    memory_space_id: &str,
    subject_id: &str,
    soul_id: &str,
    request: &SubjectSoulReadRequestV1,
    certificate: &StoreOpenClosureCertificate,
    issue_receipt: bool,
) -> std::result::Result<SubjectSoulVerifiedStoreRead, SubjectSoulStoreFailure> {
    let scope_key = subject_soul_scope_key(memory_space_id, subject_id, soul_id)
        .map_err(SubjectSoulStoreFailure::from_store)?;
    let roots = session
        .read_json_known_keys(&[
            (
                SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                scope_key.clone(),
            ),
            (
                SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                scope_key.clone(),
            ),
        ])
        .map_err(SubjectSoulStoreFailure::from_store)?;
    let root_value = |namespace: &str| {
        roots
            .iter()
            .find(|read| read.namespace == namespace && read.key == scope_key)
            .and_then(|read| read.value.as_ref())
    };
    let (head_value, manifest_value) = (
        root_value(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE),
        root_value(SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE),
    );
    if head_value.is_none() && manifest_value.is_none() {
        if !matches!(request.selector, SubjectSoulReadSelectorV1::Current)
            || !certificate.proves_zero_artifacts(memory_space_id, subject_id, soul_id)
        {
            return Err(SubjectSoulStoreFailure::repair(
                "pristine Subject Soul exact read is unavailable without persisted roots",
            ));
        }
        let outcome = SubjectSoulReadOutcomeV1::ImplicitUnseeded {
            memory_space_id: memory_space_id.to_string(),
            subject_id: subject_id.to_string(),
            soul_id: soul_id.to_string(),
            generation: 1,
            closure_certificate_digest: certificate.digest().to_string(),
        };
        outcome
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::contract)?;
        let receipt = subject_soul_session_receipt(session, issue_receipt)?;
        return Ok(SubjectSoulVerifiedStoreRead {
            outcome,
            head: None,
            manifest: None,
            selected_material: None,
            current_material: None,
            current_core: None,
            current_core_document: None,
            current_ledger: None,
            current_ledger_document: None,
            closure_documents: Vec::new(),
            relationship_sources: BTreeMap::new(),
            relationship_source_manifests: BTreeMap::new(),
            receipt,
        });
    }
    let (Some(head_value), Some(manifest_value)) = (head_value, manifest_value) else {
        return Err(SubjectSoulStoreFailure::repair(
            "Subject Soul lifecycle head/manifest root is partially missing",
        ));
    };
    let head: SubjectSoulLifecycleHeadV1 =
        bm_core::compact_runtime::json::from_value(head_value.clone()).map_err(|error| {
            SubjectSoulStoreFailure::repair(format!("invalid Soul head: {error}"))
        })?;
    let manifest: SubjectSoulScopeManifestV1 =
        bm_core::compact_runtime::json::from_value(manifest_value.clone()).map_err(|error| {
            SubjectSoulStoreFailure::repair(format!("invalid Soul manifest: {error}"))
        })?;
    head.validate_contract()
        .map_err(SubjectSoulStoreFailure::contract)?;
    manifest
        .validate_contract()
        .map_err(SubjectSoulStoreFailure::contract)?;
    if head.memory_space_id != memory_space_id
        || head.subject_id != subject_id
        || head.soul_id != soul_id
        || manifest.memory_space_id != memory_space_id
        || manifest.subject_id != subject_id
        || manifest.soul_id != soul_id
        || head.scope_manifest_digest != manifest.closure_digest
    {
        return Err(SubjectSoulStoreFailure::repair(
            "verified read roots are bound to a different Subject Soul owner",
        ));
    }
    let selected_material_ref = match &request.selector {
        SubjectSoulReadSelectorV1::Current => head.current_revision.map(|revision| {
            (
                head.generation,
                revision,
                head.current_material_digest.clone().unwrap_or_default(),
            )
        }),
        SubjectSoulReadSelectorV1::Exact {
            generation,
            revision,
            material_digest,
        } => Some((*generation, *revision, material_digest.clone())),
    };
    let selected_material_address = selected_material_ref
        .as_ref()
        .map(|(generation, revision, _)| {
            subject_soul_revision_material_key(
                memory_space_id,
                subject_id,
                soul_id,
                *generation,
                *revision,
            )
        })
        .transpose()
        .map_err(SubjectSoulStoreFailure::from_store)?;
    if let (Some((generation, revision, digest)), Some(key)) = (
        selected_material_ref.as_ref(),
        selected_material_address.as_ref(),
    ) {
        let selected_raw_is_owned = manifest.entries.iter().any(|entry| {
            entry.namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE
                && entry.physical_key == *key
                && entry.content_digest == *digest
        }) || head.retained_revision_refs.contains(key);
        if !selected_raw_is_owned {
            if matches!(request.selector, SubjectSoulReadSelectorV1::Exact { .. }) {
                return read_terminated_subject_soul_in_session(
                    session,
                    &head,
                    &manifest,
                    &scope_key,
                    TerminatedSubjectSoulSelector {
                        generation: *generation,
                        revision: *revision,
                        material_digest: digest,
                    },
                    issue_receipt,
                );
            }
            return Err(SubjectSoulStoreFailure::repair(
                "current Soul material is outside the exact owner closure",
            ));
        }
    }
    let mut closure_addresses = manifest
        .entries
        .iter()
        .map(|entry| (entry.namespace.clone(), entry.physical_key.clone()))
        .collect_btree_set();
    if let Some(key) = selected_material_address.as_ref() {
        closure_addresses.insert((
            SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
            key.clone(),
        ));
    }
    for key in &head.retained_revision_refs {
        closure_addresses.insert((
            SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
            key.clone(),
        ));
    }
    for key in &head.retained_tombstone_refs {
        closure_addresses.insert((
            SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE.to_string(),
            key.clone(),
        ));
    }
    for entry in &manifest.entries {
        for source in &entry.source_lineage {
            if manifest.source_review.withdrawn_sources.contains(source) {
                continue;
            }
            closure_addresses.insert(
                subject_soul_source_address(source).map_err(SubjectSoulStoreFailure::from_store)?,
            );
        }
    }
    let closure_reads = session
        .read_json_known_keys(&closure_addresses.into_iter().collect::<Vec<_>>())
        .map_err(SubjectSoulStoreFailure::from_store)?;
    let mut closure_map = bm_core::compact_runtime::btree_map([
        (
            (
                SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                scope_key.clone(),
            ),
            bm_core::compact_runtime::json::to_value(&head).map_err(|error| {
                SubjectSoulStoreFailure::repair(format!("cannot encode verified head: {error}"))
            })?,
        ),
        (
            (
                SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                scope_key.clone(),
            ),
            bm_core::compact_runtime::json::to_value(&manifest).map_err(|error| {
                SubjectSoulStoreFailure::repair(format!("cannot encode verified manifest: {error}"))
            })?,
        ),
    ]);
    for read in &closure_reads {
        let value = read.value.clone().ok_or_else(|| {
            SubjectSoulStoreFailure::repair(format!(
                "manifest-owned document is missing: {}/{}",
                read.namespace, read.key
            ))
        })?;
        closure_map.insert((read.namespace.clone(), read.key.clone()), value);
    }
    let relationship_addresses = closure_reads
        .iter()
        .filter(|read| read.namespace == SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE)
        .map(|read| {
            let projection: SubjectSoulRelationshipProjectionV1 = read
                .value
                .as_ref()
                .ok_or_else(|| SubjectSoulStoreFailure::repair("projection disappeared"))
                .and_then(|value| {
                    bm_core::compact_runtime::json::from_value(value.clone()).map_err(|error| {
                        SubjectSoulStoreFailure::repair(format!(
                            "invalid relationship projection: {error}"
                        ))
                    })
                })?;
            Ok::<_, SubjectSoulStoreFailure>([
                (
                    RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
                    relationship_source_revision_key(
                        &projection.memory_space_id,
                        &projection.relationship_id,
                        projection.relationship_source_revision,
                    )
                    .map_err(SubjectSoulStoreFailure::from_store)?,
                ),
                (
                    RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE.to_string(),
                    super::super::schema::relationship_source_scope_key(
                        &projection.memory_space_id,
                        &projection.relationship_id,
                    )
                    .map_err(SubjectSoulStoreFailure::from_store)?,
                ),
            ])
        })
        .collect::<std::result::Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .collect_btree_set();
    if !relationship_addresses.is_empty() {
        let relationship_reads = session
            .read_json_known_keys(&relationship_addresses.into_iter().collect::<Vec<_>>())
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let mut retained_addresses = BTreeSet::new();
        for read in relationship_reads {
            let value = read.value.ok_or_else(|| {
                SubjectSoulStoreFailure::repair(format!(
                    "relationship root is missing: {}/{}",
                    read.namespace, read.key
                ))
            })?;
            if read.namespace == RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE {
                let relationship_manifest: RelationshipSourceScopeManifestV1 =
                    bm_core::compact_runtime::json::from_value(value.clone()).map_err(|error| {
                        SubjectSoulStoreFailure::repair(format!(
                            "invalid relationship manifest: {error}"
                        ))
                    })?;
                let current_address = (
                    RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
                    relationship_source_revision_key(
                        &relationship_manifest.memory_space_id,
                        &relationship_manifest.relationship_id,
                        relationship_manifest.current_revision,
                    )
                    .map_err(SubjectSoulStoreFailure::from_store)?,
                );
                if !closure_map.contains_key(&current_address) {
                    retained_addresses.insert(current_address);
                }
                for key in &relationship_manifest.retained_revision_refs {
                    let address = (
                        RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
                        key.clone(),
                    );
                    if !closure_map.contains_key(&address) {
                        retained_addresses.insert(address);
                    }
                }
            }
            closure_map.insert((read.namespace, read.key), value);
        }
        if !retained_addresses.is_empty() {
            for read in session
                .read_json_known_keys(&retained_addresses.into_iter().collect::<Vec<_>>())
                .map_err(SubjectSoulStoreFailure::from_store)?
            {
                let value = read.value.ok_or_else(|| {
                    SubjectSoulStoreFailure::repair(format!(
                        "retained relationship root is missing: {}/{}",
                        read.namespace, read.key
                    ))
                })?;
                closure_map.insert((read.namespace, read.key), value);
            }
        }
    }
    let mut historical_sources = BTreeSet::new();
    for ((namespace, _), value) in &closure_map {
        if namespace != SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE {
            continue;
        }
        let material: SubjectSoulRevisionMaterialV1 =
            decode_value(value).map_err(SubjectSoulStoreFailure::from_store)?;
        if manifest.source_review.denies_revision(&material) {
            continue;
        }
        for source in &material.source_lineage {
            let address =
                subject_soul_source_address(source).map_err(SubjectSoulStoreFailure::from_store)?;
            if !closure_map.contains_key(&address) {
                historical_sources.insert(address);
            }
        }
    }
    if !historical_sources.is_empty() {
        for read in session
            .read_json_known_keys(&historical_sources.into_iter().collect::<Vec<_>>())
            .map_err(SubjectSoulStoreFailure::from_store)?
        {
            let value = read.value.ok_or_else(|| {
                SubjectSoulStoreFailure::repair("retained revision source missing")
            })?;
            closure_map.insert((read.namespace, read.key), value);
        }
    }
    let persona_items = subject_soul_persona_item_addresses(&closure_map)
        .map_err(SubjectSoulStoreFailure::from_store)?;
    if !persona_items.is_empty() {
        for read in session
            .read_json_known_keys(&persona_items)
            .map_err(SubjectSoulStoreFailure::from_store)?
        {
            if let Some(value) = read.value {
                closure_map.insert((read.namespace, read.key), value);
            }
        }
    }
    validate_subject_soul_closure_map(&closure_map).map_err(SubjectSoulStoreFailure::from_store)?;
    let selected_material = if let (Some((_, _, digest)), Some(key)) = (
        selected_material_ref.as_ref(),
        selected_material_address.as_ref(),
    ) {
        let value = closure_map
            .get(&(
                SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
                key.clone(),
            ))
            .ok_or_else(|| SubjectSoulStoreFailure::repair("selected material is missing"))?;
        let material: SubjectSoulRevisionMaterialV1 =
            bm_core::compact_runtime::json::from_value(value.clone()).map_err(|error| {
                SubjectSoulStoreFailure::repair(format!("invalid selected material: {error}"))
            })?;
        if &material.content_digest != digest {
            return Err(SubjectSoulStoreFailure::repair(
                "exact Soul material digest differs from the selector/root",
            ));
        }
        Some(material)
    } else {
        None
    };
    let mut current_core = None;
    let mut current_core_document = None;
    let mut current_ledger = None;
    let mut current_ledger_document = None;
    for entry in &manifest.entries {
        if entry.revision != head.current_revision {
            continue;
        }
        let Some(value) = closure_map.get(&(entry.namespace.clone(), entry.physical_key.clone()))
        else {
            continue;
        };
        if entry.namespace == "self_authored_core" {
            let envelope: SubjectSoulOwnedDocumentV1 =
                bm_core::compact_runtime::json::from_value(value.clone())
                    .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?;
            current_core = Some(
                bm_core::compact_runtime::json::from_value(envelope.body.clone()).map_err(
                    |error| {
                        SubjectSoulStoreFailure::repair(format!("invalid current Core: {error}"))
                    },
                )?,
            );
            current_core_document = Some(envelope);
        } else if entry.namespace == "core_revision_ledger" {
            let envelope: SubjectSoulOwnedDocumentV1 =
                bm_core::compact_runtime::json::from_value(value.clone())
                    .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?;
            current_ledger = Some(
                bm_core::compact_runtime::json::from_value::<CoreRevisionLedger>(
                    envelope.body.clone(),
                )
                .map_err(|error| {
                    SubjectSoulStoreFailure::repair(format!("invalid current Core ledger: {error}"))
                })?,
            );
            current_ledger_document = Some(envelope);
        }
    }
    let current_material = head.current_revision.and_then(|revision| {
        closure_map.values().find_map(|value| {
            bm_core::compact_runtime::json::from_value::<SubjectSoulRevisionMaterialV1>(
                value.clone(),
            )
            .ok()
            .filter(|material| {
                material.generation == head.generation && material.revision == revision
            })
        })
    });
    SubjectSoulVerifiedSnapshotV1 {
        head: head.clone(),
        manifest: manifest.clone(),
        current_material: current_material.clone(),
        current_core: current_core.clone(),
        current_core_document: current_core_document.clone(),
        current_revision_ledger: current_ledger.clone(),
        current_revision_ledger_document: current_ledger_document.clone(),
    }
    .validate_contract()
    .map_err(SubjectSoulStoreFailure::contract)?;
    let historical_exact = matches!(request.selector, SubjectSoulReadSelectorV1::Exact { .. });
    let view_state = if historical_exact && selected_material.is_some() {
        SubjectSoulLifecycleStateV1::Active
    } else {
        head.state
    };
    let view = VerifiedSubjectSoulReadViewV1 {
        memory_space_id: head.memory_space_id.clone(),
        subject_id: head.subject_id.clone(),
        soul_id: head.soul_id.clone(),
        state: view_state,
        generation: selected_material
            .as_ref()
            .map_or(head.generation, |value| value.generation),
        revision: selected_material.as_ref().map(|value| value.revision),
        material_digest: selected_material
            .as_ref()
            .map(|value| value.content_digest.clone()),
        origin: selected_material
            .as_ref()
            .map(|value| value.provenance.origin),
        requested_view: request.view,
        source_read_availability: if selected_material
            .as_ref()
            .is_some_and(|material| manifest.source_review.denies_revision(material))
        {
            bm_core::memory::SubjectSoulSourceReadAvailabilityV1::RevisionSourceWithdrawn
        } else if let Some(basis) = manifest.source_review.pending_basis() {
            bm_core::memory::SubjectSoulSourceReadAvailabilityV1::SourceReviewPending { basis }
        } else {
            bm_core::memory::SubjectSoulSourceReadAvailabilityV1::Available
        },
        runtime_private_core: (matches!(request.view, SubjectSoulReadViewV1::RuntimePrivate)
            && !manifest.source_review.requires_review()
            && selected_material
                .as_ref()
                .is_none_or(|material| !manifest.source_review.denies_revision(material)))
        .then(|| selected_material.as_ref().map(|value| value.core.clone()))
        .flatten(),
        governed_disclosure: None,
        head_digest: head.head_digest.clone(),
        manifest_digest: manifest.closure_digest.clone(),
    };
    view.validate_contract()
        .map_err(SubjectSoulStoreFailure::contract)?;
    let receipt = subject_soul_session_receipt(session, issue_receipt)?;
    let closure_documents = closure_map.into_iter().collect::<Vec<_>>();
    let VerifiedRelationshipRoots {
        sources: relationship_sources,
        manifests: relationship_source_manifests,
    } = relationship_roots_from_closure(&closure_documents)?;
    Ok(SubjectSoulVerifiedStoreRead {
        outcome: SubjectSoulReadOutcomeV1::Verified {
            view: Box::new(view),
        },
        head: Some(head),
        manifest: Some(manifest),
        selected_material,
        current_material,
        current_core,
        current_core_document,
        current_ledger,
        current_ledger_document,
        closure_documents,
        relationship_sources,
        relationship_source_manifests,
        receipt,
    })
}

pub(super) struct TerminatedSubjectSoulSelector<'a> {
    pub(super) generation: u64,
    pub(super) revision: u64,
    pub(super) material_digest: &'a str,
}
