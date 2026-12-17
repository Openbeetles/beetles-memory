use super::*;

const POLICY: MemorySpacePrivateMaterialPolicy = MemorySpacePrivateMaterialPolicy::ExcludePrivate;

pub(super) fn save_evidence(runtime: &MemoryRuntime, n: usize, body: &str) {
    let _ = runtime.refresh_runtime_resource_snapshot();
    let id = format!("public-source-{n:03}");
    let locator = format!("fixture://public-archive/{id}");
    let group = bm_core::memory::canonical_recall_evidence_group(&locator);
    let chunks = vec![GovernedEvidenceDocumentChunk {
        identity: "opening".into(),
        ordinal: 0,
        body: "registered evidence".into(),
    }];
    let draft = GovernedEvidenceDocumentDraft {
        memory_space_id: runtime.memory_space_id().into(),
        mounted_subject_id: runtime.subject_id().into(),
        document_id: id,
        scope: Default::default(),
        collection_id: None,
        logical_document_id: None,
        part_index: None,
        part_count: None,
        valid_from: None,
        valid_until: None,
        source_kind: GovernedEvidenceDocumentSourceKind::StructuredMaterial,
        source_locator: locator.clone(),
        canonical_evidence_group: group.clone(),
        evidence_family_group: None,
        source_revision: 1,
        body: body.into(),
        content_digest: governed_evidence_document_content_digest(
            &locator, &group, None, body, &chunks,
        ),
        chunks,
        authority: MemoryEvidenceAuthority::WorldObservation,
        privacy: MemoryPrivacyClass::SharedWithSubject,
        observed_at: 1_799_999_900 + n as u64,
    };
    let result = runtime
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: Box::new(draft),
            }],
        })
        .unwrap_or_else(|e| panic!("evidence {n}: {e:?}"));
    assert!(
        result.accepted && result.changed == 1,
        "evidence {n}: {result:?}"
    );
}

pub(super) fn body(n: usize) -> String {
    format!(
        "registered evidence number {n}. {}",
        "science record. ".repeat(12_288)
    )
}

pub(super) fn save_fact(runtime: &MemoryRuntime, n: usize, text: &str) -> String {
    let _ = runtime.refresh_runtime_resource_snapshot();
    let draft = LongTermMemoryDraft {
        kind: LongTermMemoryKind::Fact,
        topic: format!("public_archive_fact_{n:03}"),
        content: text.into(),
        keywords: vec!["geology".into()],
        privacy: MemoryPrivacyClass::SharedWithSubject,
        source_chat_id: None,
        source_type: None,
        source_scope: None,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::UserAsserted),
        confidence: None,
        freshness: None,
        stale_hint: None,
        supporting_citations: Vec::new(),
        canonical_entities: Vec::new(),
        evidence_count: None,
        observed_at: None,
        source_revision: None,
        governed_evidence_refs: Vec::new(),
    };
    let id = draft.stable_id().unwrap();
    let report = runtime
        .write(MemoryWriteRequest::LongTermExtraction {
            extraction: ParsedLongTermMemoryExtraction {
                upserts: vec![draft],
                deletes: Vec::new(),
                skill_writes: Vec::new(),
            },
        })
        .unwrap();
    assert!(report.accepted && report.changed == 1);
    id
}

