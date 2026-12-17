use super::*;
#[allow(unused_imports)]
use bm_core::compact_runtime::CompactSortExt;
#[allow(unused_imports)]
use bm_core::memory::{
    plan_visual_long_term_draft, PerceptionEpisodeSourceRef, VisualLongTermDraft,
};

#[derive(Clone, Copy)]
pub(super) struct LongTermSourceContext<'a> {
    registry: &'a bm_core::memory::SubjectRegistry,
    runtime: &'a bm_core::memory::SubjectScopedRuntime,
    pub platform: Option<&'a StorePlatform>,
    pub memory_space_id: &'a str,
    pub mounted_subject_id: &'a str,
    pub mounted_relationship_id: Option<&'a str>,
    chat_id: &'a str,
    pub admitted_turn: Option<&'a TranscriptTurnRecord>,
}

impl MemoryRuntime {
    pub(super) fn long_term_sources<'a>(
        &'a self,
        admitted_turn: Option<&'a TranscriptTurnRecord>,
    ) -> LongTermSourceContext<'a> {
        let runtime = &self.config.scoped_runtime;
        LongTermSourceContext {
            registry: &self.config.subject_registry,
            runtime,
            platform: self.config.store_platform.as_ref(),
            memory_space_id: &self.config.memory_space_id,
            mounted_subject_id: &runtime.mounted_subject_id,
            mounted_relationship_id: runtime
                .relationship_scope
                .as_ref()
                .map(|scope| scope.relationship_id.as_str()),
            // Queued learning follows the admitted turn, not a worker's foreground chat.
            chat_id: admitted_turn.map_or(self.config.scope.chat_id.as_str(), |turn| {
                turn.session_chat_id.as_str()
            }),
            admitted_turn,
        }
    }
}

