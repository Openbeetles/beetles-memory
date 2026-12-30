//! Comprehensive parity, negative, and independent golden-vector tests for `transcript_store`
//! across both `InMemory` and `Embedded` backends.

use std::collections::BTreeSet;

use bm_core::budget::TranscriptGovernanceBudget;
use bm_core::feature_gate::ProfileId;
use bm_core::memory::{
    AppendTurnItemsIntent, AssistantMessageSettlement, BeginTurnIntent, CanonicalTurnDelta,
    ConversationKey, ConversationScope, CreateConversationIntent, DerivedMemoryPlane,
    DerivedMemoryRef, FinishTurnIntent, HostRefVisibility, IngressKind,
    MemoryMutationOperationIdentity, MemoryMutationOperationKind, MemoryTurnDeliveryStatus,
    MemoryTurnProtocol, MemoryTurnSource, PrivateFactScope, ReadTranscriptBlobQuery,
    StaleOpenTurnPolicy, SubjectDescriptor, SubjectRegistry, SubjectScopedRuntime, TextBodyRef,
    TranscriptAnchor, TranscriptAppendIntent, TranscriptAssistantMessage, TranscriptAttrEnvelope,
    TranscriptAttrGovernance, TranscriptAttrRedactionPolicy, TranscriptAttrScope,
    TranscriptAttrSource, TranscriptAttrSourceKind, TranscriptAttrTarget, TranscriptAttrValueKind,
    TranscriptBlobSlot, TranscriptCatalogLifecycle, TranscriptCatalogQuery,
    TranscriptCompactionCheckpoint, TranscriptEvidenceRef, TranscriptInputMessage,
    TranscriptItemInput, TranscriptItemPayload, TranscriptLifecycleGranularity,
    TranscriptLifecycleRequest, TranscriptLifecycleTransition, TranscriptLocator,
    TranscriptQueryCursor, TranscriptReplayView, TranscriptSearchLifecycle,
    TranscriptSearchNormalizerV1, TranscriptSearchQuery, TranscriptSearchScope,
    TranscriptSearchSort, TranscriptTimelineAnchor, TranscriptTimelineQuery, TranscriptTurnRecord,
    TranscriptUtcRange, TurnPhase, TurnTerminalStatus,
};
use bm_core::Error;

use crate::storage::config::StoreBackendConfig;
use crate::storage::schema::{
    COMPACTION_CHECKPOINT_NAMESPACE, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
    TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
};
use crate::storage::types::{Mutation, WriteBatch};
use crate::storage::MemoryStorage;

use super::compaction::StoredCheckpoint;
use super::cursor::{
    decode_cursor_at, encode_cursor, TranscriptQueryCursorClaimsV1, TranscriptQueryKeyringV1,
    TranscriptQuerySigningKeyV1, TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
};
use super::keys::{
    catalog_head_key, catalog_state_key, keyring_key, search_message_manifest_key,
    stable_hash_bytes_hex32,
};
use super::lifecycle::NoopLifecycleHooks;
use super::TranscriptStore;

fn test_budget() -> TranscriptGovernanceBudget {
    TranscriptGovernanceBudget::for_profile(ProfileId::DesktopMacosEmbeddedSdk)
}

fn gov_digest() -> String {
    format!("sha256:{}", "00".repeat(32))
}

fn test_scope(space: &str, subject: &str) -> PrivateFactScope {
    let mut reg = SubjectRegistry::empty(space);
    reg.upsert_subject(SubjectDescriptor::agent_persona(subject, "Subject"))
        .expect("upsert subject");
    let mut runtime = SubjectScopedRuntime::single_agent_default(space, "agent-1", None).unwrap();
    runtime.memory_space_id = space.to_string();
    runtime.mounted_subject_id = subject.to_string();
    runtime.actor_subject_id = subject.to_string();
    PrivateFactScope::resolve(&reg, &runtime).expect("resolve scope")
}

fn test_source() -> MemoryTurnSource {
    MemoryTurnSource {
        ingress: IngressKind::User,
        channel: "ch-1".to_string(),
        provider: None,
        protocol: MemoryTurnProtocol::Native,
        endpoint: None,
        model_alias: None,
        model_resolved: None,
        request_id: None,
        client_conversation_hint: None,
    }
}

fn make_store(embedded: bool) -> TranscriptStore {
    let cfg = if embedded {
        StoreBackendConfig::embedded(ProfileId::EspStandaloneMemory).expect("embedded cfg")
    } else {
        StoreBackendConfig::in_memory(ProfileId::DesktopMacosEmbeddedSdk).expect("in_memory cfg")
    };
    let storage = MemoryStorage::open(cfg).expect("open storage");
    TranscriptStore::new(storage).expect("new transcript store")
}

fn user_item(text: &str, now: u64) -> TranscriptItemInput {
    TranscriptItemInput::UserMessage {
        text: text.to_string(),
        attachments: Vec::new(),
        steering: false,
        observed_at: now,
        reply_to_item_id: None,
        actor: None,
        external_content: false,
    }
}

