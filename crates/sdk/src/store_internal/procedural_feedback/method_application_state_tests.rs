use super::*;
use bm_core::memory::ProceduralFeedbackIdentityV1;
fn method_fixture(
    status: bm_core::skills::AgentToolExperienceStatus,
) -> (
    ProceduralFeedbackJobV2,
    AgentToolExperienceRevisionMaterialV4,
) {
    use bm_core::skills::{
        AgentToolExperienceBodyV1 as Body, AgentToolExperienceOwningScopeV1 as Scope,
        AgentToolMethodSourceRefV2 as Source,
    };
    let job = ProceduralFeedbackJobV2::pending(
        ProceduralFeedbackIdentityV1::new(
            "space:test",
            "subject:test",
            "channel:test",
            "chat:test",
            "conversation:test",
            "turn:test",
        )
        .unwrap(),
        1,
        format!("sha256:{}", "a".repeat(64)),
        format!("sha256:{}", "b".repeat(64)),
        1,
        3,
        100,
    )
    .unwrap();
    let mut body = Body::Method {
        task_signature: "verify-checksum".into(),
        procedure: "1. Calculate the checksum of the file and compare it with the authenticated expected checksum.\n2. Verify equality before accepting the file; reject the file and report failure when they differ.".into(),
        constraints: Vec::new(), sources: Vec::new(), usage_contributions: Vec::new(),
    };
    let digest = body.method_content_digest().unwrap().unwrap();
    if let Body::Method { sources, .. } = &mut body {
        sources.push(Source::ProducerDeclaration {
            source_job_id: job.job_id.clone(),
            method_id: "checksum-method".into(),
            method_digest: digest,
            execution_refs: Vec::new(),
        });
    }
    let material = AgentToolExperienceRevisionMaterialV4::build(
        "space:test",
        Scope::Subject {
            mounted_subject_id: "subject:test".into(),
        },
        "registry:test",
        bm_core::skills::AgentToolRegistryScope::Global,
        "tool:test",
        "schema:test",
        1,
        body,
        status,
        bm_core::memory::MemoryPrivacyClass::SharedWithSubject,
        100,
        101,
        None,
    )
    .unwrap();
    assert!(material.validate_contract().accepted);
    (job, material)
}

#[test]
fn method_application_rejects_active_without_task_evidence() {
    let (job, material) = method_fixture(bm_core::skills::AgentToolExperienceStatus::Active);
    let ledger = ProceduralFeedbackApplicationLedgerV3::build(
        &job,
        vec![ProceduralAppliedOwnerBindingV1::AgentToolExperience {
            owner_revision: material.owner_revision_ref(),
            content_digest: material.content_digest.clone(),
        }],
        vec![],
        vec![],
        vec![],
        1,
        None,
        101,
    )
    .unwrap();
    let mutations = vec![put_json(
        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
        &material.physical_key,
        bm_core::compact_runtime::json::to_value(&material).unwrap(),
    )];
    assert!(validate_new_applied_post_images(&ledger, &mutations).is_err(),
        "a matching ledger digest must not authorize Active without adoption and independent task witnesses");
}

