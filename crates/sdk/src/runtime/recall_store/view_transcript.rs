//! `ConversationTranscriptStore` read-only trait implementation on `RecallReadView`.

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    project_settled_turn_record, CanonicalTurnAppendIntent, ConversationCatalogCandidatePage,
    ConversationCatalogHead, ConversationKey, ConversationMeta, ConversationTranscriptStore,
    DerivedMemoryRef, PrivateFactScope, RedactedTranscriptSlice, TranscriptActivityCandidateReport,
    TranscriptActivityQuery, TranscriptAppendIntent, TranscriptAttrEnvelope,
    TranscriptAttrWriteReport, TranscriptCatalogLifecycle, TranscriptCatalogQuery,
    TranscriptCommitReport, TranscriptConversationAlias, TranscriptItemRecord,
    TranscriptLifecycleReport, TranscriptLifecycleRequest, TranscriptReplayView,
    TranscriptSearchCandidatePage, TranscriptSearchQuery, TranscriptSessionSlice,
    TranscriptTimelineCandidatePage, TranscriptTimelineQuery, TranscriptTurnHeader,
    TranscriptTurnPage, TranscriptTurnRecord,
};
use bm_core::{Error, Result};

use crate::runtime::transcript_store::message_index::recent_session_slice;
use crate::storage::schema::{
    CONVERSATION_META_NAMESPACE, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
};
use crate::storage::transcript_index::catalog_head_key;

use super::index::{
    ConversationRecallManifest, ConversationTranscriptPageIndex, TypedRecallIndex,
    CONVERSATION_TRANSCRIPT_PAGE_SIZE,
};
use super::view::RecallReadView;

impl RecallReadView {
    fn project_turn_from_header(
        &self,
        header: &TranscriptTurnHeader,
    ) -> Result<TranscriptTurnRecord> {
        header.validate_header()?;
        let mut items = Vec::new();
        if header.item_count > 0 {
            let span = header
                .last_item_seq
                .checked_sub(header.first_item_seq)
                .and_then(|d| d.checked_add(1));
            if header.first_item_seq == 0
                || header.first_item_seq > header.last_item_seq
                || span != Some(header.item_count)
            {
                return Err(Error::config_code(
                    "recall_transcript_projection",
                    "invalid_turn_item_sequence_span",
                ));
            }
            for seq in header.first_item_seq..=header.last_item_seq {
                let item_key = TranscriptItemRecord::storage_key_for(
                    &header.key,
                    &header.mounted_subject_id,
                    seq,
                );
                if let Some(item) = self.json::<TranscriptItemRecord>(
                    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
                    &item_key,
                )? {
                    if item.turn_id == header.turn_id {
                        items.push(item);
                    }
                }
            }
        }
        project_settled_turn_record(header, &items, |blob_key| {
            Ok(self
                .blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, blob_key)
                .map(|bytes| bytes.to_vec()))
        })
    }

    fn materialized_transcript_page(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        page_id: u64,
    ) -> Result<Vec<TranscriptTurnRecord>> {
        let mut records = Vec::new();
        let page_id_string = format!("{page_id:020}");
        let page_key = ConversationTranscriptPageIndex::build(
            1,
            &key.memory_space_id,
            mounted_subject_id,
            &key.channel_id,
            &key.conversation_id,
            &page_id_string,
            std::iter::empty(),
        )?
        .physical_key;
        let page = self
            .json::<ConversationTranscriptPageIndex>(
                ConversationTranscriptPageIndex::NAMESPACE,
                &page_key,
            )?
            .ok_or_else(|| {
                Error::config(
                    "recall_read_view",
                    "conversation head references a missing transcript page",
                )
            })?;
        page.validate()?;
        for entry in page.entries {
            let header = self
                .json::<TranscriptTurnHeader>(&entry.namespace, &entry.key)?
                .ok_or_else(|| {
                    Error::config(
                        "recall_read_view",
                        "transcript page references a missing turn",
                    )
                })?;
            if header.key != *key || header.mounted_subject_id != mounted_subject_id {
                return Err(Error::config(
                    "recall_read_view",
                    "conversation transcript owner differs from requested subject",
                ));
            }
            records.push(self.project_turn_from_header(&header)?);
        }
        records.compact_sort_by_key(|record| record.sequence);
        Ok(records)
    }
}

