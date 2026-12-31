//! Stage S-3a-3a unit & cross-plane integration tests covering:
//! - Critical Gap #1: `commit_subject_soul_mutation_governed` (cross-plane Soul + non-Soul)
//! - Critical Gap #2: `validate_header_external_visual_inventory_in_snapshot` on `write_intake` & `write_finish`
//! - Critical Gap #3: `complete_governance_job_with_memory_plan_governed`
//! - `LongTermControlRevisionAuthorizer`
//! - `StoreMutationBatchReport` (`changed_json`, `changed_blobs`, `event_ids`, `learning_work_enqueued`)
//! - `owner_planners`, `prove_retirement_inventory`, and `learning_store_authority_digest`

use bm_core::memory::authorization::SubjectRef;
use bm_core::memory::{
    plan_subject_soul_provision_v1, post_turn_governance_transcript_digest, AttributionConfidence,
    CanonicalTurnDelta, ContinuitySnapshotImportPlan, ConversationKey, ConversationScope,
    ExternalContentCompletenessV1, IngressKind, MemoryMutationOperationIdentity,
    MemoryMutationOperationKind, MemoryTurnDeliveryStatus, MemoryTurnProtocol, MemoryTurnSource,
    PerceptionEpisodeSourceRef, PerceptionModality, PerceptionReplyEvidenceV1,
    PerceptionRetentionCeiling, PerceptionScope, PerceptionSourceKey, PerceptionSourceKind,
    PerceptionSourceRef, PerceptionTime, PostTurnGovernanceAttemptAuthorityV3,
    PostTurnGovernanceBindingSnapshotV1, PostTurnGovernanceDecisionSummaryV1,
    PostTurnGovernanceExecutionBindingV1, PostTurnGovernanceIdentityV2, PostTurnGovernanceJob,
    PostTurnGovernanceJobStatusV2, PostTurnGovernancePrivacyAuthorityV1,
    PostTurnGovernanceProviderProtocolV1, PostTurnSemanticGovernanceReport, PrivateFactScope,
    ResidueCounts, ResidueSelection, SubjectAttribution, SubjectDescriptor, SubjectRegistry,
    SubjectScopedRuntime, SubjectSoulExpectedStateV1, SubjectSoulFoundingCharterSeedV1,
    SubjectSoulManifestAddressV1, SubjectSoulOwnerV1, SubjectSoulProvisionIntentV1,
    SubjectSoulProvisionPlanV1, SubjectSoulReadOutcomeV1, SubjectSoulReadRequestV1,
    SubjectSoulReadSelectorV1, SubjectSoulReadViewV1, SubjectSoulRevisionAddressBindingsV1,
    TranscriptAppendIntent, TranscriptAssistantMessage, TranscriptExternalContentManifestV1,
    TranscriptExternalContentUseV1, TranscriptInputMessage, TranscriptPerceptionSourceUseV1,
    TranscriptTurnRecord, VisualClassification, VisualEvidenceOrigin, VisualObservation,
    VisualObservationUncertainty, VisualSensitivity, WorldSense,
    POST_TURN_GOVERNANCE_JOB_NAMESPACE,
};
use bm_core::task_execution::{
    TaskLearningKind, TaskLearningRecord, TaskLearningRoute, TaskRunStatus,
};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::runtime::governance_store::binding_and_index::ensure_binding_snapshot;
use crate::runtime::perception_store::types::{
    PerceptionDeliveryEvidenceV1, PerceptionEpisodeEvidenceV1,
};
use crate::runtime::perception_store::{
    PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_EPISODE_SCHEMA_VERSION,
};
use crate::runtime::recall_store::index::{TaskLearningByChatIndex, TypedRecallIndex};
use crate::runtime::soul_store::keys::{
    soul_layer_key, subject_soul_revision_material_key, subject_soul_scope_key,
    SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::soul_store::write::{
    SubjectSoulStoreMutationOutcome, SubjectSoulStoreMutationPlan, SubjectSoulStorePostImage,
};
use crate::runtime::transcript_store::keys::scoped_task_learning_key;
use crate::storage::config::StoreBackendConfig;
use crate::storage::types::{
    MemoryStoreEvent, MemoryStoreEventKind, Mutation, Precondition, StoreEventScope, WriteBatch,
    WritePrivilege,
};

use super::governed_commit::{GovernedCommitOutcome, GovernedMutationPlan};
use super::{current_unix_secs, ScopedStoragePlatform};

fn sha256_prefixed(label: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(label.as_bytes()))
}

fn open_mem_platform() -> ScopedStoragePlatform {
    let profile = crate::runtime::test_host_profile();
    ScopedStoragePlatform::open_in_memory(StoreBackendConfig::in_memory(profile).unwrap()).unwrap()
}

fn sample_scope(space: &str, subject: &str) -> PrivateFactScope {
    let mut reg = SubjectRegistry::empty(space);
    reg.upsert_subject(SubjectDescriptor::agent_persona(subject, "TestSubject"))
        .unwrap();
    let mut rt = SubjectScopedRuntime::single_agent_default(space, "agent-a", None).unwrap();
    rt.memory_space_id = space.into();
    rt.mounted_subject_id = subject.into();
    rt.actor_subject_id = subject.into();
    PrivateFactScope::resolve(&reg, &rt).unwrap()
}

#[test]
fn authority_digest_matches_exact_sha256_format_and_differs_across_engines() {
    let p1 = open_mem_platform();
    let p2 = open_mem_platform();
    let d1 = p1.learning_store_authority_digest();
    let d2 = p2.learning_store_authority_digest();
    assert!(d1.starts_with("sha256:"));
    assert_eq!(d1.len(), 7 + 64);
    assert_ne!(d1, d2);
}

#[test]
fn batch_report_counts_json_blobs_events_and_learning_work() {
    let p = open_mem_platform();
    let scope = p.event_scope().clone();
    let mut plan = GovernedMutationPlan::new("tx-s3a3a-report", "test.report", scope);
    plan.mutations.push(Mutation::PutJson {
        namespace: "world_sense".into(),
        key: "ws-1".into(),
        value: json!({"ok": true}),
    });
    plan.mutations.push(Mutation::PutBlob {
        namespace: "skills".into(),
        key: "sk-1".into(),
        bytes: b"hello skill".to_vec(),
    });
    plan.mutations.push(Mutation::PutJson {
        namespace: POST_TURN_GOVERNANCE_JOB_NAMESPACE.into(),
        key: "job-flag".into(),
        value: json!({"pending": true}),
    });
    match p.commit_governed_mutation_plan(plan).unwrap() {
        GovernedCommitOutcome::Committed { batch_report, .. } => {
            assert!(batch_report.admitted);
            assert!(batch_report.committed);
            assert_eq!(batch_report.changed_json, 2);
            assert_eq!(batch_report.changed_blobs, 1);
            assert!(batch_report.learning_work_enqueued);
            assert!(!batch_report.event_ids.is_empty());
        }
        GovernedCommitOutcome::Replayed { .. } => panic!("expected committed"),
    }
}

