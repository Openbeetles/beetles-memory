use super::*;
use bm_core::memory::TranscriptCompactionCheckpoint;
use sha2::{Digest, Sha256};

/// The model may take long enough for another connection to withdraw its input.
/// Compare the captured conversation head in the same transaction as its compaction checkpoint.
struct MaintenanceSummary {
    store: StorePlatform,
    key: ConversationKey,
    subject: String,
    chat: String,
    privacy_digest: String,
    soul_id: Option<String>,
    relationship_id: Option<String>,
    source: Vec<StoreJsonPrecondition>,
}

impl StorePlatform {
    pub(crate) fn maintenance_summary_store(
        &self,
        key: &ConversationKey,
        subject: &str,
        chat: &str,
        privacy_digest: String,
        soul_id: Option<String>,
        relationship_id: Option<String>,
    ) -> Result<Arc<dyn SessionSummaryStore>> {
        let address = catalog_head_key(key, subject);
        let mut source = Vec::new();
        push_exact_json_precondition(
            &mut source,
            TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
            &address,
            self.engine
                .get_json_value(TRANSCRIPT_CATALOG_HEAD_NAMESPACE, &address)?,
        )?;
        let ring_key = keyring_key(&key.memory_space_id);
        push_exact_json_precondition(
            &mut source,
            TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
            &ring_key,
            self.engine
                .get_json_value(TRANSCRIPT_QUERY_KEYRING_NAMESPACE, &ring_key)?,
        )?;
        Ok(Arc::new(MaintenanceSummary {
            store: self.clone(),
            key: key.clone(),
            subject: subject.to_owned(),
            chat: chat.to_owned(),
            privacy_digest,
            soul_id,
            relationship_id,
            source,
        }))
    }
}

impl SessionSummaryStore for MaintenanceSummary {
    fn get(&self, chat: &str) -> Result<Option<String>> {
        Ok(self.get_with_count(chat)?.map(|(summary, _)| summary))
    }

    fn get_with_count(&self, chat: &str) -> Result<Option<(String, usize)>> {
        if chat != self.chat {
            return SessionSummaryStore::get_with_count(&self.store, chat);
        }
        let cp_key = catalog_head_key(&self.key, &self.subject);
        let Some(stored) = self.store.json_get::<super::compaction::StoredCheckpoint>(
            super::compaction::CHECKPOINT,
            &cp_key,
        )?
        else {
            return Ok(None);
        };
        if !super::compaction::stored_checkpoint_matches_live_state(&stored, &mut |ns, key| {
            self.store.engine.get_json_value(ns, key)
        })? {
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

    fn set(&self, chat: &str, summary: &str) -> Result<()> {
        let count = self.get_with_count(chat)?.map_or(0, |record| record.1);
        self.set_with_count(chat, summary, count)
    }

    fn set_with_count(&self, chat: &str, summary: &str, message_count: usize) -> Result<()> {
        if chat != self.chat {
            return Err(Error::config(
                "conversation_compaction",
                "conversation changed",
            ));
        }
        let Some(catalog) = self
            .store
            .load_catalog_head_exact(&self.key, &self.subject)?
        else {
            return Ok(());
        };
        let meta_key = ConversationMeta::storage_key_for(&self.key, &self.subject);
        let meta_opt = self.store.json_get::<ConversationMeta>(
            crate::store_internal::unified_transcript::CONVERSATION_META_NAMESPACE,
            &meta_key,
        )?;
        let through_sequence = if let Some(meta) = meta_opt
            .as_ref()
            .filter(|meta| meta.active_turn_id.is_some())
        {
            meta.last_settled_turn_seq
        } else {
            catalog.last_sequence.unwrap_or(0)
        };
        if through_sequence == 0 {
            return Ok(());
        }
        let cp_key = catalog_head_key(&self.key, &self.subject);
        let mut preconditions = self.source.clone();
        let prev_cp = self
            .store
            .engine
            .get_json_value(super::compaction::CHECKPOINT, &cp_key)?;
        // Enforce monotonic contiguous prefix folding: never overwrite a newer checkpoint backwards.
        let prev_through_item_seq = if let Some(raw_prev) = prev_cp.as_ref() {
            if let Ok(existing) = bm_core::compact_runtime::json::from_value::<
                super::compaction::StoredCheckpoint,
            >(raw_prev.clone())
            {
                if existing.checkpoint.through_sequence > through_sequence {
                    return Ok(());
                }
                existing.checkpoint.through_item_seq
            } else {
                0
            }
        } else {
            0
        };
        let through_item_seq = meta_opt
            .as_ref()
            .map(|m| m.last_item_seq)
            .filter(|seq| *seq > 0)
            .unwrap_or(prev_through_item_seq.max(message_count as u64));
        push_exact_json_precondition(
            &mut preconditions,
            super::compaction::CHECKPOINT,
            &cp_key,
            prev_cp,
        )?;
        let subject_generation = match self.soul_id.as_deref() {
            Some(soul_id) => match self.store.compaction_subject_generation(
                &self.key.memory_space_id,
                &self.subject,
                Some(soul_id),
                &mut preconditions,
            )? {
                Some(generation) => generation,
                None => return Ok(()),
            },
            None => 0,
        };
        let incarnation = self
            .store
            .load_query_keyring(&self.key.memory_space_id)?
            .incarnation;
        let now_secs = current_unix_secs();
        let bounded_summary = bm_core::util::truncate_content_to_max(
            summary,
            bm_core::memory::SESSION_SUMMARY_MAX_LEN,
        )
        .into_owned();
        let source_digest = catalog
            .head_digest
            .strip_prefix("sha256:")
            .filter(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{:x}", Sha256::digest(catalog.head_digest.as_bytes())));
        let stored = super::compaction::StoredCheckpoint {
            checkpoint: TranscriptCompactionCheckpoint {
                key: self.key.clone(),
                mounted_subject_id: self.subject.clone(),
                relationship_id: self.relationship_id.clone(),
                through_sequence,
                through_item_seq,
                source_revision: catalog.content_generation,
                source_digest,
                summary_digest: format!("{:x}", Sha256::digest(bounded_summary.as_bytes())),
                summary: bounded_summary,
                created_at: now_secs,
                used_model: true,
            },
            incarnation,
            privacy_digest: self.privacy_digest.clone(),
            soul_id: self.soul_id.clone(),
            subject_generation,
            chat_id: chat.to_owned(),
            latest_source_at: now_secs,
            visual_sources: Vec::new(),
        };
        let value = bm_core::compact_runtime::json::to_value(&stored)
            .map_err(|error| Error::config(super::compaction::STAGE, error.to_string()))?;
        let batch = StoreMutationBatch {
            transaction_id: format!("maintenance-compaction:{cp_key}:{now_secs}"),
            operation: "conversation_compaction.maintenance".to_string(),
            scope: self.store.recall_scope(),
            mutations: vec![StoreMutation::PutJson {
                namespace: super::compaction::CHECKPOINT.to_string(),
                key: cp_key.clone(),
                value,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: super::compaction::CHECKPOINT.to_string(),
                record_key: cp_key,
            }],
        };
        self.store.commit_governed_memory_transaction_authorized(
            batch,
            StoreCommitPreconditions::new(&preconditions, &[]),
            None,
            None,
            None,
            None,
        )?;
        Ok(())
    }
}
