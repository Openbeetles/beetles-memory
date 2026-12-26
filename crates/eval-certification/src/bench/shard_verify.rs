use super::*;

pub fn verify_p7_shard_bundle_with_receipt(
    benchmark_root: &Path,
    expectation: &P7ShardBundleExpectation,
) -> Result<(P7ShardBundleState, P7ArtifactLifecycleReceipt)> {
    if !p7_valid_run_id(&expectation.run_id)
        || p7_trusted_dataset(&expectation.suite).is_none()
        || expectation.shard_total == 0
        || expectation.shard_index >= expectation.shard_total
    {
        return Err(p7_provenance_error(
            "P7 shard bundle expectation is invalid",
        ));
    }
    let canonical_root = fs::canonicalize(benchmark_root).map_err(|source| Error::Io {
        source,
        stage: "p7_shard_bundle_canonicalize_root",
    })?;
    if canonical_root != benchmark_root {
        return Err(p7_provenance_error(
            "P7 shard bundle benchmark root must be canonical",
        ));
    }
    let cohort_dir = canonical_root
        .join("results/runs")
        .join(&expectation.run_id);
    let stem = format!(
        "{}.shard-{}-of-{}",
        expectation.suite, expectation.shard_index, expectation.shard_total
    );
    let summary_name = format!("{stem}.summary.json");
    let detail_name = format!("{stem}.jsonl");
    let commit_name = format!("{stem}.commit.json");
    let summary_path = cohort_dir.join(&summary_name);
    let detail_path = cohort_dir.join(&detail_name);
    let commit_path = cohort_dir.join(&commit_name);
    let mut session = P7ArtifactReadSession::default();
    let commit = session.try_read_json::<P7ShardBundleCommit>(
        &commit_path,
        &cohort_dir,
        &canonical_root,
        None,
        P7ArtifactReadKind::Control,
        "p7_shard_bundle_parse_commit",
    )?;
    if commit.is_none() {
        let summary_present = session
            .try_read_with(
                &summary_path,
                &cohort_dir,
                &canonical_root,
                None,
                P7ArtifactReadKind::Summary,
                |reader, _| {
                    std::io::copy(reader, &mut std::io::sink()).map_err(|source| Error::Io {
                        source,
                        stage: "p7_shard_bundle_probe_uncommitted_summary",
                    })
                },
            )?
            .is_some();
        let detail_present = session
            .try_read_with(
                &detail_path,
                &cohort_dir,
                &canonical_root,
                None,
                P7ArtifactReadKind::Detail,
                |reader, _| {
                    std::io::copy(reader, &mut std::io::sink()).map_err(|source| Error::Io {
                        source,
                        stage: "p7_shard_bundle_probe_uncommitted_detail",
                    })
                },
            )?
            .is_some();
        session.verify_retained()?;
        let receipt = session.lifecycle_receipt("shard_bundle_uncommitted_probe");
        let state = if summary_present || detail_present {
            P7ShardBundleState::Uncommitted(P7UncommittedShardBundle {
                summary_present,
                detail_present,
            })
        } else {
            P7ShardBundleState::Absent
        };
        return Ok((state, receipt));
    }
    let (commit, _) = commit.expect("checked committed shard bundle");
    if commit.schema_version != P7_SHARD_BUNDLE_COMMIT_SCHEMA_VERSION
        || commit.run_id != expectation.run_id
        || commit.suite != expectation.suite
        || commit.shard_index != expectation.shard_index
        || commit.shard_total != expectation.shard_total
        || commit.summary_file != summary_name
        || commit.detail_file != detail_name
        || !is_sha256(&commit.summary_sha256)
        || !is_sha256(&commit.detail_sha256)
        || !is_sha256(&commit.producer_identity_sha256)
    {
        return Err(p7_provenance_error(
            "P7 shard bundle commit manifest is invalid",
        ));
    }
    let summary = session.try_read_with(
        &summary_path,
        &cohort_dir,
        &canonical_root,
        Some(&commit.summary_sha256),
        P7ArtifactReadKind::Summary,
        |reader, admitted_len| {
            if admitted_len > P7_MAX_CONTROL_JSON_BYTES {
                return Err(p7_provenance_error(
                    "P7 shard summary exceeds its bounded parse limit",
                ));
            }
            serde_json::from_reader::<_, serde_json::Value>(reader).map_err(|source| Error::Other {
                source: Box::new(source),
                stage: "p7_shard_bundle_parse_summary",
            })
        },
    )?;
    let detail = session.try_read_with(
        &detail_path,
        &cohort_dir,
        &canonical_root,
        Some(&commit.detail_sha256),
        P7ArtifactReadKind::Detail,
        |reader, _| {
            let mut reader = BufReader::with_capacity(P7_FINGERPRINT_READ_BUFFER_BYTES, reader);
            let mut line = Vec::new();
            let mut rows = 0_u64;
            loop {
                if p7_read_bounded_line(&mut reader, &mut line, P7_MAX_DETAIL_LINE_BYTES)? == 0 {
                    break;
                }
                while matches!(line.last(), Some(b'\n' | b'\r')) {
                    line.pop();
                }
                if line.is_empty() {
                    return Err(p7_provenance_error(
                        "P7 shard detail contains an empty JSONL row",
                    ));
                }
                serde_json::from_slice::<serde_json::Value>(&line).map_err(|source| {
                    Error::Other {
                        source: Box::new(source),
                        stage: "p7_shard_bundle_parse_detail_row",
                    }
                })?;
                rows = rows
                    .checked_add(1)
                    .ok_or_else(|| p7_provenance_error("P7 shard detail row count overflow"))?;
            }
            Ok(rows)
        },
    )?;

    let state = match (summary, detail) {
        (None, None) | (Some(_), None) | (None, Some(_)) => {
            return Err(p7_provenance_error(
                "P7 committed shard bundle is incomplete",
            ));
        }
        (
            Some((summary, summary_sha256, summary_bytes)),
            Some((detail_rows, detail_sha256, detail_bytes)),
        ) => {
            let dataset = p7_trusted_dataset(&expectation.suite)
                .ok_or_else(|| p7_provenance_error("P7 shard bundle trusted dataset is missing"))?;
            let data_dir = canonical_root.join("data");
            let dataset_path = data_dir.join(dataset.file_name);
            let (input_sha256, input_bytes) = session.read_raw(
                &dataset_path,
                &data_dir,
                &canonical_root,
                Some(dataset.input_sha256),
                P7ArtifactReadKind::Dataset,
            )?;
            validate_p7_verified_shard_summary(
                &summary,
                &summary_name,
                &detail_name,
                detail_rows,
                &detail_sha256,
                dataset.file_name,
                input_bytes,
                &input_sha256,
                expectation,
            )?;
            let recorded = serde_json::from_value::<P7RecordedProducerIdentity>(
                summary
                    .get("producer")
                    .ok_or_else(|| p7_provenance_error("P7 shard summary producer is missing"))?
                    .clone(),
            )
            .map_err(|source| Error::Other {
                source: Box::new(source),
                stage: "p7_shard_bundle_commit_parse_producer_envelope",
            })?;
            if summary_sha256 != commit.summary_sha256
                || detail_sha256 != commit.detail_sha256
                || summary_bytes != commit.summary_bytes
                || detail_bytes != commit.detail_bytes
                || recorded.canonical_identity_sha256 != commit.producer_identity_sha256
            {
                return Err(p7_provenance_error(
                    "P7 shard bundle content differs from its commit manifest",
                ));
            }
            P7ShardBundleState::Complete(P7VerifiedShardBundle {
                summary,
                summary_sha256,
                detail_sha256,
                detail_rows,
            })
        }
    };
    session.verify_retained()?;
    let receipt = session.lifecycle_receipt("shard_bundle");
    Ok((state, receipt))
}

