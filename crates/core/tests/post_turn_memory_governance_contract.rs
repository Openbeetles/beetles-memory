use bm_core::memory::{
    DeferredGovernanceJobSummary, GovernedWriteDecision, MemoryWriteAuthority,
    PostTurnGovernanceErrorClassV2, PostTurnGovernanceExecutionBindingV1,
    PostTurnGovernanceExecutionBlockReasonV1, PostTurnGovernanceFailureCode,
    PostTurnGovernanceFailureStage, PostTurnGovernanceIdentityV2, PostTurnGovernanceJob,
    PostTurnGovernanceJobRefV2, PostTurnGovernanceJobStatusV2,
    PostTurnGovernancePrivacyAuthorityV1, PostTurnGovernanceReconciliationCursorV1,
    PostTurnGovernanceScopeIndexV4, PostTurnPrivateGardenReport, PrivateGardenAdmissionDecision,
    MAX_POST_TURN_GOVERNANCE_ACTIVE_JOBS,
};

#[test]
fn private_garden_freeform_report_is_not_governed_write_decision() {
    let report = PostTurnPrivateGardenReport {
        attempted: true,
        executed: true,
        authority: MemoryWriteAuthority::LlmPrivateGardenFreeform,
        admission: PrivateGardenAdmissionDecision::Applied,
        writes: 1,
        moves: 0,
        deletes: 0,
        manifest: Vec::new(),
        skipped_reason: None,
    };

    assert_eq!(
        report.authority,
        MemoryWriteAuthority::LlmPrivateGardenFreeform
    );
    assert_eq!(report.admission, PrivateGardenAdmissionDecision::Applied);
    assert_ne!(
        format!("{:?}", report.admission),
        format!("{:?}", GovernedWriteDecision::Accepted)
    );
}

fn governance_job(conversation_id: &str) -> PostTurnGovernanceJob {
    PostTurnGovernanceJob::pending(
        PostTurnGovernanceIdentityV2::new(
            "space:owner-default",
            "agent:governance",
            "llm.gateway",
            "chat-a",
            conversation_id,
            "turn-1",
        )
        .expect("identity"),
        1,
        "sha256:1111111111111111111111111111111111111111111111111111111111111111",
        "sha256:2222222222222222222222222222222222222222222222222222222222222222",
        PostTurnGovernanceExecutionBindingV1::Unbound,
        PostTurnGovernancePrivacyAuthorityV1 {
            policy_schema_version: 1,
            exact_policy_digest:
                "sha256:3333333333333333333333333333333333333333333333333333333333333333"
                    .to_string(),
        },
        vec!["candidate-1".to_string()],
        0,
        5,
        1_800_000_000,
    )
    .expect("pending job")
}

#[test]
fn governance_failure_diagnostic_is_bounded_typed_and_safe_for_summary() {
    let mut job = governance_job("conversation-failure-diagnostic");
    job.last_error_class = Some(PostTurnGovernanceErrorClassV2::ServiceUnavailable);
    assert!(
        job.validate().is_err(),
        "class needs the exact safe diagnostic"
    );
    job.last_failure_stage = Some(PostTurnGovernanceFailureStage::ResponseBodyRead);
    job.last_failure_code = Some(PostTurnGovernanceFailureCode::ResponseBodyReadFailed);
    job.validate().expect("typed safe diagnostic is canonical");
    let summary = DeferredGovernanceJobSummary::from_job(&job);
    assert_eq!(summary.last_failure_stage, job.last_failure_stage);
    assert_eq!(summary.last_failure_code, job.last_failure_code);

    let mut json = serde_json::to_value(&job).expect("serialize safe job");
    json["lastFailureCode"] = serde_json::json!("raw_private_response");
    assert!(
        serde_json::from_value::<PostTurnGovernanceJob>(json).is_err(),
        "unknown string cannot become a durable failure code"
    );
}

#[test]
fn unbound_job_is_durably_blocked_without_inventing_a_binding_revision() {
    let job = governance_job("conversation-unbound");

    assert_eq!(
        job.execution_binding,
        PostTurnGovernanceExecutionBindingV1::Unbound
    );
    assert_eq!(
        job.status,
        PostTurnGovernanceJobStatusV2::BlockedConfiguration
    );
    let block = job
        .execution_block_authority
        .as_ref()
        .expect("unbound job must carry durable block authority");
    assert_eq!(
        block.typed_block_reason,
        PostTurnGovernanceExecutionBlockReasonV1::BindingUnavailable
    );
    assert_eq!(block.binding_id, None);
    assert_eq!(block.binding_revision, None);
    assert_eq!(block.credential_ref_safe_id, None);
    assert_eq!(job.next_attempt_at, None);
    job.validate().expect("unbound blocked job is canonical");
}

