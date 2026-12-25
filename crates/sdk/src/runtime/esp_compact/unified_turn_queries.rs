//! Unified v32 read, lifecycle, and observation queries for `target-esp` (Batch U4).

use bm_core::memory::{
    filter_host_refs_for_transcript_view, ConversationKey, ConversationLifecycleState,
    ConversationMeta, CreateConversationIntent, MemoryEvidenceAuthority, MemoryMutationReceipt,
    ReadTranscriptBlobQuery, TranscriptBlobContent, TranscriptItemCursor, TranscriptItemPage,
    TranscriptItemRecord, TranscriptLifecycleGranularity, TranscriptLifecycleState,
    TranscriptLifecycleTransition, TranscriptRedactionState, TranscriptReplayView,
    TranscriptTurnHeader, TranscriptTurnView, TurnExecutionObservation,
    TurnExecutionObservationQuery, TurnExecutionObservationView, UpdateConversationMetaIntent,
};
use bm_core::{Error, Result};

use crate::ops::V32TransitionLifecycleReport;
use crate::store_internal::mutation::{StoreMutationBatchReport, StoreMutationBudgetReport};

use super::compact_turn_doc::CompactStoredTurnV1;
use super::compact_turn_items::{
    compact_from_transcript_item, compact_to_transcript_item, item_chunk_key, NS_TX_ITEM,
    NS_TX_META, NS_TX_OBS,
};
use super::store::CompactEspStore;
use super::transcript_head::Head;
use super::unified_turn_durable::EspDurableOp;
use super::MemoryRuntime;

const STAGE: &str = "esp_unified_transcript";

impl MemoryRuntime {
    pub(super) fn enforce_esp_space(&self, op: &'static str, space: &str) -> Result<()> {
        if space != self.config.memory_space_id {
            return Err(Error::config_code(op, "cross_memory_space_denied"));
        }
        Ok(())
    }

    #[inline(never)]
    pub(super) fn make_esp_mutation_report(
        &self,
        tx_id: String,
        mutations: usize,
        events: usize,
        learning_enqueued: bool,
        event_ids: Vec<String>,
    ) -> StoreMutationBatchReport {
        let cap = self.config.store.capacity();
        let report_id = self.shared_runtime_budget().report_id.clone();
        StoreMutationBatchReport {
            transaction_id: tx_id,
            admitted: true,
            committed: true,
            mutations,
            events,
            changed_json: mutations,
            changed_blobs: 0,
            learning_work_enqueued: learning_enqueued,
            budget_report: StoreMutationBudgetReport {
                admission_report_id: report_id,
                sqlite: None,
                in_memory: None,
                required_events: events,
                remaining_events: cap.event_log_max_items.saturating_sub(events),
                required_kv_entries: mutations,
                remaining_kv_entries: cap.kv_max_entries.saturating_sub(mutations),
                required_blob_bytes: 0,
                remaining_blob_bytes: 0,
            },
            event_ids,
        }
    }

    #[inline(never)]
    pub(super) fn scoped_meta(
        &self,
        key: &ConversationKey,
    ) -> Result<Option<Box<ConversationMeta>>> {
        let row = self
            .config
            .store
            .get_json_boxed::<ConversationMeta>(NS_TX_META, &self.head_key(key))?;
        if let Some(meta) = &row {
            meta.validate()?;
            if meta.key != *key || !meta.permits_metadata(self.config.fact_partition.scope()) {
                return Err(Error::not_found(
                    "compact_esp_transcript",
                    "conversation not found",
                ));
            }
        }
        Ok(row)
    }

    #[inline(never)]
    pub(super) fn load_or_init_meta_boxed(
        &self,
        key: &ConversationKey,
        head: &Head,
        now: u64,
    ) -> Result<Box<ConversationMeta>> {
        if let Some(meta) = self.scoped_meta(key)? {
            return Ok(meta);
        }
        Ok(Box::new(ConversationMeta {
            source_scope: Some(Box::new(self.config.fact_partition.scope().clone())),
            key: key.clone(),
            mounted_subject_id: self.config.subject_id.clone(),
            title: None,
            external_thread_id: None,
            lifecycle: ConversationLifecycleState::Active,
            active_turn_id: head.active_turn_id.clone(),
            last_execution_observation_turn_id: None,
            last_turn_seq: head.last,
            last_settled_turn_seq: head.effective_settled_last(),
            last_item_seq: head.next_item_seq,
            revision: head.revision.max(1),
            created_at: now,
            updated_at: now,
        }))
    }

