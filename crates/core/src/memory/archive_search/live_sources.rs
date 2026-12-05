use super::{
    build_archive_search_candidate, collect_archive_match_terms, parse_daily_note_observed_at,
    pick_archive_excerpt, render_turn_log_content, turn_log_observed_at, ArchiveRecord,
    ArchiveRecordLocator, ArchiveRecordSource, ArchiveSearchCandidate, ArchiveSearchCandidateInput,
    ArchiveSearchQuery, MAX_ARCHIVE_GET_CONTENT_LEN,
};
use crate::error::Result;
use crate::memory::{
    ArchiveChatCandidate, ArchiveSessionMessage, ConversationKey, MemoryStore,
    SessionMessageRecord, SessionStore, TurnLedgerStore, MAX_SESSION_ENTRIES,
};
use crate::util::truncate_content_to_max;
use std::collections::HashSet;

const ARCHIVE_GET_EXCERPT_LEN: usize = 320;

pub(super) fn collect_live_archive_candidates(
    session_store: &dyn SessionStore,
    memory_store: &dyn MemoryStore,
    turn_ledger_store: &dyn TurnLedgerStore,
    query: ArchiveSearchQuery<'_>,
) -> Result<Vec<ArchiveSearchCandidate>> {
    let mut candidates = Vec::new();
    let source_filter = query.sources;
    let needs_chat_ids = source_filter.is_empty()
        || source_filter.contains(&ArchiveRecordSource::Transcript)
        || source_filter.contains(&ArchiveRecordSource::TurnLog);
    let chats = if needs_chat_ids {
        collect_archive_chats(session_store, query.preferred_chat_id, query.chat_id_filter)?
    } else {
        Vec::new()
    };

    if source_filter.is_empty() || source_filter.contains(&ArchiveRecordSource::Transcript) {
        let mut seen_conversations = Vec::new();
        for chat in &chats {
            if let Some(key) = &chat.conversation {
                if seen_conversations.contains(&key) {
                    continue;
                }
                seen_conversations.push(key);
            }
            let messages = session_store
                .load_archive_messages(chat, MAX_SESSION_ENTRIES)
                .map_err(|error| error.with_stage("archive_search_transcript"))?;
            for (index, ArchiveSessionMessage { chat_id, message }) in messages.iter().enumerate() {
                if query
                    .chat_id_filter
                    .map(str::trim)
                    .filter(|wanted| !wanted.is_empty())
                    .is_some_and(|wanted| wanted != chat_id)
                {
                    continue;
                }
                let content = message.content.trim();
                if content.is_empty() {
                    continue;
                }
                let title = format!("{} in {}", message.role.to_uppercase(), chat_id);
                let locator = archive_transcript_locator_from_message(chat_id, message, index);
                let mut cues = vec!["recent transcript".to_string()];
                if query.preferred_chat_id == Some(chat_id.as_str()) {
                    cues.push("current chat".to_string());
                }
                candidates.push(build_archive_search_candidate(
                    ArchiveSearchCandidateInput {
                        locator,
                        source: ArchiveRecordSource::Transcript,
                        title,
                        content: content.to_string(),
                        cues,
                        observed_at: None,
                        current_chat_match: query.preferred_chat_id == Some(chat_id.as_str()),
                        backend_fts_score: 0,
                    },
                ));
            }
        }
    }

    if source_filter.is_empty() || source_filter.contains(&ArchiveRecordSource::DailyNote) {
        for name in memory_store
            .list_daily_note_names(usize::MAX)
            .map_err(|error| error.with_stage("archive_search_daily_notes"))?
        {
            if super::super::hygiene::is_retired_transcript_note(&name) {
                continue;
            }
            let content = memory_store
                .get_daily_note(&name)
                .map_err(|error| error.with_stage("archive_search_daily_note_read"))?;
            let content = content.trim();
            if content.is_empty() {
                continue;
            }
            let observed_at = parse_daily_note_observed_at(&name);
            let mut cues = vec!["daily archive context".to_string()];
            if observed_at.is_some() {
                cues.push("dated note".to_string());
            }
            let locator = ArchiveRecordLocator {
                source: ArchiveRecordSource::DailyNote,
                memory_space_id: None,
                channel_id: None,
                conversation_id: None,
                turn_id: None,
                chat_id: None,
                message_id: None,
                message_index: None,
                note_name: Some(name.clone()),
                req_id: None,
            };
            candidates.push(build_archive_search_candidate(
                ArchiveSearchCandidateInput {
                    locator,
                    source: ArchiveRecordSource::DailyNote,
                    title: name,
                    content: content.to_string(),
                    cues,
                    observed_at,
                    current_chat_match: false,
                    backend_fts_score: 0,
                },
            ));
        }
    }

    if source_filter.is_empty() || source_filter.contains(&ArchiveRecordSource::TurnLog) {
        let mut seen_chats = HashSet::new();
        for chat in &chats {
            let chat_id = &chat.chat_id;
            if !seen_chats.insert(chat_id) {
                continue;
            }
            let Some(ledger) = turn_ledger_store
                .get(chat_id)
                .map_err(|error| error.with_stage("archive_search_turn_log"))?
            else {
                continue;
            };
            let content = render_turn_log_content(&ledger);
            if content.is_empty() {
                continue;
            }
            let title = format!("{} turn in {}", ledger.status.label(), chat_id);
            let locator = ArchiveRecordLocator {
                source: ArchiveRecordSource::TurnLog,
                memory_space_id: None,
                channel_id: None,
                conversation_id: None,
                turn_id: None,
                chat_id: Some(chat_id.clone()),
                message_id: None,
                message_index: None,
                note_name: None,
                req_id: Some(ledger.req_id.clone()),
            };
            let mut cues = vec!["execution log".to_string()];
            if query.preferred_chat_id == Some(chat_id.as_str()) {
                cues.push("current chat".to_string());
            }
            candidates.push(build_archive_search_candidate(
                ArchiveSearchCandidateInput {
                    locator,
                    source: ArchiveRecordSource::TurnLog,
                    title,
                    content,
                    cues,
                    observed_at: turn_log_observed_at(&ledger),
                    current_chat_match: query.preferred_chat_id == Some(chat_id.as_str()),
                    backend_fts_score: 0,
                },
            ));
        }
    }

    Ok(candidates)
}

