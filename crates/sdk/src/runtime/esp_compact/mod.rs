//! Compact ESP Runtime Plane (`target-esp`, SPEH1 Option A).
//!
//! Preserves 100% of the public `MemoryRuntime` / `MemoryRuntimeBuilder` / `MemoryRuntimeConfig`
//! API surface, all 4 Soul & Subject Memory aggregates + `PrivateGarden`, read-only `SKILL.md`
//! directory mounting, lightweight `RuntimeSkill` (`CompactTypedDirect`), and HMAC-signed
//! `selection_receipt`, while eliminating the 23-table desktop audit ledger and fat vtables.

mod autonomy_cadence;
mod batch_ops;
mod compact_turn_doc;
mod compact_turn_items;
mod conversation_compaction;
mod governance_discovery;
mod governance_maint;
mod long_term_skill_ops;
mod paged_store;
mod projection_recall;
mod skill_access;
mod soul_lifecycle;
#[cfg(test)]
mod soul_lifecycle_flash_tests;
#[cfg(test)]
mod soul_lifecycle_tests;
mod soul_lineage;
mod soul_ops;
mod soul_relationship;
pub mod store;
mod transcript_head;
mod transcript_pages;
mod turn_transcript_ops;
mod unified_turn_durable;
mod unified_turn_finish;
mod unified_turn_ops;
mod unified_turn_queries;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};

use bm_core::budget::{RuntimeBudgetAuthority, RuntimeBudgetReport, RuntimeRetentionQuotaReport};
use bm_core::compact_runtime::CompactSortExt;
use bm_core::feature_gate::{profile_capability_catalog, ProfileId};
use bm_core::memory::{
    default_agent_subject_id, default_memory_space_id, PostTurnGovernanceExecutionBindingV1,
    ProceduralApplicabilityContextV1, SubjectLifecycleState, SubjectRegistry,
    SubjectRelationshipGraph, SubjectScopedRuntime,
};
use bm_core::metrics::{
    OperatorReadinessReport, RuntimeMetricEvent, RuntimeMetricEventKind, RuntimeMetricsQuery,
    RuntimeMetricsReport,
};
use bm_core::resource::RuntimeResourceSnapshot;
use bm_core::runtime::{
    RuntimeLifecycleDisposition, RuntimeLifecycleEffect, RuntimeLifecycleEngine,
    RuntimeLifecycleEventKind, RuntimeLifecycleModeInput, RuntimeLifecycleOperation,
    RuntimeLifecycleReport, RuntimeLifecycleTrigger,
};
use bm_core::skills::{
    build_agent_skill_registry_snapshot, build_agent_tool_registry_report,
    validate_agent_tool_registry_snapshot, AgentSkillDirConfig, AgentSkillRegistrySnapshot,
    AgentToolRegistryReport, AgentToolRegistrySnapshot, RuntimeSkillApplicabilityContext,
    RuntimeSkillApplicabilityTarget, RuntimeSkillPremiseObservation,
};
use bm_core::{Error, Result};

use crate::capability::{
    resolve_memory_capabilities_for_runtime, MemoryCapabilityCatalog, MemoryCapabilityPolicy,
    MemoryOperationVisibility, MemoryPrivacyPolicy, RuntimeSkillRecallTransport,
};
use crate::runtime::procedural_store::ProceduralSelectionSigner;
use crate::runtime::{
    current_resource_unix_secs, MemoryAuditEvent, MemoryAuditSink, MemoryClock, MemoryIdentity,
    MemoryScope, NoopMemoryAuditSink, RuntimeBudgetLease, RuntimeBudgetLeaseScope,
    SystemMemoryClock,
};
use crate::storage::types::{MemoryStoreEvent, MemoryStoreEventKind, StoreEventScope};
use crate::{LlmClient, MemoryMutationCapabilityCatalog, MemoryStoreHandle};

use self::store::CompactEspStore;

pub struct MemoryRuntimeConfig {
    names: Option<Box<crate::instance_mount::MountNames>>,
    pub identity: MemoryIdentity,
    pub memory_space_id: String,
    pub subject_id: String,
    fact_partition: long_term_skill_ops::FactPartition,
    pub scoped_runtime: Box<SubjectScopedRuntime>,
    pub subject_registry: Box<SubjectRegistry>,
    pub subject_relationship_graph: Box<SubjectRelationshipGraph>,
    pub scope: MemoryScope,
    pub profile: ProfileId,
    pub(crate) store: Box<CompactEspStore>,
    pub(crate) procedural_selection_signer: Option<Box<ProceduralSelectionSigner>>,
    pub llm: Option<Arc<dyn LlmClient>>,
    pub clock: Arc<dyn MemoryClock>,
    pub user_local_time_provider: Arc<dyn crate::UserLocalTimeProvider>,
    pub host_environment_provider: Arc<dyn crate::HostEnvironmentProvider>,
    pub capability_policy: MemoryCapabilityPolicy,
    pub privacy_policy: MemoryPrivacyPolicy,
    pub audit_sink: Arc<dyn MemoryAuditSink>,
    pub(crate) runtime_budget_authority: Arc<RuntimeBudgetAuthority>,
    pub agent_skill_registry: Box<AgentSkillRegistrySnapshot>,
    pub(crate) procedural_applicability_context: ProceduralApplicabilityContextV1,
    pub(crate) runtime_skill_applicability_context: RuntimeSkillApplicabilityContext,
    pub(crate) runtime_skill_premise_observations: Vec<RuntimeSkillPremiseObservation>,
}

