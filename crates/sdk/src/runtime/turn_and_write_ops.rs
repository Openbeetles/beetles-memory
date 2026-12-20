#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

impl MemoryRuntime {
    /// Applies generation-owned Soul layer deltas through the same immutable
    /// head/manifest/MOR transaction as the lifecycle root. This is the only
    /// SDK write seam for the protected non-Core Soul layers.
    pub(super) fn plan_subject_soul_autonomous_store_mutation(
        &self,
        input: SubjectSoulAutonomousStoreMutationInput<'_>,
    ) -> SubjectSoulSdkResult<Option<SubjectSoulStoreMutationPlan>> {
        let operation = SubjectSoulSdkOperation::EvidenceUpdate;
        let SubjectSoulAutonomousStoreMutationInput {
            base,
            operation_id,
            layer_mutations,
            refresh_plan,
            source_lineage,
            additional_plan,
            scope,
            planned_at,
        } = input;
        let owner = &base.owner;
        let current = &base.verified;
        let _immutable_read_receipt = &current.receipt;
        let (basis, snapshot) = match &current.outcome {
            SubjectSoulReadOutcomeV1::ImplicitUnseeded {
                closure_certificate_digest,
                ..
            } => (
                SubjectSoulSelfAuthoredRevisionBasisV1::ImplicitUnseeded {
                    closure_certificate_digest: closure_certificate_digest.clone(),
                },
                None,
            ),
            SubjectSoulReadOutcomeV1::Verified { view }
                if matches!(
                    view.state,
                    SubjectSoulLifecycleStateV1::Unseeded | SubjectSoulLifecycleStateV1::Active
                ) =>
            {
                let snapshot = self.subject_soul_snapshot_from_read(current, operation)?;
                (
                    SubjectSoulSelfAuthoredRevisionBasisV1::Verified {
                        snapshot: Box::new(snapshot.clone()),
                    },
                    Some(snapshot),
                )
            }
            SubjectSoulReadOutcomeV1::Verified { view } => {
                let key = match view.state {
                    SubjectSoulLifecycleStateV1::Archived => SubjectSoulLifecycleErrorKey::Archived,
                    SubjectSoulLifecycleStateV1::Deleted => SubjectSoulLifecycleErrorKey::Deleted,
                    _ => SubjectSoulLifecycleErrorKey::RepairRequired,
                };
                return Err(subject_soul_sdk_error(
                    operation,
                    key,
                    subject_soul_error_disposition(key),
                ));
            }
            SubjectSoulReadOutcomeV1::TerminatedGeneration { .. } => {
                return Err(subject_soul_sdk_error(
                    operation,
                    SubjectSoulLifecycleErrorKey::GenerationConflict,
                    SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
                ));
            }
        };
        let self_authored_addresses = match refresh_plan {
            SelfAuthoredCoreRefreshPlanV1::Skipped => None,
            SelfAuthoredCoreRefreshPlanV1::ReviewedRejected { .. } => {
                let scope_key = subject_soul_scope_key(
                    &owner.memory_space_id,
                    &owner.subject_id,
                    &owner.soul_id,
                )
                .map_err(|_| {
                    subject_soul_sdk_error(
                        operation,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })?;
                Some(
                    SubjectSoulSelfAuthoredPostImageAddressesV1::ReviewedRejected {
                        revision_ledger: SubjectSoulManifestAddressV1 {
                            namespace: "core_revision_ledger".to_string(),
                            physical_key: scope_key,
                        },
                    },
                )
            }
            SelfAuthoredCoreRefreshPlanV1::Adopt { next_core, .. } => {
                Some(SubjectSoulSelfAuthoredPostImageAddressesV1::Adopt {
                    revision: Box::new(self.subject_soul_revision_addresses(
                        owner,
                        snapshot.as_ref().map_or(1, |value| value.head.generation),
                        next_core.revision,
                        operation,
                    )?),
                })
            }
        };
        let intent = SubjectSoulAutonomousCycleIntentV1 {
            operation_id: operation_id.to_string(),
            actor_subject_id: owner.subject_id.clone(),
            layer_mutations,
            evidence: bm_core::memory::SubjectSoulRevisionEvidenceV1 {
                source_lineage,
                source_review: base
                    .verified
                    .manifest
                    .as_ref()
                    .and_then(|manifest| manifest.source_review.pending_basis()),
                lawful_founding: persona_learning::lawful_founding_for_review(base).map_err(
                    |_| {
                        subject_soul_sdk_error(
                            operation,
                            SubjectSoulLifecycleErrorKey::RepairRequired,
                            SoulGovernanceSdkErrorDisposition::RepairRequired,
                        )
                    },
                )?,
            },
        };
        let plan = plan_subject_soul_autonomous_cycle_v1(
            owner,
            &basis,
            &intent,
            refresh_plan,
            self_authored_addresses.as_ref(),
            planned_at,
        )
        .map_err(|error| {
            subject_soul_sdk_error(
                operation,
                error.key,
                subject_soul_error_disposition(error.key),
            )
        })?;
        let SubjectSoulAutonomousCyclePlanV1::Commit {
            expected_state,
            intent_digest,
            post_image,
            revision_delta,
            layer_upserts,
            layer_deletes,
        } = plan
        else {
            return Ok(None);
        };
        let scope_key =
            subject_soul_scope_key(&owner.memory_space_id, &owner.subject_id, &owner.soul_id)
                .map_err(|_| {
                    subject_soul_sdk_error(
                        operation,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })?;
        let mut preconditions = if let Some(snapshot) = snapshot.as_ref() {
            vec![
                StoreJsonPrecondition::Exact {
                    namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                    key: scope_key.clone(),
                    value: serde_json::to_value(&snapshot.head).map_err(|_| {
                        subject_soul_sdk_error(
                            operation,
                            SubjectSoulLifecycleErrorKey::RepairRequired,
                            SoulGovernanceSdkErrorDisposition::RepairRequired,
                        )
                    })?,
                },
                StoreJsonPrecondition::Exact {
                    namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                    key: scope_key.clone(),
                    value: serde_json::to_value(&snapshot.manifest).map_err(|_| {
                        subject_soul_sdk_error(
                            operation,
                            SubjectSoulLifecycleErrorKey::RepairRequired,
                            SoulGovernanceSdkErrorDisposition::RepairRequired,
                        )
                    })?,
                },
            ]
        } else {
            vec![
                StoreJsonPrecondition::Absent {
                    namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                    key: scope_key.clone(),
                },
                StoreJsonPrecondition::Absent {
                    namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                    key: scope_key.clone(),
                },
            ]
        };
        let mut mutations = vec![
            StoreMutation::PutJson {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                key: scope_key.clone(),
                value: serde_json::to_value(post_image.head.as_ref()).map_err(|_| {
                    subject_soul_sdk_error(
                        operation,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })?,
                event_kind: MemoryStoreEventKind::MemoryControl,
                plane: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                record_key: scope_key.clone(),
            },
            StoreMutation::PutJson {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: scope_key.clone(),
                value: serde_json::to_value(post_image.manifest.as_ref()).map_err(|_| {
                    subject_soul_sdk_error(
                        operation,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })?,
                event_kind: MemoryStoreEventKind::MemoryControl,
                plane: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                record_key: scope_key.clone(),
            },
        ];
        let mut upsert_documents = layer_upserts;
        let mut delete_addresses = layer_deletes;
        match *revision_delta {
            SubjectSoulAutonomousRevisionDeltaV1::None => {}
            SubjectSoulAutonomousRevisionDeltaV1::ReviewedRejected {
                revision_ledger_document,
                purge_manifest_addresses,
            } => {
                upsert_documents.push(*revision_ledger_document);
                delete_addresses.extend(purge_manifest_addresses);
            }
            SubjectSoulAutonomousRevisionDeltaV1::Adopt {
                material,
                core_document,
                revision_ledger_document,
                purge_manifest_addresses,
            } => {
                let material_key = subject_soul_revision_material_key(
                    &material.memory_space_id,
                    &material.subject_id,
                    &material.soul_id,
                    material.generation,
                    material.revision,
                )
                .map_err(|_| {
                    subject_soul_sdk_error(
                        operation,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })?;
                let prior = current
                    .closure_documents
                    .iter()
                    .find(|((namespace, key), _)| {
                        namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE
                            && key == &material_key
                    })
                    .map(|(_, value)| value.clone());
                preconditions.push(match prior {
                    Some(value) => StoreJsonPrecondition::Exact {
                        namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
                        key: material_key.clone(),
                        value,
                    },
                    None => StoreJsonPrecondition::Absent {
                        namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
                        key: material_key.clone(),
                    },
                });
                mutations.push(StoreMutation::PutJson {
                    namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
                    key: material_key.clone(),
                    value: serde_json::to_value(material.as_ref()).map_err(|_| {
                        subject_soul_sdk_error(
                            operation,
                            SubjectSoulLifecycleErrorKey::RepairRequired,
                            SoulGovernanceSdkErrorDisposition::RepairRequired,
                        )
                    })?,
                    event_kind: MemoryStoreEventKind::MemoryControl,
                    plane: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
                    record_key: material_key,
                });
                upsert_documents.push(*core_document);
                upsert_documents.push(*revision_ledger_document);
                delete_addresses.extend(purge_manifest_addresses);
            }
        }
        for document in upsert_documents {
            let prior = current
                .closure_documents
                .iter()
                .find(|((namespace, key), _)| {
                    namespace == &document.namespace && key == &document.physical_key
                })
                .map(|(_, value)| value.clone());
            preconditions.push(match prior {
                Some(value) => StoreJsonPrecondition::Exact {
                    namespace: document.namespace.clone(),
                    key: document.physical_key.clone(),
                    value,
                },
                None => StoreJsonPrecondition::Absent {
                    namespace: document.namespace.clone(),
                    key: document.physical_key.clone(),
                },
            });
            mutations.push(StoreMutation::PutJson {
                namespace: document.namespace.clone(),
                key: document.physical_key.clone(),
                value: serde_json::to_value(&document).map_err(|_| {
                    subject_soul_sdk_error(
                        operation,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })?,
                event_kind: MemoryStoreEventKind::MemoryControl,
                plane: document.namespace.clone(),
                record_key: document.physical_key,
            });
        }
        delete_addresses.sort_by(|left, right| {
            (&left.namespace, &left.physical_key).cmp(&(&right.namespace, &right.physical_key))
        });
        delete_addresses.dedup();
        if delete_addresses
            .iter()
            .any(|address| address.namespace == SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE)
        {
            // A Core revision purges stale relationship projections. Their
            // independent source roots must remain the same exact read image
            // until this atomic revision commits, just as in lifecycle purges.
            preconditions.extend(
                current
                    .relationship_projection_purge_preconditions(&delete_addresses)
                    .map_err(|error| map_subject_soul_store_failure(operation, error))?,
            );
        }
        for address in delete_addresses {
            let prior = current
                .closure_documents
                .iter()
                .find(|((namespace, key), _)| {
                    namespace == &address.namespace && key == &address.physical_key
                })
                .map(|(_, value)| value.clone())
                .ok_or_else(|| {
                    subject_soul_sdk_error(
                        operation,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })?;
            preconditions.push(StoreJsonPrecondition::Exact {
                namespace: address.namespace.clone(),
                key: address.physical_key.clone(),
                value: prior,
            });
            mutations.push(StoreMutation::DeleteJson {
                namespace: address.namespace.clone(),
                key: address.physical_key.clone(),
                event_kind: MemoryStoreEventKind::MemoryControl,
                plane: address.namespace,
                record_key: address.physical_key,
            });
        }
        if additional_plan.preconditions.iter().any(|precondition| {
            let (namespace, _) = precondition.address();
            is_subject_soul_protected_json_namespace(namespace)
                || is_relationship_source_protected_json_namespace(namespace)
        }) || additional_plan.mutations.iter().any(|mutation| {
            matches!(
                mutation,
                StoreMutation::PutJson { namespace, .. }
                    | StoreMutation::DeleteJson { namespace, .. }
                    if is_subject_soul_protected_json_namespace(namespace)
                        || is_relationship_source_protected_json_namespace(namespace)
            )
        }) {
            return Err(subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::ContractRejected,
            ));
        }
        let full_intent_digest = canonical_subject_soul_full_intent_digest(
            &intent_digest,
            &additional_plan.mutations,
            &additional_plan.preconditions,
            &additional_plan.blob_preconditions,
        )
        .map_err(|_| {
            subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            )
        })?;
        let additional_mutations = additional_plan.mutations;
        let additional_preconditions = additional_plan.preconditions;
        let additional_blob_preconditions = additional_plan.blob_preconditions;
        preconditions.extend(additional_preconditions.clone());
        mutations.extend(additional_mutations.clone());
        let identity = self
            .mounted_operation_identity(
                operation_id,
                &owner.subject_id,
                &owner.subject_id,
                MemoryMutationOperationKind::SoulRevision,
            )
            .map_err(|_| {
                subject_soul_sdk_error(
                    operation,
                    SubjectSoulLifecycleErrorKey::OperationConflict,
                    SoulGovernanceSdkErrorDisposition::OperationConflict,
                )
            })?;
        let changed_count = mutations.len();
        let operation_plan = StoreMutationOperationPlan::new(
            identity.clone(),
            canonical_mor_intent_digest_from_core_digest(&full_intent_digest).map_err(|_| {
                subject_soul_sdk_error(
                    operation,
                    SubjectSoulLifecycleErrorKey::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::RepairRequired,
                )
            })?,
            MemoryMutationEffect::Changed,
            changed_count,
            &owner.subject_id,
            planned_at,
        )
        .map_err(|_| {
            subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            )
        })?;
        let event_id = format!("subject-soul-event:{}", identity.storage_key());
        mutations.push(StoreMutation::AppendEvent {
            event: Box::new(
                MemoryStoreEvent::new(
                    &event_id,
                    MemoryStoreEventKind::MemoryControl,
                    scope.clone(),
                    planned_at,
                )
                .with_plane(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE)
                .with_record_key(&scope_key)
                .with_content_hash(&post_image.head.head_digest)
                .with_payload("action", "autonomous_cycle")
                .with_payload("generation", post_image.head.generation.to_string()),
            ),
        });
        let batch = StoreMutationBatch {
            transaction_id: operation_plan.transaction_id().to_string(),
            operation: "subject_soul.autonomous_cycle".to_string(),
            scope,
            mutations,
        };
        let post_image = *post_image;
        let store_plan = SubjectSoulStoreMutationPlan::new(
            &intent_digest,
            &full_intent_digest,
            expected_state,
            SubjectSoulStorePostImage {
                head: *post_image.head,
                manifest: *post_image.manifest,
                current_material: post_image.current_material.map(|value| *value),
                current_core: post_image.current_core.map(|value| *value),
                current_core_document: post_image.current_core_document.map(|value| *value),
                current_ledger: post_image.current_revision_ledger.map(|value| *value),
                current_ledger_document: post_image
                    .current_revision_ledger_document
                    .map(|value| *value),
            },
            batch,
            preconditions,
            operation_plan,
        )
        .map_err(|error| map_subject_soul_store_failure(operation, error))?;
        let store_plan = store_plan
            .bind_additional_owner_plan(
                &additional_mutations,
                &additional_preconditions,
                &additional_blob_preconditions,
            )
            .map_err(|error| map_subject_soul_store_failure(operation, error))?;
        Ok(Some(store_plan))
    }

    /// Applies one archive/restore/reset/reseed/delete request against the
    /// exact mounted Soul. Core owns lifecycle semantics; Store owns CAS,
    /// durable replay, capacity admission, and atomic commit.
    pub fn archive_subject_soul_self_governed(
        &self,
        operation_id: impl Into<String>,
        expected_state: SubjectSoulExpectedStateV1,
    ) -> SubjectSoulSdkResult<SubjectSoulMutationReportV1> {
        self.mutate_subject_soul_internal(SubjectSoulLifecycleMutationRequestV1 {
            operation_id: operation_id.into(),
            target_subject_id: self.config.scoped_runtime.mounted_subject_id.clone(),
            expected_state,
            authority: SubjectSoulLifecycleAuthorityV1::SelfGovernance {
                capability_digest: self.subject_soul_self_governance_capability_digest(),
            },
            action: SubjectSoulLifecycleActionV1::Archive,
        })
    }

    pub fn restore_subject_soul_self_governed(
        &self,
        operation_id: impl Into<String>,
        expected_state: SubjectSoulExpectedStateV1,
    ) -> SubjectSoulSdkResult<SubjectSoulMutationReportV1> {
        self.mutate_subject_soul_internal(SubjectSoulLifecycleMutationRequestV1 {
            operation_id: operation_id.into(),
            target_subject_id: self.config.scoped_runtime.mounted_subject_id.clone(),
            expected_state,
            authority: SubjectSoulLifecycleAuthorityV1::SelfGovernance {
                capability_digest: self.subject_soul_self_governance_capability_digest(),
            },
            action: SubjectSoulLifecycleActionV1::Restore,
        })
    }

    pub fn mutate_subject_soul(
        &self,
        request: SubjectSoulLifecycleMutationRequestV1,
    ) -> SubjectSoulSdkResult<SubjectSoulMutationReportV1> {
        let mut request = request;
        self.bind_lifecycle_target(&mut request);
        if matches!(
            &request.authority,
            SubjectSoulLifecycleAuthorityV1::SelfGovernance { .. }
        ) {
            return Err(subject_soul_sdk_error(
                match request.action {
                    SubjectSoulLifecycleActionV1::Archive => SubjectSoulSdkOperation::Archive,
                    SubjectSoulLifecycleActionV1::Restore => SubjectSoulSdkOperation::Restore,
                    SubjectSoulLifecycleActionV1::Reset { .. } => SubjectSoulSdkOperation::Reset,
                    SubjectSoulLifecycleActionV1::Reseed { .. } => SubjectSoulSdkOperation::Reseed,
                    SubjectSoulLifecycleActionV1::Delete { .. } => SubjectSoulSdkOperation::Delete,
                },
                SubjectSoulLifecycleErrorKey::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            ));
        }
        self.mutate_subject_soul_internal(request)
    }
}

impl MemoryRuntime {
    pub(super) fn mutate_subject_soul_internal(
        &self,
        request: SubjectSoulLifecycleMutationRequestV1,
    ) -> SubjectSoulSdkResult<SubjectSoulMutationReportV1> {
        let operation = match request.action {
            SubjectSoulLifecycleActionV1::Archive => SubjectSoulSdkOperation::Archive,
            SubjectSoulLifecycleActionV1::Restore => SubjectSoulSdkOperation::Restore,
            SubjectSoulLifecycleActionV1::Reset { .. } => SubjectSoulSdkOperation::Reset,
            SubjectSoulLifecycleActionV1::Reseed { .. } => SubjectSoulSdkOperation::Reseed,
            SubjectSoulLifecycleActionV1::Delete { .. } => SubjectSoulSdkOperation::Delete,
        };
        request.validate_contract().map_err(|error| {
            subject_soul_sdk_error(
                operation,
                error.key,
                subject_soul_error_disposition(error.key),
            )
        })?;
        let owner = self.subject_soul_owner_for_mounted(operation)?;
        if request.target_subject_id != owner.subject_id {
            return Err(subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::TargetNotMounted,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        }
        let (actor_subject_id, operation_kind) =
            self.admit_subject_soul_lifecycle_authority(&request, operation)?;
        let intent_digest =
            subject_soul_lifecycle_intent_digest_v1(&owner, &request).map_err(|error| {
                subject_soul_sdk_error(
                    operation,
                    error.key,
                    subject_soul_error_disposition(error.key),
                )
            })?;
        let identity = self
            .mounted_operation_identity(
                &request.operation_id,
                &owner.subject_id,
                &actor_subject_id,
                operation_kind,
            )
            .map_err(|_| {
                subject_soul_sdk_error(
                    operation,
                    SubjectSoulLifecycleErrorKey::OperationConflict,
                    SoulGovernanceSdkErrorDisposition::OperationConflict,
                )
            })?;
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            )
        })?;
        let runtime_budget = self.runtime_budget();
        if let Some(report) = store
            .preflight_subject_soul_operation(&identity, &intent_digest, &runtime_budget)
            .map_err(|error| map_subject_soul_store_failure(operation, error))?
        {
            return Ok(report);
        }
        let current = store
            .read_verified_subject_soul(
                &owner.memory_space_id,
                &owner.soul_id,
                &SubjectSoulReadRequestV1 {
                    target_subject_id: owner.subject_id.clone(),
                    selector: SubjectSoulReadSelectorV1::Current,
                    view: SubjectSoulReadViewV1::RuntimePrivate,
                },
                &runtime_budget,
            )
            .map_err(|error| map_subject_soul_store_failure(operation, error))?;
        let snapshot = self.subject_soul_snapshot_from_read(&current, operation)?;
        let next_generation = snapshot.head.generation.checked_add(1).ok_or_else(|| {
            subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::CapacityExceeded,
                SoulGovernanceSdkErrorDisposition::CapacityRejected,
            )
        })?;
        let revision_addresses =
            matches!(request.action, SubjectSoulLifecycleActionV1::Reseed { .. })
                .then(|| {
                    self.subject_soul_revision_addresses(&owner, next_generation, 1, operation)
                })
                .transpose()?;
        let destructive = matches!(
            request.action,
            SubjectSoulLifecycleActionV1::Reset { .. }
                | SubjectSoulLifecycleActionV1::Reseed { .. }
                | SubjectSoulLifecycleActionV1::Delete { .. }
        );
        let tombstone_key = destructive
            .then(|| {
                subject_soul_generation_tombstone_key(
                    &owner.memory_space_id,
                    &owner.subject_id,
                    &owner.soul_id,
                    snapshot.head.generation,
                )
                .map_err(|_| {
                    subject_soul_sdk_error(
                        operation,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })
            })
            .transpose()?;
        let planned_at = self.config.clock.now_secs();
        let plan = plan_subject_soul_lifecycle_v1(
            &owner,
            &request,
            &snapshot,
            revision_addresses.as_ref(),
            tombstone_key.as_deref(),
            planned_at,
        )
        .map_err(|error| {
            subject_soul_sdk_error(
                operation,
                error.key,
                subject_soul_error_disposition(error.key),
            )
        })?;
        if plan.intent_digest != intent_digest || plan.expected_state != request.expected_state {
            return Err(subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            ));
        }

        let scope_key =
            subject_soul_scope_key(&owner.memory_space_id, &owner.subject_id, &owner.soul_id)
                .map_err(|_| {
                    subject_soul_sdk_error(
                        operation,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })?;
        let mut preconditions = vec![
            StoreJsonPrecondition::Exact {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                key: scope_key.clone(),
                value: serde_json::to_value(&snapshot.head).map_err(|_| {
                    subject_soul_sdk_error(
                        operation,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })?,
            },
            StoreJsonPrecondition::Exact {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: scope_key.clone(),
                value: serde_json::to_value(&snapshot.manifest).map_err(|_| {
                    subject_soul_sdk_error(
                        operation,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })?,
            },
        ];
        let mut mutations = vec![
            StoreMutation::PutJson {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                key: scope_key.clone(),
                value: serde_json::to_value(plan.post_head.as_ref()).map_err(|_| {
                    subject_soul_sdk_error(
                        operation,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })?,
                event_kind: MemoryStoreEventKind::MemoryControl,
                plane: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                record_key: scope_key.clone(),
            },
            StoreMutation::PutJson {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: scope_key.clone(),
                value: serde_json::to_value(plan.post_manifest.as_ref()).map_err(|_| {
                    subject_soul_sdk_error(
                        operation,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })?,
                event_kind: MemoryStoreEventKind::MemoryControl,
                plane: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                record_key: scope_key.clone(),
            },
        ];
        let mut replacement_addresses = BTreeSet::new();
        if let Some(material) = plan.new_material.as_deref() {
            let key = subject_soul_revision_material_key(
                &owner.memory_space_id,
                &owner.subject_id,
                &owner.soul_id,
                material.generation,
                material.revision,
            )
            .map_err(|_| {
                subject_soul_sdk_error(
                    operation,
                    SubjectSoulLifecycleErrorKey::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::RepairRequired,
                )
            })?;
            replacement_addresses.insert((
                SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
                key.clone(),
            ));
            mutations.push(StoreMutation::PutJson {
                namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
                key: key.clone(),
                value: serde_json::to_value(material).map_err(|_| {
                    subject_soul_sdk_error(
                        operation,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })?,
                event_kind: MemoryStoreEventKind::MemoryControl,
                plane: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
                record_key: key,
            });
        }
        for document in [
            plan.new_core_document.as_deref(),
            plan.new_revision_ledger_document.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            replacement_addresses
                .insert((document.namespace.clone(), document.physical_key.clone()));
            mutations.push(StoreMutation::PutJson {
                namespace: document.namespace.clone(),
                key: document.physical_key.clone(),
                value: serde_json::to_value(document).map_err(|_| {
                    subject_soul_sdk_error(
                        operation,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })?,
                event_kind: MemoryStoreEventKind::MemoryControl,
                plane: document.namespace.clone(),
                record_key: document.physical_key.clone(),
            });
        }
        preconditions.extend(
            current
                .relationship_projection_purge_preconditions(&plan.purge_manifest_addresses)
                .map_err(|error| map_subject_soul_store_failure(operation, error))?,
        );
        for address in &plan.purge_manifest_addresses {
            let key = (address.namespace.clone(), address.physical_key.clone());
            let prior = current
                .closure_documents
                .iter()
                .find(|(candidate, _)| candidate == &key)
                .map(|(_, value)| value.clone())
                .ok_or_else(|| {
                    subject_soul_sdk_error(
                        operation,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })?;
            preconditions.push(StoreJsonPrecondition::Exact {
                namespace: address.namespace.clone(),
                key: address.physical_key.clone(),
                value: prior,
            });
            if !replacement_addresses.contains(&key) {
                mutations.push(StoreMutation::DeleteJson {
                    namespace: address.namespace.clone(),
                    key: address.physical_key.clone(),
                    event_kind: MemoryStoreEventKind::MemoryControl,
                    plane: address.namespace.clone(),
                    record_key: address.physical_key.clone(),
                });
            }
        }
        for (namespace, key) in &replacement_addresses {
            if !plan
                .purge_manifest_addresses
                .iter()
                .any(|address| address.namespace == *namespace && address.physical_key == *key)
            {
                preconditions.push(StoreJsonPrecondition::Absent {
                    namespace: namespace.clone(),
                    key: key.clone(),
                });
            }
        }
        if let (Some(tombstone), Some(key)) = (plan.tombstone.as_deref(), tombstone_key.as_ref()) {
            preconditions.push(StoreJsonPrecondition::Absent {
                namespace: SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE.to_string(),
                key: key.clone(),
            });
            mutations.push(StoreMutation::PutJson {
                namespace: SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE.to_string(),
                key: key.clone(),
                value: serde_json::to_value(tombstone).map_err(|_| {
                    subject_soul_sdk_error(
                        operation,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })?,
                event_kind: MemoryStoreEventKind::MemoryControl,
                plane: SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE.to_string(),
                record_key: key.clone(),
            });
        }
        let changed_count = mutations.len();
        let operation_plan = StoreMutationOperationPlan::new(
            identity.clone(),
            canonical_mor_intent_digest_from_core_digest(&intent_digest).map_err(|_| {
                subject_soul_sdk_error(
                    operation,
                    SubjectSoulLifecycleErrorKey::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::RepairRequired,
                )
            })?,
            MemoryMutationEffect::Changed,
            changed_count,
            &actor_subject_id,
            planned_at,
        )
        .map_err(|_| {
            subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            )
        })?;
        let action_label = match request.action {
            SubjectSoulLifecycleActionV1::Archive => "archive",
            SubjectSoulLifecycleActionV1::Restore => "restore",
            SubjectSoulLifecycleActionV1::Reset { .. } => "reset",
            SubjectSoulLifecycleActionV1::Reseed { .. } => "reseed",
            SubjectSoulLifecycleActionV1::Delete { .. } => "delete",
        };
        let event_id = format!("subject-soul-event:{}", identity.storage_key());
        mutations.push(StoreMutation::AppendEvent {
            event: Box::new(
                MemoryStoreEvent::new(
                    &event_id,
                    MemoryStoreEventKind::MemoryControl,
                    self.memory_write_transaction_scope(),
                    planned_at,
                )
                .with_plane(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE)
                .with_record_key(&scope_key)
                .with_content_hash(&plan.post_head.head_digest)
                .with_payload("action", action_label)
                .with_payload("generation", plan.post_head.generation.to_string())
                .with_payload(
                    "state",
                    format!("{:?}", plan.post_head.state).to_ascii_lowercase(),
                ),
            ),
        });
        let batch = StoreMutationBatch {
            transaction_id: operation_plan.transaction_id().to_string(),
            operation: format!("subject_soul.{action_label}"),
            scope: self.memory_write_transaction_scope(),
            mutations,
        };
        let post_image = match request.action {
            SubjectSoulLifecycleActionV1::Archive | SubjectSoulLifecycleActionV1::Restore => {
                SubjectSoulStorePostImage {
                    head: *plan.post_head,
                    manifest: *plan.post_manifest,
                    current_material: snapshot.current_material,
                    current_core: snapshot.current_core,
                    current_core_document: snapshot.current_core_document,
                    current_ledger: snapshot.current_revision_ledger,
                    current_ledger_document: snapshot.current_revision_ledger_document,
                }
            }
            SubjectSoulLifecycleActionV1::Reset { .. }
            | SubjectSoulLifecycleActionV1::Delete { .. } => SubjectSoulStorePostImage {
                head: *plan.post_head,
                manifest: *plan.post_manifest,
                current_material: None,
                current_core: None,
                current_core_document: None,
                current_ledger: None,
                current_ledger_document: None,
            },
            SubjectSoulLifecycleActionV1::Reseed { .. } => SubjectSoulStorePostImage {
                head: *plan.post_head,
                manifest: *plan.post_manifest,
                current_material: plan.new_material.map(|value| *value),
                current_core: plan.new_core.map(|value| *value),
                current_core_document: plan.new_core_document.map(|value| *value),
                current_ledger: plan.new_revision_ledger.map(|value| *value),
                current_ledger_document: plan.new_revision_ledger_document.map(|value| *value),
            },
        };
        let store_plan = SubjectSoulStoreMutationPlan::new(
            &intent_digest,
            &intent_digest,
            request.expected_state,
            post_image,
            batch,
            preconditions,
            operation_plan,
        )
        .map_err(|error| map_subject_soul_store_failure(operation, error))?;
        let outcome = store
            .commit_subject_soul_mutation_with_runtime_budget(store_plan, &runtime_budget)
            .map_err(|error| map_subject_soul_store_failure(operation, error))?;
        if outcome.learning_work_enqueued() {
            self.notify_learning_wake_sinks();
        }
        match outcome {
            SubjectSoulStoreMutationOutcome::Committed { result, .. }
            | SubjectSoulStoreMutationOutcome::Replayed { result, .. } => Ok(result),
        }
    }

    /// Returns the Store-open proof required for the first relationship-root
    /// mutation. A non-pristine relationship fails closed instead of returning
    /// a reusable absence token.
    pub fn relationship_source_pristine_expected_state(
        &self,
        relationship_id: &str,
    ) -> RelationshipSourceSdkResult<RelationshipSourceExpectedStateV1> {
        let operation = RelationshipSourceSdkOperation::Control;
        self.ensure_subject_authority().map_err(|_| {
            relationship_source_sdk_error(
                operation,
                RelationshipSourceControlErrorKeyV1::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            )
        })?;
        let relationship_id = relationship_id.trim();
        if relationship_id.is_empty() {
            return Err(relationship_source_sdk_error(
                operation,
                RelationshipSourceControlErrorKeyV1::TargetMismatch,
                SoulGovernanceSdkErrorDisposition::ContractRejected,
            ));
        }
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            relationship_source_sdk_error(
                operation,
                RelationshipSourceControlErrorKeyV1::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            )
        })?;
        let certificate = store.subject_soul_open_closure_certificate();
        if !certificate
            .proves_zero_relationship_artifacts(&self.config.memory_space_id, relationship_id)
        {
            return Err(relationship_source_sdk_error(
                operation,
                RelationshipSourceControlErrorKeyV1::RevisionConflict,
                SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
            ));
        }
        Ok(RelationshipSourceExpectedStateV1::PristineAbsent {
            closure_certificate_digest: certificate.digest().to_string(),
        })
    }

    /// Applies one typed relationship-source mutation through Core planning and
    /// the Store operation-aware transaction owner.
    pub fn control_relationship_source(
        &self,
        intent: RelationshipSourceControlIntentV1,
    ) -> RelationshipSourceSdkResult<RelationshipSourceControlReportV1> {
        if !matches!(
            &intent.authority,
            RelationshipSourceControlAuthorityV1::HumanUser { .. }
        ) {
            return Err(relationship_source_sdk_error(
                RelationshipSourceSdkOperation::Control,
                RelationshipSourceControlErrorKeyV1::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            ));
        }
        self.control_relationship_source_internal(intent)
    }
}
