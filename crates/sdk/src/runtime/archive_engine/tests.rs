//! Unit and cross-backend portable tests for `runtime::archive_engine`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use bm_core::budget::TranscriptGovernanceBudget;
use bm_core::feature_gate::ProfileId;
use bm_core::memory::{
    AttributionConfidence, BeginTurnIntent, ConversationKey, FinishTurnIntent, IngressKind,
    MemoryMutationEffect, MemoryMutationOperationIdentity, MemoryMutationOperationKind,
    MemoryMutationReceipt, MemoryTurnProtocol, MemoryTurnSource, PerceptionModality,
    PerceptionRetentionCeiling, PerceptionScope, PerceptionSourceKey, PerceptionSourceKind,
    PerceptionSourceRef, PerceptionTime, StaleOpenTurnPolicy, SubjectAttribution,
    TranscriptItemInput, TranscriptLifecycleState, TranscriptRedactionState, TranscriptTurnHeader,
    TurnTerminalStatus, VisualClassification, VisualEvidenceOrigin, VisualObservation,
    VisualObservationUncertainty, VisualSensitivity, MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use serde_json::{json, Value};

use crate::ops::{
    MemoryArchiveScope, MemorySpaceExportRequest, MemorySpaceImportConflict,
    MemorySpacePrivateMaterialPolicy,
};
use crate::runtime::perception_store::{
    perception_episode_storage_key, perception_media_storage_key, perception_source_fence_key,
    perception_turn_taint_key, sha256_prefixed, PerceptionDeliveryEvidenceV1,
    PerceptionEpisodeEvidenceV1, PerceptionMediaOwnerRefV1, PerceptionSourceRetentionBanV1,
    PerceptionTurnTaintInput, PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_EPISODE_SCHEMA_VERSION,
    PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE, PERCEPTION_MEDIA_NAMESPACE,
    PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
    PERCEPTION_TURN_TAINT_NAMESPACE,
};
use crate::runtime::scoped_adapters::ScopedStoragePlatform;
use crate::runtime::transcript_store::cursor::fresh_keyring;
use crate::runtime::transcript_store::keys::keyring_key;
use crate::storage::config::StoreBackendConfig;
use crate::storage::schema::{
    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, SUBJECT_AUTHORITY_NAMESPACE,
    TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
};
use crate::storage::types::{
    MemoryStoreEvent, MemoryStoreEventKind, Mutation, StoreEventScope, WriteBatch, WritePrivilege,
};
use crate::storage::MemoryStorage;

use super::portable_ops::{
    export_memory_space, export_memory_space_with_visual_media, import_memory_space,
};
use super::projection::reconcile_transcript_non_regression;
use super::types::{
    build_v37_archive_root, canonical_json_digest, decode_verified_archive, empty_v37_snapshot,
    encode_verified_archive, CanonicalArchiveEntry, VerifiedArchiveEnvelopeV1,
};

pub(super) fn native_profile() -> ProfileId {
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
        ProfileId::ServerLinuxMemoryGateway
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        ProfileId::DesktopLinuxEmbeddedSdk
    }
}