impl ConversationTranscriptStore for RecallReadView {
    fn canonical_conversation_counts(
        &self,
        key: &ConversationKey,
        subject: &str,
    ) -> Result<(usize, usize)> {
        let head = self.json::<ConversationCatalogHead>(
            TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
            &catalog_head_key(key, subject),
        )?;
        Ok(head.map_or((0, 0), |head| {
            (
                usize::try_from(head.turn_count).unwrap_or(usize::MAX),
                usize::try_from(head.message_count).unwrap_or(usize::MAX),
            )
        }))
    }

    fn append_canonical_turn_intent(
        &self,
        _intent: &CanonicalTurnAppendIntent,
    ) -> Result<TranscriptCommitReport> {
        self.reject_write()
    }

    fn append_turn_intent(
        &self,
        _intent: &TranscriptAppendIntent,
    ) -> Result<TranscriptCommitReport> {
        self.reject_write()
    }

    fn remember_conversation_alias(&self, _alias: &TranscriptConversationAlias) -> Result<()> {
        self.reject_write()
    }

    fn resolve_conversation_alias(
        &self,
        memory_space_id: &str,
        mounted_subject_id: &str,
        channel_id: &str,
        chat_id: &str,
    ) -> Result<Option<String>> {
        let metas = self.json_docs::<ConversationMeta>(CONVERSATION_META_NAMESPACE)?;
        let matched = metas
            .into_iter()
            .filter(|meta| {
                meta.key.memory_space_id == memory_space_id
                    && meta.mounted_subject_id == mounted_subject_id
                    && meta.key.channel_id == channel_id
                    && meta.external_thread_id.as_deref() == Some(chat_id)
            })
            .max_by(|a, b| {
                a.updated_at
                    .cmp(&b.updated_at)
                    .then_with(|| a.key.conversation_id.cmp(&b.key.conversation_id))
            });
        Ok(matched.map(|meta| meta.key.conversation_id))
    }

    fn get_turn(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        turn_id: &str,
    ) -> Result<Option<TranscriptTurnRecord>> {
        let Some(header) = self.json::<TranscriptTurnHeader>(
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            &TranscriptTurnHeader::storage_key_for(key, mounted_subject_id, turn_id),
        )?
        else {
            return Ok(None);
        };
        if header.turn_phase.is_open() {
            return Ok(None);
        }
        self.project_turn_from_header(&header).map(Some)
    }

    fn list_turns(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        limit: usize,
    ) -> Result<Vec<TranscriptTurnRecord>> {
        let physical_key = ConversationRecallManifest::build(
            1,
            &key.memory_space_id,
            mounted_subject_id,
            &key.channel_id,
            &key.conversation_id,
            0,
            0,
        )?
        .physical_key;
        let Some(head) = self.json::<ConversationRecallManifest>(
            ConversationRecallManifest::NAMESPACE,
            &physical_key,
        )?
        else {
            return Ok(Vec::new());
        };
        head.validate()?;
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
        let page_size = u64::try_from(CONVERSATION_TRANSCRIPT_PAGE_SIZE).unwrap_or(u64::MAX);
        let first_page = first_sequence.saturating_sub(1) / page_size;
        let mut records = Vec::new();
        for page_id in first_page..head.page_count {
            records.extend(
                self.materialized_transcript_page(key, mounted_subject_id, page_id)?
                    .into_iter()
                    .filter(|r| r.sequence >= first_sequence),
            );
        }
        records.compact_sort_by_key(|record| record.sequence);
        Ok(records)
    }

