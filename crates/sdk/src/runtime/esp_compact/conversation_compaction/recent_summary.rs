use super::*;
use crate::store_internal::event::MemoryStoreEventKind;
use bm_core::llm::{LlmClient, LlmHttpClient, Message, ToolChoicePolicy};

struct MaintenanceLlmModel<'a> {
    http: &'a mut dyn LlmHttpClient,
    llm: &'a dyn LlmClient,
}

impl ConversationCompactionModel for MaintenanceLlmModel<'_> {
    fn summarize(&mut self, previous_summary: &str, dialogue: &str) -> Result<String> {
        let prompt = if previous_summary.is_empty() {
            dialogue.to_owned()
        } else {
            format!("Previous summary:\n{previous_summary}\n\nNew dialogue:\n{dialogue}")
        };
        let reply = self.llm.chat(
            self.http,
            "Summarize the authorized conversation prefix concisely or return null.",
            &[Message {
                role: std::borrow::Cow::Borrowed("user"),
                content: prompt,
            }],
            None,
            ToolChoicePolicy::Auto,
        )?;
        Ok(reply.content.trim().to_owned())
    }
}

impl MemoryRuntime {
    /// Unified compaction checkpoint projection (replaces retired `sess_sum`).
    pub(in super::super) fn projected_summary(
        &self,
        key: &ConversationKey,
    ) -> Result<(u64, Option<String>)> {
        if !self.config.privacy_policy.prompt_projection_allowed
            || !self.procedural_subject_active()
        {
            return Ok((0, None));
        }
        Ok(match self.visible_checkpoint(key)? {
            Some(checkpoint) => (checkpoint.through_sequence, Some(checkpoint.summary)),
            None => (0, None),
        })
    }

    /// Incrementally folds `prev.through_sequence + 1 ..= head.effective_settled_last()`
    /// into the single `tx_compact` checkpoint without crossing any `Open` turn.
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
        let (generation, revision, through, previous) = {
            let _guard = self.config.store.transcript_guard()?;
            let head = self.read_head(&key)?;
            let settled = head.effective_settled_last();
            if settled == 0 {
                return Ok(false);
            }
            let prev = self.visible_checkpoint(&key)?;
            if prev.as_ref().is_some_and(|p| p.through_sequence >= settled) {
                return Ok(false);
            }
            (head.generation, head.revision, settled, prev)
        };
        let prefix = Prefix {
            generation,
            revision,
            checkpoint: previous,
        };
        let work = self.fold_limits(&prefix)?;
        let after = prefix
            .checkpoint
            .as_ref()
            .map_or(0, |cp| cp.through_sequence);
        let mut fold = ConversationCompactionFold::new(prefix.checkpoint.as_deref());
        fold.limit_summary_chars(work.chars);
        let mut model = MaintenanceLlmModel { http, llm };
        let mut model_opt: Option<&mut dyn ConversationCompactionModel> = Some(&mut model);
        let mut any_eligible = false;
        for seq in (after + 1)..=through {
            let turn = self.compaction_turn(&key, generation, seq, Some(&work))?;
            if ConversationCompactionFold::source_accepts_durable_governance(&turn, false) {
                any_eligible = true;
            }
            fold.observe(&turn, false, &mut model_opt)?;
        }
        if !any_eligible {
            return Ok(false);
        }
        fold.flush(&mut model_opt)?;
        let now = self.config.clock.now_secs().max(1);
        let checkpoint = self.finish_fold(fold, &key, revision, now)?;
        let trimmed = checkpoint.summary.trim();
        if trimmed.is_empty() || trimmed == "null" {
            return Ok(false);
        }
        let _guard = self.config.store.transcript_guard()?;
        let head = self.read_head(&key)?;
        if head.generation != generation || head.effective_settled_last() < through {
            return Err(conflict());
        }
        let address = self.summary_key(&key);
        let record = CompactEspStore::put_json_serialized(CHECKPOINT, &address, &*checkpoint)?;
        let event = self.make_store_event(
            "maint-compact",
            MemoryStoreEventKind::MemoryWrite,
            CHECKPOINT,
            &address,
        );
        self.config.store.commit_records(
            "transcript-maintenance-compaction",
            vec![record],
            vec![event],
        )?;
        Ok(true)
    }
}
