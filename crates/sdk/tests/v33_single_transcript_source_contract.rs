#![cfg(all(feature = "sqlite-store", feature = "nonproduction-replay-harness"))]

use bm_core::feature_gate::ProfileId;
use bm_core::memory::{
    canonical_turn_to_v33_records, project_settled_turn_record, ExternalContentCompletenessV1,
    HostRefVisibility, IngressKind, PerceptionEpisodeSourceRef, PerceptionReplayOwnerV1,
    PerceptionReplyEvidenceV1, PerceptionSourceKey, TranscriptAttrEnvelope,
    TranscriptAttrGovernance, TranscriptAttrRedactionPolicy, TranscriptAttrScope,
    TranscriptAttrSource, TranscriptAttrSourceKind, TranscriptAttrTarget, TranscriptAttrValueKind,
    TranscriptExternalContentManifestV1, TranscriptExternalContentUseV1,
    TranscriptPerceptionItemUse,
};
use bm_sdk::nonproduction_replay_harness::StoreSnapshotJsonDoc;
use bm_sdk::{
    AppendTurnItemsIntent, AssistantMessageSettlement, BeginTurnIntent, ConversationKey,
    FinishTurnIntent, MemoryArchiveScope, MemoryCapabilityPolicy, MemoryClock, MemoryIdentity,
    MemoryPrivacyPolicy, MemoryRuntime, MemoryScope, MemorySpaceExportRequest,
    MemorySpaceImportRequest, MemorySpacePrivateMaterialPolicy, MemoryStoreHandle,
    MemoryTranscriptAttrWriteRequest, MemoryTranscriptReplayRequest, MemoryTranscriptSearchRequest,
    MemoryTranscriptSearchScope, MemoryTurnProtocol, MemoryTurnSource, NoopMemoryAuditSink,
    StaleOpenTurnPolicy, StoreBackendConfig, SubjectDescriptor, SubjectRegistry, TextBodyRef,
    ToolResultOutcome, TranscriptItemInput, TranscriptItemPayload, TranscriptLifecycleGranularity,
    TranscriptLifecycleTransition, TranscriptReplayView, TranscriptSearchLifecycle,
    TranscriptSearchSort, TurnPhase, TurnTerminalStatus,
};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;

const OWNER: &str = "v33-owner";
const SPACE: &str = "space:v33-owner";
const SUBJECT: &str = "subject:v33-subject";
const CHANNEL: &str = "llm.gateway";

struct FixedClock(u64);
impl MemoryClock for FixedClock {
    fn now_secs(&self) -> u64 {
        self.0
    }
}

fn native_profile() -> ProfileId {
    #[cfg(target_os = "macos")]
    {
        ProfileId::DesktopMacosEmbeddedSdk
    }
    #[cfg(target_os = "windows")]
    {
        ProfileId::DesktopWindowsEmbeddedSdk
    }
    #[cfg(target_os = "linux")]
    {
        ProfileId::DesktopLinuxEmbeddedSdk
    }
}

fn open_runtime(db: &PathBuf, subject: &str, clock_secs: u64) -> MemoryRuntime {
    let cfg = StoreBackendConfig::sqlite(db, native_profile()).unwrap();
    let handle = MemoryStoreHandle::open(cfg).unwrap();
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new("v33-agent", OWNER).unwrap())
        .subject_id(subject)
        .scope(MemoryScope::new(CHANNEL, "conv-default").unwrap())
        .store(handle)
        .clock(Arc::new(FixedClock(clock_secs)))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .unwrap()
}

