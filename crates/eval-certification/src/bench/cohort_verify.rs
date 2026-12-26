use super::*;

pub struct P7VerifiedWallInputContext {
    pub(super) summaries: Vec<W4ExternalNoisyBenchmarkSummary>,
    pub(super) preflight: P7RunnerPreflightReport,
    pub(super) maximum_rss: P7MaximumRssEvidence,
    pub(super) verifier_identity: P7VerifierIdentity,
    pub(super) session: P7ArtifactReadSession,
    pub(super) execution_authority: P7VerifierExecutionAuthority,
}

impl P7VerifiedWallInputContext {
    pub fn summaries(&self) -> &[W4ExternalNoisyBenchmarkSummary] {
        &self.summaries
    }

    pub fn verifier_identity(&self) -> &P7VerifierIdentity {
        &self.verifier_identity
    }

    pub fn release_inputs(
        &self,
        elapsed: Duration,
    ) -> (
        P7RunnerPreflightReport,
        P7MaximumRssEvidence,
        P7VerifierPerformanceReport,
    ) {
        (
            self.preflight.clone(),
            self.maximum_rss.clone(),
            self.session.performance(elapsed),
        )
    }

    pub fn verify_before_external_write(&mut self) -> Result<()> {
        self.execution_authority.verify_retained()?;
        self.session.verify_retained()
    }

    pub fn open_cohort<'authority>(
        &'authority mut self,
        root: &Path,
        run_id: &str,
    ) -> Result<crate::p7_secure_fs::P7AuthorityBoundArtifactTransaction<'authority>> {
        self.verify_before_external_write()?;
        self.execution_authority.open_cohort(root, run_id)
    }
}

pub fn verify_p7_wall_input_context(
    summary_paths: &[PathBuf],
    preflight_report_path: &Path,
) -> Result<P7VerifiedWallInputContext> {
    let authority = attest_p7_current_verifier_execution()?;
    verify_p7_wall_input_context_with_authority(summary_paths, preflight_report_path, authority)
}

pub fn verify_p7_wall_input_context_with_authority(
    summary_paths: &[PathBuf],
    preflight_report_path: &Path,
    mut execution_authority: P7VerifierExecutionAuthority,
) -> Result<P7VerifiedWallInputContext> {
    if summary_paths.is_empty() {
        return Err(p7_provenance_error(
            "P7 wall requires at least one merged summary",
        ));
    }
    let cohort_dir = preflight_report_path
        .parent()
        .ok_or_else(|| p7_provenance_error("P7 preflight report has no cohort owner"))?;
    p7_require_canonical_real_directory(cohort_dir)?;
    if preflight_report_path != cohort_dir.join("preflight-report.json") {
        return Err(p7_provenance_error(
            "P7 preflight path differs from the fixed cohort contract",
        ));
    }
    let runs_dir = cohort_dir
        .parent()
        .ok_or_else(|| p7_provenance_error("P7 cohort has no runs owner"))?;
    let results_dir = runs_dir
        .parent()
        .ok_or_else(|| p7_provenance_error("P7 cohort has no results owner"))?;
    let benchmark_root = results_dir
        .parent()
        .ok_or_else(|| p7_provenance_error("P7 results owner has no benchmark root"))?;
    if runs_dir.file_name().and_then(|name| name.to_str()) != Some("runs")
        || results_dir.file_name().and_then(|name| name.to_str()) != Some("results")
    {
        return Err(p7_provenance_error(
            "P7 cohort is not under results/runs/<run-id>",
        ));
    }
    p7_require_canonical_real_directory(benchmark_root)?;
    execution_authority.verify_retained()?;
    let verifier_identity = execution_authority.identity().clone();

    let mut session = P7ArtifactReadSession::default();
    let mut summaries = Vec::with_capacity(summary_paths.len());
    for path in summary_paths {
        if path.parent() != Some(cohort_dir) {
            return Err(p7_provenance_error(
                "all merged summaries must share the preflight cohort owner",
            ));
        }
        let (mut summary, summary_sha256) = session.read_json::<W4ExternalNoisyBenchmarkSummary>(
            path,
            cohort_dir,
            benchmark_root,
            None,
            P7ArtifactReadKind::Summary,
            "p7_wall_parse_merged_summary",
        )?;
        summary.summary_sha256 = Some(summary_sha256);
        summary.runner_source_sha256 = summary
            .p7_provenance
            .as_ref()
            .map(|provenance| provenance.runner_build_fingerprint.clone());
        summary.no_gold_questions = summary.questions.saturating_sub(summary.evidence_questions);
        summaries.push(summary);
    }
    let run_id = summaries
        .first()
        .map(|summary| summary.run_id.clone())
        .ok_or_else(|| p7_provenance_error("P7 wall has no run_id"))?;
    if !p7_valid_run_id(&run_id)
        || cohort_dir.file_name().and_then(|name| name.to_str()) != Some(run_id.as_str())
        || summaries.iter().any(|summary| summary.run_id != run_id)
    {
        return Err(p7_provenance_error("P7 wall cohort run_id mismatch"));
    }

    let maximum_rss_path = cohort_dir.join(P7_MAXIMUM_RSS_REPORT_FILE_NAME);
    let cohort_evidence = verify_p7_wall_cohort_evidence_in_session(
        benchmark_root,
        cohort_dir,
        &run_id,
        preflight_report_path,
        &maximum_rss_path,
        &mut session,
    )?;
    if !cohort_evidence.maximum_rss.rss_gate_passed {
        return Err(p7_provenance_error(
            "P7 wall maximum RSS evidence is not admitted for this cohort",
        ));
    }

    let admission_path = cohort_dir.join(P7_COHORT_ADMISSION_FILE_NAME);
    let (admission, admission_sha256) = session.read_json::<P7CohortAdmission>(
        &admission_path,
        cohort_dir,
        benchmark_root,
        None,
        P7ArtifactReadKind::Control,
        "p7_wall_parse_cohort_admission",
    )?;
    validate_p7_cohort_admission_contract(
        &admission,
        &run_id,
        &cohort_evidence.preflight_sha256,
        &cohort_evidence.maximum_rss_sha256,
        &cohort_evidence.preflight.published_release_identity(),
    )?;

    for (path, summary) in summary_paths.iter().zip(&mut summaries) {
        verify_w4_external_noisy_summary(
            summary,
            path,
            benchmark_root,
            cohort_dir,
            &cohort_evidence.preflight,
            &cohort_evidence.runner_disk_identity,
            &admission,
            &admission_sha256,
            &mut session,
        )?;
    }

    Ok(P7VerifiedWallInputContext {
        summaries,
        preflight: cohort_evidence.preflight,
        maximum_rss: cohort_evidence.maximum_rss,
        verifier_identity,
        session,
        execution_authority,
    })
}

