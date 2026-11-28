#[allow(unused_imports)]
use bm_core::compact_runtime::CompactBTreeExt;

#[allow(unused_imports)]
use bm_core::compact_runtime::CompactSortExt;

use std::collections::BTreeMap;

use bm_core::memory::{
    GovernedOwnerTermination, GovernedRecallEligibilityReason, LongTermMemoryControlRevision,
    LongTermMemoryVersionMaterial,
};

use serde::{de::Error as _, Deserialize, Deserializer, Serialize};

use crate::{
    governed_report::domain_separated_sha256, GovernedRecallOperatorReportV1, MemoryRecallRequest,
    RecallOperationAuthorityRef, RecallStoreSnapshotReceiptRef,
};

pub const P8_SEMANTIC_OFF_RUN_REPORT_SCHEMA: &str = "beetle-memory.p8.semantic-off-run-report.v1";

pub const P8_SEMANTIC_OFF_RUN_METHOD: &str = "sdk_p8_semantic_off_run_v1";

const SAFE_CANDIDATE_PREFIX: &str = "p8_semantic_safe_candidate:sha256:";

const OFF_RUN_DIGEST_PREFIX: &str = "p8_semantic_off_run:sha256:";

const NEGATIVE_PROOF_PREFIX: &str = "p8_semantic_negative_proof:sha256:";

const REPORT_DIGEST_PREFIX: &str = "p8_semantic_off_run_report:sha256:";

const FORGET_BINDING_PREFIX: &str = "p8_forgetting_pre_operation:sha256:";

const FORGET_RECEIPT_PREFIX: &str = "p8_forget_transaction:sha256:";

const FORGET_POST_IMAGE_RECEIPT_PREFIX: &str = "p8_forget_post_image:sha256:";

const NO_EXECUTION_CLOSURE_PREFIX: &str = "p8_no_execution_closure:sha256:";

fn is_lower_hex_digest(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|digest| {
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    })
}

fn prefixed_digest(prefix: &str, domain: &str, parts: &[&[u8]]) -> String {
    format!("{}{}", prefix, domain_separated_sha256(domain, parts))
}

macro_rules! p8_opaque_ref {
    ($name:ident, $prefix:expr) => {
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }

            fn is_valid(&self) -> bool {
                is_lower_hex_digest(&self.0, $prefix)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                let value = String::deserialize(deserializer)?;
                if !is_lower_hex_digest(&value, $prefix) {
                    return Err(D::Error::custom(concat!(
                        stringify!($name),
                        " has an invalid domain or digest"
                    )));
                }
                Ok(Self(value))
            }
        }
    };
}

p8_opaque_ref!(P8SemanticSafeCandidateRef, SAFE_CANDIDATE_PREFIX);

p8_opaque_ref!(P8SemanticOffRunDigest, OFF_RUN_DIGEST_PREFIX);

p8_opaque_ref!(P8SemanticNegativeProofRef, NEGATIVE_PROOF_PREFIX);

p8_opaque_ref!(P8SemanticOffRunReportDigest, REPORT_DIGEST_PREFIX);

p8_opaque_ref!(P8ForgettingPreOperationRef, FORGET_BINDING_PREFIX);

p8_opaque_ref!(P8ForgetTransactionReceiptRef, FORGET_RECEIPT_PREFIX);

p8_opaque_ref!(
    P8ForgetPostImageReceiptRef,
    FORGET_POST_IMAGE_RECEIPT_PREFIX
);

p8_opaque_ref!(P8NoExecutionClosureReceiptRef, NO_EXECUTION_CLOSURE_PREFIX);

#[derive(Clone, Debug)]
pub(crate) struct P8SemanticLongTermCounterfactualInput {
    binding: P8SemanticSafeCandidateBinding,
    owner_group_ref: P8SemanticSafeCandidateRef,
    predecessor: Option<P8SemanticSafeCandidateRef>,
    predecessor_reason: Option<GovernedRecallEligibilityReason>,
    predecessor_provider_content: Option<String>,
    successor: Option<P8SemanticSafeCandidateRef>,
    provider_content: String,
}

#[cfg(feature = "nonproduction-replay-harness")]
pub(crate) struct P8ProviderSafeMaterialBundle(
    pub(crate) Vec<(P8SemanticSafeCandidateRef, String)>,
);