#[test]
fn owner_planners_and_retirement_inventory_enforce_exact_keys_and_indexes() {
    let p = open_mem_platform();
    let now = current_unix_secs().max(2_000);
    let space = p.event_scope().memory_space_id.clone();
    let subject = p.event_scope().subject_id.clone();

    let ws_plan = p
        .plan_world_sense_set("scope-1", &WorldSense::default())
        .unwrap();
    assert_eq!(ws_plan.mutations.len(), 1);
    let ws_clear = p.plan_world_sense_clear("scope-1").unwrap();
    assert!(ws_clear.mutations.is_empty());

    let sk_plan = p.plan_runtime_skill_write("skill-a", b"body").unwrap();
    assert_eq!(sk_plan.mutations.len(), 1);
    let sk_rm = p.plan_runtime_skill_remove("skill-a").unwrap();
    assert!(sk_rm.mutations.is_empty());

    let dn_plan = p
        .plan_daily_note_write("2026-12-27.md", "log", now)
        .unwrap();
    assert!(dn_plan.mutations.len() >= 2);

    let cont_plan = ContinuitySnapshotImportPlan::default();
    let (c_mut, c_pre) = p
        .plan_continuity_snapshot_import_mutations(&cont_plan)
        .unwrap();
    assert!(c_mut.is_empty() && c_pre.is_empty());

    // TaskLearning upsert uses canonical scoped_task_learning_key and updates both chat indexes on move.
    let mut rec = TaskLearningRecord {
        learning_id: "learn-s3a3a".into(),
        source_channel: "cli".into(),
        source_chat_id: "chat-a".into(),
        run_id: "run-1".into(),
        step_id: String::new(),
        kind: TaskLearningKind::ReusableProcedure,
        route: TaskLearningRoute::default(),
        run_status: TaskRunStatus::Completed,
        topic: "keys".into(),
        summary: "use canonical keys".into(),
        content: "always use scoped_task_learning_key".into(),
        memory_kind: None,
        review_summary: String::new(),
        source_artifact_ids: Vec::new(),
        provenance: String::new(),
        archive_note_name: String::new(),
        route_detail: String::new(),
        candidate_state: None,
        candidate_state_updated_at: 0,
        last_failure_reason: String::new(),
        observed_at: now,
    };
    let expected_owner_key = scoped_task_learning_key(&space, &subject, &rec.learning_id);
    let plan1 = p.plan_task_learning_upsert(&rec).unwrap();
    assert!(plan1.mutations.iter().any(|m| matches!(
        m,
        Mutation::PutJson { namespace, key, .. }
            if namespace == "task_learning" && key == &expected_owner_key
    )));
    let mut tl_batch = WriteBatch::new("tx-tl-1").with_privilege(WritePrivilege::Standard);
    tl_batch.preconditions = plan1.preconditions;
    tl_batch.mutations = plan1.mutations;
    p.storage().commit(tl_batch).unwrap();

    // Move to chat-b -> must touch both old and new TaskLearningByChatIndex.
    rec.source_chat_id = "chat-b".into();
    rec.observed_at = now + 5;
    let plan2 = p.plan_task_learning_upsert(&rec).unwrap();
    let idx_puts = plan2
        .mutations
        .iter()
        .filter(|m| matches!(m, Mutation::PutJson { namespace, .. } if namespace == TaskLearningByChatIndex::NAMESPACE))
        .count();
    assert_eq!(idx_puts, 2);

    // Delete old index to verify fail-closed missing prior index detection.
    let old_idx_key =
        TaskLearningByChatIndex::build(1, &space, "cli", "chat-a", std::iter::empty())
            .unwrap()
            .physical_key;
    p.storage()
        .commit(
            crate::storage::types::WriteBatch::new("tx-tl-drop-idx").with_mutation(
                Mutation::DeleteJson {
                    namespace: TaskLearningByChatIndex::NAMESPACE.into(),
                    key: old_idx_key,
                },
            ),
        )
        .unwrap();
    assert!(p.plan_task_learning_upsert(&rec).is_err());

    // Retirement inventory: matching zero counts passes, mismatched count fails closed.
    let target = SubjectRef::new(&space, &subject, 1).unwrap();
    let budget = p.storage().runtime_budget(now);
    let sel = ResidueSelection {
        evidence: true,
        runtime_skills: true,
        ..ResidueSelection::default()
    };
    p.prove_retirement_inventory(&[target.clone()], sel, &ResidueCounts::default(), &budget)
        .unwrap();
    let bad_counts = ResidueCounts {
        evidence: 1,
        ..ResidueCounts::default()
    };
    assert!(p
        .prove_retirement_inventory(&[target], sel, &bad_counts, &budget)
        .is_err());
}

#[test]
fn gap1_commit_subject_soul_mutation_governed_routes_cross_plane_and_replays() {
    let p = open_mem_platform();
    let now = current_unix_secs().max(2_000);
    let budget = p.storage().runtime_budget(now);
    let space = p.event_scope().memory_space_id.clone();
    let subject = p.event_scope().subject_id.clone();
    let soul_id = "soul-s3a3a-gap1";
    let owner = SubjectSoulOwnerV1 {
        memory_space_id: space.clone(),
        subject_id: subject.clone(),
        soul_id: soul_id.into(),
    };
    let pristine = p
        .soul_store()
        .read_verified_subject_soul(
            &space,
            soul_id,
            &SubjectSoulReadRequestV1 {
                target_subject_id: subject.clone(),
                selector: SubjectSoulReadSelectorV1::Current,
                view: SubjectSoulReadViewV1::RuntimePrivate,
            },
            &budget,
        )
        .unwrap();
    assert!(matches!(
        pristine.outcome,
        SubjectSoulReadOutcomeV1::ImplicitUnseeded { .. }
    ));
    let scope_key = subject_soul_scope_key(&space, &subject, soul_id).unwrap();
    let mat_key = subject_soul_revision_material_key(&space, &subject, soul_id, 1, 1).unwrap();
    let expected_state = SubjectSoulExpectedStateV1::PristineAbsent;
    let SubjectSoulProvisionPlanV1::Commit {
        head,
        manifest,
        material,
        core,
        core_document,
        revision_ledger,
        revision_ledger_document,
        intent_digest,
        ..
    } = plan_subject_soul_provision_v1(
        &owner,
        &SubjectSoulProvisionIntentV1::Founding {
            operation_id: "op-soul-gap1".into(),
            human_actor_subject_id: subject.clone(),
            charter: Box::new(
                SubjectSoulFoundingCharterSeedV1 {
                    identity_anchor: Some("careful".into()),
                    non_negotiables: vec!["truth".into()],
                    boundary_doctrine: None,
                    ..Default::default()
                }
                .canonicalize()
                .unwrap(),
            ),
            source_asserted_at: Some(now),
        },
        &expected_state,
        Some(&SubjectSoulRevisionAddressBindingsV1 {
            material: SubjectSoulManifestAddressV1 {
                namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                physical_key: mat_key.clone(),
            },
            core: SubjectSoulManifestAddressV1 {
                namespace: "self_authored_core".into(),
                physical_key: soul_layer_key(&owner, "self_authored_core", "core").unwrap(),
            },
            revision_ledger: SubjectSoulManifestAddressV1 {
                namespace: "core_revision_ledger".into(),
                physical_key: soul_layer_key(&owner, "core_revision_ledger", "ledger").unwrap(),
            },
        }),
        now,
    )
    .unwrap()
    else {
        panic!("expected Commit");
    };
    let identity = MemoryMutationOperationIdentity::new(
        "op-soul-gap1",
        &space,
        &subject,
        &subject,
        MemoryMutationOperationKind::SoulProvision,
    )
    .unwrap();
    let safe_ev = MemoryStoreEvent::new(
        "ev-soul-gap1",
        MemoryStoreEventKind::MemoryWrite,
        p.event_scope().clone(),
        now,
    )
    .with_plane(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE)
    .with_record_key(&scope_key);
    let plan = SubjectSoulStoreMutationPlan::new(
        identity,
        "tx-soul-gap1".into(),
        &intent_digest,
        expected_state,
        SubjectSoulStorePostImage {
            head: *head.clone(),
            manifest: *manifest.clone(),
            current_material: Some(*material.clone()),
            current_core: Some(*core.clone()),
            current_core_document: Some(*core_document.clone()),
            current_ledger: Some(*revision_ledger.clone()),
            current_ledger_document: Some(*revision_ledger_document.clone()),
        },
        WritePrivilege::SoulGovernance,
        vec![
            Precondition::JsonAbsent {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                key: scope_key.clone(),
            },
            Precondition::JsonAbsent {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(),
                key: scope_key.clone(),
            },
        ],
        vec![
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                key: scope_key.clone(),
                value: serde_json::to_value(&head).unwrap(),
            },
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(),
                key: scope_key.clone(),
                value: serde_json::to_value(&manifest).unwrap(),
            },
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                key: mat_key,
                value: serde_json::to_value(&material).unwrap(),
            },
            Mutation::PutJson {
                namespace: "self_authored_core".into(),
                key: soul_layer_key(&owner, "self_authored_core", "core").unwrap(),
                value: serde_json::to_value(&core_document).unwrap(),
            },
            Mutation::PutJson {
                namespace: "core_revision_ledger".into(),
                key: soul_layer_key(&owner, "core_revision_ledger", "ledger").unwrap(),
                value: serde_json::to_value(&revision_ledger_document).unwrap(),
            },
            Mutation::AppendEvent(safe_ev),
        ],
        vec![],
        vec![Mutation::PutJson {
            namespace: "world_sense".into(),
            key: "gap1-marker".into(),
            value: json!({"routed_through_coordinator": true}),
        }],
        now,
    )
    .unwrap();

    let first: SubjectSoulStoreMutationOutcome = p
        .commit_subject_soul_mutation_governed(plan.clone(), &budget)
        .unwrap();
    assert_eq!(
        first.report.outcome,
        bm_core::memory::SubjectSoulMutationOutcomeV1::Committed
    );
    assert!(p
        .storage()
        .get_json("world_sense", "gap1-marker")
        .unwrap()
        .is_some());
    let replay = p
        .commit_subject_soul_mutation_governed(plan, &budget)
        .unwrap();
    assert_eq!(
        replay.report.outcome,
        bm_core::memory::SubjectSoulMutationOutcomeV1::Replayed
    );
}

