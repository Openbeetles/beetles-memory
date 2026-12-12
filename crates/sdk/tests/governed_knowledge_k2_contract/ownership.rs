use super::*;

fn part(id: &str, index: u16, count: u16, body: &str) -> Box<GovernedEvidenceDocumentDraft> {
    make_part_draft(
        &default_agent_subject_id("agent-writer"),
        id,
        EvidenceDocumentScope::SubjectPrivate,
        MemoryPrivacyClass::SharedWithSubject,
        1,
        Some("shared"),
        Some("manual"),
        Some(index),
        Some(count),
        None,
        body,
    )
}

fn replace(
    parts: Vec<GovernedEvidenceDocumentDraft>,
) -> MemoryLogicalEvidenceDocumentReplaceRequest {
    MemoryLogicalEvidenceDocumentReplaceRequest {
        memory_space_id: default_memory_space_id("owner-default"),
        scope: EvidenceDocumentScope::SubjectPrivate,
        collection_id: Some("shared".into()),
        logical_document_id: "manual".into(),
        parts,
    }
}

fn upsert(draft: Box<GovernedEvidenceDocumentDraft>) -> MemoryWriteRequest {
    MemoryWriteRequest::GovernedEvidenceDocuments {
        mutations: vec![MemoryEvidenceDocumentMutation::Upsert { draft }],
    }
}

fn writer(store: MemoryStoreHandle) -> MemoryRuntime {
    build_scoped_runtime(
        store,
        "agent-writer",
        "writer",
        SubjectRegistry::single_agent_default("owner-default", "agent-writer").unwrap(),
        true,
        1_800_000_000,
    )
}

#[test]
fn mixed_source_rejection_preserves_api_body_digest_and_revision() {
    let rt = writer(support::empty_store_platform(support::host_test_profile()));
    let mut api = part("api", 1, 1, "original API source");
    api.source_kind = GovernedEvidenceDocumentSourceKind::Api;
    rt.write(upsert(api.clone())).unwrap();
    let read = || {
        rt.read_governed_evidence_documents(bm_sdk::MemoryEvidenceDocumentReadRequest {
            memory_space_id: rt.memory_space_id().to_owned(),
            document_ids: vec!["api".into()],
        })
        .unwrap()
        .documents
    };
    let before = read();
    assert_eq!(before[0].body, "original API source");
    let foreign = part("alternate", 2, 2, "different source");
    assert!(rt.write(upsert(foreign.clone())).is_err());
    assert!(rt.write_operation("foreign", upsert(foreign)).is_err());
    assert!(rt
        .replace_logical_evidence_document(replace(vec![*part("other", 1, 1, "wrong")]))
        .is_err());
    api.logical_document_id = Some("new-logical".into());
    api.source_revision += 1;
    assert!(rt.write(upsert(api)).is_err());
    assert_eq!(read(), before);
}

#[test]
fn replacement_rechecks_manifest_between_committed_batches() {
    struct InsertAfterCommit(std::sync::Mutex<Option<MemoryStoreHandle>>);
    impl bm_sdk::MemoryAuditSink for InsertAfterCommit {
        fn record(&self, event: bm_sdk::MemoryAuditEvent) {
            if event.operation != "write" {
                return;
            }
            if let Some(store) = self.0.lock().unwrap().take() {
                std::thread::spawn(move || {
                    writer(store)
                        .write(upsert(part("concurrent", 8, 8, "preserve concurrent part")))
                        .unwrap()
                })
                .join()
                .unwrap();
            }
        }
    }
    let store = support::empty_store_platform(support::host_embedded_profile());
    let rt = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-writer", "owner-default").unwrap())
        .scope(MemoryScope::new("llm.gateway", "bulk").unwrap())
        .store(store.clone())
        .clock(support::fixed_clock(1_800_000_000))
        .audit_sink(Arc::new(InsertAfterCommit(std::sync::Mutex::new(Some(
            store,
        )))))
        .build()
        .unwrap();
    let body = "Large handbook shared filler block for chunked logical replace. ".repeat(2750);
    assert!(
        body.len() * 7
            > rt.runtime_budget()
                .evidence_document_budget
                .max_total_bytes_per_transaction
    );
    let parts = (1..=7)
        .map(|i| *part(&format!("part-{i}"), i, 7, &body))
        .collect();
    let result = rt
        .replace_logical_evidence_document(replace(parts))
        .unwrap();
    assert!(!result.accepted && !result.single_transaction_atomic);
    assert_eq!(
        result.failure_stage.as_deref(),
        Some("evidence_document_ownership")
    );
    assert_eq!(result.transactions_committed, 1);
    assert!(result.created > 0 && result.created < 7);
    let after = rt
        .list_evidence_documents(MemoryEvidenceDocumentListRequest {
            memory_space_id: rt.memory_space_id().to_owned(),
            scope: None,
            collection_id: None,
            logical_document_id: Some("manual".into()),
            include_expired: true,
            cursor: None,
            limit: 20,
        })
        .unwrap();
    assert_eq!(after.total_matched, result.created + 1);
    assert!(after
        .documents
        .iter()
        .any(|doc| doc.document_id == "concurrent"));
}