fn assistant_item(text: &str, now: u64) -> TranscriptItemInput {
    TranscriptItemInput::AssistantMessage {
        text: text.to_string(),
        attachments: Vec::new(),
        settlement: AssistantMessageSettlement::Complete,
        observed_at: now,
        reply_to_item_id: None,
        actor: None,
        external_content: false,
    }
}

fn begin_intent(
    key: &ConversationKey,
    turn_id: &str,
    items: Vec<TranscriptItemInput>,
    now: u64,
) -> BeginTurnIntent {
    BeginTurnIntent {
        key: key.clone(),
        turn_id: turn_id.to_string(),
        parent_turn_id: None,
        supersedes_turn_id: None,
        stale_open_turn_policy: StaleOpenTurnPolicy::AutoInterrupt,
        initial_items: items,
        source: test_source(),
        actor: None,
        mounted_relationship_id: None,
        host_refs: Vec::new(),
        now_secs: now,
    }
}

#[test]
fn golden_vectors_sha256_keys_and_hmac_cursor_match_independent_python() {
    // Independently computed via Python hashlib/hmac — never copied from runtime output.
    assert_eq!(
        stable_hash_bytes_hex32(b"hello beetle memory"),
        "ebf0d9533494ea339e2de44f65eb1010"
    );
    let key = ConversationKey::new("space-a", "ch-1", "conv-1").unwrap();
    assert_eq!(
        catalog_head_key(&key, "subject-1"),
        "sha256:3fe772cd2f16c5713e974532b723fa852065aca9fa96e8e8651ca57f9d3d074f"
    );
    assert_eq!(
        catalog_state_key("space-a", "subject-1", None),
        "sha256:fa1471006e6129ecab26498fbe3ecd753875d0319100b446353b617ef4c7b912"
    );
    assert_eq!(
        catalog_state_key("space-a", "subject-1", Some("ch-1")),
        "sha256:6ff2e3364b3e791b14565aece65493b9fc51f36e03307b8e68763ba4c1d146f1"
    );
    assert_eq!(
        keyring_key("space-a"),
        "sha256:d2443fd5ff943c236c91c9eb9cb580bb19f14fe84f1f75a265e839a7b6aa306d"
    );
    let locator = TranscriptLocator {
        key: key.clone(),
        mounted_subject_id: "subject-1".to_string(),
        turn_id: "turn-1".to_string(),
        turn_sequence: 1,
        message_id: Some("msg-1".to_string()),
        observed_at: 1000,
    };
    assert_eq!(
        search_message_manifest_key(&locator),
        "sha256:a8c4bd05100e918aa4b95be7d0243c8997f638d6b0b91979b75b00f8ff2fe5d2"
    );

    let key_id = format!("sha256:{}", "aa".repeat(32));
    let incarnation = format!("sha256:{}", "bb".repeat(32));
    let keyring = TranscriptQueryKeyringV1 {
        schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
        memory_space_id: "space-a".to_string(),
        incarnation: incarnation.clone(),
        current: TranscriptQuerySigningKeyV1 {
            key_id: key_id.clone(),
            key_hex: "11".repeat(32),
            created_at: 500,
            expires_at: 5000,
        },
        previous: None,
    };
    let claims = TranscriptQueryCursorClaimsV1 {
        schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
        key_id,
        kind: "catalog".to_string(),
        direction: "backward".to_string(),
        query_digest: format!("sha256:{}", "cc".repeat(32)),
        lifecycle: "active".to_string(),
        view_context: "host_ui".to_string(),
        limit: 10,
        memory_space_id: "space-a".to_string(),
        mounted_subject_id: "subject-1".to_string(),
        channel_id: "ch-1".to_string(),
        conversation_id: "conv-1".to_string(),
        head_revision: 1,
        head_digest: format!("sha256:{}", "dd".repeat(32)),
        snapshot_upper_bound: 5,
        content_generation: 1,
        index_generation: 1,
        position: 3,
        item_position: 0,
        catalog_after: None,
        search_after: None,
        incarnation,
        issued_at: 1000,
        expires_at: 2000,
    };
    let encoded = encode_cursor(&keyring, &claims).expect("encode cursor");
    let expected_mac = "243fbd4719ac50700bdcaf60a8270de4a50d3951aa7057963010bef31a6ab45c";
    assert!(
        encoded.as_str().starts_with("btq1:") && encoded.as_str().ends_with(expected_mac),
        "cursor HMAC golden vector mismatch: {}",
        encoded.as_str()
    );

    let decoded = decode_cursor_at(&keyring, &encoded, 1500).expect("decode valid");
    assert_eq!(*decoded, claims);
    assert!(decode_cursor_at(&keyring, &encoded, 2000).is_ok());
    assert!(decode_cursor_at(&keyring, &encoded, 2001).is_err());

    let mut tampered = encoded.as_str().to_string();
    let replacement = if tampered.ends_with('a') { 'b' } else { 'a' };
    tampered.pop();
    tampered.push(replacement);
    let tampered_cursor = TranscriptQueryCursor::try_from_encoded(tampered).unwrap();
    assert!(decode_cursor_at(&keyring, &tampered_cursor, 1500).is_err());

    let mut wrong_ring = keyring.clone();
    wrong_ring.incarnation = format!("sha256:{}", "ee".repeat(32));
    assert!(decode_cursor_at(&wrong_ring, &encoded, 1500).is_err());
}