#[test]
fn gap2_write_intake_and_finish_enforce_visual_inventory_including_atomic_hook() {
    let p = open_mem_platform();
    let now = current_unix_secs().max(2_000);
    let space = p.event_scope().memory_space_id.clone();
    let subject = p.event_scope().subject_id.clone();
    let p_scope = sample_scope(&space, &subject);
    let p_source = PerceptionSourceKey {
        subject_incarnation: 1,
        host_id: "host-gap2".into(),
        device_id: Some("cam-gap2".into()),
        source_id: "cam-gap2".into(),
        source_generation: 1,
    };
    let req_sha = sha256_prefixed("req-gap2");
    let rcpt_sha = sha256_prefixed("rcpt-gap2");
    let episode = PerceptionEpisodeEvidenceV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: space.clone(),
        subject_id: subject.clone(),
        relationship_id: None,
        source: p_source.clone(),
        revoke_epoch: 0,
        authorization_generation: 1,
        episode_id: "ep-gap2".into(),
        input_id: "in-gap2".into(),
        modality: PerceptionModality::Visual,
        source_kind: PerceptionSourceKind::HostVisualObservation,
        origin_ref: PerceptionSourceRef::Sensor {
            sensor_id: "cam-gap2".into(),
        },
        time: PerceptionTime {
            observed_at_unix_ms: Some(1_000),
            presented_at_unix_ms: 1_050,
        },
        retention_ceiling: PerceptionRetentionCeiling::DurableSemantic,
        audio_free_video_sha256: None,
        observation: Some(VisualObservation {
            scope: PerceptionScope {
                memory_space_id: space.clone(),
                subject_id: subject.clone(),
                relationship_id: None,
                session_id: "sess-gap2".into(),
                turn_id: Some("turn-gap2-vis".into()),
                step_id: None,
            },
            source_key: p_source,
            revoke_epoch: 0,
            input_id: "in-gap2".into(),
            observed_at_unix_ms: Some(1_000),
            text: "A red cup.".into(),
            search_terms: vec!["cup".into()],
            uncertainty: VisualObservationUncertainty::Low,
            evidence_origin: VisualEvidenceOrigin::BeetleInference {
                provider_id: "vision-gap2".into(),
                request_receipt_digest: sha256_prefixed("inf-rcpt-gap2"),
                inference_digest: sha256_prefixed("inf-gap2"),
            },
            classification: VisualClassification {
                subject_attribution: SubjectAttribution::VerifiedCurrentUser,
                attribution_confidence: AttributionConfidence::High,
                visible_person_count: Some(1),
                third_party_present: false,
                sensitivity: VisualSensitivity::Ordinary,
                minor_present: false,
                sensitive_document_present: false,
                attribution_evidence_refs: vec!["ev-gap2".into()],
                conflicting_evidence: false,
            },
        }),
        delivery: Some(PerceptionDeliveryEvidenceV1 {
            input_id: "in-gap2".into(),
            packet_id: "pkt-gap2".into(),
            turn_id: "turn-gap2-vis".into(),
            final_request_sha256: req_sha.clone(),
            sent_media_sha256: sha256_prefixed("media-gap2"),
            receipt_sha256: rcpt_sha.clone(),
        }),
        media: None,
    };
    let ep_key = episode.key().unwrap();
    let ep_ref = episode.source_ref().unwrap();
    let ep_val = serde_json::to_value(&episode).unwrap();

    let make_vis_rec = |turn_id: &str, source_ref: PerceptionEpisodeSourceRef| {
        let delta = CanonicalTurnDelta {
            turn_id: turn_id.into(),
            conversation: ConversationScope {
                channel: "cli".into(),
                chat_id: "conv-vis".into(),
                conversation_id: Some("conv-vis".into()),
            },
            subject: subject.clone(),
            delivery_status: MemoryTurnDeliveryStatus::Delivered,
            source: MemoryTurnSource {
                ingress: IngressKind::User,
                channel: "cli".into(),
                provider: None,
                protocol: MemoryTurnProtocol::Native,
                endpoint: None,
                model_alias: None,
                model_resolved: None,
                request_id: None,
                client_conversation_hint: None,
            },
            actor: None,
            input_messages: vec![TranscriptInputMessage::user("describe")],
            assistant_messages: vec![TranscriptAssistantMessage::complete(
                TranscriptInputMessage::assistant("ok"),
            )],
            tool_observations: Vec::new(),
            external_content_used: true,
            candidate_ids: Vec::new(),
        };
        let key = ConversationKey::from_delta(&space, &delta).unwrap();
        let mut rec = TranscriptTurnRecord::from_delta_with_learning_evidence(
            &key,
            1,
            &delta,
            Vec::new(),
            None,
            now,
        )
        .unwrap();
        rec.source_scope = Some(Box::new(p_scope.clone()));
        let asst_seq = rec.assistant_messages[0].message.sequence;
        rec.perception_source_uses = vec![TranscriptPerceptionSourceUseV1 {
            source: source_ref.clone(),
            first_affected_assistant_sequence: asst_seq,
            delivery: PerceptionReplyEvidenceV1::HostAttested {
                receipt_digest: rcpt_sha.clone(),
            },
        }];
        rec.external_content_manifest = Some(TranscriptExternalContentManifestV1 {
            completeness: ExternalContentCompletenessV1::HostAttestedComplete,
            request_sha256: vec![req_sha.clone()],
            uses: vec![TranscriptExternalContentUseV1::Visual {
                source: source_ref,
                input_id: "in-gap2".into(),
                packet_id: "pkt-gap2".into(),
                request_sha256: req_sha.clone(),
                receipt_digest: rcpt_sha.clone(),
                tool_observation_id: None,
            }],
        });
        rec
    };

    // 1. Negative: write_intake without episode must reject.
    let bad_rec = make_vis_rec("turn-gap2-vis", ep_ref.clone());
    let err = p
        .transcript_store()
        .append_transcript_intake_atomic(
            &TranscriptAppendIntent {
                record: bad_rec,
                conversation_alias: None,
            },
            None,
            Vec::new(),
            None,
        )
        .unwrap_err();
    assert!(err.to_string().contains("visual") || err.to_string().contains("episode"));

    // 2. Positive: write_intake WITH atomic perception_hook staging the episode commits cleanly.
    let good_rec = make_vis_rec("turn-gap2-vis", ep_ref);
    let mut hook = |_snap: &dyn crate::storage::backend::StorageSnapshot,
                    _rec: &bm_core::memory::TranscriptTurnRecord| {
        Ok((
            vec![Mutation::PutJson {
                namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
                key: ep_key.clone(),
                value: ep_val.clone(),
            }],
            Vec::new(),
        ))
    };
    let committed = p
        .transcript_store()
        .append_transcript_intake_atomic(
            &TranscriptAppendIntent {
                record: good_rec,
                conversation_alias: None,
            },
            None,
            Vec::new(),
            Some(&mut hook),
        )
        .unwrap();
    assert!(committed.committed);

    // 3. Negative: write_finish rejects an open turn whose header carries forged visual inventory.
    let finish_key = ConversationKey::new(&space, "cli", "conv-vis-finish").unwrap();
    let tx_budget = bm_core::budget::TranscriptGovernanceBudget::for_profile(
        crate::runtime::test_host_profile(),
    );
    p.transcript_store()
        .begin_turn_with_scope(
            &subject,
            &bm_core::memory::BeginTurnIntent {
                key: finish_key.clone(),
                turn_id: "turn-gap2-finish".into(),
                parent_turn_id: None,
                supersedes_turn_id: None,
                stale_open_turn_policy: bm_core::memory::StaleOpenTurnPolicy::AutoInterrupt,
                initial_items: vec![bm_core::memory::TranscriptItemInput::UserMessage {
                    text: "describe".into(),
                    attachments: Vec::new(),
                    steering: false,
                    observed_at: now + 10,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                }],
                source: MemoryTurnSource {
                    ingress: IngressKind::User,
                    channel: "cli".into(),
                    provider: None,
                    protocol: MemoryTurnProtocol::Native,
                    endpoint: None,
                    model_alias: None,
                    model_resolved: None,
                    request_id: None,
                    client_conversation_hint: None,
                },
                actor: None,
                mounted_relationship_id: None,
                host_refs: Vec::new(),
                now_secs: now + 10,
            },
            &tx_budget,
            Some(Box::new(p_scope.clone())),
            None,
        )
        .unwrap();
    let open_turn_key = bm_core::memory::TranscriptTurnHeader::storage_key_for(
        &finish_key,
        &subject,
        "turn-gap2-finish",
    );
    let mut open_header: bm_core::memory::TranscriptTurnHeader = serde_json::from_value(
        p.storage()
            .get_json(
                crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                &open_turn_key,
            )
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    let forged_ref = PerceptionEpisodeSourceRef {
        memory_space_id: space.clone(),
        subject_id: subject.clone(),
        relationship_id: None,
        source: PerceptionSourceKey {
            subject_incarnation: 1,
            host_id: "host-gap2".into(),
            device_id: None,
            source_id: "cam-forged".into(),
            source_generation: 1,
        },
        revoke_epoch: 0,
        episode_id: "ep-forged".into(),
        content_digest: sha256_prefixed("forged-finish"),
    };
    open_header.external_content_used = true;
    open_header.perception_source_uses = vec![bm_core::memory::TranscriptPerceptionItemUse {
        source: forged_ref.clone(),
        first_affected_item_seq: 1,
        delivery: PerceptionReplyEvidenceV1::HostAttested {
            receipt_digest: rcpt_sha.clone(),
        },
    }];
    open_header.external_content_manifest = Some(TranscriptExternalContentManifestV1 {
        completeness: ExternalContentCompletenessV1::HostAttestedComplete,
        request_sha256: vec![req_sha.clone()],
        uses: vec![TranscriptExternalContentUseV1::Visual {
            source: forged_ref,
            input_id: "in-forged".into(),
            packet_id: "pkt-forged".into(),
            request_sha256: req_sha,
            receipt_digest: rcpt_sha,
            tool_observation_id: None,
        }],
    });
    p.tamper_json_document_for_nonproduction_harness(
        crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        &open_turn_key,
        serde_json::to_value(&open_header).unwrap(),
    )
    .unwrap();
    let finish_err = p
        .transcript_store()
        .finish_turn_with_chat_id(
            &subject,
            &bm_core::memory::FinishTurnIntent {
                key: finish_key,
                turn_id: "turn-gap2-finish".into(),
                terminal_status: bm_core::memory::TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: now + 11,
            },
            &tx_budget,
            Some("conv-vis-finish"),
            None,
        )
        .unwrap_err();
    let finish_msg = finish_err.to_string();
    assert!(
        finish_msg.contains("external visual source episode is absent"),
        "expected visual inventory rejection from write_finish, got: {finish_msg}"
    );
}

