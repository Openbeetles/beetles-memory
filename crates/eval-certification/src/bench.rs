use bm_core::{Error, Result};
use bm_sdk::{
    MEMORY_PROJECTION_DELIVERY_DIGEST_SCHEMA_VERSION, MEMORY_RECALL_DELIVERY_SCHEMA_VERSION,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, Metadata},
    io::{BufRead, BufReader, Read},
    path::{Component, Path, PathBuf},
    process::Command,
    rc::Rc,
    time::{Duration, SystemTime},
};

#[cfg(test)]
use crate::build_support::{P7_OPERATOR_BUILD_FINGERPRINT_CONTRACT, P7_OPERATOR_BUILD_INPUTS};
use crate::build_support::{P7_SDK_BUILD_FINGERPRINT_CONTRACT, P7_SDK_BUILD_INPUTS};
use crate::p7_process::{
    run_p7_bounded_command, run_p7_bounded_retained_executable, P7ProcessLimits,
    P7ProcessTermination,
};
use crate::p7_secure_fs::P7RetainedDirectoryOwner;
use crate::retained_artifact_fs::HashingReader;

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

const P7_CONTRACT_VERSION: &str = "p7_recall_delivery_v2";
const P7_PRODUCER_IDENTITY_SCHEMA_VERSION: &str = "p7_producer_identity_v2";
const P7_RECORDED_PRODUCER_IDENTITY_SCHEMA_VERSION: &str = "p7_recorded_producer_identity_v1";
const P7_VERIFIER_IDENTITY_SCHEMA_VERSION: &str = "p7_verifier_identity_v2";
pub const P7_VERIFIER_RELEASE_MANIFEST_SCHEMA_VERSION: &str = "p7_verifier_release_manifest_v1";
pub const P7_VERIFIER_RELEASE_MANIFEST_FILE_NAME: &str = "verifier-release-manifest.json";
pub const P7_VERIFIER_RELEASES_DIR: &str = "verifier/releases";
const P7_VERIFICATION_RECEIPT_SCHEMA_VERSION: &str = "p7_verification_receipt_v2";
const P7_VERIFICATION_POLICY_CONTRACT: &str = "p7_verification_policy_v2";
pub const P7_DETAIL_SCHEMA_VERSION: &str = "p7_question_detail_v1";
const P7_MAX_DETAIL_LINE_BYTES: usize = 16 * 1024 * 1024;
const P7_MAX_DATASET_OBJECT_BYTES: usize = 16 * 1024 * 1024;
const P7_MAX_DETAIL_ARTIFACT_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const P7_MAX_ALL_DETAIL_ARTIFACT_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const P7_QUESTION_EVALUATION_SCHEMA_VERSION: &str = "p7_question_evaluation_v1";
const P7_SOUL_REGRESSION_GATE_SCHEMA_VERSION: &str = "p7_soul_regression_gate_v1";
const P7_VERIFIER_PERFORMANCE_SCHEMA_VERSION: &str = "p7_verifier_performance_v2";
const P7_ARTIFACT_LIFECYCLE_RECEIPT_SCHEMA_VERSION: &str = "p7_artifact_read_lifecycle_receipt_v1";
const P7_VERIFIER_MAX_WALL_TIME: Duration = Duration::from_secs(30 * 60);
const P7_VERIFIER_MAX_GLOBAL_ARTIFACT_BYTES: u64 = 10 * 1024 * 1024 * 1024;
const P7_MAX_CONTROL_JSON_BYTES: u64 = 64 * 1024 * 1024;
const P7_MAX_RSS_STDOUT_BYTES: u64 = 64 * 1024 * 1024;
const P7_MAX_RSS_STDERR_BYTES: u64 = 4 * 1024 * 1024;
const P7_MAX_RETAINED_ARTIFACT_HANDLES: usize = 4096;
const P7_PROCESS_STDOUT_CAP_BYTES: u64 = 64 * 1024 * 1024;
const P7_PROCESS_STDERR_CAP_BYTES: u64 = 64 * 1024 * 1024;
const P7_PROCESS_TOTAL_CAP_BYTES: u64 = 96 * 1024 * 1024;
const P7_MAX_RELEASE_SOURCE_FILES: usize = 4096;
const P7_RUNNER_PROJECTION_DIGEST_OBSERVATION_SCHEMA_VERSION: &str =
    "p7_runner_projection_digest_observation_v2";