#[test]
fn ordinary_method_feedback_cannot_drop_retained_task_references() {
    use bm_core::skills::{AgentToolExperienceBodyV1 as Body, AgentToolExperienceStatus as Status};
    let (job, original) = method_fixture(Status::Candidate);
    let reference = bm_core::memory::MethodTaskContributionRefV1 {
        contribution_id: format!("sha256:{}", "1".repeat(64)),
        content_digest: format!("sha256:{}", "2".repeat(64)),
        source_job_id: "previous-task-job".into(),
        method: bm_core::memory::MethodContentRefV1 {
            memory_space_id: original.memory_space_id.clone(),
            mounted_subject_id: original.owning_scope.mounted_subject_id().into(),
            registry_ref: bm_core::skills::AgentToolRegistryRef::new(
                &original.registry_id,
                "registry-fingerprint",
            ),
            tool_id: original.tool_id.clone(),
            schema_fingerprint: original.schema_fingerprint.clone(),
            owner_revision: original.owner_revision_ref(),
            content_digest: original.content_digest.clone(),
        },
        method_content_digest: original.body.method_content_digest().unwrap().unwrap(),
    };
    let mut prior_body = original.body.clone();
    if let Body::Method {
        usage_contributions,
        ..
    } = &mut prior_body
    {
        usage_contributions.push(reference);
    }
    let build = |revision, body, status, predecessor| {
        AgentToolExperienceRevisionMaterialV4::build(
            &original.memory_space_id,
            original.owning_scope.clone(),
            &original.registry_id,
            original.registry_scope.clone(),
            &original.tool_id,
            &original.schema_fingerprint,
            revision,
            body,
            status,
            original.privacy_class,
            100,
            101,
            Some(predecessor),
        )
        .unwrap()
    };
    let previous = build(
        2,
        prior_body,
        Status::Stale,
        AgentToolExperienceRetainedRevisionDigestV3::from_material(&original).unwrap(),
    );
    let forged = build(
        3,
        original.body.clone(),
        Status::Active,
        AgentToolExperienceRetainedRevisionDigestV3::from_material(&previous).unwrap(),
    );
    let ledger = ProceduralFeedbackApplicationLedgerV3::build(
        &job,
        vec![ProceduralAppliedOwnerBindingV1::AgentToolExperience {
            owner_revision: forged.owner_revision_ref(),
            content_digest: forged.content_digest.clone(),
        }],
        vec![],
        vec![],
        vec![],
        1,
        None,
        101,
    )
    .unwrap();
    let result = validate_method_application_state(&forged, &ledger, &job, |namespace, key| {
        assert_eq!(namespace, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE);
        assert_eq!(
            key, previous.physical_key,
            "dropping retained evidence must fail before unrelated source reads"
        );
        Ok(bm_core::compact_runtime::json::to_value(&previous).unwrap())
    });
    assert!(result.is_err());
}

