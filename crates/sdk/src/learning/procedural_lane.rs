use super::*;

impl MemoryLearningEngine {
    pub(super) fn probe_procedural_lane(runtime: &MemoryRuntime) -> Result<()> {
        runtime.due_procedural_feedback_jobs(1)?;
        Ok(())
    }

    pub(super) fn try_run_procedural_lane(
        &self,
        request: &MemoryLearningCycleRequest,
        now_secs: u64,
        has_semantic_job: bool,
        prefer_procedural: bool,
    ) -> Result<Option<MemoryLearningCycleOutcome>> {
        if has_semantic_job && !prefer_procedural {
            return Ok(None);
        }
        let Some(job) = self
            .runtime
            .due_procedural_feedback_jobs(MAX_LEARNING_CYCLE_JOBS)?
            .into_iter()
            .next()
        else {
            return Ok(None);
        };
        self.run_procedural_cycle(job, request, now_secs).map(Some)
    }

    fn run_procedural_cycle(
        &self,
        job: ProceduralFeedbackJobV2,
        request: &MemoryLearningCycleRequest,
        now_secs: u64,
    ) -> Result<MemoryLearningCycleOutcome> {
        let lease_until = now_secs
            .checked_add(request.lease_duration_secs)
            .ok_or_else(|| Error::config("memory_learning_cycle", "lease deadline overflow"))?;
        let claimed = match self.runtime.claim_due_procedural_feedback_job(
            &job.job_id,
            &request.lease_owner,
            lease_until,
        ) {
            Ok(job) => job,
            Err(Error::Conflict { .. }) => {
                return Ok(MemoryLearningCycleOutcome::Idle {
                    reason: "procedural_claim_lost".to_string(),
                });
            }
            Err(error) => return Err(error),
        };
        let result = if matches!(
            claimed.work,
            bm_core::memory::ProceduralLearningWorkV1::Reconcile { .. }
        ) {
            match self
                .runtime
                .run_claimed_procedural_reconciliation_job(&claimed, &request.lease_owner)
            {
                Ok(page) => {
                    return Ok(MemoryLearningCycleOutcome::ProceduralReconciliation(
                        MemoryProceduralReconciliationRunReport {
                            job: page.job,
                            receipt: page.receipt,
                            completed: page.completed,
                            replayed: page.replayed,
                        },
                    ))
                }
                Err(error) => Err(error),
            }
        } else {
            self.runtime
                .run_claimed_procedural_feedback_job(&claimed, &request.lease_owner)
        };
        match result {
            Ok(ProceduralFeedbackCompletionOutcome::Committed { job, receipt }) => {
                Ok(MemoryLearningCycleOutcome::ProceduralCompleted(
                    MemoryProceduralLearningRunReport {
                        job,
                        receipt,
                        replayed: false,
                    },
                ))
            }
            Ok(ProceduralFeedbackCompletionOutcome::Replayed { job, receipt }) => {
                Ok(MemoryLearningCycleOutcome::ProceduralCompleted(
                    MemoryProceduralLearningRunReport {
                        job,
                        receipt,
                        replayed: true,
                    },
                ))
            }
            Err(error) => {
                let (error_class, repair_required) = classify_procedural_error(&error);
                if repair_required || error_class == ProceduralFeedbackErrorClassV1::AuthorityDenied
                {
                    let failed = self.runtime.terminate_claimed_procedural_feedback_job(
                        &claimed,
                        &request.lease_owner,
                        error_class,
                    )?;
                    return Ok(MemoryLearningCycleOutcome::ProceduralFailed(
                        MemoryProceduralLearningStateReport {
                            job: failed,
                            reason: if repair_required {
                                "procedural_feedback_repair_required"
                            } else {
                                "procedural_feedback_authority_denied"
                            }
                            .to_string(),
                        },
                    ));
                }
                let retrying = self.runtime.retry_claimed_procedural_feedback_job(
                    &claimed,
                    &request.lease_owner,
                    error_class,
                )?;
                if retrying.status == ProceduralFeedbackJobStatusV1::BlockedCapacity {
                    Ok(MemoryLearningCycleOutcome::ProceduralBlocked(
                        MemoryProceduralLearningStateReport {
                            job: retrying,
                            reason: "procedural_reconciliation_capacity_requires_explicit_resume"
                                .into(),
                        },
                    ))
                } else if retrying.status == ProceduralFeedbackJobStatusV1::DeadLetter {
                    Ok(MemoryLearningCycleOutcome::ProceduralFailed(
                        MemoryProceduralLearningStateReport {
                            job: retrying,
                            reason: "procedural_retry_attempts_exhausted".to_string(),
                        },
                    ))
                } else {
                    Ok(MemoryLearningCycleOutcome::ProceduralRetrying(
                        MemoryProceduralLearningStateReport {
                            job: retrying,
                            reason: format!("procedural_{error_class:?}"),
                        },
                    ))
                }
            }
        }
    }
}