pub(super) fn temp_dir(label: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!(
        "bm-archive-s3a2-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&base).unwrap();
    base
}

pub(super) fn subj_scope(space: &str, subject: &str) -> MemoryArchiveScope {
    MemoryArchiveScope::subject(space, subject).unwrap()
}

pub(super) fn event_scope(space: &str, subject: &str) -> StoreEventScope {
    StoreEventScope::new("agent-1", subject, "cli", "chat-1")
        .with_memory_space(space)
        .with_subject(subject)
}

pub(super) fn make_event(
    id: &str,
    space: &str,
    subject: &str,
    plane: &str,
    key: &str,
) -> MemoryStoreEvent {
    MemoryStoreEvent::new(
        id,
        MemoryStoreEventKind::MemoryWrite,
        event_scope(space, subject),
        1_000,
    )
    .with_plane(plane)
    .with_record_key(key)
}

pub(super) fn make_receipt(
    op_id: &str,
    space: &str,
    subject: &str,
    kind: MemoryMutationOperationKind,
    fill: char,
) -> MemoryMutationReceipt {
    let identity =
        MemoryMutationOperationIdentity::new(op_id, space, subject, "actor-1", kind).unwrap();
    let hex = std::iter::repeat_n(fill, 64).collect::<String>();
    MemoryMutationReceipt::new(
        identity,
        &format!("sha256:{hex}"),
        &format!("sha256:{}", "1".repeat(64)),
        &format!("sha256:{}", "2".repeat(64)),
        MemoryMutationEffect::Changed,
        1,
        1_000,
    )
    .unwrap()
}

pub(super) fn sample_source(source_id: &str) -> PerceptionSourceKey {
    PerceptionSourceKey {
        subject_incarnation: 1,
        host_id: "host-1".into(),
        device_id: Some("cam-0".into()),
        source_id: source_id.into(),
        source_generation: 1,
    }
}

pub(super) fn seed_visual_episode(
    platform: &ScopedStoragePlatform,
    space: &str,
    subject: &str,
    source_id: &str,
    episode_id: &str,
    media_bytes: &[u8],
) -> (String, String, PerceptionSourceKey) {
    let src = sample_source(source_id);
    let p_scope = PerceptionScope {
        memory_space_id: space.into(),
        subject_id: subject.into(),
        relationship_id: None,
        session_id: "sess-1".into(),
        turn_id: Some("turn-1".into()),
        step_id: None,
    };
    let ev_scope = event_scope(space, subject);
    let pstore = platform.perception_store();
    pstore
        .register_source_authorization(
            &p_scope,
            &src,
            PerceptionSourceKind::HostVisualObservation,
            0,
            1,
            PerceptionRetentionCeiling::DurableMedia,
            true,
            ev_scope.clone(),
            format!("tx-auth-{subject}-{episode_id}"),
            100,
        )
        .unwrap();
    let ep_key = perception_episode_storage_key(space, subject, &src, episode_id).unwrap();
    let media_key = perception_media_storage_key(&ep_key);
    let episode = PerceptionEpisodeEvidenceV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: space.into(),
        subject_id: subject.into(),
        relationship_id: None,
        source: src.clone(),
        revoke_epoch: 0,
        authorization_generation: 1,
        episode_id: episode_id.into(),
        input_id: format!("in-{episode_id}"),
        modality: PerceptionModality::Visual,
        source_kind: PerceptionSourceKind::HostVisualObservation,
        origin_ref: PerceptionSourceRef::Sensor {
            sensor_id: "cam-0".into(),
        },
        time: PerceptionTime {
            observed_at_unix_ms: Some(1_000),
            presented_at_unix_ms: 1_050,
        },
        retention_ceiling: PerceptionRetentionCeiling::DurableMedia,
        audio_free_video_sha256: None,
        observation: Some(VisualObservation {
            scope: p_scope,
            source_key: src.clone(),
            revoke_epoch: 0,
            input_id: format!("in-{episode_id}"),
            observed_at_unix_ms: Some(1_000),
            text: format!("desk mug {episode_id}"),
            search_terms: vec!["mug".into()],
            uncertainty: VisualObservationUncertainty::Low,
            evidence_origin: VisualEvidenceOrigin::BeetleInference {
                provider_id: "vision-test".into(),
                request_receipt_digest: format!("sha256:{}", "d".repeat(64)),
                inference_digest: format!("sha256:{}", "e".repeat(64)),
            },
            classification: VisualClassification {
                subject_attribution: SubjectAttribution::VerifiedCurrentUser,
                attribution_confidence: AttributionConfidence::High,
                visible_person_count: Some(1),
                third_party_present: false,
                sensitivity: VisualSensitivity::Ordinary,
                minor_present: false,
                sensitive_document_present: false,
                attribution_evidence_refs: vec!["ev-1".into()],
                conflicting_evidence: false,
            },
        }),
        delivery: Some(PerceptionDeliveryEvidenceV1 {
            input_id: format!("in-{episode_id}"),
            packet_id: "pkt-1".into(),
            turn_id: "turn-1".into(),
            final_request_sha256: format!("sha256:{}", "a".repeat(64)),
            sent_media_sha256: format!("sha256:{}", "b".repeat(64)),
            receipt_sha256: format!("sha256:{}", "c".repeat(64)),
        }),
        media: Some(PerceptionMediaOwnerRefV1 {
            key: media_key.clone(),
            sha256: sha256_prefixed(media_bytes),
            mime: "image/jpeg".into(),
            byte_len: media_bytes.len(),
        }),
    };
    pstore
        .persist_perception_episode(
            episode,
            Some(Arc::from(media_bytes)),
            ev_scope,
            format!("tx-ep-{subject}-{episode_id}"),
            110,
        )
        .unwrap();
    (ep_key, media_key, src)
}

