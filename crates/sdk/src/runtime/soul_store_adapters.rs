#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

#[cfg(test)]
mod runtime_budget_admission_tests {
    use super::super::*;
    #[cfg(feature = "nonproduction-replay-harness")]
    use bm_core::budget::{
        NonproductionRuntimeBudgetLimits, RuntimeStoreMedium, StaticPlatformManifest,
    };
    #[cfg(feature = "nonproduction-replay-harness")]
    use bm_core::resource::{
        RuntimeResourceObservation, RuntimeResourceProbe, RuntimeResourceUnavailableReason,
    };
    #[cfg(feature = "nonproduction-replay-harness")]
    use std::sync::atomic::{AtomicBool, Ordering};

    fn store(profile: ProfileId) -> MemoryStoreHandle {
        open_test_memory_store(crate::StoreBackendConfig::in_memory(profile).expect("store config"))
            .expect("store")
    }

    fn builder(store: MemoryStoreHandle) -> MemoryRuntimeBuilder {
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("budget-agent", "budget-owner").expect("identity"))
            .scope(MemoryScope::new("sdk", "budget-admission").expect("scope"))
            .store(store)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    struct SwitchableRuntimeResourceProbe {
        constrained: AtomicBool,
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    impl SwitchableRuntimeResourceProbe {
        fn new() -> Self {
            Self {
                constrained: AtomicBool::new(false),
            }
        }

        fn constrain(&self) {
            self.constrained.store(true, Ordering::SeqCst);
        }
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    impl RuntimeResourceProbe for SwitchableRuntimeResourceProbe {
        fn probe(&self, now_secs: u64) -> Result<RuntimeResourceObservation> {
            let constrained = self.constrained.load(Ordering::SeqCst);
            let available = if constrained {
                128 * 1024 * 1024
            } else {
                8 * 1024 * 1024 * 1024
            };
            let mut observation = RuntimeResourceObservation::unavailable(
                now_secs,
                RuntimeResourceUnavailableReason::ProbeNotConfigured,
            );
            observation.ttl_ms = 1_000;
            observation.pressure = if constrained {
                PressureLevel::Critical
            } else {
                PressureLevel::Normal
            };
            observation.available_parallelism = Some(8);
            observation.memory_total_bytes = Some(16 * 1024 * 1024 * 1024);
            observation.memory_available_bytes = Some(available);
            observation.unavailable_reason = None;
            Ok(observation)
        }
    }

    #[test]
    fn esp_store_authority_is_firmware_unavailable_and_not_host_derived() {
        let profile = ProfileId::EspEmbeddedSdk;
        let config = crate::StoreBackendConfig::in_memory(profile).expect("store config");
        let now = current_resource_unix_secs();
        let authority =
            crate::store_internal::config::open_runtime_budget_authority(&config, None, now)
                .expect("unconfigured ESP authority");
        let report = authority.current_report(now);
        let snapshot = &report.resource_snapshot;
        assert_eq!(
            snapshot.source,
            bm_core::resource::RuntimeResourceProbeSource::FirmwareManifest
        );
        assert_eq!(
            snapshot.unavailable_reason,
            Some(bm_core::resource::RuntimeResourceUnavailableReason::ProbeNotConfigured)
        );
        assert_eq!(snapshot.available_parallelism, None);
        assert_eq!(snapshot.memory_total_bytes, None);
        assert_eq!(snapshot.memory_available_bytes, None);
        assert_eq!(snapshot.internal_heap_free_bytes, None);
        assert_eq!(snapshot.pressure, PressureLevel::Cautious);
        assert!(report.volatile_memory_headroom.is_none());

        let error = MemoryStoreHandle::open_in_memory(config)
            .err()
            .expect("ESP InMemory cannot open without firmware RAM facts");
        assert_eq!(error.stage(), "store_medium_capacity");
    }

    #[test]
    fn runtime_and_store_consume_the_same_authority_report() {
        let profile = test_host_profile();
        let store = store(profile);
        let expected = store.runtime_budget();
        let runtime = builder(store).build().expect("runtime");

        assert_eq!(runtime.runtime_budget(), expected);
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    #[test]
    fn request_budget_lease_survives_probe_switch_between_parse_and_dispatch() {
        let profile = test_host_profile();
        let probe = Arc::new(SwitchableRuntimeResourceProbe::new());
        let now_secs = current_resource_unix_secs();
        let authority = Arc::new(
            RuntimeBudgetAuthority::with_nonproduction_host_probe(
                profile,
                StaticPlatformManifest::for_profile(profile, RuntimeStoreMedium::VolatileMemory),
                None,
                probe.clone(),
                NonproductionRuntimeBudgetLimits::new(),
                now_secs,
            )
            .expect("switchable runtime budget authority"),
        );
        let mut runtime = builder(store(profile)).build().expect("runtime");
        runtime.config.runtime_budget_authority = Arc::clone(&authority);

        let parse_lease = runtime
            .acquire_runtime_budget_lease()
            .expect("parse-time lease");
        let parse_report = parse_lease.report().clone();
        probe.constrain();
        let dispatch_report = authority
            .refresh(now_secs.saturating_add(1))
            .expect("dispatch-time refresh");
        assert_ne!(parse_report.report_id, dispatch_report.report_id);
        assert_ne!(
            parse_report.adapter_budget, dispatch_report.adapter_budget,
            "probe switch must change an execution capacity, not only report metadata"
        );

        let executed_report = runtime
            .execute_with_runtime_budget_lease(&parse_lease, || {
                let nested = runtime.acquire_runtime_budget_lease()?;
                assert_eq!(nested.report_id(), parse_lease.report_id());
                Ok(runtime.runtime_budget())
            })
            .expect("leased execution");
        assert_eq!(executed_report.report_id, parse_report.report_id);
        assert_eq!(executed_report.adapter_budget, parse_report.adapter_budget);
        let current_report = runtime.runtime_budget();
        assert_ne!(current_report.report_id, parse_report.report_id);
        assert_eq!(
            current_report.adapter_budget,
            dispatch_report.adapter_budget
        );
        assert_eq!(
            current_report.resource_snapshot.pressure,
            dispatch_report.resource_snapshot.pressure
        );
    }

    #[test]
    fn runtime_budget_lease_cannot_cross_runtime_authorities() {
        let profile = test_host_profile();
        let runtime_a = builder(store(profile)).build().expect("runtime A");
        let runtime_b = builder(store(profile)).build().expect("runtime B");
        let lease = runtime_a
            .acquire_runtime_budget_lease()
            .expect("runtime A lease");

        let error = runtime_b
            .execute_with_runtime_budget_lease(&lease, || Ok(()))
            .expect_err("another runtime authority must reject the lease");
        assert_eq!(error.stage(), "runtime_budget_lease");
        assert!(error
            .to_string()
            .contains("runtime_budget_lease_authority_mismatch"));
    }

    #[test]
    fn runtime_budget_lease_is_consumed_after_one_root_execution() {
        let profile = test_host_profile();
        let runtime = builder(store(profile)).build().expect("runtime");
        let lease = runtime
            .acquire_runtime_budget_lease()
            .expect("request budget lease");

        runtime
            .execute_with_runtime_budget_lease(&lease, || {
                let nested = runtime.acquire_runtime_budget_lease()?;
                runtime.execute_with_runtime_budget_lease(&nested, || Ok(()))
            })
            .expect("root and borrowed nested execution");
        let error = runtime
            .execute_with_runtime_budget_lease(&lease, || Ok(()))
            .expect_err("consumed lease must reject a second root execution");

        assert_eq!(error.stage(), "runtime_budget_lease");
        assert!(error
            .to_string()
            .contains("runtime_budget_lease_already_consumed"));
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    #[test]
    fn nested_runtime_budget_lease_rechecks_expiry_at_each_execution_boundary() {
        let profile = test_host_profile();
        let probe = Arc::new(SwitchableRuntimeResourceProbe::new());
        let now_secs = current_resource_unix_secs();
        let authority = Arc::new(
            RuntimeBudgetAuthority::with_nonproduction_host_probe(
                profile,
                StaticPlatformManifest::for_profile(profile, RuntimeStoreMedium::VolatileMemory),
                None,
                probe,
                NonproductionRuntimeBudgetLimits::new(),
                now_secs,
            )
            .expect("short-lived runtime budget authority"),
        );
        let mut runtime = builder(store(profile)).build().expect("runtime");
        runtime.config.runtime_budget_authority = Arc::clone(&authority);
        let lease = runtime
            .acquire_runtime_budget_lease()
            .expect("fresh root lease");

        let error = runtime
            .execute_with_runtime_budget_lease(&lease, || {
                std::thread::sleep(std::time::Duration::from_millis(1_100));
                runtime.execute_with_runtime_budget_lease(&lease, || Ok(()))
            })
            .expect_err("nested execution must reject a lease that expired after root entry");

        assert_eq!(error.stage(), "runtime_budget_admission");
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    #[test]
    fn nonproduction_typed_limit_rebuilds_full_report_identity() {
        let profile = test_host_profile();
        let compiled = store(profile).runtime_budget();
        let mut transcript_budget = compiled.transcript_governance_budget;
        transcript_budget.host_refs_per_turn = 1;
        let limits = NonproductionRuntimeBudgetLimits::new()
            .try_with_transcript_governance_budget(transcript_budget)
            .expect("valid transcript limit");
        let config = crate::StoreBackendConfig::in_memory(profile)
            .expect("store config")
            .with_nonproduction_runtime_budget_limits(limits);

        let runtime = builder(open_test_memory_store(config).expect("store"))
            .build()
            .expect("typed nonproduction limit");
        let admitted = runtime.runtime_budget();

        assert!(admitted.report_id.starts_with("rtb-v2-"));
        assert_ne!(admitted.report_id, compiled.report_id);
        assert_eq!(admitted.transcript_governance_budget.host_refs_per_turn, 1);
        assert!(admitted
            .limited_by
            .contains(&"nonproduction_transcript_governance_limit".to_string()));
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    #[test]
    fn benchmark_store_capacity_extension_uses_one_prepared_authority() {
        let profile = test_host_profile();
        let preparation = MemoryStoreHandle::prepare_for_nonproduction_harness(
            crate::StoreBackendConfig::in_memory(profile).expect("store config"),
        )
        .expect("store preparation");
        let base = preparation.runtime_budget().clone();
        let mut store_budget = base.store_budget;
        store_budget.event_log_max_items += 1_000_000;
        store_budget.kv_max_entries += 1_000_000;
        store_budget.blob_max_bytes += 1_000_000;
        store_budget.snapshot_max_bytes += 1_000_000;
        store_budget.logical_namespace_max_bytes += 1;
        store_budget.logical_key_max_bytes += 1;
        store_budget.event_record_key_max_bytes += 1;
        store_budget.export_max_bytes += 1_000_000;
        store_budget.import_max_bytes += 1_000_000;
        let store = preparation
            .open_with_benchmark_store_capacity(store_budget)
            .expect("store");
        assert_eq!(store.capacity().into_runtime_budget(), store_budget);
        let runtime = builder(store)
            .build()
            .expect("nonproduction physical store extension");
        let admitted = runtime.runtime_budget();

        assert_ne!(admitted.store_budget, store_budget);
        assert_eq!(admitted.store_budget, base.store_budget);
        assert_eq!(
            admitted.evidence_document_budget,
            base.evidence_document_budget
        );
        assert_eq!(
            admitted.retention_quota_report(),
            base.retention_quota_report()
        );
        assert!(!admitted
            .limited_by
            .iter()
            .any(|reason| reason.contains("benchmark_store_capacity")));
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    #[test]
    fn nonproduction_store_limit_contracts_store_and_dependent_evidence_budget() {
        let profile = test_host_profile();
        let base = store(profile).runtime_budget();
        let mut store_budget = base.store_budget;
        store_budget.event_log_max_items = 8;
        store_budget.kv_max_entries = 256;
        store_budget.snapshot_max_bytes = 32 * 1024;
        let config = crate::StoreBackendConfig::in_memory(profile)
            .expect("store config")
            .try_with_nonproduction_store_budget_limit(store_budget)
            .expect("valid store limit");
        let runtime = builder(open_test_memory_store(config).expect("store"))
            .build()
            .expect("typed store limit");

        assert_eq!(runtime.runtime_budget().store_budget, store_budget);
        assert!(
            runtime
                .runtime_budget()
                .evidence_document_budget
                .max_documents_per_transaction
                < base.evidence_document_budget.max_documents_per_transaction
        );
        assert!(runtime
            .runtime_budget()
            .limited_by
            .contains(&"nonproduction_store_budget_limit".to_string()));
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    #[test]
    fn benchmark_store_capacity_extension_rejects_contraction() {
        let profile = test_host_profile();
        let preparation = MemoryStoreHandle::prepare_for_nonproduction_harness(
            crate::StoreBackendConfig::in_memory(profile).expect("store config"),
        )
        .expect("store preparation");
        let base = preparation.runtime_budget().clone();
        let mut store_budget = base.store_budget;
        store_budget.kv_max_entries -= 1;
        let error = preparation
            .open_with_benchmark_store_capacity(store_budget)
            .err()
            .expect("benchmark extension must not contract capacity");

        assert_eq!(error.stage(), "runtime_budget_benchmark_capacity");
        assert!(error
            .to_string()
            .contains("capacity_is_below_runtime_store_budget"));
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    #[test]
    fn nonproduction_typed_limit_never_expands_compiler_owned_budget() {
        let profile = test_host_profile();
        let compiled = store(profile).runtime_budget();
        let mut facet_budget = compiled.facet_recall_budget;
        facet_budget.max_facet_index_docs_read += 1;
        let limits = NonproductionRuntimeBudgetLimits::new()
            .try_with_facet_recall_budget(facet_budget)
            .expect("structurally valid limit");
        let config = crate::StoreBackendConfig::in_memory(profile)
            .expect("store config")
            .with_nonproduction_runtime_budget_limits(limits);
        let admitted = open_test_memory_store(config)
            .expect("ceiling above the current report remains a valid ceiling")
            .runtime_budget();

        assert_eq!(admitted.facet_recall_budget, compiled.facet_recall_budget);
        assert!(!admitted
            .limited_by
            .contains(&"nonproduction_facet_recall_limit".to_string()));
    }
}

impl MemoryIdentity {
    pub fn new(agent_id: impl Into<String>, owner_id: impl Into<String>) -> Result<Self> {
        let agent_id = agent_id.into();
        let owner_id = owner_id.into();
        if agent_id.trim().is_empty() {
            return Err(Error::config(
                "memory_identity",
                "agent_id must not be empty",
            ));
        }
        if owner_id.trim().is_empty() {
            return Err(Error::config(
                "memory_identity",
                "owner_id must not be empty",
            ));
        }
        Ok(Self { agent_id, owner_id })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryScope {
    pub channel: String,
    pub chat_id: String,
    pub conversation_id: Option<String>,
}

impl MemoryScope {
    pub fn new(channel: impl Into<String>, chat_id: impl Into<String>) -> Result<Self> {
        let channel = channel.into();
        let chat_id = chat_id.into();
        if channel.trim().is_empty() {
            return Err(Error::config("memory_scope", "channel must not be empty"));
        }
        if chat_id.trim().is_empty() {
            return Err(Error::config("memory_scope", "chat_id must not be empty"));
        }
        Ok(Self {
            channel,
            chat_id,
            conversation_id: None,
        })
    }

    pub fn with_conversation_id(mut self, conversation_id: impl Into<String>) -> Result<Self> {
        let conversation_id = conversation_id.into();
        if conversation_id.trim().is_empty() {
            return Err(Error::config(
                "memory_scope",
                "conversation_id must not be empty",
            ));
        }
        self.conversation_id = Some(conversation_id.trim().to_string());
        Ok(self)
    }

    pub fn conversation_id_or_chat_id(&self) -> &str {
        self.conversation_id.as_deref().unwrap_or(&self.chat_id)
    }
}

pub(super) struct MemoryWriteTransactionCommit<'a> {
    pub(super) lifecycle: RuntimeLifecycleReport,
    pub(super) operation: &'static str,
    pub(super) lifecycle_kind: RuntimeLifecycleEventKind,
    pub(super) lifecycle_effect: RuntimeLifecycleEffect,
    pub(super) changed: bool,
    pub(super) summary: String,
    pub(super) extra_payload: &'a [(&'a str, String)],
    pub(super) plan: MemoryStoreMutationPlan,
    pub(super) changed_count: usize,
}

#[derive(Clone, Debug)]
pub(super) struct MemoryMutationExecutionContext {
    pub(super) identity: MemoryMutationOperationIdentity,
    pub(super) intent_digest: String,
}

pub(super) fn canonical_memory_write_operation_request(
    request: &MemoryWriteRequest,
) -> MemoryWriteRequest {
    request.clone()
}

pub(super) fn validate_public_memory_write_authority(request: &MemoryWriteRequest) -> Result<()> {
    if let MemoryWriteRequest::Candidates { candidates } = request {
        bm_core::memory::validate_write_candidate_identities(candidates)?;
    }
    let asserts_governance = match request {
        MemoryWriteRequest::Candidates { candidates } => candidates.iter().any(|candidate| {
            matches!(
                candidate.target,
                bm_core::memory::MemoryCandidateTarget::ProceduralMemory { .. }
            ) || candidate.governed_target().is_some_and(|target| {
                matches!(
                    target,
                    bm_core::memory::MemoryCandidateTarget::ProceduralMemory { .. }
                )
            }) || matches!(
                candidate.content,
                bm_core::memory::MemoryCandidateContent::RuntimeSkill { .. }
            )
        }),
        MemoryWriteRequest::LongTermExtraction { extraction } => {
            !extraction.skill_writes.is_empty()
        }
        MemoryWriteRequest::GovernedEvidenceDocuments { .. } => false,
    };
    if asserts_governance {
        return Err(Error::Other {
            stage: "public_memory_write_authority",
            source: Box::new(crate::ProceduralLearningSdkError {
                operation: crate::ProceduralLearningSdkOperation::WriteIntent,
                key: crate::ProceduralLearningErrorKeyV1::TransitionRequiresGovernance,
                disposition: crate::ProceduralLearningSdkErrorDisposition::AuthorityRejected,
            }),
        });
    }
    Ok(())
}

pub(super) struct LongTermMutationExecution {
    pub(super) report: MemoryLongTermMutationReport,
    pub(super) mutation_receipt: Option<MemoryMutationReceipt>,
    pub(super) mutation_replayed: bool,
    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) transaction: Option<MemoryWriteTransactionReport>,
    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) deleted_raw_addresses: Vec<(String, String)>,
}

#[derive(Clone, Default)]
pub(crate) struct MemoryStoreMutationPlan {
    pub(crate) mutations: Vec<StoreMutation>,
    pub(crate) preconditions: Vec<StoreJsonPrecondition>,
    pub(crate) blob_preconditions: Vec<StoreBlobPrecondition>,
}

pub(super) struct ProceduralFeedbackApplicationPlan {
    pub(super) rejection_cause: Option<crate::ProceduralLearningErrorKeyV1>,
    pub(super) mutations: Vec<StoreMutation>,
    pub(super) preconditions: Vec<StoreJsonPrecondition>,
    pub(super) owner_bindings: Vec<bm_core::memory::ProceduralAppliedOwnerBindingV1>,
    pub(super) accepted_count: u32,
    pub(super) partially_accepted_count: u32,
    pub(super) method_dispositions: Vec<bm_core::memory::ProceduralFeedbackMethodDispositionV1>,
    pub(super) deferred_count: u32,
    pub(super) rejected_count: u32,
    pub(super) changed_count: u32,
}

/// Generic continuity recovery is deliberately outside the Subject Soul lifecycle owner.
/// Any attempt by the generic importer to inspect or restore a protected Soul layer must fail
/// before a Store read or mutation can escape this sealed boundary.
pub(super) struct RejectingContinuitySoulImportStore;

impl RejectingContinuitySoulImportStore {
    pub(super) fn reject<T>() -> Result<T> {
        Err(Error::config(
            "continuity_snapshot_soul_boundary",
            "generic continuity import must not read or restore Subject Soul state",
        ))
    }
}

macro_rules! impl_rejecting_continuity_soul_store {
    ($trait_name:ident, $value_ty:ty) => {
        impl $trait_name for RejectingContinuitySoulImportStore {
            fn get(&self, _key: &str) -> Result<Option<$value_ty>> {
                Self::reject()
            }

            fn set(&self, _key: &str, _value: &$value_ty) -> Result<()> {
                Self::reject()
            }

            fn clear(&self, _key: &str) -> Result<()> {
                Self::reject()
            }
        }
    };
}

impl_rejecting_continuity_soul_store!(SelfModelStore, SelfModel);

impl_rejecting_continuity_soul_store!(SelfAuthoredCoreStore, SelfAuthoredCore);

impl_rejecting_continuity_soul_store!(CoreRevisionLedgerStore, CoreRevisionLedger);

impl_rejecting_continuity_soul_store!(SelfContinuityStore, SelfContinuity);

impl_rejecting_continuity_soul_store!(RelationshipConstitutionStore, RelationshipConstitution);

impl_rejecting_continuity_soul_store!(RelationshipPortfolioStore, RelationshipPortfolio);

pub(super) fn continuity_snapshot_plan_changed(plan: &ContinuitySnapshotImportPlan) -> bool {
    continuity_snapshot_plan_changed_count(plan) > 0
}

pub(super) fn continuity_snapshot_without_soul_owned_layers(
    snapshot: &bm_core::memory::ContinuitySnapshot,
) -> bm_core::memory::ContinuitySnapshot {
    let mut sanitized = snapshot.clone();
    sanitized.self_model = None;
    sanitized.self_authored_core = None;
    sanitized.core_revision_ledger = None;
    sanitized.self_continuity = None;
    sanitized.relationship_constitution = None;
    sanitized.relationship_portfolio = None;
    sanitized.manifest.includes_self_model = false;
    sanitized.manifest.includes_self_authored_core = false;
    sanitized.manifest.includes_core_revision_ledger = false;
    sanitized.manifest.includes_self_continuity = false;
    sanitized.manifest.includes_relationship_constitution = false;
    sanitized.manifest.includes_relationship_portfolio = false;
    sanitized.manifest.relationship_scope_id = None;
    sanitized.manifest.content_fingerprint.clear();
    sanitized
}

pub(super) fn continuity_snapshot_plan_changed_count(plan: &ContinuitySnapshotImportPlan) -> usize {
    plan.accepted_long_term_entries
        .len()
        .saturating_add(usize::from(plan.writes.summary.is_some()))
        .saturating_add(usize::from(plan.writes.self_model.is_some()))
        .saturating_add(usize::from(plan.writes.self_authored_core.is_some()))
        .saturating_add(usize::from(plan.writes.core_revision_ledger.is_some()))
        .saturating_add(usize::from(plan.writes.self_continuity.is_some()))
        .saturating_add(usize::from(plan.writes.relationship_constitution.is_some()))
        .saturating_add(usize::from(plan.writes.relationship_portfolio.is_some()))
        .saturating_add(usize::from(plan.writes.execution_state.is_some()))
}

pub(super) fn continuity_snapshot_restored_layers(
    plans: &[ContinuitySnapshotImportPlan],
) -> Vec<String> {
    let mut layers = BTreeSet::new();
    for plan in plans {
        if !plan.accepted_long_term_entries.is_empty() {
            layers.insert("key_memory".to_string());
        }
        for (present, layer) in [
            (plan.writes.summary.is_some(), "session_summary"),
            (plan.writes.self_model.is_some(), "self_model"),
            (
                plan.writes.self_authored_core.is_some(),
                "self_authored_core",
            ),
            (
                plan.writes.core_revision_ledger.is_some(),
                "core_revision_ledger",
            ),
            (plan.writes.self_continuity.is_some(), "self_continuity"),
            (
                plan.writes.relationship_constitution.is_some(),
                "relationship_constitution",
            ),
            (
                plan.writes.relationship_portfolio.is_some(),
                "relationship_portfolio",
            ),
            (plan.writes.execution_state.is_some(), "execution_state"),
        ] {
            if present {
                layers.insert(layer.to_string());
            }
        }
    }
    layers.into_iter().collect()
}

impl MemoryStoreMutationPlan {
    pub(super) fn merge(&mut self, other: Self) -> Result<()> {
        self.mutations.extend(other.mutations);
        merge_json_preconditions(&mut self.preconditions, other.preconditions)?;
        merge_blob_preconditions(&mut self.blob_preconditions, other.blob_preconditions)
    }

    pub(super) fn merge_store_owner_plan(&mut self, other: StoreOwnerMutationPlan) -> Result<()> {
        let (mutations, preconditions, blob_preconditions) = other.into_parts();
        self.mutations.extend(mutations);
        merge_json_preconditions(&mut self.preconditions, preconditions)?;
        merge_blob_preconditions(&mut self.blob_preconditions, blob_preconditions)
    }
}

pub(super) fn merge_blob_preconditions(
    target: &mut Vec<StoreBlobPrecondition>,
    incoming: impl IntoIterator<Item = StoreBlobPrecondition>,
) -> Result<()> {
    let mut by_address = BTreeMap::<(String, String), StoreBlobPrecondition>::new();
    for precondition in target.drain(..).chain(incoming) {
        let address = match &precondition {
            StoreBlobPrecondition::Absent { namespace, key }
            | StoreBlobPrecondition::ExactDigest { namespace, key, .. } => {
                (namespace.clone(), key.clone())
            }
        };
        if let Some(previous) = by_address.insert(address, precondition.clone()) {
            if previous != precondition {
                return Err(Error::conflict(
                    "memory_write_transaction_blob_precondition",
                    "merged plans require different blob values at the same address",
                ));
            }
        }
    }
    *target = by_address.into_values().collect();
    Ok(())
}

pub(super) fn json_precondition(
    namespace: &str,
    key: &str,
    value: Option<serde_json::Value>,
) -> StoreJsonPrecondition {
    match value {
        Some(value) => StoreJsonPrecondition::Exact {
            namespace: namespace.to_string(),
            key: key.to_string(),
            value,
        },
        None => StoreJsonPrecondition::Absent {
            namespace: namespace.to_string(),
            key: key.to_string(),
        },
    }
}

pub(super) fn validate_recall_index_entry_namespaces<T: TypedRecallIndex>(
    index: &T,
    json_namespaces: &[&str],
    blob_namespaces: &[&str],
) -> Result<()> {
    for entry in index.entries() {
        let allowed = match entry.kind {
            RecallIndexAddressKind::Json => json_namespaces.contains(&entry.namespace.as_str()),
            RecallIndexAddressKind::Blob => blob_namespaces.contains(&entry.namespace.as_str()),
        };
        if !allowed {
            return Err(Error::config(
                "production_recall_materialize",
                format!(
                    "{} contains an unsupported owner address {}/{}",
                    T::KIND,
                    entry.namespace,
                    entry.key
                ),
            ));
        }
    }
    Ok(())
}

pub(super) type LongTermCandidateDraftPair<'a> = (&'a MemoryWriteCandidate, LongTermMemoryDraft);

pub(super) struct LongTermDraftPolicyFilter<'a> {
    pub(super) kept: Vec<LongTermCandidateDraftPair<'a>>,
    pub(super) policy_ids: Vec<String>,
    pub(super) blocked_count: usize,
}

pub(super) struct EvalRecallStageDiagnosticInput<'a> {
    pub(super) benchmark_context: Option<&'a MemoryEvalRecallBenchmarkContext>,
    pub(super) source_candidates: &'a [MemoryEvalRecallCandidate],
    pub(super) graph_anchor_candidates: &'a [MemoryEvalRecallCandidate],
    pub(super) expanded_candidates: &'a [MemoryEvalRecallCandidate],
    pub(super) reranked_candidates: &'a [MemoryEvalRecallCandidate],
    pub(super) selected_candidates: &'a [MemoryEvalRecallCandidate],
    pub(super) rendered_candidates: &'a [MemoryEvalRecallCandidate],
    pub(super) recall: &'a MemoryRecallReport,
    pub(super) ablation_report: &'a crate::MemoryEvalRecallAblationReport,
}

pub(super) struct RecallDeliveryBuildContext<'a> {
    pub(super) runtime_budget: &'a RuntimeBudgetReport,
    pub(super) read_view: &'a RecallReadView,
    pub(super) long_term_memory_store: &'a dyn LongTermMemoryReadStore,
    pub(super) long_term_owner_states:
        &'a BTreeMap<GovernedMemoryOwnerRef, MaterializedLongTermRecallState>,
    pub(super) query: &'a str,
    pub(super) requested_limit: usize,
    pub(super) graph_rerank: &'a GraphRecallRerankReport,
    pub(super) candidate_owner_refs: &'a BTreeMap<String, GovernedMemoryOwnerRef>,
    pub(super) temporal_operation: crate::MemoryRecallTemporalOperation,
    pub(super) feature_flags: RecallFeatureFlags,
}

pub(super) struct RecallPrivacyBuildContext<'a> {
    pub(super) read_view: &'a RecallReadView,
    pub(super) long_term_memory_store: &'a dyn LongTermMemoryReadStore,
    pub(super) long_term_owner_states:
        &'a BTreeMap<GovernedMemoryOwnerRef, MaterializedLongTermRecallState>,
    pub(super) candidate_owner_refs: &'a BTreeMap<String, GovernedMemoryOwnerRef>,
    pub(super) source_candidate_ids: &'a [String],
    pub(super) graph_anchor_candidate_ids: &'a [String],
    pub(super) graph_rerank: &'a GraphRecallRerankReport,
    pub(super) graph_gate: &'a TemporalMemoryGraphGateReport,
    pub(super) delivery_report: &'a MemoryRecallDeliveryReport,
}

pub(super) struct FacetRecallBuildContext<'a> {
    pub(super) runtime_budget: &'a RuntimeBudgetReport,
    pub(super) read_view: &'a RecallReadView,
    pub(super) long_term_memory_store: &'a dyn LongTermMemoryReadStore,
    pub(super) query_facets: &'a [QueryFacet],
    pub(super) source_candidate_ids: &'a [String],
    pub(super) source_graph_anchor_candidate_ids: &'a [String],
    pub(super) source_candidate_owner_refs: &'a BTreeMap<String, GovernedMemoryOwnerRef>,
    pub(super) subject_visibility_denied_owner_refs: &'a BTreeSet<GovernedMemoryOwnerRef>,
    pub(super) feature_flags: RecallFeatureFlags,
}

