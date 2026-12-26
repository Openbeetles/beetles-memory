#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

impl MemoryRuntime {
    pub(super) fn control_relationship_source_internal(
        &self,
        intent: RelationshipSourceControlIntentV1,
    ) -> RelationshipSourceSdkResult<RelationshipSourceControlReportV1> {
        let operation = RelationshipSourceSdkOperation::Control;
        self.ensure_subject_authority().map_err(|_| {
            relationship_source_sdk_error(
                operation,
                RelationshipSourceControlErrorKeyV1::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            )
        })?;
        intent.validate_contract().map_err(|error| {
            relationship_source_sdk_error(
                operation,
                error.key,
                relationship_source_error_disposition(error.key),
            )
        })?;
        self.ensure_relationship_intent_membership(&intent, operation)?;
        let intent_digest = intent.intent_digest().map_err(|error| {
            relationship_source_sdk_error(
                operation,
                error.key,
                relationship_source_error_disposition(error.key),
            )
        })?;
        let identity = self
            .mounted_operation_identity(
                &intent.operation_id,
                &intent.mounted_subject_id,
                intent.authority.actor_subject_id(),
                MemoryMutationOperationKind::RelationshipControl,
            )
            .map_err(|_| {
                relationship_source_sdk_error(
                    operation,
                    RelationshipSourceControlErrorKeyV1::OperationConflict,
                    SoulGovernanceSdkErrorDisposition::OperationConflict,
                )
            })?;
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            relationship_source_sdk_error(
                operation,
                RelationshipSourceControlErrorKeyV1::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            )
        })?;
        let runtime_budget = self.runtime_budget();
        if let Some(report) = store
            .preflight_relationship_source_operation(&identity, &intent_digest, &runtime_budget)
            .map_err(|error| map_relationship_source_store_failure(operation, error))?
        {
            return Ok(report);
        }

        let previous = match &intent.expected_state {
            RelationshipSourceExpectedStateV1::PristineAbsent {
                closure_certificate_digest,
            } => {
                let certificate = store.subject_soul_open_closure_certificate();
                if closure_certificate_digest != certificate.digest()
                    || !certificate.proves_zero_relationship_artifacts(
                        &intent.memory_space_id,
                        &intent.relationship_id,
                    )
                {
                    return Err(relationship_source_sdk_error(
                        operation,
                        RelationshipSourceControlErrorKeyV1::RevisionConflict,
                        SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
                    ));
                }
                None
            }
            RelationshipSourceExpectedStateV1::Exact {
                revision,
                state,
                source_digest,
                manifest_digest,
            } => {
                let read = store
                    .read_verified_relationship_source(
                        &intent.memory_space_id,
                        &intent.relationship_id,
                        Some(*revision),
                        &runtime_budget,
                    )
                    .map_err(|error| map_relationship_source_store_failure(operation, error))?;
                self.ensure_relationship_source_membership(&read.source, operation)?;
                if read.source.revision != *revision
                    || read.source.state != *state
                    || read.source.content_digest != *source_digest
                    || read.manifest.current_revision != *revision
                    || read.manifest.closure_digest != *manifest_digest
                {
                    return Err(relationship_source_sdk_error(
                        operation,
                        RelationshipSourceControlErrorKeyV1::RevisionConflict,
                        SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
                    ));
                }
                Some(read)
            }
        };
        let planned_at = self.config.clock.now_secs();
        let plan = plan_relationship_source_control(
            &intent,
            previous.as_ref().map(|read| &read.source),
            previous.as_ref().map(|read| &read.manifest),
            planned_at,
        )
        .map_err(|error| {
            relationship_source_sdk_error(
                operation,
                error.key,
                relationship_source_error_disposition(error.key),
            )
        })?;
        let source_key = relationship_source_revision_key(
            &intent.memory_space_id,
            &intent.relationship_id,
            plan.post_source.revision,
        )
        .map_err(|_| relationship_source_repair_error(operation))?;
        let manifest_key =
            relationship_source_scope_key(&intent.memory_space_id, &intent.relationship_id)
                .map_err(|_| relationship_source_repair_error(operation))?;
        let source_value = serde_json::to_value(&plan.post_source)
            .map_err(|_| relationship_source_repair_error(operation))?;
        let manifest_value = serde_json::to_value(&plan.post_manifest)
            .map_err(|_| relationship_source_repair_error(operation))?;
        let mut soul_projection_mutations = Vec::new();
        let mut soul_projection_preconditions = Vec::new();
        let soul_projection_plan = {
            let soul_id = self
                .subject_soul_id_for_target(
                    &intent.mounted_subject_id,
                    SubjectSoulSdkOperation::Project,
                )
                .map_err(|_| relationship_source_repair_error(operation))?;
            let soul_read = store
                .read_verified_subject_soul(
                    &intent.memory_space_id,
                    &soul_id,
                    &SubjectSoulReadRequestV1 {
                        target_subject_id: intent.mounted_subject_id.clone(),
                        selector: SubjectSoulReadSelectorV1::Current,
                        view: SubjectSoulReadViewV1::RuntimePrivate,
                    },
                    &runtime_budget,
                )
                .map_err(|error| map_relationship_source_store_failure(operation, error))?;
            match &soul_read.outcome {
                SubjectSoulReadOutcomeV1::ImplicitUnseeded { .. }
                | SubjectSoulReadOutcomeV1::TerminatedGeneration { .. } => None,
                SubjectSoulReadOutcomeV1::Verified { .. } => {
                    let snapshot = self
                        .subject_soul_snapshot_from_read(
                            &soul_read,
                            SubjectSoulSdkOperation::Project,
                        )
                        .map_err(|_| relationship_source_repair_error(operation))?;
                    let projection_key = subject_soul_relationship_projection_key(
                        &intent.memory_space_id,
                        &intent.mounted_subject_id,
                        &soul_id,
                        &intent.relationship_id,
                        snapshot.head.generation,
                    )
                    .map_err(|_| relationship_source_repair_error(operation))?;
                    let projection_address = SubjectSoulManifestAddressV1 {
                        namespace: SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE.to_string(),
                        physical_key: projection_key.clone(),
                    };
                    let existing = soul_read
                        .relationship_projection(&intent.relationship_id)
                        .map_err(|error| map_relationship_source_store_failure(operation, error))?
                        .map(|(projection, _)| projection);
                    let privacy_ceiling = if self.config.privacy_policy.prompt_projection_allowed {
                        bm_core::memory::RelationshipDisclosureCeilingV1::GovernedSummary
                    } else {
                        bm_core::memory::RelationshipDisclosureCeilingV1::None
                    };
                    let projection_plan = plan_subject_soul_relationship_projection_v1(
                        &snapshot,
                        &plan.post_source,
                        &plan.post_manifest,
                        existing.as_ref(),
                        &projection_address,
                        privacy_ceiling,
                        bm_core::memory::RelationshipDisclosureCeilingV1::GovernedSummary,
                        planned_at,
                    )
                    .map_err(|_| relationship_source_repair_error(operation))?;
                    match &projection_plan {
                        SubjectSoulRelationshipProjectionPlanV1::NoEffect => {}
                        SubjectSoulRelationshipProjectionPlanV1::Upsert {
                            projection,
                            post_head,
                            post_manifest,
                        } => {
                            soul_projection_preconditions.extend([
                                StoreJsonPrecondition::Exact {
                                    namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                                    key: subject_soul_scope_key(
                                        &post_head.memory_space_id,
                                        &post_head.subject_id,
                                        &post_head.soul_id,
                                    )
                                    .map_err(|_| relationship_source_repair_error(operation))?,
                                    value: serde_json::to_value(&snapshot.head)
                                        .map_err(|_| relationship_source_repair_error(operation))?,
                                },
                                StoreJsonPrecondition::Exact {
                                    namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                                    key: subject_soul_scope_key(
                                        &post_head.memory_space_id,
                                        &post_head.subject_id,
                                        &post_head.soul_id,
                                    )
                                    .map_err(|_| relationship_source_repair_error(operation))?,
                                    value: serde_json::to_value(&snapshot.manifest)
                                        .map_err(|_| relationship_source_repair_error(operation))?,
                                },
                            ]);
                            soul_projection_preconditions.push(match existing.as_ref() {
                                Some(prior) => StoreJsonPrecondition::Exact {
                                    namespace: SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE
                                        .to_string(),
                                    key: projection_key.clone(),
                                    value: serde_json::to_value(prior)
                                        .map_err(|_| relationship_source_repair_error(operation))?,
                                },
                                None => StoreJsonPrecondition::Absent {
                                    namespace: SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE
                                        .to_string(),
                                    key: projection_key.clone(),
                                },
                            });
                            let soul_key = subject_soul_scope_key(
                                &post_head.memory_space_id,
                                &post_head.subject_id,
                                &post_head.soul_id,
                            )
                            .map_err(|_| relationship_source_repair_error(operation))?;
                            soul_projection_mutations.extend([
                                StoreMutation::PutJson {
                                    namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                                    key: soul_key.clone(),
                                    value: serde_json::to_value(post_head.as_ref())
                                        .map_err(|_| relationship_source_repair_error(operation))?,
                                    event_kind: MemoryStoreEventKind::MemoryControl,
                                    plane: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                                    record_key: soul_key.clone(),
                                },
                                StoreMutation::PutJson {
                                    namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                                    key: soul_key.clone(),
                                    value: serde_json::to_value(post_manifest.as_ref())
                                        .map_err(|_| relationship_source_repair_error(operation))?,
                                    event_kind: MemoryStoreEventKind::MemoryControl,
                                    plane: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                                    record_key: soul_key,
                                },
                                StoreMutation::PutJson {
                                    namespace: SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE
                                        .to_string(),
                                    key: projection_key.clone(),
                                    value: serde_json::to_value(projection.as_ref())
                                        .map_err(|_| relationship_source_repair_error(operation))?,
                                    event_kind: MemoryStoreEventKind::MemoryControl,
                                    plane: SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE
                                        .to_string(),
                                    record_key: projection_key,
                                },
                            ]);
                        }
                        SubjectSoulRelationshipProjectionPlanV1::Delete {
                            post_head,
                            post_manifest,
                        } => {
                            let prior = existing
                                .as_ref()
                                .ok_or_else(|| relationship_source_repair_error(operation))?;
                            let soul_key = subject_soul_scope_key(
                                &post_head.memory_space_id,
                                &post_head.subject_id,
                                &post_head.soul_id,
                            )
                            .map_err(|_| relationship_source_repair_error(operation))?;
                            soul_projection_preconditions.extend([
                                StoreJsonPrecondition::Exact {
                                    namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                                    key: soul_key.clone(),
                                    value: serde_json::to_value(&snapshot.head)
                                        .map_err(|_| relationship_source_repair_error(operation))?,
                                },
                                StoreJsonPrecondition::Exact {
                                    namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                                    key: soul_key.clone(),
                                    value: serde_json::to_value(&snapshot.manifest)
                                        .map_err(|_| relationship_source_repair_error(operation))?,
                                },
                                StoreJsonPrecondition::Exact {
                                    namespace: SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE
                                        .to_string(),
                                    key: projection_key.clone(),
                                    value: serde_json::to_value(prior)
                                        .map_err(|_| relationship_source_repair_error(operation))?,
                                },
                            ]);
                            soul_projection_mutations.extend([
                                StoreMutation::PutJson {
                                    namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                                    key: soul_key.clone(),
                                    value: serde_json::to_value(post_head.as_ref())
                                        .map_err(|_| relationship_source_repair_error(operation))?,
                                    event_kind: MemoryStoreEventKind::MemoryControl,
                                    plane: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                                    record_key: soul_key.clone(),
                                },
                                StoreMutation::PutJson {
                                    namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                                    key: soul_key.clone(),
                                    value: serde_json::to_value(post_manifest.as_ref())
                                        .map_err(|_| relationship_source_repair_error(operation))?,
                                    event_kind: MemoryStoreEventKind::MemoryControl,
                                    plane: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                                    record_key: soul_key,
                                },
                                StoreMutation::DeleteJson {
                                    namespace: SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE
                                        .to_string(),
                                    key: projection_key.clone(),
                                    event_kind: MemoryStoreEventKind::MemoryControl,
                                    plane: SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE
                                        .to_string(),
                                    record_key: projection_key,
                                },
                            ]);
                        }
                    }
                    Some(projection_plan)
                }
            }
        };
        let operation_plan = StoreMutationOperationPlan::new(
            identity.clone(),
            canonical_mor_intent_digest_from_core_digest(&plan.intent_digest)
                .map_err(|_| relationship_source_repair_error(operation))?,
            MemoryMutationEffect::Changed,
            2 + soul_projection_mutations.len(),
            plan.actor_subject_id.clone(),
            planned_at,
        )
        .map_err(|_| relationship_source_repair_error(operation))?;
        let transaction_id = operation_plan.transaction_id().to_string();
        let event_id = format!("relationship-source-event:{}", identity.storage_key());
        let scope = self.memory_write_transaction_scope();
        let event = MemoryStoreEvent::new(
            &event_id,
            MemoryStoreEventKind::MemoryControl,
            scope.clone(),
            planned_at,
        )
        .with_plane(RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE)
        .with_record_key(&source_key)
        .with_content_hash(&plan.post_source.content_digest)
        .with_payload("relationship_id", intent.relationship_id.clone())
        .with_payload("revision", plan.post_source.revision.to_string())
        .with_payload(
            "state",
            format!("{:?}", plan.post_source.state).to_ascii_lowercase(),
        );
        let mut preconditions = vec![StoreJsonPrecondition::Absent {
            namespace: RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
            key: source_key.clone(),
        }];
        match previous.as_ref() {
            None => preconditions.push(StoreJsonPrecondition::Absent {
                namespace: RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: manifest_key.clone(),
            }),
            Some(read) => {
                let prior_key = relationship_source_revision_key(
                    &read.source.memory_space_id,
                    &read.source.relationship_id,
                    read.source.revision,
                )
                .map_err(|_| relationship_source_repair_error(operation))?;
                preconditions.push(StoreJsonPrecondition::Exact {
                    namespace: RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
                    key: prior_key,
                    value: serde_json::to_value(&read.source)
                        .map_err(|_| relationship_source_repair_error(operation))?,
                });
                preconditions.push(StoreJsonPrecondition::Exact {
                    namespace: RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE.to_string(),
                    key: manifest_key.clone(),
                    value: serde_json::to_value(&read.manifest)
                        .map_err(|_| relationship_source_repair_error(operation))?,
                });
            }
        }
        preconditions.extend(soul_projection_preconditions);
        let mut mutations = vec![
            StoreMutation::PutJson {
                namespace: RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
                key: source_key.clone(),
                value: source_value,
                event_kind: MemoryStoreEventKind::MemoryControl,
                plane: RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
                record_key: source_key,
            },
            StoreMutation::PutJson {
                namespace: RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: manifest_key.clone(),
                value: manifest_value,
                event_kind: MemoryStoreEventKind::MemoryControl,
                plane: RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE.to_string(),
                record_key: manifest_key,
            },
        ];
        mutations.extend(soul_projection_mutations);
        mutations.push(StoreMutation::AppendEvent {
            event: Box::new(event),
        });
        let batch = StoreMutationBatch {
            transaction_id,
            operation: "relationship_source.control".to_string(),
            scope,
            mutations,
        };
        let store_plan = RelationshipSourceStoreMutationPlan::new(
            plan,
            soul_projection_plan,
            batch,
            preconditions,
            operation_plan,
        )
        .map_err(|error| map_relationship_source_store_failure(operation, error))?;
        let outcome = store
            .commit_relationship_source_mutation_with_runtime_budget(store_plan, &runtime_budget)
            .map_err(|error| map_relationship_source_store_failure(operation, error))?;
        match outcome {
            RelationshipSourceStoreMutationOutcome::Committed { result, .. }
            | RelationshipSourceStoreMutationOutcome::Replayed { result, .. } => Ok(result),
        }
    }

    /// Reads relationship-root metadata for the exact mounted relationship.
    /// Clause bodies and private contribution evidence stay inside the SDK.
    pub fn read_relationship_source(
        &self,
        request: RelationshipSourceReadRequestV1,
    ) -> RelationshipSourceSdkResult<RelationshipSourceReadReportV1> {
        let read =
            self.read_verified_relationship_source(&request, RelationshipSourceSdkOperation::Read)?;
        Ok(RelationshipSourceReadReportV1 {
            memory_space_id: read.source.memory_space_id,
            relationship_id: read.source.relationship_id,
            mounted_subject_id: read.source.mounted_subject_id,
            counterparty_subject_ids: read.source.counterparty_subject_ids,
            selected_revision: read.source.revision,
            selected_state: read.source.state,
            selected_source_digest: read.source.content_digest,
            current_revision: read.manifest.current_revision,
            current_state: (read.source.revision == read.manifest.current_revision)
                .then_some(read.source.state),
            current_source_digest: read.manifest.current_digest,
            current_manifest_digest: read.manifest.closure_digest,
            immutable_read_state_digest: read.receipt.state_digest,
        })
    }

    pub(super) fn read_verified_relationship_source(
        &self,
        request: &RelationshipSourceReadRequestV1,
        operation: RelationshipSourceSdkOperation,
    ) -> RelationshipSourceSdkResult<RelationshipSourceVerifiedStoreRead> {
        self.ensure_subject_authority().map_err(|_| {
            relationship_source_sdk_error(
                operation,
                RelationshipSourceControlErrorKeyV1::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            )
        })?;
        request.validate_contract().map_err(|error| {
            relationship_source_sdk_error(
                operation,
                error.key,
                relationship_source_error_disposition(error.key),
            )
        })?;
        if request.memory_space_id != self.config.memory_space_id
            || request.mounted_subject_id != self.config.scoped_runtime.mounted_subject_id
        {
            return Err(relationship_source_sdk_error(
                operation,
                RelationshipSourceControlErrorKeyV1::TargetMismatch,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        }
        self.subject_soul_id_for_target(&request.mounted_subject_id, SubjectSoulSdkOperation::Read)
            .map_err(|_| {
                relationship_source_sdk_error(
                    operation,
                    RelationshipSourceControlErrorKeyV1::MembershipMismatch,
                    SoulGovernanceSdkErrorDisposition::RegistryRejected,
                )
            })?;
        let revision = match &request.selector {
            RelationshipSourceReadSelectorV1::Current => None,
            RelationshipSourceReadSelectorV1::Exact { revision, .. } => Some(*revision),
        };
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            relationship_source_sdk_error(
                operation,
                RelationshipSourceControlErrorKeyV1::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            )
        })?;
        let read = store
            .read_verified_relationship_source(
                &request.memory_space_id,
                &request.relationship_id,
                revision,
                &self.runtime_budget(),
            )
            .map_err(|error| map_relationship_source_store_failure(operation, error))?;
        if let RelationshipSourceReadSelectorV1::Exact { source_digest, .. } = &request.selector {
            if &read.source.content_digest != source_digest {
                return Err(relationship_source_sdk_error(
                    operation,
                    RelationshipSourceControlErrorKeyV1::RevisionConflict,
                    SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
                ));
            }
        }
        self.ensure_relationship_source_membership(&read.source, operation)?;
        Ok(read)
    }

    pub(super) fn ensure_relationship_intent_membership(
        &self,
        intent: &RelationshipSourceControlIntentV1,
        operation: RelationshipSourceSdkOperation,
    ) -> RelationshipSourceSdkResult<()> {
        if intent.memory_space_id != self.config.memory_space_id
            || intent.mounted_subject_id != self.config.scoped_runtime.mounted_subject_id
        {
            return Err(relationship_source_sdk_error(
                operation,
                RelationshipSourceControlErrorKeyV1::TargetMismatch,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        }
        let registry = &self.config.subject_registry;
        let graph = &self.config.subject_relationship_graph;
        if !registry.validate_contract().accepted
            || !graph.validate_against_registry(registry).accepted
        {
            return Err(relationship_source_repair_error(operation));
        }
        let Some(mounted) = registry.subject(&intent.mounted_subject_id) else {
            return Err(relationship_source_sdk_error(
                operation,
                RelationshipSourceControlErrorKeyV1::MembershipMismatch,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        };
        if mounted.kind != SubjectKind::AgentPersona
            || mounted.lifecycle_state != SubjectLifecycleState::Active
        {
            return Err(relationship_source_sdk_error(
                operation,
                RelationshipSourceControlErrorKeyV1::MembershipMismatch,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        }
        for counterparty in &intent.counterparty_subject_ids {
            let Some(subject) = registry.subject(counterparty) else {
                return Err(relationship_source_sdk_error(
                    operation,
                    RelationshipSourceControlErrorKeyV1::MembershipMismatch,
                    SoulGovernanceSdkErrorDisposition::RegistryRejected,
                ));
            };
            if subject.lifecycle_state != SubjectLifecycleState::Active
                || !graph.edges.iter().any(|edge| {
                    edge.relationship_id.as_deref() == Some(intent.relationship_id.as_str())
                        && ((edge.from_subject_id == intent.mounted_subject_id
                            && edge.to_subject_id == *counterparty)
                            || (edge.to_subject_id == intent.mounted_subject_id
                                && edge.from_subject_id == *counterparty))
                })
            {
                return Err(relationship_source_sdk_error(
                    operation,
                    RelationshipSourceControlErrorKeyV1::MembershipMismatch,
                    SoulGovernanceSdkErrorDisposition::RegistryRejected,
                ));
            }
        }
        let actor_id = intent.authority.actor_subject_id();
        let Some(actor) = registry.subject(actor_id) else {
            return Err(relationship_source_sdk_error(
                operation,
                RelationshipSourceControlErrorKeyV1::MembershipMismatch,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        };
        let allowed = match &intent.authority {
            RelationshipSourceControlAuthorityV1::HumanUser { .. } => {
                actor.kind == SubjectKind::HumanUser
                    && actor.lifecycle_state == SubjectLifecycleState::Active
                    && intent
                        .counterparty_subject_ids
                        .iter()
                        .any(|subject_id| subject_id == actor_id)
            }
            RelationshipSourceControlAuthorityV1::MountedAgentPersona {
                self_governance_capability_digest,
                ..
            } => {
                actor.kind == SubjectKind::AgentPersona
                    && actor.lifecycle_state == SubjectLifecycleState::Active
                    && actor_id == intent.mounted_subject_id
                    && self_governance_capability_digest
                        == &self.subject_soul_self_governance_capability_digest()
            }
            RelationshipSourceControlAuthorityV1::SystemGovernor {
                policy_capability_digest,
                ..
            } => {
                actor.kind == SubjectKind::SystemGovernor
                    && actor.lifecycle_state == SubjectLifecycleState::Active
                    && policy_capability_digest
                        == &self.relationship_source_policy_capability_digest(actor_id)
                    && graph.edges.iter().any(|edge| {
                        edge.kind == SubjectRelationshipKind::Governs
                            && edge.from_subject_id == actor_id
                            && edge.to_subject_id == intent.mounted_subject_id
                    })
            }
        };
        if !allowed {
            return Err(relationship_source_sdk_error(
                operation,
                RelationshipSourceControlErrorKeyV1::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            ));
        }
        Ok(())
    }

    pub(super) fn ensure_relationship_source_membership(
        &self,
        source: &RelationshipSourceConstitutionV1,
        operation: RelationshipSourceSdkOperation,
    ) -> RelationshipSourceSdkResult<()> {
        if source.memory_space_id != self.config.memory_space_id
            || source.mounted_subject_id != self.config.scoped_runtime.mounted_subject_id
        {
            return Err(relationship_source_sdk_error(
                operation,
                RelationshipSourceControlErrorKeyV1::TargetMismatch,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        }
        let registry = &self.config.subject_registry;
        let graph = &self.config.subject_relationship_graph;
        if !registry.validate_contract().accepted
            || !graph.validate_against_registry(registry).accepted
        {
            return Err(relationship_source_sdk_error(
                operation,
                RelationshipSourceControlErrorKeyV1::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        }
        for counterparty in &source.counterparty_subject_ids {
            let Some(subject) = registry.subject(counterparty) else {
                return Err(relationship_source_sdk_error(
                    operation,
                    RelationshipSourceControlErrorKeyV1::MembershipMismatch,
                    SoulGovernanceSdkErrorDisposition::RegistryRejected,
                ));
            };
            if subject.lifecycle_state != SubjectLifecycleState::Active
                || !graph.edges.iter().any(|edge| {
                    edge.relationship_id.as_deref() == Some(source.relationship_id.as_str())
                        && ((edge.from_subject_id == source.mounted_subject_id
                            && edge.to_subject_id == *counterparty)
                            || (edge.to_subject_id == source.mounted_subject_id
                                && edge.from_subject_id == *counterparty))
                })
            {
                return Err(relationship_source_sdk_error(
                    operation,
                    RelationshipSourceControlErrorKeyV1::MembershipMismatch,
                    SoulGovernanceSdkErrorDisposition::RegistryRejected,
                ));
            }
        }
        let actor_id = self.config.scoped_runtime.actor_subject_id.as_str();
        let actor_is_member = actor_id == source.mounted_subject_id
            || source
                .counterparty_subject_ids
                .iter()
                .any(|subject_id| subject_id == actor_id);
        let actor_is_governor = registry.subject(actor_id).is_some_and(|subject| {
            subject.kind == SubjectKind::SystemGovernor
                && subject.lifecycle_state == SubjectLifecycleState::Active
                && graph.edges.iter().any(|edge| {
                    edge.kind == SubjectRelationshipKind::Governs
                        && edge.from_subject_id == actor_id
                        && edge.to_subject_id == source.mounted_subject_id
                })
        });
        if !actor_is_member && !actor_is_governor {
            return Err(relationship_source_sdk_error(
                operation,
                RelationshipSourceControlErrorKeyV1::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            ));
        }
        Ok(())
    }

    pub fn subject_relationship_graph(&self) -> &SubjectRelationshipGraph {
        self.config
            .names
            .as_ref()
            .map_or(&self.config.subject_relationship_graph, |names| {
                &names.graph
            })
    }

    pub fn scope(&self) -> &MemoryScope {
        &self.config.scope
    }

    pub fn capabilities(&self) -> &MemoryCapabilityCatalog {
        &self.capabilities
    }

    /// Returns the exact mounted-runtime capability used for typed Soul
    /// self-governance admission. The token is owner/subject/Soul scoped and
    /// deliberately independent from chat/session presentation state.
    pub(super) fn subject_soul_self_governance_capability_digest(&self) -> String {
        let soul_id = self
            .config
            .subject_registry
            .subject(&self.config.scoped_runtime.mounted_subject_id)
            .and_then(|subject| subject.soul_binding.as_ref())
            .map(|binding| binding.soul_id.as_str())
            .unwrap_or("");
        sha256_field_digest(&[
            b"subject_soul_self_governance_capability_v1",
            self.config.memory_space_id.as_bytes(),
            self.config.scoped_runtime.mounted_subject_id.as_bytes(),
            soul_id.as_bytes(),
        ])
        .strip_prefix("sha256:")
        .expect("sha256_field_digest always uses the sha256 prefix")
        .to_string()
    }

    /// Returns the policy capability bound to one active SystemGovernor and
    /// this mounted relationship-control surface.
    pub(super) fn relationship_source_policy_capability_digest(
        &self,
        system_actor_subject_id: &str,
    ) -> String {
        sha256_field_digest(&[
            b"relationship_source_policy_capability_v1",
            self.config.memory_space_id.as_bytes(),
            self.config.scoped_runtime.mounted_subject_id.as_bytes(),
            system_actor_subject_id.as_bytes(),
        ])
        .strip_prefix("sha256:")
        .expect("sha256_field_digest always uses the sha256 prefix")
        .to_string()
    }

    pub fn mutation_capabilities(&self) -> crate::MemoryMutationCapabilityCatalog {
        crate::MemoryMutationCapabilityCatalog::current()
    }

    pub fn acquire_runtime_budget_lease(&self) -> Result<RuntimeBudgetLease> {
        RuntimeBudgetLease::issue(Arc::clone(&self.config.runtime_budget_authority))
    }

    pub(crate) fn ensure_active_runtime_budget_lease(
        &self,
    ) -> Result<Option<RuntimeBudgetLeaseScope>> {
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_some() {
            return Ok(None);
        }
        let lease = self.acquire_runtime_budget_lease()?;
        lease.enter_scope(&self.config.runtime_budget_authority)
    }

    pub fn execute_with_runtime_budget_lease<T>(
        &self,
        lease: &RuntimeBudgetLease,
        operation: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        lease.execute(&self.config.runtime_budget_authority, operation)
    }
}

impl MemoryRuntime {
    pub fn runtime_budget(&self) -> RuntimeBudgetReport {
        if let Some(report) =
            RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority)
        {
            return report;
        }
        self.config
            .runtime_budget_authority
            .current_report(current_resource_unix_secs())
    }

    pub(crate) fn visual_perception_budget(&self) -> bm_core::VisualPerceptionRuntimeBudget {
        if let Some(report) =
            RuntimeBudgetLease::active_report_shared(&self.config.runtime_budget_authority)
        {
            return report.visual_perception_budget;
        }
        self.config
            .runtime_budget_authority
            .current_report_shared(current_resource_unix_secs())
            .visual_perception_budget
    }

    pub fn runtime_resource_snapshot(&self) -> RuntimeResourceSnapshot {
        self.config
            .runtime_budget_authority
            .current_snapshot(current_resource_unix_secs())
    }

    pub fn refresh_runtime_resource_snapshot(&self) -> Result<RuntimeResourceSnapshot> {
        let store = self.store_platform_for_memory_space("runtime_resource_snapshot_refresh")?;
        let report = store.refresh_runtime_resource_snapshot(current_resource_unix_secs())?;
        if self
            .capabilities
            .procedural_learning
            .selection_receipt
            .visible
            && self.config.procedural_selection_signer.get().is_none()
            && report
                .filesystem_headroom
                .is_some_and(|space| space.writable_growth_bytes > 0)
        {
            match store.selection_signer_for_mount(
                &self.config.memory_space_id,
                self.config.clock.now_secs(),
                &report,
                true,
            ) {
                Ok(Some(signer)) => {
                    let _ = self.config.procedural_selection_signer.set(signer);
                }
                Ok(None) => {}
                Err(error)
                    if error.stage()
                        == crate::store_internal::error::STORE_MEDIUM_CAPACITY_STAGE => {}
                Err(error) => return Err(error),
            }
        }
        Ok(report.resource_snapshot)
    }

    pub fn agent_tool_registries(&self) -> Vec<AgentToolRegistrySnapshot> {
        self.agent_tool_registries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(super) fn long_term_inspection_owner(
        &self,
        context: &mut crate::store_internal::recall_read::RecallImmutableReadContext<'_>,
        owner: &GovernedMemoryOwnerRef,
        max_retained_revisions_per_owner: usize,
    ) -> Result<Option<LongTermMemoryEntry>> {
        let space = &self.config.memory_space_id;
        if context
            .materialize_long_term_owner_closure(
                space,
                space,
                owner,
                max_retained_revisions_per_owner,
                1,
            )?
            .is_none()
        {
            return Ok(None);
        }
        let key = scoped_memory_facet_owner_storage_key(space, space, owner)
            .map_err(|error| Error::config("long_term_control.inspect", error.to_string()))?;
        context.read_json_value(MEMORY_FACET_INDEX_NAMESPACE, &key)?;
        let view = context.take_materialized_view();
        let entries = LongTermMemoryReadStore::list(&view, usize::MAX)?;
        if entries.len() > 1 {
            return Err(Error::config(
                "long_term_control.inspect",
                "exact owner inspection produced multiple records",
            ));
        }
        let Some(entry) = entries.into_iter().next() else {
            return Ok(None);
        };
        if !entry.privacy.projection_content_allowed()
            || self.fact_visibility(
                &entry.subject_visibility,
                entry.source_scope,
                entry.source_chat_id.as_deref(),
            )? != MemorySubjectVisibilityDecision::Allowed
        {
            return Ok(None);
        }
        if view
            .json::<MemoryFacetIndexDoc>(MEMORY_FACET_INDEX_NAMESPACE, &key)?
            .as_ref()
            .is_some_and(|facet| self.long_term_entry_matches_governed_facet(&entry, facet))
        {
            Ok(Some(entry))
        } else {
            Ok(None)
        }
    }

    pub(super) fn long_term_inspection_detail(
        &self,
        record_id: Option<&str>,
    ) -> Result<long_term_sources::LongTermInspectionSnapshot> {
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self.execute_with_runtime_budget_lease(&lease, || {
                self.long_term_inspection_detail(record_id)
            });
        }
        let platform = self.store_platform_for_memory_space("long_term_control.inspect")?;
        let budget = self.runtime_budget();
        let snapshot = platform.with_recall_immutable_read_session(&budget, |context| {
            let entries = record_id
                .map(|id| {
                    let owner = GovernedMemoryOwnerRef::new(
                        GovernedMemoryOwnerPlane::LongTerm,
                        id.to_string(),
                    );
                    self.long_term_inspection_owner(
                        context,
                        &owner,
                        budget
                            .governed_state_budget
                            .max_retained_long_term_revisions_per_owner,
                    )
                })
                .transpose()?
                .flatten()
                .into_iter()
                .collect();
            Ok(long_term_sources::LongTermInspectionSnapshot {
                entries,
                operation_time: self.config.clock.now_secs(),
            })
        })?;
        Ok(snapshot.output)
    }

    pub fn list_long_term_memory(
        &self,
        request: MemoryLongTermListRequest,
    ) -> Result<MemoryLongTermListReport> {
        self.ensure_visible(
            "long_term_control.inspect",
            self.capabilities.long_term_control_inspect,
        )?;
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self
                .execute_with_runtime_budget_lease(&lease, || self.list_long_term_memory(request));
        }
        let platform = self.store_platform_for_memory_space("long_term_control.inspect")?;
        let budget = self.runtime_budget();
        let space = &self.config.memory_space_id;
        let retention = budget
            .governed_state_budget
            .max_retained_long_term_revisions_per_owner;
        let core_request = CoreLongTermMemoryControlListRequest {
            query: request.query,
            cursor: request.cursor,
            limit: request.limit,
            view: request.view,
        };
        let operation_time = self.config.clock.now_secs();
        let catalog =
            platform.with_long_term_catalog_immutable_read_session(&budget, |context| {
                let Some(root) = context.pin_long_term_catalog_scope_root(space)? else {
                    return Ok((
                        bm_core::memory::plan_long_term_memory_control_page(
                            Vec::new(),
                            &core_request,
                        )?,
                        Vec::new(),
                    ));
                };
                context.checkpoint_catalog_batch()?;
                let mut rows = Vec::new();
                for binding in &root.head_bindings {
                    if let Some(entry) =
                        self.long_term_inspection_owner(context, &binding.owner_ref, retention)?
                    {
                        let tombstone_key = scoped_long_term_control_storage_key(
                            space,
                            LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
                            &entry.id,
                        )?;
                        if context
                            .read_json_value(LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE, &tombstone_key)?
                            .is_none()
                        {
                            if let Some(row) =
                                bm_core::memory::LongTermControlCatalogRow::from_entry(
                                    &entry,
                                    &core_request.query,
                                    operation_time,
                                )?
                            {
                                rows.push(row);
                            }
                        }
                    }
                    context.checkpoint_catalog_batch()?;
                }
                let exact_rows = rows
                    .iter()
                    .cloned()
                    .map(|row| (row.id.clone(), row))
                    .collect::<BTreeMap<_, _>>();
                let plan =
                    bm_core::memory::plan_long_term_memory_control_page(rows, &core_request)?;
                let mut page = Vec::with_capacity(plan.record_ids.len());
                for id in &plan.record_ids {
                    let owner =
                        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, id.clone());
                    let entry = self
                        .long_term_inspection_owner(context, &owner, retention)?
                        .ok_or_else(|| {
                            Error::config(
                                "long_term_control.inspect",
                                "planned catalog owner vanished inside pinned read session",
                            )
                        })?;
                    if bm_core::memory::LongTermControlCatalogRow::from_entry(
                        &entry,
                        &core_request.query,
                        operation_time,
                    )?
                    .as_ref()
                        != exact_rows.get(id)
                    {
                        return Err(Error::config(
                            "long_term_control.inspect",
                            "planned catalog owner differs within pinned read session",
                        ));
                    }
                    page.push(entry);
                    context.checkpoint_catalog_batch()?;
                }
                Ok((plan, page))
            })?;
        bm_core::memory::finish_long_term_memory_control_page(
            core_request.view,
            catalog.output.0,
            catalog.output.1,
        )
    }

    pub fn get_long_term_memory(
        &self,
        request: MemoryLongTermDetailRequest,
    ) -> Result<MemoryLongTermDetailReport> {
        self.ensure_visible(
            "long_term_control.inspect",
            self.capabilities.long_term_control_inspect,
        )?;
        let governed_store =
            self.long_term_inspection_detail(request.target.exact_record_id().as_deref())?;
        let control_store = self.config.long_term_memory_control_store.clone();
        let mut report = bm_core::memory::get_long_term_memory_control_detail(
            &governed_store,
            control_store.as_ref(),
            CoreLongTermMemoryControlDetailRequest {
                target: request.target,
                view: request.view,
            },
        )?;
        report
            .revisions
            .retain(|revision| revision.memory_space_id == self.config.memory_space_id);
        if report
            .tombstone
            .as_ref()
            .is_some_and(|tombstone| tombstone.memory_space_id != self.config.memory_space_id)
        {
            report.tombstone = None;
        }
        let metadata_visible = if report.record.is_some() {
            true
        } else {
            self.terminal_long_term_detail_metadata_visible(&report)?
        };
        if !metadata_visible {
            report.revisions.clear();
            report.tombstone = None;
            report.transcript_refs.clear();
        }
        Ok(report)
    }

    pub(super) fn terminal_long_term_detail_metadata_visible(
        &self,
        report: &MemoryLongTermDetailReport,
    ) -> Result<bool> {
        let Some(tombstone) = report.tombstone.as_ref() else {
            return Ok(false);
        };
        if tombstone.memory_space_id != self.config.memory_space_id {
            return Ok(false);
        }
        if tombstone.validate_contract().is_err() {
            return Err(Error::config(
                "long_term_control_detail",
                "terminal tombstone subject visibility is invalid",
            ));
        }
        Ok(tombstone.permits_chat(&self.config.scope.chat_id)
            && self.subject_visibility_decision_for_subject(
                &tombstone.subject_visibility,
                &self.config.scoped_runtime.mounted_subject_id,
            )? == MemorySubjectVisibilityDecision::Allowed)
    }

    pub fn read_governed_evidence_documents(
        &self,
        request: MemoryEvidenceDocumentReadRequest,
    ) -> Result<MemoryEvidenceDocumentReadReport> {
        self.read_evidence_with_sources(request, |_, _| Ok(()))
    }

    pub(super) fn read_evidence_with_sources(
        &self,
        request: MemoryEvidenceDocumentReadRequest,
        mut verified: impl FnMut(&GovernedEvidenceDocument, &GovernedEvidenceSourceRef) -> Result<()>,
    ) -> Result<MemoryEvidenceDocumentReadReport> {
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self.execute_with_runtime_budget_lease(&lease, || {
                self.read_evidence_with_sources(request, verified)
            });
        }
        self.ensure_visible("evidence_document.inspect", self.capabilities.recall)?;
        if request.memory_space_id.trim() != self.config.memory_space_id {
            return Err(Error::config(
                "evidence_document_inspect",
                "evidence_document_memory_space_scope_mismatch",
            ));
        }
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "evidence_document_inspect",
                "governed_recall_snapshot_unavailable",
            )
        })?;
        let runtime_budget = self.runtime_budget();
        let read_limit = runtime_budget
            .evidence_document_budget
            .max_documents_per_read;
        if request.document_ids.is_empty() || request.document_ids.len() > read_limit {
            return Err(Error::config(
                "evidence_document_inspect",
                "evidence_document_read_budget_exceeded",
            ));
        }
        let mut seen = BTreeSet::new();
        if request.document_ids.iter().any(|document_id| {
            document_id.trim().is_empty()
                || document_id != document_id.trim()
                || !seen.insert(document_id.clone())
        }) {
            return Err(Error::config(
                "evidence_document_inspect",
                "evidence_document_read_identity_invalid_or_duplicate",
            ));
        }
        let mounted_subject_id = self.config.scoped_runtime.mounted_subject_id.trim();
        let identity = self
            .config
            .subject_registry
            .active_ref(mounted_subject_id)?;
        let mut physical_keys = request
            .document_ids
            .iter()
            .map(|document_id| {
                let owner_id = EvidenceDocumentScope::SubjectPrivate.bind_document_id(
                    mounted_subject_id,
                    identity.incarnation,
                    document_id,
                )?;
                scoped_governed_evidence_document_key(&self.config.memory_space_id, &owner_id)
            })
            .collect::<Result<Vec<_>>>()?;
        let governor_id = self
            .active_system_governor_subject_id()
            .filter(|id| *id != mounted_subject_id)
            .map(str::to_string);
        let validate_exact_snapshot =
            |exact: &crate::store_internal::StoreGovernedEvidenceExactReadResult,
             keys: &[String],
             allow_missing: bool|
             -> Result<()> {
                let Some(exact_manifest) = exact.manifest.as_ref() else {
                    if allow_missing
                        && exact.scope_index.owner_count == 0
                        && exact.scope_index.claim_count == 0
                        && exact.reads.iter().all(|r| {
                            r.owner.is_none() && r.claim.is_none() && r.claim_key.is_none()
                        })
                    {
                        return Ok(());
                    }
                    return Err(Error::config(
                        "evidence_document_inspect",
                        "exact evidence read did not return its required manifest owner",
                    ));
                };
                let requested_claim_count = keys
                    .iter()
                    .filter(|owner_key| exact_manifest.binding_for_owner(owner_key).is_some())
                    .count();
                let expected_entry_count =
                    1usize.saturating_add(requested_claim_count.saturating_mul(2));
                let store_snapshot_consistent = exact.receipt.entry_count == expected_entry_count
                    && exact.scope_index.owner_count == exact_manifest.owner_count
                    && exact.scope_index.claim_count == exact_manifest.claim_count
                    && exact.scope_index.owner_keys_digest == exact_manifest.owner_keys_digest
                    && exact.scope_index.claim_keys_digest == exact_manifest.claim_keys_digest
                    && !exact_manifest.closure_digest.is_empty();
                if !store_snapshot_consistent {
                    return Err(Error::config(
                        "evidence_document_inspect",
                        "exact evidence read receipt is incomplete",
                    ));
                }
                Ok(())
            };

        let exact = store.read_governed_evidence_exact(
            &runtime_budget,
            StoreGovernedEvidenceExactReadRequest {
                memory_space_id: self.config.memory_space_id.clone(),
                mounted_subject_id: mounted_subject_id.to_string(),
                owner_keys: physical_keys.clone(),
                include_all_manifest_bindings: false,
                allow_missing_manifest_for_empty_scope: governor_id.is_some(),
            },
        )?;
        validate_exact_snapshot(&exact, &physical_keys, governor_id.is_some())?;
        let mut exact_reads = exact
            .reads
            .into_iter()
            .filter(|read| read.owner.is_some() || read.claim.is_some() || read.claim_key.is_some())
            .map(|read| (read.owner_key.clone(), read))
            .collect::<BTreeMap<_, _>>();
        let mut remaining_keys = Vec::new();
        for (key, business) in physical_keys.iter_mut().zip(&request.document_ids) {
            if !exact_reads.contains_key(key) {
                *key =
                    scoped_governed_evidence_document_key(&self.config.memory_space_id, business)?;
                remaining_keys.push(key.clone());
            }
        }
        if !remaining_keys.is_empty() {
            if let Some(governor_id) = governor_id {
                let gov_exact = store.read_governed_evidence_exact(
                    &runtime_budget,
                    StoreGovernedEvidenceExactReadRequest {
                        memory_space_id: self.config.memory_space_id.clone(),
                        mounted_subject_id: governor_id,
                        owner_keys: remaining_keys.clone(),
                        include_all_manifest_bindings: false,
                        allow_missing_manifest_for_empty_scope: true,
                    },
                )?;
                validate_exact_snapshot(&gov_exact, &remaining_keys, true)?;
                for read in gov_exact.reads {
                    if read.owner.is_some() || read.claim.is_some() || read.claim_key.is_some() {
                        exact_reads.insert(read.owner_key.clone(), read);
                    }
                }
            }
        }
        let mut documents = Vec::new();
        let mut missing_document_ids = Vec::new();
        for (document_id, physical_key) in request.document_ids.into_iter().zip(physical_keys) {
            let Some(exact_read) = exact_reads.remove(&physical_key) else {
                missing_document_ids.push(document_id);
                continue;
            };
            let (document, source_ref) = match (exact_read.owner, exact_read.claim) {
                (None, None) if exact_read.claim_key.is_none() => {
                    missing_document_ids.push(document_id);
                    continue;
                }
                (Some(document), Some(source_ref)) => (
                    serde_json::from_value::<GovernedEvidenceDocument>(document).map_err(
                        |error| Error::config("evidence_document_inspect", error.to_string()),
                    )?,
                    serde_json::from_value::<GovernedEvidenceSourceRef>(source_ref).map_err(
                        |error| Error::config("evidence_document_inspect", error.to_string()),
                    )?,
                ),
                _ => {
                    return Err(Error::config(
                        "evidence_document_inspect",
                        "evidence_document_source_ref_contract_invalid",
                    ));
                }
            };
            if document.physical_key != physical_key
                || document.scope.document_name(
                    &document.mounted_subject_id,
                    document.owner_incarnation,
                    &document.document_id,
                )? != document_id
                || exact_read.claim_key.as_deref() != Some(source_ref.physical_key.as_str())
                || validate_governed_evidence_source_ref(&document, &source_ref).is_err()
            {
                return Err(Error::config(
                    "evidence_document_inspect",
                    "evidence_document_source_ref_contract_invalid",
                ));
            }
            if !self.evidence_document_visible_to_runtime(&document) {
                missing_document_ids.push(document_id);
                continue;
            }
            verified(&document, &source_ref)?;
            documents.push(MemoryEvidenceDocumentView {
                document_id,
                owner_ref: GovernedMemoryOwnerRef::new(
                    GovernedMemoryOwnerPlane::EvidenceDocument,
                    document.document_id,
                ),
                memory_space_id: document.memory_space_id,
                mounted_subject_id: if document.mounted_subject_id == self.config.subject_id {
                    self.subject_id().to_owned()
                } else {
                    document.mounted_subject_id
                },
                scope: document.scope,
                collection_id: document.collection_id,
                logical_document_id: document.logical_document_id,
                part_index: document.part_index,
                part_count: document.part_count,
                valid_from: document.valid_from,
                valid_until: document.valid_until,
                source_kind: document.source_kind,
                source_locator_view: opaque_governed_source_key_view(&source_ref.physical_key),
                canonical_evidence_group: document.canonical_evidence_group,
                source_revision: document.source_revision,
                owner_revision: document.owner_revision,
                content_digest: document.content_digest,
                authority: document.authority,
                privacy: document.privacy,
                body: document.body,
                chunks: document.chunks,
                observed_at: document.observed_at,
                created_at: document.created_at,
                updated_at: document.updated_at,
                shared_fact_surface_allowed: false,
            });
        }
        Ok(MemoryEvidenceDocumentReadReport {
            documents,
            missing_document_ids,
            store_snapshot_consistent: true,
        })
    }

    pub fn mutate_long_term_memory(
        &self,
        request: MemoryLongTermMutationRequest,
    ) -> Result<MemoryLongTermMutationReport> {
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self.execute_with_runtime_budget_lease(&lease, || {
                self.mutate_long_term_memory(request)
            });
        }
        let mut request = request;
        if let Some(names) = &self.config.names {
            names.bind_control(self, &mut request.operation)?;
        }
        self.mutate_long_term_memory_internal(request, None)
            .map(|execution| execution.report)
    }

    pub fn mutate_long_term_memory_operation(
        &self,
        operation_id: impl Into<String>,
        request: MemoryLongTermMutationRequest,
    ) -> Result<MemoryMutationExecution<MemoryLongTermMutationReport>> {
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self.execute_with_runtime_budget_lease(&lease, || {
                self.mutate_long_term_memory_operation(operation_id, request)
            });
        }
        let mut request = request;
        if let Some(names) = &self.config.names {
            names.bind_control(self, &mut request.operation)?;
        }
        let operation_kind = MemoryMutationOperationKind::LongTermControl {
            operation: long_term_control_operation(&request.operation),
        };
        let context =
            self.memory_mutation_execution_context(operation_id.into(), operation_kind, &request)?;
        if let Some(receipt) = self.preflight_memory_mutation_operation(&context)? {
            return Ok(MemoryMutationExecution::Replayed { receipt });
        }
        let execution = self.mutate_long_term_memory_internal(request, Some(context))?;
        if !execution.report.accepted {
            return Ok(MemoryMutationExecution::Rejected {
                report: execution.report,
            });
        }
        let receipt = execution.mutation_receipt.ok_or_else(|| {
            Error::config(
                "memory_mutation_operation_commit",
                "accepted operation-aware long-term mutation is missing its receipt",
            )
        })?;
        if execution.mutation_replayed {
            Ok(MemoryMutationExecution::Replayed { receipt })
        } else {
            Ok(MemoryMutationExecution::Committed {
                report: execution.report,
                receipt,
            })
        }
    }

    pub(super) fn mutate_long_term_memory_internal(
        &self,
        request: MemoryLongTermMutationRequest,
        mutation_operation: Option<MemoryMutationExecutionContext>,
    ) -> Result<LongTermMutationExecution> {
        let visibility = self.long_term_mutation_visibility(&request.operation);
        self.ensure_visible("long_term_control.mutation", visibility)?;
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::OperatorAction,
            RuntimeLifecycleTrigger::OperatorRequested,
            request.mode_input,
        );
        let core_request = CoreLongTermMemoryControlMutationRequest {
            operation: request.operation,
            reason: request.reason,
            dry_run: request.dry_run,
            factual_owner_id: self.config.memory_space_id.clone(),
            actor_subject_id: Some(self.config.scoped_runtime.actor_subject_id.clone()),
            memory_space_id: Some(self.config.memory_space_id.clone()),
            now_secs: self.config.clock.now_secs(),
        };
        let (core_report, mutation_plan) = self.plan_long_term_control_mutation(core_request)?;
        #[cfg(feature = "nonproduction-replay-harness")]
        let mut deleted_raw_addresses = mutation_plan
            .mutations
            .iter()
            .filter_map(|mutation| match mutation {
                StoreMutation::DeleteJson { namespace, key, .. }
                    if namespace == crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE
                        || namespace
                            == crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE =>
                {
                    Some((namespace.clone(), key.clone()))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        #[cfg(feature = "nonproduction-replay-harness")]
        {
            deleted_raw_addresses.sort();
            deleted_raw_addresses.dedup();
        }
        let changed = !core_report.dry_run && !core_report.affected_records.is_empty();
        let lifecycle_summary = format!(
            "{} accepted={} affected={}",
            core_report.operation,
            core_report.accepted,
            core_report.affected_records.len()
        );
        let lifecycle_payload = [
            (
                "action",
                RuntimeOperatorAction::LongTermMemoryControl
                    .as_str()
                    .to_string(),
            ),
            ("control_operation", core_report.operation.to_string()),
            ("accepted", core_report.accepted.to_string()),
            (
                "affected_records",
                core_report.affected_records.len().to_string(),
            ),
        ];
        let (lifecycle_report, transaction) =
            if mutation_plan.mutations.is_empty() && mutation_operation.is_none() {
                (
                    self.finish_lifecycle_success_with_payload(
                        lifecycle,
                        RuntimeLifecycleEventKind::OperatorAction,
                        RuntimeLifecycleEffect::RecordOperatorAction,
                        changed,
                        lifecycle_summary,
                        &lifecycle_payload,
                    )?,
                    None,
                )
            } else {
                let control_authority = LongTermControlAuthorization::issue(
                    &self.config.memory_space_id,
                    &self.config.scoped_runtime.actor_subject_id,
                    &mutation_plan.mutations,
                )?;
                let (lifecycle_report, transaction) = self
                    .commit_memory_write_transaction_with_graph_repair_authority_and_scope(
                        MemoryWriteTransactionCommit {
                            lifecycle,
                            operation: "long_term_control.mutation",
                            lifecycle_kind: RuntimeLifecycleEventKind::OperatorAction,
                            lifecycle_effect: RuntimeLifecycleEffect::RecordOperatorAction,
                            changed,
                            summary: lifecycle_summary,
                            extra_payload: &lifecycle_payload,
                            plan: mutation_plan,
                            changed_count: core_report.affected_records.len(),
                        },
                        None,
                        None,
                        mutation_operation,
                        Some(control_authority),
                    )?;
                (lifecycle_report, Some(transaction))
            };
        Ok(LongTermMutationExecution {
            report: memory_long_term_mutation_report_from_core(core_report, lifecycle_report),
            mutation_receipt: transaction
                .as_ref()
                .and_then(|transaction| transaction.mutation_receipt.clone()),
            mutation_replayed: transaction
                .as_ref()
                .is_some_and(|transaction| transaction.mutation_replayed),
            #[cfg(feature = "nonproduction-replay-harness")]
            transaction,
            #[cfg(feature = "nonproduction-replay-harness")]
            deleted_raw_addresses,
        })
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn p8_prepare_forgetting_pre_operation(
        &self,
        selector: crate::MemoryLongTermSelector,
    ) -> Result<crate::P8ForgettingPreOperationAuthority> {
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self.execute_with_runtime_budget_lease(&lease, || {
                self.p8_prepare_forgetting_pre_operation(selector)
            });
        }
        let preview = self.mutate_long_term_memory(MemoryLongTermMutationRequest {
            operation: crate::MemoryLongTermMutation::ForgetByQuery {
                selector: selector.clone(),
                confirmation_token: None,
            },
            reason: "p8_semantic_forgetting_fixture".into(),
            dry_run: true,
            mode_input: RuntimeLifecycleModeInput::default(),
        })?;
        let confirmation_token = preview.policy_decision.confirmation_token.ok_or_else(|| {
            Error::config(
                "p8_forgetting_pre_operation",
                "Forget preview did not produce its exact confirmation token",
            )
        })?;
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "p8_forgetting_pre_operation",
                "P8 forgetting evidence requires the transactional StorePlatform owner",
            )
        })?;
        let committed = self.mutate_long_term_memory_internal(
            MemoryLongTermMutationRequest {
                operation: crate::MemoryLongTermMutation::ForgetByQuery {
                    selector,
                    confirmation_token: Some(confirmation_token),
                },
                reason: "p8_semantic_forgetting_fixture".into(),
                dry_run: false,
                mode_input: RuntimeLifecycleModeInput::default(),
            },
            None,
        )?;
        let transaction = committed.transaction.as_ref().ok_or_else(|| {
            Error::config(
                "p8_forgetting_pre_operation",
                "Forget did not return its committed transaction evidence",
            )
        })?;
        if committed.deleted_raw_addresses.is_empty() {
            return Err(Error::config(
                "p8_forgetting_pre_operation",
                "Forget planner produced no canonical raw material addresses",
            ));
        }
        let (post_forget_known_docs, post_forget_receipt) =
            store_platform.p8_read_json_addresses_with_receipt(&committed.deleted_raw_addresses)?;
        if !post_forget_known_docs.is_empty()
            || post_forget_receipt.json_doc_count != 0
            || post_forget_receipt.blob_count != 0
            || post_forget_receipt.entry_count != committed.deleted_raw_addresses.len()
        {
            return Err(Error::config(
                "p8_forgetting_pre_operation",
                "Forget post-image retained one or more canonical raw addresses",
            ));
        }
        crate::P8ForgettingPreOperationBinding::authority_from_forget_mutation(
            &committed.report,
            transaction,
            &committed.deleted_raw_addresses,
            &post_forget_receipt,
        )
    }

    pub(super) fn validate_policy_authority(&self) -> Result<()> {
        self.ensure_subject_authority()?;
        let scoped = &self.config.scoped_runtime;
        let registry = &self.config.subject_registry;
        if !scoped.validate_against_registry(registry).accepted
            || scoped.memory_space_id != self.config.memory_space_id
            || [&scoped.mounted_subject_id, &scoped.actor_subject_id]
                .into_iter()
                .any(|id| {
                    registry.subject(id).is_none_or(|subject| {
                        subject.lifecycle_state != bm_core::memory::SubjectLifecycleState::Active
                    })
                })
        {
            return Err(Error::invalid_input(
                "long_term_policy_authority",
                "active scoped registry authority required",
            ));
        }
        Ok(())
    }

    pub(super) fn readable_governance_policies(
        &self,
    ) -> Result<Vec<bm_core::memory::MemoryLongTermGovernancePolicy>> {
        self.validate_policy_authority()?;
        let mut policies = self
            .config
            .long_term_memory_control_store
            .list_long_term_governance_policies(usize::MAX)?;
        policies.retain(|policy| {
            policy.memory_space_id == self.config.memory_space_id
                && policy.selector.memory_space_id.as_deref()
                    == Some(self.config.memory_space_id.as_str())
                && policy.selector.subject_id.as_deref()
                    == Some(self.config.scoped_runtime.mounted_subject_id.as_str())
        });
        policies.sort_by(|a, b| a.policy_id.cmp(&b.policy_id));
        Ok(policies)
    }
}