pub struct MemoryRuntime {
    pub(crate) config: Box<MemoryRuntimeConfig>,
    pub(crate) capabilities: Box<MemoryCapabilityCatalog>,
    pub(crate) lifecycle: RuntimeLifecycleEngine,
    pub(crate) agent_tool_registries: Mutex<Vec<AgentToolRegistrySnapshot>>,
    pub(crate) last_conversation_id: Mutex<Option<String>>,
    pub(crate) governance_current_binding: Arc<Mutex<Option<PostTurnGovernanceExecutionBindingV1>>>,
    pub(crate) learning_wake_sinks: Mutex<Vec<Weak<dyn crate::MemoryLearningWakeSink>>>,
    pub(crate) last_idle_cycle_disposition: std::sync::atomic::AtomicU8,
}

impl MemoryRuntime {
    pub fn builder() -> MemoryRuntimeBuilder {
        MemoryRuntimeBuilder::default()
    }

    pub fn config(&self) -> &MemoryRuntimeConfig {
        &self.config
    }

    pub fn identity(&self) -> &MemoryIdentity {
        &self.config.identity
    }

    pub fn memory_space_id(&self) -> &str {
        &self.config.memory_space_id
    }

    pub fn subject_id(&self) -> &str {
        &self.scoped_runtime().mounted_subject_id
    }

    pub fn scoped_runtime(&self) -> &SubjectScopedRuntime {
        self.config
            .names
            .as_ref()
            .map_or(&self.config.scoped_runtime, |names| &names.runtime)
    }

    pub fn subject_registry(&self) -> &SubjectRegistry {
        self.config
            .names
            .as_ref()
            .map_or(&self.config.subject_registry, |names| &names.registry)
    }

    pub fn subject_relationship_graph(&self) -> &SubjectRelationshipGraph {
        self.config
            .names
            .as_ref()
            .map_or(&self.config.subject_relationship_graph, |names| {
                &names.graph
            })
    }

    pub fn scope(&self) -> &MemoryScope {
        &self.config.scope
    }

    pub fn capabilities(&self) -> &MemoryCapabilityCatalog {
        &self.capabilities
    }

    pub fn mutation_capabilities(&self) -> MemoryMutationCapabilityCatalog {
        MemoryMutationCapabilityCatalog::current()
    }

    pub fn acquire_runtime_budget_lease(&self) -> Result<RuntimeBudgetLease> {
        RuntimeBudgetLease::issue(Arc::clone(&self.config.runtime_budget_authority))
    }

    pub(crate) fn share_mount(&self) -> crate::Result<(&str, crate::ProfileId, u64)> {
        self.ensure_subject_authority()?;
        Ok((
            self.config.store.bound_authority_digest()?,
            self.config.profile,
            self.config.clock.now_secs(),
        ))
    }

    pub(crate) fn ensure_subject_authority(&self) -> Result<()> {
        self.config.store.ensure_subject_authority()
    }

    pub(crate) fn ensure_active_runtime_budget_lease(
        &self,
    ) -> Result<Option<RuntimeBudgetLeaseScope>> {
        let authority = &self.config.runtime_budget_authority;
        let scope = if RuntimeBudgetLease::active_report_shared(authority).is_some() {
            None
        } else {
            self.acquire_runtime_budget_lease()?
                .enter_scope(authority)?
        };
        self.ensure_subject_authority()?;
        Ok(scope)
    }

    pub fn execute_with_runtime_budget_lease<T>(
        &self,
        lease: &RuntimeBudgetLease,
        operation: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        lease.execute(&self.config.runtime_budget_authority, operation)
    }

    pub fn runtime_budget(&self) -> RuntimeBudgetReport {
        (*self.shared_runtime_budget()).clone()
    }

    fn shared_runtime_budget(&self) -> Arc<RuntimeBudgetReport> {
        RuntimeBudgetLease::active_report_shared(&self.config.runtime_budget_authority)
            .unwrap_or_else(|| {
                self.config
                    .runtime_budget_authority
                    .current_report_shared(current_resource_unix_secs())
            })
    }

