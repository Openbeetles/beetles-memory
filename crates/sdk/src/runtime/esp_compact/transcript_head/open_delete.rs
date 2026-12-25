//! Open-turn sealing and reclaimable append receipts. Only bounded page reads
//! and writes are required, including after interruption of the maintenance pass.
use super::super::compact_turn_doc::{put_stored_turn_boxed, CompactStoredTurnV1};
use super::super::compact_turn_items::NS_TX_META;
use super::*;
use bm_core::memory::{
    AppendTurnItemsIntent, MemoryTurnDeliveryStatus, TurnPhase, TurnTerminalStatus,
};

pub(in super::super) const NS_APPEND_PAGES: &str = "tx_append";
const OPS_PER_PAGE: usize = 16;

impl Head {
    pub(in super::super) fn authorize_stored_turn(
        &self,
        stored: &CompactStoredTurnV1,
        seq: u64,
        turn_id: &str,
    ) -> Result<()> {
        let h = &stored.head;
        if seq == 0
            || seq > self.last
            || self.delete.is_some_and(|boundary| seq <= boundary.through)
            || h.sequence != seq
            || h.turn_id != turn_id
            || h.key != self.key
            || h.source_scope.as_deref() != Some(self.source_scope.as_ref())
            || h.redaction_state == TranscriptRedactionState::RawDeleted
        {
            return Err(Error::not_found("compact_esp_transcript", "turn not found"));
        }
        Ok(())
    }
}

impl MemoryRuntime {
    #[inline(never)]
    pub(in super::super) fn plan_append_commitment(
        &self,
        intent: &AppendTurnItemsIntent,
        hkey: &str,
        seq: u64,
        pages: u16,
    ) -> Result<Option<(u16, CompactMutation)>> {
        let (id, digest) = intent.append_commitment(Some(self.config.fact_partition.scope()))?;
        let mut tail = Vec::new();
        for idx in 0..pages {
            let page = self
                .config
                .store
                .get_json::<Vec<(String, String)>>(
                    NS_APPEND_PAGES,
                    &item_chunk_key(hkey, seq, idx),
                )?
                .ok_or_else(invalid)?;
            if page.is_empty()
                || page.len() > OPS_PER_PAGE
                || (idx + 1 < pages && page.len() != OPS_PER_PAGE)
            {
                return Err(invalid());
            }
            if let Some((_, prior)) = page.iter().find(|(op, _)| *op == id) {
                if prior != &digest {
                    return Err(Error::conflict(
                        "compact_esp_transcript",
                        "append_op_id_reused_with_different_payload",
                    ));
                }
                return Ok(None);
            }
            if idx + 1 == pages && page.len() < OPS_PER_PAGE {
                tail = page;
            }
        }
        let count = if tail.is_empty() {
            pages.checked_add(1).ok_or_else(invalid)?
        } else {
            pages
        };
        tail.push((id, digest));
        Ok(Some((
            count,
            CompactEspStore::put_json_serialized(
                NS_APPEND_PAGES,
                &item_chunk_key(hkey, seq, count - 1),
                &tail,
            )?,
        )))
    }

    pub(in super::super) fn stage_append_cleanup(
        &self,
        key: &ConversationKey,
        seq: u64,
        pages: u16,
        records: &mut Vec<CompactMutation>,
    ) -> Result<()> {
        if pages != 0 {
            self.reclaim_pages(key, seq, pages, true, records)?;
        }
        Ok(())
    }

    fn reclaim_pages(
        &self,
        key: &ConversationKey,
        seq: u64,
        total: u16,
        append_pages: bool,
        records: &mut Vec<CompactMutation>,
    ) -> Result<bool> {
        let hkey = self.head_key(key);
        let inline = total.min(MAX_RECLAIM_CHUNKS_PER_STEP);
        for idx in 0..inline {
            records.push(CompactMutation::DeleteJson {
                namespace: if append_pages {
                    NS_APPEND_PAGES
                } else {
                    NS_TX_ITEM
                }
                .into(),
                key: item_chunk_key(&hkey, seq, idx),
            });
        }
        if total > inline {
            let suffix = if append_pages { ":append" } else { "" };
            records.push(CompactEspStore::put_json_serialized(
                NS_TX_RECLAIM,
                &format!("{}:{}:{seq:016x}{suffix}", self.owner_key(), hkey),
                &ReclaimTargetV1 {
                    key: key.clone(),
                    single_turn_seq: Some(seq),
                    total_chunks: total,
                    next_chunk: inline,
                    append_pages,
                },
            )?);
        }
        Ok(total > inline)
    }