pub(super) fn validate_p7_release_identity_against_disk(
    provenance: &P7MergedProvenance,
    dataset: P7TrustedDataset,
    runner: &P7RunnerDiskIdentity,
) -> Result<()> {
    let recorded = provenance.producer_identity.parse::<P7ProducerIdentity>()?;
    if provenance.schema_version != P7_MERGED_PROVENANCE_SCHEMA_VERSION
        || provenance.contract_version != P7_CONTRACT_VERSION
        || provenance.sdk_report_schema_version != MEMORY_RECALL_DELIVERY_SCHEMA_VERSION
        || provenance.sdk_build_fingerprint != P7_TRUSTED_SDK_BUILD_FINGERPRINT
        || provenance.runner_build_fingerprint != runner.runner_build_fingerprint
        || provenance.runner_lock_fingerprint != runner.runner_lock_fingerprint
        || provenance.executable_sha256 != runner.executable_sha256
        || provenance.gate_attestation_sha256 != runner.gate_attestation_sha256
        || provenance.release_metadata_sha256 != runner.release_metadata_sha256
        || provenance.gate_source_fingerprint != runner.gate_source_fingerprint
        || provenance.gate_source_manifest_sha256 != runner.gate_source_manifest_sha256
        || provenance.gate_ids != P7_REQUIRED_RELEASE_GATE_IDS.map(str::to_string).to_vec()
        || !is_sha256(&runner.executable_sha256)
        || !is_sha256(&provenance.gate_attestation_sha256)
        || !is_sha256(&provenance.gate_source_fingerprint)
        || !is_sha256(&provenance.release_metadata_sha256)
        || !is_sha256(&provenance.gate_source_manifest_sha256)
        || !is_sha256(&provenance.cohort_admission_sha256)
        || provenance.build_profile != "release"
        || provenance.input_sha256 != dataset.input_sha256
        || !p7_detail_schema_supported(&provenance.detail_schema_version)
        || !is_sha256(&provenance.merged_detail_sha256)
        || recorded.schema_version != P7_PRODUCER_IDENTITY_SCHEMA_VERSION
        || recorded.contract_version != provenance.contract_version
        || recorded.sdk_report_schema_version != provenance.sdk_report_schema_version
        || recorded.sdk_build_fingerprint != provenance.sdk_build_fingerprint
        || recorded.runner_build_fingerprint != provenance.runner_build_fingerprint
        || recorded.runner_lock_fingerprint != provenance.runner_lock_fingerprint
        || recorded.executable_sha256 != provenance.executable_sha256
        || recorded.build_profile != provenance.build_profile
        || recorded.input_sha256 != provenance.input_sha256
        || recorded.detail_schema_version != provenance.detail_schema_version
    {
        return Err(p7_provenance_error("untrusted P7 release provenance"));
    }
    Ok(())
}

pub(super) fn validate_p7_runner_disk_provenance(
    provenance: &P7MergedProvenance,
    disk: &P7RunnerDiskIdentity,
) -> Result<()> {
    if provenance.runner_build_fingerprint != disk.runner_build_fingerprint
        || provenance.runner_lock_fingerprint != disk.runner_lock_fingerprint
        || provenance.executable_sha256 != disk.executable_sha256
        || provenance.gate_attestation_sha256 != disk.gate_attestation_sha256
        || provenance.release_metadata_sha256 != disk.release_metadata_sha256
        || provenance.gate_source_fingerprint != disk.gate_source_fingerprint
        || provenance.gate_source_manifest_sha256 != disk.gate_source_manifest_sha256
        || provenance.gate_ids != disk.gate_ids
        || !is_sha256(&disk.runner_build_fingerprint)
        || !is_sha256(&disk.runner_lock_fingerprint)
        || !is_sha256(&disk.executable_sha256)
        || !is_sha256(&disk.gate_attestation_sha256)
        || !is_sha256(&disk.release_metadata_sha256)
        || !is_sha256(&disk.gate_source_fingerprint)
        || !is_sha256(&disk.gate_source_manifest_sha256)
        || disk.gate_ids != P7_REQUIRED_RELEASE_GATE_IDS.map(str::to_string).to_vec()
    {
        return Err(p7_provenance_error(
            "runner source, executable, or governed release differs from producer provenance",
        ));
    }
    Ok(())
}