    pub fn runtime_resource_snapshot(&self) -> RuntimeResourceSnapshot {
        self.shared_runtime_budget().resource_snapshot.clone()
    }

    pub fn refresh_runtime_resource_snapshot(&self) -> Result<RuntimeResourceSnapshot> {
        self.config
            .store
            .refresh_runtime_resource_snapshot(current_resource_unix_secs())
    }

    pub fn agent_tool_registries(&self) -> Vec<AgentToolRegistrySnapshot> {
        self.agent_tool_registries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn upsert_agent_tool_registry(
        &self,
        registry: AgentToolRegistrySnapshot,
    ) -> Result<AgentToolRegistryReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        validate_agent_tool_registry_snapshot(self.config.profile, &registry)
            .map_err(|e| Error::config(e.stage(), e.to_string()))?;
        let mut regs = self
            .agent_tool_registries
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = regs
            .iter_mut()
            .find(|r| r.registry_id == registry.registry_id)
        {
            *existing = registry;
        } else {
            regs.push(registry);
        }
        drop(regs);
        self.agent_tool_registry_report()
    }

    pub fn delete_agent_tool_registry(&self, registry_id: &str) -> Result<AgentToolRegistryReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.agent_tool_registries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|r| r.registry_id != registry_id);
        self.agent_tool_registry_report()
    }

    pub fn agent_tool_registry_report(&self) -> Result<AgentToolRegistryReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        let regs = self.agent_tool_registries();
        Ok(build_agent_tool_registry_report(
            self.config.profile,
            &regs,
            &[],
        ))
    }

    pub fn runtime_metrics_report(&self) -> Result<RuntimeMetricsReport> {
        self.runtime_metrics_report_for(RuntimeMetricsQuery::default())
    }

    pub fn runtime_metrics_report_for(
        &self,
        query: RuntimeMetricsQuery,
    ) -> Result<RuntimeMetricsReport> {
        self.runtime_metrics_report_with_sqlite_stores(query, &[])
    }

    pub fn runtime_metrics_report_with_sqlite_stores(
        &self,
        query: RuntimeMetricsQuery,
        external_sqlite_paths: &[PathBuf],
    ) -> Result<RuntimeMetricsReport> {
        let budget = self.shared_runtime_budget();
        let acq = crate::store::acquire_runtime_metric_events(
            &self.config.store,
            external_sqlite_paths,
            &budget,
        )?;
        bm_core::metrics::build_runtime_metrics_report(
            acq.events.iter().map(|ev| RuntimeMetricEvent {
                event_id: ev.event_id.clone(),
                kind: match ev.kind {
                    MemoryStoreEventKind::MemoryWrite => RuntimeMetricEventKind::MemoryWrite,
                    MemoryStoreEventKind::RuntimeLifecycle => {
                        RuntimeMetricEventKind::RuntimeLifecycle
                    }
                    _ => RuntimeMetricEventKind::NonMetric,
                },
                timestamp_unix_secs: ev.timestamp_unix_secs,
                payload: ev.payload.clone(),
            }),
            query,
            acq.evidence,
            budget.report_id.clone(),
        )
    }

    pub fn operator_readiness_report(&self) -> OperatorReadinessReport {
        OperatorReadinessReport::sdk_ready(self.shared_runtime_budget().unavailable_reasons.clone())
    }

    pub fn retention_quota_report(&self) -> RuntimeRetentionQuotaReport {
        self.shared_runtime_budget().retention_quota_report()
    }

    pub(crate) fn record_audit(&self, operation: &str, allowed: bool, reason: &str) {
        self.config
            .audit_sink
            .record(MemoryAuditEvent::for_scoped_runtime_operation(
                operation,
                self.config.profile,
                self.config.identity.clone(),
                self.config.scope.clone(),
                &self.config.memory_space_id,
                &self.config.subject_id,
                allowed,
                reason,
            ));
    }

    #[inline(never)]
    pub(crate) fn ensure_visible(
        &self,
        operation: &'static str,
        visibility: MemoryOperationVisibility,
    ) -> Result<()> {
        if visibility.visible {
            self.ensure_subject_authority()?;
            self.shared_runtime_budget();
            self.record_audit(operation, true, "allowed");
            return Ok(());
        }
        let reason = crate::capability::capability_unavailable_reason(visibility);
        self.record_audit(operation, false, reason.as_str());
        Err(Error::capability_unavailable(
            "memory_capability_gate",
            operation,
            reason,
        ))
    }

    pub(crate) fn procedural_subject_active(&self) -> bool {
        self.config.subject_registry.memory_space_id == self.config.memory_space_id
            && self
                .config
                .subject_registry
                .subject(&self.config.scoped_runtime.mounted_subject_id)
                .is_some_and(|s| s.lifecycle_state == SubjectLifecycleState::Active)
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn reject_unsupported_on_esp(
        &self,
        stage: &'static str,
        capability: &'static str,
        audit_op: &'static str,
    ) -> Error {
        let reason = bm_core::CapabilityUnavailableReason::ForbiddenByProfile;
        self.record_audit(audit_op, false, reason.as_str());
        Error::capability_unavailable(stage, capability, reason)
    }

    pub(crate) fn procedural_applicability_for_conversation(
        &self,
        conversation_id: &str,
    ) -> Result<ProceduralApplicabilityContextV1> {
        let ctx = &self.config.procedural_applicability_context;
        if !ctx.validate_contract()
            || ctx
                .conversation_id
                .as_deref()
                .is_some_and(|id| id != conversation_id)
        {
            return Err(Error::config_code(
                "procedural_applicability_context",
                "conversation_applicability_mismatch",
            ));
        }
        ProceduralApplicabilityContextV1::try_new(
            ctx.project_id.clone(),
            ctx.workspace_id.clone(),
            Some(conversation_id.to_owned()),
        )
    }

    #[inline(never)]
    pub(crate) fn make_lifecycle_report(
        &self,
        operation: RuntimeLifecycleOperation,
        trigger: RuntimeLifecycleTrigger,
        mode_input: RuntimeLifecycleModeInput,
        _effect: RuntimeLifecycleEffect,
        changed: bool,
        reason: &str,
    ) -> RuntimeLifecycleReport {
        let now = self.config.clock.now_secs();
        let admission = self.lifecycle.admit(operation, trigger, mode_input);
        let mut report = RuntimeLifecycleReport::from_admission(admission, now);
        report.finished_at_unix_secs = now;
        report.success = report.admission.disposition != RuntimeLifecycleDisposition::Reject
            && report.admission.disposition != RuntimeLifecycleDisposition::Failed;
        report.changed = changed;
        report.result_summary = reason.to_owned();
        report
    }

    pub(crate) fn make_store_event(
        &self,
        id_prefix: &str,
        kind: MemoryStoreEventKind,
        plane: &str,
        record_key: &str,
    ) -> MemoryStoreEvent {
        self.make_scoped_store_event(
            id_prefix,
            kind,
            plane,
            record_key,
            self.config.store.event_scope().clone(),
        )
    }

    pub(super) fn make_scoped_store_event(
        &self,
        id_prefix: &str,
        kind: MemoryStoreEventKind,
        plane: &str,
        record_key: &str,
        scope: StoreEventScope,
    ) -> MemoryStoreEvent {
        let now = self.config.clock.now_secs();
        let mut nonce = [0u8; 6];
        let _ = getrandom::fill(&mut nonce);
        let hex: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
        MemoryStoreEvent::new(&format!("{id_prefix}-{now}-{hex}"), kind, scope, now)
            .with_plane(plane)
            .with_record_key(record_key)
    }
}