impl P8SemanticLongTermCounterfactualInput {
    pub(crate) fn from_retained_materials(
        retained: Vec<(
            LongTermMemoryVersionMaterial,
            Option<LongTermMemoryControlRevision>,
        )>,
        max_inputs: usize,
    ) -> crate::Result<Vec<Self>> {
        if retained.len() > max_inputs {
            return Err(crate::Error::config(
                "p8_semantic_counterfactual_input",
                "retained counterfactual inputs exceed the request-pinned validity budget",
            ));
        }
        let provider_content_by_revision = retained
            .iter()
            .filter(|(material, _)| material.privacy_class.projection_content_allowed())
            .map(|(material, _)| {
                (
                    material.owner_revision_ref(),
                    material.governed_content.content.clone(),
                )
            })
            .collect_btree_map();
        retained
            .into_iter()
            .filter(|(material, _)| material.privacy_class.projection_content_allowed())
            .map(|(material, control)| {
                let revision_ref = material.owner_revision_ref();
                let candidate_ref = safe_candidate_ref_for_owner_revision(&revision_ref)?;
                let predecessor = material
                    .origin
                    .predecessor
                    .as_ref()
                    .map(safe_candidate_ref_for_owner_revision)
                    .transpose()?;
                let predecessor_reason = material.origin.predecessor.as_ref().map(|predecessor| {
                    if predecessor.owner_ref == revision_ref.owner_ref {
                        GovernedRecallEligibilityReason::Obsolete
                    } else {
                        GovernedRecallEligibilityReason::Superseded
                    }
                });
                let predecessor_provider_content = material
                    .origin
                    .predecessor
                    .as_ref()
                    .and_then(|predecessor| provider_content_by_revision.get(predecessor))
                    .cloned();
                let successor = control
                    .as_ref()
                    .and_then(|value| value.transition.successor.as_ref())
                    .map(safe_candidate_ref_for_owner_revision)
                    .transpose()?;
                let primary_reason =
                    control
                        .as_ref()
                        .map(|value| match value.transition.termination {
                            GovernedOwnerTermination::Revised
                            | GovernedOwnerTermination::Corrected => {
                                GovernedRecallEligibilityReason::Obsolete
                            }
                            GovernedOwnerTermination::Superseded => {
                                GovernedRecallEligibilityReason::Superseded
                            }
                            GovernedOwnerTermination::Invalidated => {
                                GovernedRecallEligibilityReason::Invalidated
                            }
                            GovernedOwnerTermination::Deleted => {
                                GovernedRecallEligibilityReason::Deleted
                            }
                            GovernedOwnerTermination::Forgotten => {
                                GovernedRecallEligibilityReason::Forgotten
                            }
                        });
                let group_bytes = bm_core::compact_runtime::json::to_vec(&material.owner_ref)
                    .map_err(|error| {
                        crate::Error::config("p8_semantic_counterfactual_input", error.to_string())
                    })?;
                Ok(Self {
                    binding: P8SemanticSafeCandidateBinding {
                        candidate_ref,
                        candidate_kind: P8SemanticSafeCandidateKind::CounterfactualSafeOnly,
                        primary_reason,
                        suppression_reasons: primary_reason.into_iter().collect(),
                        selected: primary_reason.is_none(),
                        rendered: false,
                    },
                    owner_group_ref: P8SemanticSafeCandidateRef(prefixed_digest(
                        SAFE_CANDIDATE_PREFIX,
                        "beetle_memory_p8_counterfactual_owner_group_v1",
                        &[group_bytes.as_slice()],
                    )),
                    predecessor,
                    predecessor_reason,
                    predecessor_provider_content,
                    successor,
                    provider_content: material.governed_content.content,
                })
            })
            .collect()
    }