pub(super) const EVAL_RECALL_ABLATION_METHOD: &str = "sdk_eval_recall_off_run_v1";

pub(super) struct EvalRecallAblationBaseline<'a> {
    pub(super) expanded_candidates: &'a [MemoryEvalRecallCandidate],
    pub(super) selected_candidates: &'a [MemoryEvalRecallCandidate],
    pub(super) rendered_candidates: &'a [MemoryEvalRecallCandidate],
    pub(super) rendered_chars: usize,
    pub(super) render_growth: usize,
}

pub(super) struct EvalRecallAblationOffRun {
    pub(super) expanded_candidates: Vec<MemoryEvalRecallCandidate>,
    pub(super) selected_candidates: Vec<MemoryEvalRecallCandidate>,
    pub(super) rendered_candidates: Vec<MemoryEvalRecallCandidate>,
    pub(super) rendered_chars: usize,
    pub(super) render_growth: usize,
}

#[derive(Clone, Copy)]
pub(super) struct EvalRecallAblationSlicePlan {
    pub(super) name: &'static str,
    pub(super) feature_flags: RecallFeatureFlags,
}

pub trait MemoryClock: Send + Sync {
    fn now_secs(&self) -> u64;
}

pub struct SystemMemoryClock;

impl MemoryClock for SystemMemoryClock {
    fn now_secs(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(0)
    }
}

