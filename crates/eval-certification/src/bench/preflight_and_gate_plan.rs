use super::*;

pub fn preflight_p7_runner_release_with_frozen(
    benchmark_root: &Path,
    sdk_root: &Path,
    frozen: P7FrozenRunnerIdentity,
    run_id: &str,
) -> Result<P7RunnerPreflightReport> {
    Ok(preflight_p7_runner_release_with_frozen_and_receipt(
        benchmark_root,
        sdk_root,
        frozen,
        run_id,
    )?
    .0)
}

pub fn preflight_p7_runner_release_with_frozen_and_receipt(
    benchmark_root: &Path,
    sdk_root: &Path,
    frozen: P7FrozenRunnerIdentity,
    run_id: &str,
) -> Result<(P7RunnerPreflightReport, P7ArtifactLifecycleReceipt)> {
    p7_require_canonical_real_directory(benchmark_root)?;
    let sdk_root = fs::canonicalize(sdk_root).map_err(|source| Error::Io {
        source,
        stage: "p7_runner_preflight_canonicalize_sdk_root",
    })?;
    p7_require_canonical_real_directory(&sdk_root)?;
    let runner_root = benchmark_root.join("runner");
    p7_require_canonical_real_directory(&runner_root)?;
    let mut session = P7ArtifactReadSession::default();
    let source =
        p7_release_gate_source_material_in_session(&sdk_root, &runner_root, &mut session, true)?;
    let sdk_build_fingerprint = source.sdk_build_fingerprint.clone();
    let disk = p7_runner_disk_identity_for_release_sha_in_session(
        benchmark_root,
        frozen.executable_sha256,
        &sdk_root,
        &runner_root,
        &source,
        &mut session,
    )?;
    validate_p7_frozen_release_binding(frozen, &disk, &source.manifest.source_fingerprint)?;
    if sdk_build_fingerprint != P7_TRUSTED_SDK_BUILD_FINGERPRINT
        || !is_sha256(&sdk_build_fingerprint)
    {
        return Err(p7_preflight_error(
            "P7 SDK or frozen runner disk identity drifted",
        ));
    }
    let output = p7_run_retained_executable(
        &disk.executable_canonical_path,
        &["--print-build-identity"],
        "p7_runner_preflight_execute_identity",
    )?;
    if !output.status.success() {
        return Err(p7_preflight_error(
            "frozen runner rejected --print-build-identity",
        ));
    }
    let embedded =
        serde_json::from_slice::<P7RunnerBuildIdentity>(&output.stdout).map_err(|source| {
            Error::Other {
                source: Box::new(source),
                stage: "p7_runner_preflight_parse_identity",
            }
        })?;
    if embedded.sdk_build_fingerprint != sdk_build_fingerprint
        || embedded.runner_build_fingerprint != disk.runner_build_fingerprint
        || embedded.runner_lock_fingerprint != disk.runner_lock_fingerprint
        || embedded.executable_sha256 != disk.executable_sha256
        || embedded.build_profile != "release"
        || !is_sha256(&embedded.sdk_build_fingerprint)
        || !is_sha256(&embedded.runner_build_fingerprint)
        || !is_sha256(&embedded.runner_lock_fingerprint)
        || !is_sha256(&embedded.executable_sha256)
    {
        return Err(p7_preflight_error(
            "P7 SDK, runner source, lock, profile, or executable identity drifted",
        ));
    }
    session.verify_retained()?;
    let executable_canonical_path = disk
        .executable_canonical_path
        .to_str()
        .ok_or_else(|| p7_preflight_error("P7 runner canonical path is not valid UTF-8"))?
        .to_string();
    let report = P7RunnerPreflightReport {
        schema_version: P7_RUNNER_PREFLIGHT_SCHEMA_VERSION.to_string(),
        run_id: run_id.to_string(),
        sdk_build_fingerprint,
        runner_build_fingerprint: disk.runner_build_fingerprint,
        runner_lock_fingerprint: disk.runner_lock_fingerprint,
        executable_sha256: disk.executable_sha256,
        executable_canonical_path,
        gate_attestation_sha256: disk.gate_attestation_sha256,
        release_metadata_sha256: disk.release_metadata_sha256,
        gate_source_fingerprint: disk.gate_source_fingerprint,
        gate_source_manifest_sha256: disk.gate_source_manifest_sha256,
        gate_ids: disk.gate_ids,
        build_profile: embedded.build_profile,
    };
    let receipt = session.lifecycle_receipt("release_preflight");
    Ok((report, receipt))
}

#[cfg(test)]
pub(super) fn p7_benchmark_root_for_run(
    merged_summary_path: &Path,
    run_id: &str,
) -> Result<PathBuf> {
    if !p7_valid_run_id(run_id) {
        return Err(p7_provenance_error("invalid or missing P7 run_id"));
    }
    let run_dir = merged_summary_path
        .parent()
        .ok_or_else(|| p7_provenance_error("merged summary has no run directory"))?;
    let runs_dir = run_dir
        .parent()
        .ok_or_else(|| p7_provenance_error("P7 run directory has no runs parent"))?;
    let results_dir = runs_dir
        .parent()
        .ok_or_else(|| p7_provenance_error("P7 runs directory has no results parent"))?;
    if run_dir.file_name().and_then(|name| name.to_str()) != Some(run_id)
        || runs_dir.file_name().and_then(|name| name.to_str()) != Some("runs")
        || results_dir.file_name().and_then(|name| name.to_str()) != Some("results")
    {
        return Err(p7_provenance_error(
            "merged summary must be under results/runs/<run-id>",
        ));
    }
    results_dir
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| p7_provenance_error("results directory has no benchmark root"))
}