fn run_crud_query_lifecycle_parity(embedded: bool) {
    let store = make_store(embedded);
    let budget = test_budget();
    let key = ConversationKey::new("space-a", "ch-1", "conv-1").unwrap();
    let scope = test_scope("space-a", "subject-1");

    // 1. Conversation creation, alias, AutoInterrupt, dual-receipt append_turn_items_durable
    let meta = store
        .create_conversation(
            "subject-1",
            &CreateConversationIntent {
                key: key.clone(),
                title: Some("Alpha Chat".to_string()),
                external_thread_id: Some("thread-ext-1".to_string()),
                now_secs: 1000,
            },
            Some(&scope),
        )
        .expect("create conversation");
    assert_eq!(meta.title.as_deref(), Some("Alpha Chat"));
    store
        .remember_conversation_alias(&key, "subject-1", "thread-ext-2", 1001)
        .expect("alias");

    let begin1 = begin_intent(
        &key,
        "turn-1",
        vec![user_item("first open message alpha", 1010)],
        1010,
    );
    let (rep1, _) = store
        .begin_turn_with_scope(
            "subject-1",
            &begin1,
            &budget,
            Some(Box::new(scope.clone())),
            None,
        )
        .expect("begin turn-1");
    assert_eq!(rep1.header.turn_phase, TurnPhase::Open);
    assert!(rep1.auto_interrupted_turn_id.is_none());

    // Dual-receipt append_turn_items_durable: first commit, replay, conflict
    let append_intent = AppendTurnItemsIntent {
        key: key.clone(),
        turn_id: "turn-1".to_string(),
        append_op_id: "append-op-1".to_string(),
        items: vec![assistant_item("streaming chunk beta", 1011)],
        external_content_manifest: None,
        perception_source_uses: Vec::new(),
        now_secs: 1011,
    };
    let op_id = MemoryMutationOperationIdentity::new(
        "op-append-1",
        "space-a",
        "subject-1",
        "subject-1",
        MemoryMutationOperationKind::AppendTurnItems,
    )
    .unwrap();
    let digest_a = format!("sha256:{}", "12".repeat(32));
    let exec1 = store
        .append_turn_items_durable("subject-1", &append_intent, &budget, &op_id, &digest_a)
        .expect("append durable first");
    assert!(!exec1.replayed);
    let exec2 = store
        .append_turn_items_durable("subject-1", &append_intent, &budget, &op_id, &digest_a)
        .expect("append durable replay");
    assert!(exec2.replayed);
    let digest_b = format!("sha256:{}", "34".repeat(32));
    assert!(matches!(
        store.append_turn_items_durable("subject-1", &append_intent, &budget, &op_id, &digest_b),
        Err(Error::Conflict { .. })
    ));

    // Begin turn-2 -> auto-interrupts turn-1
    let begin2 = begin_intent(
        &key,
        "turn-2",
        vec![user_item("quantum rocket nebula telemetry", 1020)],
        1020,
    );
    let (rep2, _) = store
        .begin_turn_with_scope(
            "subject-1",
            &begin2,
            &budget,
            Some(Box::new(scope.clone())),
            None,
        )
        .expect("begin turn-2");
    assert_eq!(rep2.auto_interrupted_turn_id.as_deref(), Some("turn-1"));

    // Large payload forces BlobBacked storage
    let large_text = format!(
        "sentinel-blob-needle {}",
        "x".repeat(budget.transcript_inline_text_max_bytes + 256)
    );
    let app2 = store
        .append_turn_items(
            "subject-1",
            &AppendTurnItemsIntent {
                key: key.clone(),
                turn_id: "turn-2".to_string(),
                append_op_id: "append-op-2".to_string(),
                items: vec![assistant_item(&large_text, 1021)],
                external_content_manifest: None,
                perception_source_uses: Vec::new(),
                now_secs: 1021,
            },
            &budget,
        )
        .expect("append turn-2");
    assert_eq!(app2.items.len(), 1);

    let fin2 = store
        .finish_turn_with_chat_id(
            "subject-1",
            &FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-2".to_string(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: 1025,
            },
            &budget,
            Some("chat-2"),
            None,
        )
        .expect("finish turn-2");
    assert!(fin2.header.turn_phase.is_settled());

    // Finalize turn-3 atomically
    let begin3 = begin_intent(
        &key,
        "turn-3",
        vec![user_item("nebula follow-up question", 1030)],
        1030,
    );
    let (fin3, _) = store
        .finalize_unified_turn_atomic(
            "subject-1",
            &begin3,
            &[assistant_item("nebula answer complete", 1031)],
            TurnTerminalStatus::Completed,
            None,
            None,
            None,
            Some(Box::new(scope.clone())),
            None,
            Some("chat-2"),
            &budget,
            1035,
            None,
        )
        .expect("finalize turn-3");
    assert!(fin3.header.turn_phase.is_settled());

    // Canonical settled intake path (`append_transcript_intake_atomic`) on turn-4
    let delta4 = CanonicalTurnDelta {
        turn_id: "turn-4".to_string(),
        subject: "subject-1".to_string(),
        conversation: ConversationScope {
            channel: "ch-1".to_string(),
            chat_id: "conv-1".to_string(),
            conversation_id: Some("conv-1".to_string()),
        },
        source: test_source(),
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        input_messages: vec![
            TranscriptInputMessage::user("intake solar flare").with_observed_at(1036)
        ],
        assistant_messages: vec![TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant("intake solar reply").with_observed_at(1037),
        )],
        tool_observations: Vec::new(),
        external_content_used: false,
        actor: None,
        candidate_ids: Vec::new(),
    };
    let mut rec4 = TranscriptTurnRecord::from_delta(&key, 4, &delta4, Vec::new(), 1038).unwrap();
    // Negative: unscoped intake into a scoped conversation MUST be rejected
    assert!(store
        .append_transcript_intake_atomic(
            &TranscriptAppendIntent {
                record: rec4.clone(),
                conversation_alias: None,
            },
            None,
            Vec::new(),
            None,
        )
        .is_err());
    rec4.source_scope = Some(Box::new(scope.clone()));
    let intake_rep = store
        .append_transcript_intake_atomic(
            &TranscriptAppendIntent {
                record: rec4,
                conversation_alias: None,
            },
            None,
            Vec::new(),
            None,
        )
        .expect("append_transcript_intake_atomic");
    assert_eq!(intake_rep.sequence, 4);

    // Gateway map + attrs + derived ref
    store
        .bind_gateway_response_turn(&scope, "resp-42", &key, "turn-3", 1038)
        .expect("bind gateway");
    assert_eq!(
        store
            .lookup_gateway_response_turn(&scope, "resp-42")
            .expect("lookup gateway"),
        Some((key.clone(), "turn-3".to_string()))
    );

    let attr = TranscriptAttrEnvelope {
        attr_id: "attr-1".to_string(),
        target: TranscriptAttrTarget {
            key: key.clone(),
            scope: TranscriptAttrScope::Turn,
            turn_id: "turn-3".to_string(),
            message_id: None,
        },
        key: "host.ui.pin".to_string(),
        value_kind: TranscriptAttrValueKind::JsonObject,
        schema_ref: None,
        value: serde_json::json!({"pinned": true}),
        visibility: HostRefVisibility::HostUi,
        source: TranscriptAttrSource {
            writer: "subject-1".to_string(),
            source_kind: TranscriptAttrSourceKind::HostReported,
            written_at: 1038,
            audit_reason: "pin".to_string(),
        },
        governance: TranscriptAttrGovernance {
            max_value_bytes: 1024,
            redaction_policy: TranscriptAttrRedactionPolicy::FollowTranscript,
            export_allowed: false,
        },
        links: Vec::new(),
        created_at: 1038,
        updated_at: 1038,
    };
    let attr_rep = store
        .upsert_transcript_attrs(&key, "subject-1", &[attr])
        .expect("upsert attrs");
    assert_eq!(attr_rep.accepted_attrs.len(), 1);

    let derived = DerivedMemoryRef {
        plane: DerivedMemoryPlane::LongTerm,
        store_key: "long_term:fact-1".to_string(),
        subject_id: Some("subject-1".to_string()),
        source: TranscriptEvidenceRef {
            canonical_turn_digest: None,
            memory_space_id: "space-a".to_string(),
            subject_id: Some("subject-1".to_string()),
            channel_id: "ch-1".to_string(),
            conversation_id: "conv-1".to_string(),
            turn_id: "turn-3".to_string(),
            message_id: None,
            authority: None,
        },
        created_at: 1038,
    };
    store
        .append_derived_memory_ref(&key, &derived)
        .expect("append derived ref");

    // 2. Queries: catalog_page, ALL 6 timeline anchors, indexed_search (incl. BlobBacked), activity_candidates, disclosed_replay_page, recent_session_slice
    let cat_page = store
        .catalog_page(
            "subject-1",
            &TranscriptCatalogQuery {
                view: TranscriptReplayView::HostUi,
                memory_space_id: "space-a".to_string(),
                governance_context_digest: gov_digest(),
                channel_id: Some("ch-1".to_string()),
                lifecycle: TranscriptCatalogLifecycle::ActiveOnly,
                limit: 10,
                cursor: None,
            },
        )
        .expect("catalog page");
    assert_eq!(cat_page.heads.len(), 1);
    assert_eq!(cat_page.heads[0].turn_count, 4);

    let head = &cat_page.heads[0];
    let anchor_2 = TranscriptAnchor {
        locator: TranscriptLocator {
            key: key.clone(),
            mounted_subject_id: "subject-1".to_string(),
            turn_id: "turn-2".to_string(),
            turn_sequence: 2,
            message_id: None,
            observed_at: 1025,
        },
        head_revision: head.revision,
        head_digest: head.head_digest.clone(),
    };
    for anchor in [
        TranscriptTimelineAnchor::Latest,
        TranscriptTimelineAnchor::Before(anchor_2.clone()),
        TranscriptTimelineAnchor::After(anchor_2.clone()),
        TranscriptTimelineAnchor::Around(anchor_2),
        TranscriptTimelineAnchor::AroundSequence(2),
        TranscriptTimelineAnchor::FirstVisibleInRange(TranscriptUtcRange {
            start_inclusive: 1000,
            end_exclusive: 2000,
        }),
    ] {
        let tl = store
            .timeline_page(
                "subject-1",
                &TranscriptTimelineQuery {
                    view: TranscriptReplayView::HostUi,
                    key: key.clone(),
                    governance_context_digest: gov_digest(),
                    anchor: anchor.clone(),
                    limit: 2,
                    cursor: None,
                },
            )
            .unwrap_or_else(|e| panic!("timeline anchor {anchor:?} failed: {e:?}"));
        assert!(!tl.turns.is_empty(), "anchor {anchor:?} returned empty");
    }

    let (replay1, next_cur, has_more) = store
        .disclosed_replay_page(
            &key,
            &scope,
            None,
            2,
            TranscriptReplayView::HostUi,
            "host_ui",
        )
        .expect("disclosed replay");
    assert!(!replay1.turns.is_empty());
    assert!(has_more && next_cur.is_some());

    let search_hit = store
        .indexed_search(
            "subject-1",
            &TranscriptSearchQuery {
                scope: TranscriptSearchScope::ExactConversation { key: key.clone() },
                governance_context_digest: gov_digest(),
                query: TranscriptSearchNormalizerV1::normalize("nebula").unwrap(),
                view: TranscriptReplayView::HostUi,
                range: None,
                sort: TranscriptSearchSort::RelevanceThenObservedAt,
                lifecycle: TranscriptSearchLifecycle::ActiveOnly,
                limit: 10,
                cursor: None,
            },
        )
        .expect("indexed search");
    assert!(!search_hit.candidates.is_empty());

    let blob_search = store
        .indexed_search(
            "subject-1",
            &TranscriptSearchQuery {
                scope: TranscriptSearchScope::ExactConversation { key: key.clone() },
                governance_context_digest: gov_digest(),
                query: TranscriptSearchNormalizerV1::normalize("sentinel-blob-needle").unwrap(),
                view: TranscriptReplayView::HostUi,
                range: None,
                sort: TranscriptSearchSort::RelevanceThenObservedAt,
                lifecycle: TranscriptSearchLifecycle::ActiveOnly,
                limit: 10,
                cursor: None,
            },
        )
        .expect("blob-backed search");
    assert!(!blob_search.candidates.is_empty());

    let act = store
        .activity_candidates(
            &bm_core::memory::TranscriptActivityQuery {
                key: key.clone(),
                ranges: vec![TranscriptUtcRange {
                    start_inclusive: 1000,
                    end_exclusive: 2000,
                }],
                lifecycle: TranscriptSearchLifecycle::ActiveOnly,
            },
            "subject-1",
        )
        .expect("activity candidates");
    assert!(!act.buckets.is_empty());

    let slice = store
        .recent_session_slice(&key, &scope, TranscriptReplayView::ModelContext, 10)
        .expect("recent session slice");
    assert!(!slice.redacted.turns.is_empty());

    // read_transcript_blob: HostUi allowed, ModelContext DENIED!
    let turn2_view = store
        .read_turn_items_page("subject-1", &key, "turn-2", None, 20)
        .expect("turn-2 items");
    let (blob_item_id, blob_key) = turn2_view
        .items_page
        .items
        .iter()
        .find_map(|i| match &i.payload {
            TranscriptItemPayload::AssistantMessage(body) => match &body.text {
                TextBodyRef::BlobBacked { blob_key, .. } => {
                    Some((i.item_id.clone(), blob_key.clone()))
                }
                _ => None,
            },
            _ => None,
        })
        .expect("expected BlobBacked assistant item");
    let host_blob = store
        .read_transcript_blob(
            "subject-1",
            &ReadTranscriptBlobQuery {
                key: key.clone(),
                turn_id: "turn-2".to_string(),
                item_id: blob_item_id.clone(),
                slot: TranscriptBlobSlot::TextBody,
                blob_key: blob_key.clone(),
                view: TranscriptReplayView::HostUi,
                offset: 0,
                max_bytes: Some(256),
            },
        )
        .expect("HostUi blob read");
    assert!(String::from_utf8_lossy(&host_blob.bytes).contains("sentinel-blob-needle"));

    assert!(
        store
            .read_transcript_blob(
                "subject-1",
                &ReadTranscriptBlobQuery {
                    key: key.clone(),
                    turn_id: "turn-2".to_string(),
                    item_id: blob_item_id.clone(),
                    slot: TranscriptBlobSlot::TextBody,
                    blob_key: blob_key.clone(),
                    view: TranscriptReplayView::ModelContext,
                    offset: 0,
                    max_bytes: Some(256),
                },
            )
            .is_ok(),
        "ModelContext may read active unmasked TextBody blob"
    );
    assert!(
        store
            .read_transcript_blob(
                "subject-1",
                &ReadTranscriptBlobQuery {
                    key: key.clone(),
                    turn_id: "turn-2".to_string(),
                    item_id: blob_item_id.clone(),
                    slot: TranscriptBlobSlot::ToolOutput,
                    blob_key: blob_key.clone(),
                    view: TranscriptReplayView::ModelContext,
                    offset: 0,
                    max_bytes: Some(256),
                },
            )
            .is_err(),
        "ModelContext MUST be denied ToolOutput raw transcript blob"
    );

    // 3. Lifecycle: Mask -> Restore -> Item DeleteRaw -> Conversation DeleteRaw with open turn seal + Compaction invalidation
    assert_eq!(
        store
            .transition_in_scope(
                "subject-1",
                &key,
                &TranscriptLifecycleGranularity::Turn {
                    turn_id: "turn-2".to_string(),
                },
                TranscriptLifecycleTransition::Mask,
                1039,
                &budget,
                Some(&scope),
                &NoopLifecycleHooks,
            )
            .expect("mask turn-2")
            .affected_turns,
        1
    );
    assert!(
        store
            .read_transcript_blob(
                "subject-1",
                &ReadTranscriptBlobQuery {
                    key: key.clone(),
                    turn_id: "turn-2".to_string(),
                    item_id: blob_item_id.clone(),
                    slot: TranscriptBlobSlot::TextBody,
                    blob_key,
                    view: TranscriptReplayView::ModelContext,
                    offset: 0,
                    max_bytes: Some(256),
                },
            )
            .is_err(),
        "ModelContext MUST be denied masked TextBody raw transcript blob"
    );
    assert!(
        store
            .transition_in_scope(
                "subject-1",
                &key,
                &TranscriptLifecycleGranularity::Turn {
                    turn_id: "turn-2".to_string(),
                },
                TranscriptLifecycleTransition::Restore,
                1039,
                &budget,
                Some(&scope),
                &NoopLifecycleHooks,
            )
            .is_err(),
        "Restoring a Masked turn MUST be rejected"
    );
    assert_eq!(
        store
            .transition_in_scope(
                "subject-1",
                &key,
                &TranscriptLifecycleGranularity::Turn {
                    turn_id: "turn-3".to_string(),
                },
                TranscriptLifecycleTransition::Archive,
                1040,
                &budget,
                Some(&scope),
                &NoopLifecycleHooks,
            )
            .expect("archive turn-3")
            .affected_turns,
        1
    );
    assert_eq!(
        store
            .transition_in_scope(
                "subject-1",
                &key,
                &TranscriptLifecycleGranularity::Turn {
                    turn_id: "turn-3".to_string(),
                },
                TranscriptLifecycleTransition::Restore,
                1041,
                &budget,
                Some(&scope),
                &NoopLifecycleHooks,
            )
            .expect("restore archived turn-3")
            .affected_turns,
        1
    );

    let item_del = store
        .delete_raw_in_scope(
            "subject-1",
            &key,
            &TranscriptLifecycleGranularity::Item {
                turn_id: "turn-2".to_string(),
                item_id: blob_item_id,
            },
            1042,
            &budget,
            Some(&scope),
            &NoopLifecycleHooks,
        )
        .expect("item delete_raw");
    assert_eq!(item_del.deleted_blobs, 1);

    // Open turn-5 -> conversation DeleteRaw seals turn-5 Cancelled and purges all raw data
    let begin5 = begin_intent(
        &key,
        "turn-5",
        vec![user_item("open turn secret before purge", 1045)],
        1045,
    );
    store
        .begin_turn_with_scope(
            "subject-1",
            &begin5,
            &budget,
            Some(Box::new(scope.clone())),
            None,
        )
        .expect("begin turn-5");

    // Seed a compaction checkpoint so DeleteRaw proves checkpoint invalidation
    let cp_key = catalog_head_key(&key, "subject-1");
    let cp = StoredCheckpoint {
        checkpoint: TranscriptCompactionCheckpoint {
            key: key.clone(),
            mounted_subject_id: "subject-1".to_string(),
            relationship_id: None,
            through_sequence: 2,
            through_item_seq: 4,
            source_revision: 1,
            source_digest: "ab".repeat(32),
            summary: "summary".to_string(),
            summary_digest: format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(b"summary")),
            created_at: 1039,
            used_model: false,
        },
        incarnation: format!("sha256:{}", "ee".repeat(32)),
        privacy_digest: format!("sha256:{}", "ff".repeat(32)),
        soul_id: None,
        subject_generation: 0,
        chat_id: "chat-2".to_string(),
        latest_source_at: 1025,
        visual_sources: Vec::new(),
    };
    let mut cp_batch = WriteBatch::new("seed-cp");
    cp_batch.mutations.push(Mutation::PutJson {
        namespace: COMPACTION_CHECKPOINT_NAMESPACE.to_string(),
        key: cp_key.clone(),
        value: serde_json::to_value(&cp).unwrap(),
    });
    store.storage().commit(cp_batch).expect("seed cp");

    let (lc_rep, _affected_items, invalidated, _) = store
        .apply_scoped_transcript_lifecycle(
            "subject-1",
            &TranscriptLifecycleRequest {
                key: key.clone(),
                turn_id: None,
                transition: TranscriptLifecycleTransition::DeleteRaw,
                requested_by: "subject-1".to_string(),
                requested_at: 1050,
                reason: "user_purge".to_string(),
            },
            &budget,
            Some(&scope),
            &NoopLifecycleHooks,
        )
        .expect("conversation delete_raw");
    assert!(
        invalidated,
        "compaction checkpoint MUST be invalidated on DeleteRaw"
    );
    assert!(store
        .storage()
        .get_json(COMPACTION_CHECKPOINT_NAMESPACE, &cp_key)
        .unwrap()
        .is_none());
    let affected_set: BTreeSet<&str> = lc_rep
        .affected_turn_ids
        .iter()
        .map(String::as_str)
        .collect();
    assert!(
        affected_set.contains("turn-5"),
        "open turn-5 MUST be sealed Cancelled and purged"
    );
    assert!(
        !lc_rep.affected_message_ids.is_empty(),
        "TranscriptLifecycleReport MUST populate affected_message_ids"
    );

    // Cross-module HIGH-1 check: RecallDomainVerifier MUST report ZERO drift across all
    // TranscriptStore settled turns, attrs, derived refs, and DeleteRaw mutations!
    let recall_findings = store
        .storage()
        .with_snapshot(|snap| {
            crate::storage::backend::DomainMaintenanceHook::verify_domain(
                &crate::runtime::recall_store::verify::RecallDomainVerifier,
                snap,
            )
        })
        .expect("recall domain verify after transcript lifecycle");
    assert!(
        recall_findings.is_empty(),
        "RecallDomainVerifier found binding/index drift after TranscriptStore ops: {recall_findings:?}"
    );

    // HIGH-2: unauthorized access scope & missing targeted turn MUST fail closed with NotFound
    let other_scope = test_scope("space-a", "subject-2");
    let unauth = store.apply_scoped_transcript_lifecycle(
        "subject-1",
        &TranscriptLifecycleRequest {
            key: key.clone(),
            turn_id: None,
            transition: TranscriptLifecycleTransition::Archive,
            requested_by: "subject-2".to_string(),
            requested_at: 1051,
            reason: "unauth".to_string(),
        },
        &budget,
        Some(&other_scope),
        &NoopLifecycleHooks,
    );
    assert!(matches!(unauth, Err(Error::NotFound { .. })));

    let missing_target = store.apply_scoped_transcript_lifecycle(
        "subject-1",
        &TranscriptLifecycleRequest {
            key: key.clone(),
            turn_id: Some("turn-does-not-exist".to_string()),
            transition: TranscriptLifecycleTransition::DeleteRaw,
            requested_by: "subject-1".to_string(),
            requested_at: 1052,
            reason: "missing".to_string(),
        },
        &budget,
        Some(&scope),
        &NoopLifecycleHooks,
    );
    assert!(matches!(missing_target, Err(Error::NotFound { .. })));

    for tid in ["turn-1", "turn-2", "turn-3", "turn-4", "turn-5"] {
        store
            .verify_raw_deleted("subject-1", &key, tid)
            .unwrap_or_else(|e| panic!("verify_raw_deleted failed for {tid}: {e:?}"));
    }
    let remaining_blobs = store
        .storage()
        .with_snapshot(|snap| {
            snap.list_blob_keys_prefix(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, "")
        })
        .unwrap();
    assert!(remaining_blobs.is_empty());

    // Negative: restoring RawDeleted turn MUST fail
    assert!(
        store
            .transition_in_scope(
                "subject-1",
                &key,
                &TranscriptLifecycleGranularity::Turn {
                    turn_id: "turn-2".to_string(),
                },
                TranscriptLifecycleTransition::Restore,
                1055,
                &budget,
                Some(&scope),
                &NoopLifecycleHooks,
            )
            .is_err(),
        "Restoring RawDeleted turn MUST fail"
    );

    // Negative: superseding a RawDeleted turn MUST NEVER resurrect it!
    let mut supersede_deleted = begin_intent(
        &key,
        "turn-6",
        vec![user_item("supersede attempt", 1056)],
        1056,
    );
    supersede_deleted.supersedes_turn_id = Some("turn-2".to_string());
    let _ = store.begin_turn_with_scope(
        "subject-1",
        &supersede_deleted,
        &budget,
        Some(Box::new(scope.clone())),
        None,
    );
    store
        .verify_raw_deleted("subject-1", &key, "turn-2")
        .expect("supersession MUST never resurrect RawDeleted turn-2");

    // Keyring rotation invalidates old cursor token
    let new_ring = super::cursor::fresh_keyring("space-a", 1060).unwrap();
    let mut rot_batch = WriteBatch::new("rotate-ring");
    rot_batch.mutations.push(Mutation::PutJson {
        namespace: TRANSCRIPT_QUERY_KEYRING_NAMESPACE.to_string(),
        key: keyring_key("space-a"),
        value: serde_json::to_value(&new_ring).unwrap(),
    });
    store.storage().commit(rot_batch).unwrap();
    assert!(
        store
            .disclosed_replay_page(
                &key,
                &scope,
                next_cur.as_deref(),
                2,
                TranscriptReplayView::HostUi,
                "host_ui",
            )
            .is_err(),
        "Cursor signed under rotated incarnation MUST fail"
    );
}

