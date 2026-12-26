#[allow(unused_imports)]
use bm_core::compact_runtime::CompactBTreeExt;

#[allow(unused_imports)]
use bm_core::compact_runtime::CompactSortExt;

use std::collections::{BTreeMap, BTreeSet};

use bm_core::budget::RuntimeBudgetReport;

use bm_core::memory::{
    validate_relationship_source_post_image, CoreRevisionLedger, MemoryMutationAuditRecord,
    MemoryMutationReceipt, RelationshipSourceConstitutionV1, RelationshipSourceControlOutcomeV1,
    RelationshipSourceControlPlanV1, RelationshipSourceControlReportV1,
    RelationshipSourceExpectedStateV1, RelationshipSourceScopeManifestV1, SelfAuthoredCore,
    SubjectSoulContractError, SubjectSoulExpectedStateV1, SubjectSoulGenerationTombstoneV1,
    SubjectSoulLifecycleErrorKey, SubjectSoulLifecycleHeadV1, SubjectSoulLifecycleStateV1,
    SubjectSoulMutationOutcomeV1, SubjectSoulMutationReportV1, SubjectSoulOwnedDocumentV1,
    SubjectSoulOwnerV1, SubjectSoulReadOutcomeV1, SubjectSoulReadRequestV1,
    SubjectSoulReadSelectorV1, SubjectSoulReadViewV1, SubjectSoulRelationshipProjectionPlanV1,
    SubjectSoulRelationshipProjectionV1, SubjectSoulRelationshipRuntimeInputV1,
    SubjectSoulRevisionMaterialV1, SubjectSoulScopeManifestV1, SubjectSoulTerminatedGenerationV1,
    SubjectSoulVerifiedSnapshotV1, VerifiedSubjectSoulReadViewV1,
};

use bm_core::{Error, Result};

use serde::de::DeserializeOwned;

use serde_json::Value;

use sha2::{Digest, Sha256};

use super::schema::{
    admit_store_json_document, canonical_mor_intent_digest_from_core_digest,
    is_relationship_source_protected_json_namespace, is_subject_global_soul_json_namespace,
    is_subject_soul_protected_json_namespace, relationship_source_revision_key,
    subject_soul_generation_tombstone_key, subject_soul_protected_json_namespaces,
    subject_soul_relationship_projection_key, subject_soul_revision_material_key,
    subject_soul_scope_key, RelationshipSourceDurableOperationResultV1,
    SubjectSoulDurableOperationResultV1, RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE,
    RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE, RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE,
    SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE, SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
    SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE, SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE,
    SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE, SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};

use super::transaction::{BackendTransactionState, StoreImmutableReadSession};

use super::{
    canonical_subject_soul_full_intent_digest, StoreBlobPrecondition, StoreCapacityBudget,
    StoreEngine, StoreJsonPrecondition, StoreMutation, StoreMutationBatch,
    StoreMutationOperationOutcome, StoreMutationOperationPlan, StorePlatform, StoreReadReceipt,
    StoreSnapshot,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SubjectSoulStoreMutationAuthority(());

impl SubjectSoulStoreMutationAuthority {
    fn issue() -> Self {
        Self(())
    }

    #[cfg(test)]
    pub(crate) fn issue_for_test() -> Self {
        Self(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SubjectSoulStoreFailureStage {
    Contract,
    ExpectedState,
    RepairRequired,
    Capacity,
    Commit,
}

impl SubjectSoulStoreFailureStage {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Contract => "subject_soul_store_contract",
            Self::ExpectedState => "subject_soul_store_expected_state",
            Self::RepairRequired => "subject_soul_store_repair_required",
            Self::Capacity => "subject_soul_store_capacity",
            Self::Commit => "subject_soul_store_commit",
        }
    }
}

impl std::fmt::Display for SubjectSoulStoreFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.stage.as_str(), self.detail)
    }
}

#[derive(Debug)]
pub(crate) struct SubjectSoulStoreFailure {
    stage: SubjectSoulStoreFailureStage,
    lifecycle_error_key: SubjectSoulLifecycleErrorKey,
    detail: String,
}

impl SubjectSoulStoreFailure {
    fn contract(error: SubjectSoulContractError) -> Self {
        Self {
            stage: SubjectSoulStoreFailureStage::Contract,
            lifecycle_error_key: error.key,
            detail: error.reason,
        }
    }

    fn repair(detail: impl Into<String>) -> Self {
        Self {
            stage: SubjectSoulStoreFailureStage::RepairRequired,
            lifecycle_error_key: SubjectSoulLifecycleErrorKey::RepairRequired,
            detail: detail.into(),
        }
    }

    pub(crate) fn from_store(error: Error) -> Self {
        let source_stage = error.stage();
        let (stage, lifecycle_error_key) = if error.class() == Some(bm_core::ErrorClass::Conflict)
            && !source_stage.contains("precondition")
        {
            (
                SubjectSoulStoreFailureStage::ExpectedState,
                SubjectSoulLifecycleErrorKey::OperationConflict,
            )
        } else if source_stage.contains("precondition") {
            (
                SubjectSoulStoreFailureStage::ExpectedState,
                SubjectSoulLifecycleErrorKey::GenerationConflict,
            )
        } else if source_stage.contains("budget") || source_stage.contains("capacity") {
            (
                SubjectSoulStoreFailureStage::Capacity,
                SubjectSoulLifecycleErrorKey::CapacityExceeded,
            )
        } else if source_stage.contains("repair") || source_stage.contains("closure") {
            (
                SubjectSoulStoreFailureStage::RepairRequired,
                SubjectSoulLifecycleErrorKey::RepairRequired,
            )
        } else {
            (
                SubjectSoulStoreFailureStage::Commit,
                SubjectSoulLifecycleErrorKey::RepairRequired,
            )
        };
        Self {
            stage,
            lifecycle_error_key,
            detail: error.to_string(),
        }
    }

    pub(crate) const fn stage(&self) -> SubjectSoulStoreFailureStage {
        self.stage
    }

    pub(crate) const fn lifecycle_error_key(&self) -> SubjectSoulLifecycleErrorKey {
        self.lifecycle_error_key
    }

