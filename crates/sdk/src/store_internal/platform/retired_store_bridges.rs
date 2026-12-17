//! Scoped read bridges for retired legacy namespaces (`active_work`, `turn_ledger`,
//! `session_summary`) split out of `soul_keyed_stores.rs` to eliminate giant-file growth,
//! avoid unconditional full-namespace scans on `project()`, and propagate real storage errors.

use super::*;
use crate::store_internal::unified_transcript::{
    CONVERSATION_META_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
};

impl StorePlatform {
    /// Bounded O(1)-guarded lookup of recent execution observations for a conversation/chat_id:
    /// checks `ConversationMeta::last_execution_observation_turn_id` first so conversations with
    /// no execution observations perform zero `conversation_transcript_turn` reads on `project()`.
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
        // Path 1 (O(1)): exact ConversationMeta lookup for this conversation/chat_id.
        if let Ok(key) = ConversationKey::new(memory_space_id, channel_id, chat_or_relationship_id)
        {
            let meta_key = ConversationMeta::storage_key_for(&key, subject_id);
            if let Some(raw_meta) = self
                .engine
                .get_json_value(CONVERSATION_META_NAMESPACE, &meta_key)?
            {
                let meta: ConversationMeta =
                    bm_core::compact_runtime::json::from_value(raw_meta)
                        .map_err(|e| Error::config("turn_ledger_bridge", e.to_string()))?;
                let Some(last_obs_turn_id) = meta.last_execution_observation_turn_id.as_deref()
                else {
                    return Ok(Vec::new());
                };
                if limit == 1 {
                    let turn_key = bm_core::memory::TranscriptTurnHeader::storage_key_for(
                        &key,
                        subject_id,
                        last_obs_turn_id,
                    );
                    if let Some(raw_header) = self
                        .engine
                        .get_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
                    {
                        let header: bm_core::memory::TranscriptTurnHeader =
                            bm_core::compact_runtime::json::from_value(raw_header)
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
                                return Ok(vec![*obs.ledger]);
                            }
                        }
                    }
                }
                let view = self.v32_query_execution_observations(
                    subject_id,
                    &TurnExecutionObservationQuery::ByConversation { key, limit },
                )?;
                return Ok(view.observations.into_iter().map(|o| *o.ledger).collect());
            }
        }
        // Path 2 (relationship-ID lookup when no ConversationMeta matches chat_or_relationship_id):
        // scan only ConversationMeta for this (subject, memory_space) and query only conversations
        // that actually recorded at least one execution observation.
        let meta_prefix = format!(
            "{}__{}__",
            crate::store_internal::unified_transcript::encode_labeled("subject", subject_id),
            crate::store_internal::unified_transcript::encode_labeled("ms", memory_space_id)
        );
        let meta_keys = self.engine.list_json_keys_by_prefix_window(
            CONVERSATION_META_NAMESPACE,
            &meta_prefix,
            None,
            usize::MAX,
        )?;
        let mut candidate_keys = Vec::new();
        for meta_key in meta_keys {
            let Some(raw_meta) = self
                .engine
                .get_json_value(CONVERSATION_META_NAMESPACE, &meta_key)?
            else {
                continue;
            };
            let meta: ConversationMeta = bm_core::compact_runtime::json::from_value(raw_meta)
                .map_err(|e| Error::config("turn_ledger_bridge", e.to_string()))?;
            if meta.last_execution_observation_turn_id.is_some() {
                candidate_keys.push(meta.key);
            }
        }
        if candidate_keys.is_empty() {
            return Ok(Vec::new());
        }
        let mut matched = Vec::new();
        for conv_key in candidate_keys {
            let view = self.v32_query_execution_observations(
                subject_id,
                &TurnExecutionObservationQuery::ByConversation {
                    key: conv_key,
                    limit: usize::MAX,
                },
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

impl ActiveWorkStore for StorePlatform {
    fn get(&self, chat_id: &str) -> Result<Option<ActiveWorkRecord>> {
        let runs = self.task_run_list_active_for_chat_subject(
            &self.config.event_scope.subject_id,
            &self.config.event_scope.channel,
            chat_id,
            1,
        )?;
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

impl TurnLedgerStore for StorePlatform {
    fn get(&self, chat_id: &str) -> Result<Option<TurnLedger>> {
        let recent = self.query_recent_execution_observations_for_scope(
            &self.config.event_scope.memory_space_id,
            &self.config.event_scope.subject_id,
            &self.config.event_scope.channel,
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
        self.query_recent_execution_observations_for_scope(
            &self.config.event_scope.memory_space_id,
            &self.config.event_scope.subject_id,
            &self.config.event_scope.channel,
            chat_id,
            limit,
        )
    }
}

impl SessionSummaryStore for StorePlatform {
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
        let Ok(key) = ConversationKey::new(
            &self.config.event_scope.memory_space_id,
            &self.config.event_scope.channel,
            chat_id,
        ) else {
            return Ok(None);
        };
        let cp_key = crate::store_internal::transcript_query::catalog_head_key(
            &key,
            &self.config.event_scope.subject_id,
        );
        let Some(stored) = self.json_get::<crate::store_internal::compaction::StoredCheckpoint>(
            crate::store_internal::compaction::CHECKPOINT,
            &cp_key,
        )?
        else {
            return Ok(None);
        };
        if !crate::store_internal::compaction::stored_checkpoint_matches_live_state(
            &stored,
            &mut |ns, addr| self.engine.get_json_value(ns, addr),
        )? {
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
    }
}