pub(super) fn validate_p7_frozen_release_binding(
    frozen: P7FrozenRunnerIdentity,
    disk: &P7RunnerDiskIdentity,
    fresh_gate_source_fingerprint: &str,
) -> Result<()> {
    if !is_sha256(frozen.runner_build_fingerprint)
        || !is_sha256(frozen.runner_lock_fingerprint)
        || !is_sha256(frozen.executable_sha256)
        || !is_sha256(frozen.gate_attestation_sha256)
        || !is_sha256(frozen.release_metadata_sha256)
        || !is_sha256(frozen.gate_source_fingerprint)
        || !is_sha256(frozen.gate_source_manifest_sha256)
        || !is_sha256(fresh_gate_source_fingerprint)
        || disk.runner_build_fingerprint != frozen.runner_build_fingerprint
        || disk.runner_lock_fingerprint != frozen.runner_lock_fingerprint
        || disk.executable_sha256 != frozen.executable_sha256
        || disk.gate_attestation_sha256 != frozen.gate_attestation_sha256
        || disk.release_metadata_sha256 != frozen.release_metadata_sha256
        || disk.gate_source_fingerprint != frozen.gate_source_fingerprint
        || disk.gate_source_manifest_sha256 != frozen.gate_source_manifest_sha256
        || fresh_gate_source_fingerprint != frozen.gate_source_fingerprint
        || disk.gate_ids != P7_REQUIRED_RELEASE_GATE_IDS.map(str::to_string).to_vec()
    {
        return Err(p7_preflight_error(
            "P7 frozen runner, gate attestation, or fresh gate source identity drifted",
        ));
    }
    Ok(())
}

pub(super) fn validate_p7_release_shard_full_run(shard: &serde_json::Value) -> Result<()> {
    for field in ["limit", "question_limit", "question_index"] {
        if !shard.get(field).is_some_and(serde_json::Value::is_null) {
            return Err(p7_provenance_error(
                "release shard contains a diagnostic question filter",
            ));
        }
    }
    Ok(())
}

pub fn validate_p7_runner_preflight_report(
    benchmark_root: &Path,
    run_id: &str,
    report: &P7RunnerPreflightReport,
) -> Result<()> {
    if report.run_id != run_id {
        return Err(p7_preflight_error(
            "P7 preflight report run_id differs from cohort",
        ));
    }
    validate_p7_runner_preflight_report_against_disk(benchmark_root, run_id, report)
}

pub fn verify_p7_published_release_bundle_with_receipt(
    benchmark_root: &Path,
    sdk_root: &Path,
    runner_source_root: &Path,
    executable_sha256: &str,
) -> Result<(P7VerifiedPublishedReleaseBundle, P7ArtifactLifecycleReceipt)> {
    let canonical_root = fs::canonicalize(benchmark_root).map_err(|source| Error::Io {
        source,
        stage: "p7_release_bundle_canonicalize_benchmark_root",
    })?;
    let canonical_sdk_root = fs::canonicalize(sdk_root).map_err(|source| Error::Io {
        source,
        stage: "p7_release_bundle_canonicalize_sdk_root",
    })?;
    let canonical_runner_source_root =
        fs::canonicalize(runner_source_root).map_err(|source| Error::Io {
            source,
            stage: "p7_release_bundle_canonicalize_runner_source_root",
        })?;
    if canonical_root != benchmark_root
        || canonical_sdk_root != sdk_root
        || canonical_runner_source_root != runner_source_root
    {
        return Err(p7_preflight_error(
            "P7 release verifier roots must be canonical",
        ));
    }
    let mut session = P7ArtifactReadSession::default();
    let source = p7_release_gate_source_material_in_session(
        &canonical_sdk_root,
        &canonical_runner_source_root,
        &mut session,
        true,
    )?;
    let disk = p7_runner_disk_identity_for_release_sha_in_session(
        &canonical_root,
        executable_sha256,
        &canonical_sdk_root,
        &canonical_runner_source_root,
        &source,
        &mut session,
    )?;
    session.verify_retained()?;
    let verified = P7VerifiedPublishedReleaseBundle {
        identity: P7PublishedReleaseIdentity {
            sdk_build_fingerprint: source.sdk_build_fingerprint,
            runner_build_fingerprint: disk.runner_build_fingerprint,
            runner_lock_fingerprint: disk.runner_lock_fingerprint,
            executable_sha256: disk.executable_sha256,
            build_profile: "release".to_string(),
            gate_attestation_sha256: disk.gate_attestation_sha256,
            release_metadata_sha256: disk.release_metadata_sha256,
            gate_source_fingerprint: disk.gate_source_fingerprint,
            gate_source_manifest_sha256: disk.gate_source_manifest_sha256,
            gate_ids: disk.gate_ids,
        },
        executable_canonical_path: disk.executable_canonical_path,
    };
    let receipt = session.lifecycle_receipt("published_release_bundle");
    Ok((verified, receipt))
}

