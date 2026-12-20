//! Store-incarnation authority for delivered procedural selection evidence.
//! Receipt TTL is an intake policy; durable evidence authentication has no wall clock.
#[cfg(not(feature = "target-esp"))]
use std::collections::BTreeMap;

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::MemoryTurnProjectionReceiptV2;
#[cfg(not(feature = "target-esp"))]
use bm_core::memory::TranscriptTurnRecord;
use bm_core::{Error, Result};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
#[cfg(not(feature = "target-esp"))]
use serde_json::Value;
use sha2::{Digest, Sha256};

#[cfg_attr(feature = "target-esp", allow(dead_code))]
pub(crate) const NAMESPACE: &str = "procedural_selection_authorities_private";
const DOMAIN: &[u8] = b"beetle.turn-projection.authority.v2\0";

#[cfg(not(feature = "target-esp"))]
#[path = "procedural_selection/producer_intake.rs"]
mod producer_intake;

#[cfg(all(feature = "deferred-source-proof", not(feature = "target-esp")))]
mod deferred_sources;
#[cfg(all(feature = "deferred-source-proof", not(feature = "target-esp")))]
pub(crate) use deferred_sources::MAX_SEALED_DEFERRED_SOURCES_BYTES;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProceduralSelectionAuthority {
    schema_version: u32,
    memory_space_id: String,
    incarnation: String,
    signing_key_id: String,
    created_at: u64,
    secret_hex: String,
}

/// Prepared at runtime construction, never acquired by projection's read path.
/// This capability authenticates delivery only; Store admission independently verifies it.
#[derive(Clone)]
pub(crate) struct ProceduralSelectionSigner(ProceduralSelectionAuthority);

impl std::fmt::Debug for ProceduralSelectionSigner {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ProceduralSelectionSigner([redacted])")
    }
}

impl ProceduralSelectionSigner {
    pub(crate) fn from_authority(authority: ProceduralSelectionAuthority) -> Self {
        Self(authority)
    }

    pub(crate) fn sign(&self, receipt: &mut MemoryTurnProjectionReceiptV2) -> Result<()> {
        canonicalize_procedural_selections(receipt)?;
        self.0.sign(receipt)
    }
}

// Both projections sign exactly the byte order verified by Core. Rust enum
// ordering (notably Subject versus SharedProgram) differs from wire order.
fn canonicalize_procedural_selections(receipt: &mut MemoryTurnProjectionReceiptV2) -> Result<()> {
    fn sort<T: Serialize>(values: &mut Vec<T>) -> Result<()> {
        if values.len() < 2 {
            return Ok(());
        }
        let mut encoded = values
            .drain(..)
            .map(|value| {
                bm_core::compact_runtime::json::to_vec(&value)
                    .map(|bytes| (bytes, value))
                    .map_err(|error| {
                        Error::config("procedural_selection_canonical", error.to_string())
                    })
            })
            .collect::<Result<Vec<_>>>()?;
        encoded.compact_sort_by(|left, right| left.0.cmp(&right.0));
        if encoded.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return Err(Error::config(
                "procedural_selection_canonical",
                "duplicate delivered owner binding",
            ));
        }
        values.extend(encoded.into_iter().map(|(_, value)| value));
        Ok(())
    }
    sort(&mut receipt.standard_agent_skills)?;
    sort(&mut receipt.runtime_skills)?;
    sort(&mut receipt.task_learnings)?;
    sort(&mut receipt.agent_tool_experiences)
}

fn invalid() -> Error {
    Error::config(
        "procedural_selection_authority",
        "procedural selection authority or authentication is invalid",
    )
}

fn digest(domain: &[u8], bytes: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(domain);
    hash.update(bytes);
    format!("sha256:{:x}", hash.finalize())
}

pub(crate) fn authority_key(space: &str) -> String {
    digest(
        b"procedural-selection-authority-address-v1\0",
        space.as_bytes(),
    )
}

