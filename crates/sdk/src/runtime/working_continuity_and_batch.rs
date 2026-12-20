use super::*;
use std::sync::atomic::AtomicBool;

use bm_core::memory::{
    distill_episodic_pulse_from_turn, effective_continuity_relationship_id,
    subject_working_continuity_key, SubjectWorkingContinuityV1, TranscriptLifecycleState,
    MAX_WORKING_CONTINUITY_PULSES_HOST, MAX_WORKING_CONTINUITY_SYSTEM_PULSES_HOST,
    SUBJECT_WORKING_CONTINUITY_NAMESPACE,
};

use crate::{
    MemoryBriefProjectionRequest, MemoryConsolidationReport, MemoryConsolidationState,
    MemoryProceduralLearningIntentReport, MemoryProjectionOutput, MemoryProjectionRequest,
    MemoryTurnBatchFinalizeReport, MemoryTurnBatchFinalizeRequest, MemoryTurnFinalizeRequest,
};

const MAX_HOST_BATCH_FINALIZE_TURNS: usize = 64;
const MAX_HOST_WORKING_CONTINUITY_CHARS: usize = 960;

impl MemoryRuntime {
    pub fn project_brief(
        &self,
        request: MemoryBriefProjectionRequest,
    ) -> Result<MemoryProjectionOutput> {
        self.project_brief_with_options(request, crate::MemoryProjectionOptions::default())
    }

    pub fn project_brief_with_options(
        &self,
        request: MemoryBriefProjectionRequest,
        options: crate::MemoryProjectionOptions<'_>,
    ) -> Result<MemoryProjectionOutput> {
        let brief_spec = (
            request.max_episodic_pulses as usize,
            request.max_factual_items as usize,
            request.include_procedural_hints,
        );
        self.project_with_perception_host_and_brief(
            MemoryProjectionRequest {
                binding: request.binding,
                temporal_operation: request.temporal_operation,
                user_query: request.user_query,
                system_max_len: request.system_max_len,
                recent_messages_limit: 0,
                pressure: request.pressure,
                mode_input: request.mode_input,
                structured_query_facets: request.structured_query_facets,
                tool_registry_refs: if request.include_procedural_hints {
                    request.tool_registry_refs
                } else {
                    Vec::new()
                },
            },
            options.resolved_soul_selector(request.temporal_operation)?,
            options.perception_host,
            Some(brief_spec),
            options.external_grounded_snippets,
        )
    }

    pub(super) fn active_human_actor_id(&self) -> Option<&str> {
        let actor = self.config.scoped_runtime.actor_subject_id.as_str();
        let mounted = self.config.scoped_runtime.mounted_subject_id.as_str();
        (actor != mounted).then_some(actor)
    }

    pub(super) fn active_continuity_relationship_id(&self) -> Option<&str> {
        effective_continuity_relationship_id(
            &self.config.scoped_runtime.mounted_subject_id,
            &self.config.scope.channel,
            &self.config.scope.chat_id,
            self.config.scoped_runtime.relationship_scope.as_ref(),
        )
    }

