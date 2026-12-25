use crate::{ConversationKey, MemoryRuntime, Result, TranscriptReplayView};
#[cfg(feature = "target-esp")]
use crate::{MemoryConversationListRequest, TranscriptCatalogLifecycle};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ConversationIdResolution {
    Unique { key: ConversationKey },
    NotFound,
    Ambiguous { channel_ids: Vec<String> },
}

impl MemoryRuntime {
    /// Check search admission before disclosing any channel for an unqualified search.
    pub fn resolve_search_conversation_id(
        &self,
        id: &str,
        view: TranscriptReplayView,
    ) -> Result<ConversationIdResolution> {
        self.check_search_lookup_permission(view)?;
        self.resolve_conversation_id(id, view)
    }

    /// Resolve an unqualified conversation ID in this mount and disclosure view.
    pub fn resolve_conversation_id(
        &self,
        id: &str,
        view: TranscriptReplayView,
    ) -> Result<ConversationIdResolution> {
        if id.is_empty() || id != id.trim() {
            return Err(crate::Error::invalid_input_code(
                "conversation_lookup",
                "invalid_conversation_id",
            ));
        }
        let mut keys = self.visible_conversation_keys(id, view)?.into_iter();
        Ok(match (keys.next(), keys.next()) {
            (Some(first), Some(second)) => ConversationIdResolution::Ambiguous {
                channel_ids: vec![first.channel_id, second.channel_id],
            },
            (Some(key), None) => ConversationIdResolution::Unique { key },
            _ => ConversationIdResolution::NotFound,
        })
    }

    #[cfg(feature = "target-esp")]
    fn visible_conversation_keys(
        &self,
        id: &str,
        view: TranscriptReplayView,
    ) -> Result<Vec<ConversationKey>> {
        let mut cursor = None;
        let mut keys = Vec::new();
        loop {
            let page = self
                .list_conversations(MemoryConversationListRequest {
                    channel_id: None,
                    lifecycle: TranscriptCatalogLifecycle::ActiveAndArchived,
                    limit: 64,
                    cursor,
                    view,
                })?
                .page;
            for entry in page.conversations {
                if entry.key.conversation_id == id {
                    keys.push(entry.key);
                    if keys.len() == 2 {
                        return Ok(keys);
                    }
                }
            }
            let Some(next) = page.next_cursor else {
                return Ok(keys);
            };
            cursor = Some(next);
        }
    }

    #[cfg(feature = "target-esp")]
    fn check_search_lookup_permission(&self, _view: TranscriptReplayView) -> Result<()> {
        self.ensure_visible(
            "query.transcript.search",
            self.capabilities().transcript_search,
        )
    }

    #[cfg(feature = "target-esp")]
    pub fn list_conversations_in_range(
        &self,
        _request: MemoryConversationListRequest,
        _range: crate::TranscriptUtcRange,
    ) -> Result<crate::MemoryConversationListReport> {
        self.ensure_visible(
            "query.transcript.activity",
            self.capabilities().transcript_activity,
        )?;
        Err(crate::Error::capability_unavailable(
            "transcript_activity",
            "query.transcript.activity",
            bm_core::CapabilityUnavailableReason::ForbiddenByProfile,
        ))
    }
}
