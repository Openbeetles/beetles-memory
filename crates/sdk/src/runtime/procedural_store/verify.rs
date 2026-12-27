//! `ProceduralDomainVerifier` implementing `DomainMaintenanceHook::verify_domain`
//! and full subject learning graph verification over single `MemoryMutationReceipt` proofs.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::budget::{GovernedStateRuntimeBudget, RuntimeBudgetReport};
use bm_core::memory::{
    MemoryMutationReceipt, ProceduralFeedbackApplicationLedgerV3, ProceduralFeedbackJobRefV2,
    ProceduralFeedbackJobV2, ProceduralFeedbackScopeIndexV2, ProceduralLearningWorkV1,
    ProceduralProducerBindingV1, ProceduralProducerHeadV1, ProceduralSubjectInitializationV1,
    ProceduralSubjectScopeV1, ProceduralSubjectValidityRootV1, MAX_PROCEDURAL_SUBJECT_SCOPES,
    MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::skills::{
    AgentToolExperienceOwnerHeadV3, AgentToolExperienceRevisionMaterialV4, RuntimeSkillOwnerRecord,
};
use bm_core::{Error, Result};

use crate::runtime::recall_store::manifests::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE;
use crate::runtime::recall_store::procedural_receipts::validate_reconciliation_checkpoint_commitment;
use crate::runtime::recall_store::procedural_semantic::validate_producer_operation_proof;
use crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE;
use crate::storage::backend::{DomainMaintenanceHook, StorageSnapshot};
use crate::storage::error::SqliteVerificationFinding;

use super::experience::AgentToolExperienceStoreBudget;
use super::experience_graph::{
    validate_experience_graph_in_snapshot, validate_runtime_skill_store_image_in_snapshot,
};
use super::feedback_common::validate_subject_reconciliation_job;
use super::method_reconciliation::validate_method_reconciliation_checkpoint;
use super::selection::validate_selection_store_image_in_snapshot;
use super::source_dependents_verify::verify_source_row_in_snapshot;
use super::verify_runtime_sources::{
    validate_runtime_promotion_store_sources, validate_runtime_usage_store_sources,
    verify_jobs_and_ledgers,
};
use super::{
    decode, AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE, PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
    PROCEDURAL_PRODUCER_HEAD_NAMESPACE, PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE,
    PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE, PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE,
    PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE, RUNTIME_SKILL_RECORD_NAMESPACE,
};

const STAGE: &str = "procedural_learning_authority";

const SOURCE_DEPENDENT_VERIFY_NAMESPACES: [&str; 5] = [
    PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE,
    PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
    AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
    LONG_TERM_HEAD_MANIFEST_NAMESPACE,
    GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
];

/// Read-only verification hook plugged into `StorageBackend::verify_sqlite` and
/// offline verification across all procedural learning namespaces.
#[allow(dead_code)]
pub(crate) struct ProceduralDomainVerifier {
    governed_budget: GovernedStateRuntimeBudget,
}

impl ProceduralDomainVerifier {
    #[allow(dead_code)]
    pub(crate) fn new(governed_budget: GovernedStateRuntimeBudget) -> Self {
        Self { governed_budget }
    }

    #[allow(dead_code)]
    pub(crate) fn from_runtime_budget(budget: &RuntimeBudgetReport) -> Self {
        Self::new(budget.governed_state_budget)
    }
}

fn record_check(
    findings: &mut Vec<SqliteVerificationFinding>,
    namespace: &'static str,
    outcome: Result<()>,
) -> Result<()> {
    match outcome {
        Ok(()) => Ok(()),
        Err(e @ (Error::Storage { .. } | Error::Io { .. })) => Err(e),
        Err(err) => {
            findings.push(SqliteVerificationFinding {
                stage: err.stage(),
                namespace: Some(namespace.to_string()),
                row_id: None,
                derived_index: false,
            });
            Ok(())
        }
    }
}

impl DomainMaintenanceHook for ProceduralDomainVerifier {
    fn verify_domain(
        &self,
        snapshot: &dyn StorageSnapshot,
    ) -> Result<Vec<SqliteVerificationFinding>> {
        let mut findings = Vec::new();
        record_check(
            &mut findings,
            PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE,
            validate_selection_store_image_in_snapshot(snapshot),
        )?;
        record_check(
            &mut findings,
            RUNTIME_SKILL_RECORD_NAMESPACE,
            validate_runtime_skill_store_image_in_snapshot(
                snapshot,
                self.governed_budget
                    .max_retained_runtime_skill_owners_per_scope,
                STAGE,
            ),
        )?;
        record_check(
            &mut findings,
            AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
            validate_experience_graph_in_snapshot(
                snapshot,
                AgentToolExperienceStoreBudget {
                    max_owners_per_subject: self
                        .governed_budget
                        .max_agent_tool_experience_owners_per_subject,
                    max_revisions_per_owner: self
                        .governed_budget
                        .max_agent_tool_experience_revisions_per_owner,
                    max_evidence_refs_per_owner: self
                        .governed_budget
                        .max_agent_tool_experience_evidence_refs_per_owner,
                },
                STAGE,
            ),
        )?;
        record_check(
            &mut findings,
            PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
            validate_subject_learning_graph_in_snapshot(snapshot, STAGE),
        )?;
        for ns in SOURCE_DEPENDENT_VERIFY_NAMESPACES {
            for (key, value) in snapshot.list_json_prefix(ns, "")? {
                record_check(
                    &mut findings,
                    ns,
                    verify_source_row_in_snapshot(snapshot, ns, &key, &value, true),
                )?;
            }
        }
        Ok(findings)
    }
}

pub(super) fn read_verified_receipt(
    snap: &dyn StorageSnapshot,
    key: &str,
    stage: &'static str,
    missing_message: &'static str,
) -> Result<MemoryMutationReceipt> {
    let raw = snap
        .get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, key)?
        .ok_or_else(|| Error::config(stage, missing_message))?;
    let receipt: MemoryMutationReceipt = decode(&raw, stage)?;
    receipt.validate_contract()?;
    receipt.business_result_digest()?;
    Ok(receipt)
}