#[test]
fn governance_job_identity_includes_conversation_and_contains_no_raw_turn() {
    let first = governance_job("conversation-a");
    let second = governance_job("conversation-b");
    assert_ne!(first.job_id, second.job_id);
    assert_eq!(
        first.scope_index_key, second.scope_index_key,
        "one mounted Entry runtime needs one deterministic due index across conversations"
    );
    assert!(first.job_id.starts_with("ptgj2:"));
    assert_eq!(first.job_id.len(), 62);

    let encoded = serde_json::to_string(&first).expect("job json");
    assert!(!encoded.contains("叫我青川"));
    assert!(!encoded.contains("inputMessages"));
    assert!(!encoded.contains("assistantMessage"));
    assert!(!encoded.contains("turn\":"));
}

#[test]
fn governance_job_validator_rejects_lease_and_terminal_state_drift() {
    let mut leased_without_authority = governance_job("conversation-a");
    leased_without_authority.status = PostTurnGovernanceJobStatusV2::Leased;
    leased_without_authority.lease_owner = Some("worker-a".to_string());
    leased_without_authority.lease_until = Some(1_800_000_030);
    assert!(leased_without_authority.validate().is_err());

    let mut success_without_receipt = governance_job("conversation-a");
    success_without_receipt.status = PostTurnGovernanceJobStatusV2::Succeeded;
    success_without_receipt.next_attempt_at = None;
    success_without_receipt.terminal_at = Some(1_800_000_010);
    assert!(success_without_receipt.validate().is_err());
}

#[test]
fn governance_scope_index_is_exact_bounded_and_active_only() {
    let job = governance_job("conversation-a");
    let mut index = PostTurnGovernanceScopeIndexV4::empty(&job.identity, 1_800_000_000);
    index
        .active_jobs
        .push(PostTurnGovernanceJobRefV2::from_job(&job));
    assert!(index.validate().is_ok());
    index
        .set_reconciliation_cursor(PostTurnGovernanceReconciliationCursorV1 {
            conversation_id: "conversation-a".to_string(),
            sequence: 1,
            turn_id: "turn-a".to_string(),
        })
        .expect("conversation a cursor");
    index
        .set_reconciliation_cursor(PostTurnGovernanceReconciliationCursorV1 {
            conversation_id: "conversation-b".to_string(),
            sequence: 1,
            turn_id: "turn-b".to_string(),
        })
        .expect("conversation b cursor");
    assert_eq!(index.reconciliation_cursors.len(), 2);

    index
        .active_jobs
        .push(PostTurnGovernanceJobRefV2::from_job(&job));
    assert!(index.validate().is_err());

    index.active_jobs.clear();
    for sequence in 0..=MAX_POST_TURN_GOVERNANCE_ACTIVE_JOBS {
        let mut reference = PostTurnGovernanceJobRefV2::from_job(&job);
        reference.job_id = format!("ptgj2:{sequence:056x}");
        reference.job_key.clone_from(&reference.job_id);
        index.active_jobs.push(reference);
    }
    assert!(index.validate().is_err());
}

fn attempt_authority(
    binding_id: &str,
    model_id: &str,
) -> bm_core::memory::PostTurnGovernanceAttemptAuthorityV3 {
    bm_core::memory::PostTurnGovernanceAttemptAuthorityV3 {
        binding_id: binding_id.to_string(),
        binding_revision: 1,
        model_id: model_id.to_string(),
        privacy_authority: PostTurnGovernancePrivacyAuthorityV1 {
            policy_schema_version: 1,
            exact_policy_digest:
                "sha256:3333333333333333333333333333333333333333333333333333333333333333"
                    .to_string(),
        },
        transcript_lifecycle_revision: 1,
        disclosure_authority_digest:
            "sha256:4444444444444444444444444444444444444444444444444444444444444444".to_string(),
    }
}

