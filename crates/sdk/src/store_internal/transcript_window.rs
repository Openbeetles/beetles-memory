use bm_core::memory::SessionMessage;
use bm_core::memory::{
    ConversationKey, PrivateFactScope, TranscriptReplayView, TranscriptSessionSlice,
    TranscriptTurnRecord, MAX_SESSION_ENTRIES,
};
use bm_core::Result;

/// Consume validated conversation pages from newest to oldest. Masked pages
/// can precede the oldest visible message, so raw turn count is not a limit.
pub(crate) fn recent_session_slice(
    key: &ConversationKey,
    scope: &PrivateFactScope,
    view: TranscriptReplayView,
    message_limit: usize,
    page_count: u64,
    mut page: impl FnMut(u64) -> Result<Vec<TranscriptTurnRecord>>,
) -> Result<TranscriptSessionSlice> {
    let limit = message_limit.min(MAX_SESSION_ENTRIES);
    let mut selected = Vec::new();
    let mut visible = 0;
    for id in (0..page_count).rev() {
        if visible >= limit {
            break;
        }
        for turn in page(id)?.into_iter().rev() {
            if !scope.permits_turn(&turn) {
                continue;
            }
            let count = turn.visible_session_message_count(view);
            if count > 0 {
                visible += count;
                selected.push(turn);
                if visible >= limit {
                    break;
                }
            }
        }
    }
    selected.reverse();
    Ok(TranscriptSessionSlice::from_records(
        key.clone(),
        view,
        &selected,
    ))
}

pub(crate) fn redacted_transcript_slice_to_session_messages(
    slice: &bm_core::memory::RedactedTranscriptSlice,
) -> Vec<SessionMessage> {
    let mut messages = Vec::new();
    for turn in &slice.turns {
        for message in &turn.input_messages {
            if let Some(content) = message.content.as_deref() {
                messages.push(session_message_from_transcript_message(message, content));
            }
        }
        for entry in &turn.assistant_messages {
            let message = &entry.message;
            if let Some(content) = message.content.as_deref() {
                messages.push(session_message_from_transcript_message(message, content));
            }
        }
    }
    messages
}

pub(crate) fn session_message_from_transcript_message(
    message: &bm_core::memory::RedactedTranscriptMessage,
    content: &str,
) -> SessionMessage {
    SessionMessage::new(
        message.message_id.clone(),
        message.role.clone(),
        content.to_string(),
        message.observed_at,
        message.observed_at,
        message.actor.speaker_id.clone(),
        message.actor.speaker_kind.clone(),
    )
}
