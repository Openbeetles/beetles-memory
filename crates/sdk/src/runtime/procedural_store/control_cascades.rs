//! Single-snapshot cascade planners for transcript withdrawal and runtime-skill control
//! invalidation over `MemoryStorage`.

use std::collections::BTreeMap;

use bm_core::memory::{
    procedural_turn_header_state_digest, MemoryMutationOperationIdentity,
    MemoryMutationOperationKind, ProceduralFeedbackJobV2, ProceduralLearningWorkV1,
    ProceduralReconciliationTriggerV1, ProceduralReconciliationWorkV1, ProceduralSubjectScopeV1,
    ProceduralSubjectValidityRootV1, TranscriptLifecycleState, TranscriptLifecycleTransition,
    TranscriptTurnHeader, MAX_PROCEDURAL_SUBJECT_SCOPES,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::storage::backend::{StorageSnapshot, STORAGE_TX_STAGE};
use crate::storage::config::{budget_error, StoreCapacityBudget};
use crate::storage::types::{Mutation, Precondition, StoreEventScope, WriteBatch};

use super::feedback_common::{
    plan_subject_reconciliation_in_snapshot, PROCEDURAL_RECONCILIATION_MAX_ATTEMPTS,
};
#[allow(unused_imports)]
pub(crate) use super::runtime_skill_control::plan_runtime_skill_control_in_snapshot;
use super::{
    encode, merge_preconditions_with_stage, put_json, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    PROCEDURAL_FEEDBACK_JOB_NAMESPACE, PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
};

pub(super) type Address = (String, String);
pub(super) type JsonMap = BTreeMap<Address, Value>;

const TRANSCRIPT_STAGE: &str = "procedural_transcript_control";

fn transcript_repair() -> Error {
    Error::config(
        TRANSCRIPT_STAGE,
        "Transcript withdrawal lacks its exact learning invalidation",
    )
}

pub(super) fn parse_with<T: serde::de::DeserializeOwned>(
    value: &Value,
    err: fn() -> Error,
) -> Result<T> {
    bm_core::compact_runtime::json::from_value_ref(value).map_err(|_| err())
}

pub(super) struct BoundedSnapshotReader<'a> {
    snap: &'a dyn StorageSnapshot,
    expected: &'a [Precondition],
    pub(super) observed: BTreeMap<Address, Option<Value>>,
    capacity: StoreCapacityBudget,
    bytes: usize,
    repair: fn() -> Error,
}

impl<'a> BoundedSnapshotReader<'a> {
    pub(super) fn new(
        snap: &'a dyn StorageSnapshot,
        expected: &'a [Precondition],
        capacity: StoreCapacityBudget,
        repair: fn() -> Error,
    ) -> Self {
        Self {
            snap,
            expected,
            observed: BTreeMap::new(),
            capacity,
            bytes: 0,
            repair,
        }
    }

    pub(super) fn before(&mut self, namespace: &str, key: &str) -> Result<Option<Value>> {
        let address = (namespace.to_owned(), key.to_owned());
        if let Some(value) = self.observed.get(&address) {
            return Ok(value.clone());
        }
        if self.observed.len() >= self.capacity.kv_max_entries {
            return Err(budget_error("procedural closure read count exceeded"));
        }
        let value = self.snap.get_json(namespace, key)?;
        for condition in self.expected {
            let matches = match condition {
                Precondition::JsonExact {
                    namespace: ns,
                    key: k,
                    expected,
                } if ns == namespace && k == key => value.as_ref() == Some(expected),
                Precondition::JsonAbsent {
                    namespace: ns,
                    key: k,
                } if ns == namespace && k == key => value.is_none(),
                _ => true,
            };
            if !matches {
                return Err(Error::conflict(
                    STORAGE_TX_STAGE,
                    "source pre-image changed before closure planning",
                ));
            }
        }
        if let Some(val) = &value {
            let encoded_len = bm_core::compact_runtime::json::to_vec(val)
                .map_err(|_| (self.repair)())?
                .len();
            self.bytes = self
                .bytes
                .checked_add(encoded_len)
                .ok_or_else(self.repair)?;
            if self.bytes > self.capacity.snapshot_max_bytes {
                return Err(budget_error("procedural closure read bytes exceeded"));
            }
        }
        self.observed.insert(address, value.clone());
        Ok(value)
    }

    pub(super) fn observed_preconditions(self) -> Vec<Precondition> {
        self.observed
            .into_iter()
            .map(|((namespace, key), value)| match value {
                Some(expected) => Precondition::JsonExact {
                    namespace,
                    key,
                    expected,
                },
                None => Precondition::JsonAbsent { namespace, key },
            })
            .collect()
    }
}

