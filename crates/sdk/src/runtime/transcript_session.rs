use super::*;
use bm_core::memory::{ArchiveChatCandidate, ArchiveSessionMessage};

pub(super) fn archive_chat_limit(query_page_size: usize) -> usize {
    query_page_size.min(bm_core::memory::MAX_ARCHIVE_SEARCH_LIMIT)
}

pub(super) struct TranscriptBackedSessionStore {
    pub(super) transcript_store: Arc<dyn ConversationTranscriptStore>,
    pub(super) key: ConversationKey,
    pub(super) active_chat_id: String,
    pub(super) mounted_subject_id: String,
    pub(super) view: TranscriptReplayView,
    pub(super) session_window: Option<(
        StorePlatform,
        crate::store_internal::compaction::SessionWindow,
    )>,
    pub(super) catalog_query: bm_core::memory::TranscriptCatalogQuery,
}

impl TranscriptBackedSessionStore {
    fn key_for(&self, chat: &str) -> Result<ConversationKey> {
        if chat == self.active_chat_id {
            return Ok(self.key.clone());
        }
        let alias = self.transcript_store.resolve_conversation_alias(
            &self.key.memory_space_id,
            &self.mounted_subject_id,
            &self.key.channel_id,
            chat,
        )?;
        ConversationKey::new(
            &self.key.memory_space_id,
            &self.key.channel_id,
            alias.as_deref().unwrap_or(chat),
        )
    }

    fn recent(
        &self,
        chat: &str,
        limit: usize,
    ) -> Result<(ConversationKey, bm_core::memory::RedactedTranscriptSlice)> {
        let key = self.key_for(chat)?;
        let slice = if let Some((platform, window)) =
            self.session_window.as_ref().filter(|_| key == self.key)
        {
            platform.governed_session_window(
                &key,
                &self.mounted_subject_id,
                self.view,
                *window,
                limit,
            )?
        } else {
            self.transcript_store.recent_session_slice(
                &key,
                &self.mounted_subject_id,
                self.view,
                limit,
            )?
        };
        Ok((key, slice))
    }

    fn source_chat_id(&self, key: &ConversationKey, turn_id: &str) -> Result<String> {
        self.transcript_store
            .get_turn(key, &self.mounted_subject_id, turn_id)?
            .map(|record| record.session_chat_id)
            .ok_or_else(|| {
                Error::config(
                    "conversation_transcript_archive_source",
                    "visible source turn is missing",
                )
            })
    }
}

pub(super) struct TranscriptKeyUnavailableSessionStore {
    pub(super) reason: String,
}

impl TranscriptKeyUnavailableSessionStore {
    fn unavailable<T>(&self) -> Result<T> {
        Err(Error::config(
            "conversation_transcript_key_unavailable",
            self.reason.clone(),
        ))
    }
}

fn reject_session_write() -> Result<()> {
    Err(Error::config(
        "conversation_transcript_session_read_only",
        "use canonical turn intake or transcript lifecycle control",
    ))
}

impl SessionStore for TranscriptKeyUnavailableSessionStore {
    fn append(&self, _chat: &str, _role: &str, _content: &str) -> Result<()> {
        self.unavailable()
    }
    fn load_recent(&self, _chat: &str, _limit: usize) -> Result<Vec<SessionMessage>> {
        self.unavailable()
    }
    fn clear(&self, _chat: &str) -> Result<()> {
        self.unavailable()
    }
    fn list_chat_ids(&self) -> Result<Vec<String>> {
        self.unavailable()
    }
}

impl SessionStore for TranscriptBackedSessionStore {
    fn append(&self, _chat: &str, _role: &str, _content: &str) -> Result<()> {
        reject_session_write()
    }
    fn clear(&self, _chat: &str) -> Result<()> {
        reject_session_write()
    }

    fn load_recent(&self, chat: &str, limit: usize) -> Result<Vec<SessionMessage>> {
        let (_, slice) = self.recent(chat, limit)?;
        let mut messages = redacted_transcript_slice_to_session_messages(&slice);
        let remove = messages
            .len()
            .saturating_sub(limit.min(bm_core::memory::MAX_SESSION_ENTRIES));
        messages.drain(..remove);
        Ok(messages)
    }

