#![allow(dead_code, unused_imports)]
use std::collections::BTreeMap;

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{TranscriptSearchCandidatePage, TranscriptSearchQuery, TranscriptTurnRecord};
use bm_core::{Error, Result};

use super::*;

pub(super) const TRANSCRIPT_OPEN_CLOSURE_NAMESPACES: &[&str] = &[
    "conversation_transcript",
    CONVERSATION_RECALL_MANIFEST_NAMESPACE,
    TRANSCRIPT_CATALOG_STATE_NAMESPACE,
    TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
    TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
];

impl StorePlatform {
    pub(crate) fn read_governed_evidence_exact(
        &self,
        _runtime_budget: &RuntimeBudgetReport,
        _request: StoreGovernedEvidenceExactReadRequest,
    ) -> Result<StoreGovernedEvidenceExactReadResult> {
        Err(Error::config_code(
            "governed_evidence_exact_read_admission",
            "unsupported_plane_on_esp",
        ))
    }
}

pub(super) fn validate_evidence_source_ref_post_image(
    batch: &StoreMutationBatch,
    _before: &BackendTransactionState,
    _after: &BackendTransactionState,
    _max_scope_entries: usize,
) -> Result<()> {
    for mutation in &batch.mutations {
        match mutation {
            StoreMutation::PutJson { namespace, .. }
            | StoreMutation::DeleteJson { namespace, .. }
                if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE
                    || namespace == GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE
                    || namespace == GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE =>
            {
                return Err(Error::config_code(
                    "memory_write_transaction_evidence_source_ref_post_image_invalid",
                    "unsupported_plane_on_esp",
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn validate_snapshot_evidence_documents(
    json: &BTreeMap<(String, String), serde_json::Value>,
    _capacity: StoreCapacityBudget,
) -> Result<()> {
    if json.keys().any(|(namespace, _)| {
        namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE
            || namespace == GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE
            || namespace == GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE
    }) {
        return Err(Error::config_code(
            "store_snapshot_import",
            "unsupported_plane_on_esp",
        ));
    }
    Ok(())
}