#[test]
fn gap3_complete_governance_job_governed_commits_and_replays() {
    let p = open_mem_platform();
    let now = current_unix_secs().max(2_000);
    let budget = p.storage().runtime_budget(now);
    let space = p.event_scope().memory_space_id.clone();
    let subject = p.event_scope().subject_id.clone();
    let delta = CanonicalTurnDelta {
        turn_id: "turn-gap3".into(),
        conversation: ConversationScope {
            channel: "llm.gateway".into(),
            chat_id: "conv-gap3".into(),
            conversation_id: Some("conv-gap3".into()),
        },
        subject: subject.clone(),
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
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
        actor: None,
        input_messages: vec![TranscriptInputMessage::user("hi")],
        assistant_messages: vec![TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant("hello"),
        )],
        tool_observations: Vec::new(),
        external_content_used: false,
        candidate_ids: Vec::new(),
    };
    let key = ConversationKey::from_delta(&space, &delta).unwrap();
    let mut rec = TranscriptTurnRecord::from_delta_with_learning_evidence(
        &key,
        1,
        &delta,
        Vec::new(),
        None,
        now,
    )
    .unwrap();
    rec.source_scope = Some(Box::new(sample_scope(&space, &subject)));
    p.append_canonical_turn_with_perception(
        &TranscriptAppendIntent {
            record: rec.clone(),
            conversation_alias: None,
        },
        None,
    )
    .unwrap();
    let job = PostTurnGovernanceJob::pending(
        PostTurnGovernanceIdentityV2::new(
            &space,
            &subject,
            "llm.gateway",
            "conv-gap3",
            "conv-gap3",
            "turn-gap3",
        )
        .unwrap(),
        1,
        post_turn_governance_transcript_digest(&rec).unwrap(),
        sha256_prefixed("gov-binding-seed"),
        PostTurnGovernanceExecutionBindingV1::Unbound,
        PostTurnGovernancePrivacyAuthorityV1 {
            policy_schema_version: 1,
            exact_policy_digest: sha256_prefixed("gov-policy"),
        },
        Vec::new(),
        0,
        3,
        now,
    )
    .unwrap();
    let scope = StoreEventScope::new(&space, &subject, "llm.gateway", "conv-gap3");
    p.governance_store()
        .reconcile_governance_intents(scope, &budget, std::slice::from_ref(&job), &rec, now)
        .unwrap();
    let snap = PostTurnGovernanceBindingSnapshotV1::from_spec(
        bm_core::memory::GovernanceBindingSpecV1 {
            source_owner_id: "owner-gap3".to_string(),
            source_config_id: "cfg-gap3".to_string(),
            source_revision: 1,
            protocol: PostTurnGovernanceProviderProtocolV1::OpenAiCompatible,
            endpoint: "https://api.example.invalid/v1".to_string(),
            model_id: "model-gap3".to_string(),
            credential_reference: Some("cred-gap3".into()),
            request_timeout_ms: 30_000,
            max_input_tokens: 4096,
            max_output_tokens: 1024,
            provider_permission_generation: 1,
        },
        now,
    )
    .unwrap();
    ensure_binding_snapshot(p.storage(), &budget, &snap, now).unwrap();
    let claimed = p
        .governance_store()
        .claim_governance_job(
            &budget,
            &job.job_id,
            "worker-gap3",
            now + 60,
            PostTurnGovernanceAttemptAuthorityV3 {
                binding_id: snap.binding_id.clone(),
                binding_revision: snap.binding_revision,
                model_id: snap.spec.model_id.clone(),
                privacy_authority: PostTurnGovernancePrivacyAuthorityV1 {
                    policy_schema_version: 1,
                    exact_policy_digest: sha256_prefixed("gov-policy"),
                },
                transcript_lifecycle_revision: 1,
                disclosure_authority_digest: sha256_prefixed("disc"),
            },
            now,
        )
        .unwrap();
    let decision = PostTurnGovernanceDecisionSummaryV1::from_semantic_report(
        &PostTurnSemanticGovernanceReport {
            attempted: true,
            executed: true,
            skipped_reason: None,
            proposal_count: 0,
            accepted_count: 0,
            accepted_candidate_ids: Vec::new(),
            rejected_count: 0,
            deferred_count: 0,
            plane_reports: Vec::new(),
            soul_candidate_handoffs: Vec::new(),
        },
    )
    .unwrap();
    let mem_muts = vec![Mutation::PutJson {
        namespace: "world_sense".into(),
        key: "gap3-done".into(),
        value: json!({"ok": true}),
    }];
    let completed = p
        .complete_governance_job_with_memory_plan_governed(
            &budget,
            &claimed.job_id,
            "worker-gap3",
            claimed.lease_epoch,
            decision.clone(),
            mem_muts.clone(),
            vec![],
            now + 5,
        )
        .unwrap();
    assert_eq!(completed.status, PostTurnGovernanceJobStatusV2::Succeeded);
    assert!(p
        .storage()
        .get_json("world_sense", "gap3-done")
        .unwrap()
        .is_some());
    // Idempotent replay with the same memory plan returns the completed job cleanly.
    let replayed = p
        .complete_governance_job_with_memory_plan_governed(
            &budget,
            &claimed.job_id,
            "worker-gap3",
            claimed.lease_epoch,
            decision.clone(),
            mem_muts,
            vec![],
            now + 6,
        )
        .unwrap();
    assert_eq!(replayed.status, PostTurnGovernanceJobStatusV2::Succeeded);
    // Conflicting replay with a different memory plan fails closed.
    let conflict = p
        .complete_governance_job_with_memory_plan_governed(
            &budget,
            &claimed.job_id,
            "worker-gap3",
            claimed.lease_epoch,
            decision,
            vec![],
            vec![],
            now + 7,
        )
        .unwrap_err();
    assert!(conflict.to_string().contains("different semantic result"));
}