pub fn verify_p7_preflight_artifact_with_receipt(
    benchmark_root: &Path,
    run_id: &str,
) -> Result<(P7VerifiedPreflightArtifact, P7ArtifactLifecycleReceipt)> {
    if !p7_valid_run_id(run_id) {
        return Err(p7_preflight_error("P7 preflight run_id is invalid"));
    }
    let canonical_root = fs::canonicalize(benchmark_root).map_err(|source| Error::Io {
        source,
        stage: "p7_preflight_artifact_canonicalize_root",
    })?;
    if canonical_root != benchmark_root {
        return Err(p7_preflight_error(
            "P7 preflight benchmark root must be canonical",
        ));
    }
    let cohort_dir = canonical_root.join("results/runs").join(run_id);
    let preflight_path = cohort_dir.join("preflight-report.json");
    let mut session = P7ArtifactReadSession::default();
    let (report, sha256) = session.read_json::<P7RunnerPreflightReport>(
        &preflight_path,
        &cohort_dir,
        &canonical_root,
        None,
        P7ArtifactReadKind::Control,
        "p7_preflight_artifact_parse",
    )?;
    validate_p7_producer_preflight_header(run_id, &report)?;
    let disk = p7_runner_producer_disk_identity_with_reads(&canonical_root, &report, &mut session)?;
    validate_p7_preflight_against_disk(&report, &disk)?;
    session.verify_retained()?;
    let receipt = session.lifecycle_receipt("preflight_artifact");
    Ok((P7VerifiedPreflightArtifact { report, sha256 }, receipt))
}

pub(super) fn validate_p7_producer_preflight_header(
    run_id: &str,
    report: &P7RunnerPreflightReport,
) -> Result<()> {
    if !p7_valid_run_id(run_id)
        || report.schema_version != P7_RUNNER_PREFLIGHT_SCHEMA_VERSION
        || report.run_id != run_id
        || report.build_profile != "release"
        || report.gate_ids != P7_REQUIRED_RELEASE_GATE_IDS.map(str::to_string).to_vec()
        || ![
            report.sdk_build_fingerprint.as_str(),
            report.runner_build_fingerprint.as_str(),
            report.runner_lock_fingerprint.as_str(),
            report.executable_sha256.as_str(),
            report.gate_attestation_sha256.as_str(),
            report.release_metadata_sha256.as_str(),
            report.gate_source_fingerprint.as_str(),
            report.gate_source_manifest_sha256.as_str(),
        ]
        .into_iter()
        .all(is_sha256)
    {
        return Err(p7_preflight_error(
            "P7 producer preflight report header is invalid",
        ));
    }
    Ok(())
}

#[cfg(test)]
#[cfg(target_os = "linux")]
pub(super) fn validate_p7_producer_preflight_report(
    benchmark_root: &Path,
    run_id: &str,
    report: &P7RunnerPreflightReport,
) -> Result<()> {
    validate_p7_producer_preflight_header(run_id, report)?;
    let mut session = P7ArtifactReadSession::default();
    let disk = p7_runner_producer_disk_identity_with_reads(benchmark_root, report, &mut session)?;
    validate_p7_preflight_against_disk(report, &disk)?;
    session.verify_retained()
}

pub(super) fn validate_p7_preflight_against_disk(
    report: &P7RunnerPreflightReport,
    disk: &P7RunnerDiskIdentity,
) -> Result<()> {
    if report.runner_build_fingerprint != disk.runner_build_fingerprint
        || report.runner_lock_fingerprint != disk.runner_lock_fingerprint
        || report.executable_sha256 != disk.executable_sha256
        || report.executable_canonical_path != disk.executable_canonical_path.to_string_lossy()
        || report.gate_attestation_sha256 != disk.gate_attestation_sha256
        || report.release_metadata_sha256 != disk.release_metadata_sha256
        || report.gate_source_fingerprint != disk.gate_source_fingerprint
        || report.gate_source_manifest_sha256 != disk.gate_source_manifest_sha256
        || report.gate_ids != disk.gate_ids
    {
        return Err(p7_preflight_error(
            "P7 producer preflight differs from its immutable release bundle",
        ));
    }
    let output = p7_run_retained_executable(
        &disk.executable_canonical_path,
        &["--print-build-identity"],
        "p7_producer_execute_identity",
    )?;
    if !output.status.success() {
        return Err(p7_preflight_error(
            "P7 producer runner rejected --print-build-identity",
        ));
    }
    let embedded =
        serde_json::from_slice::<P7RunnerBuildIdentity>(&output.stdout).map_err(|source| {
            Error::Other {
                source: Box::new(source),
                stage: "p7_producer_parse_identity",
            }
        })?;
    if embedded.sdk_build_fingerprint != report.sdk_build_fingerprint
        || embedded.runner_build_fingerprint != report.runner_build_fingerprint
        || embedded.runner_lock_fingerprint != report.runner_lock_fingerprint
        || embedded.executable_sha256 != report.executable_sha256
        || embedded.build_profile != report.build_profile
    {
        return Err(p7_preflight_error(
            "P7 producer embedded identity differs from its preflight report",
        ));
    }
    Ok(())
}

pub fn validate_p7_runner_preflight_report_with_frozen(
    benchmark_root: &Path,
    run_id: &str,
    report: &P7RunnerPreflightReport,
    frozen: P7FrozenRunnerIdentity,
) -> Result<()> {
    let sdk_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| {
            p7_preflight_error("bm-eval-certification is not under the SDK workspace root")
        })?;
    let fresh = preflight_p7_runner_release_with_frozen(benchmark_root, sdk_root, frozen, run_id)?;
    if report != &fresh {
        return Err(p7_preflight_error(
            "P7 preflight report differs from current frozen producer release preflight",
        ));
    }
    Ok(())
}

