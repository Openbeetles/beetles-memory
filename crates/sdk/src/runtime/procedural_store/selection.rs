//! Procedural selection authority persistence, receipt verification, store-image checks,
//! and first-intake validation over `MemoryStorage` + `StorageSnapshot`.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    CanonicalTurnDelta, MemoryTurnProjectionReceiptV2, PostTurnLearningEvidenceV3,
    PostTurnLearningInputV3, ProceduralFeedbackAuthorityV2, ProceduralFeedbackScopeIndexV2,
    ProceduralProducerBindingV1, ProceduralProducerHeadV1, SoulTurnSourceAdmissionV1,
    SoulTurnSourcePurposeV1, SubjectSoulExpectedStateV1, SubjectSoulLifecycleHeadV1,
    SubjectSoulScopeManifestV1, TranscriptTurnHeader, TranscriptTurnRecord,
};
use bm_core::skills::{
    agent_tool_experience_head_key, canonical_runtime_skill_owner_key,
    AgentToolExperienceHeadStateV3, AgentToolExperienceOwnerHeadV3,
    AgentToolExperienceOwningScopeV1, RuntimeSkillAvailability, RuntimeSkillLifecycleState,
    RuntimeSkillOwnerRecord, RuntimeSkillOwningScope,
};
use bm_core::task_execution::TaskLearningRecord;
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::soul_store::keys::{
    subject_soul_scope_key, SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::transcript_store::keys::scoped_task_learning_key;
use crate::storage::backend::{StorageSnapshot, STORAGE_TX_STAGE};
use crate::storage::types::{Mutation, Precondition, WriteBatch};

use super::signer::invalid;
use super::{
    authority_key, current_unix_secs, decode, encode, overlay_get, overlay_list_namespace,
    put_json, ProceduralSelectionAuthority, ProceduralSelectionSigner, ProceduralStore,
    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE, PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
    PROCEDURAL_PRODUCER_HEAD_NAMESPACE, PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE,
    RUNTIME_SKILL_RECORD_NAMESPACE,
};

const TASK_LEARNING_NAMESPACE: &str = "task_learning";
const SELECTION_RECEIPT_TTL_SECS: u64 = 86_400;

/// Clean intake authorization proof bound to `storage::types::Precondition`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProceduralIntakeProof {
    pub(crate) store_authority_digest: String,
    pub(crate) store_incarnation: String,
    pub(crate) current_head: ProceduralProducerHeadV1,
    pub(crate) evidence: PostTurnLearningEvidenceV3,
    pub(crate) source_preconditions: Vec<Precondition>,
}

impl ProceduralIntakeProof {
    pub(crate) fn authorizes(&self, record: &TranscriptTurnRecord) -> bool {
        record.learning_evidence.as_ref() == Some(&self.evidence)
            && record.canonical_turn_digest == self.evidence.canonical_turn_digest
            && record.key.memory_space_id == self.evidence.memory_space_id
            && record.subject == self.evidence.mounted_subject_id
            && record.key.conversation_id == self.evidence.conversation_id
            && record.turn_id == self.evidence.turn_id
            && record.key.channel_id == self.current_head.scope.channel_id
    }

    pub(crate) fn authorizes_header(&self, header: &TranscriptTurnHeader) -> bool {
        header.turn_phase.is_settled()
            && header.learning_evidence.as_deref() == Some(&self.evidence)
            && header.canonical_turn_digest.as_deref()
                == Some(self.evidence.canonical_turn_digest.as_str())
            && header.key.memory_space_id == self.evidence.memory_space_id
            && header.mounted_subject_id == self.evidence.mounted_subject_id
            && header.key.conversation_id == self.evidence.conversation_id
            && header.turn_id == self.evidence.turn_id
            && header.key.channel_id == self.current_head.scope.channel_id
    }
}

fn current_unix_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
}

pub(crate) fn read_procedural_selection_authority_in_snapshot(
    snap: &dyn StorageSnapshot,
    space: &str,
) -> Result<Option<ProceduralSelectionAuthority>> {
    let key = authority_key(space);
    let Some(value) = snap.get_json(PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE, &key)? else {
        return Ok(None);
    };
    let authority: ProceduralSelectionAuthority = decode(&value, "procedural_selection_authority")
        .map_err(|_| {
            Error::config(
                "procedural_selection_authority",
                "invalid persisted authority",
            )
        })?;
    authority.validate(&key)?;
    Ok(Some(authority))
}

