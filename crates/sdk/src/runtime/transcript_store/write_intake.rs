//! Atomic transcript intake path combining turn settlement with perception intake hooks.

use bm_core::memory::{
    canonical_turn_to_v33_records, CanonicalTurnAppendIntent, ConversationLifecycleState,
    ConversationMeta, TranscriptAppendIntent, TranscriptCommitReport, TranscriptTurnHeader,
};
use bm_core::{Error, Result};

use crate::storage::schema::{
    CONVERSATION_META_NAMESPACE, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
};
use crate::storage::types::{Mutation, Precondition, WriteBatch};

use super::keyring_and_pages::{
    conversation_page_for_sequence, load_and_project_turn_record_in_snapshot,
    load_catalog_head_exact_in_snapshot, load_conversation_recall_manifest_in_snapshot,
    load_query_keyring_with_reader, load_validated_page_headers_in_snapshot,
};
use super::message_index::verify_turn_message_rows_in_snapshot;
use super::settlement::{
    append_planned_index_updates, merge_preconditions, plan_v33_settled_closure_in_snapshot,
    SettledTurnClosureInput,
};
use super::write_finish::PerceptionIntakeHook;
use super::{current_unix_secs, decode_json_value, to_json_value, TranscriptStore};

pub(super) fn validate_header_external_visual_inventory_in_snapshot(
    snap: &dyn crate::storage::backend::StorageSnapshot,
    header: &TranscriptTurnHeader,
    pending_mutations: &[Mutation],
) -> Result<Vec<Precondition>> {
    if header.external_content_manifest.is_none() && header.perception_source_uses.is_empty() {
        return Ok(Vec::new());
    }
    let mut keys_to_fetch = std::collections::BTreeSet::<(String, String)>::new();
    let insert_episode_keys = |keys: &mut std::collections::BTreeSet<(String, String)>,
                               source: &bm_core::memory::PerceptionEpisodeSourceRef,
                               include_replay_meta: bool|
     -> Result<()> {
        let ep_key =
            crate::runtime::perception_store::episode_contract::perception_episode_storage_key(
                &source.memory_space_id,
                &source.subject_id,
                &source.source,
                &source.episode_id,
            )?;
        keys.insert((
            crate::runtime::perception_store::PERCEPTION_EPISODE_NAMESPACE.to_string(),
            ep_key.clone(),
        ));
        keys.insert((
            crate::runtime::perception_store::PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.to_string(),
            ep_key.clone(),
        ));
        if include_replay_meta {
            keys.insert((
                crate::runtime::perception_store::PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE
                    .to_string(),
                ep_key,
            ));
            let fence_key =
                crate::runtime::perception_store::episode_contract::perception_source_fence_key(
                    &source.memory_space_id,
                    &source.subject_id,
                    source.relationship_id.as_deref(),
                    &source.source,
                )?;
            keys.insert((
                crate::runtime::perception_store::PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE
                    .to_string(),
                fence_key,
            ));
        }
        Ok(())
    };
    for usage in &header.perception_source_uses {
        match &usage.delivery {
            bm_core::memory::PerceptionReplyEvidenceV1::ReplayedOwner { owner } => {
                insert_episode_keys(&mut keys_to_fetch, &usage.source, true)?;
                for addr in crate::runtime::perception_store::replay_verify::replay_owner_addresses(
                    owner,
                    &usage.source,
                )? {
                    keys_to_fetch.insert(addr);
                }
            }
            _ => insert_episode_keys(&mut keys_to_fetch, &usage.source, false)?,
        }
    }
    if let Some(manifest) = &header.external_content_manifest {
        for usage in &manifest.uses {
            match usage {
                bm_core::memory::TranscriptExternalContentUseV1::Visual { source, .. } => {
                    insert_episode_keys(&mut keys_to_fetch, source, false)?;
                }
                bm_core::memory::TranscriptExternalContentUseV1::ReplayedVisual {
                    source,
                    owner,
                    ..
                } => {
                    insert_episode_keys(&mut keys_to_fetch, source, true)?;
                    for addr in
                        crate::runtime::perception_store::replay_verify::replay_owner_addresses(
                            owner, source,
                        )?
                    {
                        keys_to_fetch.insert(addr);
                    }
                }
                bm_core::memory::TranscriptExternalContentUseV1::Other { .. } => {}
            }
        }
    }
    let mut mutated_json_keys = std::collections::BTreeSet::<(String, String)>::new();
    for mutation in pending_mutations {
        match mutation {
            Mutation::PutJson { namespace, key, .. }
            | Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key } => {
                mutated_json_keys.insert((namespace.clone(), key.clone()));
            }
            _ => {}
        }
    }
    let mut json_view = std::collections::BTreeMap::new();
    let mut checks = Vec::new();
    for (ns, key) in keys_to_fetch {
        let fetched = snap.get_json(&ns, &key)?;
        if !mutated_json_keys.contains(&(ns.clone(), key.clone())) {
            checks.push(match fetched.clone() {
                Some(expected) => Precondition::JsonExact {
                    namespace: ns.clone(),
                    key: key.clone(),
                    expected,
                },
                None => Precondition::JsonAbsent {
                    namespace: ns.clone(),
                    key: key.clone(),
                },
            });
        }
        if let Some(val) = fetched {
            json_view.insert((ns, key), val);
        }
    }
    for mutation in pending_mutations {
        match mutation {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } => {
                json_view.insert((namespace.clone(), key.clone()), value.clone());
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key } => {
                json_view.remove(&(namespace.clone(), key.clone()));
            }
            _ => {}
        }
    }
    crate::runtime::perception_store::replay_verify::validate_transcript_external_visual_inventory(
        &json_view, header,
    )?;
    Ok(checks)
}