    fn recent_session_slice(
        &self,
        key: &ConversationKey,
        scope: &PrivateFactScope,
        view: TranscriptReplayView,
        limit: usize,
    ) -> Result<TranscriptSessionSlice> {
        let mounted_subject_id = scope.mounted().subject_id.as_str();
        let physical_key = ConversationRecallManifest::build(
            1,
            &key.memory_space_id,
            mounted_subject_id,
            &key.channel_id,
            &key.conversation_id,
            0,
            0,
        )?
        .physical_key;
        let Some(head) = self.json::<ConversationRecallManifest>(
            ConversationRecallManifest::NAMESPACE,
            &physical_key,
        )?
        else {
            return Ok(TranscriptSessionSlice::from_records(key.clone(), view, &[]));
        };
        let catalog = self
            .json::<ConversationCatalogHead>(
                TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
                &catalog_head_key(key, mounted_subject_id),
            )?
            .ok_or_else(|| {
                Error::config("recall_read_view", "pinned transcript has no catalog head")
            })?;
        if !catalog.may_contain(scope) {
            return Ok(TranscriptSessionSlice::from_records(key.clone(), view, &[]));
        }
        let limit = catalog.recent_visible_message_limit(view, limit);
        recent_session_slice(key, scope, view, limit, head.page_count, |page| {
            self.materialized_transcript_page(key, mounted_subject_id, page)
        })
    }

    fn list_conversation_catalog(
        &self,
        subject: &str,
        query: &TranscriptCatalogQuery,
    ) -> Result<ConversationCatalogCandidatePage> {
        let heads = self.archive_candidate_heads(subject, query)?;
        if !self
            .archive_catalog
            .as_ref()
            .is_some_and(|catalog| catalog.complete && catalog.heads.len() <= query.limit)
        {
            return Err(Error::config(
                "store_catalog_read_session",
                "complete directory exceeds the materialized archive window",
            ));
        }
        Ok(ConversationCatalogCandidatePage {
            heads,
            has_more: false,
            next_cursor: None,
        })
    }

    fn archive_candidate_heads(
        &self,
        subject: &str,
        query: &TranscriptCatalogQuery,
    ) -> Result<Vec<ConversationCatalogHead>> {
        query.validate()?;
        let catalog = self.archive_catalog.as_ref().ok_or_else(|| {
            Error::config(
                "store_catalog_read_session",
                "archive window was not materialized",
            )
        })?;
        if catalog.space != query.memory_space_id
            || catalog.subject != subject
            || Some(catalog.channel.as_str()) != query.channel_id.as_deref()
            || query.cursor.is_some()
            || query.lifecycle != TranscriptCatalogLifecycle::ActiveAndArchived
        {
            return Err(Error::config(
                "store_catalog_read_session",
                "archive window does not match the governed scope",
            ));
        }
        Ok(catalog.heads.iter().take(query.limit).cloned().collect())
    }

    fn query_transcript_timeline(
        &self,
        _mounted_subject_id: &str,
        _query: &TranscriptTimelineQuery,
    ) -> Result<TranscriptTimelineCandidatePage> {
        Err(Error::config(
            "recall_read_view",
            "timeline candidates require the Store query-index read owner",
        ))
    }

    fn search_transcript(
        &self,
        _mounted_subject_id: &str,
        _query: &TranscriptSearchQuery,
    ) -> Result<TranscriptSearchCandidatePage> {
        Err(Error::config(
            "recall_read_view",
            "search candidates require the Store query-index read owner",
        ))
    }

    fn query_transcript_activity(
        &self,
        _mounted_subject_id: &str,
        _query: &TranscriptActivityQuery,
    ) -> Result<TranscriptActivityCandidateReport> {
        Err(Error::config(
            "recall_read_view",
            "activity candidates require the Store query-index read owner",
        ))
    }

