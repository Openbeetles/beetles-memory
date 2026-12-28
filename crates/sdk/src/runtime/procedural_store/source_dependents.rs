//! Atomic reverse source dependency tracking and cross-subject `SourceChange` invalidation
//! over `MemoryStorage`. Verification and private archive restore live in `source_dependents_verify`.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    long_term_version_head_key, long_term_version_material_key,
    long_term_version_scope_manifest_key, scoped_governed_evidence_document_key,
    validate_governed_evidence_document, GovernedEvidenceDocument, GovernedMemoryOwnerPlane,
    GovernedMemoryOwnerRef, GovernedOwnerRevisionRef, GovernedSourceLifecycleError,
    LongTermMemoryControlRevision, LongTermMemoryHeadManifest, LongTermMemoryVersionMaterial,
    LongTermMemoryVersionScopeManifest, MemoryMutationOperationIdentity, PostTurnGovernanceJob,
    PostTurnGovernanceJobStatusV2, ProceduralFeedbackJobRefV2, ProceduralFeedbackJobV2,
    ProceduralFeedbackScopeIndexV2, ProceduralMethodSourceDependentV1, ProceduralProducerBindingV1,
    ProceduralProducerSourceAuthorityV1, ProceduralReconciliationTriggerV1,
    ProceduralSourceDependentsRootV1 as Root, ProceduralSourcePostImageV1 as Image,
    ProceduralSourceTransitionV1, ProceduralSubjectScopeV1, ProceduralSubjectValidityRootV1,
    LONG_TERM_CONTROL_REVISION_NAMESPACE as CONTROL, MAX_PROCEDURAL_SOURCE_DEPENDENTS,
    MEMORY_MUTATION_RECEIPT_NAMESPACE, POST_TURN_GOVERNANCE_JOB_NAMESPACE,
};
use bm_core::skills::{
    agent_tool_experience_head_key, AgentToolExperienceOwningScopeV1,
    AgentToolExperienceRevisionMaterialV4,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::recall_store::manifests::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE as DOCUMENT;
use crate::runtime::recall_store::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE as LT_HEAD,
    LONG_TERM_VERSION_MATERIAL_NAMESPACE as LT_MATERIAL,
    LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE as LT_SCOPE,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::config::{budget_error, StoreCapacityBudget};
use crate::storage::types::{Mutation, StoreEventScope, WriteBatch};

use super::control_cascades::BoundedSnapshotReader;
use super::feedback_common::plan_subject_reconciliation_in_snapshot;
#[allow(unused_imports)]
pub(crate) use super::source_dependents_verify::{
    read_verified_source_dependents_in_snapshot, validate_source_dependents_image_in_snapshot,
    verify_source_row_in_snapshot,
};
use super::{
    build_json_overlay, encode, merge_preconditions_with_stage, put_json,
    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
    PROCEDURAL_FEEDBACK_JOB_NAMESPACE, PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
    PROCEDURAL_PRODUCER_BINDING_NAMESPACE as PRODUCER, PROCEDURAL_PRODUCER_HEAD_NAMESPACE as HEAD,
    PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE as ROOT, PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
};

pub(super) const STAGE: &str = "procedural_source_closure_repair_required";
pub(super) type Address = (String, String);

pub(super) fn repair() -> Error {
    Error::config(
        STAGE,
        "governed source and retained dependent closure is incomplete or inconsistent",
    )
}

pub(super) fn parse<T: serde::de::DeserializeOwned>(value: &Value) -> Result<T> {
    bm_core::compact_runtime::json::from_value_ref(value).map_err(|_| repair())
}

pub(crate) fn source_address(space: &str, owner: &GovernedMemoryOwnerRef) -> Result<Address> {
    match owner.owner_plane {
        GovernedMemoryOwnerPlane::LongTerm => Ok((
            LT_HEAD.into(),
            long_term_version_head_key(space, space, owner)?,
        )),
        GovernedMemoryOwnerPlane::EvidenceDocument => Ok((
            DOCUMENT.into(),
            scoped_governed_evidence_document_key(space, &owner.owner_id)?,
        )),
        _ => Err(repair()),
    }
}

pub(crate) fn is_source_dependent_relevant_namespace(namespace: &str) -> bool {
    matches!(
        namespace,
        ROOT | PRODUCER
            | LT_HEAD
            | LT_MATERIAL
            | LT_SCOPE
            | DOCUMENT
            | CONTROL
            | AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE
    )
}

pub(super) fn method_edges(
    material: &AgentToolExperienceRevisionMaterialV4,
) -> Result<Vec<ProceduralMethodSourceDependentV1>> {
    if !material.validate_contract().accepted {
        return Err(repair());
    }
    let mut edges = Vec::new();
    for source in material
        .body
        .method_sources()
        .iter()
        .filter_map(|source| source.governance_extraction())
    {
        for reference in &source.materials {
            let bm_core::memory::MethodLearningMaterialSourceV1::GovernedRevision {
                revision, ..
            } = &reference.source
            else {
                continue;
            };
            let edge = ProceduralMethodSourceDependentV1 {
                scope: ProceduralSubjectScopeV1 {
                    memory_space_id: material.memory_space_id.clone(),
                    mounted_subject_id: material.owning_scope.mounted_subject_id().into(),
                },
                owner_revision: material.owner_revision_ref(),
                content_digest: material.content_digest.clone(),
                source_job_id: source.source_job_id.clone(),
                source_revision: revision.clone(),
            };
            if !edges
                .iter()
                .any(|old: &ProceduralMethodSourceDependentV1| old.same_identity(&edge))
            {
                edges.push(edge);
            }
        }
    }
    Ok(edges)
}

pub(super) fn method_head_address(edge: &ProceduralMethodSourceDependentV1) -> Result<Address> {
    Ok((
        AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.into(),
        agent_tool_experience_head_key(
            &edge.scope.memory_space_id,
            &AgentToolExperienceOwningScopeV1::Subject {
                mounted_subject_id: edge.scope.mounted_subject_id.clone(),
            },
            &edge.owner_revision.owner_ref,
        )?,
    ))
}

fn completed_semantic_jobs(mutations: &[Mutation]) -> Result<BTreeSet<String>> {
    let mut jobs = BTreeSet::new();
    for mutation in mutations {
        if let Mutation::PutJson {
            namespace, value, ..
        } = mutation
        {
            if namespace == POST_TURN_GOVERNANCE_JOB_NAMESPACE {
                let job: PostTurnGovernanceJob = parse(value)?;
                job.validate()?;
                if job.status == PostTurnGovernanceJobStatusV2::Succeeded {
                    jobs.insert(job.job_id);
                }
            }
        }
    }
    Ok(jobs)
}

pub(crate) fn bind_material_edges(
    root: &Root,
    edges: &[ProceduralMethodSourceDependentV1],
    completed: &BTreeSet<String>,
) -> Result<Root> {
    let mut next = root.clone();
    for edge in edges.iter().filter(|edge| {
        edge.scope.memory_space_id == root.memory_space_id
            && edge.source_revision.owner_ref == root.owner_ref
    }) {
        if next
            .method_dependents
            .iter()
            .any(|old| old.same_identity(edge))
        {
            continue;
        }
        if !completed.contains(&edge.source_job_id) {
            return Err(repair());
        }
        if next.dependents.len() + next.method_dependents.len() >= MAX_PROCEDURAL_SOURCE_DEPENDENTS
        {
            return Err(budget_error(
                "source dependent retention capacity is exhausted",
            ));
        }
        next = next.bind_method(edge.clone())?;
    }
    Ok(next)
}

pub(super) fn source_image(
    space: &str,
    owner: &GovernedMemoryOwnerRef,
    mut read: impl FnMut(&str, &str) -> Result<Option<Value>>,
) -> Result<Option<Image>> {
    let (namespace, key) = source_address(space, owner)?;
    let Some(value) = read(&namespace, &key)? else {
        return Ok(None);
    };
    if namespace == DOCUMENT {
        let document: GovernedEvidenceDocument = parse(&value)?;
        validate_governed_evidence_document(&document).map_err(|_| repair())?;
        if document.physical_key != key
            || document.memory_space_id != space
            || document.document_id != owner.owner_id
        {
            return Err(repair());
        }
        return Ok(Some(Image::Present {
            revision: GovernedOwnerRevisionRef::try_new(owner.clone(), document.owner_revision)?,
            content_digest: format!("sha256:{}", document.content_digest),
        }));
    }
    let head: LongTermMemoryHeadManifest = parse(&value)?;
    if !head.validate_contract().accepted
        || head.memory_space_id != space
        || head.factual_owner_id != space
        || head.owner_ref != *owner
    {
        return Err(repair());
    }
    let material_key = long_term_version_material_key(space, space, owner, head.current_revision)?;
    let material: LongTermMemoryVersionMaterial =
        parse(&read(LT_MATERIAL, &material_key)?.ok_or_else(repair)?)?;
    if !material.validate_contract().accepted
        || material.memory_space_id != space
        || material.factual_owner_id != space
        || material.owner_ref != *owner
        || material.owner_revision != head.current_revision
        || !head.retained_revision_digests.iter().any(|item| {
            item.owner_revision == material.owner_revision
                && item.content_digest == material.content_digest
        })
    {
        return Err(repair());
    }
    let revision = GovernedOwnerRevisionRef::try_new(owner.clone(), material.owner_revision)?;
    let content_digest = format!("sha256:{}", material.content_digest);
    if let Some(terminal) = &head.terminal_transition_ref {
        if *terminal != revision {
            return Err(repair());
        }
        let scope: LongTermMemoryVersionScopeManifest = parse(
            &read(
                LT_SCOPE,
                &long_term_version_scope_manifest_key(space, space)?,
            )?
            .ok_or_else(repair)?,
        )?;
        let binding = scope
            .transition_bindings
            .iter()
            .find(|item| item.predecessor == revision)
            .ok_or_else(repair)?;
        let control: LongTermMemoryControlRevision =
            parse(&read(CONTROL, &binding.control_revision_physical_key)?.ok_or_else(repair)?)?;
        if control.validate_contract().is_err()
            || control.memory_space_id != space
            || control.factual_owner_id != space
            || control.transition.predecessor != revision
            || control.content_digest != binding.control_revision_content_digest
            || control.predecessor_material_digest != material.content_digest
        {
            return Err(repair());
        }
        let image = Image::Terminated {
            revision,
            content_digest,
            termination: control.transition.termination,
            control: binding.clone(),
        };
        if !image.validates_owner(owner) {
            return Err(repair());
        }
        return Ok(Some(image));
    }
    Ok(Some(Image::Present {
        revision,
        content_digest,
    }))
}

pub(super) fn owner_identity(
    namespace: &str,
    value: &Value,
) -> Result<Option<(String, GovernedMemoryOwnerRef)>> {
    match namespace {
        LT_HEAD => {
            let head: LongTermMemoryHeadManifest = parse(value)?;
            Ok(Some((head.memory_space_id, head.owner_ref)))
        }
        DOCUMENT => {
            let document: GovernedEvidenceDocument = parse(value)?;
            Ok(Some((
                document.memory_space_id,
                GovernedMemoryOwnerRef::new(
                    GovernedMemoryOwnerPlane::EvidenceDocument,
                    document.document_id,
                ),
            )))
        }
        _ => Ok(None),
    }
}

/// Exact typed address expansion for source dependents using single `MemoryMutationReceipt` proofs.
pub(crate) fn source_dependent_addresses(
    namespace: &str,
    value: &Value,
    expand_dependents: bool,
) -> Result<Vec<Address>> {
    let mut addresses = Vec::new();
    if let Some((space, owner)) = owner_identity(namespace, value)? {
        addresses.push((ROOT.into(), Root::key(&space, &owner)?));
        if namespace == LT_HEAD {
            let head: LongTermMemoryHeadManifest = parse(value)?;
            addresses.push((
                LT_MATERIAL.into(),
                long_term_version_material_key(&space, &space, &owner, head.current_revision)?,
            ));
            addresses.push((
                LT_SCOPE.into(),
                long_term_version_scope_manifest_key(&space, &space)?,
            ));
        }
    }
    match namespace {
        ROOT => {
            let root: Root = parse(value)?;
            root.validate()?;
            addresses.push(source_address(&root.memory_space_id, &root.owner_ref)?);
            if let Image::Terminated { control, .. } = &root.current {
                addresses.push((
                    CONTROL.into(),
                    control.control_revision_physical_key.clone(),
                ));
            }
            if let Some(operation) = &root.last_change.operation {
                addresses.push((
                    MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
                    operation.storage_key(),
                ));
            }
            if expand_dependents {
                for edge in &root.method_dependents {
                    addresses.push(method_head_address(edge)?);
                    addresses.push((
                        PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.into(),
                        edge.scope.root_key()?,
                    ));
                }
                addresses.extend(
                    root.dependents
                        .iter()
                        .map(|item| (HEAD.into(), item.binding_key.clone())),
                );
            }
        }
        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE => {
            let material: AgentToolExperienceRevisionMaterialV4 = parse(value)?;
            for edge in method_edges(&material)? {
                addresses.push((
                    ROOT.into(),
                    Root::key(&edge.scope.memory_space_id, &edge.source_revision.owner_ref)?,
                ));
            }
        }
        PRODUCER => {
            let producer: ProceduralProducerBindingV1 = parse(value)?;
            if let ProceduralProducerSourceAuthorityV1::GovernedSource { source_revision } =
                &producer.spec.source_authority
            {
                addresses.push((
                    ROOT.into(),
                    Root::key(
                        &producer.spec.scope.memory_space_id,
                        &source_revision.owner_ref,
                    )?,
                ));
            }
        }
        _ => {}
    }
    Ok(addresses)
}

/// Appends derived `PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE` updates and cross-subject
/// `SourceChange` reconciliation invalidations to `batch` inside a single snapshot.
fn validate_affected_subject_scope_indexes(
    reader: &mut BoundedSnapshotReader<'_>,
    root: &ProceduralSubjectValidityRootV1,
) -> Result<()> {
    for producer_scope in &root.producer_scopes {
        let scope_key = producer_scope.scope_index_key()?;
        let Some(raw) = reader.before(PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE, &scope_key)?
        else {
            continue;
        };
        let index: ProceduralFeedbackScopeIndexV2 = parse(&raw)?;
        if index.validate().is_err()
            || index.scope_index_key != scope_key
            || index.memory_space_id != root.scope.memory_space_id
            || index.mounted_subject_id != root.scope.mounted_subject_id
        {
            return Err(repair());
        }
        for reference in index.active_jobs.iter().chain(&index.recent_terminal_jobs) {
            let job_raw = reader
                .before(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, &reference.job_id)?
                .ok_or_else(repair)?;
            let job: ProceduralFeedbackJobV2 = parse(&job_raw)?;
            if job.validate().is_err() || job.discovery_root_key != index.scope_index_key {
                return Err(repair());
            }
            let Ok(source) = job.feedback_source() else {
                return Err(repair());
            };
            if source.identity.memory_space_id != index.memory_space_id
                || source.identity.mounted_subject_id != index.mounted_subject_id
                || source.identity.channel_id != index.channel_id
                || source.identity.chat_id != index.chat_id
                || ProceduralFeedbackJobRefV2::from_job(&job) != *reference
            {
                return Err(repair());
            }
        }
    }
    Ok(())
}

pub(crate) fn append_source_dependents_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    batch: &mut WriteBatch,
    operation: Option<&MemoryMutationOperationIdentity>,
    now_secs: u64,
    capacity: StoreCapacityBudget,
) -> Result<()> {
    if batch.mutations.iter().any(|mutation| {
        matches!(
            mutation,
            Mutation::PutJson { namespace, .. }
                | Mutation::DeleteJson { namespace, .. }
                | Mutation::DeleteJsonIfPresent { namespace, .. }
                if namespace == ROOT
        )
    }) {
        return Err(Error::invalid_input(
            "procedural_source_root_authority",
            "source reverse roots are derived only by the Store source owner",
        ));
    }
    if !batch.mutations.iter().any(|mutation| {
        matches!(
            mutation,
            Mutation::PutJson { namespace, .. }
                | Mutation::DeleteJson { namespace, .. }
                | Mutation::DeleteJsonIfPresent { namespace, .. }
                if matches!(
                    namespace.as_str(),
                    LT_HEAD | DOCUMENT | PRODUCER | AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE
                )
        )
    }) {
        return Ok(());
    }

    let caller_conditions = batch.preconditions.clone();
    let overlay = build_json_overlay(&batch.mutations);
    let mut reader = BoundedSnapshotReader::new(snap, &caller_conditions, capacity, repair);

    let mut sources = BTreeSet::new();
    let mut producers = Vec::new();
    let completed = completed_semantic_jobs(&batch.mutations)?;
    let mut methods = Vec::new();
    for mutation in &batch.mutations {
        match mutation {
            Mutation::PutJson {
                namespace, value, ..
            } => {
                if let Some(identity) = owner_identity(namespace, value)? {
                    sources.insert(identity);
                }
                if namespace == AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE {
                    let material: AgentToolExperienceRevisionMaterialV4 = parse(value)?;
                    for edge in method_edges(&material)? {
                        sources.insert((
                            edge.scope.memory_space_id.clone(),
                            edge.source_revision.owner_ref.clone(),
                        ));
                        methods.push(edge);
                    }
                }
                if namespace == PRODUCER {
                    let producer: ProceduralProducerBindingV1 = parse(value)?;
                    if let ProceduralProducerSourceAuthorityV1::GovernedSource { source_revision } =
                        &producer.spec.source_authority
                    {
                        sources.insert((
                            producer.spec.scope.memory_space_id.clone(),
                            source_revision.owner_ref.clone(),
                        ));
                        producers.push(producer);
                    }
                }
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if matches!(namespace.as_str(), LT_HEAD | DOCUMENT) =>
            {
                if let Some(value) = reader.before(namespace, key)? {
                    if let Some(identity) = owner_identity(namespace, &value)? {
                        sources.insert(identity);
                    }
                }
            }
            _ => {}
        }
    }

    let mut mutations = Vec::new();
    let mut affected: BTreeMap<(String, String), Vec<ProceduralSourceTransitionV1>> =
        BTreeMap::new();
    for (space, owner) in sources {
        if space != scope.memory_space_id {
            return Err(repair());
        }
        let key = Root::key(&space, &owner)?;
        let before_root: Option<Root> =
            reader.before(ROOT, &key)?.as_ref().map(parse).transpose()?;
        let before = source_image(&space, &owner, |ns, k| reader.before(ns, k))?;
        let after = source_image(&space, &owner, |ns, k| {
            if let Some(entry) = overlay.get(&(ns.to_owned(), k.to_owned())) {
                Ok(entry.clone())
            } else {
                reader.before(ns, k)
            }
        })?;
        let mut root = match before_root.as_ref() {
            Some(root) => {
                root.validate()?;
                if root.current != before.clone().unwrap_or(Image::Deleted) {
                    return Err(repair());
                }
                if matches!(root.current, Image::Deleted) && after.is_some() {
                    return Err(Error::Other {
                        stage: "governed_source_deleted_identity",
                        source: Box::new(
                            GovernedSourceLifecycleError::DeletedIdentityCannotBeRecreated,
                        ),
                    });
                }
                root.advance(
                    after.clone().unwrap_or(Image::Deleted),
                    batch.transaction_id.clone(),
                    operation.cloned(),
                )?
            }
            None => {
                if before.is_some() {
                    return Err(repair());
                }
                Root::create(
                    space.clone(),
                    owner.clone(),
                    after.clone().ok_or_else(repair)?,
                    batch.transaction_id.clone(),
                    operation.cloned(),
                )?
            }
        };
        for producer in &producers {
            if matches!(
                &producer.spec.source_authority,
                ProceduralProducerSourceAuthorityV1::GovernedSource { source_revision }
                    if source_revision.owner_ref == owner
            ) && producer.spec.scope.memory_space_id == space
            {
                if root.dependents.len() + root.method_dependents.len()
                    >= MAX_PROCEDURAL_SOURCE_DEPENDENTS
                    && !root.dependents.iter().any(|item| {
                        producer
                            .spec
                            .binding_key()
                            .is_ok_and(|k| k == item.binding_key)
                    })
                {
                    return Err(budget_error(
                        "source dependent retention capacity is exhausted",
                    ));
                }
                root = root.bind(producer)?;
            }
        }
        root = bind_material_edges(&root, &methods, &completed)?;
        if before != after && before.is_some() {
            let change = ProceduralSourceTransitionV1 {
                owner_ref: owner,
                before: before.ok_or_else(repair)?,
                after: after.unwrap_or(Image::Deleted),
            };
            for subject in root.dependent_subjects() {
                affected
                    .entry((space.clone(), subject))
                    .or_default()
                    .push(change.clone());
            }
        }
        if before_root.as_ref() != Some(&root) {
            mutations.push(put_json(ROOT, &key, encode(&root, STAGE)?));
        }
    }

    for ((space, subject), mut changes) in affected {
        changes.compact_sort_by(|left, right| left.owner_ref.cmp(&right.owner_ref));
        let key = ProceduralSubjectScopeV1 {
            memory_space_id: space,
            mounted_subject_id: subject,
        }
        .root_key()?;
        let before: ProceduralSubjectValidityRootV1 = parse(
            &reader
                .before(PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE, &key)?
                .ok_or_else(repair)?,
        )?;
        validate_affected_subject_scope_indexes(&mut reader, &before)?;
        let (after, jobs, conditions) = plan_subject_reconciliation_in_snapshot(
            snap,
            &before,
            ProceduralReconciliationTriggerV1::SourceChange {
                transaction_id: batch.transaction_id.clone(),
                operation: operation.cloned(),
                changes,
            },
            now_secs,
        )?;
        mutations.push(put_json(
            PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
            &key,
            encode(&after, STAGE)?,
        ));
        mutations.extend(jobs);
        merge_preconditions_with_stage(&mut batch.preconditions, conditions, STAGE)?;
    }
    merge_preconditions_with_stage(
        &mut batch.preconditions,
        reader.observed_preconditions(),
        STAGE,
    )?;
    batch.mutations.extend(mutations);
    Ok(())
}
