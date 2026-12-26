use super::*;

pub fn bind_p7_verifier_identity(
    report: &mut W4ExternalNoisyWallReport,
    summaries: &[W4ExternalNoisyBenchmarkSummary],
    verifier: P7VerifierIdentity,
) {
    report.verification_receipt = p7_verification_receipt(summaries, &verifier);
    report.verifier_identity = verifier;
}

pub(super) fn p7_producer_identity(provenance: &P7MergedProvenance) -> Option<P7ProducerIdentity> {
    provenance.producer_identity.parse().ok()
}

pub(super) fn p7_json_digest(value: &impl Serialize) -> Option<String> {
    serde_json::to_vec(value)
        .ok()
        .map(|bytes| format!("{:x}", Sha256::digest(bytes)))
}

pub(super) fn p7_detail_schema_supported(schema_version: &str) -> bool {
    matches!(schema_version, P7_DETAIL_SCHEMA_VERSION)
}

pub(super) fn p7_producer_identities(
    summaries: &[W4ExternalNoisyBenchmarkSummary],
) -> Vec<P7ProducerIdentity> {
    let mut identities = summaries
        .iter()
        .filter_map(|summary| summary.p7_provenance.as_ref())
        .filter_map(p7_producer_identity)
        .collect::<Vec<_>>();
    identities.sort_by(|left, right| {
        (&left.input_sha256, &left.executable_sha256)
            .cmp(&(&right.input_sha256, &right.executable_sha256))
    });
    identities.dedup();
    identities
}

pub(super) fn p7_verifier_identity(
    operator_build_fingerprint: &str,
    operator_executable_sha256: &str,
    build_profile: &str,
    mut build_features: Vec<String>,
    release_manifest_sha256: &str,
    source_anchor_sha256: &str,
) -> P7VerifierIdentity {
    build_features.sort();
    build_features.dedup();
    let mut identity = P7VerifierIdentity {
        schema_version: P7_VERIFIER_IDENTITY_SCHEMA_VERSION.to_string(),
        operator_build_fingerprint: operator_build_fingerprint.to_string(),
        operator_executable_sha256: operator_executable_sha256.to_string(),
        build_profile: build_profile.to_string(),
        build_features,
        release_manifest_sha256: release_manifest_sha256.to_string(),
        source_anchor_sha256: source_anchor_sha256.to_string(),
        verification_policy_contract: P7_VERIFICATION_POLICY_CONTRACT.to_string(),
        verification_schema_version: P7_VERIFICATION_RECEIPT_SCHEMA_VERSION.to_string(),
        verifier_digest: String::new(),
    };
    identity.verifier_digest = p7_json_digest(&identity).unwrap_or_default();
    identity
}