pub(crate) fn require_procedural_selection_authority_in_snapshot(
    snap: &dyn StorageSnapshot,
    space: &str,
) -> Result<ProceduralSelectionAuthority> {
    read_procedural_selection_authority_in_snapshot(snap, space)?.ok_or_else(|| {
        Error::config(
            "procedural_selection_authority",
            "authority was not prepared",
        )
    })
}

pub(crate) fn verify_receipt_in_snapshot(
    snap: &dyn StorageSnapshot,
    receipt: &MemoryTurnProjectionReceiptV2,
) -> Result<()> {
    let authority =
        read_procedural_selection_authority_in_snapshot(snap, &receipt.identity.memory_space_id)?
            .ok_or_else(invalid)?;
    authority.verify(receipt)
}

fn verify_receipt_with_overlay(
    snap: &dyn StorageSnapshot,
    overlay: &BTreeMap<(String, String), Option<Value>>,
    receipt: &MemoryTurnProjectionReceiptV2,
) -> Result<()> {
    let key = authority_key(&receipt.identity.memory_space_id);
    let raw = overlay_get(
        snap,
        overlay,
        PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE,
        &key,
    )?
    .ok_or_else(invalid)?;
    let authority: ProceduralSelectionAuthority =
        decode(&raw, "procedural_selection_authority").map_err(|_| invalid())?;
    authority.validate(&key)?;
    authority.verify(receipt)
}

