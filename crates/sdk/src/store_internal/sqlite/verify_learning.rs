//! Validate each subject's retained procedural authorities and their reverse
//! membership. Cross-domain commitments are resolved by exact keys on the
//! same pinned snapshot, with their own remaining working-set budget.
use super::*;
use crate::store_internal::{
    agent_tool_experience,
    error::SqliteVerificationReport,
    platform, procedural_feedback,
    schema::{self, StoreJsonDecoderKind as Kind},
};
use bm_core::budget::GovernedStateRuntimeBudget;

const STAGE: &str = "sqlite_learning_authority";

// These paths come from the persisted typed authority, independently of the
// directory that the checker is about to verify. Shared-program skill owners
// have a distinct null subject and cannot acquire a subject's learning proof.
fn scope(kind: Kind) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        Kind::RuntimeSkillOwnerRecord|Kind::RuntimeSkillScopeManifest|Kind::AgentToolExperienceRevisionMaterial
            |Kind::AgentToolExperienceOwnerHead|Kind::AgentToolExperienceScopeManifest =>
            ("value_json->>'$.memory_space_id'","value_json->>'$.owning_scope.mounted_subject_id'"),
        Kind::ProceduralFeedbackJob=>(
            "coalesce(value_json->>'$.work.source.identity.memory_space_id',value_json->>'$.work.source.scope.memory_space_id')",
            "coalesce(value_json->>'$.work.source.identity.mounted_subject_id',value_json->>'$.work.source.scope.mounted_subject_id')"),
        Kind::ProceduralProducerBinding=>("value_json->>'$.spec.scope.memory_space_id'","value_json->>'$.spec.scope.mounted_subject_id'"),
        Kind::ProceduralProducerHead|Kind::ProceduralSubjectValidity|Kind::ProceduralSubjectInitialization=>
            ("value_json->>'$.scope.memory_space_id'","value_json->>'$.scope.mounted_subject_id'"),
        Kind::ProceduralFeedbackScopeIndex=>("value_json->>'$.memory_space_id'","value_json->>'$.mounted_subject_id'"),
        Kind::ProceduralFeedbackApplicationLedger=>("value_json->>'$.identity.memory_space_id'","value_json->>'$.identity.mounted_subject_id'"),
        _=>return None,
    })
}

pub(super) fn owns(ns: &str) -> bool {
    schema::STORE_JSON_NAMESPACE_REGISTRY
        .iter()
        .any(|c| c.namespace == ns && scope(c.decoder_kind).is_some())
}

fn statements() -> &'static (String, String) {
    static SQL: std::sync::OnceLock<(String, String)> = std::sync::OnceLock::new();
    SQL.get_or_init(|| {
        let union = schema::STORE_JSON_NAMESPACE_REGISTRY
            .iter()
            .filter_map(|c| {
                let (space, subject) = scope(c.decoder_kind)?;
                Some(format!(
                    "SELECT rowid,namespace,key,json_array({space},{subject}) AS owner
                FROM bm_kv WHERE namespace='{}' AND json_valid(value_json)",
                    c.namespace
                ))
            })
            .collect::<Vec<_>>()
            .join(" UNION ALL ");
        (
            format!("SELECT min(owner) FROM ({union}) WHERE (?1 IS NULL OR owner>?1)"),
            format!("SELECT rowid,namespace,key FROM ({union}) WHERE owner=?1"),
        )
    })
}

pub(super) fn inspect(
    db: &Connection,
    capacity: StoreCapacityBudget,
    governed: &GovernedStateRuntimeBudget,
    report: &mut SqliteVerificationReport,
) -> Result<bool> {
    let sql = statements();
    let mut next = db.prepare_cached(&sql.0).map_err(io)?;
    let mut members = db.prepare_cached(&sql.1).map_err(io)?;
    let mut previous = None::<String>;
    let mut complete = true;
    while let Some(owner) = next
        .query_row([&previous], |r| r.get::<_, Option<String>>(0))
        .map_err(io)?
    {
        let mut witness = None;
        let outcome = (|| {
            let mut image = cell::VerificationImage::new(db, capacity);
            let mut rows = members.query([&owner]).map_err(io)?;
            while let Some(row) = rows.next().map_err(io)? {
                let ns: String = row.get(1).map_err(io)?;
                if witness.is_none() {
                    witness = Some((row.get::<_, i64>(0).map_err(io)?, ns.clone()));
                }
                image.read((ns, row.get(2).map_err(io)?))?;
            }
            image.follow(receipt_addresses)?;
            platform::validate_runtime_skill_store_image(
                &image.state,
                governed.max_retained_runtime_skill_owners_per_scope,
                STAGE,
            )?;
            agent_tool_experience::validate_experience_graph(
                &image.state,
                agent_tool_experience::AgentToolExperienceStoreBudget {
                    max_owners_per_subject: governed.max_agent_tool_experience_owners_per_subject,
                    max_revisions_per_owner: governed.max_agent_tool_experience_revisions_per_owner,
                    max_evidence_refs_per_owner: governed
                        .max_agent_tool_experience_evidence_refs_per_owner,
                },
                STAGE,
                image.external_proof_reader(),
            )?;
            procedural_feedback::validate_subject_learning_graph(
                &image.state,
                STAGE,
                image.external_proof_reader(),
            )
        })();
        match outcome {
            Ok(()) => (),
            Err(e @ (Error::Storage { .. } | Error::Io { .. })) => return Err(e),
            Err(e) => {
                if e.stage() == verify_stream::UNVERIFIED_DOMAIN {
                    complete = false;
                }
                let (row, ns) = witness
                    .as_ref()
                    .map_or((None, None), |(row, ns)| (Some(*row), Some(ns.as_str())));
                verify::finding(report, e.stage(), ns, row, false);
            }
        }
        previous = Some(owner);
    }
    Ok(complete)
}

fn receipt_addresses(ns: &str, value: &Value) -> Result<Vec<(String, String)>> {
    let key = match ns {
        schema::PROCEDURAL_PRODUCER_BINDING_NAMESPACE => {
            let material: bm_core::memory::ProceduralProducerBindingV1 =
                bm_core::compact_runtime::json::from_value_ref(&value)
                    .map_err(|_| Error::config_code(STAGE, "invalid_producer"))?;
            Some(material.operation_identity.storage_key())
        }
        schema::PROCEDURAL_FEEDBACK_JOB_NAMESPACE => {
            let job: bm_core::memory::ProceduralFeedbackJobV2 =
                bm_core::compact_runtime::json::from_value_ref(&value)
                    .map_err(|_| Error::config_code(STAGE, "invalid_feedback_job"))?;
            job.receipt.map(|r| r.mutation_receipt_key().to_owned())
        }
        _ => None,
    };
    Ok(key.map_or_else(Vec::new, |key| {
        vec![
            (
                bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
                key.clone(),
            ),
            (bm_core::memory::MEMORY_MUTATION_AUDIT_NAMESPACE.into(), key),
        ]
    }))
}

fn io(e: rusqlite::Error) -> Error {
    Error::storage(STAGE, e)
}
