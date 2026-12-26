use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct P7FrozenRunnerIdentity {
    pub runner_build_fingerprint: &'static str,
    pub runner_lock_fingerprint: &'static str,
    pub executable_sha256: &'static str,
    pub gate_attestation_sha256: &'static str,
    pub release_metadata_sha256: &'static str,
    pub gate_source_fingerprint: &'static str,
    pub gate_source_manifest_sha256: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct P7RunnerDiskIdentity {
    pub(super) runner_build_fingerprint: String,
    pub(super) runner_lock_fingerprint: String,
    pub(super) executable_sha256: String,
    pub(super) executable_canonical_path: PathBuf,
    pub(super) gate_attestation_sha256: String,
    pub(super) release_metadata_sha256: String,
    pub(super) gate_source_fingerprint: String,
    pub(super) gate_source_manifest_sha256: String,
    pub(super) gate_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7RunnerPreflightReport {
    pub schema_version: String,
    pub run_id: String,
    pub sdk_build_fingerprint: String,
    pub runner_build_fingerprint: String,
    pub runner_lock_fingerprint: String,
    pub executable_sha256: String,
    pub executable_canonical_path: String,
    pub gate_attestation_sha256: String,
    pub release_metadata_sha256: String,
    pub gate_source_fingerprint: String,
    pub gate_source_manifest_sha256: String,
    pub gate_ids: Vec<String>,
    pub build_profile: String,
}

impl P7RunnerPreflightReport {
    pub fn published_release_identity(&self) -> P7PublishedReleaseIdentity {
        P7PublishedReleaseIdentity {
            sdk_build_fingerprint: self.sdk_build_fingerprint.clone(),
            runner_build_fingerprint: self.runner_build_fingerprint.clone(),
            runner_lock_fingerprint: self.runner_lock_fingerprint.clone(),
            executable_sha256: self.executable_sha256.clone(),
            build_profile: self.build_profile.clone(),
            gate_attestation_sha256: self.gate_attestation_sha256.clone(),
            release_metadata_sha256: self.release_metadata_sha256.clone(),
            gate_source_fingerprint: self.gate_source_fingerprint.clone(),
            gate_source_manifest_sha256: self.gate_source_manifest_sha256.clone(),
            gate_ids: self.gate_ids.clone(),
        }
    }
}

pub fn p7_cohort_admission_creation_sequence() -> Vec<P7CohortAdmissionStep> {
    vec![
        P7CohortAdmissionStep {
            ordinal: 1,
            stage: P7CohortAdmissionStage::PreflightVerified,
        },
        P7CohortAdmissionStep {
            ordinal: 2,
            stage: P7CohortAdmissionStage::MaximumRssVerified,
        },
        P7CohortAdmissionStep {
            ordinal: 3,
            stage: P7CohortAdmissionStage::AdmissionPublished,
        },
    ]
}

pub fn validate_p7_cohort_admission_contract(
    admission: &P7CohortAdmission,
    run_id: &str,
    preflight_report_sha256: &str,
    maximum_rss_report_sha256: &str,
    release: &P7PublishedReleaseIdentity,
) -> Result<()> {
    let expected_plan = p7_release_gate_plan();
    let expected_producer_identity_sha256 = format!(
        "{:x}",
        Sha256::digest(
            serde_json::to_vec(release).expect("P7 published release identity is serializable")
        )
    );
    if admission.schema_version != P7_COHORT_ADMISSION_SCHEMA_VERSION
        || admission.run_id != run_id
        || admission.creation_sequence != p7_cohort_admission_creation_sequence()
        || admission.preflight_report_sha256 != preflight_report_sha256
        || admission.maximum_rss_report_sha256 != maximum_rss_report_sha256
        || admission.orchestrator_plan_sha256 != expected_plan.plan_sha256
        || admission.producer_identity_sha256 != expected_producer_identity_sha256
        || admission.verifier_identity_sha256 != maximum_rss_report_sha256
        || &admission.release != release
        || !is_sha256(&admission.preflight_report_sha256)
        || !is_sha256(&admission.maximum_rss_report_sha256)
        || !is_sha256(&admission.orchestrator_plan_sha256)
        || !is_sha256(&admission.producer_identity_sha256)
        || !is_sha256(&admission.verifier_identity_sha256)
        || !p7_published_release_identity_is_valid(&admission.release)
    {
        return Err(p7_provenance_error(
            "P7 cohort admission does not bind the ordered preflight, RSS, and release identity",
        ));
    }
    Ok(())
}

pub(super) fn p7_published_release_identity_is_valid(release: &P7PublishedReleaseIdentity) -> bool {
    release.build_profile == "release"
        && release.gate_ids == P7_REQUIRED_RELEASE_GATE_IDS.map(str::to_string).to_vec()
        && [
            release.sdk_build_fingerprint.as_str(),
            release.runner_build_fingerprint.as_str(),
            release.runner_lock_fingerprint.as_str(),
            release.executable_sha256.as_str(),
            release.gate_attestation_sha256.as_str(),
            release.release_metadata_sha256.as_str(),
            release.gate_source_fingerprint.as_str(),
            release.gate_source_manifest_sha256.as_str(),
        ]
        .into_iter()
        .all(is_sha256)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7MaximumRssEvidence {
    pub schema_version: String,
    pub completed: bool,
    pub rss_gate_passed: bool,
    pub run_id: String,
    pub suite: String,
    pub dataset_file: String,
    pub dataset_sha256: String,
    pub input_bytes: u64,
    pub dataset_index: usize,
    pub question_index: usize,
    pub question_id: String,
    pub question_sha256: String,
    pub maximum_rss_bytes: u64,
    pub rss_limit_bytes: u64,
    pub measurement_report_sha256: String,
    pub measurement_child_exit_status: i32,
    pub measurement_elapsed_millis: u64,
    pub supervisor_receipt: crate::p7_process::P7ProcessReceipt,
    pub measured_executable_canonical_path: String,
    pub measured_executable_sha256: String,
    pub preflight_report_sha256: String,
    pub runner_stdout_sha256: String,
    pub runner_stderr_sha256: String,
    pub detail_sha256: String,
    pub summary_sha256: String,
    pub preflight_validated_after_measurement: bool,
    pub preflight: P7RunnerPreflightReport,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7MeasuredArtifactIdentity {
    pub device: u64,
    pub inode: u64,
    pub byte_len: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7MaximumRssMeasurementReport {
    pub schema_version: String,
    pub run_id: String,
    pub child_exit_status: i32,
    pub child_executable_canonical_path: String,
    pub child_executable_sha256: String,
    pub child_args: Vec<String>,
    pub maximum_rss_bytes: u64,
    pub supervisor_receipt: crate::p7_process::P7ProcessReceipt,
    pub runner_stdout: P7MeasuredArtifactIdentity,
    pub runner_stderr: P7MeasuredArtifactIdentity,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7RunnerBuildIdentity {
    pub sdk_build_fingerprint: String,
    pub runner_build_fingerprint: String,
    pub runner_lock_fingerprint: String,
    pub executable_sha256: String,
    pub build_profile: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7PublishedReleaseIdentity {
    pub sdk_build_fingerprint: String,
    pub runner_build_fingerprint: String,
    pub runner_lock_fingerprint: String,
    pub executable_sha256: String,
    pub build_profile: String,
    pub gate_attestation_sha256: String,
    pub release_metadata_sha256: String,
    pub gate_source_fingerprint: String,
    pub gate_source_manifest_sha256: String,
    pub gate_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct P7VerifiedPublishedReleaseBundle {
    pub identity: P7PublishedReleaseIdentity,
    pub executable_canonical_path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct P7VerifiedPreflightArtifact {
    pub report: P7RunnerPreflightReport,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct P7VerifiedWallCohortEvidence {
    pub preflight: P7RunnerPreflightReport,
    pub preflight_sha256: String,
    pub maximum_rss: P7MaximumRssEvidence,
    pub maximum_rss_sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct P7ShardBundleExpectation {
    pub run_id: String,
    pub suite: String,
    pub shard_index: usize,
    pub shard_total: usize,
    pub limit: Option<usize>,
    pub question_limit: Option<usize>,
    pub question_index: Option<usize>,
    pub build: P7RunnerBuildIdentity,
    pub release: P7PublishedReleaseIdentity,
    pub execution_kind: P7ProducerExecutionKind,
    pub cohort_admission_sha256: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct P7VerifiedShardBundle {
    pub summary: serde_json::Value,
    pub summary_sha256: String,
    pub detail_sha256: String,
    pub detail_rows: u64,
}

pub const P7_SHARD_BUNDLE_COMMIT_SCHEMA_VERSION: &str = "p7_shard_bundle_commit_v1";
pub const P7_MERGED_BUNDLE_COMMIT_SCHEMA_VERSION: &str = "p7_merged_bundle_commit_v1";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7ShardBundleCommit {
    pub schema_version: String,
    pub run_id: String,
    pub suite: String,
    pub shard_index: usize,
    pub shard_total: usize,
    pub detail_file: String,
    pub detail_bytes: u64,
    pub detail_sha256: String,
    pub summary_file: String,
    pub summary_bytes: u64,
    pub summary_sha256: String,
    pub producer_identity_sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7MergedBundleCommit {
    pub schema_version: String,
    pub run_id: String,
    pub suite: String,
    pub summary_file: String,
    pub summary_bytes: u64,
    pub summary_sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct P7UncommittedShardBundle {
    pub summary_present: bool,
    pub detail_present: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum P7ShardBundleState {
    Absent,
    Uncommitted(P7UncommittedShardBundle),
    Complete(P7VerifiedShardBundle),
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum P7CohortAdmissionStage {
    PreflightVerified,
    MaximumRssVerified,
    AdmissionPublished,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7CohortAdmissionStep {
    pub ordinal: u8,
    pub stage: P7CohortAdmissionStage,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7CohortAdmission {
    pub schema_version: String,
    pub run_id: String,
    pub creation_sequence: Vec<P7CohortAdmissionStep>,
    pub preflight_report_sha256: String,
    pub maximum_rss_report_sha256: String,
    pub orchestrator_plan_sha256: String,
    pub producer_identity_sha256: String,
    pub verifier_identity_sha256: String,
    #[serde(flatten)]
    pub release: P7PublishedReleaseIdentity,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum P7ProducerExecutionKind {
    #[default]
    CohortShard,
    MaximumRssDiagnostic,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7ShardProducerProvenance {
    pub schema_version: String,
    pub execution_kind: P7ProducerExecutionKind,
    pub run_id: String,
    pub contract_version: String,
    pub sdk_report_schema_version: u32,
    pub sdk_build_fingerprint: String,
    pub runner_build_fingerprint: String,
    pub runner_lock_fingerprint: String,
    pub executable_sha256: String,
    pub build_profile: String,
    pub gate_attestation_sha256: String,
    pub release_metadata_sha256: String,
    pub gate_source_fingerprint: String,
    pub gate_source_manifest_sha256: String,
    pub gate_ids: Vec<String>,
    pub cohort_admission_sha256: String,
    pub input_sha256: String,
    pub detail_schema_version: String,
    pub detail_sha256: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7RecordedProducerIdentity {
    pub schema_version: String,
    pub canonical_identity: String,
    pub canonical_identity_sha256: String,
}

impl P7RecordedProducerIdentity {
    pub fn record<T: Serialize>(identity: &T) -> std::result::Result<Self, serde_json::Error> {
        let canonical_identity = serde_json::to_string(identity)?;
        let canonical_identity_sha256 =
            format!("{:x}", Sha256::digest(canonical_identity.as_bytes()));
        Ok(Self {
            schema_version: P7_RECORDED_PRODUCER_IDENTITY_SCHEMA_VERSION.to_string(),
            canonical_identity,
            canonical_identity_sha256,
        })
    }

    pub fn parse<T: DeserializeOwned + Serialize>(&self) -> Result<T> {
        if self.schema_version != P7_RECORDED_PRODUCER_IDENTITY_SCHEMA_VERSION
            || !is_sha256(&self.canonical_identity_sha256)
            || format!("{:x}", Sha256::digest(self.canonical_identity.as_bytes()))
                != self.canonical_identity_sha256
        {
            return Err(p7_provenance_error(
                "P7 recorded producer identity envelope or digest is invalid",
            ));
        }
        let parsed =
            serde_json::from_str::<T>(&self.canonical_identity).map_err(|source| Error::Other {
                source: Box::new(source),
                stage: "p7_recorded_producer_identity_parse",
            })?;
        let canonical = serde_json::to_string(&parsed).map_err(|source| Error::Other {
            source: Box::new(source),
            stage: "p7_recorded_producer_identity_reencode",
        })?;
        if canonical != self.canonical_identity {
            return Err(p7_provenance_error(
                "P7 producer identity original is not canonical JSON",
            ));
        }
        Ok(parsed)
    }
}

pub(super) fn p7_parse_recorded_shard_producer(
    value: &serde_json::Value,
) -> Result<P7ShardProducerProvenance> {
    let recorded =
        serde_json::from_value::<P7RecordedProducerIdentity>(value.clone()).map_err(|source| {
            Error::Other {
                source: Box::new(source),
                stage: "p7_recorded_shard_producer_envelope_parse",
            }
        })?;
    recorded.parse()
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum P7QuestionType {
    NoGold,
    SingleGold,
    MultiGold,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum P7EvaluationApplicability {
    Applicable,
    NotApplicable,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum P7SafeLocatorVisibility {
    GovernedOpaque,
    Redacted,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct P7SafeLocatorView {
    pub(super) visibility: P7SafeLocatorVisibility,
    pub(super) reference: P7RequiredNullableString,
    pub(super) reason: String,
}

#[derive(Debug, Deserialize)]
#[serde(transparent)]
pub(super) struct P7RequiredNullableString(pub(super) Option<String>);

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7QuestionEvaluationContract {
    pub schema_version: String,
    pub question_type: P7QuestionType,
    pub canonical_gold_count: usize,
    pub applicability: P7EvaluationApplicability,
}

impl P7QuestionEvaluationContract {
    pub fn from_canonical_gold_count(canonical_gold_count: usize) -> Self {
        let (question_type, applicability) = match canonical_gold_count {
            0 => (
                P7QuestionType::NoGold,
                P7EvaluationApplicability::NotApplicable,
            ),
            1 => (
                P7QuestionType::SingleGold,
                P7EvaluationApplicability::Applicable,
            ),
            _ => (
                P7QuestionType::MultiGold,
                P7EvaluationApplicability::Applicable,
            ),
        };
        Self {
            schema_version: P7_QUESTION_EVALUATION_SCHEMA_VERSION.to_string(),
            question_type,
            canonical_gold_count,
            applicability,
        }
    }

    pub fn is_evidence_question(&self) -> bool {
        self.applicability == P7EvaluationApplicability::Applicable
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7ProducerIdentity {
    pub schema_version: String,
    pub contract_version: String,
    pub sdk_report_schema_version: u32,
    pub sdk_build_fingerprint: String,
    pub runner_build_fingerprint: String,
    pub runner_lock_fingerprint: String,
    pub executable_sha256: String,
    pub build_profile: String,
    pub input_sha256: String,
    pub detail_schema_version: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7VerifierIdentity {
    pub schema_version: String,
    pub operator_build_fingerprint: String,
    pub operator_executable_sha256: String,
    pub build_profile: String,
    pub build_features: Vec<String>,
    pub release_manifest_sha256: String,
    pub source_anchor_sha256: String,
    pub verification_policy_contract: String,
    pub verification_schema_version: String,
    pub verifier_digest: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7VerifierReleaseManifest {
    pub schema_version: String,
    pub executable_file_name: String,
    pub executable_sha256: String,
    pub build_profile: String,
    pub build_features: Vec<String>,
    pub verification_policy_contract: String,
    pub verification_schema_version: String,
    pub source_anchor_sha256: String,
    pub frozen_anchor_sha256: String,
    pub anchor_generator_receipt_sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7VerifierReleasePublishReport {
    pub executable_canonical_path: PathBuf,
    pub executable_sha256: String,
    pub manifest_sha256: String,
    pub reused_identical: bool,
}

pub struct P7VerifierExecutionAuthority {
    pub(super) identity: P7VerifierIdentity,
    pub(super) process_authority: crate::p7_secure_fs::P7ProcessExecutionAuthority,
    pub(super) release_session: P7ArtifactReadSession,
}

impl P7VerifierExecutionAuthority {
    pub fn identity(&self) -> &P7VerifierIdentity {
        &self.identity
    }

    pub fn release_executable_path(&self) -> &Path {
        self.process_authority.locator()
    }

    pub fn verify_retained(&mut self) -> Result<()> {
        self.process_authority
            .verify_retained()
            .map_err(|source| Error::Io {
                source,
                stage: "p7_verifier_revalidate_process_execution_authority",
            })?;
        self.release_session.verify_retained()
    }

    pub fn initialize_cohort<'authority>(
        &'authority mut self,
        root: &Path,
        run_id: &str,
    ) -> Result<crate::p7_secure_fs::P7AuthorityBoundArtifactTransaction<'authority>> {
        crate::p7_secure_fs::initialize_authority_bound_p7_cohort(self, root, run_id).map_err(
            |source| Error::Io {
                source,
                stage: "p7_verifier_initialize_authority_bound_cohort",
            },
        )
    }

    pub fn open_cohort<'authority>(
        &'authority mut self,
        root: &Path,
        run_id: &str,
    ) -> Result<crate::p7_secure_fs::P7AuthorityBoundArtifactTransaction<'authority>> {
        crate::p7_secure_fs::open_authority_bound_p7_cohort(self, root, run_id).map_err(|source| {
            Error::Io {
                source,
                stage: "p7_verifier_open_authority_bound_cohort",
            }
        })
    }
}

impl crate::p7_secure_fs::P7ExternalWriteAuthority for P7VerifierExecutionAuthority {
    fn verify_external_write_authority(&mut self) -> std::io::Result<()> {
        P7VerifierExecutionAuthority::verify_retained(self)
            .map_err(|error| std::io::Error::other(format!("{error:?}")))
    }

    fn process_execution_authority(
        &mut self,
    ) -> &mut crate::p7_secure_fs::P7ProcessExecutionAuthority {
        &mut self.process_authority
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7VerificationReceipt {
    pub schema_version: String,
    pub cohort_digest: String,
    pub verifier_digest: String,
    pub receipt_digest: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7SoulRegressionGateReport {
    pub schema_version: String,
    pub inspect_contract_passed: bool,
    pub continuity_contract_passed: bool,
    pub recovery_contract_passed: bool,
    pub revision_contract_passed: bool,
    pub command_receipts: Vec<P7SoulRegressionCommandReceipt>,
    pub passed: bool,
    pub blocked_reasons: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7SoulRegressionCommandReceipt {
    pub contract: String,
    pub argv: Vec<String>,
    pub exit_code: i32,
    pub stdout_sha256: String,
    pub stderr_sha256: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7VerifierPerformanceReport {
    pub schema_version: String,
    pub elapsed_millis: u64,
    pub max_elapsed_millis: u64,
    pub unique_artifact_count: u64,
    pub full_read_pass_count: u64,
    pub admitted_artifact_bytes: u64,
    pub artifact_bytes_read: u64,
    pub detail_artifact_bytes_read: u64,
    pub duplicate_artifact_count: u64,
    pub max_artifact_bytes_read: u64,
    pub passed: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7ArtifactLifecycleReceipt {
    pub schema_version: String,
    pub lifecycle: String,
    pub unique_artifact_count: u64,
    pub full_read_pass_count: u64,
    pub admitted_artifact_bytes: u64,
    pub artifact_bytes_read: u64,
    pub detail_artifact_bytes_read: u64,
    pub duplicate_artifact_count: u64,
    pub max_artifact_bytes_read: u64,
    pub passed: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7ReleaseGateReceipt {
    pub gate_id: String,
    pub owner_root: String,
    pub argv: Vec<String>,
    pub tool_sha256: String,
    pub environment_sha256: String,
    pub exit_code: i32,
    pub stdout_sha256: String,
    pub stderr_sha256: String,
    pub source_fingerprint_after: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum P7ReleaseGateOwner {
    AgentMemory,
    ExternalRunner,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7ReleaseGatePlanStep {
    pub ordinal: u8,
    pub gate_id: String,
    pub owner: P7ReleaseGateOwner,
    pub argv: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7ReleaseGatePlan {
    pub schema_version: String,
    pub orchestrator_contract: String,
    pub producer_identity_contract: String,
    pub verifier_identity_contract: String,
    pub steps: Vec<P7ReleaseGatePlanStep>,
    pub plan_sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "snake_case")]
pub enum P7ReleaseSourceManifestEntryKind {
    RegularFile,
    SymbolicLink,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7ReleaseSourceManifestEntry {
    pub owner: String,
    pub relative_path: String,
    pub entry_kind: P7ReleaseSourceManifestEntryKind,
    pub byte_len: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7ReleaseSourceManifest {
    pub schema_version: String,
    pub fingerprint_contract: String,
    pub source_fingerprint: String,
    pub entries: Vec<P7ReleaseSourceManifestEntry>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7ReleaseToolIdentity {
    pub logical_name: String,
    pub canonical_path: String,
    pub sha256: String,
    pub version: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7ReleaseEnvironmentAttestation {
    pub variables: BTreeMap<String, String>,
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7ReleaseGateAttestation {
    pub schema_version: String,
    pub orchestrator_contract: String,
    pub plan: P7ReleaseGatePlan,
    pub identity: P7RunnerBuildIdentity,
    pub source_fingerprint: String,
    pub source_manifest_sha256: String,
    pub tools: Vec<P7ReleaseToolIdentity>,
    pub environment: P7ReleaseEnvironmentAttestation,
    pub gates: Vec<P7ReleaseGateReceipt>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct P7ReleaseMetadata {
    pub schema_version: String,
    pub canonical_executable_path: String,
    pub identity: P7RunnerBuildIdentity,
    pub gate_attestation_sha256: String,
    pub gate_source_fingerprint: String,
    pub gate_source_manifest_sha256: String,
    pub gate_ids: Vec<String>,
}
