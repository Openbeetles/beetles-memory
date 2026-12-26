//! Internal P7/P8 evaluation certification contracts for Beetle Memory.

mod bench;
mod bounded_process;
#[path = "../build_support.rs"]
mod build_support;
mod p7_process;
mod p7_secure_fs;
/// P8 quality schemas are intentionally not a caller-constructible API.
///
/// ```compile_fail
/// use bm_eval_certification::p8_quality::P8QualityExperimentPlanV1;
/// ```
/// ```compile_fail
/// use bm_eval_certification::P8SemanticQuestionDetailInputV1;
/// ```
/// ```compile_fail
/// use bm_eval_certification::P8SemanticProducerIdentityV1;
/// ```
/// ```compile_fail
/// use bm_eval_certification::P8SemanticRunPlanV1;
/// ```
/// ```compile_fail
/// use bm_eval_certification::P8ReaderReceiptV1;
/// ```
/// ```compile_fail
/// use bm_eval_certification::P8JudgeReceiptV1;
/// ```
/// ```compile_fail
/// use bm_eval_certification::P8BenchmarkJoinReceiptV1;
/// ```
/// ```compile_fail
/// use bm_eval_certification::P8SemanticShardManifestV1;
/// ```
/// ```compile_fail
/// use bm_eval_certification::produce_p8_semantic_summary;
/// ```
/// ```compile_fail
/// use bm_eval_certification::publish_p8_semantic_bundle_no_clobber;
/// ```
/// ```compile_fail
/// use bm_eval_certification::p8_semantic::P8SemanticShardSubmissionV1;
/// ```
/// ```compile_fail
/// let _ = bm_eval_certification::p8_semantic::P8SemanticQuestionPlanV1::new;
/// ```
/// ```compile_fail
/// let _ = bm_eval_certification::p8_semantic::P8SemanticQuestionDetailV1::build;
/// ```
/// ```compile_fail
/// let _ = bm_eval_certification::p8_semantic::P8AblationEvaluationV1::new;
/// ```
/// ```compile_fail
/// let _ = bm_eval_certification::p8_semantic::P8ArtifactIdentityV1::build;
/// ```
/// ```compile_fail
/// let _ = bm_eval_certification::p8_semantic::P8SemanticShardSubmissionV1::from_single_read;
/// ```
#[allow(dead_code)]
pub mod p8_quality;
#[allow(dead_code)]
mod p8_quality_process;
#[allow(dead_code)]
mod p8_semantic;
#[allow(dead_code)]
mod retained_artifact_fs;
#[allow(dead_code)]
mod sealed_execution;

#[doc(hidden)]
pub mod __bin_entry {
    use std::io;

    pub fn exit_p8_quality_role(result: io::Result<()>) -> ! {
        crate::p8_quality_process::exit_role_entry(result)
    }

    pub fn run_p8_quality_source_publisher() -> ! {
        crate::p8_quality_process::exit_role_entry(crate::p8_quality_process::run_role_entry(
            crate::p8_quality_process::P8_SOURCE_PUBLISHER_SELF_TEST_STDOUT,
            false,
        ))
    }

    pub fn run_p8_quality_runner() -> ! {
        crate::p8_quality_process::exit_role_entry(crate::p8_quality_process::run_role_entry(
            crate::p8_quality_process::P8_QUALITY_RUNNER_SELF_TEST_STDOUT,
            false,
        ))
    }

    pub fn run_p8_quality_operator() -> ! {
        crate::p8_quality_process::exit_role_entry(crate::p8_quality_process::run_role_entry(
            crate::p8_quality_process::P8_QUALITY_OPERATOR_SELF_TEST_STDOUT,
            false,
        ))
    }

    pub fn run_p8_quality_supervisor() -> ! {
        crate::p8_quality_process::exit_role_entry(crate::p8_quality_process::run_role_entry(
            crate::p8_quality_process::P8_TRUSTED_SUPERVISOR_SELF_TEST_STDOUT,
            true,
        ))
    }
}

