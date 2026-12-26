//! Re-check the original causes even when the private review has since been released.
use super::super::perception::{
    assert_perception_episode_replay_allowed_with_reader,
    broad_visual_retention_blocked_with_reader,
};
use super::super::transaction::{
    read_governed_evidence_exact_in_session, read_json_known_keys_exact,
    StoreGovernedEvidenceExactReadRequest,
};
use super::*;
use bm_core::memory::{
    SubjectSoulSourceRefV1 as Source, TranscriptTurnHeader, SUBJECT_SOUL_MAX_SOURCE_LINEAGE,
};

const STAGE: &str = "deferred_source_lineage";

fn unavailable() -> Error {
    Error::conflict(STAGE, "deferred source unavailable")
}

impl StorePlatform {
    /// The caller authenticates the sealed scope and the current authority.
    /// Never open a new session between the original sources and their controls.
    pub(crate) fn check_deferred_source_lineage(
        &self,
        sources: &[Source],
        budget: &RuntimeBudgetReport,
        now: u64,
    ) -> Result<()> {
        // Admission uses host wall-clock time because resource_snapshot carries a 30s
        // OS wall-clock TTL, whereas `now` is the caller's injectable logical domain clock.
        budget.validate_for_admission(current_unix_secs())?;
        if now == 0 || sources.len() > SUBJECT_SOUL_MAX_SOURCE_LINEAGE {
            return Err(unavailable());
        }
        let Some(first) = sources.first() else {
            return Ok(());
        };
        let mut transcripts = Vec::new();
        let mut documents = BTreeMap::new();
        let mut visual = BTreeSet::new();
        for source in sources {
            if source.memory_space_id() != first.memory_space_id()
                || source.subject_id() != first.subject_id()
            {
                return Err(unavailable());
            }
            match source {
                Source::Evidence(expected) => {
                    let (_, key) = subject_soul_source_address(source)?;
                    if documents.insert(key, expected).is_some() {
                        return Err(unavailable());
                    }
                }
                Source::Transcript(_) => transcripts.push(subject_soul_source_address(source)?),
                Source::Perception(expected) => {
                    if !visual.insert(expected) {
                        return Err(unavailable());
                    }
                }
            }
        }

        let capacity = StoreCapacityBudget::from_runtime_budget(budget.store_budget);
        let mut session = self
            .engine_for_subject_soul()
            .open_immutable_read_session(capacity)?;
        if !documents.is_empty() {
            let result = read_governed_evidence_exact_in_session(
                session.as_mut(),
                &StoreGovernedEvidenceExactReadRequest {
                    memory_space_id: first.memory_space_id().to_owned(),
                    mounted_subject_id: first.subject_id().to_owned(),
                    owner_keys: documents.keys().cloned().collect(),
                    include_all_manifest_bindings: false,
                    allow_missing_manifest_for_empty_scope: false,
                },
            )?;
            for read in result.reads {
                let expected = documents.remove(&read.owner_key).ok_or_else(unavailable)?;
                validate_evidence_source(read.owner.as_ref().ok_or_else(unavailable)?, expected)?;
            }
            if !documents.is_empty() {
                return Err(unavailable());
            }
        }

        // Exact Transcript intake includes every episode used by the assistant.
        // Compare the union in both directions to reject missing or extra uses.
        let mut bound = BTreeSet::new();
        if !transcripts.is_empty() {
            let reads = read_json_known_keys_exact(session.as_mut(), &transcripts, STAGE)?;
            let expected = sources
                .iter()
                .filter(|source| source.transcript().is_some());
            for (read, expected) in reads.into_iter().zip(expected) {
                let header: TranscriptTurnHeader =
                    bm_core::compact_runtime::json::from_value(read.value.ok_or_else(unavailable)?)
                        .map_err(|_| unavailable())?;
                let closure =
                    Source::closure_from_turn_header(&header).map_err(|_| unavailable())?;
                if !closure.contains(expected) {
                    return Err(unavailable());
                }
                for source in closure {
                    if !sources.contains(&source) {
                        return Err(unavailable());
                    }
                    bound.insert(source);
                }
            }
        }
        if bound.len() != transcripts.len() + visual.len() {
            return Err(unavailable());
        }
        if !visual.is_empty() {
            let mut read = |namespace: &str, key: &str| {
                let address = (namespace.to_owned(), key.to_owned());
                Ok(
                    read_json_known_keys_exact(session.as_mut(), &[address], STAGE)?
                        .pop()
                        .ok_or_else(unavailable)?
                        .value,
                )
            };
            if broad_visual_retention_blocked_with_reader(
                first.memory_space_id(),
                first.subject_id(),
                now,
                capacity.kv_max_entries,
                &mut read,
            )? {
                return Err(unavailable());
            }
            for episode in visual {
                assert_perception_episode_replay_allowed_with_reader(episode, &mut read)?;
            }
        }
        session.receipt()?;
        Ok(())
    }
}