    pub(crate) fn provider_safe_material(&self) -> P8ProviderSafeMaterialBundle {
        let mut materials = vec![(
            self.binding.candidate_ref.clone(),
            self.provider_content.clone(),
        )];
        if let Some((predecessor, content)) = self
            .predecessor
            .as_ref()
            .zip(self.predecessor_provider_content.as_ref())
        {
            materials.push((predecessor.clone(), content.clone()));
        }
        P8ProviderSafeMaterialBundle(materials)
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
pub(crate) fn p8_procedural_provider_safe_material(
    candidate_ref: &str,
    provider_content: String,
) -> crate::Result<P8ProviderSafeMaterialBundle> {
    let bytes = bm_core::compact_runtime::json::to_vec(&("procedural", candidate_ref))
        .map_err(|error| crate::Error::config("p8_provider_safe_projection", error.to_string()))?;
    Ok(P8ProviderSafeMaterialBundle(vec![(
        P8SemanticSafeCandidateRef(prefixed_digest(
            SAFE_CANDIDATE_PREFIX,
            "beetle_memory_p8_semantic_safe_candidate_v1",
            &[bytes.as_slice()],
        )),
        provider_content,
    )]))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum P8SemanticOffRunKey {
    TemporalValidityGateOff,
    UpdateLineageOff,
    ObsoleteSuppressionOff,
    InvalidatedSuppressionNegativeOff,
    ForgettingSuppressionNegativeOff,
    ProceduralWorkflowEvidenceOff,
    EnvironmentPremiseGateOff,
    DynamicStateConsolidationOff,
}

impl P8SemanticOffRunKey {
    pub const ALL: [Self; 8] = [
        Self::TemporalValidityGateOff,
        Self::UpdateLineageOff,
        Self::ObsoleteSuppressionOff,
        Self::InvalidatedSuppressionNegativeOff,
        Self::ForgettingSuppressionNegativeOff,
        Self::ProceduralWorkflowEvidenceOff,
        Self::EnvironmentPremiseGateOff,
        Self::DynamicStateConsolidationOff,
    ];

    const fn execution_mode(self) -> P8SemanticOffRunExecutionMode {
        match self {
            Self::InvalidatedSuppressionNegativeOff
            | Self::ForgettingSuppressionNegativeOff
            | Self::EnvironmentPremiseGateOff => {
                P8SemanticOffRunExecutionMode::CounterfactualSafeOnly
            }
            _ => P8SemanticOffRunExecutionMode::PairedProductionSafe,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum P8SemanticOffRunExecutionMode {
    PairedProductionSafe,
    CounterfactualSafeOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum P8SemanticOffRunFeatureState {
    Disabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum P8SemanticOffRunFailure {
    SchemaMismatch,
    MethodMismatch,
    BaselineInvalid,
    AuthorityMismatch,
    StoreReceiptMismatch,
    ExactObservationSetMismatch,
    ObservationInvalid,
    NegativeProofMismatch,
    ResourceDeltaInvalid,
    DigestMismatch,
}

#[derive(Clone, Debug)]
pub struct P8SemanticOffRunRequest {
    recall: MemoryRecallRequest,
    forgetting_pre_operation: Option<P8ForgettingPreOperationAuthority>,
}

impl P8SemanticOffRunRequest {
    pub fn new(recall: MemoryRecallRequest) -> Self {
        Self {
            recall,
            forgetting_pre_operation: None,
        }
    }

    pub fn with_forgetting_authority(
        recall: MemoryRecallRequest,
        forgetting_pre_operation: P8ForgettingPreOperationAuthority,
    ) -> Self {
        Self {
            recall,
            forgetting_pre_operation: Some(forgetting_pre_operation),
        }
    }

    pub(crate) fn into_parts(
        self,
    ) -> (MemoryRecallRequest, Option<P8ForgettingPreOperationBinding>) {
        (
            self.recall,
            self.forgetting_pre_operation
                .map(P8ForgettingPreOperationAuthority::into_binding),
        )
    }
}

#[derive(Clone, Debug)]
pub struct P8ForgettingPreOperationAuthority {
    binding: P8ForgettingPreOperationBinding,
}

impl P8ForgettingPreOperationAuthority {
    pub fn binding_ref(&self) -> &P8ForgettingPreOperationRef {
        &self.binding.binding_ref
    }

    pub fn forgotten_candidate_refs(&self) -> &[P8SemanticSafeCandidateRef] {
        &self.binding.forgotten_candidate_refs
    }

    fn into_binding(self) -> P8ForgettingPreOperationBinding {
        self.binding
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct P8ForgettingPreOperationBinding {
    binding_ref: P8ForgettingPreOperationRef,
    forget_transaction_receipt: P8ForgetTransactionReceiptRef,
    post_forget_store_receipt: P8ForgetPostImageReceiptRef,
    forgotten_candidate_refs: Vec<P8SemanticSafeCandidateRef>,
    verified_absent_raw_address_count: u64,
}

impl P8ForgettingPreOperationBinding {
    pub fn binding_ref(&self) -> &P8ForgettingPreOperationRef {
        &self.binding_ref
    }

    pub fn forget_transaction_receipt(&self) -> &P8ForgetTransactionReceiptRef {
        &self.forget_transaction_receipt
    }

    pub fn post_forget_store_receipt(&self) -> &P8ForgetPostImageReceiptRef {
        &self.post_forget_store_receipt
    }

    pub fn forgotten_candidate_refs(&self) -> &[P8SemanticSafeCandidateRef] {
        &self.forgotten_candidate_refs
    }

    pub(crate) fn authority_from_forget_mutation(
        report: &crate::MemoryLongTermMutationReport,
        transaction: &crate::MemoryWriteTransactionReport,
        pre_forget_raw_addresses: &[(String, String)],
        post_forget_receipt: &crate::store_internal::StoreReadReceipt,
    ) -> crate::Result<P8ForgettingPreOperationAuthority> {
        if !report.accepted
            || report.dry_run
            || report.operation != "forget_by_query"
            || report.affected_records.is_empty()
            || pre_forget_raw_addresses.is_empty()
            || post_forget_receipt.state_digest.len() != 64
            || post_forget_receipt.json_doc_count != 0
            || post_forget_receipt.blob_count != 0
            || post_forget_receipt.entry_count != pre_forget_raw_addresses.len()
        {
            return Err(crate::Error::config(
                "p8_forgetting_pre_operation",
                "P8 forgetting binding requires one accepted non-dry-run Forget transaction",
            ));
        }
        let mut forgotten_candidate_refs = report
            .affected_records
            .iter()
            .map(|record| {
                let owner_revision_ref = bm_core::memory::GovernedOwnerRevisionRef::try_new(
                    bm_core::memory::GovernedMemoryOwnerRef::new(
                        bm_core::memory::GovernedMemoryOwnerPlane::LongTerm,
                        record.record_id.clone(),
                    ),
                    record.previous_owner_revision,
                )?;
                let owner_bytes = bm_core::compact_runtime::json::to_vec(&owner_revision_ref)
                    .map_err(|error| {
                        crate::Error::config("p8_forgetting_pre_operation", error.to_string())
                    })?;
                let owner_safe_ref =
                    crate::GovernedOwnerRevisionSafeRef::derive(&[owner_bytes.as_slice()]);
                let bytes = bm_core::compact_runtime::json::to_vec(&("governed", owner_safe_ref))
                    .map_err(|error| {
                    crate::Error::config("p8_forgetting_pre_operation", error.to_string())
                })?;
                Ok(P8SemanticSafeCandidateRef(prefixed_digest(
                    SAFE_CANDIDATE_PREFIX,
                    "beetle_memory_p8_semantic_safe_candidate_v1",
                    &[bytes.as_slice()],
                )))
            })
            .collect::<crate::Result<Vec<_>>>()?;
        forgotten_candidate_refs.compact_sort();
        forgotten_candidate_refs.dedup();
        if transaction.operation != "long_term_control.mutation"
            || transaction.planned_mutations == 0
            || transaction.committed_mutations != transaction.planned_mutations
            || transaction.partial_write
            || transaction.changed_count != report.affected_records.len()
        {
            return Err(crate::Error::config(
                "p8_forgetting_pre_operation",
                "Forget transaction receipt is not an exact committed post-image",
            ));
        }
        let mut pre_forget_raw_addresses = pre_forget_raw_addresses.to_vec();
        pre_forget_raw_addresses.compact_sort();
        pre_forget_raw_addresses.dedup();
        let verified_absent_raw_address_count = u64::try_from(pre_forget_raw_addresses.len())
            .map_err(|_| {
                crate::Error::config(
                    "p8_forgetting_pre_operation",
                    "verified absent raw address count overflowed",
                )
            })?;
        let transaction_bytes = bm_core::compact_runtime::json::to_vec(&(
            report.operation,
            report.affected_records.len(),
            report.tombstones.len(),
            &forgotten_candidate_refs,
            &transaction.transaction_id,
            &transaction.operation,
            transaction.planned_mutations,
            transaction.committed_mutations,
            &transaction.event_ids,
            &transaction.budget_report.admission_report_id,
            transaction.changed_count,
            transaction.partial_write,
        ))
        .map_err(|error| crate::Error::config("p8_forgetting_pre_operation", error.to_string()))?;
        let forget_transaction_receipt = P8ForgetTransactionReceiptRef(prefixed_digest(
            FORGET_RECEIPT_PREFIX,
            "beetle_memory_p8_forget_transaction_receipt_v1",
            &[transaction_bytes.as_slice()],
        ));
        let post_image_bytes = bm_core::compact_runtime::json::to_vec(&(
            &pre_forget_raw_addresses,
            &post_forget_receipt.state_digest,
            post_forget_receipt.json_doc_count,
            post_forget_receipt.blob_count,
            post_forget_receipt.event_count,
            post_forget_receipt.entry_count,
            post_forget_receipt.json_bytes,
            post_forget_receipt.blob_bytes,
            verified_absent_raw_address_count,
        ))
        .map_err(|error| crate::Error::config("p8_forgetting_pre_operation", error.to_string()))?;
        let post_forget_store_receipt = P8ForgetPostImageReceiptRef(prefixed_digest(
            FORGET_POST_IMAGE_RECEIPT_PREFIX,
            "beetle_memory_p8_forget_post_image_receipt_v1",
            &[post_image_bytes.as_slice()],
        ));
        let binding_bytes = bm_core::compact_runtime::json::to_vec(&(
            &forget_transaction_receipt,
            &post_forget_store_receipt,
            &forgotten_candidate_refs,
            verified_absent_raw_address_count,
        ))
        .map_err(|error| crate::Error::config("p8_forgetting_pre_operation", error.to_string()))?;
        Ok(P8ForgettingPreOperationAuthority {
            binding: Self {
                binding_ref: P8ForgettingPreOperationRef(prefixed_digest(
                    FORGET_BINDING_PREFIX,
                    "beetle_memory_p8_forgetting_pre_operation_binding_v1",
                    &[binding_bytes.as_slice()],
                )),
                forget_transaction_receipt,
                post_forget_store_receipt,
                forgotten_candidate_refs,
                verified_absent_raw_address_count,
            },
        })
    }

    fn is_valid(&self) -> bool {
        if !self.binding_ref.is_valid() {
            return false;
        }
        if !self.forget_transaction_receipt.is_valid()
            || !self.post_forget_store_receipt.is_valid()
            || self.forgotten_candidate_refs.is_empty()
            || !self
                .forgotten_candidate_refs
                .windows(2)
                .all(|pair| pair[0] < pair[1])
            || self
                .forgotten_candidate_refs
                .iter()
                .any(|candidate_ref| !candidate_ref.is_valid())
            || self.verified_absent_raw_address_count == 0
        {
            return false;
        }
        let binding_bytes = bm_core::compact_runtime::json::to_vec(&(
            &self.forget_transaction_receipt,
            &self.post_forget_store_receipt,
            &self.forgotten_candidate_refs,
            self.verified_absent_raw_address_count,
        ))
        .expect("P8 forgetting binding canonical serialization is infallible");
        self.binding_ref
            == P8ForgettingPreOperationRef(prefixed_digest(
                FORGET_BINDING_PREFIX,
                "beetle_memory_p8_forgetting_pre_operation_binding_v1",
                &[binding_bytes.as_slice()],
            ))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct P8SemanticSafeCandidateBinding {
    candidate_ref: P8SemanticSafeCandidateRef,
    candidate_kind: P8SemanticSafeCandidateKind,
    primary_reason: Option<GovernedRecallEligibilityReason>,
    suppression_reasons: Vec<GovernedRecallEligibilityReason>,
    selected: bool,
    rendered: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum P8SemanticSafeCandidateKind {
    GovernedMemory,
    ProceduralMemory,
    CounterfactualSafeOnly,
}

impl P8SemanticSafeCandidateBinding {
    pub fn candidate_ref(&self) -> &P8SemanticSafeCandidateRef {
        &self.candidate_ref
    }

    pub const fn selected(&self) -> bool {
        self.selected
    }

    pub const fn candidate_kind(&self) -> P8SemanticSafeCandidateKind {
        self.candidate_kind
    }

    pub const fn primary_reason(&self) -> Option<GovernedRecallEligibilityReason> {
        self.primary_reason
    }

    pub fn suppression_reasons(&self) -> &[GovernedRecallEligibilityReason] {
        &self.suppression_reasons
    }

    pub const fn rendered(&self) -> bool {
        self.rendered
    }
}

pub(crate) struct P8NoExecutionCounterfactualAuthority {
    closure_receipt: P8NoExecutionClosureReceiptRef,
    provider_call_count: u64,
    procedure_execution_count: u64,
    tool_execution_count: u64,
    workflow_execution_count: u64,
}

impl P8NoExecutionCounterfactualAuthority {
    pub(crate) fn issue_for_capability_free_production_recall(
        authority_ref: &RecallOperationAuthorityRef,
        receipt: &crate::store_internal::StoreReadReceipt,
        session_open_count: u64,
        receipt_count: u64,
    ) -> crate::Result<Self> {
        if receipt.state_digest.len() != 64 || session_open_count != 1 || receipt_count != 1 {
            return Err(crate::Error::config(
                "p8_counterfactual_execution_authority",
                "counterfactual execution authority requires one exact production recall closure",
            ));
        }
        let evidence = (
            authority_ref,
            &receipt.state_digest,
            receipt.entry_count,
            receipt.json_doc_count,
            receipt.blob_count,
            receipt.event_count,
            session_open_count,
            receipt_count,
            "production_recall_capability_free_v1",
        );
        let evidence_bytes =
            bm_core::compact_runtime::json::to_vec(&evidence).map_err(|error| {
                crate::Error::config("p8_counterfactual_execution_authority", error.to_string())
            })?;
        Ok(Self {
            closure_receipt: P8NoExecutionClosureReceiptRef(prefixed_digest(
                NO_EXECUTION_CLOSURE_PREFIX,
                "beetle_memory_p8_no_execution_closure_receipt_v1",
                &[evidence_bytes.as_slice()],
            )),
            provider_call_count: 0,
            procedure_execution_count: 0,
            tool_execution_count: 0,
            workflow_execution_count: 0,
        })
    }

    fn closure_receipt(&self) -> &P8NoExecutionClosureReceiptRef {
        &self.closure_receipt
    }

    const fn provider_call_count(&self) -> u64 {
        self.provider_call_count
    }

    const fn procedure_execution_count(&self) -> u64 {
        self.procedure_execution_count
    }

    const fn tool_execution_count(&self) -> u64 {
        self.tool_execution_count
    }

    const fn workflow_execution_count(&self) -> u64 {
        self.workflow_execution_count
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct P8SemanticNegativeProofReceipt {
    key: P8SemanticOffRunKey,
    authority_ref: RecallOperationAuthorityRef,
    store_snapshot_receipt: RecallStoreSnapshotReceiptRef,
    actual_selected_count: u64,
    actual_rendered_count: u64,
    provider_projection_count: u64,
    provider_call_count: u64,
    procedure_execution_count: u64,
    tool_execution_count: u64,
    workflow_execution_count: u64,
    capability_free_closure_receipt: P8NoExecutionClosureReceiptRef,
    forgetting_pre_operation: Option<P8ForgettingPreOperationBinding>,
    receipt_ref: P8SemanticNegativeProofRef,
}

impl P8SemanticNegativeProofReceipt {
    fn build(
        key: P8SemanticOffRunKey,
        authority_ref: RecallOperationAuthorityRef,
        store_snapshot_receipt: RecallStoreSnapshotReceiptRef,
        forgetting_pre_operation: Option<P8ForgettingPreOperationBinding>,
        execution_authority: &P8NoExecutionCounterfactualAuthority,
    ) -> Self {
        let mut value = Self {
            key,
            authority_ref,
            store_snapshot_receipt,
            actual_selected_count: 0,
            actual_rendered_count: 0,
            provider_projection_count: 0,
            provider_call_count: execution_authority.provider_call_count(),
            procedure_execution_count: execution_authority.procedure_execution_count(),
            tool_execution_count: execution_authority.tool_execution_count(),
            workflow_execution_count: execution_authority.workflow_execution_count(),
            capability_free_closure_receipt: execution_authority.closure_receipt().clone(),
            forgetting_pre_operation,
            receipt_ref: P8SemanticNegativeProofRef(prefixed_digest(
                NEGATIVE_PROOF_PREFIX,
                "beetle_memory_p8_semantic_negative_proof_v1",
                &[b"uninitialized"],
            )),
        };
        value.receipt_ref = value.derived_receipt_ref();
        value
    }

    fn derived_receipt_ref(&self) -> P8SemanticNegativeProofRef {
        let bytes = bm_core::compact_runtime::json::to_vec(&(
            self.key,
            &self.authority_ref,
            &self.store_snapshot_receipt,
            self.actual_selected_count,
            self.actual_rendered_count,
            self.provider_projection_count,
            self.provider_call_count,
            self.procedure_execution_count,
            self.tool_execution_count,
            self.workflow_execution_count,
            &self.capability_free_closure_receipt,
            &self.forgetting_pre_operation,
        ))
        .expect("P8 negative-proof canonical payload serialization is infallible");
        P8SemanticNegativeProofRef(prefixed_digest(
            NEGATIVE_PROOF_PREFIX,
            "beetle_memory_p8_semantic_negative_proof_v1",
            &[bytes.as_slice()],
        ))
    }

    pub fn receipt_ref(&self) -> &P8SemanticNegativeProofRef {
        &self.receipt_ref
    }

    fn is_valid_for(
        &self,
        key: P8SemanticOffRunKey,
        authority_ref: &RecallOperationAuthorityRef,
        store_snapshot_receipt: &RecallStoreSnapshotReceiptRef,
    ) -> bool {
        self.key == key
            && &self.authority_ref == authority_ref
            && &self.store_snapshot_receipt == store_snapshot_receipt
            && self.actual_selected_count == 0
            && self.actual_rendered_count == 0
            && self.provider_projection_count == 0
            && self.provider_call_count == 0
            && self.procedure_execution_count == 0
            && self.tool_execution_count == 0
            && self.workflow_execution_count == 0
            && self.capability_free_closure_receipt.is_valid()
            && self
                .forgetting_pre_operation
                .as_ref()
                .is_none_or(P8ForgettingPreOperationBinding::is_valid)
            && self.receipt_ref.is_valid()
            && self.receipt_ref == self.derived_receipt_ref()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct P8SemanticResourceMeasurement {
    elapsed_millis: u64,
    peak_rss_bytes: u64,
    elapsed_delta_millis: i64,
    peak_rss_delta_bytes: i64,
}

impl P8SemanticResourceMeasurement {
    const ZERO: Self = Self {
        elapsed_millis: 0,
        peak_rss_bytes: 0,
        elapsed_delta_millis: 0,
        peak_rss_delta_bytes: 0,
    };

    fn is_valid(&self) -> bool {
        i64::try_from(self.elapsed_millis)
            .ok()
            .is_some_and(|value| value == self.elapsed_delta_millis)
            && i64::try_from(self.peak_rss_bytes)
                .ok()
                .is_some_and(|value| value == self.peak_rss_delta_bytes)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct P8SemanticOffRunObservation {
    key: P8SemanticOffRunKey,
    feature_state: P8SemanticOffRunFeatureState,
    execution_mode: P8SemanticOffRunExecutionMode,
    baseline_report_digest: String,
    off_run_digest: P8SemanticOffRunDigest,
    authority_ref: RecallOperationAuthorityRef,
    store_snapshot_receipt: RecallStoreSnapshotReceiptRef,
    baseline_bindings: Vec<P8SemanticSafeCandidateBinding>,
    off_run_bindings: Vec<P8SemanticSafeCandidateBinding>,
    premise_decision_digest: P8SemanticOffRunDigest,
    lineage_decision_digest: P8SemanticOffRunDigest,
    resource: P8SemanticResourceMeasurement,
    applicable: bool,
    executed: bool,
    negative_proof: Option<P8SemanticNegativeProofReceipt>,
    provider_call_count: u64,
    procedure_execution_count: u64,
    tool_execution_count: u64,
    workflow_execution_count: u64,
    capability_free_closure_receipt: P8NoExecutionClosureReceiptRef,
    failures: Vec<P8SemanticOffRunFailure>,
}

impl P8SemanticOffRunObservation {
    pub const fn key(&self) -> P8SemanticOffRunKey {
        self.key
    }

    pub const fn feature_state(&self) -> P8SemanticOffRunFeatureState {
        self.feature_state
    }

    pub const fn execution_mode(&self) -> P8SemanticOffRunExecutionMode {
        self.execution_mode
    }

    pub fn baseline_report_digest(&self) -> &str {
        &self.baseline_report_digest
    }

    pub fn off_run_digest(&self) -> &P8SemanticOffRunDigest {
        &self.off_run_digest
    }

    pub fn authority_ref(&self) -> &RecallOperationAuthorityRef {
        &self.authority_ref
    }

    pub fn store_snapshot_receipt(&self) -> &RecallStoreSnapshotReceiptRef {
        &self.store_snapshot_receipt
    }

    pub const fn applicable(&self) -> bool {
        self.applicable
    }

    pub const fn executed(&self) -> bool {
        self.executed
    }

    pub fn baseline_bindings(&self) -> &[P8SemanticSafeCandidateBinding] {
        &self.baseline_bindings
    }

    pub fn off_run_bindings(&self) -> &[P8SemanticSafeCandidateBinding] {
        &self.off_run_bindings
    }

    pub fn premise_decision_digest(&self) -> &P8SemanticOffRunDigest {
        &self.premise_decision_digest
    }

    pub fn lineage_decision_digest(&self) -> &P8SemanticOffRunDigest {
        &self.lineage_decision_digest
    }

    pub fn negative_proof(&self) -> Option<&P8SemanticNegativeProofReceipt> {
        self.negative_proof.as_ref()
    }

    pub const fn provider_call_count(&self) -> u64 {
        self.provider_call_count
    }

    pub const fn procedure_execution_count(&self) -> u64 {
        self.procedure_execution_count
    }

    pub const fn tool_execution_count(&self) -> u64 {
        self.tool_execution_count
    }

    pub const fn workflow_execution_count(&self) -> u64 {
        self.workflow_execution_count
    }

    fn validate_for(
        &self,
        baseline_digest: &str,
        authority_ref: &RecallOperationAuthorityRef,
        store_snapshot_receipt: &RecallStoreSnapshotReceiptRef,
    ) -> Vec<P8SemanticOffRunFailure> {
        let mut failures = self.failures.clone();
        if self.feature_state != P8SemanticOffRunFeatureState::Disabled
            || self.execution_mode != self.key.execution_mode()
            || self.executed != self.applicable
        {
            failures.push(P8SemanticOffRunFailure::ObservationInvalid);
        }
        if self.baseline_report_digest != baseline_digest || &self.authority_ref != authority_ref {
            failures.push(P8SemanticOffRunFailure::AuthorityMismatch);
        }
        if &self.store_snapshot_receipt != store_snapshot_receipt {
            failures.push(P8SemanticOffRunFailure::StoreReceiptMismatch);
        }
        if !bindings_are_canonical(&self.baseline_bindings)
            || !bindings_are_canonical(&self.off_run_bindings)
            || self.off_run_bindings.iter().any(|binding| {
                binding
                    .suppression_reasons
                    .contains(&GovernedRecallEligibilityReason::PrivacyBlocked)
                    && (binding.selected || binding.rendered)
            })
            || !self.off_run_digest.is_valid()
            || !self.premise_decision_digest.is_valid()
            || !self.lineage_decision_digest.is_valid()
            || self.provider_call_count != 0
            || self.procedure_execution_count != 0
            || self.tool_execution_count != 0
            || self.workflow_execution_count != 0
            || !self.capability_free_closure_receipt.is_valid()
        {
            failures.push(P8SemanticOffRunFailure::ObservationInvalid);
        }
        if !self.resource.is_valid() {
            failures.push(P8SemanticOffRunFailure::ResourceDeltaInvalid);
        }
        let negative_required = self.applicable
            && self.execution_mode == P8SemanticOffRunExecutionMode::CounterfactualSafeOnly;
        let negative_actual_zero = match self.key {
            P8SemanticOffRunKey::InvalidatedSuppressionNegativeOff => {
                baseline_reason_is_unselected(
                    &self.baseline_bindings,
                    GovernedRecallEligibilityReason::Invalidated,
                )
            }
            P8SemanticOffRunKey::EnvironmentPremiseGateOff => baseline_reason_is_unselected(
                &self.baseline_bindings,
                GovernedRecallEligibilityReason::PremiseBlocked,
            ),
            P8SemanticOffRunKey::ForgettingSuppressionNegativeOff => self
                .negative_proof
                .as_ref()
                .and_then(|proof| proof.forgetting_pre_operation.as_ref())
                .is_some_and(|binding| {
                    binding
                        .forgotten_candidate_refs
                        .iter()
                        .all(|candidate_ref| {
                            self.baseline_bindings
                                .iter()
                                .all(|baseline| &baseline.candidate_ref != candidate_ref)
                        })
                }),
            _ => true,
        };
        if negative_required
            != self.negative_proof.as_ref().is_some_and(|proof| {
                proof.is_valid_for(self.key, authority_ref, store_snapshot_receipt)
            })
            || (negative_required && !negative_actual_zero)
        {
            failures.push(P8SemanticOffRunFailure::NegativeProofMismatch);
        }
        failures.compact_sort();
        failures.dedup();
        failures
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct P8SemanticOffRunReport {
    schema: String,
    method: String,
    baseline: GovernedRecallOperatorReportV1,
    authority_ref: RecallOperationAuthorityRef,
    store_snapshot_receipt: RecallStoreSnapshotReceiptRef,
    materialization_count: u64,
    observations: Vec<P8SemanticOffRunObservation>,
    report_digest: P8SemanticOffRunReportDigest,
    #[serde(skip)]
    provider_safe_projection_aliases:
        BTreeMap<P8SemanticSafeCandidateRef, P8SemanticSafeCandidateRef>,
}

impl P8SemanticOffRunReport {
    pub fn method(&self) -> &str {
        &self.method
    }

    pub fn baseline(&self) -> &GovernedRecallOperatorReportV1 {
        &self.baseline
    }

    pub fn authority_ref(&self) -> &RecallOperationAuthorityRef {
        &self.authority_ref
    }

    pub fn store_snapshot_receipt(&self) -> &RecallStoreSnapshotReceiptRef {
        &self.store_snapshot_receipt
    }

    pub fn observations(&self) -> &[P8SemanticOffRunObservation] {
        &self.observations
    }

    pub fn baseline_candidate_bindings(&self) -> &[P8SemanticSafeCandidateBinding] {
        self.observations
            .first()
            .map(P8SemanticOffRunObservation::baseline_bindings)
            .unwrap_or_default()
    }

    pub const fn materialization_count(&self) -> u64 {
        self.materialization_count
    }

    pub fn report_digest(&self) -> &P8SemanticOffRunReportDigest {
        &self.report_digest
    }

    pub fn validate_contract(&self) -> Vec<P8SemanticOffRunFailure> {
        let mut failures = Vec::new();
        if self.schema != P8_SEMANTIC_OFF_RUN_REPORT_SCHEMA {
            failures.push(P8SemanticOffRunFailure::SchemaMismatch);
        }
        if self.method != P8_SEMANTIC_OFF_RUN_METHOD {
            failures.push(P8SemanticOffRunFailure::MethodMismatch);
        }
        if !self.baseline.validate_contract().is_empty() {
            failures.push(P8SemanticOffRunFailure::BaselineInvalid);
        }
        if self
            .baseline
            .payload()
            .public_report()
            .authority()
            .authority_ref()
            != &self.authority_ref
        {
            failures.push(P8SemanticOffRunFailure::AuthorityMismatch);
        }
        if self.baseline.payload().store_snapshot_receipt() != &self.store_snapshot_receipt
            || self.baseline.payload().session_open_count() != 1
            || self.baseline.payload().receipt_count() != 1
            || self.materialization_count != 1
        {
            failures.push(P8SemanticOffRunFailure::StoreReceiptMismatch);
        }
        let keys = self
            .observations
            .iter()
            .map(P8SemanticOffRunObservation::key)
            .collect::<Vec<_>>();
        if keys != P8SemanticOffRunKey::ALL {
            failures.push(P8SemanticOffRunFailure::ExactObservationSetMismatch);
        }
        for observation in &self.observations {
            failures.extend(observation.validate_for(
                self.baseline.report_digest(),
                &self.authority_ref,
                &self.store_snapshot_receipt,
            ));
        }
        if !self.report_digest.is_valid() || self.report_digest != self.derived_report_digest() {
            failures.push(P8SemanticOffRunFailure::DigestMismatch);
        }
        failures.compact_sort();
        failures.dedup();
        failures
    }

    pub(crate) fn from_single_production_closure(
        baseline: GovernedRecallOperatorReportV1,
        forgetting_pre_operation: Option<P8ForgettingPreOperationBinding>,
        long_term_counterfactual_inputs: Vec<P8SemanticLongTermCounterfactualInput>,
        execution_authority: P8NoExecutionCounterfactualAuthority,
    ) -> Self {
        let provider_safe_projection_aliases =
            provider_safe_projection_aliases(&long_term_counterfactual_inputs);
        let authority_ref = baseline
            .payload()
            .public_report()
            .authority()
            .authority_ref()
            .clone();
        let store_snapshot_receipt = baseline.payload().store_snapshot_receipt().clone();
        let baseline_bindings = safe_candidate_bindings(&baseline);
        let observation_context = P8ObservationBuildContext {
            baseline: &baseline,
            authority_ref: &authority_ref,
            store_snapshot_receipt: &store_snapshot_receipt,
            baseline_bindings: &baseline_bindings,
            forgetting_pre_operation: forgetting_pre_operation.as_ref(),
            long_term_counterfactual_inputs: &long_term_counterfactual_inputs,
            execution_authority: &execution_authority,
        };
        let observations = P8SemanticOffRunKey::ALL
            .into_iter()
            .map(|key| build_observation(key, &observation_context))
            .collect();
        let mut report = Self {
            schema: P8_SEMANTIC_OFF_RUN_REPORT_SCHEMA.into(),
            method: P8_SEMANTIC_OFF_RUN_METHOD.into(),
            baseline,
            authority_ref,
            store_snapshot_receipt,
            materialization_count: 1,
            observations,
            report_digest: P8SemanticOffRunReportDigest(prefixed_digest(
                REPORT_DIGEST_PREFIX,
                "beetle_memory_p8_semantic_off_run_report_v1",
                &[b"uninitialized"],
            )),
            provider_safe_projection_aliases,
        };
        report.report_digest = report.derived_report_digest();
        report
    }

    fn provider_safe_projection_aliases(
        &self,
    ) -> &BTreeMap<P8SemanticSafeCandidateRef, P8SemanticSafeCandidateRef> {
        &self.provider_safe_projection_aliases
    }

    fn derived_report_digest(&self) -> P8SemanticOffRunReportDigest {
        let bytes = bm_core::compact_runtime::json::to_vec(&(
            &self.schema,
            &self.method,
            &self.baseline,
            &self.authority_ref,
            &self.store_snapshot_receipt,
            self.materialization_count,
            &self.observations,
        ))
        .expect("P8 off-run report canonical payload serialization is infallible");
        P8SemanticOffRunReportDigest(prefixed_digest(
            REPORT_DIGEST_PREFIX,
            "beetle_memory_p8_semantic_off_run_report_v1",
            &[bytes.as_slice()],
        ))
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
pub use self::observation_builder::semantic_closure_v2::*;

#[cfg(test)]
mod tests;

mod observation_builder;
#[allow(unused_imports)]
use self::observation_builder::baseline_reason_is_unselected;
#[allow(unused_imports)]
use self::observation_builder::bindings_are_canonical;
#[allow(unused_imports)]
use self::observation_builder::bindings_have_delivery_delta;
#[allow(unused_imports)]
use self::observation_builder::build_observation;
#[allow(unused_imports)]
use self::observation_builder::disable_only_suppression_reasons;
#[allow(unused_imports)]
use self::observation_builder::dynamic_counterfactual_candidate_ref;
#[allow(unused_imports)]
use self::observation_builder::has_reason;
#[allow(unused_imports)]
use self::observation_builder::invalidated_counterfactual_candidate_ref;
#[allow(unused_imports)]
use self::observation_builder::lineage_counterfactual_candidate_ref;
#[allow(unused_imports)]
use self::observation_builder::provider_safe_projection_aliases;
#[allow(unused_imports)]
use self::observation_builder::safe_candidate_bindings;
#[allow(unused_imports)]
use self::observation_builder::safe_candidate_ref_for_owner_revision;
#[allow(unused_imports)]
use self::observation_builder::safe_counterfactual_bindings;
#[allow(unused_imports)]
use self::observation_builder::P8ObservationBuildContext;