#[test]
fn public_document_stream_round_trips_more_than_eight_mib_without_private_sources() {
    let f = Fixture::create();
    let runtime = open(&f.db(), Some(CONVERSATION));
    commit(&runtime, 1, RAW);
    let independent = other_subject(&f.db());
    for n in 0..64 {
        save_fact(
            &independent,
            n,
            &format!("Accepted public geological archive observation from sample number {n}."),
        );
    }
    let count = 39;
    for n in 0..count {
        save_evidence(&runtime, n, &body(n));
    }
    let public_json = |db: &Path| -> i64 {
        read_only(db).query_row("SELECT COALESCE(sum(octet_length(value_json)),0) FROM bm_kv WHERE namespace IN ('governed_evidence_documents','governed_evidence_source_refs','governed_evidence_source_claim_manifests','long_term_version_materials','long_term_head_manifests','long_term_version_scope_manifests') OR namespace GLOB 'memory_graph_*' OR namespace GLOB 'memory_facet_*'",[],|r|r.get(0)).unwrap()
    };
    let bytes = public_json(&f.db());
    eprintln!("selected source scope public JSON {bytes}");
    let archive = f.root.join("public.bm");
    let mut req = request(&runtime);
    req.private_material_policy = POLICY;
    let report = runtime
        .export_memory_space_stream(req, &archive, |_| ControlFlow::Continue(()))
        .unwrap();
    assert!(fs::metadata(&archive).unwrap().len() > 8 * MIB);
    assert!(report.events > 0);
    let target = f.root.join("restored.sqlite");
    assert_eq!(
        report,
        runtime
            .restore_memory_space_stream_to_new_sqlite(
                scope(&runtime),
                POLICY,
                &archive,
                &target,
                |_| ControlFlow::Continue(())
            )
            .unwrap()
    );
    let transferred = public_json(&target);
    assert!(
        transferred > 8 * 1024 * 1024,
        "disclosed document bytes {transferred}"
    );
    let restored = open(&target, Some(CONVERSATION));
    let mounted = open(&f.root.join("existing.sqlite"), Some(CONVERSATION));
    commit(&mounted, 1, FOREIGN);
    assert_eq!(
        report,
        mounted
            .import_memory_space_stream(scope(&mounted), POLICY, &archive, |_| {
                ControlFlow::Continue(())
            })
            .unwrap()
    );
    assert_eq!(replay(&mounted), [FOREIGN]);
    assert!(replay(&restored).is_empty());
    for target in [&restored, &mounted] {
        for n in 0..count {
            let documents = target
                .read_governed_evidence_documents(MemoryEvidenceDocumentReadRequest {
                    memory_space_id: target.memory_space_id().into(),
                    document_ids: vec![format!("public-source-{n:03}")],
                })
                .unwrap()
                .documents;
            assert_eq!(documents.len(), 1);
            assert_eq!(documents[0].body, body(n));
        }
    }
    eprintln!(
        "{count} evidence documents, selected source JSON {bytes} B, restored JSON {transferred} B, archive bytes {}",
        fs::metadata(archive).unwrap().len()
    );
}

#[test]
fn shared_program_stream_keeps_both_policies_scoped_to_events() {
    let f = Fixture::create();
    let runtime = open(&f.db(), Some(CONVERSATION));
    commit(&runtime, 1, RAW);
    let shared = MemoryArchiveScope::shared_program(runtime.memory_space_id()).unwrap();
    for policy in [POLICY, PRIVATE] {
        let out = f.root.join(format!("shared-{policy:?}.bm"));
        let target = f.root.join(format!("shared-{policy:?}.db"));
        let req = MemorySpaceExportRequest {
            scope: shared.clone(),
            private_material_policy: policy,
        };
        let whole = runtime.export_memory_space(req.clone()).unwrap().archive;
        let envelope: Value = serde_json::from_slice(&whole.to_verified_bytes().unwrap()).unwrap();
        assert!(envelope["snapshot"]["json_docs"]
            .as_array()
            .unwrap()
            .is_empty());
        let expected = runtime
            .export_memory_space_stream(req, &out, |_| ControlFlow::Continue(()))
            .unwrap();
        assert_eq!(expected.events as usize, event_ids(&envelope).len());
        assert_eq!(
            expected,
            runtime
                .restore_memory_space_stream_to_new_sqlite(
                    shared.clone(),
                    policy,
                    &out,
                    &target,
                    |_| ControlFlow::Continue(())
                )
                .unwrap()
        );
        assert_eq!(
            expected,
            runtime
                .import_memory_space_stream(
                    shared.clone(),
                    policy,
                    &out,
                    |_| ControlFlow::Continue(())
                )
                .unwrap()
        );
        assert_eq!(replay(&runtime), [RAW]);
        assert!(replay(&open(&target, Some(CONVERSATION))).is_empty());
    }
}