#[test]
fn round2_extended_perception_validator_blocks_dangling_cross_plane_orphan_media_and_overwrite() {
    use crate::runtime::perception_store::PERCEPTION_MEDIA_NAMESPACE;
    use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;

    let p = open_mem_platform();
    let now = current_unix_secs().max(2_000);
    let space = p.event_scope().memory_space_id.clone();
    let subject = p.event_scope().subject_id.clone();
    let p_scope = sample_scope(&space, &subject);

    // 1. Golden vectors calling the real production helper (independently computed in Python).
    assert_eq!(
        super::platform_facade::format_learning_store_authority_digest(
            crate::storage::config::StoreBackendKind::InMemory,
            None,
            1,
        ),
        "sha256:1beebe34c23702e1debcb6971fd1edf8d1607b3fec79ef9c68ebf09c4e2331c1"
    );
    assert_eq!(
        super::platform_facade::format_learning_store_authority_digest(
            crate::storage::config::StoreBackendKind::Sqlite,
            Some(std::path::Path::new("/tmp/bm-golden-authority.sqlite3")),
            0,
        ),
        "sha256:2857452cae8414de998431d2ed29dbd7c592c47c957138e058ba30423202a535"
    );

    // 2. Non-perception_* mutation (conversation_transcript_turns) with dangling visual ref
    //    on an EMPTY perception store MUST trigger validate_perception_graph and fail closed.
    let key = ConversationKey::new(&space, "cli", "conv-r2-dangling").unwrap();
    let delta = CanonicalTurnDelta {
        turn_id: "turn-r2-dangling".into(),
        conversation: ConversationScope {
            channel: "cli".into(),
            chat_id: "conv-r2-dangling".into(),
            conversation_id: Some("conv-r2-dangling".into()),
        },
        subject: subject.clone(),
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        source: MemoryTurnSource {
            ingress: IngressKind::User,
            channel: "cli".into(),
            provider: None,
            protocol: MemoryTurnProtocol::Native,
            endpoint: None,
            model_alias: None,
            model_resolved: None,
            request_id: None,
            client_conversation_hint: None,
        },
        actor: None,
        input_messages: vec![TranscriptInputMessage::user("see")],
        assistant_messages: vec![TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant("saw"),
        )],
        tool_observations: Vec::new(),
        external_content_used: true,
        candidate_ids: Vec::new(),
    };
    let mut rec = TranscriptTurnRecord::from_delta_with_learning_evidence(
        &key,
        1,
        &delta,
        Vec::new(),
        None,
        now,
    )
    .unwrap();
    rec.source_scope = Some(Box::new(p_scope));
    let forged_ref = PerceptionEpisodeSourceRef {
        memory_space_id: space.clone(),
        subject_id: subject.clone(),
        relationship_id: None,
        source: PerceptionSourceKey {
            subject_incarnation: 1,
            host_id: "host-r2".into(),
            device_id: None,
            source_id: "cam-r2".into(),
            source_generation: 1,
        },
        revoke_epoch: 0,
        episode_id: "ep-r2-missing".into(),
        content_digest: sha256_prefixed("ep-r2-missing"),
    };
    let (mut header, _, _) = bm_core::memory::canonical_turn_to_v33_records(
        &rec,
        1,
        1,
        &bm_core::budget::TranscriptGovernanceBudget::for_profile(
            crate::runtime::test_host_profile(),
        ),
    )
    .unwrap();
    header.perception_source_uses = vec![bm_core::memory::TranscriptPerceptionItemUse {
        source: forged_ref,
        first_affected_item_seq: 1,
        delivery: PerceptionReplyEvidenceV1::HostAttested {
            receipt_digest: sha256_prefixed("rcpt-r2"),
        },
    }];
    let mut dangling_plan =
        GovernedMutationPlan::new("tx-r2-dangling", "test.dangling", p.event_scope().clone());
    dangling_plan.mutations.push(Mutation::PutJson {
        namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
        key: bm_core::memory::TranscriptTurnHeader::storage_key_for(
            &key,
            &subject,
            "turn-r2-dangling",
        ),
        value: serde_json::to_value(&header).unwrap(),
    });
    assert!(p.commit_governed_mutation_plan(dangling_plan).is_err());

    // 3. Orphan media PutBlob without matching episode is rejected.
    let mut orphan_plan =
        GovernedMutationPlan::new("tx-r2-orphan-media", "test.media", p.event_scope().clone());
    orphan_plan.mutations.push(Mutation::PutBlob {
        namespace: PERCEPTION_MEDIA_NAMESPACE.into(),
        key: "media:orphan-1".into(),
        bytes: b"orphan bytes".to_vec(),
    });
    assert!(p.commit_governed_mutation_plan(orphan_plan).is_err());

    // 4. Immutable episode overwrite and delete-without-tombstone are both rejected.
    let ep_key = "ep-immutable-test";
    p.storage()
        .commit(
            WriteBatch::new("seed-ep-imm").with_mutation(Mutation::PutJson {
                namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
                key: ep_key.into(),
                value: json!({"v": 1}),
            }),
        )
        .unwrap();
    let mut overwrite_plan =
        GovernedMutationPlan::new("tx-r2-overwrite", "test.imm", p.event_scope().clone());
    overwrite_plan.mutations.push(Mutation::PutJson {
        namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
        key: ep_key.into(),
        value: json!({"v": 2}),
    });
    assert!(p
        .commit_governed_mutation_plan(overwrite_plan)
        .unwrap_err()
        .to_string()
        .contains("perception_episode_immutable"));

    let mut del_no_tomb =
        GovernedMutationPlan::new("tx-r2-del-ep", "test.del", p.event_scope().clone());
    del_no_tomb.mutations.push(Mutation::DeleteJson {
        namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
        key: ep_key.into(),
    });
    assert!(p
        .commit_governed_mutation_plan(del_no_tomb)
        .unwrap_err()
        .to_string()
        .contains("perception_episode_tombstone_required"));
}