pub(super) fn seed_settled_turn(
    platform: &ScopedStoragePlatform,
    space: &str,
    subject: &str,
    conv: &str,
    turn_id: &str,
    _seq: u64,
    text: &str,
) -> String {
    let key = ConversationKey::new(space, "cli", conv).unwrap();
    let ts = platform.transcript_store();
    let budget = TranscriptGovernanceBudget::for_profile(native_profile());
    let src = MemoryTurnSource {
        ingress: IngressKind::User,
        channel: "cli".into(),
        provider: None,
        protocol: MemoryTurnProtocol::Native,
        endpoint: None,
        model_alias: None,
        model_resolved: None,
        request_id: None,
        client_conversation_hint: None,
    };
    let begin = BeginTurnIntent {
        key: key.clone(),
        turn_id: turn_id.into(),
        parent_turn_id: None,
        supersedes_turn_id: None,
        stale_open_turn_policy: StaleOpenTurnPolicy::AutoInterrupt,
        initial_items: vec![TranscriptItemInput::UserMessage {
            text: text.into(),
            attachments: Vec::new(),
            steering: false,
            observed_at: 1_000,
            reply_to_item_id: None,
            actor: None,
            external_content: false,
        }],
        source: src,
        actor: None,
        mounted_relationship_id: None,
        host_refs: Vec::new(),
        now_secs: 1_000,
    };
    let (rep, _) = ts
        .begin_turn_with_scope(subject, &begin, &budget, None, None)
        .unwrap();
    let fin = FinishTurnIntent {
        key,
        turn_id: turn_id.into(),
        terminal_status: TurnTerminalStatus::Completed,
        execution_observation: None,
        learning_input: None,
        selection_receipt_id: None,
        now_secs: 1_005,
    };
    ts.finish_turn_with_chat_id(subject, &fin, &budget, Some(conv), None)
        .unwrap();
    rep.header.storage_key()
}

fn open_backend_platform(cfg: StoreBackendConfig) -> ScopedStoragePlatform {
    let storage = MemoryStorage::open(cfg).unwrap();
    ScopedStoragePlatform::from_storage(storage).unwrap()
}