pub trait MemoryAuditSink: Send + Sync {
    fn record(&self, event: MemoryAuditEvent);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryAuditEvent {
    pub operation: String,
    pub profile: ProfileId,
    pub identity: MemoryIdentity,
    pub scope: MemoryScope,
    pub memory_space_id: String,
    pub subject_id: String,
    pub conversation_id: Option<String>,
    pub allowed: bool,
    pub reason: String,
}

impl MemoryAuditEvent {
    pub fn for_runtime_operation(
        operation: impl Into<String>,
        profile: ProfileId,
        identity: MemoryIdentity,
        scope: MemoryScope,
        subject_id: impl Into<String>,
        allowed: bool,
        reason: impl Into<String>,
    ) -> Self {
        let memory_space_id = default_memory_space_id(&identity.owner_id);
        Self::for_scoped_runtime_operation(
            operation,
            profile,
            identity,
            scope,
            memory_space_id,
            subject_id,
            allowed,
            reason,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn for_scoped_runtime_operation(
        operation: impl Into<String>,
        profile: ProfileId,
        identity: MemoryIdentity,
        scope: MemoryScope,
        memory_space_id: impl Into<String>,
        subject_id: impl Into<String>,
        allowed: bool,
        reason: impl Into<String>,
    ) -> Self {
        let memory_space_id = memory_space_id.into();
        let subject_id = subject_id.into();
        let conversation_id = Some(scope.conversation_id_or_chat_id().to_string());
        Self {
            operation: operation.into(),
            profile,
            identity,
            scope,
            memory_space_id,
            subject_id,
            conversation_id,
            allowed,
            reason: reason.into(),
        }
    }
}

pub struct NoopMemoryAuditSink;

impl MemoryAuditSink for NoopMemoryAuditSink {
    fn record(&self, _event: MemoryAuditEvent) {}
}

pub(super) struct GovernedLongTermMemoryReadView<'a> {
    pub(super) runtime: &'a MemoryRuntime,
    pub(super) inner: &'a dyn LongTermMemoryReadStore,
    pub(super) facet_store: Option<&'a StorePlatform>,
}

impl LongTermMemoryReadStore for GovernedLongTermMemoryReadView<'_> {
    fn recall(
        &self,
        query: &str,
        source_chat_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryEntry>> {
        let mut visible = self.runtime.filter_projection_visible_long_term_entries(
            self.inner.recall(query, source_chat_id, usize::MAX)?,
            self.facet_store,
        )?;
        visible.truncate(limit.min(MAX_LONG_TERM_MEMORY_ITEMS));
        Ok(visible)
    }

    fn get(&self, id: &str) -> Result<Option<LongTermMemoryEntry>> {
        Ok(self
            .runtime
            .filter_projection_visible_long_term_entries(
                LongTermMemoryReadStore::get(self.inner, id)?
                    .into_iter()
                    .collect(),
                self.facet_store,
            )?
            .into_iter()
            .next())
    }

    fn query(&self, query: &LongTermMemoryQuery) -> Result<Vec<LongTermMemoryEntry>> {
        let visible = self.runtime.filter_projection_visible_long_term_entries(
            self.inner.list(usize::MAX)?,
            self.facet_store,
        )?;
        Ok(query.filter_sort_entries(visible, self.runtime.config.clock.now_secs()))
    }

    fn query_all(&self, query: &LongTermMemoryQuery) -> Result<Vec<LongTermMemoryEntry>> {
        let visible = self.runtime.filter_projection_visible_long_term_entries(
            self.inner.list(usize::MAX)?,
            self.facet_store,
        )?;
        Ok(query.filter_sort_all_entries(visible, self.runtime.config.clock.now_secs()))
    }

    fn list(&self, limit: usize) -> Result<Vec<LongTermMemoryEntry>> {
        let mut visible = self.runtime.filter_projection_visible_long_term_entries(
            self.inner.list(usize::MAX)?,
            self.facet_store,
        )?;
        visible.truncate(limit.min(MAX_LONG_TERM_MEMORY_ITEMS));
        Ok(visible)
    }

    fn count(&self) -> Result<usize> {
        Ok(self
            .runtime
            .filter_projection_visible_long_term_entries(
                self.inner.list(usize::MAX)?,
                self.facet_store,
            )?
            .len())
    }
}

#[derive(Clone)]
pub(super) struct MaterializedLongTermRecallState {
    pub(super) projection: Box<LongTermMemoryVersionReadProjection>,
    pub(super) dynamic_state_resolution: Box<DynamicStateResolutionReport>,
    pub(super) lineage_report: Option<Box<MemoryUpdateLineageReport>>,
    pub(super) selected_decision: Box<GovernedRecallEligibilityDecision>,
}

pub(super) struct MaterializedLongTermRecallClosure {
    pub(super) owner_states: BTreeMap<GovernedMemoryOwnerRef, MaterializedLongTermRecallState>,
    pub(super) subject_visibility_denied_owner_refs: BTreeSet<GovernedMemoryOwnerRef>,
    pub(super) eligibility_report: GovernedRecallEligibilityReport,
    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) p8_counterfactual_inputs: Vec<crate::P8SemanticLongTermCounterfactualInput>,
}

pub(super) struct MaterializedRuntimeSkillProjection {
    pub(super) plan: RuntimeSkillRecallPlan,
    pub(super) report: ProceduralMemoryDeliveryReport,
    pub(super) material: Option<RuntimeSkillProjectionMaterial>,
    pub(super) render_receipt: RuntimeSkillProjectionRenderReceipt,
}

pub(super) struct MaterializedProductionRecall {
    pub(super) report: MemoryRecallReport,
    pub(super) agent_tool_selection_bindings: Vec<bm_core::memory::AgentToolExperienceSelectionV1>,
    pub(super) agent_tool_audit: AgentToolProjectionAudit,
    pub(super) long_term: MaterializedLongTermRecallClosure,
    pub(super) procedural: Vec<MaterializedRuntimeSkillProjection>,
    pub(super) runtime_skill_materializer: Option<RuntimeSkillMaterializerObservation>,
    pub(super) subject_soul: Option<SubjectSoulVerifiedStoreRead>,
    pub(super) manifest_closure: ValidatedRecallManifestClosure,
}

pub(super) enum ProductionRecallReadViewMaterialization {
    Ready {
        read_view: RecallReadView,
        runtime_skill_materializer: Option<RuntimeSkillMaterializerObservation>,
    },
}

pub(super) struct RecallImmutableSessionBinding {
    pub(super) temporal_operation: crate::MemoryRecallTemporalOperation,
    pub(super) receipt: StoreReadReceipt,
    pub(super) exact_closure: RecallExactClosureEvidence,
}

pub(super) struct RecallExactClosureEvidence {
    pub(super) manifest_verified: bool,
    pub(super) read_set_exact: bool,
    pub(super) session_open_count: u64,
    pub(super) receipt_count: u64,
}

pub(super) struct ValidatedRecallManifestClosure;

impl ValidatedRecallManifestClosure {
    pub(super) const fn is_verified(&self) -> bool {
        true
    }
}

impl RecallImmutableSessionBinding {
    pub(super) fn new(
        temporal_operation: crate::MemoryRecallTemporalOperation,
        receipt: StoreReadReceipt,
        read_set: RecallReadSetClosureEvidence,
        session_open_count: u64,
        receipt_count: u64,
        manifest_closure: &ValidatedRecallManifestClosure,
    ) -> Result<Self> {
        if receipt.state_digest.len() != 64
            || !receipt
                .state_digest
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err(Error::config(
                "production_recall_read_session",
                "immutable store read receipt has an invalid private state digest",
            ));
        }
        let materialized_entry_count = receipt
            .json_doc_count
            .checked_add(receipt.blob_count)
            .ok_or_else(|| {
                Error::config(
                    "production_recall_read_session",
                    "immutable store read receipt count overflow",
                )
            })?;
        if receipt.entry_count < materialized_entry_count {
            return Err(Error::config(
                "production_recall_read_session",
                "immutable store read receipt counts are inconsistent",
            ));
        }
        if !read_set.read_set_exact
            || session_open_count != 1
            || receipt_count != 1
            || !manifest_closure.is_verified()
        {
            return Err(Error::config(
                "production_recall_read_session",
                "immutable exact-closure evidence is incomplete",
            ));
        }
        Ok(Self {
            temporal_operation,
            receipt,
            exact_closure: RecallExactClosureEvidence {
                manifest_verified: manifest_closure.is_verified(),
                read_set_exact: read_set.read_set_exact,
                session_open_count,
                receipt_count,
            },
        })
    }