fn classify_procedural_error(error: &Error) -> (ProceduralFeedbackErrorClassV1, bool) {
    // Public redaction and durable scheduling consume one classification owner;
    // wrapping or unwrapping a Store error cannot change its recovery semantics.
    let typed = crate::ProceduralLearningSdkError::from_owner_error(
        crate::ProceduralLearningSdkOperation::ApplyFeedback,
        error,
    );
    use crate::ProceduralLearningSdkErrorDisposition as D;
    match typed.disposition {
        D::RepairRequired | D::ContractRejected => {
            (ProceduralFeedbackErrorClassV1::ClosureRejected, true)
        }
        D::AuthorityRejected => (ProceduralFeedbackErrorClassV1::AuthorityDenied, false),
        D::ExpectedStateConflict => (ProceduralFeedbackErrorClassV1::CasConflict, false),
        D::CapacityRejected => (ProceduralFeedbackErrorClassV1::BudgetExceeded, false),
        D::RegistryRejected => (ProceduralFeedbackErrorClassV1::RegistryUnavailable, false),
        D::StoreCommitRejected => (ProceduralFeedbackErrorClassV1::StoreUnavailable, false),
    }
}

#[cfg(test)]
mod procedural_error_tests {
    use super::*;

    #[test]
    fn pfi2_budget_readmission_preserves_retry_but_never_washes_identity_damage() {
        use bm_core::budget::{RuntimeBudgetAuthority, RuntimeStoreMedium, StaticPlatformManifest};
        let profile = match std::env::consts::OS {
            "macos" => crate::ProfileId::DesktopMacosEmbeddedSdk,
            "linux" => crate::ProfileId::DesktopLinuxEmbeddedSdk,
            "windows" => crate::ProfileId::DesktopWindowsEmbeddedSdk,
            other => panic!("no production host profile for {other}"),
        };
        let authority = RuntimeBudgetAuthority::with_default_host_probe(
            profile,
            StaticPlatformManifest::for_profile(profile, RuntimeStoreMedium::VolatileMemory),
            None,
            1,
        )
        .expect("real runtime budget authority");
        let report = authority.current_report(1);
        report
            .validate_for_admission(1)
            .expect("positive fresh admission");
        let expired = report
            .validate_for_admission(u64::MAX)
            .expect_err("natural expiry");
        let expected = (ProceduralFeedbackErrorClassV1::StoreUnavailable, false);
        assert_eq!(classify_procedural_error(&expired), expected);
        let wrapped = Error::storage("synthetic_admission_wrapper", expired);
        assert_eq!(classify_procedural_error(&wrapped), expected);
        let safe = crate::ProceduralLearningSdkError::from_owner_error(
            crate::ProceduralLearningSdkOperation::ProducerControl,
            &wrapped,
        );
        assert_eq!(classify_procedural_error(&safe.into_core_error()), expected);

        let mut tampered = report;
        tampered.store_budget.kv_max_entries =
            tampered.store_budget.kv_max_entries.saturating_add(1);
        let error = tampered
            .validate_for_admission(u64::MAX)
            .expect_err("tamper despite expiry");
        assert_eq!(
            classify_procedural_error(&error),
            (ProceduralFeedbackErrorClassV1::ClosureRejected, true)
        );
        for stage in [
            "runtime_budget_admission",
            "memory_write_transaction_resource_admission",
        ] {
            let error = Error::config(
                stage,
                "same stage is not proof of a valid expired admission",
            );
            assert_eq!(
                classify_procedural_error(&error),
                (ProceduralFeedbackErrorClassV1::ClosureRejected, true)
            );
        }
    }

