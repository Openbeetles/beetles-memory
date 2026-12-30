//! Scoped `ConversationTranscriptStore` adapter delegating cleanly to `TranscriptStore`
//! and `MemoryStorage` snapshots.

use std::ops::ControlFlow;

use bm_core::memory::{
    CanonicalTurnAppendIntent, ConversationCatalogCandidatePage, ConversationCatalogHead,
    ConversationKey, ConversationMeta, ConversationTranscriptStore, DerivedMemoryRef,
    PrivateFactScope, RedactedTranscriptSlice, TranscriptActivityCandidate,
    TranscriptActivityCandidateReport, TranscriptActivityQuery, TranscriptAppendIntent,
    TranscriptAttrEnvelope, TranscriptAttrWriteReport, TranscriptCatalogQuery,
    TranscriptCommitReport, TranscriptConversationAlias, TranscriptLifecycleReport,
    TranscriptLifecycleRequest, TranscriptRepairInspection, TranscriptReplayView,
    TranscriptSearchCandidatePage, TranscriptSearchQuery, TranscriptSessionSlice,
    TranscriptTimelineCandidatePage, TranscriptTimelineQuery, TranscriptTurnCursor,
    TranscriptTurnHeader, TranscriptTurnPage, TranscriptTurnRecord,
};
use bm_core::{Error, Result};

use crate::runtime::recall_store::index::ConversationRecallManifest;
use crate::runtime::transcript_store::keyring_and_pages::{
    conversation_page_for_sequence, load_and_project_turn_record_in_snapshot,
    load_catalog_head_exact_in_snapshot, load_conversation_recall_manifest_in_snapshot,
    load_validated_page_headers_in_snapshot, load_validated_page_records_in_snapshot,
};
use crate::runtime::transcript_store::keys::encode_labeled;
use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::{CONVERSATION_META_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE};
use crate::storage::transcript_index::CatalogWindowQuery;

use super::lifecycle_hooks::SdkTranscriptLifecycleHooks;
use super::{current_unix_secs, ScopedStoragePlatform};

pub(super) fn validate_manifest_subject(
    head: &ConversationRecallManifest,
    mounted_subject_id: &str,
) -> Result<()> {
    if head.mounted_subject_id != mounted_subject_id {
        return Err(Error::config(
            "conversation_recall_manifest",
            "transcript manifest subject differs from requested mounted subject",
        ));
    }
    Ok(())
}

pub(super) fn get_validated_turn_in_snapshot(
    snap: &dyn StorageSnapshot,
    key: &ConversationKey,
    mounted_subject_id: &str,
    turn_id: &str,
) -> Result<Option<TranscriptTurnRecord>> {
    let owner_key = TranscriptTurnHeader::storage_key_for(key, mounted_subject_id, turn_id);
    let Some(value) = snap.get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &owner_key)? else {
        return Ok(None);
    };
    let header: TranscriptTurnHeader = bm_core::compact_runtime::json::from_value(value)
        .map_err(|error| Error::config("conversation_transcript_page", error.to_string()))?;
    if header.turn_phase.is_open() {
        return Ok(None);
    }
    if header.key != *key || header.mounted_subject_id != mounted_subject_id {
        return Err(Error::config(
            "conversation_recall_manifest",
            "transcript owner scope differs from the requested subject root",
        ));
    }
    let (_, head, _) =
        load_conversation_recall_manifest_in_snapshot(snap, key, mounted_subject_id)?;
    let head = head.ok_or_else(|| {
        Error::config(
            "conversation_transcript_head",
            "transcript owner exists without its required head",
        )
    })?;
    validate_manifest_subject(&head, mounted_subject_id)?;
    let page_id = conversation_page_for_sequence(header.turn_seq)?;
    let headers =
        load_validated_page_headers_in_snapshot(snap, key, mounted_subject_id, &head, page_id)?;
    if !headers.iter().any(|candidate| candidate == &header) {
        return Err(Error::config(
            "conversation_transcript_page",
            "transcript owner is not bound by its sequence page",
        ));
    }
    load_and_project_turn_record_in_snapshot(snap, &header).map(Some)
}