pub(super) fn advance_work(
    before: &JsonMap,
    after: &JsonMap,
    scope: &ProceduralSubjectScopeV1,
    repair: fn() -> Error,
) -> Result<Option<ProceduralReconciliationWorkV1>> {
    let address = (
        PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.to_owned(),
        scope.root_key()?,
    );
    let old: ProceduralSubjectValidityRootV1 =
        parse_with(before.get(&address).ok_or_else(repair)?, repair)?;
    let next: ProceduralSubjectValidityRootV1 =
        parse_with(after.get(&address).ok_or_else(repair)?, repair)?;
    if old == next {
        return Ok(None);
    }
    if old.validity_epoch.checked_add(1) != Some(next.validity_epoch) {
        return Err(repair());
    }
    let reference = next.retained_work.last().ok_or_else(repair)?;
    let job_address = (
        PROCEDURAL_FEEDBACK_JOB_NAMESPACE.to_owned(),
        reference.job_id.clone(),
    );
    let job: ProceduralFeedbackJobV2 =
        parse_with(after.get(&job_address).ok_or_else(repair)?, repair)?;
    let ProceduralLearningWorkV1::Reconcile { source } = &job.work else {
        return Err(repair());
    };
    if source.scope != *scope
        || next != old.begin(source, MAX_PROCEDURAL_SUBJECT_SCOPES)?
        || before.contains_key(&job_address)
        || job
            != ProceduralFeedbackJobV2::pending_work(
                job.work.clone(),
                PROCEDURAL_RECONCILIATION_MAX_ATTEMPTS,
                job.created_at,
            )?
    {
        return Err(repair());
    }
    Ok(Some(source.clone()))
}

fn transcript_withdrawal_groups(
    before: &JsonMap,
    after: &JsonMap,
) -> Result<BTreeMap<(String, String), Box<(TranscriptTurnHeader, TranscriptTurnHeader)>>> {
    let mut groups = BTreeMap::new();
    for ((namespace, key), value) in before {
        if namespace != CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
            || after.get(&(namespace.clone(), key.clone())) == Some(value)
        {
            continue;
        }
        let old: TranscriptTurnHeader = parse_with(value, transcript_repair)?;
        if old.turn_phase.is_open()
            || !old.permits_post_turn_learning()
            || old
                .learning_evidence
                .as_deref()
                .and_then(|evidence| evidence.authority.producer_revision())
                .is_none()
        {
            continue;
        }
        let new: TranscriptTurnHeader = parse_with(
            after
                .get(&(namespace.clone(), key.clone()))
                .ok_or_else(transcript_repair)?,
            transcript_repair,
        )?;
        if new.turn_phase.is_open()
            || old.key != new.key
            || old.mounted_subject_id != new.mounted_subject_id
            || old.turn_id != new.turn_id
            || old.turn_seq != new.turn_seq
            || TranscriptTurnHeader::storage_key_for(
                &old.key,
                &old.mounted_subject_id,
                &old.turn_id,
            ) != *key
        {
            return Err(transcript_repair());
        }
        if new.permits_post_turn_learning() {
            continue;
        }
        if !matches!(
            new.lifecycle_state,
            TranscriptLifecycleState::Masked | TranscriptLifecycleState::RawDeleted
        ) {
            return Err(transcript_repair());
        }
        groups
            .entry((
                old.key.memory_space_id.clone(),
                old.mounted_subject_id.clone(),
            ))
            .or_insert_with(|| Box::new((old, new)));
    }
    Ok(groups)
}

fn transcript_lifecycle_trigger(
    old: &TranscriptTurnHeader,
    new: &TranscriptTurnHeader,
    transaction_id: &str,
    operation: &MemoryMutationOperationIdentity,
) -> Result<ProceduralReconciliationTriggerV1> {
    if operation.operation_kind() != MemoryMutationOperationKind::ProceduralLifecycle
        || operation.memory_space_id() != old.key.memory_space_id
        || operation.mounted_subject_id() != old.mounted_subject_id
    {
        return Err(transcript_repair());
    }
    Ok(ProceduralReconciliationTriggerV1::TranscriptLifecycle {
        transaction_id: transaction_id.to_owned(),
        operation: operation.clone(),
        key: old.key.clone(),
        turn_id: old.turn_id.clone(),
        sequence: old.turn_seq,
        transition: if new.lifecycle_state == TranscriptLifecycleState::Masked {
            TranscriptLifecycleTransition::Mask
        } else {
            TranscriptLifecycleTransition::DeleteRaw
        },
        before_state: old.lifecycle_state,
        after_state: new.lifecycle_state,
        before_content_digest: procedural_turn_header_state_digest(old)?,
        after_content_digest: procedural_turn_header_state_digest(new)?,
    })
}