#[allow(dead_code)]
pub(crate) fn verify_reconciliation_checkpoint_in_snapshot(
    snap: &dyn StorageSnapshot,
    job: &ProceduralFeedbackJobV2,
) -> Result<()> {
    let stage = "procedural_reconciliation_checkpoint_proof";
    job.validate()?;
    let Some(authority) = &job.checkpoint_authority else {
        return Ok(());
    };
    let receipt = read_verified_receipt(
        snap,
        &authority.operation.storage_key(),
        stage,
        "checkpoint mutation receipt is missing",
    )?;
    validate_reconciliation_checkpoint_commitment(job, &receipt)?;
    if let ProceduralLearningWorkV1::Reconcile { source } = &job.work {
        let root_val = snap
            .get_json(
                PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
                &source.scope.root_key()?,
            )?
            .ok_or_else(|| Error::config(stage, "checkpoint subject root missing"))?;
        let root: ProceduralSubjectValidityRootV1 = decode(&root_val, stage)?;
        if root.validity_epoch == source.target_epoch {
            if let Some(checkpoint) = &job.checkpoint {
                validate_method_reconciliation_checkpoint(
                    &source.scope,
                    checkpoint,
                    |namespace, key| {
                        snap.get_json(namespace, key)?.ok_or_else(|| {
                            Error::config(
                                stage,
                                format!("method checkpoint dependency missing: {namespace}/{key}"),
                            )
                        })
                    },
                )?;
            }
        }
    }
    Ok(())
}

pub(super) struct LearningGraphImage {
    pub(super) jobs: BTreeMap<String, Box<ProceduralFeedbackJobV2>>,
    pub(super) indexes: BTreeMap<String, Box<ProceduralFeedbackScopeIndexV2>>,
    pub(super) subject_roots: BTreeMap<String, Box<ProceduralSubjectValidityRootV1>>,
    pub(super) initializations: BTreeMap<String, Box<ProceduralSubjectInitializationV1>>,
    pub(super) producer_heads: BTreeMap<String, Box<ProceduralProducerHeadV1>>,
    pub(super) producer_materials: BTreeMap<String, Box<ProceduralProducerBindingV1>>,
    pub(super) ledgers: BTreeMap<String, Box<ProceduralFeedbackApplicationLedgerV3>>,
    pub(super) experience_heads: BTreeMap<String, Box<AgentToolExperienceOwnerHeadV3>>,
    pub(super) experience_materials: BTreeMap<String, Box<AgentToolExperienceRevisionMaterialV4>>,
    pub(super) runtime_owners: Vec<RuntimeSkillOwnerRecord>,
}

fn load_ns<T: serde::de::DeserializeOwned>(
    snap: &dyn StorageSnapshot,
    namespace: &str,
    stage: &'static str,
    check: impl Fn(&str, &T) -> Result<()>,
) -> Result<BTreeMap<String, Box<T>>> {
    let mut map = BTreeMap::new();
    for (key, value) in snap.list_json_prefix(namespace, "")? {
        let item: T = decode(&value, stage)?;
        check(&key, &item)?;
        map.insert(key, Box::new(item));
    }
    Ok(map)
}