    pub(super) fn validate_for(
        &self,
        temporal_operation: crate::MemoryRecallTemporalOperation,
    ) -> Result<()> {
        if self.temporal_operation != temporal_operation {
            return Err(Error::config(
                "production_recall_closure",
                "immutable store read receipt temporal operation differs from the closure",
            ));
        }
        if self.receipt.state_digest.len() != 64 {
            return Err(Error::config(
                "production_recall_closure",
                "immutable store read receipt is missing from the closure",
            ));
        }
        Ok(())
    }

    pub(super) fn exact_closure(&self) -> &RecallExactClosureEvidence {
        &self.exact_closure
    }
}

pub(super) struct ProductionRecallClosure {
    pub(super) report: MemoryRecallReport,
    pub(super) agent_tool_selection_bindings: Vec<bm_core::memory::AgentToolExperienceSelectionV1>,
    pub(super) agent_tool_audit: AgentToolProjectionAudit,
    pub(super) long_term: MaterializedLongTermRecallClosure,
    pub(super) procedural: Vec<MaterializedRuntimeSkillProjection>,
    pub(super) authority: RecallOperationAuthoritySnapshot,
    pub(super) immutable_session: RecallImmutableSessionBinding,
    pub(super) runtime_skill_materializer_dispatch: Option<RuntimeSkillMaterializerDispatchReceipt>,
    pub(super) subject_soul: Option<SubjectSoulVerifiedStoreRead>,
    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) p8_no_execution_authority: crate::P8NoExecutionCounterfactualAuthority,
}