pub(crate) fn validate_settled_turn_intake_in_snapshot(
    snap: &dyn crate::storage::backend::StorageSnapshot,
    turn_key: &str,
    header: &TranscriptTurnHeader,
    intake_proof: Option<&crate::runtime::procedural_store::selection::ProceduralIntakeProof>,
) -> Result<Vec<Precondition>> {
    if header.learning_evidence.is_none() && header.selection_receipt_id.is_none() {
        return Ok(Vec::new());
    }
    let val = to_json_value(header)?;
    crate::runtime::procedural_store::selection::validate_and_pin_new_intakes_in_snapshot(
        snap,
        &[(turn_key.to_string(), val)],
        intake_proof,
    )
}

impl TranscriptStore {
    /// Canonical settled turn intake (with turn-ID idempotency, optional perception hook,
    /// and optional procedural intake preconditions).
    pub(crate) fn append_transcript_intake_atomic(
        &self,
        intent: &TranscriptAppendIntent,
        canonical: Option<&CanonicalTurnAppendIntent>,
        extra_intake_preconditions: Vec<Precondition>,
        perception_hook: Option<PerceptionIntakeHook<'_>>,
    ) -> Result<TranscriptCommitReport> {
        self.append_authorized_transcript_intake_atomic(
            intent,
            canonical,
            None,
            extra_intake_preconditions,
            perception_hook,
        )
    }