pub(super) fn list_validated_turns_in_snapshot(
    snap: &dyn StorageSnapshot,
    key: &ConversationKey,
    mounted_subject_id: &str,
    limit: usize,
) -> Result<Vec<TranscriptTurnRecord>> {
    let (_, head, _) =
        load_conversation_recall_manifest_in_snapshot(snap, key, mounted_subject_id)?;
    let Some(head) = head else {
        return Ok(Vec::new());
    };
    validate_manifest_subject(&head, mounted_subject_id)?;
    let requested = if limit == 0 {
        head.turn_count
    } else {
        u64::try_from(limit)
            .unwrap_or(u64::MAX)
            .min(head.turn_count)
    };
    if requested == 0 {
        return Ok(Vec::new());
    }
    let first_sequence = head
        .last_sequence
        .saturating_sub(requested)
        .saturating_add(1);
    let first_page = conversation_page_for_sequence(first_sequence)?;
    let mut records = Vec::new();
    for page_id in first_page..head.page_count {
        records.extend(load_validated_page_records_in_snapshot(
            snap,
            key,
            mounted_subject_id,
            &head,
            page_id,
        )?);
    }
    records.retain(|record| record.sequence >= first_sequence);
    Ok(records)
}

impl ConversationTranscriptStore for ScopedStoragePlatform {
    fn canonical_conversation_counts(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
    ) -> Result<(usize, usize)> {
        self.storage().with_snapshot(|snap| {
            let head = load_catalog_head_exact_in_snapshot(snap, key, mounted_subject_id)?;
            if head.is_none()
                && load_conversation_recall_manifest_in_snapshot(snap, key, mounted_subject_id)?
                    .1
                    .is_some()
            {
                return Err(Error::config(
                    "conversation_transcript_head",
                    "transcript has no catalog head for the mounted subject",
                ));
            }
            Ok(head.map_or((0, 0), |head| {
                (
                    usize::try_from(head.turn_count).unwrap_or(usize::MAX),
                    usize::try_from(head.message_count).unwrap_or(usize::MAX),
                )
            }))
        })
    }

    fn append_turn_intent(
        &self,
        intent: &TranscriptAppendIntent,
    ) -> Result<TranscriptCommitReport> {
        self.transcript_store()
            .append_transcript_intake_atomic(intent, None, Vec::new(), None)
    }

    fn append_canonical_turn_intent(
        &self,
        intent: &CanonicalTurnAppendIntent,
    ) -> Result<TranscriptCommitReport> {
        self.transcript_store().append_transcript_intake_atomic(
            &intent.transcript,
            Some(intent),
            Vec::new(),
            None,
        )
    }

    fn remember_conversation_alias(&self, alias: &TranscriptConversationAlias) -> Result<()> {
        let key = ConversationKey::new(
            &alias.memory_space_id,
            &alias.channel_id,
            &alias.conversation_id,
        )?;
        self.transcript_store().remember_conversation_alias(
            &key,
            &alias.mounted_subject_id,
            &alias.chat_id,
            alias.updated_at,
        )
    }

    fn resolve_conversation_alias(
        &self,
        memory_space_id: &str,
        mounted_subject_id: &str,
        channel_id: &str,
        chat_id: &str,
    ) -> Result<Option<String>> {
        let prefix = format!(
            "{}__{}__{}__",
            encode_labeled("subject", mounted_subject_id),
            encode_labeled("ms", memory_space_id),
            encode_labeled("ch", channel_id),
        );
        self.storage().with_snapshot(|snap| {
            let mut best: Option<(u64, String)> = None;
            for (_, raw) in snap.list_json_prefix(CONVERSATION_META_NAMESPACE, &prefix)? {
                let meta: ConversationMeta = bm_core::compact_runtime::json::from_value(raw)
                    .map_err(|e| Error::config(CONVERSATION_META_NAMESPACE, e.to_string()))?;
                if meta.key.memory_space_id == memory_space_id
                    && meta.mounted_subject_id == mounted_subject_id
                    && meta.key.channel_id == channel_id
                    && meta.external_thread_id.as_deref() == Some(chat_id)
                {
                    let replace = match &best {
                        None => true,
                        Some((ts, conv_id)) => {
                            meta.updated_at > *ts
                                || (meta.updated_at == *ts && meta.key.conversation_id > *conv_id)
                        }
                    };
                    if replace {
                        best = Some((meta.updated_at, meta.key.conversation_id));
                    }
                }
            }
            Ok(best.map(|(_, conv_id)| conv_id))
        })
    }

