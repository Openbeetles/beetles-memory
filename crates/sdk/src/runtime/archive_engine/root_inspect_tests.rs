//! Equivalence, transcript-blob fail-closed, oversized-store, capability, and SQLite
//! concurrency tests for `inspect_memory_space_archive_root`.

use std::sync::{Arc, Mutex};

use bm_core::memory::{
    canonical_recall_evidence_group, default_memory_space_id,
    governed_evidence_document_content_digest, relationship_scope, AssistantMessageSettlement,
    BeginTurnIntent, CanonicalTurnDelta, ConversationKey, ConversationScope, FinishTurnIntent,
    GovernedEvidenceDocumentChunk, GovernedEvidenceDocumentDraft,
    GovernedEvidenceDocumentSourceKind, IngressKind, LongTermMemoryKind, LongTermMemoryQuery,
    MemoryCandidateContent, MemoryCandidateSemanticDecision, MemoryCandidateSemanticJudgment,
    MemoryCandidateTarget, MemoryEvidenceAuthority, MemoryGovernancePolicyMutation,
    MemoryGovernanceSelector, MemoryGovernanceSuppressionDuration, MemoryLongTermControlView,
    MemoryMutationOperationKind, MemoryPrivacyClass, MemorySemanticJudgmentSource,
    MemorySubjectVisibilityPolicy, MemoryTurnDeliveryStatus, MemoryTurnProtocol, MemoryTurnSource,
    MemoryWriteCandidate, PerceptionCapabilitySnapshot, PerceptionCapabilityState,
    PerceptionInputEnvelope, PerceptionModality, PerceptionRetentionCeiling, PerceptionScope,
    PerceptionSource, PerceptionSourceKey, PerceptionSourceKind, PerceptionSourceRef,
    PerceptionTime, PostTurnLearningInputV3, StaleOpenTurnPolicy, SubjectScopedRuntime,
    ToolResultOutcome, TranscriptAssistantMessage, TranscriptInputMessage, TranscriptItemInput,
    TurnTerminalStatus, VisualCaptureContext, VisualCaptureForm, VisualDeviceUse, VisualImage,
    VisualInput, VisualMediaUnit, MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::Error;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::ops::{
    MemoryArchiveScope, MemoryEvidenceDocumentMutation, MemoryLongTermListRequest,
    MemoryLongTermPolicyRequest, MemorySpaceExportRequest, MemorySpacePrivateMaterialPolicy,
    MemoryTurnFinalizeRequest, MemoryWriteRequest,
};
use crate::runtime::scoped_adapters::ScopedStoragePlatform;
use crate::storage::config::StoreBackendConfig;
use crate::storage::schema::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE;
use crate::storage::types::{
    MemoryStoreEvent, MemoryStoreEventKind, Mutation, StoreEventScope, WriteBatch, WritePrivilege,
};
use crate::{
    BeetleVisualInferenceClient, BeetleVisualInferenceRequest, BeetleVisualInferenceResponse,
    HostSentVisualPart, HostVisualDeliveryReceipt, MemoryAuditEvent, MemoryAuditSink,
    MemoryCapabilityPolicy, MemoryIdentity, MemoryPrivacyPolicy, MemoryRuntime, MemoryScope,
    MemoryStoreHandle, PressureLevel, ProviderVisualDeliveryPacket, ProviderVisualWireRole,
    RuntimeLifecycleModeInput, VisualInferenceAuthorization, VisualMemoryObservationDecision,
    VisualSourceAuthorization, VisualToolRegistrySnapshot, VisualTurnPosition,
};

use super::portable_ops::export_memory_space;
use super::root_inspect::inspect_memory_space_archive_root;
use super::tests::{make_event, make_receipt, native_profile, temp_dir};

#[derive(Default)]
struct AuditRecorder(Mutex<Vec<String>>);

impl MemoryAuditSink for AuditRecorder {
    fn record(&self, event: MemoryAuditEvent) {
        self.0.lock().unwrap().push(event.operation);
    }
}

struct StaticVisualClient;

impl BeetleVisualInferenceClient for StaticVisualClient {
    fn infer(
        &mut self,
        request: &BeetleVisualInferenceRequest,
    ) -> bm_core::Result<BeetleVisualInferenceResponse> {
        let body = b"root-inspect-visual-req".to_vec();
        Ok(BeetleVisualInferenceResponse {
            recipient_id: request.recipient_id.clone(),
            request_commitment: request.request_commitment.clone(),
            sent_request_body: body.clone(),
            ordered_sent_parts: request
                .media_parts
                .iter()
                .enumerate()
                .map(|(index, part)| HostSentVisualPart {
                    input_id: part.input_id.clone(),
                    source_key: part.source_key.clone(),
                    ordinal: part.ordinal,
                    step_id: part.step_id.clone(),
                    message_index: index,
                    content_index: 0,
                    wire_role: ProviderVisualWireRole::User,
                    synthetic_user_role: true,
                    parent_sha256: part.sha256.clone(),
                    sent_bytes: part.bytes().to_vec(),
                    transform_steps: Vec::new(),
                })
                .collect(),
            response_request_sha256: format!("sha256:{:x}", Sha256::digest(&body)),
            response_body: json!({
                "description": "User wore a red jacket near the workbench.",
                "search_terms": ["red jacket"],
                "uncertainty": "low",
                "visible_person_count": 1,
                "third_party_or_visitor_present": false,
                "conflicting_identity_evidence": false,
                "sensitivity": "ordinary",
                "minor_present": false,
                "sensitive_document_present": false,
                "memory_worthy": true,
                "needs_revisit": true
            })
            .to_string()
            .into_bytes(),
        })
    }
}

fn tiny_png() -> Vec<u8> {
    "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d49444154789c63f8cfc0f01f00050001ff89993d1d0000000049454e44ae426082"
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

fn build_runtime(
    platform: &ScopedStoragePlatform,
    audit: Arc<AuditRecorder>,
    capability: MemoryCapabilityPolicy,
) -> MemoryRuntime {
    let scoped = SubjectScopedRuntime {
        memory_space_id: default_memory_space_id("owner-ri"),
        mounted_subject_id: "subject-ri".into(),
        actor_subject_id: "subject-ri".into(),
        agent_id: "agent-ri".into(),
        relationship_scope: Some(relationship_scope(
            "subject-ri",
            "llm.gateway",
            "chat-ri",
            Some("chat-ri".into()),
        )),
        projection_policy: "subject_aware_default".into(),
        write_policy: "subject_candidate_then_space_governance".into(),
    };
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-ri", "owner-ri").unwrap())
        .subject_id("subject-ri")
        .scoped_runtime(scoped)
        .scope(MemoryScope::new("llm.gateway", "chat-ri").unwrap())
        .store(MemoryStoreHandle::from_platform(platform.clone()))
        .capability_policy(capability)
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .space_knowledge_write_allowed(true)
        .audit_sink(audit)
        .build()
        .unwrap()
}

fn seed_ltm_candidate(
    runtime: &MemoryRuntime,
    candidate_id: &str,
    topic: &str,
    body: &str,
    privacy: MemoryPrivacyClass,
) {
    let target = MemoryCandidateTarget::LongTermMemory {
        kind: LongTermMemoryKind::Project,
        topic: topic.into(),
    };
    runtime
        .write(MemoryWriteRequest::Candidates {
            candidates: vec![MemoryWriteCandidate {
                candidate_id: candidate_id.into(),
                authority: MemoryEvidenceAuthority::UserAsserted,
                target: target.clone(),
                long_term_subject_visibility: Some(MemorySubjectVisibilityPolicy::AllSubjects),
                privacy,
                content: MemoryCandidateContent::Text {
                    topic: topic.into(),
                    body: body.into(),
                    keywords: vec![topic.into()],
                },
                evidence_refs: vec![format!("ref:{candidate_id}")],
                canonical_entities: Vec::new(),
                semantic_judgment: Some(MemoryCandidateSemanticJudgment {
                    source: MemorySemanticJudgmentSource::LlmGovernance,
                    decision: MemoryCandidateSemanticDecision::Accept,
                    governed_target: Some(target),
                    reason: "test_accept".into(),
                }),
                governed_evidence_refs: Vec::new(),
            }],
        })
        .expect("seed LTM candidate");
}

fn seed_evidence_doc(
    runtime: &MemoryRuntime,
    document_id: &str,
    body: &str,
    privacy: MemoryPrivacyClass,
) {
    let source_locator = format!("opaque://root-inspect/{document_id}");
    let canonical_evidence_group =
        canonical_recall_evidence_group(&format!("root-inspect:{document_id}"));
    let chunks = vec![GovernedEvidenceDocumentChunk {
        identity: format!("section:{document_id}"),
        ordinal: 0,
        body: body.into(),
    }];
    let content_digest = governed_evidence_document_content_digest(
        &source_locator,
        &canonical_evidence_group,
        None,
        body,
        &chunks,
    );
    runtime
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: Box::new(GovernedEvidenceDocumentDraft {
                    memory_space_id: runtime.memory_space_id().into(),
                    mounted_subject_id: runtime.subject_id().into(),
                    document_id: document_id.into(),
                    scope: Default::default(),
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
                    body: body.into(),
                    chunks,
                    content_digest,
                    authority: MemoryEvidenceAuthority::WorldObservation,
                    privacy,
                    observed_at: 1_800_000_000,
                }),
            }],
        })
        .expect("seed governed evidence doc");
}

