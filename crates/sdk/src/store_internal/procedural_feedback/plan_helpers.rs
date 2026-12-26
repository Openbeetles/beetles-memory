#![allow(unused_imports)]
use super::*;

pub(crate) fn validate_procedural_feedback_store_image(
    state: &BackendTransactionState,
    stage: &'static str,
) -> Result<()> {
    validate_subject_learning_graph(state, stage, |namespace, key| {
        Ok(state.json.get(&(namespace.into(), key.into())).cloned())
    })
}

pub(crate) fn validate_subject_learning_graph(
    state: &BackendTransactionState,
    stage: &'static str,
    mut read: impl FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<()> {
    let mut jobs = BTreeMap::<String, Box<ProceduralFeedbackJobV2>>::new();
    let mut indexes = BTreeMap::<String, Box<ProceduralFeedbackScopeIndexV2>>::new();
    let mut subject_roots = BTreeMap::<String, Box<ProceduralSubjectValidityRootV1>>::new();
    let mut initializations = BTreeMap::<String, Box<ProceduralSubjectInitializationV1>>::new();
    let mut producer_heads =
        BTreeMap::<String, Box<bm_core::memory::ProceduralProducerHeadV1>>::new();
    let mut producer_materials =
        BTreeMap::<String, Box<bm_core::memory::ProceduralProducerBindingV1>>::new();
    let mut ledgers = BTreeMap::<String, Box<ProceduralFeedbackApplicationLedgerV3>>::new();
    let mut experience_heads = BTreeMap::<String, Box<AgentToolExperienceOwnerHeadV3>>::new();
    let mut experience_materials =
        BTreeMap::<String, Box<AgentToolExperienceRevisionMaterialV4>>::new();
    let mut runtime_owners = Vec::new();
    let mut mutation_receipts = BTreeMap::<String, Box<MemoryMutationReceipt>>::new();
    let mut mutation_audits = BTreeMap::<String, Box<MemoryMutationAuditRecord>>::new();
    for ((namespace, key), value) in &state.json {
        match namespace.as_str() {
            PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE => {
                let material: ProceduralSubjectInitializationV1 = decode(value, stage)?;
                material.validate()?;
                if material.physical_key != *key {
                    return Err(Error::config(
                        stage,
                        "subject initialization physical key differs",
                    ));
                }
                initializations.insert(key.clone(), Box::new(material));
            }
            PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE => {
                let root: ProceduralSubjectValidityRootV1 = decode(value, stage)?;
                root.validate(MAX_PROCEDURAL_SUBJECT_SCOPES)?;
                if root.physical_key != *key {
                    return Err(Error::config(
                        stage,
                        "subject validity physical key differs",
                    ));
                }
                subject_roots.insert(key.clone(), Box::new(root));
            }
            super::super::schema::PROCEDURAL_PRODUCER_BINDING_NAMESPACE => {
                let binding: bm_core::memory::ProceduralProducerBindingV1 = decode(value, stage)?;
                if !binding.validate_contract() || binding.revision_ref()?.material_key() != *key {
                    return Err(Error::config(stage, "invalid producer revision material"));
                }
                producer_materials.insert(key.clone(), Box::new(binding));
            }
            super::super::schema::PROCEDURAL_PRODUCER_HEAD_NAMESPACE => {
                let head: bm_core::memory::ProceduralProducerHeadV1 = decode(value, stage)?;
                if !head.validate_contract() || head.binding_key != *key {
                    return Err(Error::config(stage, "invalid producer head"));
                }
                producer_heads.insert(key.clone(), Box::new(head));
            }
            PROCEDURAL_FEEDBACK_JOB_NAMESPACE => {
                let job: ProceduralFeedbackJobV2 = decode(value, stage)?;
                if job.job_id != *key || job.validate().is_err() {
                    return Err(Error::config(stage, "invalid procedural feedback job"));
                }
                jobs.insert(key.clone(), Box::new(job));
            }
            PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE => {
                let index: ProceduralFeedbackScopeIndexV2 = decode(value, stage)?;
                if index.scope_index_key != *key || index.validate().is_err() {
                    return Err(Error::config(
                        stage,
                        "invalid procedural feedback scope index",
                    ));
                }
                indexes.insert(key.clone(), Box::new(index));
            }
            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE => {
                let ledger: ProceduralFeedbackApplicationLedgerV3 = decode(value, stage)?;
                if ledger.job_id != *key || ledger.validate().is_err() {
                    return Err(Error::config(
                        stage,
                        "invalid procedural feedback application ledger",
                    ));
                }
                ledgers.insert(key.clone(), Box::new(ledger));
            }
            AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE => {
                let head: AgentToolExperienceOwnerHeadV3 = decode(value, stage)?;
                experience_heads.insert(key.clone(), Box::new(head));
            }
            AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE => {
                let material: AgentToolExperienceRevisionMaterialV4 = decode(value, stage)?;
                experience_materials.insert(key.clone(), Box::new(material));
            }
            super::super::schema::RUNTIME_SKILL_RECORD_NAMESPACE => {
                let owner: bm_core::skills::RuntimeSkillOwnerRecord = decode(value, stage)?;
                if owner.physical_key != *key || !owner.validate_contract().accepted {
                    return Err(Error::config(
                        stage,
                        "invalid runtime owner in procedural source closure",
                    ));
                }
                runtime_owners.push(owner);
            }
            bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE => {
                let receipt: MemoryMutationReceipt = decode(value, stage)?;
                receipt.validate_contract()?;
                mutation_receipts.insert(key.clone(), Box::new(receipt));
            }
            bm_core::memory::MEMORY_MUTATION_AUDIT_NAMESPACE => {
                let audit: MemoryMutationAuditRecord = decode(value, stage)?;
                audit.validate_contract()?;
                mutation_audits.insert(key.clone(), Box::new(audit));
            }
            _ => {}
        }
    }
    for binding in producer_materials.values() {
        let receipt_key = binding.operation_identity.storage_key();
        let receipt = mutation_receipts
            .get(&receipt_key)
            .map(Box::as_ref)
            .ok_or_else(|| Error::config(stage, "producer operation receipt is missing"))?;
        let audit = mutation_audits
            .get(&receipt_key)
            .ok_or_else(|| Error::config(stage, "producer authoritative audit is missing"))?;
        validate_producer_operation_proof(binding, receipt, audit)?;
    }
    let mut referenced = BTreeSet::new();
    let mut referenced_producers = BTreeSet::new();
    let mut referenced_producer_materials = BTreeSet::new();
    for root in subject_roots.values() {
        let initialization = initializations
            .get(&ProceduralSubjectInitializationV1::key(&root.scope)?)
            .ok_or_else(|| {
                Error::config(
                    stage,
                    "subject root is missing its immutable initialization proof",
                )
            })?;
        let first = producer_materials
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
            let index = indexes.get(&scope.scope_index_key()?).ok_or_else(|| {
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
            let job = jobs.get(&reference.job_id).ok_or_else(|| {
                Error::config(
                    stage,
                    "subject validity root has a dangling reconciliation job",
                )
            })?;
            let bm_core::memory::ProceduralLearningWorkV1::Reconcile { source } = &job.work else {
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
    for material in initializations.values() {
        if !subject_roots.contains_key(&material.scope.root_key()?) {
            return Err(Error::config(
                stage,
                "subject initialization proof has a missing root",
            ));
        }
    }
    for index in indexes.values() {
        if !index.producer_heads.is_empty() {
            let key = ProceduralSubjectScopeV1 {
                memory_space_id: index.memory_space_id.clone(),
                mounted_subject_id: index.mounted_subject_id.clone(),
            }
            .root_key()?;
            if !subject_roots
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
            let head = producer_heads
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
                    producer_materials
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
            let job = jobs.get(&reference.job_id).ok_or_else(|| {
                Error::config(stage, "procedural scope index has a dangling job reference")
            })?;
            if !referenced.insert(reference.job_id.clone())
                || job.discovery_root_key != index.scope_index_key
                || job.feedback_source()?.identity.memory_space_id != index.memory_space_id
                || job.feedback_source()?.identity.mounted_subject_id != index.mounted_subject_id
                || job.feedback_source()?.identity.channel_id != index.channel_id
                || job.feedback_source()?.identity.chat_id != index.chat_id
                || ProceduralFeedbackJobRefV2::from_job(job) != *reference
            {
                return Err(Error::config(
                    stage,
                    "procedural job and scope index closure diverged",
                ));
            }
        }
    }
    if referenced_producers.len() != producer_heads.len()
        || referenced_producer_materials.len() != producer_materials.len()
    {
        return Err(Error::config(
            stage,
            "procedural producer contains an orphan head or material",
        ));
    }
    let mut rotated_reconcile_epochs = BTreeSet::<(String, u64)>::new();
    for job in jobs.values() {
        if referenced.contains(&job.job_id) {
            continue;
        }
        match &job.work {
            bm_core::memory::ProceduralLearningWorkV1::Feedback { source } => {
                let index = indexes.get(&job.discovery_root_key).ok_or_else(|| {
                    Error::config(stage, "procedural feedback store contains an orphan job")
                })?;
                if !job.status.is_terminal()
                    || source.identity.memory_space_id != index.memory_space_id
                    || source.identity.mounted_subject_id != index.mounted_subject_id
                    || source.identity.channel_id != index.channel_id
                    || source.identity.chat_id != index.chat_id
                    || !outside_recent_procedural_terminal_window(job, index)
                {
                    return Err(Error::config(
                        stage,
                        "procedural feedback store contains an orphan job",
                    ));
                }
            }
            bm_core::memory::ProceduralLearningWorkV1::Reconcile { source } => {
                let root = subject_roots.get(&job.discovery_root_key).ok_or_else(|| {
                    Error::config(stage, "procedural feedback store contains an orphan job")
                })?;
                if !job.status.is_terminal()
                    || source.scope != root.scope
                    || !root.is_rotated_reconciliation_epoch(source.target_epoch)
                    || !rotated_reconcile_epochs
                        .insert((root.physical_key.clone(), source.target_epoch))
                {
                    return Err(Error::config(
                        stage,
                        "procedural feedback store contains an orphan job",
                    ));
                }
            }
        }
    }
    for job in jobs.values() {
        verify_reconciliation_checkpoint(job, &mut read)?;
        let ledger = ledgers.get(&job.job_id);
        if matches!(
            job.work,
            bm_core::memory::ProceduralLearningWorkV1::Reconcile { .. }
        ) {
            if ledger.is_some() {
                return Err(Error::config(
                    stage,
                    "reconciliation cannot fabricate a feedback application ledger",
                ));
            }
            if job.status == ProceduralFeedbackJobStatusV1::Succeeded {
                let key = job
                    .receipt
                    .as_ref()
                    .ok_or_else(|| Error::config(stage, "completion receipt is missing"))?
                    .mutation_receipt_key();
                let receipt = mutation_receipts.get(key).map(Box::as_ref).ok_or_else(|| {
                    Error::config(stage, "reconciliation mutation receipt is missing")
                })?;
                let audit = mutation_audits.get(key).ok_or_else(|| {
                    Error::config(stage, "reconciliation authoritative audit is missing")
                })?;
                validate_reconciliation_completion(job, receipt, audit)?;
            }
            continue;
        }
        match (job.status, ledger) {
            (ProceduralFeedbackJobStatusV1::Succeeded, Some(ledger))
                if ledger.identity == job.feedback_source()?.identity
                    && ledger.learning_evidence_digest
                        == job.feedback_source()?.learning_evidence_digest => {}
            (ProceduralFeedbackJobStatusV1::Succeeded, _) => {
                return Err(Error::config(
                    stage,
                    "succeeded procedural job is missing its exact application ledger",
                ));
            }
            (_, None) => {}
            (_, Some(_)) => {
                return Err(Error::config(
                    stage,
                    "non-succeeded procedural job cannot own an application ledger",
                ));
            }
        }
    }
    if ledgers.len()
        != jobs
            .values()
            .filter(|job| {
                job.status == ProceduralFeedbackJobStatusV1::Succeeded
                    && matches!(
                        job.work,
                        bm_core::memory::ProceduralLearningWorkV1::Feedback { .. }
                    )
            })
            .count()
    {
        return Err(Error::config(
            stage,
            "procedural feedback store contains an orphan application ledger",
        ));
    }
    for ledger in ledgers.values() {
        let job = jobs
            .get(&ledger.job_id)
            .expect("ledger job closure checked");
        let procedural_receipt = job
            .receipt
            .as_ref()
            .expect("succeeded job receipt validated by canonical job contract")
            .feedback()?;
        if usize::try_from(procedural_receipt.changed_count).ok()
            != Some(ledger.applied_owner_bindings.len())
            || ledger
                .applied_owner_bindings
                .iter()
                .map(|binding| binding.owner_revision_ref().owner_ref)
                .collect_btree_set()
                .len()
                != ledger.applied_owner_bindings.len()
        {
            return Err(Error::config(
                stage,
                "procedural changed owner count differs from exact application ledger",
            ));
        }
        let mutation_receipt = mutation_receipts
            .get(&procedural_receipt.mutation_receipt_key)
            .map(Box::as_ref)
            .ok_or_else(|| {
                Error::config(
                    stage,
                    "procedural feedback completion lacks one exact mutation receipt",
                )
            })?;
        let mutation_audit = mutation_audits
            .get(&procedural_receipt.mutation_receipt_key)
            .ok_or_else(|| {
                Error::config(
                    stage,
                    "procedural completion lacks its exact mutation audit",
                )
            })?;
        validate_feedback_application_completion(job, ledger, mutation_receipt, mutation_audit)?;
        if let Some(reconcile_job_id) = &ledger.validity_reconciliation_job_id {
            let expected_scope = ProceduralSubjectScopeV1 {
                memory_space_id: ledger.identity.memory_space_id.clone(),
                mounted_subject_id: ledger.identity.mounted_subject_id.clone(),
            };
            let reconcile_job = jobs.get(reconcile_job_id).ok_or_else(|| {
                Error::config(
                    stage,
                    "procedural feedback ledger references a missing reconciliation job",
                )
            })?;
            let bm_core::memory::ProceduralLearningWorkV1::Reconcile { source } =
                &reconcile_job.work
            else {
                return Err(Error::config(
                    stage,
                    "procedural feedback ledger reconciliation job has incompatible work",
                ));
            };
            if reconcile_job.status != ProceduralFeedbackJobStatusV1::Succeeded
                || source.scope != expected_scope
                || source.target_epoch != ledger.validity_epoch
                || reconcile_job.discovery_root_key != expected_scope.root_key()?
            {
                return Err(Error::config(
                    stage,
                    "procedural feedback ledger reconciliation proof diverged",
                ));
            }
        }
        for applied_binding in &ledger.applied_owner_bindings {
            let ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                owner_revision: applied,
                content_digest,
            } = applied_binding
            else {
                // RuntimeSkill's immutable application is proved by this ledger and the
                // exact MOR receipt, not by comparing a newer mutable current head.
                continue;
            };
            let owning_scope = bm_core::skills::AgentToolExperienceOwningScopeV1::Subject {
                mounted_subject_id: ledger.identity.mounted_subject_id.clone(),
            };
            let head_key = bm_core::skills::agent_tool_experience_head_key(
                &ledger.identity.memory_space_id,
                &owning_scope,
                &applied.owner_ref,
            )?;
            let head = experience_heads.get(&head_key).ok_or_else(|| {
                Error::config(
                    stage,
                    "procedural feedback ledger references a missing experience head",
                )
            })?;
            let retained = head
                .retained_revisions
                .iter()
                .find(|retained| retained.owner_revision == applied.owner_revision)
                .ok_or_else(|| {
                    Error::config(
                        stage,
                        "procedural feedback ledger revision is not retained by its owner head",
                    )
                })?;
            if &retained.content_digest != content_digest {
                return Err(Error::config(
                    stage,
                    "applied experience digest differs from retained revision",
                ));
            }
            if head.state == bm_core::skills::AgentToolExperienceHeadStateV3::Tombstoned {
                if experience_materials.values().any(|material| {
                    material.memory_space_id == head.memory_space_id
                        && material.owning_scope == head.owning_scope
                        && material.owner_ref == head.owner_ref
                }) {
                    return Err(Error::config(
                        stage,
                        "tombstoned ledger owner retains raw material",
                    ));
                }
                continue;
            }
            let material = experience_materials
                .get(&retained.material_key)
                .ok_or_else(|| {
                    Error::config(
                        stage,
                        "procedural feedback ledger references a missing experience material",
                    )
                })?;
            if material.physical_key != retained.material_key
                || material.content_digest != retained.content_digest
            {
                return Err(Error::config(
                    stage,
                    "procedural feedback ledger material differs from retained owner authority",
                ));
            }
            validate_method_application_state(material, ledger, job, |namespace, key| {
                read(namespace, key)?.ok_or_else(|| {
                    Error::config(
                        stage,
                        format!("method application dependency missing: {namespace}/{key}"),
                    )
                })
            })?;
        }
    }
    for owner in &runtime_owners {
        validate_runtime_usage_store_sources(owner, &jobs, &ledgers, stage)?;
        validate_runtime_promotion_store_sources(owner, &mut read, &jobs, &ledgers, stage)?;
    }
    Ok(())
}

/// Persisted summary is a projection of exact immutable usage contributions,
/// not an independently writable counter. This applies to every RuntimeSkill
/// creation source, including task skills that later receive usage feedback.
pub(super) fn validate_runtime_usage_store_sources(
    owner: &bm_core::skills::RuntimeSkillOwnerRecord,
    jobs: &BTreeMap<String, Box<ProceduralFeedbackJobV2>>,
    ledgers: &BTreeMap<String, Box<ProceduralFeedbackApplicationLedgerV3>>,
    stage: &'static str,
) -> Result<()> {
    let summary = &owner.lifecycle.usage_outcome;
    if !owner.validate_contract().accepted {
        return Err(Error::config(stage, "invalid runtime usage owner"));
    }
    let bm_core::skills::RuntimeSkillOwningScope::Subject { mounted_subject_id } =
        &owner.owning_scope
    else {
        return if *summary == bm_core::skills::RuntimeSkillUsageOutcomeSummary::default() {
            Ok(())
        } else {
            Err(Error::config(
                stage,
                "subject feedback cannot grant shared-program usage authority",
            ))
        };
    };
    let mut contributions = Vec::with_capacity(summary.contributions.len());
    for reference in &summary.retained_contributions {
        let ledger = ledgers
            .get(&reference.source_job_id)
            .ok_or_else(|| Error::config(stage, "runtime usage application proof is missing"))?;
        let job = jobs
            .get(&reference.source_job_id)
            .ok_or_else(|| Error::config(stage, "runtime usage source job is missing"))?;
        let contribution = ledger
            .runtime_skill_contributions
            .iter()
            .find(|value| {
                value
                    .reference()
                    .is_ok_and(|candidate| candidate == *reference)
            })
            .ok_or_else(|| {
                Error::config(
                    stage,
                    "runtime usage commitment differs from its application",
                )
            })?;
        if job.status != ProceduralFeedbackJobStatusV1::Succeeded
            || ledger.identity != job.feedback_source()?.identity
            || ledger.learning_evidence_digest != job.feedback_source()?.learning_evidence_digest
            || contribution.source != ledger.identity
            || contribution.locator.owner_revision() >= owner.owner_revision
            || contribution.observed_at < owner.lifecycle.observed_at
            || contribution.observed_at > owner.lifecycle.updated_at
        {
            return Err(Error::config(
                stage,
                "runtime usage source revision, time or authority differs",
            ));
        }
        if !ledger.applied_owner_bindings.iter().any(|binding| matches!(binding,
            ProceduralAppliedOwnerBindingV1::RuntimeSkill { binding }
                if binding.owner_ref == owner.owner_ref && binding.owner_revision <= owner.owner_revision)) {
            return Err(Error::config(stage, "runtime usage was not applied to this exact owner"));
        }
        if summary.contributions.contains(reference) {
            contributions.push(contribution.clone());
        }
    }
    // The reverse edge prevents a resealed owner from erasing its source
    // directory. Store-open has the full image; mutation closure also reads the
    // exact retained sources from the owner pre-image, not just its proposal.
    for ledger in ledgers.values().filter(|ledger| ledger.identity.memory_space_id == owner.memory_space_id
        && ledger.identity.mounted_subject_id == *mounted_subject_id
        && ledger.applied_owner_bindings.iter().any(|binding| matches!(binding,
            ProceduralAppliedOwnerBindingV1::RuntimeSkill { binding }
                if binding.owner_ref == owner.owner_ref && binding.owner_revision <= owner.owner_revision))) {
        for contribution in ledger.runtime_skill_contributions.iter().filter(|contribution|
            contribution.locator.owner_id() == owner.owner_ref.owner_id
                && contribution.outcome != bm_core::memory::ProceduralExecutionOutcomeV1::NotExecuted) {
            let reference = contribution.reference().map_err(|_| Error::config(stage, "invalid applied usage reference"))?;
            if !summary.retained_contributions.contains(&reference) {
                return Err(Error::config(stage, "runtime usage lost an applied source reference"));
            }
        }
    }
    let mut expected = bm_core::memory::reduce_runtime_skill_usage_contributions(
        &owner.memory_space_id,
        mounted_subject_id,
        &owner.owner_ref.owner_id,
        &contributions,
        summary.contributions.len(),
    )
    .map_err(|_| Error::config(stage, "runtime usage contribution closure is invalid"))?;
    expected.retained_contributions = summary.retained_contributions.clone();
    if expected != *summary {
        return Err(Error::config(
            stage,
            "runtime usage summary differs from immutable contributions",
        ));
    }
    Ok(())
}

pub(super) fn validate_runtime_promotion_store_sources(
    owner: &bm_core::skills::RuntimeSkillOwnerRecord,
    mut read: impl FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
    jobs: &BTreeMap<String, Box<ProceduralFeedbackJobV2>>,
    ledgers: &BTreeMap<String, Box<ProceduralFeedbackApplicationLedgerV3>>,
    stage: &'static str,
) -> Result<()> {
    use bm_core::skills::{
        RuntimeSkillCreationRef, RuntimeSkillEvidenceKind, RuntimeSkillLifecycleState,
        RuntimeSkillOwningScope,
    };
    let RuntimeSkillCreationRef::AgentToolExperiencePromotion {
        experience_owner_ref,
    } = &owner.creation_ref
    else {
        return Ok(());
    };
    let RuntimeSkillOwningScope::Subject { mounted_subject_id } = &owner.owning_scope else {
        return Err(Error::config(
            stage,
            "tool promotion cannot acquire shared-program authority",
        ));
    };
    let needs_live_source = !matches!(
        owner.lifecycle.state,
        RuntimeSkillLifecycleState::Retired | RuntimeSkillLifecycleState::Superseded
    );
    let mut task_proofs = Vec::new();
    let mut execution_proofs = Vec::new();
    let mut final_material: Option<AgentToolExperienceRevisionMaterialV4> = None;
    let mut creation_proved = false;
    if owner.intrinsic_contract.evidence_bindings.is_empty() {
        return Err(Error::config(
            stage,
            "runtime promotion lacks repeated source commitments",
        ));
    }
    for source_ref in &owner.intrinsic_contract.evidence_bindings {
        if source_ref.kind != RuntimeSkillEvidenceKind::ProceduralFeedbackSource {
            return Err(Error::config(
                stage,
                "runtime promotion source kind is not authoritative",
            ));
        }
        let job = jobs.get(&source_ref.safe_ref).ok_or_else(|| {
            Error::config(stage, "runtime promotion references a missing source job")
        })?;
        let ledger = ledgers.get(&source_ref.safe_ref).ok_or_else(|| {
            Error::config(
                stage,
                "runtime promotion references a missing source application",
            )
        })?;
        if job.status != ProceduralFeedbackJobStatusV1::Succeeded
            || job.feedback_source()?.learning_evidence_digest != source_ref.source_digest
            || job.feedback_source()?.identity.memory_space_id != owner.memory_space_id
            || job.feedback_source()?.identity.mounted_subject_id != *mounted_subject_id
            || ledger.identity != job.feedback_source()?.identity
            || ledger.learning_evidence_digest != job.feedback_source()?.learning_evidence_digest
        {
            return Err(Error::config(
                stage,
                "runtime promotion source scope or commitment differs",
            ));
        }
        let accepted = ledger
            .applied_owner_bindings
            .iter()
            .find_map(|binding| match binding {
                ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                    owner_revision,
                    content_digest,
                } if &owner_revision.owner_ref == experience_owner_ref => {
                    Some((owner_revision, content_digest))
                }
                _ => None,
            })
            .ok_or_else(|| {
                Error::config(
                    stage,
                    "runtime promotion source did not accept its experience owner",
                )
            })?;
        for applied in &ledger.applied_owner_bindings {
            if let ProceduralAppliedOwnerBindingV1::RuntimeSkill { binding } = applied {
                if binding.owner_ref == owner.owner_ref && binding.owner_revision == 1 {
                    if owner.owner_revision == 1
                        && *binding
                            != bm_core::skills::RuntimeSkillOwnerBinding::from_record(owner)?
                    {
                        return Err(Error::config(
                            stage,
                            "initial runtime owner differs from its exact application proof",
                        ));
                    }
                    creation_proved = true;
                }
            }
        }
        if !needs_live_source {
            continue;
        }
        let source = TranscriptLearningSource::procedural(job)?;
        let value = read(
            crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            &source.storage_key(),
        )?
        .ok_or_else(|| {
            Error::config(
                stage,
                "active runtime promotion source transcript is missing",
            )
        })?;
        source.validate_record(&value)?;
        let turn: bm_core::memory::TranscriptTurnHeader = decode(value, stage)?;
        let evidence = turn
            .learning_evidence
            .as_deref()
            .ok_or_else(|| Error::config(stage, "runtime source evidence is missing"))?;
        if !evidence.validate_contract()
            || evidence.authority.is_model_inferred()
            || turn.external_content_used
        {
            return Err(Error::config(
                stage,
                "runtime promotion source authority is denied",
            ));
        }
        let scope = bm_core::skills::AgentToolExperienceOwningScopeV1::Subject {
            mounted_subject_id: mounted_subject_id.clone(),
        };
        let material_key = bm_core::skills::agent_tool_experience_material_key(
            &owner.memory_space_id,
            &scope,
            experience_owner_ref,
            accepted.0.owner_revision,
        )?;
        let material: AgentToolExperienceRevisionMaterialV4 = decode(
            read(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, &material_key)?.ok_or_else(|| {
                Error::config(stage, "active runtime promotion source material is missing")
            })?,
            stage,
        )?;
        if material.content_digest != *accepted.1 || material.owner_ref != *experience_owner_ref {
            return Err(Error::config(
                stage,
                "runtime promotion accepted source material differs",
            ));
        }
        let adopted = read_method_adopted_materials_for_header(&turn, |namespace, key| {
            read(namespace, key)?
                .ok_or_else(|| Error::config(stage, "adopted source material is missing"))
        })?;
        let tasks = bm_core::skills::agent_tool_method_task_contributions_from_header(
            &material, job, &turn, &adopted,
        )
        .map_err(|_| Error::config(stage, "runtime promotion task witness is invalid"))?;
        if tasks.is_empty()
            || (owner.owner_revision == 1
                && !matches!(&material.body,
            bm_core::skills::AgentToolExperienceBodyV1::Method { procedure, .. } if procedure == &owner.procedural_content.procedure))
        {
            return Err(Error::config(
                stage,
                "runtime promotion has no canonical adopted task proof",
            ));
        }
        task_proofs.extend(tasks);
        execution_proofs.extend(evidence.execution_contributions_for_job(job)?);
        if final_material
            .as_ref()
            .is_none_or(|previous| previous.owner_revision < material.owner_revision)
        {
            final_material = Some(material);
        }
    }
    if !creation_proved {
        return Err(Error::config(
            stage,
            "runtime promotion lacks immutable creation proof",
        ));
    }
    if needs_live_source {
        validate_promotable_task_state(
            &final_material.ok_or_else(|| Error::config(stage, "promotion material missing"))?,
            &task_proofs,
            &execution_proofs,
        )?;
    }
    Ok(())
}

pub(super) fn required_index(
    platform: &StorePlatform,
    job: &ProceduralFeedbackJobV2,
    stage: &'static str,
) -> Result<ProceduralFeedbackScopeIndexV2> {
    read_scope_index(platform, &job.discovery_root_key)?.ok_or_else(|| {
        Error::config(
            stage,
            "procedural feedback job is missing its exact scope index",
        )
    })
}

pub(super) fn updated_active_index(
    before: &ProceduralFeedbackScopeIndexV2,
    before_job: &ProceduralFeedbackJobV2,
    after_job: &ProceduralFeedbackJobV2,
    now_secs: u64,
    stage: &'static str,
) -> Result<ProceduralFeedbackScopeIndexV2> {
    let mut after = before.clone();
    let reference = after
        .active_jobs
        .iter_mut()
        .find(|reference| reference.job_id == before_job.job_id)
        .ok_or_else(|| Error::config(stage, "scope index is missing the active job ref"))?;
    if reference.state_revision != before_job.state_revision {
        return Err(Error::conflict(
            stage,
            "scope index job revision differs from job authority",
        ));
    }
    *reference = ProceduralFeedbackJobRefV2::from_job(after_job);
    sort_job_refs(&mut after.active_jobs);
    after.index_revision =
        checked_increment(after.index_revision, stage, "scope index revision overflow")?;
    after.updated_at = bm_core::memory::monotonic_job_ts(now_secs, before.updated_at);
    after.validate()?;
    Ok(after)
}

pub(super) fn outside_recent_procedural_terminal_window(
    job: &ProceduralFeedbackJobV2,
    index: &ProceduralFeedbackScopeIndexV2,
) -> bool {
    if !job.status.is_terminal()
        || index.recent_terminal_jobs.len() != MAX_PROCEDURAL_FEEDBACK_RECENT_TERMINAL_JOBS
    {
        return false;
    }
    let Some(oldest) = index.recent_terminal_jobs.first() else {
        return false;
    };
    (job.created_at, job.job_id.as_str()) < (oldest.created_at, oldest.job_id.as_str())
}

pub(super) fn moved_to_terminal_index(
    before: &ProceduralFeedbackScopeIndexV2,
    before_job: &ProceduralFeedbackJobV2,
    after_job: &ProceduralFeedbackJobV2,
    now_secs: u64,
    stage: &'static str,
) -> Result<ProceduralFeedbackScopeIndexV2> {
    let mut after = before.clone();
    let reference = after
        .active_jobs
        .iter()
        .find(|reference| reference.job_id == before_job.job_id)
        .ok_or_else(|| Error::config(stage, "scope index is missing the active job ref"))?;
    if reference.state_revision != before_job.state_revision {
        return Err(Error::conflict(
            stage,
            "scope index job revision differs from job authority",
        ));
    }
    after
        .active_jobs
        .retain(|reference| reference.job_id != before_job.job_id);
    if after
        .recent_terminal_jobs
        .iter()
        .any(|reference| reference.job_id == after_job.job_id)
    {
        return Err(Error::conflict(
            stage,
            "scope index already contains the terminal procedural job ref",
        ));
    }
    after
        .recent_terminal_jobs
        .push(ProceduralFeedbackJobRefV2::from_job(after_job));
    sort_job_refs(&mut after.recent_terminal_jobs);
    if after.recent_terminal_jobs.len() > MAX_PROCEDURAL_FEEDBACK_RECENT_TERMINAL_JOBS {
        let excess =
            after.recent_terminal_jobs.len() - MAX_PROCEDURAL_FEEDBACK_RECENT_TERMINAL_JOBS;
        after.recent_terminal_jobs.drain(..excess);
    }
    after.index_revision =
        checked_increment(after.index_revision, stage, "scope index revision overflow")?;
    after.updated_at = bm_core::memory::monotonic_job_ts(now_secs, before.updated_at);
    after.validate()?;
    Ok(after)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn commit_job_state_transition(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    operation: &str,
    before_job: &ProceduralFeedbackJobV2,
    after_job: &ProceduralFeedbackJobV2,
    now_secs: u64,
) -> Result<()> {
    use bm_core::memory::ProceduralLearningWorkV1;
    let stage = "procedural_feedback_transition";
    match &before_job.work {
        ProceduralLearningWorkV1::Feedback { .. } => {
            let before_index = required_index(platform, before_job, stage)?;
            let after_index = if after_job.status.is_terminal() {
                moved_to_terminal_index(&before_index, before_job, after_job, now_secs, stage)?
            } else {
                updated_active_index(&before_index, before_job, after_job, now_secs, stage)?
            };
            commit_job_and_index(
                platform,
                scope,
                runtime_budget,
                operation,
                before_job,
                after_job,
                &before_index,
                &after_index,
                now_secs,
            )
        }
        ProceduralLearningWorkV1::Reconcile { source } => {
            let before_root =
                required_subject_root(platform, &before_job.discovery_root_key, stage)?;
            if before_root.retained_work.last() != Some(&source.reference()?) {
                return Err(Error::conflict(
                    stage,
                    "reconciliation was superseded by a newer epoch",
                ));
            }
            let mut mutations = vec![put_json(
                PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                &after_job.job_id,
                encode(after_job, stage)?,
            )];
            if after_job.status.is_terminal()
                || after_job.status == ProceduralFeedbackJobStatusV1::BlockedCapacity
            {
                let reason = reconciliation_block_reason(after_job);
                let after_root =
                    before_root.block(source, reason, MAX_PROCEDURAL_SUBJECT_SCOPES)?;
                mutations.push(put_json(
                    PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
                    &after_root.physical_key,
                    encode(&after_root, stage)?,
                ));
            }
            let conditions = vec![
                exact(
                    PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                    &before_job.job_id,
                    before_job,
                    stage,
                )?,
                exact(
                    PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
                    &before_root.physical_key,
                    &before_root,
                    stage,
                )?,
            ];
            platform.commit_governed_memory_transaction_with_runtime_budget_at(
                StoreMutationBatch {
                    transaction_id: format!(
                        "{}_{}_{}",
                        operation.replace('.', "_"),
                        after_job.job_id,
                        after_job.state_revision
                    ),
                    operation: operation.into(),
                    scope,
                    mutations,
                },
                &conditions,
                runtime_budget,
                now_secs,
            )?;
            Ok(())
        }
    }
}

pub(super) fn required_subject_root(
    platform: &StorePlatform,
    key: &str,
    stage: &'static str,
) -> Result<ProceduralSubjectValidityRootV1> {
    let doc = platform
        .read_json_docs_by_keys(PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE, &[key.to_string()])?
        .pop()
        .ok_or_else(|| Error::config(stage, "procedural subject validity root is missing"))?;
    let root: ProceduralSubjectValidityRootV1 = decode(doc.value, stage)?;
    root.validate(MAX_PROCEDURAL_SUBJECT_SCOPES)?;
    if root.physical_key != key {
        return Err(Error::config(
            stage,
            "procedural subject validity physical key differs",
        ));
    }
    Ok(root)
}

/// Store-authoritative state transition, not a caller-provided capability. Only
/// the exact current reconciliation job may block or complete the same epoch.
pub(crate) fn permits_reconciliation_root_transition(
    mutation: &super::super::StoreEngineMutation,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    preconditions: &[StoreJsonPrecondition],
) -> Result<bool> {
    use bm_core::memory::{ProceduralLearningReceiptV1, ProceduralLearningWorkV1};
    let stage = "procedural_reconciliation_transition";
    let super::super::StoreEngineMutation::PutJson {
        namespace,
        key,
        value,
    } = mutation
    else {
        return Ok(false);
    };
    if namespace != PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE {
        return Ok(false);
    }
    let address = (namespace.clone(), key.clone());
    let Some(before_value) = before.json.get(&address) else {
        return Ok(false);
    };
    let before_root: ProceduralSubjectValidityRootV1 = decode(before_value, stage)?;
    let after_root: ProceduralSubjectValidityRootV1 = decode(value, stage)?;
    let Some(reference) = before_root.retained_work.last() else {
        return Ok(false);
    };
    let job_address = (
        PROCEDURAL_FEEDBACK_JOB_NAMESPACE.to_owned(),
        reference.job_id.clone(),
    );
    let Some(before_job_value) = before.json.get(&job_address) else {
        return Ok(false);
    };
    let Some(after_job_value) = after.json.get(&job_address) else {
        return Ok(false);
    };
    let before_job: ProceduralFeedbackJobV2 = decode(before_job_value, stage)?;
    let after_job: ProceduralFeedbackJobV2 = decode(after_job_value, stage)?;
    let ProceduralLearningWorkV1::Reconcile { source } = &after_job.work else {
        return Ok(false);
    };
    if before_job.work != after_job.work || source.reference()? != *reference
        || before_job.state_revision.checked_add(1) != Some(after_job.state_revision)
        || ![(&address, before_value), (&job_address, before_job_value)].into_iter().all(|(address, value)|
            preconditions.iter().any(|condition| matches!(condition, StoreJsonPrecondition::Exact { namespace, key, value: expected }
                if namespace == &address.0 && key == &address.1 && expected == value))) {
        return Ok(false);
    }
    after_job.validate()?;
    let expected = match (&before_job.status, &after_job.status, &after_job.receipt) {
        (
            ProceduralFeedbackJobStatusV1::Leased,
            ProceduralFeedbackJobStatusV1::Succeeded,
            Some(ProceduralLearningReceiptV1::Reconcile { receipt }),
        ) => before_root.complete(
            source,
            receipt.canonical_digest()?,
            MAX_PROCEDURAL_SUBJECT_SCOPES,
        )?,
        (
            ProceduralFeedbackJobStatusV1::Leased,
            ProceduralFeedbackJobStatusV1::DeadLetter
            | ProceduralFeedbackJobStatusV1::RepairRequired
            | ProceduralFeedbackJobStatusV1::BlockedCapacity,
            None,
        ) => {
            let reason = reconciliation_block_reason(&after_job);
            before_root.block(source, reason, MAX_PROCEDURAL_SUBJECT_SCOPES)?
        }
        _ => return Ok(false),
    };
    Ok(expected == after_root)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn commit_job_and_index(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    operation: &str,
    before_job: &ProceduralFeedbackJobV2,
    after_job: &ProceduralFeedbackJobV2,
    before_index: &ProceduralFeedbackScopeIndexV2,
    after_index: &ProceduralFeedbackScopeIndexV2,
    now_secs: u64,
) -> Result<()> {
    let preconditions = vec![
        exact(
            PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
            &before_job.job_id,
            before_job,
            "procedural_feedback_transition",
        )?,
        exact(
            PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
            &before_job.discovery_root_key,
            before_index,
            "procedural_feedback_transition",
        )?,
    ];
    let batch = StoreMutationBatch {
        transaction_id: format!(
            "{}_{}_{}",
            operation.replace('.', "_"),
            after_job.job_id,
            after_job.state_revision
        ),
        operation: operation.to_string(),
        scope,
        mutations: vec![
            put_json(
                PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                &after_job.job_id,
                encode(after_job, "procedural_feedback_transition")?,
            ),
            put_json(
                PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                &after_job.discovery_root_key,
                encode(after_index, "procedural_feedback_transition")?,
            ),
        ],
    };
    platform.commit_governed_memory_transaction_with_runtime_budget_at(
        batch,
        &preconditions,
        runtime_budget,
        now_secs,
    )?;
    Ok(())
}

pub(super) fn validate_scope(
    scope: &StoreEventScope,
    job: &ProceduralFeedbackJobV2,
    stage: &'static str,
) -> Result<()> {
    let subject = job.work.subject_scope();
    if scope.memory_space_id != subject.memory_space_id
        || scope.subject_id != subject.mounted_subject_id
        || matches!(&job.work, bm_core::memory::ProceduralLearningWorkV1::Feedback { source }
            if scope.channel != source.identity.channel_id || scope.chat_id != source.identity.chat_id)
    {
        return Err(Error::invalid_input(
            stage,
            "Store event scope differs from procedural job identity",
        ));
    }
    Ok(())
}

pub(super) fn validate_active_lease(
    job: &ProceduralFeedbackJobV2,
    lease_owner: &str,
    lease_epoch: u64,
    now_secs: u64,
    stage: &'static str,
) -> Result<()> {
    if job.status != ProceduralFeedbackJobStatusV1::Leased
        || job.lease_owner.as_deref() != Some(lease_owner)
        || job.lease_epoch != lease_epoch
        || job.lease_until.is_none_or(|deadline| deadline <= now_secs)
    {
        return Err(Error::conflict(
            stage,
            "operation authority differs from the active unexpired procedural lease",
        ));
    }
    Ok(())
}

pub(super) fn same_intent(left: &ProceduralFeedbackJobV2, right: &ProceduralFeedbackJobV2) -> bool {
    left.work == right.work
}

pub(super) fn sort_job_refs(values: &mut [ProceduralFeedbackJobRefV2]) {
    values.compact_sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| left.job_id.cmp(&right.job_id))
    });
}

pub(super) fn checked_increment(
    value: u64,
    stage: &'static str,
    message: &'static str,
) -> Result<u64> {
    value
        .checked_add(1)
        .ok_or_else(|| Error::config(stage, message))
}

pub(super) fn exact_or_absent<T: Serialize>(
    namespace: &str,
    key: &str,
    before: Option<&T>,
    stage: &'static str,
) -> Result<StoreJsonPrecondition> {
    match before {
        Some(value) => exact(namespace, key, value, stage),
        None => Ok(StoreJsonPrecondition::Absent {
            namespace: namespace.to_string(),
            key: key.to_string(),
        }),
    }
}

pub(super) fn exact<T: Serialize>(
    namespace: &str,
    key: &str,
    value: &T,
    stage: &'static str,
) -> Result<StoreJsonPrecondition> {
    Ok(StoreJsonPrecondition::Exact {
        namespace: namespace.to_string(),
        key: key.to_string(),
        value: encode(value, stage)?,
    })
}

pub(super) fn put_json(namespace: &str, key: &str, value: serde_json::Value) -> StoreMutation {
    StoreMutation::put_json(namespace, key, value, MemoryStoreEventKind::MemoryWrite)
}

pub(super) fn encode<T: Serialize>(value: &T, stage: &'static str) -> Result<serde_json::Value> {
    bm_core::compact_runtime::json::to_value(value)
        .map_err(|error| Error::config(stage, error.to_string()))
}

pub(super) fn decode<T: serde::de::DeserializeOwned>(
    value: impl std::borrow::Borrow<serde_json::Value>,
    stage: &'static str,
) -> Result<T> {
    bm_core::compact_runtime::json::from_value_ref(value.borrow())
        .map_err(|error| Error::config(stage, error.to_string()))
}

pub(crate) fn digest_serialized<T: Serialize>(
    domain: &str,
    value: &T,
    stage: &'static str,
) -> Result<String> {
    let bytes = bm_core::compact_runtime::json::to_vec(value)
        .map_err(|error| Error::config(stage, error.to_string()))?;
    let mut hasher = Sha256::new();
    hasher.update((domain.len() as u64).to_be_bytes());
    hasher.update(domain.as_bytes());
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn procedural_feedback_plan_digest(
    job_id: &str,
    leased_state_revision: u64,
    experience_mutations: &[StoreMutation],
    experience_preconditions: &[StoreJsonPrecondition],
    applied_owner_bindings: &[ProceduralAppliedOwnerBindingV1],
    accepted_count: u32,
    partially_accepted_count: u32,
    method_dispositions: &[bm_core::memory::ProceduralFeedbackMethodDispositionV1],
    deferred_count: u32,
    rejected_count: u32,
    changed_count: u32,
) -> Result<String> {
    digest_serialized(
        "procedural_feedback_plan_digest_v2",
        &(
            job_id,
            leased_state_revision,
            experience_mutations,
            experience_preconditions,
            applied_owner_bindings,
            accepted_count,
            partially_accepted_count,
            method_dispositions,
            deferred_count,
            rejected_count,
            changed_count,
        ),
        "procedural_feedback_complete",
    )
}

pub(super) fn is_sha256_digest(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..].bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(all(test, feature = "nonproduction-replay-harness"))]
mod tests {
    use super::super::*;
    use crate::ProfileId;
    use bm_core::memory::ConversationTranscriptStore;
    use bm_core::memory::ProceduralFeedbackIdentityV1;
    use bm_core::Platform;

    fn source_record(
        platform: &StorePlatform,
        now_secs: u64,
    ) -> bm_core::memory::TranscriptTurnRecord {
        use bm_core::memory::*;
        let delta = CanonicalTurnDelta {
            turn_id: "turn:test".to_string(),
            conversation: ConversationScope {
                channel: "channel:test".to_string(),
                chat_id: "chat:test".to_string(),
                conversation_id: Some("conversation:test".to_string()),
            },
            subject: "subject:test".to_string(),
            delivery_status: MemoryTurnDeliveryStatus::Delivered,
            source: MemoryTurnSource {
                ingress: IngressKind::User,
                channel: "channel:test".to_string(),
                provider: None,
                protocol: MemoryTurnProtocol::Native,
                endpoint: None,
                model_alias: None,
                model_resolved: None,
                request_id: None,
                client_conversation_hint: None,
            },
            actor: None,
            input_messages: vec![TranscriptInputMessage::user("synthetic source")],
            assistant_messages: vec![bm_core::memory::TranscriptAssistantMessage::complete(
                TranscriptInputMessage::assistant("synthetic result"),
            )],
            tool_observations: vec![ToolObservationDigest {
                observation_id: "observation:test".into(),
                call_id: "call:test".into(),
                tool_name: "tool:test".into(),
                summary: "synthetic completed operation".into(),
                external_content: false,
            }],
            external_content_used: false,
            candidate_ids: vec![],
        };
        let producer_scope = ProceduralProducerScopeV1 {
            memory_space_id: "space:test".into(),
            mounted_subject_id: "subject:test".into(),
            channel_id: "channel:test".into(),
            chat_id: "chat:test".into(),
        };
        let tool = ProceduralProducerToolV1 {
            registry_ref: bm_core::skills::AgentToolRegistryRef {
                registry_id: "registry:test".into(),
                fingerprint: "registry-fingerprint:test".into(),
                scope: bm_core::skills::AgentToolRegistryScope::Global,
            },
            tool_id: "tool:test".into(),
            schema_fingerprint: "schema:test".into(),
        };
        let budget = platform.current_runtime_budget(now_secs);
        platform
            .prepare_procedural_selection_authority("space:test", now_secs, &budget)
            .unwrap();
        let (binding, _, _) = control_procedural_producer(
            platform,
            scope(),
            &budget,
            MemoryMutationOperationIdentity::new(
                "register:test",
                "space:test",
                "subject:test",
                "governor:test",
                MemoryMutationOperationKind::ProceduralProducerControl,
            )
            .unwrap(),
            ProceduralProducerSpecV1 {
                method_evaluators: Vec::new(),
                binding_id: "source:test".into(),
                scope: producer_scope,
                principal: ProceduralProducerPrincipalV1::LocalCapability {
                    capability_id: "executor:test".into(),
                },
                source_authority: ProceduralProducerSourceAuthorityV1::RuntimeObservation,
                claims: ProceduralProducerClaimsV1 {
                    method_learning_materials: false,
                    method_adoptions: false,
                    method_task_evaluations: false,
                    execution_facts: true,
                    method_declarations: false,
                    usage_feedback: false,
                    source_classifications: vec![ProceduralSourceSensitivity::NonPrivate],
                },
                tools: vec![tool.clone()],
                source_config_ref: "synthetic:test".into(),
            },
            ProceduralProducerStateV1::Active,
            None,
            now_secs,
            &[],
        )
        .unwrap();
        let mut evidence = PostTurnLearningEvidenceV3 {
            method_learning_inputs: Vec::new(),
            method_adoptions: Vec::new(),
            method_task_evaluations: Vec::new(),
            submitted_input_commitment: Some(format!("sha256:{}", "a".repeat(64))),
            schema_version: POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
            memory_space_id: "space:test".to_string(),
            mounted_subject_id: delta.subject.clone(),
            conversation_id: "conversation:test".to_string(),
            turn_id: delta.turn_id.clone(),
            canonical_turn_digest: canonical_turn_learning_digest(&delta).expect("turn digest"),
            tool_call_count: 1,
            selection_receipt: None,
            runtime_skill_feedback: vec![],
            agent_skill_feedback: vec![],
            task_learning_feedback: vec![],
            agent_tool_feedback: vec![AdmittedAgentToolEvidenceV1 {
                registry_ref: tool.registry_ref,
                tool_id: "tool:test".into(),
                schema_fingerprint: "schema:test".into(),
                execution_facts: vec![ToolExecutionFactV1 {
                    observation_id: "observation:test".into(),
                    call_id: "call:test".into(),
                    outcome: ToolExecutionOutcome::Succeeded,
                    source_sensitivity: ProceduralSourceSensitivity::NonPrivate,
                    started_at: Some(now_secs),
                    completed_at: Some(now_secs),
                }],
                method_evidence: vec![],
                submitted_method_count: 0,
                rejected_methods: vec![],
            }],
            authority: ProceduralFeedbackAuthorityV2::Producer {
                producer_revision: binding.revision_ref().unwrap(),
                source_authority: binding.spec.source_authority.clone(),
                confirmation: None,
            },
            learning_evidence_digest: String::new(),
        };
        evidence.learning_evidence_digest = evidence.canonical_digest().expect("evidence digest");
        let head = read_verified_procedural_producer(platform, &binding.revision_ref().unwrap())
            .unwrap()
            .head;
        let proof = crate::learning::ProceduralIntakeAuthorization {
            store_authority_digest: platform.learning_store_authority_digest(),
            current_head: head,
            evidence: evidence.clone(),
            store_incarnation: platform.procedural_store_incarnation("space:test").unwrap(),
            source_preconditions: vec![],
        };
        plan_canonical_turn_delta_with_transcript(
            platform,
            "space:test",
            &delta,
            CanonicalTurnTranscriptCommitOptions {
                host_refs: vec![],
                learning_evidence: Some(evidence),
                conversation_alias: None,
                perception_retention: None,
                perception_source_uses: vec![],
                external_content_manifest: None,
                source_scope: None,
                mounted_relationship_id: None,
                now_secs,
            },
        )
        .unwrap()
        .commit_with(|intent| {
            platform.append_authorized_canonical_turn_with_perception(intent, &proof, &[])
        })
        .unwrap();
        platform
            .get_turn(
                &ConversationKey::from_delta("space:test", &delta).unwrap(),
                "subject:test",
                &delta.turn_id,
            )
            .unwrap()
            .unwrap()
    }

    fn scope() -> StoreEventScope {
        StoreEventScope::new("agent:test", "owner:test", "channel:test", "chat:test")
            .with_memory_space("space:test")
            .with_subject("subject:test")
            .with_conversation("conversation:test")
    }

    #[test]
    fn application_ledger_cannot_claim_a_missing_or_unlisted_owner_post_image() {
        let identity = ProceduralFeedbackIdentityV1::new(
            "space:test",
            "subject:test",
            "channel:test",
            "chat:test",
            "conversation:test",
            "turn:test",
        )
        .unwrap();
        let job = ProceduralFeedbackJobV2::pending(
            identity,
            1,
            format!("sha256:{}", "a".repeat(64)),
            format!("sha256:{}", "b".repeat(64)),
            1,
            3,
            100,
        )
        .unwrap();
        let empty = ProceduralFeedbackApplicationLedgerV3::build(
            &job,
            vec![],
            vec![],
            vec![],
            vec![],
            1,
            None,
            101,
        )
        .unwrap();
        assert!(validate_new_applied_post_images(&empty, &[]).is_ok());
        let claimed = ProceduralFeedbackApplicationLedgerV3::build(
            &job,
            vec![ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                owner_revision: bm_core::memory::GovernedOwnerRevisionRef::try_new(
                    bm_core::memory::GovernedMemoryOwnerRef::new(
                        GovernedMemoryOwnerPlane::AgentToolExperience,
                        format!("agent_tool_experience:sha256:{}", "c".repeat(64)),
                    ),
                    1,
                )
                .unwrap(),
                content_digest: format!("sha256:{}", "d".repeat(64)),
            }],
            vec![],
            vec![],
            vec![],
            1,
            None,
            101,
        )
        .unwrap();
        assert!(validate_new_applied_post_images(&claimed, &[]).is_err());
        assert!(validate_new_applied_post_images(
            &empty,
            &[put_json(
                AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                "unlisted",
                serde_json::json!({})
            )]
        )
        .is_err());
    }

    #[test]
    fn duplicate_source_lifecycle_is_a_persistent_noop() {
        use bm_core::memory::{TranscriptLifecycleRequest, TranscriptLifecycleTransition};
        let platform = StorePlatform::open(
            super::super::super::StoreBackendConfig::in_memory(ProfileId::DesktopMacosEmbeddedSdk)
                .expect("config"),
        )
        .expect("Store");
        let now_secs = super::super::super::platform::current_unix_secs();
        let record = source_record(&platform, now_secs);
        for (offset, transition) in [
            (1, TranscriptLifecycleTransition::Mask),
            (3, TranscriptLifecycleTransition::DeleteRaw),
        ] {
            let mut request = TranscriptLifecycleRequest {
                key: record.key.clone(),
                turn_id: Some(record.turn_id.clone()),
                transition,
                reason: "synthetic privacy withdrawal".to_string(),
                requested_by: "subject:test".to_string(),
                requested_at: now_secs + offset,
            };
            assert_eq!(
                platform
                    .apply_lifecycle_request("subject:test", &request)
                    .expect("first lifecycle")
                    .affected_turns,
                1
            );
            let before_retry = platform.export_store_snapshot().expect("snapshot");
            request.requested_at += 1;
            assert_eq!(
                platform
                    .apply_lifecycle_request("subject:test", &request)
                    .expect("retry lifecycle")
                    .affected_turns,
                0
            );
            assert_eq!(
                platform.export_store_snapshot().expect("retry snapshot"),
                before_retry
            );
        }
    }

    #[test]
    fn revoked_canonical_source_cannot_reconstruct_a_procedural_intent() {
        use bm_core::memory::{TranscriptLifecycleRequest, TranscriptLifecycleTransition};
        let platform = StorePlatform::open(
            super::super::super::StoreBackendConfig::in_memory(ProfileId::DesktopMacosEmbeddedSdk)
                .expect("config"),
        )
        .expect("Store");
        let now_secs = super::super::super::platform::current_unix_secs();
        let budget = platform.current_runtime_budget(now_secs);
        let record = source_record(&platform, now_secs);
        let identity = ProceduralFeedbackIdentityV1::new(
            "space:test",
            "subject:test",
            "channel:test",
            "chat:test",
            "conversation:test",
            "turn:test",
        )
        .expect("identity");
        let job = ProceduralFeedbackJobV2::pending(
            identity.clone(),
            record.sequence,
            bm_core::memory::post_turn_governance_transcript_digest(&record).expect("digest"),
            record
                .learning_evidence
                .as_ref()
                .expect("evidence")
                .learning_evidence_digest
                .clone(),
            1,
            3,
            now_secs,
        )
        .expect("job");
        TranscriptLearningSource::procedural(&job)
            .expect("source")
            .read_precondition(&platform)
            .expect("positive pre-mask source");
        platform
            .apply_lifecycle_request(
                "subject:test",
                &TranscriptLifecycleRequest {
                    key: record.key,
                    turn_id: Some(record.turn_id),
                    transition: TranscriptLifecycleTransition::Mask,
                    reason: "withdraw".to_string(),
                    requested_by: "subject:test".to_string(),
                    requested_at: now_secs + 1,
                },
            )
            .expect("mask");
        let before = platform
            .export_store_snapshot()
            .expect("before reconstruction");
        let error = reconcile_procedural_feedback_intents(
            &platform,
            scope(),
            &budget,
            &identity,
            &[job],
            1,
            "turn:test",
            now_secs + 2,
        )
        .expect_err("revoked source cannot requeue");
        assert_eq!(error.stage(), "post_turn_learning_source_fence");
        assert_eq!(
            platform
                .export_store_snapshot()
                .expect("after reconstruction"),
            before
        );
    }

    #[test]
    fn response_loss_replays_only_the_exact_committed_procedural_operation() {
        let platform = StorePlatform::open(
            super::super::super::StoreBackendConfig::in_memory(ProfileId::DesktopMacosEmbeddedSdk)
                .expect("store config"),
        )
        .expect("Store");
        let now_secs = super::super::super::platform::current_unix_secs();
        let budget = platform.current_runtime_budget(now_secs);
        let record = source_record(&platform, now_secs);
        let identity = ProceduralFeedbackIdentityV1::new(
            "space:test",
            "subject:test",
            "channel:test",
            "chat:test",
            "conversation:test",
            "turn:test",
        )
        .expect("identity");
        let job = ProceduralFeedbackJobV2::pending(
            identity.clone(),
            1,
            bm_core::memory::post_turn_governance_transcript_digest(&record)
                .expect("source digest"),
            record
                .learning_evidence
                .as_ref()
                .expect("evidence")
                .learning_evidence_digest
                .clone(),
            1,
            3,
            now_secs,
        )
        .expect("pending job");
        reconcile_procedural_feedback_intents(
            &platform,
            scope(),
            &budget,
            &identity,
            std::slice::from_ref(&job),
            1,
            "turn:test",
            now_secs,
        )
        .expect("enqueue through reconciliation owner");
        let claimed = claim_procedural_feedback_job(
            &platform,
            scope(),
            &budget,
            &job.job_id,
            "worker:test",
            now_secs + 60,
            now_secs,
        )
        .expect("claim");
        let mut input = ProceduralFeedbackCompletionInput {
            job_id: job.job_id,
            lease_owner: "worker:test".to_string(),
            lease_epoch: claimed.lease_epoch,
            operation_id: "procedural-operation:test".to_string(),
            actor_subject_id: "subject:test".to_string(),
            experience_mutations: Vec::new(),
            experience_preconditions: vec![TranscriptLearningSource::procedural(&claimed)
                .expect("source")
                .read_precondition(&platform)
                .expect("source fence")],
            applied_owner_bindings: Vec::new(),
            // The canonical execution fact is accepted in the durable ledger;
            // it does not invent an applicable method or an owner mutation.
            accepted_count: 1,
            partially_accepted_count: 0,
            method_dispositions: Vec::new(),
            deferred_count: 0,
            rejected_count: 0,
            changed_count: 0,
            reason_digest: format!("sha256:{}", "c".repeat(64)),
            completed_at: now_secs + 1,
        };
        let bm_core::memory::ProceduralFeedbackAuthorityV2::Producer {
            producer_revision, ..
        } = &record.learning_evidence.as_ref().unwrap().authority
        else {
            unreachable!()
        };
        let producer = read_verified_procedural_producer(&platform, producer_revision).unwrap();
        input.experience_preconditions.push(
            exact(
                super::super::super::schema::PROCEDURAL_PRODUCER_HEAD_NAMESPACE,
                &producer.head.binding_key,
                &producer.head,
                "synthetic_completion",
            )
            .unwrap(),
        );
        let mut missing_fence = input.clone();
        missing_fence.experience_preconditions.clear();
        let before_missing_fence = platform
            .export_store_snapshot()
            .expect("pre-completion snapshot");
        assert_eq!(
            complete_procedural_feedback_job(&platform, scope(), &budget, missing_fence)
                .expect_err("completion cannot omit source fence")
                .stage(),
            "post_turn_learning_source_fence"
        );
        assert_eq!(
            platform
                .export_store_snapshot()
                .expect("after rejected completion"),
            before_missing_fence
        );
        let committed =
            complete_procedural_feedback_job(&platform, scope(), &budget, input.clone())
                .expect("complete");
        assert!(matches!(
            committed,
            ProceduralFeedbackCompletionOutcome::Committed { .. }
        ));
        let before_replay = platform
            .export_store_snapshot()
            .expect("snapshot before replay");
        let replayed = complete_procedural_feedback_job(&platform, scope(), &budget, input.clone())
            .expect("exact replay");
        assert!(matches!(
            replayed,
            ProceduralFeedbackCompletionOutcome::Replayed { .. }
        ));
        assert_eq!(
            platform
                .export_store_snapshot()
                .expect("snapshot after replay"),
            before_replay
        );

        let mut divergent = input;
        divergent.operation_id = "procedural-operation:forged".to_string();
        let error = complete_procedural_feedback_job(&platform, scope(), &budget, divergent)
            .expect_err("different operation identity must not replay");
        assert_eq!(error.class(), Some(bm_core::ErrorClass::Conflict));
        assert_eq!(
            platform
                .export_store_snapshot()
                .expect("snapshot after rejected replay"),
            before_replay
        );
    }

    #[test]
    fn v06_v07_v08_source_withdrawal_isolates_subjects_covers_multi_chat_and_skips_256_terminal_jobs(
    ) {
        use bm_core::memory::{
            PostTurnGovernanceExecutionBindingV1, PostTurnGovernanceIdentityV2,
            PostTurnGovernanceJob, PostTurnGovernanceJobRefV2, PostTurnGovernanceJobStatusV2,
            PostTurnGovernancePrivacyAuthorityV1, PostTurnGovernanceScopeIndexV4,
            ProceduralFeedbackIdentityV1, ProceduralFeedbackJobRefV2,
            ProceduralFeedbackJobStatusV1, ProceduralFeedbackJobV2, ProceduralFeedbackScopeIndexV2,
            ProceduralProducerScopeV1, TranscriptLifecycleTransition,
            MAX_PROCEDURAL_FEEDBACK_RECENT_TERMINAL_JOBS,
        };
        let platform = StorePlatform::open(
            super::super::super::StoreBackendConfig::in_memory(ProfileId::DesktopMacosEmbeddedSdk)
                .expect("config"),
        )
        .expect("Store");
        let now_secs = super::super::super::platform::current_unix_secs();
        let record_a1 = source_record(&platform, now_secs);
        let mut record_a2 = record_a1.clone();
        record_a2.session_chat_id = "chat:other-visual".to_string();
        record_a2.turn_id = "turn:other-visual".to_string();

        // 1. V-07: Active semantic & procedural jobs in `chat:other-visual` (differs from stale scope.chat_id).
        let sem_id = PostTurnGovernanceIdentityV2::new(
            "space:test",
            "subject:test",
            "channel:test",
            "chat:other-visual",
            "conversation:test",
            "turn:other-visual",
        )
        .unwrap();
        let sem_job = PostTurnGovernanceJob::pending(
            sem_id.clone(),
            1,
            format!("sha256:{}", "1".repeat(64)),
            format!("sha256:{}", "2".repeat(64)),
            PostTurnGovernanceExecutionBindingV1::Unbound,
            PostTurnGovernancePrivacyAuthorityV1 {
                policy_schema_version: 1,
                exact_policy_digest: format!("sha256:{}", "3".repeat(64)),
            },
            vec!["c1".to_string()],
            0,
            3,
            now_secs,
        )
        .unwrap();
        let mut sem_idx = PostTurnGovernanceScopeIndexV4::empty(&sem_id, now_secs);
        sem_idx
            .active_jobs
            .push(PostTurnGovernanceJobRefV2::from_job(&sem_job));
        platform
            .engine_for_test()
            .put_json_value(
                POST_TURN_GOVERNANCE_JOB_NAMESPACE,
                &sem_job.job_id,
                encode(&sem_job, "test").unwrap(),
            )
            .unwrap();
        platform
            .engine_for_test()
            .put_json_value(
                POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
                &sem_idx.scope_index_key,
                encode(&sem_idx, "test").unwrap(),
            )
            .unwrap();

        let proc_id = ProceduralFeedbackIdentityV1::new(
            "space:test",
            "subject:test",
            "channel:test",
            "chat:other-visual",
            "conversation:test",
            "turn:other-visual",
        )
        .unwrap();
        let proc_job = ProceduralFeedbackJobV2::pending(
            proc_id,
            1,
            format!("sha256:{}", "4".repeat(64)),
            format!("sha256:{}", "5".repeat(64)),
            1,
            3,
            now_secs,
        )
        .unwrap();
        let proc_scope = ProceduralProducerScopeV1 {
            memory_space_id: "space:test".into(),
            mounted_subject_id: "subject:test".into(),
            channel_id: "channel:test".into(),
            chat_id: "chat:other-visual".into(),
        };
        let mut proc_idx = ProceduralFeedbackScopeIndexV2::empty(&proc_scope, now_secs).unwrap();
        proc_idx
            .active_jobs
            .push(ProceduralFeedbackJobRefV2::from_job(&proc_job));
        // 2. V-08: Fill 256 `recent_terminal_jobs` pointing to NON-EXISTENT job keys.
        // Any N+1 read of `recent_terminal_jobs` would immediately fail with "missing job"!
        for i in 0..MAX_PROCEDURAL_FEEDBACK_RECENT_TERMINAL_JOBS {
            let mut t_ref = ProceduralFeedbackJobRefV2::from_job(&proc_job);
            t_ref.job_id = format!("procedural_feedback_job:sha256:{i:064x}");
            t_ref.status = ProceduralFeedbackJobStatusV1::Cancelled;
            proc_idx.recent_terminal_jobs.push(t_ref);
        }
        proc_idx
            .validate()
            .expect("valid test procedural scope index");
        platform
            .engine_for_test()
            .put_json_value(
                PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                &proc_job.job_id,
                encode(&proc_job, "test").unwrap(),
            )
            .unwrap();
        platform
            .engine_for_test()
            .put_json_value(
                PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                &proc_idx.scope_index_key,
                encode(&proc_idx, "test").unwrap(),
            )
            .unwrap();

        // 3. V-06: Subject B indexes with broken/missing job refs; if read, withdrawal fails!
        let foreign_sem_id = PostTurnGovernanceIdentityV2::new(
            "space:test",
            "subject:foreign-b",
            "channel:test",
            "chat:other-visual",
            "conversation:test",
            "turn:other-visual",
        )
        .unwrap();
        let mut foreign_sem_idx = PostTurnGovernanceScopeIndexV4::empty(&foreign_sem_id, now_secs);
        let mut dangling_sem_ref = PostTurnGovernanceJobRefV2::from_job(&sem_job);
        dangling_sem_ref.job_id = format!("post_turn_governance_job:sha256:{}", "f".repeat(64));
        dangling_sem_ref
            .job_key
            .clone_from(&dangling_sem_ref.job_id);
        foreign_sem_idx.active_jobs.push(dangling_sem_ref);
        platform
            .engine_for_test()
            .put_json_value(
                POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
                &foreign_sem_idx.scope_index_key,
                encode(&foreign_sem_idx, "test").unwrap(),
            )
            .unwrap();

        let foreign_proc_scope = ProceduralProducerScopeV1 {
            memory_space_id: "space:test".into(),
            mounted_subject_id: "subject:foreign-b".into(),
            channel_id: "channel:test".into(),
            chat_id: "chat:other-visual".into(),
        };
        let mut foreign_proc_idx =
            ProceduralFeedbackScopeIndexV2::empty(&foreign_proc_scope, now_secs).unwrap();
        let mut dangling_proc_ref = ProceduralFeedbackJobRefV2::from_job(&proc_job);
        dangling_proc_ref.job_id = format!("procedural_feedback_job:sha256:{}", "e".repeat(64));
        foreign_proc_idx.active_jobs.push(dangling_proc_ref);
        platform
            .engine_for_test()
            .put_json_value(
                PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                &foreign_proc_idx.scope_index_key,
                encode(&foreign_proc_idx, "test").unwrap(),
            )
            .unwrap();

        // Execute withdrawal with a STALE `scope.chat_id` AND a ROLLED-BACK clock (0)!
        let stale_scope = StoreEventScope::new(
            "agent:test",
            "owner:test",
            "channel:test",
            "chat:stale-unrelated",
        )
        .with_memory_space("space:test")
        .with_subject("subject:test")
        .with_conversation("conversation:test");
        let plan = super::source_withdrawal::plan_transcript_learning_lifecycle(
            &platform,
            &stale_scope,
            &[(record_a2.clone(), record_a2)],
            TranscriptLifecycleTransition::DeleteRaw,
            0,
        )
        .expect("withdrawal must skip foreign subjects, skip 256 terminal jobs, and survive clock rollback");

        // Verify BOTH semantic & procedural active jobs in `chat:other-visual` were cancelled!
        let cancelled_sem: PostTurnGovernanceJob = plan
            .mutations
            .iter()
            .find_map(|m| match m {
                StoreMutation::PutJson {
                    namespace,
                    key,
                    value,
                    ..
                } if namespace == POST_TURN_GOVERNANCE_JOB_NAMESPACE && key == &sem_job.job_id => {
                    Some(decode(value, "test").unwrap())
                }
                _ => None,
            })
            .expect("semantic job in other chat must be cancelled");
        assert_eq!(
            cancelled_sem.status,
            PostTurnGovernanceJobStatusV2::Cancelled
        );
        assert_eq!(cancelled_sem.updated_at, now_secs);

        let cancelled_proc: ProceduralFeedbackJobV2 = plan
            .mutations
            .iter()
            .find_map(|m| match m {
                StoreMutation::PutJson {
                    namespace,
                    key,
                    value,
                    ..
                } if namespace == PROCEDURAL_FEEDBACK_JOB_NAMESPACE && key == &proc_job.job_id => {
                    Some(decode(value, "test").unwrap())
                }
                _ => None,
            })
            .expect("procedural job in other chat must be cancelled");
        assert_eq!(
            cancelled_proc.status,
            ProceduralFeedbackJobStatusV1::Cancelled
        );
        assert_eq!(cancelled_proc.updated_at, now_secs);
    }
}