    fn get_turn(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        turn_id: &str,
    ) -> Result<Option<TranscriptTurnRecord>> {
        self.storage().with_snapshot(|snap| {
            get_validated_turn_in_snapshot(snap, key, mounted_subject_id, turn_id)
        })
    }

    fn list_turns(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        limit: usize,
    ) -> Result<Vec<TranscriptTurnRecord>> {
        self.storage().with_snapshot(|snap| {
            list_validated_turns_in_snapshot(snap, key, mounted_subject_id, limit)
        })
    }

    fn recent_session_slice(
        &self,
        key: &ConversationKey,
        scope: &PrivateFactScope,
        view: TranscriptReplayView,
        limit: usize,
    ) -> Result<TranscriptSessionSlice> {
        self.transcript_store()
            .recent_session_slice(key, scope, view, limit)
    }

    fn list_conversation_catalog(
        &self,
        mounted_subject_id: &str,
        query: &TranscriptCatalogQuery,
    ) -> Result<ConversationCatalogCandidatePage> {
        self.transcript_store()
            .catalog_page(mounted_subject_id, query)
    }

    fn conversation_keys_by_id(
        &self,
        scope: &PrivateFactScope,
        query: &TranscriptCatalogQuery,
        id: &str,
    ) -> Result<Vec<ConversationKey>> {
        let q = CatalogWindowQuery {
            space: &query.memory_space_id,
            subject: &scope.mounted().subject_id,
            channel: None,
            conversation: Some(id),
            view: query.view,
            include_archived: true,
            after: None,
            limit: 2,
        };
        self.storage().with_snapshot(|snap| {
            Ok(snap
                .query_catalog_window(&q)?
                .into_iter()
                .map(|(_, head)| head)
                .filter(|head| head.exclusively_owned_by(scope))
                .map(|head| head.key)
                .collect())
        })
    }

    fn query_transcript_timeline(
        &self,
        mounted_subject_id: &str,
        query: &TranscriptTimelineQuery,
    ) -> Result<TranscriptTimelineCandidatePage> {
        self.transcript_store()
            .timeline_page(mounted_subject_id, query)
    }

    fn search_transcript(
        &self,
        mounted_subject_id: &str,
        query: &TranscriptSearchQuery,
    ) -> Result<TranscriptSearchCandidatePage> {
        self.transcript_store()
            .indexed_search(mounted_subject_id, query)
    }

    fn query_transcript_activity(
        &self,
        mounted_subject_id: &str,
        query: &TranscriptActivityQuery,
    ) -> Result<TranscriptActivityCandidateReport> {
        self.transcript_store()
            .activity_candidates(query, mounted_subject_id)
    }

    fn first_catalog_source(
        &self,
        scope: &PrivateFactScope,
        query: &TranscriptActivityQuery,
        view: TranscriptReplayView,
    ) -> Result<(ConversationCatalogHead, bool, Option<TranscriptTurnRecord>)> {
        let subject = scope.mounted().subject_id.as_str();
        let mut matched = false;
        let mut first = None;
        let (head, _) = self.transcript_store().visit_activity_rows(
            query,
            subject,
            &mut |index, candidate| {
                if !scope.permits_turn(&candidate.record) {
                    return Ok(ControlFlow::Continue(()));
                }
                let visible = candidate
                    .record
                    .visible_session_messages(view)
                    .any(|m| m.message_id == candidate.message_id);
                matched |= visible;
                if visible
                    && candidate
                        .record
                        .catalog_preview_message(view, false, query.ranges.get(index).copied())
                        .is_some()
                {
                    first = Some(candidate.record);
                    Ok(ControlFlow::Break(()))
                } else {
                    Ok(ControlFlow::Continue(()))
                }
            },
        )?;
        let current = self
            .storage()
            .with_snapshot(|snap| load_catalog_head_exact_in_snapshot(snap, &query.key, subject))?;
        if current.as_ref() != Some(&head) {
            return Err(Error::conflict(
                "query.transcript.catalog",
                "conversation changed during directory read",
            ));
        }
        Ok((head, matched, first))
    }