pub struct MemoryRuntimeBuilder {
    identity: Option<MemoryIdentity>,
    subject_id: Option<String>,
    subject_registry: Option<SubjectRegistry>,
    subject_relationship_graph: Option<SubjectRelationshipGraph>,
    scoped_runtime: Option<SubjectScopedRuntime>,
    scope: Option<MemoryScope>,
    store: Option<CompactEspStore>,
    llm: Option<Arc<dyn LlmClient>>,
    clock: Option<Arc<dyn MemoryClock>>,
    user_local_time_provider: Option<Arc<dyn crate::UserLocalTimeProvider>>,
    host_environment_provider: Option<Arc<dyn crate::HostEnvironmentProvider>>,
    capability_policy: MemoryCapabilityPolicy,
    privacy_policy: MemoryPrivacyPolicy,
    audit_sink: Option<Arc<dyn MemoryAuditSink>>,
    agent_skill_dirs: Vec<AgentSkillDirConfig>,
    agent_tool_registries: Vec<AgentToolRegistrySnapshot>,
    runtime_skill_applicability_context: RuntimeSkillApplicabilityContext,
    procedural_applicability_context: ProceduralApplicabilityContextV1,
    runtime_skill_premise_observations: Vec<RuntimeSkillPremiseObservation>,
}