    /// Canonical settled turn intake enforcing PFI-2 procedural intake authority proof.
    pub(crate) fn append_authorized_transcript_intake_atomic(
        &self,
        intent: &TranscriptAppendIntent,
        canonical: Option<&CanonicalTurnAppendIntent>,
        intake_proof: Option<&crate::runtime::procedural_store::selection::ProceduralIntakeProof>,
        extra_intake_preconditions: Vec<Precondition>,
        mut perception_hook: Option<PerceptionIntakeHook<'_>>,
    ) -> Result<TranscriptCommitReport> {
        intent.validate()?;
        if let Some(canonical) = canonical {
            canonical.validate()?;
        }
        let record = &intent.record;
        let _guard = self.lock_write()?;
        let turn_key =
            TranscriptTurnHeader::storage_key_for(&record.key, &record.subject, &record.turn_id);
        let budget = self
            .storage()
            .runtime_budget(current_unix_secs())
            .transcript_governance_budget;

        enum IntakePlan {
            AlreadyCommitted(TranscriptCommitReport),
            Commit(WriteBatch, TranscriptCommitReport),
        }

        let plan = self.storage().with_snapshot(|snap| {
            let (_, head, _) =
                load_conversation_recall_manifest_in_snapshot(snap, &record.key, &record.subject)?;
            let before_count = head
                .as_ref()
                .map(|h| usize::try_from(h.turn_count).unwrap_or(usize::MAX))
                .unwrap_or(0);
            if let Some(raw) = snap.get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)? {
                let existing_header: TranscriptTurnHeader = decode_json_value(raw)?;
                let head = head.as_ref().ok_or_else(|| {
                    Error::config(
                        "conversation_transcript_head",
                        "transcript owner exists without its required head",
                    )
                })?;
                let page_id = conversation_page_for_sequence(existing_header.turn_seq)?;
                let headers = load_validated_page_headers_in_snapshot(
                    snap,
                    &record.key,
                    &record.subject,
                    head,
                    page_id,
                )?;
                if !headers.iter().any(|c| c == &existing_header) {
                    return Err(Error::config(
                        "conversation_transcript_page",
                        "transcript owner exists without its required page binding",
                    ));
                }
                let existing = load_and_project_turn_record_in_snapshot(snap, &existing_header)?;
                existing.validate_canonical_intake()?;
                if record.canonical_turn_digest != existing.canonical_turn_digest
                    || record.mounted_relationship_id != existing.mounted_relationship_id
                    || record.host_refs != existing.host_refs
                    || record.learning_evidence != existing.learning_evidence
                    || record.perception_source_uses != existing.perception_source_uses
                {
                    return Err(Error::config(
                        "conversation_transcript_append",
                        "turn id already exists with divergent payload",
                    ));
                }
                let catalog_head =
                    load_catalog_head_exact_in_snapshot(snap, &existing.key, &existing.subject)?
                        .ok_or_else(|| {
                            Error::config(
                                "conversation_transcript_query_repair_required",
                                "transcript owner is missing its catalog head",
                            )
                        })?;
                if catalog_head.revision != head.revision
                    || catalog_head.head_digest != head.head_digest
                    || catalog_head.turn_count != head.turn_count
                {
                    return Err(Error::config(
                        "conversation_transcript_query_repair_required",
                        "transcript catalog head identity differs from its owner head",
                    ));
                }
                load_query_keyring_with_reader(&existing.key.memory_space_id, &mut |ns, k| {
                    snap.get_json(ns, k)
                })?;
                verify_turn_message_rows_in_snapshot(snap, &existing)?;
                return Ok(IntakePlan::AlreadyCommitted(TranscriptCommitReport {
                    key: existing.key,
                    turn_id: existing.turn_id,
                    sequence: existing.sequence,
                    committed: false,
                    before_count,
                    after_count: before_count,
                    skipped_reason: Some(
                        "conversation_transcript_turn_already_committed".to_string(),
                    ),
                }));
            }
            if let Some(canonical) = canonical {
                if canonical.observed_turn_count != before_count {
                    return Err(Error::conflict(
                        "canonical_turn_intake",
                        "the conversation advanced before its turn could be committed",
                    ));
                }
            }
            let mut rec = record.clone();
            let next_sequence = head
                .as_ref()
                .map(|h| h.last_sequence.saturating_add(1))
                .unwrap_or(1);
            if rec.sequence == 0 {
                rec.sequence = next_sequence;
            } else if rec.sequence != next_sequence {
                return Err(Error::config(
                    "conversation_transcript_append",
                    "turn sequence must be the exact next conversation sequence",
                ));
            }
            let meta_key = ConversationMeta::storage_key_for(&rec.key, &rec.subject);
            let raw_meta = snap.get_json(CONVERSATION_META_NAMESPACE, &meta_key)?;
            let external_thread_id = intent
                .conversation_alias
                .as_ref()
                .filter(|a| a.chat_id != a.conversation_id)
                .map(|a| a.chat_id.as_str());
            let mut meta = match &raw_meta {
                Some(raw) => decode_json_value::<ConversationMeta>(raw.clone())?,
                None => ConversationMeta {
                    source_scope: rec.source_scope.clone(),
                    key: rec.key.clone(),
                    mounted_subject_id: rec.subject.clone(),
                    title: None,
                    external_thread_id: external_thread_id.map(str::to_owned),
                    lifecycle: ConversationLifecycleState::Active,
                    active_turn_id: None,
                    last_execution_observation_turn_id: None,
                    last_turn_seq: 0,
                    last_settled_turn_seq: 0,
                    last_item_seq: 0,
                    revision: 0,
                    created_at: rec.created_at.max(1),
                    updated_at: rec.updated_at.max(1),
                },
            };
            meta.check_turn_owner(rec.source_scope.as_deref())?;
            if meta.active_turn_id.is_some() {
                return Err(Error::conflict(
                    "conversation_transcript_append",
                    "open_turn_in_progress",
                ));
            }
            if let Some(ext) = external_thread_id {
                meta.external_thread_id = Some(ext.to_string());
            }
            let start_item_seq = meta.last_item_seq.saturating_add(1);
            let (mut header, items, blobs) =
                canonical_turn_to_v33_records(&rec, rec.sequence, start_item_seq, &budget)?;
            let settlement = plan_v33_settled_closure_in_snapshot(
                snap,
                &rec.subject,
                &rec.key,
                &mut [SettledTurnClosureInput {
                    header: &mut header,
                    items: &items,
                    staged_blobs: &blobs,
                }],
                &budget,
                None,
            )?;
            rec.factual_admission_revision = header.factual_admission_revision;
            meta.last_turn_seq = meta.last_turn_seq.max(header.turn_seq);
            meta.last_settled_turn_seq = meta.last_settled_turn_seq.max(header.turn_seq);
            meta.last_item_seq = meta.last_item_seq.max(header.last_item_seq);
            if header.execution_observation.is_some() {
                meta.last_execution_observation_turn_id = Some(header.turn_id.clone());
            }
            meta.revision = meta.revision.saturating_add(1);
            meta.updated_at = meta.updated_at.max(rec.updated_at.max(1));
            meta.validate()?;

            let mut mutations = Vec::new();
            for blob in &blobs {
                mutations.push(Mutation::PutBlob {
                    namespace: CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.to_string(),
                    key: blob.blob_key.clone(),
                    bytes: blob.bytes.clone(),
                });
            }
            for item in &items {
                mutations.push(Mutation::PutJson {
                    namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                    key: item.storage_key(),
                    value: to_json_value(item)?,
                });
            }
            mutations.push(Mutation::PutJson {
                namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                key: turn_key.clone(),
                value: to_json_value(&header)?,
            });
            mutations.push(Mutation::PutJson {
                namespace: CONVERSATION_META_NAMESPACE.to_string(),
                key: meta_key.clone(),
                value: to_json_value(&meta)?,
            });
            mutations.extend(settlement.owner_mutations);

            let mut preconditions = vec![
                Precondition::JsonAbsent {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    key: turn_key.clone(),
                },
                match raw_meta {
                    Some(expected) => Precondition::JsonExact {
                        namespace: CONVERSATION_META_NAMESPACE.to_string(),
                        key: meta_key,
                        expected,
                    },
                    None => Precondition::JsonAbsent {
                        namespace: CONVERSATION_META_NAMESPACE.to_string(),
                        key: meta_key,
                    },
                },
            ];
            let pfi_pre =
                validate_settled_turn_intake_in_snapshot(snap, &turn_key, &header, intake_proof)?;
            merge_preconditions(&mut preconditions, pfi_pre)?;
            merge_preconditions(&mut preconditions, settlement.extra_preconditions)?;
            merge_preconditions(&mut preconditions, extra_intake_preconditions)?;
            if let Some(hook) = perception_hook.take() {
                let (p_mut, p_pre) = hook(snap, &rec)?;
                mutations.extend(p_mut);
                merge_preconditions(&mut preconditions, p_pre)?;
            }
            let vis_pre =
                validate_header_external_visual_inventory_in_snapshot(snap, &header, &mutations)?;
            merge_preconditions(&mut preconditions, vis_pre)?;
            append_planned_index_updates(
                &mut preconditions,
                &mut mutations,
                settlement.index_plans,
            )?;

            let mut batch = WriteBatch::new(format!(
                "v32-intake-append:{}:{}",
                rec.key.conversation_id, rec.turn_id
            ));
            batch.preconditions = preconditions;
            batch.mutations = mutations;
            crate::runtime::recall_store::evidence_and_bindings::append_recall_owner_scope_binding_closure(
                snap,
                &rec.key.memory_space_id,
                &rec.subject,
                &mut batch,
            )?;
            super::append_transcript_write_events(
                snap,
                &rec.key,
                &rec.subject,
                "conversation_transcript_append",
                rec.updated_at,
                &mut batch,
            )?;
            let report = TranscriptCommitReport {
                key: rec.key,
                turn_id: rec.turn_id,
                sequence: rec.sequence,
                committed: true,
                before_count,
                after_count: before_count.saturating_add(1),
                skipped_reason: None,
            };
            Ok(IntakePlan::Commit(batch, report))
        })?;

        match plan {
            IntakePlan::AlreadyCommitted(report) => Ok(report),
            IntakePlan::Commit(batch, report) => {
                self.storage().commit(batch)?;
                Ok(report)
            }
        }
    }
}
