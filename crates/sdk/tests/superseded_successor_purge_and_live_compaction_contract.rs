#![cfg(all(
    feature = "sqlite-store",
    feature = "nonproduction-replay-harness",
    not(feature = "target-esp")
))]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::time::{SystemTime, UNIX_EPOCH};

use bm_core::memory::{
    long_term_version_head_key, long_term_version_material_key,
    long_term_version_scope_manifest_key, scoped_long_term_control_storage_key,
    GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef, GovernedOwnerRevisionRef,
    GovernedSourceLifecycleError, LongTermControlOperation, LongTermMemoryTombstone,
    QueryFacetInput, LONG_TERM_CONTROL_REVISION_NAMESPACE, LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
};
use bm_core::orchestrator::PressureLevel;
use bm_core::resource::{RuntimeResourceObservation, RuntimeResourceProbe};
use bm_core::skills::{AgentToolDescriptor, AgentToolRegistrySnapshot};
use bm_sdk::nonproduction_replay_harness::{
    export_memory_space, import_memory_space, LONG_TERM_HEAD_MANIFEST_NAMESPACE,
    LONG_TERM_VERSION_MATERIAL_NAMESPACE, LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
};
use bm_sdk::{
    default_agent_subject_id, CanonicalTurnDelta, ConversationScope, IngressKind,
    LongTermMemoryDraft, LongTermMemoryKind, LongTermMemoryProvenance, LongTermMemoryQuery,
    LongTermMemorySourceScope, LongTermMemoryStaleHint, MemoryArchiveScope, MemoryCandidateContent,
    MemoryCandidateSemanticDecision, MemoryCandidateSemanticJudgment, MemoryCandidateTarget,
    MemoryClock, MemoryEvidenceAuthority, MemoryIdentity, MemoryLongTermControlView,
    MemoryLongTermDetailRequest, MemoryLongTermListRequest, MemoryLongTermMutation,
    MemoryLongTermMutationRequest, MemoryLongTermTarget, MemoryPrivacyClass, MemoryRecallReport,
    MemoryRecallRequest, MemoryRecallTemporalOperation, MemoryRuntime, MemoryScope,
    MemorySemanticJudgmentSource, MemorySpaceExportRequest, MemorySpaceImportRequest,
    MemorySpacePrivateMaterialPolicy, MemoryStoreHandle, MemorySubjectVisibilityPolicy,
    MemoryTranscriptCommitRequest, MemoryTranscriptLifecycleRequest, MemoryTurnDeliveryStatus,
    MemoryTurnFinalizeRequest, MemoryTurnProtocol, MemoryTurnSource, MemoryWriteCandidate,
    MemoryWriteRequest, ParsedLongTermMemoryExtraction, PostTurnLearningInputV3,
    ProceduralLearningErrorKeyV1, ProceduralLearningSdkError, ProceduralProducerSourceAuthorityV1,
    RuntimeLifecycleModeInput, StoreBackendConfig, StoreMountMode, SubjectDescriptor,
    SubjectRegistry, TranscriptAssistantMessage, TranscriptInputMessage,
    TranscriptLifecycleTransition,
};

use support::host_test_profile;

struct SteppingClock(AtomicU64);

impl SteppingClock {
    fn new(start: u64) -> Self {
        Self(AtomicU64::new(start))
    }

    fn advance(&self, delta: u64) -> u64 {
        self.0.fetch_add(delta, Ordering::SeqCst) + delta
    }
}

impl MemoryClock for SteppingClock {
    fn now_secs(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct AdjustableStorageProbe {
    total_bytes: u64,
    available_bytes: AtomicU64,
}

impl RuntimeResourceProbe for AdjustableStorageProbe {
    fn probe(&self, now_secs: u64) -> bm_core::Result<RuntimeResourceObservation> {
        Ok(RuntimeResourceObservation {
            observed_at_unix_secs: now_secs,
            ttl_ms: 1,
            stale: false,
            pressure: PressureLevel::Normal,
            available_parallelism: Some(2),
            memory_total_bytes: Some(8 * 1024 * 1024 * 1024),
            memory_available_bytes: Some(4 * 1024 * 1024 * 1024),
            internal_heap_free_bytes: None,
            internal_heap_minimum_free_bytes: None,
            internal_heap_largest_block_bytes: None,
            psram_total_bytes: None,
            psram_free_bytes: None,
            psram_largest_block_bytes: None,
            storage_total_bytes: Some(self.total_bytes),
            storage_available_bytes: Some(self.available_bytes.load(Ordering::SeqCst)),
            unavailable_reason: None,
            unavailable_detail: None,
        })
    }

    fn samples_volatile_memory_during_probe(&self) -> bool {
        true
    }
}

fn temp_db_path(label: &str) -> (PathBuf, PathBuf) {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "bm-superseded-live-compact-{label}-{}-{n}-{ts}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp test dir");
    let db = dir.join("memory.sqlite3");
    (dir, db)
}

fn test_registry() -> SubjectRegistry {
    let mut reg =
        SubjectRegistry::single_agent_default("owner-contract", "agent-a").expect("registry");
    reg.upsert_subject(SubjectDescriptor::agent_persona(
        default_agent_subject_id("agent-b"),
        "Agent B",
    ))
    .expect("upsert agent-b");
    reg
}

fn build_runtime(
    store: MemoryStoreHandle,
    registry: SubjectRegistry,
    mounted_agent: &str,
    chat_id: &str,
    clock: Arc<SteppingClock>,
) -> MemoryRuntime {
    let tools = AgentToolRegistrySnapshot::compact(
        "contract-tools",
        "host",
        vec![AgentToolDescriptor::compact(
            "deploy.alpha",
            "Deploy alpha",
            "schema-deploy-v1",
        )],
        1_800_000_000,
    );
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new(mounted_agent, "owner-contract").expect("identity"))
        .scope(MemoryScope::new("chat", chat_id).expect("scope"))
        .store(store)
        .subject_registry(registry)
        .clock(clock)
        .agent_tool_registry(tools)
        .build()
        .expect("build runtime")
}

fn write_fact(
    runtime: &MemoryRuntime,
    _candidate_id: &str,
    topic: &str,
    text: &str,
    visibility: MemorySubjectVisibilityPolicy,
    privacy: MemoryPrivacyClass,
) -> String {
    let report = runtime
        .write(MemoryWriteRequest::LongTermExtraction {
            extraction: ParsedLongTermMemoryExtraction {
                upserts: vec![replacement_draft(
                    topic,
                    text,
                    LongTermMemorySourceScope::World,
                    None,
                    visibility,
                    privacy,
                )],
                deletes: Vec::new(),
                skill_writes: Vec::new(),
            },
        })
        .expect("write long-term fact");
    assert!(report.changed >= 1, "write must commit: {report:#?}");
    find_record_id_by_topic(runtime, topic)
}

fn find_record_id_by_topic(runtime: &MemoryRuntime, topic: &str) -> String {
    let listed = runtime
        .list_long_term_memory(MemoryLongTermListRequest {
            query: LongTermMemoryQuery {
                topic: Some(topic.to_string()),
                include_stale: true,
                limit: 32,
                ..Default::default()
            },
            cursor: None,
            limit: 32,
            view: MemoryLongTermControlView::Operator,
        })
        .expect("list records");
    listed
        .records
        .into_iter()
        .find(|item| item.record.topic == topic)
        .unwrap_or_else(|| panic!("topic {topic} not found"))
        .record
        .id
}

