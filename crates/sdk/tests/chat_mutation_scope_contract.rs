#![cfg(feature = "nonproduction-replay-harness")]
mod support;
use bm_sdk::*;

fn draft(topic: &str) -> LongTermMemoryDraft {
    LongTermMemoryDraft {
        kind: LongTermMemoryKind::Preference,
        topic: topic.into(),
        content: "用户喜欢温水。".into(),
        keywords: vec!["water".into()],
        privacy: MemoryPrivacyClass::SharedWithSubject,
        source_chat_id: Some("original".into()),
        source_type: None,
        source_scope: Some(LongTermMemorySourceScope::Chat),
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::UserAsserted),
        confidence: None,
        freshness: None,
        stale_hint: None,
        supporting_citations: Vec::new(),
        canonical_entities: Vec::new(),
        evidence_count: None,
        observed_at: Some(1_800_000_000),
        source_revision: Some(1),
        governed_evidence_refs: Vec::new(),
    }
}

fn write(draft: LongTermMemoryDraft) -> MemoryWriteRequest {
    MemoryWriteRequest::LongTermExtraction {
        extraction: ParsedLongTermMemoryExtraction {
            upserts: vec![draft],
            deletes: Vec::new(),
            skill_writes: Vec::new(),
        },
    }
}

fn request(operation: MemoryLongTermMutation, dry_run: bool) -> MemoryLongTermMutationRequest {
    MemoryLongTermMutationRequest {
        operation,
        reason: "chat permission check".into(),
        dry_run,
        mode_input: Default::default(),
    }
}

#[test]
fn narrowing_to_chat_blocks_other_chat_controls_even_with_known_id() {
    let profile = support::host_test_profile();
    let store = support::empty_store_platform(profile);
    let mount = |chat| support::test_runtime_with_scope(store.clone(), profile, "local", chat);
    let a = mount("original");
    let b = mount("other");
    let mut before = draft("water");
    before.source_scope = Some(LongTermMemorySourceScope::User);
    let target = MemoryLongTermTarget::RecordId(before.stable_id().unwrap());
    assert_eq!(a.write(write(before.clone())).unwrap().changed, 1);
    let scope = MemoryLongTermMutation::ChangeScope {
        target: target.clone(),
        source_scope: LongTermMemorySourceScope::Chat,
        subject_visibility: before.subject_visibility.clone(),
    };
    for dry_run in [true, false] {
        let denied = b
            .mutate_long_term_memory(request(scope.clone(), dry_run))
            .unwrap_err();
        assert!(
            format!("{denied:?}").contains("chat_scope_mismatch"),
            "{denied:?}"
        );
    }
    assert_eq!(
        a.mutate_long_term_memory(request(scope.clone(), true))
            .unwrap()
            .affected_records
            .len(),
        1
    );
    assert!(
        a.mutate_long_term_memory(request(scope.clone(), false))
            .unwrap()
            .accepted
    );
    let mut replacement = draft("water");
    replacement.source_revision = Some(2);
    replacement.content = "用户喜欢冰水。".into();
    let delete = MemoryLongTermMutation::Delete {
        target: target.clone(),
    };
    for op in [
        MemoryLongTermMutation::Correct {
            target: target.clone(),
            replacement,
        },
        MemoryLongTermMutation::Supersede {
            target: target.clone(),
            replacement: draft("ice"),
        },
        MemoryLongTermMutation::MarkStale {
            target: target.clone(),
            stale_hint: LongTermMemoryStaleHint::ReviewBeforeUse,
        },
        scope,
        delete.clone(),
    ] {
        for dry_run in [true, false] {
            if let Ok(report) = b.mutate_long_term_memory(request(op.clone(), dry_run)) {
                assert!(
                    !report.accepted && report.affected_records.is_empty(),
                    "{report:?}"
                );
            }
        }
    }
    let extraction_delete = MemoryWriteRequest::LongTermExtraction {
        extraction: ParsedLongTermMemoryExtraction {
            upserts: Vec::new(),
            deletes: vec![LongTermMemorySlot {
                scope: None,
                kind: before.kind,
                topic: before.topic,
            }],
            skill_writes: Vec::new(),
        },
    };
    if let Ok(report) = b.write(extraction_delete) {
        assert_eq!(report.changed, 0);
    }
    // HostUi redacts the source chat. A correction must inherit the exact
    // source of the authorized predecessor without expanding its audience.
    let mut edited = draft("water");
    edited.source_chat_id = None;
    edited.source_revision = Some(2);
    edited.content = "用户喜欢凉水。".into();
    let correct = MemoryLongTermMutation::Correct {
        target: target.clone(),
        replacement: edited,
    };
    assert!(
        a.mutate_long_term_memory(request(correct, false))
            .unwrap()
            .accepted
    );
    assert!(b
        .mutate_long_term_memory(request(delete.clone(), true))
        .unwrap()
        .affected_records
        .is_empty());
    assert!(
        a.mutate_long_term_memory(request(delete, false))
            .unwrap()
            .accepted
    );
}

#[test]
fn chat_bound_creation_cannot_claim_another_chat() {
    let profile = support::host_test_profile();
    let store = support::empty_store_platform(profile);
    let b = support::test_runtime_with_scope(store.clone(), profile, "local", "other");
    let request = write(draft("water"));
    let denied = b.write(request.clone()).unwrap_err();
    assert!(
        format!("{denied:?}").contains("chat_scope_mismatch"),
        "{denied:?}"
    );
    let a = support::test_runtime_with_scope(store, profile, "local", "original");
    assert_eq!(a.write(request).unwrap().changed, 1);
}
