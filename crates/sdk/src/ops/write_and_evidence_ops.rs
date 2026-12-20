#![cfg_attr(feature = "target-esp", allow(dead_code))]
use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum MemoryEvidenceDocumentMutation {
    Upsert {
        draft: Box<GovernedEvidenceDocumentDraft>,
    },
    Delete {
        owner: bm_core::memory::GovernedOwnerRevisionRef,
        #[serde(default)]
        scope: EvidenceDocumentScope,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MemoryWriteRequest {
    LongTermExtraction {
        extraction: ParsedLongTermMemoryExtraction,
    },
    Candidates {
        candidates: Vec<bm_core::memory::MemoryWriteCandidate>,
    },
    GovernedEvidenceDocuments {
        mutations: Vec<MemoryEvidenceDocumentMutation>,
    },
}

#[cfg(feature = "nonproduction-replay-harness")]
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GovernedRuntimeSkillWriteInput {
    pub write: RuntimeSkillWrite,
    pub creation_ref: RuntimeSkillCreationRef,
    pub privacy_class: MemoryPrivacyClass,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryEvidenceDocumentWriteSummary {
    pub submitted: usize,
    pub created: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub deleted: usize,
    pub owner_refs: Vec<GovernedMemoryOwnerRef>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryWriteReport {
    pub accepted: bool,
    pub changed: usize,
    pub operation: &'static str,
    pub reason: String,
    pub lifecycle_report: RuntimeLifecycleReport,
    pub transaction: Option<MemoryWriteTransactionReport>,
    pub semantic_governance: Option<PostTurnSemanticGovernanceReport>,
    pub shared_fact_governance: Option<bm_core::memory::SharedMemoryWriteOutcome>,
    pub evidence_documents: Option<MemoryEvidenceDocumentWriteSummary>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryWriteTransactionReport {
    pub transaction_id: String,
    pub operation: String,
    pub planned_mutations: usize,
    pub committed_mutations: usize,
    pub event_ids: Vec<String>,
    pub budget_report: StoreMutationBudgetReport,
    pub changed_count: usize,
    pub partial_write: bool,
    pub mutation_receipt: Option<MemoryMutationReceipt>,
    pub mutation_replayed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryEvidenceDocumentReadRequest {
    pub memory_space_id: String,
    pub document_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryEvidenceDocumentView {
    /// Stable caller identifier. Use owner_ref and owner_revision for mutations.
    pub document_id: String,
    pub owner_ref: GovernedMemoryOwnerRef,
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub scope: EvidenceDocumentScope,
    pub collection_id: Option<String>,
    pub logical_document_id: Option<String>,
    pub part_index: Option<u16>,
    pub part_count: Option<u16>,
    pub valid_from: Option<u64>,
    pub valid_until: Option<u64>,
    pub source_kind: GovernedEvidenceDocumentSourceKind,
    pub source_locator_view: MemoryEvidenceRefView,
    pub canonical_evidence_group: String,
    pub source_revision: u64,
    pub owner_revision: u64,
    pub content_digest: String,
    pub authority: MemoryEvidenceAuthority,
    pub privacy: MemoryPrivacyClass,
    pub body: String,
    pub chunks: Vec<GovernedEvidenceDocumentChunk>,
    pub observed_at: u64,
    pub created_at: u64,
    pub updated_at: u64,
    pub shared_fact_surface_allowed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryEvidenceDocumentReadReport {
    pub documents: Vec<MemoryEvidenceDocumentView>,
    pub missing_document_ids: Vec<String>,
    pub store_snapshot_consistent: bool,
}