#[test]
fn round2_withdrawal_preconditions_read_admission_compaction_and_message_count() {
    use crate::runtime::transcript_store::compaction::StoredCheckpoint;
    use crate::runtime::transcript_store::keys::catalog_head_key;
    use crate::storage::schema::{
        COMPACTION_CHECKPOINT_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
    };

    let p = open_mem_platform();
    let now = current_unix_secs().max(2_000);
    let space = p.event_scope().memory_space_id.clone();
    let subject = p.event_scope().subject_id.clone();
    let scope = sample_scope(&space, &subject);

    // 1. read_json_docs_by_keys rejects unknown namespace and control-character key, reads valid doc.
    assert!(p.read_json_docs_by_keys("no_such_ns", &[]).is_err());
    assert!(p
        .read_json_docs_by_keys("world_sense", &["bad\nkey".into()])
        .is_err());
    p.storage()
        .commit(
            WriteBatch::new("seed-ws-r2").with_mutation(Mutation::PutJson {
                namespace: "world_sense".into(),
                key: "ws-r2".into(),
                value: json!({"v": 1}),
            }),
        )
        .unwrap();
    let docs = p
        .read_json_docs_by_keys("world_sense", &["ws-r2".into(), "ws-r2".into()])
        .unwrap();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].0, "ws-r2");

    // 2. Append 2 turns (2 messages each) -> governance_source_message_count == 2 then 4.
    let key = ConversationKey::new(&space, "cli", "conv-r2-cnt").unwrap();
    let make_turn = |turn_id: &str, seq: u64| {
        let delta = CanonicalTurnDelta {
            turn_id: turn_id.into(),
            conversation: ConversationScope {
                channel: "cli".into(),
                chat_id: "conv-r2-cnt".into(),
                conversation_id: Some("conv-r2-cnt".into()),
            },
            subject: subject.clone(),
            delivery_status: MemoryTurnDeliveryStatus::Delivered,
            source: MemoryTurnSource {
                ingress: IngressKind::User,
                channel: "cli".into(),
                provider: None,
                protocol: MemoryTurnProtocol::Native,
                endpoint: None,
                model_alias: None,
                model_resolved: None,
                request_id: None,
                client_conversation_hint: None,
            },
            actor: None,
            input_messages: vec![TranscriptInputMessage::user(format!("u-{seq}"))],
            assistant_messages: vec![TranscriptAssistantMessage::complete(
                TranscriptInputMessage::assistant(format!("a-{seq}")),
            )],
            tool_observations: Vec::new(),
            external_content_used: false,
            candidate_ids: Vec::new(),
        };
        let mut r = TranscriptTurnRecord::from_delta_with_learning_evidence(
            &key,
            seq,
            &delta,
            Vec::new(),
            None,
            now + seq,
        )
        .unwrap();
        r.source_scope = Some(Box::new(scope.clone()));
        r
    };
    let t1 = make_turn("t-r2-1", 1);
    let t2 = make_turn("t-r2-2", 2);
    for t in [&t1, &t2] {
        p.append_canonical_turn_with_perception(
            &TranscriptAppendIntent {
                record: t.clone(),
                conversation_alias: None,
            },
            None,
        )
        .unwrap();
    }
    assert_eq!(
        p.transcript_store()
            .governance_source_message_count(&t1)
            .unwrap(),
        2
    );
    assert_eq!(
        p.transcript_store()
            .governance_source_message_count(&t2)
            .unwrap(),
        4
    );

    // 3. plan_visual_transcript_withdrawal_in_snapshot pins JsonExact for existing turn,
    //    JsonAbsent for missing turn, and JsonExact for catalog head.
    let (recs, pres, heads) = p
        .storage()
        .with_snapshot(|snap| {
            crate::runtime::transcript_store::TranscriptStore::plan_visual_transcript_withdrawal_in_snapshot(
                snap,
                &[
                    (key.clone(), subject.clone(), "t-r2-1".into()),
                    (key.clone(), subject.clone(), "t-r2-missing".into()),
                ],
            )
        })
        .unwrap();
    assert_eq!(recs.len(), 1);
    assert_eq!(heads.len(), 1);
    assert!(pres.iter().any(|pr| matches!(
        pr,
        Precondition::JsonExact { namespace, .. } if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
    )));
    assert!(pres.iter().any(|pr| matches!(
        pr,
        Precondition::JsonAbsent { namespace, .. } if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
    )));
    assert!(pres.iter().any(|pr| matches!(
        pr,
        Precondition::JsonExact { namespace, .. } if namespace == TRANSCRIPT_CATALOG_HEAD_NAMESPACE
    )));

    // 4. visible_compaction delegates to canonical reader: missing catalog head returns Err (not Ok(None)).
    let missing_key = ConversationKey::new(&space, "cli", "conv-r2-no-head").unwrap();
    let row = StoredCheckpoint {
        checkpoint: bm_core::memory::TranscriptCompactionCheckpoint {
            key: missing_key.clone(),
            mounted_subject_id: subject.clone(),
            relationship_id: None,
            through_sequence: 1,
            through_item_seq: 1,
            source_revision: 1,
            source_digest: sha256_prefixed("cp-src"),
            summary: "sum".into(),
            summary_digest: sha256_prefixed("sum"),
            created_at: now,
            used_model: false,
        },
        chat_id: "conv-r2-no-head".into(),
        soul_id: None,
        subject_generation: 0,
        privacy_digest: sha256_prefixed("p"),
        latest_source_at: now,
        incarnation: "inc-0".into(),
        visual_sources: Vec::new(),
    };
    p.storage()
        .commit(
            WriteBatch::new("seed-cp-r2").with_mutation(Mutation::PutJson {
                namespace: COMPACTION_CHECKPOINT_NAMESPACE.into(),
                key: catalog_head_key(&missing_key, &subject),
                value: serde_json::to_value(&row).unwrap(),
            }),
        )
        .unwrap();
    assert!(p
        .visible_compaction(
            &missing_key,
            &scope,
            "conv-r2-no-head",
            None,
            &sha256_prefixed("p"),
            false,
            None,
        )
        .is_err());
}