const P7_PROJECTION_OWNER_IDENTITY_TOKEN_PREFIX: &str = "projection-owner-token:";
const P7_TRUSTED_SDK_BUILD_FINGERPRINT: &str = env!("BM_P7_TRUSTED_SDK_BUILD_FINGERPRINT");
const P7_EMBEDDED_OPERATOR_BUILD_FINGERPRINT: &str = env!("BM_P7_OPERATOR_BUILD_FINGERPRINT");
const P7_BUILD_SOURCE_ATTESTATION: &str = env!("BM_P7_BUILD_SOURCE_ATTESTATION");
const P7_WORKSPACE_BUILD_SOURCE_ATTESTATION: &str = "workspace_source";
const P7_FROZEN_ANCHOR_SHA256: &str = env!("BM_P7_FROZEN_ANCHOR_SHA256");
const P7_FROZEN_ANCHOR_GENERATOR_RECEIPT_SHA256: &str =
    env!("BM_P7_FROZEN_ANCHOR_GENERATOR_RECEIPT_SHA256");
const P7_OPERATOR_BUILD_PROFILE: &str = env!("BM_P7_OPERATOR_BUILD_PROFILE");
const P7_OPERATOR_BUILD_FEATURES: &str = env!("BM_P7_OPERATOR_BUILD_FEATURES");
const P7_RUNNER_RELEASES_DIR: &str = "releases";
const P7_RUNNER_RELEASE_FILE_NAME: &str = "beetle-memory-external-bench-runner";
pub const P7_RELEASE_GATE_ATTESTATION_FILE_NAME: &str = "release-gate-attestation.json";
pub const P7_RELEASE_GATE_SOURCE_MANIFEST_FILE_NAME: &str = "release-gate-source-manifest.json";
pub const P7_RELEASE_METADATA_FILE_NAME: &str = "release-metadata.json";
pub const P7_RELEASE_GATE_ATTESTATION_SCHEMA_VERSION: &str = "p7_release_gate_attestation_v2";
pub const P7_RELEASE_GATE_SOURCE_MANIFEST_SCHEMA_VERSION: &str =
    "p7_release_gate_source_manifest_v2";
pub const P7_RELEASE_GATE_ORCHESTRATOR_CONTRACT: &str =
    "p7_content_addressed_release_gate_orchestrator_v3";
pub const P7_RELEASE_GATE_PLAN_SCHEMA_VERSION: &str = "p7_release_gate_plan_v2";
pub const P7_RELEASE_METADATA_SCHEMA_VERSION: &str = "p7_content_addressed_release_metadata_v2";
pub const P7_RELEASE_GATE_SOURCE_FINGERPRINT_CONTRACT: &str = "p7_release_gate_source_sha256_v3";
pub const P7_PRODUCER_SEMANTIC_SOURCE_MANIFEST_SCHEMA_VERSION: &str =
    "p7_producer_semantic_source_manifest_v1";
pub const P7_PRODUCER_SEMANTIC_SOURCE_FINGERPRINT_CONTRACT: &str =
    "p7_producer_semantic_source_sha256_v1";
pub const P7_FROZEN_RUNNER_IDENTITY_RELATIVE_PATH: &str =
    "crates/eval-certification/src/bin/bm-w4-external-noisy-wall/p7_frozen_runner_identity.rs";