pub(super) fn validate_p7_runner_preflight_report_against_disk(
    benchmark_root: &Path,
    run_id: &str,
    report: &P7RunnerPreflightReport,
) -> Result<()> {
    if !p7_valid_run_id(run_id)
        || report.schema_version != P7_RUNNER_PREFLIGHT_SCHEMA_VERSION
        || report.run_id != run_id
        || report.build_profile != "release"
        || report.gate_ids != P7_REQUIRED_RELEASE_GATE_IDS.map(str::to_string).to_vec()
        || ![
            report.sdk_build_fingerprint.as_str(),
            report.runner_build_fingerprint.as_str(),
            report.runner_lock_fingerprint.as_str(),
            report.executable_sha256.as_str(),
            report.gate_attestation_sha256.as_str(),
            report.release_metadata_sha256.as_str(),
            report.gate_source_fingerprint.as_str(),
        ]
        .into_iter()
        .all(is_sha256)
    {
        return Err(p7_preflight_error(
            "P7 preflight report header or governed identity is invalid",
        ));
    }
    p7_require_canonical_real_directory(benchmark_root)?;
    let sdk_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| {
            p7_preflight_error("bm-eval-certification is not under the SDK workspace root")
        })?;
    let canonical_sdk_root = fs::canonicalize(sdk_root).map_err(|source| Error::Io {
        source,
        stage: "p7_runner_preflight_canonicalize_sdk_root",
    })?;
    p7_require_canonical_real_directory(&canonical_sdk_root)?;
    let runner_root = benchmark_root.join("runner");
    p7_require_canonical_real_directory(&runner_root)?;

    let mut session = P7ArtifactReadSession::default();
    let source = p7_release_gate_source_material_in_session(
        &canonical_sdk_root,
        &runner_root,
        &mut session,
        true,
    )?;
    let disk = p7_runner_disk_identity_for_release_sha_in_session(
        benchmark_root,
        &report.executable_sha256,
        &canonical_sdk_root,
        &runner_root,
        &source,
        &mut session,
    )?;
    if report.sdk_build_fingerprint != source.sdk_build_fingerprint
        || report.sdk_build_fingerprint != P7_TRUSTED_SDK_BUILD_FINGERPRINT
        || report.runner_build_fingerprint != disk.runner_build_fingerprint
        || report.runner_lock_fingerprint != disk.runner_lock_fingerprint
        || report.executable_sha256 != disk.executable_sha256
        || report.executable_canonical_path != disk.executable_canonical_path.to_string_lossy()
        || report.gate_attestation_sha256 != disk.gate_attestation_sha256
        || report.release_metadata_sha256 != disk.release_metadata_sha256
        || report.gate_source_fingerprint != disk.gate_source_fingerprint
        || report.gate_source_fingerprint != source.manifest.source_fingerprint
        || report.gate_ids != disk.gate_ids
    {
        return Err(p7_preflight_error(
            "P7 preflight report differs from the current governed release on disk",
        ));
    }

    let output = p7_run_retained_executable(
        &disk.executable_canonical_path,
        &["--print-build-identity"],
        "p7_runner_preflight_execute_identity",
    )?;
    if !output.status.success() {
        return Err(p7_preflight_error(
            "governed runner rejected --print-build-identity",
        ));
    }
    let embedded =
        serde_json::from_slice::<P7RunnerBuildIdentity>(&output.stdout).map_err(|source| {
            Error::Other {
                source: Box::new(source),
                stage: "p7_runner_preflight_parse_identity",
            }
        })?;
    if embedded.sdk_build_fingerprint != report.sdk_build_fingerprint
        || embedded.runner_build_fingerprint != report.runner_build_fingerprint
        || embedded.runner_lock_fingerprint != report.runner_lock_fingerprint
        || embedded.executable_sha256 != report.executable_sha256
        || embedded.build_profile != report.build_profile
    {
        return Err(p7_preflight_error(
            "P7 preflight report differs from the governed runner embedded identity",
        ));
    }
    session.verify_retained()?;
    Ok(())
}

pub fn verify_p7_maximum_rss_evidence(
    benchmark_root: &Path,
    run_id: &str,
) -> Result<P7MaximumRssEvidence> {
    Ok(verify_p7_maximum_rss_evidence_with_receipt(benchmark_root, run_id)?.0)
}

pub fn verify_p7_maximum_rss_evidence_with_receipt(
    benchmark_root: &Path,
    run_id: &str,
) -> Result<(P7MaximumRssEvidence, P7ArtifactLifecycleReceipt)> {
    let mut session = P7ArtifactReadSession::default();
    let verified =
        verify_p7_maximum_rss_evidence_in_session(benchmark_root, run_id, &mut session, None)?;
    session.verify_retained()?;
    let receipt = session.lifecycle_receipt("maximum_rss");
    Ok((verified.evidence, receipt))
}

pub(super) struct P7MaximumRssVerifiedMaterial {
    pub(super) evidence: P7MaximumRssEvidence,
    pub(super) runner_disk_identity: P7RunnerDiskIdentity,
}