#[test]
fn round3_strict_decode_soul_dangling_cas_fences_and_subject_authority_read() {
    use crate::runtime::perception_store::episode_contract::perception_source_fence_key;
    use crate::runtime::perception_store::{
        PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE,
        PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
    };
    use crate::runtime::soul_store::keys::SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE;
    use crate::runtime::subject_authority_store::subject_authority_key;
    use crate::storage::schema::{
        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, SUBJECT_AUTHORITY_NAMESPACE,
    };

    let p = open_mem_platform();
    let now = current_unix_secs().max(2_000);
    let space = p.event_scope().memory_space_id.clone();
    let subject = p.event_scope().subject_id.clone();
    let budget = p.storage().runtime_budget(now);

    // 1. Malformed cross-plane JSON on empty perception store MUST fail closed (no `if let Ok`).
    let mut bad_turn =
        GovernedMutationPlan::new("tx-r3-bad-turn", "test.bad_turn", p.event_scope().clone());
    bad_turn.mutations.push(Mutation::PutJson {
        namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
        key: "bad-turn-key".into(),
        value: json!({"corrupt": true}),
    });
    assert!(p.commit_governed_mutation_plan(bad_turn).is_err());

    // 2. Standalone SubjectSoulRevisionMaterialV1 with dangling Perception source fails closed
    //    inside validate_perception_graph (not just decode error).
    let dangling_src = PerceptionEpisodeSourceRef {
        memory_space_id: space.clone(),
        subject_id: subject.clone(),
        relationship_id: None,
        source: PerceptionSourceKey {
            subject_incarnation: 1,
            host_id: "host-r3".into(),
            device_id: None,
            source_id: "cam-r3".into(),
            source_generation: 1,
        },
        revoke_epoch: 0,
        episode_id: "ep-r3-missing".into(),
        content_digest: sha256_prefixed("ep-r3-missing"),
    };
    let dangling_owner = SubjectSoulOwnerV1 {
        memory_space_id: space.clone(),
        subject_id: subject.clone(),
        soul_id: "soul-r3".into(),
    };
    let SubjectSoulProvisionPlanV1::Commit {
        material: mut soul_mat,
        ..
    } = plan_subject_soul_provision_v1(
        &dangling_owner,
        &SubjectSoulProvisionIntentV1::Founding {
            operation_id: "op-r3".into(),
            human_actor_subject_id: subject.clone(),
            charter: Box::new(
                SubjectSoulFoundingCharterSeedV1 {
                    identity_anchor: Some("r3".into()),
                    non_negotiables: vec!["truth".into()],
                    boundary_doctrine: None,
                    ..Default::default()
                }
                .canonicalize()
                .unwrap(),
            ),
            source_asserted_at: Some(now),
        },
        &{
            p.soul_store()
                .verify_pristine_absent_soul(&space, &subject, "soul-r3")
                .unwrap();
            SubjectSoulExpectedStateV1::PristineAbsent
        },
        Some(&SubjectSoulRevisionAddressBindingsV1 {
            material: SubjectSoulManifestAddressV1 {
                namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                physical_key: subject_soul_revision_material_key(&space, &subject, "soul-r3", 1, 1)
                    .unwrap(),
            },
            core: SubjectSoulManifestAddressV1 {
                namespace: "self_authored_core".into(),
                physical_key: soul_layer_key(&dangling_owner, "self_authored_core", "core")
                    .unwrap(),
            },
            revision_ledger: SubjectSoulManifestAddressV1 {
                namespace: "core_revision_ledger".into(),
                physical_key: soul_layer_key(&dangling_owner, "core_revision_ledger", "ledger")
                    .unwrap(),
            },
        }),
        now,
    )
    .unwrap()
    else {
        panic!("expected Commit");
    };
    soul_mat
        .source_lineage
        .push(bm_core::memory::SubjectSoulSourceRefV1::Perception(
            dangling_src,
        ));
    let mut soul_dangling = GovernedMutationPlan::new(
        "tx-r3-soul-dangling",
        "test.soul_dangling",
        p.event_scope().clone(),
    );
    soul_dangling.privilege = WritePrivilege::SoulGovernance;
    soul_dangling.mutations.push(Mutation::PutJson {
        namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
        key: "soul-r3-mat-1".into(),
        value: serde_json::to_value(&soul_mat).unwrap(),
    });
    let soul_err = p.commit_governed_mutation_plan(soul_dangling).unwrap_err();
    assert!(
        soul_err
            .to_string()
            .contains("snapshot Soul revision material has dangling visual source"),
        "got: {soul_err}"
    );

    // 3. CAS fence verification: new episode put pins JsonPrefixCount on episodes & retention bans
    //    AND pins exact JsonAbsent on derived count & retention_ban keys.
    let p_source = PerceptionSourceKey {
        subject_incarnation: 1,
        host_id: "host-r3-cas".into(),
        device_id: Some("cam-r3-cas".into()),
        source_id: "cam-r3-cas".into(),
        source_generation: 1,
    };
    let ep = PerceptionEpisodeEvidenceV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: space.clone(),
        subject_id: subject.clone(),
        relationship_id: None,
        source: p_source.clone(),
        revoke_epoch: 0,
        authorization_generation: 1,
        episode_id: "ep-r3-cas".into(),
        input_id: "in-r3".into(),
        modality: PerceptionModality::Visual,
        source_kind: PerceptionSourceKind::HostVisualObservation,
        origin_ref: PerceptionSourceRef::Sensor {
            sensor_id: "cam-r3-cas".into(),
        },
        time: PerceptionTime {
            observed_at_unix_ms: Some(1_000),
            presented_at_unix_ms: 1_050,
        },
        retention_ceiling: PerceptionRetentionCeiling::DurableSemantic,
        audio_free_video_sha256: None,
        observation: None,
        delivery: Some(PerceptionDeliveryEvidenceV1 {
            input_id: "in-r3".into(),
            packet_id: "pkt-r3".into(),
            turn_id: "turn-r3".into(),
            final_request_sha256: sha256_prefixed("req-r3"),
            sent_media_sha256: sha256_prefixed("media-r3"),
            receipt_sha256: sha256_prefixed("rcpt-r3"),
        }),
        media: None,
    };
    let ep_key = ep.key().unwrap();
    let id_key = perception_source_fence_key(&space, &subject, None, &p_source).unwrap();
    let mut batch = WriteBatch::new("tx-r3-cas").with_mutation(Mutation::PutJson {
        namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
        key: ep_key.clone(),
        value: serde_json::to_value(&ep).unwrap(),
    });
    let _ = p.storage().with_snapshot(|snap| {
        super::extended_validators::validate_extended_governed_post_image_in_snapshot(
            snap,
            p.event_scope(),
            &mut batch,
            &budget,
            None,
        )
    });
    assert!(!batch.preconditions.iter().any(|pr| matches!(
        pr,
        Precondition::JsonPrefixCount { prefix, .. } if prefix.is_empty()
    )));
    assert!(batch.preconditions.iter().any(|pr| matches!(
        pr,
        Precondition::JsonAbsent { namespace, key }
            if namespace == PERCEPTION_EPISODE_NAMESPACE && key == &ep_key
    )));
    assert!(batch.preconditions.iter().any(|pr| matches!(
        pr,
        Precondition::JsonAbsent { namespace, key }
            if namespace == PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE && key == &id_key
    )));
    assert!(batch.preconditions.iter().any(|pr| matches!(
        pr,
        Precondition::JsonAbsent { namespace, key }
            if namespace == PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE && key == &id_key
    )));

    // 4. read_json_docs_by_keys handles SUBJECT_AUTHORITY_NAMESPACE canonical strings cleanly.
    let mut reg = SubjectRegistry::empty(&space);
    reg.upsert_subject(SubjectDescriptor::agent_persona(&subject, "TestSubject"))
        .unwrap();
    let _root = p.initialize_subject_registry(reg).unwrap();
    let auth_key = subject_authority_key(&space).unwrap();
    let docs = p
        .read_json_docs_by_keys(SUBJECT_AUTHORITY_NAMESPACE, &[auth_key.clone()])
        .unwrap();
    assert_eq!(docs.len(), 1);
    assert!(docs[0].1.is_string());
    p.tamper_json_document_for_nonproduction_harness(
        SUBJECT_AUTHORITY_NAMESPACE,
        &auth_key,
        json!("not-valid-canonical-authority"),
    )
    .unwrap();
    assert!(p
        .read_json_docs_by_keys(SUBJECT_AUTHORITY_NAMESPACE, &[auth_key])
        .is_err());

    // 5. AUTH <-> BAN <-> COUNT symmetric pinning closure (Round 3 HIGH fix).
    use crate::runtime::perception_store::PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE;
    for mutated_ns in [
        PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
        PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
    ] {
        let mut sym_batch = WriteBatch::new("tx-r4-sym").with_mutation(Mutation::PutJson {
            namespace: mutated_ns.into(),
            key: id_key.clone(),
            value: json!({"invalid_triggers_after_pinning": true}),
        });
        let _ = p.storage().with_snapshot(|snap| {
            super::extended_validators::validate_extended_governed_post_image_in_snapshot(
                snap,
                p.event_scope(),
                &mut sym_batch,
                &budget,
                None,
            )
        });
        for expected_ns in [
            PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
            PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
            PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE,
        ] {
            assert!(
                sym_batch.preconditions.iter().any(|pr| matches!(
                    pr,
                    Precondition::JsonAbsent { namespace, key }
                        if namespace == expected_ns && key == &id_key
                )),
                "mutating {mutated_ns} must pin {expected_ns}[{id_key}]"
            );
        }
    }

    // 6. Soul revision <-> head/manifest symmetry on empty perception store (Round 3 MEDIUM fix).
    let scope_r4 = subject_soul_scope_key(&space, &subject, "soul-r3").unwrap();
    let mat_r4_key = subject_soul_revision_material_key(&space, &subject, "soul-r3", 1, 1).unwrap();
    let mut mat_batch = WriteBatch::new("tx-r4-mat").with_mutation(Mutation::PutJson {
        namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
        key: mat_r4_key.clone(),
        value: serde_json::to_value(&soul_mat).unwrap(),
    });
    let _ = p.storage().with_snapshot(|snap| {
        super::extended_validators::validate_extended_governed_post_image_in_snapshot(
            snap,
            p.event_scope(),
            &mut mat_batch,
            &budget,
            None,
        )
    });
    for expected_ns in [
        SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
        SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
    ] {
        assert!(
            mat_batch.preconditions.iter().any(|pr| matches!(
                pr,
                Precondition::JsonAbsent { namespace, key }
                    if namespace == expected_ns && key == &scope_r4
            )),
            "mutating soul material must pin {expected_ns}[{scope_r4}]"
        );
    }
    p.storage()
        .commit(
            WriteBatch::new("seed-r4-dangling-mat")
                .with_privilege(WritePrivilege::SoulGovernance)
                .with_mutation(Mutation::PutJson {
                    namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                    key: mat_r4_key,
                    value: serde_json::to_value(&soul_mat).unwrap(),
                }),
        )
        .unwrap();
    let mut resurrect_head =
        GovernedMutationPlan::new("tx-r4-resurrect", "test.resurrect", p.event_scope().clone());
    resurrect_head.privilege = WritePrivilege::SoulGovernance;
    resurrect_head.mutations.push(Mutation::DeleteJson {
        namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
        key: scope_r4,
    });
    let res_err = p.commit_governed_mutation_plan(resurrect_head).unwrap_err();
    assert!(
        res_err
            .to_string()
            .contains("snapshot Soul revision material has dangling visual source"),
        "expected dangling visual source rejection when touching head, got: {res_err}"
    );
}

