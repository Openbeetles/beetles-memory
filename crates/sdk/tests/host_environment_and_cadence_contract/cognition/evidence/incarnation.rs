//! A retired name must never transfer private evidence to its next incarnation.
#![cfg(feature = "sqlite-store")]
use super::*;
use bm_sdk::{MemoryEvidenceDocumentListRequest, MemoryStoreHandle, SubjectLifecycleState};

const FRESH: &str = "evidence:fresh-reading";

struct Database(std::path::PathBuf);
impl Drop for Database {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
impl Database {
    fn open(&self) -> MemoryStoreHandle {
        support::open_memory_store(
            StoreBackendConfig::sqlite(self.0.join("memory.sqlite"), support::host_test_profile())
                .unwrap(),
        )
        .unwrap()
    }
}
fn mount(store: MemoryStoreHandle) -> MemoryRuntime {
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new("idle-agent", "idle-owner").unwrap())
        .scope(MemoryScope::new("local", "idle-contract").unwrap())
        .store(store)
        .clock(support::fixed_clock(DUE))
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .build()
        .unwrap()
}

fn inspect(rt: &MemoryRuntime) -> MemoryEvidenceDocumentReadRequest {
    MemoryEvidenceDocumentReadRequest {
        memory_space_id: rt.memory_space_id().into(),
        document_ids: vec![DOC.into()],
    }
}

fn list(rt: &MemoryRuntime) -> Vec<String> {
    let report = rt
        .list_evidence_documents(MemoryEvidenceDocumentListRequest {
            memory_space_id: rt.memory_space_id().into(),
            scope: Some(EvidenceDocumentScope::SubjectPrivate),
            collection_id: None,
            logical_document_id: None,
            include_expired: true,
            cursor: None,
            limit: 16,
        })
        .unwrap();
    assert!(report.store_snapshot_consistent);
    assert_eq!(report.total_matched, report.documents.len());
    report
        .documents
        .into_iter()
        .map(|d| d.document_id)
        .collect()
}

fn recreated(check: impl FnOnce(&MemoryRuntime, u64)) {
    static NEXT_DB: AtomicUsize = AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "bm-incarnation-{}-{}",
        std::process::id(),
        NEXT_DB.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir(&path).unwrap();
    let db = Database(path);
    let store = db.open();
    let old = mount(store.clone());
    let owner_revision = upsert(&old, 1, 37).owner_revision;
    assert_eq!(list(&old), [DOC]);
    let root = store
        .subject_authority_root(old.memory_space_id())
        .unwrap()
        .unwrap();
    let identity = root.registry.active_ref(old.subject_id()).unwrap();
    let original = root.registry.subject(old.subject_id()).unwrap().clone();
    let mut descriptor = original.clone();
    descriptor.lifecycle_state = SubjectLifecycleState::Retired;
    let mut rows = root.registry.clone();
    rows.upsert_subject(descriptor).unwrap();
    let retired = store
        .compare_exchange_subject_registry(&root, rows)
        .unwrap();
    let mut rows = retired.registry.clone();
    let fresh = rows.recreate_subject(&identity, original).unwrap();
    assert_eq!(fresh.incarnation, 2);
    store
        .compare_exchange_subject_registry(&retired, rows)
        .unwrap();
    assert!(old.read_governed_evidence_documents(inspect(&old)).is_err());
    drop(old);
    drop(store);
    let new = mount(db.open());
    assert_eq!(
        new.subject_registry().active_ref(new.subject_id()).unwrap(),
        fresh
    );
    check(&new, owner_revision);
}

#[test]
fn exact_read_cannot_inherit_the_retired_document() {
    recreated(|rt, _| {
        let report = rt.read_governed_evidence_documents(inspect(rt)).unwrap();
        assert!(report.store_snapshot_consistent);
        assert!(
            report.documents.is_empty(),
            "retired document disclosed: {} documents with {} nonempty bodies",
            report.documents.len(),
            report
                .documents
                .iter()
                .filter(|d| !d.body.is_empty())
                .count()
        );
        assert_eq!(report.missing_document_ids, [DOC]);
    });
}

#[test]
fn directory_does_not_expose_retired_document_metadata() {
    recreated(|rt, _| assert!(list(rt).is_empty()));
}

#[test]
fn newer_source_revision_cannot_take_over_the_previous_incarnation() {
    recreated(|rt, _| {
        if let Ok(report) = rt.write(observation(rt, 2, 46, None)) {
            panic!(
                "retired update returned accepted={} updated={}",
                report.accepted,
                report.evidence_documents.unwrap().updated
            );
        }
    });
}