pub(super) fn p7_valid_run_id(run_id: &str) -> bool {
    !run_id.is_empty()
        && run_id != "."
        && run_id != ".."
        && run_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

pub(super) fn p7_runner_release_executable_path(
    benchmark_root: &Path,
    executable_sha256: &str,
) -> Result<PathBuf> {
    if !is_sha256(executable_sha256) {
        return Err(p7_preflight_error(
            "frozen P7 runner executable digest is invalid",
        ));
    }
    Ok(benchmark_root
        .join("runner")
        .join(P7_RUNNER_RELEASES_DIR)
        .join(executable_sha256)
        .join(P7_RUNNER_RELEASE_FILE_NAME))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct P7ReleaseGateSpec {
    pub(super) gate_id: &'static str,
    pub(super) owner_root: String,
    pub(super) argv: Vec<String>,
}

pub fn p7_release_gate_plan() -> P7ReleaseGatePlan {
    let commands: [(P7ReleaseGateOwner, &[&str]); 14] = [
        (
            P7ReleaseGateOwner::AgentMemory,
            &["cargo", "fmt", "--all", "--", "--check"],
        ),
        (
            P7ReleaseGateOwner::AgentMemory,
            &[
                "cargo",
                "check",
                "--locked",
                "--workspace",
                "--all-targets",
                "--no-default-features",
            ],
        ),
        (
            P7ReleaseGateOwner::AgentMemory,
            &[
                "cargo",
                "clippy",
                "--locked",
                "--workspace",
                "--all-targets",
                "--no-default-features",
                "--",
                "-D",
                "warnings",
            ],
        ),
        (
            P7ReleaseGateOwner::AgentMemory,
            &[
                "cargo",
                "test",
                "--locked",
                "--workspace",
                "--no-default-features",
            ],
        ),
        (
            P7ReleaseGateOwner::AgentMemory,
            &["bash", "scripts/check_memory_write_transaction_contract.sh"],
        ),
        (
            P7ReleaseGateOwner::AgentMemory,
            &["bash", "scripts/check_next_gen_memory_plan.sh"],
        ),
        (
            P7ReleaseGateOwner::AgentMemory,
            &[
                "bash",
                "scripts/check_cross_target_compile_gates.sh",
                "--strict",
            ],
        ),
        (
            P7ReleaseGateOwner::AgentMemory,
            &["bash", "scripts/check_p7_linux_execution_authority.sh"],
        ),
        (
            P7ReleaseGateOwner::ExternalRunner,
            &["cargo", "fmt", "--", "--check"],
        ),
        (
            P7ReleaseGateOwner::ExternalRunner,
            &["cargo", "test", "--locked", "--no-default-features"],
        ),
        (
            P7ReleaseGateOwner::ExternalRunner,
            &[
                "cargo",
                "clippy",
                "--locked",
                "--all-targets",
                "--no-default-features",
                "--",
                "-D",
                "warnings",
            ],
        ),
        (
            P7ReleaseGateOwner::ExternalRunner,
            &[
                "bash",
                "-n",
                "run_full_p7_wall.sh",
                "run_p7_max_rss.sh",
                "tests/run_full_p7_wall_fake_runner_test.sh",
                "tests/run_p7_max_rss_fake_runner_test.sh",
            ],
        ),
        (
            P7ReleaseGateOwner::ExternalRunner,
            &["bash", "tests/run_full_p7_wall_fake_runner_test.sh"],
        ),
        (
            P7ReleaseGateOwner::ExternalRunner,
            &["bash", "tests/run_p7_max_rss_fake_runner_test.sh"],
        ),
    ];
    let steps = P7_REQUIRED_RELEASE_GATE_IDS
        .into_iter()
        .zip(commands)
        .enumerate()
        .map(|(index, (gate_id, (owner, argv)))| P7ReleaseGatePlanStep {
            ordinal: u8::try_from(index + 1).expect("P7 gate count fits u8"),
            gate_id: gate_id.to_string(),
            owner,
            argv: argv.iter().map(|arg| (*arg).to_string()).collect(),
        })
        .collect::<Vec<_>>();
    let mut plan = P7ReleaseGatePlan {
        schema_version: P7_RELEASE_GATE_PLAN_SCHEMA_VERSION.to_string(),
        orchestrator_contract: P7_RELEASE_GATE_ORCHESTRATOR_CONTRACT.to_string(),
        producer_identity_contract: P7_PRODUCER_IDENTITY_SCHEMA_VERSION.to_string(),
        verifier_identity_contract: P7_VERIFIER_IDENTITY_SCHEMA_VERSION.to_string(),
        steps,
        plan_sha256: String::new(),
    };
    plan.plan_sha256 = p7_release_gate_plan_sha256(&plan);
    plan
}

pub(super) fn p7_release_gate_plan_sha256(plan: &P7ReleaseGatePlan) -> String {
    let mut canonical = plan.clone();
    canonical.plan_sha256.clear();
    let body = serde_json::to_vec(&canonical).expect("P7 release gate plan is serializable");
    format!("{:x}", Sha256::digest(body))
}

pub fn verify_p7_release_gate_plan(plan: &P7ReleaseGatePlan) -> Result<()> {
    if plan != &p7_release_gate_plan() || plan.plan_sha256 != p7_release_gate_plan_sha256(plan) {
        return Err(p7_preflight_error(
            "P7 release gate plan differs from bm-eval-certification authority",
        ));
    }
    Ok(())
}

pub(super) fn p7_required_release_gate_specs(
    sdk_root: &Path,
    runner_root: &Path,
) -> Result<Vec<P7ReleaseGateSpec>> {
    p7_require_canonical_real_directory(sdk_root)?;
    p7_require_canonical_real_directory(runner_root)?;
    let sdk_owner = sdk_root
        .to_str()
        .ok_or_else(|| p7_preflight_error("P7 SDK gate owner path is not valid UTF-8"))?;
    let runner_owner = runner_root
        .to_str()
        .ok_or_else(|| p7_preflight_error("P7 runner gate owner path is not valid UTF-8"))?;
    Ok(p7_release_gate_plan()
        .steps
        .into_iter()
        .map(|step| P7ReleaseGateSpec {
            gate_id: P7_REQUIRED_RELEASE_GATE_IDS[usize::from(step.ordinal - 1)],
            owner_root: match step.owner {
                P7ReleaseGateOwner::AgentMemory => sdk_owner,
                P7ReleaseGateOwner::ExternalRunner => runner_owner,
            }
            .to_string(),
            argv: step.argv,
        })
        .collect())
}

pub(super) fn validate_p7_release_gate_attestation(
    attestation: &P7ReleaseGateAttestation,
    expected_identity: &P7RunnerBuildIdentity,
    sdk_root: &Path,
    runner_root: &Path,
) -> Result<()> {
    if attestation.schema_version != P7_RELEASE_GATE_ATTESTATION_SCHEMA_VERSION
        || attestation.orchestrator_contract != P7_RELEASE_GATE_ORCHESTRATOR_CONTRACT
        || verify_p7_release_gate_plan(&attestation.plan).is_err()
        || &attestation.identity != expected_identity
        || !is_sha256(&attestation.source_fingerprint)
        || !is_sha256(&attestation.source_manifest_sha256)
        || p7_release_gate_environment_sha256(&attestation.environment.variables)?
            != attestation.environment.sha256
        || !is_sha256(&attestation.environment.sha256)
    {
        return Err(p7_preflight_error(
            "P7 release gate attestation header or identity mismatch",
        ));
    }
    let specs = p7_required_release_gate_specs(sdk_root, runner_root)?;
    let tools = attestation
        .tools
        .iter()
        .map(|tool| (tool.logical_name.as_str(), tool))
        .collect::<BTreeMap<_, _>>();
    if attestation.gates.len() != specs.len()
        || tools.len() != 2
        || !tools.contains_key("cargo")
        || !tools.contains_key("bash")
        || !p7_release_gate_environment_is_whitelisted(&attestation.environment.variables)
    {
        return Err(p7_preflight_error(
            "P7 release gate attestation does not cover the fixed gate set",
        ));
    }
    for tool in tools.values() {
        if !Path::new(&tool.canonical_path).is_absolute()
            || !is_sha256(&tool.sha256)
            || tool.version.trim().is_empty()
        {
            return Err(p7_preflight_error(
                "P7 release gate tool identity is invalid",
            ));
        }
    }
    for (receipt, spec) in attestation.gates.iter().zip(specs) {
        let logical_program = spec
            .argv
            .first()
            .ok_or_else(|| p7_preflight_error("P7 release gate argv is empty"))?;
        let tool = tools
            .get(logical_program.as_str())
            .ok_or_else(|| p7_preflight_error("P7 release gate tool is unattested"))?;
        let expected_argv = std::iter::once(tool.canonical_path.clone())
            .chain(spec.argv.into_iter().skip(1))
            .collect::<Vec<_>>();
        if receipt.gate_id != spec.gate_id
            || receipt.owner_root != spec.owner_root
            || receipt.argv != expected_argv
            || receipt.tool_sha256 != tool.sha256
            || receipt.environment_sha256 != attestation.environment.sha256
            || receipt.exit_code != 0
            || !is_sha256(&receipt.stdout_sha256)
            || !is_sha256(&receipt.stderr_sha256)
            || receipt.source_fingerprint_after != attestation.source_fingerprint
        {
            return Err(p7_preflight_error(
                "P7 release gate attestation receipt mismatch",
            ));
        }
    }
    Ok(())
}

pub(super) fn p7_release_gate_environment_is_whitelisted(
    variables: &BTreeMap<String, String>,
) -> bool {
    const REQUIRED: [&str; 5] = [
        "CARGO_NET_OFFLINE",
        "LANG",
        "LC_ALL",
        "PATH",
        "RUST_BACKTRACE",
    ];
    const OPTIONAL: [&str; 6] = [
        "CARGO_HOME",
        "HOME",
        "MACOSX_DEPLOYMENT_TARGET",
        "RUSTUP_HOME",
        "SDKROOT",
        "TMPDIR",
    ];
    REQUIRED.into_iter().all(|key| variables.contains_key(key))
        && variables
            .keys()
            .all(|key| REQUIRED.contains(&key.as_str()) || OPTIONAL.contains(&key.as_str()))
        && variables.get("CARGO_NET_OFFLINE").map(String::as_str) == Some("true")
        && variables.get("LANG").map(String::as_str) == Some("C")
        && variables.get("LC_ALL").map(String::as_str) == Some("C")
        && variables.get("RUST_BACKTRACE").map(String::as_str) == Some("0")
}

pub(super) fn p7_release_gate_environment_sha256(
    variables: &BTreeMap<String, String>,
) -> Result<String> {
    let mut hasher = Sha256::new();
    p7_hash_fingerprint_field(&mut hasher, b"beetle-memory:p7:release-gate-environment:v1")?;
    hasher.update(
        u64::try_from(variables.len())
            .map_err(|_| p7_preflight_error("P7 release gate environment is too large"))?
            .to_le_bytes(),
    );
    for (key, value) in variables {
        p7_hash_fingerprint_field(&mut hasher, key.as_bytes())?;
        p7_hash_fingerprint_field(&mut hasher, value.as_bytes())?;
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub(super) fn p7_runner_producer_disk_identity_with_reads(
    benchmark_root: &Path,
    preflight: &P7RunnerPreflightReport,
    session: &mut P7ArtifactReadSession,
) -> Result<P7RunnerDiskIdentity> {
    p7_require_canonical_real_directory(benchmark_root)?;
    let expected_executable_path =
        p7_runner_release_executable_path(benchmark_root, &preflight.executable_sha256)?;
    let expected_parent = expected_executable_path
        .parent()
        .ok_or_else(|| p7_preflight_error("P7 producer release path has no parent"))?;
    p7_require_canonical_real_directory(expected_parent)?;
    let attestation_path = expected_parent.join(P7_RELEASE_GATE_ATTESTATION_FILE_NAME);
    let metadata_path = expected_parent.join(P7_RELEASE_METADATA_FILE_NAME);
    let source_manifest_path = expected_parent.join(P7_RELEASE_GATE_SOURCE_MANIFEST_FILE_NAME);

    let (executable_sha256, _) = session.read_raw(
        &expected_executable_path,
        expected_parent,
        benchmark_root,
        Some(&preflight.executable_sha256),
        P7ArtifactReadKind::Release,
    )?;
    let (attestation, attestation_sha256) = session.read_json::<P7ReleaseGateAttestation>(
        &attestation_path,
        expected_parent,
        benchmark_root,
        Some(&preflight.gate_attestation_sha256),
        P7ArtifactReadKind::Release,
        "p7_producer_parse_gate_attestation",
    )?;
    let (metadata, metadata_sha256) = session.read_json::<P7ReleaseMetadata>(
        &metadata_path,
        expected_parent,
        benchmark_root,
        Some(&preflight.release_metadata_sha256),
        P7ArtifactReadKind::Release,
        "p7_producer_parse_release_metadata",
    )?;
    let (source_manifest, source_manifest_sha256) = session.read_json::<P7ReleaseSourceManifest>(
        &source_manifest_path,
        expected_parent,
        benchmark_root,
        Some(&preflight.gate_source_manifest_sha256),
        P7ArtifactReadKind::Release,
        "p7_producer_parse_source_manifest",
    )?;
    let gate_ids = attestation
        .gates
        .iter()
        .map(|gate| gate.gate_id.clone())
        .collect::<Vec<_>>();
    if metadata.schema_version != P7_RELEASE_METADATA_SCHEMA_VERSION
        || attestation.schema_version != P7_RELEASE_GATE_ATTESTATION_SCHEMA_VERSION
        || source_manifest.schema_version != P7_RELEASE_GATE_SOURCE_MANIFEST_SCHEMA_VERSION
        || metadata.identity != attestation.identity
        || metadata.identity.executable_sha256 != executable_sha256
        || metadata.identity.build_profile != "release"
        || metadata.canonical_executable_path != expected_executable_path.to_string_lossy()
        || metadata.gate_attestation_sha256 != attestation_sha256
        || metadata.gate_source_manifest_sha256 != source_manifest_sha256
        || attestation.source_manifest_sha256 != source_manifest_sha256
        || metadata.gate_source_fingerprint != attestation.source_fingerprint
        || metadata.gate_source_fingerprint != source_manifest.source_fingerprint
        || metadata.gate_ids != gate_ids
        || gate_ids != P7_REQUIRED_RELEASE_GATE_IDS.map(str::to_string).to_vec()
        || attestation.gates.iter().any(|gate| gate.exit_code != 0)
    {
        return Err(p7_preflight_error(
            "P7 immutable producer release governance is inconsistent",
        ));
    }
    Ok(P7RunnerDiskIdentity {
        runner_build_fingerprint: metadata.identity.runner_build_fingerprint,
        runner_lock_fingerprint: metadata.identity.runner_lock_fingerprint,
        executable_sha256: metadata.identity.executable_sha256,
        executable_canonical_path: expected_executable_path,
        gate_attestation_sha256: attestation_sha256,
        release_metadata_sha256: metadata_sha256,
        gate_source_fingerprint: metadata.gate_source_fingerprint,
        gate_source_manifest_sha256: source_manifest_sha256,
        gate_ids,
    })
}

#[cfg(test)]
pub(super) fn p7_runner_disk_identity_for_release_sha(
    benchmark_root: &Path,
    executable_sha256: &str,
) -> Result<P7RunnerDiskIdentity> {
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
    let runner_root = benchmark_root.join("runner");
    let mut session = P7ArtifactReadSession::default();
    let source = p7_release_gate_source_material_in_session(
        &canonical_sdk_root,
        &runner_root,
        &mut session,
        true,
    )?;
    let disk = p7_runner_disk_identity_for_release_sha_in_session(
        benchmark_root,
        executable_sha256,
        &canonical_sdk_root,
        &runner_root,
        &source,
        &mut session,
    )?;
    session.verify_retained()?;
    Ok(disk)
}

pub(super) fn p7_runner_disk_identity_for_release_sha_in_session(
    benchmark_root: &Path,
    executable_sha256: &str,
    canonical_sdk_root: &Path,
    canonical_runner_source_root: &Path,
    source: &P7ReleaseGateSourceMaterial,
    session: &mut P7ArtifactReadSession,
) -> Result<P7RunnerDiskIdentity> {
    p7_require_canonical_real_directory(benchmark_root)?;
    let runner_root = benchmark_root.join("runner");
    p7_require_canonical_real_directory(&runner_root)?;
    let expected_executable_path =
        p7_runner_release_executable_path(benchmark_root, executable_sha256)?;
    let expected_parent = expected_executable_path
        .parent()
        .ok_or_else(|| p7_preflight_error("frozen P7 runner path has no parent"))?;
    p7_require_canonical_real_directory(expected_parent)?;
    let canonical_runner_root = runner_root.clone();
    let canonical_expected_parent =
        fs::canonicalize(expected_parent).map_err(|source| Error::Io {
            source,
            stage: "p7_runner_preflight_canonicalize_frozen_executable_parent",
        })?;
    let expected_release_parent = canonical_runner_root
        .join(P7_RUNNER_RELEASES_DIR)
        .join(executable_sha256);
    if canonical_expected_parent != expected_release_parent {
        return Err(p7_preflight_error(
            "frozen P7 runner release directory is not the content-addressed owner path",
        ));
    }
    let attestation_path = expected_parent.join(P7_RELEASE_GATE_ATTESTATION_FILE_NAME);
    let metadata_path = expected_parent.join(P7_RELEASE_METADATA_FILE_NAME);
    let source_manifest_path = expected_parent.join(P7_RELEASE_GATE_SOURCE_MANIFEST_FILE_NAME);
    let (actual_executable_sha256, _) = session.read_raw(
        &expected_executable_path,
        expected_parent,
        benchmark_root,
        Some(executable_sha256),
        P7ArtifactReadKind::Release,
    )?;
    let (attestation, attestation_sha256) = session.read_json::<P7ReleaseGateAttestation>(
        &attestation_path,
        expected_parent,
        benchmark_root,
        None,
        P7ArtifactReadKind::Release,
        "p7_runner_preflight_parse_release_gate_attestation",
    )?;
    let (metadata, metadata_sha256) = session.read_json::<P7ReleaseMetadata>(
        &metadata_path,
        expected_parent,
        benchmark_root,
        None,
        P7ArtifactReadKind::Release,
        "p7_runner_preflight_parse_release_metadata",
    )?;
    let (source_manifest, source_manifest_sha256) = session.read_json::<P7ReleaseSourceManifest>(
        &source_manifest_path,
        expected_parent,
        benchmark_root,
        None,
        P7ArtifactReadKind::Release,
        "p7_runner_preflight_parse_release_source_manifest",
    )?;
    #[cfg(unix)]
    if fs::symlink_metadata(&expected_executable_path)
        .map_err(|source| Error::Io {
            source,
            stage: "p7_runner_preflight_stat_frozen_executable_mode",
        })?
        .mode()
        & 0o111
        == 0
    {
        return Err(p7_preflight_error(
            "frozen P7 runner release is not executable",
        ));
    }
    let executable_canonical_path = expected_executable_path.clone();
    if executable_canonical_path != canonical_expected_parent.join(P7_RUNNER_RELEASE_FILE_NAME) {
        return Err(p7_preflight_error(
            "frozen P7 runner executable escaped its content-addressed release path",
        ));
    }
    let runner_build_fingerprint = source.runner_build_fingerprint.clone();
    let runner_lock_fingerprint = source.runner_lock_fingerprint.clone();
    let expected_identity = P7RunnerBuildIdentity {
        sdk_build_fingerprint: P7_TRUSTED_SDK_BUILD_FINGERPRINT.to_string(),
        runner_build_fingerprint: runner_build_fingerprint.clone(),
        runner_lock_fingerprint: runner_lock_fingerprint.clone(),
        executable_sha256: actual_executable_sha256.clone(),
        build_profile: "release".to_string(),
    };
    validate_p7_release_gate_attestation(
        &attestation,
        &expected_identity,
        canonical_sdk_root,
        canonical_runner_source_root,
    )?;
    let attested_gate_ids = attestation
        .gates
        .iter()
        .map(|gate| gate.gate_id.clone())
        .collect::<Vec<_>>();
    let required_gate_ids = P7_REQUIRED_RELEASE_GATE_IDS.map(str::to_string).to_vec();
    let executable_path = executable_canonical_path
        .to_str()
        .ok_or_else(|| p7_preflight_error("P7 runner canonical path is not valid UTF-8"))?;
    if metadata.schema_version != P7_RELEASE_METADATA_SCHEMA_VERSION
        || metadata.canonical_executable_path != executable_path
        || metadata.identity != expected_identity
        || metadata.identity != attestation.identity
        || metadata.gate_attestation_sha256 != attestation_sha256
        || !is_sha256(&metadata.gate_attestation_sha256)
        || metadata.gate_source_fingerprint != attestation.source_fingerprint
        || metadata.gate_source_fingerprint != source_manifest.source_fingerprint
        || !is_sha256(&metadata.gate_source_fingerprint)
        || source_manifest.schema_version != P7_RELEASE_GATE_SOURCE_MANIFEST_SCHEMA_VERSION
        || source_manifest.fingerprint_contract != P7_RELEASE_GATE_SOURCE_FINGERPRINT_CONTRACT
        || source_manifest != source.manifest
        || attestation.source_manifest_sha256 != source_manifest_sha256
        || metadata.gate_source_manifest_sha256 != source_manifest_sha256
        || metadata.gate_ids != required_gate_ids
        || metadata.gate_ids != attested_gate_ids
    {
        return Err(p7_preflight_error(
            "P7 release metadata does not bind the exact governed release",
        ));
    }
    Ok(P7RunnerDiskIdentity {
        runner_build_fingerprint,
        runner_lock_fingerprint,
        executable_sha256: actual_executable_sha256,
        executable_canonical_path,
        gate_attestation_sha256: attestation_sha256,
        release_metadata_sha256: metadata_sha256,
        gate_source_fingerprint: attestation.source_fingerprint,
        gate_source_manifest_sha256: source_manifest_sha256,
        gate_ids: attested_gate_ids,
    })
}

pub(super) fn p7_fingerprint_inputs(root: &Path, relatives: &[&str]) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for relative in relatives {
        p7_collect_regular_files(&root.join(relative), &mut files)?;
    }
    files.sort();
    files.dedup();
    Ok(files)
}

#[cfg(test)]
pub(super) fn p7_operator_build_inputs(root: &Path) -> Result<Vec<PathBuf>> {
    p7_fingerprint_inputs(root, &P7_OPERATOR_BUILD_INPUTS)
}

pub fn p7_release_gate_source_fingerprint(sdk_root: &Path, runner_root: &Path) -> Result<String> {
    Ok(p7_release_gate_source_manifest(sdk_root, runner_root)?.source_fingerprint)
}

pub fn p7_release_gate_source_manifest(
    sdk_root: &Path,
    runner_root: &Path,
) -> Result<P7ReleaseSourceManifest> {
    Ok(p7_release_gate_source_manifest_with_receipt(sdk_root, runner_root)?.0)
}

pub fn p7_producer_semantic_source_manifest(
    sdk_root: &Path,
    runner_root: &Path,
) -> Result<P7ReleaseSourceManifest> {
    let broad = p7_release_gate_source_manifest(sdk_root, runner_root)?;
    let entries = broad
        .entries
        .into_iter()
        .filter(|entry| {
            let inputs = if entry.owner == "agent-memory" {
                &P7_PRODUCER_SEMANTIC_AGENT_MEMORY_INPUTS[..]
            } else if entry.owner == "external-runner" {
                &P7_PRODUCER_SEMANTIC_RUNNER_INPUTS[..]
            } else {
                return false;
            };
            inputs
                .iter()
                .any(|input| p7_manifest_input_contains(input, &entry.relative_path))
        })
        .collect::<Vec<_>>();
    p7_source_manifest_from_entries(
        entries,
        P7_PRODUCER_SEMANTIC_SOURCE_MANIFEST_SCHEMA_VERSION,
        P7_PRODUCER_SEMANTIC_SOURCE_FINGERPRINT_CONTRACT,
    )
}

pub(super) fn p7_manifest_input_contains(input: &str, relative_path: &str) -> bool {
    input == "."
        || relative_path == input
        || relative_path
            .strip_prefix(input)
            .is_some_and(|suffix| suffix.starts_with('/'))
}

pub fn p7_release_gate_source_manifest_with_receipt(
    sdk_root: &Path,
    runner_root: &Path,
) -> Result<(P7ReleaseSourceManifest, P7ArtifactLifecycleReceipt)> {
    let mut session = P7ArtifactReadSession::default();
    let material =
        p7_release_gate_source_material_in_session(sdk_root, runner_root, &mut session, false)?;
    session.verify_retained()?;
    let receipt = session.lifecycle_receipt("release_source_manifest");
    Ok((material.manifest, receipt))
}

pub(super) struct P7ReleaseGateSourceMaterial {
    pub(super) manifest: P7ReleaseSourceManifest,
    pub(super) sdk_build_fingerprint: String,
    pub(super) runner_build_fingerprint: String,
    pub(super) runner_lock_fingerprint: String,
}

pub(super) fn p7_release_gate_source_material_in_session(
    sdk_root: &Path,
    runner_root: &Path,
    session: &mut P7ArtifactReadSession,
    include_build_fingerprints: bool,
) -> Result<P7ReleaseGateSourceMaterial> {
    p7_require_canonical_real_directory(sdk_root)?;
    p7_require_canonical_real_directory(runner_root)?;
    let sdk_files = p7_release_gate_fingerprint_inputs(
        sdk_root,
        &P7_AGENT_MEMORY_RELEASE_GATE_SOURCE_INPUTS,
        &[P7_FROZEN_RUNNER_IDENTITY_RELATIVE_PATH],
        &P7_AGENT_MEMORY_RELEASE_GATE_EXCLUDED_DIRECTORIES,
    )?;
    let runner_files = p7_release_gate_fingerprint_inputs(
        runner_root,
        &P7_RUNNER_RELEASE_GATE_SOURCE_INPUTS,
        &[],
        &P7_RUNNER_RELEASE_GATE_EXCLUDED_DIRECTORIES,
    )?;
    let source_file_count = sdk_files
        .len()
        .checked_add(runner_files.len())
        .ok_or_else(|| p7_preflight_error("P7 release source file count overflow"))?;
    if source_file_count > P7_MAX_RELEASE_SOURCE_FILES {
        return Err(p7_preflight_error(
            "P7 release source exceeds its bounded file count",
        ));
    }
    let sdk_build_inputs = if include_build_fingerprints {
        p7_fingerprint_inputs(sdk_root, &P7_SDK_BUILD_INPUTS)?
    } else {
        Vec::new()
    };
    let runner_build_inputs = if include_build_fingerprints {
        p7_fingerprint_inputs(runner_root, &P7_RUNNER_BUILD_INPUTS)?
    } else {
        Vec::new()
    };
    let sdk_build_set = sdk_build_inputs.iter().cloned().collect::<BTreeSet<_>>();
    let runner_build_set = runner_build_inputs.iter().cloned().collect::<BTreeSet<_>>();
    let mut sdk_build_hasher = Sha256::new();
    let mut runner_build_hasher = Sha256::new();
    if include_build_fingerprints {
        p7_hash_fingerprint_field(
            &mut sdk_build_hasher,
            P7_SDK_BUILD_FINGERPRINT_CONTRACT.as_bytes(),
        )?;
        sdk_build_hasher.update(
            u64::try_from(sdk_build_inputs.len())
                .map_err(|_| p7_preflight_error("P7 SDK build input count overflow"))?
                .to_le_bytes(),
        );
        p7_hash_fingerprint_field(
            &mut runner_build_hasher,
            P7_RUNNER_BUILD_FINGERPRINT_CONTRACT.as_bytes(),
        )?;
        runner_build_hasher.update(
            u64::try_from(runner_build_inputs.len())
                .map_err(|_| p7_preflight_error("P7 runner build input count overflow"))?
                .to_le_bytes(),
        );
    }
    let mut entries = Vec::with_capacity(sdk_files.len() + runner_files.len());
    let mut runner_lock_fingerprint = String::new();
    let sdk_excluded_files = [P7_FROZEN_RUNNER_IDENTITY_RELATIVE_PATH];
    let runner_excluded_files: [&str; 0] = [];
    for (owner, root, files, excluded_files, excluded_directories) in [
        (
            "agent-memory",
            sdk_root,
            sdk_files,
            &sdk_excluded_files[..],
            &P7_AGENT_MEMORY_RELEASE_GATE_EXCLUDED_DIRECTORIES[..],
        ),
        (
            "external-runner",
            runner_root,
            runner_files,
            &runner_excluded_files[..],
            &P7_RUNNER_RELEASE_GATE_EXCLUDED_DIRECTORIES[..],
        ),
    ] {
        for file in files {
            let relative = file.strip_prefix(root).map_err(|_| {
                p7_preflight_error("release gate source input escaped its canonical root")
            })?;
            let metadata = fs::symlink_metadata(&file).map_err(|source| Error::Io {
                source,
                stage: "p7_preflight_stat_release_gate_manifest_entry",
            })?;
            let build_hasher = if owner == "agent-memory" && sdk_build_set.contains(&file) {
                Some(&mut sdk_build_hasher)
            } else if owner == "external-runner" && runner_build_set.contains(&file) {
                Some(&mut runner_build_hasher)
            } else {
                None
            };
            let (entry_kind, byte_len, sha256) = if metadata.file_type().is_symlink() {
                if build_hasher.is_some() {
                    return Err(p7_preflight_error(
                        "P7 build fingerprint inputs must not be symbolic links",
                    ));
                }
                let target = fs::read_link(&file).map_err(|source| Error::Io {
                    source,
                    stage: "p7_preflight_read_release_gate_symlink",
                })?;
                let canonical_target = fs::canonicalize(&file).map_err(|source| Error::Io {
                    source,
                    stage: "p7_preflight_canonicalize_release_gate_symlink",
                })?;
                if !canonical_target.starts_with(root)
                    || p7_release_gate_source_path_is_excluded(
                        root,
                        &canonical_target,
                        excluded_files,
                        excluded_directories,
                    )?
                    || fs::read_link(&file).map_err(|source| Error::Io {
                        source,
                        stage: "p7_preflight_reread_release_gate_symlink",
                    })? != target
                    || P7RegularFileFreshness::from_metadata(&fs::symlink_metadata(&file).map_err(
                        |source| Error::Io {
                            source,
                            stage: "p7_preflight_restat_release_gate_symlink",
                        },
                    )?) != P7RegularFileFreshness::from_metadata(&metadata)
                {
                    return Err(p7_preflight_error(
                        "P7 release gate symlink escaped its owner or changed during capture",
                    ));
                }
                let target_bytes = target.as_os_str().as_encoded_bytes();
                (
                    P7ReleaseSourceManifestEntryKind::SymbolicLink,
                    u64::try_from(target_bytes.len()).map_err(|_| {
                        p7_preflight_error("P7 release gate symlink target is too large")
                    })?,
                    format!("{:x}", Sha256::digest(target_bytes)),
                )
            } else {
                let parent = file.parent().ok_or_else(|| {
                    p7_preflight_error("release gate source file has no owner directory")
                })?;
                let (sha256, byte_len) = if let Some(hasher) = build_hasher {
                    p7_hash_fingerprint_field(hasher, relative.to_string_lossy().as_bytes())?;
                    let (_, sha256, byte_len) = session.read_with(
                        &file,
                        parent,
                        root,
                        None,
                        P7ArtifactReadKind::Release,
                        |reader, expected_len| {
                            p7_hash_fingerprint_reader(hasher, expected_len, reader)
                        },
                    )?;
                    (sha256, byte_len)
                } else {
                    session.read_raw(&file, parent, root, None, P7ArtifactReadKind::Release)?
                };
                if owner == "external-runner" && relative == Path::new("Cargo.lock") {
                    runner_lock_fingerprint = sha256.clone();
                }
                (
                    P7ReleaseSourceManifestEntryKind::RegularFile,
                    byte_len,
                    sha256,
                )
            };
            entries.push(P7ReleaseSourceManifestEntry {
                owner: owner.to_string(),
                relative_path: relative.to_string_lossy().into_owned(),
                entry_kind,
                byte_len,
                sha256,
            });
        }
    }
    let manifest = p7_source_manifest_from_entries(
        entries,
        P7_RELEASE_GATE_SOURCE_MANIFEST_SCHEMA_VERSION,
        P7_RELEASE_GATE_SOURCE_FINGERPRINT_CONTRACT,
    )?;
    if include_build_fingerprints && !is_sha256(&runner_lock_fingerprint) {
        return Err(p7_preflight_error(
            "P7 runner Cargo.lock is missing from release gate source inputs",
        ));
    }
    Ok(P7ReleaseGateSourceMaterial {
        manifest,
        sdk_build_fingerprint: if include_build_fingerprints {
            format!("{:x}", sdk_build_hasher.finalize())
        } else {
            String::new()
        },
        runner_build_fingerprint: if include_build_fingerprints {
            format!("{:x}", runner_build_hasher.finalize())
        } else {
            String::new()
        },
        runner_lock_fingerprint,
    })
}

pub(super) fn p7_source_manifest_from_entries(
    mut entries: Vec<P7ReleaseSourceManifestEntry>,
    schema_version: &str,
    fingerprint_contract: &str,
) -> Result<P7ReleaseSourceManifest> {
    entries.sort_by(|left, right| {
        (&left.owner, &left.relative_path).cmp(&(&right.owner, &right.relative_path))
    });
    let mut hasher = Sha256::new();
    p7_hash_fingerprint_field(&mut hasher, fingerprint_contract.as_bytes())?;
    hasher.update(
        u64::try_from(entries.len())
            .map_err(|_| p7_preflight_error("release gate source input count overflow"))?
            .to_le_bytes(),
    );
    for entry in &entries {
        p7_hash_fingerprint_field(&mut hasher, entry.owner.as_bytes())?;
        p7_hash_fingerprint_field(&mut hasher, entry.relative_path.as_bytes())?;
        p7_hash_fingerprint_field(
            &mut hasher,
            match entry.entry_kind {
                P7ReleaseSourceManifestEntryKind::RegularFile => b"regular_file",
                P7ReleaseSourceManifestEntryKind::SymbolicLink => b"symbolic_link",
            },
        )?;
        hasher.update(entry.byte_len.to_le_bytes());
        p7_hash_fingerprint_field(&mut hasher, entry.sha256.as_bytes())?;
    }
    Ok(P7ReleaseSourceManifest {
        schema_version: schema_version.to_string(),
        fingerprint_contract: fingerprint_contract.to_string(),
        source_fingerprint: format!("{:x}", hasher.finalize()),
        entries,
    })
}

pub(super) fn p7_release_gate_fingerprint_inputs(
    root: &Path,
    relatives: &[&str],
    excluded_relative_files: &[&str],
    excluded_relative_directories: &[&str],
) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for relative in relatives {
        p7_collect_release_gate_source_files(
            root,
            &root.join(relative),
            excluded_relative_files,
            excluded_relative_directories,
            &mut files,
        )?;
    }
    files.sort();
    files.dedup();
    Ok(files)
}

pub(super) fn p7_collect_release_gate_source_files(
    root: &Path,
    path: &Path,
    excluded_relative_files: &[&str],
    excluded_relative_directories: &[&str],
    files: &mut Vec<PathBuf>,
) -> Result<()> {
    if p7_release_gate_source_path_is_excluded(
        root,
        path,
        excluded_relative_files,
        excluded_relative_directories,
    )? {
        return Ok(());
    }
    let metadata = fs::symlink_metadata(path).map_err(|source| Error::Io {
        source,
        stage: "p7_preflight_stat_release_gate_source",
    })?;
    if metadata.file_type().is_file() || metadata.file_type().is_symlink() {
        files.push(path.to_path_buf());
        return Ok(());
    }
    if !metadata.file_type().is_dir() {
        return Err(p7_preflight_error(
            "P7 release gate source input must be a regular file or directory",
        ));
    }
    let mut entries = fs::read_dir(path)
        .map_err(|source| Error::Io {
            source,
            stage: "p7_preflight_read_release_gate_source_directory",
        })?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|source| Error::Io {
            source,
            stage: "p7_preflight_read_release_gate_source_directory",
        })?;
    entries.sort_by_key(|entry| entry.path());
    for entry in entries {
        p7_collect_release_gate_source_files(
            root,
            &entry.path(),
            excluded_relative_files,
            excluded_relative_directories,
            files,
        )?;
    }
    Ok(())
}

pub(super) fn p7_release_gate_source_path_is_excluded(
    root: &Path,
    path: &Path,
    excluded_relative_files: &[&str],
    excluded_relative_directories: &[&str],
) -> Result<bool> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| p7_preflight_error("release gate source input escaped its canonical root"))?;
    Ok(excluded_relative_files
        .iter()
        .any(|excluded| relative == Path::new(excluded))
        || excluded_relative_directories
            .iter()
            .any(|excluded| relative == Path::new(excluded) || relative.starts_with(excluded))
        || relative.components().any(|component| {
            component
                .as_os_str()
                .to_str()
                .is_some_and(|name| P7_RELEASE_GATE_EXCLUDED_DIRECTORY_NAMES.contains(&name))
        }))
}