#[test]
fn visual_turn_without_intake_authority_enforces_observed_turn_count_cas() {
    let space = "space:f2-visual-cas";
    let subject = "agent:f2-visual-cas";
    let p = open_mem_platform();
    let scope = sample_scope(space, subject);
    let key = ConversationKey::new(space, "cli", "chat-f2").unwrap();
    let now = current_unix_secs().max(2_000);
    let make_record = |turn_id: &str, seq: u64| {
        let delta = CanonicalTurnDelta {
            turn_id: turn_id.into(),
            conversation: ConversationScope {
                channel: "cli".into(),
                chat_id: "chat-f2".into(),
                conversation_id: Some("chat-f2".into()),
            },
            subject: subject.into(),
            delivery_status: MemoryTurnDeliveryStatus::Delivered,
            source: MemoryTurnSource {
                ingress: IngressKind::User,
                channel: "cli".into(),
                provider: None,
                protocol: MemoryTurnProtocol::Native,
                endpoint: None,
                model_alias: None,
                model_resolved: None,
                request_id: None,
                client_conversation_hint: None,
            },
            actor: None,
            input_messages: vec![TranscriptInputMessage::user(format!("u-{seq}"))],
            assistant_messages: vec![TranscriptAssistantMessage::complete(
                TranscriptInputMessage::assistant(format!("a-{seq}")),
            )],
            tool_observations: Vec::new(),
            external_content_used: false,
            candidate_ids: Vec::new(),
        };
        let mut rec = TranscriptTurnRecord::from_delta_with_learning_evidence(
            &key,
            seq,
            &delta,
            Vec::new(),
            None,
            now + seq,
        )
        .unwrap();
        rec.source_scope = Some(Box::new(scope.clone()));
        rec
    };

    let t1 = make_record("turn-f2-1", 1);
    let intent1 = bm_core::memory::CanonicalTurnAppendIntent {
        transcript: TranscriptAppendIntent {
            record: t1,
            conversation_alias: None,
        },
        observed_turn_count: 0,
    };
    let mut noop_hook =
        |_snap: &dyn crate::storage::backend::StorageSnapshot,
         _rec: &bm_core::memory::TranscriptTurnRecord| { Ok((Vec::new(), Vec::new())) };
    p.append_authorized_canonical_turn_with_proof_and_perception(
        &intent1,
        None,
        Vec::new(),
        Some(&mut noop_hook),
    )
    .expect("first visual turn with exact observed_turn_count=0 commits");

    let t2 = make_record("turn-f2-2", 2);
    let stale_intent = bm_core::memory::CanonicalTurnAppendIntent {
        transcript: TranscriptAppendIntent {
            record: t2,
            conversation_alias: None,
        },
        observed_turn_count: 0,
    };
    let mut stale_hook =
        |_snap: &dyn crate::storage::backend::StorageSnapshot,
         _rec: &bm_core::memory::TranscriptTurnRecord| { Ok((Vec::new(), Vec::new())) };
    let err = p
        .append_authorized_canonical_turn_with_proof_and_perception(
            &stale_intent,
            None,
            Vec::new(),
            Some(&mut stale_hook),
        )
        .expect_err("visual turn without intake authority must reject stale observed_turn_count");
    assert!(
        matches!(
            err,
            bm_core::Error::Conflict {
                stage: "canonical_turn_intake",
                ..
            }
        ),
        "expected canonical_turn_intake conflict, got: {err:?}"
    );
}