impl LearningGraphImage {
    fn load_in_snapshot(snap: &dyn StorageSnapshot, stage: &'static str) -> Result<Self> {
        let initializations = load_ns::<ProceduralSubjectInitializationV1>(
            snap,
            PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE,
            stage,
            |key, m| {
                m.validate()?;
                if m.physical_key != key {
                    return Err(Error::config(
                        stage,
                        "subject initialization physical key differs",
                    ));
                }
                Ok(())
            },
        )?;
        let subject_roots = load_ns::<ProceduralSubjectValidityRootV1>(
            snap,
            PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
            stage,
            |key, root| {
                root.validate(MAX_PROCEDURAL_SUBJECT_SCOPES)?;
                if root.physical_key != key {
                    return Err(Error::config(
                        stage,
                        "subject validity physical key differs",
                    ));
                }
                Ok(())
            },
        )?;
        let producer_materials = load_ns::<ProceduralProducerBindingV1>(
            snap,
            PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
            stage,
            |key, binding| {
                if !binding.validate_contract() || binding.revision_ref()?.material_key() != key {
                    return Err(Error::config(stage, "invalid producer revision material"));
                }
                Ok(())
            },
        )?;
        let producer_heads = load_ns::<ProceduralProducerHeadV1>(
            snap,
            PROCEDURAL_PRODUCER_HEAD_NAMESPACE,
            stage,
            |key, head| {
                if !head.validate_contract() || head.binding_key != key {
                    return Err(Error::config(stage, "invalid producer head"));
                }
                Ok(())
            },
        )?;
        let jobs = load_ns::<ProceduralFeedbackJobV2>(
            snap,
            PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
            stage,
            |key, job| {
                if job.job_id != key || job.validate().is_err() {
                    return Err(Error::config(stage, "invalid procedural feedback job"));
                }
                Ok(())
            },
        )?;
        let indexes = load_ns::<ProceduralFeedbackScopeIndexV2>(
            snap,
            PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
            stage,
            |key, index| {
                if index.scope_index_key != key || index.validate().is_err() {
                    return Err(Error::config(
                        stage,
                        "invalid procedural feedback scope index",
                    ));
                }
                Ok(())
            },
        )?;
        let ledgers = load_ns::<ProceduralFeedbackApplicationLedgerV3>(
            snap,
            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
            stage,
            |key, ledger| {
                if ledger.job_id != key || ledger.validate().is_err() {
                    return Err(Error::config(
                        stage,
                        "invalid procedural feedback application ledger",
                    ));
                }
                Ok(())
            },
        )?;
        let experience_heads = load_ns::<AgentToolExperienceOwnerHeadV3>(
            snap,
            AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
            stage,
            |_, _| Ok(()),
        )?;
        let experience_materials = load_ns::<AgentToolExperienceRevisionMaterialV4>(
            snap,
            AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
            stage,
            |_, _| Ok(()),
        )?;
        let mut runtime_owners = Vec::new();
        for (key, value) in snap.list_json_prefix(RUNTIME_SKILL_RECORD_NAMESPACE, "")? {
            let owner: RuntimeSkillOwnerRecord = decode(&value, stage)?;
            if owner.physical_key != key || !owner.validate_contract().accepted {
                return Err(Error::config(
                    stage,
                    "invalid runtime owner in procedural source closure",
                ));
            }
            runtime_owners.push(owner);
        }
        Ok(Self {
            jobs,
            indexes,
            subject_roots,
            initializations,
            producer_heads,
            producer_materials,
            ledgers,
            experience_heads,
            experience_materials,
            runtime_owners,
        })
    }
}

#[allow(dead_code)]
pub(crate) fn validate_subject_learning_graph_in_snapshot(
    snap: &dyn StorageSnapshot,
    stage: &'static str,
) -> Result<()> {
    let image = LearningGraphImage::load_in_snapshot(snap, stage)?;
    for binding in image.producer_materials.values() {
        let receipt = read_verified_receipt(
            snap,
            &binding.operation_identity.storage_key(),
            stage,
            "producer operation receipt is missing",
        )?;
        validate_producer_operation_proof(binding, &receipt)?;
    }
    let referenced = verify_roots_and_indexes(&image, stage)?;
    verify_jobs_and_ledgers(snap, &image, &referenced, stage)?;
    for owner in &image.runtime_owners {
        validate_runtime_usage_store_sources(owner, &image.jobs, &image.ledgers, stage)?;
        validate_runtime_promotion_store_sources(
            owner,
            |ns, key| snap.get_json(ns, key),
            &image.jobs,
            &image.ledgers,
            stage,
        )?;
    }
    Ok(())
}