pub(super) fn verify_p7_maximum_rss_evidence_in_session(
    benchmark_root: &Path,
    run_id: &str,
    session: &mut P7ArtifactReadSession,
    preflight_material: Option<(P7RunnerPreflightReport, String)>,
) -> Result<P7MaximumRssVerifiedMaterial> {
    if !p7_valid_run_id(run_id) {
        return Err(p7_provenance_error("invalid or missing P7 RSS run_id"));
    }
    let canonical_root = fs::canonicalize(benchmark_root).map_err(|source| Error::Io {
        source,
        stage: "p7_maximum_rss_canonicalize_benchmark_root",
    })?;
    if canonical_root != benchmark_root {
        return Err(p7_provenance_error(
            "P7 RSS benchmark root must be canonical",
        ));
    }
    p7_require_canonical_real_directory(&canonical_root)?;
    let cohort_dir = canonical_root.join("results/runs").join(run_id);
    let canonical_cohort = fs::canonicalize(&cohort_dir).map_err(|source| Error::Io {
        source,
        stage: "p7_maximum_rss_canonicalize_cohort",
    })?;
    if canonical_cohort != cohort_dir
        || canonical_cohort != canonical_root.join("results/runs").join(run_id)
        || !canonical_cohort.starts_with(&canonical_root)
    {
        return Err(p7_provenance_error(
            "P7 RSS cohort must not traverse symlinks",
        ));
    }
    p7_require_canonical_real_directory(&canonical_cohort)?;

    let dataset = p7_trusted_dataset(P7_MAXIMUM_RSS_SUITE)
        .ok_or_else(|| p7_provenance_error("trusted maximum RSS dataset is missing"))?;
    let data_dir = canonical_root.join("data");
    p7_require_canonical_real_directory(&data_dir)?;
    let dataset_path = data_dir.join(dataset.file_name);
    let preflight_path = cohort_dir.join("preflight-report.json");
    let measurement_path = cohort_dir.join(P7_MAXIMUM_RSS_MEASUREMENT_FILE_NAME);
    let runner_stdout_path = cohort_dir.join("runner.stdout.log");
    let runner_stderr_path = cohort_dir.join("runner.stderr.log");
    let detail_path = cohort_dir.join(format!("{P7_MAXIMUM_RSS_ARTIFACT_STEM}.jsonl"));
    let summary_path = cohort_dir.join(format!("{P7_MAXIMUM_RSS_ARTIFACT_STEM}.summary.json"));
    let (preflight, preflight_sha256) = match preflight_material {
        Some(material) => material,
        None => session.read_json::<P7RunnerPreflightReport>(
            &preflight_path,
            &cohort_dir,
            &canonical_root,
            None,
            P7ArtifactReadKind::Control,
            "p7_maximum_rss_parse_preflight",
        )?,
    };
    if preflight.run_id != run_id {
        return Err(p7_provenance_error(
            "P7 RSS preflight run_id differs from cohort",
        ));
    }
    let (measurement, measurement_sha256) = session.read_json::<P7MaximumRssMeasurementReport>(
        &measurement_path,
        &cohort_dir,
        &canonical_root,
        None,
        P7ArtifactReadKind::Control,
        "p7_maximum_rss_parse_measurement",
    )?;
    validate_p7_maximum_rss_measurement_contract(
        &measurement,
        &canonical_root,
        run_id,
        &preflight,
    )?;
    if measurement.runner_stdout.byte_len > P7_MAX_RSS_STDOUT_BYTES
        || measurement.runner_stderr.byte_len > P7_MAX_RSS_STDERR_BYTES
    {
        return Err(p7_provenance_error(
            "P7 RSS stdout or stderr exceeds its hard read budget",
        ));
    }

    let (expected_dataset, dataset_sha256, input_bytes) = session.read_with(
        &dataset_path,
        &data_dir,
        &canonical_root,
        Some(dataset.input_sha256),
        P7ArtifactReadKind::Dataset,
        |reader, _| load_p7_dataset_expectation(reader, dataset, 1),
    )?;
    if expected_dataset.input_sha256 != dataset_sha256 {
        return Err(p7_provenance_error(
            "trusted RSS dataset changed while being consumed",
        ));
    }
    let expected_question = expected_dataset
        .questions_by_shard
        .first()
        .and_then(|questions| questions.first())
        .cloned()
        .ok_or_else(|| p7_provenance_error("trusted RSS question is missing"))?;
    if expected_question.dataset_index != P7_MAXIMUM_RSS_DATASET_INDEX
        || expected_question.question_index != P7_MAXIMUM_RSS_QUESTION_INDEX
    {
        return Err(p7_provenance_error(
            "trusted RSS question coordinates drifted",
        ));
    }

    let (summary, summary_sha256) = session.read_json::<serde_json::Value>(
        &summary_path,
        &cohort_dir,
        &canonical_root,
        None,
        P7ArtifactReadKind::Summary,
        "p7_maximum_rss_parse_summary",
    )?;
    let producer = p7_parse_recorded_shard_producer(
        summary
            .get("producer")
            .ok_or_else(|| p7_provenance_error("P7 RSS summary producer is missing"))?,
    )?;

    let expected_detail_sha256 = producer.detail_sha256.clone();
    let (detail_aggregate, detail_sha256, _) = session.read_with(
        &detail_path,
        &cohort_dir,
        &canonical_root,
        Some(&expected_detail_sha256),
        P7ArtifactReadKind::Detail,
        |reader, _| {
            validate_p7_detail_file(
                reader,
                &expected_detail_sha256,
                P7DetailValidationContext {
                    suite: P7_MAXIMUM_RSS_SUITE,
                    run_id,
                    detail_schema_version: &producer.detail_schema_version,
                    expected_questions: std::slice::from_ref(&expected_question),
                    expected_samples: 1,
                },
                &mut BTreeSet::new(),
                &mut BTreeSet::new(),
            )
        },
    )?;

    validate_p7_maximum_rss_summary_contract(
        &summary,
        run_id,
        dataset,
        &dataset_path,
        input_bytes,
        &detail_path,
        &summary_path,
        &detail_sha256,
        &preflight,
    )?;
    validate_p7_shard_against_detail(&summary, &detail_aggregate)?;

    let (runner_stdout_sha256, runner_stdout_bytes) = session.read_raw(
        &runner_stdout_path,
        &cohort_dir,
        &canonical_root,
        Some(&measurement.runner_stdout.sha256),
        P7ArtifactReadKind::Control,
    )?;
    if runner_stdout_bytes == 0 {
        return Err(p7_provenance_error("P7 RSS runner stdout is empty"));
    }
    let runner_stdout_artifact = &session
        .retained
        .last()
        .ok_or_else(|| p7_provenance_error("P7 RSS stdout was not retained"))?
        .artifact;
    validate_p7_measured_artifact_identity(&measurement.runner_stdout, runner_stdout_artifact)?;
    let (runner_stderr_sha256, _) = session.read_raw(
        &runner_stderr_path,
        &cohort_dir,
        &canonical_root,
        Some(&measurement.runner_stderr.sha256),
        P7ArtifactReadKind::Control,
    )?;
    let runner_stderr_artifact = &session
        .retained
        .last()
        .ok_or_else(|| p7_provenance_error("P7 RSS stderr was not retained"))?
        .artifact;
    validate_p7_measured_artifact_identity(&measurement.runner_stderr, runner_stderr_artifact)?;
    let maximum_rss_bytes = measurement.maximum_rss_bytes;

    validate_p7_producer_preflight_header(run_id, &preflight)?;
    let runner_disk =
        p7_runner_producer_disk_identity_with_reads(&canonical_root, &preflight, session)?;
    validate_p7_preflight_against_disk(&preflight, &runner_disk)?;

    let evidence = P7MaximumRssEvidence {
        schema_version: P7_MAXIMUM_RSS_EVIDENCE_SCHEMA_VERSION.to_string(),
        completed: true,
        rss_gate_passed: maximum_rss_bytes <= P7_MAXIMUM_RSS_LIMIT_BYTES,
        run_id: run_id.to_string(),
        suite: P7_MAXIMUM_RSS_SUITE.to_string(),
        dataset_file: dataset.file_name.to_string(),
        dataset_sha256: expected_dataset.input_sha256,
        input_bytes,
        dataset_index: expected_question.dataset_index,
        question_index: expected_question.question_index,
        question_id: expected_question.question_id,
        question_sha256: format!(
            "{:x}",
            Sha256::digest(expected_question.question.as_bytes())
        ),
        maximum_rss_bytes,
        rss_limit_bytes: P7_MAXIMUM_RSS_LIMIT_BYTES,
        measurement_report_sha256: measurement_sha256,
        measurement_child_exit_status: measurement.child_exit_status,
        measurement_elapsed_millis: measurement.supervisor_receipt.elapsed_millis,
        supervisor_receipt: measurement.supervisor_receipt,
        measured_executable_canonical_path: measurement.child_executable_canonical_path,
        measured_executable_sha256: measurement.child_executable_sha256,
        preflight_report_sha256: preflight_sha256,
        runner_stdout_sha256,
        runner_stderr_sha256,
        detail_sha256,
        summary_sha256,
        preflight_validated_after_measurement: true,
        preflight,
    };
    Ok(P7MaximumRssVerifiedMaterial {
        evidence,
        runner_disk_identity: runner_disk,
    })
}

