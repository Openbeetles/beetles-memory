//! One synthetic device observation through the public document and cognition APIs.
#[path = "evidence/incarnation.rs"]
mod incarnation;
#[path = "evidence/retired.rs"]
mod retired;

use super::*;
use bm_core::memory::canonical_recall_evidence_group;
use bm_sdk::{
    governed_evidence_document_content_digest, EvidenceDocumentScope,
    GovernedEvidenceDocumentChunk, GovernedEvidenceDocumentDraft,
    GovernedEvidenceDocumentSourceKind, MemoryEvidenceAuthority,
    MemoryEvidenceDocumentMutation as Mutation, MemoryEvidenceDocumentReadRequest,
    MemoryEvidenceDocumentView, MemoryPrivacyClass, MemoryWriteRequest, SubjectToolResult,
    SubjectToolResultKind,
};

const DOC: &str = "evidence:thermal-sample";
const SENSOR: &str = "opaque://test/thermal-probe";
const INITIAL: &str = "Check the temperature of the test enclosure";
const NEXT: u64 = DUE + 86_400;

fn upsert(rt: &MemoryRuntime, revision: u64, degrees: u32) -> MemoryEvidenceDocumentView {
    record(rt, revision, degrees, None)
}

fn observation(
    rt: &MemoryRuntime,
    revision: u64,
    degrees: u32,
    valid_until: Option<u64>,
) -> MemoryWriteRequest {
    sample(rt, DOC, revision, degrees, valid_until)
}

fn sample(
    rt: &MemoryRuntime,
    id: &str,
    revision: u64,
    degrees: u32,
    valid_until: Option<u64>,
) -> MemoryWriteRequest {
    let group = canonical_recall_evidence_group(&format!("observation:{id}"));
    let locator = format!("{SENSOR}/{id}");
    let body = format!("Thermal probe: {degrees} C");
    let chunks = vec![GovernedEvidenceDocumentChunk {
        identity: "reading".into(),
        ordinal: 0,
        body: body.clone(),
    }];
    let draft = GovernedEvidenceDocumentDraft {
        memory_space_id: rt.memory_space_id().into(),
        mounted_subject_id: rt.subject_id().into(),
        document_id: id.into(),
        scope: EvidenceDocumentScope::SubjectPrivate,
        collection_id: None,
        logical_document_id: None,
        part_index: None,
        part_count: None,
        valid_from: None,
        valid_until,
        source_kind: GovernedEvidenceDocumentSourceKind::StructuredMaterial,
        source_locator: locator.clone(),
        content_digest: governed_evidence_document_content_digest(
            &locator, &group, None, &body, &chunks,
        ),
        canonical_evidence_group: group,
        evidence_family_group: None,
        source_revision: revision,
        body,
        chunks,
        authority: MemoryEvidenceAuthority::WorldObservation,
        privacy: MemoryPrivacyClass::SharedWithSubject,
        observed_at: DUE,
    };
    MemoryWriteRequest::GovernedEvidenceDocuments {
        mutations: vec![Mutation::Upsert {
            draft: Box::new(draft),
        }],
    }
}

fn record(
    rt: &MemoryRuntime,
    revision: u64,
    degrees: u32,
    valid_until: Option<u64>,
) -> MemoryEvidenceDocumentView {
    record_sample(rt, DOC, revision, degrees, valid_until)
}

fn record_sample(
    rt: &MemoryRuntime,
    id: &str,
    revision: u64,
    degrees: u32,
    valid_until: Option<u64>,
) -> MemoryEvidenceDocumentView {
    let report = rt
        .write(sample(rt, id, revision, degrees, valid_until))
        .unwrap();
    assert!(report.accepted);
    let read = rt
        .read_governed_evidence_documents(MemoryEvidenceDocumentReadRequest {
            memory_space_id: rt.memory_space_id().into(),
            document_ids: vec![id.into()],
        })
        .unwrap();
    assert!(read.store_snapshot_consistent);
    let [view]: [_; 1] = read.documents.try_into().unwrap();
    assert_eq!(view.body, format!("Thermal probe: {degrees} C"));
    assert_eq!(view.source_revision, revision);
    assert_eq!(view.mounted_subject_id, rt.subject_id());
    view
}