impl ProceduralSelectionAuthority {
    /// Private equality commitment for the original submission, including
    /// rejected material. Never expose raw-input hashes in reports or exports.
    #[cfg_attr(feature = "target-esp", allow(dead_code))]
    pub(crate) fn learning_input_commitment(
        &self,
        space: &str,
        turn: &bm_core::memory::CanonicalTurnDelta,
        input: &bm_core::memory::PostTurnLearningInputV3,
    ) -> Result<String> {
        self.validate(&authority_key(space))?;
        if self.memory_space_id != space {
            return Err(invalid());
        }
        let bytes =
            bm_core::compact_runtime::json::to_vec(&(space, turn, input)).map_err(|_| invalid())?;
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.secret()?).map_err(|_| invalid())?;
        mac.update(b"beetle.post-turn-learning.submission.v3\0");
        mac.update(self.incarnation.as_bytes());
        mac.update(&bytes);
        Ok(format!("sha256:{:x}", mac.finalize().into_bytes()))
    }

    /// Private equality commitment for a v32+ unified-turn submission bound to
    /// the settled `canonical_turn_digest`, keyed by the Store-private secret.
    #[cfg_attr(feature = "target-esp", allow(dead_code))]
    pub(crate) fn learning_input_commitment_v32(
        &self,
        space: &str,
        canonical_turn_digest: &str,
        input: &bm_core::memory::PostTurnLearningInputV3,
    ) -> Result<String> {
        self.validate(&authority_key(space))?;
        if self.memory_space_id != space {
            return Err(invalid());
        }
        let bytes = bm_core::compact_runtime::json::to_vec(&(space, canonical_turn_digest, input))
            .map_err(|_| invalid())?;
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.secret()?).map_err(|_| invalid())?;
        mac.update(b"beetle.post-turn-learning.v32-submission.v1\0");
        mac.update(self.incarnation.as_bytes());
        mac.update(&bytes);
        Ok(format!("sha256:{:x}", mac.finalize().into_bytes()))
    }

    #[cfg(not(feature = "target-esp"))]
    pub(crate) fn incarnation(&self) -> &str {
        &self.incarnation
    }

    pub(crate) fn fresh(space: &str, now: u64) -> Result<Self> {
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).map_err(|_| invalid())?;
        let secret_hex = secret.iter().map(|byte| format!("{byte:02x}")).collect();
        let incarnation = digest(b"procedural-selection-incarnation-v1\0", &secret);
        let signing_key_id = digest(b"procedural-selection-key-id-v1\0", &secret);
        let value = Self {
            schema_version: 1,
            memory_space_id: space.to_owned(),
            incarnation,
            signing_key_id,
            created_at: now,
            secret_hex,
        };
        value.validate(&authority_key(space))?;
        Ok(value)
    }

    fn secret(&self) -> Result<[u8; 32]> {
        if self.secret_hex.len() != 64
            || !self
                .secret_hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(invalid());
        }
        let mut result = [0; 32];
        for (index, byte) in result.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&self.secret_hex[index * 2..index * 2 + 2], 16)
                .map_err(|_| invalid())?;
        }
        Ok(result)
    }

    pub(crate) fn validate(&self, key: &str) -> Result<()> {
        let secret = self.secret()?;
        if self.schema_version != 1
            || self.created_at == 0
            || self.memory_space_id.is_empty()
            || self.memory_space_id.trim() != self.memory_space_id
            || key != authority_key(&self.memory_space_id)
            || self.incarnation != digest(b"procedural-selection-incarnation-v1\0", &secret)
            || self.signing_key_id != digest(b"procedural-selection-key-id-v1\0", &secret)
        {
            return Err(invalid());
        }
        Ok(())
    }

    fn mac(&self, receipt: &MemoryTurnProjectionReceiptV2) -> Result<Hmac<Sha256>> {
        self.validate(&authority_key(&receipt.identity.memory_space_id))?;
        if receipt.identity.memory_space_id != self.memory_space_id
            || receipt.signing_key_id != self.signing_key_id
        {
            return Err(invalid());
        }
        let mut claims =
            bm_core::compact_runtime::json::to_value(receipt).map_err(|_| invalid())?;
        claims
            .as_object_mut()
            .ok_or_else(invalid)?
            .remove("authority_tag");
        let encoded = bm_core::compact_runtime::json::to_vec(&claims).map_err(|_| invalid())?;
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.secret()?).map_err(|_| invalid())?;
        mac.update(DOMAIN);
        mac.update(self.incarnation.as_bytes());
        mac.update(&encoded);
        Ok(mac)
    }

    pub(crate) fn sign(&self, receipt: &mut MemoryTurnProjectionReceiptV2) -> Result<()> {
        receipt.signing_key_id = self.signing_key_id.clone();
        receipt.selection_digest = receipt.canonical_selection_digest()?;
        receipt.receipt_ref = receipt.canonical_receipt_ref()?;
        receipt.authority_tag = format!("sha256:{:x}", self.mac(receipt)?.finalize().into_bytes());
        self.verify(receipt)
    }

    pub(crate) fn verify(&self, receipt: &MemoryTurnProjectionReceiptV2) -> Result<()> {
        if !receipt.validate_contract() {
            return Err(invalid());
        }
        let hex = receipt
            .authority_tag
            .strip_prefix("sha256:")
            .ok_or_else(invalid)?;
        if hex.len() != 64 || !hex.is_ascii() {
            return Err(invalid());
        }
        let mut tag = [0; 32];
        for (index, byte) in tag.iter_mut().enumerate() {
            *byte =
                u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).map_err(|_| invalid())?;
        }
        self.mac(receipt)?.verify_slice(&tag).map_err(|_| invalid())
    }
}