pub(super) struct P7WallCohortEvidenceMaterial {
    pub(super) preflight: P7RunnerPreflightReport,
    pub(super) preflight_sha256: String,
    pub(super) maximum_rss: P7MaximumRssEvidence,
    pub(super) maximum_rss_sha256: String,
    pub(super) runner_disk_identity: P7RunnerDiskIdentity,
}

pub(super) fn verify_p7_wall_cohort_evidence_in_session(
    benchmark_root: &Path,
    cohort_dir: &Path,
    run_id: &str,
    preflight_report_path: &Path,
    maximum_rss_report_path: &Path,
    session: &mut P7ArtifactReadSession,
) -> Result<P7WallCohortEvidenceMaterial> {
    if !p7_valid_run_id(run_id) {
        return Err(p7_provenance_error("invalid or missing P7 wall run_id"));
    }
    p7_require_canonical_real_directory(benchmark_root)?;
    p7_require_canonical_real_directory(cohort_dir)?;
    let expected_cohort = benchmark_root.join("results/runs").join(run_id);
    if cohort_dir != expected_cohort || !cohort_dir.starts_with(benchmark_root) {
        return Err(p7_provenance_error(
            "P7 wall cohort escaped the canonical benchmark root",
        ));
    }
    let expected_preflight = cohort_dir.join("preflight-report.json");
    let expected_maximum_rss = cohort_dir.join(P7_MAXIMUM_RSS_REPORT_FILE_NAME);
    if preflight_report_path != expected_preflight
        || maximum_rss_report_path != expected_maximum_rss
    {
        return Err(p7_provenance_error(
            "P7 wall evidence paths differ from the fixed cohort contract",
        ));
    }

    let (preflight, preflight_sha256) = session.read_json::<P7RunnerPreflightReport>(
        preflight_report_path,
        cohort_dir,
        benchmark_root,
        None,
        P7ArtifactReadKind::Control,
        "p7_wall_parse_preflight_report",
    )?;
    let (maximum_rss, maximum_rss_sha256) = session.read_json::<P7MaximumRssEvidence>(
        maximum_rss_report_path,
        cohort_dir,
        benchmark_root,
        None,
        P7ArtifactReadKind::Control,
        "p7_wall_parse_maximum_rss_report",
    )?;
    let fresh_maximum_rss = verify_p7_maximum_rss_evidence_in_session(
        benchmark_root,
        run_id,
        session,
        Some((preflight.clone(), preflight_sha256.clone())),
    )?;
    if maximum_rss != fresh_maximum_rss.evidence {
        return Err(p7_provenance_error(
            "P7 wall maximum RSS report differs from current evidence",
        ));
    }
    Ok(P7WallCohortEvidenceMaterial {
        preflight,
        preflight_sha256,
        maximum_rss,
        maximum_rss_sha256,
        runner_disk_identity: fresh_maximum_rss.runner_disk_identity,
    })
}

