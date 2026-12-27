//! Retired read-bridges (`ActiveWorkStore`, `TurnLedgerStore`, `SessionSummaryStore`)
//! and atomic `MaintenanceSummary` compaction writer over `MemoryStorage`.

use std::sync::Arc;

use bm_core::agent::{ActiveWorkRecord, ActiveWorkStore};
use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    ConversationCompactionFold, ConversationKey, ConversationMeta, MemoryMutationEffect,
    MemoryMutationOperationIdentity, MemoryMutationOperationKind, SessionSummaryStore,
    TranscriptCompactionCheckpoint, TranscriptLifecycleState, TranscriptRedactionState,
    TranscriptTurnHeader, TurnExecutionObservationQuery, TurnLedger, TurnLedgerStore,
    SESSION_SUMMARY_MAX_LEN,
};
use bm_core::task_execution::TaskRunStore;
use bm_core::{Error, Result};
use sha2::{Digest, Sha256};

use crate::runtime::transcript_store::compaction::{
    compaction_subject_generation_with_reader, stored_checkpoint_matches_live_state,
    visit_compaction_turns_in_snapshot, StoredCheckpoint, COMPACTION_STAGE,
};
use crate::runtime::transcript_store::keyring::load_query_keyring_with_reader;
use crate::runtime::transcript_store::keyring_and_pages::load_catalog_head_exact_in_snapshot;
use crate::runtime::transcript_store::keys::{catalog_head_key, encode_labeled, keyring_key};
use crate::runtime::transcript_store::write_turn::{build_idempotency_spec, DurableOp};
use crate::storage::schema::{
    COMPACTION_CHECKPOINT_NAMESPACE, CONVERSATION_META_NAMESPACE,
    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
    TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
};
use crate::storage::types::{
    MemoryStoreEvent, MemoryStoreEventKind, Mutation, Precondition, WriteBatch,
};

use super::{
    current_unix_secs, next_event_id, push_exact_json_precondition, stable_hash_json,
    ScopedStoragePlatform,
};

impl ScopedStoragePlatform {
    pub(crate) fn query_recent_execution_observations_for_scope(
        &self,
        memory_space_id: &str,
        subject_id: &str,
        channel_id: &str,
        chat_or_relationship_id: &str,
        limit: usize,
    ) -> Result<Vec<TurnLedger>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        if let Ok(key) = ConversationKey::new(memory_space_id, channel_id, chat_or_relationship_id)
        {
            let meta_key = ConversationMeta::storage_key_for(&key, subject_id);
            let fast = self.storage().with_snapshot(|snap| {
                let Some(raw_meta) = snap.get_json(CONVERSATION_META_NAMESPACE, &meta_key)? else {
                    return Ok(None);
                };
                let meta: ConversationMeta =
                    bm_core::compact_runtime::json::from_value(raw_meta)
                        .map_err(|e| Error::config("turn_ledger_bridge", e.to_string()))?;
                let Some(last_obs_turn_id) = meta.last_execution_observation_turn_id.as_deref()
                else {
                    return Ok(Some(Some(Vec::new())));
                };
                if limit == 1 {
                    let turn_key =
                        TranscriptTurnHeader::storage_key_for(&key, subject_id, last_obs_turn_id);
                    if let Some(raw_hdr) =
                        snap.get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
                    {
                        let header: TranscriptTurnHeader =
                            bm_core::compact_runtime::json::from_value(raw_hdr)
                                .map_err(|e| Error::config("turn_ledger_bridge", e.to_string()))?;
                        if !header.turn_phase.is_open()
                            && matches!(
                                header.lifecycle_state,
                                TranscriptLifecycleState::Active
                                    | TranscriptLifecycleState::Archived
                            )
                            && header.redaction_state == TranscriptRedactionState::RawAvailable
                        {
                            if let Some(obs) = header.execution_observation {
                                return Ok(Some(Some(vec![*obs.ledger])));
                            }
                        }
                    }
                }
                Ok(Some(None))
            })?;
            match fast {
                Some(Some(ledgers)) => return Ok(ledgers),
                Some(None) => {
                    let view = self.transcript_store().scoped_execution_observations(
                        subject_id,
                        &TurnExecutionObservationQuery::ByConversation { key, limit },
                        None,
                    )?;
                    return Ok(view.observations.into_iter().map(|o| *o.ledger).collect());
                }
                None => {}
            }
        }
        let meta_prefix = format!(
            "{}__{}__",
            encode_labeled("subject", subject_id),
            encode_labeled("ms", memory_space_id),
        );
        let candidate_keys = self.storage().with_snapshot(|snap| {
            let mut out = Vec::new();
            for (_, raw_meta) in snap.list_json_prefix(CONVERSATION_META_NAMESPACE, &meta_prefix)? {
                let meta: ConversationMeta =
                    bm_core::compact_runtime::json::from_value(raw_meta)
                        .map_err(|e| Error::config("turn_ledger_bridge", e.to_string()))?;
                if meta.last_execution_observation_turn_id.is_some() {
                    out.push(meta.key);
                }
            }
            Ok(out)
        })?;
        if candidate_keys.is_empty() {
            return Ok(Vec::new());
        }
        let mut matched = Vec::new();
        for conv_key in candidate_keys {
            let view = self.transcript_store().scoped_execution_observations(
                subject_id,
                &TurnExecutionObservationQuery::ByConversation {
                    key: conv_key,
                    limit: usize::MAX,
                },
                None,
            )?;
            for obs in view.observations {
                if obs.relationship_id.as_deref() == Some(chat_or_relationship_id) {
                    matched.push(obs);
                }
            }
        }
        matched.sort_by(|a, b| {
            b.observed_at
                .cmp(&a.observed_at)
                .then_with(|| b.turn_seq.cmp(&a.turn_seq))
        });
        matched.truncate(limit);
        Ok(matched.into_iter().map(|o| *o.ledger).collect())
    }
}