impl Default for MemoryRuntimeBuilder {
    fn default() -> Self {
        Self {
            identity: None,
            subject_id: None,
            subject_registry: None,
            subject_relationship_graph: None,
            scoped_runtime: None,
            scope: None,
            store: None,
            llm: None,
            clock: Some(Arc::new(SystemMemoryClock)),
            user_local_time_provider: None,
            host_environment_provider: None,
            capability_policy: MemoryCapabilityPolicy::strict_profile(),
            privacy_policy: MemoryPrivacyPolicy::standard_private_boundary(),
            audit_sink: Some(Arc::new(NoopMemoryAuditSink)),
            agent_skill_dirs: Vec::new(),
            agent_tool_registries: Vec::new(),
            runtime_skill_applicability_context: RuntimeSkillApplicabilityContext::try_new(
                Vec::new(),
            )
            .expect("empty applicability"),
            procedural_applicability_context: ProceduralApplicabilityContextV1::try_new(
                None, None, None,
            )
            .expect("empty procedural applicability"),
            runtime_skill_premise_observations: Vec::new(),
        }
    }
}

impl MemoryRuntimeBuilder {
    pub fn identity(mut self, identity: MemoryIdentity) -> Self {
        self.identity = Some(identity);
        self
    }

    pub fn subject_id(mut self, subject_id: impl Into<String>) -> Self {
        self.subject_id = Some(subject_id.into());
        self
    }

    pub fn subject_registry(mut self, registry: SubjectRegistry) -> Self {
        self.subject_registry = Some(registry);
        self
    }

    pub fn subject_relationship_graph(mut self, graph: SubjectRelationshipGraph) -> Self {
        self.subject_relationship_graph = Some(graph);
        self
    }

    pub fn scoped_runtime(mut self, scoped_runtime: SubjectScopedRuntime) -> Self {
        self.scoped_runtime = Some(scoped_runtime);
        self
    }

    pub fn scope(mut self, scope: MemoryScope) -> Self {
        self.scope = Some(scope);
        self
    }

    pub fn store(mut self, handle: MemoryStoreHandle) -> Self {
        self.store = Some(handle.into_platform());
        self
    }

    pub fn llm(mut self, llm: Arc<dyn LlmClient>) -> Self {
        self.llm = Some(llm);
        self
    }

    pub fn user_local_time_provider(
        mut self,
        provider: Arc<dyn crate::UserLocalTimeProvider>,
    ) -> Self {
        self.user_local_time_provider = Some(provider);
        self
    }

    pub fn host_environment_provider(
        mut self,
        provider: Arc<dyn crate::HostEnvironmentProvider>,
    ) -> Self {
        self.host_environment_provider = Some(provider);
        self
    }

    pub fn governance_binding_resolver(
        self,
        _resolver: Arc<
            dyn Fn() -> Result<Option<crate::MemoryGovernanceBindingInstallRequest>> + Send + Sync,
        >,
    ) -> Self {
        self
    }

    pub fn clock(mut self, clock: Arc<dyn MemoryClock>) -> Self {
        self.clock = Some(clock);
        self
    }

    pub fn capability_policy(mut self, policy: MemoryCapabilityPolicy) -> Self {
        self.capability_policy = policy;
        self
    }

    pub fn privacy_policy(mut self, policy: MemoryPrivacyPolicy) -> Self {
        self.privacy_policy = policy;
        self
    }

    pub fn space_knowledge_write_allowed(self, _allowed: bool) -> Self {
        self
    }

    pub fn audit_sink(mut self, audit_sink: Arc<dyn MemoryAuditSink>) -> Self {
        self.audit_sink = Some(audit_sink);
        self
    }

    pub fn agent_skill_dirs(mut self, dirs: Vec<AgentSkillDirConfig>) -> Self {
        self.agent_skill_dirs = dirs;
        self
    }

    pub fn add_agent_skill_dir(mut self, dir: AgentSkillDirConfig) -> Self {
        self.agent_skill_dirs.push(dir);
        self
    }

    pub fn agent_tool_registries(mut self, registries: Vec<AgentToolRegistrySnapshot>) -> Self {
        self.agent_tool_registries = registries;
        self
    }

    pub fn agent_tool_registry(mut self, registry: AgentToolRegistrySnapshot) -> Self {
        self.agent_tool_registries.push(registry);
        self
    }

    pub fn runtime_skill_applicability_context(
        mut self,
        context: RuntimeSkillApplicabilityContext,
    ) -> Self {
        self.runtime_skill_applicability_context = context;
        self
    }

    pub fn procedural_applicability_context(
        mut self,
        context: ProceduralApplicabilityContextV1,
    ) -> Self {
        self.procedural_applicability_context = context;
        self
    }

    pub fn runtime_skill_premise_observations(
        mut self,
        observations: Vec<RuntimeSkillPremiseObservation>,
    ) -> Self {
        self.runtime_skill_premise_observations = observations;
        self
    }

    #[inline(never)]
    pub fn build(mut self) -> Result<MemoryRuntime> {
        Self::build_from_mut(&mut self)
    }