#[test]
fn conservative_withdrawn_read_proof_cannot_authorize_task_evidence_erasure() {
    use bm_core::memory::*;
    let (feedback, material) =
        method_fixture(bm_core::skills::AgentToolExperienceStatus::Candidate);
    let scope = ProceduralSubjectScopeV1 {
        memory_space_id: material.memory_space_id.clone(),
        mounted_subject_id: material.owning_scope.mounted_subject_id().into(),
    };
    let root = ProceduralSubjectValidityRootV1::initialize(
        scope.clone(),
        ProceduralProducerScopeV1 {
            memory_space_id: scope.memory_space_id.clone(),
            mounted_subject_id: scope.mounted_subject_id.clone(),
            channel_id: "channel:test".into(),
            chat_id: "chat:test".into(),
        },
        MAX_PROCEDURAL_SUBJECT_SCOPES,
    )
    .unwrap();
    let owner =
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, "unrelated-source:test");
    let work = ProceduralReconciliationWorkV1 {
        scope,
        target_epoch: 2,
        trigger: ProceduralReconciliationTriggerV1::SourceChange {
            transaction_id: "unrelated-source-delete".into(),
            operation: None,
            changes: vec![ProceduralSourceTransitionV1 {
                owner_ref: owner.clone(),
                before: ProceduralSourcePostImageV1::Present {
                    revision: GovernedOwnerRevisionRef::try_new(owner, 1).unwrap(),
                    content_digest: format!("sha256:{}", "a".repeat(64)),
                },
                after: ProceduralSourcePostImageV1::Deleted,
            }],
        },
    };
    let root = root.begin(&work, MAX_PROCEDURAL_SUBJECT_SCOPES).unwrap();
    let claimed = ProceduralFeedbackJobV2::pending_work(
        ProceduralLearningWorkV1::Reconcile {
            source: work.clone(),
        },
        5,
        100,
    )
    .unwrap()
    .claim("worker", 200, 101)
    .unwrap();
    let mut checkpoint = ProceduralReconciliationCheckpointV1::begin(
        &work,
        &root,
        ProceduralReconciliationManifestPinsV1 {
            agent_tool: ProceduralReconciliationManifestPinV1::Absent,
            runtime_skill: ProceduralReconciliationManifestPinV1::Absent,
        },
        101,
    )
    .unwrap();
    checkpoint.page_number = 1;
    checkpoint.cursor = ProceduralReconciliationCursorV1::Complete;
    checkpoint.updated_at = 102;
    checkpoint
        .verified_owners
        .push(ProceduralReconciliationOwnerProofV1 {
            withdrawn_task_refs: Vec::new(),
            binding: ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                owner_revision: material.owner_revision_ref(),
                content_digest: material.content_digest.clone(),
            },
            // Refusing to display a method is conservative. It proves nothing
            // about the validity of any positive or negative task witness.
            disposition: ProceduralReconciliationReadDispositionV1::Withdrawn,
        });
    checkpoint.content_digest = checkpoint.canonical_digest().unwrap();
    let page =
        ProceduralReconciliationPageAuthorityV1::for_claim(&claimed, "subject:test").unwrap();
    let mut completed = claimed
        .continue_reconciliation(checkpoint.clone(), page, "worker", claimed.lease_epoch, 102)
        .unwrap();
    let operation = MemoryMutationOperationIdentity::new(
        "completed-withdrawal",
        "space:test",
        "subject:test",
        "subject:test",
        MemoryMutationOperationKind::ProceduralLearning,
    )
    .unwrap();
    let intent = format!("sha256:{}", "b".repeat(64));
    let transaction_id = format!("sha256:{}", "c".repeat(64));
    let receipt = ProceduralReconciliationReceiptV1 {
        schema_version: 1,
        work: work.reference().unwrap(),
        operation_id: "completed-withdrawal".into(),
        transaction_id: transaction_id.clone(),
        mutation_receipt_key: operation.storage_key(),
        plan_digest: intent.clone(),
        post_image_digest: digest_serialized(
            "procedural_reconciliation_post_image_v1",
            &(&checkpoint.content_digest, &checkpoint.current_manifests),
            "test",
        )
        .unwrap(),
        checkpoint_digest: checkpoint.content_digest.clone(),
        completed_at: 103,
    };
    completed.status = ProceduralFeedbackJobStatusV1::Succeeded;
    completed.state_revision += 1;
    completed.next_attempt_at = None;
    completed.updated_at = 103;
    completed.terminal_at = Some(103);
    completed.receipt = Some(ProceduralLearningReceiptV1::Reconcile {
        receipt: receipt.clone(),
    });
    completed.validate().unwrap();
    let mutation = MemoryMutationReceipt::new(
        operation.clone(),
        intent.clone(),
        format!("sha256:{}", "d".repeat(64)),
        transaction_id.clone(),
        MemoryMutationEffect::Changed,
        2,
        103,
    )
    .unwrap();
    let audit = MemoryMutationAuditRecord::new(
        operation.clone(),
        intent,
        mutation.effect_plan_digest.clone(),
        transaction_id,
        MemoryMutationEffect::Changed,
        2,
        "subject:test",
        103,
    )
    .unwrap();
    validate_reconciliation_completion(&completed, &mutation, &audit).unwrap();
    let root = root
        .complete(
            &work,
            receipt.canonical_digest().unwrap(),
            MAX_PROCEDURAL_SUBJECT_SCOPES,
        )
        .unwrap();
    let application = ProceduralFeedbackApplicationLedgerV3::build(
        &feedback,
        vec![],
        vec![],
        vec![],
        vec![],
        2,
        Some(completed.job_id.clone()),
        104,
    )
    .unwrap();
    let docs = BTreeMap::from([
        (
            (
                PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.to_owned(),
                root.physical_key.clone(),
            ),
            bm_core::compact_runtime::json::to_value(root).unwrap(),
        ),
        (
            (
                PROCEDURAL_FEEDBACK_JOB_NAMESPACE.to_owned(),
                completed.job_id.clone(),
            ),
            bm_core::compact_runtime::json::to_value(&completed).unwrap(),
        ),
        (
            (
                MEMORY_MUTATION_RECEIPT_NAMESPACE.to_owned(),
                operation.storage_key(),
            ),
            bm_core::compact_runtime::json::to_value(mutation).unwrap(),
        ),
        (
            (
                MEMORY_MUTATION_AUDIT_NAMESPACE.to_owned(),
                operation.storage_key(),
            ),
            bm_core::compact_runtime::json::to_value(audit).unwrap(),
        ),
    ]);
    let result =
        method_predecessor_withdrawn_task_refs(&material, &application, &mut |namespace, key| {
            docs.get(&(namespace.into(), key.into()))
                .cloned()
                .ok_or_else(|| Error::config("test", "missing exact proof"))
        });
    assert!(
        result.unwrap().is_empty(),
        "an exact completed conservative read withdrawal cannot authorize erasing task evidence"
    );
    let mut without_audit = docs.clone();
    without_audit.remove(&(
        MEMORY_MUTATION_AUDIT_NAMESPACE.to_owned(),
        operation.storage_key(),
    ));
    assert!(
        method_predecessor_withdrawn_task_refs(&material, &application, &mut |namespace, key| {
            without_audit
                .get(&(namespace.into(), key.into()))
                .cloned()
                .ok_or_else(|| Error::config("test", "missing authoritative audit"))
        })
        .is_err(),
        "a receipt without its authoritative audit cannot grant historical task withdrawal"
    );
    let wrong_epoch = ProceduralFeedbackApplicationLedgerV3::build(
        &feedback,
        vec![],
        vec![],
        vec![],
        vec![],
        3,
        Some(completed.job_id.clone()),
        104,
    )
    .unwrap();
    assert!(
        method_predecessor_withdrawn_task_refs(&material, &wrong_epoch, &mut |namespace, key| {
            docs.get(&(namespace.into(), key.into()))
                .cloned()
                .ok_or_else(|| Error::config("test", "missing exact epoch"))
        })
        .is_err(),
        "a later application cannot borrow an earlier epoch's withdrawal"
    );
    let before_completion = ProceduralFeedbackApplicationLedgerV3::build(
        &feedback,
        vec![],
        vec![],
        vec![],
        vec![],
        2,
        Some(completed.job_id.clone()),
        102,
    )
    .unwrap();
    assert!(
        method_predecessor_withdrawn_task_refs(
            &material,
            &before_completion,
            &mut |namespace, key| {
                docs.get(&(namespace.into(), key.into()))
                    .cloned()
                    .ok_or_else(|| Error::config("test", "missing exact proof"))
            }
        )
        .is_err(),
        "a task application cannot consume a future withdrawal completion"
    );
}