pub fn verify_p7_shard_set_with_receipt(
    benchmark_root: &Path,
    expectations: &[P7ShardBundleExpectation],
) -> Result<(Vec<P7VerifiedShardBundle>, P7ArtifactLifecycleReceipt)> {
    let first = expectations
        .first()
        .ok_or_else(|| p7_provenance_error("P7 shard set must not be empty"))?;
    if !p7_valid_run_id(&first.run_id)
        || first.shard_total != expectations.len()
        || expectations.iter().enumerate().any(|(index, expectation)| {
            expectation.run_id != first.run_id
                || expectation.suite != first.suite
                || expectation.shard_total != first.shard_total
                || expectation.shard_index != index
                || expectation.build != first.build
                || expectation.release != first.release
                || expectation.execution_kind != first.execution_kind
                || expectation.cohort_admission_sha256 != first.cohort_admission_sha256
        })
    {
        return Err(p7_provenance_error(
            "P7 shard set coordinates or producer identity are not globally exact",
        ));
    }
    let dataset = p7_trusted_dataset(&first.suite)
        .ok_or_else(|| p7_provenance_error("P7 shard set trusted dataset is missing"))?;
    let canonical_root = fs::canonicalize(benchmark_root).map_err(|source| Error::Io {
        source,
        stage: "p7_shard_set_canonicalize_root",
    })?;
    if canonical_root != benchmark_root {
        return Err(p7_provenance_error(
            "P7 shard set benchmark root must be canonical",
        ));
    }
    let cohort_dir = canonical_root.join("results/runs").join(&first.run_id);
    let data_dir = canonical_root.join("data");
    let dataset_path = data_dir.join(dataset.file_name);
    let mut session = P7ArtifactReadSession::default();
    let (input_sha256, input_bytes) = session.read_raw(
        &dataset_path,
        &data_dir,
        &canonical_root,
        Some(dataset.input_sha256),
        P7ArtifactReadKind::Dataset,
    )?;
    let mut bundles = Vec::with_capacity(expectations.len());
    for expectation in expectations {
        bundles.push(verify_p7_committed_shard_in_session(
            &canonical_root,
            &cohort_dir,
            dataset.file_name,
            input_bytes,
            &input_sha256,
            expectation,
            &mut session,
        )?);
    }
    session.verify_retained()?;
    let receipt = session.lifecycle_receipt("shard_set");
    Ok((bundles, receipt))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn verify_p7_committed_shard_in_session(
    canonical_root: &Path,
    cohort_dir: &Path,
    dataset_file_name: &str,
    input_bytes: u64,
    input_sha256: &str,
    expectation: &P7ShardBundleExpectation,
    session: &mut P7ArtifactReadSession,
) -> Result<P7VerifiedShardBundle> {
    let stem = format!(
        "{}.shard-{}-of-{}",
        expectation.suite, expectation.shard_index, expectation.shard_total
    );
    let summary_name = format!("{stem}.summary.json");
    let detail_name = format!("{stem}.jsonl");
    let commit_name = format!("{stem}.commit.json");
    let (commit, _) = session.read_json::<P7ShardBundleCommit>(
        &cohort_dir.join(commit_name),
        cohort_dir,
        canonical_root,
        None,
        P7ArtifactReadKind::Control,
        "p7_shard_set_parse_commit",
    )?;
    if commit.schema_version != P7_SHARD_BUNDLE_COMMIT_SCHEMA_VERSION
        || commit.run_id != expectation.run_id
        || commit.suite != expectation.suite
        || commit.shard_index != expectation.shard_index
        || commit.shard_total != expectation.shard_total
        || commit.summary_file != summary_name
        || commit.detail_file != detail_name
        || !is_sha256(&commit.summary_sha256)
        || !is_sha256(&commit.detail_sha256)
        || !is_sha256(&commit.producer_identity_sha256)
    {
        return Err(p7_provenance_error(
            "P7 shard set commit manifest is invalid",
        ));
    }
    let (summary, summary_sha256, summary_bytes) = session.read_with(
        &cohort_dir.join(&summary_name),
        cohort_dir,
        canonical_root,
        Some(&commit.summary_sha256),
        P7ArtifactReadKind::Summary,
        |reader, admitted_len| {
            if admitted_len > P7_MAX_CONTROL_JSON_BYTES {
                return Err(p7_provenance_error(
                    "P7 shard set summary exceeds its parse cap",
                ));
            }
            serde_json::from_reader::<_, serde_json::Value>(reader).map_err(|source| Error::Other {
                source: Box::new(source),
                stage: "p7_shard_set_parse_summary",
            })
        },
    )?;
    let (detail_rows, detail_sha256, detail_bytes) = session.read_with(
        &cohort_dir.join(&detail_name),
        cohort_dir,
        canonical_root,
        Some(&commit.detail_sha256),
        P7ArtifactReadKind::Detail,
        |reader, _| {
            let mut reader = BufReader::with_capacity(P7_FINGERPRINT_READ_BUFFER_BYTES, reader);
            let mut line = Vec::new();
            let mut rows = 0_u64;
            while p7_read_bounded_line(&mut reader, &mut line, P7_MAX_DETAIL_LINE_BYTES)? != 0 {
                while matches!(line.last(), Some(b'\n' | b'\r')) {
                    line.pop();
                }
                if line.is_empty() {
                    return Err(p7_provenance_error(
                        "P7 shard set detail contains an empty JSONL row",
                    ));
                }
                serde_json::from_slice::<serde_json::Value>(&line).map_err(|source| {
                    Error::Other {
                        source: Box::new(source),
                        stage: "p7_shard_set_parse_detail_row",
                    }
                })?;
                rows = rows
                    .checked_add(1)
                    .ok_or_else(|| p7_provenance_error("P7 shard set row count overflow"))?;
            }
            Ok(rows)
        },
    )?;
    validate_p7_verified_shard_summary(
        &summary,
        &summary_name,
        &detail_name,
        detail_rows,
        &detail_sha256,
        dataset_file_name,
        input_bytes,
        input_sha256,
        expectation,
    )?;
    let recorded = serde_json::from_value::<P7RecordedProducerIdentity>(
        summary
            .get("producer")
            .ok_or_else(|| p7_provenance_error("P7 shard set producer is missing"))?
            .clone(),
    )
    .map_err(|source| Error::Other {
        source: Box::new(source),
        stage: "p7_shard_set_parse_producer_envelope",
    })?;
    if summary_sha256 != commit.summary_sha256
        || detail_sha256 != commit.detail_sha256
        || summary_bytes != commit.summary_bytes
        || detail_bytes != commit.detail_bytes
        || recorded.canonical_identity_sha256 != commit.producer_identity_sha256
    {
        return Err(p7_provenance_error(
            "P7 shard set bundle differs from its commit manifest",
        ));
    }
    Ok(P7VerifiedShardBundle {
        summary,
        summary_sha256,
        detail_sha256,
        detail_rows,
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn validate_p7_verified_shard_summary(
    summary: &serde_json::Value,
    summary_name: &str,
    detail_name: &str,
    detail_rows: u64,
    detail_sha256: &str,
    dataset_file_name: &str,
    input_bytes: u64,
    input_sha256: &str,
    expectation: &P7ShardBundleExpectation,
) -> Result<()> {
    let producer = p7_parse_recorded_shard_producer(
        summary
            .get("producer")
            .ok_or_else(|| p7_provenance_error("P7 shard summary is missing producer"))?,
    )?;
    let expected_limit =
        serde_json::to_value(expectation.limit).map_err(|source| Error::Other {
            source: Box::new(source),
            stage: "p7_shard_bundle_encode_limit",
        })?;
    let expected_question_limit =
        serde_json::to_value(expectation.question_limit).map_err(|source| Error::Other {
            source: Box::new(source),
            stage: "p7_shard_bundle_encode_question_limit",
        })?;
    let expected_question_index =
        serde_json::to_value(expectation.question_index).map_err(|source| Error::Other {
            source: Box::new(source),
            stage: "p7_shard_bundle_encode_question_index",
        })?;
    let expected_input_file = format!("data/{dataset_file_name}");
    if summary
        .get("completed")
        .and_then(serde_json::Value::as_bool)
        != Some(true)
        || summary.get("run_id").and_then(serde_json::Value::as_str)
            != Some(expectation.run_id.as_str())
        || summary.get("suite").and_then(serde_json::Value::as_str)
            != Some(expectation.suite.as_str())
        || summary
            .get("shard_index")
            .and_then(serde_json::Value::as_u64)
            != Some(expectation.shard_index as u64)
        || summary
            .get("shard_total")
            .and_then(serde_json::Value::as_u64)
            != Some(expectation.shard_total as u64)
        || summary.get("limit") != Some(&expected_limit)
        || summary.get("question_limit") != Some(&expected_question_limit)
        || summary.get("question_index") != Some(&expected_question_index)
        || summary
            .get("input_file")
            .and_then(serde_json::Value::as_str)
            != Some(expected_input_file.as_str())
        || summary
            .get("input_bytes")
            .and_then(serde_json::Value::as_u64)
            != Some(input_bytes)
        || summary
            .get("input_sha256")
            .and_then(serde_json::Value::as_str)
            != Some(input_sha256)
        || summary
            .get("detail_file")
            .and_then(serde_json::Value::as_str)
            != Some(detail_name)
        || summary
            .get("summary_file")
            .and_then(serde_json::Value::as_str)
            != Some(summary_name)
        || summary.get("questions").and_then(serde_json::Value::as_u64) != Some(detail_rows)
    {
        return Err(p7_provenance_error(
            "P7 completed shard bundle coordinates or row count mismatch",
        ));
    }
    let release = &expectation.release;
    let build = &expectation.build;
    if producer.schema_version != P7_SHARD_PRODUCER_PROVENANCE_SCHEMA_VERSION
        || producer.execution_kind != expectation.execution_kind
        || producer.run_id != expectation.run_id
        || producer.contract_version != P7_CONTRACT_VERSION
        || producer.sdk_report_schema_version != MEMORY_RECALL_DELIVERY_SCHEMA_VERSION
        || producer.sdk_build_fingerprint != build.sdk_build_fingerprint
        || producer.runner_build_fingerprint != build.runner_build_fingerprint
        || producer.runner_lock_fingerprint != build.runner_lock_fingerprint
        || producer.executable_sha256 != build.executable_sha256
        || producer.build_profile != build.build_profile
        || producer.gate_attestation_sha256 != release.gate_attestation_sha256
        || producer.release_metadata_sha256 != release.release_metadata_sha256
        || producer.gate_source_fingerprint != release.gate_source_fingerprint
        || producer.gate_source_manifest_sha256 != release.gate_source_manifest_sha256
        || producer.gate_ids != release.gate_ids
        || producer.cohort_admission_sha256 != expectation.cohort_admission_sha256
        || producer.input_sha256 != input_sha256
        || producer.detail_schema_version != P7_DETAIL_SCHEMA_VERSION
        || producer.detail_sha256 != detail_sha256
    {
        return Err(p7_provenance_error(
            "P7 completed shard producer or detail binding mismatch",
        ));
    }
    Ok(())
}

pub fn verify_p7_merged_resume_with_receipt(
    benchmark_root: &Path,
    run_id: &str,
    suite: &str,
    expected: &serde_json::Value,
) -> Result<(
    Option<(serde_json::Value, String)>,
    P7ArtifactLifecycleReceipt,
)> {
    if !p7_valid_run_id(run_id) || p7_trusted_dataset(suite).is_none() {
        return Err(p7_provenance_error(
            "P7 merged resume coordinates are invalid",
        ));
    }
    let canonical_root = fs::canonicalize(benchmark_root).map_err(|source| Error::Io {
        source,
        stage: "p7_merged_resume_canonicalize_root",
    })?;
    if canonical_root != benchmark_root {
        return Err(p7_provenance_error(
            "P7 merged resume benchmark root must be canonical",
        ));
    }
    let cohort_dir = canonical_root.join("results/runs").join(run_id);
    let summary_name = format!("{suite}.merged.summary.json");
    let merged_path = cohort_dir.join(&summary_name);
    let commit_path = cohort_dir.join(format!("{suite}.merged.commit.json"));
    let mut session = P7ArtifactReadSession::default();
    let Some((commit, _)) = session.try_read_json::<P7MergedBundleCommit>(
        &commit_path,
        &cohort_dir,
        &canonical_root,
        None,
        P7ArtifactReadKind::Control,
        "p7_merged_resume_parse_commit",
    )?
    else {
        session.verify_retained()?;
        let receipt = session.lifecycle_receipt("merged_resume_uncommitted");
        return Ok((None, receipt));
    };
    if commit.schema_version != P7_MERGED_BUNDLE_COMMIT_SCHEMA_VERSION
        || commit.run_id != run_id
        || commit.suite != suite
        || commit.summary_file != summary_name
        || !is_sha256(&commit.summary_sha256)
    {
        return Err(p7_provenance_error("P7 merged commit manifest is invalid"));
    }
    let material = session
        .try_read_with(
            &merged_path,
            &cohort_dir,
            &canonical_root,
            Some(&commit.summary_sha256),
            P7ArtifactReadKind::Summary,
            |reader, admitted_len| {
                if admitted_len > P7_MAX_CONTROL_JSON_BYTES {
                    return Err(p7_provenance_error(
                        "P7 merged summary exceeds its parse cap",
                    ));
                }
                serde_json::from_reader::<_, serde_json::Value>(reader).map_err(|source| {
                    Error::Other {
                        source: Box::new(source),
                        stage: "p7_merged_resume_parse",
                    }
                })
            },
        )?
        .ok_or_else(|| p7_provenance_error("P7 committed merged summary is missing"))?;
    let material_mismatch = {
        let (existing, digest, bytes) = &material;
        existing != expected || digest != &commit.summary_sha256 || *bytes != commit.summary_bytes
    };
    if material_mismatch {
        return Err(p7_provenance_error(
            "P7 immutable merged summary differs from validated shards",
        ));
    }
    session.verify_retained()?;
    let receipt = session.lifecycle_receipt("merged_resume");
    let (value, digest, _) = material;
    Ok((Some((value, digest)), receipt))
}

pub(super) fn p7_expected_maximum_rss_child_args(
    benchmark_root: &Path,
    run_id: &str,
) -> Vec<String> {
    [
        "--root".to_string(),
        benchmark_root.to_string_lossy().into_owned(),
        "--run-id".to_string(),
        run_id.to_string(),
        "--suite".to_string(),
        P7_MAXIMUM_RSS_SUITE.to_string(),
        "--shard-index".to_string(),
        "0".to_string(),
        "--shard-total".to_string(),
        "1".to_string(),
        "--limit".to_string(),
        "1".to_string(),
        "--question-index".to_string(),
        P7_MAXIMUM_RSS_QUESTION_INDEX.to_string(),
    ]
    .into_iter()
    .collect()
}

pub(super) fn validate_p7_maximum_rss_measurement_contract(
    measurement: &P7MaximumRssMeasurementReport,
    benchmark_root: &Path,
    run_id: &str,
    preflight: &P7RunnerPreflightReport,
) -> Result<()> {
    if measurement.schema_version != P7_MAXIMUM_RSS_MEASUREMENT_SCHEMA_VERSION
        || measurement.run_id != run_id
        || measurement.child_exit_status != 0
        || measurement.child_executable_canonical_path != preflight.executable_canonical_path
        || measurement.child_executable_sha256 != preflight.executable_sha256
        || !is_sha256(&measurement.child_executable_sha256)
        || measurement.child_args != p7_expected_maximum_rss_child_args(benchmark_root, run_id)
        || measurement.maximum_rss_bytes == 0
        || measurement.supervisor_receipt.schema_version != "p7_sealed_process_receipt_v1"
        || measurement.supervisor_receipt.maximum_rss_bytes != measurement.maximum_rss_bytes
        || measurement
            .supervisor_receipt
            .sealed_executable_sha256
            .as_deref()
            != Some(measurement.child_executable_sha256.as_str())
        || measurement.supervisor_receipt.pid == 0
        || measurement.supervisor_receipt.process_group <= 0
        || !is_sha256(&measurement.runner_stdout.sha256)
        || !is_sha256(&measurement.runner_stderr.sha256)
    {
        return Err(p7_provenance_error(
            "P7 maximum RSS measurement contract mismatch",
        ));
    }
    Ok(())
}

pub(super) fn validate_p7_measured_artifact_identity(
    recorded: &P7MeasuredArtifactIdentity,
    actual: &P7OpenedArtifact,
) -> Result<()> {
    if recorded.byte_len != actual.freshness.len || recorded.sha256 != actual.sha256 {
        return Err(p7_provenance_error(
            "P7 RSS retained-FD artifact identity differs from the published path",
        ));
    }
    #[cfg(unix)]
    if recorded.device != actual.freshness.device || recorded.inode != actual.freshness.inode {
        return Err(p7_provenance_error(
            "P7 RSS retained-FD device or inode differs from the published path",
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn validate_p7_maximum_rss_summary_contract(
    summary: &serde_json::Value,
    run_id: &str,
    dataset: P7TrustedDataset,
    input_path: &Path,
    input_bytes: u64,
    detail_path: &Path,
    summary_path: &Path,
    detail_sha256: &str,
    preflight: &P7RunnerPreflightReport,
) -> Result<()> {
    let producer_value = summary
        .get("producer")
        .ok_or_else(|| p7_provenance_error("P7 RSS summary producer is missing"))?;
    let producer = p7_parse_recorded_shard_producer(producer_value)?;
    let elapsed_secs = summary
        .get("elapsed_secs")
        .and_then(serde_json::Value::as_f64)
        .ok_or_else(|| p7_provenance_error("P7 RSS elapsed time missing"))?;
    if p7_required_str(summary, "run_id", "P7 RSS summary run_id missing")? != run_id
        || p7_required_str(summary, "suite", "P7 RSS summary suite missing")?
            != P7_MAXIMUM_RSS_SUITE
        || p7_required_usize(summary, "shard_index", "P7 RSS shard index missing")? != 0
        || p7_required_usize(summary, "shard_total", "P7 RSS shard total missing")? != 1
        || p7_required_usize(summary, "samples", "P7 RSS sample count missing")? != 1
        || p7_required_usize(summary, "questions", "P7 RSS question count missing")? != 1
        || p7_required_usize(summary, "write_errors", "P7 RSS write error count missing")? != 0
        || p7_required_usize(
            summary,
            "recall_errors",
            "P7 RSS recall error count missing",
        )? != 0
        || p7_required_usize(summary, "limit", "P7 RSS limit missing")? != 1
        || !summary
            .get("question_limit")
            .is_some_and(serde_json::Value::is_null)
        || p7_required_usize(summary, "question_index", "P7 RSS question index missing")?
            != P7_MAXIMUM_RSS_QUESTION_INDEX
        || !p7_required_bool(summary, "completed", "P7 RSS completion flag missing")?
        || p7_required_str(summary, "input_file", "P7 RSS input path missing")?
            != input_path.to_str().unwrap_or("")
        || summary
            .get("input_bytes")
            .and_then(serde_json::Value::as_u64)
            != Some(input_bytes)
        || p7_required_str(summary, "input_sha256", "P7 RSS input digest missing")?
            != dataset.input_sha256
        || p7_required_str(summary, "detail_file", "P7 RSS detail path missing")?
            != detail_path.to_str().unwrap_or("")
        || p7_required_str(summary, "summary_file", "P7 RSS summary path missing")?
            != summary_path.to_str().unwrap_or("")
        || !elapsed_secs.is_finite()
        || elapsed_secs <= 0.0
        || producer.schema_version != P7_SHARD_PRODUCER_PROVENANCE_SCHEMA_VERSION
        || producer.execution_kind != P7ProducerExecutionKind::MaximumRssDiagnostic
        || producer.run_id != run_id
        || producer.contract_version != P7_CONTRACT_VERSION
        || producer.sdk_report_schema_version != MEMORY_RECALL_DELIVERY_SCHEMA_VERSION
        || producer.sdk_build_fingerprint != preflight.sdk_build_fingerprint
        || producer.runner_build_fingerprint != preflight.runner_build_fingerprint
        || producer.runner_lock_fingerprint != preflight.runner_lock_fingerprint
        || producer.executable_sha256 != preflight.executable_sha256
        || producer.gate_attestation_sha256 != preflight.gate_attestation_sha256
        || producer.release_metadata_sha256 != preflight.release_metadata_sha256
        || producer.gate_source_fingerprint != preflight.gate_source_fingerprint
        || producer.gate_source_manifest_sha256 != preflight.gate_source_manifest_sha256
        || producer.gate_ids != preflight.gate_ids
        || producer.build_profile != "release"
        || !producer.cohort_admission_sha256.is_empty()
        || producer.input_sha256 != dataset.input_sha256
        || !p7_detail_schema_supported(&producer.detail_schema_version)
        || producer.detail_sha256 != detail_sha256
    {
        return Err(p7_provenance_error(
            "P7 maximum RSS summary contract mismatch",
        ));
    }
    Ok(())
}

#[cfg(test)]
#[cfg(unix)]
pub(super) fn p7_require_regular_file(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path).map_err(|source| Error::Io {
        source,
        stage: "p7_maximum_rss_stat_artifact",
    })?;
    if !metadata.file_type().is_file() || metadata.file_type().is_symlink() {
        return Err(p7_provenance_error(
            "P7 RSS evidence path must be a regular file",
        ));
    }
    let canonical = fs::canonicalize(path).map_err(|source| Error::Io {
        source,
        stage: "p7_maximum_rss_canonicalize_artifact",
    })?;
    if canonical != path {
        return Err(p7_provenance_error(
            "P7 RSS evidence path must not traverse symlinks",
        ));
    }
    Ok(())
}

pub(super) fn p7_require_canonical_real_directory(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path).map_err(|source| Error::Io {
        source,
        stage: "p7_provenance_stat_owner_directory",
    })?;
    if !metadata.file_type().is_dir() || metadata.file_type().is_symlink() {
        return Err(p7_provenance_error(
            "P7 evidence owner must be a real directory",
        ));
    }
    let canonical = fs::canonicalize(path).map_err(|source| Error::Io {
        source,
        stage: "p7_provenance_canonicalize_owner_directory",
    })?;
    if canonical != path {
        return Err(p7_provenance_error(
            "P7 evidence owner directory must be canonical",
        ));
    }
    Ok(())
}