impl LongTermSourceContext<'_> {
    pub(super) fn require_chat(
        &self,
        scope: LongTermMemorySourceScope,
        source_chat_id: Option<&str>,
    ) -> Result<()> {
        if !scope.permits_chat(source_chat_id, self.chat_id) {
            return Err(Error::config_code(
                "long_term_source_authority",
                "chat_scope_mismatch",
            ));
        }
        Ok(())
    }

    pub(super) fn plan_control_mutation(
        &self,
        store: &dyn LongTermMemoryReadStore,
        control_store: &dyn LongTermMemoryControlReadStore,
        request: CoreLongTermMemoryControlMutationRequest,
    ) -> Result<bm_core::memory::LongTermMemoryControlMutationPlan> {
        // Commits check staged owners. Previews have no staged owners, so
        // check the proposed successor or its exact inherited chat here.
        // Correct always retains the governed predecessor’s scope in Core.
        let mut inherits_chat = false;
        if request.dry_run {
            match &request.operation {
                MemoryLongTermMutation::Supersede { replacement, .. }
                    if replacement.source_chat_id.is_some() =>
                {
                    self.require_chat(
                        replacement.resolved_source_scope(),
                        replacement.source_chat_id.as_deref(),
                    )?;
                }
                MemoryLongTermMutation::ChangeScope {
                    source_scope: LongTermMemorySourceScope::Chat,
                    ..
                } => inherits_chat = true,
                _ => {}
            }
        }
        let plan = plan_long_term_memory_control_mutation(store, control_store, request)?;
        if inherits_chat {
            for affected in &plan.report.affected_records {
                let current = store
                    .get(&affected.record_id)?
                    .filter(|entry| entry.owner_revision == affected.previous_owner_revision)
                    .ok_or_else(|| {
                        Error::conflict("long_term_control_plan", "stale_chat_preview")
                    })?;
                self.require_chat(
                    LongTermMemorySourceScope::Chat,
                    current.source_chat_id.as_deref(),
                )?;
            }
        }
        Ok(plan)
    }

    fn load_perception_observation(
        &self,
        source: &PerceptionEpisodeSourceRef,
        preconditions: &mut Vec<StoreJsonPrecondition>,
    ) -> Result<(
        bm_core::memory::VisualObservation,
        bm_core::memory::PerceptionSourceKind,
    )> {
        let platform = self.platform.ok_or_else(|| {
            Error::config(
                "long_term_perception_source",
                "episode Store owner is required",
            )
        })?;
        platform.load_durable_perception_observation_for_long_term(
            source,
            self.memory_space_id,
            self.mounted_subject_id,
            self.mounted_relationship_id,
            preconditions,
        )
    }

    #[cfg(feature = "target-esp")]
    pub(super) fn admit_governed_evidence_refs(
        &self,
        refs: &[bm_core::memory::GovernedOwnerRevisionRef],
        _subject_visibility: &bm_core::memory::MemorySubjectVisibilityPolicy,
        _preconditions: &mut Vec<StoreJsonPrecondition>,
    ) -> Result<Vec<bm_core::memory::GovernedOwnerRevisionRef>> {
        if refs.is_empty() {
            return Ok(Vec::new());
        }
        Err(Error::config_code(
            "long_term_governed_evidence",
            "unsupported_plane_on_esp",
        ))
    }

    #[cfg(not(feature = "target-esp"))]
    pub(super) fn admit_governed_evidence_refs(
        &self,
        refs: &[bm_core::memory::GovernedOwnerRevisionRef],
        subject_visibility: &bm_core::memory::MemorySubjectVisibilityPolicy,
        preconditions: &mut Vec<StoreJsonPrecondition>,
    ) -> Result<Vec<bm_core::memory::GovernedOwnerRevisionRef>> {
        use bm_core::memory::{
            evidence_document_visible_to_subject, scoped_governed_evidence_document_key,
            validate_governed_evidence_document, EvidenceDocumentScope, GovernedEvidenceDocument,
            GovernedMemoryOwnerPlane, MemorySubjectVisibilityPolicy,
            MAX_LONG_TERM_GOVERNED_EVIDENCE_REFS,
        };
        if refs.is_empty() {
            return Ok(Vec::new());
        }
        if refs.len() > MAX_LONG_TERM_GOVERNED_EVIDENCE_REFS {
            return Err(Error::config(
                "long_term_governed_evidence",
                "long_term_governed_evidence_budget_exceeded",
            ));
        }
        let platform = self.platform.ok_or_else(|| {
            Error::config(
                "long_term_governed_evidence",
                "evidence document Store owner is required",
            )
        })?;
        let mut normalized = refs.to_vec();
        normalized.compact_sort();
        normalized.dedup();
        for ev_ref in &normalized {
            if !ev_ref.is_valid()
                || ev_ref.owner_ref.owner_plane != GovernedMemoryOwnerPlane::EvidenceDocument
            {
                return Err(Error::config(
                    "long_term_governed_evidence",
                    "long_term_governed_evidence_ref_invalid",
                ));
            }
            let key = scoped_governed_evidence_document_key(
                self.memory_space_id,
                &ev_ref.owner_ref.owner_id,
            )?;
            let doc_entry = platform
                .read_json_docs_by_keys(
                    crate::store_internal::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                    std::slice::from_ref(&key),
                )?
                .into_iter()
                .next()
                .ok_or_else(|| {
                    Error::config(
                        "long_term_governed_evidence",
                        "long_term_governed_evidence_missing",
                    )
                })?;
            let raw = doc_entry.value;
            let doc: GovernedEvidenceDocument =
                bm_core::compact_runtime::json::from_value(raw.clone()).map_err(|_| {
                    Error::config(
                        "long_term_governed_evidence",
                        "long_term_governed_evidence_invalid",
                    )
                })?;
            if validate_governed_evidence_document(&doc).is_err() || doc.physical_key != key {
                return Err(Error::config(
                    "long_term_governed_evidence",
                    "long_term_governed_evidence_invalid",
                ));
            }
            if doc.memory_space_id != self.memory_space_id {
                return Err(Error::config(
                    "long_term_governed_evidence",
                    "long_term_governed_evidence_scope_mismatch",
                ));
            }
            if !evidence_document_visible_to_subject(
                doc.scope,
                doc.privacy,
                &doc.mounted_subject_id,
                doc.owner_incarnation,
                self.mounted_subject_id,
                self.registry
                    .active_ref(self.mounted_subject_id)?
                    .incarnation,
            ) {
                return Err(Error::config(
                    "long_term_governed_evidence",
                    "long_term_governed_evidence_not_visible",
                ));
            }
            if doc.scope == EvidenceDocumentScope::SubjectPrivate
                && !subject_visibility
                    .private_scope()
                    .is_some_and(|scope| scope.mounted().subject_id == doc.mounted_subject_id)
                && !matches!(
                    subject_visibility,
                    MemorySubjectVisibilityPolicy::OnlySubjects(ids)
                        if ids.len() == 1 && ids[0] == doc.mounted_subject_id
                )
            {
                return Err(Error::config(
                    "long_term_governed_evidence",
                    "long_term_governed_evidence_scope_visibility_mismatch",
                ));
            }
            if doc.owner_revision != ev_ref.owner_revision {
                return Err(Error::config(
                    "long_term_governed_evidence",
                    "long_term_governed_evidence_revision_mismatch",
                ));
            }
            merge_json_preconditions(
                preconditions,
                vec![json_precondition(
                    crate::store_internal::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                    &key,
                    Some(raw),
                )],
            )?;
        }
        Ok(normalized)
    }

    #[cfg(not(feature = "target-esp"))]
    pub(super) fn admit_visual_draft(
        &self,
        visual: &VisualLongTermDraft,
        preconditions: &mut Vec<StoreJsonPrecondition>,
    ) -> Result<PerceptionEpisodeSourceRef> {
        let (ref observation, source_kind) =
            self.load_perception_observation(&visual.source, preconditions)?;
        if observation.input_id != visual.observation_input_id {
            return Err(Error::config(
                "long_term_perception_source",
                "observation input differs from visual draft",
            ));
        }
        let expected = plan_visual_long_term_draft(observation, &visual.source, source_kind)?
            .ok_or_else(|| {
                Error::config(
                    "long_term_perception_source",
                    "visual fact policy rejected source",
                )
            })?;
        if expected != *visual {
            return Err(Error::config(
                "long_term_perception_source",
                "visual draft differs from governed episode",
            ));
        }
        Ok(visual.source.clone())
    }

    fn validate_direct_visual_entry_source(
        &self,
        entry: &LongTermMemoryEntry,
        source: &PerceptionEpisodeSourceRef,
        preconditions: &mut Vec<StoreJsonPrecondition>,
    ) -> Result<()> {
        let (ref observation, source_kind) =
            self.load_perception_observation(source, preconditions)?;
        let planned =
            plan_visual_long_term_draft(observation, source, source_kind)?.ok_or_else(|| {
                Error::config(
                    "long_term_perception_source",
                    "visual fact policy rejected source",
                )
            })?;
        let draft = &planned.draft;
        if entry.kind != draft.kind
            || entry.topic != draft.topic
            || entry.content != draft.content
            || entry.keywords != draft.keywords
            || entry.privacy != draft.privacy
            || entry.source_chat_id != draft.source_chat_id
            || Some(entry.source_type) != draft.source_type
            || Some(entry.source_scope) != draft.source_scope
            || entry.subject_visibility != draft.subject_visibility
            || entry.provenance != draft.provenance
            || Some(entry.confidence) != draft.confidence
            || Some(entry.freshness) != draft.freshness
            || Some(entry.stale_hint) != draft.stale_hint
            || Some(entry.observed_at) != draft.observed_at
            || entry.source_revision != draft.source_revision
        {
            return Err(Error::config(
                "long_term_perception_source",
                "long-term owner differs from governed visual draft",
            ));
        }
        Ok(())
    }
    fn resolve(
        &self,
        citation: &str,
    ) -> Result<Option<(TranscriptEvidenceRef, TranscriptTurnRecord)>> {
        if !citation.starts_with("transcript:") {
            return Ok(None);
        }
        let mut source = TranscriptEvidenceRef::parse_display_citation(citation)
            .filter(|source| source.display_citation() == citation)
            .ok_or_else(|| {
                Error::config(
                    "long_term_source_authority",
                    "noncanonical transcript citation",
                )
            })?;
        if source.memory_space_id != self.memory_space_id {
            return Err(Error::config(
                "long_term_source_authority",
                "source belongs to another memory space",
            ));
        }
        let platform = self.platform.ok_or_else(|| {
            Error::config(
                "long_term_source_authority",
                "transcript source requires its Store owner",
            )
        })?;
        let key = ConversationKey::new(
            &source.memory_space_id,
            &source.channel_id,
            &source.conversation_id,
        )?;
        let record = platform
            .get_turn(&key, self.mounted_subject_id, &source.turn_id)?
            .ok_or_else(|| {
                Error::config(
                    "long_term_source_authority",
                    "exact mounted source is unavailable",
                )
            })?;
        let scope = bm_core::memory::PrivateFactScope::resolve(self.registry, self.runtime)?;
        if !scope.permits_turn(&record) {
            return Err(Error::config_code(
                "long_term_source_authority",
                "private_partition_mismatch",
            ));
        }
        if record.redaction_state != bm_core::memory::TranscriptRedactionState::RawAvailable
            || record.lifecycle_state == bm_core::memory::TranscriptLifecycleState::RawDeleted
        {
            return Err(Error::config(
                "long_term_source_authority",
                "source has been withdrawn",
            ));
        }
        source.subject_id = Some(record.subject.clone());
        source.canonical_turn_digest = Some(record.canonical_turn_digest.clone());
        if let Some(message_id) = &source.message_id {
            let message = record
                .input_messages
                .iter()
                .chain(record.assistant_messages.iter().map(|entry| &entry.message))
                .find(|message| &message.message_id == message_id)
                .ok_or_else(|| {
                    Error::config(
                        "long_term_source_authority",
                        "exact source message is unavailable",
                    )
                })?;
            source.authority = Some(message.authority);
        }
        Ok(Some((source, record)))
    }

    pub fn authority(
        &self,
        citations: &[String],
        preconditions: &mut Vec<StoreJsonPrecondition>,
    ) -> Result<(Vec<TranscriptEvidenceRef>, Option<u64>)> {
        // A durable job has one immutable factual input. Historic grounding does
        // not advance the authority of that input, nor veto a genuinely new turn.
        if let Some(turn) = self.admitted_turn {
            if !turn.perception_source_uses.is_empty() {
                return Err(Error::config(
                    "long_term_perception_source",
                    "visual Transcript cannot enter generic long-term learning",
                ));
            }
            append_source_precondition(self.platform, turn, preconditions)?;
            return Ok((
                vec![TranscriptEvidenceRef::from_turn(turn)],
                Some(turn.factual_admission_revision),
            ));
        }
        let mut sources = Vec::new();
        let mut revision: Option<u64> = None;
        for citation in citations {
            if let Some((source, record)) = self.resolve(citation)? {
                if !record.perception_source_uses.is_empty() {
                    return Err(Error::config(
                        "long_term_perception_source",
                        "visual Transcript cannot enter generic long-term learning",
                    ));
                }
                revision = Some(revision.map_or(record.factual_admission_revision, |prior| {
                    prior.min(record.factual_admission_revision)
                }));
                sources.push(source);
                append_source_precondition(self.platform, &record, preconditions)?;
            }
        }
        sources.compact_sort_by_key(TranscriptEvidenceRef::display_citation);
        sources.dedup();
        Ok((sources, revision))
    }

    pub fn bind(
        &self,
        entry: &mut LongTermMemoryEntry,
        prior: Option<&LongTermMemoryEntry>,
        preconditions: &mut Vec<StoreJsonPrecondition>,
    ) -> Result<()> {
        if let Some(private) = entry.subject_visibility.private_scope() {
            if private != &bm_core::memory::PrivateFactScope::resolve(self.registry, self.runtime)?
            {
                return Err(Error::config_code(
                    "long_term_source_authority",
                    "private_partition_mismatch",
                ));
            }
        }
        let mut sources = Vec::new();
        let direct_sources = entry.perception_sources.clone();
        let mut perception_sources = prior
            .map(|entry| entry.perception_sources.clone())
            .unwrap_or_default();
        for source in direct_sources {
            if prior.is_some_and(|old| old.perception_sources.contains(&source)) {
                continue;
            }
            self.validate_direct_visual_entry_source(entry, &source, preconditions)?;
            perception_sources.push(source);
        }
        for citation in entry.supporting_citations.iter().map(String::as_str).chain(
            entry.canonical_entities.iter().flat_map(|entity| {
                entity
                    .evidence_refs
                    .iter()
                    .map(|evidence| evidence.source_ref.as_str())
            }),
        ) {
            // Retain immutable provenance after withdrawal; only new dependencies need admission.
            if let Some(inherited) = prior.and_then(|prior| {
                prior
                    .transcript_sources
                    .iter()
                    .find(|source| source.display_citation() == citation)
            }) {
                sources.push(inherited.clone());
            } else if let Some((source, record)) = self.resolve(citation)? {
                if !record.perception_source_uses.is_empty() {
                    return Err(Error::config(
                        "long_term_perception_source",
                        "visual Transcript cannot enter generic long-term learning",
                    ));
                }
                append_source_precondition(self.platform, &record, preconditions)?;
                sources.push(source);
            }
        }
        if let Some(turn) = self.admitted_turn {
            if !turn.perception_source_uses.is_empty() {
                return Err(Error::config(
                    "long_term_perception_source",
                    "visual Transcript cannot enter generic long-term learning",
                ));
            }
            let source = TranscriptEvidenceRef::from_turn(turn);
            let citation = source.display_citation();
            if !entry.supporting_citations.contains(&citation) {
                entry.supporting_citations.push(citation);
            }
            sources.push(source);
            append_source_precondition(self.platform, turn, preconditions)?;
        }
        // A caller-supplied citation is evidence, never a publication grant.
        // An agent acting as itself may anchor a manually curated, agent-only
        // fact. Human and relationship predicates need the exact private scope.
        if !sources.is_empty() && entry.subject_visibility.private_scope().is_none() {
            let scope = bm_core::memory::PrivateFactScope::resolve(self.registry, self.runtime)?;
            if self.admitted_turn.is_some()
                || !scope.permits_fact_audience(&entry.subject_visibility)
            {
                return Err(Error::config_code(
                    "long_term_source_authority",
                    "transcript_audience_expansion",
                ));
            }
        }
        sources.compact_sort_by_key(TranscriptEvidenceRef::display_citation);
        sources.dedup();
        entry.transcript_sources = sources;
        perception_sources.compact_sort();
        perception_sources.dedup();
        entry.perception_sources = perception_sources;
        Ok(())
    }
}

