//! Single source of truth for optimistic-concurrency CAS preconditions targeting
//! Store v33 settled turn headers (`conversation_transcript_turn`).

use bm_core::memory::{ConversationKey, TranscriptTurnHeader};
use bm_core::{Error, Result};

use super::mutation::StoreJsonPrecondition;
use super::platform::StorePlatform;
use super::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;

pub(crate) struct LoadedTurnCasFence {
    pub(crate) storage_key: String,
    pub(crate) raw: serde_json::Value,
    pub(crate) header: TranscriptTurnHeader,
}

impl LoadedTurnCasFence {
    pub(crate) fn into_exact_precondition(self) -> StoreJsonPrecondition {
        TranscriptTurnCasFence::exact_precondition(self.storage_key, self.raw)
    }
}

pub(crate) struct TranscriptTurnCasFence;

impl TranscriptTurnCasFence {
    pub(crate) fn storage_key(key: &ConversationKey, subject_id: &str, turn_id: &str) -> String {
        TranscriptTurnHeader::storage_key_for(key, subject_id, turn_id)
    }

    pub(crate) fn load_settled(
        platform: &StorePlatform,
        key: &ConversationKey,
        subject_id: &str,
        turn_id: &str,
    ) -> Result<LoadedTurnCasFence> {
        let (storage_key, raw, header) =
            Self::read_settled(platform, key, subject_id, turn_id, "transcript_cas_fence")?;
        Ok(LoadedTurnCasFence {
            storage_key,
            raw,
            header,
        })
    }

    pub(crate) fn read_settled(
        platform: &StorePlatform,
        key: &ConversationKey,
        subject_id: &str,
        turn_id: &str,
        stage: &'static str,
    ) -> Result<(String, serde_json::Value, TranscriptTurnHeader)> {
        let storage_key = Self::storage_key(key, subject_id, turn_id);
        let raw = platform
            .read_json_docs_by_keys(
                CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                std::slice::from_ref(&storage_key),
            )?
            .into_iter()
            .next()
            .ok_or_else(|| Error::conflict(stage, "source transcript turn is missing"))?
            .value;
        let header: TranscriptTurnHeader = bm_core::compact_runtime::json::from_value(raw.clone())
            .map_err(|error| Error::config(stage, error.to_string()))?;
        header.validate_header()?;
        if header.turn_phase.is_open()
            || header.key != *key
            || header.mounted_subject_id != subject_id
            || header.turn_id != turn_id
        {
            return Err(Error::conflict(
                stage,
                "source transcript turn header is open or scope-mismatched",
            ));
        }
        Ok((storage_key, raw, header))
    }

    pub(crate) fn exact_precondition(
        storage_key: String,
        raw: serde_json::Value,
    ) -> StoreJsonPrecondition {
        StoreJsonPrecondition::Exact {
            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            key: storage_key,
            value: raw,
        }
    }
}
