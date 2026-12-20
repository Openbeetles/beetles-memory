//! A durable cursor over an authorized Transcript prefix. Appending a suffix
//! preserves the disclosure generation. Source changes and publication share
//! the lifecycle writer's gate, which is never held across a host model call.
use super::{
    governance_maint::NS_GOV_JOB,
    soul_ops::bare_hex_sha256,
    store::{CompactEspStore, CompactMutation},
    transcript_head::Head,
    MemoryRuntime,
};
use bm_core::memory::{
    ConversationCompactionFold, ConversationCompactionModel, ConversationKey,
    MemoryConversationCompactionReport, MemoryConversationCompactionRequest, MemoryMutationEffect,
    MemoryMutationReceipt, PostTurnGovernanceIdentityV2, PostTurnGovernanceJob,
    TranscriptCompactionCheckpoint, TranscriptTurnRecord,
};
use bm_core::{Error, Result};
mod recent_summary;

const STAGE: &str = "conversation_compaction";
const CHECKPOINT: &str = "tx_compact";
const GOVERNANCE_SOURCE: &str = "tx_compact_gov";

fn conflict() -> Error {
    Error::conflict(STAGE, "compaction_source_or_checkpoint_changed")
}

struct Prefix {
    generation: u64,
    revision: u64,
    checkpoint: Option<Box<TranscriptCompactionCheckpoint>>,
}

enum Start {
    Replay(Box<MemoryConversationCompactionReport>),
    Prefix(Prefix),
}

struct GovernanceSource {
    identity: PostTurnGovernanceIdentityV2,
    sequence: u64,
    digest: String,
    candidates: Vec<String>,
    tool_count: u32,
}

struct Prepared {
    checkpoint: Option<Box<TranscriptCompactionCheckpoint>>,
    governance_sequence: Option<u64>,
    now: u64,
}

// The fold may simultaneously own the previous checkpoint's clone, a growing
// UTF-8 summary, a scrubbed/reformatted result and the 2 KiB dialogue batch.
// A quarter of the caller's read window is the UTF-8 byte budget for one
// summary. The remaining heap still pays the page reader and decoded turn.
struct FoldLimits {
    chars: usize,
    held: usize,
    largest: usize,
}

impl MemoryRuntime {
    pub fn compact_conversation(
        &self,
        request: MemoryConversationCompactionRequest,
    ) -> Result<MemoryConversationCompactionReport> {
        Ok(*self.compact_prefix(request, None)?)
    }

    pub fn compact_conversation_with_model(
        &self,
        request: MemoryConversationCompactionRequest,
        model: &mut dyn ConversationCompactionModel,
    ) -> Result<MemoryConversationCompactionReport> {
        Ok(*self.compact_prefix(request, Some(model))?)
    }

    pub(super) fn projection_conversation_key(&self) -> Result<ConversationKey> {
        ConversationKey::new(
            &self.config.memory_space_id,
            &self.config.scope.channel,
            self.config.scope.conversation_id_or_chat_id(),
        )
    }

    fn authorize_compaction(&self, req: &MemoryConversationCompactionRequest) -> Result<()> {
        self.ensure_visible(STAGE, self.capabilities.transcript_compact)?;
        self.ensure_visible(STAGE, self.capabilities.projection)?;
        req.validate_for(
            &self.config.memory_space_id,
            &self.config.subject_id,
            &self.config.scoped_runtime.actor_subject_id,
        )?;
        if !self.procedural_subject_active() || req.key.channel_id != self.config.scope.channel {
            return Err(Error::config_code(STAGE, "compaction_scope_not_authorized"));
        }
        Ok(())
    }

    fn summary_key(&self, key: &ConversationKey) -> String {
        bare_hex_sha256(
            "esp_transcript_summary",
            &[self.owner_key().as_bytes(), self.head_key(key).as_bytes()],
        )
    }

    fn read_checkpoint(
        &self,
        key: &ConversationKey,
    ) -> Result<Option<Box<TranscriptCompactionCheckpoint>>> {
        let row = self
            .config
            .store
            .get_json_boxed::<TranscriptCompactionCheckpoint>(CHECKPOINT, &self.summary_key(key))?;
        if let Some(cp) = &row {
            cp.validate()?;
            if cp.key != *key || cp.mounted_subject_id != self.config.subject_id {
                return Err(Error::config_code(STAGE, "invalid_compaction_source_scope"));
            }
        }
        Ok(row)
    }