fn seed_visual_derived_ltm(runtime: &MemoryRuntime) {
    let host = runtime
        .register_perception_host("host-ri", Some("cam-dev".into()))
        .unwrap();
    runtime
        .register_visual_tool_snapshot(
            &host,
            VisualToolRegistrySnapshot::new(
                PerceptionCapabilitySnapshot {
                    host_id: "host-ri".into(),
                    device_id: "cam-dev".into(),
                    sensor_id: "cam".into(),
                    tool_id: "cam-tool".into(),
                    tool_registry_revision: 1,
                    authorization_generation: 1,
                    state: PerceptionCapabilityState::Available,
                    unavailable_reason: None,
                    visual_forms: vec![VisualCaptureForm::Image],
                },
                PerceptionRetentionCeiling::DurableMedia,
                true,
            ),
        )
        .unwrap();
    let src_key = PerceptionSourceKey {
        subject_incarnation: 1,
        host_id: "host-ri".into(),
        device_id: Some("cam-dev".into()),
        source_id: "cam-src-1".into(),
        source_generation: 1,
    };
    let now_ms = 1_800_000_000_000_u64;
    let input = PerceptionInputEnvelope {
        input_id: "vis-in-1".into(),
        modality: PerceptionModality::Visual,
        source: PerceptionSource {
            key: src_key.clone(),
            kind: PerceptionSourceKind::HostVisualObservation,
            source_ref: PerceptionSourceRef::Sensor {
                sensor_id: "cam".into(),
            },
        },
        scope: PerceptionScope {
            memory_space_id: runtime.memory_space_id().into(),
            subject_id: runtime.subject_id().into(),
            relationship_id: Some(
                relationship_scope(
                    runtime.subject_id(),
                    "llm.gateway",
                    "chat-ri",
                    Some("chat-ri".into()),
                )
                .relationship_id,
            ),
            session_id: "chat-ri".into(),
            turn_id: Some("turn-vis-1".into()),
            step_id: None,
        },
        time: PerceptionTime {
            observed_at_unix_ms: Some(now_ms),
            presented_at_unix_ms: now_ms,
        },
        revoke_epoch: 0,
        payload: VisualInput::Image(VisualImage {
            media: VisualMediaUnit::new("image/png", tiny_png()).unwrap(),
            width: 1,
            height: 1,
            derivation: None,
        }),
    };
    runtime
        .authorize_visual_source(
            &host,
            VisualSourceAuthorization {
                source_key: src_key.clone(),
                source_kind: PerceptionSourceKind::HostVisualObservation,
                revoke_epoch: 0,
                authorization_generation: 1,
                retention_ceiling: PerceptionRetentionCeiling::DurableMedia,
                user_consent_attested: true,
                user_attachment: None,
                audio_free_video_sha256: None,
            },
        )
        .unwrap();
    let capture_ctx = VisualCaptureContext::new(
        src_key.clone(),
        VisualDeviceUse::PersonalSingleUser,
        true,
        Some("turn-vis-1".into()),
        Some(now_ms),
        now_ms,
    )
    .unwrap();
    runtime
        .submit_visual_input(
            &host,
            input,
            PerceptionRetentionCeiling::DurableMedia,
            VisualTurnPosition::BeforeFirstAssistant,
            Some(capture_ctx),
        )
        .unwrap();
    let packet: ProviderVisualDeliveryPacket = runtime
        .append_visual_delivery(&host, "turn-vis-1", 0)
        .unwrap()
        .unwrap();
    let req_body = b"host-final-request".to_vec();
    let req_sha = format!("sha256:{:x}", Sha256::digest(&req_body));
    runtime
        .attest_visual_delivery(
            &host,
            HostVisualDeliveryReceipt {
                packet_id: packet.packet_id.clone(),
                turn_id: packet.turn_id.clone(),
                final_request_sha256: req_sha.clone(),
                final_request_body: req_body,
                ordered_parts: packet
                    .parts
                    .iter()
                    .enumerate()
                    .map(|(index, part)| HostSentVisualPart {
                        input_id: part.input_id.clone(),
                        source_key: part.source_key.clone(),
                        ordinal: part.ordinal,
                        step_id: part.step_id.clone(),
                        message_index: index,
                        content_index: 0,
                        wire_role: ProviderVisualWireRole::User,
                        synthetic_user_role: true,
                        parent_sha256: part.sha256.clone(),
                        sent_bytes: part.bytes().to_vec(),
                        transform_steps: Vec::new(),
                    })
                    .collect(),
            },
        )
        .unwrap();
    runtime
        .record_visual_provider_response(&host, &packet.packet_id, &req_sha, b"ok".to_vec())
        .unwrap();
    runtime
        .authorize_visual_inference(
            &host,
            "vis-in-1",
            VisualInferenceAuthorization {
                recipient_id: "vision-provider".into(),
                source_key: src_key,
                media_sha256: packet.parts.iter().map(|p| p.sha256.clone()).collect(),
                authorization_generation: 1,
                user_consent_attested: true,
            },
        )
        .unwrap();
    assert_eq!(
        runtime
            .infer_visual_for_memory("vis-in-1", &mut StaticVisualClient)
            .unwrap(),
        VisualMemoryObservationDecision::MediaCandidate
    );
    runtime
        .finalize_turn(MemoryTurnFinalizeRequest {
            turn: CanonicalTurnDelta {
                turn_id: "turn-vis-1".into(),
                conversation: ConversationScope {
                    channel: "llm.gateway".into(),
                    chat_id: "chat-ri".into(),
                    conversation_id: Some("chat-ri".into()),
                },
                subject: runtime.subject_id().into(),
                delivery_status: MemoryTurnDeliveryStatus::Delivered,
                source: MemoryTurnSource {
                    ingress: IngressKind::User,
                    channel: "llm.gateway".into(),
                    provider: Some("local".into()),
                    protocol: MemoryTurnProtocol::OllamaChat,
                    endpoint: Some("/api/chat".into()),
                    model_alias: Some("vision".into()),
                    model_resolved: Some("vision".into()),
                    request_id: Some("req-vis-1".into()),
                    client_conversation_hint: Some("chat-ri".into()),
                },
                actor: None,
                input_messages: vec![TranscriptInputMessage::user("check camera")],
                assistant_messages: vec![TranscriptAssistantMessage::complete(
                    TranscriptInputMessage::assistant("I saw the red jacket."),
                )],
                tool_observations: Vec::new(),
                external_content_used: false,
                candidate_ids: Vec::new(),
            },
            learning: PostTurnLearningInputV3::empty(),
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();
    let ltms = runtime
        .list_long_term_memory(MemoryLongTermListRequest {
            query: LongTermMemoryQuery {
                limit: 16,
                ..LongTermMemoryQuery::default()
            },
            cursor: None,
            limit: 16,
            view: MemoryLongTermControlView::HostUi,
        })
        .unwrap()
        .records;
    assert!(
        ltms.iter()
            .any(|entry| !entry.record.perception_sources.is_empty()),
        "expected visual-derived LTM to be formed"
    );
}

#[test]
fn inspect_matches_export_for_rich_subject_and_shared_program_scopes() {
    let dir = temp_dir("rich-matrix");
    let backends: Vec<(&str, StoreBackendConfig)> = vec![
        (
            "memory",
            StoreBackendConfig::in_memory(native_profile()).unwrap(),
        ),
        #[cfg(feature = "sqlite-store")]
        (
            "sqlite",
            StoreBackendConfig::sqlite(dir.join("rich.sqlite3"), native_profile()).unwrap(),
        ),
    ];
    for (label, cfg) in backends {
        let platform = ScopedStoragePlatform::open(cfg).unwrap();
        let audit = Arc::new(AuditRecorder::default());
        let runtime = build_runtime(
            &platform,
            audit.clone(),
            MemoryCapabilityPolicy::strict_profile(),
        );
        let space = runtime.memory_space_id().to_string();
        let subject = runtime.subject_id().to_string();

        // Public LTM, private LTM, LTM control policy, visual-derived LTM, and public/private evidence.
        seed_ltm_candidate(
            &runtime,
            "ltm-pub",
            "public-topic",
            "Public project specification.",
            MemoryPrivacyClass::SharedWithSubject,
        );
        seed_ltm_candidate(
            &runtime,
            "ltm-priv",
            "private-topic",
            "Private diary secret.",
            MemoryPrivacyClass::PrivateGarden,
        );
        runtime
            .mutate_memory_governance_policy(
                "root-inspect-policy-1",
                MemoryLongTermPolicyRequest {
                    operation: MemoryGovernancePolicyMutation::Suppress {
                        selector: MemoryGovernanceSelector {
                            memory_space_id: Some(space.clone()),
                            subject_id: Some(subject.clone()),
                            kind: Some(LongTermMemoryKind::Preference),
                            topic_pattern: Some("suppressed-*".into()),
                            source_chat_id: None,
                            source_scope: None,
                        },
                        duration: MemoryGovernanceSuppressionDuration::UntilManualResume,
                    },
                    reason: "policy_test".into(),
                    dry_run: false,
                    mode_input: RuntimeLifecycleModeInput::default(),
                },
            )
            .unwrap();
        seed_visual_derived_ltm(&runtime);
        seed_evidence_doc(
            &runtime,
            "ev-pub",
            "Public evidence body for facet and graph.",
            MemoryPrivacyClass::SharedWithSubject,
        );

        // Open v32 turn + mixed mutation receipts + subject and shared-program events.
        let conv = ConversationKey::new(&space, "llm.gateway", "conv-open").unwrap();
        runtime
            .begin_turn(BeginTurnIntent {
                key: conv,
                turn_id: "turn-open-1".into(),
                initial_items: vec![TranscriptItemInput::UserMessage {
                    text: "open turn in progress".into(),
                    attachments: Vec::new(),
                    steering: false,
                    observed_at: 1_800_000_010,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                }],
                stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
                parent_turn_id: None,
                supersedes_turn_id: None,
                actor: None,
                source: MemoryTurnSource {
                    ingress: IngressKind::User,
                    channel: "llm.gateway".into(),
                    provider: None,
                    protocol: MemoryTurnProtocol::Native,
                    endpoint: None,
                    model_alias: None,
                    model_resolved: None,
                    request_id: None,
                    client_conversation_hint: None,
                },
                mounted_relationship_id: None,
                host_refs: Vec::new(),
                now_secs: 1_800_000_010,
            })
            .unwrap();

        let pub_rcpt = make_receipt(
            "rcpt-pub",
            &space,
            &subject,
            MemoryMutationOperationKind::Write,
            'a',
        );
        let priv_rcpt = make_receipt(
            "rcpt-priv",
            &space,
            &subject,
            MemoryMutationOperationKind::AppendTurnItems,
            'b',
        );
        let prot_rcpt = make_receipt(
            "rcpt-prot",
            &space,
            &subject,
            MemoryMutationOperationKind::SoulProvision,
            'c',
        );
        platform
            .storage()
            .commit(
                WriteBatch::new("seed-receipts-and-events")
                    .with_privilege(WritePrivilege::NonproductionTamper)
                    .with_mutation(Mutation::PutJson {
                        namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
                        key: pub_rcpt.identity.storage_key(),
                        value: serde_json::to_value(&pub_rcpt).unwrap(),
                    })
                    .with_mutation(Mutation::PutJson {
                        namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
                        key: priv_rcpt.identity.storage_key(),
                        value: serde_json::to_value(&priv_rcpt).unwrap(),
                    })
                    .with_mutation(Mutation::PutJson {
                        namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
                        key: prot_rcpt.identity.storage_key(),
                        value: serde_json::to_value(&prot_rcpt).unwrap(),
                    })
                    .with_mutation(Mutation::AppendEvent(make_event(
                        "ev-subj-pub",
                        &space,
                        &subject,
                        "world_sense",
                        "ws-1",
                    )))
                    .with_mutation(Mutation::AppendEvent(
                        MemoryStoreEvent::new(
                            "ev-shared-1",
                            MemoryStoreEventKind::RuntimeLifecycle,
                            StoreEventScope::system("boot")
                                .with_memory_space(&space)
                                .with_shared_program(),
                            1_800_000_020,
                        )
                        .with_plane("runtime_lifecycle")
                        .with_record_key("boot"),
                    )),
            )
            .unwrap();

        let subject_scope = MemoryArchiveScope::subject(&space, &subject).unwrap();
        let shared_scope = MemoryArchiveScope::shared_program(&space).unwrap();
        audit.0.lock().unwrap().clear();

        for (scope, policy) in [
            (
                subject_scope.clone(),
                MemorySpacePrivateMaterialPolicy::ExcludePrivate,
            ),
            (
                subject_scope.clone(),
                MemorySpacePrivateMaterialPolicy::IncludePrivate,
            ),
            (
                shared_scope.clone(),
                MemorySpacePrivateMaterialPolicy::ExcludePrivate,
            ),
            (
                shared_scope.clone(),
                MemorySpacePrivateMaterialPolicy::IncludePrivate,
            ),
        ] {
            let req = MemorySpaceExportRequest {
                scope: scope.clone(),
                private_material_policy: policy,
            };
            let inspected = runtime
                .inspect_memory_space_archive_root(req.clone())
                .unwrap_or_else(|e| panic!("{label} inspect {scope:?}/{policy:?} failed: {e:?}"));
            assert!(
                !audit
                    .0
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|op| op == "export.memory_space"),
                "{label}: inspect must never emit export.memory_space audit"
            );
            let exported = export_memory_space(&platform, req, Some(&runtime.runtime_budget()))
                .unwrap_or_else(|e| panic!("{label} export {scope:?}/{policy:?} failed: {e:?}"));
            assert_eq!(
                inspected, exported.archive.root,
                "{label}: inspect root must match export root for {scope:?}/{policy:?}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn inspect_include_private_hashes_transcript_blobs_and_fails_closed_on_missing_or_tampered_blob() {
    let platform =
        ScopedStoragePlatform::open(StoreBackendConfig::in_memory(native_profile()).unwrap())
            .unwrap();
    let audit = Arc::new(AuditRecorder::default());
    let runtime = build_runtime(&platform, audit, MemoryCapabilityPolicy::strict_profile());
    let space = runtime.memory_space_id().to_string();
    let subject = runtime.subject_id().to_string();
    let conv = ConversationKey::new(&space, "llm.gateway", "conv-blob").unwrap();

    runtime
        .begin_turn(BeginTurnIntent {
            key: conv.clone(),
            turn_id: "turn-blob-1".into(),
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: "run big tool output".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 1_800_000_100,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            }],
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            parent_turn_id: None,
            supersedes_turn_id: None,
            actor: None,
            source: MemoryTurnSource {
                ingress: IngressKind::User,
                channel: "llm.gateway".into(),
                provider: None,
                protocol: MemoryTurnProtocol::Native,
                endpoint: None,
                model_alias: None,
                model_resolved: None,
                request_id: None,
                client_conversation_hint: None,
            },
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            now_secs: 1_800_000_100,
        })
        .unwrap();
    runtime
        .append_turn_items(crate::AppendTurnItemsIntent {
            key: conv.clone(),
            turn_id: "turn-blob-1".into(),
            append_op_id: "append-blob-1".into(),
            items: vec![
                TranscriptItemInput::ToolCall {
                    call_id: "call-big".into(),
                    tool_name: "dump".into(),
                    arguments_json: "{}".into(),
                    risk_level: None,
                    observed_at: 1_800_000_101,
                    reply_to_item_id: None,
                    actor: None,
                },
                TranscriptItemInput::ToolResult {
                    call_id: "call-big".into(),
                    tool_name: "dump".into(),
                    outcome: ToolResultOutcome::Succeeded,
                    summary: "big output".into(),
                    output: "Z".repeat(20_000),
                    exit_code: Some(0),
                    duration_ms: None,
                    external_content: false,
                    external_spill_hint: None,
                    observed_at: 1_800_000_102,
                    reply_to_item_id: None,
                    actor: None,
                },
                TranscriptItemInput::AssistantMessage {
                    text: "done".into(),
                    attachments: Vec::new(),
                    settlement: AssistantMessageSettlement::Complete,
                    observed_at: 1_800_000_103,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                },
            ],
            perception_source_uses: Vec::new(),
            external_content_manifest: None,
            now_secs: 1_800_000_103,
        })
        .unwrap();
    runtime
        .finish_turn(
            FinishTurnIntent {
                key: conv,
                turn_id: "turn-blob-1".into(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: 1_800_000_104,
            },
            None,
        )
        .unwrap();

    let blob_keys = platform
        .storage()
        .with_snapshot(|snap| {
            snap.list_blob_keys_prefix(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, "")
        })
        .unwrap();
    assert!(!blob_keys.is_empty(), "expected spilled transcript blob");
    let req = MemorySpaceExportRequest {
        scope: MemoryArchiveScope::subject(&space, &subject).unwrap(),
        private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
    };
    let inspected = runtime
        .inspect_memory_space_archive_root(req.clone())
        .unwrap();
    let exported =
        export_memory_space(&platform, req.clone(), Some(&runtime.runtime_budget())).unwrap();
    assert_eq!(inspected, exported.archive.root);
    assert_eq!(inspected.blob_count, blob_keys.len() as u64);

    // Tampered blob bytes must fail closed.
    platform
        .storage()
        .commit(
            WriteBatch::new("tamper-blob")
                .with_privilege(WritePrivilege::NonproductionTamper)
                .with_mutation(Mutation::PutBlob {
                    namespace: CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.into(),
                    key: blob_keys[0].clone(),
                    bytes: b"corrupted-transcript-blob".to_vec(),
                }),
        )
        .unwrap();
    assert!(
        runtime
            .inspect_memory_space_archive_root(req.clone())
            .is_err(),
        "tampered transcript blob must fail closed"
    );

    // Missing owned blob must fail closed.
    platform
        .storage()
        .commit(
            WriteBatch::new("delete-blob")
                .with_privilege(WritePrivilege::NonproductionTamper)
                .with_mutation(Mutation::DeleteBlob {
                    namespace: CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.into(),
                    key: blob_keys[0].clone(),
                }),
        )
        .unwrap();
    assert!(
        runtime.inspect_memory_space_archive_root(req).is_err(),
        "missing transcript blob must fail closed"
    );
}

#[test]
fn inspect_succeeds_beyond_snapshot_max_bytes_and_honors_export_capability() {
    let platform =
        ScopedStoragePlatform::open(StoreBackendConfig::in_memory(native_profile()).unwrap())
            .unwrap();
    let audit = Arc::new(AuditRecorder::default());
    let runtime = build_runtime(
        &platform,
        audit.clone(),
        MemoryCapabilityPolicy::strict_profile(),
    );
    let space = runtime.memory_space_id().to_string();
    let subject = runtime.subject_id().to_string();

    for idx in 0..8 {
        seed_ltm_candidate(
            &runtime,
            &format!("ltm-big-{idx}"),
            &format!("topic-{idx}"),
            &format!("Large project note payload {}: {}", idx, "x".repeat(400)),
            MemoryPrivacyClass::SharedWithSubject,
        );
    }

    let req = MemorySpaceExportRequest {
        scope: MemoryArchiveScope::subject(&space, &subject).unwrap(),
        private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
    };
    let normal_root = export_memory_space(&platform, req.clone(), Some(&runtime.runtime_budget()))
        .unwrap()
        .archive
        .root;

    let mut tight_budget = runtime.runtime_budget();
    tight_budget.store_budget.snapshot_max_bytes = 512;
    tight_budget.store_budget.export_max_bytes = 512;
    assert!(
        export_memory_space(&platform, req.clone(), Some(&tight_budget)).is_err(),
        "full export must still enforce snapshot/export byte budget"
    );
    let inspected_over_budget =
        inspect_memory_space_archive_root(&platform, req.clone(), Some(&tight_budget))
            .expect("read-only root inspect must succeed beyond snapshot_max_bytes");
    assert_eq!(inspected_over_budget, normal_root);

    // Disabled export capability must report inspect.memory_space_archive_root.
    let mut disabled = MemoryCapabilityPolicy::strict_profile();
    disabled.export_enabled = false;
    let restricted = build_runtime(&platform, audit, disabled);
    let err = restricted
        .inspect_memory_space_archive_root(req)
        .expect_err("disabled export must fail closed");
    assert!(matches!(err, Error::CapabilityUnavailable { .. }));
    assert!(
        err.to_string()
            .contains("inspect.memory_space_archive_root"),
        "unexpected error: {err}"
    );
}

#[cfg(feature = "sqlite-store")]
#[test]
fn sqlite_concurrent_writer_and_inspect_readers_have_zero_conflicts() {
    let dir = temp_dir("sqlite-concurrent-inspect");
    let db_path = dir.join("concurrent.sqlite3");
    let platform = Arc::new(
        ScopedStoragePlatform::open(StoreBackendConfig::sqlite(db_path, native_profile()).unwrap())
            .unwrap(),
    );
    let space = default_memory_space_id("owner-conc");
    let subject = "subject-conc".to_string();
    let req = MemorySpaceExportRequest {
        scope: MemoryArchiveScope::subject(&space, &subject).unwrap(),
        private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
    };

    let writer_platform = platform.clone();
    let writer_space = space.clone();
    let writer_subject = subject.clone();
    let writer = std::thread::spawn(move || {
        for i in 0..25_usize {
            let rcpt = make_receipt(
                &format!("op-conc-{i}"),
                &writer_space,
                &writer_subject,
                MemoryMutationOperationKind::Write,
                'a',
            );
            writer_platform
                .storage()
                .commit(
                    WriteBatch::new(format!("tx-conc-{i}"))
                        .with_privilege(WritePrivilege::NonproductionTamper)
                        .with_mutation(Mutation::PutJson {
                            namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
                            key: rcpt.identity.storage_key(),
                            value: serde_json::to_value(&rcpt).unwrap(),
                        })
                        .with_mutation(Mutation::AppendEvent(make_event(
                            &format!("ev-conc-{i}"),
                            &writer_space,
                            &writer_subject,
                            "world_sense",
                            &format!("ws-{i}"),
                        ))),
                )
                .expect("concurrent writer commit");
        }
    });

    let readers: Vec<_> = (0..2)
        .map(|_| {
            let p = platform.clone();
            let r = req.clone();
            std::thread::spawn(move || {
                for _ in 0..25 {
                    let root = inspect_memory_space_archive_root(&p, r.clone(), None)
                        .expect("concurrent read-only inspect must never hit Conflict");
                    assert_eq!(root.closure_sha256.len(), 64);
                }
            })
        })
        .collect();

    writer.join().expect("writer thread");
    for reader in readers {
        reader.join().expect("reader thread");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