#[test]
fn golden_canonical_json_digest_and_v37_archive_root_envelope() {
    let val = json!({"q":"line\n\"", "b":-12, "a":[null, true, {"z":"蓝鲸"}]});
    assert_eq!(
        canonical_json_digest(&val).unwrap(),
        (
            55,
            "554a1cf9d40e18af666bce6235fc1f1ed5d18ce3f99651aba448ab0561f12449".to_string()
        )
    );
    let entry = CanonicalArchiveEntry::json("world_sense", "k1", &json!({"x": 1})).unwrap();
    let root = build_v37_archive_root(
        subj_scope("space-g", "subj-g"),
        MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        vec![entry],
    )
    .unwrap();
    // Independently computed via Python hashlib over Store v37 domain framing (`beetle_memory_store_schema`).
    assert_eq!(
        root.closure_sha256,
        "159a64a7497f5034af634152a9493c375e49e89e406be290b75959b72243d775"
    );

    // Verified envelope round-trip + tamper + unknown field rejection.
    let src = open_backend_platform(StoreBackendConfig::in_memory(native_profile()).unwrap());
    src.storage()
        .commit(
            WriteBatch::new("seed-env")
                .with_mutation(Mutation::PutJson {
                    namespace: "world_sense".into(),
                    key: "ws-1".into(),
                    value: json!({"memory_space_id":"space-g","mounted_subject_id":"subj-g","ok":true}),
                })
                .with_mutation(Mutation::AppendEvent(make_event(
                    "ev-pub-1",
                    "space-g",
                    "subj-g",
                    "world_sense",
                    "ws-1",
                ))),
        )
        .unwrap();
    let exported = export_memory_space(
        &src,
        MemorySpaceExportRequest {
            scope: subj_scope("space-g", "subj-g"),
            private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        },
        None,
    )
    .unwrap();
    let bytes = encode_verified_archive(&exported.archive).unwrap();
    let decoded = decode_verified_archive(&bytes).unwrap();
    assert_eq!(decoded.root, exported.archive.root);

    // Tamper 1 byte in snapshot event payload.
    let mut env: VerifiedArchiveEnvelopeV1 = serde_json::from_slice(&bytes).unwrap();
    env.snapshot.events[0].record_key = "tampered".into();
    let bad = serde_json::to_vec(&env).unwrap();
    assert!(decode_verified_archive(&bad).is_err());

    // Tamper policy / scope.
    let mut env_policy: VerifiedArchiveEnvelopeV1 = serde_json::from_slice(&bytes).unwrap();
    env_policy.root.private_material_policy = MemorySpacePrivateMaterialPolicy::IncludePrivate;
    assert!(decode_verified_archive(&serde_json::to_vec(&env_policy).unwrap()).is_err());

    // Unknown field rejected by deny_unknown_fields.
    let mut raw_val: Value = serde_json::from_slice(&bytes).unwrap();
    raw_val
        .as_object_mut()
        .unwrap()
        .insert("extraUnknownField".into(), json!(true));
    assert!(decode_verified_archive(&serde_json::to_vec(&raw_val).unwrap()).is_err());
}

