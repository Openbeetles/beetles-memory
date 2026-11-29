//! Split-Boxed Compact Turn Document for `target-esp` (`SPEH1` Stack-Frame Hardening).
//!
//! Keeps every serde deserialization frame `<= 1.2 KiB` on 32-bit Xtensa by splitting
//! `TranscriptTurnRecord` into heap-boxed header, message/attachment body, and optional
//! `PostTurnLearningEvidenceV3` components.

use bm_core::memory::{
    ActorAttribution, ConversationKey, HostOpaqueRef, MemoryTurnDeliveryStatus, MemoryTurnSource,
    PostTurnLearningEvidenceV3, ToolObservationDigest, TranscriptAssistantMessageRecord,
    TranscriptExternalContentManifestV1, TranscriptLifecycleState, TranscriptMessageRecord,
    TranscriptPerceptionSourceUseV1, TranscriptRedactionState, TranscriptTurnRecord,
};
use bm_core::Result;
use serde::{Deserialize, Serialize};

use crate::store_internal::embedded_wal::EmbeddedRedoRecord;

use super::store::CompactEspStore;
use super::turn_transcript_ops::NS_TX_TURN;
use super::MemoryRuntime;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompactTurnHeadV1 {
    factual_admission_revision: u64,
    key: ConversationKey,
    turn_id: String,
    session_chat_id: String,
    canonical_turn_digest: String,
    sequence: u64,
    delivery_status: MemoryTurnDeliveryStatus,
    source: MemoryTurnSource,
    subject: String,
    mounted_relationship_id: Option<String>,
    actor: ActorAttribution,
    external_content_used: bool,
    lifecycle_state: TranscriptLifecycleState,
    redaction_state: TranscriptRedactionState,
    created_at: u64,
    updated_at: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompactTurnBodyV1 {
    input_messages: Vec<TranscriptMessageRecord>,
    assistant_messages: Vec<TranscriptAssistantMessageRecord>,
    perception_source_uses: Vec<TranscriptPerceptionSourceUseV1>,
    external_content_manifest: Option<TranscriptExternalContentManifestV1>,
    tool_observations: Vec<ToolObservationDigest>,
    host_refs: Vec<HostOpaqueRef>,
    candidate_ids: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompactStoredTurnV1 {
    head: Box<CompactTurnHeadV1>,
    body: Box<CompactTurnBodyV1>,
    learning_evidence: Option<Box<PostTurnLearningEvidenceV3>>,
}

#[derive(Serialize)]
struct CompactTurnHeadRefV1<'a> {
    factual_admission_revision: u64,
    key: &'a ConversationKey,
    turn_id: &'a str,
    session_chat_id: &'a str,
    canonical_turn_digest: &'a str,
    sequence: u64,
    delivery_status: MemoryTurnDeliveryStatus,
    source: &'a MemoryTurnSource,
    subject: &'a str,
    mounted_relationship_id: &'a Option<String>,
    actor: &'a ActorAttribution,
    external_content_used: bool,
    lifecycle_state: TranscriptLifecycleState,
    redaction_state: TranscriptRedactionState,
    created_at: u64,
    updated_at: u64,
}

#[derive(Serialize)]
struct CompactTurnBodyRefV1<'a> {
    input_messages: &'a [TranscriptMessageRecord],
    assistant_messages: &'a [TranscriptAssistantMessageRecord],
    perception_source_uses: &'a [TranscriptPerceptionSourceUseV1],
    external_content_manifest: &'a Option<TranscriptExternalContentManifestV1>,
    tool_observations: &'a [ToolObservationDigest],
    host_refs: &'a [HostOpaqueRef],
    candidate_ids: &'a [String],
}

#[derive(Serialize)]
struct CompactStoredTurnRefV1<'a> {
    head: CompactTurnHeadRefV1<'a>,
    body: CompactTurnBodyRefV1<'a>,
    learning_evidence: &'a Option<PostTurnLearningEvidenceV3>,
}

#[inline(never)]
fn into_turn_record_boxed(stored: CompactStoredTurnV1) -> Box<TranscriptTurnRecord> {
    let h = stored.head;
    let b = stored.body;
    Box::new(TranscriptTurnRecord {
        factual_admission_revision: h.factual_admission_revision,
        key: h.key,
        turn_id: h.turn_id,
        session_chat_id: h.session_chat_id,
        canonical_turn_digest: h.canonical_turn_digest,
        sequence: h.sequence,
        delivery_status: h.delivery_status,
        source: h.source,
        subject: h.subject,
        mounted_relationship_id: h.mounted_relationship_id,
        actor: h.actor,
        input_messages: b.input_messages,
        assistant_messages: b.assistant_messages,
        perception_source_uses: b.perception_source_uses,
        external_content_manifest: b.external_content_manifest,
        tool_observations: b.tool_observations,
        host_refs: b.host_refs,
        learning_evidence: stored.learning_evidence.map(|e| *e),
        external_content_used: h.external_content_used,
        candidate_ids: b.candidate_ids,
        lifecycle_state: h.lifecycle_state,
        redaction_state: h.redaction_state,
        created_at: h.created_at,
        updated_at: h.updated_at,
    })
}