fn delete(rt: &MemoryRuntime, revision: u64) {
    let owner = rt
        .read_governed_evidence_documents(MemoryEvidenceDocumentReadRequest {
            memory_space_id: rt.memory_space_id().into(),
            document_ids: vec![DOC.into()],
        })
        .unwrap()
        .documents
        .remove(0)
        .owner_ref;
    let report = rt
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![Mutation::Delete {
                owner: bm_sdk::GovernedOwnerRevisionRef::try_new(owner, revision).unwrap(),
                scope: EvidenceDocumentScope::SubjectPrivate,
            }],
        })
        .unwrap();
    assert_eq!(report.evidence_documents.unwrap().deleted, 1);
}

// The trusted driver uses the public SDK view to identify exactly which
// observation the tool consulted. It cannot supply alternate model text.
struct ReadDocument {
    view: MemoryEvidenceDocumentView,
    attempted: AtomicUsize,
    reads: usize,
    replay: Option<Mutex<Option<bm_sdk::VerifiedSubjectEvidence>>>,
    before_result: Hook,
    after_result: Hook,
    after_answer: Hook,
    revision: Mutex<Option<[u8; 32]>>,
}

impl ReadDocument {
    fn new(view: MemoryEvidenceDocumentView) -> Arc<Self> {
        Arc::new(Self {
            view,
            attempted: AtomicUsize::new(0),
            reads: 1,
            replay: None,
            before_result: Mutex::default(),
            after_result: Mutex::default(),
            after_answer: Mutex::default(),
            revision: Mutex::default(),
        })
    }
}

impl SubjectCognition for ReadDocument {
    fn authorize(&self, scope: &SubjectCognitionScope<'_>, boundary: Boundary<'_>) -> Result<()> {
        assert_eq!(scope.subject.subject_id, scope.mount.mounted_subject_id);
        assert_eq!(scope.attention_revision_id, *self.revision.lock().unwrap());
        match boundary {
            Boundary::Tool { spec, call, .. } => {
                assert_eq!(spec.name, "read_thermal_probe");
                assert_eq!(call.name, spec.name);
                assert_eq!(call.input, "{}");
            }
            Boundary::Result { output, kind, .. } => {
                let SubjectToolResultKind::Evidence(source) = kind else {
                    panic!("the observation must retain its exact evidence dependency");
                };
                assert_eq!(source.memory_space_id, scope.mount.memory_space_id);
                assert_eq!(source.mounted_subject_id, scope.subject.owner_component());
                assert_eq!(source.owner_incarnation, scope.subject.incarnation);
                assert_eq!(source.owner_ref, self.view.owner_ref);
                assert_eq!(source.source_revision, self.view.source_revision);
                assert_eq!(source.owner_revision, self.view.owner_revision);
                assert_eq!(source.content_digest, self.view.content_digest);
                assert_eq!(source.observed_at, self.view.observed_at);
                assert_eq!(output, self.view.body);
            }
            Boundary::Model { .. } | Boundary::Finish { .. } => {}
            Boundary::Network { .. } => panic!("no external inference in this fixture"),
        }
        Ok(())
    }