    fn load_recent_records(&self, chat: &str, limit: usize) -> Result<Vec<SessionMessageRecord>> {
        let (key, slice) = self.recent(chat, limit)?;
        let mut records = redacted_transcript_slice_to_session_records(&slice, &key);
        let remove = records
            .len()
            .saturating_sub(limit.min(bm_core::memory::MAX_SESSION_ENTRIES));
        records.drain(..remove);
        Ok(records)
    }

    fn message_count(&self, chat: &str) -> Result<usize> {
        let limit = bm_core::memory::MAX_SESSION_ENTRIES;
        let (_, slice) = self.recent(chat, limit)?;
        let count = slice
            .turns
            .iter()
            .map(|turn| {
                turn.input_messages
                    .iter()
                    .chain(turn.assistant_messages.iter().map(|entry| &entry.message))
                    .filter(|message| message.content.is_some())
                    .count()
            })
            .sum::<usize>();
        Ok(count.min(limit))
    }

    fn archive_candidate_chat_limit(&self) -> Option<usize> {
        Some(archive_chat_limit(self.catalog_query.limit))
    }

    fn archive_candidate_chats(&self) -> Result<Vec<ArchiveChatCandidate>> {
        let mut query = self.catalog_query.clone();
        query.limit = archive_chat_limit(query.limit);
        let heads = self
            .transcript_store
            .archive_candidate_heads(&self.mounted_subject_id, &query)?;
        let mut candidates = Vec::new();
        for head in heads {
            let slice = self.transcript_store.recent_session_slice(
                &head.key,
                &self.mounted_subject_id,
                self.view,
                1,
            )?;
            if let Some(turn) = slice.turns.last() {
                candidates.push(ArchiveChatCandidate {
                    chat_id: self.source_chat_id(&head.key, &turn.turn_id)?,
                    conversation: Some(head.key),
                });
            }
        }
        Ok(candidates)
    }

    fn archive_chat_for_id(&self, chat_id: &str) -> Result<ArchiveChatCandidate> {
        Ok(ArchiveChatCandidate {
            chat_id: chat_id.to_owned(),
            conversation: Some(self.key_for(chat_id)?),
        })
    }

    fn load_archive_messages(
        &self,
        chat: &ArchiveChatCandidate,
        limit: usize,
    ) -> Result<Vec<ArchiveSessionMessage>> {
        let Some(key) = &chat.conversation else {
            return Ok(Vec::new());
        };
        if key.memory_space_id != self.key.memory_space_id || key.channel_id != self.key.channel_id
        {
            return Ok(Vec::new());
        }
        let slice = self.transcript_store.recent_session_slice(
            key,
            &self.mounted_subject_id,
            self.view,
            limit,
        )?;
        let mut messages = Vec::new();
        for turn in &slice.turns {
            let mut records =
                super::continuity_and_hygiene_helpers::session_records_for_turn(key, turn)
                    .peekable();
            if records.peek().is_some() {
                let chat_id = self.source_chat_id(key, &turn.turn_id)?;
                messages.extend(records.map(|message| ArchiveSessionMessage {
                    chat_id: chat_id.clone(),
                    message,
                }));
            }
        }
        let remove = messages
            .len()
            .saturating_sub(limit.min(bm_core::memory::MAX_SESSION_ENTRIES));
        messages.drain(..remove);
        Ok(messages)
    }

    fn list_chat_ids(&self) -> Result<Vec<String>> {
        let mut ids = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut query = self.catalog_query.clone();
        loop {
            let page = self
                .transcript_store
                .list_conversation_catalog(&self.mounted_subject_id, &query)?;
            page.validate_for_query(&self.mounted_subject_id, &query)?;
            for head in page.heads {
                let slice = self.transcript_store.recent_session_slice(
                    &head.key,
                    &self.mounted_subject_id,
                    self.view,
                    bm_core::memory::MAX_SESSION_ENTRIES,
                )?;
                for source in slice.turns.iter().rev() {
                    let chat = self.source_chat_id(&head.key, &source.turn_id)?;
                    if seen.insert(chat.clone()) {
                        ids.push(chat);
                    }
                }
            }
            if !page.has_more {
                return Ok(ids);
            }
            let next = page.next_cursor.ok_or_else(|| {
                Error::config(
                    "conversation_transcript_catalog",
                    "catalog page lacks its continuation",
                )
            })?;
            if query.cursor.as_ref() == Some(&next) {
                return Err(Error::config(
                    "conversation_transcript_catalog",
                    "catalog cursor did not advance",
                ));
            }
            query.cursor = Some(next);
        }
    }
}