#[test]
fn transcript_store_in_memory_full_parity() {
    run_crud_query_lifecycle_parity(false);
}

#[test]
fn transcript_store_embedded_full_parity() {
    run_crud_query_lifecycle_parity(true);
}

#[test]
fn first_open_turn_delete_raw_provisions_query_keyring_and_passes_verifiers() {
    let store = make_store(false);
    let budget = test_budget();
    let key = ConversationKey::new("space-first", "ch-1", "conv-first").unwrap();
    let scope = test_scope("space-first", "subject-1");
    let begin = begin_intent(
        &key,
        "turn-open-only",
        vec![user_item("secret before first settle", 2000)],
        2000,
    );
    store
        .begin_turn_with_scope(
            "subject-1",
            &begin,
            &budget,
            Some(Box::new(scope.clone())),
            None,
        )
        .expect("begin open turn");
    store
        .apply_scoped_transcript_lifecycle(
            "subject-1",
            &TranscriptLifecycleRequest {
                key,
                turn_id: None,
                transition: TranscriptLifecycleTransition::DeleteRaw,
                requested_by: "subject-1".to_string(),
                requested_at: 2005,
                reason: "first_open_purge".to_string(),
            },
            &budget,
            Some(&scope),
            &NoopLifecycleHooks,
        )
        .expect("first open DeleteRaw");
    let tx_findings = store
        .storage()
        .with_snapshot(|snap| {
            crate::storage::backend::DomainMaintenanceHook::verify_domain(
                &super::maintenance::TranscriptDomainMaintenanceHook,
                snap,
            )
        })
        .expect("transcript verify");
    assert!(
        tx_findings.is_empty(),
        "Unexpected findings: {tx_findings:?}"
    );
    let rc_findings = store
        .storage()
        .with_snapshot(|snap| {
            crate::storage::backend::DomainMaintenanceHook::verify_domain(
                &crate::runtime::recall_store::verify::RecallDomainVerifier,
                snap,
            )
        })
        .expect("recall verify");
    assert!(
        rc_findings.is_empty(),
        "Unexpected findings: {rc_findings:?}"
    );
}