    fn visit_transcript_activity(
        &self,
        subject: &str,
        query: &TranscriptActivityQuery,
        visit: &mut dyn FnMut(usize, TranscriptActivityCandidate) -> Result<()>,
    ) -> Result<(ConversationCatalogHead, bool)> {
        self.transcript_store()
            .visit_activity_rows(query, subject, &mut |index, candidate| {
                visit(index, candidate).map(ControlFlow::Continue)
            })
    }

    fn turn_count(&self, key: &ConversationKey, mounted_subject_id: &str) -> Result<usize> {
        self.storage().with_snapshot(|snap| {
            let (_, head, _) =
                load_conversation_recall_manifest_in_snapshot(snap, key, mounted_subject_id)?;
            let Some(head) = head else {
                return Ok(0);
            };
            validate_manifest_subject(&head, mounted_subject_id)?;
            usize::try_from(head.turn_count).map_err(|_| {
                Error::config(
                    "conversation_transcript_head",
                    "turn count does not fit the platform",
                )
            })
        })
    }

    fn redacted_replay_page(
        &self,
        key: &ConversationKey,
        scope: &PrivateFactScope,
        cursor: Option<&str>,
        limit: usize,
        view: TranscriptReplayView,
        governance_context_digest: &str,
    ) -> Result<(RedactedTranscriptSlice, Option<String>, bool)> {
        self.transcript_store().disclosed_replay_page(
            key,
            scope,
            cursor,
            limit,
            view,
            governance_context_digest,
        )
    }