    fn run(&self, turn: &mut SubjectCognitionTurn<'_>) -> Result<()> {
        *self.revision.lock().unwrap() = turn.scope().attention_revision_id;
        let probe = ToolSpec {
            name: "read_thermal_probe".into(),
            description: "Read the thermal probe".into(),
            parameters_json: r#"{"type":"object","additionalProperties":false}"#.into(),
        };
        for _ in 0..self.reads {
            assert_eq!(turn.chat(std::slice::from_ref(&probe))?, Step::Tool);
            turn.with_tool(|call, guard| {
                assert_eq!(call.name, "read_thermal_probe");
                guard.check()?;
                self.attempted.fetch_add(1, Ordering::SeqCst);
                if let Some(slot) = &self.replay {
                    if let Some(prior) = slot.lock().unwrap().take() {
                        return Ok(SubjectToolResult::Evidence(prior));
                    }
                }
                let doc = &self.view;
                let evidence = guard.evidence_document(
                    &doc.document_id,
                    doc.owner_revision,
                    doc.source_revision,
                    &doc.content_digest,
                )?;
                if let Some(slot) = &self.replay {
                    *slot.lock().unwrap() = Some(evidence);
                    return Err(Error::conflict("test", "stopped before delivery"));
                }
                fire(&self.before_result);
                Ok(SubjectToolResult::Evidence(evidence))
            })?;
            fire(&self.after_result);
        }
        assert_eq!(turn.chat(&[])?, Step::Finished);
        fire(&self.after_answer);
        Ok(())
    }
}

#[derive(Default)]
struct Reader {
    answer: Option<&'static str>,
    inputs: Mutex<Vec<String>>,
}

impl LlmClient for Reader {
    fn chat(
        &self,
        _: &mut dyn LlmHttpClient,
        system: &str,
        history: &[Message],
        tools: Option<&[ToolSpec]>,
        _: ToolChoicePolicy,
    ) -> Result<LlmResponse> {
        let focus = system
            .lines()
            .find_map(|l| l.strip_prefix("Private focus: "))
            .map(|v| serde_json::from_str::<String>(v).unwrap())
            .unwrap_or_default();
        self.inputs.lock().unwrap().push(focus);
        let content = if let Some(tools) = tools {
            return Ok(LlmResponse {
                content: String::new(),
                stop_reason: StopReason::ToolUse,
                tool_calls: Some(vec![ToolCall {
                    id: format!("sample-{}", history.len() / 2),
                    name: tools[0].name.clone(),
                    input: "{}".into(),
                }]),
            });
        } else if let Some(result) = history.last() {
            assert_eq!(result.role, "tool");
            let value: serde_json::Value = serde_json::from_str(&result.content).unwrap();
            assert_eq!(value["id"], format!("sample-{}", history.len() / 2 - 1));
            let reading = value["result"].as_str().unwrap();
            match self.answer {
                Some(decision) => decision.to_string(),
                None => serde_json::json!({"review":{"action":"revisit","focus":format!("Recheck {reading}"),"after_secs":86400}}).to_string(),
            }
        } else {
            assert!(history.is_empty());
            self.answer.unwrap_or("{}").into()
        };
        Ok(LlmResponse {
            content,
            stop_reason: StopReason::EndTurn,
            tool_calls: None,
        })
    }
}

fn build(
    f: &Fixture,
    now: u64,
    reader: Arc<Reader>,
    driver: Option<Arc<ReadDocument>>,
) -> bm_sdk::MemoryRuntimeBuilder {
    let mut builder = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("idle-agent", "idle-owner").unwrap())
        .scope(MemoryScope::new("local", "idle-contract").unwrap())
        .store(f.store())
        .clock(support::fixed_clock(now))
        .llm(reader)
        .subject_model_transport(|| Ok(Box::new(support::StaticHttpClient)))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary());
    if let Some(driver) = driver {
        builder = builder.subject_cognition(driver);
    }
    builder
}

fn reconsider(f: &Fixture) -> Vec<String> {
    let reader = Arc::new(Reader::default());
    let rt = build(f, NEXT, reader.clone(), None).build().unwrap();
    match rt.subject_attention_opportunity() {
        Ok(Some(op)) if op.next_review_at().is_some() => {
            assert_eq!(op.next_review_at(), Some(NEXT));
            rt.run_subject_attention_turn(op, PressureLevel::Normal)
                .unwrap();
        }
        Ok(_) | Err(Error::Conflict { .. }) => {}
        Err(e) => panic!("unexpected error reopening subject: {e}"),
    }
    let seen = reader.inputs.lock().unwrap().clone();
    seen
}