impl ActiveWorkStore for ScopedStoragePlatform {
    fn get(&self, chat_id: &str) -> Result<Option<ActiveWorkRecord>> {
        let runs =
            TaskRunStore::list_active_for_chat(self, &self.event_scope().channel, chat_id, 1)?;
        Ok(runs.first().and_then(ActiveWorkRecord::from_task_run))
    }

    fn set(&self, _chat_id: &str, _record: &ActiveWorkRecord) -> Result<()> {
        Err(Error::config(
            "active_work",
            "legacy active_work namespace retired; use task_run",
        ))
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        Err(Error::config(
            "active_work",
            "legacy active_work namespace retired; use task_run",
        ))
    }
}

impl TurnLedgerStore for ScopedStoragePlatform {
    fn get(&self, chat_id: &str) -> Result<Option<TurnLedger>> {
        let scope = self.event_scope();
        let recent = self.query_recent_execution_observations_for_scope(
            &scope.memory_space_id,
            &scope.subject_id,
            &scope.channel,
            chat_id,
            1,
        )?;
        Ok(recent.into_iter().next())
    }

    fn set(&self, _chat_id: &str, _ledger: &TurnLedger) -> Result<()> {
        Err(Error::config(
            "turn_ledger",
            "legacy turn_ledger namespace retired; use finish_turn execution_observation",
        ))
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        Err(Error::config(
            "turn_ledger",
            "legacy turn_ledger namespace retired; use finish_turn execution_observation",
        ))
    }

    fn list_recent(&self, chat_id: &str, limit: usize) -> Result<Vec<TurnLedger>> {
        let scope = self.event_scope();
        self.query_recent_execution_observations_for_scope(
            &scope.memory_space_id,
            &scope.subject_id,
            &scope.channel,
            chat_id,
            limit,
        )
    }
}