    pub(super) fn record_working_continuity_pulse_after_turn(
        &self,
        turn: &CanonicalTurnDelta,
        sequence: u64,
    ) -> Result<bool> {
        let Some(store) = self.config.store_platform.as_ref() else {
            return Ok(false);
        };
        let key = ConversationKey::from_delta(&self.config.memory_space_id, turn)?;
        let rel_id = self.active_continuity_relationship_id();
        let now = self.config.clock.now_secs().max(1);
        let Some(mut pulse) = distill_episodic_pulse_from_turn(
            &key,
            turn,
            sequence,
            rel_id,
            now,
            self.subject_registry().learning_controls(self.subject_id()),
        ) else {
            return Ok(false);
        };
        if pulse.actor_speaker_id.as_deref() == Some("user") {
            if let Some(actor_id) = self.active_human_actor_id() {
                pulse.actor_speaker_id = Some(actor_id.to_owned());
            }
        }
        // A lifecycle transition can commit after the canonical append but before
        // this derived write. Fence both documents in the same transaction.
        let source_key = bm_core::memory::TranscriptTurnHeader::storage_key_for(
            &key,
            &self.config.subject_id,
            &turn.turn_id,
        );
        let Some(source) = store
            .read_json_docs_by_keys(
                crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                std::slice::from_ref(&source_key),
            )?
            .into_iter()
            .next()
        else {
            return Ok(false);
        };
        let header: Box<bm_core::memory::TranscriptTurnHeader> =
            bm_core::compact_runtime::json::from_value(source.value.clone())
                .map_err(|e| Error::config("subject_working_continuity", e.to_string()))?;
        if !header.turn_phase.is_settled()
            || !self.compaction_source_scope()?.permits_turn_header(&header)
            || header.key != key
            || header.turn_id != turn.turn_id
            || header.turn_seq != sequence
            || !header.permits_post_turn_learning()
            || header.canonical_turn_digest.as_deref()
                != Some(bm_core::memory::canonical_turn_learning_digest(turn)?.as_str())
        {
            return Ok(false);
        }
        let source_precondition = StoreJsonPrecondition::Exact {
            namespace:
                crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                    .into(),
            key: source_key,
            value: source.value,
        };
        let swc_key =
            subject_working_continuity_key(&self.config.memory_space_id, &self.config.subject_id);
        let existing_doc = store
            .read_json_docs_by_keys(
                SUBJECT_WORKING_CONTINUITY_NAMESPACE,
                std::slice::from_ref(&swc_key),
            )?
            .into_iter()
            .next();
        let (mut swc, precondition) = match existing_doc {
            Some(doc) => {
                let decoded: SubjectWorkingContinuityV1 =
                    bm_core::compact_runtime::json::from_value(doc.value.clone())
                        .map_err(|e| Error::config("subject_working_continuity", e.to_string()))?;
                (
                    decoded,
                    StoreJsonPrecondition::Exact {
                        namespace: SUBJECT_WORKING_CONTINUITY_NAMESPACE.to_owned(),
                        key: swc_key.clone(),
                        value: doc.value,
                    },
                )
            }
            None => (
                SubjectWorkingContinuityV1::new(
                    &self.config.memory_space_id,
                    &self.config.subject_id,
                ),
                StoreJsonPrecondition::Absent {
                    namespace: SUBJECT_WORKING_CONTINUITY_NAMESPACE.to_owned(),
                    key: swc_key.clone(),
                },
            ),
        };
        swc.record_pulse(
            pulse,
            MAX_WORKING_CONTINUITY_PULSES_HOST,
            MAX_WORKING_CONTINUITY_SYSTEM_PULSES_HOST,
        );
        swc.validate_contract()?;
        let next_val = bm_core::compact_runtime::json::to_value(&swc)
            .map_err(|e| Error::config("subject_working_continuity", e.to_string()))?;
        let budget = self.runtime_budget();
        let batch = StoreMutationBatch {
            transaction_id: format!("swc-{}:{}", key.conversation_id, turn.turn_id),
            operation: "subject_working_continuity.record".to_owned(),
            scope: self.memory_write_transaction_scope(),
            mutations: vec![StoreMutation::PutJson {
                namespace: SUBJECT_WORKING_CONTINUITY_NAMESPACE.to_owned(),
                key: swc_key.clone(),
                value: next_val,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: SUBJECT_WORKING_CONTINUITY_NAMESPACE.to_owned(),
                record_key: swc_key,
            }],
        };
        store.commit_governed_memory_transaction_with_blob_preconditions_and_runtime_budget(
            batch,
            &[precondition, source_precondition],
            &[],
            &budget,
        )?;
        Ok(true)
    }

