use std::collections::BTreeMap;

use bm_core::memory::{PostTurnLearningEvidenceV3, TranscriptTurnHeader};
use bm_core::Result;
use serde_json::Value;

use super::{authority_key, invalid, ProceduralSelectionAuthority, NAMESPACE};

pub(super) fn append_tool_experience_intake_dependencies(
    header: &TranscriptTurnHeader,
    evidence: &PostTurnLearningEvidenceV3,
    addresses: &mut Vec<(String, String)>,
) -> Result<()> {
    let Some(receipt) = &evidence.selection_receipt else {
        return Ok(());
    };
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
        let scope = bm_core::skills::AgentToolExperienceOwningScopeV1::Subject {
            mounted_subject_id: header.mounted_subject_id.clone(),
        };
        addresses.push((
            super::super::schema::AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.to_owned(),
            bm_core::skills::agent_tool_experience_head_key(
                &header.key.memory_space_id,
                &scope,
                &owner,
            )?,
        ));
    }
    Ok(())
}

pub(super) fn validate_producer_and_tool_intake(
    header: &TranscriptTurnHeader,
    evidence: &PostTurnLearningEvidenceV3,
    before: &BTreeMap<(String, String), Value>,
    authority: Option<&crate::learning::ProceduralIntakeAuthorization>,
) -> Result<()> {
    if let bm_core::memory::ProceduralFeedbackAuthorityV2::Producer {
        producer_revision, ..
    } = &evidence.authority
    {
        use super::super::schema::{
            PROCEDURAL_PRODUCER_BINDING_NAMESPACE as MATERIAL,
            PROCEDURAL_PRODUCER_HEAD_NAMESPACE as HEAD,
        };
        let proof = authority
            .filter(|proof| proof.authorizes_header(header))
            .ok_or_else(invalid)?;
        for precondition in &proof.source_preconditions {
            let matches = match precondition {
                crate::StoreJsonPrecondition::PrefixCount { .. } => false,
                crate::StoreJsonPrecondition::Exact {
                    namespace,
                    key,
                    value,
                } => before.get(&(namespace.clone(), key.clone())) == Some(value),
                crate::StoreJsonPrecondition::Absent { namespace, key } => {
                    !before.contains_key(&(namespace.clone(), key.clone()))
                }
            };
            if !matches {
                return Err(invalid());
            }
        }
        let incarnation_key = authority_key(&evidence.memory_space_id);
        let incarnation: ProceduralSelectionAuthority = bm_core::compact_runtime::json::from_value(
            before
                .get(&(NAMESPACE.into(), incarnation_key.clone()))
                .ok_or_else(invalid)?
                .clone(),
        )
        .map_err(|_| invalid())?;
        incarnation.validate(&incarnation_key)?;
        if incarnation.incarnation != proof.store_incarnation {
            return Err(invalid());
        }
        let head: bm_core::memory::ProceduralProducerHeadV1 =
            bm_core::compact_runtime::json::from_value(
                before
                    .get(&(HEAD.into(), producer_revision.binding_key.clone()))
                    .ok_or_else(invalid)?
                    .clone(),
            )
            .map_err(|_| invalid())?;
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
                bm_core::compact_runtime::json::from_value::<
                    bm_core::memory::ProceduralProducerBindingV1,
                >(
                    before
                        .get(&(MATERIAL.into(), reference.material_key()))
                        .ok_or_else(invalid)?
                        .clone(),
                )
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
        let index: bm_core::memory::ProceduralFeedbackScopeIndexV2 =
            bm_core::compact_runtime::json::from_value(
                before
                    .get(&(
                        super::super::schema::PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE.into(),
                        head.scope.scope_index_key()?,
                    ))
                    .ok_or_else(invalid)?
                    .clone(),
            )
            .map_err(|_| invalid())?;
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
            let scope = bm_core::skills::AgentToolExperienceOwningScopeV1::Subject {
                mounted_subject_id: header.mounted_subject_id.clone(),
            };
            let key = bm_core::skills::agent_tool_experience_head_key(
                &header.key.memory_space_id,
                &scope,
                &owner,
            )?;
            let head: bm_core::skills::AgentToolExperienceOwnerHeadV3 =
                bm_core::compact_runtime::json::from_value(
                    before
                        .get(&(
                            super::super::schema::AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.to_owned(),
                            key,
                        ))
                        .ok_or_else(invalid)?
                        .clone(),
                )
                .map_err(|_| invalid())?;
            if head.state == bm_core::skills::AgentToolExperienceHeadStateV3::Tombstoned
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