#[test]
fn v01_governance_job_transitions_clamp_clock_rollback_and_preserve_validate() {
    use bm_core::memory::{
        PostTurnGovernanceDecisionDispositionV1, PostTurnGovernanceDecisionSummaryV1,
        PostTurnGovernanceExecutionBlockAuthorityV1, PostTurnGovernanceMethodApplicationV1,
        PostTurnGovernanceReceiptV4,
    };

    let created = 1_800_000_000_u64;
    let rolled_back = created - 500;
    let auth = attempt_authority("binding-a", "model-a");

    // 1. Unbound -> claim under rolled-back clock -> renew -> retry -> claim -> complete
    let mut job = governance_job("conv-v01-a");
    job.apply_claim("worker-a", rolled_back + 60, auth.clone(), rolled_back)
        .expect("claim under clock rollback");
    assert_eq!(job.updated_at, created);
    assert_eq!(job.next_attempt_at, None);
    job.validate().unwrap();

    // Renew with non-extending deadline preserves stage "post_turn_governance_renew".
    let err = job
        .apply_renew_lease("worker-a", 1, rolled_back + 60, rolled_back)
        .expect_err("non-extending renew must fail");
    assert_eq!(err.stage(), "post_turn_governance_renew");
    job.apply_renew_lease("worker-a", 1, rolled_back + 120, rolled_back)
        .expect("renew under clock rollback");
    assert_eq!(job.updated_at, created);

    // Retry under zero clock still clamps updated_at to created and uses exponential backoff (5s).
    let exhausted = job
        .apply_retry(
            "worker-a",
            1,
            PostTurnGovernanceErrorClassV2::ServiceUnavailable,
            PostTurnGovernanceFailureStage::ResponseBodyRead,
            PostTurnGovernanceFailureCode::ResponseBodyReadFailed,
            0,
        )
        .expect("retry under zero clock");
    assert!(!exhausted);
    assert_eq!(job.updated_at, created);
    assert_eq!(job.next_attempt_at, Some(5));
    assert_eq!(job.blocking_reason.as_deref(), Some("retry_backoff"));

    // Re-claim at t=10 (still < created), then complete under rolled-back clock -> clears stale errors.
    job.apply_claim("worker-a", 100, auth.clone(), 10)
        .expect("second claim");
    let receipt = PostTurnGovernanceReceiptV4::new(
        &job.job_id,
        "tx-v01-complete",
        "sha256:5555555555555555555555555555555555555555555555555555555555555555",
        "sha256:6666666666666666666666666666666666666666666666666666666666666666",
        10,
        PostTurnGovernanceDecisionSummaryV1 {
            accepted_count: 0,
            rejected_count: 0,
            deferred_count: 0,
            disposition: PostTurnGovernanceDecisionDispositionV1::NoCandidates,
            plane_count: 0,
            plane_digest: "sha256:7777777777777777777777777777777777777777777777777777777777777777"
                .to_string(),
        },
        PostTurnGovernanceMethodApplicationV1::None,
    )
    .expect("receipt");
    job.apply_complete("worker-a", 2, receipt, 10)
        .expect("complete under clock rollback");
    assert_eq!(job.status, PostTurnGovernanceJobStatusV2::Succeeded);
    assert_eq!(job.updated_at, created);
    assert_eq!(job.terminal_at, Some(created));
    assert_eq!(job.next_attempt_at, None);
    assert_eq!(job.last_error_class, None);
    assert_eq!(job.blocking_reason, None);
    job.validate().unwrap();

    // 2. Block (idempotent ignoring blocked_at) -> credential resume -> permission block -> permission resume -> dead_letter
    let mut job2 = governance_job("conv-v01-b");
    let cred_id = "sha256:8888888888888888888888888888888888888888888888888888888888888888";
    let cred_block_1 = PostTurnGovernanceExecutionBlockAuthorityV1 {
        binding_id: Some("binding-a".to_string()),
        binding_revision: Some(1),
        credential_ref_safe_id: Some(cred_id.to_string()),
        typed_block_reason: PostTurnGovernanceExecutionBlockReasonV1::CredentialMissing,
        credential_generation: Some(1),
        provider_permission_generation: None,
        blocked_at: 100,
    };
    let cred_block_2 = PostTurnGovernanceExecutionBlockAuthorityV1 {
        blocked_at: 200,
        ..cred_block_1.clone()
    };
    assert!(job2
        .apply_block(
            PostTurnGovernanceJobStatusV2::BlockedConfiguration,
            cred_block_1.typed_block_reason.as_str(),
            Some(cred_block_1),
            0,
        )
        .expect("first block"));
    assert_eq!(job2.updated_at, created);
    assert!(!job2
        .apply_block(
            PostTurnGovernanceJobStatusV2::BlockedConfiguration,
            cred_block_2.typed_block_reason.as_str(),
            Some(cred_block_2),
            0,
        )
        .expect("idempotent block ignoring blocked_at"));
    job2.apply_resume_for_credential(cred_id, 2, 0)
        .expect("credential resume under zero clock");
    assert_eq!(job2.status, PostTurnGovernanceJobStatusV2::Pending);
    assert_eq!(job2.updated_at, created);

    let perm_block = PostTurnGovernanceExecutionBlockAuthorityV1 {
        binding_id: Some("binding-a".to_string()),
        binding_revision: Some(1),
        credential_ref_safe_id: None,
        typed_block_reason: PostTurnGovernanceExecutionBlockReasonV1::ProviderPermissionDenied,
        credential_generation: None,
        provider_permission_generation: Some(2),
        blocked_at: 100,
    };
    assert!(job2
        .apply_block(
            PostTurnGovernanceJobStatusV2::BlockedPolicy,
            perm_block.typed_block_reason.as_str(),
            Some(perm_block),
            0,
        )
        .expect("policy block"));
    assert!(job2
        .apply_resume_for_provider_permission("binding-a", 1, 2, 0)
        .is_err());
    job2.apply_resume_for_provider_permission("binding-a", 1, 3, 0)
        .expect("permission resume");
    assert_eq!(job2.last_provider_permission_recovery_generation, Some(3));
    assert_eq!(job2.updated_at, created);

    job2.apply_claim("worker-b", 50, auth, 10)
        .expect("claim before dead_letter");
    job2.apply_dead_letter(
        "worker-b",
        1,
        PostTurnGovernanceErrorClassV2::SchemaViolation,
        PostTurnGovernanceFailureStage::ModelResponseDecode,
        PostTurnGovernanceFailureCode::InputContractRejected,
        "malformed",
        0,
    )
    .expect("dead_letter under zero clock");
    assert_eq!(job2.status, PostTurnGovernanceJobStatusV2::DeadLetter);
    assert_eq!(job2.updated_at, created);
    assert_eq!(job2.terminal_at, Some(created));
    job2.validate().unwrap();
}

