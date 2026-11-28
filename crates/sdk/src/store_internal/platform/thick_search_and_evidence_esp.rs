#![allow(dead_code, unused_imports)]
use std::collections::BTreeMap;

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{TranscriptSearchCandidatePage, TranscriptSearchQuery, TranscriptTurnRecord};
use bm_core::{Error, Result};

use super::*;

pub(super) const TRANSCRIPT_OPEN_CLOSURE_NAMESPACES: &[&str] = &[
    "conversation_transcript",
    CONVERSATION_RECALL_MANIFEST_NAMESPACE,
    TRANSCRIPT_CATALOG_ROOT_NAMESPACE,
    TRANSCRIPT_CATALOG_PAGE_NAMESPACE,
    TRANSCRIPT_TIME_ROOT_NAMESPACE,
    TRANSCRIPT_TIME_POSTING_NAMESPACE,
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

    pub(super) fn append_transcript_search_index_plans(
        &self,
        _record: &TranscriptTurnRecord,
        _plans: &mut Vec<RecallIndexMutationPlan>,
    ) -> Result<()> {
        Ok(())
    }

    pub(super) fn append_transcript_lifecycle_search_index_plans(
        &self,
        _changed: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
        _plans: &mut Vec<RecallIndexMutationPlan>,
    ) -> Result<()> {
        Ok(())
    }

    pub(super) fn search_transcript_impl(
        &self,
        _mounted_subject_id: &str,
        _query: &TranscriptSearchQuery,
    ) -> Result<TranscriptSearchCandidatePage> {
        Err(Error::config_code(
            "conversation_transcript_search_index",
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

pub(super) fn validate_transcript_search_snapshot_closure(
    _json: &BTreeMap<(String, String), serde_json::Value>,
    _expected_query_message_keys: &std::collections::HashSet<String>,
) -> Result<()> {
    Ok(())
}

pub(super) fn validate_snapshot_evidence_documents(
    snapshot: &StoreSnapshot,
    _capacity: StoreCapacityBudget,
) -> Result<()> {
    if snapshot.json_docs.iter().any(|doc| {
        doc.namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE
            || doc.namespace == GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE
            || doc.namespace == GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE
    }) {
        return Err(Error::config_code(
            "store_snapshot_import",
            "unsupported_plane_on_esp",
        ));
    }
    Ok(())
}