fn append_source_precondition(
    platform: Option<&StorePlatform>,
    record: &TranscriptTurnRecord,
    preconditions: &mut Vec<StoreJsonPrecondition>,
) -> Result<()> {
    let Some(platform) = platform else {
        return Ok(());
    };
    let fence =
        crate::store_internal::unified_transcript_cas::TranscriptTurnCasFence::load_settled(
            platform,
            &record.key,
            &record.subject,
            &record.turn_id,
        )?;
    if fence.header.turn_seq != record.sequence
        || bm_core::memory::CanonicalTurnCommitmentV1::from_turn_header(&fence.header)?
            != bm_core::memory::CanonicalTurnCommitmentV1::from_turn_record(record)?
    {
        return Err(Error::conflict(
            "long_term_source_authority",
            "canonical transcript source changed before fact admission",
        ));
    }
    merge_json_preconditions(preconditions, vec![fence.into_exact_precondition()])
}

/// A durable job reads its original canonical turn, not a moving live session.
pub(super) struct GovernanceTurnSession {
    chat_id: String,
    records: Vec<SessionMessageRecord>,
    source_count: usize,
}
impl GovernanceTurnSession {
    pub fn new(chat_id: &str, turn: &TranscriptTurnRecord, source_count: usize) -> Self {
        let slice = bm_core::memory::RedactedTranscriptSlice::from_records(
            turn.key.clone(),
            TranscriptReplayView::RawOwnerOnly,
            std::slice::from_ref(turn),
        );
        Self {
            chat_id: chat_id.to_string(),
            records: redacted_transcript_slice_to_session_records(&slice, &turn.key),
            source_count,
        }
    }
    fn reject_write<T>() -> Result<T> {
        Err(Error::config(
            "governance_source_snapshot",
            "a canonical job input is read-only",
        ))
    }
}
impl SessionStore for GovernanceTurnSession {
    fn append(&self, _: &str, _: &str, _: &str) -> Result<()> {
        Self::reject_write()
    }
    fn load_recent(&self, chat: &str, n: usize) -> Result<Vec<SessionMessage>> {
        Ok(self
            .load_recent_records(chat, n)?
            .into_iter()
            .map(SessionMessageRecord::into_message)
            .collect())
    }
    fn load_recent_records(&self, chat: &str, n: usize) -> Result<Vec<SessionMessageRecord>> {
        if chat != self.chat_id {
            return Err(Error::config(
                "governance_source_snapshot",
                "job input scope mismatch",
            ));
        }
        Ok(self
            .records
            .iter()
            .skip(self.records.len().saturating_sub(n))
            .cloned()
            .collect())
    }
    fn message_count(&self, chat: &str) -> Result<usize> {
        self.load_recent_records(chat, 0)?;
        Ok(self.source_count)
    }
    fn clear(&self, _: &str) -> Result<()> {
        Self::reject_write()
    }
    fn list_chat_ids(&self) -> Result<Vec<String>> {
        Ok(vec![self.chat_id.clone()])
    }
    fn delete(&self, _: &str) -> Result<()> {
        Self::reject_write()
    }
}

