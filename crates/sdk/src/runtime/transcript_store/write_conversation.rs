//! Conversation metadata, gateway mapping, alias, attribute, and derived-ref writes.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{
    ConversationKey, ConversationLifecycleState, ConversationMeta, CreateConversationIntent,
    DerivedMemoryRef, MemoryMutationEffect, MemoryMutationOperationIdentity, MemoryMutationReceipt,
    PrivateFactScope, TranscriptAttrEnvelope, TranscriptAttrWriteRejection,
    TranscriptAttrWriteReport, TranscriptRedactionState, TranscriptTurnHeader,
    UpdateConversationMetaIntent,
};
use bm_core::{Error, Result};

use crate::runtime::recall_store::index::{
    next_entry_revision, replace_recall_index_address, RecallIndexAddress, RecallIndexAddressKind,
};
use crate::storage::schema::{
    CONVERSATION_META_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    GATEWAY_RESPONSE_TURN_MAP_NAMESPACE,
};
use crate::storage::types::{Mutation, Precondition, WriteBatch};

use super::keyring_and_pages::{
    load_and_project_turn_record_in_snapshot, load_conversation_aux_in_snapshot,
    load_conversation_recall_manifest_in_snapshot, plan_conversation_aux,
};
use super::keys::{
    exact_derived_owner_subject, transcript_attr_storage_key, transcript_derived_ref_storage_key,
    validate_derived_ref_matches_key, GatewayResponseTurnMapRecord,
};
use super::settlement::append_planned_index_updates;
use super::write_turn::{
    build_idempotency_spec, check_durable_receipt_in_snapshot, check_metadata_access_in_snapshot,
    DurableOp,
};
use super::{
    decode_json_value, to_json_value, TranscriptDurableExecution, TranscriptStore, OPS_STAGE,
};

impl TranscriptStore {
    pub(crate) fn create_conversation(
        &self,
        subject_id: &str,
        intent: &CreateConversationIntent,
        caller: Option<&PrivateFactScope>,
    ) -> Result<ConversationMeta> {
        let (meta, _, _) = self.create_conversation_inner(subject_id, intent, caller, None)?;
        Ok(meta.expect("non-replayed create_conversation"))
    }

    pub(crate) fn create_conversation_durable(
        &self,
        subject_id: &str,
        intent: &CreateConversationIntent,
        caller: &PrivateFactScope,
        identity: &MemoryMutationOperationIdentity,
        intent_digest: &str,
    ) -> Result<TranscriptDurableExecution<ConversationMeta>> {
        let (report, receipt, replayed) = self.create_conversation_inner(
            subject_id,
            intent,
            Some(caller),
            Some(DurableOp {
                identity,
                intent_digest,
            }),
        )?;
        Ok(TranscriptDurableExecution {
            report,
            receipt: receipt.expect("durable receipt"),
            replayed,
        })
    }