fn run_portable_roundtrip_and_isolation(src_cfg: StoreBackendConfig, dst_cfg: StoreBackendConfig) {
    let src = open_backend_platform(src_cfg);
    let space = "space-p";
    let subj_a = "subj-a";
    let subj_b = "subj-b";

    // Seed visual episode + media for both Subject A and Subject B.
    let media_a = b"\xff\xd8\xff\xe0media-a-bytes";
    let media_b = b"\xff\xd8\xff\xe0media-b-bytes";
    let (ep_a, media_key_a, _) = seed_visual_episode(&src, space, subj_a, "src-a", "ep-a", media_a);
    let (ep_b, media_key_b, _) = seed_visual_episode(&src, space, subj_b, "src-b", "ep-b", media_b);

    // Seed protected authority, receipts (public/private/protected), keyring, and events.
    let pub_rcpt = make_receipt(
        "op-pub",
        space,
        subj_a,
        MemoryMutationOperationKind::Write,
        'a',
    );
    let prot_rcpt = make_receipt(
        "op-prot",
        space,
        subj_a,
        MemoryMutationOperationKind::SoulProvision,
        'b',
    );
    src.storage()
        .commit(
            WriteBatch::new("seed-auth")
                .with_privilege(WritePrivilege::SubjectAuthority)
                .with_mutation(Mutation::PutJson {
                    namespace: SUBJECT_AUTHORITY_NAMESPACE.into(),
                    key: "auth-a".into(),
                    value: json!({"subject":"subj-a"}),
                }),
        )
        .unwrap();
    src.storage()
        .commit(
            WriteBatch::new("seed-prot")
                .with_privilege(WritePrivilege::NonproductionTamper)
                .with_mutation(Mutation::PutJson {
                    namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
                    key: pub_rcpt.identity.storage_key(),
                    value: serde_json::to_value(&pub_rcpt).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
                    key: prot_rcpt.identity.storage_key(),
                    value: serde_json::to_value(&prot_rcpt).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: TRANSCRIPT_QUERY_KEYRING_NAMESPACE.into(),
                    key: keyring_key(space),
                    value: serde_json::to_value(fresh_keyring(space, 100).unwrap()).unwrap(),
                })
                .with_mutation(Mutation::AppendEvent(make_event(
                    "ev-a-pub",
                    space,
                    subj_a,
                    "world_sense",
                    "ws-a",
                )))
                .with_mutation(Mutation::AppendEvent(make_event(
                    "ev-b-pub",
                    space,
                    subj_b,
                    "world_sense",
                    "ws-b",
                )))
                .with_mutation(Mutation::AppendEvent(
                    MemoryStoreEvent::new(
                        "ev-shared",
                        MemoryStoreEventKind::RuntimeLifecycle,
                        StoreEventScope::system("boot")
                            .with_memory_space(space)
                            .with_shared_program(),
                        1_000,
                    )
                    .with_plane("runtime_lifecycle")
                    .with_record_key("boot"),
                )),
        )
        .unwrap();

    // Visual media export requires IncludePrivate + Subject scope.
    assert!(export_memory_space_with_visual_media(
        &src,
        MemorySpaceExportRequest {
            scope: subj_scope(space, subj_a),
            private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        },
        None,
    )
    .is_err());
    assert!(export_memory_space_with_visual_media(
        &src,
        MemorySpaceExportRequest {
            scope: MemoryArchiveScope::shared_program(space).unwrap(),
            private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
        },
        None,
    )
    .is_err());

    // SharedProgram export keeps zero JSON/blobs and only shared disclosed events.
    let shared = export_memory_space(
        &src,
        MemorySpaceExportRequest {
            scope: MemoryArchiveScope::shared_program(space).unwrap(),
            private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        },
        None,
    )
    .unwrap();
    assert!(shared.archive.snapshot.json.is_empty());
    assert!(shared.archive.snapshot.blobs.is_empty());
    assert_eq!(shared.archive.snapshot.events.len(), 1);
    assert_eq!(shared.archive.snapshot.events[0].event_id, "ev-shared");

    // Private visual export of Subject A excludes protected local owners & keyring.
    let exp_priv = export_memory_space_with_visual_media(
        &src,
        MemorySpaceExportRequest {
            scope: subj_scope(space, subj_a),
            private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
        },
        None,
    )
    .unwrap();
    assert!(!exp_priv
        .archive
        .snapshot
        .json
        .contains_key(SUBJECT_AUTHORITY_NAMESPACE));
    assert!(!exp_priv
        .archive
        .snapshot
        .json
        .contains_key(PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE));
    assert!(!exp_priv
        .archive
        .snapshot
        .json
        .contains_key(TRANSCRIPT_QUERY_KEYRING_NAMESPACE));
    assert_eq!(
        exp_priv.archive.snapshot.blobs[PERCEPTION_MEDIA_NAMESPACE][&media_key_a],
        media_a
    );
    assert!(exp_priv
        .archive
        .snapshot
        .json
        .get(MEMORY_MUTATION_RECEIPT_NAMESPACE)
        .is_some_and(|m| m.len() == 1));

    // Import Subject A into destination that already holds Subject B (JSON + blobs + events).
    let dst = open_backend_platform(dst_cfg);
    seed_visual_episode(&dst, space, subj_b, "src-b", "ep-b", media_b);
    dst.storage()
        .commit(
            WriteBatch::new("seed-dst-ev-b").with_mutation(Mutation::AppendEvent(make_event(
                "ev-b-pub",
                space,
                subj_b,
                "world_sense",
                "ws-b",
            ))),
        )
        .unwrap();
    let imp = import_memory_space(
        &dst,
        subj_scope(space, subj_a),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        exp_priv.archive.clone(),
        None,
    )
    .unwrap();
    assert!(imp.inserted_json_docs > 0);
    assert_eq!(
        dst.storage()
            .get_blob(PERCEPTION_MEDIA_NAMESPACE, &media_key_a)
            .unwrap()
            .as_deref(),
        Some(media_a.as_slice())
    );
    // Sibling Subject B doc, blob, and event MUST survive intact.
    assert!(dst
        .storage()
        .get_json(PERCEPTION_EPISODE_NAMESPACE, &ep_b)
        .unwrap()
        .is_some());
    assert_eq!(
        dst.storage()
            .get_blob(PERCEPTION_MEDIA_NAMESPACE, &media_key_b)
            .unwrap()
            .as_deref(),
        Some(media_b.as_slice())
    );
    let dst_events = dst.storage().with_snapshot(|s| s.read_events()).unwrap();
    assert!(dst_events.iter().any(|e| e.event_id == "ev-b-pub"));
    assert!(dst_events.iter().any(|e| e.event_id == "ev-a-pub"));

    // Public (ExcludePrivate) export strips visual media and private receipts.
    let exp_pub = export_memory_space(
        &src,
        MemorySpaceExportRequest {
            scope: subj_scope(space, subj_a),
            private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        },
        None,
    )
    .unwrap();
    assert!(exp_pub.archive.snapshot.blobs.is_empty());
    assert!(exp_pub
        .archive
        .snapshot
        .json
        .get(PERCEPTION_EPISODE_NAMESPACE)
        .is_none_or(|m| m.is_empty()));
    let _ = ep_a;
}

