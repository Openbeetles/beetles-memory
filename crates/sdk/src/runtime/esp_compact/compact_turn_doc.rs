//! Split-Boxed Compact Turn Document for `target-esp` (`SPEH1` Stack-Frame Hardening).
//!
//! Keeps every serde deserialization frame `<= 1.2 KiB` on 32-bit Xtensa by splitting
//! `TranscriptTurnRecord` into heap-boxed header, message/attachment body, and optional
//! `PostTurnLearningEvidenceV3` components.

use bm_core::memory::{
    ActorAttribution, ConversationKey, HostOpaqueRef, MemoryTurnDeliveryStatus, MemoryTurnSource,
    PostTurnLearningEvidenceV3, ToolObservationDigest, TranscriptAssistantMessageRecord,
    TranscriptExternalContentManifestV1, TranscriptLifecycleState, TranscriptMessageRecord,
    TranscriptPerceptionSourceUseV1, TranscriptRedactionState, TranscriptTurnRecord, TurnPhase,
    TurnTerminalStatus,
};
use bm_core::Result;
use serde::{Deserialize, Serialize};

use super::compact_turn_items::{
    append_compact_item_to_session_parts, item_chunk_key, CompactTurnItemChunkV1, NS_TX_ITEM,
};
use super::store::CompactMutation;

use super::store::CompactEspStore;
use super::turn_transcript_ops::NS_TX_TURN;
use super::MemoryRuntime;