#[test]
fn document_dependency_survives_restart_until_withdrawal_or_revision() {
    for (degrees, change) in [(82, None), (53, None), (82, Some(true)), (82, Some(false))] {
        let f = seed(Some(INITIAL));
        let view = upsert(&f.mount(DUE), 1, degrees);
        let owner_revision = view.owner_revision;
        let driver = ReadDocument::new(view);
        let reader = Arc::new(Reader::default());
        let rt = build(&f, DUE, reader.clone(), Some(driver.clone()))
            .build()
            .unwrap();
        run(&rt).unwrap();
        assert!(driver.revision.lock().unwrap().is_some());
        assert_eq!(*reader.inputs.lock().unwrap(), [INITIAL, INITIAL]);
        drop(rt);
        match change {
            None => {
                // Same evidence replay is a no-op. It must not invalidate the decision.
                let replay = upsert(&f.mount(DUE + 2), 1, degrees);
                assert_eq!(replay.owner_revision, owner_revision);
                assert_eq!(
                    reconsider(&f),
                    [format!("Recheck Thermal probe: {degrees} C")]
                );
                continue;
            }
            Some(false) => delete(&f.mount(DUE + 2), owner_revision),
            Some(true) => {
                let revised = upsert(&f.mount(DUE + 2), 2, 34);
                assert!(revised.owner_revision > owner_revision);
            }
        }
        assert!(
            reconsider(&f).is_empty(),
            "obsolete reading reached the next model"
        );
    }
}

#[test]
fn evidence_admission_rejects_late_versions_wrong_digest_wrong_subject_and_expiring_input() {
    let f = seed(Some(INITIAL));
    let old = upsert(&f.mount(DUE), 1, 82);
    let current = upsert(&f.mount(DUE), 2, 34);
    let rt = f.mount(DUE);
    let stale = rt.write(observation(&rt, 1, 82, None));
    assert!(!stale.is_ok_and(|r| r.accepted));
    assert_eq!(upsert(&rt, 2, 34).owner_revision, current.owner_revision);
    drop(rt);
    let mut wrong_owner = current.clone();
    wrong_owner.owner_revision = old.owner_revision;
    let mut wrong_source = current.clone();
    wrong_source.source_revision = old.source_revision;
    let mut wrong_digest = current.clone();
    wrong_digest.content_digest = old.content_digest.clone();
    for invalid in [old, wrong_owner, wrong_source, wrong_digest] {
        rejected(&f, invalid, false);
    }
    let f = seed(Some(INITIAL));
    let sibling = upsert(&f.scoped(DUE, "idle-contract", "sibling"), 1, 82);
    assert_eq!(sibling.mounted_subject_id, "sibling");
    rejected(&f, sibling, false);
    let f = seed(Some(INITIAL));
    let limited = record(&f.mount(DUE), 1, 82, Some(DUE + 60));
    rejected(&f, limited.clone(), false);
    rejected_at(&f, limited, false, DUE + 60);
    let f = seed(Some(INITIAL));
    let view = upsert(&f.mount(DUE), 1, 82);
    rejected(&f, view, true);
}

fn rejected(f: &Fixture, view: MemoryEvidenceDocumentView, explicit_relationship: bool) {
    rejected_at(f, view, explicit_relationship, DUE)
}

fn rejected_at(
    f: &Fixture,
    view: MemoryEvidenceDocumentView,
    explicit_relationship: bool,
    now: u64,
) {
    let reader = Arc::new(Reader::default());
    let driver = ReadDocument::new(view);
    let mut builder = build(f, now, reader.clone(), Some(driver.clone()));
    if explicit_relationship {
        let relationship = bm_core::memory::RelationshipScope {
            relationship_id: "relationship:unrelated".into(),
            channel: "local".into(),
            conversation_id: Some("idle-contract".into()),
        };
        builder = builder.scoped_runtime(
            bm_sdk::SubjectScopedRuntime::single_agent_default(
                "idle-owner",
                "idle-agent",
                Some(relationship),
            )
            .unwrap(),
        );
    }
    let runtime = builder.build().unwrap();
    assert!(run(&runtime).is_err());
    assert_eq!(driver.attempted.load(Ordering::SeqCst), 1);
    assert_eq!(reader.inputs.lock().unwrap().len(), 1);
}

