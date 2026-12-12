use bm_core::memory::{
    EvidenceDocumentScope, GovernedEvidenceDocumentDraft, GovernedEvidenceDocumentSourceKind,
    GovernedMemoryOwnerRef, MemoryPrivacyClass,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryEvidenceDocumentListRequest {
    pub memory_space_id: String,
    #[serde(default)]
    pub scope: Option<EvidenceDocumentScope>,
    #[serde(default)]
    pub collection_id: Option<String>,
    #[serde(default)]
    pub logical_document_id: Option<String>,
    #[serde(default)]
    pub include_expired: bool,
    #[serde(default)]
    pub cursor: Option<String>,
    pub limit: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEvidenceDocumentSummary {
    pub owner_ref: GovernedMemoryOwnerRef,
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub document_id: String,
    pub scope: EvidenceDocumentScope,
    pub collection_id: Option<String>,
    pub logical_document_id: Option<String>,
    pub part_index: Option<u16>,
    pub part_count: Option<u16>,
    pub source_kind: GovernedEvidenceDocumentSourceKind,
    pub source_locator_digest: String,
    pub owner_revision: u64,
    pub source_revision: u64,
    pub content_digest: String,
    pub privacy: MemoryPrivacyClass,
    pub valid_from: Option<u64>,
    pub valid_until: Option<u64>,
    pub updated_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEvidenceDocumentListReport {
    pub documents: Vec<MemoryEvidenceDocumentSummary>,
    pub next_cursor: Option<String>,
    pub total_matched: usize,
    pub store_snapshot_consistent: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryLogicalEvidenceDocumentReplaceRequest {
    pub memory_space_id: String,
    pub scope: EvidenceDocumentScope,
    #[serde(default)]
    pub collection_id: Option<String>,
    pub logical_document_id: String,
    pub parts: Vec<GovernedEvidenceDocumentDraft>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLogicalEvidenceDocumentReplaceReport {
    pub accepted: bool,
    pub logical_document_id: String,
    pub single_transaction_atomic: bool,
    pub failure_stage: Option<String>,
    pub transactions_committed: usize,
    pub created: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub deleted: usize,
    pub owner_refs: Vec<GovernedMemoryOwnerRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryEvidenceDependentReconcileRequest {
    pub max_records: usize,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEvidenceDependentReconcileReport {
    pub scanned_long_term_records: usize,
    pub drifted_record_ids: Vec<String>,
    pub marked_stale_record_ids: Vec<String>,
    pub remaining_drifted_count: usize,
    pub dry_run: bool,
}