fn fresh_runtime(tag: &str) -> (PathBuf, PathBuf, MemoryRuntime) {
    let root = std::env::temp_dir().join(format!("bm-v33-ssot-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let db = root.join("store.sqlite3");
    let rt = open_runtime(&db, SUBJECT, 20_000);
    (root, db, rt)
}

fn conv_key(name: &str) -> ConversationKey {
    ConversationKey::new(SPACE, CHANNEL, name).unwrap()
}

fn source() -> MemoryTurnSource {
    MemoryTurnSource {
        ingress: IngressKind::User,
        channel: CHANNEL.to_string(),
        provider: Some("native".to_string()),
        protocol: MemoryTurnProtocol::Native,
        endpoint: None,
        model_alias: None,
        model_resolved: None,
        request_id: Some("req-v33".to_string()),
        client_conversation_hint: None,
    }
}

#[test]
fn v33_bug_a_visual_perception_source_use_roundtrip_and_manifest() {
    let (root, _db, runtime) = fresh_runtime("bug-a");
    let key = conv_key("conv-bug-a");
    let begin = runtime
        .begin_turn(BeginTurnIntent {
            key: key.clone(),
            turn_id: "turn-a1".to_string(),
            parent_turn_id: None,
            supersedes_turn_id: None,
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            source: source(),
            actor: None,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: "看看这张照片里是什么".to_string(),
                attachments: Vec::new(),
                steering: false,
                external_content: false,
                observed_at: 20_001,
                reply_to_item_id: None,
                actor: None,
            }],
            now_secs: 20_001,
        })
        .unwrap();
    let appended = runtime
        .append_turn_items(AppendTurnItemsIntent {
            key: key.clone(),
            turn_id: "turn-a1".to_string(),
            append_op_id: "op-a-1".to_string(),
            items: vec![TranscriptItemInput::AssistantMessage {
                text: "照片里是一只蓝猫".to_string(),
                attachments: Vec::new(),
                settlement: AssistantMessageSettlement::Complete,
                observed_at: 20_002,
                reply_to_item_id: Some(begin.items[0].item_id.clone()),
                actor: None,
                external_content: true,
            }],
            perception_source_uses: Vec::new(),
            external_content_manifest: None,
            now_secs: 20_002,
        })
        .unwrap();
    assert_eq!(appended.items[0].item_seq, 2);
    let mut finished = runtime
        .finish_turn(FinishTurnIntent {
            key: key.clone(),
            turn_id: "turn-a1".to_string(),
            terminal_status: TurnTerminalStatus::Completed,
            execution_observation: None,
            learning_evidence: None,
            selection_receipt_id: None,
            now_secs: 20_003,
        })
        .unwrap();
    let req_sha = format!("sha256:{}", "a".repeat(64));
    let ep_source = PerceptionEpisodeSourceRef {
        memory_space_id: SPACE.to_string(),
        subject_id: SUBJECT.to_string(),
        relationship_id: None,
        source: PerceptionSourceKey {
            host_id: "host-bug-a".to_string(),
            device_id: Some("cam-0".to_string()),
            source_id: "src-bug-a".to_string(),
            source_generation: 1,
        },
        revoke_epoch: 1,
        episode_id: "ep-bug-a-1".to_string(),
        content_digest: format!("sha256:{}", "b".repeat(64)),
    };
    let owner = PerceptionReplayOwnerV1::LongTermMemory {
        owner_id: "ltm-bug-a-1".to_string(),
        owner_revision: 1,
    };
    finished.header.perception_source_uses = vec![TranscriptPerceptionItemUse {
        source: ep_source.clone(),
        first_affected_item_seq: 2,
        delivery: PerceptionReplyEvidenceV1::ReplayedOwner {
            owner: owner.clone(),
        },
    }];
    finished.header.external_content_used = true;
    finished.header.external_content_manifest = Some(TranscriptExternalContentManifestV1 {
        completeness: ExternalContentCompletenessV1::HostAttestedComplete,
        request_sha256: vec![req_sha.clone()],
        uses: vec![TranscriptExternalContentUseV1::ReplayedVisual {
            source: ep_source,
            owner,
            request_sha256: req_sha,
        }],
    });
    let turn_view = runtime
        .read_turn_items_page(&key, "turn-a1", None, 16, TranscriptReplayView::HostUi)
        .unwrap();
    let rec =
        project_settled_turn_record(&finished.header, &turn_view.items_page.items, |_| Ok(None))
            .unwrap();
    assert_eq!(rec.perception_source_uses.len(), 1);
    assert_eq!(
        rec.perception_source_uses[0].first_affected_assistant_sequence,
        2
    );
    rec.external_content_manifest
        .as_ref()
        .expect("manifest preserved")
        .validate_against(&rec)
        .unwrap();
    let budget = runtime.runtime_budget().transcript_governance_budget;
    let (rt_header, rt_items, _rt_blobs) =
        canonical_turn_to_v33_records(&rec, 1, 1, &budget).unwrap();
    assert_eq!(
        rt_header.perception_source_uses[0].first_affected_item_seq,
        2
    );
    rt_header
        .external_content_manifest
        .as_ref()
        .unwrap()
        .validate_against_header(&rt_header)
        .unwrap();
    let rec2 = project_settled_turn_record(&rt_header, &rt_items, |_| Ok(None)).unwrap();
    assert_eq!(
        rec2.perception_source_uses[0].first_affected_assistant_sequence,
        2
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn v33_bug_b_tool_result_overrides_tool_call_on_same_call_id() {
    let (root, _db, runtime) = fresh_runtime("bug-b");
    let key = conv_key("conv-bug-b");
    runtime
        .begin_turn(BeginTurnIntent {
            key: key.clone(),
            turn_id: "turn-b1".to_string(),
            parent_turn_id: None,
            supersedes_turn_id: None,
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            source: source(),
            actor: None,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: "拉取远程接口状态".to_string(),
                attachments: Vec::new(),
                steering: false,
                external_content: false,
                observed_at: 20_010,
                reply_to_item_id: None,
                actor: None,
            }],
            now_secs: 20_010,
        })
        .unwrap();
    runtime
        .append_turn_items(AppendTurnItemsIntent {
            key: key.clone(),
            turn_id: "turn-b1".to_string(),
            append_op_id: "op-b-1".to_string(),
            items: vec![
                TranscriptItemInput::ToolCall {
                    call_id: "call-same-1".to_string(),
                    tool_name: "http_fetch".to_string(),
                    arguments_json: r#"{"url":"https://example.invalid/status"}"#.to_string(),
                    risk_level: None,
                    observed_at: 20_011,
                    reply_to_item_id: None,
                    actor: None,
                },
                TranscriptItemInput::ToolResult {
                    call_id: "call-same-1".to_string(),
                    tool_name: "http_fetch".to_string(),
                    outcome: ToolResultOutcome::Succeeded,
                    output: r#"{"ok":true,"node":"edge-7"}"#.to_string(),
                    summary: "remote-result-summary-wins".to_string(),
                    exit_code: Some(0),
                    external_content: true,
                    external_spill_hint: None,
                    observed_at: 20_012,
                    reply_to_item_id: None,
                    actor: None,
                },
                TranscriptItemInput::AssistantMessage {
                    text: "接口状态正常".to_string(),
                    attachments: Vec::new(),
                    settlement: AssistantMessageSettlement::Complete,
                    observed_at: 20_013,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                },
            ],
            perception_source_uses: Vec::new(),
            external_content_manifest: None,
            now_secs: 20_013,
        })
        .unwrap();
    let finished = runtime
        .finish_turn(FinishTurnIntent {
            key,
            turn_id: "turn-b1".to_string(),
            terminal_status: TurnTerminalStatus::Completed,
            execution_observation: None,
            learning_evidence: None,
            selection_receipt_id: None,
            now_secs: 20_014,
        })
        .unwrap();
    let summary = finished.header.settled_summary.as_ref().unwrap();
    assert_eq!(summary.tool_observations.len(), 1);
    let obs = &summary.tool_observations[0];
    assert_eq!(obs.call_id, "call-same-1");
    assert_eq!(obs.summary, "remote-result-summary-wins");
    assert!(obs.external_content);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn v33_bug_c_auto_interrupt_settles_atomically_and_survives_reopen() {
    let (root, db, runtime) = fresh_runtime("bug-c");
    let key = conv_key("conv-bug-c");
    runtime
        .begin_turn(BeginTurnIntent {
            key: key.clone(),
            turn_id: "turn-c-stale".to_string(),
            parent_turn_id: None,
            supersedes_turn_id: None,
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            source: source(),
            actor: None,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: "第一次半途中断请求".to_string(),
                attachments: Vec::new(),
                steering: false,
                external_content: false,
                observed_at: 20_020,
                reply_to_item_id: None,
                actor: None,
            }],
            now_secs: 20_020,
        })
        .unwrap();
    let next = runtime
        .begin_turn(BeginTurnIntent {
            key: key.clone(),
            turn_id: "turn-c-fresh".to_string(),
            parent_turn_id: None,
            supersedes_turn_id: None,
            stale_open_turn_policy: StaleOpenTurnPolicy::AutoInterrupt,
            source: source(),
            actor: None,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: "恢复后的新回合".to_string(),
                attachments: Vec::new(),
                steering: false,
                external_content: false,
                observed_at: 20_021,
                reply_to_item_id: None,
                actor: None,
            }],
            now_secs: 20_021,
        })
        .unwrap();
    assert_eq!(
        next.auto_interrupted_turn_id.as_deref(),
        Some("turn-c-stale")
    );
    assert_eq!(next.header.turn_seq, 2);
    let snap = runtime.replay_harness().export_store_snapshot().unwrap();
    assert!(
        snap.json_docs
            .iter()
            .all(|d| d.namespace != "conversation_transcript"),
        "v33 must never emit legacy conversation_transcript rows"
    );
    drop(runtime);
    let reopened = open_runtime(&db, SUBJECT, 20_025);
    let view = reopened
        .read_turn_items_page(&key, "turn-c-stale", None, 8, TranscriptReplayView::HostUi)
        .unwrap();
    assert_eq!(
        view.header.turn_phase,
        TurnPhase::Settled(TurnTerminalStatus::InterruptedByCrash)
    );
    assert_eq!(view.header.turn_seq, 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn v33_bug_d_blob_backed_message_tail_token_searchable_and_hydrated() {
    let (root, _db, runtime) = fresh_runtime("bug-d");
    let key = conv_key("conv-bug-d");
    let unique_tail = "v33tailtoken_quasar_9821";
    let long_body = format!(
        "{} {unique_tail} {}",
        "prefix-padding ".repeat(120),
        "trailing-padding ".repeat(1_500)
    );
    assert!(long_body.len() > 24 * 1024);
    let begin = runtime
        .begin_turn(BeginTurnIntent {
            key: key.clone(),
            turn_id: "turn-d1".to_string(),
            parent_turn_id: None,
            supersedes_turn_id: None,
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            source: source(),
            actor: None,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: long_body,
                attachments: Vec::new(),
                steering: false,
                external_content: false,
                observed_at: 20_030,
                reply_to_item_id: None,
                actor: None,
            }],
            now_secs: 20_030,
        })
        .unwrap();
    match &begin.items[0].payload {
        TranscriptItemPayload::UserMessage(b) => match &b.text {
            TextBodyRef::BlobBacked { preview, .. } => {
                assert!(
                    !preview.contains(unique_tail),
                    "target token must live beyond the 512B inline preview"
                );
            }
            other => panic!("expected BlobBacked, got {other:?}"),
        },
        other => panic!("expected UserMessage, got {other:?}"),
    }
    runtime
        .finish_turn(FinishTurnIntent {
            key: key.clone(),
            turn_id: "turn-d1".to_string(),
            terminal_status: TurnTerminalStatus::Completed,
            execution_observation: None,
            learning_evidence: None,
            selection_receipt_id: None,
            now_secs: 20_031,
        })
        .unwrap();
    let search = runtime
        .search_transcripts(MemoryTranscriptSearchRequest {
            range: None,
            scope: MemoryTranscriptSearchScope::ExactConversation {
                channel_id: CHANNEL.to_string(),
                conversation_id: "conv-bug-d".to_string(),
            },
            query_text: unique_tail.to_string(),
            sort: TranscriptSearchSort::RelevanceThenObservedAt,
            lifecycle: TranscriptSearchLifecycle::ActiveOnly,
            limit: 8,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert_eq!(search.page.hits.len(), 1);
    assert_eq!(search.page.hits[0].locator.turn_id, "turn-d1");
    assert!(search.page.hits[0].excerpt.text.contains(unique_tail));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn v33_bug_e_gateway_response_turn_map_subject_isolated_and_erased_on_delete_raw() {
    let root = std::env::temp_dir().join(format!("bm-v33-ssot-bug-e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let db = root.join("store.sqlite3");
    let mut registry = SubjectRegistry::single_agent_default(OWNER, "v33-agent").unwrap();
    for (sid, label) in [
        ("subject:v33-subject-a", "Subject A"),
        ("subject:v33-subject-b", "Subject B"),
    ] {
        registry
            .upsert_subject(SubjectDescriptor::agent_persona(sid, label))
            .unwrap();
    }
    let build_shared = |subject: &str| {
        let cfg = StoreBackendConfig::sqlite(&db, native_profile()).unwrap();
        let handle = MemoryStoreHandle::open(cfg).unwrap();
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("v33-agent", OWNER).unwrap())
            .subject_id(subject)
            .subject_registry(registry.clone())
            .scope(MemoryScope::new(CHANNEL, "conv-default").unwrap())
            .store(handle)
            .clock(Arc::new(FixedClock(20_040)))
            .capability_policy(MemoryCapabilityPolicy::strict_profile())
            .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
            .audit_sink(Arc::new(NoopMemoryAuditSink))
            .build()
            .unwrap()
    };
    let rt_a = build_shared("subject:v33-subject-a");
    let rt_b = build_shared("subject:v33-subject-b");
    let key_a = conv_key("conv-bug-e");
    let key_b = conv_key("conv-bug-e");
    for (rt, key, tid, text) in [
        (&rt_a, &key_a, "turn-e-a", "主体 A 的独立回合"),
        (&rt_b, &key_b, "turn-e-b", "主体 B 的独立回合"),
    ] {
        rt.begin_turn(BeginTurnIntent {
            key: key.clone(),
            turn_id: tid.to_string(),
            parent_turn_id: None,
            supersedes_turn_id: None,
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            source: source(),
            actor: None,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: text.to_string(),
                attachments: Vec::new(),
                steering: false,
                external_content: false,
                observed_at: 20_041,
                reply_to_item_id: None,
                actor: None,
            }],
            now_secs: 20_041,
        })
        .unwrap();
        rt.finish_turn(FinishTurnIntent {
            key: key.clone(),
            turn_id: tid.to_string(),
            terminal_status: TurnTerminalStatus::Completed,
            execution_observation: None,
            learning_evidence: None,
            selection_receipt_id: None,
            now_secs: 20_042,
        })
        .unwrap();
        rt.bind_gateway_response_turn("resp-shared-id", key, tid)
            .unwrap();
    }
    assert_eq!(
        rt_a.lookup_gateway_response_turn("resp-shared-id").unwrap(),
        Some((key_a.clone(), "turn-e-a".to_string()))
    );
    assert_eq!(
        rt_b.lookup_gateway_response_turn("resp-shared-id").unwrap(),
        Some((key_b.clone(), "turn-e-b".to_string()))
    );
    rt_a.transition_transcript_lifecycle(
        &key_a,
        &TranscriptLifecycleGranularity::Turn {
            turn_id: "turn-e-a".to_string(),
        },
        TranscriptLifecycleTransition::DeleteRaw,
    )
    .unwrap();
    assert_eq!(
        rt_a.lookup_gateway_response_turn("resp-shared-id").unwrap(),
        None
    );
    assert_eq!(
        rt_b.lookup_gateway_response_turn("resp-shared-id").unwrap(),
        Some((key_b, "turn-e-b".to_string()))
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn v33_bug_f_delete_raw_with_transcript_attrs_is_atomic_without_attr_drift() {
    let (root, db, runtime) = fresh_runtime("bug-f");
    let key = conv_key("conv-bug-f");
    runtime
        .begin_turn(BeginTurnIntent {
            key: key.clone(),
            turn_id: "turn-f1".to_string(),
            parent_turn_id: None,
            supersedes_turn_id: None,
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            source: source(),
            actor: None,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: "记录一条带扩展属性的回合".to_string(),
                attachments: Vec::new(),
                steering: false,
                external_content: false,
                observed_at: 20_050,
                reply_to_item_id: None,
                actor: None,
            }],
            now_secs: 20_050,
        })
        .unwrap();
    runtime
        .finish_turn(FinishTurnIntent {
            key: key.clone(),
            turn_id: "turn-f1".to_string(),
            terminal_status: TurnTerminalStatus::Completed,
            execution_observation: None,
            learning_evidence: None,
            selection_receipt_id: None,
            now_secs: 20_051,
        })
        .unwrap();
    let attr_report = runtime
        .record_transcript_attrs(MemoryTranscriptAttrWriteRequest {
            memory_space_id: SPACE.to_string(),
            channel_id: CHANNEL.to_string(),
            conversation_id: "conv-bug-f".to_string(),
            attrs: vec![TranscriptAttrEnvelope {
                attr_id: "attr-f1".to_string(),
                target: TranscriptAttrTarget {
                    key: key.clone(),
                    scope: TranscriptAttrScope::Turn,
                    turn_id: "turn-f1".to_string(),
                    message_id: None,
                },
                key: "host.v33.audit_tag".to_string(),
                value_kind: TranscriptAttrValueKind::String,
                schema_ref: None,
                value: json!("v33-atomic-attr"),
                visibility: HostRefVisibility::HostUi,
                source: TranscriptAttrSource {
                    writer: "v33-test".to_string(),
                    source_kind: TranscriptAttrSourceKind::HostReported,
                    written_at: 20_052,
                    audit_reason: "bug-f test".to_string(),
                },
                governance: TranscriptAttrGovernance {
                    max_value_bytes: 256,
                    redaction_policy: TranscriptAttrRedactionPolicy::FollowTranscript,
                    export_allowed: false,
                },
                links: Vec::new(),
                created_at: 20_052,
                updated_at: 20_052,
            }],
            idempotency_key: None,
            dry_run: false,
        })
        .unwrap();
    assert_eq!(attr_report.accepted_attrs.len(), 1);
    runtime
        .transition_transcript_lifecycle(
            &key,
            &TranscriptLifecycleGranularity::Turn {
                turn_id: "turn-f1".to_string(),
            },
            TranscriptLifecycleTransition::DeleteRaw,
        )
        .unwrap();
    runtime
        .verify_transcript_raw_deleted(&key, "turn-f1")
        .unwrap();
    let snap = runtime.replay_harness().export_store_snapshot().unwrap();
    assert!(snap
        .json_docs
        .iter()
        .all(|d| d.namespace != "conversation_transcript_attr"));
    drop(runtime);
    let reopened = open_runtime(&db, SUBJECT, 20_060);
    reopened
        .verify_transcript_raw_deleted(&key, "turn-f1")
        .unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn v33_bug_g_archive_redacts_tool_observations_and_rejects_legacy_namespace() {
    let (root, _db, runtime) = fresh_runtime("bug-g");
    let key = conv_key("conv-bug-g");
    let unique_tail = "v33archivetail_7741";
    let long_body = format!(
        "{} {unique_tail} {}",
        "archive-prefix ".repeat(120),
        "archive-trailing ".repeat(1_500)
    );
    runtime
        .begin_turn(BeginTurnIntent {
            key: key.clone(),
            turn_id: "turn-g1".to_string(),
            parent_turn_id: None,
            supersedes_turn_id: None,
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            source: source(),
            actor: None,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            initial_items: vec![
                TranscriptItemInput::UserMessage {
                    text: long_body,
                    attachments: Vec::new(),
                    steering: false,
                    external_content: false,
                    observed_at: 20_070,
                    reply_to_item_id: None,
                    actor: None,
                },
                TranscriptItemInput::ToolResult {
                    call_id: "call-g1".to_string(),
                    tool_name: "secret_inspector".to_string(),
                    outcome: ToolResultOutcome::Succeeded,
                    output: "sensitive-tool-payload-991".to_string(),
                    summary: "sensitive-tool-summary-991".to_string(),
                    exit_code: Some(0),
                    external_content: true,
                    external_spill_hint: None,
                    observed_at: 20_071,
                    reply_to_item_id: None,
                    actor: None,
                },
            ],
            now_secs: 20_070,
        })
        .unwrap();
    runtime
        .finish_turn(FinishTurnIntent {
            key: key.clone(),
            turn_id: "turn-g1".to_string(),
            terminal_status: TurnTerminalStatus::Completed,
            execution_observation: None,
            learning_evidence: None,
            selection_receipt_id: None,
            now_secs: 20_072,
        })
        .unwrap();

    // 1. Public archive (ExcludePrivate) must exclude private transcript/tool observations
    //    and round-trip cleanly into a fresh SQLite runtime.
    let scope = MemoryArchiveScope::Subject {
        memory_space_id: SPACE.to_string(),
        mounted_subject_id: SUBJECT.to_string(),
    };
    let exported = runtime
        .export_memory_space(MemorySpaceExportRequest {
            scope: scope.clone(),
            private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        })
        .unwrap();
    let encoded = exported.archive.to_verified_bytes().unwrap();
    let wire_text = String::from_utf8_lossy(&encoded);
    assert!(
        !wire_text.contains("sensitive-tool-summary-991"),
        "public archive must redact/exclude raw tool_observations"
    );
    let (dst_root, _dst_db, dst_runtime) = fresh_runtime("bug-g-dst");
    dst_runtime
        .import_memory_space(MemorySpaceImportRequest {
            scope: scope.clone(),
            expected_private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
            archive: exported.archive,
        })
        .unwrap();

    // 2. IncludePrivate archive round-trips the BlobBacked turn & searchable tail index cleanly.
    let priv_exported = runtime
        .export_memory_space(MemorySpaceExportRequest {
            scope: scope.clone(),
            private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
        })
        .unwrap();
    assert!(!priv_exported
        .archive
        .contains_json_namespace("conversation_transcript"));
    let (priv_root, _priv_db, priv_dst) = fresh_runtime("bug-g-priv");
    priv_dst
        .import_memory_space(MemorySpaceImportRequest {
            scope,
            expected_private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
            archive: priv_exported.archive,
        })
        .unwrap();
    let search = priv_dst
        .search_transcripts(MemoryTranscriptSearchRequest {
            range: None,
            scope: MemoryTranscriptSearchScope::ExactConversation {
                channel_id: CHANNEL.to_string(),
                conversation_id: "conv-bug-g".to_string(),
            },
            query_text: unique_tail.to_string(),
            sort: TranscriptSearchSort::RelevanceThenObservedAt,
            lifecycle: TranscriptSearchLifecycle::ActiveOnly,
            limit: 8,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert_eq!(search.page.hits.len(), 1);

    // 3. Legacy `conversation_transcript` namespace is ForbiddenLegacy on snapshot import.
    let mut legacy_snap = runtime.replay_harness().export_store_snapshot().unwrap();
    legacy_snap.json_docs.push(StoreSnapshotJsonDoc {
        namespace: "conversation_transcript".to_string(),
        key: "legacy-turn-key".to_string(),
        value: json!({"turn_id": "legacy-turn-key"}),
    });
    let err = dst_runtime
        .replay_harness()
        .import_store_snapshot(&legacy_snap)
        .unwrap_err();
    assert!(
        format!("{err:?}").contains("conversation_transcript")
            || format!("{err:?}").contains("legacy")
            || format!("{err:?}").contains("forbidden"),
        "expected ForbiddenLegacy rejection for conversation_transcript, got {err:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&dst_root);
    let _ = std::fs::remove_dir_all(&priv_root);
}

#[test]
fn v33_bug_h_sqlite_tamper_on_turn_header_fails_closed_on_reopen() {
    let (root, db, runtime) = fresh_runtime("bug-h");
    let key = conv_key("conv-bug-h");
    runtime
        .begin_turn(BeginTurnIntent {
            key: key.clone(),
            turn_id: "turn-h1".to_string(),
            parent_turn_id: None,
            supersedes_turn_id: None,
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            source: source(),
            actor: None,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: "防篡改原始回合内容".to_string(),
                attachments: Vec::new(),
                steering: false,
                external_content: false,
                observed_at: 20_080,
                reply_to_item_id: None,
                actor: None,
            }],
            now_secs: 20_080,
        })
        .unwrap();
    runtime
        .finish_turn(FinishTurnIntent {
            key,
            turn_id: "turn-h1".to_string(),
            terminal_status: TurnTerminalStatus::Completed,
            execution_observation: None,
            learning_evidence: None,
            selection_receipt_id: None,
            now_secs: 20_081,
        })
        .unwrap();
    drop(runtime);

    // Tamper directly with the stored conversation_transcript_turn JSON in SQLite.
    let conn = rusqlite::Connection::open(&db).unwrap();
    let updated = conn
        .execute(
            "UPDATE bm_kv_rows SET value_json = json_set(value_json, '$.updated_at', 999999) \
             WHERE namespace = 'conversation_transcript_turn'",
            [],
        )
        .unwrap();
    assert_eq!(updated, 1);
    drop(conn);

    // Reopening the SQLite store (or reading/replaying the tampered turn) must fail closed.
    let cfg = StoreBackendConfig::sqlite(&db, native_profile()).unwrap();
    let reopen_res = MemoryStoreHandle::open(cfg);
    match reopen_res {
        Err(err) => {
            assert!(!err.to_string().is_empty());
        }
        Ok(handle) => {
            let rt = MemoryRuntime::builder()
                .identity(MemoryIdentity::new("v33-agent", OWNER).unwrap())
                .subject_id(SUBJECT)
                .scope(MemoryScope::new(CHANNEL, "conv-default").unwrap())
                .store(handle)
                .clock(Arc::new(FixedClock(20_090)))
                .capability_policy(MemoryCapabilityPolicy::strict_profile())
                .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
                .audit_sink(Arc::new(NoopMemoryAuditSink))
                .build()
                .unwrap();
            let replay_err = rt
                .replay_transcript(MemoryTranscriptReplayRequest {
                    memory_space_id: SPACE.to_string(),
                    channel_id: CHANNEL.to_string(),
                    conversation_id: "conv-bug-h".to_string(),
                    view: TranscriptReplayView::HostUi,
                    limit: 8,
                    cursor: None,
                })
                .unwrap_err();
            assert!(!replay_err.to_string().is_empty());
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}