pub const P7_RUNNER_PREFLIGHT_SCHEMA_VERSION: &str = "p7_runner_preflight_v3";
pub const P7_COHORT_ADMISSION_SCHEMA_VERSION: &str = "p7_cohort_admission_v1";
pub const P7_COHORT_ADMISSION_FILE_NAME: &str = "cohort-admission.json";
pub const P7_SHARD_PRODUCER_PROVENANCE_SCHEMA_VERSION: &str = "p7_shard_producer_provenance_v2";
pub const P7_MERGED_PROVENANCE_SCHEMA_VERSION: &str = "p7_merged_provenance_v2";
pub const P7_REQUIRED_RELEASE_GATE_IDS: [&str; 14] = [
    "agent-memory-fmt",
    "agent-memory-check",
    "agent-memory-clippy",
    "agent-memory-test",
    "agent-memory-write-transaction-contract",
    "agent-memory-next-gen-plan-contract",
    "agent-memory-cross-target-compile-contract",
    "agent-memory-linux-execution-authority",
    "runner-fmt",
    "runner-test",
    "runner-clippy",
    "runner-shell-syntax",
    "runner-full-wall-fake",
    "runner-max-rss-fake",
];
const P7_PRODUCER_SEMANTIC_AGENT_MEMORY_INPUTS: [&str; 17] = [
    "Cargo.toml",
    "Cargo.lock",
    "crates/core/Cargo.toml",
    "crates/core/src",
    "crates/sdk/Cargo.toml",
    "crates/sdk/src",
    "crates/eval-certification/Cargo.toml",
    "crates/eval-certification/build.rs",
    "crates/eval-certification/src/lib.rs",
    "crates/eval-certification/src/bench.rs",
    "crates/eval-certification/src/bench",
    "crates/eval-certification/src/p7_process.rs",
    "crates/eval-certification/src/p7_secure_fs.rs",
    "crates/eval-certification/src/p7_secure_fs",
    "crates/eval-certification/src/retained_artifact_fs.rs",
    "crates/eval-certification/src/retained_artifact_fs",
    "crates/eval-certification/src/sealed_execution.rs",
];
const P7_PRODUCER_SEMANTIC_RUNNER_INPUTS: [&str; 5] = [
    "Cargo.toml",
    "Cargo.lock",
    "build.rs",
    "src",
    "run_full_p7_wall.sh",
];
const P7_AGENT_MEMORY_RELEASE_GATE_SOURCE_INPUTS: [&str; 1] = ["."];
const P7_RUNNER_RELEASE_GATE_SOURCE_INPUTS: [&str; 1] = ["."];
const P7_AGENT_MEMORY_RELEASE_GATE_EXCLUDED_DIRECTORIES: [&str; 3] =
    ["memory", "results", "crates/sdk/memory"];
const P7_RUNNER_RELEASE_GATE_EXCLUDED_DIRECTORIES: [&str; 1] = ["releases"];
const P7_RELEASE_GATE_EXCLUDED_DIRECTORY_NAMES: [&str; 10] = [
    ".git",
    ".agents",
    ".codex",
    ".DS_Store",
    "target",
    "node_modules",
    "dist",
    "cache",
    ".cache",
    "logs",
];
const P7_RUNNER_BUILD_FINGERPRINT_CONTRACT: &str = "p7_runner_build_inputs_sha256_v2";
const P7_RUNNER_BUILD_INPUTS: [&str; 4] = ["Cargo.toml", "Cargo.lock", "build.rs", "src"];
const P7_FINGERPRINT_READ_BUFFER_BYTES: usize = 64 * 1024;
const P7_MAXIMUM_RSS_EVIDENCE_SCHEMA_VERSION: &str = "p7_maximum_rss_evidence_v3";
pub const P7_MAXIMUM_RSS_MEASUREMENT_SCHEMA_VERSION: &str = "p7_maximum_rss_measurement_v3";
pub const P7_MAXIMUM_RSS_MEASUREMENT_FILE_NAME: &str = "maximum-rss-measurement.json";
pub const P7_MAXIMUM_RSS_REPORT_FILE_NAME: &str = "maximum-rss-report.json";
const P7_MAXIMUM_RSS_SUITE: &str = "longmemeval_m_cleaned";
const P7_MAXIMUM_RSS_DATASET_INDEX: usize = 0;
const P7_MAXIMUM_RSS_QUESTION_INDEX: usize = 0;
const P7_MAXIMUM_RSS_LIMIT_BYTES: u64 = 6 * 1024 * 1024 * 1024;
const P7_MAXIMUM_RSS_ARTIFACT_STEM: &str =
    "longmemeval_m_cleaned.shard-0-of-1.limit-1.question-index-0";
const P7_ABLATION_METHOD: &str = "sdk_eval_recall_off_run_v1";
const P7_REQUIRED_ABLATION_SLICES: [&str; 7] = [
    "facet_off",
    "rank_fusion_off",
    "coverage_selection_off",
    "delivery_relevance_fusion_off",
    "evidence_family_rotation_off",
    "render_capsule_off",
    "capsule_dedupe_off",
];