#[test]
fn public_archive_preserves_hidden_members_of_a_mixed_mounted_version_root() {
    let fixture = Fixture::create();
    let runtime = open(&fixture.db(), Some(CONVERSATION));
    let hidden = "Original source behind the private geology revision.";
    let visible = "Approved geological evidence at the archive boundary.";
    let hidden_id = save_fact(&runtime, 1, hidden);
    save_fact(&runtime, 2, visible);
    let change = runtime
        .mutate_long_term_memory(MemoryLongTermMutationRequest {
            operation: MemoryLongTermMutation::ChangePrivacy {
                target: MemoryLongTermTarget::RecordId(hidden_id.clone()),
                privacy: MemoryPrivacyClass::SoulPrivate,
            },
            reason: "scope test change privacy".into(),
            dry_run: false,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();
    assert!(change.accepted);

    let root = |path: &Path| -> String {
        read_only(path)
            .query_row(
                "SELECT value_json FROM bm_kv WHERE namespace='long_term_version_scope_manifests'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    };
    let hidden_materials = |path: &Path| {
        let db = read_only(path);
        let mut stmt=db.prepare("SELECT value_json FROM bm_kv WHERE namespace='long_term_version_materials' AND value_json->>'$.owner_ref.owner_id'=?1 ORDER BY key").unwrap();
        let rows = stmt
            .query_map([&hidden_id], |row| row.get::<_, String>(0))
            .unwrap();
        rows.collect::<rusqlite::Result<Vec<_>>>().unwrap()
    };
    let original_materials = hidden_materials(&fixture.db());
    assert!(original_materials
        .iter()
        .any(|material| material.contains(hidden)));
    let before = root(&fixture.db());
    let scoped_events = || {
        let db = read_only(&fixture.db());
        let mut query=db.prepare("SELECT event_id,event_json FROM bm_event_log WHERE event_json->>'$.scope.memory_space_id'=?1 AND event_json->>'$.scope.subject_id'=?2 ORDER BY event_id").unwrap();
        let rows = query
            .query_map([runtime.memory_space_id(), runtime.subject_id()], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .unwrap();
        rows.collect::<rusqlite::Result<std::collections::BTreeMap<_, _>>>()
            .unwrap()
    };
    let old_events = scoped_events();
    let mut selected = request(&runtime);
    selected.private_material_policy = POLICY;
    let path = fixture.root.join("mixed.bm");
    let report = runtime
        .export_memory_space_stream(selected, &path, |_| ControlFlow::Continue(()))
        .unwrap();
    let wire = fs::read(&path).unwrap();
    assert!(wire.windows(visible.len()).any(|w| w == visible.as_bytes()));
    assert!(!wire.windows(hidden.len()).any(|w| w == hidden.as_bytes()));
    let target = fixture.root.join("mixed.sqlite");
    assert_eq!(
        runtime
            .restore_memory_space_stream_to_new_sqlite(
                scope(&runtime),
                POLICY,
                &path,
                &target,
                |_| ControlFlow::Continue(())
            )
            .unwrap(),
        report
    );
    assert_ne!(root(&target), before);
    let public = whole_with_policy(&runtime, POLICY);
    let projected = open(&target, Some(CONVERSATION));
    let reopened = whole_with_policy(&projected, POLICY);
    assert_eq!(public["root"], reopened["root"]);
    assert_eq!(public["snapshot"]["events"], reopened["snapshot"]["events"]);
    let by_address = |envelope: &Value| {
        envelope["snapshot"]["json_docs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    (
                        row["namespace"].as_str().unwrap().to_owned(),
                        row["key"].as_str().unwrap().to_owned(),
                    ),
                    row["value"].clone(),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    assert_eq!(by_address(&public), by_address(&reopened));
    assert_eq!(
        runtime
            .import_memory_space_stream(scope(&runtime), POLICY, &path, |_| ControlFlow::Continue(
                ()
            ))
            .unwrap(),
        report
    );
    assert_eq!(before, root(&fixture.db()));
    let visible_events = event_ids(&public);
    let hidden_events = old_events
        .into_iter()
        .filter(|(id, _)| !visible_events.contains(id))
        .collect::<Vec<_>>();
    assert!(!hidden_events.is_empty());
    let live = scoped_events();
    for (id, json) in hidden_events {
        assert_eq!(live.get(&id), Some(&json), "retained event {id}");
    }

    assert!(hidden_materials(&target).is_empty());
    assert_eq!(hidden_materials(&fixture.db()), original_materials);
    let detail = runtime
        .get_long_term_memory(MemoryLongTermDetailRequest {
            target: MemoryLongTermTarget::RecordId(hidden_id),
            view: MemoryLongTermControlView::Operator,
        })
        .unwrap();
    assert!(
        detail.record.is_none(),
        "the operator view respects the active SoulPrivate revision"
    );
}