    fn create_conversation_inner(
        &self,
        subject_id: &str,
        intent: &CreateConversationIntent,
        caller: Option<&PrivateFactScope>,
        durable: Option<DurableOp<'_>>,
    ) -> Result<(
        Option<ConversationMeta>,
        Option<MemoryMutationReceipt>,
        bool,
    )> {
        intent.validate()?;
        let _guard = self.lock_write()?;
        let meta_key = ConversationMeta::storage_key_for(&intent.key, subject_id);
        let now_secs = intent.now_secs.max(1);
        enum Plan {
            Replayed(MemoryMutationReceipt),
            ExistingNoop(ConversationMeta),
            Create(ConversationMeta, WriteBatch, Option<MemoryMutationReceipt>),
        }
        let plan = self.storage().with_snapshot(|snap| {
            if let Some(op) = &durable {
                if let Some(receipt) = check_durable_receipt_in_snapshot(snap, op)? {
                    return Ok(Plan::Replayed(receipt));
                }
            }
            if let Some(raw) = snap.get_json(CONVERSATION_META_NAMESPACE, &meta_key)? {
                let existing: ConversationMeta = decode_json_value(raw)?;
                check_metadata_access_in_snapshot(snap, &existing, caller)?;
                if existing.title == intent.title
                    && existing.external_thread_id == intent.external_thread_id
                {
                    return Ok(Plan::ExistingNoop(existing));
                }
                return Err(Error::conflict(
                    OPS_STAGE,
                    "conversation_meta_already_exists",
                ));
            }
            let meta = ConversationMeta {
                source_scope: caller.cloned().map(Box::new),
                key: intent.key.clone(),
                mounted_subject_id: subject_id.to_string(),
                title: intent.title.clone(),
                external_thread_id: intent.external_thread_id.clone(),
                lifecycle: ConversationLifecycleState::Active,
                active_turn_id: None,
                last_execution_observation_turn_id: None,
                last_turn_seq: 0,
                last_settled_turn_seq: 0,
                last_item_seq: 0,
                revision: 1,
                created_at: now_secs,
                updated_at: now_secs,
            };
            meta.validate()?;
            let tx_seed = format!("v32-create-conv:{meta_key}");
            let mut batch = WriteBatch::new(tx_seed.clone())
                .with_precondition(Precondition::JsonAbsent {
                    namespace: CONVERSATION_META_NAMESPACE.to_string(),
                    key: meta_key.clone(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: CONVERSATION_META_NAMESPACE.to_string(),
                    key: meta_key.clone(),
                    value: to_json_value(&meta)?,
                });
            let mut staged_receipt = None;
            if let Some(op) = &durable {
                let spec = build_idempotency_spec(
                    op,
                    &tx_seed,
                    MemoryMutationEffect::Changed,
                    1,
                    now_secs,
                )?;
                staged_receipt = Some(spec.receipt.clone());
                batch = batch.with_idempotency(spec);
            }
            super::append_transcript_write_events(
                snap,
                &intent.key,
                subject_id,
                "transcript.create_conversation",
                now_secs,
                &mut batch,
            )?;
            Ok(Plan::Create(meta, batch, staged_receipt))
        })?;
        match plan {
            Plan::Replayed(receipt) => Ok((None, Some(receipt), true)),
            Plan::ExistingNoop(existing) => {
                let receipt = match &durable {
                    Some(op) => Some(self.commit_noop_durable_receipt(
                        op,
                        &format!("v32-create-conv-noop:{meta_key}"),
                        now_secs,
                    )?),
                    None => None,
                };
                Ok((Some(existing), receipt, false))
            }
            Plan::Create(meta, batch, staged_receipt) => {
                let committed = self.storage().commit(batch)?;
                let receipt = committed.replayed_receipt.or(staged_receipt);
                Ok((Some(meta), receipt, false))
            }
        }
    }

    pub(crate) fn update_conversation_meta(
        &self,
        subject_id: &str,
        intent: &UpdateConversationMetaIntent,
        caller: Option<&PrivateFactScope>,
    ) -> Result<ConversationMeta> {
        let (meta, _, _) = self.update_conversation_meta_inner(subject_id, intent, caller, None)?;
        Ok(meta.expect("non-replayed update_conversation_meta"))
    }

    pub(crate) fn update_conversation_meta_durable(
        &self,
        subject_id: &str,
        intent: &UpdateConversationMetaIntent,
        caller: &PrivateFactScope,
        identity: &MemoryMutationOperationIdentity,
        intent_digest: &str,
    ) -> Result<TranscriptDurableExecution<ConversationMeta>> {
        let (report, receipt, replayed) = self.update_conversation_meta_inner(
            subject_id,
            intent,
            Some(caller),
            Some(DurableOp {
                identity,
                intent_digest,
            }),
        )?;
        Ok(TranscriptDurableExecution {
            report,
            receipt: receipt.expect("durable receipt"),
            replayed,
        })
    }

    fn update_conversation_meta_inner(
        &self,
        subject_id: &str,
        intent: &UpdateConversationMetaIntent,
        caller: Option<&PrivateFactScope>,
        durable: Option<DurableOp<'_>>,
    ) -> Result<(
        Option<ConversationMeta>,
        Option<MemoryMutationReceipt>,
        bool,
    )> {
        intent.validate()?;
        let _guard = self.lock_write()?;
        let meta_key = ConversationMeta::storage_key_for(&intent.key, subject_id);
        let now_secs = intent.now_secs.max(1);
        let plan = self.storage().with_snapshot(|snap| {
            if let Some(op) = &durable {
                if let Some(receipt) = check_durable_receipt_in_snapshot(snap, op)? {
                    return Ok((None, None, Some(receipt), true));
                }
            }
            let raw_before = snap
                .get_json(CONVERSATION_META_NAMESPACE, &meta_key)?
                .ok_or_else(|| Error::config_code(OPS_STAGE, "conversation_meta_not_found"))?;
            let mut meta: ConversationMeta = decode_json_value(raw_before.clone())?;
            check_metadata_access_in_snapshot(snap, &meta, caller)?;
            if let Some(title) = &intent.title {
                meta.title = title.clone();
            }
            if let Some(lifecycle) = intent.lifecycle {
                meta.lifecycle = lifecycle;
            }
            if let Some(thread_id) = &intent.external_thread_id {
                meta.external_thread_id = thread_id.clone();
            }
            meta.revision = meta.revision.saturating_add(1);
            meta.updated_at = meta.updated_at.max(now_secs);
            meta.validate()?;
            let tx_seed = format!("v32-update-conv:{meta_key}:{}", meta.revision);
            let mut batch = WriteBatch::new(tx_seed.clone())
                .with_precondition(Precondition::JsonExact {
                    namespace: CONVERSATION_META_NAMESPACE.to_string(),
                    key: meta_key.clone(),
                    expected: raw_before,
                })
                .with_mutation(Mutation::PutJson {
                    namespace: CONVERSATION_META_NAMESPACE.to_string(),
                    key: meta_key.clone(),
                    value: to_json_value(&meta)?,
                });
            let mut staged_receipt = None;
            if let Some(op) = &durable {
                let spec = build_idempotency_spec(
                    op,
                    &tx_seed,
                    MemoryMutationEffect::Changed,
                    1,
                    now_secs,
                )?;
                staged_receipt = Some(spec.receipt.clone());
                batch = batch.with_idempotency(spec);
            }
            super::append_transcript_write_events(
                snap,
                &intent.key,
                subject_id,
                "transcript.update_conversation",
                now_secs,
                &mut batch,
            )?;
            Ok((Some(meta), Some(batch), staged_receipt, false))
        })?;
        if plan.3 {
            return Ok((None, plan.2, true));
        }
        let committed = self.storage().commit(plan.1.expect("batch"))?;
        Ok((plan.0, committed.replayed_receipt.or(plan.2), false))
    }

    pub(crate) fn bind_gateway_response_turn(
        &self,
        scope: &PrivateFactScope,
        response_id: &str,
        key: &ConversationKey,
        turn_id: &str,
        now_secs: u64,
    ) -> Result<()> {
        let _guard = self.lock_write()?;
        let subject_id = &scope.mounted().subject_id;
        let turn_key = TranscriptTurnHeader::storage_key_for(key, subject_id, turn_id);
        let plan = self.storage().with_snapshot(|snap| {
            let raw = snap
                .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
                .ok_or_else(|| Error::not_found(OPS_STAGE, "turn not found"))?;
            let header: TranscriptTurnHeader = decode_json_value(raw.clone())?;
            if header.storage_key() != turn_key
                || !scope.permits_turn_header(&header)
                || header.redaction_state != TranscriptRedactionState::RawAvailable
            {
                return Err(Error::not_found(OPS_STAGE, "turn not found"));
            }
            let record = GatewayResponseTurnMapRecord {
                response_id: response_id.to_string(),
                key: key.clone(),
                mounted_subject_id: subject_id.to_string(),
                turn_id: turn_id.to_string(),
                created_at: now_secs.max(1),
            };
            record.validate()?;
            let storage_key = record.storage_key();
            if let Some(prev) = snap.get_json(GATEWAY_RESPONSE_TURN_MAP_NAMESPACE, &storage_key)? {
                let prev: GatewayResponseTurnMapRecord = decode_json_value(prev)?;
                if prev.key == record.key
                    && prev.turn_id == record.turn_id
                    && prev.storage_key() == storage_key
                {
                    return Ok(None);
                }
                return Err(Error::conflict(OPS_STAGE, "response_id_already_bound"));
            }
            let mut batch = WriteBatch::new(format!("v32-gateway-resp-map:{storage_key}"))
                .with_precondition(Precondition::JsonExact {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    key: turn_key,
                    expected: raw,
                })
                .with_precondition(Precondition::JsonAbsent {
                    namespace: GATEWAY_RESPONSE_TURN_MAP_NAMESPACE.to_string(),
                    key: storage_key.clone(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: GATEWAY_RESPONSE_TURN_MAP_NAMESPACE.to_string(),
                    key: storage_key,
                    value: to_json_value(&record)?,
                });
            super::append_transcript_write_events(
                snap,
                key,
                subject_id,
                "transcript.bind_gateway_response",
                now_secs.max(1),
                &mut batch,
            )?;
            Ok(Some(batch))
        })?;
        if let Some(batch) = plan {
            self.storage().commit(batch)?;
        }
        Ok(())
    }

    pub(crate) fn remember_conversation_alias(
        &self,
        key: &ConversationKey,
        subject_id: &str,
        external_thread_id: &str,
        now_secs: u64,
    ) -> Result<()> {
        let _guard = self.lock_write()?;
        let meta_key = ConversationMeta::storage_key_for(key, subject_id);
        let ts = now_secs.max(1);
        let plan = self.storage().with_snapshot(|snap| {
            let raw_before = snap.get_json(CONVERSATION_META_NAMESPACE, &meta_key)?;
            let next = match raw_before.as_ref() {
                Some(val) => {
                    let mut meta: ConversationMeta = decode_json_value(val.clone())?;
                    if meta.external_thread_id.as_deref() == Some(external_thread_id) {
                        return Ok(None);
                    }
                    meta.external_thread_id = Some(external_thread_id.to_string());
                    meta.revision = meta.revision.saturating_add(1);
                    meta.updated_at = meta.updated_at.max(ts);
                    meta
                }
                None => ConversationMeta {
                    source_scope: None,
                    key: key.clone(),
                    mounted_subject_id: subject_id.to_string(),
                    title: None,
                    external_thread_id: Some(external_thread_id.to_string()),
                    lifecycle: ConversationLifecycleState::Active,
                    active_turn_id: None,
                    last_execution_observation_turn_id: None,
                    last_turn_seq: 0,
                    last_settled_turn_seq: 0,
                    last_item_seq: 0,
                    revision: 1,
                    created_at: ts,
                    updated_at: ts,
                },
            };
            next.validate()?;
            let mut batch = WriteBatch::new(format!("v32-alias:{meta_key}"))
                .with_precondition(match raw_before {
                    Some(expected) => Precondition::JsonExact {
                        namespace: CONVERSATION_META_NAMESPACE.to_string(),
                        key: meta_key.clone(),
                        expected,
                    },
                    None => Precondition::JsonAbsent {
                        namespace: CONVERSATION_META_NAMESPACE.to_string(),
                        key: meta_key.clone(),
                    },
                })
                .with_mutation(Mutation::PutJson {
                    namespace: CONVERSATION_META_NAMESPACE.to_string(),
                    key: meta_key,
                    value: to_json_value(&next)?,
                });
            super::append_transcript_write_events(
                snap,
                key,
                subject_id,
                "transcript.remember_alias",
                ts,
                &mut batch,
            )?;
            Ok(Some(batch))
        })?;
        if let Some(batch) = plan {
            self.storage().commit(batch)?;
        }
        Ok(())
    }

    pub(crate) fn upsert_transcript_attrs(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        attrs: &[TranscriptAttrEnvelope],
    ) -> Result<TranscriptAttrWriteReport> {
        let _guard = self.lock_write()?;
        let (batch_opt, report) = self.storage().with_snapshot(|snap| {
            let (_, head, _) =
                load_conversation_recall_manifest_in_snapshot(snap, key, mounted_subject_id)?;
            if head.is_none() {
                return Err(Error::config(
                    "conversation_recall_manifest",
                    "conversation head is missing for transcript attr upsert",
                ));
            }
            let mut accepted = Vec::new();
            let mut rejected = Vec::new();
            let mut mutations = Vec::new();
            let mut preconditions = Vec::new();
            let mut seen_keys = BTreeSet::new();
            let mut aux_updates: BTreeMap<String, Vec<RecallIndexAddress>> = BTreeMap::new();
            for attr in attrs {
                if let Err(err) = attr.validate() {
                    rejected.push(TranscriptAttrWriteRejection {
                        attr_id: attr.attr_id.clone(),
                        attr_key: attr.key.clone(),
                        reason: err.to_string(),
                    });
                    continue;
                }
                if &attr.target.key != key {
                    rejected.push(TranscriptAttrWriteRejection {
                        attr_id: attr.attr_id.clone(),
                        attr_key: attr.key.clone(),
                        reason: "attr target key differs from conversation".to_string(),
                    });
                    continue;
                }
                let turn_key = TranscriptTurnHeader::storage_key_for(
                    key,
                    mounted_subject_id,
                    &attr.target.turn_id,
                );
                let Some(raw_header) =
                    snap.get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
                else {
                    rejected.push(TranscriptAttrWriteRejection {
                        attr_id: attr.attr_id.clone(),
                        attr_key: attr.key.clone(),
                        reason: "target turn not found".to_string(),
                    });
                    continue;
                };
                let header: TranscriptTurnHeader = decode_json_value(raw_header)?;
                if header.turn_phase.is_open() {
                    rejected.push(TranscriptAttrWriteRejection {
                        attr_id: attr.attr_id.clone(),
                        attr_key: attr.key.clone(),
                        reason: "cannot attach attr to open turn".to_string(),
                    });
                    continue;
                }
                let record = load_and_project_turn_record_in_snapshot(snap, &header)?;
                if let Err(err) = attr.validate_for_record(&record) {
                    rejected.push(TranscriptAttrWriteRejection {
                        attr_id: attr.attr_id.clone(),
                        attr_key: attr.key.clone(),
                        reason: err.to_string(),
                    });
                    continue;
                }
                let owner_key = transcript_attr_storage_key(key, mounted_subject_id, attr);
                if !seen_keys.insert(owner_key.clone()) {
                    rejected.push(TranscriptAttrWriteRejection {
                        attr_id: attr.attr_id.clone(),
                        attr_key: attr.key.clone(),
                        reason: "duplicate attr key in batch".to_string(),
                    });
                    continue;
                }
                let attr_val = to_json_value(attr)?;
                let addr = RecallIndexAddress::json(
                    "conversation_transcript_attr",
                    &owner_key,
                    1,
                    attr.updated_at,
                    &attr_val,
                )?;
                mutations.push(Mutation::PutJson {
                    namespace: "conversation_transcript_attr".to_string(),
                    key: owner_key,
                    value: attr_val,
                });
                aux_updates
                    .entry(attr.target.turn_id.clone())
                    .or_default()
                    .push(addr);
                accepted.push(attr.clone());
            }
            for (turn_id, addrs) in aux_updates {
                let (_, aux, aux_before) =
                    load_conversation_aux_in_snapshot(snap, key, mounted_subject_id, &turn_id)?;
                let mut entries = aux.as_ref().map(|a| a.entries.clone()).unwrap_or_default();
                for mut addr in addrs {
                    addr.revision =
                        next_entry_revision(&entries, addr.kind, &addr.namespace, &addr.key);
                    entries = replace_recall_index_address(&entries, addr);
                }
                let plan = plan_conversation_aux(
                    key,
                    mounted_subject_id,
                    &turn_id,
                    aux.as_ref(),
                    aux_before,
                    entries,
                )?;
                append_planned_index_updates(&mut preconditions, &mut mutations, vec![plan])?;
            }
            let batch_opt = if mutations.is_empty() {
                None
            } else {
                let mut b = WriteBatch::new(format!("v32-attrs:{}", key.conversation_id));
                b.preconditions = preconditions;
                b.mutations = mutations;
                crate::runtime::recall_store::evidence_and_bindings::append_recall_owner_scope_binding_closure(
                    snap,
                    &key.memory_space_id,
                    mounted_subject_id,
                    &mut b,
                )?;
                let now_secs = accepted
                    .iter()
                    .map(|a| a.updated_at)
                    .max()
                    .unwrap_or_else(super::current_unix_secs);
                super::append_transcript_write_events(
                    snap,
                    key,
                    mounted_subject_id,
                    "transcript.record_attrs",
                    now_secs,
                    &mut b,
                )?;
                Some(b)
            };
            Ok((
                batch_opt,
                TranscriptAttrWriteReport {
                    key: key.clone(),
                    accepted_attrs: accepted,
                    rejected_attrs: rejected,
                },
            ))
        })?;
        if let Some(batch) = batch_opt {
            self.storage().commit(batch)?;
        }
        Ok(report)
    }

    pub(crate) fn append_derived_memory_ref(
        &self,
        key: &ConversationKey,
        derived: &DerivedMemoryRef,
    ) -> Result<()> {
        validate_derived_ref_matches_key(key, derived)?;
        let subject_id = exact_derived_owner_subject(derived)?.to_string();
        let _guard = self.lock_write()?;
        let batch = self.storage().with_snapshot(|snap| {
            let owner_key = transcript_derived_ref_storage_key(key, &subject_id, derived)?;
            let derived_val = to_json_value(derived)?;
            let (_, aux, aux_before) =
                load_conversation_aux_in_snapshot(snap, key, &subject_id, &derived.source.turn_id)?;
            let entries = aux.as_ref().map(|a| a.entries.clone()).unwrap_or_default();
            let rev = next_entry_revision(
                &entries,
                RecallIndexAddressKind::Json,
                "conversation_transcript_derived_ref",
                &owner_key,
            );
            let addr = RecallIndexAddress::json(
                "conversation_transcript_derived_ref",
                &owner_key,
                rev,
                derived.created_at,
                &derived_val,
            )?;
            let next_entries = replace_recall_index_address(&entries, addr);
            let plan = plan_conversation_aux(
                key,
                &subject_id,
                &derived.source.turn_id,
                aux.as_ref(),
                aux_before,
                next_entries,
            )?;
            let mut preconditions = Vec::new();
            let mut mutations = vec![Mutation::PutJson {
                namespace: "conversation_transcript_derived_ref".to_string(),
                key: owner_key.clone(),
                value: derived_val,
            }];
            append_planned_index_updates(&mut preconditions, &mut mutations, vec![plan])?;
            let mut batch = WriteBatch::new(format!("v32-derived-ref:{owner_key}"));
            batch.preconditions = preconditions;
            batch.mutations = mutations;
            crate::runtime::recall_store::evidence_and_bindings::append_recall_owner_scope_binding_closure(
                snap,
                &key.memory_space_id,
                &subject_id,
                &mut batch,
            )?;
            super::append_transcript_write_events(
                snap,
                key,
                &subject_id,
                "transcript.append_derived_ref",
                derived.created_at.max(1),
                &mut batch,
            )?;
            Ok(batch)
        })?;
        self.storage().commit(batch)?;
        Ok(())
    }
}
