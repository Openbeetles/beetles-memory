//! Semantic method-application derivation and post-image completion validation over `StorageSnapshot`.
//!
//! Uses single `MemoryMutationReceipt` proofs via `recall_store::procedural_semantic`.

use std::collections::BTreeMap;

use bm_core::memory::{
    ConversationKey, PostTurnGovernanceBindingSnapshotV1, PostTurnGovernanceExecutionBindingV1,
    PostTurnGovernanceJob, PostTurnGovernanceJobStatusV2, PostTurnGovernanceMethodApplicationV1,
    ProceduralAppliedOwnerBindingV1, ProceduralProducerScopeV1, ProceduralSubjectScopeV1,
    ProceduralSubjectValidityRootV1, TranscriptTurnHeader, MAX_PROCEDURAL_SUBJECT_SCOPES,
    POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE, POST_TURN_GOVERNANCE_JOB_NAMESPACE,
};
use bm_core::skills::{AgentToolExperienceRevisionMaterialV4, AgentToolExperienceStatus};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::recall_store::procedural_semantic::{
    read_verified_procedural_producer_in_snapshot, verify_semantic_method_source_in_snapshot,
};
use crate::runtime::recall_store::procedural_sources::{
    verify_governed_method_material_sources, verify_governed_producer_sources,
};
use crate::runtime::recall_store::{
    AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, PROCEDURAL_PRODUCER_HEAD_NAMESPACE,
    PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
use crate::storage::types::{Mutation, Precondition, WriteBatch};

use super::binding_and_index::{governance_completion_transaction_id, merge_preconditions};

pub(crate) fn derive_method_application(
    snap: &dyn StorageSnapshot,
    job: &PostTurnGovernanceJob,
    mutations: &[Mutation],
    conditions: &mut Vec<Precondition>,
) -> Result<PostTurnGovernanceMethodApplicationV1> {
    let invalid = || {
        Error::conflict(
            "post_turn_method_application",
            "method post-image differs from exact semantic source authority",
        )
    };
    let materials = mutations
        .iter()
        .filter_map(|m| match m {
            Mutation::PutJson {
                namespace, value, ..
            } if namespace == AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE => Some(value),
            _ => None,
        })
        .map(|value| {
            bm_core::compact_runtime::json::from_value_ref::<AgentToolExperienceRevisionMaterialV4>(
                value,
            )
            .map_err(|_| invalid())
        })
        .collect::<Result<Vec<_>>>()?;
    if materials.is_empty() {
        return Ok(PostTurnGovernanceMethodApplicationV1::None);
    }

    fn read_exact_cond(
        snap: &dyn StorageSnapshot,
        conditions: &mut Vec<Precondition>,
        namespace: &str,
        key: String,
        invalid: &dyn Fn() -> Error,
    ) -> Result<Value> {
        let value = snap.get_json(namespace, &key)?.ok_or_else(invalid)?;
        merge_preconditions(
            conditions,
            [Precondition::JsonExact {
                namespace: namespace.to_string(),
                key,
                expected: value.clone(),
            }],
        )?;
        Ok(value)
    }
    fn read_opt_cond(
        snap: &dyn StorageSnapshot,
        conditions: &mut Vec<Precondition>,
        namespace: &str,
        key: &str,
    ) -> Result<Value> {
        let value = snap.get_json(namespace, key)?;
        merge_preconditions(
            conditions,
            [match value.clone() {
                Some(expected) => Precondition::JsonExact {
                    namespace: namespace.to_string(),
                    key: key.to_string(),
                    expected,
                },
                None => Precondition::JsonAbsent {
                    namespace: namespace.to_string(),
                    key: key.to_string(),
                },
            }],
        )?;
        Ok(value.unwrap_or(Value::Null))
    }

    let scope = ProceduralSubjectScopeV1 {
        memory_space_id: job.identity.memory_space_id.clone(),
        mounted_subject_id: job.identity.mounted_subject_id.clone(),
    };
    let root: ProceduralSubjectValidityRootV1 =
        bm_core::compact_runtime::json::from_value(read_exact_cond(
            snap,
            conditions,
            PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
            scope.root_key()?,
            &invalid,
        )?)
        .map_err(|_| invalid())?;
    if root.scope != scope || !root.permits_learning_reads(MAX_PROCEDURAL_SUBJECT_SCOPES)? {
        return Err(invalid());
    }
    let key = ConversationKey::new(
        &job.identity.memory_space_id,
        &job.identity.channel_id,
        &job.identity.conversation_id,
    )?;
    let transcript: TranscriptTurnHeader =
        bm_core::compact_runtime::json::from_value(read_exact_cond(
            snap,
            conditions,
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            TranscriptTurnHeader::storage_key_for(
                &key,
                &job.identity.mounted_subject_id,
                &job.identity.turn_id,
            ),
            &invalid,
        )?)
        .map_err(|_| invalid())?;
    let PostTurnGovernanceExecutionBindingV1::Bound {
        binding_id,
        binding_revision,
    } = &job.execution_binding
    else {
        return Err(invalid());
    };
    let binding: PostTurnGovernanceBindingSnapshotV1 =
        bm_core::compact_runtime::json::from_value(read_exact_cond(
            snap,
            conditions,
            POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE,
            format!("{binding_id}:{binding_revision}"),
            &invalid,
        )?)
        .map_err(|_| invalid())?;
    let evidence = transcript
        .learning_evidence
        .as_deref()
        .ok_or_else(invalid)?;
    let producer = read_verified_procedural_producer_in_snapshot(
        evidence.authority.producer_revision().ok_or_else(invalid)?,
        |ns, k| read_exact_cond(snap, conditions, ns, k.into(), &invalid),
    )?;
    producer
        .historical
        .authorize_evidence_with_current(
            &producer.current,
            &ProceduralProducerScopeV1 {
                memory_space_id: scope.memory_space_id.clone(),
                mounted_subject_id: scope.mounted_subject_id.clone(),
                channel_id: job.identity.channel_id.clone(),
                chat_id: job.identity.chat_id.clone(),
            },
            evidence,
        )
        .map_err(|_| invalid())?;
    merge_preconditions(
        conditions,
        [Precondition::JsonExact {
            namespace: PROCEDURAL_PRODUCER_HEAD_NAMESPACE.to_string(),
            key: producer.head.binding_key.clone(),
            expected: bm_core::compact_runtime::json::to_value(&producer.head)
                .map_err(|_| invalid())?,
        }],
    )?;
    if !verify_governed_producer_sources(
        &scope.memory_space_id,
        &scope.mounted_subject_id,
        &job.identity.chat_id,
        &producer.historical.spec.source_authority,
        &producer.current.spec.source_authority,
        |ns, k| read_opt_cond(snap, conditions, ns, k),
    )? {
        return Err(invalid());
    }

    let mut owner_bindings = Vec::new();
    for material in materials {
        if !material.validate_contract().accepted
            || material.memory_space_id != scope.memory_space_id
            || material.owning_scope.mounted_subject_id() != scope.mounted_subject_id
            || material.status != AgentToolExperienceStatus::Candidate
        {
            return Err(invalid());
        }
        let producing_sources: Vec<_> = material
            .body
            .method_sources()
            .iter()
            .filter_map(|s| s.governance_extraction())
            .filter(|s| s.source_job_id == job.job_id)
            .collect();
        if producing_sources.is_empty() {
            return Err(invalid());
        }
        for source in producing_sources {
            source.validate_against_header(job, &binding, &transcript)?;
            if !verify_governed_method_material_sources(
                &job.identity.memory_space_id,
                &job.identity.mounted_subject_id,
                &job.identity.chat_id,
                &source.materials,
                |ns, k| read_opt_cond(snap, conditions, ns, k),
            )? {
                return Err(invalid());
            }
        }
        for source in material
            .body
            .method_sources()
            .iter()
            .filter_map(|s| s.governance_extraction())
            .filter(|s| s.source_job_id != job.job_id)
        {
            if !verify_semantic_method_source_in_snapshot(source, &material, |ns, k| {
                read_opt_cond(snap, conditions, ns, k)
            })? {
                return Err(invalid());
            }
        }
        owner_bindings.push(ProceduralAppliedOwnerBindingV1::AgentToolExperience {
            owner_revision: material.owner_revision_ref(),
            content_digest: material.content_digest,
        });
    }
    sort_owner_bindings(&mut owner_bindings).map_err(|_| invalid())?;
    let app = PostTurnGovernanceMethodApplicationV1::Applied {
        validity_epoch: root.validity_epoch,
        source_commitment_digest: job.method_source_commitment_digest(&binding)?,
        owner_bindings,
    };
    app.validate()?;
    Ok(app)
}

/// Validates a semantic method-application completion directly against the leased pre-image
/// (`snap`) and batch post-image overlay.
pub(crate) fn validate_semantic_method_completion(
    snap: &dyn StorageSnapshot,
    memory_space_id: &str,
    subject_id: &str,
    batch: &WriteBatch,
) -> Result<bool> {
    let invalid = || {
        Error::conflict(
            "semantic_method_completion",
            "semantic method application has no exact leased transaction authority",
        )
    };
    let jobs: Vec<PostTurnGovernanceJob> = batch
        .mutations
        .iter()
        .filter_map(|m| match m {
            Mutation::PutJson {
                namespace, value, ..
            } if namespace == POST_TURN_GOVERNANCE_JOB_NAMESPACE => Some(value),
            _ => None,
        })
        .map(|value| {
            let job: PostTurnGovernanceJob =
                bm_core::compact_runtime::json::from_value_ref(value).map_err(|_| invalid())?;
            job.validate()?;
            Ok(job)
        })
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .filter(|job| {
            job.status == PostTurnGovernanceJobStatusV2::Succeeded
                && job.receipt.as_ref().is_some_and(|r| {
                    matches!(
                        r.method_application,
                        PostTurnGovernanceMethodApplicationV1::Applied { .. }
                    )
                })
        })
        .collect();
    if jobs.is_empty() {
        return Ok(false);
    }
    if jobs.len() != 1 {
        return Err(invalid());
    }
    let job = &jobs[0];
    let previous: PostTurnGovernanceJob = snap
        .get_json(POST_TURN_GOVERNANCE_JOB_NAMESPACE, &job.job_id)?
        .ok_or_else(invalid)
        .and_then(|v| bm_core::compact_runtime::json::from_value(v).map_err(|_| invalid()))?;
    previous.validate()?;
    let receipt = job.receipt.as_ref().ok_or_else(invalid)?;
    let PostTurnGovernanceMethodApplicationV1::Applied {
        validity_epoch,
        source_commitment_digest,
        owner_bindings,
    } = &receipt.method_application
    else {
        return Err(invalid());
    };
    if previous.status != PostTurnGovernanceJobStatusV2::Leased
        || previous.lease_owner.is_none()
        || previous
            .lease_until
            .is_none_or(|until| until <= receipt.completed_at)
        || job.status != PostTurnGovernanceJobStatusV2::Succeeded
        || job.lease_epoch != previous.lease_epoch
        || Some(job.state_revision) != previous.state_revision.checked_add(1)
        || job.identity != previous.identity
        || job.execution_binding != previous.execution_binding
        || job.transcript_digest != previous.transcript_digest
        || job.transcript_sequence != previous.transcript_sequence
        || job.runtime_binding_digest != previous.runtime_binding_digest
        || job.identity.memory_space_id != memory_space_id
        || job.identity.mounted_subject_id != subject_id
        || receipt.semantic_transaction_id != batch.transaction_id
        || governance_completion_transaction_id(&job.job_id, job.lease_epoch)?
            != batch.transaction_id
    {
        return Err(invalid());
    }

    let mut overlay = BTreeMap::<(String, String), Option<Value>>::new();
    for m in &batch.mutations {
        match m {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } => {
                overlay.insert((namespace.clone(), key.clone()), Some(value.clone()));
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key } => {
                overlay.insert((namespace.clone(), key.clone()), None);
            }
            _ => {}
        }
    }
    let after_opt = |ns: &str, k: &str| -> Result<Option<Value>> {
        if let Some(v) = overlay.get(&(ns.to_string(), k.to_string())) {
            return Ok(v.clone());
        }
        snap.get_json(ns, k)
    };

    let scope = ProceduralSubjectScopeV1 {
        memory_space_id: job.identity.memory_space_id.clone(),
        mounted_subject_id: job.identity.mounted_subject_id.clone(),
    };
    let root_key = scope.root_key()?;
    let before_root = snap.get_json(PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE, &root_key)?;
    let after_root = after_opt(PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE, &root_key)?;
    let root: ProceduralSubjectValidityRootV1 = after_root
        .clone()
        .ok_or_else(invalid)
        .and_then(|v| bm_core::compact_runtime::json::from_value(v).map_err(|_| invalid()))?;
    if before_root != after_root
        || root.scope != scope
        || root.validity_epoch != *validity_epoch
        || !root.permits_learning_reads(MAX_PROCEDURAL_SUBJECT_SCOPES)?
    {
        return Err(invalid());
    }
    let PostTurnGovernanceExecutionBindingV1::Bound {
        binding_id,
        binding_revision,
    } = &job.execution_binding
    else {
        return Err(invalid());
    };
    let bkey = format!("{binding_id}:{binding_revision}");
    let before_binding = snap.get_json(POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE, &bkey)?;
    let after_binding = after_opt(POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE, &bkey)?;
    let binding: PostTurnGovernanceBindingSnapshotV1 = after_binding
        .clone()
        .ok_or_else(invalid)
        .and_then(|v| bm_core::compact_runtime::json::from_value(v).map_err(|_| invalid()))?;
    if before_binding != after_binding
        || previous.method_source_commitment_digest(&binding)? != *source_commitment_digest
        || job.method_source_commitment_digest(&binding)? != *source_commitment_digest
    {
        return Err(invalid());
    }
    let conv_key = ConversationKey::new(
        &job.identity.memory_space_id,
        &job.identity.channel_id,
        &job.identity.conversation_id,
    )?;
    let transcript: TranscriptTurnHeader = after_opt(
        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        &TranscriptTurnHeader::storage_key_for(
            &conv_key,
            &job.identity.mounted_subject_id,
            &job.identity.turn_id,
        ),
    )?
    .ok_or_else(invalid)
    .and_then(|v| bm_core::compact_runtime::json::from_value(v).map_err(|_| invalid()))?;

    let mut actual = Vec::new();
    for m in &batch.mutations {
        let Mutation::PutJson {
            namespace,
            key,
            value,
        } = m
        else {
            continue;
        };
        if namespace != AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE {
            continue;
        }
        let material: AgentToolExperienceRevisionMaterialV4 =
            bm_core::compact_runtime::json::from_value_ref(value).map_err(|_| invalid())?;
        if !material.validate_contract().accepted
            || material.status != AgentToolExperienceStatus::Candidate
            || snap.get_json(namespace, key)?.is_some()
        {
            return Err(invalid());
        }
        let sources: Vec<_> = material
            .body
            .method_sources()
            .iter()
            .filter_map(|s| s.governance_extraction())
            .filter(|s| s.source_job_id == job.job_id)
            .collect();
        if sources.is_empty() {
            return Err(invalid());
        }
        for source in sources {
            source.validate_against_header(job, &binding, &transcript)?;
            if !verify_governed_method_material_sources(
                &job.identity.memory_space_id,
                &job.identity.mounted_subject_id,
                &job.identity.chat_id,
                &source.materials,
                |ns, k| Ok(after_opt(ns, k)?.unwrap_or(Value::Null)),
            )? {
                return Err(invalid());
            }
        }
        for source in material
            .body
            .method_sources()
            .iter()
            .filter_map(|s| s.governance_extraction())
        {
            if !verify_semantic_method_source_in_snapshot(source, &material, |ns, k| {
                Ok(after_opt(ns, k)?.unwrap_or(Value::Null))
            })? {
                return Err(invalid());
            }
        }
        actual.push(ProceduralAppliedOwnerBindingV1::AgentToolExperience {
            owner_revision: material.owner_revision_ref(),
            content_digest: material.content_digest,
        });
    }
    sort_owner_bindings(&mut actual).map_err(|_| invalid())?;
    if actual != *owner_bindings {
        return Err(invalid());
    }
    Ok(true)
}

fn sort_owner_bindings(bindings: &mut Vec<ProceduralAppliedOwnerBindingV1>) -> Result<()> {
    let mut keyed = bindings
        .drain(..)
        .map(|binding| {
            let key = bm_core::compact_runtime::json::to_vec(&binding)
                .map_err(|e| Error::config("post_turn_method_application", e.to_string()))?;
            Ok((key, binding))
        })
        .collect::<Result<Vec<_>>>()?;
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    bindings.extend(keyed.into_iter().map(|(_, binding)| binding));
    Ok(())
}
