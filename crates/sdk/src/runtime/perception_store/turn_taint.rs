//! Content-free turn taint markers preventing visual turns from being retried as plain text.

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{PerceptionRetentionCeiling, PerceptionScope};
use bm_core::Result;

use crate::storage::types::{
    MemoryStoreEventKind, Mutation, Precondition, StoreEventScope, WriteBatch,
};

use super::episode_contract::{perception_source_commitment, perception_turn_taint_key};
use super::types::{PerceptionTurnTaintInput, PerceptionTurnTaintV1};
use super::{
    invalid, make_event, require_nonempty, sha256_prefixed, PerceptionStore,
    PERCEPTION_EPISODE_SCHEMA_VERSION, PERCEPTION_TURN_TAINT_NAMESPACE,
};

impl PerceptionStore {
    pub(crate) fn has_taint_in_session(
        &self,
        memory_space_id: &str,
        subject_id: &str,
        subject_incarnation: u64,
        session_id: &str,
    ) -> Result<bool> {
        let mut found = false;
        self.storage.with_snapshot(|snap| {
            for (key, value) in snap.list_json_prefix(PERCEPTION_TURN_TAINT_NAMESPACE, "")? {
                let taint: PerceptionTurnTaintV1 =
                    bm_core::compact_runtime::json::from_value(value)
                        .map_err(|error| invalid(error.to_string()))?;
                taint.validate_contract()?;
                if taint.key()? != key {
                    return Err(invalid("perception taint owner key mismatch"));
                }
                if taint.memory_space_id == memory_space_id
                    && taint.subject_id == subject_id
                    && taint.subject_incarnation == subject_incarnation
                    && taint.session_id == session_id
                {
                    found = true;
                    break;
                }
            }
            Ok(())
        })?;
        Ok(found)
    }

    pub(crate) fn has_other_taint_in_session(
        &self,
        memory_space_id: &str,
        subject_id: &str,
        subject_incarnation: u64,
        session_id: &str,
        except_turn_id: &str,
    ) -> Result<bool> {
        require_nonempty(except_turn_id, "except_turn_id")?;
        let mut found = false;
        self.storage.with_snapshot(|snap| {
            for (key, value) in snap.list_json_prefix(PERCEPTION_TURN_TAINT_NAMESPACE, "")? {
                let taint: PerceptionTurnTaintV1 =
                    bm_core::compact_runtime::json::from_value(value)
                        .map_err(|error| invalid(error.to_string()))?;
                taint.validate_contract()?;
                if taint.key()? != key {
                    return Err(invalid("perception taint owner key mismatch"));
                }
                if taint.memory_space_id == memory_space_id
                    && taint.subject_id == subject_id
                    && taint.subject_incarnation == subject_incarnation
                    && taint.session_id == session_id
                    && taint.turn_id != except_turn_id
                {
                    found = true;
                    break;
                }
            }
            Ok(())
        })?;
        Ok(found)
    }

    pub(crate) fn read_turn_taint(
        &self,
        memory_space_id: &str,
        subject_id: &str,
        subject_incarnation: u64,
        session_id: &str,
        turn_id: &str,
    ) -> Result<Option<PerceptionTurnTaintV1>> {
        let key = perception_turn_taint_key(
            memory_space_id,
            subject_id,
            subject_incarnation,
            session_id,
            turn_id,
        )?;
        let Some(value) = self
            .storage
            .get_json(PERCEPTION_TURN_TAINT_NAMESPACE, &key)?
        else {
            return Ok(None);
        };
        let taint: PerceptionTurnTaintV1 = bm_core::compact_runtime::json::from_value(value)
            .map_err(|error| invalid(error.to_string()))?;
        taint.validate_contract()?;
        if taint.key()? != key {
            return Err(invalid("perception taint owner key mismatch"));
        }
        Ok(Some(taint))
    }