#[cfg(all(
    test,
    target_os = "macos",
    feature = "profile-desktop-macos-standalone-memory",
    not(feature = "nonproduction-replay-harness")
))]
#[test]
fn session_enumeration_and_canonical_archive_locator_keep_chat_and_conversation_distinct() {
    use bm_core::memory::{
        get_archive_record, search_archive_records, ArchiveRecordLocator, ArchiveRecordSource,
        ArchiveSearchQuery,
    };
    let store = crate::MemoryStoreHandle::open(
        crate::StoreBackendConfig::in_memory(ProfileId::DesktopMacosStandaloneMemory).unwrap(),
    )
    .unwrap();
    let mount = |chat: &str, conversation: &str| {
        MemoryRuntime::builder()
            .identity(crate::MemoryIdentity::new("fixture-agent", "fixture-owner").unwrap())
            .scope(
                crate::MemoryScope::new("desktop", chat)
                    .unwrap()
                    .with_conversation_id(conversation)
                    .unwrap(),
            )
            .store(store.clone())
            .build()
            .unwrap()
    };
    let reader = mount("reader", "current");
    for chat in ["red", "amber"] {
        let writer = mount(chat, "reader");
        let turn = serde_json::from_value(serde_json::json!({
            "turn_id": format!("source-{chat}"), "conversation": {"channel":"desktop","chat_id":chat,"conversation_id":"reader"},
            "subject": writer.subject_id(), "delivery_status":"delivered",
            "source":{"ingress":"user","channel":"desktop","protocol":"native"},
            "input_messages":[{"role":"user","content":format!("cairnprint {chat}"),"authority":"user_asserted","observed_at":100,"speaker_id":"human","speaker_kind":"human"}],
            "assistant_messages":[{"message":{"role":"assistant","content":"acknowledged","authority":"assistant_utterance","observed_at":101,"speaker_id":"agent","speaker_kind":"llm_agent"},"settlement":"complete"}],
            "tool_observations":[], "external_content_used":false,"candidate_ids":[]
        })).unwrap();
        writer
            .commit_transcript(crate::MemoryTranscriptCommitRequest {
                turn,
                host_refs: vec![],
            })
            .unwrap();
    }
    let platform = &reader.config.platform;
    let session = reader.transcript_backed_session_store(
        platform.conversation_transcript_store(),
        TranscriptReplayView::ModelContext,
    );
    let mut ids = session.list_chat_ids().unwrap();
    ids.sort();
    assert_eq!(ids, ["amber", "red"]);
    let memory = platform.memory_store();
    let ledger = platform.turn_ledger_store();
    let hits = search_archive_records(
        session.as_ref(),
        memory.as_ref(),
        ledger.as_ref(),
        ArchiveSearchQuery {
            query: "cairnprint",
            preferred_chat_id: Some("reader"),
            chat_id_filter: None,
            sources: &[ArchiveRecordSource::Transcript],
            limit: 4,
        },
    )
    .unwrap();
    let hits: Vec<_> = hits
        .into_iter()
        .filter(|hit| hit.excerpt.contains("cairnprint"))
        .collect();
    assert_eq!(hits.len(), 2);
    for hit in hits {
        let locator = ArchiveRecordLocator::parse_record_id(&hit.record_id).unwrap();
        assert!(locator.chat_id.is_none());
        let read = |locator: &ArchiveRecordLocator| {
            get_archive_record(
                session.as_ref(),
                memory.as_ref(),
                ledger.as_ref(),
                locator,
                None,
                256,
            )
            .unwrap()
        };
        assert_eq!(
            read(&locator).unwrap().content,
            format!("cairnprint {}", hit.locator.chat_id.unwrap())
        );
        let mut forged = locator;
        forged.turn_id = Some("other-turn".into());
        assert!(read(&forged).is_none());
        forged.message_id = None;
        forged.message_index = Some(0);
        assert!(read(&forged).is_none());
        forged.channel_id = Some("other-channel".into());
        assert!(read(&forged).is_none());
    }
}