    pub(crate) fn into_store_error(self) -> Error {
        if self.stage == SubjectSoulStoreFailureStage::ExpectedState {
            Error::conflict(self.stage.as_str(), self.detail)
        } else {
            Error::config(self.stage.as_str(), self.detail)
        }
    }
}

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
    fn validate(&self) -> std::result::Result<(), SubjectSoulStoreFailure> {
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
pub(crate) struct SubjectSoulStoreMutationPlan {
    expected_state: SubjectSoulExpectedStateV1,
    post_image: SubjectSoulStorePostImage,
    batch: StoreMutationBatch,
    preconditions: Vec<StoreJsonPrecondition>,
    blob_preconditions: Vec<StoreBlobPrecondition>,
    operation: StoreMutationOperationPlan,
    durable_result: SubjectSoulDurableOperationResultV1,
    core_intent_digest: String,
    full_intent_digest: String,
    composite_binding_verified: bool,
}

mod retirement;

impl SubjectSoulStoreMutationPlan {
    pub(crate) fn new(
        core_intent_digest: &str,
        full_intent_digest: &str,
        expected_state: SubjectSoulExpectedStateV1,
        post_image: SubjectSoulStorePostImage,
        mut batch: StoreMutationBatch,
        mut preconditions: Vec<StoreJsonPrecondition>,
        operation: StoreMutationOperationPlan,
    ) -> std::result::Result<Self, SubjectSoulStoreFailure> {
        let operation =
            operation.authorize_subject_soul(SubjectSoulStoreMutationAuthority::issue());
        let mor_intent_digest = canonical_mor_intent_digest_from_core_digest(full_intent_digest)
            .map_err(SubjectSoulStoreFailure::from_store)?;
        expected_state
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::contract)?;
        post_image.validate()?;
        let state_before = match &expected_state {
            SubjectSoulExpectedStateV1::PristineAbsent { .. } => {
                SubjectSoulLifecycleStateV1::Unseeded
            }
            SubjectSoulExpectedStateV1::Exact {
                lifecycle_state, ..
            } => *lifecycle_state,
        };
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
                "Subject Soul mutation requires exactly one safe lifecycle event",
            ));
        };
        let receipt_key = operation.identity().storage_key();
        let committed_report = SubjectSoulMutationReportV1 {
            outcome: SubjectSoulMutationOutcomeV1::Committed,
            state_before,
            state_after: post_image.head.state,
            generation: post_image.head.generation,
            revision: post_image.head.current_revision,
            head_digest: Some(post_image.head.head_digest.clone()),
            transaction_id: Some(operation.transaction_id().to_string()),
            durable_receipt_ref: Some(receipt_key.clone()),
            replayed: false,
            safe_event_ref: Some(safe_event_ref.clone()),
        };
        let durable_result = SubjectSoulDurableOperationResultV1::new(
            operation.identity().clone(),
            post_image.head.soul_id.clone(),
            committed_report,
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;
        preconditions.push(StoreJsonPrecondition::Absent {
            namespace: SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE.to_string(),
            key: receipt_key.clone(),
        });
        batch.mutations.push(StoreMutation::PutJson {
            namespace: SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE.to_string(),
            key: receipt_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&durable_result).map_err(|error| {
                SubjectSoulStoreFailure::repair(format!(
                    "cannot encode durable Subject Soul result: {error}"
                ))
            })?,
            event_kind: super::MemoryStoreEventKind::MemoryControl,
            plane: SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE.to_string(),
            record_key: receipt_key,
        });
        let visual_withdrawal = operation.identity().operation_kind()
            == bm_core::memory::MemoryMutationOperationKind::VisualMemoryWithdrawal;
        let retirement = operation.identity().operation_kind()
            == bm_core::memory::MemoryMutationOperationKind::RetiredSubjectResidueErase;
        let operation = if retirement {
            retirement::bind_result(operation, &durable_result, &batch)?
        } else if visual_withdrawal {
            use bm_core::memory::MemoryMutationBusinessResult::VisualWithdrawal;
            let Some(VisualWithdrawal {
                deleted: true,
                redacted_turns,
                ..
            }) = operation.business_result()
            else {
                return Err(SubjectSoulStoreFailure::repair(
                    "missing visual withdrawal result",
                ));
            };
            if batch.operation != "conversation.transcript.lifecycle.subject_soul"
                || !batch.mutations.iter().any(|m| matches!(m,StoreMutation::PutJson{namespace,..} if namespace==super::perception::PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE))
            {
                return Err(SubjectSoulStoreFailure::repair("invalid visual withdrawal plan"));
            }
            let redacted_turns = *redacted_turns;
            let owner_effect_digest = super::schema::visual_owner_effect_digest(
                operation.transaction_id(),
                Some(&durable_result),
            );
            operation.with_business_result(VisualWithdrawal {
                deleted: true,
                redacted_turns,
                owner_effect_digest,
            })
        } else {
            operation
        };
        let plan = Self {
            expected_state,
            post_image,
            batch,
            preconditions,
            blob_preconditions: Vec::new(),
            operation,
            durable_result,
            core_intent_digest: core_intent_digest.to_string(),
            full_intent_digest: full_intent_digest.to_string(),
            composite_binding_verified: !retirement && core_intent_digest == full_intent_digest,
        };
        if !visual_withdrawal && !retirement && plan.operation.intent_digest() != mor_intent_digest
        {
            return Err(SubjectSoulStoreFailure::repair(
                "Subject Soul operation MOR intent is not bound to the full owner plan digest",
            ));
        }
        plan.validate_binding()?;
        Ok(plan)
    }

    fn validate_binding(&self) -> std::result::Result<(), SubjectSoulStoreFailure> {
        let head_key = subject_soul_scope_key(
            &self.post_image.head.memory_space_id,
            &self.post_image.head.subject_id,
            &self.post_image.head.soul_id,
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;
        if self.batch.scope.memory_space_id != self.post_image.head.memory_space_id
            || self.batch.scope.subject_id != self.post_image.head.subject_id
            || self.operation.identity().memory_space_id() != self.post_image.head.memory_space_id
            || self.operation.identity().mounted_subject_id() != self.post_image.head.subject_id
        {
            return Err(SubjectSoulStoreFailure::repair(
                "batch scope is not the exact Subject Soul post-image owner",
            ));
        }
        let head_value = mutation_put_value(
            &self.batch,
            SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
            &head_key,
        )?;
        let manifest_value = mutation_put_value(
            &self.batch,
            SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
            &head_key,
        )?;
        if head_value
            != bm_core::compact_runtime::json::to_value(&self.post_image.head).map_err(|error| {
                SubjectSoulStoreFailure::repair(format!("cannot encode typed head: {error}"))
            })?
            || manifest_value
                != bm_core::compact_runtime::json::to_value(&self.post_image.manifest).map_err(
                    |error| {
                        SubjectSoulStoreFailure::repair(format!(
                            "cannot encode typed manifest: {error}"
                        ))
                    },
                )?
        {
            return Err(SubjectSoulStoreFailure::repair(
                "typed plan head/manifest differs from the batch post-image",
            ));
        }
        validate_expected_preconditions(&self.expected_state, &head_key, &self.preconditions)
    }

    pub(super) fn batch(&self) -> &StoreMutationBatch {
        &self.batch
    }

    pub(super) fn preconditions(&self) -> &[StoreJsonPrecondition] {
        &self.preconditions
    }

    pub(crate) fn bind_additional_owner_plan(
        mut self,
        mutations: &[StoreMutation],
        preconditions: &[StoreJsonPrecondition],
        blob_preconditions: &[StoreBlobPrecondition],
    ) -> std::result::Result<Self, SubjectSoulStoreFailure> {
        self.verify_additional_owner_plan(mutations, preconditions, blob_preconditions)?;
        self.blob_preconditions = blob_preconditions.to_vec();
        self.composite_binding_verified = true;
        Ok(self)
    }

    fn verify_additional_owner_plan(
        &self,
        mutations: &[StoreMutation],
        preconditions: &[StoreJsonPrecondition],
        blob_preconditions: &[StoreBlobPrecondition],
    ) -> std::result::Result<(), SubjectSoulStoreFailure> {
        let expected = Self::additional_owner_digest(
            &self.core_intent_digest,
            mutations,
            preconditions,
            blob_preconditions,
        )?;
        if expected != self.full_intent_digest {
            return Err(SubjectSoulStoreFailure::repair(
                "Subject Soul operation full intent does not bind every additional owner effect",
            ));
        }
        Ok(())
    }

    fn additional_owner_digest(
        core: &str,
        mutations: &[StoreMutation],
        preconditions: &[StoreJsonPrecondition],
        blob_preconditions: &[StoreBlobPrecondition],
    ) -> std::result::Result<String, SubjectSoulStoreFailure> {
        let protected = mutations.iter().any(|mutation| {
            matches!(mutation,
                StoreMutation::PutJson { namespace, .. }
                    | StoreMutation::DeleteJson { namespace, .. }
                    if is_subject_soul_protected_json_namespace(namespace)
                        || is_relationship_source_protected_json_namespace(namespace))
        }) || preconditions.iter().any(|precondition| {
            let (namespace, _) = precondition.address();
            is_subject_soul_protected_json_namespace(namespace)
                || is_relationship_source_protected_json_namespace(namespace)
        });
        if protected {
            return Err(SubjectSoulStoreFailure::repair(
                "additional owner plan must not contain protected Soul/Relationship addresses",
            ));
        }
        canonical_subject_soul_full_intent_digest(
            core,
            mutations,
            preconditions,
            blob_preconditions,
        )
        .map_err(SubjectSoulStoreFailure::from_store)
    }

    pub(super) fn append_governance_blob_preconditions(
        mut self,
        incoming: Vec<StoreBlobPrecondition>,
    ) -> std::result::Result<Self, SubjectSoulStoreFailure> {
        for precondition in incoming {
            let (namespace, key) = match &precondition {
                StoreBlobPrecondition::Absent { namespace, key }
                | StoreBlobPrecondition::ExactDigest { namespace, key, .. } => (namespace, key),
            };
            if let Some(existing) = self.blob_preconditions.iter().find(|candidate| {
                let (candidate_namespace, candidate_key) = match candidate {
                    StoreBlobPrecondition::Absent { namespace, key }
                    | StoreBlobPrecondition::ExactDigest { namespace, key, .. } => (namespace, key),
                };
                candidate_namespace == namespace && candidate_key == key
            }) {
                if existing != &precondition {
                    return Err(SubjectSoulStoreFailure::repair(
                        "governance completion carries a conflicting blob precondition",
                    ));
                }
            } else {
                self.blob_preconditions.push(precondition);
            }
        }
        Ok(self)
    }

    pub(super) fn bind_governance_completion(
        mut self,
        batch: StoreMutationBatch,
        preconditions: Vec<StoreJsonPrecondition>,
    ) -> std::result::Result<Self, SubjectSoulStoreFailure> {
        if batch.scope != self.batch.scope || batch.transaction_id.trim().is_empty() {
            return Err(SubjectSoulStoreFailure::repair(
                "governance completion scope/transaction differs from the typed Soul owner",
            ));
        }
        for original in &self.batch.mutations {
            let is_result = matches!(original,
                StoreMutation::PutJson { namespace, .. }
                    if namespace == SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE);
            if !is_result && !batch.mutations.contains(original) {
                return Err(SubjectSoulStoreFailure::repair(
                    "governance completion dropped or rewrote a typed Soul mutation",
                ));
            }
        }
        for original in &self.preconditions {
            let is_result = matches!(original,
                StoreJsonPrecondition::Absent { namespace, .. }
                    if namespace == SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE);
            if !is_result && !preconditions.contains(original) {
                return Err(SubjectSoulStoreFailure::repair(
                    "governance completion dropped or rewrote a typed Soul precondition",
                ));
            }
        }

        let transaction_id = batch.transaction_id.clone();
        self.operation = self.operation.bind_subject_soul_transaction(
            transaction_id.clone(),
            SubjectSoulStoreMutationAuthority::issue(),
        );
        self.durable_result.committed_report.transaction_id = Some(transaction_id);
        self.durable_result = SubjectSoulDurableOperationResultV1::new(
            self.durable_result.identity.clone(),
            self.durable_result.soul_id.clone(),
            self.durable_result.committed_report.clone(),
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;
        let result_key = self.durable_result.identity.storage_key();
        let mut batch = batch;
        let mut result_values = batch
            .mutations
            .iter_mut()
            .filter_map(|mutation| match mutation {
                StoreMutation::PutJson {
                    namespace,
                    key,
                    value,
                    ..
                } if namespace == SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE && key == &result_key => {
                    Some(value)
                }
                _ => None,
            });
        let Some(result_value) = result_values.next() else {
            return Err(SubjectSoulStoreFailure::repair(
                "governance completion requires one exact durable Soul result mutation",
            ));
        };
        if result_values.next().is_some() {
            return Err(SubjectSoulStoreFailure::repair(
                "governance completion contains duplicate durable Soul result mutations",
            ));
        }
        *result_value =
            bm_core::compact_runtime::json::to_value(&self.durable_result).map_err(|error| {
                SubjectSoulStoreFailure::repair(format!(
                    "cannot encode governance-bound durable Soul result: {error}"
                ))
            })?;
        self.batch = batch;
        self.preconditions = preconditions;
        self.validate_binding()?;
        Ok(self)
    }
}

fn mutation_put_value(
    batch: &StoreMutationBatch,
    expected_namespace: &str,
    expected_key: &str,
) -> std::result::Result<Value, SubjectSoulStoreFailure> {
    let values = batch
        .mutations
        .iter()
        .filter_map(|mutation| match mutation {
            StoreMutation::PutJson {
                namespace,
                key,
                value,
                ..
            } if namespace == expected_namespace && key == expected_key => Some(value.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    match values.as_slice() {
        [value] => Ok(value.clone()),
        _ => Err(SubjectSoulStoreFailure::repair(format!(
            "typed plan requires one exact {expected_namespace}/{expected_key} PutJson"
        ))),
    }
}

fn validate_expected_preconditions(
    expected: &SubjectSoulExpectedStateV1,
    scope_key: &str,
    preconditions: &[StoreJsonPrecondition],
) -> std::result::Result<(), SubjectSoulStoreFailure> {
    let head = find_precondition(
        preconditions,
        SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
        scope_key,
    );
    let manifest = find_precondition(
        preconditions,
        SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
        scope_key,
    );
    match expected {
        SubjectSoulExpectedStateV1::PristineAbsent { .. } => {
            if !matches!(head, Some(StoreJsonPrecondition::Absent { .. }))
                || !matches!(manifest, Some(StoreJsonPrecondition::Absent { .. }))
            {
                return Err(SubjectSoulStoreFailure {
                    stage: SubjectSoulStoreFailureStage::ExpectedState,
                    lifecycle_error_key: SubjectSoulLifecycleErrorKey::GenerationConflict,
                    detail: "pristine Subject Soul requires Absent head and manifest CAS"
                        .to_string(),
                });
            }
        }
        SubjectSoulExpectedStateV1::Exact {
            generation,
            revision,
            lifecycle_state,
            head_digest,
            manifest_digest,
        } => {
            let Some(StoreJsonPrecondition::Exact {
                value: head_value, ..
            }) = head
            else {
                return Err(expected_state_failure(
                    "exact Subject Soul head CAS is missing",
                ));
            };
            let Some(StoreJsonPrecondition::Exact {
                value: manifest_value,
                ..
            }) = manifest
            else {
                return Err(expected_state_failure(
                    "exact Subject Soul manifest CAS is missing",
                ));
            };
            let observed_head: SubjectSoulLifecycleHeadV1 =
                decode_value(head_value).map_err(|e| {
                    SubjectSoulStoreFailure::repair(format!("invalid expected head: {e}"))
                })?;
            let observed_manifest: SubjectSoulScopeManifestV1 = decode_value(manifest_value)
                .map_err(|e| {
                    SubjectSoulStoreFailure::repair(format!("invalid expected manifest: {e}"))
                })?;
            if &observed_head.generation != generation
                || &observed_head.current_revision != revision
                || &observed_head.state != lifecycle_state
                || &observed_head.head_digest != head_digest
                || &observed_manifest.closure_digest != manifest_digest
            {
                return Err(expected_state_failure(
                    "typed expected state differs from exact head/manifest CAS",
                ));
            }
        }
    }
    Ok(())
}

fn expected_state_failure(detail: impl Into<String>) -> SubjectSoulStoreFailure {
    SubjectSoulStoreFailure {
        stage: SubjectSoulStoreFailureStage::ExpectedState,
        lifecycle_error_key: SubjectSoulLifecycleErrorKey::GenerationConflict,
        detail: detail.into(),
    }
}

fn find_precondition<'a>(
    preconditions: &'a [StoreJsonPrecondition],
    namespace: &str,
    key: &str,
) -> Option<&'a StoreJsonPrecondition> {
    preconditions
        .iter()
        .find(|precondition| precondition.exact_address() == Some((namespace, key)))
}

#[derive(Clone, Debug)]
pub(crate) struct StoreOpenClosureCertificate {
    digest: String,
    owners: CertifiedOwners,
}

#[derive(Clone, Debug)]
enum CertifiedOwners {
    Scan {
        soul: BTreeSet<(String, String, String)>,
        relationships: BTreeSet<(String, String)>,
    },
    #[cfg(feature = "sqlite-store")]
    Sqlite(super::sqlite::soul_scope::OwnerProof),
}
impl StoreOpenClosureCertificate {
    #[cfg(feature = "sqlite-store")]
    pub(crate) fn sqlite(proof: super::sqlite::soul_scope::OwnerProof, generation: u64) -> Self {
        let mut h = Sha256::new();
        h.update(b"sqlite_subject_soul_scope_proof_v1");
        h.update(proof.id);
        h.update(generation.to_be_bytes());
        Self {
            digest: format!("{:x}", h.finalize()),
            owners: CertifiedOwners::Sqlite(proof),
        }
    }
    pub(crate) fn digest(&self) -> &str {
        &self.digest
    }
    pub(crate) fn proves_zero_artifacts(
        &self,
        memory_space_id: &str,
        subject_id: &str,
        soul_id: &str,
    ) -> bool {
        match &self.owners {
            CertifiedOwners::Scan { soul, .. } => !soul.contains(&(
                memory_space_id.to_owned(),
                subject_id.to_owned(),
                soul_id.to_owned(),
            )),
            #[cfg(feature = "sqlite-store")]
            CertifiedOwners::Sqlite(proof) => {
                proof.proves_absence(memory_space_id, Some(subject_id), soul_id)
            }
        }
    }
    pub(crate) fn proves_zero_relationship_artifacts(
        &self,
        memory_space_id: &str,
        relationship_id: &str,
    ) -> bool {
        match &self.owners {
            CertifiedOwners::Scan { relationships, .. } => {
                !relationships.contains(&(memory_space_id.to_owned(), relationship_id.to_owned()))
            }
            #[cfg(feature = "sqlite-store")]
            CertifiedOwners::Sqlite(proof) => {
                proof.proves_absence(memory_space_id, None, relationship_id)
            }
        }
    }
}

pub(crate) fn validate_subject_soul_open_snapshot(
    snapshot: &StoreSnapshot,
) -> Result<StoreOpenClosureCertificate> {
    let json = snapshot
        .json_docs
        .iter()
        .map(|document| {
            (
                (document.namespace.clone(), document.key.clone()),
                document.value.clone(),
            )
        })
        .collect_btree_map();
    validate_subject_soul_closure_map(&json)
}

pub(crate) fn build_subject_soul_open_certificate(
    engine: &dyn StoreEngine,
    capacity: StoreCapacityBudget,
) -> Result<StoreOpenClosureCertificate> {
    let mut json = BTreeMap::new();
    for namespace in subject_soul_protected_json_namespaces() {
        for key in engine.list_json_keys(namespace)? {
            if json.len() >= capacity.kv_max_entries {
                return Err(Error::config(
                    "store_subject_soul_open_closure",
                    "protected Subject Soul closure exceeds bounded store capacity",
                ));
            }
            let value = engine.get_json_value(namespace, &key)?.ok_or_else(|| {
                Error::config(
                    "store_subject_soul_open_closure",
                    format!("listed protected address disappeared: {namespace}/{key}"),
                )
            })?;
            json.insert((namespace.to_string(), key), value);
        }
    }
    verify_protected_authorities(
        json,
        capacity,
        || closure_error("protected authority exceeds bounded Store capacity"),
        |ns, key| engine.get_json_value(ns, key),
    )
}

/// Complete protected roots with their exact source and operation evidence.
/// Both portable stores and the SQLite maintenance cursor use this proof.
pub(crate) fn verify_protected_authorities(
    mut json: BTreeMap<(String, String), Value>,
    capacity: StoreCapacityBudget,
    exhausted: fn() -> Error,
    mut read: impl FnMut(&str, &str) -> Result<Option<Value>>,
) -> Result<StoreOpenClosureCertificate> {
    for address in subject_soul_source_addresses(&json)? {
        if json.contains_key(&address) {
            continue;
        }
        if json.len() >= capacity.kv_max_entries {
            return Err(exhausted());
        }
        let value =
            read(&address.0, &address.1)?.ok_or_else(|| closure_error("Soul source is missing"))?;
        json.insert(address, value);
    }
    for address in subject_soul_persona_item_addresses(&json)? {
        if json.contains_key(&address) {
            continue;
        }
        if json.len() >= capacity.kv_max_entries {
            return Err(exhausted());
        }
        if let Some(value) = read(&address.0, &address.1)? {
            json.insert(address, value);
        }
    }
    let result_keys = json
        .keys()
        .filter_map(|(namespace, key)| {
            matches!(
                namespace.as_str(),
                SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE
                    | RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE
            )
            .then_some(key.clone())
        })
        .collect::<Vec<_>>();
    for key in result_keys {
        for namespace in [
            bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE,
            bm_core::memory::MEMORY_MUTATION_AUDIT_NAMESPACE,
        ] {
            let address = (namespace.to_string(), key.clone());
            if json.contains_key(&address) {
                continue;
            }
            if json.len() >= capacity.kv_max_entries {
                return Err(exhausted());
            }
            let value = read(namespace, &key)?.ok_or_else(|| {
                closure_error("durable Soul result is missing receipt/audit lineage")
            })?;
            json.insert(address, value);
        }
    }
    validate_subject_soul_closure_map(&json)
}

pub(crate) fn validate_subject_soul_transaction_post_image(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    operation_capacity: StoreCapacityBudget,
) -> Result<()> {
    let touches_subject_soul = batch.mutations.iter().any(|mutation| match mutation {
        StoreMutation::PutJson { namespace, .. } | StoreMutation::DeleteJson { namespace, .. } => {
            is_subject_soul_protected_json_namespace(namespace)
                || is_relationship_source_protected_json_namespace(namespace)
                || namespace
                    == crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
        }
        _ => false,
    });
    if !touches_subject_soul {
        return Ok(());
    }
    if after.json.len() > operation_capacity.kv_max_entries {
        return Err(Error::config(
            "subject_soul_store_capacity",
            "Subject Soul post-image read set exceeds operation capacity",
        ));
    }
    validate_destructive_known_key_closure(batch, before, after)?;
    validate_relationship_projection_refresh_closure(batch, before, after)?;
    validate_subject_soul_closure_map(&after.json).map(|_| ())
}

fn validate_relationship_projection_refresh_closure(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
) -> Result<()> {
    let changed_relationship_manifests = batch
        .mutations
        .iter()
        .filter_map(|mutation| match mutation {
            StoreMutation::PutJson {
                namespace, value, ..
            } if namespace == RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE => {
                Some(decode_value::<RelationshipSourceScopeManifestV1>(value))
            }
            _ => None,
        })
        .collect::<Result<Vec<_>>>()?;
    for manifest in changed_relationship_manifests {
        let prior_manifest_key = super::schema::relationship_source_scope_key(
            &manifest.memory_space_id,
            &manifest.relationship_id,
        )?;
        let prior_manifest = before
            .json
            .get(&(
                RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE.to_string(),
                prior_manifest_key,
            ))
            .map(decode_value::<RelationshipSourceScopeManifestV1>)
            .transpose()?;
        if prior_manifest.as_ref().is_some_and(|prior| {
            prior.current_revision == manifest.current_revision
                && prior.current_digest == manifest.current_digest
                && prior.closure_digest == manifest.closure_digest
        }) {
            continue;
        }
        let source_key = relationship_source_revision_key(
            &manifest.memory_space_id,
            &manifest.relationship_id,
            manifest.current_revision,
        )?;
        let source: RelationshipSourceConstitutionV1 = decode_value(
            after
                .json
                .get(&(
                    RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
                    source_key,
                ))
                .ok_or_else(|| {
                    closure_error("changed relationship manifest has no exact current source")
                })?,
        )?;
        let active_heads = after
            .json
            .iter()
            .filter(|((namespace, _), _)| {
                namespace.as_str() == SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE
            })
            .map(|(_, value)| decode_value::<SubjectSoulLifecycleHeadV1>(value))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .filter(|head| {
                head.memory_space_id == source.memory_space_id
                    && head.subject_id == source.mounted_subject_id
                    && head.state == SubjectSoulLifecycleStateV1::Active
            })
            .collect::<Vec<_>>();
        let projections = after
            .json
            .iter()
            .filter(|((namespace, _), _)| {
                namespace.as_str() == SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE
            })
            .map(|((_, key), value)| {
                decode_value::<SubjectSoulRelationshipProjectionV1>(value)
                    .map(|projection| (key.clone(), projection))
            })
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .filter(|(_, projection)| {
                projection.memory_space_id == source.memory_space_id
                    && projection.relationship_id == source.relationship_id
            })
            .collect::<Vec<_>>();

        if source.state == bm_core::memory::RelationshipSourceStateV1::Active {
            let mut projection_counts: BTreeMap<(&str, &str, u64, u64), usize> = BTreeMap::new();
            for (_, projection) in &projections {
                if projection.relationship_source_revision == source.revision
                    && projection.relationship_source_digest == source.content_digest
                {
                    *projection_counts
                        .entry((
                            projection.subject_id.as_str(),
                            projection.soul_id.as_str(),
                            projection.generation,
                            projection.soul_revision,
                        ))
                        .or_insert(0) += 1;
                }
            }
            for head in active_heads {
                let matches = projection_counts
                    .get(&(
                        head.subject_id.as_str(),
                        head.soul_id.as_str(),
                        head.generation,
                        head.current_revision.unwrap_or_default(),
                    ))
                    .copied()
                    .unwrap_or(0);
                if matches != 1 {
                    return Err(closure_error(
                        "active Soul and changed relationship source require one exact refreshed projection",
                    ));
                }
            }
        } else if !projections.is_empty() {
            return Err(closure_error(
                "archived/terminated relationship source cannot retain an active Soul projection",
            ));
        }
    }
    Ok(())
}

fn validate_destructive_known_key_closure(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
) -> Result<()> {
    let deleted = batch
        .mutations
        .iter()
        .filter_map(|mutation| match mutation {
            StoreMutation::DeleteJson { namespace, key, .. }
                if is_subject_soul_protected_json_namespace(namespace)
                    || is_relationship_source_protected_json_namespace(namespace) =>
            {
                Some((namespace.clone(), key.clone()))
            }
            _ => None,
        })
        .collect_btree_set();
    if deleted.is_empty() {
        return validate_destructive_raw_purge(batch, before, after, &deleted);
    }
    if deleted.iter().any(|(namespace, _)| {
        matches!(
            namespace.as_str(),
            SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE
                | SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE
                | SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE
                | SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE
                | RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE
                | RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE
                | RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE
        )
    }) {
        return Err(Error::config(
            "subject_soul_destructive_known_key_closure",
            "destructive lifecycle must retain lifecycle roots, generation tombstones, durable operation results, and Relationship Source roots",
        ));
    }
    let mut known = BTreeSet::new();
    for ((namespace, _), value) in &before.json {
        if namespace == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE {
            let manifest: SubjectSoulScopeManifestV1 = decode_value(value)?;
            known.extend(
                manifest
                    .entries
                    .into_iter()
                    .map(|entry| (entry.namespace, entry.physical_key)),
            );
        } else if namespace == SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE {
            let head: SubjectSoulLifecycleHeadV1 = decode_value(value)?;
            known.extend(
                head.retained_revision_refs
                    .into_iter()
                    .map(|key| (SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(), key)),
            );
            known.extend(
                head.retained_tombstone_refs
                    .into_iter()
                    .map(|key| (SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE.to_string(), key)),
            );
        }
    }
    if !deleted.is_subset(&known) {
        return Err(Error::config(
            "subject_soul_destructive_known_key_closure",
            "destructive mutation contains an address outside the exact prior manifest closure",
        ));
    }
    validate_destructive_raw_purge(batch, before, after, &deleted)
}

fn validate_destructive_raw_purge(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    deleted: &BTreeSet<(String, String)>,
) -> Result<()> {
    for (scope_key, post_head) in batch
        .mutations
        .iter()
        .filter_map(|mutation| match mutation {
            StoreMutation::PutJson {
                namespace,
                key,
                value,
                ..
            } if namespace == SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE => {
                Some((key, decode_value::<SubjectSoulLifecycleHeadV1>(value)))
            }
            _ => None,
        })
    {
        let post_head = post_head?;
        let Some(prior_head_value) = before.json.get(&(
            SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
            scope_key.clone(),
        )) else {
            continue;
        };
        let prior_head: SubjectSoulLifecycleHeadV1 = decode_value(prior_head_value)?;
        let is_terminal_generation_change = (post_head.generation
            == prior_head.generation.saturating_add(1)
            && matches!(
                post_head.state,
                SubjectSoulLifecycleStateV1::Unseeded | SubjectSoulLifecycleStateV1::Active
            ))
            || (post_head.generation == prior_head.generation
                && post_head.state == SubjectSoulLifecycleStateV1::Deleted);
        if !is_terminal_generation_change {
            continue;
        }
        if !post_head.retained_revision_refs.is_empty() {
            return Err(closure_error(
                "reset/reseed/delete cannot retain raw revision material references",
            ));
        }
        let prior_manifest: SubjectSoulScopeManifestV1 = decode_value(
            before
                .json
                .get(&(
                    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                    scope_key.clone(),
                ))
                .ok_or_else(|| closure_error("destructive purge is missing prior Soul manifest"))?,
        )?;
        let mut required_deleted = prior_manifest
            .entries
            .iter()
            .filter(|entry| entry.namespace != SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE)
            .map(|entry| (entry.namespace.clone(), entry.physical_key.clone()))
            .collect_btree_set();
        required_deleted.extend(prior_head.retained_revision_refs.iter().map(|key| {
            (
                SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
                key.clone(),
            )
        }));
        let replaced = batch
            .mutations
            .iter()
            .filter_map(|mutation| match mutation {
                StoreMutation::PutJson { namespace, key, .. } => {
                    Some((namespace.clone(), key.clone()))
                }
                _ => None,
            })
            .collect_btree_set();
        let post_manifest: SubjectSoulScopeManifestV1 = decode_value(
            after
                .json
                .get(&(
                    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                    scope_key.clone(),
                ))
                .ok_or_else(|| closure_error("destructive purge is missing post Soul manifest"))?,
        )?;
        let post_manifest_entries: BTreeSet<(&str, &str)> = post_manifest
            .entries
            .iter()
            .map(|entry| (entry.namespace.as_str(), entry.physical_key.as_str()))
            .collect();
        let complete_purge = required_deleted.iter().all(|address| {
            if deleted.contains(address) {
                return !after.json.contains_key(address);
            }
            replaced.contains(address)
                && after.json.contains_key(address)
                && post_manifest_entries.contains(&(address.0.as_str(), address.1.as_str()))
        });
        if !complete_purge {
            return Err(closure_error(
                "reset/reseed/delete must delete or exact-CAS replace every known raw material, private, derived, and projection address from the terminated generation",
            ));
        }
    }
    Ok(())
}

#[inline(never)]
fn validate_subject_soul_closure_map(
    json: &BTreeMap<(String, String), Value>,
) -> Result<StoreOpenClosureCertificate> {
    validate_subject_soul_sources(json)?;
    let protected = json
        .iter()
        .filter(|((namespace, _), _)| {
            is_subject_soul_protected_json_namespace(namespace)
                || is_relationship_source_protected_json_namespace(namespace)
        })
        .collect::<Vec<_>>();
    for ((namespace, key), value) in &protected {
        admit_store_json_document(namespace, key, value, "store_subject_soul_open_closure")?;
    }

    let mut heads = BTreeMap::<String, SubjectSoulLifecycleHeadV1>::new();
    let mut manifests = BTreeMap::<String, SubjectSoulScopeManifestV1>::new();
    let mut relationship_manifests = BTreeMap::<String, RelationshipSourceScopeManifestV1>::new();
    for ((namespace, key), value) in &protected {
        match namespace.as_str() {
            SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE => {
                heads.insert(key.clone(), decode_value(value)?);
            }
            SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE => {
                manifests.insert(key.clone(), decode_value(value)?);
            }
            RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE => {
                relationship_manifests.insert(key.clone(), decode_value(value)?);
            }
            _ => {}
        }
    }
    if heads.keys().collect::<Vec<_>>() != manifests.keys().collect::<Vec<_>>() {
        return Err(closure_error(
            "lifecycle head and scope manifest roots are not exactly paired",
        ));
    }

    let mut address_owner = BTreeMap::<(String, String), String>::new();
    let mut owners_with_artifacts = BTreeSet::new();
    let mut relationships_with_artifacts = BTreeSet::new();
    for ((namespace, key), value) in &protected {
        if *namespace != SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE {
            continue;
        }
        let result: SubjectSoulDurableOperationResultV1 = decode_value(value)?;
        let receipt: MemoryMutationReceipt = decode_value(
            json.get(&(
                bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                key.to_string(),
            ))
            .ok_or_else(|| closure_error("Soul result receipt lineage is missing"))?,
        )?;
        let audit: MemoryMutationAuditRecord = decode_value(
            json.get(&(
                bm_core::memory::MEMORY_MUTATION_AUDIT_NAMESPACE.to_string(),
                key.to_string(),
            ))
            .ok_or_else(|| closure_error("Soul result audit lineage is missing"))?,
        )?;
        receipt.validate_pair_with_audit(&audit)?;
        if super::schema::composite_result_required_for(receipt.identity.operation_kind()) {
            super::schema::validate_composite_result(&receipt, Some(&result))?;
        }
        if receipt.identity != result.identity
            || receipt.transaction_id
                != result
                    .committed_report
                    .transaction_id
                    .clone()
                    .unwrap_or_default()
        {
            return Err(closure_error(
                "Soul durable result does not exactly bind receipt/audit lineage",
            ));
        }
        let owner = format!(
            "{}/{}/{}",
            result.identity.memory_space_id(),
            result.identity.mounted_subject_id(),
            result.soul_id
        );
        owners_with_artifacts.insert((
            result.identity.memory_space_id().to_string(),
            result.identity.mounted_subject_id().to_string(),
            result.soul_id.clone(),
        ));
        bind_address_owner(
            &mut address_owner,
            (namespace.to_string(), key.to_string()),
            &owner,
        )?;
    }
    for ((namespace, key), value) in &protected {
        if *namespace != RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE {
            continue;
        }
        let result: RelationshipSourceDurableOperationResultV1 = decode_value(value)?;
        let receipt: MemoryMutationReceipt = decode_value(
            json.get(&(
                bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                key.to_string(),
            ))
            .ok_or_else(|| closure_error("relationship result receipt lineage is missing"))?,
        )?;
        let audit: MemoryMutationAuditRecord = decode_value(
            json.get(&(
                bm_core::memory::MEMORY_MUTATION_AUDIT_NAMESPACE.to_string(),
                key.to_string(),
            ))
            .ok_or_else(|| closure_error("relationship result audit lineage is missing"))?,
        )?;
        receipt.validate_pair_with_audit(&audit)?;
        let mor_intent_digest =
            canonical_mor_intent_digest_from_core_digest(&result.committed_report.intent_digest)?;
        if receipt.identity != result.identity
            || receipt.intent_digest != mor_intent_digest
            || receipt.transaction_id != result.committed_report.transaction_id
        {
            return Err(closure_error(
                "relationship durable result does not bind exact receipt/audit lineage",
            ));
        }
        bind_address_owner(
            &mut address_owner,
            (namespace.to_string(), key.to_string()),
            &format!(
                "relationship/{}/{}",
                result.identity.memory_space_id(),
                result.relationship_id
            ),
        )?;
    }
    for (scope_key, head) in &heads {
        let manifest = manifests.get(scope_key).expect("paired roots");
        let owner = format!(
            "{}/{}/{}",
            head.memory_space_id, head.subject_id, head.soul_id
        );
        owners_with_artifacts.insert((
            head.memory_space_id.clone(),
            head.subject_id.clone(),
            head.soul_id.clone(),
        ));
        bind_address_owner(
            &mut address_owner,
            (
                SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                scope_key.clone(),
            ),
            &owner,
        )?;
        bind_address_owner(
            &mut address_owner,
            (
                SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                scope_key.clone(),
            ),
            &owner,
        )?;
        let mut current_material = None;
        let mut current_core = None;
        let mut current_core_document = None;
        let mut current_ledger = None;
        let mut current_ledger_document = None;
        for entry in &manifest.entries {
            let address = (entry.namespace.clone(), entry.physical_key.clone());
            let value = json.get(&address).ok_or_else(|| {
                closure_error(format!(
                    "manifest entry is missing: {}/{}",
                    entry.namespace, entry.physical_key
                ))
            })?;
            bind_address_owner(&mut address_owner, address.clone(), &owner)?;
            if entry.namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE {
                let material: SubjectSoulRevisionMaterialV1 = decode_value(value)?;
                if material.content_digest != entry.content_digest {
                    return Err(closure_error("material manifest digest mismatch"));
                }
                if Some(material.revision) == head.current_revision {
                    current_material = Some(material);
                }
            } else if is_subject_global_soul_json_namespace(&entry.namespace) {
                let envelope: SubjectSoulOwnedDocumentV1 = decode_value(value)?;
                if envelope.memory_space_id != head.memory_space_id
                    || envelope.subject_id != head.subject_id
                    || envelope.soul_id != head.soul_id
                    || envelope.generation != head.generation
                    || envelope.content_digest != entry.content_digest
                    || envelope.source_lineage != entry.source_lineage
                {
                    return Err(closure_error("Subject Soul envelope owner/digest mismatch"));
                }
                if entry.namespace == "self_authored_core"
                    && entry.revision == head.current_revision
                {
                    current_core = Some(decode_value::<SelfAuthoredCore>(&envelope.body)?);
                    current_core_document = Some(envelope.clone());
                }
                if entry.namespace == "core_revision_ledger"
                    && entry.revision == head.current_revision
                {
                    current_ledger = Some(decode_value::<CoreRevisionLedger>(&envelope.body)?);
                    current_ledger_document = Some(envelope);
                }
            } else if entry.namespace == SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE {
                let projection: SubjectSoulRelationshipProjectionV1 = decode_value(value)?;
                if head.state != SubjectSoulLifecycleStateV1::Active {
                    return Err(closure_error(
                        "non-active Subject Soul cannot retain a relationship projection",
                    ));
                }
                if projection.content_digest != entry.content_digest {
                    return Err(closure_error(
                        "relationship projection manifest digest mismatch",
                    ));
                }
            } else if entry.namespace == SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE {
                let tombstone: SubjectSoulGenerationTombstoneV1 = decode_value(value)?;
                if tombstone.tombstone_digest != entry.content_digest {
                    return Err(closure_error(
                        "generation tombstone manifest digest mismatch",
                    ));
                }
            } else {
                return Err(closure_error(format!(
                    "manifest references unsupported protected namespace {}",
                    entry.namespace
                )));
            }
        }
        for key in &head.retained_revision_refs {
            let address = (
                SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
                key.clone(),
            );
            let material: SubjectSoulRevisionMaterialV1 =
                decode_value(json.get(&address).ok_or_else(|| {
                    closure_error("retained Soul revision reference is missing")
                })?)?;
            let canonical_key = subject_soul_revision_material_key(
                &material.memory_space_id,
                &material.subject_id,
                &material.soul_id,
                material.generation,
                material.revision,
            )?;
            if material.memory_space_id != head.memory_space_id
                || material.subject_id != head.subject_id
                || material.soul_id != head.soul_id
                || canonical_key != *key
            {
                return Err(closure_error(
                    "retained Soul revision material owner/address mismatch",
                ));
            }
            bind_address_owner(&mut address_owner, address, &owner)?;
        }
        for key in &head.retained_tombstone_refs {
            let address = (
                SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE.to_string(),
                key.clone(),
            );
            let tombstone: SubjectSoulGenerationTombstoneV1 =
                decode_value(json.get(&address).ok_or_else(|| {
                    closure_error("retained Soul tombstone reference is missing")
                })?)?;
            let canonical_key = subject_soul_generation_tombstone_key(
                &tombstone.memory_space_id,
                &tombstone.subject_id,
                &tombstone.soul_id,
                tombstone.generation,
            )?;
            if tombstone.memory_space_id != head.memory_space_id
                || tombstone.subject_id != head.subject_id
                || tombstone.soul_id != head.soul_id
                || canonical_key != *key
            {
                return Err(closure_error(
                    "retained Soul tombstone owner/address mismatch",
                ));
            }
            bind_address_owner(&mut address_owner, address, &owner)?;
        }
        SubjectSoulVerifiedSnapshotV1 {
            head: head.clone(),
            manifest: manifest.clone(),
            current_material,
            current_core,
            current_core_document,
            current_revision_ledger: current_ledger,
            current_revision_ledger_document: current_ledger_document,
        }
        .validate_contract()
        .map_err(|error| closure_error(error.to_string()))?;
    }

    for (manifest_key, manifest) in &relationship_manifests {
        relationships_with_artifacts.insert((
            manifest.memory_space_id.clone(),
            manifest.relationship_id.clone(),
        ));
        let owner = format!(
            "relationship/{}/{}",
            manifest.memory_space_id, manifest.relationship_id
        );
        bind_address_owner(
            &mut address_owner,
            (
                RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE.to_string(),
                manifest_key.clone(),
            ),
            &owner,
        )?;
        let current_key = relationship_source_revision_key(
            &manifest.memory_space_id,
            &manifest.relationship_id,
            manifest.current_revision,
        )?;
        let current_address = (
            RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
            current_key,
        );
        let source: RelationshipSourceConstitutionV1 = decode_value(
            json.get(&current_address)
                .ok_or_else(|| closure_error("relationship current source is missing"))?,
        )?;
        if source.content_digest != manifest.current_digest {
            return Err(closure_error(
                "relationship source/manifest digest mismatch",
            ));
        }
        validate_relationship_source_post_image(&source, manifest)
            .map_err(|error| closure_error(error.to_string()))?;
        bind_address_owner(&mut address_owner, current_address, &owner)?;
        for key in &manifest.retained_revision_refs {
            let address = (
                RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
                key.clone(),
            );
            let retained: RelationshipSourceConstitutionV1 = decode_value(
                json.get(&address)
                    .ok_or_else(|| closure_error("retained relationship source is missing"))?,
            )?;
            let canonical_key = relationship_source_revision_key(
                &retained.memory_space_id,
                &retained.relationship_id,
                retained.revision,
            )?;
            if retained.memory_space_id != manifest.memory_space_id
                || retained.relationship_id != manifest.relationship_id
                || canonical_key != *key
            {
                return Err(closure_error(
                    "retained relationship source owner/address mismatch",
                ));
            }
            bind_address_owner(&mut address_owner, address, &owner)?;
        }
    }

    for ((namespace, key), value) in &protected {
        if *namespace == SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE {
            let projection: SubjectSoulRelationshipProjectionV1 = decode_value(value)?;
            let material_key = subject_soul_revision_material_key(
                &projection.memory_space_id,
                &projection.subject_id,
                &projection.soul_id,
                projection.generation,
                projection.soul_revision,
            )?;
            let material: SubjectSoulRevisionMaterialV1 = decode_value(
                json.get(&(
                    SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
                    material_key,
                ))
                .ok_or_else(|| closure_error("projection Soul material root is missing"))?,
            )?;
            let source_key = relationship_source_revision_key(
                &projection.memory_space_id,
                &projection.relationship_id,
                projection.relationship_source_revision,
            )?;
            let source: RelationshipSourceConstitutionV1 = decode_value(
                json.get(&(
                    RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
                    source_key,
                ))
                .ok_or_else(|| closure_error("projection relationship source root is missing"))?,
            )?;
            projection
                .validate_contract(&source, &material)
                .map_err(|error| closure_error(error.to_string()))?;
            if !address_owner.contains_key(&(namespace.to_string(), key.to_string())) {
                return Err(closure_error(
                    "relationship projection is not Soul-manifest owned",
                ));
            }
        }
    }

    for ((namespace, key), _) in &protected {
        if !address_owner.contains_key(&(namespace.to_string(), key.to_string())) {
            return Err(closure_error(format!(
                "protected Subject Soul address is orphaned: {namespace}/{key}"
            )));
        }
    }

    let mut hasher = Sha256::new();
    hasher.update(b"store_open_subject_soul_closure_v1\0");
    let durable_result_keys = protected
        .iter()
        .filter_map(|((namespace, key), _)| {
            matches!(
                namespace.as_str(),
                SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE
                    | RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE
            )
            .then_some(key.as_str())
        })
        .collect_btree_set();
    let certificate_documents = json.iter().filter(|((namespace, key), _)| {
        is_subject_soul_protected_json_namespace(namespace)
            || is_relationship_source_protected_json_namespace(namespace)
            || (durable_result_keys.contains(key.as_str())
                && matches!(
                    namespace.as_str(),
                    bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE
                        | bm_core::memory::MEMORY_MUTATION_AUDIT_NAMESPACE
                ))
    });
    for ((namespace, key), value) in certificate_documents {
        hasher.update((namespace.len() as u64).to_be_bytes());
        hasher.update(namespace.as_bytes());
        hasher.update((key.len() as u64).to_be_bytes());
        hasher.update(key.as_bytes());
        let bytes = bm_core::compact_runtime::json::to_vec(value)
            .map_err(|error| closure_error(format!("cannot hash protected document: {error}")))?;
        hasher.update((bytes.len() as u64).to_be_bytes());
        hasher.update(bytes);
    }
    Ok(StoreOpenClosureCertificate {
        digest: format!("{:x}", hasher.finalize()),
        owners: CertifiedOwners::Scan {
            soul: owners_with_artifacts,
            relationships: relationships_with_artifacts,
        },
    })
}

fn bind_address_owner(
    owners: &mut BTreeMap<(String, String), String>,
    address: (String, String),
    owner: &str,
) -> Result<()> {
    if let Some(existing) = owners.insert(address.clone(), owner.to_string()) {
        if existing != owner {
            return Err(closure_error(format!(
                "protected address {}/{} has multiple owners",
                address.0, address.1
            )));
        }
    }
    Ok(())
}

fn closure_error(detail: impl Into<String>) -> Error {
    Error::config("store_subject_soul_open_closure", detail.into())
}

fn decode_value<T: DeserializeOwned>(value: &Value) -> Result<T> {
    bm_core::compact_runtime::json::from_value_ref(value)
        .map_err(|error| closure_error(format!("typed protected document is invalid: {error}")))
}

struct VerifiedRelationshipRoots {
    sources: BTreeMap<String, Box<RelationshipSourceConstitutionV1>>,
    manifests: BTreeMap<String, Box<RelationshipSourceScopeManifestV1>>,
}

fn relationship_roots_from_closure(
    documents: &[((String, String), Value)],
) -> std::result::Result<VerifiedRelationshipRoots, SubjectSoulStoreFailure> {
    let mut manifests = BTreeMap::new();
    for ((namespace, _), value) in documents {
        if namespace != RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE {
            continue;
        }
        let manifest: RelationshipSourceScopeManifestV1 =
            bm_core::compact_runtime::json::from_value_ref(value).map_err(|error| {
                SubjectSoulStoreFailure::repair(format!(
                    "invalid relationship manifest in verified Soul closure: {error}"
                ))
            })?;
        manifest
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::contract)?;
        if manifests
            .insert(manifest.relationship_id.clone(), Box::new(manifest))
            .is_some()
        {
            return Err(SubjectSoulStoreFailure::repair(
                "verified Soul closure contains multiple manifests for one relationship",
            ));
        }
    }
    let mut sources = BTreeMap::new();
    for (relationship_id, manifest) in &manifests {
        let source_key = relationship_source_revision_key(
            &manifest.memory_space_id,
            relationship_id,
            manifest.current_revision,
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;
        let value = documents
            .iter()
            .find(|((namespace, key), _)| {
                namespace == RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE && key == &source_key
            })
            .map(|(_, value)| value)
            .ok_or_else(|| {
                SubjectSoulStoreFailure::repair(
                    "verified Soul closure is missing the current relationship source",
                )
            })?;
        let source: RelationshipSourceConstitutionV1 =
            bm_core::compact_runtime::json::from_value_ref(value).map_err(|error| {
                SubjectSoulStoreFailure::repair(format!(
                    "invalid current relationship source in verified Soul closure: {error}"
                ))
            })?;
        source
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::contract)?;
        if source.memory_space_id != manifest.memory_space_id
            || source.relationship_id != *relationship_id
            || source.revision != manifest.current_revision
            || source.content_digest != manifest.current_digest
        {
            return Err(SubjectSoulStoreFailure::repair(
                "current relationship source differs from its exact manifest root",
            ));
        }
        sources.insert(relationship_id.clone(), Box::new(source));
    }
    Ok(VerifiedRelationshipRoots { sources, manifests })
}

pub(crate) struct SubjectSoulVerifiedStoreRead {
    pub(crate) outcome: SubjectSoulReadOutcomeV1,
    pub(crate) head: Option<SubjectSoulLifecycleHeadV1>,
    pub(crate) manifest: Option<SubjectSoulScopeManifestV1>,
    pub(crate) selected_material: Option<SubjectSoulRevisionMaterialV1>,
    pub(crate) current_material: Option<SubjectSoulRevisionMaterialV1>,
    pub(crate) current_core: Option<SelfAuthoredCore>,
    pub(crate) current_core_document: Option<SubjectSoulOwnedDocumentV1>,
    pub(crate) current_ledger: Option<CoreRevisionLedger>,
    pub(crate) current_ledger_document: Option<SubjectSoulOwnedDocumentV1>,
    pub(crate) closure_documents: Vec<((String, String), Value)>,
    relationship_sources: BTreeMap<String, Box<RelationshipSourceConstitutionV1>>,
    relationship_source_manifests: BTreeMap<String, Box<RelationshipSourceScopeManifestV1>>,
    pub(crate) receipt: StoreReadReceipt,
}

#[cfg(feature = "deferred-source-proof")]
mod deferred_source;
mod evidence_withdrawal;
pub(crate) use evidence_withdrawal::append_evidence_withdrawal;
use evidence_withdrawal::{stage_source_withdrawal, validate_evidence_source, StagedWithdrawal};
mod verified_store_read;
#[allow(unused_imports)]
use self::verified_store_read::current_unix_secs;
#[allow(unused_imports)]
pub(crate) use self::verified_store_read::read_verified_subject_soul_in_session;
#[allow(unused_imports)]
use self::verified_store_read::read_verified_subject_soul_in_session_with_receipt;
#[allow(unused_imports)]
pub(crate) use self::verified_store_read::read_verified_subject_soul_with_relationship_in_session;
#[allow(unused_imports)]
use self::verified_store_read::subject_soul_session_receipt;
#[allow(unused_imports)]
use self::verified_store_read::validate_relationship_projection_plan_binding;
#[allow(unused_imports)]
pub(crate) use self::verified_store_read::RelationshipSourceStoreMutationOutcome;
#[allow(unused_imports)]
pub(crate) use self::verified_store_read::RelationshipSourceStoreMutationPlan;
#[allow(unused_imports)]
pub(crate) use self::verified_store_read::RelationshipSourceVerifiedStoreRead;
#[allow(unused_imports)]
pub(crate) use self::verified_store_read::SubjectSoulStoreMutationOutcome;
#[allow(unused_imports)]
use self::verified_store_read::TerminatedSubjectSoulSelector;
mod persona_items;
#[allow(unused_imports)]
pub(crate) use self::persona_items::emit_subject_soul_persona_item_addresses_for_tx;
#[allow(unused_imports)]
pub(crate) use self::persona_items::project_turn_from_json_map;
#[allow(unused_imports)]
use self::persona_items::subject_soul_persona_item_addresses;
mod terminated_and_rel_read;
#[allow(unused_imports)]
use self::terminated_and_rel_read::decode_required_read;
#[allow(unused_imports)]
pub(crate) use self::terminated_and_rel_read::plan_transcript_subject_soul_withdrawal;
#[allow(unused_imports)]
use self::terminated_and_rel_read::read_optional_current_relationship_source_in_session;
#[allow(unused_imports)]
use self::terminated_and_rel_read::read_terminated_subject_soul_in_session;
#[allow(unused_imports)]
use self::terminated_and_rel_read::subject_soul_source_address;
#[allow(unused_imports)]
use self::terminated_and_rel_read::subject_soul_source_addresses;
#[allow(unused_imports)]
pub(crate) use self::terminated_and_rel_read::subject_soul_transaction_dependencies;
#[cfg(all(test, feature = "nonproduction-replay-harness"))]
#[allow(unused_imports)]
pub(super) use self::terminated_and_rel_read::tests;
#[allow(unused_imports)]
use self::terminated_and_rel_read::valid_source_review_resolution;
#[allow(unused_imports)]
use self::terminated_and_rel_read::validate_perception_soul_transcript_binding;
#[allow(unused_imports)]
pub(crate) use self::terminated_and_rel_read::validate_subject_soul_source_transition;
#[allow(unused_imports)]
use self::terminated_and_rel_read::validate_subject_soul_sources;
#[allow(unused_imports)]
pub(crate) use self::terminated_and_rel_read::SubjectSoulWithdrawalContext;
#[cfg(all(test, feature = "nonproduction-replay-harness"))]
mod source_lineage_tests;