#[inline(never)]
pub(super) fn build_turn_record_from_delta_boxed(
    key: &ConversationKey,
    sequence: u64,
    delta: &bm_core::memory::CanonicalTurnDelta,
    host_refs: Vec<HostOpaqueRef>,
    learning_evidence: Option<Box<PostTurnLearningEvidenceV3>>,
    now_secs: u64,
) -> Result<Box<TranscriptTurnRecord>> {
    let (actor, input_messages, assistant_messages, canonical_turn_digest) =
        TranscriptTurnRecord::prepare_delta_turn_parts(key, delta, now_secs)?;
    let head = Box::new(CompactTurnHeadV1 {
        factual_admission_revision: 0,
        key: key.clone(),
        turn_id: delta.turn_id.clone(),
        session_chat_id: delta.conversation.chat_id.clone(),
        canonical_turn_digest,
        sequence,
        delivery_status: delta.delivery_status,
        source: delta.source.clone(),
        subject: delta.subject.clone(),
        mounted_relationship_id: None,
        actor,
        external_content_used: delta.external_content_used,
        lifecycle_state: TranscriptLifecycleState::Active,
        redaction_state: TranscriptRedactionState::RawAvailable,
        created_at: now_secs,
        updated_at: now_secs,
    });
    let body = Box::new(CompactTurnBodyV1 {
        input_messages,
        assistant_messages,
        perception_source_uses: Vec::new(),
        external_content_manifest: None,
        tool_observations: delta.tool_observations.clone(),
        host_refs,
        candidate_ids: delta.candidate_ids.clone(),
    });
    let record = into_turn_record_boxed(CompactStoredTurnV1 {
        head,
        body,
        learning_evidence,
    });
    record.validate_canonical_intake()?;
    Ok(record)
}

#[inline(never)]
pub(super) fn put_turn_record_serialized(
    key: &str,
    r: &TranscriptTurnRecord,
) -> Result<EmbeddedRedoRecord> {
    let view = CompactStoredTurnRefV1 {
        head: CompactTurnHeadRefV1 {
            factual_admission_revision: r.factual_admission_revision,
            key: &r.key,
            turn_id: &r.turn_id,
            session_chat_id: &r.session_chat_id,
            canonical_turn_digest: &r.canonical_turn_digest,
            sequence: r.sequence,
            delivery_status: r.delivery_status,
            source: &r.source,
            subject: &r.subject,
            mounted_relationship_id: &r.mounted_relationship_id,
            actor: &r.actor,
            external_content_used: r.external_content_used,
            lifecycle_state: r.lifecycle_state,
            redaction_state: r.redaction_state,
            created_at: r.created_at,
            updated_at: r.updated_at,
        },
        body: CompactTurnBodyRefV1 {
            input_messages: &r.input_messages,
            assistant_messages: &r.assistant_messages,
            perception_source_uses: &r.perception_source_uses,
            external_content_manifest: &r.external_content_manifest,
            tool_observations: &r.tool_observations,
            host_refs: &r.host_refs,
            candidate_ids: &r.candidate_ids,
        },
        learning_evidence: &r.learning_evidence,
    };
    CompactEspStore::put_json_serialized(NS_TX_TURN, key, &view)
}

#[derive(Deserialize)]
struct CompactTurnStateOnly {
    lifecycle_state: TranscriptLifecycleState,
}

#[derive(Deserialize)]
struct CompactTurnLifecycleProbe {
    head: CompactTurnStateOnly,
}

impl MemoryRuntime {
    #[inline(never)]
    pub(super) fn is_stored_turn_active(&self, key: &str) -> bool {
        self.config
            .store
            .get_json::<CompactTurnLifecycleProbe>(NS_TX_TURN, key)
            .ok()
            .flatten()
            .is_some_and(|probe| probe.head.lifecycle_state == TranscriptLifecycleState::Active)
    }

    #[inline(never)]
    pub(super) fn load_stored_turn_boxed(
        &self,
        key: &str,
    ) -> Result<Option<Box<TranscriptTurnRecord>>> {
        let Some(stored) = self
            .config
            .store
            .get_json::<CompactStoredTurnV1>(NS_TX_TURN, key)?
        else {
            return Ok(None);
        };
        Ok(Some(into_turn_record_boxed(stored)))
    }

    #[inline(never)]
    pub(super) fn list_stored_turns(
        &self,
        prefix: &str,
        limit: usize,
    ) -> Result<Vec<(String, Box<TranscriptTurnRecord>)>> {
        let raws = self.config.store.list_raw_prefix(NS_TX_TURN, prefix, limit);
        let mut out = Vec::with_capacity(raws.len());
        for (k, raw) in raws {
            let stored =
                bm_core::compact_runtime::json::from_slice::<Box<CompactStoredTurnV1>>(&raw)
                    .map_err(|e| {
                        bm_core::Error::config("compact_esp_store_decode", e.to_string())
                    })?;
            out.push((k, into_turn_record_boxed(*stored)));
        }
        Ok(out)
    }
}