fn read_live_compaction_summary(
    platform: &ScopedStoragePlatform,
    key: &ConversationKey,
    subject: &str,
) -> Result<Option<(String, usize)>> {
    let cp_key = catalog_head_key(key, subject);
    platform.storage().with_snapshot(|snap| {
        let Some(raw) = snap.get_json(COMPACTION_CHECKPOINT_NAMESPACE, &cp_key)? else {
            return Ok(None);
        };
        let stored: StoredCheckpoint = bm_core::compact_runtime::json::from_value(raw)
            .map_err(|e| Error::config(COMPACTION_STAGE, e.to_string()))?;
        if !stored_checkpoint_matches_live_state(&stored, &mut |ns, addr| snap.get_json(ns, addr))?
        {
            return Ok(None);
        }
        let count = usize::try_from(
            stored
                .checkpoint
                .through_item_seq
                .max(stored.checkpoint.through_sequence),
        )
        .unwrap_or(usize::MAX);
        Ok(Some((stored.checkpoint.summary, count)))
    })
}

impl SessionSummaryStore for ScopedStoragePlatform {
    fn get(&self, chat_id: &str) -> Result<Option<String>> {
        Ok(self.get_with_count(chat_id)?.map(|(summary, _)| summary))
    }

    fn set(&self, _chat_id: &str, _summary: &str) -> Result<()> {
        Err(Error::config(
            "session_summary",
            "legacy session_summary namespace retired; use compact_conversation",
        ))
    }

    fn set_with_count(&self, _chat_id: &str, _summary: &str, _message_count: usize) -> Result<()> {
        Err(Error::config(
            "session_summary",
            "legacy session_summary namespace retired; use compact_conversation",
        ))
    }

    fn get_with_count(&self, chat_id: &str) -> Result<Option<(String, usize)>> {
        let scope = self.event_scope();
        let Ok(key) = ConversationKey::new(&scope.memory_space_id, &scope.channel, chat_id) else {
            return Ok(None);
        };
        read_live_compaction_summary(self, &key, &scope.subject_id)
    }
}

struct MaintenanceSummary {
    platform: ScopedStoragePlatform,
    key: ConversationKey,
    subject: String,
    chat: String,
    privacy_digest: String,
    soul_id: Option<String>,
    relationship_id: Option<String>,
    budget: RuntimeBudgetReport,
    source: Vec<Precondition>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_maintenance_summary_store(
    platform: &ScopedStoragePlatform,
    key: &ConversationKey,
    subject: &str,
    chat: &str,
    privacy_digest: String,
    soul_id: Option<String>,
    relationship_id: Option<String>,
    budget: RuntimeBudgetReport,
) -> Result<Arc<dyn SessionSummaryStore>> {
    let address = catalog_head_key(key, subject);
    let ring_key = keyring_key(&key.memory_space_id);
    let source = platform.storage().with_snapshot(|snap| {
        let mut preconditions = Vec::new();
        push_exact_json_precondition(
            &mut preconditions,
            TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
            &address,
            snap.get_json(TRANSCRIPT_CATALOG_HEAD_NAMESPACE, &address)?,
        )?;
        push_exact_json_precondition(
            &mut preconditions,
            TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
            &ring_key,
            snap.get_json(TRANSCRIPT_QUERY_KEYRING_NAMESPACE, &ring_key)?,
        )?;
        Ok(preconditions)
    })?;
    Ok(Arc::new(MaintenanceSummary {
        platform: platform.clone(),
        key: key.clone(),
        subject: subject.to_owned(),
        chat: chat.to_owned(),
        privacy_digest,
        soul_id,
        relationship_id,
        budget,
        source,
    }))
}

impl SessionSummaryStore for MaintenanceSummary {
    fn get(&self, chat: &str) -> Result<Option<String>> {
        Ok(self.get_with_count(chat)?.map(|(summary, _)| summary))
    }

    fn get_with_count(&self, chat: &str) -> Result<Option<(String, usize)>> {
        if chat != self.chat {
            return SessionSummaryStore::get_with_count(&self.platform, chat);
        }
        read_live_compaction_summary(&self.platform, &self.key, &self.subject)
    }

    fn set(&self, chat: &str, summary: &str) -> Result<()> {
        let count = self.get_with_count(chat)?.map_or(0, |record| record.1);
        self.set_with_count(chat, summary, count)
    }