    #[inline(never)]
    pub(super) fn header_from_stored_boxed(
        stored: &CompactStoredTurnV1,
    ) -> Result<Box<TranscriptTurnHeader>> {
        let h = &stored.head;
        let ext = h.v32_ext.as_deref();
        let external_content_manifest = super::compact_turn_doc::decode_external_content_manifest(
            stored.body.external_content_manifest_json.as_deref(),
        )?;
        Ok(Box::new(TranscriptTurnHeader {
            key: h.key.clone(),
            mounted_subject_id: h.subject.clone(),
            turn_id: h.turn_id.clone(),
            turn_seq: h.sequence,
            first_item_seq: h.first_item_seq,
            last_item_seq: h.last_item_seq,
            item_count: u64::from(h.item_count),
            turn_phase: h.turn_phase(),
            lifecycle_state: h.lifecycle_state,
            redaction_state: h.redaction_state,
            parent_turn_id: ext.and_then(|e| e.parent_turn_id.clone()),
            supersedes_turn_id: h.supersedes_turn_id.clone(),
            open_tool_call_ids: ext.map_or_else(Vec::new, |e| e.open_tool_call_ids.clone()),
            open_seen_tool_call_ids: ext
                .map_or_else(Vec::new, |e| e.open_seen_tool_call_ids.clone()),
            open_tool_result_digests: ext.map_or_else(Vec::new, |e| e.tool_result_digests.clone()),
            actor: h.actor.clone(),
            source: h.source.clone(),
            source_scope: h.source_scope.clone(),
            mounted_relationship_id: h.mounted_relationship_id.clone(),
            learning_ceiling: h.learning_ceiling,
            factual_admission_revision: h.factual_admission_revision,
            canonical_turn_digest: (!h.canonical_turn_digest.is_empty())
                .then(|| h.canonical_turn_digest.clone()),
            external_content_used: h.external_content_used,
            external_content_manifest,
            perception_source_uses: Vec::new(),
            execution_observation: None,
            host_refs: stored.body.host_refs.clone(),
            learning_evidence: super::compact_turn_doc::decode_learning_evidence_boxed(
                stored.learning_evidence_json.as_deref(),
            )?,
            selection_receipt_id: ext.and_then(|e| e.selection_receipt_id.clone()),
            created_at: h.created_at,
            updated_at: h.updated_at,
            settled_at: ext.and_then(|e| e.settled_at),
            settled_summary: None,
        }))
    }

    #[inline(never)]
    pub(super) fn load_turn_observation_boxed(
        &self,
        skey: &str,
        has_obs: bool,
    ) -> Result<Option<Box<TurnExecutionObservation>>> {
        if !has_obs {
            return Ok(None);
        }
        self.config
            .store
            .get_json_boxed::<TurnExecutionObservation>(NS_TX_OBS, skey)
    }

    #[inline(never)]
    pub(super) fn load_all_turn_items_esp(
        &self,
        key: &ConversationKey,
        stored: &CompactStoredTurnV1,
    ) -> Result<Vec<TranscriptItemRecord>> {
        let hkey = self.head_key(key);
        let h = &stored.head;
        let mut out = Vec::new();
        for idx in 0..h.item_chunk_count {
            let chunk = self.load_turn_chunk_boxed(&hkey, h.sequence, idx, usize::MAX)?;
            for item in &chunk.items {
                out.push(compact_to_transcript_item(
                    item, key, &h.subject, &h.turn_id, h.sequence, &h.actor,
                ));
            }
        }
        Ok(out)
    }