#[test]
fn empty_read_queries_do_not_mint_query_keyring() {
    let store = make_store(false);
    let key = ConversationKey::new("space-empty", "ch-1", "conv-missing").unwrap();
    let scope = test_scope("space-empty", "subject-1");

    let (slice, next_cursor, has_more) = store
        .disclosed_replay_page(
            &key,
            &scope,
            None,
            8,
            TranscriptReplayView::HostUi,
            "host_ui",
        )
        .expect("empty disclosed replay page");
    assert!(slice.turns.is_empty());
    assert!(next_cursor.is_none());
    assert!(!has_more);

    let cat = store
        .catalog_page(
            "subject-1",
            &TranscriptCatalogQuery {
                view: TranscriptReplayView::HostUi,
                memory_space_id: "space-empty".to_string(),
                governance_context_digest: gov_digest(),
                channel_id: Some("ch-1".to_string()),
                lifecycle: TranscriptCatalogLifecycle::ActiveOnly,
                limit: 10,
                cursor: None,
            },
        )
        .expect("empty catalog page");
    assert!(cat.heads.is_empty());
    assert!(cat.next_cursor.is_none());
    assert!(!cat.has_more);

    let tl_err = store
        .timeline_page(
            "subject-1",
            &TranscriptTimelineQuery {
                view: TranscriptReplayView::HostUi,
                key: key.clone(),
                governance_context_digest: gov_digest(),
                anchor: TranscriptTimelineAnchor::Latest,
                limit: 4,
                cursor: None,
            },
        )
        .expect_err("absent conversation timeline must return not_found");
    assert_eq!(tl_err.stage(), "conversation_transcript_timeline");

    let search = store
        .indexed_search(
            "subject-1",
            &TranscriptSearchQuery {
                scope: TranscriptSearchScope::ExactConversation { key },
                governance_context_digest: gov_digest(),
                query: TranscriptSearchNormalizerV1::normalize("nebula").unwrap(),
                view: TranscriptReplayView::HostUi,
                range: None,
                sort: TranscriptSearchSort::RelevanceThenObservedAt,
                lifecycle: TranscriptSearchLifecycle::ActiveOnly,
                limit: 10,
                cursor: None,
            },
        )
        .expect("empty indexed search");
    assert!(search.candidates.is_empty());
    assert!(search.next_cursor.is_none());
    assert!(!search.has_more);

    let keyrings = store
        .storage()
        .with_snapshot(|snap| snap.list_json_prefix(TRANSCRIPT_QUERY_KEYRING_NAMESPACE, ""))
        .expect("list keyring namespace");
    assert!(
        keyrings.is_empty(),
        "read-only queries on empty transcript scope must not mint query keyring: {keyrings:?}"
    );
}