fn replacement_draft(
    topic: &str,
    text: &str,
    scope: LongTermMemorySourceScope,
    chat_id: Option<&str>,
    visibility: MemorySubjectVisibilityPolicy,
    privacy: MemoryPrivacyClass,
) -> LongTermMemoryDraft {
    LongTermMemoryDraft {
        kind: LongTermMemoryKind::Fact,
        topic: topic.to_string(),
        content: text.to_string(),
        keywords: vec![topic.to_string(), "deployment".to_string()],
        confidence: None,
        freshness: None,
        stale_hint: None,
        source_chat_id: chat_id.map(str::to_string),
        source_type: None,
        source_scope: Some(scope),
        subject_visibility: visibility,
        privacy,
        provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::UserAsserted),
        supporting_citations: Vec::new(),
        canonical_entities: Vec::new(),
        governed_evidence_refs: Vec::new(),
        source_revision: None,
        evidence_count: None,
        observed_at: None,
    }
}

fn mutate_ltm(runtime: &MemoryRuntime, operation: MemoryLongTermMutation, reason: &str) {
    let report = runtime
        .mutate_long_term_memory(MemoryLongTermMutationRequest {
            operation,
            reason: reason.to_string(),
            dry_run: false,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .expect("mutate long-term memory");
    assert!(report.accepted, "mutation must be accepted: {report:#?}");
}

fn recall_contains_text(report: &MemoryRecallReport, needle: &str) -> bool {
    report
        .working
        .long_term_memory_text
        .as_deref()
        .is_some_and(|text| text.contains(needle))
        || report
            .shared_facts
            .iter()
            .any(|hit| hit.text.contains(needle))
}

fn raw_db_contains_bytes(path: &Path, needle: &[u8]) -> bool {
    let bytes = fs::read(path).expect("read sqlite file bytes");
    bytes.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn n01_n02_n03_n10_superseded_successor_delete_preserves_closure_history_procedural_and_verify() {
    let (dir, db) = temp_db_path("n01-n02-n03-n10");
    let cfg = StoreBackendConfig::sqlite(db, host_test_profile()).expect("sqlite cfg");
    let store = MemoryStoreHandle::open(cfg.clone()).expect("open sqlite store");
    let clock = Arc::new(SteppingClock::new(1_800_000_000));
    let reg = test_registry();
    let rt = build_runtime(
        store.clone(),
        reg.clone(),
        "agent-a",
        "chat-1",
        clock.clone(),
    );

    // N-01: Write(A) -> Correct(A) -> Supersede(A -> B) -> Delete(B)
    let id_a = write_fact(
        &rt,
        "cand-a",
        "topic_alpha",
        "Initial region alpha deployment fact.",
        MemorySubjectVisibilityPolicy::AllSubjects,
        MemoryPrivacyClass::PublicRuntime,
    );
    // Register a procedural producer citing (A, 1) while A is active, to test N-10 after Supersede(A->B)+Delete(B).
    let governor = support::procedural::governor(&rt, store.clone());
    let mut n10_spec = support::procedural::runtime_observer_spec(&rt, "n10-ltm-source");
    n10_spec.claims.execution_facts = false;
    n10_spec.claims.usage_feedback = false;
    n10_spec.claims.method_declarations = true;
    n10_spec.source_authority = ProceduralProducerSourceAuthorityV1::GovernedSource {
        source_revision: GovernedOwnerRevisionRef::try_new(
            GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, id_a.clone()),
            1,
        )
        .unwrap(),
    };
    let n10_cap = support::procedural::register_and_issue(&governor, n10_spec, "reg-n10-source");
    let make_n10_req = |turn_id: &str| MemoryTurnFinalizeRequest {
        turn: CanonicalTurnDelta {
            turn_id: turn_id.into(),
            conversation: ConversationScope {
                channel: "chat".into(),
                chat_id: "chat-1".into(),
                conversation_id: Some("chat-1".into()),
            },
            subject: default_agent_subject_id("agent-a"),
            delivery_status: MemoryTurnDeliveryStatus::Delivered,
            source: MemoryTurnSource {
                ingress: IngressKind::User,
                channel: "chat".into(),
                provider: None,
                protocol: MemoryTurnProtocol::Native,
                endpoint: None,
                model_alias: None,
                model_resolved: None,
                request_id: Some(format!("req-{turn_id}")),
                client_conversation_hint: None,
            },
            actor: None,
            input_messages: vec![TranscriptInputMessage::user("n10 procedural turn")],
            assistant_messages: vec![TranscriptAssistantMessage::complete(
                TranscriptInputMessage::assistant("ok"),
            )],
            tool_observations: Vec::new(),
            external_content_used: false,
            candidate_ids: Vec::new(),
        },
        learning: PostTurnLearningInputV3::empty(),
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
    };
    rt.finalize_turn_with_procedural_evidence(&n10_cap, make_n10_req("turn-n10-active"))
        .expect("producer citing active (A, 1) succeeds before supersede");

    clock.advance(10);
    mutate_ltm(
        &rt,
        MemoryLongTermMutation::Correct {
            target: MemoryLongTermTarget::RecordId(id_a.clone()),
            replacement: replacement_draft(
                "topic_alpha",
                "Corrected region alpha deployment fact.",
                LongTermMemorySourceScope::World,
                None,
                MemorySubjectVisibilityPolicy::AllSubjects,
                MemoryPrivacyClass::PublicRuntime,
            ),
        },
        "correct A before supersede",
    );
    let as_of_a = clock.advance(5);
    clock.advance(10);
    mutate_ltm(
        &rt,
        MemoryLongTermMutation::Supersede {
            target: MemoryLongTermTarget::RecordId(id_a.clone()),
            replacement: replacement_draft(
                "topic_beta",
                "Replacement region beta deployment fact.",
                LongTermMemorySourceScope::World,
                None,
                MemorySubjectVisibilityPolicy::AllSubjects,
                MemoryPrivacyClass::PublicRuntime,
            ),
        },
        "supersede A with B",
    );
    let id_b = find_record_id_by_topic(&rt, "topic_beta");

    // N-02: Multi-revision successor B: Correct(B) -> MarkStale(B) -> Delete(B)
    clock.advance(10);
    mutate_ltm(
        &rt,
        MemoryLongTermMutation::Correct {
            target: MemoryLongTermTarget::RecordId(id_b.clone()),
            replacement: replacement_draft(
                "topic_beta",
                "Corrected beta v2.",
                LongTermMemorySourceScope::World,
                None,
                MemorySubjectVisibilityPolicy::AllSubjects,
                MemoryPrivacyClass::PublicRuntime,
            ),
        },
        "correct B to rev 2",
    );
    clock.advance(10);
    mutate_ltm(
        &rt,
        MemoryLongTermMutation::MarkStale {
            target: MemoryLongTermTarget::RecordId(id_b.clone()),
            stale_hint: LongTermMemoryStaleHint::VerifyAgainstCurrentState,
        },
        "mark B stale rev 3",
    );
    clock.advance(10);
    mutate_ltm(
        &rt,
        MemoryLongTermMutation::Delete {
            target: MemoryLongTermTarget::RecordId(id_b.clone()),
        },
        "delete multi-rev successor B",
    );

    // N-03: Multi-hop chain X -> Supersede -> Y -> Supersede -> Z -> Delete(Z)
    clock.advance(10);
    let id_x = write_fact(
        &rt,
        "cand-x",
        "topic_hop_x",
        "Hop X deployment baseline.",
        MemorySubjectVisibilityPolicy::AllSubjects,
        MemoryPrivacyClass::PublicRuntime,
    );
    let as_of_x = clock.advance(5);
    clock.advance(10);
    mutate_ltm(
        &rt,
        MemoryLongTermMutation::Supersede {
            target: MemoryLongTermTarget::RecordId(id_x.clone()),
            replacement: replacement_draft(
                "topic_hop_y",
                "Hop Y deployment replacement.",
                LongTermMemorySourceScope::World,
                None,
                MemorySubjectVisibilityPolicy::AllSubjects,
                MemoryPrivacyClass::PublicRuntime,
            ),
        },
        "supersede X -> Y",
    );
    let id_y = find_record_id_by_topic(&rt, "topic_hop_y");
    clock.advance(10);
    mutate_ltm(
        &rt,
        MemoryLongTermMutation::Supersede {
            target: MemoryLongTermTarget::RecordId(id_y.clone()),
            replacement: replacement_draft(
                "topic_hop_z",
                "Hop Z deployment final.",
                LongTermMemorySourceScope::World,
                None,
                MemorySubjectVisibilityPolicy::AllSubjects,
                MemoryPrivacyClass::PublicRuntime,
            ),
        },
        "supersede Y -> Z",
    );
    let id_z = find_record_id_by_topic(&rt, "topic_hop_z");
    clock.advance(10);
    mutate_ltm(
        &rt,
        MemoryLongTermMutation::Delete {
            target: MemoryLongTermTarget::RecordId(id_z),
        },
        "delete hop tail Z",
    );

    // Verify get_long_term_memory(A), list, multi-rev tombstone chain, multi-hop reads, historical recall.
    let detail_a = rt
        .get_long_term_memory(MemoryLongTermDetailRequest {
            target: MemoryLongTermTarget::RecordId(id_a.clone()),
            view: MemoryLongTermControlView::Operator,
        })
        .expect("get_long_term_memory(A) must succeed after Delete(B)");
    assert!(detail_a.record.is_none());
    assert!(detail_a
        .revisions
        .iter()
        .any(|r| r.operation == LongTermControlOperation::Correct));
    assert!(detail_a
        .revisions
        .iter()
        .any(|r| r.operation == LongTermControlOperation::Supersede));
    assert_eq!(
        detail_a.tombstone.as_ref().map(|t| t.operation),
        Some(LongTermControlOperation::Supersede)
    );
    let tomb_b = rt
        .get_long_term_memory(MemoryLongTermDetailRequest {
            target: MemoryLongTermTarget::RecordId(id_b),
            view: MemoryLongTermControlView::Operator,
        })
        .expect("get_long_term_memory(B)")
        .tombstone
        .expect("tombstone B");
    assert_eq!(tomb_b.last_owner_revision, 3);
    assert_eq!(tomb_b.purged_control_revision_ids.len(), 3);

    assert!(rt
        .get_long_term_memory(MemoryLongTermDetailRequest {
            target: MemoryLongTermTarget::RecordId(id_x),
            view: MemoryLongTermControlView::Operator,
        })
        .is_ok());
    assert!(rt
        .get_long_term_memory(MemoryLongTermDetailRequest {
            target: MemoryLongTermTarget::RecordId(id_y),
            view: MemoryLongTermControlView::Operator,
        })
        .is_ok());
    assert!(rt
        .list_long_term_memory(MemoryLongTermListRequest {
            query: LongTermMemoryQuery {
                include_stale: true,
                limit: 32,
                ..Default::default()
            },
            cursor: None,
            limit: 32,
            view: MemoryLongTermControlView::Operator,
        })
        .expect("list_long_term_memory must not crash")
        .records
        .is_empty());

    let hist_a = rt
        .recall(MemoryRecallRequest {
            temporal_operation: MemoryRecallTemporalOperation::HistoricalAsOf {
                as_of_time: as_of_a,
            },
            structured_query_facets: vec![QueryFacetInput::Keyword("topic_alpha".into())],
            query: "Corrected region alpha deployment fact".into(),
            limit: 8,
            tool_registry_refs: Vec::new(),
        })
        .expect("historical recall over A after Delete(B)");
    assert!(recall_contains_text(
        &hist_a,
        "Corrected region alpha deployment fact."
    ));
    let hist_x = rt
        .recall(MemoryRecallRequest {
            temporal_operation: MemoryRecallTemporalOperation::HistoricalAsOf {
                as_of_time: as_of_x,
            },
            structured_query_facets: vec![QueryFacetInput::Keyword("topic_hop_x".into())],
            query: "Hop X deployment baseline".into(),
            limit: 8,
            tool_registry_refs: Vec::new(),
        })
        .expect("historical recall over multi-hop X -> Y -> purged(Z)");
    assert!(recall_contains_text(&hist_x, "Hop X deployment baseline."));

    // N-10: Procedural submission citing superseded-with-purged-successor A fails cleanly
    // as ProducerAuthorityDenied (NOT RepairRequired!).
    let proc_err = rt
        .finalize_turn_with_procedural_evidence(&n10_cap, make_n10_req("turn-n10-purged"))
        .err()
        .expect("superseded LTM A with purged successor B must be denied cleanly");
    let bm_core::Error::Other { source, .. } = proc_err else {
        panic!("expected typed ProceduralLearningSdkError, got: {proc_err:?}");
    };
    let sdk_err = source
        .downcast_ref::<ProceduralLearningSdkError>()
        .expect("ProceduralLearningSdkError downcast");
    assert_eq!(
        sdk_err.key,
        ProceduralLearningErrorKeyV1::ProducerAuthorityDenied,
        "must fail as ProducerAuthorityDenied, not RepairRequired: {sdk_err:?}"
    );
    drop(governor);

    store
        .export_replay_snapshot()
        .expect("export_store_snapshot must pass closure validation");
    drop((rt, store));

    let report = MemoryStoreHandle::verify_sqlite(&cfg).expect("verify_sqlite");
    assert!(
        report.is_valid(),
        "verify_sqlite must have 0 findings: {report:#?}"
    );
    let reopened = MemoryStoreHandle::open(cfg).expect("reopen sqlite");
    let rt2 = build_runtime(reopened, reg, "agent-a", "chat-1", clock);
    let detail_a2 = rt2
        .get_long_term_memory(MemoryLongTermDetailRequest {
            target: MemoryLongTermTarget::RecordId(id_a),
            view: MemoryLongTermControlView::Operator,
        })
        .expect("get_long_term_memory(A) after reopen");
    assert_eq!(detail_a2.revisions.len(), detail_a.revisions.len());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn n04_n05_privacy_upgrade_and_visibility_narrowing_survive_successor_delete() {
    let (dir, db) = temp_db_path("n04-n05");
    let cfg = StoreBackendConfig::sqlite(db, host_test_profile()).expect("sqlite cfg");
    let store = MemoryStoreHandle::open(cfg).expect("open sqlite store");
    let clock = Arc::new(SteppingClock::new(1_800_000_100));
    let reg = test_registry();
    let rt_a = build_runtime(
        store.clone(),
        reg.clone(),
        "agent-a",
        "chat-1",
        clock.clone(),
    );

    // N-04: Write(A, PublicRuntime) -> Supersede(A -> B, PublicRuntime) -> ChangePrivacy(B, SharedWithSubject) -> Delete(B)
    let id_priv_a = write_fact(
        &rt_a,
        "cand-priv-a",
        "topic_priv_leak_a",
        "Public alpha before privacy upgrade.",
        MemorySubjectVisibilityPolicy::AllSubjects,
        MemoryPrivacyClass::PublicRuntime,
    );
    let as_of_priv_a = clock.advance(5);
    clock.advance(10);
    mutate_ltm(
        &rt_a,
        MemoryLongTermMutation::Supersede {
            target: MemoryLongTermTarget::RecordId(id_priv_a.clone()),
            replacement: replacement_draft(
                "topic_priv_leak_b",
                "Successor beta before privacy upgrade.",
                LongTermMemorySourceScope::World,
                None,
                MemorySubjectVisibilityPolicy::AllSubjects,
                MemoryPrivacyClass::PublicRuntime,
            ),
        },
        "supersede priv A -> B",
    );
    let id_priv_b = find_record_id_by_topic(&rt_a, "topic_priv_leak_b");
    clock.advance(10);
    mutate_ltm(
        &rt_a,
        MemoryLongTermMutation::ChangePrivacy {
            target: MemoryLongTermTarget::RecordId(id_priv_b.clone()),
            privacy: MemoryPrivacyClass::SharedWithSubject,
        },
        "upgrade B from PublicRuntime to SharedWithSubject",
    );
    clock.advance(10);
    mutate_ltm(
        &rt_a,
        MemoryLongTermMutation::Delete {
            target: MemoryLongTermTarget::RecordId(id_priv_b),
        },
        "delete upgraded B",
    );

    // Historical recall of A must fail closed on cross-privacy lineage mismatch (matching live ChangePrivacy).
    let priv_err = rt_a
        .recall(MemoryRecallRequest {
            temporal_operation: MemoryRecallTemporalOperation::HistoricalAsOf {
                as_of_time: as_of_priv_a,
            },
            structured_query_facets: vec![QueryFacetInput::Keyword("topic_priv_leak_a".into())],
            query: "Public alpha before privacy upgrade".into(),
            limit: 8,
            tool_registry_refs: Vec::new(),
        })
        .expect_err("cross-privacy purged successor lineage must fail closed");
    assert_eq!(
        priv_err.stage(),
        "long_term_historical_recall_authority",
        "unexpected error: {priv_err}"
    );
    // Direct operator audit inspection of A and verify_sqlite still succeed cleanly.
    let detail_priv_a = rt_a
        .get_long_term_memory(MemoryLongTermDetailRequest {
            target: MemoryLongTermTarget::RecordId(id_priv_a),
            view: MemoryLongTermControlView::Operator,
        })
        .expect("get_long_term_memory(A) after privacy-upgraded purged B");
    assert!(detail_priv_a
        .revisions
        .iter()
        .any(|r| r.operation == LongTermControlOperation::Supersede));

    // N-05: Narrowing visibility & chat scope on B before Delete(B) keeps A hidden from agent-b and chat-2.
    let (dir2, db2) = temp_db_path("n05-narrow");
    let cfg2 = StoreBackendConfig::sqlite(db2, host_test_profile()).expect("sqlite cfg 2");
    let store2 = MemoryStoreHandle::open(cfg2).expect("open store 2");
    let rt2_a = build_runtime(
        store2.clone(),
        reg.clone(),
        "agent-a",
        "chat-1",
        clock.clone(),
    );
    let rt2_b = build_runtime(
        store2.clone(),
        reg.clone(),
        "agent-b",
        "chat-1",
        clock.clone(),
    );
    let rt2_a_chat2 = build_runtime(
        store2.clone(),
        reg.clone(),
        "agent-a",
        "chat-2",
        clock.clone(),
    );
    clock.advance(10);
    let id_vis_a = write_fact(
        &rt2_a,
        "cand-vis-a",
        "topic_vis_narrow_a",
        "Broad fact visible to both agents before narrowing.",
        MemorySubjectVisibilityPolicy::AllSubjects,
        MemoryPrivacyClass::PublicRuntime,
    );
    let as_of_vis_a = clock.advance(5);
    clock.advance(10);
    mutate_ltm(
        &rt2_a,
        MemoryLongTermMutation::Supersede {
            target: MemoryLongTermTarget::RecordId(id_vis_a),
            replacement: replacement_draft(
                "topic_vis_narrow_b",
                "Narrowed successor visible only to agent-a in chat-1.",
                LongTermMemorySourceScope::Chat,
                Some("chat-1"),
                MemorySubjectVisibilityPolicy::OnlySubjects(vec![default_agent_subject_id(
                    "agent-a",
                )]),
                MemoryPrivacyClass::PublicRuntime,
            ),
        },
        "supersede with narrowed subject and chat",
    );
    let id_vis_b = find_record_id_by_topic(&rt2_a, "topic_vis_narrow_b");
    clock.advance(10);
    mutate_ltm(
        &rt2_a,
        MemoryLongTermMutation::Delete {
            target: MemoryLongTermTarget::RecordId(id_vis_b),
        },
        "delete narrowed successor B",
    );

    let hist_allowed = rt2_a
        .recall(MemoryRecallRequest {
            temporal_operation: MemoryRecallTemporalOperation::HistoricalAsOf {
                as_of_time: as_of_vis_a,
            },
            structured_query_facets: vec![QueryFacetInput::Keyword("topic_vis_narrow_a".into())],
            query: "Broad fact visible to both agents".into(),
            limit: 8,
            tool_registry_refs: Vec::new(),
        })
        .expect("agent-a in chat-1 historical recall");
    assert!(recall_contains_text(
        &hist_allowed,
        "Broad fact visible to both agents before narrowing."
    ));

    let hist_denied_subject = rt2_b
        .recall(MemoryRecallRequest {
            temporal_operation: MemoryRecallTemporalOperation::HistoricalAsOf {
                as_of_time: as_of_vis_a,
            },
            structured_query_facets: vec![QueryFacetInput::Keyword("topic_vis_narrow_a".into())],
            query: "Broad fact visible to both agents".into(),
            limit: 8,
            tool_registry_refs: Vec::new(),
        })
        .expect("agent-b historical recall executes cleanly");
    assert!(
        !recall_contains_text(
            &hist_denied_subject,
            "Broad fact visible to both agents before narrowing."
        ),
        "Delete(B) must not widen historical visibility back to revoked subject agent-b"
    );

    let hist_denied_chat = rt2_a_chat2
        .recall(MemoryRecallRequest {
            temporal_operation: MemoryRecallTemporalOperation::HistoricalAsOf {
                as_of_time: as_of_vis_a,
            },
            structured_query_facets: vec![QueryFacetInput::Keyword("topic_vis_narrow_a".into())],
            query: "Broad fact visible to both agents".into(),
            limit: 8,
            tool_registry_refs: Vec::new(),
        })
        .expect("chat-2 historical recall executes cleanly");
    assert!(
        !recall_contains_text(
            &hist_denied_chat,
            "Broad fact visible to both agents before narrowing."
        ),
        "Delete(B) must not widen historical visibility outside chat-1"
    );

    drop((rt_a, store, rt2_a, rt2_b, rt2_a_chat2, store2));
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&dir2);
}

#[test]
fn n04b_non_monotonic_change_privacy_roundtrip_blocks_historical_recall_and_exclude_private() {
    let (dir, db) = temp_db_path("n04b-roundtrip");
    let cfg = StoreBackendConfig::sqlite(db, host_test_profile()).expect("sqlite cfg");
    let store = MemoryStoreHandle::open(cfg.clone()).expect("open sqlite store");
    let clock = Arc::new(SteppingClock::new(1_800_000_150));
    let reg = test_registry();
    let rt = build_runtime(
        store.clone(),
        reg.clone(),
        "agent-a",
        "chat-1",
        clock.clone(),
    );

    let id_a = write_fact(
        &rt,
        "cand-rt-a",
        "topic_roundtrip_priv_a",
        "Public fact A before non-monotonic privacy roundtrip.",
        MemorySubjectVisibilityPolicy::AllSubjects,
        MemoryPrivacyClass::PublicRuntime,
    );
    let as_of_a = clock.advance(5);
    clock.advance(10);
    mutate_ltm(
        &rt,
        MemoryLongTermMutation::Supersede {
            target: MemoryLongTermTarget::RecordId(id_a),
            replacement: replacement_draft(
                "topic_roundtrip_priv_b",
                "Successor B before privacy roundtrip.",
                LongTermMemorySourceScope::World,
                None,
                MemorySubjectVisibilityPolicy::AllSubjects,
                MemoryPrivacyClass::PublicRuntime,
            ),
        },
        "supersede roundtrip A -> B",
    );
    let id_b = find_record_id_by_topic(&rt, "topic_roundtrip_priv_b");
    clock.advance(10);
    mutate_ltm(
        &rt,
        MemoryLongTermMutation::ChangePrivacy {
            target: MemoryLongTermTarget::RecordId(id_b.clone()),
            privacy: MemoryPrivacyClass::SharedWithSubject,
        },
        "step 1 change privacy to SharedWithSubject",
    );
    clock.advance(10);
    mutate_ltm(
        &rt,
        MemoryLongTermMutation::ChangePrivacy {
            target: MemoryLongTermTarget::RecordId(id_b.clone()),
            privacy: MemoryPrivacyClass::PublicRuntime,
        },
        "step 2 revert privacy back to PublicRuntime",
    );
    clock.advance(10);
    mutate_ltm(
        &rt,
        MemoryLongTermMutation::Delete {
            target: MemoryLongTermTarget::RecordId(id_b.clone()),
        },
        "delete roundtripped B",
    );

    // Terminal tombstone matches A's PublicRuntime, yet historical recall MUST still fail closed!
    let tomb_b = rt
        .get_long_term_memory(MemoryLongTermDetailRequest {
            target: MemoryLongTermTarget::RecordId(id_b),
            view: MemoryLongTermControlView::Operator,
        })
        .expect("inspect tombstone B")
        .tombstone
        .expect("tombstone B");
    assert_eq!(tomb_b.privacy_class, MemoryPrivacyClass::PublicRuntime);
    assert_eq!(tomb_b.purged_control_revision_ids.len(), 3);

    let recall_err = rt
        .recall(MemoryRecallRequest {
            temporal_operation: MemoryRecallTemporalOperation::HistoricalAsOf {
                as_of_time: as_of_a,
            },
            structured_query_facets: vec![QueryFacetInput::Keyword(
                "topic_roundtrip_priv_a".into(),
            )],
            query: "Public fact A before non-monotonic privacy roundtrip".into(),
            limit: 8,
            tool_registry_refs: Vec::new(),
        })
        .expect_err("non-monotonic ChangePrivacy roundtrip on purged B must fail closed");
    assert_eq!(recall_err.stage(), "long_term_historical_recall_authority");

    // ExcludePrivate archive export MUST fail closed and strip BOTH A and B.
    let scope = MemoryArchiveScope::subject(
        reg.memory_space_id.clone(),
        default_agent_subject_id("agent-a"),
    )
    .expect("scope");
    let exported = export_memory_space(
        &store,
        MemorySpaceExportRequest {
            scope: scope.clone(),
            private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        },
    )
    .expect("ExcludePrivate export succeeds");
    let dst_cfg = StoreBackendConfig::sqlite(dir.join("dst.sqlite3"), host_test_profile()).unwrap();
    let dst = MemoryStoreHandle::open(dst_cfg.clone()).unwrap();
    dst.initialize_subject_registry(reg).unwrap();
    import_memory_space(
        &dst,
        MemorySpaceImportRequest {
            scope,
            expected_private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
            archive: exported.archive,
        },
    )
    .expect("import ExcludePrivate archive");
    let dst_snap = dst.export_replay_snapshot().unwrap();
    assert!(
        !dst_snap
            .json
            .values()
            .flat_map(|docs| docs.values())
            .any(|v| v.to_string().contains("topic_roundtrip_priv_a")),
        "ExcludePrivate must strip A when purged successor B crossed ChangePrivacy"
    );
    drop((rt, store, dst));
    assert!(MemoryStoreHandle::verify_sqlite(&cfg).unwrap().is_valid());
    assert!(MemoryStoreHandle::verify_sqlite(&dst_cfg)
        .unwrap()
        .is_valid());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn n06_n07_n08_tamper_missing_tombstone_half_delete_orphan_and_zombie_head_fail_closed() {
    let (dir, db) = temp_db_path("n06-n07-n08");
    let cfg = StoreBackendConfig::sqlite(db.clone(), host_test_profile()).expect("sqlite cfg");
    let store = MemoryStoreHandle::open(cfg).expect("open sqlite");
    let clock = Arc::new(SteppingClock::new(1_800_000_200));
    let reg = test_registry();
    let rt = build_runtime(
        store.clone(),
        reg.clone(),
        "agent-a",
        "chat-1",
        clock.clone(),
    );
    let space = reg.memory_space_id.clone();

    let id_a = write_fact(
        &rt,
        "cand-tamper-a",
        "topic_tamper_a",
        "Tamper test predecessor A.",
        MemorySubjectVisibilityPolicy::AllSubjects,
        MemoryPrivacyClass::SharedWithSubject,
    );
    clock.advance(10);
    mutate_ltm(
        &rt,
        MemoryLongTermMutation::Supersede {
            target: MemoryLongTermTarget::RecordId(id_a.clone()),
            replacement: replacement_draft(
                "topic_tamper_b",
                "Tamper test successor B.",
                LongTermMemorySourceScope::World,
                None,
                MemorySubjectVisibilityPolicy::AllSubjects,
                MemoryPrivacyClass::SharedWithSubject,
            ),
        },
        "supersede tamper A -> B",
    );
    let id_b = find_record_id_by_topic(&rt, "topic_tamper_b");
    drop((rt, store));

    let owner_b = GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, id_b.clone());
    let head_b_key = long_term_version_head_key(&space, &space, &owner_b).unwrap();
    let mat_b_key = long_term_version_material_key(&space, &space, &owner_b, 1).unwrap();
    let scope_key = long_term_version_scope_manifest_key(&space, &space).unwrap();

    // N-06: Delete Mat(B, 1) directly in SQLite without tombstone -> get(A) & verify_sqlite fail closed.
    let db_n06 = dir.join("n06.sqlite3");
    fs::copy(&db, &db_n06).unwrap();
    {
        let conn = rusqlite::Connection::open(&db_n06).unwrap();
        let deleted = conn
            .execute(
                "DELETE FROM bm_kv WHERE namespace = ?1 AND key = ?2",
                rusqlite::params![LONG_TERM_VERSION_MATERIAL_NAMESPACE, &mat_b_key],
            )
            .unwrap();
        assert_eq!(deleted, 1);
    }
    let cfg_n06 = StoreBackendConfig::sqlite(db_n06, host_test_profile()).unwrap();
    let verify_n06 = MemoryStoreHandle::verify_sqlite(&cfg_n06).expect("verify n06");
    assert!(!verify_n06.is_valid());
    let store_n06 = MemoryStoreHandle::open(cfg_n06).unwrap();
    let rt_n06 = build_runtime(store_n06, reg.clone(), "agent-a", "chat-1", clock.clone());
    assert!(rt_n06
        .get_long_term_memory(MemoryLongTermDetailRequest {
            target: MemoryLongTermTarget::RecordId(id_a.clone()),
            view: MemoryLongTermControlView::Operator,
        })
        .is_err());

    // N-07: Lawful Delete(B), then delete B's terminal ControlRevision in SQLite -> fail closed!
    let db_n07 = dir.join("n07.sqlite3");
    fs::copy(&db, &db_n07).unwrap();
    let cfg_n07 = StoreBackendConfig::sqlite(db_n07.clone(), host_test_profile()).unwrap();
    let store_n07 = MemoryStoreHandle::open(cfg_n07.clone()).unwrap();
    let rt_n07 = build_runtime(
        store_n07.clone(),
        reg.clone(),
        "agent-a",
        "chat-1",
        clock.clone(),
    );
    clock.advance(10);
    mutate_ltm(
        &rt_n07,
        MemoryLongTermMutation::Delete {
            target: MemoryLongTermTarget::RecordId(id_b.clone()),
        },
        "lawful delete B before tamper",
    );
    let tomb_b_key =
        scoped_long_term_control_storage_key(&space, LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE, &id_b)
            .unwrap();
    let tomb_b: LongTermMemoryTombstone = serde_json::from_value(
        store_n07
            .replay_harness()
            .read_json_namespace(LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE)
            .unwrap()
            .into_iter()
            .find(|(k, _)| k == &tomb_b_key)
            .unwrap()
            .1,
    )
    .unwrap();
    let del_rev_key = scoped_long_term_control_storage_key(
        &space,
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        &tomb_b.purged_control_revision_ids[0],
    )
    .unwrap();
    drop((rt_n07, store_n07));

    {
        let conn = rusqlite::Connection::open(&db_n07).unwrap();
        let deleted = conn
            .execute(
                "DELETE FROM bm_kv WHERE namespace = ?1 AND key = ?2",
                rusqlite::params![LONG_TERM_CONTROL_REVISION_NAMESPACE, &del_rev_key],
            )
            .unwrap();
        assert_eq!(deleted, 1);
    }
    let verify_n07 = MemoryStoreHandle::verify_sqlite(&cfg_n07).expect("verify n07");
    assert!(!verify_n07.is_valid());
    let store_n07b = MemoryStoreHandle::open(cfg_n07).unwrap();
    let rt_n07b = build_runtime(store_n07b, reg.clone(), "agent-a", "chat-1", clock.clone());
    assert!(rt_n07b
        .get_long_term_memory(MemoryLongTermDetailRequest {
            target: MemoryLongTermTarget::RecordId(id_a),
            view: MemoryLongTermControlView::Operator,
        })
        .is_err());

    // N-08: Deleting ScopeManifest leaving orphan Head/Material + injecting Delete tombstone on live Head(B) -> verify_sqlite catches all 3!
    let db_n08 = dir.join("n08.sqlite3");
    fs::copy(&db, &db_n08).unwrap();
    {
        let conn = rusqlite::Connection::open(&db_n08).unwrap();
        assert_eq!(
            conn.execute(
                "DELETE FROM bm_kv WHERE namespace = ?1 AND key = ?2",
                rusqlite::params![LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE, &scope_key],
            )
            .unwrap(),
            1
        );
        let zombie_tomb_json = serde_json::to_string(&tomb_b).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO bm_kv(namespace, key, value_json, updated_seq) VALUES (?1, ?2, ?3, 999)",
            rusqlite::params![LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE, &tomb_b_key, &zombie_tomb_json],
        )
        .unwrap();
        let head_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM bm_kv WHERE namespace = ?1 AND key = ?2",
                rusqlite::params![LONG_TERM_HEAD_MANIFEST_NAMESPACE, &head_b_key],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(head_count, 1);
    }
    let cfg_n08 = StoreBackendConfig::sqlite(db_n08, host_test_profile()).unwrap();
    let verify_n08 = MemoryStoreHandle::verify_sqlite(&cfg_n08).expect("verify n08");
    assert!(!verify_n08.is_valid());
    let stages: Vec<&str> = verify_n08.findings.iter().map(|f| f.stage).collect();
    assert!(stages.contains(&"long_term_orphan_head"), "{stages:?}");
    assert!(stages.contains(&"long_term_orphan_material"), "{stages:?}");
    assert!(
        stages.contains(&"long_term_tombstoned_live_head"),
        "{stages:?}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn n09_archive_roundtrip_with_purged_successor_blocks_zombie_recreation() {
    let (dir, db) = temp_db_path("n09");
    let cfg = StoreBackendConfig::sqlite(db, host_test_profile()).expect("sqlite cfg");
    let store = MemoryStoreHandle::open(cfg).expect("open sqlite");
    let clock = Arc::new(SteppingClock::new(1_800_000_300));
    let reg = test_registry();
    let rt = build_runtime(
        store.clone(),
        reg.clone(),
        "agent-a",
        "chat-1",
        clock.clone(),
    );

    let id_a = write_fact(
        &rt,
        "cand-arch-a",
        "topic_arch_a",
        "Archive predecessor A.",
        MemorySubjectVisibilityPolicy::AllSubjects,
        MemoryPrivacyClass::SharedWithSubject,
    );
    clock.advance(10);
    mutate_ltm(
        &rt,
        MemoryLongTermMutation::Supersede {
            target: MemoryLongTermTarget::RecordId(id_a.clone()),
            replacement: replacement_draft(
                "topic_arch_b",
                "Archive successor B.",
                LongTermMemorySourceScope::World,
                None,
                MemorySubjectVisibilityPolicy::AllSubjects,
                MemoryPrivacyClass::SharedWithSubject,
            ),
        },
        "supersede archive A -> B",
    );
    let id_b = find_record_id_by_topic(&rt, "topic_arch_b");
    clock.advance(10);
    mutate_ltm(
        &rt,
        MemoryLongTermMutation::Delete {
            target: MemoryLongTermTarget::RecordId(id_b),
        },
        "delete archive B",
    );
    clock.advance(10);
    let priv_rep = rt
        .write(MemoryWriteRequest::LongTermExtraction {
            extraction: ParsedLongTermMemoryExtraction {
                upserts: vec![replacement_draft(
                    "topic_arch_private",
                    "Unrelated private record to trigger ExcludePrivate rebuild.",
                    LongTermMemorySourceScope::World,
                    None,
                    MemorySubjectVisibilityPolicy::AllSubjects,
                    MemoryPrivacyClass::PrivateGarden,
                )],
                deletes: Vec::new(),
                skill_writes: Vec::new(),
            },
        })
        .expect("seed unrelated private record");
    assert!(priv_rep.changed >= 1);

    let archive_scope = MemoryArchiveScope::subject(
        reg.memory_space_id.clone(),
        default_agent_subject_id("agent-a"),
    )
    .expect("scope");
    for policy in [
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        MemorySpacePrivateMaterialPolicy::ExcludePrivate,
    ] {
        let exported = export_memory_space(
            &store,
            MemorySpaceExportRequest {
                scope: archive_scope.clone(),
                private_material_policy: policy,
            },
        )
        .expect("archive export with purged successor");
        let dst_db = dir.join(format!("restored-{policy:?}.sqlite3"));
        let dst_cfg = StoreBackendConfig::sqlite(dst_db, host_test_profile()).unwrap();
        let dst = MemoryStoreHandle::open(dst_cfg.clone()).unwrap();
        dst.initialize_subject_registry(reg.clone())
            .expect("init dst subject registry");
        import_memory_space(
            &dst,
            MemorySpaceImportRequest {
                scope: archive_scope.clone(),
                expected_private_material_policy: policy,
                archive: exported.archive,
            },
        )
        .expect("archive import with purged successor");
        if policy == MemorySpacePrivateMaterialPolicy::ExcludePrivate {
            let dst_snap = dst.export_replay_snapshot().expect("dst snap");
            assert!(
                !dst_snap
                    .json
                    .values()
                    .flat_map(|docs| docs.values())
                    .any(|v| v.to_string().contains("topic_arch_private")),
                "ExcludePrivate rebuild must strip unrelated private record"
            );
        }
        let dst_rt = build_runtime(dst.clone(), reg.clone(), "agent-a", "chat-1", clock.clone());
        let detail_a = dst_rt
            .get_long_term_memory(MemoryLongTermDetailRequest {
                target: MemoryLongTermTarget::RecordId(id_a.clone()),
                view: MemoryLongTermControlView::Operator,
            })
            .expect("get A after archive restore");
        assert!(detail_a
            .revisions
            .iter()
            .any(|r| r.operation == LongTermControlOperation::Supersede));

        // Attempt zombie Write(topic_arch_b) on restored store -> MUST fail with DeletedIdentityCannotBeRecreated!
        let target = MemoryCandidateTarget::LongTermMemory {
            kind: LongTermMemoryKind::Fact,
            topic: "topic_arch_b".to_string(),
        };
        let err = dst_rt
            .write(MemoryWriteRequest::Candidates {
                candidates: vec![MemoryWriteCandidate {
                    candidate_id: "zombie-recreate-b".into(),
                    authority: MemoryEvidenceAuthority::UserAsserted,
                    target: target.clone(),
                    long_term_subject_visibility: Some(MemorySubjectVisibilityPolicy::AllSubjects),
                    privacy: MemoryPrivacyClass::SharedWithSubject,
                    content: MemoryCandidateContent::Text {
                        topic: "topic_arch_b".into(),
                        body: "Zombie B".into(),
                        keywords: vec!["topic_arch_b".into()],
                    },
                    evidence_refs: vec!["chat-1:turn-zombie".into()],
                    canonical_entities: Vec::new(),
                    governed_evidence_refs: Vec::new(),
                    semantic_judgment: Some(MemoryCandidateSemanticJudgment {
                        source: MemorySemanticJudgmentSource::LlmGovernance,
                        decision: MemoryCandidateSemanticDecision::Accept,
                        governed_target: Some(target),
                        reason: "attempt_zombie".into(),
                    }),
                }],
            })
            .expect_err("recreating tombstoned B after archive restore must fail closed");
        assert!(
            matches!(
                &err,
                bm_core::Error::Other { source, .. }
                    if source.downcast_ref::<GovernedSourceLifecycleError>()
                        == Some(&GovernedSourceLifecycleError::DeletedIdentityCannotBeRecreated)
            ),
            "expected DeletedIdentityCannotBeRecreated, got: {err:?}"
        );

        // Attempt Supersede(C -> topic_arch_b) on restored store -> rejected cleanly as replacement_owner_tombstoned!
        let id_c = write_fact(
            &dst_rt,
            "cand-c",
            "topic_arch_c",
            "Fresh C",
            MemorySubjectVisibilityPolicy::AllSubjects,
            MemoryPrivacyClass::SharedWithSubject,
        );
        let sup_rep = dst_rt
            .mutate_long_term_memory(MemoryLongTermMutationRequest {
                operation: MemoryLongTermMutation::Supersede {
                    target: MemoryLongTermTarget::RecordId(id_c),
                    replacement: replacement_draft(
                        "topic_arch_b",
                        "Zombie supersede target B",
                        LongTermMemorySourceScope::World,
                        None,
                        MemorySubjectVisibilityPolicy::AllSubjects,
                        MemoryPrivacyClass::SharedWithSubject,
                    ),
                },
                reason: "attempt zombie supersede".into(),
                dry_run: false,
                mode_input: RuntimeLifecycleModeInput::default(),
            })
            .expect("supersede into tombstoned target returns clean rejection");
        assert!(!sup_rep.accepted);
        assert_eq!(
            sup_rep.policy_decision.reason,
            "replacement_owner_tombstoned"
        );

        drop((dst_rt, dst));
        assert!(MemoryStoreHandle::verify_sqlite(&dst_cfg)
            .expect("verify restored sqlite")
            .is_valid());
    }
    drop((rt, store));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn n11_n12_memory_store_handle_compact_open_sqlite_positive_and_four_negatives() {
    let (dir, db) = temp_db_path("n11-n12");
    let cfg = StoreBackendConfig::sqlite(db.clone(), host_test_profile()).expect("sqlite cfg");
    let store = MemoryStoreHandle::open(cfg.clone()).expect("open sqlite");
    let clock = Arc::new(SteppingClock::new(1_800_000_400));
    let reg = test_registry();
    let rt = build_runtime(
        store.clone(),
        reg.clone(),
        "agent-a",
        "chat-1",
        clock.clone(),
    );

    // N-11: Commit transcript with sentinel -> DeleteRaw -> concurrent reads on cloned handle
    // while calling compact_open_sqlite() -> subsequent writes -> zero sentinel & zero sidecars.
    let sentinel = "LIVE_COMPACT_PURGE_SENTINEL_2026_XYZZY";
    let seed_id = write_fact(
        &rt,
        "cand-live-seed",
        "topic_live_seed",
        "Seed long-term record for concurrent readers.",
        MemorySubjectVisibilityPolicy::AllSubjects,
        MemoryPrivacyClass::SharedWithSubject,
    );
    clock.advance(5);
    let committed = rt
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn: CanonicalTurnDelta {
                turn_id: "turn-live-purge-1".into(),
                conversation: ConversationScope {
                    channel: "chat".into(),
                    chat_id: "chat-1".into(),
                    conversation_id: Some("conv-live-1".into()),
                },
                subject: default_agent_subject_id("agent-a"),
                delivery_status: MemoryTurnDeliveryStatus::Delivered,
                source: MemoryTurnSource {
                    ingress: IngressKind::User,
                    channel: "chat".into(),
                    provider: None,
                    protocol: MemoryTurnProtocol::Native,
                    endpoint: None,
                    model_alias: None,
                    model_resolved: None,
                    request_id: None,
                    client_conversation_hint: None,
                },
                actor: None,
                input_messages: vec![TranscriptInputMessage::user(format!(
                    "Please erase {sentinel} after session."
                ))],
                assistant_messages: vec![TranscriptAssistantMessage::complete(
                    TranscriptInputMessage::assistant("Acknowledged sensitive turn."),
                )],
                tool_observations: Vec::new(),
                external_content_used: false,
                candidate_ids: Vec::new(),
            },
            host_refs: Vec::new(),
        })
        .expect("commit transcript turn");
    clock.advance(5);
    rt.request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
        memory_space_id: committed.key.memory_space_id.clone(),
        channel_id: committed.key.channel_id.clone(),
        conversation_id: committed.key.conversation_id.clone(),
        turn_id: Some("turn-live-purge-1".into()),
        transition: TranscriptLifecycleTransition::DeleteRaw,
        reason: "live_compaction_erasure".into(),
    })
    .expect("DeleteRaw transcript turn");

    // Same-handle clone shares the single mount guard (active_mounts == 1) and serves concurrent readers.
    let stop = Arc::new(AtomicBool::new(false));
    let barrier = Arc::new(Barrier::new(3));
    let mut readers = Vec::new();
    for _ in 0..2 {
        let h = store.clone();
        let reg_r = reg.clone();
        let clk_r = clock.clone();
        let stop_r = stop.clone();
        let bar_r = barrier.clone();
        let id_r = seed_id.clone();
        readers.push(std::thread::spawn(move || {
            let r_rt = build_runtime(h, reg_r, "agent-a", "chat-1", clk_r);
            bar_r.wait();
            let mut reads = 0usize;
            while !stop_r.load(Ordering::Relaxed) || reads < 3 {
                let detail = r_rt
                    .get_long_term_memory(MemoryLongTermDetailRequest {
                        target: MemoryLongTermTarget::RecordId(id_r.clone()),
                        view: MemoryLongTermControlView::Operator,
                    })
                    .expect("concurrent read during live compaction");
                assert!(detail.record.is_some());
                reads += 1;
            }
        }));
    }
    barrier.wait();
    let report = store
        .compact_open_sqlite()
        .expect("compact_open_sqlite must succeed with same-handle clone readers");
    stop.store(true, Ordering::Relaxed);
    for t in readers {
        t.join().expect("reader thread clean exit");
    }
    assert!(report.checkpointed, "compaction must checkpoint WAL");
    assert!(report.after_bytes > 0, "compacted db must be non-empty");

    // Subsequent writes and reads remain healthy after live compaction.
    clock.advance(5);
    let post_id = write_fact(
        &rt,
        "cand-post-compact",
        "topic_post_compact",
        "Fact written after online WAL compaction.",
        MemorySubjectVisibilityPolicy::AllSubjects,
        MemoryPrivacyClass::SharedWithSubject,
    );
    assert!(rt
        .get_long_term_memory(MemoryLongTermDetailRequest {
            target: MemoryLongTermTarget::RecordId(post_id),
            view: MemoryLongTermControlView::Operator,
        })
        .expect("read post-compaction fact")
        .record
        .is_some());

    // N-12.1: Second independent MemoryStoreHandle::open on the same DB path fails closed.
    let second_open = MemoryStoreHandle::open(cfg.clone()).expect("second independent open");
    let err_multi = store
        .compact_open_sqlite()
        .expect_err("second independent handle must block online compaction");
    assert!(
        err_multi
            .to_string()
            .contains("sqlite_compaction_requires_exclusive_handle"),
        "unexpected error: {err_multi}"
    );
    drop(second_open);
    store
        .compact_open_sqlite()
        .expect("exclusive handle recovers after closing second open");
    drop((rt, store));

    assert!(
        !raw_db_contains_bytes(&db, sentinel.as_bytes()),
        "DeleteRaw plaintext sentinel survived compact_open_sqlite"
    );
    assert!(!PathBuf::from(format!("{}-wal", db.display())).exists());
    assert!(!PathBuf::from(format!("{}-shm", db.display())).exists());
    assert!(MemoryStoreHandle::verify_sqlite(&cfg)
        .expect("verify after compact_open_sqlite")
        .is_valid());

    // N-12.2: In-memory handle fails closed with sqlite_maintenance_unsupported_on_backend.
    let mem = MemoryStoreHandle::open_in_memory(
        StoreBackendConfig::in_memory(host_test_profile()).unwrap(),
    )
    .expect("open in-memory");
    let err_mem = mem
        .compact_open_sqlite()
        .expect_err("in-memory handle must reject compact_open_sqlite");
    assert!(
        err_mem
            .to_string()
            .contains("sqlite_maintenance_unsupported_on_backend"),
        "unexpected error: {err_mem}"
    );
    let mem_rt = build_runtime(mem, reg.clone(), "agent-a", "chat-1", clock.clone());
    let _ = write_fact(
        &mem_rt,
        "cand-mem-ok",
        "topic_mem_ok",
        "In-memory handle stays healthy after rejection.",
        MemorySubjectVisibilityPolicy::AllSubjects,
        MemoryPrivacyClass::SharedWithSubject,
    );

    // N-12.3: ReadOnlyCapacity mount fails closed with store_medium_capacity stage.
    let zero_probe = Arc::new(AdjustableStorageProbe {
        total_bytes: 64 * 1024 * 1024,
        available_bytes: AtomicU64::new(0),
    });
    let ro_store = MemoryStoreHandle::open_with_firmware_resource_probe(cfg.clone(), zero_probe)
        .expect("open ReadOnlyCapacity handle");
    assert_eq!(
        ro_store.open_report().mount_mode,
        StoreMountMode::ReadOnlyCapacity
    );
    let err_ro = ro_store
        .compact_open_sqlite()
        .expect_err("ReadOnlyCapacity handle must fail closed");
    assert_eq!(err_ro.stage(), "store_medium_capacity");
    let ro_rt = build_runtime(ro_store, reg.clone(), "agent-a", "chat-1", clock.clone());
    assert!(ro_rt
        .get_long_term_memory(MemoryLongTermDetailRequest {
            target: MemoryLongTermTarget::RecordId(seed_id.clone()),
            view: MemoryLongTermControlView::Operator,
        })
        .expect("ReadOnlyCapacity handle stays readable after rejection")
        .record
        .is_some());
    drop(ro_rt);

    // N-12.4: Tampered/corrupted store fails closed with sqlite_compaction_requires_verified_store
    // and restores the handle cleanly without poisoning.
    let db_bad = dir.join("corrupt.sqlite3");
    fs::copy(&db, &db_bad).unwrap();
    {
        let conn = rusqlite::Connection::open(&db_bad).unwrap();
        let updated = conn
            .execute(
                "DELETE FROM bm_kv WHERE namespace = ?1",
                rusqlite::params![LONG_TERM_VERSION_MATERIAL_NAMESPACE],
            )
            .unwrap();
        assert!(updated >= 1);
    }
    let bad_cfg = StoreBackendConfig::sqlite(db_bad, host_test_profile()).unwrap();
    let bad_store = MemoryStoreHandle::open(bad_cfg).expect("open tampered store");
    let err_bad = bad_store
        .compact_open_sqlite()
        .expect_err("corrupted store must fail verification before compacting");
    assert!(
        err_bad
            .to_string()
            .contains("sqlite_compaction_requires_verified_store"),
        "unexpected error: {err_bad}"
    );
    // Handle remains live and non-poisoned (repeated call returns same clean error, never deadlocks).
    assert!(bad_store
        .compact_open_sqlite()
        .expect_err("handle stays non-poisoned")
        .to_string()
        .contains("sqlite_compaction_requires_verified_store"));
    drop(bad_store);
    let _ = fs::remove_dir_all(&dir);
}
