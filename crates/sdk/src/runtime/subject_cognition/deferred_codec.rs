//! Clean AEAD codec and single-snapshot lineage verifier for host-owned deferred source proofs.
//!
//! V1 wire format: `version (1B = 0x01) || random nonce (12B) || encrypted payload || Poly1305 tag (16B)`.
//! Subkey is derived via HKDF-SHA256 from `ProceduralSelectionAuthority` bound to `(version, incarnation, memory_space_id)`.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    SubjectSoulSourceRefV1 as Source, TranscriptTurnHeader, SUBJECT_SOUL_MAX_SOURCE_LINEAGE,
};
use bm_core::{Error, Result};
use ring::{aead, hkdf};

use crate::runtime::perception_store::authorization::{
    assert_episode_replay_allowed_in_snapshot, broad_visual_retention_blocked_in_snapshot,
};
use crate::runtime::procedural_store::selection::require_procedural_selection_authority_in_snapshot;
use crate::runtime::procedural_store::ProceduralSelectionAuthority;
use crate::runtime::recall_store::current_unix_secs;
use crate::runtime::recall_store::evidence_and_bindings::{
    read_governed_evidence_exact_in_snapshot, GovernedEvidenceExactReadRequest,
};
use crate::runtime::soul_store::keys::subject_soul_source_address;
use crate::runtime::soul_store::withdrawal::validate_evidence_source;
use crate::storage::config::StoreCapacityBudget;
use crate::storage::MemoryStorage;

const VERSION: u8 = 1;
const HEADER: usize = 1 + aead::NONCE_LEN;
const MAX_PLAINTEXT: usize = 256 * 1024;
pub(crate) const MAX_SEALED_DEFERRED_SOURCES_BYTES: usize =
    HEADER + MAX_PLAINTEXT + aead::MAX_TAG_LEN;

const LINEAGE_STAGE: &str = "deferred_source_lineage";

fn invalid() -> Error {
    Error::config("deferred_source_proof", "invalid deferred source proof")
}

fn unavailable() -> Error {
    Error::conflict(LINEAGE_STAGE, "deferred source unavailable")
}

fn deferred_key(authority: &ProceduralSelectionAuthority) -> Result<aead::LessSafeKey> {
    let salt = hkdf::Salt::new(
        hkdf::HKDF_SHA256,
        b"beetle.deferred-source-proof.chacha20-poly1305\0",
    );
    let key = salt.extract(&authority.secret_bytes()?);
    let info: &[&[u8]] = &[
        &[VERSION],
        authority.incarnation().as_bytes(),
        authority.memory_space_id().as_bytes(),
    ];
    let subkey = key
        .expand(info, &aead::CHACHA20_POLY1305)
        .map_err(|_| invalid())?;
    Ok(aead::LessSafeKey::new(subkey.into()))
}

