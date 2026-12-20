use super::*;
use crate::store_internal::transcript_cursor::fresh_keyring;
pub(super) use crate::store_internal::transcript_cursor::MountCursorSeed;

pub(crate) fn load_query_keyring_with_reader(
    memory_space_id: &str,
    read_json: &mut dyn FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<TranscriptQueryKeyringV1> {
    stored_query_keyring_with_reader(memory_space_id, read_json)?.ok_or_else(|| {
        Error::config(
            "conversation_transcript_query_cursor",
            "query keyring is missing",
        )
    })
}

fn stored_query_keyring_with_reader(
    memory_space_id: &str,
    read_json: &mut dyn FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<Option<TranscriptQueryKeyringV1>> {
    let key = keyring_key(memory_space_id);
    let Some(value) = read_json(TRANSCRIPT_QUERY_KEYRING_NAMESPACE, &key)? else {
        return Ok(None);
    };
    let keyring = bm_core::compact_runtime::json::from_value::<TranscriptQueryKeyringV1>(value)
        .map_err(|error| {
            Error::config("conversation_transcript_query_cursor", error.to_string())
        })?;
    keyring.validate_for_memory_space(memory_space_id)?;
    Ok(Some(keyring))
}

impl StorePlatform {
    pub(super) fn load_query_keyring(
        &self,
        memory_space_id: &str,
    ) -> Result<TranscriptQueryKeyringV1> {
        load_query_keyring_with_reader(memory_space_id, &mut |ns, key| {
            self.engine.get_json_value(ns, key)
        })
    }

    fn stored_query_keyring(
        &self,
        memory_space_id: &str,
    ) -> Result<Option<TranscriptQueryKeyringV1>> {
        stored_query_keyring_with_reader(memory_space_id, &mut |ns, key| {
            self.engine.get_json_value(ns, key)
        })
    }

    pub(super) fn fresh_query_keyring(
        memory_space_id: &str,
        now: u64,
    ) -> Result<TranscriptQueryKeyringV1> {
        fresh_keyring(memory_space_id, now)
    }

    pub(super) fn plan_query_keyring(
        &self,
        memory_space_id: &str,
    ) -> Result<Option<RecallIndexMutationPlan>> {
        let key = keyring_key(memory_space_id);
        let before = self
            .engine
            .get_json_value(TRANSCRIPT_QUERY_KEYRING_NAMESPACE, &key)?;
        let now = current_unix_secs();
        let previous = before
            .as_ref()
            .map(|value| {
                bm_core::compact_runtime::json::from_value::<TranscriptQueryKeyringV1>(
                    value.clone(),
                )
            })
            .transpose()
            .map_err(|error| {
                Error::config("conversation_transcript_query_cursor", error.to_string())
            })?;
        if let Some(existing) = previous.as_ref() {
            existing.validate_for_memory_space(memory_space_id)?;
            if existing.current.expires_at > now.saturating_add(604_800) {
                if existing
                    .previous
                    .as_ref()
                    .is_some_and(|key| key.expires_at <= now)
                {
                    let mut pruned = existing.clone();
                    pruned.previous = None;
                    return Ok(Some((
                        TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
                        key,
                        bm_core::compact_runtime::json::to_value(pruned).map_err(|error| {
                            Error::config("conversation_transcript_query_cursor", error.to_string())
                        })?,
                        before,
                    )));
                }
                return Ok(None);
            }
        }
        let mut keyring = Self::fresh_query_keyring(memory_space_id, now)?;
        if let Some(previous) = previous {
            keyring.incarnation = previous.incarnation;
            keyring.previous = Some(previous.current).filter(|key| key.expires_at > now);
        }
        Ok(Some((
            TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
            key,
            bm_core::compact_runtime::json::to_value(keyring).map_err(|error| {
                Error::config("conversation_transcript_query_cursor", error.to_string())
            })?,
            before,
        )))
    }

    pub(super) fn ensure_query_keyring(
        &self,
        memory_space_id: &str,
        mounted_subject_id: &str,
        channel_id: Option<&str>,
    ) -> Result<TranscriptQueryKeyringV1> {
        if self.open_report.mount_mode == crate::StoreMountMode::ReadOnlyCapacity {
            let seed = &self.mount_cursor_seed;
            let now = current_unix_secs();
            if let Some(ring) = self.stored_query_keyring(memory_space_id)? {
                if ring.current.expires_at > now {
                    return Ok(ring);
                }
            }
            return Ok(seed.keyring(memory_space_id, now));
        }
        let _transaction_guard = self.lock_transaction("conversation_transcript_query_keyring")?;
        if let Some(plan) = self.plan_query_keyring(memory_space_id)? {
            let mut scope = self.recall_scope();
            scope.memory_space_id = memory_space_id.to_string();
            scope.subject_id = mounted_subject_id.to_string();
            if let Some(channel_id) = channel_id {
                scope.channel = channel_id.to_string();
            }
            self.commit_recall_indexed_mutations(
                "conversation.transcript.query_keyring.rotate",
                scope,
                Vec::new(),
                vec![plan],
            )?;
        }
        self.load_query_keyring(memory_space_id)
    }
}