fn verify_roots_and_indexes(
    image: &LearningGraphImage,
    stage: &'static str,
) -> Result<BTreeSet<String>> {
    let mut referenced = BTreeSet::new();
    let mut referenced_producers = BTreeSet::new();
    let mut referenced_producer_materials = BTreeSet::new();
    for root in image.subject_roots.values() {
        let initialization = image
            .initializations
            .get(&ProceduralSubjectInitializationV1::key(&root.scope)?)
            .ok_or_else(|| {
                Error::config(
                    stage,
                    "subject root is missing its immutable initialization proof",
                )
            })?;
        let first = image
            .producer_materials
            .get(&initialization.first_producer.material_key())
            .ok_or_else(|| {
                Error::config(stage, "subject initialization producer material is missing")
            })?;
        initialization.validate_producer(first)?;
        if root.scope != initialization.scope || !root.producer_scopes.contains(&first.spec.scope) {
            return Err(Error::config(
                stage,
                "subject initialization does not bind its original producer scope",
            ));
        }
        for scope in &root.producer_scopes {
            let index = image
                .indexes
                .get(&scope.scope_index_key()?)
                .ok_or_else(|| {
                    Error::config(stage, "subject validity root has a dangling producer scope")
                })?;
            if index.producer_scope() != *scope || index.producer_heads.is_empty() {
                return Err(Error::config(
                    stage,
                    "subject validity root cannot bind an unrelated or producerless scope",
                ));
            }
        }
        for reference in &root.retained_work {
            let job = image.jobs.get(&reference.job_id).ok_or_else(|| {
                Error::config(
                    stage,
                    "subject validity root has a dangling reconciliation job",
                )
            })?;
            let ProceduralLearningWorkV1::Reconcile { source } = &job.work else {
                return Err(Error::config(
                    stage,
                    "subject reconciliation reference points to turn feedback",
                ));
            };
            if !referenced.insert(job.job_id.clone())
                || source.reference()? != *reference
                || job.discovery_root_key != root.physical_key
            {
                return Err(Error::config(
                    stage,
                    "reconciliation job and subject retention root differ",
                ));
            }
            if reference.target_epoch < root.validity_epoch {
                if !job.status.is_terminal() {
                    return Err(Error::config(
                        stage,
                        "superseded reconciliation retains an active lease or schedule",
                    ));
                }
                continue;
            }
            validate_subject_reconciliation_job(root, job)?;
        }
    }
    for material in image.initializations.values() {
        if !image
            .subject_roots
            .contains_key(&material.scope.root_key()?)
        {
            return Err(Error::config(
                stage,
                "subject initialization proof has a missing root",
            ));
        }
    }
    for index in image.indexes.values() {
        if !index.producer_heads.is_empty() {
            let key = ProceduralSubjectScopeV1 {
                memory_space_id: index.memory_space_id.clone(),
                mounted_subject_id: index.mounted_subject_id.clone(),
            }
            .root_key()?;
            if !image
                .subject_roots
                .get(&key)
                .is_some_and(|root| root.producer_scopes.contains(&index.producer_scope()))
            {
                return Err(Error::config(
                    stage,
                    "producer scope is missing its exact subject validity root",
                ));
            }
        }
        for reference in &index.producer_heads {
            let head = image
                .producer_heads
                .get(&reference.binding_key)
                .ok_or_else(|| Error::config(stage, "producer scope root has a dangling head"))?;
            if !referenced_producers.insert(head.binding_key.clone())
                || head.scope != index.producer_scope()
                || head.current != *reference
            {
                return Err(Error::config(
                    stage,
                    "producer scope and current head diverged",
                ));
            }
            let materials = head
                .retained_revisions
                .iter()
                .map(|revision| {
                    let key = revision.material_key();
                    if !referenced_producer_materials.insert(key.clone()) {
                        return Err(Error::config(stage, "producer revision has multiple roots"));
                    }
                    image
                        .producer_materials
                        .get(&key)
                        .map(|v| (**v).clone())
                        .ok_or_else(|| Error::config(stage, "producer revision is missing"))
                })
                .collect::<Result<Vec<_>>>()?;
            if !head.validates_materials(&materials) {
                return Err(Error::config(
                    stage,
                    "producer immutable history does not close",
                ));
            }
        }
        for reference in index
            .active_jobs
            .iter()
            .chain(index.recent_terminal_jobs.iter())
        {
            let job = image.jobs.get(&reference.job_id).ok_or_else(|| {
                Error::config(stage, "procedural scope index has a dangling job reference")
            })?;
            let src = job.feedback_source()?;
            if !referenced.insert(reference.job_id.clone())
                || job.discovery_root_key != index.scope_index_key
                || src.identity.memory_space_id != index.memory_space_id
                || src.identity.mounted_subject_id != index.mounted_subject_id
                || src.identity.channel_id != index.channel_id
                || src.identity.chat_id != index.chat_id
                || ProceduralFeedbackJobRefV2::from_job(job) != *reference
            {
                return Err(Error::config(
                    stage,
                    "procedural job and scope index closure diverged",
                ));
            }
        }
    }
    if referenced_producers.len() != image.producer_heads.len()
        || referenced_producer_materials.len() != image.producer_materials.len()
    {
        return Err(Error::config(
            stage,
            "procedural producer contains an orphan head or material",
        ));
    }
    Ok(referenced)
}