fn archive_transcript_locator_from_message(
    chat_id: &str,
    message: &SessionMessageRecord,
    index: usize,
) -> ArchiveRecordLocator {
    let source = message.transcript_ref.as_ref();
    ArchiveRecordLocator {
        source: ArchiveRecordSource::Transcript,
        memory_space_id: source.map(|source| source.memory_space_id.clone()),
        channel_id: source.map(|source| source.channel_id.clone()),
        conversation_id: source.map(|source| source.conversation_id.clone()),
        turn_id: source.map(|source| source.turn_id.clone()),
        chat_id: Some(chat_id.to_string()),
        message_id: source
            .and_then(|source| source.message_id.clone())
            .or_else(|| Some(message.message_id.clone())),
        message_index: Some(index),
        note_name: None,
        req_id: None,
    }
}

pub fn get_archive_record(
    session_store: &dyn SessionStore,
    memory_store: &dyn MemoryStore,
    turn_ledger_store: &dyn TurnLedgerStore,
    locator: &ArchiveRecordLocator,
    focus_query: Option<&str>,
    max_content_chars: usize,
) -> Result<Option<ArchiveRecord>> {
    let content_limit = max_content_chars.clamp(256, MAX_ARCHIVE_GET_CONTENT_LEN);
    let terms = collect_archive_match_terms(focus_query.unwrap_or_default());
    with_current_source(
        session_store,
        memory_store,
        turn_ledger_store,
        locator,
        |title, content, cues, at| {
            build_archive_record(
                locator.clone(),
                title,
                content,
                cues,
                at,
                &terms,
                content_limit,
            )
        },
    )
}

/// A persisted index can outlive the authorization or content it describes.
#[cfg(all(feature = "sqlite-index", not(test)))]
pub(super) fn index_candidate_is_current(
    session_store: &dyn SessionStore,
    memory_store: &dyn MemoryStore,
    turn_ledger_store: &dyn TurnLedgerStore,
    candidate: &ArchiveSearchCandidate,
) -> Result<bool> {
    Ok(with_current_source(
        session_store,
        memory_store,
        turn_ledger_store,
        &candidate.locator,
        |title, content, _, _| title == candidate.title && content == candidate.content,
    )?
    .unwrap_or(false))
}