#[test]
fn exact_owner_revision_does_not_authorize_deletion_after_recreation() {
    recreated(|rt, revision| {
        if let Ok(report) = rt.write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![Mutation::Delete {
                owner: bm_sdk::GovernedOwnerRevisionRef::try_new(
                    bm_sdk::GovernedMemoryOwnerRef::new(
                        bm_sdk::GovernedMemoryOwnerPlane::EvidenceDocument,
                        DOC,
                    ),
                    revision,
                )
                .unwrap(),
                scope: EvidenceDocumentScope::SubjectPrivate,
            }],
        }) {
            panic!(
                "retired deletion returned accepted={} deleted={}",
                report.accepted,
                report.evidence_documents.unwrap().deleted
            );
        }
    });
}

#[test]
fn new_incarnation_can_write_and_read_its_own_document() {
    recreated(|rt, _| {
        record_sample(rt, FRESH, 1, 23, None);
        record_sample(rt, FRESH, 2, 24, None);
    });
}

fn recalled(rt: &MemoryRuntime, id: &str) -> bool {
    let result = rt
        .recall(bm_sdk::MemoryRecallRequest {
            temporal_operation: MemoryRecallTemporalOperation::Current,
            query: "Thermal probe".into(),
            limit: 8,
            structured_query_facets: vec![],
            tool_registry_refs: vec![],
        })
        .unwrap();
    assert!(result.privacy_report.passed);
    result
        .delivery_report
        .rendered_capsules
        .iter()
        .any(|c| c.owner_ref.owner_id == id)
}

fn derive(rt: &MemoryRuntime, id: &str, revision: u64) -> Result<bool> {
    use bm_sdk::{
        GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef, GovernedOwnerRevisionRef,
        LongTermMemoryKind, MemoryCandidateContent, MemoryCandidateSemanticDecision,
        MemoryCandidateSemanticJudgment, MemoryCandidateTarget, MemorySemanticJudgmentSource,
        MemorySubjectVisibilityPolicy, MemoryWriteCandidate,
    };
    let topic = "enclosure temperature".to_string();
    let target = MemoryCandidateTarget::LongTermMemory {
        kind: LongTermMemoryKind::Fact,
        topic: topic.clone(),
    };
    let candidate = MemoryWriteCandidate {
        candidate_id: format!("derived-{id}"),
        authority: MemoryEvidenceAuthority::UserAsserted,
        target: target.clone(),
        long_term_subject_visibility: Some(MemorySubjectVisibilityPolicy::OnlySubjects(vec![rt
            .subject_id()
            .into()])),
        privacy: MemoryPrivacyClass::SharedWithSubject,
        content: MemoryCandidateContent::Text {
            topic,
            body: "The enclosure has a thermal probe.".into(),
            keywords: vec!["thermal".into()],
        },
        evidence_refs: vec![format!("citation:{id}")],
        canonical_entities: vec![],
        semantic_judgment: Some(MemoryCandidateSemanticJudgment {
            source: MemorySemanticJudgmentSource::LlmGovernance,
            decision: MemoryCandidateSemanticDecision::Accept,
            governed_target: Some(target),
            reason: "derived_from_governed_knowledge".into(),
        }),
        governed_evidence_refs: vec![GovernedOwnerRevisionRef::try_new(
            GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::EvidenceDocument, id),
            revision,
        )
        .unwrap()],
    };
    Ok(rt
        .write(MemoryWriteRequest::Candidates {
            candidates: vec![candidate],
        })?
        .accepted)
}

#[test]
fn same_name_cannot_recall_or_derive_from_the_old_reading() {
    recreated(|rt, revision| {
        let own = record_sample(rt, FRESH, 1, 23, None);
        assert_eq!(list(rt), [FRESH]);
        assert!(!recalled(rt, DOC));
        assert!(recalled(rt, &own.owner_ref.owner_id));
        let err = derive(rt, DOC, revision).unwrap_err();
        assert!(
            err.to_string()
                .contains("long_term_governed_evidence_not_visible"),
            "{err}"
        );
        assert!(derive(rt, &own.owner_ref.owner_id, own.owner_revision).unwrap());
        assert!(!recalled(rt, DOC));
        assert_eq!(list(rt), [FRESH]);
    });
}