/// Plans atomic subject reconciliation invalidation when a batch masks or raw-deletes
/// settled transcript turns that previously authorized producer-backed post-turn learning.
pub(crate) fn plan_transcript_control_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    batch: &mut WriteBatch,
    operation: Option<&MemoryMutationOperationIdentity>,
    now_secs: u64,
    capacity: StoreCapacityBudget,
) -> Result<()> {
    if !batch.mutations.iter().any(|mutation| {
        matches!(
            mutation,
            Mutation::PutJson { namespace, .. }
                | Mutation::DeleteJson { namespace, .. }
                | Mutation::DeleteJsonIfPresent { namespace, .. }
                if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
        )
    }) {
        return Ok(());
    }
    let expected_preconditions = batch.preconditions.clone();
    let mut reader =
        BoundedSnapshotReader::new(snap, &expected_preconditions, capacity, transcript_repair);
    let mut before = JsonMap::new();
    let mut after = JsonMap::new();
    for mutation in &batch.mutations {
        match mutation {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } => {
                after.insert((namespace.clone(), key.clone()), value.clone());
                if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE {
                    let proposed: TranscriptTurnHeader = parse_with(value, transcript_repair)?;
                    if proposed.key.memory_space_id != scope.memory_space_id
                        || proposed.mounted_subject_id != scope.subject_id
                        || TranscriptTurnHeader::storage_key_for(
                            &proposed.key,
                            &proposed.mounted_subject_id,
                            &proposed.turn_id,
                        ) != *key
                    {
                        return Err(transcript_repair());
                    }
                    if proposed.turn_phase.is_open() {
                        continue;
                    }
                    if let Some(old) = reader.before(namespace, key)? {
                        before.insert((namespace.clone(), key.clone()), old);
                    }
                }
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key } => {
                after.remove(&(namespace.clone(), key.clone()));
                if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE {
                    if let Some(old) = reader.before(namespace, key)? {
                        before.insert((namespace.clone(), key.clone()), old);
                    }
                }
            }
            _ => {}
        }
    }

    let groups = transcript_withdrawal_groups(&before, &after)?;
    let mut additions = Vec::new();
    for ((memory_space_id, mounted_subject_id), pair) in groups {
        let (old_turn, new_turn) = *pair;
        let subject_scope = ProceduralSubjectScopeV1 {
            memory_space_id,
            mounted_subject_id,
        };
        let key = subject_scope.root_key()?;
        let old = reader
            .before(PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE, &key)?
            .ok_or_else(transcript_repair)?;
        let root: ProceduralSubjectValidityRootV1 = parse_with(&old, transcript_repair)?;
        let address = (
            PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.to_owned(),
            key.clone(),
        );
        before.insert(address.clone(), old.clone());
        let proposed_root_val = after.entry(address.clone()).or_insert(old).clone();
        if before.get(&address) != Some(&proposed_root_val) {
            let proposed_root: ProceduralSubjectValidityRootV1 =
                parse_with(&proposed_root_val, transcript_repair)?;
            if let Some(reference) = proposed_root.retained_work.last() {
                if let Some(old_job) =
                    reader.before(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, &reference.job_id)?
                {
                    before.insert(
                        (
                            PROCEDURAL_FEEDBACK_JOB_NAMESPACE.to_owned(),
                            reference.job_id.clone(),
                        ),
                        old_job,
                    );
                }
            }
        }
        let causal = transcript_lifecycle_trigger(
            &old_turn,
            &new_turn,
            &batch.transaction_id,
            operation.ok_or_else(transcript_repair)?,
        )?;
        if let Some(work) = advance_work(&before, &after, &subject_scope, transcript_repair)? {
            if !matches!(
                work.trigger,
                ProceduralReconciliationTriggerV1::SourceChange { .. }
            ) && work.trigger != causal
            {
                return Err(transcript_repair());
            }
            continue;
        }
        let (next, jobs, dependencies) =
            plan_subject_reconciliation_in_snapshot(snap, &root, causal, now_secs)?;
        additions.push(put_json(
            PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
            &key,
            encode(&next, TRANSCRIPT_STAGE)?,
        ));
        additions.extend(jobs);
        merge_preconditions_with_stage(&mut batch.preconditions, dependencies, TRANSCRIPT_STAGE)?;
    }
    merge_preconditions_with_stage(
        &mut batch.preconditions,
        reader.observed_preconditions(),
        TRANSCRIPT_STAGE,
    )?;
    batch.mutations.extend(additions);
    Ok(())
}