    #[inline(never)]
    pub fn read_conversation_meta(
        &self,
        key: &ConversationKey,
    ) -> Result<Option<ConversationMeta>> {
        const OP: &str = "query.conversation.meta";
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible(OP, self.capabilities.transcript_replay)?;
        self.enforce_esp_space(OP, &key.memory_space_id)?;
        let _guard = self.config.store.transcript_guard()?;
        self.read_head(key)?;
        Ok(self.scoped_meta(key)?.map(|m| *m))
    }

    #[inline(never)]
    pub fn create_conversation(
        &self,
        intent: CreateConversationIntent,
    ) -> Result<ConversationMeta> {
        let (meta, _, _) = self.create_conversation_ref(&intent, None)?;
        Ok(*meta.expect("non-replayed create_conversation"))
    }

    #[inline(never)]
    pub(super) fn create_conversation_ref(
        &self,
        intent: &CreateConversationIntent,
        durable: Option<&EspDurableOp<'_>>,
    ) -> Result<(
        Option<Box<ConversationMeta>>,
        Option<MemoryMutationReceipt>,
        bool,
    )> {
        const OP: &str = "write.conversation.create";
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible(OP, self.capabilities.write)?;
        self.enforce_esp_space(OP, &intent.key.memory_space_id)?;
        intent.validate()?;
        let _guard = self.config.store.transcript_guard()?;
        if let Some(op) = durable {
            if let Some(existing) = self.check_esp_durable_replay(op)? {
                return Ok((None, Some(existing), true));
            }
        }
        let now = if intent.now_secs == 0 {
            self.config.clock.now_secs().max(1)
        } else {
            intent.now_secs
        };
        let mkey = self.head_key(&intent.key);
        self.read_head(&intent.key)?;
        if let Some(existing) = self.scoped_meta(&intent.key)? {
            if existing.title == intent.title
                && existing.external_thread_id == intent.external_thread_id
            {
                let mor = if let Some(op) = durable {
                    let mut mor_recs = Vec::with_capacity(1);
                    let r = self.stage_esp_durable_receipt(op, false, now, &mut mor_recs)?;
                    self.config.store.commit_records(
                        &format!("mor-noop:{}", op.identity.storage_key()),
                        mor_recs,
                        Vec::new(),
                    )?;
                    Some(r)
                } else {
                    None
                };
                return Ok((Some(existing), mor, false));
            }
            return Err(Error::conflict(STAGE, "conversation_meta_already_exists"));
        }
        let meta = Box::new(ConversationMeta {
            source_scope: Some(Box::new(self.config.fact_partition.scope().clone())),
            key: intent.key.clone(),
            mounted_subject_id: self.config.subject_id.clone(),
            title: intent.title.clone(),
            external_thread_id: intent.external_thread_id.clone(),
            lifecycle: ConversationLifecycleState::Active,
            active_turn_id: None,
            last_execution_observation_turn_id: None,
            last_turn_seq: 0,
            last_settled_turn_seq: 0,
            last_item_seq: 0,
            revision: 1,
            created_at: now,
            updated_at: now,
        });
        meta.validate()?;
        let mut records = vec![CompactEspStore::put_json_serialized(
            NS_TX_META, &mkey, &*meta,
        )?];
        let mor_receipt = match durable {
            Some(op) => Some(self.stage_esp_durable_receipt(op, true, now, &mut records)?),
            None => None,
        };
        self.config
            .store
            .commit_records("v32-create-conv", records, Vec::new())?;
        Ok((Some(meta), mor_receipt, false))
    }

    #[inline(never)]
    pub fn update_conversation_meta(
        &self,
        intent: UpdateConversationMetaIntent,
    ) -> Result<ConversationMeta> {
        let (meta, _, _) = self.update_conversation_meta_ref(&intent, None)?;
        Ok(*meta.expect("non-replayed update_conversation_meta"))
    }