#[test]
fn v02_governance_job_attempt_authority_pinning_matches_transition_contract() {
    let auth_a = attempt_authority("binding-a", "model-a");
    let auth_b = attempt_authority("binding-a", "model-b");

    // Retry retains attempt_authority and rejects swapping to auth_b on next claim.
    let mut job = governance_job("conv-v02-retry");
    job.apply_claim("w1", 1_800_000_060, auth_a.clone(), 1_800_000_000)
        .unwrap();
    job.apply_retry(
        "w1",
        1,
        PostTurnGovernanceErrorClassV2::ServiceUnavailable,
        PostTurnGovernanceFailureStage::ResponseBodyRead,
        PostTurnGovernanceFailureCode::ResponseBodyReadFailed,
        1_800_000_010,
    )
    .unwrap();
    assert_eq!(job.attempt_authority.as_ref(), Some(&auth_a));
    assert!(job
        .apply_claim("w2", 1_800_000_090, auth_b.clone(), 1_800_000_020)
        .is_err());

    // Yield and shutdown_release clear attempt_authority and refund attempt_count.
    let mut yield_job = governance_job("conv-v02-yield");
    yield_job
        .apply_claim("w1", 1_800_000_060, auth_a.clone(), 1_800_000_000)
        .unwrap();
    yield_job
        .apply_yield("w1", 1, 15, 1_800_000_005)
        .expect("yield");
    assert_eq!(yield_job.attempt_authority, None);
    assert_eq!(yield_job.attempt_count, 0);

    let mut shutdown_job = governance_job("conv-v02-shutdown");
    shutdown_job
        .apply_claim("w1", 1_800_000_060, auth_a.clone(), 1_800_000_000)
        .unwrap();
    assert!(shutdown_job
        .apply_shutdown_release("w1", 1, 1_800_000_005)
        .expect("shutdown release"));
    assert_eq!(shutdown_job.attempt_authority, None);
    assert_eq!(shutdown_job.attempt_count, 0);

    // block_claimed, dead_letter, and complete all preserve attempt_authority.
    use bm_core::memory::{
        PostTurnGovernanceDecisionDispositionV1, PostTurnGovernanceDecisionSummaryV1,
        PostTurnGovernanceExecutionBlockAuthorityV1, PostTurnGovernanceExecutionBlockReasonV1,
        PostTurnGovernanceMethodApplicationV1, PostTurnGovernanceReceiptV4,
    };
    let mut blocked_job = governance_job("conv-v02-block-claimed");
    blocked_job
        .apply_claim("w1", 1_800_000_060, auth_a.clone(), 1_800_000_000)
        .unwrap();
    let block_auth = PostTurnGovernanceExecutionBlockAuthorityV1 {
        binding_id: Some("binding-a".into()),
        binding_revision: Some(1),
        credential_ref_safe_id: Some(format!("sha256:{}", "9".repeat(64))),
        typed_block_reason: PostTurnGovernanceExecutionBlockReasonV1::CredentialMissing,
        credential_generation: Some(1),
        provider_permission_generation: None,
        blocked_at: 1_800_000_010,
    };
    blocked_job
        .apply_block_claimed(
            "w1",
            1,
            PostTurnGovernanceJobStatusV2::BlockedConfiguration,
            block_auth.typed_block_reason.as_str(),
            Some(block_auth.clone()),
            1_800_000_010,
        )
        .unwrap();
    assert_eq!(blocked_job.attempt_authority.as_ref(), Some(&auth_a));
    // apply_block validates execution_block_authority even on idempotent repeat.
    let mut invalid_block_auth = block_auth;
    invalid_block_auth.blocked_at = 0;
    assert!(blocked_job
        .apply_block(
            PostTurnGovernanceJobStatusV2::BlockedConfiguration,
            invalid_block_auth.typed_block_reason.as_str(),
            Some(invalid_block_auth),
            1_800_000_015,
        )
        .is_err());

    let mut dead_job = governance_job("conv-v02-dead");
    dead_job
        .apply_claim("w1", 1_800_000_060, auth_a.clone(), 1_800_000_000)
        .unwrap();
    dead_job
        .apply_dead_letter(
            "w1",
            1,
            PostTurnGovernanceErrorClassV2::SchemaViolation,
            PostTurnGovernanceFailureStage::ModelResponseDecode,
            PostTurnGovernanceFailureCode::InputContractRejected,
            "invalid_schema",
            1_800_000_010,
        )
        .unwrap();
    assert_eq!(dead_job.attempt_authority.as_ref(), Some(&auth_a));

    let mut done_job = governance_job("conv-v02-complete");
    done_job
        .apply_claim("w1", 1_800_000_060, auth_a.clone(), 1_800_000_000)
        .unwrap();
    let receipt = PostTurnGovernanceReceiptV4::new(
        &done_job.job_id,
        "tx-v02",
        "sha256:5555555555555555555555555555555555555555555555555555555555555555",
        "sha256:6666666666666666666666666666666666666666666666666666666666666666",
        1_800_000_010,
        PostTurnGovernanceDecisionSummaryV1 {
            accepted_count: 0,
            rejected_count: 0,
            deferred_count: 0,
            disposition: PostTurnGovernanceDecisionDispositionV1::NoCandidates,
            plane_count: 0,
            plane_digest: "sha256:7777777777777777777777777777777777777777777777777777777777777777"
                .to_string(),
        },
        PostTurnGovernanceMethodApplicationV1::None,
    )
    .expect("receipt");
    done_job
        .apply_complete("w1", 1, receipt, 1_800_000_010)
        .unwrap();
    assert_eq!(done_job.attempt_authority.as_ref(), Some(&auth_a));

    // Cancel clears attempt_authority.
    let mut cancel_job = governance_job("conv-v02-cancel");
    cancel_job
        .apply_claim("w1", 1_800_000_060, auth_a, 1_800_000_000)
        .unwrap();
    assert!(cancel_job
        .apply_cancel("source_withdrawn", 0)
        .expect("cancel under zero clock"));
    assert_eq!(cancel_job.attempt_authority, None);
    assert_eq!(cancel_job.terminal_at, Some(1_800_000_000));
}