    pub(super) fn load_subject_working_continuity(
        &self,
    ) -> Result<Option<SubjectWorkingContinuityV1>> {
        let Some(store) = self.config.store_platform.as_ref() else {
            return Ok(None);
        };
        let swc_key =
            subject_working_continuity_key(&self.config.memory_space_id, &self.config.subject_id);
        let Some(doc) = store
            .read_json_docs_by_keys(
                SUBJECT_WORKING_CONTINUITY_NAMESPACE,
                std::slice::from_ref(&swc_key),
            )?
            .into_iter()
            .next()
        else {
            return Ok(None);
        };
        let swc: SubjectWorkingContinuityV1 = bm_core::compact_runtime::json::from_value(doc.value)
            .map_err(|e| Error::config("subject_working_continuity", e.to_string()))?;
        self.visible_working_continuity(
            Some(swc),
            self.config.clock.now_secs(),
            None,
            &mut |ns, key| {
                Ok(store
                    .read_json_docs_by_keys(ns, &[key.to_owned()])?
                    .pop()
                    .map(|doc| doc.value))
            },
        )
    }

    /// Filter before computing both the system-event watermark and the rendered
    /// text. Projection supplies its pinned reader so all dependencies participate
    /// in the same read receipt as the ring.
    pub(super) fn visible_working_continuity(
        &self,
        swc: Option<SubjectWorkingContinuityV1>,
        now: u64,
        as_of: Option<u64>,
        read: &mut dyn FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
    ) -> Result<Option<SubjectWorkingContinuityV1>> {
        let Some(mut swc) = swc else { return Ok(None) };
        let Some(store) = self.config.store_platform.as_ref() else {
            return Ok(None);
        };
        let scope = self.compaction_source_scope()?;
        let rel = self.active_continuity_relationship_id();
        let actor = self.active_human_actor_id();
        'pulses: for p in std::mem::take(&mut swc.pulses) {
            if as_of.is_some_and(|cutoff| p.observed_at > cutoff)
                || !p.permits_disclosure_to(actor, rel, true)
            {
                continue;
            }
            let key = ConversationKey::new(
                self.config.memory_space_id.clone(),
                p.source_channel_id.clone(),
                p.source_conversation_id.clone(),
            )?;
            let address = bm_core::memory::TranscriptTurnHeader::storage_key_for(
                &key,
                &self.config.subject_id,
                &p.source_turn_id,
            );
            let Some(value) = read(
                crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                &address,
            )?
            else {
                continue;
            };
            let rec: Box<bm_core::memory::TranscriptTurnHeader> =
                bm_core::compact_runtime::json::from_value(value)
                    .map_err(|e| Error::config("subject_working_continuity", e.to_string()))?;
            let Some(source) = rec.source_scope.as_deref() else {
                continue;
            };
            if !rec.turn_phase.is_settled()
                || rec.lifecycle_state != TranscriptLifecycleState::Active
                || !rec.permits_post_turn_learning()
                || rec.key != key
                || rec.turn_id != p.source_turn_id
                || rec.turn_seq != p.source_sequence
                || !source.permits_turn_header(&rec)
                || !scope.same_account(source)
                || effective_continuity_relationship_id(
                    &rec.mounted_subject_id,
                    &rec.key.channel_id,
                    &rec.session_chat_id(),
                    source.relationship(),
                ) != rel
            {
                continue;
            }
            for usage in &rec.perception_source_uses {
                if !self.visual_sdk_profile_supported()
                    || !crate::store_internal::compaction::compaction_visual_authority_with_reader(
                        &usage.source,
                        store.capacity().kv_max_entries,
                        now,
                        &mut Vec::new(),
                        read,
                    )?
                {
                    continue 'pulses;
                }
            }
            swc.pulses.push(p);
        }
        Ok(Some(swc))
    }

    pub(super) fn render_working_continuity_prose_from(
        &self,
        swc: Option<SubjectWorkingContinuityV1>,
        include_same_conversation: bool,
        runtime_private_allowed: bool,
        max_pulses: usize,
        max_chars: usize,
    ) -> Result<Option<String>> {
        if !runtime_private_allowed || max_pulses == 0 {
            return Ok(None);
        }
        let Some(swc) = swc else { return Ok(None) };
        let rel_id = self.active_continuity_relationship_id();
        Ok(swc.render_continuity_prose(
            &self.config.scope.channel,
            self.config.scope.conversation_id_or_chat_id(),
            include_same_conversation,
            self.active_human_actor_id(),
            rel_id,
            runtime_private_allowed,
            max_pulses,
            max_chars.min(MAX_HOST_WORKING_CONTINUITY_CHARS),
        ))
    }

    pub fn finalize_turn_batch(
        &self,
        request: MemoryTurnBatchFinalizeRequest,
    ) -> Result<MemoryTurnBatchFinalizeReport> {
        if request.items.is_empty() || request.items.len() > MAX_HOST_BATCH_FINALIZE_TURNS {
            return Err(Error::invalid_input(
                "finalize_turn_batch",
                "batch turn count must be between 1 and 64",
            ));
        }
        let mut seen_ids = BTreeSet::new();
        for item in &request.items {
            if !seen_ids.insert(item.turn.turn_id.as_str()) {
                return Err(Error::invalid_input(
                    "finalize_turn_batch",
                    "duplicate turn_id inside finalize_turn_batch request",
                ));
            }
        }
        self.ensure_visible("write.turn", self.capabilities.write)?;
        let _lease = self.ensure_active_runtime_budget_lease()?;
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config("finalize_turn_batch", "transactional store is required")
        })?;
        let _ = self.resolve_current_governance_binding()?;
        // One logical timestamp for the batch. Never call a host clock while
        // the physical writer is held. Store admission checks its own expiry.
        let clock: Arc<dyn MemoryClock> = Arc::new(TurnBatchClock(self.config.clock.now_secs()));
        let events = Arc::new(BatchObservers::default());
        let mut visual = crate::perception::BatchPerception::begin(
            &self.perception,
            request.items.iter().map(|item| item.turn.turn_id.as_str()),
        )?;
        let result = store.with_atomic_write("finalize_turn_batch", |store| {
            let runtime = self.batch_runtime(store, visual.working.clone(), &events, clock)?;
            let report = runtime.finalize_batch_items(request)?;
            let conversation = runtime
                .last_conversation_id
                .into_inner()
                .unwrap_or_else(|e| e.into_inner());
            Ok((report, conversation))
        });
        if let Ok((_, conversation)) = &result {
            visual.commit();
            if let Some(id) = conversation {
                self.remember_committed_conversation_id(id);
            }
        }
        drop(visual);
        drop(_lease);
        let committed = result.is_ok();
        for event in events
            .audit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
        {
            if committed || !event.allowed {
                self.config.audit_sink.record(event);
            }
        }
        if committed && events.wake.load(Ordering::Relaxed) {
            self.notify_learning_wake_sinks();
        }
        result.map(|(report, _)| report)
    }

    // Offline maintenance must use the leased connection for every planner,
    // including graph and facet lookups which load through the runtime.
    pub(super) fn maintenance_runtime(&self, store: StorePlatform, now: u64) -> Result<Self> {
        self.batch_runtime(
            store,
            self.perception.clone(),
            &Arc::new(BatchObservers::default()),
            Arc::new(TurnBatchClock(now)),
        )
    }

    fn batch_runtime(
        &self,
        store: StorePlatform,
        perception: Arc<Mutex<crate::perception::RuntimePerceptionState>>,
        observers: &Arc<BatchObservers>,
        clock: Arc<dyn MemoryClock>,
    ) -> Result<Self> {
        let config = MemoryRuntimeConfig {
            long_term_memory_read_store: store
                .memory_space_long_term_memory_read_store(&self.config.memory_space_id)?,
            long_term_memory_control_store: store
                .memory_space_long_term_memory_control_read_store(&self.config.memory_space_id)?,
            platform: store.clone().into_arc(),
            store_platform: Some(store),
            audit_sink: observers.clone(),
            clock,
            ..self.config.clone()
        };
        let sink: Arc<dyn crate::MemoryLearningWakeSink> = observers.clone();
        Ok(Self {
            config,
            capabilities: self.capabilities.clone(),
            runtime_skill_materializer_resolver: self.runtime_skill_materializer_resolver,
            lifecycle: RuntimeLifecycleEngine,
            agent_tool_registries: Mutex::new(
                self.agent_tool_registries
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone(),
            ),
            last_conversation_id: Mutex::new(
                self.last_conversation_id
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone(),
            ),
            governance_current_binding: Arc::clone(&self.governance_current_binding),
            learning_wake_sinks: Mutex::new(vec![Arc::downgrade(&sink)]),
            last_idle_cycle_disposition: AtomicU8::new(
                self.last_idle_cycle_disposition
                    .load(std::sync::atomic::Ordering::Relaxed),
            ),
            perception,
        })
    }

    fn finalize_batch_items(
        &self,
        request: MemoryTurnBatchFinalizeRequest,
    ) -> Result<MemoryTurnBatchFinalizeReport> {
        let mut committed_count = 0usize;
        let mut replayed_count = 0usize;
        let mut turn_reports = Vec::with_capacity(request.items.len());
        let mut pulses_recorded = 0usize;
        let mut last_consolidation = MemoryConsolidationReport {
            state: MemoryConsolidationState::NotScheduled,
            job_id: None,
            reason: "batch_empty".to_owned(),
        };
        let mut last_procedural = MemoryProceduralLearningIntentReport {
            state: MemoryConsolidationState::NotScheduled,
            job_id: None,
            reason: "batch_empty".to_owned(),
        };
        let mut last_lifecycle = None;
        for item in request.items {
            let mut recorded = false;
            let out = self.finalize_turn_tracking_pulse(
                None,
                None,
                MemoryTurnFinalizeRequest {
                    turn: item.turn,
                    learning: item.learning,
                    pressure: request.pressure,
                    mode_input: request.mode_input,
                },
                None,
                &mut recorded,
            )?;
            pulses_recorded += usize::from(recorded);
            if let Some(tx) = out.transcript_commit {
                if tx.committed {
                    committed_count += 1;
                } else {
                    replayed_count += 1;
                }
                turn_reports.push(tx);
            }
            if out.memory_consolidation.state != MemoryConsolidationState::NotScheduled
                || last_consolidation.job_id.is_none()
            {
                last_consolidation = out.memory_consolidation;
            }
            if out.procedural_learning.state != MemoryConsolidationState::NotScheduled
                || last_procedural.job_id.is_none()
            {
                last_procedural = out.procedural_learning;
            }
            last_lifecycle = Some(out.lifecycle_report);
        }
        Ok(MemoryTurnBatchFinalizeReport {
            committed_count,
            replayed_count,
            turn_reports,
            working_continuity_pulses_recorded: pulses_recorded,
            memory_consolidation: last_consolidation,
            procedural_learning: last_procedural,
            lifecycle_report: last_lifecycle.expect("non-empty batch"),
        })
    }
}

struct TurnBatchClock(u64);

impl MemoryClock for TurnBatchClock {
    fn now_secs(&self) -> u64 {
        self.0
    }
}

#[derive(Default)]
struct BatchObservers {
    audit: Mutex<Vec<MemoryAuditEvent>>,
    wake: AtomicBool,
}

impl MemoryAuditSink for BatchObservers {
    fn record(&self, event: MemoryAuditEvent) {
        self.audit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(event);
    }
}

impl crate::MemoryLearningWakeSink for BatchObservers {
    fn wake(&self) {
        self.wake.store(true, Ordering::Relaxed);
    }
}