pub(super) fn p7_operator_build_features() -> Vec<String> {
    P7_OPERATOR_BUILD_FEATURES
        .split(',')
        .filter(|feature| !feature.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn attest_p7_current_verifier_execution() -> Result<P7VerifierExecutionAuthority> {
    let mut process_authority =
        crate::p7_secure_fs::P7ProcessExecutionAuthority::claim().map_err(|source| Error::Io {
            source,
            stage: "p7_verifier_attest_inherited_execution_authority",
        })?;
    let current_executable = process_authority.locator().to_path_buf();
    p7_require_workspace_build_source_attestation()?;
    process_authority
        .verify_retained()
        .map_err(|source| Error::Io {
            source,
            stage: "p7_verifier_bind_execution_to_release_locator",
        })?;
    let execution_identity = process_authority.execution_identity().clone();
    let mut session = P7ArtifactReadSession::default();
    let identity = p7_verifier_identity_for_executable_with_session(
        &current_executable,
        P7VerifierExecutableEvidence::SealedExecution(execution_identity.clone()),
        &mut session,
    )?;
    if identity.operator_executable_sha256 != execution_identity.sha256 {
        return Err(p7_provenance_error(
            "P7 verifier executable differs from its launcher-issued SHA256",
        ));
    }
    session.verify_retained()?;
    Ok(P7VerifierExecutionAuthority {
        identity,
        process_authority,
        release_session: session,
    })
}

pub fn verify_p7_verifier_release_manifest_with_receipt(
    verifier_executable: &Path,
) -> Result<(P7VerifierIdentity, P7ArtifactLifecycleReceipt)> {
    p7_require_workspace_build_source_attestation()?;
    let retained = crate::p7_secure_fs::P7RetainedFile::open_executable(verifier_executable)
        .map_err(|source| Error::Io {
            source,
            stage: "p7_verifier_retain_release_executable",
        })?;
    let mut session = P7ArtifactReadSession::default();
    let identity = p7_verifier_identity_for_executable_with_session(
        verifier_executable,
        P7VerifierExecutableEvidence::RetainedRelease,
        &mut session,
    )?;
    retained.verify_unchanged().map_err(|source| Error::Io {
        source,
        stage: "p7_verifier_recheck_release_executable",
    })?;
    session.verify_retained()?;
    let receipt = session.lifecycle_receipt("verifier_release_manifest");
    Ok((identity, receipt))
}

pub fn publish_p7_verifier_release(
    benchmark_root: &Path,
) -> Result<P7VerifierReleasePublishReport> {
    let mut execution_authority = crate::p7_secure_fs::P7ProcessExecutionAuthority::claim()
        .map_err(|source| Error::Io {
            source,
            stage: "p7_verifier_publish_attest_execution_authority",
        })?;
    let verifier_executable = execution_authority.locator().to_path_buf();
    p7_require_workspace_build_source_attestation()?;
    p7_require_canonical_real_directory(benchmark_root)?;
    if P7_OPERATOR_BUILD_PROFILE != "release" {
        return Err(p7_provenance_error(
            "P7 verifier publisher requires a release-profile executable",
        ));
    }
    let executable_name = verifier_executable
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| p7_provenance_error("P7 verifier executable name is not UTF-8"))?
        .to_string();
    let mut transaction = execution_authority
        .begin_verifier_release(benchmark_root)
        .map_err(|source| Error::Io {
            source,
            stage: "p7_verifier_publish_begin_authority_bound_release",
        })?;
    let releases_path = transaction.releases_path().to_path_buf();
    if releases_path != benchmark_root.join(P7_VERIFIER_RELEASES_DIR) {
        return Err(p7_provenance_error(
            "P7 verifier release owner escaped the canonical benchmark root",
        ));
    }
    let publish = (|| -> Result<P7VerifierReleasePublishReport> {
        let executable_identity = transaction
            .copy_execution(&executable_name, 0o555)
            .map_err(|source| Error::Io {
                source,
                stage: "p7_verifier_publish_copy_authority_execution",
            })?;

        let mut build_features = p7_operator_build_features();
        build_features.sort();
        build_features.dedup();
        let manifest = P7VerifierReleaseManifest {
            schema_version: P7_VERIFIER_RELEASE_MANIFEST_SCHEMA_VERSION.to_string(),
            executable_file_name: executable_name.clone(),
            executable_sha256: executable_identity.sha256.clone(),
            build_profile: P7_OPERATOR_BUILD_PROFILE.to_string(),
            build_features,
            verification_policy_contract: P7_VERIFICATION_POLICY_CONTRACT.to_string(),
            verification_schema_version: P7_VERIFICATION_RECEIPT_SCHEMA_VERSION.to_string(),
            source_anchor_sha256: P7_EMBEDDED_OPERATOR_BUILD_FINGERPRINT.to_string(),
            frozen_anchor_sha256: P7_FROZEN_ANCHOR_SHA256.to_string(),
            anchor_generator_receipt_sha256: P7_FROZEN_ANCHOR_GENERATOR_RECEIPT_SHA256.to_string(),
        };
        let mut manifest_bytes =
            serde_json::to_vec_pretty(&manifest).map_err(|source| Error::Other {
                source: Box::new(source),
                stage: "p7_verifier_publish_serialize_manifest",
            })?;
        manifest_bytes.push(b'\n');
        let manifest_sha256 = format!("{:x}", Sha256::digest(&manifest_bytes));
        transaction
            .publish_immutable_bytes(
                &manifest_bytes,
                ".verifier-release-manifest.tmp",
                P7_VERIFIER_RELEASE_MANIFEST_FILE_NAME,
            )
            .map_err(|source| Error::Io {
                source,
                stage: "p7_verifier_publish_manifest",
            })?;

        let release_path = releases_path.join(&executable_identity.sha256);
        let final_executable = release_path.join(&executable_name);
        let reused_identical = match transaction.install(&executable_identity.sha256) {
            Ok(()) => false,
            Err(source)
                if source.cleanup_permitted()
                    && source.kind() == std::io::ErrorKind::AlreadyExists =>
            {
                transaction
                    .cleanup_uncommitted()
                    .map_err(|source| Error::Io {
                        source,
                        stage: "p7_verifier_publish_cleanup_reused_staging",
                    })?;
                true
            }
            Err(source) => {
                return Err(Error::Io {
                    source: source.into_inner(),
                    stage: "p7_verifier_publish_install_release",
                });
            }
        };
        let (published_identity, receipt) =
            verify_p7_verifier_release_manifest_with_receipt(&final_executable)?;
        if published_identity.operator_executable_sha256 != executable_identity.sha256
            || published_identity.release_manifest_sha256 != manifest_sha256
        {
            return Err(p7_provenance_error(
                "P7 existing verifier release differs from the staged content address",
            ));
        }
        if receipt.artifact_bytes_read == 0 {
            return Err(p7_provenance_error(
                "P7 verifier release verification read no artifact bytes",
            ));
        }
        Ok(P7VerifierReleasePublishReport {
            executable_canonical_path: final_executable,
            executable_sha256: executable_identity.sha256,
            manifest_sha256,
            reused_identical,
        })
    })();
    if publish.is_err() && !transaction.committed() {
        let _ = transaction.cleanup_uncommitted();
    }
    publish
}

pub(super) fn p7_require_workspace_build_source_attestation() -> Result<()> {
    p7_validate_build_source_attestation(P7_BUILD_SOURCE_ATTESTATION)
}

pub(super) fn p7_validate_build_source_attestation(attestation: &str) -> Result<()> {
    if attestation != P7_WORKSPACE_BUILD_SOURCE_ATTESTATION {
        return Err(p7_provenance_error(
            "P7 verifier release identity requires an attested workspace source build",
        ));
    }
    Ok(())
}

pub(super) enum P7VerifierExecutableEvidence {
    RetainedRelease,
    SealedExecution(crate::p7_secure_fs::P7ContentIdentity),
}

pub(super) fn p7_verifier_identity_for_executable_with_session(
    current_executable: &Path,
    executable_evidence: P7VerifierExecutableEvidence,
    session: &mut P7ArtifactReadSession,
) -> Result<P7VerifierIdentity> {
    if !current_executable.is_absolute() {
        return Err(p7_provenance_error(
            "P7 verifier executable locator must be absolute",
        ));
    }
    let parent = current_executable
        .parent()
        .ok_or_else(|| p7_provenance_error("P7 operator executable has no owner directory"))?;
    let root = current_executable
        .ancestors()
        .last()
        .ok_or_else(|| p7_provenance_error("P7 operator executable has no filesystem root"))?;
    if fs::canonicalize(parent).map_err(|source| Error::Io {
        source,
        stage: "p7_operator_canonicalize_release_owner",
    })? != parent
    {
        return Err(p7_provenance_error(
            "P7 verifier release owner must be canonical",
        ));
    }
    let executable_sha256 = match executable_evidence {
        P7VerifierExecutableEvidence::RetainedRelease => {
            session
                .read_raw(
                    current_executable,
                    parent,
                    root,
                    None,
                    P7ArtifactReadKind::Operator,
                )?
                .0
        }
        P7VerifierExecutableEvidence::SealedExecution(identity) => {
            if identity.byte_len == 0 || !is_sha256(&identity.sha256) {
                return Err(p7_provenance_error(
                    "P7 sealed verifier execution identity is invalid",
                ));
            }
            identity.sha256
        }
    };
    let manifest_path = parent.join(P7_VERIFIER_RELEASE_MANIFEST_FILE_NAME);
    let (manifest, release_manifest_sha256) = session.read_json::<P7VerifierReleaseManifest>(
        &manifest_path,
        parent,
        root,
        None,
        P7ArtifactReadKind::Control,
        "p7_verifier_release_manifest_parse",
    )?;
    let executable_file_name = current_executable
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| p7_provenance_error("P7 verifier executable name is not UTF-8"))?;
    let content_address = parent
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| p7_provenance_error("P7 verifier release owner has no content address"))?;
    let mut expected_features = p7_operator_build_features();
    expected_features.sort();
    p7_validate_verifier_release_manifest(
        &manifest,
        executable_file_name,
        &executable_sha256,
        content_address,
        P7_OPERATOR_BUILD_PROFILE,
        &expected_features,
        P7_EMBEDDED_OPERATOR_BUILD_FINGERPRINT,
        &release_manifest_sha256,
    )?;
    Ok(p7_verifier_identity(
        P7_EMBEDDED_OPERATOR_BUILD_FINGERPRINT,
        &executable_sha256,
        &manifest.build_profile,
        manifest.build_features,
        &release_manifest_sha256,
        &manifest.source_anchor_sha256,
    ))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn p7_validate_verifier_release_manifest(
    manifest: &P7VerifierReleaseManifest,
    executable_file_name: &str,
    executable_sha256: &str,
    content_address: &str,
    embedded_build_profile: &str,
    expected_features: &[String],
    embedded_source_anchor: &str,
    release_manifest_sha256: &str,
) -> Result<()> {
    if manifest.schema_version != P7_VERIFIER_RELEASE_MANIFEST_SCHEMA_VERSION
        || manifest.executable_file_name != executable_file_name
        || manifest.executable_sha256 != executable_sha256
        || manifest.build_profile != "release"
        || embedded_build_profile != "release"
        || manifest.build_features != expected_features
        || manifest.verification_policy_contract != P7_VERIFICATION_POLICY_CONTRACT
        || manifest.verification_schema_version != P7_VERIFICATION_RECEIPT_SCHEMA_VERSION
        || manifest.source_anchor_sha256 != embedded_source_anchor
        || manifest.frozen_anchor_sha256 != P7_FROZEN_ANCHOR_SHA256
        || manifest.anchor_generator_receipt_sha256 != P7_FROZEN_ANCHOR_GENERATOR_RECEIPT_SHA256
        || !is_sha256(&manifest.frozen_anchor_sha256)
        || !is_sha256(&manifest.anchor_generator_receipt_sha256)
        || content_address != executable_sha256
        || !is_sha256(release_manifest_sha256)
    {
        return Err(p7_provenance_error(
            "P7 verifier release manifest, executable, profile, features, policy, or source anchor mismatch",
        ));
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn p7_current_verifier_identity() -> P7VerifierIdentity {
    p7_verifier_identity(
        &"a".repeat(64),
        &"b".repeat(64),
        "release",
        Vec::new(),
        &"c".repeat(64),
        &"a".repeat(64),
    )
}

pub(super) fn p7_verifier_identity_is_valid(identity: &P7VerifierIdentity) -> bool {
    identity.schema_version == P7_VERIFIER_IDENTITY_SCHEMA_VERSION
        && identity.verification_policy_contract == P7_VERIFICATION_POLICY_CONTRACT
        && identity.verification_schema_version == P7_VERIFICATION_RECEIPT_SCHEMA_VERSION
        && is_sha256(&identity.operator_build_fingerprint)
        && is_sha256(&identity.operator_executable_sha256)
        && identity.build_profile == "release"
        && is_sha256(&identity.release_manifest_sha256)
        && is_sha256(&identity.source_anchor_sha256)
        && identity.source_anchor_sha256 == identity.operator_build_fingerprint
        && identity
            .build_features
            .windows(2)
            .all(|features| features[0] < features[1])
        && is_sha256(&identity.verifier_digest)
        && p7_json_digest(&P7VerifierIdentity {
            verifier_digest: String::new(),
            ..identity.clone()
        })
        .as_deref()
            == Some(identity.verifier_digest.as_str())
}

pub(super) fn p7_verification_receipt(
    summaries: &[W4ExternalNoisyBenchmarkSummary],
    verifier: &P7VerifierIdentity,
) -> Option<P7VerificationReceipt> {
    if summaries.is_empty()
        || summaries.iter().any(|summary| {
            !summary.operator_content_hash_verified
                || summary.producer_identity_digest.is_none()
                || summary.summary_sha256.is_none()
        })
    {
        return None;
    }
    let mut cohort_entries = summaries
        .iter()
        .map(|summary| {
            (
                summary.suite.clone(),
                summary.summary_sha256.clone().unwrap_or_default(),
                summary.producer_identity_digest.clone().unwrap_or_default(),
                summary
                    .p7_provenance
                    .as_ref()
                    .map(|provenance| provenance.merged_detail_sha256.clone())
                    .unwrap_or_default(),
            )
        })
        .collect::<Vec<_>>();
    cohort_entries.sort();
    p7_verification_receipt_for_cohort_entries(&cohort_entries, verifier)
}

pub(super) fn p7_verification_receipt_for_cohort_entries(
    cohort_entries: &[(String, String, String, String)],
    verifier: &P7VerifierIdentity,
) -> Option<P7VerificationReceipt> {
    if !p7_verifier_identity_is_valid(verifier) {
        return None;
    }
    let cohort_digest = p7_json_digest(&cohort_entries)?;
    let verifier_digest = verifier.verifier_digest.clone();
    let receipt_digest = p7_json_digest(&(
        P7_VERIFICATION_RECEIPT_SCHEMA_VERSION,
        cohort_digest.as_str(),
        verifier_digest.as_str(),
    ))?;
    Some(P7VerificationReceipt {
        schema_version: P7_VERIFICATION_RECEIPT_SCHEMA_VERSION.to_string(),
        cohort_digest,
        verifier_digest,
        receipt_digest,
    })
}

pub fn attach_p7_soul_regression_gate(
    report: &mut W4ExternalNoisyWallReport,
    soul_gate: P7SoulRegressionGateReport,
) {
    report
        .blocked_reasons
        .retain(|reason| reason != "p7_soul_regression_gate_missing");
    if !soul_gate.passed {
        report
            .blocked_reasons
            .push("p7_soul_regression_gate_failed".to_string());
    }
    report.p7_soul_regression_gate = soul_gate;
    report.blocked_reasons.sort();
    report.blocked_reasons.dedup();
    report.benchmark_gate_passed = report.blocked_reasons.iter().all(|reason| {
        matches!(
            reason.as_str(),
            "p7_runner_preflight_missing" | "p7_maximum_rss_evidence_missing"
        )
    });
}

pub fn attach_p7_verifier_performance(
    report: &mut W4ExternalNoisyWallReport,
    performance: P7VerifierPerformanceReport,
) {
    report.verifier_performance = performance;
    report
        .blocked_reasons
        .retain(|reason| reason != "p7_verifier_performance_gate_failed");
    if !report.verifier_performance.passed {
        report
            .blocked_reasons
            .push("p7_verifier_performance_gate_failed".to_string());
    }
    report.blocked_reasons.sort();
    report.blocked_reasons.dedup();
}

pub fn run_p7_soul_regression_gate(sdk_root: &Path) -> Result<P7SoulRegressionGateReport> {
    let contracts: [(&str, &str, &[&str]); 4] = [
        (
            "inspect",
            "runtime::soul_kernel::tests::inspect_marks_bootstrap_empty_when_no_kernel_assets_exist",
            &[
                "test",
                "--release",
                "--locked",
                "--no-default-features",
                "-p",
                "bm-core",
                "runtime::soul_kernel::tests::inspect_marks_bootstrap_empty_when_no_kernel_assets_exist",
                "--",
                "--exact",
            ],
        ),
        (
            "continuity",
            "runtime::soul_kernel::tests::restore_runtime_bundle_repairs_missing_core_and_continuity",
            &[
                "test",
                "--release",
                "--locked",
                "--no-default-features",
                "-p",
                "bm-core",
                "runtime::soul_kernel::tests::restore_runtime_bundle_repairs_missing_core_and_continuity",
                "--",
                "--exact",
            ],
        ),
        (
            "recovery",
            "runtime_lifecycle_inspect_recover_and_close_are_sdk_level_operations",
            &[
                "test",
                "--release",
                "--locked",
                "--no-default-features",
                "--features",
                "nonproduction-replay-harness",
                "-p",
                "bm-sdk",
                "--test",
                "runtime_lifecycle_contract",
                "runtime_lifecycle_inspect_recover_and_close_are_sdk_level_operations",
                "--",
                "--exact",
            ],
        ),
        (
            "revision",
            "runtime_recover_commits_bundle_owner_facet_soul_and_lifecycle_atomically",
            &[
                "test",
                "--release",
                "--locked",
                "--no-default-features",
                "--features",
                "nonproduction-replay-harness",
                "-p",
                "bm-sdk",
                "--test",
                "runtime_lifecycle_contract",
                "runtime_recover_commits_bundle_owner_facet_soul_and_lifecycle_atomically",
                "--",
                "--exact",
            ],
        ),
    ];
    let mut receipts = Vec::with_capacity(contracts.len());
    let mut passed = BTreeMap::new();
    for (contract, exact_test_name, args) in contracts {
        let output = p7_run_supervised(
            Command::new("cargo").args(args).current_dir(sdk_root),
            Duration::from_secs(30 * 60),
            "p7_soul_regression_gate_execute",
        )?;
        let exit_code = output.status.code().unwrap_or(-1);
        passed.insert(
            contract,
            p7_exact_test_contract_passed(&output, exact_test_name),
        );
        receipts.push(P7SoulRegressionCommandReceipt {
            contract: contract.to_string(),
            argv: std::iter::once("cargo".to_string())
                .chain(args.iter().map(|arg| (*arg).to_string()))
                .collect(),
            exit_code,
            stdout_sha256: format!("{:x}", Sha256::digest(&output.stdout)),
            stderr_sha256: format!("{:x}", Sha256::digest(&output.stderr)),
        });
    }
    let inspect_contract_passed = passed.get("inspect").copied().unwrap_or(false);
    let continuity_contract_passed = passed.get("continuity").copied().unwrap_or(false);
    let recovery_contract_passed = passed.get("recovery").copied().unwrap_or(false);
    let revision_contract_passed = passed.get("revision").copied().unwrap_or(false);
    let mut blocked_reasons = Vec::new();
    for (name, value) in [
        ("inspect", inspect_contract_passed),
        ("continuity", continuity_contract_passed),
        ("recovery", recovery_contract_passed),
        ("revision", revision_contract_passed),
    ] {
        if !value {
            blocked_reasons.push(format!("soul_{name}_contract_failed"));
        }
    }
    Ok(P7SoulRegressionGateReport {
        schema_version: P7_SOUL_REGRESSION_GATE_SCHEMA_VERSION.to_string(),
        inspect_contract_passed,
        continuity_contract_passed,
        recovery_contract_passed,
        revision_contract_passed,
        command_receipts: receipts,
        passed: blocked_reasons.is_empty(),
        blocked_reasons,
    })
}

pub(super) fn p7_exact_test_contract_passed(
    output: &crate::p7_process::P7ProcessOutput,
    exact_test_name: &str,
) -> bool {
    output.succeeded() && p7_exact_test_stdout_passed(&output.stdout, exact_test_name)
}

pub(super) fn p7_exact_test_stdout_passed(stdout: &[u8], exact_test_name: &str) -> bool {
    let stdout = String::from_utf8_lossy(stdout);
    stdout
        .lines()
        .any(|line| line == format!("test {exact_test_name} ... ok"))
        && stdout
            .lines()
            .any(|line| line.starts_with("test result: ok. 1 passed; 0 failed;"))
}

pub(super) fn p7_run_supervised(
    command: &mut Command,
    timeout: Duration,
    stage: &'static str,
) -> Result<crate::p7_process::P7ProcessOutput> {
    let output = run_p7_bounded_command(
        command,
        P7ProcessLimits {
            stdout_bytes: P7_PROCESS_STDOUT_CAP_BYTES,
            stderr_bytes: P7_PROCESS_STDERR_CAP_BYTES,
            total_bytes: P7_PROCESS_TOTAL_CAP_BYTES,
            timeout,
        },
    )
    .map_err(|source| Error::Io { source, stage })?;
    if output.termination != P7ProcessTermination::Exited {
        return Err(p7_provenance_error(
            "P7 supervised child exceeded its output or time budget",
        ));
    }
    Ok(output)
}

pub(super) fn p7_run_retained_executable(
    executable: &Path,
    args: &[&str],
    stage: &'static str,
) -> Result<crate::p7_process::P7ProcessOutput> {
    let output = run_p7_bounded_retained_executable(
        executable,
        args,
        P7ProcessLimits {
            stdout_bytes: P7_MAX_CONTROL_JSON_BYTES,
            stderr_bytes: P7_MAX_CONTROL_JSON_BYTES,
            total_bytes: P7_MAX_CONTROL_JSON_BYTES,
            timeout: Duration::from_secs(5 * 60),
        },
    )
    .map_err(|source| Error::Io { source, stage })?;
    if output.termination != P7ProcessTermination::Exited {
        return Err(p7_preflight_error(
            "P7 retained executable exceeded its output or time budget",
        ));
    }
    Ok(output)
}

pub fn finalize_w4_external_noisy_release_report(
    mut report: W4ExternalNoisyWallReport,
    preflight: P7RunnerPreflightReport,
    maximum_rss: P7MaximumRssEvidence,
) -> Result<W4ExternalNoisyWallReport> {
    let run_id = report
        .run_id
        .as_deref()
        .ok_or_else(|| p7_provenance_error("P7 wall report has no run_id"))?;
    let trusted_dataset = p7_trusted_dataset(P7_MAXIMUM_RSS_SUITE)
        .ok_or_else(|| p7_provenance_error("trusted maximum RSS dataset is missing"))?;
    if preflight.schema_version != P7_RUNNER_PREFLIGHT_SCHEMA_VERSION
        || preflight.run_id != run_id
        || !is_sha256(&preflight.gate_attestation_sha256)
        || !is_sha256(&preflight.release_metadata_sha256)
        || !is_sha256(&preflight.gate_source_fingerprint)
        || preflight.gate_ids != P7_REQUIRED_RELEASE_GATE_IDS.map(str::to_string).to_vec()
        || maximum_rss.run_id != run_id
        || maximum_rss.preflight != preflight
        || maximum_rss.schema_version != P7_MAXIMUM_RSS_EVIDENCE_SCHEMA_VERSION
        || !maximum_rss.completed
        || maximum_rss.suite != P7_MAXIMUM_RSS_SUITE
        || maximum_rss.dataset_file != trusted_dataset.file_name
        || maximum_rss.dataset_sha256 != trusted_dataset.input_sha256
        || maximum_rss.dataset_index != P7_MAXIMUM_RSS_DATASET_INDEX
        || maximum_rss.question_index != P7_MAXIMUM_RSS_QUESTION_INDEX
        || maximum_rss.rss_limit_bytes != P7_MAXIMUM_RSS_LIMIT_BYTES
        || maximum_rss.rss_gate_passed
            != (maximum_rss.maximum_rss_bytes <= maximum_rss.rss_limit_bytes)
        || maximum_rss.measurement_child_exit_status != 0
        || maximum_rss.measurement_elapsed_millis == 0
        || maximum_rss.supervisor_receipt.schema_version != "p7_sealed_process_receipt_v1"
        || maximum_rss.supervisor_receipt.maximum_rss_bytes != maximum_rss.maximum_rss_bytes
        || maximum_rss
            .supervisor_receipt
            .sealed_executable_sha256
            .as_deref()
            != Some(maximum_rss.measured_executable_sha256.as_str())
        || maximum_rss.measured_executable_canonical_path != preflight.executable_canonical_path
        || maximum_rss.measured_executable_sha256 != preflight.executable_sha256
        || ![
            maximum_rss.question_sha256.as_str(),
            maximum_rss.measurement_report_sha256.as_str(),
            maximum_rss.measured_executable_sha256.as_str(),
            maximum_rss.preflight_report_sha256.as_str(),
            maximum_rss.runner_stdout_sha256.as_str(),
            maximum_rss.runner_stderr_sha256.as_str(),
            maximum_rss.detail_sha256.as_str(),
            maximum_rss.summary_sha256.as_str(),
        ]
        .into_iter()
        .all(is_sha256)
        || !maximum_rss.preflight_validated_after_measurement
    {
        return Err(p7_provenance_error(
            "maximum RSS evidence is not bound to the P7 release cohort",
        ));
    }
    report.blocked_reasons.retain(|reason| {
        reason != "p7_runner_preflight_missing" && reason != "p7_maximum_rss_evidence_missing"
    });
    if !report.benchmark_gate_passed && report.blocked_reasons.is_empty() {
        report
            .blocked_reasons
            .push("p7_benchmark_gate_failed".to_string());
    }
    report.p7_preflight = Some(preflight);
    report.p7_maximum_rss_attached = true;
    report.p7_maximum_rss_within_limit = maximum_rss.rss_gate_passed;
    if !maximum_rss.rss_gate_passed {
        report
            .blocked_reasons
            .push("p7_maximum_rss_limit_exceeded".to_string());
    }
    report.p7_maximum_rss = Some(maximum_rss);
    if !report.p7_soul_regression_gate.passed {
        report
            .blocked_reasons
            .push("p7_soul_regression_gate_failed".to_string());
    }
    if report.verification_receipt.is_none() {
        report
            .blocked_reasons
            .push("p7_verification_receipt_missing".to_string());
    }
    if !report.verifier_performance.passed {
        report
            .blocked_reasons
            .push("p7_verifier_performance_gate_failed".to_string());
    }
    report.blocked_reasons.sort();
    report.blocked_reasons.dedup();
    report.release_gate_passed = report.benchmark_gate_passed && report.blocked_reasons.is_empty();
    Ok(report)
}

pub fn w4_external_noisy_summary_with_provenance(
    summary_json: &str,
) -> Result<W4ExternalNoisyBenchmarkSummary> {
    let mut summary = serde_json::from_str::<W4ExternalNoisyBenchmarkSummary>(summary_json)
        .map_err(|source| Error::Other {
            source: Box::new(source),
            stage: "w4_external_noisy_summary_json",
        })?;
    summary.summary_sha256 = Some(format!("{:x}", Sha256::digest(summary_json.as_bytes())));
    summary.runner_source_sha256 = summary
        .p7_provenance
        .as_ref()
        .map(|provenance| provenance.runner_build_fingerprint.clone());
    summary.no_gold_questions = summary.questions.saturating_sub(summary.evidence_questions);
    Ok(summary)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn verify_w4_external_noisy_summary(
    summary: &mut W4ExternalNoisyBenchmarkSummary,
    merged_summary_path: &Path,
    benchmark_root: &Path,
    parent: &Path,
    runner_preflight: &P7RunnerPreflightReport,
    runner_disk_identity: &P7RunnerDiskIdentity,
    admission: &P7CohortAdmission,
    admission_sha256: &str,
    session: &mut P7ArtifactReadSession,
) -> Result<()> {
    summary.operator_content_hash_verified = false;
    let Some(provenance) = summary.p7_provenance.as_ref() else {
        return Ok(());
    };
    if summary.run_id != provenance.run_id {
        return Err(p7_provenance_error(
            "merged summary and provenance run_id mismatch",
        ));
    }
    let expected_merged_name = format!("{}.merged.summary.json", summary.suite);
    if merged_summary_path
        .file_name()
        .and_then(|name| name.to_str())
        != Some(expected_merged_name.as_str())
    {
        return Err(p7_provenance_error("unexpected merged summary file name"));
    }
    let expected_parent = benchmark_root.join("results/runs").join(&summary.run_id);
    if parent != expected_parent || !parent.starts_with(benchmark_root) {
        return Err(p7_provenance_error(
            "merged summary escaped its canonical run cohort",
        ));
    }
    let trusted_dataset = p7_trusted_dataset(&summary.suite)
        .ok_or_else(|| p7_provenance_error("unknown release suite"))?;
    if provenance.schema_version != P7_MERGED_PROVENANCE_SCHEMA_VERSION
        || provenance.cohort_admission_sha256 != admission_sha256
        || admission.release != runner_preflight.published_release_identity()
    {
        return Err(p7_provenance_error(
            "merged provenance does not bind the verified cohort admission",
        ));
    }
    validate_p7_runner_disk_provenance(provenance, runner_disk_identity)?;
    validate_p7_release_identity_against_disk(provenance, trusted_dataset, runner_disk_identity)?;
    let expectation = w4_external_suite_expectation(&summary.suite)
        .ok_or_else(|| p7_provenance_error("unknown release suite"))?;
    if expectation.shard_count != summary.shards.len()
        || provenance.ordered_shard_digest_manifest.len() != summary.shards.len()
    {
        return Err(p7_provenance_error("release shard count mismatch"));
    }
    let data_dir = benchmark_root.join("data");
    p7_require_canonical_real_directory(&data_dir)?;
    let dataset_path = data_dir.join(trusted_dataset.file_name);
    let (expected_dataset, dataset_sha256, _) = session.read_with(
        &dataset_path,
        &data_dir,
        benchmark_root,
        Some(trusted_dataset.input_sha256),
        P7ArtifactReadKind::Dataset,
        |reader, _| load_p7_dataset_expectation(reader, trusted_dataset, expectation.shard_count),
    )?;
    if expected_dataset.input_sha256 != provenance.input_sha256
        || expected_dataset.input_sha256 != dataset_sha256
    {
        return Err(p7_provenance_error("input dataset digest mismatch"));
    }

    let mut merged_detail_hasher = Sha256::new();
    let mut additive_aggregate = serde_json::Map::new();
    let mut recomputed_aggregate = P7DetailAggregate::default();
    let mut seen_question_ids = BTreeSet::new();
    let mut seen_identities = BTreeSet::new();
    for (shard_index, (shard_name, digest)) in summary
        .shards
        .iter()
        .zip(&provenance.ordered_shard_digest_manifest)
        .enumerate()
    {
        let expected_shard_name = format!(
            "{}.shard-{shard_index}-of-{}.summary.json",
            summary.suite, expectation.shard_count
        );
        let shard_path_fragment = Path::new(&digest.shard);
        if shard_name != &expected_shard_name
            || shard_name != &digest.shard
            || digest.run_id != summary.run_id
            || shard_path_fragment
                .file_name()
                .and_then(|name| name.to_str())
                != Some(digest.shard.as_str())
        {
            return Err(p7_provenance_error("unsafe or mismatched shard path"));
        }
        let shard_path = parent.join(shard_path_fragment);
        let (shard_json, _) = session.read_json::<serde_json::Value>(
            &shard_path,
            parent,
            benchmark_root,
            Some(&digest.summary_sha256),
            P7ArtifactReadKind::Summary,
            "p7_provenance_parse_shard_summary",
        )?;
        if shard_json.get("suite").and_then(serde_json::Value::as_str)
            != Some(summary.suite.as_str())
            || shard_json
                .get("shard_index")
                .and_then(serde_json::Value::as_u64)
                != Some(shard_index as u64)
            || shard_json
                .get("shard_total")
                .and_then(serde_json::Value::as_u64)
                != Some(expectation.shard_count as u64)
            || shard_json
                .get("completed")
                .and_then(serde_json::Value::as_bool)
                != Some(true)
            || shard_json.get("run_id").and_then(serde_json::Value::as_str)
                != Some(summary.run_id.as_str())
        {
            return Err(p7_provenance_error("shard release coordinates mismatch"));
        }
        validate_p7_release_shard_full_run(&shard_json)?;
        if shard_json
            .get("input_sha256")
            .and_then(serde_json::Value::as_str)
            != Some(trusted_dataset.input_sha256)
        {
            return Err(p7_provenance_error("shard input dataset digest mismatch"));
        }
        accumulate_p7_shard_summary(&mut additive_aggregate, &shard_json)?;
        let producer_value = shard_json
            .get("producer")
            .ok_or_else(|| p7_provenance_error("shard summary is missing producer provenance"))?;
        let producer = p7_parse_recorded_shard_producer(producer_value)?;
        if producer.schema_version != P7_SHARD_PRODUCER_PROVENANCE_SCHEMA_VERSION
            || producer.execution_kind != P7ProducerExecutionKind::CohortShard
            || producer.run_id != summary.run_id
            || producer.contract_version != provenance.contract_version
            || producer.sdk_report_schema_version != provenance.sdk_report_schema_version
            || producer.sdk_build_fingerprint != provenance.sdk_build_fingerprint
            || producer.runner_build_fingerprint != provenance.runner_build_fingerprint
            || producer.runner_lock_fingerprint != provenance.runner_lock_fingerprint
            || producer.executable_sha256 != provenance.executable_sha256
            || producer.build_profile != provenance.build_profile
            || producer.gate_attestation_sha256 != provenance.gate_attestation_sha256
            || producer.release_metadata_sha256 != provenance.release_metadata_sha256
            || producer.gate_source_fingerprint != provenance.gate_source_fingerprint
            || producer.gate_source_manifest_sha256 != provenance.gate_source_manifest_sha256
            || producer.gate_ids != provenance.gate_ids
            || producer.cohort_admission_sha256 != provenance.cohort_admission_sha256
            || producer.input_sha256 != provenance.input_sha256
            || producer.detail_schema_version != provenance.detail_schema_version
            || producer.detail_sha256 != digest.detail_sha256
        {
            return Err(p7_provenance_error("shard producer provenance mismatch"));
        }

        let detail_name = digest
            .shard
            .strip_suffix(".summary.json")
            .map(|prefix| format!("{prefix}.jsonl"))
            .ok_or_else(|| p7_provenance_error("invalid shard summary file name"))?;
        let detail_path = parent.join(detail_name);
        let (shard_recomputed, detail_sha256, _) = session.read_with(
            &detail_path,
            parent,
            benchmark_root,
            Some(&digest.detail_sha256),
            P7ArtifactReadKind::Detail,
            |reader, _| {
                validate_p7_detail_file(
                    reader,
                    &digest.detail_sha256,
                    P7DetailValidationContext {
                        suite: &summary.suite,
                        run_id: &summary.run_id,
                        detail_schema_version: &producer.detail_schema_version,
                        expected_questions: &expected_dataset.questions_by_shard[shard_index],
                        expected_samples: expected_dataset.samples_by_shard[shard_index],
                    },
                    &mut seen_question_ids,
                    &mut seen_identities,
                )
            },
        )?;
        if detail_sha256 != digest.detail_sha256 {
            return Err(p7_provenance_error("P7 detail digest mismatch"));
        }
        validate_p7_shard_against_detail(&shard_json, &shard_recomputed)?;
        recomputed_aggregate.add_assign(&shard_recomputed)?;
        merged_detail_hasher.update(digest.detail_sha256.as_bytes());
        merged_detail_hasher.update([0]);
    }
    if format!("{:x}", merged_detail_hasher.finalize()) != provenance.merged_detail_sha256 {
        return Err(p7_provenance_error("merged detail digest mismatch"));
    }
    validate_p7_additive_merge(summary, &additive_aggregate)?;
    summary.no_gold_questions = recomputed_aggregate
        .questions
        .saturating_sub(recomputed_aggregate.evidence_questions);
    summary.facet_ablation = Some(recomputed_aggregate.facet_ablation.clone());
    validate_p7_summary_against_detail(summary, &recomputed_aggregate)?;
    summary.producer_identity_digest = summary.p7_provenance.as_ref().and_then(|provenance| {
        provenance
            .producer_identity
            .parse::<P7ProducerIdentity>()
            .ok()
            .map(|_| {
                provenance
                    .producer_identity
                    .canonical_identity_sha256
                    .clone()
            })
    });
    summary.operator_content_hash_verified = true;
    Ok(())
}