fn is_false(v: &bool) -> bool {
    !*v
}
fn is_zero_u16(v: &u16) -> bool {
    *v == 0
}
fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}
fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CompactTurnV32ExtV1 {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_tool_call_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_seen_tool_call_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_execution_observation: bool,
    #[serde(default, skip_serializing_if = "is_zero_u16")]
    pub append_pages: u16,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_result_digests: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection_receipt_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CompactTurnHeadV1 {
    pub factual_admission_revision: u64,
    pub key: ConversationKey,
    pub turn_id: String,
    pub session_chat_id: String,
    pub canonical_turn_digest: String,
    pub sequence: u64,
    pub delivery_status: MemoryTurnDeliveryStatus,
    pub source: MemoryTurnSource,
    pub subject: String,
    pub source_scope: Option<Box<bm_core::memory::PrivateFactScope>>,
    pub learning_ceiling: bm_core::memory::authorization::LearningControls,
    pub mounted_relationship_id: Option<String>,
    pub actor: ActorAttribution,
    pub external_content_used: bool,
    pub lifecycle_state: TranscriptLifecycleState,
    pub redaction_state: TranscriptRedactionState,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub open: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_status: Option<TurnTerminalStatus>,
    #[serde(default, skip_serializing_if = "is_zero_u16")]
    pub item_chunk_count: u16,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub first_item_seq: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub last_item_seq: u64,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub item_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v32_ext: Option<Box<CompactTurnV32ExtV1>>,
}

impl CompactTurnHeadV1 {
    pub(super) fn turn_phase(&self) -> TurnPhase {
        if self.open {
            TurnPhase::Open
        } else {
            TurnPhase::Settled(
                self.terminal_status
                    .unwrap_or(TurnTerminalStatus::Completed),
            )
        }
    }

    pub(super) fn set_turn_phase(&mut self, phase: TurnPhase) {
        match phase {
            TurnPhase::Open => {
                self.open = true;
                self.terminal_status = None;
            }
            TurnPhase::Settled(status) => {
                self.open = false;
                self.terminal_status = Some(status);
            }
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CompactTurnBodyV1 {
    pub input_messages: Vec<TranscriptMessageRecord>,
    pub assistant_messages: Vec<TranscriptAssistantMessageRecord>,
    pub perception_source_uses: Vec<TranscriptPerceptionSourceUseV1>,
    pub external_content_manifest: Option<TranscriptExternalContentManifestV1>,
    pub tool_observations: Vec<ToolObservationDigest>,
    pub host_refs: Vec<HostOpaqueRef>,
    pub candidate_ids: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CompactStoredTurnV1 {
    pub head: Box<CompactTurnHeadV1>,
    pub body: Box<CompactTurnBodyV1>,
    pub learning_evidence: Option<Box<PostTurnLearningEvidenceV3>>,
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
    source_scope: &'a Option<Box<bm_core::memory::PrivateFactScope>>,
    learning_ceiling: bm_core::memory::authorization::LearningControls,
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
pub(super) fn into_turn_record_boxed(stored: CompactStoredTurnV1) -> Box<TranscriptTurnRecord> {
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
        source_scope: h.source_scope,
        learning_ceiling: h.learning_ceiling,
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
        settled_at: h.v32_ext.as_deref().and_then(|e| e.settled_at),
    })
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub(super) fn build_turn_record_from_delta_boxed(
    key: &ConversationKey,
    sequence: u64,
    delta: &bm_core::memory::CanonicalTurnDelta,
    _prepared_messages: &[bm_core::memory::TranscriptInputMessage],
    _committed_messages: &[bm_core::memory::CommittedSessionMessage],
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
        source_scope: None,
        learning_ceiling: bm_core::memory::authorization::LearningControls::DISABLED,
        mounted_relationship_id: None,
        actor,
        external_content_used: delta.external_content_used,
        lifecycle_state: TranscriptLifecycleState::Active,
        redaction_state: TranscriptRedactionState::RawAvailable,
        created_at: now_secs,
        updated_at: now_secs,
        open: false,
        terminal_status: None,
        item_chunk_count: 0,
        first_item_seq: 0,
        last_item_seq: 0,
        item_count: 0,
        supersedes_turn_id: None,
        v32_ext: None,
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

/// Applies a lifecycle/redaction state update to an existing `CompactStoredTurnV1`
/// in place while preserving all v32 header metadata, `item_chunk_count`, `supersedes_turn_id`,
/// and `v32_ext` (erasing raw bodies/metadata strictly on `RawDeleted`).
#[inline(never)]
pub(super) fn update_stored_turn_lifecycle_boxed(
    stored: &mut CompactStoredTurnV1,
    turn: &TranscriptTurnRecord,
) {
    stored.head.lifecycle_state = turn.lifecycle_state;
    stored.head.redaction_state = turn.redaction_state;
    stored.head.updated_at = stored.head.updated_at.max(turn.updated_at);
    if turn.lifecycle_state == TranscriptLifecycleState::RawDeleted
        || turn.redaction_state == TranscriptRedactionState::RawDeleted
    {
        stored.head.item_chunk_count = 0;
        stored.body.input_messages.clear();
        stored.body.assistant_messages.clear();
        stored.body.perception_source_uses.clear();
        stored.body.external_content_manifest = None;
        stored.body.tool_observations.clear();
        for host_ref in &mut stored.body.host_refs {
            host_ref.label = None;
        }
        stored.learning_evidence = None;
        if let Some(ext) = stored.head.v32_ext.as_deref_mut() {
            ext.has_execution_observation = false;
            ext.open_tool_call_ids.clear();
            ext.open_seen_tool_call_ids.clear();
            ext.tool_result_digests.clear();
            ext.selection_receipt_id = None;
        }
    }
}

#[inline(never)]
pub(super) fn put_stored_turn_boxed(
    key: &str,
    stored: &CompactStoredTurnV1,
) -> Result<CompactMutation> {
    CompactEspStore::put_json_serialized(NS_TX_TURN, key, stored)
}

#[inline(never)]
pub(super) fn put_turn_record_serialized(
    key: &str,
    r: &TranscriptTurnRecord,
) -> Result<CompactMutation> {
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
            source_scope: &r.source_scope,
            learning_ceiling: r.learning_ceiling,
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

impl MemoryRuntime {
    #[inline(never)]
    pub(super) fn load_stored_turn_raw_boxed(
        &self,
        key: &str,
        limit: usize,
    ) -> Result<Option<Box<CompactStoredTurnV1>>> {
        self.config
            .store
            .get_json_boxed_with_limit::<CompactStoredTurnV1>(NS_TX_TURN, key, limit)
    }

    #[inline(never)]
    pub(super) fn load_turn_chunk_boxed(
        &self,
        head_hash: &str,
        turn_seq: u64,
        chunk_idx: u16,
        limit: usize,
    ) -> Result<Box<CompactTurnItemChunkV1>> {
        let key = item_chunk_key(head_hash, turn_seq, chunk_idx);
        self.config
            .store
            .get_json_boxed_with_limit::<CompactTurnItemChunkV1>(NS_TX_ITEM, &key, limit)?
            .filter(|chunk| chunk.chunk_index == chunk_idx && !chunk.items.is_empty())
            .ok_or_else(|| {
                bm_core::Error::config_code(
                    "compact_esp_transcript",
                    "missing_or_invalid_item_chunk",
                )
            })
    }

    #[inline(never)]
    pub(super) fn load_stored_turn_boxed(
        &self,
        key: &str,
        limit: usize,
    ) -> Result<Option<Box<TranscriptTurnRecord>>> {
        let Some(stored) = self.load_stored_turn_raw_boxed(key, limit)? else {
            return Ok(None);
        };
        let chunk_count = stored.head.item_chunk_count;
        let head_hash = key.split(':').next().unwrap_or("");
        let seq = stored.head.sequence;
        let mut record = into_turn_record_boxed(*stored);
        if chunk_count > 0
            && record.redaction_state != TranscriptRedactionState::RawDeleted
            && record.input_messages.is_empty()
            && record.assistant_messages.is_empty()
        {
            for idx in 0..chunk_count {
                let chunk = self.load_turn_chunk_boxed(head_hash, seq, idx, limit)?;
                for item in &chunk.items {
                    append_compact_item_to_session_parts(
                        item,
                        &record.turn_id,
                        &record.actor,
                        &mut record.input_messages,
                        &mut record.assistant_messages,
                    );
                }
            }
        }
        Ok(Some(record))
    }
}