#[derive(Clone)]
pub(super) struct RecallOperationAuthoritySnapshot {
    pub(super) safe_view: crate::RecallOperationAuthoritySafeViewV1,
    pub(super) lifecycle_token: String,
    pub(super) runtime_budget: RuntimeBudgetReport,
    pub(super) operation_time: u64,
    pub(super) profile_entry: ProfileCapabilityCatalogEntry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RuntimeSkillRecallMaterializerResolver {
    pub(super) profile_entry: ProfileCapabilityCatalogEntry,
    pub(super) backend: StoreBackendKind,
    pub(super) exact_manifest_materializer_available: bool,
    pub(super) transport: crate::RuntimeSkillRecallTransport,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RuntimeSkillMaterializerObservation {
    pub(super) transport: crate::RuntimeSkillRecallTransport,
    pub(super) backend: StoreBackendKind,
    pub(super) manifest_key_count: usize,
    pub(super) owner_key_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RuntimeSkillMaterializerDispatchReceipt {
    pub(super) transport: crate::RuntimeSkillRecallTransport,
    pub(super) backend: StoreBackendKind,
    pub(super) session_token: String,
    pub(super) manifest_key_count: usize,
    pub(super) owner_key_count: usize,
    pub(super) exact_read_set: bool,
}

pub(super) fn runtime_skill_dispatch_required(
    temporal_operation: crate::MemoryRecallTemporalOperation,
    transport: crate::RuntimeSkillRecallTransport,
) -> bool {
    matches!(
        temporal_operation,
        crate::MemoryRecallTemporalOperation::Current
    ) && transport != crate::RuntimeSkillRecallTransport::Unavailable
}

impl RuntimeSkillRecallMaterializerResolver {
    pub(super) fn resolve(
        profile_entry: ProfileCapabilityCatalogEntry,
        backend: StoreBackendKind,
        exact_manifest_materializer_available: bool,
    ) -> Self {
        let transport = if profile_entry.indexed_runtime_skill_recall_allowed
            && cfg!(feature = "sqlite-store")
            && backend == StoreBackendKind::Sqlite
            && exact_manifest_materializer_available
        {
            crate::RuntimeSkillRecallTransport::IndexedSqlite
        } else if profile_entry.compact_runtime_skill_recall_allowed
            && ((backend == StoreBackendKind::Embedded && cfg!(feature = "embedded-store"))
                || backend == StoreBackendKind::InMemory)
            && exact_manifest_materializer_available
        {
            crate::RuntimeSkillRecallTransport::CompactTypedDirect
        } else {
            crate::RuntimeSkillRecallTransport::Unavailable
        };
        Self {
            profile_entry,
            backend,
            exact_manifest_materializer_available,
            transport,
        }
    }

    pub(super) fn materialize_for_operation(
        &self,
        temporal_operation: crate::MemoryRecallTemporalOperation,
        context: &mut RecallImmutableReadContext<'_>,
        memory_space_id: &str,
        mounted_subject_id: &str,
        max_owners_per_scope: usize,
    ) -> Result<Option<RuntimeSkillMaterializerObservation>> {
        if matches!(
            temporal_operation,
            crate::MemoryRecallTemporalOperation::HistoricalAsOf { .. }
        ) || self.transport == crate::RuntimeSkillRecallTransport::Unavailable
        {
            return Ok(None);
        }
        if !self.exact_manifest_materializer_available {
            return Err(Error::config(
                "runtime_skill_materializer_dispatch",
                "selected transport lacks the open-verified exact manifest materializer",
            ));
        }
        let (manifest_key_count, owner_key_count) = context.materialize_runtime_skill_scopes(
            memory_space_id,
            mounted_subject_id,
            max_owners_per_scope,
        )?;
        Ok(Some(RuntimeSkillMaterializerObservation {
            transport: self.transport,
            backend: self.backend,
            manifest_key_count,
            owner_key_count,
        }))
    }

    pub(super) fn finish_dispatch(
        &self,
        observation: RuntimeSkillMaterializerObservation,
        authority: &RecallOperationAuthoritySnapshot,
        receipt: &StoreReadReceipt,
        exact_read_set: bool,
    ) -> Result<RuntimeSkillMaterializerDispatchReceipt> {
        if observation.transport != self.transport
            || observation.backend != self.backend
            || authority.profile_entry != self.profile_entry
            || authority.safe_view.runtime_skill_transport != self.transport
            || self.transport == crate::RuntimeSkillRecallTransport::Unavailable
            || !exact_read_set
        {
            return Err(Error::config(
                "runtime_skill_materializer_dispatch",
                "materializer selection, authority, or exact read-set drifted",
            ));
        }
        let token_bytes = serde_json::to_vec(&(
            "runtime_skill_materializer_session_v1",
            authority.safe_view.authority_ref().as_str(),
            &authority.lifecycle_token,
            self.backend.as_str(),
            &receipt.state_digest,
            receipt.json_doc_count,
            receipt.blob_count,
            receipt.event_count,
            receipt.entry_count,
            receipt.json_bytes,
            receipt.blob_bytes,
            observation.manifest_key_count,
            observation.owner_key_count,
        ))
        .map_err(|error| Error::config("runtime_skill_materializer_dispatch", error.to_string()))?;
        Ok(RuntimeSkillMaterializerDispatchReceipt {
            transport: self.transport,
            backend: self.backend,
            session_token: format!(
                "runtime_skill_materializer_session:sha256:{:x}",
                Sha256::digest(token_bytes)
            ),
            manifest_key_count: observation.manifest_key_count,
            owner_key_count: observation.owner_key_count,
            exact_read_set,
        })
    }

    pub(super) fn validate_dispatch_for_operation(
        &self,
        temporal_operation: crate::MemoryRecallTemporalOperation,
        authority: &RecallOperationAuthoritySnapshot,
        dispatch: Option<&RuntimeSkillMaterializerDispatchReceipt>,
    ) -> Result<()> {
        if authority.profile_entry != self.profile_entry
            || authority.safe_view.runtime_skill_transport != self.transport
        {
            return Err(Error::config(
                "runtime_skill_materializer_dispatch",
                "operation authority differs from the runtime materializer resolver",
            ));
        }
        let dispatch_required = runtime_skill_dispatch_required(temporal_operation, self.transport);
        match (dispatch_required, dispatch) {
            (true, Some(dispatch)) if dispatch.backend == self.backend => {
                dispatch.validate_for(authority)
            }
            (false, None) => Ok(()),
            _ => Err(Error::config(
                "runtime_skill_materializer_dispatch",
                "dispatch receipt presence differs from temporal and transport authority",
            )),
        }
    }
}

impl RuntimeSkillMaterializerDispatchReceipt {
    pub(super) fn validate_for(&self, authority: &RecallOperationAuthoritySnapshot) -> Result<()> {
        if self.transport != authority.safe_view.runtime_skill_transport
            || !self.exact_read_set
            || !self
                .session_token
                .strip_prefix("runtime_skill_materializer_session:sha256:")
                .is_some_and(|digest| {
                    digest.len() == 64
                        && digest
                            .bytes()
                            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
                })
            || self.transport == crate::RuntimeSkillRecallTransport::Unavailable
            || self.manifest_key_count != 2
            || self.backend.as_str().is_empty()
        {
            return Err(Error::config(
                "runtime_skill_materializer_dispatch",
                "dispatch receipt differs from the operation authority or exact materializer",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod runtime_skill_materializer_resolver_contract_tests {
    use super::super::*;

    fn entry(profile: ProfileId) -> ProfileCapabilityCatalogEntry {
        profile_capability_catalog()
            .iter()
            .find(|entry| entry.profile == profile)
            .copied()
            .expect("profile entry")
    }

    #[test]
    fn resolver_selects_exactly_one_transport_from_profile_backend_feature_and_open_truth() {
        assert_eq!(
            RuntimeSkillRecallMaterializerResolver::resolve(
                entry(ProfileId::EspStandaloneMemory),
                StoreBackendKind::InMemory,
                true,
            )
            .transport,
            crate::RuntimeSkillRecallTransport::CompactTypedDirect
        );
        assert_eq!(
            RuntimeSkillRecallMaterializerResolver::resolve(
                entry(ProfileId::DesktopMacosStandaloneMemory),
                StoreBackendKind::InMemory,
                true,
            )
            .transport,
            crate::RuntimeSkillRecallTransport::Unavailable
        );
        assert_eq!(
            RuntimeSkillRecallMaterializerResolver::resolve(
                entry(ProfileId::EspStandaloneMemory),
                StoreBackendKind::InMemory,
                false,
            )
            .transport,
            crate::RuntimeSkillRecallTransport::Unavailable
        );
        assert_eq!(
            RuntimeSkillRecallMaterializerResolver::resolve(
                entry(ProfileId::DesktopMacosStandaloneMemory),
                StoreBackendKind::Sqlite,
                true,
            )
            .transport,
            if cfg!(feature = "sqlite-store") {
                crate::RuntimeSkillRecallTransport::IndexedSqlite
            } else {
                crate::RuntimeSkillRecallTransport::Unavailable
            }
        );
        assert_eq!(
            RuntimeSkillRecallMaterializerResolver::resolve(
                entry(ProfileId::EspEmbeddedSdk),
                StoreBackendKind::Embedded,
                true,
            )
            .transport,
            if cfg!(feature = "embedded-store") {
                crate::RuntimeSkillRecallTransport::CompactTypedDirect
            } else {
                crate::RuntimeSkillRecallTransport::Unavailable
            }
        );
    }

    #[test]
    fn all_profiles_backends_and_open_truth_have_one_exact_transport_result() {
        let profiles = [
            (
                ProfileId::EspStandaloneMemory,
                crate::RuntimeSkillRecallTransport::CompactTypedDirect,
            ),
            (
                ProfileId::EspEmbeddedSdk,
                crate::RuntimeSkillRecallTransport::CompactTypedDirect,
            ),
            (
                ProfileId::LinuxDeviceStandaloneMemory,
                crate::RuntimeSkillRecallTransport::IndexedSqlite,
            ),
            (
                ProfileId::LinuxDeviceEmbeddedSdk,
                crate::RuntimeSkillRecallTransport::IndexedSqlite,
            ),
            (
                ProfileId::DesktopMacosStandaloneMemory,
                crate::RuntimeSkillRecallTransport::IndexedSqlite,
            ),
            (
                ProfileId::DesktopMacosEmbeddedSdk,
                crate::RuntimeSkillRecallTransport::IndexedSqlite,
            ),
            (
                ProfileId::DesktopMacosDevFull,
                crate::RuntimeSkillRecallTransport::IndexedSqlite,
            ),
            (
                ProfileId::DesktopLinuxEmbeddedSdk,
                crate::RuntimeSkillRecallTransport::IndexedSqlite,
            ),
            (
                ProfileId::DesktopWindowsEmbeddedSdk,
                crate::RuntimeSkillRecallTransport::IndexedSqlite,
            ),
            (
                ProfileId::DesktopWindowsDevFull,
                crate::RuntimeSkillRecallTransport::IndexedSqlite,
            ),
            (
                ProfileId::ServerLinuxMemoryGateway,
                crate::RuntimeSkillRecallTransport::IndexedSqlite,
            ),
            (
                ProfileId::ServerLinuxDevFull,
                crate::RuntimeSkillRecallTransport::IndexedSqlite,
            ),
        ];
        let backends = [
            StoreBackendKind::InMemory,
            StoreBackendKind::Sqlite,
            StoreBackendKind::Embedded,
        ];
        for (profile, canonical_transport) in profiles {
            for backend in backends {
                for open_verified in [false, true] {
                    let expected = if !open_verified {
                        crate::RuntimeSkillRecallTransport::Unavailable
                    } else {
                        match canonical_transport {
                            crate::RuntimeSkillRecallTransport::CompactTypedDirect
                                if backend == StoreBackendKind::InMemory
                                    || (backend == StoreBackendKind::Embedded
                                        && cfg!(feature = "embedded-store")) =>
                            {
                                crate::RuntimeSkillRecallTransport::CompactTypedDirect
                            }
                            crate::RuntimeSkillRecallTransport::IndexedSqlite
                                if backend == StoreBackendKind::Sqlite
                                    && cfg!(feature = "sqlite-store") =>
                            {
                                crate::RuntimeSkillRecallTransport::IndexedSqlite
                            }
                            _ => crate::RuntimeSkillRecallTransport::Unavailable,
                        }
                    };
                    assert_eq!(
                        RuntimeSkillRecallMaterializerResolver::resolve(
                            entry(profile),
                            backend,
                            open_verified,
                        )
                        .transport,
                        expected,
                        "{profile:?} {backend:?} open_verified={open_verified}"
                    );
                }
            }
        }
    }

    #[test]
    fn dispatch_presence_is_exact_for_temporal_operation_and_transport() {
        for transport in [
            crate::RuntimeSkillRecallTransport::IndexedSqlite,
            crate::RuntimeSkillRecallTransport::CompactTypedDirect,
        ] {
            assert!(runtime_skill_dispatch_required(
                crate::MemoryRecallTemporalOperation::Current,
                transport,
            ));
            assert!(!runtime_skill_dispatch_required(
                crate::MemoryRecallTemporalOperation::HistoricalAsOf { as_of_time: 1 },
                transport,
            ));
        }
        assert!(!runtime_skill_dispatch_required(
            crate::MemoryRecallTemporalOperation::Current,
            crate::RuntimeSkillRecallTransport::Unavailable,
        ));
        assert!(!runtime_skill_dispatch_required(
            crate::MemoryRecallTemporalOperation::HistoricalAsOf { as_of_time: 1 },
            crate::RuntimeSkillRecallTransport::Unavailable,
        ));
    }

    #[test]
    fn runtime_capability_consumes_the_resolver_transport_without_reselection() {
        let policy = crate::MemoryCapabilityPolicy::strict_profile();
        let privacy = crate::MemoryPrivacyPolicy::standard_private_boundary();
        let compact = RuntimeSkillRecallMaterializerResolver::resolve(
            entry(ProfileId::EspStandaloneMemory),
            StoreBackendKind::InMemory,
            true,
        );
        let catalog = crate::capability::resolve_memory_capabilities_for_runtime(
            ProfileId::EspStandaloneMemory,
            &policy,
            &privacy,
            compact.transport,
        )
        .expect("runtime capability");
        assert_eq!(
            catalog.governed_state.runtime_skill_recall_transport,
            compact.transport
        );
        assert!(catalog.governed_state.dynamic_state_recall.visible);
        assert!(
            catalog
                .governed_state
                .environment_premise_evaluation
                .visible
        );
        assert!(catalog.governed_state.procedural_recall.visible);

        let unavailable = RuntimeSkillRecallMaterializerResolver::resolve(
            entry(ProfileId::DesktopMacosStandaloneMemory),
            StoreBackendKind::InMemory,
            true,
        );
        let catalog = crate::capability::resolve_memory_capabilities_for_runtime(
            ProfileId::DesktopMacosStandaloneMemory,
            &policy,
            &privacy,
            unavailable.transport,
        )
        .expect("runtime capability");
        assert_eq!(
            catalog.governed_state.runtime_skill_recall_transport,
            crate::RuntimeSkillRecallTransport::Unavailable
        );
        assert!(!catalog.governed_state.procedural_recall.visible);
        assert!(catalog.governed_state.dynamic_state_recall.visible);

        let mut policy_off = policy.clone();
        policy_off.recall_enabled = false;
        let catalog = crate::capability::resolve_memory_capabilities_for_runtime(
            ProfileId::EspStandaloneMemory,
            &policy_off,
            &privacy,
            compact.transport,
        )
        .expect("policy-off capability");
        assert!(!catalog.governed_state.dynamic_state_recall.visible);
        assert!(!catalog.governed_state.procedural_recall.visible);
        assert!(
            !catalog
                .governed_state
                .environment_premise_evaluation
                .visible
        );

        let mut privacy_off = privacy;
        privacy_off.prompt_projection_allowed = false;
        let catalog = crate::capability::resolve_memory_capabilities_for_runtime(
            ProfileId::EspStandaloneMemory,
            &policy,
            &privacy_off,
            compact.transport,
        )
        .expect("privacy-off capability");
        assert!(!catalog.governed_state.dynamic_state_recall.visible);
        assert!(!catalog.governed_state.procedural_recall.visible);
        assert!(
            !catalog
                .governed_state
                .environment_premise_evaluation
                .visible
        );
    }
}

pub(super) fn checked_safe_count(stage: &'static str, value: usize) -> Result<u64> {
    u64::try_from(value).map_err(|_| Error::config(stage, "safe report count exceeds u64"))
}

pub(super) fn subject_soul_sdk_error(
    operation: SubjectSoulSdkOperation,
    key: SubjectSoulLifecycleErrorKey,
    disposition: SoulGovernanceSdkErrorDisposition,
) -> SubjectSoulSdkError {
    SubjectSoulSdkError {
        operation,
        key,
        disposition,
    }
}

pub(super) fn subject_soul_error_disposition(
    key: SubjectSoulLifecycleErrorKey,
) -> SoulGovernanceSdkErrorDisposition {
    match key {
        SubjectSoulLifecycleErrorKey::TargetNotMounted
        | SubjectSoulLifecycleErrorKey::SubjectNotFound
        | SubjectSoulLifecycleErrorKey::TargetMustBeActiveAgentPersona => {
            SoulGovernanceSdkErrorDisposition::RegistryRejected
        }
        SubjectSoulLifecycleErrorKey::AuthorityDenied
        | SubjectSoulLifecycleErrorKey::SourceReviewRequired
        | SubjectSoulLifecycleErrorKey::RevisionSourceWithdrawn => {
            SoulGovernanceSdkErrorDisposition::AuthorityRejected
        }
        SubjectSoulLifecycleErrorKey::GenerationConflict
        | SubjectSoulLifecycleErrorKey::AlreadyInitialized
        | SubjectSoulLifecycleErrorKey::Archived
        | SubjectSoulLifecycleErrorKey::Deleted => {
            SoulGovernanceSdkErrorDisposition::ExpectedStateConflict
        }
        SubjectSoulLifecycleErrorKey::OperationConflict => {
            SoulGovernanceSdkErrorDisposition::OperationConflict
        }
        SubjectSoulLifecycleErrorKey::CapacityExceeded => {
            SoulGovernanceSdkErrorDisposition::CapacityRejected
        }
        SubjectSoulLifecycleErrorKey::RepairRequired => {
            SoulGovernanceSdkErrorDisposition::RepairRequired
        }
        SubjectSoulLifecycleErrorKey::InvalidFoundingCharter => {
            SoulGovernanceSdkErrorDisposition::ContractRejected
        }
    }
}

pub(super) fn map_subject_soul_store_failure(
    operation: SubjectSoulSdkOperation,
    error: SubjectSoulStoreFailure,
) -> SubjectSoulSdkError {
    let key = error.lifecycle_error_key();
    let disposition = match error.stage() {
        SubjectSoulStoreFailureStage::Contract => subject_soul_error_disposition(key),
        SubjectSoulStoreFailureStage::ExpectedState => {
            SoulGovernanceSdkErrorDisposition::ExpectedStateConflict
        }
        SubjectSoulStoreFailureStage::RepairRequired => {
            SoulGovernanceSdkErrorDisposition::RepairRequired
        }
        SubjectSoulStoreFailureStage::Capacity => {
            SoulGovernanceSdkErrorDisposition::CapacityRejected
        }
        SubjectSoulStoreFailureStage::Commit => {
            SoulGovernanceSdkErrorDisposition::StoreCommitRejected
        }
    };
    subject_soul_sdk_error(operation, key, disposition)
}

pub(super) fn relationship_source_sdk_error(
    operation: RelationshipSourceSdkOperation,
    key: RelationshipSourceControlErrorKeyV1,
    disposition: SoulGovernanceSdkErrorDisposition,
) -> RelationshipSourceSdkError {
    RelationshipSourceSdkError {
        operation,
        key,
        disposition,
    }
}

pub(super) fn relationship_source_error_disposition(
    key: RelationshipSourceControlErrorKeyV1,
) -> SoulGovernanceSdkErrorDisposition {
    match key {
        RelationshipSourceControlErrorKeyV1::TargetMismatch
        | RelationshipSourceControlErrorKeyV1::MembershipMismatch => {
            SoulGovernanceSdkErrorDisposition::RegistryRejected
        }
        RelationshipSourceControlErrorKeyV1::AuthorityDenied => {
            SoulGovernanceSdkErrorDisposition::AuthorityRejected
        }
        RelationshipSourceControlErrorKeyV1::RevisionConflict
        | RelationshipSourceControlErrorKeyV1::Archived
        | RelationshipSourceControlErrorKeyV1::Terminated => {
            SoulGovernanceSdkErrorDisposition::ExpectedStateConflict
        }
        RelationshipSourceControlErrorKeyV1::OperationConflict => {
            SoulGovernanceSdkErrorDisposition::OperationConflict
        }
        RelationshipSourceControlErrorKeyV1::CapacityExceeded => {
            SoulGovernanceSdkErrorDisposition::CapacityRejected
        }
        RelationshipSourceControlErrorKeyV1::RepairRequired => {
            SoulGovernanceSdkErrorDisposition::RepairRequired
        }
        RelationshipSourceControlErrorKeyV1::InvalidClauseMutation => {
            SoulGovernanceSdkErrorDisposition::ContractRejected
        }
    }
}

pub(super) fn map_relationship_source_store_failure(
    operation: RelationshipSourceSdkOperation,
    error: SubjectSoulStoreFailure,
) -> RelationshipSourceSdkError {
    let (key, disposition) = match error.stage() {
        SubjectSoulStoreFailureStage::Contract => (
            RelationshipSourceControlErrorKeyV1::RepairRequired,
            SoulGovernanceSdkErrorDisposition::ContractRejected,
        ),
        SubjectSoulStoreFailureStage::ExpectedState => (
            RelationshipSourceControlErrorKeyV1::RevisionConflict,
            SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
        ),
        SubjectSoulStoreFailureStage::RepairRequired => (
            RelationshipSourceControlErrorKeyV1::RepairRequired,
            SoulGovernanceSdkErrorDisposition::RepairRequired,
        ),
        SubjectSoulStoreFailureStage::Capacity => (
            RelationshipSourceControlErrorKeyV1::CapacityExceeded,
            SoulGovernanceSdkErrorDisposition::CapacityRejected,
        ),
        SubjectSoulStoreFailureStage::Commit => (
            RelationshipSourceControlErrorKeyV1::RepairRequired,
            SoulGovernanceSdkErrorDisposition::StoreCommitRejected,
        ),
    };
    relationship_source_sdk_error(operation, key, disposition)
}

pub(super) fn relationship_source_repair_error(
    operation: RelationshipSourceSdkOperation,
) -> RelationshipSourceSdkError {
    relationship_source_sdk_error(
        operation,
        RelationshipSourceControlErrorKeyV1::RepairRequired,
        SoulGovernanceSdkErrorDisposition::RepairRequired,
    )
}
