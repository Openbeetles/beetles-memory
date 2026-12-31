//! Shared counting-snapshot fixtures for R-Batch 4 `NV-12` tests (`F-09`, `F-12`, `F-13`, `F-14`, `H-01`).

mod nv12_evidence_graph;
mod nv12_facet_recall_h01;

use std::sync::{Arc, Mutex};

use bm_core::memory::{
    canonical_recall_evidence_group, governed_evidence_document_content_digest,
    plan_governed_evidence_document_upsert, plan_long_term_memory_upsert, ConversationCatalogHead,
    EvidenceDocumentScope, GovernedEvidenceDocument, GovernedEvidenceDocumentChunk,
    GovernedEvidenceDocumentDraft, GovernedEvidenceDocumentPlan,
    GovernedEvidenceDocumentSourceKind, LongTermMemoryDraft, LongTermMemoryEntry,
    LongTermMemoryEntryPlan, LongTermMemoryKind, LongTermMemoryProvenance, MemoryEvidenceAuthority,
    MemoryPrivacyClass, MemorySubjectVisibilityPolicy,
};
use bm_core::Result;
use serde_json::Value;

use crate::storage::backend::StorageSnapshot;
use crate::storage::config::StoreBackendConfig;
use crate::storage::transcript_index::{
    CatalogWindowQuery, MessageIndexWindowHit, MessageIndexWindowQuery,
};
use crate::storage::types::{MemoryStoreEvent, StoreSnapshot};
use crate::storage::MemoryStorage;

#[derive(Default, Debug)]
pub(super) struct SnapshotReads {
    pub(super) json_reads: Vec<(String, String)>,
    pub(super) prefix_scans: Vec<(String, String)>,
}

pub(super) struct CountingSnapshot<'a> {
    pub(super) inner: &'a dyn StorageSnapshot,
    pub(super) reads: Arc<Mutex<SnapshotReads>>,
}

impl StorageSnapshot for CountingSnapshot<'_> {
    fn get_json(&self, namespace: &str, key: &str) -> Result<Option<Value>> {
        self.reads
            .lock()
            .unwrap()
            .json_reads
            .push((namespace.to_string(), key.to_string()));
        self.inner.get_json(namespace, key)
    }

    fn list_json_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<(String, Value)>> {
        self.reads
            .lock()
            .unwrap()
            .prefix_scans
            .push((namespace.to_string(), prefix.to_string()));
        self.inner.list_json_prefix(namespace, prefix)
    }

    fn list_json_range(
        &self,
        namespace: &str,
        start_inclusive: &str,
        end_inclusive: &str,
    ) -> Result<Vec<(String, Value)>> {
        self.inner
            .list_json_range(namespace, start_inclusive, end_inclusive)
    }

    fn list_json_keys_prefix_window(
        &self,
        namespace: &str,
        prefix: &str,
        after_key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>> {
        self.inner
            .list_json_keys_prefix_window(namespace, prefix, after_key, limit)
    }

    fn count_json_prefix(&self, namespace: &str, prefix: &str) -> Result<usize> {
        self.inner.count_json_prefix(namespace, prefix)
    }

    fn query_catalog_window(
        &self,
        query: &CatalogWindowQuery<'_>,
    ) -> Result<Vec<(String, ConversationCatalogHead)>> {
        self.inner.query_catalog_window(query)
    }

    fn query_message_index_window(
        &self,
        query: &MessageIndexWindowQuery<'_>,
    ) -> Result<Vec<MessageIndexWindowHit>> {
        self.inner.query_message_index_window(query)
    }

    fn get_blob(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>> {
        self.inner.get_blob(namespace, key)
    }

    fn list_blob_keys_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<String>> {
        self.inner.list_blob_keys_prefix(namespace, prefix)
    }

    fn read_events(&self) -> Result<Vec<MemoryStoreEvent>> {
        self.inner.read_events()
    }

    fn export_snapshot(&self) -> Result<StoreSnapshot> {
        self.inner.export_snapshot()
    }

    fn generation(&self) -> Result<u64> {
        self.inner.generation()
    }
}

pub(super) fn open_mem_storage() -> MemoryStorage {
    let profile = crate::runtime::test_host_profile();
    MemoryStorage::open(StoreBackendConfig::in_memory(profile).unwrap()).unwrap()
}

pub(super) fn make_evidence_doc(
    space: &str,
    subject: &str,
    doc_id: &str,
    body: String,
    incarnation: u64,
    ts: u64,
) -> GovernedEvidenceDocument {
    let chunks = vec![GovernedEvidenceDocumentChunk {
        identity: "chunk-1".into(),
        ordinal: 0,
        body: body.clone(),
    }];
    let source_locator = format!("notes/{doc_id}.md");
    let canonical_evidence_group = canonical_recall_evidence_group(&format!("grp-{doc_id}"));
    let content_digest = governed_evidence_document_content_digest(
        &source_locator,
        &canonical_evidence_group,
        None,
        &body,
        &chunks,
    );
    let draft = GovernedEvidenceDocumentDraft {
        memory_space_id: space.into(),
        mounted_subject_id: subject.into(),
        document_id: doc_id.into(),
        scope: EvidenceDocumentScope::SubjectPrivate,
        collection_id: None,
        logical_document_id: None,
        part_index: None,
        part_count: None,
        valid_from: None,
        valid_until: None,
        source_kind: GovernedEvidenceDocumentSourceKind::StructuredMaterial,
        source_locator,
        canonical_evidence_group,
        evidence_family_group: None,
        source_revision: 1,
        body,
        chunks,
        content_digest,
        authority: MemoryEvidenceAuthority::WorldObservation,
        privacy: MemoryPrivacyClass::SharedWithSubject,
        observed_at: ts,
    };
    match plan_governed_evidence_document_upsert(None, &draft, ts, incarnation) {
        GovernedEvidenceDocumentPlan::Created(doc) => doc,
        other => panic!("expected Created doc, got {other:?}"),
    }
}

pub(super) fn make_lt_entry(
    topic: &str,
    content: &str,
    chat_id: &str,
    ts: u64,
) -> LongTermMemoryEntry {
    let draft = LongTermMemoryDraft {
        kind: LongTermMemoryKind::Fact,
        topic: topic.into(),
        content: content.into(),
        keywords: vec![topic.into()],
        privacy: MemoryPrivacyClass::SharedWithSubject,
        source_chat_id: Some(chat_id.into()),
        source_type: None,
        source_scope: None,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::UserAsserted),
        confidence: None,
        freshness: None,
        stale_hint: None,
        supporting_citations: vec![],
        canonical_entities: vec![],
        evidence_count: Some(1),
        observed_at: Some(ts),
        source_revision: None,
        governed_evidence_refs: vec![],
    };
    match plan_long_term_memory_upsert(None, &draft, ts, None) {
        LongTermMemoryEntryPlan::Created(e) | LongTermMemoryEntryPlan::Updated(e) => e,
        other => panic!("expected Created LT entry, got {other:?}"),
    }
}
