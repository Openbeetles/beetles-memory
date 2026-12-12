use super::*;
use crate::runtime::esp_compact::turn_transcript_ops::NS_SESS_SUM;
use crate::store_internal::event::MemoryStoreEventKind;
use bm_core::llm::{LlmClient, LlmHttpClient, Message, ToolChoicePolicy};
use bm_core::memory::TranscriptReplayView;
use bm_core::util::{scrub_credentials, truncate_content_to_max};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct RecentSummary {
    sequence: u64,
    relationship_id: Option<String>,
    text: String,
}

impl MemoryRuntime {
    /// Automatic refresh summarizes just the latest authorized turn. Only an
    /// explicit checkpoint can establish a contiguous prefix for projection.
    pub(in super::super) fn projected_summary(
        &self,
        key: &ConversationKey,
    ) -> Result<(u64, Option<String>)> {
        if !self.config.privacy_policy.prompt_projection_allowed
            || !self.procedural_subject_active()
        {
            return Ok((0, None));
        }
        if let Some(checkpoint) = self.visible_checkpoint(key)? {
            return Ok((checkpoint.through_sequence, Some(checkpoint.summary)));
        }
        let automatic = self
            .config
            .store
            .get_json::<RecentSummary>(NS_SESS_SUM, &self.summary_key(key))?;
        Ok((
            0,
            automatic
                .filter(|s| {
                    s.relationship_id.as_deref() == self.active_continuity_relationship_id()
                })
                .map(|s| s.text),
        ))
    }

    pub(super) fn retract_maintenance_summary(
        &self,
        key: &ConversationKey,
        affected: Option<u64>,
        rows: &mut Vec<CompactMutation>,
    ) -> Result<()> {
        let address = self.summary_key(key);
        if self
            .config
            .store
            .get_json::<RecentSummary>(NS_SESS_SUM, &address)?
            .is_some_and(|s| affected.is_none_or(|seq| seq == s.sequence))
        {
            rows.push(CompactMutation::DeleteJson {
                namespace: NS_SESS_SUM.into(),
                key: address,
            });
        }
        Ok(())
    }

    #[inline(never)]
    pub(in super::super) fn refresh_authorized_summary(
        &self,
        http: &mut dyn LlmHttpClient,
        llm: &dyn LlmClient,
    ) -> Result<bool> {
        if !self.config.privacy_policy.prompt_projection_allowed
            || !self
                .config
                .privacy_policy
                .governance_model_disclosure_allowed
            || !self.procedural_subject_active()
        {
            return Ok(false);
        }
        let key = self.projection_conversation_key()?;
        let (generation, sequence, dialogue) = {
            let _guard = self.config.store.transcript_guard()?;
            let head = self.read_head(&key)?;
            if head.last == 0
                || self
                    .visible_checkpoint(&key)?
                    .is_some_and(|p| p.through_sequence >= head.last)
            {
                return Ok(false);
            }
            let turn = self.read_sequence(&head, head.last)?;
            if self.check_source_mount(&turn).is_err()
                || !ConversationCompactionFold::source_accepts_durable_governance(&turn, false)
            {
                return Ok(false);
            }
            let mut dialogue = String::new();
            for message in turn.visible_session_messages(TranscriptReplayView::ModelContext) {
                let room = 2048usize.saturating_sub(dialogue.len() + message.role.len() + 3);
                if room == 0 {
                    break;
                }
                let text = scrub_credentials(&message.content);
                let mut end = room.min(text.len());
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                dialogue.push_str(&message.role);
                dialogue.push_str(": ");
                dialogue.push_str(&text[..end]);
                dialogue.push('\n');
            }
            (head.generation, head.last, dialogue)
        };
        if dialogue.is_empty() {
            return Ok(false);
        }
        let reply = llm.chat(
            http,
            "Summarize the authorized recent conversation concisely or return null.",
            &[Message {
                role: std::borrow::Cow::Borrowed("user"),
                content: dialogue,
            }],
            None,
            ToolChoicePolicy::Auto,
        )?;
        let text = reply.content.trim();
        if text.is_empty()
            || text == "null"
            || text.len() > 4 * bm_core::memory::SESSION_SUMMARY_MAX_LEN
        {
            return Ok(false);
        }
        let summary = RecentSummary {
            sequence,
            relationship_id: self.active_continuity_relationship_id().map(str::to_owned),
            text: truncate_content_to_max(
                &scrub_credentials(text),
                bm_core::memory::SESSION_SUMMARY_MAX_LEN,
            )
            .into_owned(),
        };
        let _guard = self.config.store.transcript_guard()?;
        let head = self.read_head(&key)?;
        if head.generation != generation || head.last != sequence {
            return Err(conflict());
        }
        let address = self.summary_key(&key);
        let record = CompactEspStore::put_json_serialized(NS_SESS_SUM, &address, &summary)?;
        let event = self.make_store_event(
            "maint-sum",
            MemoryStoreEventKind::MemoryWrite,
            NS_SESS_SUM,
            &address,
        );
        self.config.store.commit_records(
            "transcript-maintenance-summary",
            vec![record],
            vec![event],
        )?;
        Ok(true)
    }
}