    pub(crate) fn mark_turn_taint(
        &self,
        scope: &PerceptionScope,
        input: PerceptionTurnTaintInput<'_>,
        event_scope: StoreEventScope,
        now_secs: u64,
    ) -> Result<PerceptionTurnTaintV1> {
        scope.validate_contract()?;
        if event_scope.memory_space_id != scope.memory_space_id
            || event_scope.subject_id != scope.subject_id
            || now_secs == 0
        {
            return Err(invalid("turn taint scope or time differs from Store owner"));
        }
        let turn_id = scope
            .turn_id
            .as_deref()
            .ok_or_else(|| invalid("turn taint requires a bound turn_id"))?;
        let key = perception_turn_taint_key(
            &scope.memory_space_id,
            &scope.subject_id,
            input.source.subject_incarnation,
            &scope.session_id,
            turn_id,
        )?;
        let commitment =
            perception_source_commitment(input.source, input.input_id, input.revoke_epoch)?;
        let mut out_taint = None;
        let mut batch_opt = None;
        self.storage.with_snapshot(|snap| {
            let before = snap.get_json(PERCEPTION_TURN_TAINT_NAMESPACE, &key)?;
            let mut taint = if let Some(value) = &before {
                let old: PerceptionTurnTaintV1 =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|error| invalid(error.to_string()))?;
                old.validate_contract()?;
                if old.memory_space_id != scope.memory_space_id
                    || old.subject_id != scope.subject_id
                    || old.subject_incarnation != input.source.subject_incarnation
                    || old.session_id != scope.session_id
                    || old.turn_id != turn_id
                {
                    return Err(invalid("turn taint owner differs from current scope"));
                }
                old
            } else {
                PerceptionTurnTaintV1 {
                    subject_incarnation: input.source.subject_incarnation,
                    schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
                    memory_space_id: scope.memory_space_id.clone(),
                    subject_id: scope.subject_id.clone(),
                    session_id: scope.session_id.clone(),
                    turn_id: turn_id.to_string(),
                    source_commitments: Vec::new(),
                    retention_ceiling: input.retention_ceiling,
                    first_seen_at_unix_secs: now_secs,
                    updated_at_unix_secs: now_secs,
                }
            };
            if !taint.source_commitments.contains(&commitment) {
                taint.source_commitments.push(commitment.clone());
                taint.source_commitments.compact_sort();
            }
            taint.retention_ceiling = taint.retention_ceiling.min(input.retention_ceiling);
            taint.updated_at_unix_secs = now_secs.max(taint.updated_at_unix_secs);
            taint.validate_contract()?;
            let value = bm_core::compact_runtime::json::to_value(&taint)
                .map_err(|error| invalid(error.to_string()))?;
            if before.as_ref() != Some(&value) {
                let pre = match before {
                    Some(expected) => Precondition::JsonExact {
                        namespace: PERCEPTION_TURN_TAINT_NAMESPACE.into(),
                        key: key.clone(),
                        expected,
                    },
                    None => Precondition::JsonAbsent {
                        namespace: PERCEPTION_TURN_TAINT_NAMESPACE.into(),
                        key: key.clone(),
                    },
                };
                let tx_id = format!(
                    "perception-taint:{}",
                    &sha256_prefixed(
                        &bm_core::compact_runtime::json::to_vec(&(
                            key.as_str(),
                            commitment.as_str(),
                            now_secs
                        ))
                        .map_err(|error| invalid(error.to_string()))?
                    )[7..]
                );
                let mut batch = WriteBatch::new(tx_id.clone())
                    .with_expected_generation(snap.generation()?)
                    .with_precondition(pre)
                    .with_mutation(Mutation::PutJson {
                        namespace: PERCEPTION_TURN_TAINT_NAMESPACE.into(),
                        key: key.clone(),
                        value,
                    });
                batch.mutations.push(Mutation::AppendEvent(make_event(
                    &tx_id,
                    "taint",
                    MemoryStoreEventKind::MemoryControl,
                    &event_scope,
                    PERCEPTION_TURN_TAINT_NAMESPACE,
                    &key,
                    now_secs,
                )));
                batch_opt = Some(batch);
            }
            out_taint = Some(taint);
            Ok(())
        })?;
        if let Some(batch) = batch_opt {
            self.storage.commit(batch)?;
        }
        out_taint.ok_or_else(|| invalid("turn taint update produced no record"))
    }

    pub(crate) fn downgrade_turn_taint_to_current_turn(
        &self,
        scope: &PerceptionScope,
        subject_incarnation: u64,
        event_scope: StoreEventScope,
        now_secs: u64,
    ) -> Result<bool> {
        scope.validate_contract()?;
        if event_scope.memory_space_id != scope.memory_space_id
            || event_scope.subject_id != scope.subject_id
            || subject_incarnation == 0
            || now_secs == 0
        {
            return Err(invalid("turn taint downgrade scope or time is invalid"));
        }
        let turn_id = scope
            .turn_id
            .as_deref()
            .ok_or_else(|| invalid("turn taint downgrade requires a bound turn_id"))?;
        let key = perception_turn_taint_key(
            &scope.memory_space_id,
            &scope.subject_id,
            subject_incarnation,
            &scope.session_id,
            turn_id,
        )?;
        let mut batch_opt = None;
        self.storage.with_snapshot(|snap| {
            let Some(before) = snap.get_json(PERCEPTION_TURN_TAINT_NAMESPACE, &key)? else {
                return Ok(());
            };
            let old: PerceptionTurnTaintV1 =
                bm_core::compact_runtime::json::from_value_ref(&before)
                    .map_err(|error| invalid(error.to_string()))?;
            old.validate_contract()?;
            if old.memory_space_id != scope.memory_space_id
                || old.subject_id != scope.subject_id
                || old.subject_incarnation != subject_incarnation
                || old.session_id != scope.session_id
                || old.turn_id != turn_id
            {
                return Err(invalid("turn taint owner differs from current scope"));
            }
            if old.retention_ceiling == PerceptionRetentionCeiling::CurrentTurn {
                return Ok(());
            }
            let mut taint = old;
            taint.retention_ceiling = PerceptionRetentionCeiling::CurrentTurn;
            taint.updated_at_unix_secs = now_secs.max(taint.updated_at_unix_secs);
            taint.validate_contract()?;
            let value = bm_core::compact_runtime::json::to_value(&taint)
                .map_err(|error| invalid(error.to_string()))?;
            let tx_id = format!(
                "perception-taint-downgrade:{}",
                &sha256_prefixed(
                    &bm_core::compact_runtime::json::to_vec(&(
                        key.as_str(),
                        taint.updated_at_unix_secs,
                        taint.source_commitments.len()
                    ))
                    .map_err(|error| invalid(error.to_string()))?
                )[7..]
            );
            let mut batch = WriteBatch::new(tx_id.clone())
                .with_expected_generation(snap.generation()?)
                .with_precondition(Precondition::JsonExact {
                    namespace: PERCEPTION_TURN_TAINT_NAMESPACE.into(),
                    key: key.clone(),
                    expected: before,
                })
                .with_mutation(Mutation::PutJson {
                    namespace: PERCEPTION_TURN_TAINT_NAMESPACE.into(),
                    key: key.clone(),
                    value,
                });
            batch.mutations.push(Mutation::AppendEvent(make_event(
                &tx_id,
                "taint_downgrade",
                MemoryStoreEventKind::MemoryControl,
                &event_scope,
                PERCEPTION_TURN_TAINT_NAMESPACE,
                &key,
                now_secs,
            )));
            batch_opt = Some(batch);
            Ok(())
        })?;
        match batch_opt {
            Some(batch) => {
                self.storage.commit(batch)?;
                Ok(true)
            }
            None => Ok(false),
        }
    }
}