#[test]
fn portable_archive_roundtrip_across_in_memory_and_embedded() {
    run_portable_roundtrip_and_isolation(
        StoreBackendConfig::in_memory(native_profile()).unwrap(),
        StoreBackendConfig::in_memory(native_profile()).unwrap(),
    );
    let src_dir = temp_dir("emb-src");
    let dst_dir = temp_dir("emb-dst");
    run_portable_roundtrip_and_isolation(
        StoreBackendConfig::embedded_persistent(&src_dir, ProfileId::EspStandaloneMemory).unwrap(),
        StoreBackendConfig::embedded_persistent(&dst_dir, ProfileId::EspStandaloneMemory).unwrap(),
    );
    let _ = std::fs::remove_dir_all(src_dir);
    let _ = std::fs::remove_dir_all(dst_dir);
}

#[test]
fn visual_import_fences_and_taint_conflict_are_enforced() {
    let space = "space-vf";
    let subj = "subj-vf";
    let src = open_backend_platform(StoreBackendConfig::in_memory(native_profile()).unwrap());
    let (ep_key, _, src_key) =
        seed_visual_episode(&src, space, subj, "src-v", "ep-v", b"\xff\xd8\xff\xe0img");
    let taint_key = perception_turn_taint_key(space, subj, 1, "sess-1", "turn-1").unwrap();
    let taint_v1 = src
        .perception_store()
        .mark_turn_taint(
            &PerceptionScope {
                memory_space_id: space.into(),
                subject_id: subj.into(),
                relationship_id: None,
                session_id: "sess-1".into(),
                turn_id: Some("turn-1".into()),
                step_id: None,
            },
            PerceptionTurnTaintInput {
                source: &src_key,
                input_id: "in-1",
                revoke_epoch: 0,
                retention_ceiling: PerceptionRetentionCeiling::DurableMedia,
            },
            event_scope(space, subj),
            120,
        )
        .unwrap();
    let exported = export_memory_space_with_visual_media(
        &src,
        MemorySpaceExportRequest {
            scope: subj_scope(space, subj),
            private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
        },
        None,
    )
    .unwrap();

    // Tombstone blocks import.
    let dst_tomb = open_backend_platform(StoreBackendConfig::in_memory(native_profile()).unwrap());
    dst_tomb
        .storage()
        .commit(WriteBatch::new("tomb").with_mutation(Mutation::PutJson {
            namespace: PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(),
            key: ep_key.clone(),
            value: json!({"deleted": true}),
        }))
        .unwrap();
    assert!(import_memory_space(
        &dst_tomb,
        subj_scope(space, subj),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        exported.archive.clone(),
        None,
    )
    .is_err());

    // Source retention ban blocks import.
    let dst_ban = open_backend_platform(StoreBackendConfig::in_memory(native_profile()).unwrap());
    let fence_key = perception_source_fence_key(space, subj, None, &src_key).unwrap();
    let ban = PerceptionSourceRetentionBanV1 {
        subject_incarnation: src_key.subject_incarnation,
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: space.into(),
        subject_id: subj.into(),
        relationship_id: None,
        host_id: src_key.host_id.clone(),
        device_id: src_key.device_id.clone(),
        source_id: src_key.source_id.clone(),
        policy_revision: 1,
        retention_ceiling: PerceptionRetentionCeiling::CurrentTurn,
        updated_at_unix_secs: 200,
    };
    dst_ban
        .storage()
        .commit(WriteBatch::new("ban").with_mutation(Mutation::PutJson {
            namespace: PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(),
            key: fence_key,
            value: serde_json::to_value(ban).unwrap(),
        }))
        .unwrap();
    assert!(import_memory_space(
        &dst_ban,
        subj_scope(space, subj),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        exported.archive.clone(),
        None,
    )
    .is_err());

    // Stricter active source authorization (DurableSemantic vs DurableMedia) blocks import.
    let dst_strict =
        open_backend_platform(StoreBackendConfig::in_memory(native_profile()).unwrap());
    let p_scope = PerceptionScope {
        memory_space_id: space.into(),
        subject_id: subj.into(),
        relationship_id: None,
        session_id: "sess-1".into(),
        turn_id: Some("turn-1".into()),
        step_id: None,
    };
    dst_strict
        .perception_store()
        .register_source_authorization(
            &p_scope,
            &src_key,
            PerceptionSourceKind::HostVisualObservation,
            0,
            1,
            PerceptionRetentionCeiling::DurableSemantic,
            true,
            event_scope(space, subj),
            "tx-auth-strict".into(),
            130,
        )
        .unwrap();
    assert!(import_memory_space(
        &dst_strict,
        subj_scope(space, subj),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        exported.archive.clone(),
        None,
    )
    .is_err());

    // Identical taint succeeds; differing taint conflicts.
    let dst_taint = open_backend_platform(StoreBackendConfig::in_memory(native_profile()).unwrap());
    dst_taint
        .storage()
        .commit(
            WriteBatch::new("taint-same").with_mutation(Mutation::PutJson {
                namespace: PERCEPTION_TURN_TAINT_NAMESPACE.into(),
                key: taint_key,
                value: serde_json::to_value(&taint_v1).unwrap(),
            }),
        )
        .unwrap();
    assert!(import_memory_space(
        &dst_taint,
        subj_scope(space, subj),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        exported.archive.clone(),
        None,
    )
    .is_ok());
    let dst_diff = open_backend_platform(StoreBackendConfig::in_memory(native_profile()).unwrap());
    dst_diff
        .perception_store()
        .mark_turn_taint(
            &p_scope,
            PerceptionTurnTaintInput {
                source: &src_key,
                input_id: "in-2",
                revoke_epoch: 0,
                retention_ceiling: PerceptionRetentionCeiling::DurableMedia,
            },
            event_scope(space, subj),
            125,
        )
        .unwrap();
    assert!(import_memory_space(
        &dst_diff,
        subj_scope(space, subj),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        exported.archive.clone(),
        None,
    )
    .is_err());

    // Corrupt procedural feedback job must fail closed rather than be silently skipped.
    let dst_bad_job =
        open_backend_platform(StoreBackendConfig::in_memory(native_profile()).unwrap());
    dst_bad_job
        .storage()
        .commit(WriteBatch::new("bad-job").with_mutation(Mutation::PutJson {
            namespace: crate::runtime::recall_store::PROCEDURAL_FEEDBACK_JOB_NAMESPACE.into(),
            key: "corrupt-job".into(),
            value: json!({"not_a_valid_job": true}),
        }))
        .unwrap();
    assert!(import_memory_space(
        &dst_bad_job,
        subj_scope(space, subj),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        exported.archive,
        None,
    )
    .is_err());
    let _ = (empty_v37_snapshot(), CONVERSATION_TRANSCRIPT_TURN_NAMESPACE);
}