/// Inspection owns a pinned, already visibility/evidence-governed snapshot.
/// Mutation planning deliberately never consumes this lossy projection.
pub(super) struct LongTermInspectionSnapshot {
    pub entries: Vec<LongTermMemoryEntry>,
    pub operation_time: u64,
}
impl LongTermMemoryReadStore for LongTermInspectionSnapshot {
    fn get(&self, id: &str) -> Result<Option<LongTermMemoryEntry>> {
        Ok(self.entries.iter().find(|entry| entry.id == id).cloned())
    }
    fn list(&self, limit: usize) -> Result<Vec<LongTermMemoryEntry>> {
        Ok(self.entries.iter().take(limit).cloned().collect())
    }
    fn count(&self) -> Result<usize> {
        Ok(self.entries.len())
    }
    fn query_all(&self, query: &LongTermMemoryQuery) -> Result<Vec<LongTermMemoryEntry>> {
        Ok(query.filter_sort_all_entries(self.entries.clone(), self.operation_time))
    }
    fn query(&self, query: &LongTermMemoryQuery) -> Result<Vec<LongTermMemoryEntry>> {
        Ok(query.filter_sort_entries(self.entries.clone(), self.operation_time))
    }
    fn recall(
        &self,
        query: &str,
        source_chat_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryEntry>> {
        Ok(bm_core::memory::filter_and_rank_long_term_entries(
            self.entries.clone(),
            query,
            source_chat_id,
            self.operation_time,
            Some(limit),
        ))
    }
}

/// Not serializable and not constructible by hosts or automatic learning plans.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LongTermControlAuthorization {
    memory_space_id: String,
    actor_subject_id: String,
    revision_digests: BTreeSet<String>,
}
impl LongTermControlAuthorization {
    pub(super) fn issue(space: &str, actor: &str, mutations: &[StoreMutation]) -> Result<Self> {
        let mut revision_digests = BTreeSet::new();
        for mutation in mutations {
            if let StoreMutation::PutJson {
                namespace, value, ..
            } = mutation
            {
                if namespace == LONG_TERM_CONTROL_REVISION_NAMESPACE {
                    let revision: bm_core::memory::LongTermMemoryControlRevision =
                        bm_core::compact_runtime::json::from_value(value.clone()).map_err(
                            |error| Error::config("long_term_control_authority", error.to_string()),
                        )?;
                    revision.validate_contract()?;
                    if revision.memory_space_id != space
                        || revision.actor_subject_id.as_deref() != Some(actor)
                        || !matches!(
                            revision.basis,
                            bm_core::memory::LongTermTransitionBasis::ExplicitControl
                        )
                    {
                        return Err(Error::config(
                            "long_term_control_authority",
                            "control plan differs from authorized actor or operation",
                        ));
                    }
                    revision_digests.insert(revision.content_digest);
                }
            }
        }
        Ok(Self {
            memory_space_id: space.into(),
            actor_subject_id: actor.into(),
            revision_digests,
        })
    }
    pub(crate) fn authorizes(
        &self,
        revision: &bm_core::memory::LongTermMemoryControlRevision,
    ) -> bool {
        revision.memory_space_id == self.memory_space_id
            && revision.actor_subject_id.as_deref() == Some(self.actor_subject_id.as_str())
            && self.revision_digests.contains(&revision.content_digest)
    }
}