    #[inline(never)]
    fn build_from_mut(this: &mut Self) -> Result<MemoryRuntime> {
        Self::validate_builder_applicability(this)?;
        let identity = this
            .identity
            .take()
            .ok_or_else(|| Error::config_code("memory_runtime_config", "missing_identity"))?;
        let requested_subject_id = this
            .subject_id
            .take()
            .unwrap_or_else(|| default_agent_subject_id(&identity.agent_id))
            .trim()
            .to_owned();
        if requested_subject_id.is_empty() {
            return Err(Error::config_code(
                "memory_runtime_config",
                "empty_subject_id",
            ));
        }
        let scope = this
            .scope
            .take()
            .ok_or_else(|| Error::config_code("memory_runtime_config", "missing_scope"))?;
        let store = this
            .store
            .take()
            .ok_or_else(|| Error::config_code("memory_runtime_config", "missing_store"))?;
        let profile = store.config().profile();
        let memory_space_id = default_memory_space_id(&identity.owner_id);
        let expected = match store.subject_authority_root(&memory_space_id)? {
            Some(root) => {
                if this
                    .subject_registry
                    .as_ref()
                    .is_some_and(|explicit| explicit != &root.registry)
                {
                    return Err(Error::config_code("subject_authority", "registry_mismatch"));
                }
                let stamp = root.read_stamp();
                this.subject_registry = Some(root.registry);
                Some(stamp)
            }
            None => None,
        };
        let topology = Self::resolve_subject_topology(
            this,
            &identity,
            &memory_space_id,
            &requested_subject_id,
        )?;
        let capabilities = Self::resolve_boxed_capabilities(
            profile,
            &this.capability_policy,
            &this.privacy_policy,
        )?;
        let store = Self::prepare_scoped_store(
            store,
            &identity,
            &scope,
            &memory_space_id,
            topology.1.mounted_subject_id.trim(),
        )?;
        let clock = this
            .clock
            .take()
            .ok_or_else(|| Error::config_code("memory_runtime_config", "missing_clock"))?;
        let (topology, store, names, procedural_selection_signer) =
            Self::bind_store_authority_and_signer(
                topology,
                store,
                &identity,
                &scope,
                &memory_space_id,
                expected,
                capabilities.procedural_learning.selection_receipt.visible,
                clock.now_secs(),
            )?;
        Self::finish_runtime_build(
            this,
            profile,
            identity,
            scope,
            memory_space_id,
            topology,
            store,
            names,
            clock,
            procedural_selection_signer,
            capabilities,
        )
    }

    #[inline(never)]
    fn validate_builder_applicability(this: &mut Self) -> Result<()> {
        if !this.procedural_applicability_context.validate_contract() {
            return Err(Error::config_code(
                "memory_runtime_config",
                "invalid_procedural_applicability",
            ));
        }
        let canonical = RuntimeSkillApplicabilityContext::try_new(
            this.runtime_skill_applicability_context.targets.clone(),
        )
        .map_err(|_| {
            Error::config_code(
                "runtime_skill_applicability_context",
                "invalid_applicability_context",
            )
        })?;
        if canonical != this.runtime_skill_applicability_context {
            return Err(Error::config_code(
                "runtime_skill_applicability_context",
                "invalid_applicability_context",
            ));
        }
        if this
            .runtime_skill_applicability_context
            .targets
            .iter()
            .any(|t| {
                matches!(
                    t,
                    RuntimeSkillApplicabilityTarget::Project { .. }
                        | RuntimeSkillApplicabilityTarget::Workspace { .. }
                        | RuntimeSkillApplicabilityTarget::Conversation { .. }
                )
            })
        {
            return Err(Error::config_code(
                "procedural_applicability_context",
                "invalid_target_scope",
            ));
        }
        for obs in &this.runtime_skill_premise_observations {
            if matches!(
                obs,
                RuntimeSkillPremiseObservation::GovernedEnvironmentEvidence { .. }
                    | RuntimeSkillPremiseObservation::TaskEvidence { .. }
            ) {
                return Err(Error::config_code(
                    "runtime_skill_premise_observations",
                    "forbidden_observation_source",
                ));
            }
            if !obs.validate_contract() {
                return Err(Error::config_code(
                    "runtime_skill_premise_observations",
                    "invalid_observation",
                ));
            }
        }
        this.runtime_skill_premise_observations
            .compact_sort_by_key(RuntimeSkillPremiseObservation::canonical_identity);
        if this
            .runtime_skill_premise_observations
            .windows(2)
            .any(|pair| pair[0].canonical_identity() == pair[1].canonical_identity())
        {
            return Err(Error::config_code(
                "runtime_skill_premise_observations",
                "duplicate_observation",
            ));
        }
        Ok(())
    }