#[test]
fn reconcile_transcript_non_regression_covers_all_three_conflicts_and_rebind() {
    let p = open_backend_platform(StoreBackendConfig::in_memory(native_profile()).unwrap());
    let scope = subj_scope("space-t", "subj-t");
    let hk = seed_settled_turn(&p, "space-t", "subj-t", "conv-1", "turn-1", 1, "hello");
    let raw = p
        .storage()
        .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &hk)
        .unwrap()
        .unwrap();
    let mut live_header: TranscriptTurnHeader = serde_json::from_value(raw.clone()).unwrap();
    let live_turns = BTreeMap::from([(hk.clone(), raw.clone())]);

    // 1. TranscriptTurnsOmitted when incoming omits a plain settled turn.
    let mut inc_empty = BTreeMap::new();
    let err =
        reconcile_transcript_non_regression(&scope, &live_turns, &[], &mut inc_empty).unwrap_err();
    assert!(format!("{err:?}").contains("TranscriptTurnsOmitted"));

    // 2. ExistingTranscriptDiffers when incoming diverges from public projection.
    let mut altered = live_header.clone();
    altered.item_count += 1;
    let mut inc_diff = BTreeMap::from([(hk.clone(), serde_json::to_value(altered).unwrap())]);
    let err =
        reconcile_transcript_non_regression(&scope, &live_turns, &[], &mut inc_diff).unwrap_err();
    assert!(format!("{err:?}").contains("ExistingTranscriptDiffers"));

    // 3. ProtectedTranscriptSourceMissing when local turn is RawDeleted.
    let saved_header = live_header.clone();
    live_header.lifecycle_state = TranscriptLifecycleState::RawDeleted;
    live_header.redaction_state = TranscriptRedactionState::RawDeleted;
    if let Some(summary) = &mut live_header.settled_summary {
        summary.tool_observations.clear();
        summary.host_ui_visible_count = 0;
        summary.host_ui_first_observed_at = None;
        summary.host_ui_last_observed_at = None;
        for msg in &mut summary.message_refs {
            msg.raw_deleted = true;
            msg.content_sha256 =
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into();
        }
    }
    let prot_turns = BTreeMap::from([(hk.clone(), serde_json::to_value(&live_header).unwrap())]);
    let mut inc_miss = BTreeMap::new();
    let err =
        reconcile_transcript_non_regression(&scope, &prot_turns, &[], &mut inc_miss).unwrap_err();
    assert!(
        format!("{err:?}").contains("ProtectedTranscriptSourceMissing"),
        "got {err:?}"
    );

    // 4. Local selection_receipt_id preserved & signals rebound=true.
    let mut live_header = saved_header;
    live_header.selection_receipt_id = Some("rcpt-local".into());
    let live_with_ev = BTreeMap::from([(hk.clone(), serde_json::to_value(&live_header).unwrap())]);
    let projected = super::disclosure::public_procedural_turn_header_projection(&live_header);
    let mut inc_proj = BTreeMap::from([(hk.clone(), serde_json::to_value(&projected).unwrap())]);
    let rebound =
        reconcile_transcript_non_regression(&scope, &live_with_ev, &[], &mut inc_proj).unwrap();
    assert!(rebound);
    let merged: TranscriptTurnHeader = serde_json::from_value(inc_proj[&hk].clone()).unwrap();
    assert_eq!(merged.selection_receipt_id.as_deref(), Some("rcpt-local"));
    let _ = MemorySpaceImportConflict::ExistingTranscriptDiffers;
}

#[cfg(feature = "sqlite-store")]
#[test]
fn portable_import_on_delete_strict_sqlite_does_not_deadlock() {
    let dir = temp_dir("portable-delstrict");
    let src_cfg = StoreBackendConfig::sqlite(dir.join("src.db"), native_profile())
        .unwrap()
        .with_sqlite_journal_mode(crate::storage::error::SqliteJournalMode::DeleteStrict);
    let dst_cfg = StoreBackendConfig::sqlite(dir.join("dst.db"), native_profile())
        .unwrap()
        .with_sqlite_journal_mode(crate::storage::error::SqliteJournalMode::DeleteStrict);
    run_portable_roundtrip_and_isolation(src_cfg, dst_cfg);
    let _ = std::fs::remove_dir_all(dir);
}