impl ProceduralStore {
    pub(crate) fn prepare_procedural_selection_authority(
        &self,
        memory_space_id: &str,
        now: u64,
        runtime_budget: &RuntimeBudgetReport,
    ) -> Result<()> {
        runtime_budget.validate_for_admission(current_unix_secs())?;
        if self
            .storage()
            .with_snapshot(|snap| {
                read_procedural_selection_authority_in_snapshot(snap, memory_space_id)
            })?
            .is_some()
        {
            return Ok(());
        }
        let key = authority_key(memory_space_id);
        let authority = ProceduralSelectionAuthority::fresh(memory_space_id, now)?;
        let value = encode(&authority, "procedural_selection_authority").map_err(|_| {
            Error::config(
                "procedural_selection_authority",
                "authority encoding failed",
            )
        })?;
        let batch = WriteBatch::new(format!(
            "procedural-selection-prepare:{}",
            current_unix_nanos()
        ))
        .with_precondition(Precondition::JsonAbsent {
            namespace: PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE.to_string(),
            key: key.clone(),
        })
        .with_mutation(put_json(
            PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE,
            &key,
            value,
        ));
        assert_selection_authority_immutable_in_batch(&batch, true)?;
        match self.storage().commit(batch) {
            Ok(_) => Ok(()),
            Err(Error::Conflict { stage, message })
                if stage == STORAGE_TX_STAGE && message == "precondition_json_not_absent" =>
            {
                let _winner = self.storage().with_snapshot(|snap| {
                    read_procedural_selection_authority_in_snapshot(snap, memory_space_id)?
                        .ok_or_else(|| {
                            Error::config("procedural_selection_authority", "CAS winner is missing")
                        })
                })?;
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn selection_signer_for_mount(
        &self,
        space: &str,
        now: u64,
        runtime_budget: &RuntimeBudgetReport,
        can_initialize: bool,
    ) -> Result<Option<ProceduralSelectionSigner>> {
        if let Some(authority) = self
            .storage()
            .with_snapshot(|snap| read_procedural_selection_authority_in_snapshot(snap, space))?
        {
            return Ok(Some(ProceduralSelectionSigner::from_authority(authority)));
        }
        if !can_initialize {
            return Ok(None);
        }
        self.prepare_procedural_selection_authority(space, now, runtime_budget)?;
        self.prepared_procedural_selection_signer(space).map(Some)
    }

    pub(crate) fn prepared_procedural_selection_signer(
        &self,
        space: &str,
    ) -> Result<ProceduralSelectionSigner> {
        self.storage()
            .with_snapshot(|snap| require_procedural_selection_authority_in_snapshot(snap, space))
            .map(ProceduralSelectionSigner::from_authority)
    }

    pub(crate) fn procedural_store_incarnation(&self, space: &str) -> Result<String> {
        self.storage()
            .with_snapshot(|snap| require_procedural_selection_authority_in_snapshot(snap, space))
            .map(|authority| authority.incarnation().to_owned())
    }

    pub(crate) fn verify_procedural_selection_receipt(
        &self,
        receipt: &MemoryTurnProjectionReceiptV2,
    ) -> Result<()> {
        self.storage()
            .with_snapshot(|snap| verify_receipt_in_snapshot(snap, receipt))
    }

    pub(crate) fn post_turn_learning_input_commitment(
        &self,
        space: &str,
        turn: &CanonicalTurnDelta,
        input: &PostTurnLearningInputV3,
    ) -> Result<String> {
        self.storage()
            .with_snapshot(|snap| require_procedural_selection_authority_in_snapshot(snap, space))?
            .learning_input_commitment(space, turn, input)
    }

    pub(crate) fn post_turn_learning_input_commitment_v32(
        &self,
        space: &str,
        canonical_turn_digest: &str,
        input: &PostTurnLearningInputV3,
    ) -> Result<String> {
        self.storage()
            .with_snapshot(|snap| require_procedural_selection_authority_in_snapshot(snap, space))?
            .learning_input_commitment_v32(space, canonical_turn_digest, input)
    }
}

/// Enforces write-once immutability of `procedural_selection_authorities_private`:
/// deletes are always forbidden, and puts are only allowed during explicit initialization
/// paired with an exact `JsonAbsent` CAS precondition and valid authority contract.
pub(crate) fn assert_selection_authority_immutable_in_batch(
    batch: &WriteBatch,
    allow_initialization: bool,
) -> Result<()> {
    for mutation in &batch.mutations {
        match mutation {
            Mutation::DeleteJson { namespace, .. }
            | Mutation::DeleteJsonIfPresent { namespace, .. }
                if namespace == PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE =>
            {
                return Err(Error::config(
                    "procedural_selection_authority",
                    "procedural selection authority cannot be deleted",
                ));
            }
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE => {
                if !allow_initialization {
                    return Err(Error::config(
                        "procedural_selection_authority",
                        "procedural selection authority can only be created via initialization",
                    ));
                }
                let has_absent = batch.preconditions.iter().any(|pre| {
                    matches!(
                        pre,
                        Precondition::JsonAbsent {
                            namespace: pre_ns,
                            key: pre_key,
                        } if pre_ns == namespace && pre_key == key
                    )
                });
                if !has_absent {
                    return Err(Error::config(
                        "procedural_selection_authority",
                        "procedural selection authority initialization requires JsonAbsent CAS",
                    ));
                }
                let authority: ProceduralSelectionAuthority =
                    decode(value, "procedural_selection_authority").map_err(|_| invalid())?;
                authority.validate(key)?;
            }
            _ => {}
        }
    }
    Ok(())
}

pub(crate) fn validate_turn_selection_evidence_with_overlay(
    snap: &dyn StorageSnapshot,
    overlay: &BTreeMap<(String, String), Option<Value>>,
    header: &TranscriptTurnHeader,
) -> Result<()> {
    header.validate_header()?;
    if header.turn_phase.is_open() {
        if header.learning_evidence.is_some() {
            return Err(invalid());
        }
        return Ok(());
    }
    let tool_observations = header
        .settled_summary
        .as_ref()
        .map(|summary| summary.tool_observations.as_slice())
        .unwrap_or(&[]);
    if let Some(evidence) = header.learning_evidence.as_deref() {
        if !evidence.validate_contract()
            || evidence.tool_call_count as usize != tool_observations.len()
            || evidence.memory_space_id != header.key.memory_space_id
            || evidence.mounted_subject_id != header.mounted_subject_id
            || evidence.conversation_id != header.key.conversation_id
            || evidence.turn_id != header.turn_id
        {
            return Err(invalid());
        }
        let Some(settled_at) = header.settled_at else {
            return Err(invalid());
        };
        let mut ids = BTreeSet::new();
        for feedback in &evidence.agent_tool_feedback {
            if !feedback.validates_canonical_turn(
                tool_observations,
                header.external_content_used,
                settled_at,
            ) || feedback
                .execution_facts
                .iter()
                .any(|fact| !ids.insert(&fact.observation_id))
            {
                return Err(invalid());
            }
        }
    }
    if let Some(receipt) = header
        .learning_evidence
        .as_deref()
        .and_then(|evidence| evidence.selection_receipt.as_ref())
    {
        if receipt.identity.memory_space_id != header.key.memory_space_id
            || receipt.identity.mounted_subject_id != header.mounted_subject_id
            || receipt.identity.channel != header.key.channel_id
            || receipt.identity.conversation_id != header.key.conversation_id
            || receipt.identity.turn_id != header.turn_id
        {
            return Err(invalid());
        }
        verify_receipt_with_overlay(snap, overlay, receipt)?;
    }
    Ok(())
}

/// Validates every persisted `procedural_selection_authorities_private` row and every
/// `conversation_transcript_turn` header's learning evidence and selection receipt HMAC.
pub(crate) fn validate_selection_store_image_in_snapshot(snap: &dyn StorageSnapshot) -> Result<()> {
    let empty = BTreeMap::new();
    validate_selection_store_image_with_overlay(snap, &empty)
}

/// Post-image variant of [`validate_selection_store_image_in_snapshot`] supporting pre-commit
/// batch overlays without mutating `snap`.
pub(crate) fn validate_selection_store_image_with_overlay(
    snap: &dyn StorageSnapshot,
    overlay: &BTreeMap<(String, String), Option<Value>>,
) -> Result<()> {
    for (key, value) in
        overlay_list_namespace(snap, overlay, PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE)?
    {
        let authority: ProceduralSelectionAuthority =
            decode(&value, "procedural_selection_authority").map_err(|_| invalid())?;
        authority.validate(&key)?;
    }
    for (_key, value) in
        overlay_list_namespace(snap, overlay, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE)?
    {
        let header: TranscriptTurnHeader =
            decode(&value, "procedural_selection_authority").map_err(|_| invalid())?;
        validate_turn_selection_evidence_with_overlay(snap, overlay, &header)?;
    }
    Ok(())
}

/// First-intake freshness, Soul admission, producer authority, tool head, runtime skill,
/// task learning, header-to-evidence binding, and receipt HMAC fence evaluated against `snap`.
pub(crate) fn validate_new_intakes_in_snapshot(
    snap: &dyn StorageSnapshot,
    after_turns: &[(String, Value)],
    proof: Option<&ProceduralIntakeProof>,
) -> Result<()> {
    let empty_overlay = BTreeMap::new();
    for (turn_key, value) in after_turns {
        let header: TranscriptTurnHeader =
            decode(value, "procedural_selection_authority").map_err(|_| invalid())?;
        validate_turn_selection_evidence_with_overlay(snap, &empty_overlay, &header)?;
        if header.turn_phase.is_open() {
            continue;
        }
        let Some(evidence) = header.learning_evidence.as_deref() else {
            continue;
        };
        if let Some(previous_val) =
            snap.get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, turn_key)?
        {
            let previous: TranscriptTurnHeader =
                decode(&previous_val, "procedural_selection_authority").map_err(|_| invalid())?;
            if previous.turn_phase.is_settled() {
                if previous.learning_evidence == header.learning_evidence {
                    continue;
                }
                return Err(invalid());
            }
            if previous.learning_evidence.is_some() {
                return Err(invalid());
            }
        }
        if let Some(receipt) = &evidence.selection_receipt {
            validate_soul_turn_admission_in_snapshot(snap, receipt)?;
        }
        validate_producer_and_tool_intake_in_snapshot(snap, &header, evidence, proof)?;
        if let Some(receipt) = &evidence.selection_receipt {
            let Some(settled_at) = header.settled_at else {
                return Err(invalid());
            };
            if receipt.issued_at > settled_at
                || settled_at >= receipt.expires_at
                || receipt.expires_at.saturating_sub(receipt.issued_at)
                    != SELECTION_RECEIPT_TTL_SECS
            {
                return Err(invalid());
            }
        }
        let mounted_scope = RuntimeSkillOwningScope::Subject {
            mounted_subject_id: header.mounted_subject_id.clone(),
        };
        for feedback in &evidence.runtime_skill_feedback {
            let scope = feedback.locator.owning_scope();
            if scope != &mounted_scope && scope != &RuntimeSkillOwningScope::SharedProgram {
                return Err(invalid());
            }
            let key = canonical_runtime_skill_owner_key(
                &header.key.memory_space_id,
                scope,
                feedback.locator.owner_id(),
            )?;
            let raw = snap
                .get_json(RUNTIME_SKILL_RECORD_NAMESPACE, &key)?
                .ok_or_else(invalid)?;
            let owner: RuntimeSkillOwnerRecord =
                decode(&raw, "procedural_selection_authority").map_err(|_| invalid())?;
            if !owner.validate_contract().accepted
                || owner.owner_revision != feedback.locator.owner_revision()
                || owner.content_digest != feedback.selected_content_digest
                || owner.memory_space_id != header.key.memory_space_id
                || &owner.owning_scope != scope
                || owner.lifecycle.availability != RuntimeSkillAvailability::Enabled
                || matches!(
                    owner.lifecycle.state,
                    RuntimeSkillLifecycleState::Retired | RuntimeSkillLifecycleState::Superseded
                )
            {
                return Err(invalid());
            }
        }
        for feedback in &evidence.task_learning_feedback {
            let scoped_key = scoped_task_learning_key(
                &header.key.memory_space_id,
                &header.mounted_subject_id,
                &feedback.learning_id,
            );
            let raw = snap
                .get_json(TASK_LEARNING_NAMESPACE, &scoped_key)?
                .ok_or_else(invalid)?;
            let owner: TaskLearningRecord =
                decode(&raw, "procedural_selection_authority").map_err(|_| invalid())?;
            let receipt = evidence.selection_receipt.as_ref().ok_or_else(invalid)?;
            if !owner.permits_usage_feedback(&header.key.channel_id, &receipt.identity.chat_id)
                || owner.canonical_content_digest()? != feedback.learning_digest
            {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

/// First-intake Soul generation fence inside the same snapshot as transcript settlement.
pub(crate) fn validate_soul_turn_admission_in_snapshot(
    snap: &dyn StorageSnapshot,
    receipt: &MemoryTurnProjectionReceiptV2,
) -> Result<()> {
    let Some(admission) = &receipt.soul_source_admission else {
        return Ok(());
    };
    let owner = &admission.owner;
    let key = subject_soul_scope_key(&owner.memory_space_id, &owner.subject_id, &owner.soul_id)?;
    let head_val = snap.get_json(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, &key)?;
    let manifest_val = snap.get_json(SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE, &key)?;
    let current = match (head_val, manifest_val) {
        (None, None)
            if matches!(
                &admission.basis,
                SubjectSoulExpectedStateV1::PristineAbsent { .. }
            ) =>
        {
            admission.clone()
        }
        (Some(head_raw), Some(manifest_raw)) => {
            let head: SubjectSoulLifecycleHeadV1 =
                decode(&head_raw, "procedural_selection_authority").map_err(|_| invalid())?;
            let manifest: SubjectSoulScopeManifestV1 =
                decode(&manifest_raw, "procedural_selection_authority").map_err(|_| invalid())?;
            head.validate_contract().map_err(|_| invalid())?;
            manifest.validate_contract().map_err(|_| invalid())?;
            if head.memory_space_id != owner.memory_space_id
                || head.subject_id != owner.subject_id
                || head.soul_id != owner.soul_id
                || manifest.memory_space_id != owner.memory_space_id
                || manifest.subject_id != owner.subject_id
                || manifest.soul_id != owner.soul_id
                || manifest.generation != head.generation
                || manifest.closure_digest != head.scope_manifest_digest
            {
                return Err(invalid());
            }
            SoulTurnSourceAdmissionV1 {
                purpose: manifest
                    .source_review
                    .pending_basis()
                    .map(|basis| SoulTurnSourcePurposeV1::SourceReview { basis })
                    .unwrap_or(SoulTurnSourcePurposeV1::Growth),
                owner: owner.clone(),
                basis: SubjectSoulExpectedStateV1::Exact {
                    generation: head.generation,
                    revision: head.current_revision,
                    lifecycle_state: head.state,
                    head_digest: head.head_digest,
                    manifest_digest: manifest.closure_digest,
                },
            }
        }
        _ => return Err(invalid()),
    };
    let current_generation = match current.basis {
        SubjectSoulExpectedStateV1::PristineAbsent { .. } => 1,
        SubjectSoulExpectedStateV1::Exact { generation, .. } => generation,
    };
    if admission.generation()? > current_generation {
        return Err(invalid());
    }
    Ok(())
}

fn validate_producer_and_tool_intake_in_snapshot(
    snap: &dyn StorageSnapshot,
    header: &TranscriptTurnHeader,
    evidence: &PostTurnLearningEvidenceV3,
    proof: Option<&ProceduralIntakeProof>,
) -> Result<()> {
    if let ProceduralFeedbackAuthorityV2::Producer {
        producer_revision, ..
    } = &evidence.authority
    {
        let proof = proof
            .filter(|candidate| candidate.authorizes_header(header))
            .ok_or_else(invalid)?;
        for precondition in &proof.source_preconditions {
            let matches = match precondition {
                Precondition::JsonExact {
                    namespace,
                    key,
                    expected,
                } => snap.get_json(namespace, key)?.as_ref() == Some(expected),
                Precondition::JsonAbsent { namespace, key } => {
                    snap.get_json(namespace, key)?.is_none()
                }
                Precondition::JsonPrefixCount { .. }
                | Precondition::BlobAbsent { .. }
                | Precondition::BlobExactSha256 { .. } => false,
            };
            if !matches {
                return Err(invalid());
            }
        }
        let authority =
            read_procedural_selection_authority_in_snapshot(snap, &evidence.memory_space_id)?
                .ok_or_else(invalid)?;
        if authority.incarnation() != proof.store_incarnation {
            return Err(invalid());
        }
        let head_raw = snap
            .get_json(
                PROCEDURAL_PRODUCER_HEAD_NAMESPACE,
                &producer_revision.binding_key,
            )?
            .ok_or_else(invalid)?;
        let head: ProceduralProducerHeadV1 =
            decode(&head_raw, "procedural_selection_authority").map_err(|_| invalid())?;
        if proof.current_head != head
            || !head.validate_contract()
            || !head.retained_revisions.contains(producer_revision)
        {
            return Err(invalid());
        }
        let materials = head
            .retained_revisions
            .iter()
            .map(|reference| {
                let raw = snap
                    .get_json(
                        PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
                        &reference.material_key(),
                    )?
                    .ok_or_else(invalid)?;
                decode::<ProceduralProducerBindingV1>(&raw, "procedural_selection_authority")
                    .map_err(|_| invalid())
            })
            .collect::<Result<Vec<_>>>()?;
        if !head.validates_materials(&materials) {
            return Err(invalid());
        }
        let historical = materials
            .iter()
            .find(|binding| binding.revision == producer_revision.revision)
            .ok_or_else(invalid)?;
        let current = materials.last().ok_or_else(invalid)?;
        let index_raw = snap
            .get_json(
                PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                &head.scope.scope_index_key()?,
            )?
            .ok_or_else(invalid)?;
        let index: ProceduralFeedbackScopeIndexV2 =
            decode(&index_raw, "procedural_selection_authority").map_err(|_| invalid())?;
        if index.validate().is_err() || !index.producer_heads.contains(&head.current) {
            return Err(invalid());
        }
        historical
            .authorize_evidence_with_current(current, &head.scope, evidence)
            .map_err(|_| invalid())?;
    }
    if let Some(receipt) = &evidence.selection_receipt {
        for selection in &receipt.agent_tool_experiences {
            if !evidence.agent_tool_feedback.iter().any(|feedback| {
                feedback.registry_ref == selection.registry_ref
                    && feedback.tool_id == selection.tool_id
                    && feedback.schema_fingerprint == selection.schema_fingerprint
            }) {
                continue;
            }
            let owner = bm_core::memory::GovernedMemoryOwnerRef::new(
                bm_core::memory::GovernedMemoryOwnerPlane::AgentToolExperience,
                &selection.experience_owner_id,
            );
            let scope = AgentToolExperienceOwningScopeV1::Subject {
                mounted_subject_id: header.mounted_subject_id.clone(),
            };
            let key = agent_tool_experience_head_key(&header.key.memory_space_id, &scope, &owner)?;
            let head_raw = snap
                .get_json(AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, &key)?
                .ok_or_else(invalid)?;
            let head: AgentToolExperienceOwnerHeadV3 =
                decode(&head_raw, "procedural_selection_authority").map_err(|_| invalid())?;
            if head.state == AgentToolExperienceHeadStateV3::Tombstoned
                || head.current_revision != selection.experience_revision
                || head.retained_revisions.last().is_none_or(|revision| {
                    revision.content_digest != selection.experience_content_digest
                })
            {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

pub(crate) use super::feedback_common::validate_and_pin_new_intakes_in_snapshot;