    #[test]
    fn pfi2_consistent_read_capacity_is_not_transient_storage_failure() {
        let capacity = Error::config(
            "store_consistent_read_budget_exceeded",
            "synthetic private read detail",
        );
        assert_eq!(
            classify_procedural_error(&capacity),
            (ProceduralFeedbackErrorClassV1::BudgetExceeded, false)
        );
        let safe = crate::ProceduralLearningSdkError::from_owner_error(
            crate::ProceduralLearningSdkOperation::ApplyFeedback,
            &capacity,
        );
        assert_eq!(
            safe.disposition,
            crate::ProceduralLearningSdkErrorDisposition::CapacityRejected
        );
        assert!(!safe.to_string().contains("synthetic private read detail"));
    }

    #[test]
    fn pfi2_typed_repair_and_conflict_are_not_transient_store_failures() {
        for (key, disposition, expected) in [
            (
                crate::ProceduralLearningErrorKeyV1::RepairRequired,
                crate::ProceduralLearningSdkErrorDisposition::RepairRequired,
                (ProceduralFeedbackErrorClassV1::ClosureRejected, true),
            ),
            (
                crate::ProceduralLearningErrorKeyV1::EvidenceConflict,
                crate::ProceduralLearningSdkErrorDisposition::ExpectedStateConflict,
                (ProceduralFeedbackErrorClassV1::CasConflict, false),
            ),
        ] {
            let error = Error::Other {
                stage: "post_turn_learning_evidence",
                source: Box::new(crate::ProceduralLearningSdkError {
                    operation: crate::ProceduralLearningSdkOperation::FinalizeTurn,
                    key,
                    disposition,
                }),
            };
            assert_eq!(classify_procedural_error(&error), expected);
        }
    }

    #[test]
    fn pfi2_source_error_redaction_preserves_retry_capacity_and_authority_classes() {
        const PRIVATE_MARKER: &str = "synthetic-private-error-chain-271828";
        let examples = [
            (
                Error::config("recall_immutable_read_session", PRIVATE_MARKER),
                ProceduralFeedbackErrorClassV1::ClosureRejected,
                true,
            ),
            (
                Error::config("store_budget_exceeded", PRIVATE_MARKER),
                ProceduralFeedbackErrorClassV1::BudgetExceeded,
                false,
            ),
            (
                Error::conflict("memory_mutation_cas", PRIVATE_MARKER),
                ProceduralFeedbackErrorClassV1::CasConflict,
                false,
            ),
            (
                Error::conflict("procedural_producer_authority", PRIVATE_MARKER),
                ProceduralFeedbackErrorClassV1::AuthorityDenied,
                false,
            ),
            (
                Error::Io {
                    stage: "synthetic_source_read",
                    source: std::io::Error::other(PRIVATE_MARKER),
                },
                ProceduralFeedbackErrorClassV1::StoreUnavailable,
                false,
            ),
            (
                Error::Io {
                    stage: "synthetic_source_read",
                    source: std::io::Error::new(std::io::ErrorKind::InvalidData, PRIVATE_MARKER),
                },
                ProceduralFeedbackErrorClassV1::ClosureRejected,
                true,
            ),
        ];
        for (original, class, repair) in examples {
            for operation in [
                crate::ProceduralLearningSdkOperation::ProducerControl,
                crate::ProceduralLearningSdkOperation::FinalizeTurn,
                crate::ProceduralLearningSdkOperation::ApplyFeedback,
            ] {
                let safe =
                    crate::ProceduralLearningSdkError::from_owner_error(operation, &original);
                assert_eq!(safe.operation, operation);
                assert!(!format!("{safe}\n{safe:?}").contains(PRIVATE_MARKER));
                assert!(std::error::Error::source(&safe).is_none());
                assert_eq!(
                    classify_procedural_error(&safe.into_core_error()),
                    (class, repair)
                );
            }
        }
        let nested = Error::storage(
            "synthetic_source_read",
            Error::config("store_budget_exceeded", PRIVATE_MARKER),
        );
        let safe = crate::ProceduralLearningSdkError::from_owner_error(
            crate::ProceduralLearningSdkOperation::ApplyFeedback,
            &nested,
        );
        assert_eq!(
            classify_procedural_error(&safe.into_core_error()),
            (ProceduralFeedbackErrorClassV1::BudgetExceeded, false)
        );
    }
}