#[test]
fn withdrawing_a_reading_in_flight_blocks_subsequent_model_use_or_commit() {
    for point in 0..3 {
        let f = seed(Some(INITIAL));
        let view = upsert(&f.mount(DUE), 1, 82);
        let owner_revision = view.owner_revision;
        let driver = ReadDocument::new(view);
        let reader = Arc::new(Reader::default());
        let runtime = build(&f, DUE, reader.clone(), Some(driver.clone()))
            .build()
            .unwrap();
        let other = f.mount(DUE);
        let hook = match point {
            0 => &driver.before_result,
            1 => &driver.after_result,
            _ => &driver.after_answer,
        };
        *hook.lock().unwrap() = Some(Box::new(move || delete(&other, owner_revision)));
        assert!(run(&runtime).is_err(), "point {point}");
        assert!(hook.lock().unwrap().is_none());
        assert_eq!(
            reader.inputs.lock().unwrap().len(),
            if point == 2 { 2 } else { 1 }
        );
        drop(runtime);
        let reopened = build(&f, DUE, reader, None).build().unwrap();
        assert_eq!(
            reopened
                .subject_attention_opportunity()
                .unwrap()
                .unwrap()
                .next_review_at(),
            Some(DUE)
        );
    }
}

fn assert_tombstoned(rt: &MemoryRuntime) {
    use bm_core::memory::GovernedSourceLifecycleError;
    let error = rt
        .write(observation(rt, 1, 82, None))
        .expect_err("same identity must remain withdrawn");
    let Error::Other { source, .. } = error else {
        panic!("expected typed source lifecycle rejection, got {error:?}");
    };
    assert_eq!(
        source.downcast_ref::<GovernedSourceLifecycleError>(),
        Some(&GovernedSourceLifecycleError::DeletedIdentityCannotBeRecreated)
    );
}

#[test]
fn delete_and_recreate_cannot_revalidate_an_in_flight_observation() {
    let f = seed(Some(INITIAL));
    let view = upsert(&f.mount(DUE), 1, 82);
    let revision = view.owner_revision;
    let driver = ReadDocument::new(view);
    let reader = Arc::new(Reader::default());
    let rt = build(&f, DUE, reader.clone(), Some(driver.clone()))
        .build()
        .unwrap();
    let other = f.mount(DUE);
    *driver.before_result.lock().unwrap() = Some(Box::new(move || {
        delete(&other, revision);
        assert_tombstoned(&other);
    }));
    assert!(run(&rt).is_err());
    assert!(driver.before_result.lock().unwrap().is_none());
    assert_eq!(*reader.inputs.lock().unwrap(), [INITIAL]);
    drop(rt);
    let reopened = f.mount(NEXT);
    assert_tombstoned(&reopened);
}

#[test]
fn credentials_do_not_transfer_even_between_identical_tool_invocations() {
    let f = seed(Some(INITIAL));
    let mut driver = ReadDocument::new(upsert(&f.mount(DUE), 1, 82));
    Arc::get_mut(&mut driver).unwrap().replay = Some(Mutex::default());
    let reader = Arc::new(Reader::default());
    let rt = build(&f, DUE, reader.clone(), Some(driver.clone()))
        .build()
        .unwrap();
    let slot = driver.replay.as_ref().unwrap();
    assert!(run(&rt).is_err());
    assert!(slot.lock().unwrap().is_some());
    assert!(run(&rt).is_err());
    assert!(slot.lock().unwrap().is_none());
    assert_eq!(driver.attempted.load(Ordering::SeqCst), 2);
    assert_eq!(*reader.inputs.lock().unwrap(), [INITIAL, INITIAL]);
    assert_eq!(
        rt.subject_attention_opportunity()
            .unwrap()
            .unwrap()
            .next_review_at(),
        Some(DUE)
    );
}