pub(super) fn p7_collect_regular_files(path: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    if path.is_file() {
        files.push(path.to_path_buf());
        return Ok(());
    }
    let mut entries = fs::read_dir(path)
        .map_err(|source| Error::Io {
            source,
            stage: "p7_provenance_read_runner_build_input",
        })?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|source| Error::Io {
            source,
            stage: "p7_provenance_read_runner_build_input",
        })?;
    entries.sort_by_key(|entry| entry.path());
    for entry in entries {
        let child = entry.path();
        if child.is_dir() {
            p7_collect_regular_files(&child, files)?;
        } else if child.is_file() {
            files.push(child);
        }
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn p7_fingerprint_files_with_contract(
    root: &Path,
    files: &[PathBuf],
    contract: &str,
) -> Result<String> {
    let mut hasher = Sha256::new();
    p7_hash_fingerprint_field(&mut hasher, contract.as_bytes())?;
    let file_count = u64::try_from(files.len())
        .map_err(|_| p7_provenance_error("build input count overflow"))?;
    hasher.update(file_count.to_le_bytes());
    for file in files {
        let relative = file
            .strip_prefix(root)
            .map_err(|_| p7_provenance_error("build input is outside the fingerprint root"))?;
        p7_hash_fingerprint_field(&mut hasher, relative.to_string_lossy().as_bytes())?;
        p7_hash_fingerprint_file(&mut hasher, file)?;
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(test)]
pub(super) fn p7_hash_fingerprint_file(hasher: &mut Sha256, path: &Path) -> Result<()> {
    let file = File::open(path).map_err(|source| Error::Io {
        source,
        stage: "p7_provenance_open_runner_build_input",
    })?;
    let expected_len = file
        .metadata()
        .map_err(|source| Error::Io {
            source,
            stage: "p7_provenance_stat_runner_build_input",
        })?
        .len();
    let mut reader = BufReader::with_capacity(P7_FINGERPRINT_READ_BUFFER_BYTES, file);
    p7_hash_fingerprint_reader(hasher, expected_len, &mut reader)
}

pub(super) fn p7_hash_fingerprint_reader<R: Read + ?Sized>(
    hasher: &mut Sha256,
    expected_len: u64,
    reader: &mut R,
) -> Result<()> {
    hasher.update(expected_len.to_le_bytes());
    let mut actual_len = 0_u64;
    let mut buffer = [0_u8; P7_FINGERPRINT_READ_BUFFER_BYTES];
    loop {
        let read = reader.read(&mut buffer).map_err(|source| Error::Io {
            source,
            stage: "p7_provenance_hash_runner_build_input",
        })?;
        if read == 0 {
            break;
        }
        actual_len = actual_len
            .checked_add(
                u64::try_from(read)
                    .map_err(|_| p7_provenance_error("runner build input length overflow"))?,
            )
            .ok_or_else(|| p7_provenance_error("runner build input length overflow"))?;
        hasher.update(&buffer[..read]);
    }
    if actual_len != expected_len {
        return Err(p7_provenance_error(
            "runner build input changed while fingerprinting",
        ));
    }
    Ok(())
}

pub(super) fn p7_hash_fingerprint_field(hasher: &mut Sha256, value: &[u8]) -> Result<()> {
    let len = u64::try_from(value.len())
        .map_err(|_| p7_provenance_error("runner build fingerprint field overflow"))?;
    hasher.update(len.to_le_bytes());
    hasher.update(value);
    Ok(())
}

#[cfg(test)]
pub(super) fn p7_sha256_file(path: &Path) -> Result<String> {
    let mut file = File::open(path).map_err(|source| Error::Io {
        source,
        stage: "p7_provenance_read_runner_release_binary",
    })?;
    p7_sha256_reader(&mut file)
}

#[cfg(test)]
pub(super) fn p7_sha256_reader(reader: &mut impl Read) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = reader.read(&mut buffer).map_err(|source| Error::Io {
            source,
            stage: "p7_provenance_hash_runner_release_binary",
        })?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}
