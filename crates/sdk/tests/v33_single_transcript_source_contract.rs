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
        .finish_turn(
            FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-a1".to_string(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: 20_003,
            },
            None,
        )
        .unwrap();
    let req_sha = format!("sha256:{}", "a".repeat(64));
    let ep_source = PerceptionEpisodeSourceRef {
        memory_space_id: SPACE.to_string(),
        subject_id: SUBJECT.to_string(),
        relationship_id: None,
        source: PerceptionSourceKey {
            subject_incarnation: 1,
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
                    duration_ms: None,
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
        .finish_turn(
            FinishTurnIntent {
                key,
                turn_id: "turn-b1".to_string(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: 20_014,
            },
            None,
        )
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
        .finish_turn(
            FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-d1".to_string(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: 20_031,
            },
            None,
        )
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
        rt.finish_turn(
            FinishTurnIntent {
                key: key.clone(),
                turn_id: tid.to_string(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: 20_042,
            },
            None,
        )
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
        .finish_turn(
            FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-f1".to_string(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: 20_051,
            },
            None,
        )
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
                    duration_ms: None,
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
        .finish_turn(
            FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-g1".to_string(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: 20_072,
            },
            None,
        )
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
        .finish_turn(
            FinishTurnIntent {
                key,
                turn_id: "turn-h1".to_string(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: 20_081,
            },
            None,
        )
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

fn v34_begin(key: &ConversationKey, id: &str) -> BeginTurnIntent {
    BeginTurnIntent {
        key: key.clone(),
        turn_id: id.into(),
        parent_turn_id: None,
        supersedes_turn_id: None,
        stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
        source: source(),
        actor: None,
        mounted_relationship_id: None,
        host_refs: Vec::new(),
        initial_items: vec![TranscriptItemInput::UserMessage {
            text: format!("private-{id}"),
            attachments: Vec::new(),
            steering: false,
            external_content: false,
            observed_at: 20_001,
            reply_to_item_id: None,
            actor: None,
        }],
        now_secs: 20_001,
    }
}
fn v34_finish(rt: &MemoryRuntime, key: &ConversationKey, id: &str) {
    rt.finish_turn(
        FinishTurnIntent {
            key: key.clone(),
            turn_id: id.into(),
            terminal_status: TurnTerminalStatus::Completed,
            execution_observation: None,
            learning_input: None,
            selection_receipt_id: None,
            now_secs: 20_003,
        },
        None,
    )
    .unwrap();
}

#[test]
fn v34_open_delete_atomic_and_reopen() {
    for request in [false, true] {
        for whole in [true, false] {
            for mixed in [false, true] {
                let (root, db, rt) = fresh_runtime(&format!("v34-{request}-{whole}-{mixed}"));
                let key = conv_key("open-delete");
                if mixed {
                    rt.begin_turn(v34_begin(&key, "old")).unwrap();
                    v34_finish(&rt, &key, "old");
                }
                let mut opening = v34_begin(&key, "open");
                opening.initial_items.push(TranscriptItemInput::ToolCall {
                    call_id: "orphan".into(),
                    tool_name: "read".into(),
                    arguments_json: "sensitive".repeat(5_000),
                    risk_level: None,
                    observed_at: 20_001,
                    reply_to_item_id: None,
                    actor: None,
                });
                let admitted = rt.begin_turn(opening).unwrap();
                assert_eq!(admitted.items[1].owned_blob_keys().len(), 1);
                let delete = || {
                    if request {
                        rt.request_transcript_lifecycle(bm_sdk::MemoryTranscriptLifecycleRequest {
                            memory_space_id: SPACE.into(),
                            channel_id: CHANNEL.into(),
                            conversation_id: key.conversation_id.clone(),
                            turn_id: (!whole).then(|| "open".into()),
                            transition: TranscriptLifecycleTransition::DeleteRaw,
                            reason: "erase".into(),
                        })
                        .unwrap()
                        .transcript
                        .affected_turns
                    } else {
                        let how = if whole {
                            TranscriptLifecycleGranularity::Conversation
                        } else {
                            TranscriptLifecycleGranularity::Turn {
                                turn_id: "open".into(),
                            }
                        };
                        rt.transition_transcript_lifecycle(
                            &key,
                            &how,
                            TranscriptLifecycleTransition::DeleteRaw,
                        )
                        .unwrap()
                        .affected_turns
                    }
                };
                assert_eq!(delete(), 1 + usize::from(mixed && whole));
                assert_eq!(delete(), 0);
                rt.verify_transcript_raw_deleted(&key, "open").unwrap();
                if mixed {
                    assert_eq!(rt.verify_transcript_raw_deleted(&key, "old").is_ok(), whole);
                }
                drop(rt);
                let rt = open_runtime(&db, SUBJECT, 20_005);
                rt.verify_transcript_raw_deleted(&key, "open").unwrap();
                let begin = rt.begin_turn(v34_begin(&key, "new")).unwrap();
                assert_eq!(begin.header.turn_seq, 2 + u64::from(mixed));
                v34_finish(&rt, &key, "new");
                drop(rt);
                let verification = MemoryStoreHandle::verify_sqlite(
                    &StoreBackendConfig::sqlite(&db, native_profile()).unwrap(),
                )
                .unwrap();
                assert!(verification.is_valid(), "{verification:#?}");
                std::fs::remove_dir_all(root).unwrap();
            }
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "v33_single_transcript_source_contract/sqlite_compaction.rs"]
mod sqlite_compaction;

#[test]
fn v34_spill_commitment_and_model_disclosure() {
    let (root, db, rt) = fresh_runtime("spill-v34");
    let key = conv_key("spill-direct");
    let ceiling = rt
        .runtime_budget()
        .transcript_governance_budget
        .tool_payload_blob_max_bytes;
    let output = format!("secret-start{}secret-end", "あ".repeat(ceiling / 3));
    let mut append = AppendTurnItemsIntent {
        key: key.clone(),
        turn_id: "spill".into(),
        append_op_id: "result".into(),
        items: vec![TranscriptItemInput::ToolResult {
            call_id: "call".into(),
            tool_name: "read".into(),
            outcome: ToolResultOutcome::Succeeded,
            summary: "safe-summary".into(),
            output,
            exit_code: None,
            duration_ms: None,
            external_content: false,
            external_spill_hint: Some("/tmp/private-hint".into()),
            observed_at: 20_002,
            reply_to_item_id: None,
            actor: None,
        }],
        perception_source_uses: vec![],
        external_content_manifest: None,
        now_secs: 20_002,
    };
    for k in [&key, &conv_key("spill-other")] {
        rt.begin_turn(v34_begin(k, "spill")).unwrap();
        append.key = k.clone();
        let report = rt.append_turn_items(append.clone()).unwrap();
        assert_eq!(report.items.len(), 1);
        assert!(report.items[0].owned_blob_keys().is_empty());
    }
    append.key = key.clone();
    drop(rt);
    let rt = open_runtime(&db, SUBJECT, 20_010);
    append.now_secs += 3;
    assert!(
        rt.append_turn_items(append.clone())
            .unwrap()
            .already_applied
    );
    if let TranscriptItemInput::ToolResult {
        external_spill_hint,
        ..
    } = &mut append.items[0]
    {
        *external_spill_hint = Some("/tmp/replaced".into());
    }
    assert!(rt.append_turn_items(append.clone()).is_err());
    append.append_op_id = "op-2".into();
    assert!(rt.append_turn_items(append).is_err());
    let retry = rt.begin_turn(v34_begin(&key, "spill")).unwrap();
    assert!(retry.already_committed);
    assert_eq!(retry.items.len(), 1);
    assert!(!serde_json::to_string(&retry)
        .unwrap()
        .contains("/tmp/private-hint"));
    v34_finish(&rt, &key, "spill");
    let view = |v| rt.read_turn_items_page(&key, "spill", None, 8, v).unwrap();
    let ui = view(TranscriptReplayView::HostUi);
    let item = ui.items_page.items.last().unwrap();
    assert!(serde_json::to_string(&ui).unwrap().contains("private-hint"));
    let model = serde_json::to_string(&view(TranscriptReplayView::ModelContext)).unwrap();
    assert!(model.contains("safe-summary"));
    for sentinel in ["secret-start", "secret-end", "private-hint"] {
        assert!(!model.contains(sentinel));
    }
    let target = TranscriptLifecycleGranularity::Item {
        turn_id: "spill".into(),
        item_id: item.item_id.clone(),
    };
    rt.transition_transcript_lifecycle(&key, &target, TranscriptLifecycleTransition::Mask)
        .unwrap();
    for v in [
        TranscriptReplayView::HostUi,
        TranscriptReplayView::ModelContext,
    ] {
        let masked = serde_json::to_string(&view(v)).unwrap();
        assert!(!masked.contains("safe-summary") && !masked.contains("private-hint"));
    }
    assert!(rt.begin_turn(v34_begin(&key, "spill")).is_err());
    assert!(rt
        .transition_transcript_lifecycle(&key, &target, TranscriptLifecycleTransition::Restore)
        .is_err());
    assert!(!serde_json::to_string(&view(TranscriptReplayView::HostUi))
        .unwrap()
        .contains("private-hint"));
    rt.transition_transcript_lifecycle(
        &key,
        &TranscriptLifecycleGranularity::Item {
            turn_id: "spill".into(),
            item_id: item.item_id.clone(),
        },
        TranscriptLifecycleTransition::DeleteRaw,
    )
    .unwrap();
    rt.verify_transcript_raw_deleted(&key, "spill").unwrap();
    let serialized = serde_json::to_string(&view(TranscriptReplayView::ModelContext)).unwrap();
    assert!(!serialized.contains("safe-summary"));
    drop(rt);
    let reopened = open_runtime(&db, SUBJECT, 20_020);
    reopened
        .verify_transcript_raw_deleted(&key, "spill")
        .unwrap();
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn v34_transcript_ownership_checked_before_interrupt_read_and_erase() {
    let (root, db, rt) = fresh_runtime("v34-ownership");
    let key = conv_key("owners");
    let blank = bm_sdk::CreateConversationIntent {
        key: conv_key("reserved"),
        title: Some("before-first-turn".into()),
        external_thread_id: None,
        now_secs: 20000,
    };
    rt.create_conversation(blank.clone()).unwrap();
    let blank_report = rt
        .transition_transcript_lifecycle(
            &blank.key,
            &TranscriptLifecycleGranularity::Conversation,
            TranscriptLifecycleTransition::DeleteRaw,
        )
        .unwrap();
    assert_eq!(
        (blank_report.affected_turns, blank_report.affected_items),
        (0, 0)
    );
    let mut forged = v34_begin(&key, "rejected");
    forged.mounted_relationship_id = Some("forged-edge".into());
    assert!(rt.begin_turn(forged).is_err());
    rt.begin_turn(v34_begin(&key, "protected")).unwrap();
    rt.bind_gateway_response_turn("protected-response", &key, "protected")
        .unwrap();
    let scoped = rt.scoped_runtime().clone();
    drop(rt);
    for delegated in [true, false] {
        let mut other = scoped.clone();
        if delegated {
            other.actor_subject_id = bm_sdk::primary_human_subject_id(OWNER);
        } else {
            other.relationship_scope = Some(bm_core::memory::RelationshipScope {
                relationship_id: "other".into(),
                channel: CHANNEL.into(),
                conversation_id: Some(key.conversation_id.clone()),
            });
        }
        let handle =
            MemoryStoreHandle::open(StoreBackendConfig::sqlite(&db, native_profile()).unwrap())
                .unwrap();
        let outsider = MemoryRuntime::builder()
            .identity(MemoryIdentity::new("v33-agent", OWNER).unwrap())
            .subject_id(SUBJECT)
            .scope(MemoryScope::new(CHANNEL, "conv-default").unwrap())
            .scoped_runtime(other)
            .store(handle)
            .build()
            .unwrap();
        let mut interrupt = v34_begin(&key, "intruder");
        interrupt.stale_open_turn_policy = StaleOpenTurnPolicy::AutoInterrupt;
        assert!(outsider.begin_turn(interrupt).is_err());
        assert!(outsider.read_conversation_meta(&key).is_err());
        assert!(outsider
            .update_conversation_meta(bm_sdk::UpdateConversationMetaIntent {
                key: key.clone(),
                title: Some(Some("hijack".into())),
                lifecycle: None,
                external_thread_id: None,
                now_secs: 20003
            })
            .is_err());
        assert!(outsider.read_conversation_meta(&blank.key).is_err());
        assert!(outsider.create_conversation(blank.clone()).is_err());
        assert!(outsider
            .begin_turn(v34_begin(&blank.key, "hijack"))
            .is_err());
        assert!(outsider
            .list_conversations(bm_sdk::MemoryConversationListRequest {
                channel_id: None,
                view: TranscriptReplayView::HostUi,
                lifecycle: bm_sdk::TranscriptCatalogLifecycle::ActiveOnly,
                limit: 10,
                cursor: None
            })
            .unwrap()
            .page
            .conversations
            .is_empty());
        assert!(outsider
            .bind_gateway_response_turn("attacker", &key, "protected")
            .is_err());
        assert_eq!(
            outsider
                .lookup_gateway_response_turn("protected-response")
                .unwrap(),
            None
        );
        assert!(outsider
            .read_turn_items_page(&key, "protected", None, 8, TranscriptReplayView::HostUi)
            .is_err());
        assert!(outsider
            .transition_transcript_lifecycle(
                &key,
                &TranscriptLifecycleGranularity::Conversation,
                TranscriptLifecycleTransition::DeleteRaw
            )
            .is_err());
        assert!(outsider
            .request_transcript_lifecycle(bm_sdk::MemoryTranscriptLifecycleRequest {
                memory_space_id: SPACE.into(),
                channel_id: CHANNEL.into(),
                conversation_id: key.conversation_id.clone(),
                turn_id: Some("protected".into()),
                transition: TranscriptLifecycleTransition::DeleteRaw,
                reason: "foreign".into()
            })
            .is_err());
    }
    let rt = open_runtime(&db, SUBJECT, 20_010);
    let view = rt
        .read_turn_items_page(&key, "protected", None, 8, TranscriptReplayView::HostUi)
        .unwrap();
    assert!(view.header.turn_phase.is_open());
    assert_eq!(view.items_page.items.len(), 1);
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn v34_recreated_mounted_subject_gets_fresh_turn_and_durable_receipt() {
    use bm_sdk::{
        MemoryMutationOperationIdentity, MemoryMutationOperationKind, SubjectLifecycleState,
    };
    let (root, db, rt) = fresh_runtime("recreation");
    let key = conv_key("conv-default");
    let compact = || bm_sdk::MemoryConversationCompactionRequest {
        key: key.clone(),
        through_sequence: 1,
        request_governance: false,
        operation: MemoryMutationOperationIdentity::new(
            "compact-both",
            SPACE,
            SUBJECT,
            SUBJECT,
            MemoryMutationOperationKind::ConversationCompaction,
        )
        .unwrap(),
    };
    let op = || {
        MemoryMutationOperationIdentity::new(
            "same-op",
            SPACE,
            SUBJECT,
            SUBJECT,
            MemoryMutationOperationKind::BeginTurn,
        )
        .unwrap()
    };
    let bad = MemoryMutationOperationIdentity::new(
        "same-op",
        SPACE,
        SUBJECT,
        bm_sdk::primary_human_subject_id(OWNER),
        MemoryMutationOperationKind::BeginTurn,
    )
    .unwrap();
    assert!(rt.begin_turn_durable(v34_begin(&key, "same"), bad).is_err());
    let prior = rt
        .begin_turn_durable(v34_begin(&key, "same"), op())
        .unwrap();
    assert_eq!(prior.receipt.identity.mounted_incarnation(), 1);
    v34_finish(&rt, &key, "same");
    let old_checkpoint = rt.compact_conversation(compact()).unwrap();
    let archive_scope = MemoryArchiveScope::subject(SPACE, SUBJECT).unwrap();
    let policy = MemorySpacePrivateMaterialPolicy::IncludePrivate;
    let export = || MemorySpaceExportRequest {
        scope: archive_scope.clone(),
        private_material_policy: policy,
    };
    let first_archive = rt.export_memory_space(export()).unwrap().archive;
    drop(rt);
    let store = MemoryStoreHandle::open(StoreBackendConfig::sqlite(&db, native_profile()).unwrap())
        .unwrap();
    let mount = || {
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("v33-agent", OWNER).unwrap())
            .subject_id(SUBJECT)
            .scope(MemoryScope::new(CHANNEL, "conv-default").unwrap())
            .store(store.clone())
            .build()
            .unwrap()
    };
    let stale = mount();
    let current = store.subject_authority_root(SPACE).unwrap().unwrap();
    let id = current.registry.active_ref(SUBJECT).unwrap();
    let original = current.registry.subject(SUBJECT).unwrap().clone();
    let mut retired = original.clone();
    retired.lifecycle_state = SubjectLifecycleState::Retired;
    let mut rows = current.registry.clone();
    rows.upsert_subject(retired).unwrap();
    let retired = store
        .compare_exchange_subject_registry(&current, rows)
        .unwrap();
    let mut rows = retired.registry.clone();
    rows.recreate_subject(&id, original).unwrap();
    store
        .compare_exchange_subject_registry(&retired, rows)
        .unwrap();
    assert!(stale
        .read_turn_items_page(&key, "same", None, 2, TranscriptReplayView::HostUi)
        .is_err());
    assert!(stale
        .begin_turn_durable(v34_begin(&key, "same"), op())
        .is_err());
    assert!(stale.read_conversation_meta(&key).is_err());
    assert!(stale.lookup_gateway_response_turn("any").is_err());
    let current = mount();
    assert_eq!(current.subject_id(), SUBJECT);
    assert!(current
        .read_turn_items_page(&key, "same", None, 2, TranscriptReplayView::HostUi)
        .is_err());
    let mut begin = v34_begin(&key, "same");
    if let TranscriptItemInput::UserMessage { text, .. } = &mut begin.initial_items[0] {
        *text = "new-generation".into();
    }
    assert!(current
        .begin_turn_durable(begin.clone(), prior.receipt.identity.clone())
        .is_err());
    let fresh = current.begin_turn_durable(begin.clone(), op()).unwrap();
    assert!(!fresh.replayed);
    assert_eq!(fresh.receipt.identity.mounted_incarnation(), 2);
    assert_ne!(
        prior.receipt.identity.storage_key(),
        fresh.receipt.identity.storage_key()
    );
    assert!(current.begin_turn_durable(begin, op()).unwrap().replayed);
    v34_finish(&current, &key, "same");
    let checkpoint = current.compact_conversation(compact()).unwrap();
    assert!(!checkpoint.replayed);
    assert_eq!(checkpoint.receipt.identity.mounted_incarnation(), 2);
    assert_ne!(
        checkpoint.receipt.identity.storage_key(),
        old_checkpoint.receipt.identity.storage_key()
    );
    assert!(current.compact_conversation(compact()).unwrap().replayed);
    assert!(stale
        .transition_transcript_lifecycle(
            &key,
            &TranscriptLifecycleGranularity::Conversation,
            TranscriptLifecycleTransition::DeleteRaw
        )
        .is_err());
    drop((current, stale, store));
    let current = open_runtime(&db, SUBJECT, 20_009);
    let view = current
        .read_turn_items_page(&key, "same", None, 2, TranscriptReplayView::HostUi)
        .unwrap();
    let json = serde_json::to_string(&view).unwrap();
    assert!(json.contains("new-generation") && !json.contains("private-same"));
    let exported = current.export_memory_space(export()).unwrap().archive;
    assert_ne!(first_archive.root().scope, exported.root().scope);
    let encoded = exported.to_verified_bytes().unwrap();
    let payload = String::from_utf8_lossy(&encoded);
    assert!(payload.contains("new-generation") && !payload.contains("private-same"));
    let envelope: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
    let events = envelope["snapshot"]["events"].as_array().unwrap();
    let owner = exported.root().scope.mounted_subject_id().unwrap();
    assert!(!events.is_empty());
    for event in events {
        assert_eq!(event["scope"]["subject_id"], owner);
        assert_eq!(
            event["scope"]["physical_owning_scope"]["mounted_subject_id"],
            owner
        );
    }
    let original_events = || {
        current
            .replay_harness()
            .export_store_snapshot()
            .unwrap()
            .events
            .into_iter()
            .filter(|e| e.scope.subject_id == SUBJECT)
            .collect::<Vec<_>>()
    };
    let untouched = original_events();
    assert!(!untouched.is_empty());
    let restore = |archive| MemorySpaceImportRequest {
        scope: archive_scope.clone(),
        expected_private_material_policy: policy,
        archive,
    };
    assert!(current.import_memory_space(restore(first_archive)).is_err());
    current.import_memory_space(restore(exported)).unwrap();
    assert_eq!(original_events(), untouched);
    let stream = root.join("current.archive");
    let restored = root.join("restored.sqlite3");
    current
        .export_memory_space_stream(export(), &stream, |_| std::ops::ControlFlow::Continue(()))
        .unwrap();
    current
        .restore_memory_space_stream_to_new_sqlite(
            archive_scope.clone(),
            policy,
            &stream,
            &restored,
            |_| std::ops::ControlFlow::Continue(()),
        )
        .unwrap();
    drop(current);
    let replay = open_runtime(&restored, SUBJECT, 20_020);
    let view = replay
        .read_turn_items_page(&key, "same", None, 2, TranscriptReplayView::HostUi)
        .unwrap();
    let payload = serde_json::to_string(&view).unwrap();
    assert!(payload.contains("new-generation") && !payload.contains("private-same"));
    drop(replay);
    std::fs::remove_dir_all(root).unwrap();
}