#[test]
fn two_fresh_reads_of_the_same_version_preserve_one_withdrawable_dependency() {
    let f = seed(Some(INITIAL));
    let mut driver = ReadDocument::new(upsert(&f.mount(DUE), 1, 82));
    Arc::get_mut(&mut driver).unwrap().reads = 2;
    let reader = Arc::new(Reader::default());
    let rt = build(&f, DUE, reader.clone(), Some(driver.clone()))
        .build()
        .unwrap();
    run(&rt).unwrap();
    assert_eq!(driver.attempted.load(Ordering::SeqCst), 2);
    assert_eq!(*reader.inputs.lock().unwrap(), [INITIAL; 3]);
    drop(rt);
    assert_eq!(reconsider(&f), ["Recheck Thermal probe: 82 C"]);
    delete(&f.mount(NEXT + 1), driver.view.owner_revision);
    assert!(f
        .mount(NEXT + 2)
        .subject_attention_opportunity()
        .unwrap()
        .is_none_or(|op| op.next_review_at().is_none()));
}

#[test]
fn saturation_stops_before_the_next_disclosure_and_preserves_release() {
    use bm_core::memory::SUBJECT_SOUL_MAX_SOURCE_LINEAGE as LIMIT;
    const RESCHEDULE: &str = r#"{"review":{"action":"reschedule","after_secs":3600}}"#;
    // Both signed seed turns count against the same bounded closure.
    const ROOM: usize = LIMIT - 2;
    let f = seed(Some(INITIAL));
    let mut earlier = None;
    let mut due = DUE;
    let mut expected = INITIAL.to_owned();
    let mut accepted = 0;
    let mut full = None;
    eprintln!(
        "profile {:?}, sqlite-store={}",
        support::host_test_profile(),
        cfg!(feature = "sqlite-store")
    );
    for i in 1..=LIMIT + 1 {
        let id = format!("{DOC}-{i}");
        let view = record_sample(&f.mount(due), &id, 1, i as u32, None);
        assert_eq!(view.owner_ref.owner_id, id);
        // Even a quiet continuation must preserve the newly consulted source.
        let (answer, delay) = match i {
            2 => (Some(RESCHEDULE), 3600),
            3 => {
                earlier = Some(view.clone());
                (Some("{}"), 900)
            }
            _ => (None, 86_400),
        };
        let mut driver = ReadDocument::new(view);
        // If the first result overflows, even a second request is forbidden.
        Arc::get_mut(&mut driver).unwrap().reads = if i > ROOM { 2 } else { 1 };
        let reader = Arc::new(Reader {
            answer,
            ..Default::default()
        });
        let rt = build(&f, due, reader.clone(), Some(driver.clone()))
            .build()
            .unwrap();
        let ticket = rt.subject_attention_opportunity().unwrap().unwrap();
        assert_eq!(ticket.next_review_at(), Some(due));
        let result = rt.run_subject_cognition_turn(ticket, PressureLevel::Normal);
        let inputs = reader.inputs.lock().unwrap();
        let calls = driver.attempted.load(Ordering::SeqCst);
        assert!(inputs.iter().all(|v| v == &expected));
        let revision = driver.revision.lock().unwrap().expect("existing attention");
        if let Err(error) = result {
            eprintln!("accepted {accepted}, rejected sample {i}, model calls {}, tool calls {calls}, error {error:?}", inputs.len());
            assert_eq!(accepted, ROOM, "unexpected failure at {i}: {error:?}");
            assert_eq!(inputs.len(), 1, "overflow at sample {i} reached the model");
            assert_eq!(calls, 1, "overflow at sample {i} reached another tool");
            assert_eq!(*full.get_or_insert(revision), revision);
        } else {
            assert!(full.is_none() && accepted < ROOM);
            assert_eq!(calls, driver.reads);
            assert_eq!(inputs.len(), calls + 1);
            accepted += 1;
            due += delay;
            if answer.is_none() {
                expected = format!("Recheck Thermal probe: {i} C");
            }
        }
    }
    assert_eq!(accepted, ROOM);
    // Re-reading an already admitted observation at capacity costs no new slot.
    let driver = ReadDocument::new(earlier.unwrap());
    let reader = Arc::new(Reader {
        answer: Some(RESCHEDULE),
        ..Default::default()
    });
    let rt = build(&f, due, reader.clone(), Some(driver.clone()))
        .build()
        .unwrap();
    run(&rt).unwrap();
    assert_eq!(*driver.revision.lock().unwrap(), full);
    assert_eq!(*reader.inputs.lock().unwrap(), [expected.as_str(); 2]);
    drop(rt);
    due += 3600;
    for (answer, delay) in [
        ("{}", Some(900)),
        (r#"{"review":{"action":"release"}}"#, None),
    ] {
        let reader = Arc::new(Reader {
            answer: Some(answer),
            ..Default::default()
        });
        let rt = build(&f, due, reader.clone(), None).build().unwrap();
        let ticket = rt.subject_attention_opportunity().unwrap().unwrap();
        assert_eq!(ticket.next_review_at(), Some(due));
        rt.run_subject_attention_turn(ticket, PressureLevel::Normal)
            .unwrap();
        assert_eq!(*reader.inputs.lock().unwrap(), [expected.as_str()]);
        drop(rt);
        assert_eq!(
            super::super::subject_turn::review_at(&f, due),
            delay.map(|d| due + d)
        );
        due += delay.unwrap_or_default();
    }
}

#[test]
fn external_content_with_world_authority_stays_out_of_private_cognition() {
    let f = seed(Some(INITIAL));
    let rt = f.mount(DUE);
    let mut request = observation(&rt, 1, 82, None);
    let MemoryWriteRequest::GovernedEvidenceDocuments { mutations } = &mut request else {
        unreachable!()
    };
    let [Mutation::Upsert { draft }] = mutations.as_mut_slice() else {
        unreachable!()
    };
    draft.source_kind = GovernedEvidenceDocumentSourceKind::ExternalContent;
    assert_eq!(draft.authority, MemoryEvidenceAuthority::WorldObservation);
    assert!(rt.write(request).unwrap().accepted);
    let report = rt
        .read_governed_evidence_documents(MemoryEvidenceDocumentReadRequest {
            memory_space_id: rt.memory_space_id().into(),
            document_ids: vec![DOC.into()],
        })
        .unwrap();
    let [view]: [_; 1] = report.documents.try_into().unwrap();
    assert_eq!(view.body, "Thermal probe: 82 C");
    drop(rt);
    let reader = Arc::new(Reader::default());
    let driver = ReadDocument::new(view);
    *driver.before_result.lock().unwrap() = Some(Box::new(|| {
        panic!("external text acquired a private observation credential")
    }));
    let rt = build(&f, DUE, reader.clone(), Some(driver.clone()))
        .build()
        .unwrap();
    assert!(run(&rt).is_err());
    assert_eq!(driver.attempted.load(Ordering::SeqCst), 1);
    assert_eq!(*reader.inputs.lock().unwrap(), [INITIAL]);
    drop(rt);
    assert_eq!(super::super::subject_turn::review_at(&f, DUE), Some(DUE));
}

#[cfg(feature = "deferred-source-proof")]
#[path = "evidence/deferred.rs"]
mod deferred;

#[test]
fn new_incarnation_reconsiders_only_its_own_private_reading() {
    let f = seed(Some("retired focus"));
    let old = upsert(&f.mount(DUE), 1, 33);
    super::super::standard_idle::future::recreate_and_seed(&f, INITIAL);
    let current = upsert(&f.mount(DUE), 1, 86);
    assert_ne!(old.owner_ref, current.owner_ref);
    let driver = ReadDocument::new(current);
    let reader = Arc::new(Reader::default());
    let runtime = build(&f, DUE, reader.clone(), Some(driver))
        .build()
        .unwrap();
    run(&runtime).unwrap();
    assert_eq!(*reader.inputs.lock().unwrap(), [INITIAL, INITIAL]);
    drop(runtime);
    assert_eq!(reconsider(&f), ["Recheck Thermal probe: 86 C"]);
}