    fn turn_count(&self, key: &ConversationKey, mounted_subject_id: &str) -> Result<usize> {
        self.canonical_conversation_counts(key, mounted_subject_id)
            .map(|(turns, _)| turns)
    }

    fn list_turns_page(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<TranscriptTurnPage> {
        let records = self.list_turns(key, mounted_subject_id, usize::MAX)?;
        let start = cursor
            .map(|cursor| {
                cursor.parse::<usize>().map_err(|_| {
                    Error::config("recall_read_view", "bounded transcript cursor is invalid")
                })
            })
            .transpose()?
            .unwrap_or(0);
        let end = start.saturating_add(limit.max(1)).min(records.len());
        Ok(TranscriptTurnPage {
            key: key.clone(),
            turns: records[start..end].to_vec(),
            next_cursor: (end < records.len()).then(|| end.to_string()),
            has_more: end < records.len(),
        })
    }

    fn upsert_transcript_attrs(
        &self,
        _key: &ConversationKey,
        _mounted_subject_id: &str,
        _attrs: &[TranscriptAttrEnvelope],
    ) -> Result<TranscriptAttrWriteReport> {
        self.reject_write()
    }

    fn list_transcript_attrs(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        turn_id: Option<&str>,
    ) -> Result<Vec<TranscriptAttrEnvelope>> {
        let mut attrs = self.json_docs::<TranscriptAttrEnvelope>("conversation_transcript_attr")?;
        attrs.retain(|attr| {
            attr.target.key == *key && turn_id.is_none_or(|tid| attr.target.turn_id == tid)
        });
        for attr in &attrs {
            let turn = self
                .get_turn(key, mounted_subject_id, &attr.target.turn_id)?
                .ok_or_else(|| {
                    Error::config(
                        "recall_read_view",
                        "transcript attr target owner is missing",
                    )
                })?;
            attr.validate_for_record(&turn)?;
        }
        attrs.compact_sort_by(|left, right| left.attr_id.cmp(&right.attr_id));
        Ok(attrs)
    }

    fn append_derived_memory_ref(
        &self,
        _key: &ConversationKey,
        _derived: &DerivedMemoryRef,
    ) -> Result<()> {
        self.reject_write()
    }

    fn list_derived_memory_refs(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        turn_id: Option<&str>,
    ) -> Result<Vec<DerivedMemoryRef>> {
        let mut refs = self.json_docs::<DerivedMemoryRef>("conversation_transcript_derived_ref")?;
        refs.retain(|derived| {
            derived.source.memory_space_id == key.memory_space_id
                && derived.source.channel_id == key.channel_id
                && derived.source.conversation_id == key.conversation_id
                && turn_id.is_none_or(|tid| derived.source.turn_id == tid)
        });
        for derived in &refs {
            let owner = derived
                .subject_id
                .as_deref()
                .or(derived.source.subject_id.as_deref());
            if owner != Some(mounted_subject_id)
                || derived
                    .subject_id
                    .as_deref()
                    .zip(derived.source.subject_id.as_deref())
                    .is_some_and(|(o, s)| o != s)
            {
                return Err(Error::config(
                    "recall_read_view",
                    "transcript derived owner differs from requested subject",
                ));
            }
        }
        Ok(refs)
    }

    fn apply_lifecycle_request(
        &self,
        _mounted_subject_id: &str,
        _request: &TranscriptLifecycleRequest,
    ) -> Result<TranscriptLifecycleReport> {
        self.reject_write()
    }

    fn redacted_replay(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        limit: usize,
        view: TranscriptReplayView,
    ) -> Result<RedactedTranscriptSlice> {
        let records = self.list_turns(key, mounted_subject_id, limit)?;
        let attrs = self.list_transcript_attrs(key, mounted_subject_id, None)?;
        Ok(RedactedTranscriptSlice::from_records_with_attrs(
            key.clone(),
            view,
            &records,
            &attrs,
        ))
    }
}