    #[inline(never)]
    fn stage_cancelled_tombstone(
        &self,
        old: &Head,
        id: &str,
        now: u64,
        records: &mut Vec<CompactMutation>,
    ) -> Result<bool> {
        let key = &old.key;
        let seq = old.active_turn_seq;
        let skey = self.seq_key(key, seq);
        let mut stored = self
            .load_stored_turn_raw_boxed(&skey, usize::MAX)?
            .ok_or_else(invalid)?;
        old.authorize_stored_turn(&stored, seq, id)?;
        if !stored.head.turn_phase().is_open() {
            return Err(invalid());
        }
        let chunks = std::mem::take(&mut stored.head.item_chunk_count);
        let pending = self.reclaim_pages(key, seq, chunks, false, records)?;
        let h = &mut stored.head;
        h.set_turn_phase(TurnPhase::Settled(TurnTerminalStatus::Cancelled));
        h.delivery_status = MemoryTurnDeliveryStatus::Cancelled;
        h.updated_at = h.updated_at.max(now).max(h.created_at);
        h.lifecycle_state = TranscriptLifecycleState::RawDeleted;
        h.redaction_state = TranscriptRedactionState::RawDeleted;
        let ext = h.v32_ext.as_deref_mut().ok_or_else(invalid)?;
        let pending_ops = self.reclaim_pages(
            key,
            seq,
            std::mem::take(&mut ext.append_pages),
            true,
            records,
        )?;
        if ext.has_execution_observation {
            records.push(CompactMutation::DeleteJson {
                namespace: NS_TX_OBS.into(),
                key: skey.clone(),
            });
        }
        *ext = Default::default();
        ext.settled_at = Some(h.updated_at);
        stored.body.input_messages.clear();
        stored.body.assistant_messages.clear();
        stored.body.perception_source_uses_json = None;
        stored.body.external_content_manifest_json = None;
        stored.body.tool_observations.clear();
        for r in &mut stored.body.host_refs {
            r.label = None;
        }
        stored.learning_evidence_json = None;
        // ESP tombstones own no retained items. Hash the actual post-delete state.
        stored.head.canonical_turn_digest = bm_core::memory::compute_canonical_turn_digest_v3(
            &*Self::header_from_stored_boxed(&stored)?,
            &[],
        )?;
        let put = put_stored_turn_boxed(&skey, &stored)?;
        let CompactMutation::PutJson { raw_json, .. } = &put else {
            return Err(invalid());
        };
        let digest = format!("sha256:{:x}", Sha256::digest(raw_json));
        records.push(put);
        records.push(self.put_v32_turn_receipt_record(key, id, seq, digest)?);
        Ok(pending || pending_ops)
    }

    #[inline(never)]
    pub(super) fn erase_active_turn(
        &self,
        old: &Head,
        whole: bool,
        now: u64,
    ) -> Result<(usize, Vec<String>, u64)> {
        let id = old.active_turn_id.as_deref().ok_or_else(invalid)?;
        let key = &old.key;
        let seq = old.active_turn_seq;
        if old.last != seq
            || old.last_settled.checked_add(1) != Some(seq)
            || self.receipt(key, id)?.is_none_or(|r| r.sequence != seq)
        {
            return Err(invalid());
        }
        let mut records = Vec::new();
        let pending = self.stage_cancelled_tombstone(old, id, now, &mut records)?;
        let mut head = Box::new(old.clone());
        head.active_turn_id = None;
        head.active_turn_seq = 0;
        head.last_settled = seq;
        let transition = TranscriptLifecycleTransition::DeleteRaw;
        let count = if whole {
            head.states[0] = head.states[0].checked_add(1).ok_or_else(invalid)?;
            let affected = head.bulk_transition(transition, now)?;
            if old.last_settled == 0 {
                head.scrubbed_through = seq;
            }
            if head.pending_delete() > 0 {
                records.push(CompactEspStore::put_json_serialized(
                    NS_TX_RECLAIM,
                    &format!("{}:{}", self.owner_key(), self.head_key(key)),
                    &ReclaimTargetV1 {
                        key: key.clone(),
                        single_turn_seq: None,
                        total_chunks: 0,
                        next_chunk: 0,
                        append_pages: false,
                    },
                )?);
            }
            usize::try_from(affected).map_err(|_| invalid())?
        } else {
            let slot = state_slot((
                TranscriptLifecycleState::RawDeleted,
                TranscriptRedactionState::RawDeleted,
            ))?;
            head.states[slot] = head.states[slot].checked_add(1).ok_or_else(invalid)?;
            head.revoke_generation(transition, Some(id), now)?;
            1
        };
        records.push(CompactEspStore::put_json_serialized(
            NS_APPLIED,
            &self.seq_key(key, seq),
            &AppliedState {
                generation: head.generation,
                active: false,
                raw_available: false,
            },
        )?);
        let mut meta = self.load_or_init_meta_boxed(key, old, now)?;
        if meta.active_turn_id.as_deref() != Some(id) || meta.last_turn_seq != seq {
            return Err(invalid());
        }
        meta.active_turn_id = None;
        meta.last_settled_turn_seq = seq;
        if whole {
            meta.last_execution_observation_turn_id = None;
        }
        meta.revision = meta.revision.checked_add(1).ok_or_else(invalid)?;
        meta.updated_at = meta.updated_at.max(now);
        meta.validate()?;
        records.push(CompactEspStore::put_json_serialized(
            NS_TX_META,
            &self.head_key(key),
            &*meta,
        )?);
        if let Some(swc) =
            self.build_swc_withdrawal_redo(key, transition, (!whole).then_some(id), now)?
        {
            records.push(swc);
        }
        self.retract_compaction(key, (!whole).then_some(seq), &mut records)?;
        self.save_head(old, &mut head, &mut records)?;
        self.config.store.commit_reclamation(records)?;
        Ok((
            count,
            if whole {
                Vec::new()
            } else {
                vec![id.to_owned()]
            },
            head.pending_delete().max(u64::from(pending)),
        ))
    }
}