    pub(super) fn visible_checkpoint(
        &self,
        key: &ConversationKey,
    ) -> Result<Option<Box<TranscriptCompactionCheckpoint>>> {
        if !self.config.privacy_policy.prompt_projection_allowed
            || !self.procedural_subject_active()
        {
            return Ok(None);
        }
        Ok(self
            .read_checkpoint(key)?
            .filter(|cp| cp.relationship_id.as_deref() == self.active_continuity_relationship_id()))
    }

    fn check_source_mount(&self, turn: &TranscriptTurnRecord) -> Result<()> {
        if turn.session_chat_id != self.config.scope.chat_id
            || turn.mounted_relationship_id.as_deref() != self.active_continuity_relationship_id()
        {
            return Err(Error::config_code(STAGE, "compaction_scope_not_authorized"));
        }
        Ok(())
    }

    #[inline(never)]
    fn compaction_turn(
        &self,
        key: &ConversationKey,
        generation: u64,
        seq: u64,
        fold: Option<&FoldLimits>,
    ) -> Result<Box<TranscriptTurnRecord>> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        let _guard = self.config.store.transcript_guard()?;
        let head = self.read_head(key)?;
        if head.generation != generation {
            return Err(conflict());
        }
        let limit = match fold {
            Some(work) => self
                .config
                .store
                .compaction_record_budget(work.held, work.largest)?,
            None => usize::MAX,
        };
        let turn = self.read_sequence_with_limit(&head, seq, limit)?;
        self.check_source_mount(&turn)?;
        Ok(turn)
    }

    #[inline(never)]
    fn compact_prefix(
        &self,
        mut request: MemoryConversationCompactionRequest,
        model: Option<&mut dyn ConversationCompactionModel>,
    ) -> Result<Box<MemoryConversationCompactionReport>> {
        request.operation = request
            .operation
            .bind_runtime_subjects(self.scoped_runtime(), self.config.fact_partition.scope())?;
        let req = &request;
        self.authorize_compaction(req)?;
        if model.is_some()
            && !self
                .config
                .privacy_policy
                .governance_model_disclosure_allowed
        {
            return Err(Error::config_code(
                STAGE,
                "governance_model_disclosure_denied",
            ));
        }
        let intent = req.intent_digest()?;
        let prefix = match self.start_compaction(req, &intent)? {
            Start::Replay(report) => return Ok(report),
            Start::Prefix(prefix) => prefix,
        };
        let prepared = self.fold_prefix(req, model, &prefix)?;
        let governance = prepared
            .governance_sequence
            .map(|seq| self.compaction_governance_source(&req.key, prefix.generation, seq))
            .transpose()?;
        self.authorize_compaction(req)?;
        let _lease = self.ensure_active_runtime_budget_lease()?;
        let _guard = self.config.store.transcript_guard()?;
        let current = self.read_head(&req.key)?;
        if let Some(replay) = self.compaction_replay(req, &intent, &current)? {
            return Ok(replay);
        }
        if current.generation != prefix.generation
            || self.read_checkpoint(&req.key)? != prefix.checkpoint
        {
            return Err(conflict());
        }
        let (report, enqueued) = self.commit_compaction(req, &intent, prepared, governance)?;
        drop(_guard);
        if enqueued {
            self.notify_wake_sinks();
        }
        Ok(report)
    }

    #[inline(never)]
    fn start_compaction(
        &self,
        req: &MemoryConversationCompactionRequest,
        intent: &str,
    ) -> Result<Start> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        let _guard = self.config.store.transcript_guard()?;
        let head = self.read_head(&req.key)?;
        if req.through_sequence > head.effective_settled_last() {
            return Err(Error::config_code(STAGE, "compaction_prefix_out_of_range"));
        }
        self.check_source_mount(self.read_sequence(&head, req.through_sequence)?.as_ref())?;
        if let Some(replay) = self.compaction_replay(req, intent, &head)? {
            return Ok(Start::Replay(replay));
        }
        let previous = self.read_checkpoint(&req.key)?;
        if previous.as_ref().is_some_and(|cp| {
            cp.relationship_id.as_deref() != self.active_continuity_relationship_id()
                || cp.through_sequence > req.through_sequence
        }) {
            return Err(Error::config_code(
                STAGE,
                "compaction_checkpoint_scope_or_prefix_mismatch",
            ));
        }
        Ok(Start::Prefix(Prefix {
            generation: head.generation,
            revision: head.revision,
            checkpoint: previous,
        }))
    }

    #[inline(never)]
    fn fold_prefix(
        &self,
        req: &MemoryConversationCompactionRequest,
        mut model: Option<&mut dyn ConversationCompactionModel>,
        prefix: &Prefix,
    ) -> Result<Prepared> {
        let after = prefix
            .checkpoint
            .as_ref()
            .map_or(0, |cp| cp.through_sequence);
        let work = self.fold_limits(prefix)?;
        let mut fold = ConversationCompactionFold::new(prefix.checkpoint.as_deref());
        fold.limit_summary_chars(work.chars);
        let can_govern = req.request_governance
            && self
                .config
                .privacy_policy
                .governance_model_disclosure_allowed;
        let mut governance_sequence = None;
        for seq in (after..req.through_sequence).map(|n| n + 1) {
            let turn = self.compaction_turn(&req.key, prefix.generation, seq, Some(&work))?;
            if can_govern
                && ConversationCompactionFold::source_accepts_durable_governance(&turn, false)
            {
                governance_sequence = Some(seq);
            }
            // Compact ESP has no authority for retaining external visual evidence.
            fold.observe(&turn, false, &mut model)?;
        }
        if can_govern && governance_sequence.is_none() {
            for seq in (1..=after).rev() {
                let turn = self.compaction_turn(&req.key, prefix.generation, seq, Some(&work))?;
                if ConversationCompactionFold::source_accepts_durable_governance(&turn, false) {
                    governance_sequence = Some(seq);
                    break;
                }
            }
        }
        fold.flush(&mut model)?;
        let now = self.config.clock.now_secs().max(1);
        let next = if after == req.through_sequence {
            None
        } else {
            Some(self.finish_fold(fold, &req.key, prefix.revision, now)?)
        };
        Ok(Prepared {
            checkpoint: next,
            governance_sequence,
            now,
        })
    }

    #[inline(never)]
    fn fold_limits(&self, prefix: &Prefix) -> Result<FoldLimits> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        let window = self.config.store.read_output_budget()?;
        let prior = prefix
            .checkpoint
            .as_ref()
            .map_or(0, |p| p.summary.capacity());
        // Each summary character reserves four UTF-8 bytes in four live
        // buffers. Keep another two 2 KiB batches free for dialogue and scrub.
        let chars = (window.saturating_sub(2 * prior) / 16)
            .saturating_sub(256)
            .min(bm_core::memory::SESSION_SUMMARY_MAX_LEN);
        if chars == 0 {
            return Err(Error::config_code(
                "store_medium_capacity",
                "insufficient_compaction_working_set",
            ));
        }
        let work = FoldLimits {
            chars,
            held: window,
            largest: 8 * chars,
        };
        self.config
            .store
            .compaction_record_budget(work.held, work.largest)?;
        Ok(work)
    }

    #[inline(never)]
    fn finish_fold(
        &self,
        fold: ConversationCompactionFold,
        key: &ConversationKey,
        revision: u64,
        now: u64,
    ) -> Result<Box<TranscriptCompactionCheckpoint>> {
        Ok(Box::new(fold.finish(
            key.clone(),
            self.config.subject_id.clone(),
            self.active_continuity_relationship_id().map(str::to_owned),
            revision,
            now,
        )?))
    }

    #[inline(never)]
    fn compaction_replay(
        &self,
        req: &MemoryConversationCompactionRequest,
        intent: &str,
        head: &Head,
    ) -> Result<Option<Box<MemoryConversationCompactionReport>>> {
        let Some(receipt) = self.config.store.read_mor_receipt(&req.operation)? else {
            return Ok(None);
        };
        receipt.classify_replay(&req.operation, intent)?;
        let mut governance_requested = false;
        if req.request_governance
            && self
                .config
                .privacy_policy
                .governance_model_disclosure_allowed
            && self
                .visible_checkpoint(&req.key)?
                .is_some_and(|p| p.through_sequence >= req.through_sequence)
        {
            if let Some(seq) = self
                .config
                .store
                .get_json::<u64>(GOVERNANCE_SOURCE, &req.operation.storage_key())?
            {
                if seq == 0 || seq > req.through_sequence {
                    return Err(Error::config_code(
                        STAGE,
                        "invalid_compaction_governance_source",
                    ));
                }
                let turn = self.read_sequence(head, seq)?;
                self.check_source_mount(&turn)?;
                governance_requested =
                    ConversationCompactionFold::source_accepts_durable_governance(&turn, false);
            }
        }
        Ok(Some(Box::new(MemoryConversationCompactionReport {
            through_sequence: req.through_sequence,
            replayed: true,
            governance_requested,
            receipt,
        })))
    }

    #[inline(never)]
    fn commit_compaction(
        &self,
        req: &MemoryConversationCompactionRequest,
        intent: &str,
        prepared: Prepared,
        governance: Option<Box<GovernanceSource>>,
    ) -> Result<(Box<MemoryConversationCompactionReport>, bool)> {
        let next = prepared.checkpoint.as_deref();
        let gov_sequence = prepared.governance_sequence;
        let now = prepared.now;
        let mut rows = Vec::new();
        if let Some(checkpoint) = next {
            rows.push(CompactEspStore::put_json_serialized(
                CHECKPOINT,
                &self.summary_key(&req.key),
                checkpoint,
            )?);
        }
        let mut changed = rows.len();
        let mut enqueued = false;
        if let Some(source) = governance {
            let seq = source.sequence;
            if let Some(row) = self.compaction_governance_record(source, now)? {
                rows.push(row);
                changed += 1;
                enqueued = true;
            }
            rows.push(CompactEspStore::put_json_serialized(
                GOVERNANCE_SOURCE,
                &req.operation.storage_key(),
                &seq,
            )?);
        }
        let plan = format!(
            "sha256:{}",
            bare_hex_sha256(
                "esp_transcript_compaction_effect",
                &[
                    intent.as_bytes(),
                    &req.through_sequence.to_be_bytes(),
                    next.map_or("", |p| p.source_digest.as_str()).as_bytes(),
                    next.map_or("", |p| p.summary_digest.as_str()).as_bytes(),
                    &gov_sequence.unwrap_or(0).to_be_bytes()
                ]
            )
        );
        let id = format!(
            "sha256:{}",
            bare_hex_sha256(
                "esp_transcript_compaction_transaction",
                &[req.operation.storage_key().as_bytes(), plan.as_bytes()]
            )
        );
        let receipt = MemoryMutationReceipt::new(
            req.operation.clone(),
            intent,
            plan,
            &id,
            if changed == 0 {
                MemoryMutationEffect::Noop
            } else {
                MemoryMutationEffect::Changed
            },
            changed,
            now,
        )?;
        rows.push(CompactEspStore::build_mor_record(&req.operation, &receipt)?);
        self.config.store.commit_records(&id, rows, Vec::new())?;
        Ok((
            Box::new(MemoryConversationCompactionReport {
                through_sequence: req.through_sequence,
                replayed: false,
                governance_requested: gov_sequence.is_some(),
                receipt,
            }),
            enqueued,
        ))
    }

    #[inline(never)]
    fn compaction_governance_source(
        &self,
        key: &ConversationKey,
        generation: u64,
        seq: u64,
    ) -> Result<Box<GovernanceSource>> {
        let turn = self.compaction_turn(key, generation, seq, None)?;
        let id = PostTurnGovernanceIdentityV2::new(
            &key.memory_space_id,
            &self.config.subject_id,
            &key.channel_id,
            &turn.session_chat_id,
            &key.conversation_id,
            &turn.turn_id,
        )?;
        let source = self
            .receipt(key, &turn.turn_id)?
            .filter(|r| r.sequence == seq)
            .ok_or_else(conflict)?;
        let tool_count = turn
            .learning_evidence
            .as_ref()
            .map_or(0, |e| e.tool_call_count);
        Ok(Box::new(GovernanceSource {
            identity: id,
            sequence: seq,
            digest: source.digest,
            candidates: turn.candidate_ids,
            tool_count,
        }))
    }

    #[inline(never)]
    fn compaction_governance_record(
        &self,
        source: Box<GovernanceSource>,
        now: u64,
    ) -> Result<Option<CompactMutation>> {
        let job_key = self.governance_job_key(&source.identity.job_id());
        if let Some(job) = self
            .config
            .store
            .get_json_boxed::<PostTurnGovernanceJob>(NS_GOV_JOB, &job_key)?
        {
            if job.identity != source.identity
                || job.transcript_sequence != source.sequence
                || job.transcript_digest != source.digest
            {
                return Err(Error::config_code(
                    STAGE,
                    "compaction_governance_source_conflict",
                ));
            }
            return Ok(None);
        }
        let job = self.create_pending_gov_job_boxed(
            source.identity,
            source.sequence,
            source.digest,
            source.candidates,
            source.tool_count,
            now,
        )?;
        CompactEspStore::put_json_serialized(NS_GOV_JOB, &job_key, &*job).map(Some)
    }

    pub(super) fn retract_compaction(
        &self,
        key: &ConversationKey,
        affected: Option<u64>,
        rows: &mut Vec<CompactMutation>,
    ) -> Result<()> {
        if self
            .read_checkpoint(key)?
            .is_some_and(|cp| affected.is_none_or(|n| n <= cp.through_sequence))
        {
            rows.push(CompactMutation::DeleteJson {
                namespace: CHECKPOINT.into(),
                key: self.summary_key(key),
            });
        }
        Ok(())
    }
}