    #[inline(never)]
    pub(super) fn update_conversation_meta_ref(
        &self,
        intent: &UpdateConversationMetaIntent,
        durable: Option<&EspDurableOp<'_>>,
    ) -> Result<(
        Option<Box<ConversationMeta>>,
        Option<MemoryMutationReceipt>,
        bool,
    )> {
        const OP: &str = "write.conversation.update";
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible(OP, self.capabilities.write)?;
        self.enforce_esp_space(OP, &intent.key.memory_space_id)?;
        intent.validate()?;
        let _guard = self.config.store.transcript_guard()?;
        if let Some(op) = durable {
            if let Some(existing) = self.check_esp_durable_replay(op)? {
                return Ok((None, Some(existing), true));
            }
        }
        let now = if intent.now_secs == 0 {
            self.config.clock.now_secs().max(1)
        } else {
            intent.now_secs
        };
        let head = self.read_head(&intent.key)?;
        let mut meta = self.load_or_init_meta_boxed(&intent.key, &head, now)?;
        if let Some(title) = &intent.title {
            meta.title = title.clone();
        }
        if let Some(lifecycle) = intent.lifecycle {
            meta.lifecycle = lifecycle;
        }
        if let Some(thread) = &intent.external_thread_id {
            meta.external_thread_id = thread.clone();
        }
        meta.revision = meta.revision.saturating_add(1);
        meta.updated_at = meta.updated_at.max(now);
        meta.validate()?;
        let mkey = self.head_key(&intent.key);
        let mut records = vec![CompactEspStore::put_json_serialized(
            NS_TX_META, &mkey, &*meta,
        )?];
        let mor_receipt = match durable {
            Some(op) => Some(self.stage_esp_durable_receipt(op, true, now, &mut records)?),
            None => None,
        };
        drop(head);
        self.config
            .store
            .commit_records("v32-update-conv", records, Vec::new())?;
        Ok((Some(meta), mor_receipt, false))
    }
    #[inline(never)]
    pub fn read_turn_items_page(
        &self,
        key: &ConversationKey,
        turn_id: &str,
        cursor: Option<&TranscriptItemCursor>,
        page_size: usize,
        view: TranscriptReplayView,
    ) -> Result<TranscriptTurnView> {
        const OP: &str = "query.transcript.turn_items";
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible(OP, self.capabilities.transcript_replay)?;
        self.ensure_visible(OP, self.view_visibility(view))?;
        self.enforce_esp_space(OP, &key.memory_space_id)?;
        let _guard = self.config.store.transcript_guard()?;
        let head = self.read_head(key)?;
        let receipt = self
            .receipt(key, turn_id)?
            .ok_or_else(|| Error::config_code(OP, "turn_not_found"))?;
        let skey = self.seq_key(key, receipt.sequence);
        let stored = self
            .load_stored_turn_raw_boxed(&skey, usize::MAX)?
            .ok_or_else(|| Error::config_code(OP, "turn_not_found"))?;
        head.authorize_stored_turn(&stored, receipt.sequence, turn_id)?;
        let mut header = Self::header_from_stored_boxed(&stored)?;
        if receipt.sequence < head.visible_start() {
            header.redaction_state = TranscriptRedactionState::Masked;
        }
        let has_obs = stored
            .head
            .v32_ext
            .as_deref()
            .is_some_and(|e| e.has_execution_observation);
        header.execution_observation = self.load_turn_observation_boxed(&skey, has_obs)?;
        if view == TranscriptReplayView::ModelContext {
            if header.turn_phase.is_open() {
                return Err(Error::config_code(
                    OP,
                    "open_turn_not_visible_in_model_context",
                ));
            }
            let (visible_refs, _, _) =
                filter_host_refs_for_transcript_view(&header.turn_id, &header.host_refs, view);
            header.host_refs = visible_refs;
            header.learning_evidence = None;
            header.execution_observation = None;
            header.external_content_manifest = None;
            header.perception_source_uses.clear();
            header.selection_receipt_id = None;
            if matches!(
                header.lifecycle_state,
                TranscriptLifecycleState::Superseded
                    | TranscriptLifecycleState::Masked
                    | TranscriptLifecycleState::RawDeleted
            ) || header.redaction_state != TranscriptRedactionState::RawAvailable
            {
                return Ok(TranscriptTurnView {
                    header: *header,
                    items_page: TranscriptItemPage {
                        items: Vec::new(),
                        next_item_cursor: None,
                        has_more: false,
                    },
                });
            }
        } else if view != TranscriptReplayView::RawOwnerOnly {
            let (visible_refs, _, _) =
                filter_host_refs_for_transcript_view(&header.turn_id, &header.host_refs, view);
            header.host_refs = visible_refs;
        }
        let max_batch = self
            .shared_runtime_budget()
            .transcript_governance_budget
            .max_items_per_append_batch
            .max(1);
        let bounded = if page_size == 0 {
            0
        } else {
            page_size.min(max_batch)
        };
        let after_seq = cursor.map_or(0, |c| c.after_item_seq);
        let hkey = self.head_key(key);
        let mut items = Vec::new();
        let mut has_more = false;
        'chunks: for idx in 0..stored.head.item_chunk_count {
            let chunk = self.load_turn_chunk_boxed(&hkey, receipt.sequence, idx, usize::MAX)?;
            for item in &chunk.items {
                if item.item_seq <= after_seq {
                    continue;
                }
                if items.len() >= bounded {
                    has_more = true;
                    break 'chunks;
                }
                let mut decoded = compact_to_transcript_item(
                    item,
                    key,
                    &stored.head.subject,
                    &stored.head.turn_id,
                    stored.head.sequence,
                    &stored.head.actor,
                );
                if view == TranscriptReplayView::ModelContext {
                    let restricted_authority = matches!(
                        decoded.authority,
                        MemoryEvidenceAuthority::PrivateGardenInternal
                            | MemoryEvidenceAuthority::SoulGovernance
                            | MemoryEvidenceAuthority::OperatorDiagnostic
                    );
                    if restricted_authority
                        || decoded.redaction_state != TranscriptRedactionState::RawAvailable
                        || matches!(
                            decoded.lifecycle_state,
                            TranscriptLifecycleState::Superseded
                                | TranscriptLifecycleState::Masked
                                | TranscriptLifecycleState::RawDeleted
                        )
                    {
                        continue;
                    }
                }
                decoded.project_for_transcript_view(view, header.redaction_state);
                items.push(decoded);
            }
        }
        let next_item_cursor = if has_more {
            items.last().map(|last| TranscriptItemCursor {
                turn_id: turn_id.to_owned(),
                after_item_seq: last.item_seq,
            })
        } else {
            None
        };
        Ok(TranscriptTurnView {
            header: *header,
            items_page: TranscriptItemPage {
                items,
                next_item_cursor,
                has_more,
            },
        })
    }

    #[inline(never)]
    pub fn read_transcript_blob(
        &self,
        _query: &ReadTranscriptBlobQuery,
    ) -> Result<TranscriptBlobContent> {
        const OP: &str = "query.transcript.blob";
        Err(self.reject_unsupported_on_esp("read_transcript_blob", OP, OP))
    }

    #[inline(never)]
    pub fn transition_transcript_lifecycle(
        &self,
        key: &ConversationKey,
        granularity: &TranscriptLifecycleGranularity,
        transition: TranscriptLifecycleTransition,
    ) -> Result<V32TransitionLifecycleReport> {
        const OP: &str = "write.transcript.lifecycle";
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible(OP, self.capabilities.write)?;
        self.enforce_esp_space(OP, &key.memory_space_id)?;
        let _guard = self.config.store.transcript_guard()?;
        let now = self.config.clock.now_secs().max(1);
        match granularity {
            TranscriptLifecycleGranularity::Conversation => {
                let (affected, _, _) = self.change_transcript_state(key, None, transition, now)?;
                Ok(V32TransitionLifecycleReport {
                    affected_turns: affected,
                    affected_items: 0,
                    mutation_report: self.make_esp_mutation_report(
                        format!("v32-lifecycle-conv-{now}"),
                        affected,
                        0,
                        false,
                        Vec::new(),
                    ),
                })
            }
            TranscriptLifecycleGranularity::Turn { turn_id } => {
                let (affected, _, _) =
                    self.change_transcript_state(key, Some(turn_id.as_str()), transition, now)?;
                Ok(V32TransitionLifecycleReport {
                    affected_turns: affected,
                    affected_items: 0,
                    mutation_report: self.make_esp_mutation_report(
                        format!("v32-lifecycle-turn-{turn_id}"),
                        affected,
                        0,
                        false,
                        Vec::new(),
                    ),
                })
            }
            TranscriptLifecycleGranularity::Item { turn_id, item_id } => {
                self.transition_single_item_esp(key, turn_id, item_id, transition, now)
            }
        }
    }

    #[inline(never)]
    fn transition_single_item_esp(
        &self,
        key: &ConversationKey,
        turn_id: &str,
        item_id: &str,
        transition: TranscriptLifecycleTransition,
        now: u64,
    ) -> Result<V32TransitionLifecycleReport> {
        let old = self.read_head(key)?;
        let receipt = self
            .receipt(key, turn_id)?
            .ok_or_else(|| Error::config_code(STAGE, "turn_not_found"))?;
        let seq = receipt.sequence;
        let skey = self.seq_key(key, seq);
        let hkey = self.head_key(key);
        let stored = self
            .load_stored_turn_raw_boxed(&skey, usize::MAX)?
            .ok_or_else(|| Error::config_code(STAGE, "turn_not_found"))?;
        old.authorize_stored_turn(&stored, seq, turn_id)?;
        let mut records = Vec::new();
        let mut affected_items = 0usize;
        let mut found = false;
        for idx in 0..stored.head.item_chunk_count {
            let mut chunk = self.load_turn_chunk_boxed(&hkey, seq, idx, usize::MAX)?;
            let mut modified = false;
            for citem in &mut chunk.items {
                if citem.body.item_id != item_id {
                    continue;
                }
                found = true;
                let mut full = compact_to_transcript_item(
                    citem,
                    key,
                    &stored.head.subject,
                    &stored.head.turn_id,
                    seq,
                    &stored.head.actor,
                );
                if matches!(
                    full.lifecycle_state,
                    TranscriptLifecycleState::Superseded | TranscriptLifecycleState::RawDeleted
                ) && transition == TranscriptLifecycleTransition::Restore
                {
                    return Err(Error::conflict(
                        STAGE,
                        "terminal_or_superseded_item_cannot_be_restored",
                    ));
                }
                let (next_lc, next_red) =
                    transition.states_after(full.lifecycle_state, full.redaction_state);
                if (next_lc, next_red) != (full.lifecycle_state, full.redaction_state) {
                    if transition == TranscriptLifecycleTransition::DeleteRaw {
                        let _ = full.redact_raw_tombstone();
                    } else {
                        full.lifecycle_state = next_lc;
                        full.redaction_state = next_red;
                    }
                    *citem = compact_from_transcript_item(&full);
                    affected_items += 1;
                    modified = true;
                }
            }
            if modified {
                let ckey = item_chunk_key(&hkey, seq, idx);
                records.push(CompactEspStore::put_json_serialized(
                    NS_TX_ITEM, &ckey, &*chunk,
                )?);
                break;
            }
        }
        if !found {
            return Err(Error::not_found(STAGE, "transcript item not found"));
        }
        if affected_items > 0 {
            let mut head = old.clone();
            head.revoke_generation(transition, Some(turn_id), now)?;
            self.retract_compaction(key, Some(seq), &mut records)?;
            if let Some(swc) =
                self.build_swc_withdrawal_redo(key, transition, Some(turn_id), now)?
            {
                records.push(swc);
            }
            self.save_head(&old, &mut head, &mut records)?;
            if transition == TranscriptLifecycleTransition::DeleteRaw {
                self.config.store.commit_reclamation(records)?;
            } else {
                self.config
                    .store
                    .commit_records("v32-item-lifecycle", records, Vec::new())?;
            }
        }
        Ok(V32TransitionLifecycleReport {
            affected_turns: usize::from(affected_items > 0),
            affected_items,
            mutation_report: self.make_esp_mutation_report(
                format!("v32-item-lifecycle-{item_id}"),
                affected_items,
                0,
                false,
                Vec::new(),
            ),
        })
    }

    #[inline(never)]
    pub fn verify_transcript_raw_deleted(
        &self,
        key: &ConversationKey,
        turn_id: &str,
    ) -> Result<()> {
        const OP: &str = "query.transcript.verify_raw_deleted";
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible(OP, self.capabilities.inspection)?;
        self.enforce_esp_space(OP, &key.memory_space_id)?;
        let _guard = self.config.store.transcript_guard()?;
        let head = self.read_head(key)?;
        let receipt = self
            .receipt(key, turn_id)?
            .ok_or_else(|| Error::config_code(OP, "turn_not_found"))?;
        let seq = receipt.sequence;
        let skey = self.seq_key(key, seq);
        let hkey = self.head_key(key);
        let stored = self
            .load_stored_turn_raw_boxed(&skey, usize::MAX)?
            .ok_or_else(|| Error::config_code(OP, "turn_not_found"))?;
        if stored.head.redaction_state != TranscriptRedactionState::RawDeleted || seq > head.last {
            return Err(Error::config_code(OP, "turn_raw_not_deleted"));
        }
        let prefix = format!("{hkey}:{seq:016x}:");
        if self.config.store.count_namespace(NS_TX_ITEM, &prefix)? != 0
            || self.config.store.count_namespace(
                super::transcript_head::open_delete::NS_APPEND_PAGES,
                &prefix,
            )? != 0
        {
            return Err(Error::config_code(OP, "turn_item_chunks_remain"));
        }
        if self
            .config
            .store
            .get_json_boxed::<TurnExecutionObservation>(NS_TX_OBS, &skey)?
            .is_some()
        {
            return Err(Error::config_code(OP, "turn_observation_remains"));
        }
        Ok(())
    }

    #[inline(never)]
    pub fn query_turn_execution_observations(
        &self,
        query: &TurnExecutionObservationQuery,
    ) -> Result<TurnExecutionObservationView> {
        const OP: &str = "query.transcript.observations";
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible(OP, self.capabilities.transcript_replay)?;
        let _guard = self.config.store.transcript_guard()?;
        let mut observations = Vec::new();
        match query {
            TurnExecutionObservationQuery::ByConversation { key, limit } => {
                self.enforce_esp_space(OP, &key.memory_space_id)?;
                let head = self.read_head(key)?;
                let limit = (*limit).clamp(1, 64);
                for seq in (head.visible_start()..=head.effective_settled_last()).rev() {
                    let skey = self.seq_key(key, seq);
                    if let Some(stored) = self.load_stored_turn_raw_boxed(&skey, usize::MAX)? {
                        if stored.head.redaction_state != TranscriptRedactionState::RawAvailable {
                            continue;
                        }
                        let has_obs = stored
                            .head
                            .v32_ext
                            .as_deref()
                            .is_some_and(|e| e.has_execution_observation);
                        drop(stored);
                        if let Some(obs) = self.load_turn_observation_boxed(&skey, has_obs)? {
                            observations.push(*obs);
                            if observations.len() >= limit {
                                break;
                            }
                        }
                    }
                }
            }
            TurnExecutionObservationQuery::ByRelationship {
                relationship_id,
                limit,
            } => {
                let key = self.projection_conversation_key()?;
                let head = self.read_head(&key)?;
                let limit = (*limit).clamp(1, 64);
                for seq in (head.visible_start()..=head.effective_settled_last()).rev() {
                    let skey = self.seq_key(&key, seq);
                    if let Some(stored) = self.load_stored_turn_raw_boxed(&skey, usize::MAX)? {
                        if stored.head.redaction_state != TranscriptRedactionState::RawAvailable {
                            continue;
                        }
                        let has_obs = stored
                            .head
                            .v32_ext
                            .as_deref()
                            .is_some_and(|e| e.has_execution_observation);
                        drop(stored);
                        if let Some(obs) = self
                            .load_turn_observation_boxed(&skey, has_obs)?
                            .filter(|o| o.relationship_id.as_deref() == Some(relationship_id))
                        {
                            observations.push(*obs);
                            if observations.len() >= limit {
                                break;
                            }
                        }
                    }
                }
            }
        }
        Ok(TurnExecutionObservationView { observations })
    }
}