#[cfg(not(feature = "target-esp"))]
pub(crate) fn verify_receipt_in_json(
    receipt: &MemoryTurnProjectionReceiptV2,
    json: &BTreeMap<(String, String), Value>,
) -> Result<()> {
    let key = authority_key(&receipt.identity.memory_space_id);
    let value = json
        .get(&(NAMESPACE.to_owned(), key.clone()))
        .ok_or_else(invalid)?;
    let authority: ProceduralSelectionAuthority =
        bm_core::compact_runtime::json::from_value(value.clone()).map_err(|_| invalid())?;
    authority.validate(&key)?;
    authority.verify(receipt)
}

#[cfg(not(feature = "target-esp"))]
pub(crate) fn validate_store_image(json: &BTreeMap<(String, String), Value>) -> Result<()> {
    for ((namespace, key), value) in json {
        if namespace == NAMESPACE {
            let authority: ProceduralSelectionAuthority =
                bm_core::compact_runtime::json::from_value(value.clone()).map_err(|_| invalid())?;
            authority.validate(key)?;
        } else if namespace
            == crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
        {
            let header: bm_core::memory::TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value(value.clone()).map_err(|_| invalid())?;
            header.validate_header()?;
            if header.turn_phase.is_open() {
                if header.learning_evidence.is_some() {
                    return Err(invalid());
                }
                continue;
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
                let mut ids = std::collections::BTreeSet::new();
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
                verify_receipt_in_json(receipt, json)?;
            }
        }
    }
    Ok(())
}

#[cfg(not(feature = "target-esp"))]
pub(crate) fn intake_dependencies(
    header: &bm_core::memory::TranscriptTurnHeader,
) -> Result<Vec<(String, String)>> {
    let Some(evidence) = header.learning_evidence.as_deref() else {
        return Ok(Vec::new());
    };
    let mut addresses = Vec::new();
    if let bm_core::memory::ProceduralFeedbackAuthorityV2::Producer {
        producer_revision, ..
    } = &evidence.authority
    {
        addresses.push((NAMESPACE.into(), authority_key(&evidence.memory_space_id)));
        addresses.push((
            super::schema::PROCEDURAL_PRODUCER_BINDING_NAMESPACE.into(),
            producer_revision.material_key(),
        ));
        addresses.push((
            super::schema::PROCEDURAL_PRODUCER_HEAD_NAMESPACE.into(),
            producer_revision.binding_key.clone(),
        ));
    }
    for feedback in &evidence.runtime_skill_feedback {
        addresses.push((
            super::schema::RUNTIME_SKILL_RECORD_NAMESPACE.to_owned(),
            bm_core::skills::canonical_runtime_skill_owner_key(
                &header.key.memory_space_id,
                feedback.locator.owning_scope(),
                feedback.locator.owner_id(),
            )?,
        ));
    }
    for feedback in &evidence.task_learning_feedback {
        addresses.push((
            "task_learning".to_owned(),
            super::unified_transcript::scoped_task_learning_key(
                &header.key.memory_space_id,
                &header.mounted_subject_id,
                &feedback.learning_id,
            ),
        ));
    }
    if let Some(receipt) = &evidence.selection_receipt {
        // A signed projection is also used by runtime-owned Soul evidence.
        // Its authority must be present in every bounded transaction snapshot,
        // independently of whether a procedural producer supplied the turn.
        addresses.push((
            NAMESPACE.into(),
            authority_key(&receipt.identity.memory_space_id),
        ));
        if let Some(admission) = &receipt.soul_source_admission {
            let owner = &admission.owner;
            let key = super::schema::subject_soul_scope_key(
                &owner.memory_space_id,
                &owner.subject_id,
                &owner.soul_id,
            )?;
            addresses.push((
                super::schema::SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                key.clone(),
            ));
            addresses.push((
                super::schema::SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(),
                key,
            ));
        }
        producer_intake::append_tool_experience_intake_dependencies(
            header,
            evidence,
            &mut addresses,
        )?;
    }
    Ok(addresses)
}