    #[inline(never)]
    fn prepare_scoped_store(
        store: CompactEspStore,
        identity: &MemoryIdentity,
        scope: &MemoryScope,
        memory_space_id: &str,
        subject_id: &str,
    ) -> Result<Box<CompactEspStore>> {
        let event_scope = StoreEventScope::new(
            identity.agent_id.clone(),
            identity.owner_id.clone(),
            scope.channel.clone(),
            scope.chat_id.clone(),
        )
        .with_memory_space(memory_space_id.to_owned())
        .with_subject(subject_id.to_owned())
        .with_conversation(scope.conversation_id_or_chat_id().to_owned());
        let store = Box::new(store.with_runtime_event_scope(event_scope));
        store.refresh_runtime_resource_snapshot_if_stale(current_resource_unix_secs())?;
        Ok(store)
    }

    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    #[inline(never)]
    fn bind_store_authority_and_signer(
        mut topology: Box<(
            Box<SubjectRegistry>,
            Box<SubjectScopedRuntime>,
            Box<SubjectRelationshipGraph>,
        )>,
        mut store: Box<CompactEspStore>,
        identity: &MemoryIdentity,
        scope: &MemoryScope,
        memory_space_id: &str,
        expected: Option<bm_core::memory::authorization::ReadStamp>,
        selection_receipt_visible: bool,
        now_secs: u64,
    ) -> Result<(
        Box<(
            Box<SubjectRegistry>,
            Box<SubjectScopedRuntime>,
            Box<SubjectRelationshipGraph>,
        )>,
        Box<CompactEspStore>,
        Option<Box<crate::instance_mount::MountNames>>,
        Option<Box<ProceduralSelectionSigner>>,
    )> {
        let names = crate::instance_mount::MountNames::bind(
            &mut topology.0,
            &mut topology.1,
            &mut topology.2,
        )?;
        if names.is_some() {
            let subject_id = topology.1.mounted_subject_id.trim().to_owned();
            *store = store.with_runtime_event_scope(
                StoreEventScope::new(
                    identity.agent_id.clone(),
                    identity.owner_id.clone(),
                    scope.channel.clone(),
                    scope.chat_id.clone(),
                )
                .with_memory_space(memory_space_id.to_owned())
                .with_subject(subject_id)
                .with_conversation(scope.conversation_id_or_chat_id().to_owned()),
            );
        }
        store.bind_registry(
            names.as_ref().map_or(&*topology.0, |names| &names.registry),
            expected,
        )?;
        let procedural_selection_signer = if selection_receipt_visible {
            store
                .prepare_procedural_selection_signer(memory_space_id, now_secs)?
                .map(Box::new)
        } else {
            None
        };
        Ok((topology, store, names, procedural_selection_signer))
    }

    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    #[inline(never)]
    fn finish_runtime_build(
        this: &mut Self,
        profile: ProfileId,
        identity: MemoryIdentity,
        scope: MemoryScope,
        memory_space_id: String,
        topology: Box<(
            Box<SubjectRegistry>,
            Box<SubjectScopedRuntime>,
            Box<SubjectRelationshipGraph>,
        )>,
        store: Box<CompactEspStore>,
        names: Option<Box<crate::instance_mount::MountNames>>,
        clock: Arc<dyn MemoryClock>,
        procedural_selection_signer: Option<Box<ProceduralSelectionSigner>>,
        capabilities: Box<MemoryCapabilityCatalog>,
    ) -> Result<MemoryRuntime> {
        let (subject_registry, scoped_runtime, subject_relationship_graph) = *topology;
        let subject_id = scoped_runtime.mounted_subject_id.trim().to_owned();
        let audit_sink = this
            .audit_sink
            .take()
            .ok_or_else(|| Error::config_code("memory_runtime_config", "missing_audit_sink"))?;
        let runtime_budget_authority = store.runtime_budget_authority();
        let agent_skill_registry = Box::new(build_agent_skill_registry_snapshot(
            profile,
            &this.agent_skill_dirs,
            clock.now_secs(),
        )?);
        for reg in &this.agent_tool_registries {
            validate_agent_tool_registry_snapshot(profile, reg)?;
        }
        let partition =
            bm_core::memory::PrivateFactScope::resolve(&subject_registry, &scoped_runtime)?;
        let fact_partition = long_term_skill_ops::FactPartition::new(partition)?;
        let _ = RuntimeLifecycleEventKind::RuntimeLifecycle;
        let tool_regs = std::mem::take(&mut this.agent_tool_registries);
        let runtime_skill_applicability_context = std::mem::replace(
            &mut this.runtime_skill_applicability_context,
            RuntimeSkillApplicabilityContext {
                targets: Vec::new(),
            },
        );
        let runtime_skill_premise_observations =
            std::mem::take(&mut this.runtime_skill_premise_observations);
        let config = Box::new(MemoryRuntimeConfig {
            names,
            fact_partition,
            identity,
            memory_space_id,
            subject_id,
            scoped_runtime,
            subject_registry,
            subject_relationship_graph,
            scope,
            profile,
            store,
            procedural_selection_signer,
            llm: this.llm.take(),
            clock,
            user_local_time_provider: this
                .user_local_time_provider
                .take()
                .unwrap_or_else(|| crate::local_time::default_provider(profile)),
            host_environment_provider: this
                .host_environment_provider
                .take()
                .unwrap_or_else(crate::host_environment::default_provider),
            capability_policy: this.capability_policy.clone(),
            privacy_policy: this.privacy_policy.clone(),
            audit_sink,
            runtime_budget_authority,
            agent_skill_registry,
            procedural_applicability_context: this.procedural_applicability_context.clone(),
            runtime_skill_applicability_context,
            runtime_skill_premise_observations,
        });
        let governance_current_binding = config.store.governance_current_binding_arc();
        Ok(MemoryRuntime {
            config,
            capabilities,
            lifecycle: RuntimeLifecycleEngine,
            agent_tool_registries: Mutex::new(tool_regs),
            last_conversation_id: Mutex::new(None),
            governance_current_binding,
            learning_wake_sinks: Mutex::new(Vec::new()),
            last_idle_cycle_disposition: std::sync::atomic::AtomicU8::new(0),
        })
    }