pub(crate) fn seal_deferred_sources(
    authority: &ProceduralSelectionAuthority,
    plaintext: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>> {
    if plaintext.is_empty() || plaintext.len() > MAX_PLAINTEXT || aad.is_empty() {
        return Err(invalid());
    }
    let key = deferred_key(authority)?;
    let mut nonce = [0u8; aead::NONCE_LEN];
    getrandom::fill(&mut nonce).map_err(|_| invalid())?;
    let mut sealed =
        Vec::with_capacity(HEADER + plaintext.len() + aead::CHACHA20_POLY1305.tag_len());
    sealed.push(VERSION);
    sealed.extend_from_slice(&nonce);
    sealed.extend_from_slice(plaintext);
    let tag = key
        .seal_in_place_separate_tag(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::from(aad),
            &mut sealed[HEADER..],
        )
        .map_err(|_| invalid())?;
    sealed.extend_from_slice(tag.as_ref());
    Ok(sealed)
}

pub(crate) fn open_deferred_sources(
    authority: &ProceduralSelectionAuthority,
    sealed: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>> {
    if sealed.len() <= HEADER + aead::CHACHA20_POLY1305.tag_len()
        || sealed.len() > MAX_SEALED_DEFERRED_SOURCES_BYTES
        || sealed[0] != VERSION
        || aad.is_empty()
    {
        return Err(invalid());
    }
    let nonce =
        aead::Nonce::try_assume_unique_for_key(&sealed[1..HEADER]).map_err(|_| invalid())?;
    let mut body = sealed[HEADER..].to_vec();
    let len = deferred_key(authority)?
        .open_in_place(nonce, aead::Aad::from(aad), &mut body)
        .map_err(|_| invalid())?
        .len();
    body.truncate(len);
    Ok(body)
}

/// Seals deferred source references using the already-prepared authority for `memory_space_id`.
/// Never auto-creates a missing authority.
pub(crate) fn seal_deferred_sources_in_storage(
    storage: &MemoryStorage,
    memory_space_id: &str,
    plaintext: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>> {
    let authority = storage.with_snapshot(|snap| {
        require_procedural_selection_authority_in_snapshot(snap, memory_space_id)
    })?;
    seal_deferred_sources(&authority, plaintext, aad)
}

/// Opens deferred source references using the already-prepared authority for `memory_space_id`.
/// Never auto-creates a missing authority.
pub(crate) fn open_deferred_sources_in_storage(
    storage: &MemoryStorage,
    memory_space_id: &str,
    sealed: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>> {
    let authority = storage.with_snapshot(|snap| {
        require_procedural_selection_authority_in_snapshot(snap, memory_space_id)
    })?;
    open_deferred_sources(&authority, sealed, aad)
}

/// Re-verifies deferred source lineage (Governed Evidence + claim manifest closure,
/// Transcript bidirectional closure, and Visual Perception retention/replay) inside ONE
/// point-in-time `MemoryStorage` snapshot so original causes and retention controls never skew.
pub(crate) fn check_deferred_source_lineage_in_storage(
    storage: &MemoryStorage,
    sources: &[Source],
    budget: &RuntimeBudgetReport,
    now: u64,
) -> Result<()> {
    budget.validate_for_admission(current_unix_secs())?;
    if now == 0 || sources.len() > SUBJECT_SOUL_MAX_SOURCE_LINEAGE {
        return Err(unavailable());
    }
    let Some(first) = sources.first() else {
        return Ok(());
    };
    let mut transcripts = Vec::new();
    let mut documents = BTreeMap::new();
    let mut visual = BTreeSet::new();
    for source in sources {
        if source.memory_space_id() != first.memory_space_id()
            || source.subject_id() != first.subject_id()
        {
            return Err(unavailable());
        }
        match source {
            Source::Evidence(expected) => {
                let (_, key) = subject_soul_source_address(source)?;
                if documents.insert(key, expected).is_some() {
                    return Err(unavailable());
                }
            }
            Source::Transcript(_) => {
                transcripts.push((subject_soul_source_address(source)?, source));
            }
            Source::Perception(expected) => {
                if !visual.insert(expected) {
                    return Err(unavailable());
                }
            }
        }
    }

    let capacity = StoreCapacityBudget::from_runtime_budget(budget.store_budget);
    storage.with_snapshot(|snap| {
        if !documents.is_empty() {
            let result = read_governed_evidence_exact_in_snapshot(
                snap,
                capacity,
                &GovernedEvidenceExactReadRequest {
                    memory_space_id: first.memory_space_id().to_owned(),
                    mounted_subject_id: first.subject_id().to_owned(),
                    owner_keys: documents.keys().cloned().collect(),
                    include_all_manifest_bindings: false,
                    allow_missing_manifest_for_empty_scope: false,
                },
            )?;
            let mut remaining = documents;
            for read in result.reads {
                let expected = remaining.remove(&read.owner_key).ok_or_else(unavailable)?;
                let owner = read.owner.as_ref().ok_or_else(unavailable)?;
                validate_evidence_source(owner, expected).map_err(|_| unavailable())?;
            }
            if !remaining.is_empty() {
                return Err(unavailable());
            }
        }

        let mut bound = BTreeSet::new();
        for ((namespace, key), expected) in &transcripts {
            let raw = snap.get_json(namespace, key)?.ok_or_else(unavailable)?;
            let header: TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value(raw).map_err(|_| unavailable())?;
            let closure = Source::closure_from_turn_header(&header).map_err(|_| unavailable())?;
            if !closure.contains(*expected) {
                return Err(unavailable());
            }
            for src in closure {
                if !sources.contains(&src) {
                    return Err(unavailable());
                }
                bound.insert(src);
            }
        }
        if bound.len() != transcripts.len() + visual.len() {
            return Err(unavailable());
        }

        if !visual.is_empty() {
            if broad_visual_retention_blocked_in_snapshot(
                snap,
                first.memory_space_id(),
                first.subject_id(),
                now,
                capacity.kv_max_entries,
            )? {
                return Err(unavailable());
            }
            for episode in &visual {
                assert_episode_replay_allowed_in_snapshot(snap, episode)?;
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::procedural_store::ProceduralStore;
    use crate::storage::config::StoreBackendConfig;
    use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
    use crate::storage::types::{Mutation, WriteBatch};
    use bm_core::memory::authorization::LearningControls;
    use bm_core::memory::{
        ActorAttribution, ConversationKey, IngressKind, MemoryTurnDeliveryStatus,
        MemoryTurnProtocol, MemoryTurnSource, PerceptionEpisodeSourceRef,
        PerceptionReplyEvidenceV1, PerceptionSourceKey, SubjectSoulTranscriptSourceRefV1,
        TranscriptLifecycleState, TranscriptPerceptionItemUse, TranscriptRedactionState,
        TranscriptTurnSettledSummaryV1, TurnPhase, TurnTerminalStatus,
    };
    #[cfg(feature = "sqlite-store")]
    use {
        crate::runtime::recall_store::manifests::{
            GovernedEvidenceOwnerClaimBinding, GovernedEvidenceSourceClaimManifest,
            GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
            GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
            GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
        },
        bm_core::memory::{
            canonical_recall_evidence_group, governed_evidence_document_content_digest,
            governed_evidence_source_ref_from_document, plan_governed_evidence_document_upsert,
            EvidenceDocumentScope, GovernedEvidenceDocument, GovernedEvidenceDocumentChunk,
            GovernedEvidenceDocumentDraft, GovernedEvidenceDocumentPlan,
            GovernedEvidenceDocumentSourceKind, MemoryEvidenceAuthority, MemoryPrivacyClass,
        },
    };

    const SPACE: &str = "space:deferred-test";
    const SOURCE: &[u8] = b"synthetic-private-source-locator";
    const ACTION: &[u8] = b"synthetic-operation-binding";

    fn decode_hex(hex: &str) -> Vec<u8> {
        assert_eq!(hex.len() % 2, 0);
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex byte"))
            .collect()
    }

    fn test_budget(storage: &MemoryStorage) -> RuntimeBudgetReport {
        storage.runtime_budget(current_unix_secs())
    }

    #[test]
    fn missing_authority_is_not_created_and_another_store_cannot_open() {
        let config = StoreBackendConfig::in_memory(crate::runtime::test_host_profile()).unwrap();
        let storage = MemoryStorage::open(config.clone()).unwrap();
        let peer_storage = MemoryStorage::open(config).unwrap();
        let store = ProceduralStore::new(storage.clone());
        let peer = ProceduralStore::new(peer_storage.clone());
        let now = current_unix_secs();
        let budget = test_budget(&storage);
        store
            .prepare_procedural_selection_authority(SPACE, now, &budget)
            .unwrap();
        let proof = seal_deferred_sources_in_storage(&storage, SPACE, SOURCE, ACTION).unwrap();
        assert_eq!(
            open_deferred_sources_in_storage(&storage, SPACE, &proof, ACTION).unwrap(),
            SOURCE
        );
        assert!(
            seal_deferred_sources_in_storage(&peer_storage, SPACE, SOURCE, ACTION)
                .unwrap_err()
                .to_string()
                .contains("authority was not prepared")
        );
        assert!(
            open_deferred_sources_in_storage(&peer_storage, SPACE, &proof, ACTION)
                .unwrap_err()
                .to_string()
                .contains("authority was not prepared")
        );
        assert!(peer
            .procedural_store_incarnation(SPACE)
            .unwrap_err()
            .to_string()
            .contains("authority was not prepared"));
        let peer_budget = test_budget(&peer_storage);
        peer.prepare_procedural_selection_authority(SPACE, now, &peer_budget)
            .unwrap();
        assert!(
            open_deferred_sources_in_storage(&peer_storage, SPACE, &proof, ACTION)
                .unwrap_err()
                .to_string()
                .contains("invalid deferred source proof")
        );
    }

    #[test]
    fn space_context_operation_and_every_wire_byte_are_bound() {
        let authority = ProceduralSelectionAuthority::fresh(SPACE, 1).unwrap();
        let proof = seal_deferred_sources(&authority, SOURCE, ACTION).unwrap();
        let second = seal_deferred_sources(&authority, SOURCE, ACTION).unwrap();
        assert_ne!(proof[1..HEADER], second[1..HEADER]);
        for marker in [SOURCE, ACTION] {
            assert!(!proof.windows(marker.len()).any(|part| part == marker));
        }
        let other_space = ProceduralSelectionAuthority::from_secret_for_test(
            "space:other",
            1,
            authority.secret_bytes().unwrap(),
        )
        .unwrap();
        assert!(open_deferred_sources(&other_space, &proof, ACTION)
            .unwrap_err()
            .to_string()
            .contains("invalid deferred source proof"));
        assert!(open_deferred_sources(&authority, &proof, b"different")
            .unwrap_err()
            .to_string()
            .contains("invalid deferred source proof"));
        assert!(open_deferred_sources(&authority, &proof, b"")
            .unwrap_err()
            .to_string()
            .contains("invalid deferred source proof"));
        for index in 0..proof.len() {
            let mut changed = proof.clone();
            changed[index] ^= 1;
            let error = open_deferred_sources(&authority, &changed, ACTION).unwrap_err();
            assert!(error.to_string().contains("invalid deferred source proof"));
            assert!(open_deferred_sources(&authority, &proof[..index], ACTION)
                .unwrap_err()
                .to_string()
                .contains("invalid deferred source proof"));
        }
    }

    #[test]
    fn size_limits_apply_before_decryption_and_at_sealing() {
        let authority = ProceduralSelectionAuthority::fresh(SPACE, 1).unwrap();
        assert!(seal_deferred_sources(&authority, b"", ACTION)
            .unwrap_err()
            .to_string()
            .contains("invalid deferred source proof"));
        assert!(seal_deferred_sources(&authority, SOURCE, b"")
            .unwrap_err()
            .to_string()
            .contains("invalid deferred source proof"));
        let mut source = vec![42u8; MAX_PLAINTEXT];
        let mut proof = seal_deferred_sources(&authority, &source, ACTION).unwrap();
        assert_eq!(proof.len(), MAX_SEALED_DEFERRED_SOURCES_BYTES);
        assert_eq!(
            open_deferred_sources(&authority, &proof, ACTION).unwrap(),
            source
        );
        source.push(42);
        proof.push(42);
        assert!(seal_deferred_sources(&authority, &source, ACTION)
            .unwrap_err()
            .to_string()
            .contains("invalid deferred source proof"));
        assert!(open_deferred_sources(&authority, &proof, ACTION)
            .unwrap_err()
            .to_string()
            .contains("invalid deferred source proof"));
    }

    #[test]
    fn golden_hkdf_chacha20_poly1305_wire_vector_opens_and_rejects_tamper() {
        let secret: [u8; 32] = core::array::from_fn(|i| i as u8);
        let authority =
            ProceduralSelectionAuthority::from_secret_for_test("space:golden-s2c2a", 1, secret)
                .unwrap();
        let aad = b"golden-deferred-aad-binding";
        let wire = decode_hex(
            "01000102030405060708090a0b4c6de8908bc063bb8c8eb7a246295d1c8c1330e4c165fce0f41331bb84164146c54b9ef76fed172702eb2233f0f4",
        );
        assert_eq!(
            open_deferred_sources(&authority, &wire, aad).unwrap(),
            b"golden-deferred-source-payload"
        );
        let mut tampered = wire.clone();
        tampered[20] ^= 1;
        assert!(open_deferred_sources(&authority, &tampered, aad)
            .unwrap_err()
            .to_string()
            .contains("invalid deferred source proof"));
        assert!(open_deferred_sources(&authority, &wire, b"wrong-aad")
            .unwrap_err()
            .to_string()
            .contains("invalid deferred source proof"));
    }

    #[cfg(feature = "sqlite-store")]
    #[test]
    fn deferred_lineage_sqlite_delete_strict_verifies_claim_manifest_closure_without_deadlock() {
        use crate::storage::error::SqliteJournalMode;

        let dir = std::env::temp_dir().join(format!(
            "bm-deferred-lineage-{}-{}",
            std::process::id(),
            current_unix_secs()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("deferred_lineage.sqlite3");
        let mut config =
            StoreBackendConfig::sqlite(&path, crate::runtime::test_host_profile()).unwrap();
        config.sqlite_journal_mode = SqliteJournalMode::DeleteStrict;
        let storage = MemoryStorage::open(config).unwrap();
        let now = current_unix_secs();
        let budget = test_budget(&storage);

        let chunks = vec![GovernedEvidenceDocumentChunk {
            identity: "chunk-1".to_string(),
            ordinal: 0,
            body: "verified body".to_string(),
        }];
        let body = "verified body".to_string();
        let source_locator = "notes/deferred.md".to_string();
        let canonical_evidence_group = canonical_recall_evidence_group("group-deferred");
        let content_digest = governed_evidence_document_content_digest(
            &source_locator,
            &canonical_evidence_group,
            None,
            &body,
            &chunks,
        );
        let draft = GovernedEvidenceDocumentDraft {
            memory_space_id: "space:lineage".to_string(),
            mounted_subject_id: "subject-a".to_string(),
            document_id: "doc-1".to_string(),
            scope: EvidenceDocumentScope::SubjectPrivate,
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
            body,
            chunks,
            content_digest,
            authority: MemoryEvidenceAuthority::WorldObservation,
            privacy: MemoryPrivacyClass::SharedWithSubject,
            observed_at: now,
        };
        let doc: GovernedEvidenceDocument =
            match plan_governed_evidence_document_upsert(None, &draft, now, 1) {
                GovernedEvidenceDocumentPlan::Created(doc) => doc,
                other => panic!("expected Created governed evidence doc, got {other:?}"),
            };
        let claim = governed_evidence_source_ref_from_document(&doc).unwrap();
        let binding = GovernedEvidenceOwnerClaimBinding::from_document_claim(&doc, &claim).unwrap();
        let manifest =
            GovernedEvidenceSourceClaimManifest::build("space:lineage", "subject-a", [binding], 16)
                .unwrap();

        let source = Source::Evidence(claim.clone());

        // Missing claim manifest must fail closed even when document row exists.
        storage
            .commit(
                WriteBatch::new("seed-doc-only").with_mutation(Mutation::PutJson {
                    namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
                    key: doc.physical_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&doc).unwrap(),
                }),
            )
            .unwrap();
        let missing_manifest_err = check_deferred_source_lineage_in_storage(
            &storage,
            std::slice::from_ref(&source),
            &budget,
            now,
        )
        .unwrap_err();
        assert!(
            missing_manifest_err
                .to_string()
                .contains("governed evidence source claim manifest is missing"),
            "unexpected error: {missing_manifest_err}"
        );

        // Complete closure (doc + claim + claim manifest) passes under DeleteStrict with zero deadlock.
        storage
            .commit(
                WriteBatch::new("seed-claim-and-manifest")
                    .with_mutation(Mutation::PutJson {
                        namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                        key: claim.physical_key.clone(),
                        value: bm_core::compact_runtime::json::to_value(&claim).unwrap(),
                    })
                    .with_mutation(Mutation::PutJson {
                        namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
                        key: manifest.physical_key.clone(),
                        value: bm_core::compact_runtime::json::to_value(&manifest).unwrap(),
                    }),
            )
            .unwrap();
        check_deferred_source_lineage_in_storage(
            &storage,
            std::slice::from_ref(&source),
            &budget,
            now,
        )
        .expect("full governed evidence closure must pass under DeleteStrict");
        drop(storage);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deferred_lineage_verifies_transcript_closure_cross_scope_and_visual_replay() {
        let config = StoreBackendConfig::in_memory(crate::runtime::test_host_profile()).unwrap();
        let storage = MemoryStorage::open(config).unwrap();
        let now = current_unix_secs();
        let budget = test_budget(&storage);
        let conv_key = ConversationKey::new("space:lin", "desktop", "conv-1").unwrap();
        let digest = format!("sha256:{}", "9".repeat(64));
        let mut header = TranscriptTurnHeader {
            key: conv_key.clone(),
            mounted_subject_id: "subject-a".into(),
            turn_id: "turn-1".into(),
            turn_seq: 1,
            first_item_seq: 1,
            last_item_seq: 1,
            item_count: 1,
            turn_phase: TurnPhase::Settled(TurnTerminalStatus::Completed),
            lifecycle_state: TranscriptLifecycleState::Active,
            redaction_state: TranscriptRedactionState::RawAvailable,
            parent_turn_id: None,
            supersedes_turn_id: None,
            open_tool_call_ids: Vec::new(),
            open_seen_tool_call_ids: Vec::new(),
            open_tool_result_digests: Vec::new(),
            actor: ActorAttribution::for_subject("subject-a"),
            source: MemoryTurnSource {
                ingress: IngressKind::User,
                channel: "desktop".into(),
                provider: None,
                protocol: MemoryTurnProtocol::Native,
                endpoint: None,
                model_alias: None,
                model_resolved: None,
                request_id: None,
                client_conversation_hint: None,
            },
            source_scope: None,
            mounted_relationship_id: None,
            learning_ceiling: LearningControls {
                learn_facts: true,
                learn_procedures: true,
                grow_persona: true,
                run_idle: true,
            },
            factual_admission_revision: 1,
            canonical_turn_digest: Some(digest.clone()),
            external_content_used: false,
            external_content_manifest: None,
            perception_source_uses: Vec::new(),
            execution_observation: None,
            host_refs: Vec::new(),
            learning_evidence: None,
            selection_receipt_id: None,
            created_at: 100,
            updated_at: 100,
            settled_at: Some(100),
            settled_summary: Some(TranscriptTurnSettledSummaryV1 {
                delivery_status: MemoryTurnDeliveryStatus::Delivered,
                session_chat_id: Some("conv-1".into()),
                visible_message_count: 0,
                first_observed_at: 100,
                last_observed_at: 100,
                host_ui_visible_count: 0,
                host_ui_first_observed_at: None,
                host_ui_last_observed_at: None,
                message_refs: Vec::new(),
                tool_observations: Vec::new(),
                candidate_ids: Vec::new(),
            }),
        };
        header.validate_header().unwrap();
        let turn_key = TranscriptTurnHeader::storage_key_for(&conv_key, "subject-a", "turn-1");
        let turn_src = Source::from_turn_header(&header).unwrap();

        // 1. Missing transcript turn fails closed.
        assert!(check_deferred_source_lineage_in_storage(
            &storage,
            std::slice::from_ref(&turn_src),
            &budget,
            now,
        )
        .unwrap_err()
        .to_string()
        .contains("deferred source unavailable"));

        // 2. Live settled transcript turn passes.
        storage
            .commit(
                WriteBatch::new("seed-turn").with_mutation(Mutation::PutJson {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    key: turn_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&header).unwrap(),
                }),
            )
            .unwrap();
        check_deferred_source_lineage_in_storage(
            &storage,
            std::slice::from_ref(&turn_src),
            &budget,
            now,
        )
        .unwrap();

        // 3. Cross-subject mixed sources fail closed.
        let other_src = Source::Transcript(SubjectSoulTranscriptSourceRefV1 {
            memory_space_id: "space:lin".into(),
            subject_id: "subject-b".into(),
            channel_id: "desktop".into(),
            conversation_id: "conv-1".into(),
            turn_id: "turn-1".into(),
            sequence: 1,
            canonical_turn_digest: digest.clone(),
            transcript_content_digest: digest,
        });
        assert!(check_deferred_source_lineage_in_storage(
            &storage,
            &[turn_src.clone(), other_src],
            &budget,
            now,
        )
        .unwrap_err()
        .to_string()
        .contains("deferred source unavailable"));

        // 4. Transcript citing a visual perception episode fails closed if episode is omitted or absent.
        let ep_src = PerceptionEpisodeSourceRef {
            memory_space_id: "space:lin".into(),
            subject_id: "subject-a".into(),
            relationship_id: None,
            source: PerceptionSourceKey {
                subject_incarnation: 1,
                host_id: "host-1".into(),
                device_id: None,
                source_id: "cam-1".into(),
                source_generation: 1,
            },
            revoke_epoch: 0,
            episode_id: "ep-1".into(),
            content_digest: format!("sha256:{}", "a".repeat(64)),
        };
        header.perception_source_uses = vec![TranscriptPerceptionItemUse {
            source: ep_src.clone(),
            first_affected_item_seq: 1,
            delivery: PerceptionReplyEvidenceV1::HostAttested {
                receipt_digest: format!("sha256:{}", "b".repeat(64)),
            },
        }];
        storage
            .commit(
                WriteBatch::new("add-visual-use").with_mutation(Mutation::PutJson {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    key: turn_key,
                    value: bm_core::compact_runtime::json::to_value(&header).unwrap(),
                }),
            )
            .unwrap();
        // Missing perception ref from closure fails closed.
        assert!(check_deferred_source_lineage_in_storage(
            &storage,
            std::slice::from_ref(&turn_src),
            &budget,
            now,
        )
        .unwrap_err()
        .to_string()
        .contains("deferred source unavailable"));
        // Including perception ref triggers replay check against perception_store -> fails because episode absent.
        assert!(check_deferred_source_lineage_in_storage(
            &storage,
            &[turn_src, Source::Perception(ep_src)],
            &budget,
            now,
        )
        .unwrap_err()
        .to_string()
        .contains("replayed episode is absent"));
    }
}