    fn set_with_count(&self, chat: &str, summary: &str, message_count: usize) -> Result<()> {
        if chat != self.chat {
            return Err(Error::config(COMPACTION_STAGE, "conversation changed"));
        }
        let now_secs = current_unix_secs().max(1);
        self.budget.validate_for_admission(now_secs)?;
        if !self
            .platform
            .capacity()
            .admits_runtime_budget(self.budget.store_budget)
        {
            return Err(Error::config(
                "store_budget_exceeded",
                "maintenance compaction budget exceeds active store capacity",
            ));
        }
        let cp_key = catalog_head_key(&self.key, &self.subject);
        let meta_key = ConversationMeta::storage_key_for(&self.key, &self.subject);
        let bounded_summary =
            bm_core::util::truncate_content_to_max(summary, SESSION_SUMMARY_MAX_LEN).into_owned();
        let summary_digest = format!("{:x}", Sha256::digest(bounded_summary.as_bytes()));

        let batch_opt = self.platform.storage().with_snapshot(|snap| {
            let Some(catalog) =
                load_catalog_head_exact_in_snapshot(snap, &self.key, &self.subject)?
            else {
                return Ok(None);
            };
            let meta_opt: Option<ConversationMeta> = snap
                .get_json(CONVERSATION_META_NAMESPACE, &meta_key)?
                .map(bm_core::compact_runtime::json::from_value)
                .transpose()
                .map_err(|e| Error::config(COMPACTION_STAGE, e.to_string()))?;
            let prev_cp = snap.get_json(COMPACTION_CHECKPOINT_NAMESPACE, &cp_key)?;
            let mut preconditions = self.source.clone();
            push_exact_json_precondition(
                &mut preconditions,
                COMPACTION_CHECKPOINT_NAMESPACE,
                &cp_key,
                prev_cp.clone(),
            )?;
            let subject_generation = match self.soul_id.as_deref() {
                Some(soul_id) => match compaction_subject_generation_with_reader(
                    &self.key.memory_space_id,
                    &self.subject,
                    Some(soul_id),
                    &mut preconditions,
                    &mut |ns, k| snap.get_json(ns, k),
                )? {
                    Some(gen) => gen,
                    None => return Ok(None),
                },
                None => 0,
            };
            let incarnation =
                load_query_keyring_with_reader(&self.key.memory_space_id, &mut |ns, k| {
                    snap.get_json(ns, k)
                })?
                .incarnation;
            let through_sequence = if let Some(meta) = meta_opt
                .as_ref()
                .filter(|meta| meta.active_turn_id.is_some())
            {
                meta.last_settled_turn_seq
            } else {
                catalog.last_sequence.unwrap_or(0)
            };
            if through_sequence == 0 {
                return Ok(None);
            }
            let existing_cp = prev_cp
                .as_ref()
                .map(|raw_prev| {
                    bm_core::compact_runtime::json::from_value_ref::<StoredCheckpoint>(raw_prev)
                        .map_err(|e| {
                            Error::config(
                                COMPACTION_STAGE,
                                format!("corrupt compaction checkpoint: {e}"),
                            )
                        })
                })
                .transpose()?;
            let prev_through_item_seq = if let Some(existing) = existing_cp.as_ref() {
                if existing.checkpoint.through_sequence > through_sequence {
                    return Ok(None);
                }
                existing.checkpoint.through_item_seq
            } else {
                0
            };
            let through_item_seq = meta_opt
                .as_ref()
                .map(|m| m.last_item_seq)
                .filter(|seq| *seq > 0)
                .unwrap_or(prev_through_item_seq.max(message_count as u64));

            let mut verify = ConversationCompactionFold::new(None);
            verify.limit_summary_chars(0);
            let mut latest_source_at = 0u64;
            visit_compaction_turns_in_snapshot(
                snap,
                &self.key,
                &self.subject,
                1,
                through_sequence,
                |turn| {
                    latest_source_at = latest_source_at.max(turn.created_at).max(turn.updated_at);
                    verify.observe(&turn, false, &mut None)
                },
            )?;
            let checked = verify.finish(
                self.key.clone(),
                self.subject.clone(),
                self.relationship_id.clone(),
                catalog.content_generation,
                now_secs,
            )?;
            let source_digest = checked.source_digest;
            if existing_cp.as_ref().is_some_and(|existing| {
                existing.checkpoint.through_sequence == through_sequence
                    && existing.checkpoint.source_revision == catalog.content_generation
                    && existing.checkpoint.source_digest == source_digest
                    && existing.checkpoint.summary_digest == summary_digest
                    && existing.checkpoint.relationship_id == self.relationship_id
                    && existing.incarnation == incarnation
                    && existing.privacy_digest == self.privacy_digest
                    && existing.soul_id == self.soul_id
                    && existing.subject_generation == subject_generation
                    && existing.chat_id == chat
            }) {
                return Ok(None);
            }
            let stored = StoredCheckpoint {
                checkpoint: TranscriptCompactionCheckpoint {
                    key: self.key.clone(),
                    mounted_subject_id: self.subject.clone(),
                    relationship_id: self.relationship_id.clone(),
                    through_sequence,
                    through_item_seq,
                    source_revision: catalog.content_generation,
                    source_digest,
                    summary_digest,
                    summary: bounded_summary,
                    created_at: now_secs,
                    used_model: true,
                },
                incarnation,
                privacy_digest: self.privacy_digest.clone(),
                soul_id: self.soul_id.clone(),
                subject_generation,
                chat_id: chat.to_owned(),
                latest_source_at,
                visual_sources: Vec::new(),
            };
            let op_seed = format!(
                "maintenance-compaction:{cp_key}:{}:{}:{}:{now_secs}",
                stored.checkpoint.through_sequence,
                stored.checkpoint.source_revision,
                stored.checkpoint.summary_digest
            );
            let op_hash = format!("{:x}", Sha256::digest(op_seed.as_bytes()));
            let identity = MemoryMutationOperationIdentity::new(
                format!("maint-compact-{}", &op_hash[..32]),
                &self.key.memory_space_id,
                &self.subject,
                &self.subject,
                MemoryMutationOperationKind::ConversationCompaction,
            )?;
            let intent_digest = format!(
                "sha256:{:x}",
                Sha256::digest(
                    format!(
                        "maintenance-compaction:{cp_key}:{}:{}:{}",
                        stored.checkpoint.through_sequence,
                        stored.checkpoint.source_digest,
                        stored.checkpoint.summary_digest
                    )
                    .as_bytes()
                )
            );
            let mut idem = build_idempotency_spec(
                &DurableOp {
                    identity: &identity,
                    intent_digest: &intent_digest,
                },
                &op_seed,
                MemoryMutationEffect::Changed,
                1,
                now_secs,
            )?;
            idem.quota = Some(
                self.budget
                    .retention_quota_report()
                    .mutation_operation_receipts,
            );
            idem.max_receipts = Some(self.budget.store_budget.kv_max_entries);

            let value = bm_core::compact_runtime::json::to_value(&stored)
                .map_err(|error| Error::config(COMPACTION_STAGE, error.to_string()))?;
            let encoded_len = bm_core::compact_runtime::json::to_vec(&value)
                .map(|b| b.len())
                .map_err(|error| Error::config(COMPACTION_STAGE, error.to_string()))?;
            if encoded_len > self.budget.store_budget.snapshot_max_bytes {
                return Err(Error::config(
                    "store_budget_exceeded",
                    "maintenance compaction checkpoint exceeds active store byte budget",
                ));
            }
            let event = MemoryStoreEvent::new(
                next_event_id("put"),
                MemoryStoreEventKind::MemoryWrite,
                self.platform.event_scope().clone(),
                now_secs,
            )
            .with_plane(COMPACTION_CHECKPOINT_NAMESPACE)
            .with_record_key(&cp_key)
            .with_content_hash(stable_hash_json(&value)?);
            let mut batch = WriteBatch::new(idem.receipt.transaction_id.clone())
                .with_mutation(Mutation::PutJson {
                    namespace: COMPACTION_CHECKPOINT_NAMESPACE.to_string(),
                    key: cp_key,
                    value,
                })
                .with_mutation(Mutation::AppendEvent(event))
                .with_idempotency(idem);
            batch.preconditions.append(&mut preconditions);
            Ok(Some(batch))
        })?;
        if let Some(batch) = batch_opt {
            self.platform.storage().commit(batch)?;
        }
        Ok(())
    }
}