pub use bench::{
    attach_p7_soul_regression_gate, attach_p7_verifier_performance,
    attest_p7_current_verifier_execution, bind_p7_verifier_identity,
    evaluate_w4_external_noisy_wall, finalize_w4_external_noisy_release_report,
    p7_cohort_admission_creation_sequence, p7_producer_semantic_source_manifest,
    p7_release_gate_plan, p7_release_gate_source_fingerprint, p7_release_gate_source_manifest,
    p7_release_gate_source_manifest_with_receipt, preflight_p7_runner_release_with_frozen,
    preflight_p7_runner_release_with_frozen_and_receipt, publish_p7_verifier_release,
    run_p7_soul_regression_gate, validate_p7_cohort_admission_contract,
    validate_p7_runner_preflight_report, validate_p7_runner_preflight_report_with_frozen,
    verify_p7_cohort_admission, verify_p7_cohort_admission_with_receipt,
    verify_p7_maximum_rss_evidence, verify_p7_maximum_rss_evidence_with_receipt,
    verify_p7_merged_resume_with_receipt, verify_p7_preflight_artifact_with_receipt,
    verify_p7_published_release_bundle_with_receipt, verify_p7_release_gate_plan,
    verify_p7_shard_bundle_with_receipt, verify_p7_shard_set_with_receipt,
    verify_p7_verifier_release_manifest_with_receipt, verify_p7_wall_cohort_evidence_with_receipt,
    verify_p7_wall_input_context, verify_p7_wall_input_context_with_authority,
    w4_external_noisy_summary_with_provenance, P7ArtifactLifecycleReceipt, P7CohortAdmission,
    P7CohortAdmissionStage, P7CohortAdmissionStep, P7EvaluationApplicability,
    P7FrozenRunnerIdentity, P7MaximumRssEvidence, P7MaximumRssMeasurementReport,
    P7MeasuredArtifactIdentity, P7MergedBundleCommit, P7MergedProvenance, P7ProducerExecutionKind,
    P7ProducerIdentity, P7PublishedReleaseIdentity, P7QuestionEvaluationContract, P7QuestionType,
    P7RecordedProducerIdentity, P7ReleaseEnvironmentAttestation, P7ReleaseGateAttestation,
    P7ReleaseGateOwner, P7ReleaseGatePlan, P7ReleaseGatePlanStep, P7ReleaseGateReceipt,
    P7ReleaseMetadata, P7ReleaseSourceManifest, P7ReleaseSourceManifestEntry,
    P7ReleaseSourceManifestEntryKind, P7ReleaseToolIdentity, P7RunnerBuildIdentity,
    P7RunnerPreflightReport, P7ShardBundleCommit, P7ShardBundleExpectation, P7ShardBundleState,
    P7ShardProducerProvenance, P7SoulRegressionCommandReceipt, P7SoulRegressionGateReport,
    P7VerificationReceipt, P7VerifiedPreflightArtifact, P7VerifiedPublishedReleaseBundle,
    P7VerifiedShardBundle, P7VerifiedWallCohortEvidence, P7VerifiedWallInputContext,
    P7VerifierExecutionAuthority, P7VerifierIdentity, P7VerifierPerformanceReport,
    P7VerifierReleaseManifest, P7VerifierReleasePublishReport, W4ExternalNoisyBenchmarkSummary,
    W4ExternalNoisyFacetAblationDiagnostics, W4ExternalNoisyIndexDiagnostics,
    W4ExternalNoisyP7LossDiagnostics, W4ExternalNoisyP7ProductionDeliveryDiagnostics,
    W4ExternalNoisyP7ShardDigest, W4ExternalNoisyStageHitCounts, W4ExternalNoisySuiteReport,
    W4ExternalNoisyW41Diagnostics, W4ExternalNoisyWallReport, P7_COHORT_ADMISSION_FILE_NAME,
    P7_COHORT_ADMISSION_SCHEMA_VERSION, P7_DETAIL_SCHEMA_VERSION,
    P7_FROZEN_RUNNER_IDENTITY_RELATIVE_PATH, P7_MAXIMUM_RSS_MEASUREMENT_FILE_NAME,
    P7_MAXIMUM_RSS_MEASUREMENT_SCHEMA_VERSION, P7_MAXIMUM_RSS_REPORT_FILE_NAME,
    P7_MERGED_BUNDLE_COMMIT_SCHEMA_VERSION, P7_MERGED_PROVENANCE_SCHEMA_VERSION,
    P7_PRODUCER_SEMANTIC_SOURCE_FINGERPRINT_CONTRACT,
    P7_PRODUCER_SEMANTIC_SOURCE_MANIFEST_SCHEMA_VERSION, P7_RELEASE_GATE_ATTESTATION_FILE_NAME,
    P7_RELEASE_GATE_ATTESTATION_SCHEMA_VERSION, P7_RELEASE_GATE_ORCHESTRATOR_CONTRACT,
    P7_RELEASE_GATE_PLAN_SCHEMA_VERSION, P7_RELEASE_GATE_SOURCE_FINGERPRINT_CONTRACT,
    P7_RELEASE_GATE_SOURCE_MANIFEST_FILE_NAME, P7_RELEASE_GATE_SOURCE_MANIFEST_SCHEMA_VERSION,
    P7_RELEASE_METADATA_FILE_NAME, P7_RELEASE_METADATA_SCHEMA_VERSION,
    P7_REQUIRED_RELEASE_GATE_IDS, P7_RUNNER_PREFLIGHT_SCHEMA_VERSION,
    P7_SHARD_BUNDLE_COMMIT_SCHEMA_VERSION, P7_SHARD_PRODUCER_PROVENANCE_SCHEMA_VERSION,
    P7_VERIFIER_RELEASES_DIR, P7_VERIFIER_RELEASE_MANIFEST_FILE_NAME,
    P7_VERIFIER_RELEASE_MANIFEST_SCHEMA_VERSION,
};
pub use p7_process::{
    exec_p7_retained_executable, run_p7_bounded_command, run_p7_bounded_retained_executable,
    run_p7_retained_executable, P7ProcessLimits, P7ProcessOutput, P7ProcessReceipt,
    P7ProcessTermination,
};
pub use p7_secure_fs::{
    P7ArtifactPublishOutcome, P7AuthorityBoundArtifactTransaction,
    P7AuthorityBoundReleaseTransaction, P7BundleWriteGuard, P7ContentIdentity,
    P7DirectoryInstallError, P7ProcessExecutionAuthority, P7RetainedDirectoryOwner, P7RetainedFile,
};