/// Freshness is a first-intake fence, not a rule imposed on durable historical receipts.
#[cfg(not(feature = "target-esp"))]
pub(crate) fn validate_new_intakes(
    before: &BTreeMap<(String, String), Value>,
    after: &BTreeMap<(String, String), Value>,
    authority: Option<&crate::learning::ProceduralIntakeAuthorization>,
) -> Result<()> {
    for (address, value) in after.iter().filter(|(address, _)| {
        address.0
            == crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
    }) {
        let header: bm_core::memory::TranscriptTurnHeader =
            bm_core::compact_runtime::json::from_value(value.clone()).map_err(|_| invalid())?;
        if header.turn_phase.is_open() {
            if header.learning_evidence.is_some() {
                return Err(invalid());
            }
            continue;
        }
        let Some(evidence) = header.learning_evidence.as_deref() else {
            continue;
        };
        if let Some(previous_val) = before.get(address) {
            let previous: bm_core::memory::TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value(previous_val.clone())
                    .map_err(|_| invalid())?;
            if previous.turn_phase.is_settled() {
                if previous.learning_evidence == header.learning_evidence {
                    continue;
                }
                // A settled historical raw transcript cannot acquire or replace learning authority later.
                return Err(invalid());
            }
            if previous.learning_evidence.is_some() {
                return Err(invalid());
            }
        }
        if !evidence.validate_contract() {
            return Err(invalid());
        }
        if let Some(receipt) = &evidence.selection_receipt {
            validate_soul_turn_admission(receipt, before)?;
        }
        producer_intake::validate_producer_and_tool_intake(&header, evidence, before, authority)?;
        if let Some(receipt) = &evidence.selection_receipt {
            let Some(settled_at) = header.settled_at else {
                return Err(invalid());
            };
            if receipt.issued_at > settled_at
                || settled_at >= receipt.expires_at
                || receipt.expires_at.saturating_sub(receipt.issued_at) != 86_400
            {
                return Err(invalid());
            }
        }
        let mounted_scope = bm_core::skills::RuntimeSkillOwningScope::Subject {
            mounted_subject_id: header.mounted_subject_id.clone(),
        };
        for feedback in &evidence.runtime_skill_feedback {
            let scope = feedback.locator.owning_scope();
            if scope != &mounted_scope
                && scope != &bm_core::skills::RuntimeSkillOwningScope::SharedProgram
            {
                return Err(invalid());
            }
            let key = bm_core::skills::canonical_runtime_skill_owner_key(
                &header.key.memory_space_id,
                scope,
                feedback.locator.owner_id(),
            )?;
            let owner: bm_core::skills::RuntimeSkillOwnerRecord =
                bm_core::compact_runtime::json::from_value(
                    before
                        .get(&(
                            super::schema::RUNTIME_SKILL_RECORD_NAMESPACE.to_owned(),
                            key,
                        ))
                        .ok_or_else(invalid)?
                        .clone(),
                )
                .map_err(|_| invalid())?;
            if !owner.validate_contract().accepted
                || owner.owner_revision != feedback.locator.owner_revision()
                || owner.content_digest != feedback.selected_content_digest
                || owner.memory_space_id != header.key.memory_space_id
                || &owner.owning_scope != scope
                || owner.lifecycle.availability
                    != bm_core::skills::RuntimeSkillAvailability::Enabled
                || matches!(
                    owner.lifecycle.state,
                    bm_core::skills::RuntimeSkillLifecycleState::Retired
                        | bm_core::skills::RuntimeSkillLifecycleState::Superseded
                )
            {
                return Err(invalid());
            }
        }
        for feedback in &evidence.task_learning_feedback {
            let scoped_key = super::unified_transcript::scoped_task_learning_key(
                &header.key.memory_space_id,
                &header.mounted_subject_id,
                &feedback.learning_id,
            );
            let owner: bm_core::task_execution::TaskLearningRecord =
                bm_core::compact_runtime::json::from_value(
                    before
                        .get(&("task_learning".to_owned(), scoped_key))
                        .ok_or_else(invalid)?
                        .clone(),
                )
                .map_err(|_| invalid())?;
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

/// First-intake generation fence under the same backend lock as Transcript
/// append. Historical receipts remain valid proofs of their original generation;
/// they are not required to match the current head during Store-open validation.
#[cfg(not(feature = "target-esp"))]
fn validate_soul_turn_admission(
    receipt: &MemoryTurnProjectionReceiptV2,
    before: &BTreeMap<(String, String), Value>,
) -> Result<()> {
    use super::schema::{
        SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE as HEAD,
        SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE as MANIFEST,
    };
    use bm_core::memory::{
        SoulTurnSourceAdmissionV1, SubjectSoulExpectedStateV1, SubjectSoulLifecycleHeadV1,
        SubjectSoulScopeManifestV1,
    };
    let Some(admission) = &receipt.soul_source_admission else {
        return Ok(());
    };
    let owner = &admission.owner;
    let key = super::schema::subject_soul_scope_key(
        &owner.memory_space_id,
        &owner.subject_id,
        &owner.soul_id,
    )?;
    let current = match (
        before.get(&(HEAD.into(), key.clone())),
        before.get(&(MANIFEST.into(), key)),
    ) {
        (None, None)
            if matches!(
                &admission.basis,
                SubjectSoulExpectedStateV1::PristineAbsent { .. }
            ) =>
        {
            admission.clone()
        }
        (Some(head), Some(manifest)) => {
            let head: SubjectSoulLifecycleHeadV1 =
                bm_core::compact_runtime::json::from_value(head.clone()).map_err(|_| invalid())?;
            let manifest: SubjectSoulScopeManifestV1 =
                bm_core::compact_runtime::json::from_value(manifest.clone())
                    .map_err(|_| invalid())?;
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
                    .map(|basis| bm_core::memory::SoulTurnSourcePurposeV1::SourceReview { basis })
                    .unwrap_or(bm_core::memory::SoulTurnSourcePurposeV1::Growth),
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
    // Stale executions may still be retained as conversation history. Their
    // original basis grants no current Soul-learning authority: consumption
    // compares the generation again and the resulting Soul plan CASes its head.
    let current_generation = match current.basis {
        SubjectSoulExpectedStateV1::PristineAbsent { .. } => 1,
        SubjectSoulExpectedStateV1::Exact { generation, .. } => generation,
    };
    if admission.generation()? > current_generation {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(all(test, not(feature = "target-esp")))]
pub(crate) mod tests {
    use super::*;
    use bm_core::memory::{ProceduralApplicabilityContextV1, ProceduralProjectionIdentityV1};

    pub(crate) fn receipt() -> MemoryTurnProjectionReceiptV2 {
        MemoryTurnProjectionReceiptV2 {
            soul_source_admission: None,
            schema_version: bm_core::memory::PROCEDURAL_SELECTION_RECEIPT_SCHEMA_VERSION,
            receipt_ref: String::new(),
            signing_key_id: String::new(),
            issued_at: 100,
            expires_at: 86_500,
            identity: ProceduralProjectionIdentityV1 {
                projection_id: "projection-a".into(),
                memory_space_id: "space-a".into(),
                mounted_subject_id: "subject-a".into(),
                channel: "desktop".into(),
                chat_id: "chat-a".into(),
                conversation_id: "conversation-a".into(),
                turn_id: "turn-a".into(),
            },
            applicability: ProceduralApplicabilityContextV1::try_new(None, None, None)
                .expect("applicability"),
            standard_agent_skills: Vec::new(),
            runtime_skills: Vec::new(),
            agent_tool_experiences: Vec::new(),
            task_learnings: Vec::new(),
            selection_digest: String::new(),
            delivery_digest: format!("sha256:{}", "a".repeat(64)),
            authority_tag: String::new(),
        }
    }

    #[test]
    fn soul_basis_is_authenticated_and_pristine_requires_both_roots_absent() {
        use bm_core::memory::{
            SoulTurnSourceAdmissionV1, SubjectSoulExpectedStateV1, SubjectSoulOwnerV1,
        };
        let authority = ProceduralSelectionAuthority::fresh("space-a", 10).expect("authority");
        let mut receipt = receipt();
        receipt.soul_source_admission = Some(SoulTurnSourceAdmissionV1 {
            purpose: bm_core::memory::SoulTurnSourcePurposeV1::Growth,
            owner: SubjectSoulOwnerV1 {
                memory_space_id: "space-a".into(),
                subject_id: "subject-a".into(),
                soul_id: "soul-a".into(),
            },
            basis: SubjectSoulExpectedStateV1::PristineAbsent {
                closure_certificate_digest: "a".repeat(64),
            },
        });
        authority.sign(&mut receipt).expect("signed Soul basis");
        authority.verify(&receipt).expect("authenticated");
        validate_soul_turn_admission(&receipt, &BTreeMap::new()).expect("pristine");
        let mut altered = receipt.clone();
        altered
            .soul_source_admission
            .as_mut()
            .expect("basis")
            .owner
            .soul_id = "soul-b".into();
        altered.selection_digest = altered.canonical_selection_digest().expect("digest");
        altered.receipt_ref = altered.canonical_receipt_ref().expect("ref");
        authority
            .verify(&altered)
            .expect_err("canonical recomputation cannot change Soul identity");
        let key = super::super::schema::subject_soul_scope_key("space-a", "subject-a", "soul-a")
            .expect("key");
        let mut partial = BTreeMap::new();
        partial.insert(
            (
                super::super::schema::SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                key,
            ),
            serde_json::json!({}),
        );
        validate_soul_turn_admission(&receipt, &partial)
            .expect_err("half root cannot be interpreted as pristine");
    }

    #[test]
    fn procedural_selection_signing_authenticates_all_claims_and_store_incarnation() {
        let authority = ProceduralSelectionAuthority::fresh("space-a", 10).expect("authority");
        let mut receipt = receipt();
        authority.sign(&mut receipt).expect("signed");
        authority
            .verify(&receipt)
            .expect("durable validation has no expiry clock");
        let bytes =
            bm_core::compact_runtime::json::to_vec(&authority).expect("synthetic persistence");
        let reopened: ProceduralSelectionAuthority =
            bm_core::compact_runtime::json::from_slice(&bytes).expect("reopen");
        reopened.verify(&receipt).expect("same durable authority");
        let mut image = BTreeMap::new();
        verify_receipt_in_json(&receipt, &image)
            .expect_err("missing authority is never regenerated by validation");
        image.insert(
            (NAMESPACE.to_owned(), authority_key("space-a")),
            bm_core::compact_runtime::json::to_value(&authority).expect("authority image"),
        );
        validate_store_image(&image).expect("canonical open image");
        verify_receipt_in_json(&receipt, &image).expect("same image verifies receipt");
        image
            .get_mut(&(NAMESPACE.to_owned(), authority_key("space-a")))
            .expect("key")["incarnation"] = Value::from("sha256:tampered");
        validate_store_image(&image)
            .expect_err("open rejects damaged incarnation without repair fallback");
        ProceduralSelectionAuthority::fresh("space-a", 10)
            .expect("new incarnation")
            .verify(&receipt)
            .expect_err("Store rebuild invalidates old receipt");
        for field in [
            "issued_at",
            "expires_at",
            "delivery_digest",
            "authority_tag",
        ] {
            let mut changed = bm_core::compact_runtime::json::to_value(&receipt).expect("claims");
            changed[field] = if field.ends_with("_at") {
                Value::from(101)
            } else {
                Value::from(format!("sha256:{}", "b".repeat(64)))
            };
            let altered: MemoryTurnProjectionReceiptV2 =
                bm_core::compact_runtime::json::from_value(changed).expect("changed receipt");
            authority
                .verify(&altered)
                .expect_err("modified full claims reject");
        }
        let mut changed = receipt.clone();
        changed.identity.mounted_subject_id = "subject-b".into();
        changed.selection_digest = changed.canonical_selection_digest().expect("digest");
        changed.receipt_ref = changed.canonical_receipt_ref().expect("ref");
        authority
            .verify(&changed)
            .expect_err("canonical recomputation cannot forge signature");
        let mut invalid =
            bm_core::compact_runtime::json::to_value(&authority).expect("synthetic authority");
        invalid["secret_hex"] = Value::from("BAD");
        bm_core::compact_runtime::json::from_value::<ProceduralSelectionAuthority>(invalid)
            .expect("typed envelope")
            .validate(&authority_key("space-a"))
            .expect_err("malformed secret rejected");
        authority
            .validate(&authority_key("space-b"))
            .expect_err("wrong exact address");
    }
}