    #[inline(never)]
    fn resolve_boxed_capabilities(
        profile: ProfileId,
        capability_policy: &MemoryCapabilityPolicy,
        privacy_policy: &MemoryPrivacyPolicy,
    ) -> Result<Box<MemoryCapabilityCatalog>> {
        let entry = profile_capability_catalog()
            .iter()
            .find(|e| e.profile == profile)
            .copied()
            .ok_or_else(|| Error::config_code("memory_runtime_config", "unknown_profile"))?;
        let transport =
            if entry.compact_runtime_skill_recall_allowed && entry.procedural_recall_allowed {
                RuntimeSkillRecallTransport::CompactTypedDirect
            } else {
                RuntimeSkillRecallTransport::Unavailable
            };
        let caps = resolve_memory_capabilities_for_runtime(
            profile,
            capability_policy,
            privacy_policy,
            transport,
        )?;
        Ok(Box::new(caps))
    }

    #[inline(never)]
    fn resolve_subject_topology(
        this: &mut Self,
        identity: &MemoryIdentity,
        memory_space_id: &str,
        requested_subject_id: &str,
    ) -> Result<
        Box<(
            Box<SubjectRegistry>,
            Box<SubjectScopedRuntime>,
            Box<SubjectRelationshipGraph>,
        )>,
    > {
        let subject_registry = Box::new(match this.subject_registry.take() {
            Some(reg) => reg,
            None => SubjectRegistry::single_agent_default_with_subject(
                &identity.owner_id,
                &identity.agent_id,
                None,
                requested_subject_id,
            )
            .map_err(|r| Error::config("memory_runtime_config", r))?,
        });
        let reg_val = subject_registry.validate_contract();
        if !reg_val.accepted || subject_registry.memory_space_id != memory_space_id {
            return Err(Error::config_code(
                "memory_runtime_config",
                "invalid_subject_registry",
            ));
        }
        let scoped_runtime = Box::new(match this.scoped_runtime.take() {
            Some(sr) => sr,
            None => SubjectScopedRuntime {
                memory_space_id: memory_space_id.to_owned(),
                mounted_subject_id: requested_subject_id.to_owned(),
                actor_subject_id: requested_subject_id.to_owned(),
                agent_id: identity.agent_id.clone(),
                // The default chat locator is not an explicit relationship grant.
                relationship_scope: None,
                projection_policy: "subject_aware_default".to_owned(),
                write_policy: "subject_candidate_then_space_governance".to_owned(),
            },
        });
        if !scoped_runtime
            .validate_against_registry(&subject_registry)
            .accepted
        {
            return Err(Error::config_code(
                "memory_runtime_config",
                "invalid_scoped_runtime",
            ));
        }
        let subject_id = scoped_runtime.mounted_subject_id.trim().to_owned();
        let subject_relationship_graph = Box::new(match this.subject_relationship_graph.take() {
            Some(g) => g,
            None => SubjectRelationshipGraph::single_agent_default_for_subject(
                &subject_registry,
                &subject_id,
            )
            .map_err(|r| Error::config("memory_runtime_config", r))?,
        });
        if !subject_relationship_graph
            .validate_against_registry(&subject_registry)
            .accepted
        {
            return Err(Error::config_code(
                "memory_runtime_config",
                "invalid_relationship_graph",
            ));
        }
        Ok(Box::new((
            subject_registry,
            scoped_runtime,
            subject_relationship_graph,
        )))
    }
}