fn with_current_source<T>(
    session_store: &dyn SessionStore,
    memory_store: &dyn MemoryStore,
    turn_ledger_store: &dyn TurnLedgerStore,
    locator: &ArchiveRecordLocator,
    build: impl FnOnce(String, &str, Vec<String>, Option<u64>) -> T,
) -> Result<Option<T>> {
    match locator.source {
        ArchiveRecordSource::Transcript => {
            let chat = match (
                locator.memory_space_id.as_deref(),
                locator.channel_id.as_deref(),
                locator.conversation_id.as_deref(),
                locator.turn_id.as_deref(),
            ) {
                (Some(space), Some(channel), Some(conversation), Some(_)) => ArchiveChatCandidate {
                    chat_id: locator
                        .chat_id
                        .clone()
                        .unwrap_or_else(|| conversation.to_owned()),
                    conversation: Some(ConversationKey::new(space, channel, conversation)?),
                },
                (None, None, None, None) => {
                    let Some(chat) = locator.chat_id.as_deref() else {
                        return Ok(None);
                    };
                    session_store.archive_chat_for_id(chat)?
                }
                _ => return Ok(None),
            };
            let messages = session_store.load_archive_messages(&chat, MAX_SESSION_ENTRIES)?;
            let matches_origin = |entry: &ArchiveSessionMessage| match (
                &chat.conversation,
                locator.turn_id.as_deref(),
            ) {
                (Some(key), Some(turn)) => {
                    entry.message.transcript_ref.as_ref().is_some_and(|source| {
                        source.memory_space_id == key.memory_space_id
                            && source.channel_id == key.channel_id
                            && source.conversation_id == key.conversation_id
                            && source.turn_id == turn
                    })
                }
                _ => true,
            };
            let entry = if let Some(message_id) = locator.message_id.as_deref() {
                messages
                    .iter()
                    .find(|entry| entry.message.message_id == message_id && matches_origin(entry))
            } else if let Some(index) = locator.message_index {
                messages.get(index).filter(|entry| matches_origin(entry))
            } else {
                None
            };
            let Some(ArchiveSessionMessage { chat_id, message }) = entry else {
                return Ok(None);
            };
            if locator
                .chat_id
                .as_ref()
                .is_some_and(|wanted| wanted != chat_id)
            {
                return Ok(None);
            }
            let content = message.content.trim();
            if content.is_empty() {
                return Ok(None);
            }
            let title = format!("{} in {}", message.role.to_uppercase(), chat_id);
            Ok(Some(build(
                title,
                content,
                vec!["recent transcript".to_string()],
                None,
            )))
        }
        ArchiveRecordSource::DailyNote => {
            let Some(note_name) = locator.note_name.as_deref() else {
                return Ok(None);
            };
            if super::super::hygiene::is_retired_transcript_note(note_name) {
                return Ok(None);
            }
            let content = memory_store.get_daily_note(note_name)?;
            let content = content.trim();
            if content.is_empty() {
                return Ok(None);
            }
            Ok(Some(build(
                note_name.to_string(),
                content,
                vec!["daily archive context".to_string()],
                parse_daily_note_observed_at(note_name),
            )))
        }
        ArchiveRecordSource::TurnLog => {
            let Some(chat_id) = locator.chat_id.as_deref() else {
                return Ok(None);
            };
            let Some(ledger) = turn_ledger_store.get(chat_id)? else {
                return Ok(None);
            };
            if let Some(req_id) = locator.req_id.as_deref() {
                let req_id = req_id.trim();
                if !req_id.is_empty() && req_id != "latest" && ledger.req_id != req_id {
                    return Ok(None);
                }
            }
            let content = render_turn_log_content(&ledger);
            if content.is_empty() {
                return Ok(None);
            }
            Ok(Some(build(
                format!("{} turn in {}", ledger.status.label(), chat_id),
                &content,
                vec!["execution log".to_string()],
                turn_log_observed_at(&ledger),
            )))
        }
    }
}

fn build_archive_record(
    locator: ArchiveRecordLocator,
    title: String,
    content: &str,
    cues: Vec<String>,
    observed_at: Option<u64>,
    excerpt_terms: &[String],
    max_content_chars: usize,
) -> ArchiveRecord {
    let total_chars = content.chars().count();
    let content_truncated = total_chars > max_content_chars;
    let content = if content_truncated {
        truncate_content_to_max(content, max_content_chars).to_string()
    } else {
        content.to_string()
    };
    ArchiveRecord {
        record_id: locator.record_id(),
        citation: locator.citation(),
        source: locator.source,
        locator,
        title,
        excerpt: pick_archive_excerpt(&content, excerpt_terms, ARCHIVE_GET_EXCERPT_LEN),
        content,
        content_truncated,
        cues,
        observed_at,
        retrieval_trace: None,
    }
}

fn collect_archive_chats(
    session_store: &dyn SessionStore,
    preferred_chat_id: Option<&str>,
    chat_id_filter: Option<&str>,
) -> Result<Vec<ArchiveChatCandidate>> {
    if let Some(chat_id) = chat_id_filter
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return Ok(vec![session_store.archive_chat_for_id(chat_id)?]);
    }
    let mut chats = session_store
        .archive_candidate_chats()
        .map_err(|error| error.with_stage("archive_search_chat_ids"))?;
    if let Some(preferred_chat_id) = preferred_chat_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let preferred = session_store.archive_chat_for_id(preferred_chat_id)?;
        chats.retain(|chat| chat != &preferred);
        chats.insert(0, preferred);
    }
    Ok(chats)
}