    fn list_turns_page(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<TranscriptTurnPage> {
        let decoded_cursor = cursor
            .map(str::trim)
            .filter(|cursor| !cursor.is_empty())
            .map(|encoded| TranscriptTurnCursor::decode_for_scope(encoded, key, mounted_subject_id))
            .transpose()?;
        self.storage().with_snapshot(|snap| {
            let (_, head, _) =
                load_conversation_recall_manifest_in_snapshot(snap, key, mounted_subject_id)?;
            let Some(head) = head else {
                if decoded_cursor.is_some() {
                    return Err(Error::config(
                        "conversation_transcript_page",
                        "cursor_not_found",
                    ));
                }
                return Ok(TranscriptTurnPage {
                    key: key.clone(),
                    turns: Vec::new(),
                    next_cursor: None,
                    has_more: false,
                });
            };
            validate_manifest_subject(&head, mounted_subject_id)?;
            let start_sequence = match decoded_cursor {
                Some(cursor) => {
                    let turn = get_validated_turn_in_snapshot(
                        snap,
                        key,
                        mounted_subject_id,
                        &cursor.turn_id,
                    )?
                    .ok_or_else(|| {
                        Error::config("conversation_transcript_page", "cursor_not_found")
                    })?;
                    if turn.sequence != cursor.sequence {
                        return Err(Error::config(
                            "conversation_transcript_page",
                            "cursor_sequence_mismatch",
                        ));
                    }
                    cursor.sequence.saturating_add(1)
                }
                None => 1,
            };
            if start_sequence > head.last_sequence {
                return Ok(TranscriptTurnPage {
                    key: key.clone(),
                    turns: Vec::new(),
                    next_cursor: None,
                    has_more: false,
                });
            }
            let page_limit = limit.max(1);
            let first_page = conversation_page_for_sequence(start_sequence)?;
            let mut turns = Vec::with_capacity(page_limit.saturating_add(1));
            for page_id in first_page..head.page_count {
                for turn in load_validated_page_records_in_snapshot(
                    snap,
                    key,
                    mounted_subject_id,
                    &head,
                    page_id,
                )? {
                    if turn.sequence >= start_sequence {
                        turns.push(turn);
                    }
                    if turns.len() > page_limit {
                        break;
                    }
                }
                if turns.len() > page_limit {
                    break;
                }
            }
            let has_more = turns.len() > page_limit;
            if has_more {
                turns.truncate(page_limit);
            }
            let next_cursor = if has_more {
                turns
                    .last()
                    .map(TranscriptTurnCursor::for_record)
                    .map(|cursor| cursor.encode())
                    .transpose()?
            } else {
                None
            };
            Ok(TranscriptTurnPage {
                key: key.clone(),
                turns,
                next_cursor,
                has_more,
            })
        })
    }

    fn upsert_transcript_attrs(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        attrs: &[TranscriptAttrEnvelope],
    ) -> Result<TranscriptAttrWriteReport> {
        self.transcript_store()
            .upsert_transcript_attrs(key, mounted_subject_id, attrs)
    }

    fn list_transcript_attrs(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        turn_id: Option<&str>,
    ) -> Result<Vec<TranscriptAttrEnvelope>> {
        super::transcript_aux_read::list_transcript_attrs_in_storage(
            self.storage(),
            key,
            mounted_subject_id,
            turn_id,
        )
    }

    fn inspect_repair_records(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
    ) -> Result<TranscriptRepairInspection> {
        super::transcript_aux_read::inspect_repair_records_in_storage(
            self.storage(),
            key,
            mounted_subject_id,
        )
    }

    fn append_derived_memory_ref(
        &self,
        key: &ConversationKey,
        derived: &DerivedMemoryRef,
    ) -> Result<()> {
        self.transcript_store()
            .append_derived_memory_ref(key, derived)
    }

    fn list_derived_memory_refs(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        turn_id: Option<&str>,
    ) -> Result<Vec<DerivedMemoryRef>> {
        super::transcript_aux_read::list_derived_memory_refs_in_storage(
            self.storage(),
            key,
            mounted_subject_id,
            turn_id,
        )
    }

    fn apply_lifecycle_request(
        &self,
        mounted_subject_id: &str,
        request: &TranscriptLifecycleRequest,
    ) -> Result<TranscriptLifecycleReport> {
        let runtime_budget = self.storage().runtime_budget(current_unix_secs());
        let hooks = SdkTranscriptLifecycleHooks::new(
            self.storage().clone(),
            self.event_scope().clone(),
            runtime_budget.clone(),
        );
        let (report, _, _, batch_rep) = self.transcript_store().apply_scoped_transcript_lifecycle(
            mounted_subject_id,
            request,
            &runtime_budget.transcript_governance_budget,
            None,
            &hooks,
        )?;
        if batch_rep
            .as_ref()
            .is_some_and(|batch| batch.learning_work_enqueued)
        {
            self.notify_learning_wake_for_conversation(&request.key, mounted_subject_id);
        }
        Ok(report)
    }
}

impl ScopedStoragePlatform {
    pub(crate) fn notify_learning_wake_for_conversation(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
    ) {
        self.learning_wake_registry.notify(|| {
            let root = match self.subject_authority() {
                Some(arc) => (**arc).clone(),
                None => self
                    .subject_authority_store()
                    .read_root(&key.memory_space_id)?
                    .ok_or_else(|| {
                        Error::config("learning_wake", "missing subject authority root")
                    })?,
            };
            let registry_digest = format!("sha256:{}", root.read_stamp().authority_digest);
            let meta_key =
                bm_core::memory::ConversationMeta::storage_key_for(key, mounted_subject_id);
            let chat_id = self
                .storage()
                .get_json(
                    crate::storage::schema::CONVERSATION_META_NAMESPACE,
                    &meta_key,
                )
                .ok()
                .flatten()
                .and_then(|raw| {
                    bm_core::compact_runtime::json::from_value::<bm_core::memory::ConversationMeta>(
                        raw,
                    )
                    .ok()
                })
                .filter(|meta| meta.mounted_subject_id == mounted_subject_id && &meta.key == key)
                .and_then(|meta| meta.external_thread_id)
                .filter(|ext| !ext.trim().is_empty())
                .unwrap_or_else(|| key.conversation_id.clone());
            Ok(crate::MemoryLearningAttachmentIdentity::new(
                self.learning_store_authority_digest(),
                registry_digest,
                key.memory_space_id.clone(),
                mounted_subject_id.to_string(),
                key.channel_id.clone(),
                chat_id,
            ))
        });
    }
}
