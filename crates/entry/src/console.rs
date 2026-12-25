use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

use bm_adapter::{AdapterOperation, AdapterResponse, AdapterSdkReport};
#[cfg(feature = "nonproduction-replay-harness")]
use bm_replay::{MemoryBenchmarkMode, MemoryBenchmarkReport};
use bm_sdk::{
    DeferredGovernanceQueueReport, GovernedScopeArchiveRootV2, MemoryArchiveScope,
    MemorySpacePrivateMaterialPolicy, RuntimeBudgetReport, RuntimeMetricsReport,
    RuntimeSkillDetailReport, RuntimeSkillListReport, RuntimeSkillMutationReport,
    RuntimeSkillOwnerLocator, RuntimeSkillSummary, StoreBackendKind, WorkbenchApiMap,
};
use serde::{Deserialize, Serialize};

use crate::{EntryRuntimeConfig, EntryTransportConfig};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleRuntimeShape {
    pub profile: String,
    pub name: String,
    pub store: String,
    pub shell: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleSystemInfo {
    pub name: String,
    pub cpu: String,
    pub memory: String,
    pub time_unix_secs: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleMetric {
    pub value: String,
    pub desc: String,
    pub progress: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleEvent {
    pub time: String,
    pub text: String,
    pub tone: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleCapabilityRow {
    pub title: String,
    pub status: String,
    pub desc: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleKv {
    pub label: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleOverview {
    pub runtime_shape: EntryConsoleRuntimeShape,
    pub system_info: EntryConsoleSystemInfo,
    pub runtime_budget: EntryConsoleRuntimeBudget,
    pub storage: EntryConsoleMetric,
    pub writes_today: EntryConsoleMetric,
    pub recall: EntryConsoleMetric,
    pub projection: EntryConsoleMetric,
    pub deferred_governance: DeferredGovernanceQueueReport,
    pub devices: EntryConsoleMetric,
    pub recent_events: Vec<EntryConsoleEvent>,
    pub capabilities: Vec<EntryConsoleCapabilityRow>,
    pub kernel: Vec<EntryConsoleKv>,
    pub session: Vec<EntryConsoleKv>,
    pub memory_context: Vec<EntryConsoleKv>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleRuntimeBudget {
    pub report_id: String,
    pub profile: String,
    pub deployment_target: String,
    pub deployment_role: String,
    pub store_medium: String,
    pub resource_source: String,
    pub stale: bool,
    pub limited_by: Vec<String>,
    pub unavailable_reasons: Vec<String>,
    pub store_snapshot_max_bytes: usize,
    pub http_body_max_bytes: usize,
    pub wss_frame_max_bytes: usize,
    pub projection_source_max_chars: usize,
    pub projection_render_max_chars: usize,
    pub maintenance_user_max_chars: usize,
    pub maintenance_reply_max_chars: usize,
}

impl EntryConsoleRuntimeBudget {
    fn from_report(report: &RuntimeBudgetReport) -> Self {
        Self {
            report_id: report.report_id.clone(),
            profile: report.profile.as_str().to_string(),
            deployment_target: report.deployment_target.as_str().to_string(),
            deployment_role: report.deployment_role.as_str().to_string(),
            store_medium: report.store_medium.as_str().to_string(),
            resource_source: report.resource_snapshot.source.as_str().to_string(),
            stale: report.resource_snapshot.stale,
            limited_by: report.limited_by.clone(),
            unavailable_reasons: report.unavailable_reasons.clone(),
            store_snapshot_max_bytes: report.store_budget.snapshot_max_bytes,
            http_body_max_bytes: report.adapter_budget.http_body_max_bytes,
            wss_frame_max_bytes: report.adapter_budget.wss_frame_max_bytes,
            projection_source_max_chars: report.projection_source_budget.context_assembly_max_chars,
            projection_render_max_chars: report.projection_render_budget.system_block_max_chars,
            maintenance_user_max_chars: report.maintenance_budget.user_input_max_chars,
            maintenance_reply_max_chars: report.maintenance_budget.reply_input_max_chars,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleWorkbenchStatus {
    pub available: bool,
    pub status: String,
    pub reason: String,
}

impl EntryConsoleWorkbenchStatus {
    pub fn ready(reason: impl Into<String>) -> Self {
        Self {
            available: true,
            status: "ready".to_string(),
            reason: reason.into(),
        }
    }

    pub fn limited(reason: impl Into<String>) -> Self {
        Self {
            available: true,
            status: "limited".to_string(),
            reason: reason.into(),
        }
    }

    pub fn blocked(reason: impl Into<String>) -> Self {
        Self {
            available: false,
            status: "blocked".to_string(),
            reason: reason.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleWorkbenchReport {
    pub api_map: WorkbenchApiMap,
    pub benchmark_wall: EntryConsoleWorkbenchBenchmarkWall,
    pub recall_inspector: EntryConsoleWorkbenchRecallInspector,
    pub facet_inspector: EntryConsoleWorkbenchFacetInspector,
    pub projection_inspector: EntryConsoleWorkbenchProjectionInspector,
    pub procedural_evolution: EntryConsoleWorkbenchProceduralEvolution,
    pub archive_restore: EntryConsoleWorkbenchArchiveRestore,
    pub soul_health: EntryConsoleWorkbenchSoulHealth,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleWorkbenchBenchmarkWall {
    pub status: EntryConsoleWorkbenchStatus,
    pub fixture_root: String,
    pub report: Option<EntryConsoleMemoryBenchmarkReport>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleMemoryBenchmarkReport {
    pub suite: String,
    pub total_fixtures: usize,
    pub passed_fixtures: usize,
    pub baseline: EntryConsoleMemoryBenchmarkBaseline,
    pub class_coverage: Vec<EntryConsoleMemoryBenchmarkClassCoverage>,
    pub missing_classes: Vec<EntryConsoleMemoryBenchmarkMissingClass>,
    pub soul_kernel_judge: EntryConsoleMemoryBenchmarkPhaseJudge,
    pub subject_projection_judge: EntryConsoleMemoryBenchmarkPhaseJudge,
    pub agent_tool_experience_judge: EntryConsoleMemoryBenchmarkPhaseJudge,
    pub failures: Vec<EntryConsoleMemoryBenchmarkFailure>,
    pub passed: bool,
}

impl EntryConsoleMemoryBenchmarkReport {
    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn from_report(report: MemoryBenchmarkReport) -> Self {
        Self {
            suite: report.suite,
            total_fixtures: report.total_fixtures,
            passed_fixtures: report.passed_fixtures,
            baseline: EntryConsoleMemoryBenchmarkBaseline {
                accuracy_bps: report.baseline.accuracy_bps,
                evidence_precision_bps: report.baseline.evidence_precision_bps,
                projection_faithfulness_bps: report.baseline.projection_faithfulness_bps,
                privacy_violation_count: report.baseline.privacy_violation_count,
                stale_memory_false_positive_count: report
                    .baseline
                    .stale_memory_false_positive_count,
                procedural_reuse_success_bps: report.baseline.procedural_reuse_success_bps,
                soul_regression_count: report.baseline.soul_regression_count,
                latency_ms: report.baseline.latency_ms,
                token_budget: report.baseline.token_budget,
                memory_bytes: report.baseline.memory_bytes,
            },
            class_coverage: report
                .class_coverage
                .into_iter()
                .map(|coverage| EntryConsoleMemoryBenchmarkClassCoverage {
                    class: coverage.class.as_str().to_string(),
                    compact_fixtures: coverage.compact_fixtures,
                    full_fixtures: coverage.full_fixtures,
                })
                .collect(),
            missing_classes: report
                .missing_classes
                .into_iter()
                .map(|missing| EntryConsoleMemoryBenchmarkMissingClass {
                    class: missing.class.as_str().to_string(),
                    mode: memory_benchmark_mode(missing.mode).to_string(),
                })
                .collect(),
            soul_kernel_judge: EntryConsoleMemoryBenchmarkPhaseJudge {
                release_gate_passed: report.soul_kernel_judge.release_gate_passed,
                fixture_ids: report.soul_kernel_judge.fixture_ids,
                blocked_reasons: report.soul_kernel_judge.blocked_reasons,
            },
            subject_projection_judge: EntryConsoleMemoryBenchmarkPhaseJudge {
                release_gate_passed: report.subject_projection_judge.release_gate_passed,
                fixture_ids: report.subject_projection_judge.fixture_ids,
                blocked_reasons: report.subject_projection_judge.blocked_reasons,
            },
            agent_tool_experience_judge: EntryConsoleMemoryBenchmarkPhaseJudge {
                release_gate_passed: report.agent_tool_experience_judge.release_gate_passed,
                fixture_ids: report.agent_tool_experience_judge.fixture_ids,
                blocked_reasons: report.agent_tool_experience_judge.blocked_reasons,
            },
            failures: report
                .failures
                .into_iter()
                .map(|failure| EntryConsoleMemoryBenchmarkFailure {
                    fixture_id: failure.fixture_id,
                    class: failure.class.as_str().to_string(),
                    mode: memory_benchmark_mode(failure.mode).to_string(),
                    profile: failure.profile.as_str().to_string(),
                    stage: failure.stage,
                    reason: failure.reason,
                })
                .collect(),
            passed: report.passed,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleMemoryBenchmarkPhaseJudge {
    pub release_gate_passed: bool,
    pub fixture_ids: Vec<String>,
    pub blocked_reasons: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleMemoryBenchmarkBaseline {
    pub accuracy_bps: u16,
    pub evidence_precision_bps: u16,
    pub projection_faithfulness_bps: u16,
    pub privacy_violation_count: u32,
    pub stale_memory_false_positive_count: u32,
    pub procedural_reuse_success_bps: u16,
    pub soul_regression_count: u32,
    pub latency_ms: u32,
    pub token_budget: u32,
    pub memory_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleMemoryBenchmarkClassCoverage {
    pub class: String,
    pub compact_fixtures: usize,
    pub full_fixtures: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleMemoryBenchmarkMissingClass {
    pub class: String,
    pub mode: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleMemoryBenchmarkFailure {
    pub fixture_id: String,
    pub class: String,
    pub mode: String,
    pub profile: String,
    pub stage: String,
    pub reason: String,
}

#[cfg(feature = "nonproduction-replay-harness")]
const fn memory_benchmark_mode(mode: MemoryBenchmarkMode) -> &'static str {
    match mode {
        MemoryBenchmarkMode::Compact => "compact",
        MemoryBenchmarkMode::Full => "full",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleWorkbenchRecallInspector {
    pub status: EntryConsoleWorkbenchStatus,
    pub query: String,
    pub procedural_delivery_reports: usize,
    pub runtime_skill_selected: usize,
    pub working_selected_surfaces: usize,
    pub graph_nodes: usize,
    pub graph_edges: usize,
    pub evidence_backlinks: usize,
    pub high_confidence_projection_allowed: bool,
    pub graph_failures: Vec<String>,
    pub graph_selected_ids: Vec<String>,
    pub stale_false_positive_count: u32,
    pub agent_tool_hints: usize,
    pub tool_experience_reason: String,
    pub host_fallback_required: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleWorkbenchFacetInspector {
    pub status: EntryConsoleWorkbenchStatus,
    pub owner: String,
    pub used: bool,
    pub report_only: bool,
    pub fallback_full_scan: bool,
    pub source_candidate_count: usize,
    pub matched_source_candidate_count: usize,
    pub exact_facet_match_count: usize,
    pub expanded_facet_match_count: usize,
    pub index_revision: Option<String>,
    pub render_growth: usize,
    pub failures: Vec<String>,
    pub direct_mutation_allowed: bool,
    pub audit_markdown_format: String,
    pub audit_markdown_preview: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleWorkbenchProjectionInspector {
    pub status: EntryConsoleWorkbenchStatus,
    pub query: String,
    pub system_memory_chars: usize,
    pub source_budget_chars: usize,
    pub render_budget_chars: usize,
    pub injected: bool,
    pub truncated: bool,
    pub runtime_private_context_allowed: bool,
    pub foreground_disclosure_allowed: bool,
    pub private_gate_reason: String,
    pub evidence_refs: usize,
    pub budget_decisions: usize,
    pub privacy_decisions: usize,
    pub dropped_candidates: usize,
    pub faithfulness_passed: bool,
    pub unsupported_claim_count: usize,
    pub disclosure_integrity_passed: bool,
    pub raw_private_violation_count: u32,
    pub agent_tool_hints: usize,
    pub agent_tool_rejections: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleWorkbenchProceduralEvolution {
    pub status: EntryConsoleWorkbenchStatus,
    pub total_skills: Option<usize>,
    pub active_skills: Option<usize>,
    pub runtime_learned: Option<usize>,
    pub disabled: Option<usize>,
    pub top_skills: Vec<EntryConsoleWorkbenchSkillRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleWorkbenchSkillRef {
    pub locator: RuntimeSkillOwnerLocator,
    pub owner_id: String,
    pub title: String,
    pub topic: String,
    pub status: String,
    pub quality_score: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleWorkbenchArchiveRestore {
    pub status: EntryConsoleWorkbenchStatus,
    pub scope: MemoryArchiveScope,
    pub private_material_policy: MemorySpacePrivateMaterialPolicy,
    pub archive_root: Option<GovernedScopeArchiveRootV2>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleWorkbenchSoulHealth {
    pub status: EntryConsoleWorkbenchStatus,
    pub profile: String,
    pub hygiene_summary: String,
    pub runtime_skill_records: usize,
    pub deferred_total: usize,
    pub deferred_pending: usize,
    pub deferred_failed: usize,
    pub safe_actions: Vec<String>,
    pub agent_tool_registries: usize,
    pub agent_tool_registry_tools: usize,
    pub agent_tool_read_availability: bm_sdk::ProceduralLearningReadAvailabilityV1,
    pub agent_tool_experiences: Option<usize>,
    pub agent_tool_stale_experiences: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleTransport {
    pub id: String,
    pub enabled: bool,
    pub status: String,
    pub endpoint: String,
    pub editable: bool,
    pub persistence: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleLlmGateway {
    pub enabled: bool,
    pub status: String,
    pub endpoint: String,
    pub openai_base_url: String,
    pub ollama_base_url: String,
    pub provider_capabilities_url: String,
    pub mcp_streamable_http_url: String,
    pub protocols: Vec<EntryConsoleLlmGatewayProtocol>,
    pub rule_exports: Vec<EntryConsoleLlmGatewayRuleExport>,
    pub smoke_checks: Vec<EntryConsoleLlmGatewaySmokeCheck>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleLlmGatewayProtocol {
    pub id: String,
    pub title: String,
    pub status: String,
    pub endpoint: String,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleLlmGatewayRuleExport {
    pub target: String,
    pub label: String,
    pub command: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleLlmGatewaySmokeCheck {
    pub id: String,
    pub label: String,
    pub status: String,
    pub endpoint: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleLlmGatewaySmokeRunReport {
    pub id: String,
    pub status: String,
    pub endpoint: String,
    pub http_status: Option<u16>,
    pub duration_ms: u64,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleDevice {
    pub device_id: String,
    pub label: String,
    pub app_key_fingerprint: String,
    pub desired_status: String,
    pub status: String,
    pub persistence: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleSession {
    pub account: String,
    pub owner: String,
    pub memory_scope: String,
    pub session_state: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleDeviceKeyReport {
    pub device: EntryConsoleDevice,
    pub app_key_once: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleSkillSummary {
    pub locator: RuntimeSkillOwnerLocator,
    pub owner_id: String,
    pub title: String,
    pub topic: String,
    pub status: String,
    pub enabled: bool,
    pub quality_score: Option<u8>,
    pub use_count: u32,
    pub validated_success_count: u32,
    pub mismatch_count: u32,
    pub revision_pending: bool,
    pub updated_at: u64,
    pub last_used_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleSkillList {
    pub read_availability: bm_sdk::ProceduralLearningReadAvailabilityV1,
    pub total: Option<usize>,
    pub active: Option<usize>,
    pub disabled: Option<usize>,
    pub runtime_learned: Option<usize>,
    pub skills: Vec<EntryConsoleSkillSummary>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleSkillDetail {
    pub summary: EntryConsoleSkillSummary,
    pub summary_text: String,
    pub procedure_text: String,
    pub raw_content: String,
    pub citations: Vec<String>,
    pub source_chat_id: Option<String>,
    pub lineage: Vec<String>,
    pub strategy_diffs: Vec<String>,
    pub last_outcome_note: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EntryConsoleRuntimeSkillEdit {
    pub locator: RuntimeSkillOwnerLocator,
    pub title: String,
    pub topic: String,
    pub summary: String,
    pub procedure: String,
    #[serde(default)]
    pub edit_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EntryConsoleSkillSetEnabled {
    pub locator: RuntimeSkillOwnerLocator,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryConsoleSkillMutation {
    pub accepted: bool,
    pub changed: bool,
    pub previous_locator: RuntimeSkillOwnerLocator,
    pub current_locator: RuntimeSkillOwnerLocator,
    pub owner_id: String,
    pub operation: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EntryConsoleTransportUpdate {
    pub enabled: Option<bool>,
    pub endpoint: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EntryConsoleDeviceCreate {
    pub device_id: Option<String>,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EntryConsoleDeviceUpdate {
    pub label: Option<String>,
    pub status: Option<String>,
}

fn lock_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub struct EntryConsoleState {
    inner: Mutex<EntryConsoleInner>,
    smoke_running: AtomicBool,
}

#[derive(Clone, Debug)]
struct EntryConsoleInner {
    runtime_shape: EntryConsoleRuntimeShape,
    storage_path: Option<PathBuf>,
    agent_id: String,
    channel: String,
    transports: Vec<EntryConsoleTransport>,
    devices: Vec<EntryConsoleDevice>,
    session: EntryConsoleSession,
    events: Vec<EntryConsoleEvent>,
    api_key_counter: u64,
}

impl EntryConsoleState {
    pub fn new(config: &EntryRuntimeConfig, runtime_budget: &RuntimeBudgetReport) -> Self {
        Self {
            smoke_running: AtomicBool::new(false),
            inner: Mutex::new(EntryConsoleInner {
                runtime_shape: runtime_shape(config, runtime_budget),
                storage_path: config.store.data_path().map(Path::to_path_buf),
                agent_id: config.identity.agent_id.clone(),
                channel: config.scope.channel.clone(),
                transports: transports(&config.transports),
                devices: default_devices(config),
                session: EntryConsoleSession {
                    account: "operator".to_string(),
                    owner: config.identity.owner_id.clone(),
                    memory_scope: config.scope.chat_id.clone(),
                    session_state: "paired".to_string(),
                },
                events: vec![EntryConsoleEvent {
                    time: "boot".to_string(),
                    text: "Console runtime opened".to_string(),
                    tone: "ready".to_string(),
                }],
                api_key_counter: 1,
            }),
        }
    }

    pub fn overview_with_runtime_metrics_and_budget(
        &self,
        metrics: &RuntimeMetricsReport,
        runtime_budget: &RuntimeBudgetReport,
        deferred_governance: DeferredGovernanceQueueReport,
    ) -> EntryConsoleOverview {
        let inner = lock_recover(&self.inner);
        let active_devices = inner
            .devices
            .iter()
            .filter(|device| device.desired_status == "allowed")
            .count();
        let enabled_transports = inner
            .transports
            .iter()
            .filter(|transport| transport.enabled)
            .count();
        let writes_today = metrics.counters.write_changed_count;
        let recall_requests = metrics.counters.recall_requests;
        let recall_hits = metrics.counters.recall_hits;
        let projection_requests = metrics.counters.projection_requests;
        let last_projection_chars = metrics.latest_projection_chars.unwrap_or_default();
        let recall_rate = percentage_value(recall_hits, recall_requests);
        EntryConsoleOverview {
            runtime_shape: inner.runtime_shape.clone(),
            system_info: system_info(runtime_budget),
            runtime_budget: EntryConsoleRuntimeBudget::from_report(runtime_budget),
            storage: storage_metric(runtime_budget, inner.storage_path.as_deref()),
            writes_today: EntryConsoleMetric {
                value: writes_today.to_string(),
                desc: "Accepted memory writes recorded by the runtime event stream".to_string(),
                progress: None,
            },
            recall: EntryConsoleMetric {
                value: format!("{recall_rate:.1}%"),
                desc: format!(
                    "{} recall requests / {} with hits",
                    recall_requests, recall_hits
                ),
                progress: Some(recall_rate),
            },
            projection: EntryConsoleMetric {
                value: if projection_requests == 0 {
                    "0".to_string()
                } else {
                    format!("{last_projection_chars} characters")
                },
                desc: format!(
                    "{projection_requests} conversations received memory context / current limit {} characters",
                    runtime_budget
                        .projection_render_budget
                        .system_block_max_chars
                ),
                progress: None,
            },
            deferred_governance,
            devices: EntryConsoleMetric {
                value: format!("{active_devices}/{}", inner.devices.len()),
                desc: "Draft permissions only, not applied to authentication".to_string(),
                progress: percentage(active_devices, inner.devices.len()),
            },
            recent_events: recent_events(&inner, enabled_transports),
            capabilities: vec![
                EntryConsoleCapabilityRow {
                    title: "Write governance".to_string(),
                    status: "ready".to_string(),
                    desc: "All writes go through the unified memory runtime".to_string(),
                },
                EntryConsoleCapabilityRow {
                    title: "Soul and subject memory".to_string(),
                    status: "ready".to_string(),
                    desc: "Projection and subject memory are active".to_string(),
                },
                EntryConsoleCapabilityRow {
                    title: "Device allowlist".to_string(),
                    status: "draft".to_string(),
                    desc: "Draft changes do not affect authentication".to_string(),
                },
            ],
            kernel: vec![
                EntryConsoleKv {
                    label: "Profile".to_string(),
                    value: inner.runtime_shape.profile.clone(),
                },
                EntryConsoleKv {
                    label: "Store backend".to_string(),
                    value: inner.runtime_shape.store.clone(),
                },
                EntryConsoleKv {
                    label: "Console shell".to_string(),
                    value: inner.runtime_shape.shell.clone(),
                },
            ],
            session: vec![
                EntryConsoleKv {
                    label: "Account".to_string(),
                    value: inner.session.account.clone(),
                },
                EntryConsoleKv {
                    label: "Owner".to_string(),
                    value: inner.session.owner.clone(),
                },
                EntryConsoleKv {
                    label: "Memory scope".to_string(),
                    value: inner.session.memory_scope.clone(),
                },
                EntryConsoleKv {
                    label: "Session state".to_string(),
                    value: inner.session.session_state.clone(),
                },
            ],
            memory_context: memory_context_rows(&inner),
        }
    }

    pub fn transports(&self) -> Vec<EntryConsoleTransport> {
        lock_recover(&self.inner).transports.clone()
    }

    pub fn llm_gateway(&self) -> EntryConsoleLlmGateway {
        let inner = lock_recover(&self.inner);
        let gateway = inner
            .transports
            .iter()
            .find(|transport| transport.id == "llm-gateway")
            .cloned()
            .unwrap_or_else(|| transport("llm-gateway", false, "127.0.0.1:8787"));
        let mcp = inner
            .transports
            .iter()
            .find(|transport| transport.id == "mcp")
            .cloned()
            .unwrap_or_else(|| transport("mcp", false, "stdio"));
        let base_url = http_base_url(&gateway.endpoint, "127.0.0.1:8787");
        let openai_base_url = join_url(&base_url, "v1");
        let ollama_base_url = join_url(&base_url, "api");
        let provider_capabilities_url = join_url(&openai_base_url, "bm/provider-capabilities");
        let mcp_streamable_http_url = mcp_streamable_http_url(&mcp.endpoint);
        let gateway_status = gateway.status;
        let mcp_status = mcp.status;

        EntryConsoleLlmGateway {
            enabled: gateway.enabled,
            status: gateway_status.clone(),
            endpoint: gateway.endpoint,
            openai_base_url: openai_base_url.clone(),
            ollama_base_url: ollama_base_url.clone(),
            provider_capabilities_url: provider_capabilities_url.clone(),
            mcp_streamable_http_url: mcp_streamable_http_url.clone(),
            protocols: vec![
                llm_protocol(
                    "openai-compatible",
                    "OpenAI-compatible",
                    &gateway_status,
                    &openai_base_url,
                    "Models, chat completions, responses, embeddings, and provider capability report",
                ),
                llm_protocol(
                    "ollama-native",
                    "Ollama native",
                    &gateway_status,
                    &ollama_base_url,
                    "Native tags, version, chat, generate, embeddings, and show passthrough",
                ),
                llm_protocol(
                    "mcp-streamable-http",
                    "MCP Streamable HTTP",
                    &mcp_status,
                    &mcp_streamable_http_url,
                    "Explicit recall, projection preview, inspection, and governed write candidates",
                ),
            ],
            rule_exports: rule_exports(&openai_base_url, &mcp_streamable_http_url),
            smoke_checks: vec![local_provider_capabilities_check()],
        }
    }

    pub fn run_llm_gateway_smoke_check(
        &self,
        id: &str,
    ) -> Option<EntryConsoleLlmGatewaySmokeRunReport> {
        if id != LOCAL_GATEWAY_CHECK_ID {
            return None;
        }
        let started = Instant::now();
        let report = if self
            .smoke_running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            ("check_in_progress", None)
        } else {
            struct SmokeRunGuard<'a>(&'a AtomicBool);
            impl Drop for SmokeRunGuard<'_> {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::Release);
                }
            }
            let _smoke_guard = SmokeRunGuard(&self.smoke_running);
            #[cfg(feature = "governance-model-client-reqwest")]
            let outcome = probe_provider_capabilities(LOCAL_GATEWAY_CHECK_URL);
            #[cfg(not(feature = "governance-model-client-reqwest"))]
            let outcome = ("runner_unavailable", None);
            outcome
        };
        let (reason, http_status) = report;
        let report = EntryConsoleLlmGatewaySmokeRunReport {
            id: id.to_string(),
            status: match reason {
                "available" => "ready",
                "timed_out" | "auth_required" => "limited",
                _ => "blocked",
            }
            .to_string(),
            endpoint: LOCAL_GATEWAY_CHECK_URL.to_string(),
            http_status,
            duration_ms: started.elapsed().as_millis() as u64,
            reason: reason.to_string(),
        };
        let mut inner = lock_recover(&self.inner);
        push_event(
            &mut inner,
            format!("LLM Gateway smoke {} {}", report.id, report.status),
            report.status.as_str(),
        );
        Some(report)
    }

    pub fn update_transport(
        &self,
        id: &str,
        update: EntryConsoleTransportUpdate,
    ) -> bm_sdk::Result<EntryConsoleTransport> {
        let mut inner = lock_recover(&self.inner);
        let updated = {
            let transport = inner
                .transports
                .iter_mut()
                .find(|item| item.id == id)
                .ok_or_else(|| {
                    bm_sdk::Error::not_found("console_transport", "console transport not found")
                })?;
            if !transport.editable {
                return Err(bm_sdk::Error::config(
                    "console_transport_readonly",
                    "console transport is not editable",
                ));
            }
            if update.enabled.is_none() && update.endpoint.is_none() {
                return Err(bm_sdk::Error::invalid_input(
                    "console_transport",
                    "at least one of enabled or endpoint is required",
                ));
            }
            let validated_endpoint = match update.endpoint {
                Some(endpoint) => Some(
                    validate_console_transport_endpoint(id, &endpoint).ok_or_else(|| {
                        bm_sdk::Error::invalid_input(
                            "console_transport",
                            "invalid console transport endpoint",
                        )
                    })?,
                ),
                None => None,
            };
            if let Some(endpoint) = validated_endpoint {
                transport.endpoint = endpoint;
            }
            if let Some(enabled) = update.enabled {
                transport.enabled = enabled;
            }
            transport.clone()
        };
        push_event(
            &mut inner,
            format!("Transport draft {} updated", updated.id),
            "limited",
        );
        Ok(updated)
    }

    pub fn devices(&self) -> Vec<EntryConsoleDevice> {
        lock_recover(&self.inner).devices.clone()
    }

    pub fn add_device(
        &self,
        request: EntryConsoleDeviceCreate,
    ) -> Result<EntryConsoleDeviceKeyReport, &'static str> {
        let mut inner = lock_recover(&self.inner);
        let label = request.label.trim();
        if label.is_empty() {
            return Err("device label is required");
        }
        let custom_device_id = request
            .device_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let used_generated_id = custom_device_id.is_none();
        let device_id =
            custom_device_id.unwrap_or_else(|| format!("bm-device-{}", inner.api_key_counter));
        if inner
            .devices
            .iter()
            .any(|device| device.device_id == device_id)
        {
            return Err("device id already exists");
        }
        let app_key_once = issue_app_key()?;
        if used_generated_id {
            inner.api_key_counter = inner.api_key_counter.saturating_add(1);
        }
        let device = EntryConsoleDevice {
            device_id,
            label: label.to_string(),
            app_key_fingerprint: fingerprint(&app_key_once),
            desired_status: "allowed".to_string(),
            status: "draft".to_string(),
            persistence: "ephemeral_runtime".to_string(),
        };
        inner.devices.push(device.clone());
        push_event(
            &mut inner,
            format!("Device draft {} added", device.device_id),
            "limited",
        );
        Ok(EntryConsoleDeviceKeyReport {
            device,
            app_key_once,
        })
    }

    pub fn update_device(
        &self,
        device_id: &str,
        update: EntryConsoleDeviceUpdate,
    ) -> bm_sdk::Result<EntryConsoleDevice> {
        let mut inner = lock_recover(&self.inner);
        let Some(index) = inner
            .devices
            .iter()
            .position(|device| device.device_id == device_id)
        else {
            return Err(bm_sdk::Error::not_found(
                "console_device",
                "console device not found",
            ));
        };
        if update.label.is_none() && update.status.is_none() {
            return Err(bm_sdk::Error::invalid_input(
                "console_device",
                "at least one of label or status is required",
            ));
        }
        let validated_label = match update.label.as_deref() {
            Some(raw_label) => {
                let trimmed = raw_label.trim();
                if trimmed.is_empty() {
                    return Err(bm_sdk::Error::invalid_input(
                        "console_device",
                        "device label must not be empty",
                    ));
                }
                Some(trimmed.to_string())
            }
            None => None,
        };
        let validated_status = match update.status.as_deref() {
            Some(raw_status) => {
                if !matches!(raw_status, "allowed" | "disabled") {
                    return Err(bm_sdk::Error::invalid_input(
                        "console_device",
                        "device status must be 'allowed' or 'disabled'",
                    ));
                }
                Some(raw_status.to_string())
            }
            None => None,
        };
        let device = &mut inner.devices[index];
        if let Some(label) = validated_label {
            device.label = label;
        }
        if let Some(status) = validated_status {
            device.desired_status = status;
        }
        let updated = device.clone();
        push_event(
            &mut inner,
            format!("Device draft {} updated", device_id),
            "limited",
        );
        Ok(updated)
    }

    pub fn rotate_device_key(
        &self,
        device_id: &str,
    ) -> Result<Option<EntryConsoleDeviceKeyReport>, &'static str> {
        let mut inner = lock_recover(&self.inner);
        let Some(index) = inner
            .devices
            .iter()
            .position(|device| device.device_id == device_id)
        else {
            return Ok(None);
        };
        let app_key_once = issue_app_key()?;
        inner.devices[index].app_key_fingerprint = fingerprint(&app_key_once);
        let device_id = inner.devices[index].device_id.clone();
        push_event(
            &mut inner,
            format!("Device draft {device_id} key rotated"),
            "limited",
        );
        Ok(Some(EntryConsoleDeviceKeyReport {
            device: inner.devices[index].clone(),
            app_key_once,
        }))
    }

    pub fn session(&self) -> EntryConsoleSession {
        lock_recover(&self.inner).session.clone()
    }

    pub fn record_skill_mutation(&self, owner_id: &str, action: &str) {
        let mut inner = lock_recover(&self.inner);
        push_event(
            &mut inner,
            format!("Skill {} {}", owner_id, action),
            if action == "retired" {
                "limited"
            } else {
                "ready"
            },
        );
    }

    pub fn record_agent_tool_registry_mutation(&self, registry_id: &str, action: &str) {
        let mut inner = lock_recover(&self.inner);
        push_event(
            &mut inner,
            format!("Agent tool registry {} {}", registry_id, action),
            if action == "deleted" {
                "limited"
            } else {
                "ready"
            },
        );
    }

    pub fn record_adapter_response(
        &self,
        operation: AdapterOperation,
        response: &AdapterResponse<AdapterSdkReport>,
    ) {
        let mut inner = lock_recover(&self.inner);
        let AdapterResponse::Accepted { report, .. } = response else {
            return;
        };
        match (operation, report) {
            (AdapterOperation::Write, AdapterSdkReport::Write(report)) => {
                push_event(
                    &mut inner,
                    format!("Memory write accepted, changed {}", report.changed),
                    "ready",
                );
            }
            (AdapterOperation::Recall, AdapterSdkReport::Recall(_)) => {
                push_event(&mut inner, "Recall completed".to_string(), "ready");
            }
            (AdapterOperation::Project, AdapterSdkReport::Project(report)) => {
                let chars = report.chars;
                push_event(
                    &mut inner,
                    format!("Memory context added, {chars} characters"),
                    "ready",
                );
            }
            _ => {}
        }
    }
}

impl From<RuntimeSkillListReport> for EntryConsoleSkillList {
    fn from(report: RuntimeSkillListReport) -> Self {
        Self {
            read_availability: report.read_availability,
            total: report.total,
            active: report.active,
            disabled: report.disabled,
            runtime_learned: report.runtime_skills,
            skills: report.skills.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<RuntimeSkillDetailReport> for EntryConsoleSkillDetail {
    fn from(report: RuntimeSkillDetailReport) -> Self {
        Self {
            summary: report.summary.into(),
            summary_text: report.summary_text,
            procedure_text: report.procedure_text,
            raw_content: report.raw_content,
            citations: report.citations,
            source_chat_id: report.source_chat_id,
            lineage: report.lineage,
            strategy_diffs: report.strategy_diffs,
            last_outcome_note: report.last_outcome_note,
        }
    }
}

impl From<RuntimeSkillSummary> for EntryConsoleSkillSummary {
    fn from(summary: RuntimeSkillSummary) -> Self {
        Self {
            locator: summary.locator,
            owner_id: summary.owner_id,
            title: summary.title,
            topic: summary.topic,
            status: summary.status,
            enabled: summary.enabled,
            quality_score: summary.quality_score,
            use_count: summary.use_count,
            validated_success_count: summary.validated_success_count,
            mismatch_count: summary.mismatch_count,
            revision_pending: summary.revision_pending,
            updated_at: summary.updated_at,
            last_used_at: summary.last_used_at,
        }
    }
}

impl From<RuntimeSkillMutationReport> for EntryConsoleSkillMutation {
    fn from(report: RuntimeSkillMutationReport) -> Self {
        Self {
            accepted: report.accepted,
            changed: report.changed,
            previous_locator: report.previous_locator,
            current_locator: report.current_locator,
            owner_id: report.owner_id,
            operation: report.operation.to_string(),
            reason: report.reason,
        }
    }
}

fn system_info(runtime_budget: &RuntimeBudgetReport) -> EntryConsoleSystemInfo {
    EntryConsoleSystemInfo {
        name: system_name().to_string(),
        cpu: runtime_budget
            .resource_snapshot
            .available_parallelism
            .map(|threads| format!("{} / {threads} threads", std::env::consts::ARCH))
            .unwrap_or_else(|| std::env::consts::ARCH.to_string()),
        memory: match (
            runtime_budget.resource_snapshot.memory_available_bytes,
            runtime_budget.resource_snapshot.memory_total_bytes,
        ) {
            (Some(available), Some(total)) => {
                format!(
                    "{} available / {} total",
                    format_bytes(available),
                    format_bytes(total)
                )
            }
            (Some(available), None) => format!("{} available", format_bytes(available)),
            _ => "unavailable".to_string(),
        },
        time_unix_secs: current_unix_secs(),
    }
}

fn system_name() -> &'static str {
    match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        "espidf" => "ESP-IDF",
        other => other,
    }
}

fn current_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn runtime_shape(
    config: &EntryRuntimeConfig,
    runtime_budget: &RuntimeBudgetReport,
) -> EntryConsoleRuntimeShape {
    EntryConsoleRuntimeShape {
        profile: runtime_budget.profile.as_str().to_string(),
        name: match runtime_budget.profile {
            bm_sdk::ProfileId::LinuxDeviceStandaloneMemory => "Linux device standalone".to_string(),
            bm_sdk::ProfileId::LinuxDeviceEmbeddedSdk => "Linux device embedded SDK".to_string(),
            bm_sdk::ProfileId::DesktopMacosStandaloneMemory => {
                "macOS desktop standalone".to_string()
            }
            bm_sdk::ProfileId::ServerLinuxMemoryGateway => {
                "Linux server memory gateway".to_string()
            }
            bm_sdk::ProfileId::EspStandaloneMemory => "ESP standalone memory".to_string(),
            bm_sdk::ProfileId::EspEmbeddedSdk => "ESP embedded SDK".to_string(),
            bm_sdk::ProfileId::DesktopMacosEmbeddedSdk => "macOS embedded SDK".to_string(),
            bm_sdk::ProfileId::DesktopLinuxEmbeddedSdk => "Linux embedded SDK".to_string(),
            bm_sdk::ProfileId::DesktopWindowsEmbeddedSdk => "Windows embedded SDK".to_string(),
            bm_sdk::ProfileId::DesktopMacosDevFull => "macOS development runtime".to_string(),
            bm_sdk::ProfileId::DesktopWindowsDevFull => "Windows development runtime".to_string(),
            bm_sdk::ProfileId::ServerLinuxDevFull => "Linux development gateway".to_string(),
        },
        store: store_label(config.store.backend()).to_string(),
        shell: "HTTP console".to_string(),
    }
}

fn store_label(backend: StoreBackendKind) -> &'static str {
    match backend {
        StoreBackendKind::InMemory => "in-memory",
        StoreBackendKind::Embedded => "embedded",
        StoreBackendKind::Sqlite => "sqlite",
    }
}

fn transports(config: &EntryTransportConfig) -> Vec<EntryConsoleTransport> {
    vec![
        transport("http", config.http_server, "0.0.0.0:8718"),
        transport("llm-gateway", config.llm_gateway_server, "127.0.0.1:8787"),
        transport(
            "wss",
            config.wss_server || config.wss_client,
            "/memory/events",
        ),
        transport("mcp", config.mcp_server, "stdio"),
        transport("a2a", config.a2a_bridge, "http://127.0.0.1:8720/a2a"),
    ]
}

fn is_shell_safe_url_path(path: &str) -> bool {
    path.bytes().all(|byte| {
        byte.is_ascii_alphanumeric()
            || matches!(byte, b'/' | b'-' | b'.' | b'_' | b'~' | b':' | b'@')
    })
}

fn validate_console_transport_endpoint(id: &str, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if id == "mcp" && trimmed == "stdio" {
        return Some("stdio".to_string());
    }
    if id == "wss" {
        if trimmed.starts_with('/') {
            let parsed = crate::endpoint_url::ParsedEndpointUrl::parse(&format!(
                "http://127.0.0.1{trimmed}"
            ))
            .ok()?;
            if !is_shell_safe_url_path(parsed.path()) {
                return None;
            }
            return Some(parsed.path().to_string());
        }
        for (ws_prefix, http_prefix) in [("ws://", "http://"), ("wss://", "https://")] {
            if let Some(rest) = trimmed.strip_prefix(ws_prefix) {
                let parsed =
                    crate::endpoint_url::ParsedEndpointUrl::parse(&format!("{http_prefix}{rest}"))
                        .ok()?;
                if !is_shell_safe_url_path(parsed.path()) {
                    return None;
                }
                let suffix = &parsed.as_str()[http_prefix.len()..];
                let suffix = if !trimmed.ends_with('/') && parsed.path() == "/" {
                    suffix.trim_end_matches('/')
                } else {
                    suffix
                };
                return Some(format!("{ws_prefix}{suffix}"));
            }
        }
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let parsed = crate::endpoint_url::ParsedEndpointUrl::parse(trimmed).ok()?;
        if !is_shell_safe_url_path(parsed.path()) {
            return None;
        }
        let canonical = if !trimmed.ends_with('/') && parsed.path() == "/" {
            parsed.as_str().trim_end_matches('/')
        } else {
            parsed.as_str()
        };
        return Some(canonical.to_string());
    }
    if matches!(id, "http" | "llm-gateway" | "wss")
        && !trimmed.contains('/')
        && !trimmed.contains("://")
        && trimmed
            .rsplit_once(':')
            .is_some_and(|(_, port)| port.parse::<u16>().is_ok_and(|p| p > 0))
    {
        let parsed =
            crate::endpoint_url::ParsedEndpointUrl::parse(&format!("http://{trimmed}")).ok()?;
        if parsed.path() == "/" {
            return Some(trimmed.to_ascii_lowercase());
        }
    }
    None
}

fn http_base_url(endpoint: &str, fallback: &str) -> String {
    let trimmed = endpoint.trim().trim_end_matches('/');
    let endpoint = if trimmed.is_empty() {
        fallback
    } else {
        trimmed
    };
    if endpoint.starts_with("http://") || endpoint.starts_with("https://") {
        endpoint.to_string()
    } else {
        format!("http://{endpoint}")
    }
}

fn join_url(base: &str, path: &str) -> String {
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

fn mcp_streamable_http_url(endpoint: &str) -> String {
    let trimmed = endpoint.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        "http://127.0.0.1:8788/mcp".to_string()
    }
}

fn memory_context_rows(inner: &EntryConsoleInner) -> Vec<EntryConsoleKv> {
    vec![
        EntryConsoleKv {
            label: "Store".to_string(),
            value: match inner.storage_path.as_deref() {
                Some(path) => format!("{}:{}", inner.runtime_shape.store, path.display()),
                None => inner.runtime_shape.store.clone(),
            },
        },
        EntryConsoleKv {
            label: "Owner".to_string(),
            value: inner.session.owner.clone(),
        },
        EntryConsoleKv {
            label: "Agent".to_string(),
            value: inner.agent_id.clone(),
        },
        EntryConsoleKv {
            label: "Channel".to_string(),
            value: inner.channel.clone(),
        },
        EntryConsoleKv {
            label: "Chat".to_string(),
            value: inner.session.memory_scope.clone(),
        },
    ]
}

fn llm_protocol(
    id: &str,
    title: &str,
    status: &str,
    endpoint: &str,
    detail: &str,
) -> EntryConsoleLlmGatewayProtocol {
    EntryConsoleLlmGatewayProtocol {
        id: id.to_string(),
        title: title.to_string(),
        status: status.to_string(),
        endpoint: endpoint.to_string(),
        detail: detail.to_string(),
    }
}

fn rule_exports(openai_base_url: &str, mcp_url: &str) -> Vec<EntryConsoleLlmGatewayRuleExport> {
    [
        ("continue", "Continue"),
        ("cline", "Cline"),
        ("aider", "Aider"),
        ("zed", "Zed"),
        ("opencode", "OpenCode"),
        ("open-webui", "Open WebUI"),
        ("vscode", "VS Code / VSCodium"),
    ]
    .into_iter()
    .map(|(target, label)| EntryConsoleLlmGatewayRuleExport {
        target: target.to_string(),
        label: label.to_string(),
        command: format!(
            "bm agent-rules export --target {target} --gateway-url {openai_base_url} --mcp-url {mcp_url}"
        ),
    })
    .collect()
}

const LOCAL_GATEWAY_CHECK_ID: &str = "provider-capabilities";
const LOCAL_GATEWAY_CHECK_URL: &str = "http://127.0.0.1:8787/v1/bm/provider-capabilities";

fn local_provider_capabilities_check() -> EntryConsoleLlmGatewaySmokeCheck {
    EntryConsoleLlmGatewaySmokeCheck {
        id: LOCAL_GATEWAY_CHECK_ID.to_string(),
        label: "Local Gateway provider capabilities".to_string(),
        status: if cfg!(feature = "governance-model-client-reqwest") {
            "draft"
        } else {
            "blocked"
        }
        .to_string(),
        endpoint: LOCAL_GATEWAY_CHECK_URL.to_string(),
    }
}

#[cfg(feature = "governance-model-client-reqwest")]
fn probe_provider_capabilities(endpoint: &str) -> (&'static str, Option<u16>) {
    use std::io::Read as _;

    const TIMEOUT_MS: u64 = 3_000;
    const RESPONSE_LIMIT: u64 = 24 * 1024;

    let Ok(builder) = crate::governance_model_client::direct_http_client_builder(TIMEOUT_MS) else {
        return ("runner_unavailable", None);
    };
    let Ok(client) = builder.build() else {
        return ("runner_unavailable", None);
    };
    let response = match client.get(endpoint).send() {
        Ok(response) => response,
        Err(error) if error.is_timeout() => return ("timed_out", None),
        Err(_) => return ("request_failed", None),
    };
    let status = response.status();
    let http_status = Some(status.as_u16());
    if matches!(status.as_u16(), 401 | 403) {
        return ("auth_required", http_status);
    }
    if !status.is_success() {
        return ("unexpected_http_status", http_status);
    }
    if response
        .content_length()
        .is_some_and(|length| length > RESPONSE_LIMIT)
    {
        return ("response_budget_exceeded", http_status);
    }
    let mut body = Vec::new();
    if response
        .take(RESPONSE_LIMIT + 1)
        .read_to_end(&mut body)
        .is_err()
    {
        return ("response_read_failed", http_status);
    }
    if body.len() as u64 > RESPONSE_LIMIT {
        return ("response_budget_exceeded", http_status);
    }

    let valid = serde_json::from_slice::<serde_json::Value>(&body).is_ok_and(|report| {
        report
            .get("provider_name")
            .is_some_and(serde_json::Value::is_string)
            && report
                .get("models")
                .is_some_and(serde_json::Value::is_array)
    });
    if valid {
        ("available", http_status)
    } else {
        ("invalid_response", http_status)
    }
}

fn transport(id: &str, enabled: bool, endpoint: &str) -> EntryConsoleTransport {
    EntryConsoleTransport {
        id: id.to_string(),
        enabled,
        status: "draft".to_string(),
        endpoint: endpoint.to_string(),
        editable: true,
        persistence: "ephemeral_runtime".to_string(),
    }
}

fn default_devices(config: &EntryRuntimeConfig) -> Vec<EntryConsoleDevice> {
    vec![EntryConsoleDevice {
        device_id: config.identity.agent_id.clone(),
        label: "Runtime owner device".to_string(),
        app_key_fingerprint: "N/A".to_string(),
        desired_status: "allowed".to_string(),
        status: "draft".to_string(),
        persistence: "ephemeral_runtime".to_string(),
    }]
}

fn storage_metric(
    runtime_budget: &RuntimeBudgetReport,
    storage_path: Option<&Path>,
) -> EntryConsoleMetric {
    let store_used = storage_path
        .and_then(|path| storage_path_bytes(path).ok())
        .unwrap_or(0);
    let total = runtime_budget.resource_snapshot.storage_total_bytes;
    EntryConsoleMetric {
        value: match total {
            Some(total) => format!("{} / {}", format_bytes(store_used), format_bytes(total)),
            None => format!("{} / unknown", format_bytes(store_used)),
        },
        desc: format!(
            "Memory store usage / host total storage; store snapshot budget {}",
            format_bytes(runtime_budget.store_budget.snapshot_max_bytes as u64)
        ),
        progress: total.and_then(|total| {
            if total == 0 || store_used == 0 {
                None
            } else {
                Some((store_used as f32 / total as f32) * 100.0)
            }
        }),
    }
}

fn storage_path_bytes(path: &Path) -> std::io::Result<u64> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_file() {
        return Ok(metadata.len());
    }
    if !metadata.is_dir() {
        return Ok(0);
    }
    let mut total = 0u64;
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        total = total.saturating_add(storage_path_bytes(&entry.path())?);
    }
    Ok(total)
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: &[&str] = &["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} {}", bytes, UNITS[unit])
    } else {
        format!("{value:.2} {}", UNITS[unit])
    }
}

fn percentage_value(value: u64, total: u64) -> f32 {
    if total == 0 {
        0.0
    } else {
        (value as f32 / total as f32) * 100.0
    }
}

fn recent_events(inner: &EntryConsoleInner, enabled_transports: usize) -> Vec<EntryConsoleEvent> {
    let mut events = vec![EntryConsoleEvent {
        time: "now".to_string(),
        text: format!(
            "{enabled_transports}/{} communication entries enabled in draft",
            inner.transports.len()
        ),
        tone: "limited".to_string(),
    }];
    events.extend(inner.events.iter().rev().take(5).cloned());
    events
}

fn push_event(inner: &mut EntryConsoleInner, text: String, tone: &str) {
    inner.events.push(EntryConsoleEvent {
        time: "now".to_string(),
        text,
        tone: tone.to_string(),
    });
    const MAX_EVENTS: usize = 16;
    if inner.events.len() > MAX_EVENTS {
        let drop_count = inner.events.len() - MAX_EVENTS;
        inner.events.drain(0..drop_count);
    }
}

fn issue_app_key() -> Result<String, &'static str> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|_| "cryptographic random generator unavailable")?;
    let mut encoded = String::with_capacity("bm-api-".len() + bytes.len() * 2);
    encoded.push_str("bm-api-");
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut encoded, "{byte:02x}");
    }
    Ok(encoded)
}

fn fingerprint(value: &str) -> String {
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in value.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("fp:{:04x}:{:04x}", (hash >> 16) & 0xffff, hash & 0xffff)
}

fn percentage(value: usize, total: usize) -> Option<f32> {
    if total == 0 {
        None
    } else {
        Some((value as f32 / total as f32) * 100.0)
    }
}

#[cfg(all(test, feature = "governance-model-client-std"))]
mod gateway_probe_tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    use super::probe_provider_capabilities;

    #[test]
    fn local_probe_reports_only_bounded_gateway_capability_status() {
        for (body, expected) in [
            (
                r#"{"provider_name":"fixture","models":[]}"#.to_string(),
                "available",
            ),
            ("{}".to_string(), "invalid_response"),
            (" ".repeat(24 * 1024 + 1), "response_budget_exceeded"),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").expect("fixture listener");
            let endpoint = format!(
                "http://{}/v1/bm/provider-capabilities",
                listener.local_addr().expect("fixture address")
            );
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().expect("probe request");
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .expect("fixture read timeout");
                let mut request = BufReader::new(&stream);
                let mut line = String::new();
                request.read_line(&mut line).expect("request line");
                assert_eq!(line, "GET /v1/bm/provider-capabilities HTTP/1.1\r\n");
                loop {
                    line.clear();
                    if request.read_line(&mut line).expect("request header") == 0 || line == "\r\n"
                    {
                        break;
                    }
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .expect("response header");
                if body.len() <= 24 * 1024 {
                    stream.write_all(body.as_bytes()).expect("response body");
                }
            });
            assert_eq!(
                probe_provider_capabilities(&endpoint),
                (expected, Some(200))
            );
            server.join().expect("probe fixture finished");
        }
    }
}