#[test]
fn reconciliation_receipt_cannot_publish_active_method_without_task_proof() {
    use bm_core::memory::*;
    let (_, material) = method_fixture(bm_core::skills::AgentToolExperienceStatus::Active);
    let scope = ProceduralSubjectScopeV1 {
        memory_space_id: material.memory_space_id.clone(),
        mounted_subject_id: material.owning_scope.mounted_subject_id().into(),
    };
    let root = ProceduralSubjectValidityRootV1::initialize(
        scope.clone(),
        ProceduralProducerScopeV1 {
            memory_space_id: scope.memory_space_id.clone(),
            mounted_subject_id: scope.mounted_subject_id.clone(),
            channel_id: "channel:test".into(),
            chat_id: "chat:test".into(),
        },
        MAX_PROCEDURAL_SUBJECT_SCOPES,
    )
    .unwrap();
    let owner = GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, "source:test");
    let work = ProceduralReconciliationWorkV1 {
        scope,
        target_epoch: 2,
        trigger: ProceduralReconciliationTriggerV1::SourceChange {
            transaction_id: "source-delete".into(),
            operation: None,
            changes: vec![ProceduralSourceTransitionV1 {
                owner_ref: owner.clone(),
                before: ProceduralSourcePostImageV1::Present {
                    revision: GovernedOwnerRevisionRef::try_new(owner, 1).unwrap(),
                    content_digest: format!("sha256:{}", "a".repeat(64)),
                },
                after: ProceduralSourcePostImageV1::Deleted,
            }],
        },
    };
    let root = root.begin(&work, MAX_PROCEDURAL_SUBJECT_SCOPES).unwrap();
    let claimed = ProceduralFeedbackJobV2::pending_work(
        ProceduralLearningWorkV1::Reconcile {
            source: work.clone(),
        },
        5,
        100,
    )
    .unwrap()
    .claim("worker", 200, 101)
    .unwrap();
    let mut checkpoint = ProceduralReconciliationCheckpointV1::begin(
        &work,
        &root,
        ProceduralReconciliationManifestPinsV1 {
            agent_tool: ProceduralReconciliationManifestPinV1::Absent,
            runtime_skill: ProceduralReconciliationManifestPinV1::Absent,
        },
        101,
    )
    .unwrap();
    checkpoint.page_number = 1;
    checkpoint.cursor = ProceduralReconciliationCursorV1::RuntimeSkill { after: None };
    checkpoint.updated_at = 102;
    checkpoint
        .verified_owners
        .push(ProceduralReconciliationOwnerProofV1 {
            withdrawn_task_refs: Vec::new(),
            binding: ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                owner_revision: material.owner_revision_ref(),
                content_digest: material.content_digest.clone(),
            },
            disposition: ProceduralReconciliationReadDispositionV1::Visible,
        });
    checkpoint.content_digest = checkpoint.canonical_digest().unwrap();
    let authority =
        ProceduralReconciliationPageAuthorityV1::for_claim(&claimed, "subject:test").unwrap();
    let intent = authority.intent_digest(&checkpoint).unwrap();
    let continued = claimed
        .continue_reconciliation(
            checkpoint,
            authority.clone(),
            "worker",
            claimed.lease_epoch,
            102,
        )
        .unwrap();
    let receipt = MemoryMutationReceipt::new(
        authority.operation.clone(),
        intent.clone(),
        format!("sha256:{}", "b".repeat(64)),
        format!("sha256:{}", "c".repeat(64)),
        MemoryMutationEffect::Changed,
        2,
        102,
    )
    .unwrap();
    let audit = MemoryMutationAuditRecord::new(
        authority.operation.clone(),
        intent,
        receipt.effect_plan_digest.clone(),
        format!("sha256:{}", "c".repeat(64)),
        MemoryMutationEffect::Changed,
        2,
        "subject:test",
        102,
    )
    .unwrap();
    validate_reconciliation_checkpoint_commitment(&continued, &receipt).unwrap();
    let mut state = BackendTransactionState::default();
    state.json.insert(
        (
            MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
            authority.operation.storage_key(),
        ),
        bm_core::compact_runtime::json::to_value(receipt).unwrap(),
    );
    state.json.insert(
        (
            MEMORY_MUTATION_AUDIT_NAMESPACE.into(),
            authority.operation.storage_key(),
        ),
        bm_core::compact_runtime::json::to_value(audit).unwrap(),
    );
    state.json.insert(
        (
            PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.into(),
            root.physical_key.clone(),
        ),
        bm_core::compact_runtime::json::to_value(root).unwrap(),
    );
    state.json.insert(
        (
            AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.into(),
            material.physical_key.clone(),
        ),
        bm_core::compact_runtime::json::to_value(material).unwrap(),
    );
    assert!(
        validate_reconciliation_checkpoint_in_state(&continued, &state).is_err(),
        "a valid page receipt cannot replace actual evidence for an Active method"
    );
}