#[path = "bench/artifact_session.rs"]
mod artifact_session;
#[path = "bench/cohort_verify.rs"]
mod cohort_verify;
#[path = "bench/detail_ablation.rs"]
mod detail_ablation;
#[path = "bench/detail_gold_matching.rs"]
mod detail_gold_matching;
#[path = "bench/detail_recompute.rs"]
mod detail_recompute;
#[path = "bench/preflight_and_gate_plan.rs"]
mod preflight_and_gate_plan;
#[path = "bench/release_publish.rs"]
mod release_publish;
#[path = "bench/shard_verify.rs"]
mod shard_verify;
#[path = "bench/summary_types.rs"]
mod summary_types;
#[path = "bench/types.rs"]
mod types;
#[path = "bench/wall_eval.rs"]
mod wall_eval;

pub use cohort_verify::*;
pub use preflight_and_gate_plan::*;
pub use release_publish::*;
pub use shard_verify::*;
pub use summary_types::*;
pub use types::*;
pub use wall_eval::*;

#[cfg(test)]
use artifact_session::p7_platform_file_identity;
use artifact_session::P7ArtifactReadKind;
#[cfg(test)]
use artifact_session::P7ArtifactReadLedger;
use artifact_session::P7ArtifactReadSession;
use artifact_session::P7OpenedArtifact;
#[cfg(test)]
use artifact_session::P7RegularArtifactSnapshot;
use artifact_session::P7RegularFileFreshness;
use cohort_verify::validate_p7_frozen_release_binding;
#[cfg(all(test, target_os = "linux"))]
use cohort_verify::validate_p7_producer_preflight_report;
use cohort_verify::validate_p7_release_identity_against_disk;
use cohort_verify::validate_p7_release_shard_full_run;
use cohort_verify::validate_p7_runner_disk_provenance;
use detail_ablation::accumulate_p7_ablation;
use detail_ablation::accumulate_p7_loss;
use detail_ablation::accumulate_p7_production_delivery;
#[cfg(test)]
use detail_ablation::validate_p7_runner_projection_digest_observation;
use detail_gold_matching::add_facet_ablation;
use detail_gold_matching::add_index_diagnostics;
use detail_gold_matching::add_p7_loss;
use detail_gold_matching::add_p7_production_delivery;
use detail_gold_matching::add_stage_hit_counts;
use detail_gold_matching::add_w41_diagnostics;
use detail_gold_matching::p7_ablation_candidates;
use detail_gold_matching::p7_affected_ablation_candidate_ids;
#[cfg(test)]
use detail_gold_matching::p7_all_gold_hit;
#[cfg(test)]
use detail_gold_matching::p7_any_gold_hit;
use detail_gold_matching::p7_authoritative_evidence_index;
use detail_gold_matching::p7_candidate_evidence_groups;
use detail_gold_matching::p7_candidate_evidence_map;
use detail_gold_matching::p7_canonical_groups;
use detail_gold_matching::p7_delivery_candidate_ids;
#[cfg(test)]
use detail_gold_matching::p7_gold_group_hit_count;
use detail_gold_matching::p7_increment;
use detail_gold_matching::p7_increment_i64;
use detail_gold_matching::p7_loss_entry_groups;
use detail_gold_matching::p7_match_gold_groups;
use detail_gold_matching::p7_matched_gold_group_set;
use detail_gold_matching::p7_optional_str;
use detail_gold_matching::p7_rendered_candidates_from_delivery;
use detail_gold_matching::p7_rendered_sources_from_delivery;
use detail_gold_matching::p7_require_full_candidate_bindings;
use detail_gold_matching::p7_require_rendered_candidate_bindings;
use detail_gold_matching::p7_required_array;
use detail_gold_matching::p7_required_bool;
use detail_gold_matching::p7_required_i64;
use detail_gold_matching::p7_required_str;
use detail_gold_matching::p7_required_usize;
use detail_gold_matching::p7_row_string_array;
use detail_gold_matching::p7_selected_candidates_from_delivery;
use detail_gold_matching::p7_selected_sources_from_delivery;
use detail_gold_matching::p7_signed_usize_delta;
use detail_gold_matching::p7_stage_candidates;
use detail_gold_matching::p7_stage_loss_groups;
use detail_gold_matching::p7_string_array;
#[cfg(test)]
use detail_gold_matching::validate_p7_detail_metrics;
use detail_gold_matching::validate_p7_loss_entries;
use detail_gold_matching::validate_p7_shard_against_detail;
use detail_gold_matching::validate_p7_stage_candidate_reports;
use detail_gold_matching::validate_p7_summary_against_detail;
#[cfg(test)]
use detail_gold_matching::P7CandidateEvidence;
#[cfg(test)]
use detail_recompute::accumulate_p7_index_diagnostics;
use detail_recompute::accumulate_p7_shard_summary;
#[cfg(test)]
use detail_recompute::accumulate_p7_w41_diagnostics;
use detail_recompute::load_p7_dataset_expectation;
use detail_recompute::p7_read_bounded_line;
use detail_recompute::validate_p7_additive_merge;
use detail_recompute::validate_p7_detail_file;
#[cfg(test)]
use detail_recompute::validate_p7_detail_identity;
use detail_recompute::P7DetailAggregate;
use detail_recompute::P7DetailValidationContext;
use detail_recompute::P7ExpectedQuestionIdentity;
#[cfg(test)]
use detail_recompute::P7JsonArrayObjectStream;
#[cfg(test)]
use preflight_and_gate_plan::p7_benchmark_root_for_run;
#[cfg(test)]
use preflight_and_gate_plan::p7_fingerprint_files_with_contract;
#[cfg(test)]
use preflight_and_gate_plan::p7_fingerprint_inputs;
#[cfg(test)]
use preflight_and_gate_plan::p7_hash_fingerprint_reader;
#[cfg(test)]
use preflight_and_gate_plan::p7_operator_build_inputs;
#[cfg(test)]
use preflight_and_gate_plan::p7_release_gate_environment_sha256;
use preflight_and_gate_plan::p7_release_gate_source_material_in_session;
#[cfg(test)]
use preflight_and_gate_plan::p7_release_gate_source_path_is_excluded;
#[cfg(test)]
use preflight_and_gate_plan::p7_required_release_gate_specs;
#[cfg(test)]
use preflight_and_gate_plan::p7_runner_disk_identity_for_release_sha;
use preflight_and_gate_plan::p7_runner_disk_identity_for_release_sha_in_session;
use preflight_and_gate_plan::p7_runner_producer_disk_identity_with_reads;
#[cfg(test)]
use preflight_and_gate_plan::p7_runner_release_executable_path;
#[cfg(test)]
use preflight_and_gate_plan::p7_sha256_file;
use preflight_and_gate_plan::p7_valid_run_id;
#[cfg(test)]
use release_publish::p7_current_verifier_identity;
use release_publish::p7_detail_schema_supported;
#[cfg(test)]
use release_publish::p7_exact_test_stdout_passed;
use release_publish::p7_operator_build_features;
use release_publish::p7_producer_identities;
#[cfg(test)]
use release_publish::p7_producer_identity;
use release_publish::p7_run_retained_executable;
#[cfg(test)]
use release_publish::p7_validate_build_source_attestation;
#[cfg(test)]
use release_publish::p7_validate_verifier_release_manifest;
use release_publish::p7_verifier_identity;
#[cfg(test)]
use release_publish::p7_verifier_identity_is_valid;
use release_publish::verify_w4_external_noisy_summary;
#[cfg(test)]
use shard_verify::p7_expected_maximum_rss_child_args;
use shard_verify::p7_require_canonical_real_directory;
#[cfg(all(test, unix))]
use shard_verify::p7_require_regular_file;
use shard_verify::validate_p7_maximum_rss_measurement_contract;
use shard_verify::validate_p7_maximum_rss_summary_contract;
use shard_verify::validate_p7_measured_artifact_identity;
use summary_types::P7TrustedDataset;
use summary_types::P7_TRUSTED_DATASETS;
use types::p7_parse_recorded_shard_producer;
use types::P7RunnerDiskIdentity;
use types::P7SafeLocatorView;
use types::P7SafeLocatorVisibility;
#[cfg(test)]
use wall_eval::index_diagnostics_show_index_effect;
use wall_eval::is_sha256;
use wall_eval::p7_preflight_error;
#[cfg(test)]
use wall_eval::p7_production_delivery_covers_summary;
use wall_eval::p7_provenance_error;
use wall_eval::p7_trusted_dataset;
#[cfg(test)]
use wall_eval::w4_external_index_diagnostics_no_full_scan;
use wall_eval::w4_external_suite_expectation;

#[cfg(test)]
#[path = "bench/p7_operator_unit_tests.rs"]
mod p7_operator_unit_tests;