pub fn verify_p7_wall_cohort_evidence_with_receipt(
    benchmark_root: &Path,
    run_id: &str,
) -> Result<(P7VerifiedWallCohortEvidence, P7ArtifactLifecycleReceipt)> {
    let canonical_root = fs::canonicalize(benchmark_root).map_err(|source| Error::Io {
        source,
        stage: "p7_wall_evidence_canonicalize_root",
    })?;
    if canonical_root != benchmark_root {
        return Err(p7_provenance_error(
            "P7 wall evidence benchmark root must be canonical",
        ));
    }
    let cohort_dir = canonical_root.join("results/runs").join(run_id);
    let preflight_path = cohort_dir.join("preflight-report.json");
    let maximum_rss_path = cohort_dir.join(P7_MAXIMUM_RSS_REPORT_FILE_NAME);
    let mut session = P7ArtifactReadSession::default();
    let material = verify_p7_wall_cohort_evidence_in_session(
        &canonical_root,
        &cohort_dir,
        run_id,
        &preflight_path,
        &maximum_rss_path,
        &mut session,
    )?;
    session.verify_retained()?;
    let receipt = session.lifecycle_receipt("wall_cohort_evidence");
    Ok((
        P7VerifiedWallCohortEvidence {
            preflight: material.preflight,
            preflight_sha256: material.preflight_sha256,
            maximum_rss: material.maximum_rss,
            maximum_rss_sha256: material.maximum_rss_sha256,
        },
        receipt,
    ))
}

pub fn verify_p7_cohort_admission(
    benchmark_root: &Path,
    run_id: &str,
) -> Result<(P7CohortAdmission, String)> {
    let (admission, digest, _) = verify_p7_cohort_admission_with_receipt(benchmark_root, run_id)?;
    Ok((admission, digest))
}

pub fn verify_p7_cohort_admission_with_receipt(
    benchmark_root: &Path,
    run_id: &str,
) -> Result<(P7CohortAdmission, String, P7ArtifactLifecycleReceipt)> {
    let mut session = P7ArtifactReadSession::default();
    let (admission, digest) =
        verify_p7_cohort_admission_in_session(benchmark_root, run_id, &mut session)?;
    session.verify_retained()?;
    let receipt = session.lifecycle_receipt("cohort_admission");
    Ok((admission, digest, receipt))
}

pub(super) fn verify_p7_cohort_admission_in_session(
    benchmark_root: &Path,
    run_id: &str,
    session: &mut P7ArtifactReadSession,
) -> Result<(P7CohortAdmission, String)> {
    if !p7_valid_run_id(run_id) {
        return Err(p7_provenance_error("invalid P7 cohort admission run_id"));
    }
    let canonical_root = fs::canonicalize(benchmark_root).map_err(|source| Error::Io {
        source,
        stage: "p7_admission_canonicalize_benchmark_root",
    })?;
    if canonical_root != benchmark_root {
        return Err(p7_provenance_error(
            "P7 admission benchmark root must be canonical",
        ));
    }
    let cohort_dir = canonical_root.join("results/runs").join(run_id);
    p7_require_canonical_real_directory(&cohort_dir)?;
    let preflight_path = cohort_dir.join("preflight-report.json");
    let maximum_rss_path = cohort_dir.join(P7_MAXIMUM_RSS_REPORT_FILE_NAME);
    let cohort = verify_p7_wall_cohort_evidence_in_session(
        &canonical_root,
        &cohort_dir,
        run_id,
        &preflight_path,
        &maximum_rss_path,
        session,
    )?;
    if !cohort.maximum_rss.rss_gate_passed {
        return Err(p7_provenance_error(
            "P7 cohort admission requires a passing maximum RSS gate",
        ));
    }

    let admission_path = cohort_dir.join(P7_COHORT_ADMISSION_FILE_NAME);
    let (admission, admission_sha256) = session.read_json::<P7CohortAdmission>(
        &admission_path,
        &cohort_dir,
        &canonical_root,
        None,
        P7ArtifactReadKind::Control,
        "p7_admission_parse",
    )?;
    validate_p7_cohort_admission_contract(
        &admission,
        run_id,
        &cohort.preflight_sha256,
        &cohort.maximum_rss_sha256,
        &cohort.preflight.published_release_identity(),
    )?;
    Ok((admission, admission_sha256))
}
